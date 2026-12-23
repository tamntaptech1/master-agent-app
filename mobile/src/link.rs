//! One connection to one Mac's hub, on a thread of its own: dials the addresses in turn, shakes hands, then passes the hub's messages to the
//! app (through the mailbox) and the app's requests to the hub. A paired link retries for ever; a pairing link tries once.
use crate::wire::{self, Channel, B64};
use base64::Engine as _;
use rustcanvas::{Mailbox, PluginEvent};
use serde_json::{json, Value};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tungstenite::{Message, WebSocket};

/// Namespace of the events a link posts.
pub const NS: &str = "hub";
/// Seconds between two attempts.
pub const RETRY_S: u64 = 8;
const DIAL: Duration = Duration::from_secs(4);
const PING: Duration = Duration::from_secs(15);
const SILENCE: Duration = Duration::from_secs(40);

/// How the link proves itself.
#[derive(Clone)]
pub enum Start {
    Paired { device: String, key: Vec<u8> },
    Pair { secret: Vec<u8> },
}

pub struct Spec {
    /// Events carry it, so that those of a link the app dropped are ignored.
    pub conn: u64,
    /// `host:port`, tried in order.
    pub addrs: Vec<String>,
    pub start: Start,
    /// The phone's name, as the Mac lists it.
    pub name: String,
}

pub enum Cmd {
    Send(Value),
    /// Try again now.
    Retry,
    /// While a chat or a screen is open, a `beat` comes every 2 seconds instead of every 30.
    Watch(bool),
    Addrs(Vec<String>),
}

/// Dropping it ends the connection.
pub struct Link {
    tx: Sender<Cmd>,
    pub conn: u64,
}

impl Link {
    pub fn open(spec: Spec, mailbox: Mailbox) -> Link {
        let (tx, rx) = channel();
        let conn = spec.conn;
        std::thread::spawn(move || run(spec, rx, mailbox));
        Link { tx, conn }
    }

    pub fn send(&self, cmd: Cmd) {
        let _ = self.tx.send(cmd);
    }
}

/// Why a connection ended.
enum End {
    /// The app dropped the link.
    Closed,
    /// Refused, in words that are not sealed: whoever answers at an address can say them. A pairing gives up; a paired link keeps its key and
    /// tries again.
    Refused(String),
    /// The hub itself (sealed) says this phone is revoked.
    Revoked,
    Lost,
}

struct Out {
    conn: u64,
    mailbox: Mailbox,
}

impl Out {
    fn post(&self, name: &str, mut value: Value) {
        value["conn"] = self.conn.into();
        self.mailbox.post(PluginEvent::new(NS, name, &value));
    }
}

fn run(mut spec: Spec, rx: Receiver<Cmd>, mailbox: Mailbox) {
    let out = Out { conn: spec.conn, mailbox };
    let pairing = matches!(spec.start, Start::Pair { .. });
    let mut watch = false;
    loop {
        out.post("connecting", json!({}));
        match session(&mut spec, &rx, &out, &mut watch) {
            End::Closed => return,
            End::Revoked => return out.post("denied", json!({"reason": "revoked"})),
            End::Refused(reason) if matches!(spec.start, Start::Pair { .. }) => return out.post("denied", json!({"reason": reason})),
            End::Refused(reason) => out.post("refused", json!({"reason": reason})),
            End::Lost if pairing && matches!(spec.start, Start::Pair { .. }) => return out.post("unreachable", json!({})),
            End::Lost => {}
        }
        // wait before the next attempt, saying how long
        let until = Instant::now() + Duration::from_secs(RETRY_S);
        loop {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            out.post("down", json!({"in": left.as_secs_f32().ceil() as u64}));
            match rx.recv_timeout(left.min(Duration::from_secs(1))) {
                Ok(Cmd::Retry) => break,
                Ok(Cmd::Watch(w)) => watch = w,
                Ok(Cmd::Addrs(a)) => spec.addrs = a,
                Ok(Cmd::Send(v)) => out.post("unsent", json!({"rid": v["rid"]})),
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    }
}

fn dial(addr: &str) -> Option<WebSocket<TcpStream>> {
    for a in addr.to_socket_addrs().ok()? {
        let Ok(stream) = TcpStream::connect_timeout(&a, DIAL) else { continue };
        let _ = stream.set_read_timeout(Some(DIAL));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(20)));
        let _ = stream.set_nodelay(true);
        if let Ok((ws, _)) = tungstenite::client(format!("ws://{addr}/hub"), stream) {
            return Some(ws);
        }
    }
    None
}

fn text(ws: &mut WebSocket<TcpStream>) -> Option<String> {
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => return Some(t.to_string()),
            Ok(Message::Close(_)) | Err(_) => return None,
            Ok(_) => {}
        }
    }
}

