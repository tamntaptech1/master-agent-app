// node --test relay/test/
import test from 'node:test';
import assert from 'node:assert/strict';
import { verify } from 'node:crypto';
import worker, { ALERT, MAX_SEALED, WELCOME, makeTicket } from '../src/worker.js';
import { env, upstream } from './fakes.mjs';

const TOKEN = 'ab'.repeat(32);
const FCM = 'f'.repeat(150);

async function post(e, path, body, ip = '192.0.2.1') {
  const text = typeof body === 'string' ? body : JSON.stringify(body);
  const r = await worker.fetch(new Request('https://relay.example' + path, { method: 'POST', headers: { 'content-length': String(text.length), 'cf-connecting-ip': ip }, body: text }), e);
  return { status: r.status, ...(await r.json()) };
}

/** The ticket as the phone gets it: out of the push to its token, never out of the answer to register. */
async function ticketFor(e, calls, service = 'apns-sandbox', token = TOKEN) {
  const answer = await post(e, '/v1/register', { service, token });
  assert.deepEqual(answer, { status: 202 });
  const sent = JSON.parse(calls.at(-1).body);
  return sent.ma_ticket ?? sent.message.data.ma_ticket;
}

function claims(jwt, key, options = {}) {
  const [head, body, signature] = jwt.split('.');
  assert.ok(verify('sha256', Buffer.from(head + '.' + body), { key, ...options }, Buffer.from(signature, 'base64url')), 'signature');
  return { ...JSON.parse(Buffer.from(head, 'base64url')), ...JSON.parse(Buffer.from(body, 'base64url')) };
}

test('the ticket goes to the device only, and a push with it carries the sealed words and nothing else', async () => {
  const e = env(), calls = upstream();
  const ticket = await ticketFor(e, calls);
  assert.equal(calls[0].url, `https://api.sandbox.push.apple.com/3/device/${TOKEN}`);
  assert.deepEqual(JSON.parse(calls[0].body), { aps: { alert: { body: WELCOME }, 'mutable-content': 1 }, ma_ticket: ticket });
  assert.ok(!ticket.includes(TOKEN));

  assert.deepEqual(await post(e, '/v1/push', { ticket, sealed: 'c2VhbGVk', extra: 'not passed on' }), { status: 200 });
  const push = calls.at(-1);
  assert.deepEqual(JSON.parse(push.body), { aps: { alert: { body: ALERT }, sound: 'default', 'mutable-content': 1 }, ma: 'c2VhbGVk' });
  assert.equal(push.headers['apns-topic'], 'com.example.app');
  const c = claims(push.headers.authorization.replace('bearer ', ''), e.keys.sandbox, { dsaEncoding: 'ieee-p1363' });
  assert.deepEqual([c.kid, c.iss, c.alg], ['KS', 'TEAM', 'ES256']);
});

test('FCM gets a data message signed for with the service account', async () => {
  const e = env(), calls = upstream();
  const ticket = await ticketFor(e, calls, 'fcm', FCM);
  assert.equal((await post(e, '/v1/push', { ticket, sealed: 'c2VhbGVk' })).status, 200);
  const push = calls.at(-1);
  assert.equal(push.url, 'https://fcm.googleapis.com/v1/projects/p/messages:send');
  assert.deepEqual(JSON.parse(push.body).message, { token: FCM, data: { ma: 'c2VhbGVk' }, android: { priority: 'HIGH', ttl: '3600s' } });
  const auth = calls.find(c => c.url.includes('oauth2'));
  const c = claims(new URLSearchParams(auth.body).get('assertion'), e.keys.google);
  assert.equal(c.scope, 'https://www.googleapis.com/auth/firebase.messaging');
});

test('a stranger reaches nobody: no ticket, a forged one or an expired one never reaches Apple or Google', async () => {
  const e = env(), calls = upstream();
  const ticket = await ticketFor(e, calls);
  const before = calls.length;
  const forged = ticket.slice(0, 20) + (ticket[20] === 'A' ? 'B' : 'A') + ticket.slice(21);
  const expired = await makeTicket(e, 'apns-sandbox', TOKEN, Math.floor(Date.now() / 1000) - 1);
  const elsewhere = await makeTicket({ TICKET_KEY: 'another relay' }, 'apns-sandbox', TOKEN);
  for (const bad of [forged, expired, elsewhere, TOKEN, '']) assert.equal((await post(e, '/v1/push', { ticket: bad, sealed: 'eA==' })).code, 'bad_ticket', bad);
  for (const body of [{ token: TOKEN, sealed: 'eA==' }, { ticket, sealed: 'not base64 <' }, { ticket, sealed: 'A'.repeat(MAX_SEALED + 1) }, 'junk', 'null']) {
    assert.equal((await post(e, '/v1/push', body)).status, 400);
  }
  for (const body of [{ service: 'apns', token: '../etc' }, { service: 'toString', token: TOKEN }, { service: 'sms', token: TOKEN }]) assert.equal((await post(e, '/v1/register', body)).status, 400);
  assert.equal((await post(e, '/v1/push', 'x'.repeat(5000))).status, 400, 'too big to read');
  assert.equal((await worker.fetch(new Request('https://relay.example/v1/push'), e)).status, 404);
  assert.equal(calls.length, before, 'nothing left the relay');
});

