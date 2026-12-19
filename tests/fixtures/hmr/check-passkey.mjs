// Disposable, offline browser proof of the account-side WebAuthn boundary.
// All identities are synthetic. Owner commands never pass through HTTP.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, readFile, rm } from 'node:fs/promises';
import { createServer } from 'node:https';
import { networkInterfaces, tmpdir } from 'node:os';
import { join } from 'node:path';
import { createInterface } from 'node:readline';
import { text } from 'node:stream/consumers';
import { testProfile } from './browser.mjs';

assert.equal(process.platform, 'linux');
assert.equal(process.argv.length, 3, 'Run auth/passkey/check --browser');
assert.deepEqual(Object.keys(networkInterfaces()), ['lo']);
const [inner, outer, count] = (await readFile('/proc/self/uid_map', 'utf8')).trim().split(/\s+/).map(Number);
assert(inner === 0 && outer !== 0 && count === 1);
const host = 'parcela-zzzzzzzzzzzzzzzz.tailfixture.ts.net';
const origin = 'https://' + host;
const dir = await mkdtemp(join(tmpdir(), 'parcela-webauthn-'));
const client = spawn(process.argv[2], [], { cwd: dir, stdio: ['pipe', 'pipe', 'inherit'],
  env: { HOME: dir, PARCELA_CONFIG: '/dev/null', PARCELA_NO_TRUST: '1' } });
const lines = createInterface({ input: client.stdout })[Symbol.asyncIterator]();
async function send(action, fields = {}) {
  client.stdin.write(JSON.stringify({ action, ...fields }) + '\n');
  const result = await lines.next();
  assert(!result.done, 'Passkey driver stopped');
  return JSON.parse(result.value);
}
async function owner(action, fields, accepted = true) {
  const result = await send(action, fields);
  assert.equal(result !== null, accepted, action);
  return result;
}

async function credentials(renew = false) {
  const ssl = (...args) => execFileSync('openssl', args, { cwd: dir, stdio: 'pipe', env: { PATH: process.env.PATH, HOME: dir } });
  const key = ['-newkey', 'ec', '-pkeyopt', 'ec_paramgen_curve:prime256v1', '-nodes'];
  if (!renew) ssl('req', '-x509', ...key, '-keyout', 'ca.key', '-out', 'ca.crt', '-days', '1',
    '-subj', '/CN=Parcela disposable test root', '-addext', 'basicConstraints=critical,CA:true');
  ssl('req', '-new', ...key, '-keyout', 'device.key', '-out', 'device.req', '-subj', '/CN=' + host,
    '-addext', 'subjectAltName=DNS:' + host, '-addext', 'extendedKeyUsage=serverAuth');
  ssl('x509', '-req', '-in', 'device.req', '-CA', 'ca.crt', '-CAkey', 'ca.key', '-CAcreateserial',
    '-copy_extensions', 'copy', '-days', '1', '-out', 'device.crt');
  return { key: await readFile(join(dir, 'device.key')), cert: await readFile(join(dir, 'device.crt')) };
}

let peer = 'mac', session, failCommit = false;
function cookie(header, name) {
  const matches = (header ?? '').split(';').map(pair => pair.trim().split('=')).filter(([key]) => key === name);
  return matches.length === 1 ? matches[0][1] : undefined;
}

async function serve(req, res) {
  const deny = () => res.writeHead(403).end();
  const expected = req.socket.localPort === 443 ? host : host + ':31443';
  res.setHeader('Cache-Control', 'private, no-store');
  res.setHeader('Content-Security-Policy', "default-src 'none'; connect-src 'self'; frame-ancestors 'none'; base-uri 'none'");
  if (req.socket.servername !== host || req.headers.host !== expected) return deny();
  if (req.url === '/' && req.method === 'GET') {
    res.setHeader('x-fixture-leaf', req.socket.getCertificate().fingerprint256);
    res.writeHead(200, { 'Content-Type': 'text/html' }).end('<!doctype html><title>Fixture</title><main>Sign in</main>');
    return;
  }
  if (req.socket.localPort !== 443 || req.method !== 'POST' || req.headers.origin !== origin ||
      req.headers['sec-fetch-site'] !== 'same-origin' || req.headers['content-type'] !== 'application/json' ||
      !(Number(req.headers['content-length']) <= 65536)) return deny();
  if (!['/register', '/bind', '/login', '/assert', '/state'].includes(req.url)) return deny();
  if (req.url === '/state' && (!session || cookie(req.headers.cookie, '__Host-test') !== session)) return deny();
  const credential = JSON.parse(await text(req));
  const reply = await send(req.url.slice(1), { peer, credential, conflict: failCommit, cookie: cookie(req.headers.cookie, '__Host-parcela-ceremony') });
  if (!reply) return deny();
  if (reply.cookie) res.setHeader('Set-Cookie', reply.cookie);
  if (req.url === '/assert') {
    session = randomUUID();
    res.setHeader('Set-Cookie', '__Host-test=' + session + '; HttpOnly; Secure; SameSite=Strict; Path=/');
  }
  res.writeHead(200, { 'Content-Type': 'application/json' }).end(JSON.stringify(reply.options ?? reply));
}

