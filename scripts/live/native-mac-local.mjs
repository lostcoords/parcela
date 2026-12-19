// Disposable macOS account fixture. The executable is the locked libtest
// binary from the same source tree. Never use an installed CLI or agent.
import { strict as assert } from 'node:assert';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { existsSync, lstatSync, mkdtempSync, readFileSync, realpathSync, rmSync } from 'node:fs';
import { createServer } from 'node:net';
import { join } from 'node:path';
import { setTimeout as delay } from 'node:timers/promises';

let ready;
let child;
let exit;
let details;
let tab;
let session;

export async function start(home) {
  assert(process.platform === 'darwin' && process.getuid() !== 0);
  const binary = join(process.cwd(), 'local-dashboard');
  const info = lstatSync(binary);
  assert(info.isFile() && info.uid === process.getuid() && (info.mode & 0o777) === 0o700);
  const root = mkdtempSync(join(realpathSync(home), 'local-'));
  ready = join(root, 'ready.json');
  const reserve = createServer();
  reserve.listen(0, '127.0.0.1');
  await once(reserve, 'listening');
  const { port } = reserve.address();
  await new Promise(resolve => reserve.close(resolve));
  child = spawn(binary, ['--ignored', '--exact', 'machine::account::dashboard::fixture::local_dashboard'], {
    cwd: root, stdio: 'ignore',
    env: {
      HOME: home, TMPDIR: home, PATH: '/usr/bin:/bin', PARCELA_NO_TRUST: '1',
      PARCELA_TEST_DASHBOARD_DIR: root, PARCELA_TEST_DASHBOARD_PORT: String(port),
    },
  });
  exit = once(child, 'close').then(([code]) => code, () => -1);
  for (let i = 0; i < 120 && !existsSync(ready) && child.exitCode === null; i++) await delay(50);
  const handoff = lstatSync(ready);
  assert(handoff.isFile() && handoff.uid === process.getuid() && !(handoff.mode & 0o077));
  details = JSON.parse(readFileSync(ready, 'utf8'));
  const { host, origin, launch, ca_pem: ca } = details;
  assert(/^[a-z0-9-]+\.localhost$/.test(host) && details.port === port);
  assert(origin === 'https://' + host + ':' + port && details.alias === 'local-fixture');
  assert(launch.startsWith(origin + '/#login=') && /^[a-f0-9]{64}$/.test(launch.split('=')[1]));
  return { host, port, ca };
}

export async function login(context) {
  tab = await context.newPage();
  tab.setDefaultTimeout(10000);
  const response = await tab.goto(details.launch);
  assert(response.status() === 200);
  await tab.locator('[aria-label="Sign out"]').first().waitFor();
  assert(tab.url() === details.origin + '/');
  await check();
}

export async function check() {
  assert(child.exitCode === null && !tab.isClosed());
  const local = await tab.evaluate(async () => {
    const response = await fetch('/api/state', { cache: 'no-store' });
    if (!response.ok || !isSecureContext || document.cookie) return false;
    const state = await response.json();
    return !state.capabilities.remote && state.workspaces.length === 0 &&
      state.account.alias === 'local-fixture' && state.account.login === 'local-fixture';
  });
  assert(local);
  const cookies = await tab.context().cookies(details.origin);
  assert(cookies.length === 1);
  const [cookie] = cookies;
  assert(cookie.name === '__Host-parcela-session' && cookie.domain === details.host &&
    cookie.httpOnly && cookie.secure && cookie.sameSite === 'Strict' && cookie.path === '/');
  session ??= cookie.value;
  assert(cookie.value === session);
}

export async function stop() {
  if (!child) return;
  rmSync(ready, { force: true });
  const kill = setTimeout(() => child.kill('SIGKILL'), 4000);
  const code = await exit;
  clearTimeout(kill);
  assert(code === 0);
}
