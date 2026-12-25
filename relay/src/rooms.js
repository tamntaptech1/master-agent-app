// Who gets into a room (room.js): checked here, before the room is woken, so that a stranger costs one request and nothing else.
// The Mac signs with the key its room is named after; a phone shows its token (checked by the room, which holds the Mac's list) and, where
// the relay asks for a subscription, a pass (pass.js).
import { openPass, usable } from './pass.js';
import { b64u, unb64, hash, answer, utf8 } from './util.js';

export const ROUTE = /^\/v1\/r\/([A-Za-z0-9_-]{22})(\/mac)?$/;
/** How far the Mac's clock may be off. */
export const SKEW_S = 300;
const TOKEN = /^[A-Za-z0-9_-]{43}$/;

export const roomOf = async publicKey => b64u(await crypto.subtle.digest('SHA-256', publicKey)).slice(0, 22);
export const signedText = (room, path, time) => utf8(`ma-relay/1\n${room}\n${path}\n${time}`);

async function signedByTheRoomsMac(req, room, path) {
  try {
    const time = req.headers.get('x-ma-time');
    if (!(Math.abs(Date.now() / 1000 - Number(time)) <= SKEW_S)) return false;
    const key = unb64(req.headers.get('x-ma-key'));
    if (key.length !== 32 || (await roomOf(key)) !== room) return false;
    const imported = await crypto.subtle.importKey('raw', key, { name: 'Ed25519' }, false, ['verify']);
    return await crypto.subtle.verify({ name: 'Ed25519' }, imported, unb64(req.headers.get('x-ma-sig')), signedText(room, path, time));
  } catch {
    return false;
  }
}

function enter(env, room, headers) {
  const stub = env.ROOMS.get(env.ROOMS.idFromName(room));
  // nothing the client sent goes in: only what was checked here
  return stub.fetch(new Request('https://room/', { headers: { upgrade: 'websocket', ...headers } }));
}

export async function connect(req, env, url) {
  const [, room, mac] = url.pathname.match(ROUTE);
  if (req.method !== 'GET' || req.headers.get('upgrade')?.toLowerCase() !== 'websocket') return answer(404, 'not_found');
  const from = req.headers.get('cf-connecting-ip') || '?';
  if (!(await env.CONNECT.limit({ key: from })).success) return answer(429, 'slow_down');

  if (mac) {
    if (!(await signedByTheRoomsMac(req, room, url.pathname + url.search))) return answer(401, 'signature');
    const n = url.searchParams.get('c');
    if (n === null) return enter(env, room, { 'x-role': 'mac' });
    if (!/^\d{1,10}$/.test(n)) return answer(400, 'bad_request');
    return enter(env, room, { 'x-role': 'data', 'x-n': n });
  }

  const token = req.headers.get('authorization')?.replace(/^Bearer /, '') ?? '';
  if (!TOKEN.test(token)) return answer(401, 'token');
  const pair = url.searchParams.get('pair') === '1';
  let pass = null;
  if (env.REQUIRE_PASS) {
    // a subscription asked for with no key to check it: nobody gets in, so that the mistake is seen
    if (!usable(env)) return answer(500, 'not_configured');
    const sent = req.headers.get('x-ma-pass');
    pass = sent ? await openPass(env, sent) : null;
    // pairing is free (and small: room.js); everything else needs the subscription
    if (!pass && !pair) return answer(402, 'pass');
    // a pass is one person's: copied around, it is held to one person's pace
    if (pass && !(await env.CONNECT.limit({ key: 'pass:' + pass.s })).success) return answer(429, 'slow_down');
  }
  return enter(env, room, {
    'x-role': pair ? 'pair' : 'phone',
    'x-hash': await hash(token),
    'x-free': env.REQUIRE_PASS && !pass ? '1' : '0',
    'x-sandbox': pass?.t ? '1' : '0',
  });
}
