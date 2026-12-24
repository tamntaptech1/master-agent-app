// Master Agent push relay (docs/hub/protocol.md, "Notifications"). It holds the APNs and FCM keys and nothing else: no storage, no logs
// (wrangler.jsonc turns observability off, and nothing here writes to the console). The content of a notification arrives sealed by the
// Mac and is passed on as it is; the only words the relay adds are "A master needs you" (and, to a phone that asks for its ticket,
// "Notifications are on").
//
// Who may push to a phone: whoever the phone gave its ticket to. A ticket is made only by sending it to the device token itself (register),
// so knowing somebody's token is not enough, and nothing reaches Apple or Google from /v1/push without one.

const APNS = {
  apns: { host: 'api.push.apple.com', key: 'APNS_KEY_PRODUCTION', kid: 'KID_PRODUCTION' },
  'apns-sandbox': { host: 'api.sandbox.push.apple.com', key: 'APNS_KEY_SANDBOX', kid: 'KID_SANDBOX' },
};
const HEX = /^[0-9a-f]{64,200}$/;
const TOKEN = { apns: HEX, 'apns-sandbox': HEX, fcm: /^[A-Za-z0-9_:-]{64,1024}$/ };
export const TICKET_S = 30 * 24 * 3600;
const MAX_BODY = 4096;
/** The shortest TICKET_KEY the relay works with: without a secret one, anyone could make a ticket. */
export const MIN_TICKET_KEY = 32;
export const MAX_SEALED = 3000;
export const ALERT = 'A master needs you';
export const WELCOME = 'Notifications are on';

const utf8 = s => new TextEncoder().encode(s);
const b64 = b => btoa(String.fromCharCode(...new Uint8Array(b)));
const b64u = b => b64(b).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
const unb64 = s => Uint8Array.from(atob(s.replace(/-/g, '+').replace(/_/g, '/')), c => c.charCodeAt(0));
const pkcs8 = pem => unb64(pem.replace(/-----[^-]+-----|\s/g, ''));
const now = () => Math.floor(Date.now() / 1000);

const answer = (status, code, extra) => Response.json(code ? { code, ...extra } : {}, { status });

// ---- tickets ------------------------------------------------------------------------------------------------------

async function ticketKey(env) {
  const raw = await crypto.subtle.digest('SHA-256', utf8(env.TICKET_KEY));
  return crypto.subtle.importKey('raw', raw, 'AES-GCM', false, ['encrypt', 'decrypt']);
}

export async function makeTicket(env, service, token, expires = now() + TICKET_S) {
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const ct = await crypto.subtle.encrypt({ name: 'AES-GCM', iv }, await ticketKey(env), utf8(JSON.stringify([service, token, expires])));
  return b64u([...iv, ...new Uint8Array(ct)]);
}

async function openTicket(env, ticket) {
  try {
    const bytes = unb64(ticket);
    const plain = await crypto.subtle.decrypt({ name: 'AES-GCM', iv: bytes.slice(0, 12) }, await ticketKey(env), bytes.slice(12));
    const [service, token, expires] = JSON.parse(new TextDecoder().decode(plain));
    return TOKEN[service]?.test(token) && expires > now() ? { service, token } : null;
  } catch {
    return null;
  }
}

// ---- Apple --------------------------------------------------------------------------------------------------------

// Kept in the isolate's memory only: Apple refuses a provider token renewed too often, Google's lasts an hour.
const cache = new Map();
async function cached(name, seconds, make) {
  const hit = cache.get(name);
  if (hit && hit.until > now()) return hit.value;
  const value = await make();
  cache.set(name, { value, until: now() + seconds });
  return value;
}

async function jwt(pem, header, claims, algorithm, sign = algorithm) {
  const key = await crypto.subtle.importKey('pkcs8', pkcs8(pem), algorithm, false, ['sign']);
  const signed = b64u(utf8(JSON.stringify(header))) + '.' + b64u(utf8(JSON.stringify(claims)));
  return signed + '.' + b64u(await crypto.subtle.sign(sign, key, utf8(signed)));
}

async function apns(env, service, token, message) {
  const { host, key, kid } = APNS[service];
  if (!env[key]) return answer(501, 'not_configured');
  const bearer = await cached(service, 2400, () =>
    jwt(env[key], { alg: 'ES256', kid: env[kid] }, { iss: env.TEAM_ID, iat: now() }, { name: 'ECDSA', namedCurve: 'P-256' }, { name: 'ECDSA', hash: 'SHA-256' }));
  // The ticket travels as an alert too: iOS delivers a background push only when it likes. The app shows nothing for it while in front.
  const welcome = message.ticket !== undefined;
  // silent: iOS wakes the app to remove notifications of questions that are over, when and if it likes
  const silent = message.clear !== undefined;
  const body = welcome
    ? { aps: { alert: { body: WELCOME }, 'mutable-content': 1 }, ma_ticket: message.ticket }
    : silent
      ? { aps: { 'content-available': 1 }, ma_clear: message.clear }
      : { aps: { alert: { body: ALERT }, sound: 'default', 'mutable-content': 1 }, ma: message.sealed };
  const r = await fetch(`https://${host}/3/device/${token}`, {
    method: 'POST',
    headers: {
      authorization: 'bearer ' + bearer,
      'apns-topic': env.TOPIC,
      // Apple refuses a silent push sent any other way
      'apns-push-type': silent ? 'background' : 'alert',
      'apns-priority': silent ? '5' : '10',
      // a phone that is off for a moment still gets it; after an hour the question is old news
      'apns-expiration': String(now() + 3600),
    },
    body: JSON.stringify(body),
  });
  if (r.status === 200) return null;
  const reason = (await r.json().catch(() => ({}))).reason || String(r.status);
  if (r.status === 410 || reason === 'BadDeviceToken' || reason === 'DeviceTokenNotForTopic') return answer(410, 'gone', { reason });
  return answer(502, 'upstream', { reason });
}

