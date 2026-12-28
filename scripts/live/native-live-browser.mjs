// A temporary Brave profile on the Mac keeps its IndexedDB key across
// guest boots. Never open an existing user profile or export the key.
import { strict as assert } from 'node:assert';
import { mkdtempSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { chromium } from 'playwright';
import { deviceBrowser } from './native-device-browser.mjs';

const offline = process.argv[2] === '--offline-guest';
assert(process.platform === 'darwin' && process.getuid() !== 0 && process.argv.length === 3 &&
  (offline || process.argv[2] === '--private-vm'));
process.umask(0o077);
const home = mkdtempSync(join(tmpdir(), 'parcela-private-'));
let options;
let context;
let clean;
let dashboard;
let input;
let fixture;
let deadline;
let site;

function interrupted() {
  process.exitCode = 1;
  input?.close();
  void clean?.close().catch(() => {});
  void context?.close().catch(() => {});
}

async function profile(name) {
  const browser = await chromium.launchPersistentContext(join(home, name), {
    headless: true, chromiumSandbox: true,
    executablePath: '/Applications/Brave Browser.app/Contents/MacOS/Brave Browser',
    env: { HOME: home, PATH: '/usr/bin:/bin', TMPDIR: home, LANG: 'en_US.UTF-8' },
    args: ['--use-mock-keychain', '--password-store=basic', '--disable-background-networking',
      '--disable-sync', ...options],
  });
  browser.setDefaultTimeout(16000);
  return browser;
}

async function step({ action, host, invitation }) {
  if (action === 'connect') {
    assert(!dashboard && /^parcela-[a-z2-7]{16}(-[0-9]+)?[.][a-z0-9.-]+[.]ts[.]net$/.test(host));
    fixture?.site(host);
    site = host;
    dashboard = deviceBrowser(await context.newPage(), site, 'alice');
    return dashboard.step('start');
  }
  assert(dashboard);
  switch (action) {
    case 'fresh':
      clean = await profile('unapproved');
      try {
        return await deviceBrowser(await clean.newPage(), site, 'alice').step('start');
      } finally {
        await clean.close();
        clean = undefined;
      }
    case 'pause':
      assert(fixture);
      await dashboard.step('park');
      fixture.pause();
      return;
    case 'resume':
      assert(fixture);
      return fixture.resume(site);
    default:
      return dashboard.step(action, invitation);
  }
}

try {
  if (offline) {
    fixture = await import('./native-mac-fixture.mjs');
    deadline = setTimeout(interrupted, 560000);
    for (const signal of ['SIGHUP', 'SIGTERM']) process.once(signal, interrupted);
  }
  input = createInterface({ input: fixture?.attach(interrupted) ?? process.stdin });
  const messages = input[Symbol.asyncIterator]();
  options = fixture ? await fixture.start(JSON.parse((await messages.next()).value), home) : [];
  const reply = fixture?.reply ?? (value => console.log(JSON.stringify(value)));
  context = await profile('approved');
  await fixture?.local.login(context);
  reply('ready');
  let finished = false;
  for await (const line of messages) {
    const instruction = JSON.parse(line);
    if (instruction.action === 'end') {
      finished = true;
      break;
    }
    const result = await step(instruction);
    await fixture?.local.check();
    reply(result ?? 'ok');
  }
  if (offline) assert(finished);
} catch (error) {
  // Distinguish a failed connection from a rejected certificate. Never
  // print the message, host, invitation, credential or browser trace.
  const network = [
    'ERR_NAME_NOT_RESOLVED', 'ERR_CONNECTION_CLOSED', 'ERR_CONNECTION_RESET',
    'ERR_CONNECTION_REFUSED', 'ERR_ADDRESS_UNREACHABLE', 'ERR_TIMED_OUT',
    'ERR_CERT_AUTHORITY_INVALID', 'ERR_CERT_COMMON_NAME_INVALID', 'ERR_CERT_DATE_INVALID',
    'ERR_CERTIFICATE_TRANSPARENCY_REQUIRED', 'ERR_SSL_PROTOCOL_ERROR', 'ERR_HTTP2_PROTOCOL_ERROR',
  ].find(code => error?.message?.includes('net::' + code));
  const at = error?.stack?.match(/native-(?:mac-(?:fixture|local)|live-browser|device-browser)\.mjs:\d+/)?.[0];
  console.error('The isolated Brave step failed', at ?? '', network ?? '');
  process.exitCode = 1;
} finally {
  clearTimeout(deadline);
  input?.close();
  fixture?.close();
  process.stdin.destroy();
  try {
    try {
      await Promise.all([clean?.close(), context?.close()]);
    } finally {
      await fixture?.local.stop();
    }
  } catch {
    process.exitCode = 1;
  } finally {
    rmSync(home, { recursive: true, force: true });
    if (!process.exitCode) fixture?.reply('done');
  }
}
