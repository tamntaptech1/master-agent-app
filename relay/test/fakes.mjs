// Stand-ins for Apple, Google and Cloudflare's rate limiter, for running the worker with no network.
import { generateKeyPairSync } from 'node:crypto';

const pem = k => k.export({ type: 'pkcs8', format: 'pem' });

/** A limiter like the binding's: `limit` calls of one key, then no. */
export function limiter(limit) {
  const seen = new Map();
  return { limit: async ({ key }) => (seen.set(key, (seen.get(key) || 0) + 1), { success: seen.get(key) <= limit }) };
}

export function env(limits = {}) {
  const sandbox = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const production = generateKeyPairSync('ec', { namedCurve: 'P-256' });
  const google = generateKeyPairSync('rsa', { modulusLength: 2048 });
  return {
    keys: { sandbox: sandbox.publicKey, production: production.publicKey, google: google.publicKey },
    TEAM_ID: 'TEAM', TOPIC: 'com.example.app', KID_SANDBOX: 'KS', KID_PRODUCTION: 'KP',
    APNS_KEY_SANDBOX: pem(sandbox.privateKey), APNS_KEY_PRODUCTION: pem(production.privateKey),
    FCM_SERVICE_ACCOUNT: JSON.stringify({ project_id: 'p', client_email: 'relay@p', token_uri: 'https://oauth2.googleapis.com/token', private_key: pem(google.privateKey) }),
    TICKET_KEY: 'test ticket key, 32 characters long',
    PER_IP: limiter(limits.ip ?? 1000), PER_DEVICE: limiter(limits.device ?? 1000), REGISTER: limiter(limits.register ?? 1000),
  };
}

/** Replaces fetch: every call is recorded, `reply(url)` may answer it instead of the 200 of a happy Apple or Google. */
export function upstream(reply) {
  const calls = [];
  globalThis.fetch = async (url, init) => {
    calls.push({ url: String(url), headers: init.headers, body: init.body });
    return reply?.(String(url)) ?? (String(url).includes('oauth2') ? Response.json({ access_token: 'ya29.fake' }) : new Response(null, { status: 200 }));
  };
  return calls;
}
