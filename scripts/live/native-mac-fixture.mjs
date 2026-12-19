// Synthetic macOS test only. SSH standard I/O ends in the offline guest's
// virtual serial port. Channel zero carries the fixed test steps. All
// other channels carry TLS bytes for a single loopback-only listener.
import { strict as assert } from 'node:assert';
import { createHash } from 'node:crypto';
import { once } from 'node:events';
import { createServer } from 'node:net';
import { transport } from './native-mac-transport.mjs';
import { connect } from 'node:tls';

assert(process.platform === 'darwin' && process.argv[2] === '--offline-guest' &&
  process.getuid() !== 0 && process.argv.length === 3);
let active = false;
let incoming;
const listener = createServer(socket => active ? incoming.accept(socket) : socket.destroy());

export function attach(failed) {
  incoming = transport(process.stdin, process.stdout, failed);
  listener.on('error', incoming.stop);
  return incoming.commands;
}

export function reply(value) {
  incoming.reply(value);
}

export function pause() {
  active = false;
  incoming.pause();
}

export function close() {
  pause();
  listener.close();
  incoming.commands.end();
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
