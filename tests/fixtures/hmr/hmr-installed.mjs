// N2. Check one document, socket, SSE stream and H2 connection through
// 100 separate supervisor starts and stops in another login.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFileSync, writeFileSync } from 'node:fs';
import { connect } from 'node:http2';
import { text } from 'node:stream/consumers';
import { setTimeout as delay } from 'node:timers/promises';

export function source(version) {
  return `document.querySelector("main").textContent = "revision ${version}";\n` +
    'if (import.meta.hot) import.meta.hot.accept();\n';
}

async function observe(context, origin) {
  const app = await context.newPage();
  const sockets = [], errors = [];
  let documents = 0;
  app.on('websocket', socket => sockets.push(socket));
  app.on('pageerror', e => errors.push(e.message));
  app.on('framenavigated', frame => { if (frame === app.mainFrame()) documents++; });
  assert.equal((await app.goto(origin)).status(), 200);
  const main = app.locator('main');
  await app.getByText('revision 1').waitFor();
  const original = await main.elementHandle();
  await app.evaluate(() => {
    const events = new EventSource('/events');
    window.stream = { opens: 0, last: 0, errors: 0 };
    events.onopen = () => stream.opens++;
    events.onerror = () => stream.errors++;
    events.onmessage = e => { if (Number(e.data) !== ++stream.last) stream.errors++; };
  });
  await app.waitForFunction(() => stream.last > 0);
  let last = 0;
  return {
    app, peer: await context.newPage(),
    async check(version) {
      await app.waitForFunction(value => document.querySelector('main').textContent === value, 'revision ' + version);
      assert(await original.evaluate(el => el === document.querySelector('main')));
      assert.equal(documents, 1, 'the Vite document reloaded');
      assert.equal(sockets.length, 1, 'Vite WebSocket reconnected');
      assert.equal(new URL(sockets[0].url()).origin, origin.replace('https:', 'wss:'));
      assert(!sockets[0].isClosed(), 'Vite WebSocket closed');
      assert.deepEqual(errors, []);
      await app.waitForFunction(previous => stream.last > previous, last);
      const stream = await app.evaluate(() => window.stream);
      assert.equal(stream.errors, 0);
      assert.equal(stream.opens, 1);
      last = stream.last;
    },
  };
}

// The supervised service PID is Parcela's guard. The backend runs its
// command as the child of that guard.
function assertOwner(app, workspace) {
  const status = readFileSync('/proc/' + app.pid + '/status', 'utf8');
  assert.equal(Number(status.match(/^PPid:\s+(\d+)/m)[1]), workspace.services[0].pid);
  assert.equal(Number(status.match(/^Uid:\s+(\d+)/m)[1]), app.uid);
}

export async function churn(browsers, a, project, ca, next) {
  const origin = a.endpoints[0].url;
  const samples = await Promise.all(browsers.map(browser => observe(browser.context, origin)));
  const session = connect(origin, { ca: readFileSync(ca), family: 4, lookup: (_, options, cb) => cb(null, '127.0.0.1', 4) });
  await once(session, 'connect');
  assert.equal(session.alpnProtocol, 'h2');
  assert(session.socket.authorized);
  assert.equal(session.socket.getPeerCertificate().subjectaltname, 'DNS:' + new URL(origin).hostname);
  let edits = 0;
  async function edit(version) {
    await delay(120); // Let Vite's watcher settle between adjacent saves.
    writeFileSync(project + '/main.js', source(version));
    await Promise.all(samples.map(s => s.check(version)));
    edits++;
  }
  let bob;
  const runs = new Set();
  try {
    await edit(2);
    const start = performance.now();
    for (let i = 1; i <= 100; i++) {
      const b = await next('bob up');
      bob ??= b;
      assert(b.active && b.ready);
      assert.equal(b.workspace, bob.workspace);
      assert.notEqual(b.workspace, a.workspace);
      assert(!runs.has(b.run));
      runs.add(b.run);
      const other = b.endpoints[0].url;
      assert.equal(other, bob.endpoints[0].url);
      assert.notEqual(other, origin);
      for (const { peer } of samples) {
        const response = await peer.goto(other + '/?up=' + i);
        assert.equal(response.status(), 200);
        const result = await response.json();
        assertOwner(result, b);
        assert.equal(result.url, other);
        assert.notEqual(result.uid, process.getuid());
      }
      if (i % 10 === 0) await edit(i + 2);
      const stopped = await next('bob down');
      assert.equal(stopped.state, 'stopped');
      for (const { peer } of samples) {
        const response = await peer.evaluate(async cycle => {
          const res = await fetch('/?down=' + cycle, { cache: 'no-store' });
          return { status: res.status, cache: res.headers.get('cache-control') };
        }, i);
        assert.equal(response.status, 503);
        assert.match(response.cache, /no-store/);
      }
      const req = session.request({ ':path': '/who' });
      const [headers] = await once(req, 'response');
      assert.equal(headers[':status'], 200);
      const who = JSON.parse(await text(req));
      assert.equal(who.uid, process.getuid());
      assertOwner(who, a);
      assert.equal(who.host, new URL(origin).host);
      if (i % 25 === 0) console.log('B cycles completed', i);
    }
    await edit(103);
    assert.equal(edits, 12);
    const seconds = ((performance.now() - start) / 1000).toFixed(1);
    console.log('PASS N2 100 starts and stops in', seconds, 's. Both browsers applied 12 edits. No reload, WSS, SSE or H2 reconnect');
  } finally {
    session.close();
    await Promise.all(samples.flatMap(({ app, peer }) => [app.close(), peer.close()]));
  }
}
