// N2. Keep Vite HMR, Rails Live, SSE and the original H2 connection through
// 100 supervisor starts and stops in another checkout.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { readFileSync, writeFileSync } from 'node:fs';
import { connect } from 'node:http2';
import { text } from 'node:stream/consumers';
import { setTimeout as delay } from 'node:timers/promises';
import { observeRails } from './rails-installed.mjs';
import { assertOwner, web } from './workspace-installed.mjs';

export function source(version) {
  return `document.querySelector("main").textContent = "revision ${version}";\n` +
    'if (import.meta.hot) import.meta.hot.accept();\n';
}

export async function observe(context, origin) {
  const app = await context.newPage();
  const sockets = [], errors = [];
  const documents = [];
  app.on('websocket', socket => {
    sockets.push(socket);
    socket.on('socketerror', error => {
      // Never include a WebSocket query string or HMR token.
      const reason = error.match(/response code: [0-9]{3}|net::ERR_[A-Z_]+/)?.[0] || 'upgrade failed';
      errors.push(new URL(socket.url()).origin + ' ' + reason);
    });
  });
  app.on('pageerror', e => errors.push(e.message));
  app.on('framenavigated', frame => { if (frame === app.mainFrame()) documents.push(new URL(frame.url()).origin); });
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
    app, sockets, peer: await context.newPage(),
    async check(version) {
      await app.waitForFunction(value => document.querySelector('main').textContent === value, 'revision ' + version);
      assert(await original.evaluate(el => el === document.querySelector('main')));
      assert.deepEqual(documents, [origin], 'unexpected Vite navigations ' + documents);
      const targets = sockets.map(s => new URL(s.url()).origin);
      assert.equal(sockets.length, 1, 'Vite WebSocket attempts ' + targets + ' errors ' + errors);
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

export async function churn(browsers, a, project, ca, { start, stop, sameAccount = false }) {
  const origin = web(a);
  const samples = await Promise.all(browsers.map(browser => observe(browser.context, origin)));
  const rails = a.endpoints.find(e => e.service === 'rails');
  const streams = await Promise.all(browsers.map(browser => observeRails(browser, rails, origin)));
  for (const stream of streams) assertOwner(stream.app, a, 'rails');
  const session = connect(origin, { ca: readFileSync(ca), family: 4, lookup: (_, options, cb) => cb(null, '127.0.0.1', 4) });
  await once(session, 'connect');
  assert.equal(session.alpnProtocol, 'h2');
  assert(session.socket.authorized);
  assert.equal(session.socket.getPeerCertificate().subjectaltname, 'DNS:' + new URL(origin).hostname);
  let vitePid;
  async function checkVite() {
    const req = session.request({ ':path': '/who' });
    const [headers] = await once(req, 'response');
    assert.equal(headers[':status'], 200);
    const who = JSON.parse(await text(req));
    vitePid ??= who.pid;
    assert.equal(who.pid, vitePid);
    assert.equal(who.uid, process.getuid());
    assertOwner(who, a);
    assert.equal(who.host, new URL(origin).host);
  }
  let edits = 0;
  async function edit(version) {
    await delay(120); // Let Vite's watcher settle between adjacent saves.
    writeFileSync(project + '/main.js', source(version));
    await Promise.all(samples.map(s => s.check(version)));
    await Promise.all(streams.map(s => s.check()));
    edits++;
  }
  let first;
  const runs = new Set();
  try {
    await edit(2);
    await checkVite();
    const started = performance.now();
    for (let i = 1; i <= 100; i++) {
      const b = await start();
      first ??= b;
      assert(b.active && b.ready);
      assert.equal(b.workspace, first.workspace);
      assert.notEqual(b.workspace, a.workspace);
      assert(b.run && b.run !== a.run && !runs.has(b.run));
      runs.add(b.run);
      const other = web(b);
      assert.equal(other, web(first));
      assert.notEqual(other, origin);
      await checkVite();
      for (const { peer } of samples) {
        const response = await peer.goto(other + '/?up=' + i);
        assert.equal(response.status(), 200);
        const result = await response.json();
        assertOwner(result, b);
        assert.equal(result.url, other);
        assert.equal(result.uid === process.getuid(), sameAccount);
      }
      if (i % 10 === 0) await edit(i + 2);
      const stopped = await stop(b);
      assert.equal(stopped.workspace, b.workspace);
      assert.equal(stopped.run, b.run);
      assert.equal(stopped.active, false);
      assert.equal(stopped.state, 'stopped');
      for (const { peer } of samples) {
        const response = await peer.evaluate(async cycle => {
          const res = await fetch('/?down=' + cycle, { cache: 'no-store' });
          return { status: res.status, cache: res.headers.get('cache-control') };
        }, i);
        assert.equal(response.status, 503);
        assert.match(response.cache, /no-store/);
      }
      await checkVite();
      if (i % 25 === 0) console.log('B cycles completed', i);
    }
    await edit(103);
    assert.equal(edits, 12);
    for (const stream of streams) assertOwner(stream.app, a, 'rails');
    const seconds = ((performance.now() - started) / 1000).toFixed(1);
    console.log('PASS N2 two uninterrupted Rails Live streams, events per browser:', streams.map(s => s.count).join(', '));
    console.log('PASS N2 100 starts and stops in', seconds, 's. Both browsers applied 12 edits. No reload, WSS, SSE or H2 reconnect');
  } finally {
    session.close();
    await Promise.all(streams.map(s => s.page.close()));
    await Promise.all(samples.flatMap(({ app, peer }) => [app.close(), peer.close()]));
  }
}
