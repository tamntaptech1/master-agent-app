//! One browser connection, from its request head to its end. Transport-agnostic past the upgrade: the session only sees inbound bytes on a channel and
//! writes to a stream, so a relay leg that dials out can be served by the same code. Nothing here polls: the thread sleeps in `select!` until bytes arrive,
//! the viewer's queue has a frame, the window has something to say about the device (revoke, mode), or a deadline passes.
use super::auth::{Ctl, Grant, Mode};
use super::images;
use super::http;
use super::secret::{hex, random, Cipher, B64};
use super::{Shared, Tick};
use base64::Engine as _;
use crossbeam_channel::{after, never, select, unbounded, Receiver};
use ma_core::tap::{Frame, Tap};
use ma_core::pane::{ApiErr, Pane};
use ma_core::Manager;
use serde_json::{json, Value};
use std::collections::VecDeque;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

/// The hello must come this soon after the upgrade (the tests too: a shorter one dropped phones of a loaded test machine mid-hello).
const HELLO_WAIT: Duration = Duration::from_secs(5);
/// A paired page pings every few seconds: a connection that said nothing for this long is gone (a phone that went to sleep, a Wi-Fi that dropped).
const IDLE: Duration = Duration::from_secs(40);
const MAX_INPUT: usize = 64 * 1024;
/// More client messages than this in one second end the connection (a page types nowhere near that fast).
const MAX_PER_SEC: u32 = 300;
const BATCH: usize = 512;

/// A stream whose reads come from what the reader thread has handed over (WouldBlock when there is none) and whose writes go straight to the socket.
pub struct Pipe {
    inbuf: VecDeque<u8>,
    out: TcpStream,
}
impl Pipe {
    /// `head`: the bytes already read past the request head.
    pub fn new(head: Vec<u8>, out: TcpStream) -> Pipe {
        Pipe { inbuf: head.into(), out }
    }
    pub fn feed(&mut self, chunk: Vec<u8>) {
        self.inbuf.extend(chunk);
    }
}
impl Read for Pipe {
    fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
        if self.inbuf.is_empty() {
            return Err(std::io::ErrorKind::WouldBlock.into());
        }
        let n = b.len().min(self.inbuf.len());
        for (i, x) in self.inbuf.drain(..n).enumerate() {
            b[i] = x;
        }
        Ok(n)
    }
}
impl Write for Pipe {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.out.write(b)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.out.flush()
    }
}

enum Next {
    Msg(Value),
    /// nothing complete yet
    Idle,
    Closed,
}

struct Link {
    ws: WebSocket<Pipe>,
    cipher: Cipher,
}
impl Link {
    fn put(&mut self, v: &Value) -> bool {
        let s = self.cipher.seal(&v.to_string());
        self.ws.write(Message::text(s)).is_ok()
    }
    fn flush(&mut self) -> bool {
        self.ws.flush().is_ok()
    }
    /// Only a phone that may control can send a message of image size; for the rest a frame over 256 KB ends the connection, as before.
    fn frame_limit(&mut self, mode: Mode) {
        let n = if mode == Mode::Control { images::MAX_FRAME } else { images::SMALL_FRAME };
        self.ws.set_config(|c| {
            c.max_message_size = Some(n);
            c.max_frame_size = Some(n);
        });
    }
    fn feed(&mut self, chunk: Vec<u8>) {
        self.ws.get_mut().feed(chunk);
    }
    /// The next whole message of what was fed (decrypted). A message that does not decrypt ends the connection without an answer.
    fn next(&mut self) -> Next {
        match self.ws.read() {
            Ok(Message::Text(t)) => match self.cipher.open(t.as_str()).ok().and_then(|p| serde_json::from_str(&p).ok()) {
                Some(v) => Next::Msg(v),
                None => Next::Closed,
            },
            Ok(Message::Close(_)) => Next::Closed,
            Ok(_) => Next::Idle,
            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Next::Idle,
            Err(_) => Next::Closed,
        }
    }
}

