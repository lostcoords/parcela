import { strict as assert } from 'node:assert';
import { EventEmitter } from 'node:events';
import { PassThrough } from 'node:stream';
import { test } from 'node:test';
import { transport } from './native-mac-transport.mjs';

function setup() {
  const input = new PassThrough();
  const output = new PassThrough();
  const events = [];
  const pipe = transport(input, output, () => events.push('stopped'));
  const connection = () => {
    const socket = new EventEmitter();
    socket.writableLength = 0;
    socket.destroy = () => { socket.destroyed = true; };
    socket.write = payload => { socket.message = payload.toString(); };
    pipe.accept(socket);
    return socket;
  };
  return { input, output, events, pipe, connection };
}

test('send order selects channels, late frames cannot reach the next boot', () => {
  const { input, output, events, connection, pipe } = setup();
  const first = connection();
  const second = connection();
  second.emit('data', Buffer.from('bbb'));
  first.emit('data', Buffer.from('aaa'));
  const frames = output.read(18);
  assert.equal(frames.readUInt32BE(0), 1);
  assert.equal(frames.readUInt32BE(9), 2);
  for (const byte of frames) input.write(Buffer.from([byte]));
  assert.equal(first.message, 'aaa');
  assert.equal(second.message, 'bbb');
  pipe.pause();
  assert(first.destroyed && second.destroyed);
  const next = connection();
  next.emit('data', Buffer.from('ccc'));
  assert.equal(output.read().readUInt32BE(0), 3);
  input.write(frames);
  assert.equal(next.message, undefined);
  assert.deepEqual(events, []);
});

for (const reason of ['size', 'closed', 'blocked', 'pipe']) {
  test('abort once on ' + reason + ' and release active sockets', () => {
    const { input, output, events, connection, pipe } = setup();
    const socket = connection();
    if (reason === 'size') input.write(Buffer.from([0, 0, 0, 0, 255, 255]));
    if (reason === 'closed') output.destroy();
    if (reason === 'blocked') output.write(Buffer.alloc(1024 * 1024));
    if (reason === 'pipe') output.emit('error', new Error('EPIPE'));
    pipe.reply('ready');
    assert(socket.destroyed);
    assert.deepEqual(events, ['stopped']);
    assert(connection().destroyed);
    input.emit('error', new Error('closed'));
    assert.deepEqual(events, ['stopped']);
  });
}
