// Node 24+, no npm dependencies. Usage: node scripts/check-native.mjs PATH_TO_EXAMPLE
// Keep both backends up. Only the Rust route table changes during this test.
import assert from 'node:assert/strict';
import { budgets, transfer } from './native/budgets.mjs';
import { endpoint, matrix, grants } from './native/matrix.mjs';
import { spawn } from 'node:child_process';
import { createHash, randomBytes } from 'node:crypto';
import { once } from 'node:events';
import { mkdtempSync, readFileSync, rmSync } from 'node:fs';
import { createServer } from 'node:http';
import { connect as http2 } from 'node:http2';
import { get } from 'node:https';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';
import { connect as tls } from 'node:tls';

assert.equal(process.argv.length, 3, 'Usage: node scripts/check-native.mjs PATH_TO_EXAMPLE');
const binary = resolve(process.argv[2]);
const A = 'alpha.localhost';
const B = 'beta.localhost';
const ip = '127.0.0.1';
const cycles = 100;
const sockets = new Set();
const servers = [];
const streams = new Map();
let child, session, edgePort, ca;
let sequence = 0;

function track(socket) {
  sockets.add(socket);
  socket.once('close', () => sockets.delete(socket));
  return socket;
}

async function within(ms, label, action) {
  let timer;
  try {
    const deadline = new Promise((_, reject) => {
      timer = setTimeout(() => reject(new Error(`${label} timed out after ${ms} ms`)), ms);
    });
    return await Promise.race([action, deadline]);
  } finally {
    clearTimeout(timer);
  }
}

