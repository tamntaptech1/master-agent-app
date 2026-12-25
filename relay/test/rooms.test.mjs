// node --test relay/test/*.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import { createHash, generateKeyPairSync, randomBytes, sign } from 'node:crypto';
import { env } from './fakes.mjs';
import worker from '../src/worker.js';
import { LIMITS } from '../src/room.js';
import { makePass } from '../src/pass.js';

const b64u = b => Buffer.from(b).toString('base64url');
const sha = s => createHash('sha256').update(s).digest();
const now = () => Math.floor(Date.now() / 1000);
const PASS_KEY = 'test pass key, at least 32 characters';
const PAID = { REQUIRE_PASS: '1', PASS_KEY };

function mac() {
  const { publicKey, privateKey } = generateKeyPairSync('ed25519');
  const raw = publicKey.export({ type: 'spki', format: 'der' }).subarray(-32);
  const room = b64u(sha(raw)).slice(0, 22);
  const headers = (path, time = now(), signed = room) => ({
    'x-ma-key': b64u(raw), 'x-ma-time': String(time), 'x-ma-sig': b64u(sign(null, Buffer.from(`ma-relay/1\n${signed}\n${path}\n${time}`), privateKey)),
  });
  return { room, headers, path: `/v1/r/${room}`, control: `/v1/r/${room}/mac` };
}

async function get(e, path, headers = {}, ip = '192.0.2.1') {
  const r = await worker.fetch(new Request('https://relay.example' + path, { headers: { upgrade: 'websocket', 'cf-connecting-ip': ip, ...headers } }), e);
  const body = r.status === 101 ? {} : await r.json();
  return { status: r.status, code: body.code, ws: r.webSocket?.socket };
}

const token = () => b64u(randomBytes(32));
const hashOf = t => b64u(sha(t));

/** A Mac with its control socket up that lets `phones` in. */
async function room(e, { phones = 1, pair = null } = {}) {
  const m = mac();
  const control = (await get(e, m.control, m.headers(m.control))).ws;
  const tokens = Array.from({ length: phones }, token);
  const allow = (list = tokens, p = pair) => control.say(JSON.stringify({ allow: list.map(hashOf), pair: p && hashOf(p) }));
  await allow();
  const data = async n => (await get(e, m.control + '?c=' + n, m.headers(m.control + '?c=' + n))).ws;
  /** A phone in the room and the Mac's socket for it. */
  const join = async (headers = {}, t = tokens[0], query = '') => {
    const phone = await get(e, m.path + query, { authorization: 'Bearer ' + t, ...headers });
    assert.equal(phone.status, 101, phone.code);
    const { open } = JSON.parse(control.got.at(-1));
    return { phone: phone.ws, data: await data(open), open };
  };
  return { m, control, tokens, allow, data, join };
}

const pass = (e, over = {}) => makePass(e, { s: 'subscriber', e: now() + 3600, ...over });
const settled = () => new Promise(r => setImmediate(r));

test('what one side of a pair says reaches the other, unread, both ways', async () => {
  const e = env(), r = await room(e);
  const { phone, data } = await r.join();
  await data.say('hub hello');
  await phone.say('sealed auth');
  assert.deepEqual([phone.got, data.got], [['hub hello'], ['sealed auth']]);
});

test('a wrong signature never reaches a room', async () => {
  const e = env(), m = mac(), other = mac();
  for (const [headers, why] of [
    [{}, 'unsigned'],
    [other.headers(m.control), 'another key'],
    [m.headers(m.control, now() - 301), 'too old'],
    [m.headers(m.control, now() + 301), 'from the future'],
    [m.headers(m.control + '?c=1'), 'signed for another path'],
    [m.headers(m.control, now(), other.room), 'signed for another room'],
  ]) assert.deepEqual([(await get(e, m.control, headers)).status, why], [401, why]);
  assert.equal(e.ROOMS.all.size, 0, 'no room was woken');
});

