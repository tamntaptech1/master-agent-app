// One Mac's room: its control socket, and a data socket of the Mac for each phone that is connected. The room is a dumb pipe: what comes in
// on one of a pair goes out on the other, sealed end to end, unread. docs/hub/protocol.md, "Remote access".
//
// It must hibernate between messages, which is what makes it cost a few cents (billed only while handling one): sockets are accepted with
// acceptWebSocket, everything it must remember is in a socket's attachment, and there are no timers, no storage and no requests out.
// test/hibernation.test.mjs holds it to that. The counters below are in memory and start over after a hibernation: an idle room has nothing
// to count.
export const LIMITS = {
  up: 16 << 20, // one message, phone to Mac
  down: 2 << 20, // one message, Mac to phone
  free: 64 << 10, // everything on a connection without a pass (pairing)
  freeMs: 120_000,
  rate: 50, // messages a second per socket
  phones: 8,
  allow: 64,
  day: 2 * 2 ** 30, // bytes per room per day
  sandboxDay: 200 << 20,
};
/** Close codes of the contract. */
export const END = 4000, REVOKED = 4001, LIMIT = 4008, REPLACED = 4009;
const HASH = /^[A-Za-z0-9_-]{43}$/;

const refuse = (status, code) => Response.json({ code }, { status });
const open = ws => ws.readyState === 1;

export class Room {
  constructor(ctx) {
    this.ctx = ctx;
    this.rates = new WeakMap();
    this.used = { day: 0, bytes: 0 };
  }

  sockets(tag) {
    return this.ctx.getWebSockets(tag).filter(open);
  }

  control() {
    return this.sockets('m').find(ws => ws.deserializeAttachment().k === 'm');
  }

  /** The Worker's gate (rooms.js) has checked who asks; only it reaches this, and only with the headers it writes itself. */
  async fetch(req) {
    const h = k => req.headers.get(k);
    const role = h('x-role');
    let tags, attachment, control;

    if (role === 'mac') {
      // the newest wins: the old one is a connection the Mac gave up on
      for (const ws of this.sockets('m')) this.end(ws, REPLACED, { k: 'x' });
      this.dropUnjoined();
      tags = ['m'];
      attachment = { k: 'm', allow: [], pair: null };
    } else if (role === 'data') {
      const n = h('x-n');
      if (!this.sockets('p:' + n).length || this.sockets('d:' + n).length) return refuse(404, 'gone');
      tags = ['d', 'd:' + n];
      attachment = { k: 'd', n };
    } else {
      control = this.control();
      if (!control) return refuse(404, 'offline');
      const pair = role === 'pair', hash = h('x-hash');
      const { allow, pair: offered } = control.deserializeAttachment();
      if (pair ? hash !== offered : !allow.includes(hash)) return refuse(401, 'token');
      const phones = this.sockets('p');
      if (phones.length >= LIMITS.phones) {
        // one that nobody ever answered makes room: a connection that died without saying so
        const idle = phones.filter(ws => !this.peer(ws)).sort((a, b) => a.deserializeAttachment().at - b.deserializeAttachment().at)[0];
        if (!idle) return refuse(503, 'full');
        this.end(idle, END);
      }
      const n = String(crypto.getRandomValues(new Uint32Array(1))[0]);
      tags = ['p', 'p:' + n];
      attachment = { k: 'p', n, hash, pair, free: h('x-free') === '1', sandbox: h('x-sandbox') === '1', bytes: 0, at: Date.now() };
    }

    const [client, server] = Object.values(new WebSocketPair());
    this.ctx.acceptWebSocket(server, tags);
    server.serializeAttachment(attachment);
    if (control) control.send(JSON.stringify({ open: Number(attachment.n) }));
    return new Response(null, { status: 101, webSocket: client });
  }

  /** The other socket of a pair. */
  peer(ws) {
    const { k, n } = ws.deserializeAttachment();
    return k === 'p' ? this.sockets('d:' + n)[0] : k === 'd' ? this.sockets('p:' + n)[0] : undefined;
  }

  end(ws, code, attachment) {
    if (attachment) ws.serializeAttachment(attachment);
    try {
      ws.close(code);
    } catch {
      // closing already
    }
  }

  /** Both sockets of a pair. */
  cut(ws, code) {
    const other = this.peer(ws);
    this.end(ws, code);
    if (other) this.end(other, code);
  }

  dropUnjoined() {
    for (const ws of this.sockets('p')) if (!this.peer(ws)) this.end(ws, END);
  }

  tooFast(ws) {
    const second = Math.floor(Date.now() / 1000);
    let r = this.rates.get(ws);
    if (r?.second !== second) this.rates.set(ws, (r = { second, count: 0 }));
    return ++r.count > LIMITS.rate;
  }

  spent(bytes, sandbox) {
    const day = Math.floor(Date.now() / 86_400_000);
    if (this.used.day !== day) this.used = { day, bytes: 0 };
    this.used.bytes += bytes;
    return this.used.bytes > (sandbox ? LIMITS.sandboxDay : LIMITS.day);
  }

  async webSocketMessage(ws, message) {
    if (!open(ws)) return;
    const a = ws.deserializeAttachment();
    // sealed frames are base64 text: a length is a size
    if (typeof message !== 'string' || this.tooFast(ws)) return this.cut(ws, LIMIT);
    if (a.k === 'm') return this.allowed(ws, message);
    if (a.k !== 'p' && a.k !== 'd') return;
    if (message.length > (a.k === 'p' ? LIMITS.up : LIMITS.down)) return this.cut(ws, LIMIT);
    const other = this.peer(ws);
    // nobody on the other side: the hub speaks first, so a phone that talks now is not following the protocol
    if (!other) return this.end(ws, LIMIT);
    const phone = a.k === 'p' ? ws : other;
    const p = a.k === 'p' ? a : phone.deserializeAttachment();
    if (p.free) {
      p.bytes += message.length;
      if (p.bytes > LIMITS.free || Date.now() - p.at > LIMITS.freeMs) return this.cut(ws, LIMIT);
      phone.serializeAttachment(p);
    }
    if (this.spent(message.length, p.sandbox)) return this.cut(ws, LIMIT);
    other.send(message);
  }

  /** The Mac said who may come in. */
  allowed(ws, message) {
    let v;
    try {
      v = JSON.parse(message);
    } catch {
      return this.end(ws, LIMIT);
    }
    const hash = h => typeof h === 'string' && HASH.test(h);
    if (!Array.isArray(v?.allow) || v.allow.length > LIMITS.allow || !v.allow.every(hash) || !(v.pair === null || hash(v.pair))) return this.end(ws, LIMIT);
    ws.serializeAttachment({ k: 'm', allow: v.allow, pair: v.pair });
    // a pairing connection stays: its code is used the moment it pairs, and the hub ends it itself
    for (const phone of this.sockets('p')) {
      const p = phone.deserializeAttachment();
      if (!p.pair && !v.allow.includes(p.hash)) this.cut(phone, REVOKED);
    }
  }

  async webSocketClose(ws) {
    const a = ws.deserializeAttachment();
    // finishes the closing handshake of a side that closed first
    this.end(ws, END);
    const other = this.peer(ws);
    if (other) this.end(other, END);
    // the Mac left: a phone that waits for it would wait for nothing (pairs that run have their own sockets)
    if (a.k === 'm' && !this.control()) this.dropUnjoined();
  }

  async webSocketError(ws) {
    return this.webSocketClose(ws);
  }
}
