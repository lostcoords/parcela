// Isolated Chromium NSS trust. No process-wide TLS bypass, user profile or host CA change.
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import { X509Certificate } from 'node:crypto';
import { lstatSync, mkdirSync, readFileSync } from 'node:fs';
import { join } from 'node:path';

// Only the networkless device guest may reopen these profiles. The NSS
// store and browser environment still start in a fresh throwaway home.
function deviceProfile(account) {
  if (!['alice', 'bob'].includes(account) || process.getuid() === 0 ||
      process.cwd() !== '/home/observer' ||
      !readFileSync('/proc/cmdline', 'utf8').trim().split(/\s+/).includes('parcelavm')) {
    throw new Error('Expected a disposable device guest');
  }
  const home = lstatSync('/home/observer');
  if (!home.isDirectory() || home.uid !== process.getuid() || (home.mode & 0o022)) {
    throw new Error('Expected the observer home');
  }
  const dir = join('/home/observer', 'profile-' + account);
  mkdirSync(dir, { recursive: true, mode: 0o700 });
  const profile = lstatSync(dir);
  if (!profile.isDirectory() || profile.uid !== process.getuid() || (profile.mode & 0o077)) {
    throw new Error('Expected a private guest profile');
  }
  return dir;
}

export function testProfile(dir) {
  if (process.platform !== 'linux') throw new Error('This trust fixture requires Linux NSS');
  const home = join(dir, 'home');
  mkdirSync(home, { mode: 0o700 }); // Refuse existing profiles or links.
  const data = join(home, '.local/share');
  const config = join(home, '.config');
  const env = { PATH: process.env.PATH, HOME: home, XDG_CONFIG_HOME: config, XDG_DATA_HOME: data,
    TMPDIR: dir, LANG: 'en_US.UTF-8' };
  // Chromium uses the older path if present. Cover both NSS locations.
  const stores = [join(home, '.pki/nssdb'), join(data, 'pki/nssdb')];
  const nss = (db, ...args) => execFileSync('certutil', ['-d', 'sql:' + db, ...args], { env });
  const identity = ca => new X509Certificate(readFileSync(ca)).fingerprint256.replaceAll(':', '');
  for (const db of stores) {
    mkdirSync(db, { recursive: true, mode: 0o700 });
    nss(db, '-N', '--empty-password');
  }

  function verify(ca) {
    const expected = identity(ca);
    for (const db of stores) {
      const loaded = new X509Certificate(nss(db, '-L', '-n', expected, '-a'));
      if (loaded.fingerprint256.replaceAll(':', '') !== expected) throw new Error('NSS trust fingerprint mismatch');
    }
  }

  return {
    install(ca) {
      for (const db of stores) nss(db, '-A', '-n', identity(ca), '-t', 'C,,', '-i', ca);
      verify(ca);
    },
    verify,
    remove(ca) {
      verify(ca);
      for (const db of stores) nss(db, '-D', '-n', identity(ca));
    },
    open({ nativeResolution = false, guestAdapter = false, loopbackHost, lanHost, devicePeer, deviceAccount, deviceApp, serviceSlot, reviewPort, chromiumSandbox } = {}) {
      if (loopbackHost !== undefined && (nativeResolution || guestAdapter || !/^[a-z0-9.-]+$/.test(loopbackHost))) {
        throw new Error('Expected one loopback test hostname');
      }
      if (lanHost !== undefined && (nativeResolution || guestAdapter || loopbackHost || !/^[a-z0-9-]+[.]local$/.test(lanHost))) {
        throw new Error('Expected one guest LAN hostname');
      }
      if (devicePeer !== undefined && (!/^[123]$/.test(String(devicePeer)) ||
          !/^[a-z0-9-]+\.tail-test\.ts\.net$/.test(loopbackHost))) {
        throw new Error('Expected one isolated device peer');
      }
      if (reviewPort !== undefined && (!Number.isInteger(reviewPort) || reviewPort < 1024 ||
          reviewPort > 65535 || nativeResolution || guestAdapter || loopbackHost || lanHost || devicePeer || deviceApp)) {
        throw new Error('Expected an isolated review fixture port');
      }
      let application = '';
      if (deviceApp) {
        const valid = serviceSlot === '0' ? /^[a-z0-9-]+\.private\.example$/.test(deviceApp)
          : /^[1-4]$/.test(serviceSlot) && /^app-[a-z2-7]{10}\.tail-test\.ts\.net$/.test(deviceApp);
        if (!valid || !devicePeer) throw new Error('Expected one guest app assignment');
        const port = serviceSlot === '0' ? '3644' : '365' + serviceSlot;
        application = 'MAP ' + deviceApp + ' 127.0.0.1:' + port + devicePeer + ', ';
      }
      const target = lanHost ? lanHost + ' 192.168.52.1' : (loopbackHost ?? '*.localhost') + ' 127.0.0.1' + (devicePeer ? ':3644' + devicePeer : '');
      const isolated = reviewPort ? 'MAP review.parcela.test 127.0.0.1:' + reviewPort +
        ', MAP *.apps.preview.test 127.0.0.1:' + reviewPort + ', ' :
        'MAP ' + target + ', ' + application + (guestAdapter ? 'MAP *.dev.example 127.0.0.1:34568, ' : '');
      if (deviceAccount !== undefined && !devicePeer) throw new Error('Expected an isolated guest peer');
      const profile = deviceAccount === undefined ? join(home, 'profile') : deviceProfile(deviceAccount);
      return chromium.launchPersistentContext(profile, {
        headless: true, chromiumSandbox, executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE || undefined, env,
        args: ['--no-proxy-server', '--disable-background-networking', '--disable-sync',
          ...(nativeResolution ? [] : ['--host-resolver-rules=' + isolated + 'MAP * ~NOTFOUND'])]
      });
    }
  };
}

export async function browser(dir, ca) {
  const profile = testProfile(dir);
  profile.install(ca);
  return profile.open();
}
