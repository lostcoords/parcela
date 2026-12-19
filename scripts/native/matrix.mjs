// Protocol cases shared by the fixed backend driver and the supervised rig.
import assert from 'node:assert/strict';
import { once } from 'node:events';
import { request as https } from 'node:https';
import { connect as tls } from 'node:tls';
import { text } from 'node:stream/consumers';
import { setTimeout as delay } from 'node:timers/promises';
import { gzipSync } from 'node:zlib';

const html = '<!doctype html><title>original</title><main>no injection</main>';
const etag = '"original"';

export function endpoint(req, res) {
  switch (req.url) {
    case '/reset':
      req.socket.destroy();
      break;
    case '/early':
      res.writeEarlyHints({ link: '</asset.css>; rel=preload; as=style' });
      res.end('final');
      break;
    case '/document':
      res.setHeader('Content-Type', 'text/html');
      res.setHeader('Content-Security-Policy', "default-src 'none'");
      res.setHeader('ETag', etag);
      res.setHeader('Cache-Control', 'public, max-age=60');
      res.setHeader('Vary', 'Accept-Encoding');
      if (req.headers['if-none-match'] === etag) {
        res.writeHead(304);
        res.end();
      } else if (req.headers.range === 'bytes=0-4') {
        res.writeHead(206, { 'Content-Range': 'bytes 0-4/' + html.length });
        res.end(html.slice(0, 5));
      } else if (req.headers['accept-encoding'] === 'gzip') {
        res.setHeader('Content-Encoding', 'gzip');
        res.end(gzipSync(html));
      } else {
        res.setHeader('Content-Length', String(html.length));
        res.end(html);
      }
      break;
    case '/next':
      res.writeHead(308, { Location: '/there%2Fhere?q=two+words' });
      res.end();
      break;
    case '/empty':
      res.writeHead(204);
      res.end();
      break;
    case '/request-trailer':
      req.on('end', () => res.end(req.trailers['server-timing'] || 'absent'));
      req.resume();
      break;
    case '/echo':
      void text(req).then(value => res.end(value), () => res.destroy());
      break;
    case '/trailers':
      res.writeHead(200, { Trailer: 'Server-Timing, Set-Cookie, X-Parcela-Route' });
      res.write('part one');
      res.addTrailers({ 'Server-Timing': 'db;dur=7', 'Set-Cookie': 'bad=yes', 'X-Parcela-Route': 'forged' });
      res.end();
      break;
    case '/stalled':
      res.writeHead(200, { 'Content-Type': 'text/event-stream' });
      res.write('data: held\n\n');
      break;
    case '/event-id':
      res.end(req.headers['last-event-id']);
      break;
    default:
      return false;
  }
  return true;
}

