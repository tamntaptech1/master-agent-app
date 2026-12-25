// Stand-ins for Apple, Google and Cloudflare (rate limiter, Durable Objects), for running the worker with no network and no wrangler.
import { generateKeyPairSync } from 'node:crypto';
import { Room } from '../src/room.js';

// Node refuses a 101 answer and has no WebSocketPair: what the Workers runtime adds, as far as the room uses it.
const Plain = globalThis.Response;
globalThis.Response = class extends Plain {
  constructor(body, init = {}) {
    super(body, init.status === 101 ? { ...init, status: 200 } : init);
    if (init.status === 101) {
      Object.defineProperty(this, 'status', { value: 101 });
      this.webSocket = init.webSocket;
    }
  }
};

/** The room's end of a socket. `far` is who holds the other end: `message(data)` and `closed(code)`. */
class Socket {
  constructor() {
    this.readyState = 1;
    this.far = null;
    this.got = [];
    this.code = undefined;
  }
  serializeAttachment(v) {
    const s = JSON.stringify(v);
    if (s.length > 16_384) throw new Error('attachment too large: ' + s.length);
    this.attachment = s;
  }
  deserializeAttachment() {
    return JSON.parse(this.attachment);
  }
  send(data) {
    if (this.readyState !== 1) throw new Error('send after close');
    if (this.far) this.far.message(data);
    else this.got.push(data);
  }
  close(code) {
    if (this.readyState !== 1) throw new Error('closed twice');
    this.readyState = 2;
    this.code = code;
    this.far?.closed(code);
    // the runtime calls back once the other side answers the close
    this.pending = Promise.resolve().then(() => this.room.webSocketClose(this, code));
  }
  /** The other end speaks, or leaves. */
  say(data) {
    return this.room.webSocketMessage(this, data);
  }
  leave(code = 1000) {
    if (this.readyState !== 1) return;
    this.readyState = 3;
    this.code = code;
    return this.room.webSocketClose(this, code);
  }
}

let pair;
globalThis.WebSocketPair = class {
  constructor() {
    pair = new Socket();
    this[0] = { socket: pair };
    this[1] = pair;
  }
};

/** The ROOMS binding: one Room per name, alive as long as the test. */
export function rooms() {
  const all = new Map();
  const make = () => {
    const sockets = [];
    const room = new Room({
      acceptWebSocket(ws, tags) {
        ws.tags = tags;
        ws.room = room;
        sockets.push(ws);
      },
      getWebSockets: tag => sockets.filter(ws => ws.readyState !== 3 && ws.tags.includes(tag)),
    });
    return room;
  };
  return {
    all,
    idFromName: name => name,
    get: id => {
      if (!all.has(id)) all.set(id, make());
      return { fetch: req => all.get(id).fetch(req) };
    },
  };
}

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
    CONNECT: limiter(limits.connect ?? 1000), ROOMS: rooms(),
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
