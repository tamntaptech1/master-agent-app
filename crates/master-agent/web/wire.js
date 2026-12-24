// The browser's side of the hub protocol (docs/hub/protocol.md): the pairing link, the key schedule, the sealed frames and one connection.
// No DOM here: the page (app.js) draws what this hands it. crypto.js gives X25519, ChaCha20-Poly1305 and HKDF-SHA256, because a page served
// over plain http has no crypto.subtle (getRandomValues works there).
(() => {
  'use strict';
  const PROTO = 1;
  const PING_MS = 15000, SILENCE_MS = 40000, DIAL_MS = 4000;
  const C = globalThis.maCrypto;
  const enc = new TextEncoder(), dec = new TextDecoder();

  const b64 = (u) => { let s = ''; for (let i = 0; i < u.length; i += 0x8000) s += String.fromCharCode.apply(null, u.subarray(i, i + 0x8000)); return btoa(s); };
  const unb64 = (s) => Uint8Array.from(atob(String(s).replace(/-/g, '+').replace(/_/g, '/')), (c) => c.charCodeAt(0));
  const random = (n) => crypto.getRandomValues(new Uint8Array(n));
  const join = (a, b) => { const o = new Uint8Array(a.length + b.length); o.set(a); o.set(b, a.length); return o; };
  const derive = (key, salt, info) => C.hkdf(C.sha256, key, salt, enc.encode(info), 32);

  // one direction each way: the nonce is the message's number in its direction (four zero bytes, then 64 bits big endian)
  function channel(psk, salt) {
    const send = derive(psk, salt, 'ma-hub/1 c2s'), recv = derive(psk, salt, 'ma-hub/1 s2c');
    let sent = 0, got = 0;
    const nonce = (n) => { const b = new Uint8Array(12); new DataView(b.buffer).setBigUint64(4, BigInt(n)); return b; };
    return {
      seal: (text) => b64(C.chacha20poly1305(send, nonce(sent++)).encrypt(enc.encode(text))),
      // throws on a wrong key, a tampered, replayed or reordered message
      open: (msg) => { const p = C.chacha20poly1305(recv, nonce(got)).decrypt(unb64(msg)); got++; return dec.decode(p); },
    };
  }

  // What a pairing link says: {code} (the one-time secret), {newer: true} for a link of a later format, null for anything else. Takes the
  // page's own link (http://mac:port/#v=1&k=...), its fragment alone, and the app's (masteragent://pair#...).
  function parseLink(text) {
    const s = String(text || '').trim(), at = s.indexOf('#');
    if (at < 0) return null;
    const q = new URLSearchParams(s.slice(at + 1));
    const v = q.get('v'), k = q.get('k');
    if (!v || !k) return null;
    if (v !== '1') return { newer: true };
    return /^[A-Za-z0-9_-]{43}$/.test(k) ? { code: k } : null;
  }

  // One connection. `paired` {device, key} or `code` (to pair). Calls: welcome(msg, {device, key} when it just paired), event(msg),
  // rtt(ms), down(why, detail): 'refused' (the hub's reason), 'revoked', 'lost'. down is called once; close() calls nothing.
  function connect({ url, name, paired, code, on }) {
    let ws, ch = null, over = false, welcomed = false, heard = Date.now(), beat = null, salt = null, mine = null;
    const started = Date.now();
    const end = (why, detail) => {
      if (over) return;
      over = true;
      clearInterval(beat); clearTimeout(dial);
      try { ws.close(); } catch (e) { /* already closed */ }
      if (why) on.down(why, detail);
    };
    const send = (obj) => {
      if (over || !welcomed || ws.readyState !== 1) return false;
      ws.send(ch.seal(JSON.stringify(obj)));
      return true;
    };
    const dial = setTimeout(() => { if (!welcomed) end('lost'); }, DIAL_MS * 2);
    try { ws = new WebSocket(url); } catch (e) { setTimeout(() => end('lost'), 0); return { send: () => false, close: () => { over = true; } }; }
    ws.onclose = () => end('lost');
    ws.onerror = () => end('lost');
    const hello = (msg) => {
      const nonce = random(32), theirs = unb64(msg.nonce);
      salt = join(theirs, nonce);
      const auth = { t: 'auth', nonce: b64(nonce) };
      let psk;
      if (code) {
        mine = random(32);
        auth.pair = true;
        auth.epk = b64(C.x25519.getPublicKey(mine));
        psk = unb64(code);
      } else {
        auth.device = paired.device;
        psk = unb64(paired.key);
      }
      ch = channel(psk, salt);
      auth.box = ch.seal(JSON.stringify({ proto: [PROTO, PROTO], name, platform: 'web' }));
      ws.send(JSON.stringify(auth));
    };
    const welcome = (msg) => {
      let fresh = null;
      if (code) {
        const key = derive(join(C.x25519.getSharedSecret(mine, unb64(msg.epk)), unb64(code)), salt, 'ma-hub/1 device');
        ch = channel(key, salt); // after welcome both sides speak with the device key, counters back to 0
        fresh = { device: msg.device, key: b64(key) };
      }
      welcomed = true;
      beat = setInterval(() => {
        if (Date.now() - heard > SILENCE_MS) return end('lost');
        send({ op: 'ping', rid: 'ping', ts: Date.now() - started });
      }, PING_MS);
      on.welcome(msg, fresh);
      send({ op: 'ping', rid: 'ping', ts: Date.now() - started });
    };
    ws.onmessage = (e) => {
      if (over) return;
      heard = Date.now();
      let msg;
      try {
        const raw = String(e.data);
        if (!welcomed) {
          // before the welcome a message that starts with { is plain: the hub's hello, or why it says no
          if (raw.startsWith('{')) {
            const v = JSON.parse(raw);
            if (v.t === 'hub' && !ch) return hello(v);
            return end(v.t === 'denied' ? 'refused' : 'lost', v.reason);
          }
          return welcome(JSON.parse(ch.open(raw)));
        }
        msg = JSON.parse(ch.open(raw));
      } catch (err) {
        return end('lost');
      }
      if (msg.ev === 'reply' && msg.rid === 'ping') return on.rtt(Math.max(0, Date.now() - started - (msg.ts || 0)));
      on.event(msg);
      if (msg.ev === 'bye') end(msg.reason === 'revoked' ? 'revoked' : 'lost', msg.reason);
    };
    return { send, close: () => end() };
  }

  globalThis.maWire = { PROTO, parseLink, connect, b64, unb64 };
})();
