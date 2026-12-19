// Synthetic macOS test only. SSH standard I/O ends in the offline guest's
// virtual serial port. Channel zero carries the fixed test steps. All
// other channels carry TLS bytes for a single loopback-only listener.
import { strict as assert } from 'node:assert';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:net';
import { PassThrough } from 'node:stream';
import { connect } from 'node:tls';

assert(process.platform === 'darwin' && process.argv[2] === '--offline-guest' &&
  process.getuid() !== 0 && process.argv.length === 3);
const sockets = new Map();
let id = 0;
let active = false;
export const commands = new PassThrough();

function write(channel, data) {
  assert(data.length <= 16384);
  const header = Buffer.alloc(6);
  header.writeUInt32BE(channel);
  header.writeUInt16BE(data.length, 4);
  assert(process.stdout.writableLength < 1024 * 1024);
  process.stdout.write(Buffer.concat([header, data]));
}

export function reply(value) {
  write(0, Buffer.from(JSON.stringify(value)));
}

const listener = createServer(socket => {
  if (!active || sockets.size >= 12) return socket.destroy();
  const key = ++id;
  sockets.set(key, socket);
  socket.on('data', data => {
    for (let off = 0; off < data.length; off += 16384) {
      write(key, data.subarray(off, off + 16384));
    }
  });
  socket.on('error', () => socket.destroy());
  socket.on('close', () => {
    if (sockets.delete(key)) write(key, Buffer.alloc(0));
  });
});

let pending = Buffer.alloc(0);
process.stdin.on('data', chunk => {
  pending = Buffer.concat([pending, chunk]);
  while (pending.length >= 6) {
    const key = pending.readUInt32BE();
    const length = pending.readUInt16BE(4);
    assert(length <= 16384);
    if (pending.length < length + 6) return;
    const bytes = pending.subarray(6, length + 6);
    pending = pending.subarray(length + 6);
    if (!key) {
      assert(length && !bytes.includes(10));
      commands.write(Buffer.concat([bytes, Buffer.from('\n')]));
      continue;
    }
    const socket = sockets.get(key);
    if (!socket) continue;
    if (length && socket.writableLength < 1024 * 1024) {
      socket.write(bytes);
    } else {
      sockets.delete(key);
      socket.destroy();
    }
  }
});
process.stdin.on('end', () => commands.end());

export function pause() {
  active = false;
  for (const s of sockets.values()) s.destroy();
  sockets.clear();
}

export function close() {
  pause();
  listener.close();
  commands.end();
}

let expected;
let root;
let pin;

export async function resume(host) {
  assert(host === expected);
  active = true;
  // Independently verify the exact test hostname and chain before
  // accepting its public key in this one headless browser.
  const socket = connect({
    host: '127.0.0.1', port: listener.address().port, servername: host, ca: root,
    rejectUnauthorized: true, ALPNProtocols: ['http/1.1'],
  });
  try {
    socket.setTimeout(8000, () => socket.destroy(new Error('fixture timeout')));
    await once(socket, 'secureConnect');
    assert(socket.authorized);
    const key = socket.getPeerX509Certificate().publicKey.export({ type: 'spki', format: 'der' });
    const observed = createHash('sha256').update(key).digest('base64');
    if (pin) assert.equal(observed, pin);
    pin = observed;
  } finally {
    socket.destroy();
  }
}

export async function start({ action, host, ca }) {
  assert(action === 'offline' && /^parcela-[a-z2-7]{16}\.tail-test\.ts\.net$/.test(host));
  assert(typeof ca === 'string' && ca.length < 4096 && ca.startsWith('-----BEGIN CERTIFICATE-----'));
  expected = host;
  root = ca;
  listener.listen(0, '127.0.0.1');
  await once(listener, 'listening');
  await resume(host);
  return [
    '--no-proxy-server', '--disable-quic',
    '--host-resolver-rules=MAP ' + host + ':443 127.0.0.1:' + listener.address().port + ', MAP * ~NOTFOUND',
    '--ignore-certificate-errors-spki-list=' + pin,
  ];
}

export function site(host) {
  assert(host === expected);
}