/// What a paired connection holds; dropping it gives everything back (the viewer, the device's slot, the ticker's count).
struct Live {
    sh: Arc<Shared>,
    grant: Grant,
    mode: Mode,
    tap: Arc<Tap>,
    rx: Receiver<Frame>,
    ctl_rx: Receiver<Ctl>,
    conn: u64,
    rate: (Instant, u32),
    touched: Instant,
}
impl Drop for Live {
    fn drop(&mut self) {
        self.sh.m.unwatch(&self.tap);
        self.sh.auth.detach(self.grant.device, self.conn);
        let _ = self.sh.ticker.send(Tick::Leave);
    }
}

struct Conn {
    sh: Arc<Shared>,
    link: Link,
    challenge: String,
    live: Option<Live>,
}

/// One accepted socket: the page, an asset, or the WebSocket.
pub fn handle(sh: Arc<Shared>, mut tcp: TcpStream) {
    let _ = tcp.set_nodelay(true);
    let mut buf = vec![];
    let Some(head) = http::read_head(&mut tcp, &mut buf) else { return };
    let own = sh.hosts[0].clone();
    if !http::host_ok(&sh.hosts, &head.host) {
        return http::respond(&mut tcp, "421 Misdirected Request", "text/plain", b"bad host", &own);
    }
    if head.upgrade {
        if head.path != "/ws" {
            return http::respond(&mut tcp, "404 Not Found", "text/plain", b"not found", &own);
        }
        // a page of another origin must not drive this socket
        if !http::origin_ok(&sh.hosts, head.origin.as_deref()) {
            return http::respond(&mut tcp, "403 Forbidden", "text/plain", b"bad origin", &own);
        }
        return serve(sh, tcp, buf);
    }
    match http::asset(&head.path) {
        Some((ct, body)) => http::respond(&mut tcp, "200 OK", ct, body.as_bytes(), &own),
        None => http::respond(&mut tcp, "404 Not Found", "text/plain", b"not found", &own),
    }
}