test('a phone gets in with a listed token only, and only while its Mac is there', async () => {
  const e = env(), m = mac();
  const t = token();
  assert.deepEqual(await get(e, m.path, { authorization: 'Bearer ' + t }).then(r => [r.status, r.code]), [404, 'offline']);
  const r = await room(e);
  for (const bad of [token(), 'short', '']) assert.equal((await get(e, r.m.path, { authorization: 'Bearer ' + bad })).status, 401, bad);
  assert.equal((await get(e, r.m.path)).status, 401);
  assert.equal((await get(e, r.m.path + '?pair=1', { authorization: 'Bearer ' + r.tokens[0] })).status, 401, 'a phone token does not pair');
  const offer = token();
  await r.allow(r.tokens, offer);
  assert.equal((await get(e, r.m.path, { authorization: 'Bearer ' + offer })).status, 401, 'a pairing token is not a phone');
  assert.equal((await get(e, r.m.path + '?pair=1', { authorization: 'Bearer ' + offer })).status, 101);
  assert.equal(r.control.got.length, 1, 'the Mac heard of the one that got in');
  await r.control.leave();
  assert.equal((await get(e, r.m.path, { authorization: 'Bearer ' + r.tokens[0] })).code, 'offline');
});

test('a data socket is only for a phone that waits, once', async () => {
  const e = env(), r = await room(e);
  const { open } = await r.join();
  for (const n of [open, open + 1]) {
    const path = r.m.control + '?c=' + n;
    assert.equal((await get(e, path, r.m.headers(path))).status, 404, String(n));
  }
});

test('with a subscription asked for, a paired phone needs a pass and pairing does not', async () => {
  const e = env();
  Object.assign(e, PAID);
  const offer = token(), r = await room(e, { pair: offer });
  const auth = { authorization: 'Bearer ' + r.tokens[0] };
  const forged = (await pass({ PASS_KEY: 'another relay, also 32 characters!' }));
  for (const [sent, why] of [[undefined, 'none'], [forged, 'forged'], [await pass(e, { e: now() - 1 }), 'run out'], ['a.b', 'junk']]) {
    const headers = sent ? { ...auth, 'x-ma-pass': sent } : auth;
    assert.deepEqual([(await get(e, r.m.path, headers)).status, why], [402, why]);
  }
  assert.equal(r.control.got.length, 0, 'the Mac was not bothered');
  assert.equal((await get(e, r.m.path, { ...auth, 'x-ma-pass': await pass(e) })).status, 101);
  assert.equal((await get(e, r.m.path + '?pair=1', { authorization: 'Bearer ' + offer })).status, 101);
  e.PASS_KEY = 'short';
  assert.equal((await get(e, r.m.path, auth)).status, 500, 'a missing key opens nothing');
});

test('without a pass a connection is small and short', async t => {
  const e = env();
  Object.assign(e, PAID);
  const offer = token(), r = await room(e, { pair: offer });
  const { phone, data } = await r.join({}, offer, '?pair=1');
  const half = 'x'.repeat(LIMITS.free / 2);
  await data.say(half);
  await phone.say(half);
  assert.equal(phone.readyState, 1, 'up to the limit');
  await data.say('y');
  assert.deepEqual([phone.code, data.code, phone.got.length], [4008, 4008, 1]);

  const late = await r.join({}, offer, '?pair=1');
  t.mock.method(Date, 'now', () => new Date().getTime() + LIMITS.freeMs + 1000);
  await late.data.say('z');
  assert.equal(late.phone.code, 4008);
});

test('each cap closes the socket it was passed on, and its pair', async () => {
  const e = env(), r = await room(e);
  const over = async (side, message) => {
    const pair = await r.join();
    await pair[side].say(message);
    await settled();
    return [pair.phone.code, pair.data.code];
  };
  assert.deepEqual(await over('phone', 'x'.repeat(LIMITS.up + 1)), [4008, 4008]);
  assert.deepEqual(await over('data', 'x'.repeat(LIMITS.down + 1)), [4008, 4008]);
  assert.deepEqual(await over('phone', new ArrayBuffer(4)), [4008, 4008], 'text only');
  const fits = await r.join();
  await fits.phone.say('x'.repeat(LIMITS.up));
  await fits.data.say('x'.repeat(LIMITS.down));
  assert.equal(fits.phone.readyState, 1);
  const fast = await r.join();
  for (let i = 0; i <= LIMITS.rate * 2 && fast.phone.readyState === 1; i++) await fast.phone.say('p');
  assert.equal(fast.phone.code, 4008, 'too many a second');
  assert.ok(fast.data.got.length >= LIMITS.rate && fast.data.got.length <= LIMITS.rate * 2);
});

