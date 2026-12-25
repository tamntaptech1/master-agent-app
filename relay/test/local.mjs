// The worker on 127.0.0.1 with no network: for the hub's test and the app's. Stdout: the port, then one line per push that left for Apple
// or Google. MA_RELAY_PORT: the port (a relay that restarts). MA_REQUIRE_PASS=1: paired phones need a pass. MA_FAKE_PASS=1: /v1/pass takes
// any transaction, unchecked, for a StoreKit test on a simulator, whose signer is Xcode and not Apple.
// MA_RELAY_TAP=<file>: everything the relay is given or passes on (requests, their headers and bodies, every message of every socket), one
// JSON line each, for a test of what a relay can see.
import { appendFileSync } from 'node:fs';
import { createServer } from 'node:http';
import { createHash } from 'node:crypto';
import worker from '../src/worker.js';
import { makePass } from '../src/pass.js';
import { env } from './fakes.mjs';

const e = env();
if (process.env.MA_REQUIRE_PASS === '1') Object.assign(e, { REQUIRE_PASS: '1', PASS_KEY: 'local relay pass key, 32 characters or more' });
globalThis.fetch = async (url, init) => {
  process.stdout.write(JSON.stringify({ url: String(url), body: String(init.body) }) + '\n');
  return new Response(null, { status: 200 });
};

const tap = seen => process.env.MA_RELAY_TAP && appendFileSync(process.env.MA_RELAY_TAP, JSON.stringify(seen) + '\n');

async function answer(req, body) {
  tap({ url: req.url, headers: req.headers, body: body?.toString() });
  if (process.env.MA_FAKE_PASS === '1' && req.url === '/v1/pass') {
    const t = JSON.parse(Buffer.from(JSON.parse(body).jws.split('.')[1], 'base64url'));
    const until = Math.floor(t.expiresDate / 1000);
    if (!(until > Date.now() / 1000)) return Response.json({ code: 'expired' }, { status: 402 });
    return Response.json({ pass: await makePass(e, { s: 'local', e: until }), expires: until });
  }
  return worker.fetch(new Request('http://relay' + req.url, { method: req.method, headers: req.headers, body }), e);
}

// ---- the WebSocket end of a room's socket (RFC 6455, what these clients send) --------------------------------------

function frame(op, payload) {
  const n = payload.length;
  const head = n < 126 ? Buffer.from([0x80 | op, n]) : n < 65536 ? Buffer.from([0x80 | op, 126, n >> 8, n & 255]) : Buffer.alloc(10);
  if (n >= 65536) {
    head[0] = 0x80 | op;
    head[1] = 127;
    head.writeBigUInt64BE(BigInt(n), 2);
  }
  return Buffer.concat([head, payload]);
}

/** Calls `on(op, payload)` for each whole message. */
function reader(on) {
  let chunks = [], have = 0, need = 2, message = [], first = 0;
  return chunk => {
    chunks.push(chunk);
    have += chunk.length;
    while (have >= need) {
      const b = chunks.length === 1 ? chunks[0] : Buffer.concat(chunks);
      chunks = [b];
      let n = b[1] & 127, at = 2;
      if (n === 126) {
        if (b.length < 4) return void (need = 4);
        n = b.readUInt16BE(2);
        at = 4;
      } else if (n === 127) {
        if (b.length < 10) return void (need = 10);
        n = Number(b.readBigUInt64BE(2));
        at = 10;
      }
      const masked = b[1] & 128;
      const total = at + (masked ? 4 : 0) + n;
      if (b.length < total) return void (need = total);
      const data = Buffer.from(b.subarray(total - n, total));
      if (masked) for (let i = 0; i < data.length; i++) data[i] ^= b[at + (i & 3)];
      const op = b[0] & 15;
      chunks = [b.subarray(total)];
      have = b.length - total;
      need = 2;
      if (op >= 8) on(op, data);
      else {
        if (op) first = op;
        message.push(data);
        if (b[0] & 128) {
          const whole = Buffer.concat(message);
          message = [];
          on(first, whole);
        }
      }
    }
  };
}

function bridge(req, socket, room) {
  const accept = createHash('sha1').update(req.headers['sec-websocket-key'] + '258EAFA5-E914-47DA-95CA-C5AB0DC85B11').digest('base64');
  socket.write(`HTTP/1.1 101 Switching Protocols\r\nupgrade: websocket\r\nconnection: Upgrade\r\nsec-websocket-accept: ${accept}\r\n\r\n`);
  const close = code => frame(8, Buffer.from([code >> 8, code & 255]));
  let closed = false;
  const end = code => {
    if (closed) return;
    closed = true;
    socket.end(close(code));
  };
  room.far = { message: d => !closed && (tap({ out: req.url, data: Buffer.from(d).toString() }), socket.write(frame(1, Buffer.from(d)))), closed: end };
  for (const d of room.got.splice(0)) room.far.message(d);
  if (room.code !== undefined) end(room.code);
  socket.on('data', reader((op, data) => {
    tap({ in: req.url, op, data: data.toString() });
    if (op === 9) socket.write(frame(10, data));
    else if (op === 8) {
      const code = data.length >= 2 ? data.readUInt16BE(0) : 1000;
      end(code);
      room.leave(code);
    } else if (op === 1 && room.readyState === 1) room.say(data.toString());
    else if (op === 2 && room.readyState === 1) room.say(new ArrayBuffer(data.length));
  }));
  socket.on('close', () => room.leave(1006));
  socket.on('error', () => {});
}

const server = createServer(async (req, res) => {
  const chunks = [];
  for await (const c of req) chunks.push(c);
  const r = await answer(req, chunks.length ? Buffer.concat(chunks) : undefined);
  res.writeHead(r.status, { 'content-type': 'application/json' }).end(await r.text());
});
server.on('upgrade', async (req, socket) => {
  const r = await answer(req);
  if (r.status === 101) return bridge(req, socket, r.webSocket.socket);
  const body = await r.text();
  socket.end(`HTTP/1.1 ${r.status} Refused\r\ncontent-type: application/json\r\ncontent-length: ${Buffer.byteLength(body)}\r\nconnection: close\r\n\r\n${body}`);
});
server.listen(Number(process.env.MA_RELAY_PORT) || 0, '127.0.0.1', function () {
  process.stdout.write(this.address().port + '\n');
});
// ends with the test that started it
process.stdin.on('end', () => process.exit(0)).resume();
