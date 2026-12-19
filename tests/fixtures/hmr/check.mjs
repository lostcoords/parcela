// N2 browser probe. Use the same listener as the wire tests and a real Vite server.
// Hold one browser document and WebSocket session while the other route changes.
import assert from 'node:assert/strict';
import { spawn } from 'node:child_process';
import { once } from 'node:events';
import { setTimeout as delay } from 'node:timers/promises';
import { mkdir, mkdtemp, readFile, rm, writeFile } from 'node:fs/promises';
import { createServer as httpServer } from 'node:http';
import { get } from 'node:https';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';
import { createServer as viteServer } from 'vite';
import { browser } from './browser.mjs';

assert.equal(process.argv.length, 3, 'Supply the path to the native-ingress example');
const executable = resolve(process.argv[2]);
const dir = await mkdtemp(join(tmpdir(), 'parcela-hmr-'));
const root = join(dir, 'app');
const alpha = 'alpha.localhost';
const beta = 'beta.localhost';
const ip = '127.0.0.1';
const cycles = 100;
let edge, vite, context;
const hold = httpServer();
const b = httpServer((req, res) => res.end('beta'));

async function listen(server) {
  server.listen(0, ip);
  await once(server, 'listening');
  return server.address().port;
}

function moduleSource(version) {
  return `document.querySelector("main").textContent = "revision ${version}";\n` +
    'if (import.meta.hot) import.meta.hot.accept();\n';
}

async function test() {
  const bPort = await listen(b);
  const edgePort = await listen(hold);
  await mkdir(root);
  await writeFile(join(root, 'index.html'), '<!doctype html><main></main><script type="module" src="/main.js"></script>');
  await writeFile(join(root, 'main.js'), moduleSource(1));
  const aPort = await freePort();
  vite = await viteServer({ root, configFile: false, envFile: false, logLevel: 'error',
    cacheDir: join(dir, 'vite-cache'),
    server: { host: ip, port: aPort, allowedHosts: [alpha], strictPort: true },
  });
  await vite.listen();
  assert.equal(vite.httpServer.address().port, aPort);
  await new Promise(resolve => hold.close(resolve));
  edge = spawn(executable, [edgePort, aPort, bPort].map(String), {
    cwd: dir, stdio: ['pipe', 'pipe', 'inherit'], env: { HOME: dir, PATH: dir, PARCELA_NO_TRUST: '1' },
  });
  const lines = createInterface({ input: edge.stdout })[Symbol.asyncIterator]();
  const command = async (name, expected) => {
    if (name) edge.stdin.write(name + '\n');
    assert.equal((await lines.next()).value, expected, name);
  };
  await command(null, 'ready');
  const path = join(dir, 'ca.pem');
  const ca = await readFile(path);
  await command('add-a', 'added');
  context = await browser(dir, path);
  const page = await context.newPage();
  const sockets = [], closed = [], errors = [];
  let edits = 0, navigations = 0;
  page.on('framenavigated', frame => { if (frame === page.mainFrame()) navigations++; });
  const files = [];
  vite.watcher.on('change', path => files.push(path));
  const messages = [];
  page.on('console', event => messages.push(event.text().replace(/[?].*/g, '')));
  page.on('websocket', socket => {
    sockets.push(socket);
    socket.on('close', () => closed.push(socket));
  });
  page.on('pageerror', e => errors.push(e.message));
  const origin = 'https://' + alpha + ':' + edgePort;
  const res = await page.goto(origin);
  assert.equal(res.status(), 200);
  const main = page.locator('main');
  await page.waitForFunction(() => document.querySelector('main').textContent === 'revision 1');
  const original = await main.elementHandle();
  assert.equal(sockets.length, 1);
  assert.equal(new URL(sockets[0].url()).origin, 'wss://' + alpha + ':' + edgePort);
  async function update(version) {
    // Don't alias two Vite watcher notifications for the same file.
    await delay(100);
    await writeFile(join(root, 'main.js'), moduleSource(version));
    await page.waitForFunction(value => document.querySelector('main').textContent === value,
      'revision ' + version, { timeout: 5000 }).catch(e => {
      console.error({ version, changes: files.length, edits, closed: closed.length, errors, messages });
      throw e;
    });
    edits++;
    assert(await original.evaluate(el => el === document.querySelector('main')));
    assert.deepEqual(errors, []);
    assert.equal(sockets.length, 1, 'HMR reconnected');
    assert.equal(closed.length, 0, 'HMR disconnected');
  }
  async function probe(status) {
    const req = get({ host: ip, port: edgePort, servername: beta, ca,
      headers: { Host: beta + ':' + edgePort }, agent: false });
    const [resp] = await once(req, 'response');
    assert.equal(resp.statusCode, status);
    if (status === 200) assert.equal(await text(resp), 'beta');
    else await text(resp);
  }
  await update(2);
  for (let i = 1; i <= cycles; i++) {
    await command('add-b', 'added');
    await probe(200);
    if (i % 10 === 0) await update(i + 2);
    await command('drop-b', 'removed');
    await probe(503);
  }
  await update(cycles + 3);
  assert.equal(navigations, 1, 'document reloaded');
  assert.equal(edits, 12);
  console.log(JSON.stringify({ browser: context.browser().version(), cycles, hmrEdits: edits,
    webSockets: sockets.length, disconnects: closed.length, reloads: navigations - 1 }));
}

async function freePort() {
  const server = httpServer();
  const port = await listen(server);
  await new Promise(resolve => server.close(resolve));
  return port;
}

try {
  await test();
} finally {
  await context?.close();
  if (edge?.pid && edge.exitCode === null && edge.signalCode === null) {
    const done = once(edge, 'exit');
    edge.stdin.end('exit\n');
    const timer = setTimeout(() => edge.kill('SIGKILL'), 3000);
    await done;
    clearTimeout(timer);
  }
  if (hold.listening) hold.close();
  await vite?.close();
  b.closeAllConnections();
  await new Promise(resolve => b.close(resolve));
  await rm(dir, { recursive: true, force: true });
}