fn serve(sh: Arc<Shared>, tcp: TcpStream, head: Vec<u8>) {
    // a phone that stops reading must not hold this thread for ever
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));
    let _ = tcp.set_read_timeout(None);
    let (Ok(mut rd), Ok(out)) = (tcp.try_clone(), tcp.try_clone()) else { return };
    // the only thread that blocks on the socket: it hands the bytes over and ends when the socket does
    let (btx, brx) = unbounded::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut b = [0u8; 16 * 1024];
        while let Ok(n) = rd.read(&mut b) {
            if n == 0 || btx.send(b[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    // 256 KB until the phone is paired with control (then `frame_limit` raises it for images)
    let cfg = WebSocketConfig::default().max_message_size(Some(images::SMALL_FRAME)).max_frame_size(Some(images::SMALL_FRAME));
    let Ok(ws) = tungstenite::accept_with_config(Pipe::new(head, out), Some(cfg)) else {
        let _ = tcp.shutdown(Shutdown::Both);
        return;
    };
    let key = *sh.key.lock().unwrap();
    let challenge = hex(&random(16));
    let mut c = Conn { sh, link: Link { ws, cipher: Cipher::new(&key, 1) }, challenge, live: None };
    // the server speaks first, with a challenge the hello must repeat: a recorded hello is useless on another connection
    if c.link.put(&json!({"t": "challenge", "c": c.challenge})) && c.link.flush() {
        c.run(&brx);
    }
    drop(c.live.take());
    let _ = c.link.ws.close(None);
    let _ = c.link.flush();
    let _ = tcp.shutdown(Shutdown::Both);
}

impl Conn {
    fn run(&mut self, brx: &Receiver<Vec<u8>>) {
        let began = Instant::now();
        let mut last_in = Instant::now();
        loop {
            let (tap_rx, ctl_rx) = match &self.live {
                Some(l) => (l.rx.clone(), l.ctl_rx.clone()),
                None => (never(), never()),
            };
            let wait = if self.live.is_some() { IDLE.saturating_sub(last_in.elapsed()) } else { HELLO_WAIT.saturating_sub(began.elapsed()) };
            select! {
                recv(brx) -> chunk => {
                    let Ok(chunk) = chunk else { return };
                    // a big message (an image) takes a while on a slow Wi-Fi: bytes arriving are a connection that is alive
                    last_in = Instant::now();
                    self.link.feed(chunk);
                    loop {
                        match self.link.next() {
                            Next::Msg(v) => {
                                last_in = Instant::now();
                                if !self.on_message(v) {
                                    return;
                                }
                            }
                            Next::Idle => break,
                            Next::Closed => return,
                        }
                    }
                }
                recv(tap_rx) -> frame => {
                    let Ok(frame) = frame else { return };
                    if !self.forward(frame) {
                        return;
                    }
                    for _ in 1..BATCH {
                        match tap_rx.try_recv() {
                            Ok(f) => {
                                if !self.forward(f) {
                                    return;
                                }
                            }
                            Err(_) => break,
                        }
                    }
                }
                recv(ctl_rx) -> ctl => match ctl {
                    Ok(Ctl::Bye(why)) => {
                        let _ = self.link.put(&json!({"ev": "bye", "reason": why}));
                        let _ = self.link.flush();
                        return;
                    }
                    Ok(Ctl::Mode(m)) => {
                        if let Some(l) = &mut self.live {
                            l.mode = m;
                        }
                        self.link.frame_limit(m);
                        let _ = self.link.put(&json!({"ev": "mode", "mode": m.name()}));
                    }
                    Err(_) => {}
                },
                recv(after(wait)) -> _ => return,
            }
            if !self.link.flush() {
                return;
            }
            if self.live.as_ref().is_some_and(|l| l.tap.overflow.load(Ordering::SeqCst)) {
                let _ = self.link.put(&json!({"ev": "bye", "reason": "too slow: connect again"}));
                let _ = self.link.flush();
                return;
            }
        }
    }

    /// A frame of the viewer's queue to the page. false: the connection ends (a bye was sent).
    fn forward(&mut self, frame: Frame) -> bool {
        let line = match frame {
            Frame::Out(pane, bytes) => json!({"ev": "out", "pane": pane, "b64": B64.encode(&bytes)}),
            Frame::Json(v) => v,
        };
        let bye = line["ev"] == "bye" || line["ev"] == "quit";
        self.link.put(&line) && !bye
    }

    fn deny(&mut self, why: &str) -> bool {
        let _ = self.link.put(&json!({"t": "denied", "reason": why}));
        let _ = self.link.flush();
        false
    }

    /// One message of the page. false: the connection ends.
    fn on_message(&mut self, v: Value) -> bool {
        if self.live.is_none() {
            return self.hello(&v);
        }
        let l = self.live.as_mut().unwrap();
        let now = Instant::now();
        if now.duration_since(l.rate.0) >= Duration::from_secs(1) {
            l.rate = (now, 0);
        }
        l.rate.1 += 1;
        if l.rate.1 > MAX_PER_SEC {
            let _ = self.link.put(&json!({"ev": "bye", "reason": "too many requests"}));
            return false;
        }
        if now.duration_since(l.touched) > Duration::from_secs(60) {
            l.touched = now;
            l.sh.auth.touch(l.grant.device);
        }
        self.client(&v)
    }

    fn hello(&mut self, v: &Value) -> bool {
        if v["t"] != "hello" || v["c"].as_str() != Some(self.challenge.as_str()) {
            return self.deny("refused");
        }
        let fresh = v["token"].is_string();
        let grant = if let Some(tok) = v["token"].as_str() {
            self.sh.auth.redeem(tok, v["label"].as_str().unwrap_or(""))
        } else if let Some(s) = v["session"].as_str() {
            self.sh.auth.resume(s)
        } else {
            Err("refused")
        };
        let grant = match grant {
            Ok(g) => g,
            Err(why) => return self.deny(why),
        };
        let (tap, rx) = Tap::new(8192);
        let (ctl_tx, ctl_rx) = unbounded();
        let conn = self.sh.auth.attach(grant.device, ctl_tx);
        let _ = self.sh.ticker.send(Tick::Join);
        let mut hello_ok = json!({"t": "hello_ok", "v": 1, "mode": grant.mode.name(), "device": grant.device});
        if fresh {
            hello_ok["session"] = grant.session.clone().into();
        }
        let mode = grant.mode;
        // from here the Live gives the viewer, the slot and the count back when it is dropped
        let live = Live { sh: self.sh.clone(), grant, mode, tap: tap.clone(), rx, ctl_rx, conn, rate: (Instant::now(), 0), touched: Instant::now() };
        if !self.sh.auth.alive(live.grant.device) {
            return self.deny("revoked");
        }
        let init = init_message(&self.sh.m, &tap);
        self.link.frame_limit(mode);
        self.live = Some(live);
        self.link.put(&hello_ok) && self.link.put(&init) && self.link.flush()
    }

    /// Browser -> window. false: the connection ends.
    fn client(&mut self, v: &Value) -> bool {
        let l = self.live.as_ref().unwrap();
        let (tap, mode, sh) = (l.tap.clone(), l.mode, self.sh.clone());
        let reply = |t: &str, why: String| {
            tap.send(Frame::Json(json!({"ev": "error", "for": t, "error": why})));
        };
        let t = v["t"].as_str().unwrap_or("");
        match t {
            "logout" => {
                sh.auth.revoke(l.grant.device);
                return false;
            }
            "ping" => {
                let _ = self.link.put(&json!({"ev": "pong", "ts": v["ts"]}));
                return true;
            }
            // the phone's own settings: its name, and going down to view only (never up: that needs a new QR on the Mac)
            "me" => {
                let d = l.grant.device;
                if let Some(label) = v["label"].as_str() {
                    sh.auth.rename(d, label);
                }
                if v["mode"] == "view" {
                    sh.auth.set_mode(d, Mode::View);
                }
                return self.link.put(&devices_event(&sh, d));
            }
            "devices" => return self.link.put(&devices_event(&sh, l.grant.device)),
            // the chat of a worker: its transcript's last turns, or what was added after `after` (view only may read it, as it reads the screen; pictures only go to
            // a phone that may control: redaction cannot read pixels)
            "feed" => {
                let Some(pane) = v["pane"].as_u64().and_then(|p| sh.m.pane(p as u32).ok()) else {
                    reply(t, "no such pane".into());
                    return true;
                };
                let after = v["after"].as_u64();
                let path = pane.state()["transcript"].as_str().filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
                let pics = (mode == Mode::Control).then(super::pics::Pics::new);
                // `before`: the page of older turns in front of what the phone has
                if let Some(before) = v["before"].as_u64() {
                    let ev = match path.as_deref().and_then(|p| super::feed::read_older(p, before, pics)) {
                        Some(f) if f.reset => json!({"ev": "feed", "pane": pane.id, "items": f.items, "offset": f.offset, "reset": true, "more": f.more, "start": f.start}),
                        Some(f) => json!({"ev": "feed", "pane": pane.id, "older": true, "before": before, "items": f.items, "more": f.more, "start": f.start}),
                        None => json!({"ev": "feed", "pane": pane.id, "none": true}),
                    };
                    return self.link.put(&ev);
                }
                let ev = match path.as_deref().and_then(|p| super::feed::read_with(p, after, pics)) {
                    // a phone that is up to date is not answered again
                    Some(f) if after.is_some() && f.items.is_empty() && !f.reset => return true,
                    Some(f) => json!({"ev": "feed", "pane": pane.id, "items": f.items, "offset": f.offset, "reset": f.reset || after.is_none(), "more": f.more, "start": f.start}),
                    None => json!({"ev": "feed", "pane": pane.id, "none": true}),
                };
                return self.link.put(&ev);
            }
            // control may end any phone's session (it could already type into every pane); view only may not
            "revoke" => {
                let own = l.grant.device;
                if mode != Mode::Control {
                    reply(t, "view only".into());
                    return true;
                }
                let Some(id) = v["device"].as_u64().map(|d| d as u32) else { return true };
                sh.auth.revoke(id);
                return id != own && self.link.put(&devices_event(&sh, own));
            }
            "input" | "keys" | "send" | "answer" | "commands" => {}
            _ => return true,
        }
        if mode != Mode::Control {
            reply(t, "view only".into());
            return true;
        }
        let Some(pane) = v["pane"].as_u64().and_then(|p| sh.m.pane(p as u32).ok()) else {
            reply(t, "no such pane".into());
            return true;
        };
        match t {
            // the slash picker: what this pane's claude can run (a phone that only views cannot send, so it is not told)
            "commands" => {
                let transcript = pane.state()["transcript"].as_str().filter(|p| !p.is_empty()).map(std::path::PathBuf::from);
                let (cwd, config) = pane.launch();
                let at = super::catalog::Places::of(transcript.as_deref(), cwd, config);
                return self.link.put(&json!({"ev": "commands", "pane": pane.id, "items": super::catalog::catalog(&at)}));
            }
            // Whatever can answer a dialog says which question the phone showed (`ask`, none for a screen that asked nothing): the pane refuses it
            // when the screen asks anything else by now, and the phone is sent the question that stands there
            "input" => match v["b64"].as_str().and_then(|s| B64.decode(s).ok()) {
                Some(b) if !CANCEL_BYTES.contains(&b.as_slice()) && blind(&pane, v["ask"].as_str()) => refused(&tap, &pane, ApiErr::new("blind", BLIND)),
                Some(b) if b.len() <= MAX_INPUT => {
                    if let Err(e) = pane.input_seen(v["ask"].as_str(), &b) {
                        refused(&tap, &pane, e);
                    }
                }
                _ => reply(t, "bad or too long input".into()),
            },
            // a button of the dialog the phone showed: the pane moves its highlight there and confirms
            "answer" if blind(&pane, v["ask"].as_str()) => refused(&tap, &pane, ApiErr::new("blind", BLIND)),
            "answer" => match pane.answer_ask(v["ask"].as_str().unwrap_or(""), v["choice"].as_u64().unwrap_or(u64::MAX) as usize) {
                Ok(_) => {
                    tap.send(Frame::Json(json!({"ev": "answered", "pane": pane.id, "ok": true, "text": v["text"].as_str().unwrap_or("")})));
                }
                Err(e) => refused(&tap, &pane, e),
            },
            "keys" => {
                let keys: Vec<String> = v["keys"].as_array().map(|a| a.iter().filter_map(|k| k.as_str().map(String::from)).collect()).unwrap_or_default();
                if keys.iter().any(|k| !CANCEL.contains(&k.as_str())) && blind(&pane, v["ask"].as_str()) {
                    refused(&tap, &pane, ApiErr::new("blind", BLIND));
                    return true;
                }
                match pane.send_keys_seen(v["ask"].as_str(), &keys) {
                    Err(e) if e.code == ma_proto::code::DIALOG || e.code == ma_proto::code::BUSY => refused(&tap, &pane, e),
                    Err(e) => reply(t, e.msg),
                    Ok(_) => {}
                }
            }
            _ => {
                // the same guarded send the master's tools use (refuses a dialog, a busy pane, a typed draft); it waits for proof, so not on this thread.
                // Images ride in the same message: judged by their bytes, saved, and named in the text; a send the guard refuses leaves no file behind.
                let text = v["text"].as_str().unwrap_or("").to_string();
                let images: Vec<Value> = v["images"].as_array().cloned().unwrap_or_default();
                let (m, tap, id) = (sh.m.clone(), tap.clone(), pane.id);
                if text.len() > images::MAX_TEXT {
                    reply(t, "the message is too long".into());
                    return true;
                }
                std::thread::spawn(move || {
                    let r = send_with_images(&m, &sh.images, id, text, &images, How::AroundDraft);
                    tap.send(Frame::Json(r));
                });
            }
        }
        true
    }
}

/// What somebody away from the screen may still press on a question they cannot be shown whole: these cancel it.
pub const CANCEL: [&str; 2] = ["Esc", "C-c"];
/// The same, as the bytes a terminal sends for them.
const CANCEL_BYTES: [&[u8]; 2] = [b"\x1b", b"\x03"];
pub const BLIND: &str = "this phone cannot show all that would be approved: answer it on the Mac";

/// Is `seen` the question on the pane, and one that cannot be shown whole? Its id names all of its content, so the one judged here is the
/// one the pane takes the keys for: for any other id it takes none.
fn blind(pane: &Pane, seen: Option<&str>) -> bool {
    pane.ask().is_some_and(|a| Some(a.id.as_str()) == seen && a.blind().is_some())
}

/// The pane took nothing: the pane as it stands now (its new question, if one is up) and why.
fn refused(tap: &Tap, pane: &Pane, e: ApiErr) {
    tap.send(Frame::Json(json!({"ev": "state", "panes": [pane.state()]})));
    tap.send(Frame::Json(json!({"ev": "answered", "pane": pane.id, "ok": false, "code": e.code, "error": e.msg})));
}

/// How a message goes to a pane that may not be ready for it. Never forced: a message typed past a dialog ends in an Enter that answers it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// the draft in the box is set aside and comes back
    AroundDraft,
    /// into claude's own queue of a working pane: still refused by a dialog or a draft
    Queue,
}

/// One message of the page: its words and its images (checked, saved, named by path), through the guarded send. The reply is the page's "sent" event.
pub fn send_with_images(m: &Manager, store: &images::Store, id: u32, text: String, images: &[Value], how: How) -> Value {
    let refused = |code: &str, error: String| json!({"ev": "sent", "pane": id, "ok": false, "code": code, "error": error});
    if images.is_empty() && text.trim().is_empty() {
        return refused("empty", "nothing to send".into());
    }
    let saved = if images.is_empty() {
        vec![]
    } else {
        match images::accept(images).and_then(|ok| store.save_all(&ok)) {
            Ok(paths) => paths,
            Err(e) => return refused("image", e),
        }
    };
    let message = images::message(&text, &saved);
    let sent = match how {
        How::AroundDraft => m.send_around_draft(id, &message),
        How::Queue => m.send(id, None, message, true, false, false),
    };
    match sent {
        Ok(v) => json!({"ev": "sent", "pane": id, "ok": true, "result": v, "images": saved.len()}),
        Err(e) => {
            // refused before anything was typed (a dialog, a busy pane, a draft, a dead pane): the files have no message to belong to. Only "typed, but the turn did
            // not start" keeps them: the text is in the pane's box and names them.
            if e.code != ma_proto::code::NOT_SUBMITTED {
                store.forget(&saved);
            }
            json!({"ev": "sent", "pane": id, "ok": false, "code": e.code, "error": e.msg})
        }
    }
}

/// The paired phones, for the page's settings: who is who, what each may do, whether it is connected now.
fn devices_event(sh: &Shared, you: u32) -> Value {
    let list: Vec<Value> = sh
        .auth
        .devices()
        .into_iter()
        .map(|d| json!({"id": d.id, "label": d.label, "mode": d.mode.name(), "connected": d.connected > 0, "last_seen_ms": d.last_seen_ms, "created_ms": d.created_ms, "expires_in_s": d.expires_in_s}))
        .collect();
    json!({"ev": "devices", "you": you, "devices": list})
}

/// Every pane's snapshot (registered as a viewer in the same step: no byte lost or doubled), the master's id and the board's items.
fn init_message(m: &Arc<Manager>, tap: &Arc<Tap>) -> Value {
    let panes: Vec<Value> = m
        .watch(tap.clone())
        .into_iter()
        .map(|(snap, state)| {
            let mut i = snap.info;
            i["snap"] = B64.encode(&snap.ansi).into();
            i["state"] = state;
            i
        })
        .collect();
    json!({"t": "init", "panes": panes, "master": m.master.load(Ordering::SeqCst), "ask_master": m.ask_master.load(Ordering::SeqCst), "items": serde_json::to_value(m.board_items()).unwrap_or_default()})
}