/// The handshake: the sealed channel and the welcome.
fn shake(spec: &mut Spec, ws: &mut WebSocket<TcpStream>) -> Result<(Channel, Value, Option<Vec<u8>>), End> {
    let native = crate::native::native();
    let hello: Value = text(ws).and_then(|t| serde_json::from_str(&t).ok()).ok_or(End::Lost)?;
    let hub_nonce = hello["nonce"].as_str().and_then(|n| B64.decode(n).ok()).ok_or(End::Lost)?;
    let nonce = native.random(32);
    let salt = [hub_nonce, nonce.clone()].concat();
    let mut auth = json!({"t": "auth", "nonce": B64.encode(&nonce)});
    let said = json!({"proto": [wire::PROTO, wire::PROTO], "name": spec.name, "platform": "ios"}).to_string();
    let (psk, secret) = match &spec.start {
        Start::Paired { device, key } => {
            auth["device"] = device.clone().into();
            (key.clone(), None)
        }
        Start::Pair { secret } => {
            let mine = native.random(32);
            auth["pair"] = true.into();
            auth["epk"] = B64.encode(native.x25519_public(mine.clone())).into();
            (secret.clone(), Some(mine))
        }
    };
    let mut ch = Channel::device(&psk, &salt);
    auth["box"] = ch.seal(&said).into();
    ws.send(Message::text(auth.to_string())).map_err(|_| End::Lost)?;
    let answer = text(ws).ok_or(End::Lost)?;
    if answer.starts_with('{') {
        let v: Value = serde_json::from_str(&answer).map_err(|_| End::Lost)?;
        return Err(match v["reason"].as_str() {
            Some(r) if v["t"] == "denied" => End::Refused(r.to_string()),
            _ => End::Lost,
        });
    }
    let welcome: Value = ch.open(&answer).and_then(|t| serde_json::from_str(&t).ok()).ok_or(End::Lost)?;
    let mut key = None;
    if let Some(mine) = secret {
        let theirs = welcome["epk"].as_str().and_then(|k| B64.decode(k).ok()).ok_or(End::Lost)?;
        let shared = native.x25519(mine, theirs).ok_or(End::Lost)?;
        let device_key = wire::device_key(&shared, &psk, &salt);
        // after `welcome` both sides speak with the device key, counters back to 0
        ch = Channel::device(&device_key, &salt);
        let device = welcome["device"].as_str().ok_or(End::Lost)?.to_string();
        spec.start = Start::Paired { device, key: device_key.clone() };
        key = Some(device_key);
    }
    Ok((ch, welcome, key))
}

/// The first address whose hello ends in a sealed welcome: another computer at one of them does not stand in the way of the rest.
fn session(spec: &mut Spec, rx: &Receiver<Cmd>, out: &Out, watch: &mut bool) -> End {
    let mut refused = None;
    for addr in spec.addrs.clone() {
        let Some(mut ws) = dial(&addr) else { continue };
        match shake(spec, &mut ws) {
            Ok((ch, welcome, key)) => return talk(ws, ch, addr, welcome, key, spec, rx, out, watch),
            Err(End::Refused(reason)) => refused = Some(reason),
            Err(_) => {}
        }
    }
    refused.map_or(End::Lost, End::Refused)
}

#[allow(clippy::too_many_arguments)]
fn talk(mut ws: WebSocket<TcpStream>, mut ch: Channel, addr: String, welcome: Value, key: Option<Vec<u8>>, spec: &mut Spec, rx: &Receiver<Cmd>, out: &Out, watch: &mut bool) -> End {
    out.post("welcome", json!({"msg": welcome, "addr": addr, "key": key.map(|k| B64.encode(k))}));
    let _ = ws.get_mut().set_read_timeout(Some(Duration::from_millis(50)));
    let start = Instant::now();
    let (mut heard, mut pinged, mut beat) = (Instant::now(), Instant::now() - PING, Instant::now());
    loop {
        match ws.read() {
            Ok(Message::Text(t)) => {
                heard = Instant::now();
                let Some(plain) = ch.open(&t) else { return End::Lost };
                let Ok(msg) = serde_json::from_str::<Value>(&plain) else { continue };
                if msg["ev"] == "reply" && msg["rid"] == "ping" {
                    let ms = (start.elapsed().as_millis() as u64).saturating_sub(msg["ts"].as_u64().unwrap_or(0));
                    out.post("rtt", json!({"ms": ms}));
                    continue;
                }
                if msg["ev"] == "bye" {
                    out.post("msg", json!({"msg": msg}));
                    return if msg["reason"] == "revoked" { End::Revoked } else { End::Lost };
                }
                out.post("msg", json!({"msg": msg}));
            }
            Ok(Message::Close(_)) => return End::Lost,
            Ok(_) => heard = Instant::now(),
            Err(tungstenite::Error::Io(e)) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
            Err(_) => return End::Lost,
        }
        let mut send = |ws: &mut WebSocket<TcpStream>, v: &Value| ws.send(Message::text(ch.seal(&v.to_string()))).is_ok();
        loop {
            match rx.try_recv() {
                Ok(Cmd::Send(v)) => {
                    if !send(&mut ws, &v) {
                        out.post("unsent", json!({"rid": v["rid"]}));
                        return End::Lost;
                    }
                }
                Ok(Cmd::Watch(w)) => *watch = w,
                Ok(Cmd::Addrs(a)) => spec.addrs = a,
                Ok(Cmd::Retry) => {}
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    let _ = ws.close(None);
                    return End::Closed;
                }
            }
        }
        if pinged.elapsed() >= PING {
            pinged = Instant::now();
            if !send(&mut ws, &json!({"op": "ping", "rid": "ping", "ts": start.elapsed().as_millis() as u64})) {
                return End::Lost;
            }
        }
        if beat.elapsed() >= Duration::from_secs(if *watch { 2 } else { 30 }) {
            beat = Instant::now();
            out.post("beat", json!({}));
        }
        if heard.elapsed() > SILENCE {
            return End::Lost;
        }
    }
}
