// Frames for the networkless Mac browser check. The guest accepts growing
// channel numbers and connects every channel to one synthetic HTTPS peer.
import { PassThrough } from 'node:stream';

const limit = 1024 * 1024;
const frame = 16384;

export function transport(input, output, failed) {
  const commands = new PassThrough();
  const clients = new Set();
  const channels = new Map();
  let next = 0;
  let pending = Buffer.alloc(0);
  let stopped = false;

  function pause() {
    for (const socket of clients) socket.destroy();
    clients.clear();
    channels.clear();
  }

  function stop() {
    if (stopped) return;
    stopped = true;
    pause();
    commands.end();
    failed();
  }

  function write(key, bytes) {
    if (stopped) return;
    try {
      if (bytes.length > frame || output.writableLength >= limit || output.destroyed) return stop();
      const packet = Buffer.allocUnsafe(6 + bytes.length);
      packet.writeUInt32BE(key);
      packet.writeUInt16BE(bytes.length, 4);
      bytes.copy(packet, 6);
      output.write(packet);
    } catch {
      stop();
    }
  }

  function accept(socket) {
    if (stopped || clients.size >= 12) return socket.destroy();
    clients.add(socket);
    let key;
    socket.on('data', bytes => {
      if (!clients.has(socket)) return;
      // Browser preconnect sockets can send their first TLS bytes in
      // any order. Allocate IDs in wire order, never in accept order.
      if (!key) {
        key = ++next;
        channels.set(key, socket);
      }
      for (let off = 0; off < bytes.length; off += frame) {
        write(key, bytes.subarray(off, off + frame));
      }
    });
    socket.on('error', () => socket.destroy());
    socket.on('close', () => {
      clients.delete(socket);
      if (channels.delete(key)) write(key, Buffer.alloc(0));
    });
  }

  input.on('error', stop);
  output.on('error', stop);
  input.on('end', () => commands.end());
  input.on('data', chunk => {
    if (stopped) return;
    try {
      pending = Buffer.concat([pending, chunk]);
      while (pending.length >= 6) {
        const key = pending.readUInt32BE();
        const length = pending.readUInt16BE(4);
        if (length > frame) return stop();
        if (pending.length < length + 6) return;
        const bytes = pending.subarray(6, length + 6);
        pending = pending.subarray(length + 6);
        if (!key) {
          if (!length || bytes.includes(10) || commands.writableLength >= limit) return stop();
          commands.write(Buffer.concat([bytes, Buffer.from('\n')]));
          continue;
        }
        const socket = channels.get(key);
        if (!socket) continue;
        if (!length) {
          channels.delete(key);
          clients.delete(socket);
          socket.destroy();
        } else if (socket.writableLength < limit) {
          socket.write(bytes);
        } else {
          return stop();
        }
      }
    } catch {
      stop();
    }
  });

  return { commands, accept, pause, stop, reply: value => write(0, Buffer.from(JSON.stringify(value))) };
}