export async function matrix({ options, authority, session, primary, secondary }) {
  const host = authority(primary);
  let cases = 0;
  async function request(path, { method = 'GET', headers = {}, send } = {}) {
    const req = https({ ...options(primary), path, method, headers: { Host: host, ...headers } });
    req.setTimeout(7000, () => req.destroy(new Error('request timed out')));
    const response = once(req, 'response');
    if (send) await send(req);
    else req.end();
    const [res] = await response;
    const chunks = [];
    for await (const chunk of res) chunks.push(chunk);
    cases++;
    return { status: res.statusCode, headers: res.headers, body: Buffer.concat(chunks), trailers: res.trailers };
  }
  const plain = await request('/document', { headers: { 'Sec-Fetch-Dest': 'document' } });
  assert.equal(plain.status, 200);
  assert.equal(plain.body.toString(), html);
  assert.equal(plain.headers.etag, etag);
  assert.equal(plain.headers['content-security-policy'], "default-src 'none'");
  assert.equal(plain.headers['cache-control'], 'public, max-age=60');
  assert.equal(plain.headers.vary, 'Accept-Encoding');
  const compressed = await request('/document', { headers: { 'Accept-Encoding': 'gzip' } });
  assert.deepEqual(compressed.body, gzipSync(html));
  const range = await request('/document', { headers: { Range: 'bytes=0-4' } });
  assert.equal(range.status, 206);
  assert.equal(range.headers['content-range'], 'bytes 0-4/' + html.length);
  assert.equal(range.body.toString(), html.slice(0, 5));
  const cached = await request('/document', { headers: { 'If-None-Match': etag } });
  assert.equal(cached.status, 304);
  assert.equal(cached.body.length, 0);
  const head = await request('/document', { method: 'HEAD' });
  assert.equal(head.headers['content-length'], String(html.length));
  assert.equal(head.body.length, 0);
  const moved = await request('/next');
  assert.equal(moved.status, 308);
  assert.equal(moved.headers.location, '/there%2Fhere?q=two+words');
  assert.equal((await request('/empty')).status, 204);
  const reserved = await request('/_parcela/unavailable', { method: 'HEAD' });
  assert.equal(reserved.status, 204);
  assert.match(reserved.headers['cache-control'], /no-store/);
  assert.equal((await request('/_parcela/logs')).status, 404);
  assert.equal((await request('/reset')).status, 502);
  assert.equal((await request('/pending')).status, 504);
  const continued = await request('/echo', { method: 'POST', headers: { Expect: '100-continue' },
    async send(req) {
      const waiting = once(req, 'continue');
      req.flushHeaders();
      await waiting;
      req.write('slow');
      // Deliberately longer than the fixture's response-header deadline.
      await delay(2150);
      req.end(' upload');
    },
  });
  assert.equal(continued.status, 200);
  assert.equal(continued.body.toString(), 'slow upload');
  const getBody = await request('/echo', {
    method: 'GET', headers: { 'Transfer-Encoding': 'chunked' },
    send(req) { req.end('nonempty GET'); },
  });
  assert.equal(getBody.body.toString(), 'nonempty GET');
  const earlyHints = [];
  const h1Hint = await request('/early', { send(req) {
    req.on('information', info => earlyHints.push(info));
    req.end();
  } });
  assert.equal(h1Hint.body.toString(), 'final');
  assert.equal(earlyHints[0]?.statusCode, 103);
  assert.equal(earlyHints[0].headers.link, '</asset.css>; rel=preload; as=style');
  const events = await request('/event-id', { headers: { 'Last-Event-ID': '171008' } });
  assert.equal(events.body.toString(), '171008');
  const trailers = await request('/trailers', { headers: { TE: 'trailers' } });
  assert.deepEqual(trailers.trailers, { 'server-timing': 'db;dur=7' });
  const invalidUpgrade = await request('/invalid-upgrade', { headers: {
    Connection: 'Upgrade', Upgrade: 'websocket', Origin: 'https://' + host,
    'Sec-WebSocket-Version': '13', 'Sec-WebSocket-Key': 'dGhlIHNhbXBsZSBub25jZQ==',
  } });
  assert.equal(invalidUpgrade.status, 502);
  async function raw(target, fields, status, tail = '') {
    const socket = tls(options(primary));
    try {
      await once(socket, 'secureConnect');
      socket.setTimeout(4000, () => socket.destroy(new Error('raw request timeout')));
      socket.write('GET ' + target + ' HTTP/1.1\r\nHost: ' + host +
        '\r\nConnection: close\r\n' + fields + '\r\n' + tail);
      const bytes = await text(socket);
      assert.equal(Number(bytes.split(' ')[1]), status, target + ' ' + fields);
      cases++;
    } finally { socket.destroy(); }
  }
  await raw('https://' + host + '/document', '', 400);
  await raw('/', 'Content-Length: 0\r\nContent-Length: 0\r\n', 400);
  await raw('/', 'Transfer-Encoding: chunked\r\nContent-Length: 0\r\n', 400, '0\r\n\r\n');
  await raw('/', 'Content-Length: 0\r\nTransfer-Encoding: chunked\r\n', 400, '0\r\n\r\n');
  await raw('/', 'Connection: Authorization\r\n', 400);
  await raw('/', 'Host: ' + host + '\r\n', 400);
  const h2Get = session.request({ ':path': '/echo', ':authority': authority(secondary) }, { endStream: false });
  h2Get.end('nonempty H2 GET');
  assert.equal(await text(h2Get), 'nonempty H2 GET');
  cases++;
  const wait = session.request({ ':path': '/echo', ':authority': authority(secondary),
    ':method': 'POST', expect: '100-continue' }, { endStream: false });
  const [interim] = await Promise.race([once(wait, 'headers'), delay(1500, [], { ref: false })]);
  assert.equal(interim?.[':status'], 100);
  wait.end('h2 continue');
  assert.equal(await text(wait), 'h2 continue');
  cases++;
  const requestTrailer = session.request({ ':method': 'POST', ':path': '/request-trailer',
    ':authority': authority(secondary) }, { waitForTrailers: true });
  requestTrailer.on('wantTrailers', () => requestTrailer.sendTrailers({ 'server-timing': 'db;dur=3' }));
  requestTrailer.end('body');
  assert.equal(await text(requestTrailer), 'db;dur=3');
  cases++;
  const hints = [];
  const early = session.request({ ':path': '/early', ':authority': authority(secondary) });
  early.on('headers', h => hints.push(h));
  early.end();
  assert.equal(await text(early), 'final');
  assert.equal(hints.length, 1);
  assert.equal(hints[0][':status'], 103);
  assert.equal(hints[0].link, '</asset.css>; rel=preload; as=style');
  cases++;
  console.log('PASS ' + cases + ' HTTP cases, including unchanged bytes, framing, 100, 103, trailers and slow upload');
}

