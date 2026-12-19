// Disposable, offline browser proof of the account-side WebAuthn boundary.
// All identities are synthetic. Owner commands never pass through HTTP.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { createHash, randomUUID } from 'node:crypto';
import { once } from 'node:events';
import { mkdtemp, readFile, rm, stat, writeFile } from 'node:fs/promises';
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
let client, lines;
function start() {
  client = spawn(process.argv[2], [], { cwd: dir, stdio: ['pipe', 'pipe', 'inherit'],
    env: { HOME: dir, PARCELA_CONFIG: '/dev/null', PARCELA_NO_TRUST: '1' } });
  lines = createInterface({ input: client.stdout })[Symbol.asyncIterator]();
}
async function crash() {
  const stopped = once(client, 'exit');
  assert(client.kill('SIGKILL'));
  assert.deepEqual(await stopped, [null, 'SIGKILL']);
}
async function restart({ edge, rejectMismatches = false } = {}) {
  // The test harness, separate from the account process, plays the edge.
  // Keep only protected bindings. No credential or session is handed back.
  edge ??= (await owner('inventory')).edge;
  await crash();
  start();
  if (rejectMismatches) {
    const [binding] = edge;
    await owner('create', {edge:[]}, false);
    await owner('open', {edge:[]}, false);
    await owner('open', {edge:[binding,binding]}, false);
    // Duplicate a real credential under another device, preserving a valid
    // file checksum and matching dispatch claims. The store must reject it.
    const path = join(dir, 'passkeys', 'credentials');
    const previous = await readFile(path);
    const saved = JSON.parse(previous.subarray(32));
    const duplicate = structuredClone(saved.entries[0]);
    duplicate.record.node = 'another-device';
    duplicate.record.handle = randomUUID();
    saved.entries.push(duplicate);
    const bytes = Buffer.from(JSON.stringify(saved));
    await writeFile(path, Buffer.concat([createHash('sha256').update(bytes).digest(),bytes]));
    await owner('open', {edge:[binding,{...binding,node:duplicate.record.node}]}, false);
    await writeFile(path, previous);
    for (const key of ['installation','enrollment','tailnet','fqdn']) {
      const value = {installation:randomUUID(),enrollment:randomUUID(),tailnet:'another',fqdn:'parcela-b.tailfixture.ts.net'}[key];
      await owner('open', {edge:[{...binding,scope:{...binding.scope,[key]:value}}]}, false);
    }
    for (const change of [{node:'other'},{user:18},{digest:binding.digest.map(byte=>byte^1)}]) {
      await owner('open', {edge:[{...binding,...change}]}, false);
    }
  }
  await owner('open', {edge});
}
async function discardPending() {
  const {items} = await owner('inventory');
  assert.equal(items.length, 1);
  assert.equal(items[0].active, false);
  await owner('revoke', {expected:items[0].binding});
  assert.deepEqual(await owner('inventory'), {items:[],edge:[]});
}
async function filesArePrivate(code) {
  const path = join(dir, 'passkeys');
  const file = join(path, 'credentials');
  const meta = await stat(file);
  assert.equal((await stat(path)).mode & 0o7777, 0o700);
  assert(meta.isFile() && meta.nlink === 1 && meta.uid === process.getuid() && (meta.mode & 0o7777) === 0o600);
  const raw = (await readFile(file)).subarray(32).toString();
  const saved = JSON.parse(raw);
  assert.deepEqual(Object.keys(saved).sort(), ['entries','history','owner','scope','version']);
  assert.equal(saved.version, 2);
  assert.equal(saved.entries.length, 1);
  const [stored] = saved.entries;
  assert(stored.phase === 'active' && stored.replacing === null);
  assert.deepEqual(Object.keys(stored.record).sort(), ['handle','node','passkey','scope','user']);
  for (const secret of [code, session, ...(await context.cookies(origin)).map(c=>c.value)]) {
    if (secret) assert(!raw.includes(secret));
  }
  assert(!/"[^"]*(challenge|session|incarnation|epoch|comparison|cookie)[^"]*":/i.test(raw));
}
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
  start();
  await owner('open', {edge:[]}, false);
  await owner('create', {edge:[]});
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

  await restart();
  for (const refusal of [
    {peer:'changed-user'}, {peer:'rejoined'}, {peer:'other-epoch'}, {conflict:true},
    {loss:'before'}, {loss:'after'}, {loss:'activation'}, {unchecked:true}, {wrong_ack:true},
  ]) {
    await owner('invite');
    const { code } = await post('bind', await challenge('register'));
    await owner('confirm', { code, ...refusal }, false);
    await post('login', null, false);
    await restart();
    await post('login', null, false);
    if (refusal.peer) assert.deepEqual(await owner('inventory'), {items:[],edge:[]});
    else await discardPending();
  }
  console.log('PASS approval rejects changed identity, lost authority, skipped guard, wrong acknowledgement and storage conflicts');

  await restart();
  await owner('invite');
  const pending = await post('bind', await challenge('register'));
  const paused = await owner('confirm', {code:pending.code, pause:'edge'});
  assert.equal(paused.paused, true);
  await restart({edge:paused.edge});
  await post('login', null, false);
  await discardPending();
  console.log('PASS SIGKILL between edge acknowledgement and local activation leaves the credential closed');

  await restart();
  await owner('invite');
  const {code} = await post('bind', await challenge('register'));
  const displayed = await owner('review');
  assert.equal(displayed.code, code);
  assert.equal(displayed.node, 'mac');
  assert.equal(displayed.origin, host);
  assert(displayed.user === 17 && displayed.network === 'fixture' && displayed.seconds > 0 && displayed.seconds <= 300);
  await owner('confirm', { code });
  await post('state', null, false);
  await filesArePrivate(code);
  await restart({rejectMismatches:true});
  console.log('PASS private credential file reopens only for matching installation, enrollment, tailnet, hostname, peer and digest');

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
  await filesArePrivate(code);
  await restart();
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
  await restart();
  await post('login', null, false);
  const failed = await owner('inventory');
  assert.equal(failed.items[0].active, false);
  const [old] = failed.edge;
  await owner('invite');
  const renewed = await post('bind', await challenge('register'));
  await owner('confirm', {code:renewed.code,expected:old});
  await post('assert', await challenge('login'));
  await post('state');
  assert.notDeepEqual((await owner('inventory')).edge[0].digest, old.digest);
  await owner('revoke', {expected:old}, false);
  await post('state');
  console.log('PASS signed wrong-port and presence-only assertions denied, replay blocked, TLS renewal and fresh sign-in after restart');
  console.log('PASS uncertain counter write stays closed after restart, explicit compare-and-swap replacement rejects stale deletion');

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

  await restart();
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

  const [retired] = (await owner('inventory')).edge;
  await owner('revoke', {expected:retired,conflict:true}, false);
  await post('state', null, false);
  await restart();
  await post('login', null, false);
  await owner('revoke', {expected:retired});
  await restart();
  assert.deepEqual(await owner('inventory'), {items:[],edge:[]});
  await post('login', null, false);
  await owner('invite');
  const replacement = await post('bind', await challenge('register'));
  await owner('confirm', {code:replacement.code});
  await post('assert', await challenge('login'));
  const [current] = (await owner('inventory')).edge;
  assert.notDeepEqual(current.digest, retired.digest);
  await owner('revoke', {expected:retired}, false);
  await post('state');
  await owner('revoke', {expected:current});
  await post('state', null, false);
  await restart();
  assert.deepEqual(await owner('inventory'), {items:[],edge:[]});
  console.log('PASS interrupted and completed revocation persist across process death, retired digest cannot remove a replacement');

  for (peer of ['mac', 'other']) {
    await owner('invite');
    const {code} = await post('bind', await challenge('register'));
    await owner('confirm', {code,peer});
  }
  const {edge} = await owner('inventory');
  const [removed, survivor] = edge;
  assert.equal(removed.node, 'mac');
  assert.equal(survivor.node, 'other');
  const before = await owner('history');
  // The account holds an exclusive store lease, including against a second
  // owner command that attempts an offline action while the agent is live.
  await owner('offline', {expected:removed}, false);
  await crash();
  start();
  await owner('offline', {expected:retired}, false);
  await owner('offline', {expected:{...removed,user:19}}, false);
  const pendingRemoval = await owner('offline', {expected:removed});
  assert.deepEqual(await owner('offline', {expected:removed}), pendingRemoval);
  assert.equal(pendingRemoval.history.length, before.length + 1);
  assert.equal(pendingRemoval.history.at(-1).decision, 'owner_suspended');
  await owner('open', {edge});
  await owner('reconcile', {expected:removed});
  peer = 'mac';
  await post('login', null, false);
  await owner('revoke', {expected:removed,conflict:true}, false);
  assert.deepEqual(await owner('history'), pendingRemoval.history);
  peer = 'other';
  await post('assert', await challenge('login'));
  await post('state');
  // Lose a detach acknowledgement. Only an explicit retry after restart
  // may erase the local record, even when the edge no longer has it.
  const detached = await owner('revoke', {expected:removed,pause:'detach'});
  assert.deepEqual(detached, {paused:true,edge:[survivor]});
  await restart({edge:detached.edge});
  assert.deepEqual(await owner('history'), pendingRemoval.history);
  peer = 'mac';
  await post('login', null, false);
  peer = 'other';
  await post('assert', await challenge('login'));
  await owner('revoke', {expected:removed});
  await post('state');
  await owner('retire', {expected:survivor});
  await post('state', null, false);
  await restart();
  assert.deepEqual(await owner('inventory'), {items:[],edge:[]});
  const history = await owner('history');
  for (const item of history) {
    assert.deepEqual(Object.keys(item).sort(), ['at_unix','decision','node','user']);
    assert(Number.isSafeInteger(item.at_unix) && item.at_unix > 0 && item.user === 17);
  }
  assert.deepEqual(history.slice(before.length).map(e => [e.node,e.decision]), [
    ['mac','owner_suspended'], ['mac','removed'], ['other','identity_lost'], ['other','removed'],
  ]);
  console.log('PASS offline suspension, lost detach reply, surviving device login and durable owner-only decision history');

  peer = 'mac';
  await owner('invite');
  const cold = await post('bind', await challenge('register'));
  await owner('confirm', {code:cold.code});
  const [suspended] = (await owner('inventory')).edge;
  await restart();
  await owner('reconcile', {expected:suspended});
  await restart();
  await post('login', null, false);
  assert.equal((await owner('history')).at(-1).decision, 'edge_suspended');
  await owner('revoke', {expected:suspended});
  console.log('PASS a closed edge binding at startup stays suspended until explicit removal');

  await owner('invite');
  const block = await post('bind', await challenge('register'));
  const publishing = await owner('confirm', {code:block.code,pause:'activation'});
  assert.equal(publishing.paused, true);
  await crash();
  const files = join(dir, 'passkeys');
  const active = async name => JSON.parse((await readFile(join(files,name))).subarray(32)).entries[0].phase === 'active';
  assert.equal(await active('pending-write'), false);
  assert.equal(await active('credentials'), true);
  start();
  await owner('open', {edge:publishing.edge}, false);
  await owner('create', {edge:[]}, false);
  await owner('offline', {expected:publishing.edge[0]}, false);
  assert.equal(await active('pending-write'), false);
  console.log('PASS SIGKILL after activation sync leaves a visible unfinished write and refuses automatic recovery');
}

try {
  await Promise.race([proof(), new Promise((_, reject) => {timer = setTimeout(() => reject(new Error('Passkey deadline exceeded')), 55000);})]);
} finally {
  clearTimeout(timer);
  if (context) await context.close();
  for (const s of servers) if (s.listening) { s.closeAllConnections(); s.close(); }
  if (client && client.exitCode === null && !client.signalCode) await crash();
  await rm(dir, {recursive:true, force:true});
}