test('a clear is silent, sent as Apple asks, and takes no room from a question', async () => {
  const e = env({ device: 2 }), calls = upstream();
  const ticket = await ticketFor(e, calls);
  const clear = () => post(e, '/v1/clear', { ticket, sealed: 'c2VhbGVk' });
  assert.deepEqual(await clear(), { status: 200 });
  const sent = calls.at(-1);
  assert.deepEqual(JSON.parse(sent.body), { aps: { 'content-available': 1 }, ma_clear: 'c2VhbGVk' });
  assert.deepEqual([sent.headers['apns-push-type'], sent.headers['apns-priority']], ['background', '5']);
  assert.deepEqual([(await clear()).status, (await clear()).status], [200, 429]);
  assert.equal((await post(e, '/v1/push', { ticket, sealed: 'eA==' })).status, 200, 'the question still goes out');
  assert.equal(calls.at(-1).headers['apns-push-type'], 'alert');
  assert.equal((await post(e, '/v1/clear', { ticket: 'forged', sealed: 'eA==' })).code, 'bad_ticket');
});

test('each device and each address is rate limited', async () => {
  const e = env({ device: 2, ip: 4, register: 2 }), calls = upstream();
  const ticket = await ticketFor(e, calls);
  const push = ip => post(e, '/v1/push', { ticket, sealed: 'eA==' }, ip).then(r => r.status);
  assert.deepEqual([await push('a'), await push('b'), await push('c')], [200, 200, 429], 'one device, many addresses');
  assert.deepEqual([await push('d'), await push('d'), await push('d'), await push('d'), await push('d')], [429, 429, 429, 429, 429]);
  assert.equal((await post(e, '/v1/register', { service: 'apns', token: TOKEN }, 'r')).status, 202);
  assert.equal((await post(e, '/v1/register', { service: 'apns', token: TOKEN }, 'r2')).status, 429, 'one token, many addresses');
});

test('a dead token is told apart from a failure, and nothing is ever written to the console', async t => {
  const written = [];
  for (const k of ['log', 'info', 'warn', 'error', 'debug']) t.mock.method(console, k, (...a) => written.push(a));
  const e = env();
  let calls = upstream();
  const ticket = await ticketFor(e, calls);
  const fcmTicket = await ticketFor(e, calls, 'fcm', FCM);
  const push = tk => post(e, '/v1/push', { ticket: tk, sealed: 'eA==' });
  upstream(() => Response.json({ reason: 'Unregistered' }, { status: 410 }));
  assert.equal((await push(ticket)).code, 'gone');
  upstream(() => Response.json({ reason: 'TooManyRequests' }, { status: 429 }));
  assert.deepEqual(await push(ticket), { status: 502, code: 'upstream', reason: 'TooManyRequests' });
  upstream(url => (url.includes('oauth2') ? null : Response.json({ error: { status: 'NOT_FOUND', details: [{ errorCode: 'UNREGISTERED' }] } }, { status: 404 })));
  assert.equal((await push(fcmTicket)).code, 'gone');
  upstream(() => { throw new Error('network down: ' + TOKEN); });
  assert.deepEqual(await push(ticket), { status: 500, code: 'failed' });
  assert.deepEqual(written, []);
});

test('without a real TICKET_KEY the relay does nothing, so that nobody can make a ticket', async () => {
  for (const key of [undefined, '', 'short']) {
    const e = env(), calls = upstream();
    // the ticket a stranger works out from the missing secret
    const forged = await makeTicket({ TICKET_KEY: key }, 'apns-sandbox', TOKEN);
    e.TICKET_KEY = key;
    assert.deepEqual(await post(e, '/v1/push', { ticket: forged, sealed: 'c2VhbGVk' }), { status: 500, code: 'not_configured' });
    assert.deepEqual(await post(e, '/v1/register', { service: 'apns-sandbox', token: TOKEN }), { status: 500, code: 'not_configured' });
    assert.equal(calls.length, 0);
  }
});
