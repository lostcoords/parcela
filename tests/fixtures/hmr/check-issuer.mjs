// Gate C. Linux, one disposable UID, three executable roles, a fresh NSS
// database. The browser must distinguish an unknown CA from a retired name.
import assert from 'node:assert/strict';
import { execFileSync, spawn } from 'node:child_process';
import { once } from 'node:events';
import { lstat, mkdir, mkdtemp, readFile, rm, unlink } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join, resolve } from 'node:path';
import { createInterface } from 'node:readline';
import { connect } from 'node:tls';
import { testProfile } from './browser.mjs';

assert.equal(process.argv.length, 4, 'Supply the native-issuer binary and an available high test port');
const binary = resolve(process.argv[2]);
const port = Number(process.argv[3]);
assert(Number.isInteger(port) && port >= 1024 && port <= 65535);
const name = 'shop-k4h7nv2q5z.localhost';
const dir = await mkdtemp(join(tmpdir(), 'parcela-ca-'));
const ca = join(dir, 'root.pem');
const socket = join(dir, 'issuer.sock');
const options = { cwd: dir, env: { HOME: dir, PATH: dir, PARCELA_NO_TRUST: '1' } };
const children = new Set();

async function service(...args) {
  const child = spawn(binary, args, { ...options, stdio: ['pipe', 'pipe', 'inherit'] });
  children.add(child);
  child.on('exit', () => children.delete(child));
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]();
  async function read(command) {
    if (command) child.stdin.write(command + '\n');
    let timer;
    try {
      const result = await Promise.race([lines.next(), new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error('Fixture response timed out')), 5000);
      })]);
      assert(!result.done, 'Fixture stopped unexpectedly');
      return result.value;
    } finally { clearTimeout(timer); }
  }
  assert.equal(await read(), 'ready');
  return { child, read };
}

async function chain(host = name) {
  const peer = connect({ host: '127.0.0.1', port, servername: host, ca: await readFile(ca) });
  peer.setTimeout(4000, () => peer.destroy(new Error('TLS timeout')));
  try {
    await once(peer, 'secureConnect');
    assert(peer.authorized);
    const leaf = peer.getPeerCertificate(true);
    assert.equal(leaf.subjectaltname, 'DNS:' + host);
    return { leaf: leaf.fingerprint256, issuer: leaf.issuerCertificate.fingerprint256 };
  } finally { peer.destroy(); }
}

let version;
async function visit(profile, trusted) {
  const context = await profile.open();
  try {
    version = context.browser().version();
    const page = context.pages()[0] || await context.newPage();
    const load = () => page.goto('https://' + name + ':' + port + '/', { timeout: 10000 });
    if (!trusted) {
      await assert.rejects(load, /ERR_CERT_AUTHORITY_INVALID/);
      return;
    }
    const response = await load();
    assert.equal(response.status(), 200);
    assert.match((await response.securityDetails()).issuer, /^Parcela issuer /);
    assert.equal(await page.locator('body').innerText(), 'secure');
  } finally { await context.close(); }
}

async function stop(child, signal) {
  if (!children.has(child)) return;
  const exited = once(child, 'exit');
  child.kill(signal);
  await exited;
}

try {
  const other = join(dir, 'unrelated');
  await mkdir(other, { mode: 0o700 });
  const sentinel = join(other, 'root.pem');
  execFileSync(binary, ['init'], { ...options, cwd: other });
  execFileSync(binary, ['init'], options);
  const profile = testProfile(dir);
  profile.install(sentinel);
  const signer = await service('sign');
  const edge = await service('edge', String(port));
  const before = await chain();
  await assert.rejects(() => chain('unknown.localhost'), /alert|handshake|ECONNRESET/i);
  await visit(profile, false);
  profile.install(ca);
  await visit(profile, true);

  await stop(signer.child, 'SIGKILL');
  assert.equal(JSON.parse(await edge.read('renew')).state, 'renewal_pending');
  assert.deepEqual(await chain(), before);
  assert((await lstat(socket)).isSocket());
  await unlink(socket);
  execFileSync(binary, ['rotate'], options);
  await service('sign');
  assert.equal(JSON.parse(await edge.read('renew')).state, 'ready');
  const after = await chain();
  assert.notEqual(after.leaf, before.leaf);
  assert.notEqual(after.issuer, before.issuer);
  await visit(profile, true);

  profile.remove(ca);
  profile.verify(sentinel);
  await visit(profile, false);
  assert.equal(await edge.read('retire'), 'retired');
  await assert.rejects(() => chain(), /alert|handshake|ECONNRESET/i);
  assert(children.has(edge.child));
  console.log(JSON.stringify({ browser: version, trustedVisits: 2, untrustedVisits: 2,
    unknownAndRetiredRejected: true, unrelatedTrustPreserved: true, issuerCrashAndRotation: true }));
} finally {
  await Promise.all([...children].map(child => stop(child, 'SIGKILL')));
  await rm(dir, { recursive: true, force: true });
}