export async function grants({ update, session, secondary, authority, websocket, ping, within, server, options }) {
  const name = authority(secondary);
  const cookie = n => '__Host-parcela-access=' + String(n).padStart(32, '0');
  const headers = (path, n) => ({ ':path': path, ':authority': name, ...(n == null ? {} : {
    cookie: 'ordinary=value; ' + cookie(n),
  }) });
  await update('pair-b', 'paired');
  async function check(n, expected, extra = {}) {
    const req = session.request({ ...headers('/headers/check', n), ...extra });
    req.end();
    const [res] = await once(req, 'response');
    assert.equal(res[':status'], expected);
    assert.match(res['cache-control'], /no-store/);
    const body = await text(req);
    if (expected === 200) assert.equal(JSON.parse(body).headers.cookie, 'ordinary=value');
  }
  await check(null, 403);
  await check(0, 403, { cookie: cookie(0) + '; ' + cookie(1) });
  await check(0, 200);
  await check(1, 200);
  const wss = await websocket(secondary, 'https://' + name, cookie(0));
  const other = await websocket(secondary, 'https://' + name, cookie(1));
  const watching = session.request(headers('/stalled', 1));
  watching.end();
  const [watch] = await once(watching, 'response');
  assert.equal(watch[':status'], 200);
  const changeWindow = value => new Promise((resolve, reject) =>
    session.settings({ initialWindowSize: value }, err => err ? reject(err) : resolve()));
  await changeWindow(0);
  const stalledIncoming = once(server, 'request');
  const stalled = session.request(headers('/stalled', 0));
  stalled.end();
  assert.equal((await once(stalled, 'response'))[0][':status'], 200);
  const [blocked] = await stalledIncoming;
  assert.equal(blocked.url, '/stalled');
  assert.equal(stalled.state.localWindowSize, 0);
  assert.equal(stalled.readableLength, 0);
  const closed = stream => new Promise(resolve => {
    stream.on('error', () => {});
    stream.once('close', resolve);
  });
  const incoming = once(server, 'request');
  const slow = https({ ...options(secondary), path: '/large/download', headers: { Host: name, Cookie: cookie(0) } });
  slow.end();
  const [slowRequest] = await incoming;
  const [slowResponse] = await once(slow, 'response');
  slowResponse.on('error', () => {});
  slowResponse.pause();
  assert.equal(slowResponse.statusCode, 200);
  await delay(120);
  assert(!slowRequest.socket.destroyed);
  const pending = session.request(headers('/pending', 0));
  const accepted = once(server, 'request');
  pending.end();
  const [upstream] = await accepted;
  assert.equal(upstream.url, '/pending');
  const uploading = once(server, 'request');
  const upload = session.request({ ...headers('/upload', 0), ':method': 'POST' });
  upload.write('still writing');
  const [body] = await uploading;
  assert.equal(body.url, '/upload');
  const finish = async () => {
    const replies = await Promise.all([once(pending, 'response'), once(upload, 'response')]);
    for (const [reply] of replies) assert.equal(reply[':status'], 503);
    upload.end();
    await Promise.all([text(pending), text(upload)]);
  };
  await within(2500, 'browser grant revoke', Promise.all([
    closed(slowRequest.socket), closed(wss), closed(stalled), closed(blocked.socket), closed(upstream.socket), closed(body.socket), finish(),
    update('revoke', 'revoked'),
  ]));
  slowResponse.destroy();
  assert.equal(stalled.rstCode, 8);
  await changeWindow(65535);
  await check(0, 403);
  await check(1, 200);
  await ping(other);
  assert.equal(watching.destroyed, false);
  watching.resume();
  await within(2500, 'withdraw paired route', Promise.all([
    closed(watching), closed(other), update('drop-b', 'removed'),
  ]));
  console.log('PASS grant revocation closed WSS, pending HTTP, zero-window SSE and upload while a second grant remained live');
}
