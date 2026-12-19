// Isolated Chromium NSS trust. No process-wide TLS bypass, user profile or host CA change.
import { chromium } from 'playwright';
import { execFileSync } from 'node:child_process';
import { mkdirSync } from 'node:fs';
import { join } from 'node:path';

export async function browser(dir, ca) {
  if (process.platform !== 'linux') throw new Error('This trust fixture requires Linux NSS');
  const home = join(dir, 'home');
  const data = join(home, '.local/share');
  const config = join(home, '.config');
  for (const prefix of [join(home, '.pki'), join(data, 'pki')]) {
    const db = join(prefix, 'nssdb');
    mkdirSync(db, { recursive: true, mode: 0o700 });
    execFileSync('certutil', ['-N', '-d', 'sql:' + db, '--empty-password']);
    execFileSync('certutil', ['-A', '-d', 'sql:' + db, '-n', 'Parcela test', '-t', 'C,,', '-i', ca]);
  }
  return chromium.launchPersistentContext(join(home, 'profile'), {
    headless: true, executablePath: process.env.PARCELA_CHROMIUM_EXECUTABLE || undefined,
    env: { PATH: process.env.PATH, HOME: home, XDG_CONFIG_HOME: config, XDG_DATA_HOME: data,
      TMPDIR: dir, LANG: 'en_US.UTF-8' },
    args: ['--no-proxy-server', '--disable-background-networking', '--disable-sync',
      '--host-resolver-rules=MAP *.localhost 127.0.0.1, MAP * ~NOTFOUND']
  });
}