// ---- Google -------------------------------------------------------------------------------------------------------

async function googleToken(account) {
  const iat = now();
  const assertion = await jwt(
    account.private_key,
    { alg: 'RS256', typ: 'JWT' },
    { iss: account.client_email, scope: 'https://www.googleapis.com/auth/firebase.messaging', aud: account.token_uri, iat, exp: iat + 3600 },
    { name: 'RSASSA-PKCS1-v1_5', hash: 'SHA-256' });
  const r = await fetch(account.token_uri, {
    method: 'POST',
    headers: { 'content-type': 'application/x-www-form-urlencoded' },
    body: new URLSearchParams({ grant_type: 'urn:ietf:params:oauth:grant-type:jwt-bearer', assertion }).toString(),
  });
  const token = r.ok && (await r.json()).access_token;
  if (!token) throw new Error('google auth');
  return token;
}

async function fcm(env, token, message) {
  if (!env.FCM_SERVICE_ACCOUNT) return answer(501, 'not_configured');
  const account = JSON.parse(env.FCM_SERVICE_ACCOUNT);
  const bearer = await cached('fcm', 3000, () => googleToken(account));
  // data only: the app opens the seal and words the notification itself
  const data = message.ticket !== undefined ? { ma_ticket: message.ticket } : message.clear !== undefined ? { ma_clear: message.clear } : { ma: message.sealed };
  const r = await fetch(`https://fcm.googleapis.com/v1/projects/${account.project_id}/messages:send`, {
    method: 'POST',
    headers: { authorization: 'Bearer ' + bearer, 'content-type': 'application/json' },
    body: JSON.stringify({ message: { token, data, android: { priority: 'HIGH', ttl: '3600s' } } }),
  });
  if (r.status === 200) return null;
  const error = (await r.json().catch(() => ({}))).error || {};
  const reason = error.details?.find(d => d.errorCode)?.errorCode || error.status || String(r.status);
  const gone = reason === 'UNREGISTERED' || (reason === 'INVALID_ARGUMENT' && /registration token/i.test(error.message || ''));
  return gone ? answer(410, 'gone', { reason }) : answer(502, 'upstream', { reason });
}

// ---- requests -----------------------------------------------------------------------------------------------------

async function within(limiter, key) {
  return (await limiter.limit({ key })).success;
}

async function hash(s) {
  return b64u(await crypto.subtle.digest('SHA-256', utf8(s)));
}

async function body(req) {
  const length = Number(req.headers.get('content-length'));
  if (!(length > 0 && length <= MAX_BODY)) return null;
  try {
    const v = JSON.parse(await req.text());
    return v && typeof v === 'object' ? v : null;
  } catch {
    return null;
  }
}

const send = (env, service, token, message) => (service === 'fcm' ? fcm(env, token, message) : apns(env, service, token, message));

async function handle(req, env) {
  const path = new URL(req.url).pathname;
  if (req.method !== 'POST' || !['/v1/register', '/v1/push', '/v1/clear'].includes(path)) return answer(404, 'not_found');
  // a missing or short secret hashes to a key anyone can work out: do nothing at all
  if (typeof env.TICKET_KEY !== 'string' || env.TICKET_KEY.length < MIN_TICKET_KEY) return answer(500, 'not_configured');
  const from = req.headers.get('cf-connecting-ip') || '?';
  if (!(await within(path === '/v1/register' ? env.REGISTER : env.PER_IP, from))) return answer(429, 'slow_down');
  const v = await body(req);
  if (!v) return answer(400, 'bad_request');

  if (path === '/v1/register') {
    const { service, token } = v;
    if (typeof token !== 'string' || !Object.hasOwn(TOKEN, service) || !TOKEN[service].test(token)) return answer(400, 'bad_request');
    if (!(await within(env.REGISTER, await hash(token)))) return answer(429, 'slow_down');
    // the ticket goes to the device, never into this answer: only who holds the token's phone gets it
    return (await send(env, service, token, { ticket: await makeTicket(env, service, token) })) || answer(202);
  }

  const { ticket, sealed } = v;
  if (typeof ticket !== 'string' || typeof sealed !== 'string' || sealed.length > MAX_SEALED || !/^[A-Za-z0-9+/]+=*$/.test(sealed)) return answer(400, 'bad_request');
  const to = await openTicket(env, ticket);
  if (!to) return answer(401, 'bad_ticket');
  // silent pushes have their own count: they never take the room of a question
  const clear = path === '/v1/clear';
  if (!(await within(env.PER_DEVICE, (clear ? 'clear:' : '') + await hash(to.token)))) return answer(429, 'slow_down');
  return (await send(env, to.service, to.token, clear ? { clear: sealed } : { sealed })) || answer(200);
}

export default {
  async fetch(req, env) {
    try {
      return await handle(req, env);
    } catch {
      // nothing about the request is written anywhere, not even why it failed
      return answer(500, 'failed');
    }
  },
};