function accept(key) {
  return createHash('sha1').update(key + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
}

async function listen(server, port = 0) {
  server.listen(port, ip);
  await once(server, 'listening');
  return server.address().port;
}

async function backend(name) {
  const server = createServer((req, res) => {
    // openPending observes these requests while the backend withholds headers.
    if (req.url === '/upload' || req.url === '/pending') return;
    if (req.url.startsWith('/headers/')) {
      res.setHeader('Set-Cookie', [
        'theme=mint', 'parcela_device=reserved', 'shared=yes; Domain=localhost', 'lang=en',
      ]);
      res.end(JSON.stringify({ url: req.url, headers: req.headers }));
      return;
    }
    if (transfer(req, res) || endpoint(req, res)) return;
    if (req.url !== '/events') {
      res.end(name);
      return;
    }
    streams.set(name, res);
    res.writeHead(200, { 'Content-Type': 'text/event-stream' });
    res.write('data: ' + name + '\n\n');
  });
  server.on('connection', track);
  server.on('upgrade', (req, socket) => {
    const token = req.url === '/invalid-upgrade' ? 'invalid' : accept(req.headers['sec-websocket-key']);
    socket.write('HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\n' +
      'Upgrade: websocket\r\nSec-WebSocket-Accept: ' + token + '\r\n\r\n');
    socket.on('end', () => socket.destroy());
    // Our only data frames are masked pings with a four-byte sequence number.
    // Read whole frames even when TCP splits or coalesces writes.
    socket.on('readable', () => {
      let frame;
      while ((frame = socket.read(10)) !== null) {
        if (frame[0] !== 0x89 || frame[1] !== 0x84) return socket.destroy();
        const pong = Buffer.alloc(6);
        pong[0] = 0x8a;
        pong[1] = 4;
        pong.writeUInt32BE((frame.readUInt32BE(2) ^ frame.readUInt32BE(6)) >>> 0, 2);
        socket.write(pong);
      }
    });
  });
  servers.push(server);
  await listen(server);
  return server;
}

async function expectBytes(stream, expected) {
  const size = Buffer.byteLength(expected);
  let bytes;
  while ((bytes = stream.read(size)) === null) {
    assert(!stream.destroyed && !stream.readableEnded, 'stream closed before the expected bytes');
    await once(stream, 'readable');
  }
  assert.deepEqual(bytes, Buffer.from(expected));
}

function options(name) {
  return { host: ip, port: edgePort, servername: name, ca, agent: false, ALPNProtocols: ['http/1.1'] };
}

function authority(name) {
  return name + ':' + edgePort;
}

async function http1(name, status, host = authority(name), path = '/') {
  const req = get({ ...options(name), path, headers: { host } });
  const [res] = await once(req, 'response');
  assert.equal(res.socket.alpnProtocol, 'http/1.1');
  assert.equal(res.statusCode, status, 'HTTP/1.1 ' + host);
  if (path === '/events') return res;
  const body = await text(res);
  if (status === 200) assert.equal(body, name);
}

async function forwardedMetadata() {
  const path = '/headers/a%2Fb?one=1&one=2';
  const req = get({ ...options(A), path, headers: {
    Host: authority(A), 'X-Forwarded-Host': B, 'X-Forwarded-Proto': 'http',
    'X-Parcela-Access': 'local', Cookie: 'theme=mint; parcela_device=reserved',
  } });
  const [res] = await once(req, 'response');
  assert.equal(res.statusCode, 200);
  const { url, headers } = JSON.parse(await text(res));
  assert.equal(url, path);
  assert.equal(headers.host, authority(A));
  assert.equal(headers['x-forwarded-host'], authority(A));
  assert.equal(headers['x-forwarded-proto'], 'https');
  assert.equal(headers['x-forwarded-for'], ip);
  assert.equal(headers['x-parcela-access'], undefined);
  assert.equal(headers.cookie, 'theme=mint');
  assert.deepEqual(res.headers['set-cookie'], ['theme=mint', 'lang=en']);
}

async function h2(status, host = authority(B), path = '/') {
  const req = session.request({ ':path': path, ':authority': host });
  req.end();
  const [headers] = await once(req, 'response');
  assert.equal(headers[':status'], status, 'HTTP/2 ' + host);
  if (path === '/events') return req;
  const body = await text(req);
  if (status === 200) assert.equal(body, B);
}

async function websocket(name, origin = 'https://' + authority(name), cookie) {
  const key = randomBytes(16).toString('base64');
  const headers = { Host: authority(name), Connection: 'Upgrade', Upgrade: 'websocket',
    'Sec-WebSocket-Key': key, 'Sec-WebSocket-Version': '13' };
  if (origin) headers.Origin = origin;
  if (cookie) headers.Cookie = cookie;
  const req = get({ ...options(name), headers });
  req.once('response', res => req.destroy(new Error('WebSocket upgrade returned ' + res.statusCode)));
  const [res, socket] = await once(req, 'upgrade');
  assert.equal(res.statusCode, 101);
  assert.equal(res.headers['sec-websocket-accept'], accept(key));
  return track(socket);
}

async function ping(socket) {
  const id = ++sequence;
  const frame = Buffer.alloc(10);
  frame[0] = 0x89;
  frame[1] = 0x84;
  randomBytes(4).copy(frame, 2);
  frame.writeUInt32BE((id ^ frame.readUInt32BE(2)) >>> 0, 6);
  socket.write(frame);
  const expected = Buffer.alloc(6);
  expected[0] = 0x8a;
  expected[1] = 4;
  expected.writeUInt32BE(id, 2);
  await expectBytes(socket, expected);
}

async function openStreams(name) {
  const ws = await websocket(name);
  const events = name === A ? await http1(A, 200, authority(A), '/events') : await h2(200, authority(B), '/events');
  await expectBytes(events, 'data: ' + name + '\n\n');
  const upstream = streams.get(name);
  return {
    async check() {
      await ping(ws);
      const event = 'data: ' + sequence + '\n\n';
      upstream.write(event);
      await expectBytes(events, event);
    },
    async closed() {
      await Promise.all([ws, events, upstream].map(stream => {
        assert(!stream.destroyed, name + ' closed before withdrawal');
        // A cancelled HTTP/2 stream can reset. Its parent session must stay live.
        stream.on('error', () => {});
        stream.resume?.();
        return new Promise(resolve => stream.once('close', resolve));
      }));
    },
  };
}

async function openPending(server, method, path) {
  const incoming = once(server, 'request');
  const client = session.request({ ':method': method, ':path': path, ':authority': authority(B) });
  const upload = method === 'POST';
  if (upload) client.write('first chunk');
  else client.end();
  const [req, res] = await incoming;
  assert.equal(req.url, path);
  assert.equal(req.method, method);
  if (upload) {
    await expectBytes(req, 'first chunk');
    client.write('second chunk');
    await expectBytes(req, 'second chunk');
  } else {
    assert.equal(await text(req), '');
  }
  return async () => {
    // A complete GET can emit request 'close' while the backend still has work.
    // Wait for the TCP socket itself, leaving the upload open until it closes.
    assert.equal(req.complete, !upload);
    assert(!req.socket.destroyed && !res.headersSent, path + ' ended before withdrawal');
    const closed = new Promise(resolve => req.socket.once('close', resolve));
    const [[headers]] = await Promise.all([once(client, 'response'), closed]);
    assert.equal(headers[':status'], 503, path);
    if (upload) client.end();
    await text(client);
  };
}

async function test(dir) {
  const alphaPort = (await backend(A)).address().port;
  const beta = await backend(B);
  const betaPort = beta.address().port;
  const reservation = createServer();
  edgePort = await listen(reservation);
  await new Promise(resolve => reservation.close(resolve));
  child = spawn(binary, [edgePort, alphaPort, betaPort].map(String), {
    cwd: dir, stdio: ['pipe', 'pipe', 'inherit'], env: { PATH: dir, HOME: dir, TMPDIR: dir, PARCELA_NO_TRUST: '1' },
  });
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  await once(child, 'spawn');
  assert.equal((await lines.next()).value, 'ready');
  ca = readFileSync(join(dir, 'ca.pem'));
  const update = async (command, expected) => {
    child.stdin.write(command + '\n');
    assert.equal((await lines.next()).value, expected, command);
  };

  if (process.env.PARCELA_TEST_BUDGETS === '1') {
    await budgets({ options, authority, alpha: A, beta: B, alphaPort, update, pid: child.pid, within });
    return;
  }
  const unknown = track(tls(options('unknown.localhost')));
  // An unexpected certificate rejected by our client is not a refusal by the edge.
  await assert.rejects(once(unknown, 'secureConnect'), err =>
    err.code === 'ECONNRESET' || /ALERT/.test(err.code));
  await update('add-a', 'added');
  await http1(A, 200);
  await forwardedMetadata();
  await http1(A, 421, authority(B));
  await http1(A, 421, A + ':' + betaPort);
  await http1(B, 503);
  session = http2('https://' + authority(B), {
    createConnection: () => track(tls({ ...options(B), ALPNProtocols: ['h2'] })),
  });
  await once(session, 'connect');
  assert.equal(session.alpnProtocol, 'h2');
  await h2(503);
  await h2(421, authority(A));
  await h2(421, B + ':' + alphaPort);
  console.log('PASS native TLS, SNI, HTTP/1.1 Host, HTTP/2 authority and listener port');

  for (const origin of ['https://' + authority(B), null]) {
    await assert.rejects(websocket(A, origin), { message: 'WebSocket upgrade returned 403' });
  }
  const primary = await openStreams(A);
  console.log('PASS WebSocket accepted a matching Origin and refused mismatched and missing origins');
  await primary.check();
  await update('add-a', 'conflict');
  await primary.check();
  for (let cycle = 1; cycle <= cycles; cycle++) {
    await update('add-b', 'added');
    await Promise.all([http1(B, 200), h2(200), primary.check()]);
    const preview = await openStreams(B);
    const uploadClosed = await within(2000, 'stream upload', openPending(beta, 'POST', '/upload'));
    const pendingClosed = await within(2000, 'pending headers', openPending(beta, 'GET', '/pending'));
    await preview.check();
    await within(2000, 'withdraw B in cycle ' + cycle, Promise.all([
      preview.closed(), uploadClosed(), pendingClosed(), update('drop-b', 'removed'),
    ]));
    await Promise.all([http1(B, 503), h2(503), primary.check()]);
  }
  await within(2000, 'withdraw A', Promise.all([primary.closed(), update('drop-a', 'removed')]));
  await http1(A, 503);
  assert.equal(sequence, 3 * cycles + 2);
  console.log(`PASS ${cycles} cycles, ${sequence} acknowledged pings and SSE events, no WSS or HTTP/2 reconnects`);
  console.log('PASS withdrawal closed upstream sockets for streaming uploads and pending response headers');
  await update('add-a', 'added');
  await update('add-b', 'added');
  await matrix({ options, authority, session, primary: A, secondary: B });
  await update('drop-b', 'removed');
  await update('drop-a', 'removed');
  await grants({ update, session, secondary: B, authority, websocket, ping, within, server: beta, options });
  console.log('PASS duplicate claim rejected, only withdrawn routes lost their WSS and SSE streams');
}

const dir = mkdtempSync(join(tmpdir(), 'parcela-native-'));
try {
  const interrupted = new Promise((_, reject) => {
    for (const signal of ['SIGTERM', 'SIGINT']) {
      process.once(signal, () => reject(new Error(signal)));
    }
  });
  await within(process.env.PARCELA_TEST_BUDGETS === '1' ? 180_000 : 60_000, 'native ingress', Promise.race([interrupted, test(dir)]));
  const exit = once(child, 'exit');
  child.stdin.end('exit\n');
  const [code] = await within(3000, 'edge exit', exit);
  assert.equal(code, 0);
} finally {
  session?.destroy();
  for (const socket of sockets) socket.destroy();
  await Promise.all(servers.map(server => new Promise(resolve => server.close(resolve))));
  if (child?.pid && child.exitCode === null && child.signalCode === null) {
    child.kill('SIGKILL');
    await once(child, 'exit');
  }
  rmSync(dir, { recursive: true, force: true });
}