test('a phone that speaks before the Mac has joined is not following the protocol', async () => {
  const e = env(), r = await room(e);
  const phone = (await get(e, r.m.path, { authorization: 'Bearer ' + r.tokens[0] })).ws;
  await phone.say('me first');
  assert.equal(phone.code, 4008);
});

test('eight phones a room; one nobody answered gives up its place first', async () => {
  const e = env(), r = await room(e);
  const phone = () => get(e, r.m.path, { authorization: 'Bearer ' + r.tokens[0] });
  const lost = (await phone()).ws;
  await r.data(JSON.parse(r.control.got[0]).open);
  const waiting = (await phone()).ws;
  for (let i = 2; i < LIMITS.phones; i++) await r.join();
  assert.equal((await phone()).status, 101);
  assert.deepEqual([waiting.code, lost.readyState], [4000, 1]);
  await settled();
  for (const n of r.control.got.map(m => JSON.parse(m).open)) await r.data(n);
  assert.deepEqual(await phone().then(x => [x.status, x.code]), [503, 'full']);
});

test('revoking and switching off close what is open', async () => {
  const e = env(), r = await room(e, { phones: 2 });
  const a = await r.join({}, r.tokens[0]), b = await r.join({}, r.tokens[1]);
  await r.allow([r.tokens[1]]);
  await settled();
  assert.deepEqual([a.phone.code, a.data.code, b.phone.readyState], [4001, 4001, 1]);
  await b.data.leave();
  assert.equal(b.phone.code, 4000, 'the Mac closed its end');
});

test('a newer control socket replaces the old one, and pairs that run go on', async () => {
  const e = env(), r = await room(e);
  const running = await r.join();
  const unjoined = (await get(e, r.m.path, { authorization: 'Bearer ' + r.tokens[0] })).ws;
  const again = (await get(e, r.m.control, r.m.headers(r.m.control))).ws;
  await settled();
  assert.deepEqual([r.control.code, unjoined.code, running.phone.readyState], [4009, 4000, 1]);
  assert.equal((await get(e, r.m.path, { authorization: 'Bearer ' + r.tokens[0] })).status, 401, 'nobody until the Mac says who');
  await again.say(JSON.stringify({ allow: r.tokens.map(hashOf), pair: null }));
  assert.equal((await get(e, r.m.path, { authorization: 'Bearer ' + r.tokens[0] })).status, 101);
});

test('a control message that is not the contract closes the Mac', async () => {
  for (const bad of ['{', '{"allow":1,"pair":null}', '{"allow":["x"],"pair":null}', '{"allow":[],"pair":"x"}', JSON.stringify({ allow: Array(LIMITS.allow + 1).fill(hashOf('a')), pair: null })]) {
    const e = env(), r = await room(e);
    await r.control.say(bad);
    assert.equal(r.control.code, 4008, bad.slice(0, 40));
  }
  const e = env(), r = await room(e);
  await r.allow(Array.from({ length: LIMITS.allow }, token), token());
  assert.equal(r.control.readyState, 1, 'the most a Mac has fits its attachment');
});

test('connects are limited by address', async () => {
  const e = env({ connect: 2 }), m = mac();
  const status = ip => get(e, m.control, m.headers(m.control), ip).then(r => r.status);
  assert.deepEqual([await status('a'), await status('a'), await status('a'), await status('b')], [101, 101, 429, 101]);
  assert.equal((await worker.fetch(new Request('https://relay.example' + m.path), e)).status, 404, 'not a WebSocket');
});