let context, timer;
const servers = [];
async function listen(tls, port) {
  const server = createServer(tls, (req, res) => serve(req, res).catch(() => res.destroy()));
  servers.push(server);
  server.listen(port, '127.0.0.1');
  await once(server, 'listening');
  return server;
}

async function proof() {
  const tls = await credentials();
  const initial = await listen(tls, 443);
  await listen(tls, 31443);
  const profile = testProfile(dir);
  profile.install(join(dir, 'ca.crt'));
  context = await profile.open({ loopbackHost: host });
  const page = await context.newPage();
  page.setDefaultTimeout(5000);
  const protocol = await context.newCDPSession(page);
  await protocol.send('WebAuthn.enable', { enableUI: false });
  const { authenticatorId } = await protocol.send('WebAuthn.addVirtualAuthenticator', { options: {
    protocol: 'ctap2', transport: 'internal', hasResidentKey: true, hasUserVerification: true,
    isUserVerified: true, automaticPresenceSimulation: true,
  } });
  const visit = async url => {
    const result = await page.goto(url);
    assert.equal(result.status(), 200);
    assert(await page.evaluate(() => isSecureContext && Boolean(window.PublicKeyCredential)));
    const leaf = result.headers()['x-fixture-leaf'];
    assert(leaf);
    return leaf;
  };
  const initialLeaf = await visit(origin);
  async function post(path, data = null, accepted = true) {
    const [status, result] = await page.evaluate(async ({ path, data }) => {
      const reply = await fetch('/' + path, { method: 'POST', body: JSON.stringify(data), headers: { 'Content-Type': 'application/json' } });
      return [reply.status, reply.ok ? await reply.json() : null];
    }, { path, data });
    assert.equal(status, accepted ? 200 : 403, path + ' returned ' + status);
    return result;
  }
  async function challenge(kind, {wrongOrigin = false, presenceOnly = false} = {}) {
    const { publicKey } = await post(kind);
    if (kind === 'register') {
      assert.equal(publicKey.rp.id, host);
      assert.equal(publicKey.authenticatorSelection.userVerification, 'required');
    } else {
      assert.equal(publicKey.rpId, host);
      assert.equal(publicKey.allowCredentials.length, 1);
      assert.equal(publicKey.userVerification, 'required');
    }
    assert.equal(await page.evaluate(() => document.cookie), '');
    const c = (await context.cookies(origin)).find(c => c.name === '__Host-parcela-ceremony');
    assert(c && c.secure && c.httpOnly && c.path === '/' && c.sameSite === 'Strict' && c.domain === host);
    if (wrongOrigin) await visit(origin + ':31443');
    if (presenceOnly) await protocol.send('WebAuthn.setResponseOverrideBits', { authenticatorId, isBadUV: true });
    const result = await page.evaluate(async ({ kind, publicKey, presenceOnly }) => {
      const signal = AbortSignal.timeout(5000);
      const registration = kind === 'register';
      const credential = registration
        ? await navigator.credentials.create({publicKey: PublicKeyCredential.parseCreationOptionsFromJSON(publicKey), signal})
        : await navigator.credentials.get({publicKey: PublicKeyCredential.parseRequestOptionsFromJSON(publicKey), signal});
      const data = registration ? credential.response.getAuthenticatorData() : credential.response.authenticatorData;
      // Require the fixture to exercise a genuinely absent UV flag. Never
      // weaken the options the server sends to the browser.
      if (Boolean(new Uint8Array(data)[32] & 4) === presenceOnly) throw new Error('Unexpected verification flag');
      return credential.toJSON();
    }, { kind, publicKey, presenceOnly });
    if (presenceOnly) await protocol.send('WebAuthn.setResponseOverrideBits', { authenticatorId, isBadUV: false });
    if (wrongOrigin) await visit(origin);
    return result;
  }

  await post('register', null, false);
  await post('state', null, false);
  await owner('invite');
  await owner('invite', {}, false);
  await post('bind', await challenge('register', {presenceOnly:true}), false);
  const closed = await challenge('register');
  await owner('cancel');
  await post('bind', closed, false);
  await owner('invite');
  const request = await challenge('register');
  const first = await post('bind', request);
  await post('bind', request, false);
  assert.match(first.code, /^[0-9A-F]{4}-[0-9A-F]{4}$/);
  assert.equal(first.code, (await owner('review')).code);
  await owner('confirm', { code: 'wrong' }, false);
  await owner('confirm', { code: first.code }, false);
  await post('login', null, false);
  console.log('PASS private TLS, terminal loss, required registration verification, wrong code and replay');

  await owner('restart');
  for (const refusal of [
    {peer:'changed-user'}, {peer:'rejoined'}, {peer:'other-epoch'}, {conflict:true},
    {loss:'before'}, {loss:'after'}, {unchecked:true},
  ]) {
    await owner('invite');
    const { code } = await post('bind', await challenge('register'));
    await owner('confirm', { code, ...refusal }, false);
    await post('login', null, false);
    await owner('restart');
    await post('login', null, false);
  }
  await owner('restart');
  await owner('invite');
  const {code} = await post('bind', await challenge('register'));
  const displayed = await owner('review');
  assert.equal(displayed.code, code);
  assert.equal(displayed.node, 'mac');
  assert.equal(displayed.origin, host);
  assert(displayed.user === 17 && displayed.network === 'fixture' && displayed.seconds > 0 && displayed.seconds <= 300);
  await owner('confirm', { code });
  await post('state', null, false);
  for (const action of ['wrong-account', 'wrong-installation', 'wrong-origin', 'duplicate']) await owner(action, {}, false);
  console.log('PASS confirmation denied on identity loss before or after the write, skipped guard or conflict, no restore');

  await post('assert', await challenge('login', {presenceOnly:true}), false);
  await post('assert', await challenge('login', {wrongOrigin:true}), false);
  const good = await challenge('login');
  await post('assert', good);
  await post('assert', good, false);
  await post('state');
  const closing = once(initial, 'close');
  initial.close();
  initial.closeAllConnections();
  await closing;
  await listen(await credentials(true), 443);
  assert.notEqual(initialLeaf, await visit(origin));
  await post('state');
  await owner('restart');
  await post('state', null, false);
  await post('assert', await challenge('login'));
  await post('state');
  const prior = await challenge('login');
  failCommit = true;
  await post('assert', prior, false);
  failCommit = false;
  await post('assert', prior, false);
  await post('state', null, false);
  await post('login', null, false);
  await owner('restart');
  await post('assert', await challenge('login'));
  await post('state');
  console.log('PASS signed wrong-port and presence-only assertions denied, replay blocked, TLS renewal and fresh sign-in after restart');

  for (peer of ['other', 'changed-user', 'another-network']) {
    await post('state', null, false);
    await post('login', null, false);
  }
  peer = 'mac';
  const stale = await challenge('login');
  await owner('disconnect');
  // First use exactly the old peer, cookie and signed assertion. Testing a
  // changed identity alone would also pass if disconnect were a no-op.
  await post('state', null, false);
  await post('assert', stale, false);
  peer = 'rejoined';
  await post('assert', await challenge('login'));
  await owner('disconnect', {peer:'mac'});
  await post('state');
  console.log('PASS peer disconnect closed the original session and pending assertion, delayed event left its successor alone');

  await owner('restart');
  peer = 'mac';
  await post('assert', await challenge('login'));
  const protectedLogin = await challenge('login');
  peer = 'other-epoch';
  await post('state', null, false);
  await post('assert', protectedLogin, false);
  peer = 'mac';
  await post('state');
  await post('assert', protectedLogin);
  const sameNumber = await challenge('login');
  await owner('edge-restart');
  // The replacement edge reports the same node, user and incarnation 1.
  await post('state', null, false);
  await post('assert', sameNumber, false);
  await post('assert', await challenge('login'));
  const inFlight = await challenge('login');
  await owner('invite');
  await owner('edge-disconnect');
  await post('state', null, false);
  await post('assert', inFlight, false);
  await post('login', null, false);
  await owner('invite', {}, false);
  await owner('edge-restart');
  await post('assert', await challenge('login'));
  await post('state');
  console.log('PASS edge replacement with repeated peer number and explicit channel loss require fresh sign-in');

  await owner('revoke', {peer});
  await post('state', null, false);
  await owner('restart');
  await post('login', null, false);
  await owner('invite');
  const replacement = await post('bind', await challenge('register'));
  await owner('confirm', {code:replacement.code});
  await post('assert', await challenge('login'));
  assert.deepEqual(await owner('stale-revoke', {peer}), {distinct:true, denied:true});
  await post('state');
  await owner('revoke', {peer});
  await post('state', null, false);
  console.log('PASS revocation persisted across a simulated restart, retired credential digest cannot remove the new one');
}

try {
  await Promise.race([proof(), new Promise((_, reject) => {timer = setTimeout(() => reject(new Error('Passkey deadline exceeded')), 55000);})]);
} finally {
  clearTimeout(timer);
  if (context) await context.close();
  for (const s of servers) if (s.listening) { s.closeAllConnections(); s.close(); }
  client.stdin.end();
  if (client.exitCode === null && !client.signalCode) await once(client, 'exit');
  await rm(dir, {recursive:true, force:true});
}
