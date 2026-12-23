//! The hub: one per Mac. Devices reach it on one port; every master-agent window and daemon dials its unix socket and says what it holds.
//! The hub keeps the paired devices, checks what each may do and passes a device's requests to the window that owns the pane.
//!
//! ```text
//! device ── WebSocket, sealed ──> hub <── hub.sock (this user only) ── window, window, daemon (link.rs)
//!                                  ^───── hub.sock ── the window's panel, `master-agent hub ...` (admin)
//! ```
//! It listens on the network only while a device is paired or a code is on offer.
use super::net;
use super::store::{Config, Device, Store};
use super::wire::{self, B64, B64URL};
use crate::remote::{self, auth::clean_label, Mode, Tailnet};
use base64::Engine as _;
use crossbeam_channel::{after, bounded, select, unbounded, Receiver, Sender};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Shutdown, SocketAddr, TcpListener, TcpStream};
use std::os::fd::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tungstenite::protocol::WebSocketConfig;
use tungstenite::{Message, WebSocket};

/// The version of the windows' link; the hub takes this one and the one before.
pub const LINK: u64 = 1;
const HELLO_WAIT: Duration = Duration::from_secs(5);
/// A device pings every few seconds: one that said nothing for this long is gone.
const IDLE: Duration = Duration::from_secs(40);
/// Paired devices connected at once.
const MAX_CONNS: usize = 64;
/// Connections that have not proved a key yet, all together and from one address. Full: the oldest is dropped for the newest, so that
/// somebody who holds connections open cannot keep a paired phone out.
const MAX_WAITING: usize = 32;
const MAX_WAITING_IP: usize = 8;
/// A bound on threads while dropped connections wind down.
const MAX_THREADS: usize = 256;
const MAX_PER_SEC: u32 = 300;
/// Tried first when this hub has no port yet; taken: any free one. Kept from then on (hub.json).
const PORT: u16 = 47832;
/// A window that did not answer a request in this long never will.
const ANSWER_WAIT: Duration = Duration::from_secs(60);
/// A relay's ticket is a few hundred bytes; an FCM one, the longest, stays under this.
const MAX_TICKET: usize = 2048;
/// Frames a slow device may fall behind before it is dropped.
const QUEUE: usize = 1024;

/// A pane began to wait for an answer: the seam for the notification relay.
pub struct Attention<'a> {
    pub devices: &'a [Device],
    pub mac_id: &'a str,
    pub mac: &'a str,
    pub master_id: &'a str,
    pub master: &'a str,
    pub pane: u64,
    pub worker: &'a str,
    /// "master" or "worker"
    pub role: &'a str,
    /// the question's id
    pub ask: &'a str,
}

/// How a phone that is not looking hears it is needed: through the relay ([super::push]), or not at all ([NoPush]).
pub trait Push: Send + Sync {
    /// Called with the hub's state locked: it must not wait.
    fn attention(&self, what: &Attention);
    /// The relay a phone registers with for this hub; None: this hub sends no notifications.
    fn url(&self) -> Option<&str> {
        None
    }
    /// Tickets that turned out to be dead since the last call: the hub forgets them.
    fn gone(&self) -> Vec<String> {
        vec![]
    }
}
pub struct NoPush;
impl Push for NoPush {
    fn attention(&self, _: &Attention) {}
}

pub struct Options {
    pub dir: PathBuf,
    pub sock: PathBuf,
    /// the one address to listen on, instead of this Mac's
    pub listen: Option<SocketAddr>,
    /// how long a pairing code lives
    pub pair_ttl: Duration,
    /// the code stays good after a device used it (the sample hub of `hub demo` only)
    pub reusable_code: bool,
    /// what a device calls this Mac, instead of its own name
    pub name: Option<String>,
}

struct Code {
    secret: [u8; 32],
    mode: Mode,
    until: Instant,
}

enum Out {
    Msg(Value),
    Bye(&'static str),
}

struct Phone {
    device: String,
    tx: Sender<Out>,
    /// for a device that stopped reading: its socket is shut, which ends its threads
    sock: TcpStream,
}

impl Phone {
    fn send(&self, o: Out) {
        if self.tx.try_send(o).is_err() {
            let _ = self.sock.shutdown(Shutdown::Both);
        }
    }
}

struct Source {
    conn: u64,
    pid: Option<u32>,
    tx: Sender<Value>,
    kind: String,
    name: String,
    path: String,
    state: Value,
    /// the questions already told to [Push]
    asked: HashSet<String>,
}

impl Source {
    fn master(&self, id: &str) -> Value {
        let mut m = match &self.state {
            Value::Object(o) => o.clone(),
            _ => Map::new(),
        };
        m.insert("id".into(), id.into());
        m.insert("kind".into(), self.kind.clone().into());
        m.insert("name".into(), self.name.clone().into());
        m.insert("path".into(), self.path.clone().into());
        Value::Object(m)
    }
}

struct Pending {
    phone: u64,
    rid: Value,
    source: String,
    at: Instant,
}

struct State {
    cfg: Config,
    devices: Vec<Device>,
    /// last-seen times not yet written
    dirty: bool,
    code: Option<Code>,
    sources: BTreeMap<String, Source>,
    phones: HashMap<u64, Phone>,
    watchers: HashMap<u64, Sender<Value>>,
    pending: HashMap<u64, Pending>,
    listeners: Vec<(SocketAddr, bool, Arc<AtomicBool>)>,
    plan: net::Plan,
    bind_error: Option<String>,
    tail: Result<Tailnet, String>,
    tail_at: Option<Instant>,
    next: u64,
    /// there is a relay to send notifications through
    notifications: bool,
}

struct Hub {
    opts: Options,
    store: Store,
    name: String,
    local: Option<String>,
    push: Box<dyn Push>,
    st: Mutex<State>,
    conns: AtomicUsize,
    /// connections before their hello: id, address, the socket to shut it by (oldest first)
    waiting: Mutex<Vec<(u64, IpAddr, TcpStream)>>,
    quit: AtomicBool,
    /// watched by a device: the windows look more often
    watched: AtomicBool,
}

fn now_ms() -> u64 {
    remote::unix_ms()
}

/// Run until told to quit (`hub.sock`) or `stop` says so. Returns at once when another hub already answers on the socket.
pub fn run(opts: Options, push: Box<dyn Push>, stop: &dyn Fn() -> bool) -> std::io::Result<()> {
    let store = Store::open(&opts.dir)?;
    // one hub per folder, whoever starts it: windows that find none may start several at once
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(opts.dir.join("hub.lock"))?;
    if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 || UnixStream::connect(&opts.sock).is_ok() {
        eprintln!("hub: already running ({})", opts.sock.display());
        return Ok(());
    }
    let cfg = store.config()?;
    let devices = store.devices();
    let listener = ma_core::server::bind(&opts.sock)?;
    let hub = Arc::new(Hub {
        name: opts.name.clone().unwrap_or_else(net::computer_name),
        local: net::local_name(),
        st: Mutex::new(State {
            cfg,
            devices,
            dirty: false,
            code: None,
            sources: BTreeMap::new(),
            phones: HashMap::new(),
            watchers: HashMap::new(),
            pending: HashMap::new(),
            listeners: vec![],
            plan: net::Plan::default(),
            bind_error: None,
            tail: Err("Tailscale has not been asked yet".into()),
            tail_at: None,
            next: 0,
            notifications: push.url().is_some(),
        }),
        push,
        conns: AtomicUsize::new(0),
        waiting: Mutex::new(vec![]),
        quit: AtomicBool::new(false),
        watched: AtomicBool::new(false),
        store,
        opts,
    });
    {
        let hub = hub.clone();
        std::thread::spawn(move || local_accept(hub, listener));
    }
    let mut binary = Binary::now();
    let mut ticks = 0u64;
    while !hub.quit.load(Ordering::SeqCst) && !stop() {
        hub.tick();
        ticks += 1;
        if ticks.is_multiple_of(50) {
            if binary.replaced() {
                hub.shutdown();
                binary.exec();
            }
            // a /tmp sweeper took the socket file: make it again (the connections that are up stay)
            if !hub.opts.sock.exists() {
                match ma_core::server::bind(&hub.opts.sock) {
                    Ok(listener) => {
                        let hub = hub.clone();
                        std::thread::spawn(move || local_accept(hub, listener));
                    }
                    Err(e) => eprintln!("hub: cannot make {} again: {e}", hub.opts.sock.display()),
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    hub.shutdown();
    Ok(())
}

/// The binary this hub runs from: an update replaces it, and the hub then runs the new one.
struct Binary {
    path: PathBuf,
    stamp: Option<(std::time::SystemTime, u64, u64)>,
    seen: Option<(std::time::SystemTime, u64, u64)>,
}

impl Binary {
    fn stamp(path: &std::path::Path) -> Option<(std::time::SystemTime, u64, u64)> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::metadata(path).ok()?;
        Some((m.modified().ok()?, m.len(), m.ino()))
    }
    fn now() -> Binary {
        let path = std::env::current_exe().unwrap_or_default();
        Binary { stamp: Binary::stamp(&path), seen: None, path }
    }
    /// Another file, the same at two looks in a row, that runs.
    fn replaced(&mut self) -> bool {
        let now = Binary::stamp(&self.path);
        if now.is_none() || now == self.stamp {
            return false;
        }
        if now != self.seen {
            self.seen = now;
            return false;
        }
        std::process::Command::new(&self.path).arg("--version").stdout(std::process::Stdio::null()).status().is_ok_and(|s| s.success())
    }
    fn exec(&self) {
        use std::os::unix::process::CommandExt;
        let e = std::process::Command::new(&self.path).args(std::env::args_os().skip(1)).exec();
        eprintln!("hub: cannot run the new binary: {e}");
    }
}

impl Hub {
    fn tick(self: &Arc<Self>) {
        self.look_for_tailscale();
        let mut guard = self.st.lock().unwrap();
        let st = &mut *guard;
        let now = now_ms();
        let connected: HashSet<String> = st.phones.values().map(|p| p.device.clone()).collect();
        for ticket in self.push.gone() {
            for d in st.devices.iter_mut().filter(|d| d.push.as_ref() == Some(&ticket)) {
                d.push = None;
                st.dirty = true;
            }
        }
        let before = st.devices.len();
        st.devices.retain(|d| connected.contains(&d.id) || !d.expired(now));
        for d in st.devices.iter_mut().filter(|d| connected.contains(&d.id)) {
            if now.saturating_sub(d.last_seen_ms) > 60_000 {
                d.last_seen_ms = now;
                st.dirty = true;
            }
        }
        if st.devices.len() != before {
            st.dirty = true;
        }
        let spent = st.code.as_ref().is_some_and(|c| Instant::now() >= c.until);
        if spent {
            st.code = None;
        }
        if st.dirty {
            self.save(st);
        }
        let late: Vec<u64> = st.pending.iter().filter(|(_, p)| p.at.elapsed() > ANSWER_WAIT).map(|(k, _)| *k).collect();
        for k in late {
            if let Some(p) = st.pending.remove(&k) {
                refuse(st, p.phone, &p.rid, "gone", "the window did not answer");
            }
        }
        let changed = self.listen(st);
        if changed || spent || st.devices.len() != before {
            tell_watchers(st);
        }
    }

    /// Ask Tailscale every half minute, when its addresses are served (its command can take seconds: never under the lock).
    fn look_for_tailscale(&self) {
        {
            let mut st = self.st.lock().unwrap();
            let wanted = self.opts.listen.is_none() && net::parse(st.cfg.net.as_deref()) != Some(remote::Net::Lan);
            if !wanted || st.tail_at.is_some_and(|t| t.elapsed() < Duration::from_secs(30)) {
                return;
            }
            st.tail_at = Some(Instant::now());
        }
        let t = remote::tailnet();
        self.st.lock().unwrap().tail = t;
    }

    fn save(&self, st: &mut State) {
        match self.store.save_devices(&st.devices) {
            Ok(()) => st.dirty = false,
            Err(e) => eprintln!("hub: cannot save the paired devices: {e}"),
        }
    }

    /// Listeners as the plan says: none without a device or a code. Returns whether what a device is told changed.
    fn listen(self: &Arc<Self>, st: &mut State) -> bool {
        let wanted = !st.devices.is_empty() || st.code.is_some();
        let lan = if self.opts.listen.is_some() { vec![] } else { crate::remote::interfaces() };
        let plan = net::plan(net::parse(st.cfg.net.as_deref()), self.opts.listen, &lan, &st.tail, self.local.as_deref());
        let binds = if wanted { plan.binds.clone() } else { vec![] };
        // an address that is gone, or not wanted: its accept loop is woken to end
        st.listeners.retain(|(addr, _, stop)| {
            let keep = binds.iter().any(|b| b.0 == addr.ip());
            if !keep {
                stop.store(true, Ordering::SeqCst);
                let _ = TcpStream::connect_timeout(addr, Duration::from_millis(200));
            }
            keep
        });
        let mut error = None;
        for (ip, tailnet) in binds {
            if st.listeners.iter().any(|(a, _, _)| a.ip() == ip) {
                continue;
            }
            // the port named with --listen, else the one this hub chose the first time
            let port = self.opts.listen.map(|a| a.port()).filter(|p| *p != 0).unwrap_or(st.cfg.port);
            let bound = match port {
                0 if self.opts.listen.is_none() => TcpListener::bind((ip, PORT)).or_else(|_| TcpListener::bind((ip, 0))),
                p => TcpListener::bind((ip, p)),
            };
            match bound.and_then(|l| l.local_addr().map(|a| (l, a))) {
                Ok((l, addr)) => {
                    if st.cfg.port != addr.port() {
                        st.cfg.port = addr.port();
                        let _ = self.store.save_config(&st.cfg);
                    }
                    let stop = Arc::new(AtomicBool::new(false));
                    st.listeners.push((addr, tailnet, stop.clone()));
                    let hub = self.clone();
                    std::thread::spawn(move || accept(hub, l, stop, tailnet));
                }
                Err(e) => error = Some(format!("cannot listen on {ip}:{port}: {e}")),
            }
        }
        st.bind_error = error;
        let changed = st.plan != plan;
        if changed {
            st.plan = plan;
            let addrs = addrs(st);
            for p in st.phones.values() {
                p.send(Out::Msg(json!({"ev": "addrs", "addrs": addrs})));
            }
        }
        changed
    }

    fn shutdown(&self) {
        let mut st = self.st.lock().unwrap();
        if st.dirty {
            self.save(&mut st);
        }
        for p in st.phones.values() {
            p.send(Out::Bye("restarting"));
        }
        for (addr, _, stop) in st.listeners.drain(..) {
            stop.store(true, Ordering::SeqCst);
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
        }
        drop(st);
        self.quit.store(true, Ordering::SeqCst);
        let _ = std::fs::remove_file(&self.opts.sock);
        std::thread::sleep(Duration::from_millis(100)); // the byes leave
    }

    /// A connection is no longer waiting for its hello: it proved a key, or it ended.
    fn proved(&self, ticket: u64) {
        self.waiting.lock().unwrap().retain(|w| w.0 != ticket);
    }

    fn set_watched(&self, st: &State) {
        let on = !st.phones.is_empty();
        if self.watched.swap(on, Ordering::SeqCst) != on {
            for s in st.sources.values() {
                let _ = s.tx.send(json!({"t": "watched", "on": on}));
            }
        }
    }

    fn revoke(&self, st: &mut State, id: Option<&str>) {
        let gone = |d: &str| id.is_none_or(|id| id == d);
        st.devices.retain(|d| !gone(&d.id));
        for p in st.phones.values().filter(|p| gone(&p.device)) {
            p.send(Out::Bye("revoked"));
        }
        st.phones.retain(|_, p| !gone(&p.device));
        if id.is_none() {
            st.code = None;
        }
        self.save(st);
        self.set_watched(st);
    }

    fn set_mode(&self, st: &mut State, id: &str, mode: Mode) {
        let Some(d) = st.devices.iter_mut().find(|d| d.id == id) else { return };
        d.mode = mode;
        for p in st.phones.values().filter(|p| p.device == id) {
            p.send(Out::Msg(json!({"ev": "mode", "mode": mode.name()})));
        }
        self.save(st);
    }
}

fn addrs(st: &State) -> Vec<String> {
    st.plan.hosts.iter().map(|h| format!("{}:{}", h.name, st.cfg.port)).collect()
}

/// The URL of the code on offer: the secret, the port and every address. Built only for a window that asked to show it.
fn code_url(st: &State, code: &Code) -> Option<String> {
    if st.listeners.is_empty() {
        return None;
    }
    let hosts: Vec<&str> = st.plan.hosts.iter().map(|h| h.name.as_str()).collect();
    Some(format!("masteragent://pair#v=1&p={}&k={}&a={}", st.cfg.port, B64URL.encode(code.secret), hosts.join(",")))
}

/// What a device has to know about Tailscale: nothing, that it needs it (no other address is served), or that it did last time.
fn tailscale_need(plan: &net::Plan, d: &Device) -> Option<&'static str> {
    if !plan.hosts.is_empty() && plan.hosts.iter().all(|h| h.tailnet) {
        Some("needs")
    } else {
        d.tailnet.then_some("away")
    }
}

fn device_list(st: &State, you: Option<&str>) -> Vec<Value> {
    st.devices
        .iter()
        .map(|d| {
            let connected = st.phones.values().filter(|p| p.device == d.id).count();
            json!({"id": d.id, "label": d.label, "mode": d.mode.name(), "connected": connected, "created_ms": d.created_ms, "last_seen_ms": d.last_seen_ms,
                   "tailscale": tailscale_need(&st.plan, d), "you": you == Some(d.id.as_str())})
        })
        .collect()
}

fn status(st: &State) -> Value {
    let pairing = st.code.as_ref().and_then(|c| Some(json!({"url": code_url(st, c)?, "mode": c.mode.name(), "left_s": c.until.saturating_duration_since(Instant::now()).as_secs()})));
    json!({
        "t": "status",
        "net": net::name(st.plan.net),
        "listening": st.listeners.iter().map(|l| l.0.to_string()).collect::<Vec<_>>(),
        "addrs": addrs(st),
        "error": st.bind_error.clone().or_else(|| st.plan.error.clone()),
        "masters": st.sources.len(),
        "notifications": st.notifications,
        "pairing": pairing,
        "devices": device_list(st, None),
    })
}

fn tell_watchers(st: &State) {
    if st.watchers.is_empty() {
        return;
    }
    let s = status(st);
    for w in st.watchers.values() {
        let _ = w.send(s.clone());
    }
}

fn refuse(st: &State, phone: u64, rid: &Value, code: &str, error: &str) {
    if let Some(p) = st.phones.get(&phone) {
        p.send(Out::Msg(json!({"ev": "reply", "rid": rid, "ok": false, "code": code, "error": error})));
    }
}

// ---- windows and admin, on hub.sock ------------------------------------------------------------------------------

fn local_accept(hub: Arc<Hub>, listener: UnixListener) {
    for s in listener.incoming() {
        if hub.quit.load(Ordering::SeqCst) {
            return;
        }
        let Ok(s) = s else { continue };
        if !ma_core::server::peer_is_me(&s) {
            continue;
        }
        let hub = hub.clone();
        std::thread::spawn(move || local(hub, s));
    }
}

fn local(hub: Arc<Hub>, s: UnixStream) {
    let pid = ma_core::server::peer_pid(&s);
    let Ok(mut out) = s.try_clone() else { return };
    let (tx, rx) = unbounded::<Value>();
    std::thread::spawn(move || {
        while let Ok(v) = rx.recv() {
            if writeln!(out, "{v}").is_err() {
                break;
            }
        }
    });
    let mut lines = BufReader::new(s).lines().map_while(Result::ok).filter_map(|l| serde_json::from_str::<Value>(&l).ok());
    let Some(first) = lines.next() else { return };
    let conn = {
        let mut st = hub.st.lock().unwrap();
        st.next += 1;
        st.next
    };
    match first["t"].as_str() {
        Some("source") => source(&hub, conn, pid, tx, &first, lines),
        Some("admin") => {
            admin(&hub, conn, pid, &tx, &first);
            for v in lines {
                admin(&hub, conn, pid, &tx, &v);
            }
            hub.st.lock().unwrap().watchers.remove(&conn);
        }
        _ => {}
    }
}

/// A process started inside a pane of a window: a claude, or what it ran. It may not pair devices or change them. Known by its parents, and,
/// once it let its parent die, by the environment a pane gives (defence in depth, not a sandbox: a process that sets out to can shed both).
fn from_a_pane(st: &State, hub_sock: &Path, pid: Option<u32>) -> bool {
    let sources: HashSet<u32> = st.sources.values().filter_map(|s| s.pid).collect();
    let Some(mut cur) = pid else { return true };
    // a window's own panel connects as the window, whatever started the window
    if !sources.contains(&cur) && has_pane_env(hub_sock, cur) {
        return true;
    }
    for _ in 0..64 {
        match ma_core::server::parent_of(cur) {
            Some(p) if sources.contains(&p) => return true,
            Some(p) if p > 1 => cur = p,
            _ => return false,
        }
    }
    false
}

/// Its environment names the socket of a window that this hub serves (one in the hub's folder), or cannot be read at all.
fn has_pane_env(hub_sock: &Path, pid: u32) -> bool {
    let Some(env) = ma_core::procenv::proc_env(pid) else { return true };
    let dir = |p: &Path| p.parent().and_then(|d| std::fs::canonicalize(d).ok());
    env.iter().find_map(|v| v.strip_prefix("MASTER_AGENT_SOCK=")).is_some_and(|s| dir(Path::new(s)) == dir(hub_sock))
}

fn admin(hub: &Arc<Hub>, conn: u64, pid: Option<u32>, tx: &Sender<Value>, v: &Value) {
    let cmd = v["cmd"].as_str().unwrap_or("");
    let mut st = hub.st.lock().unwrap();
    if !matches!(cmd, "status" | "watch") && from_a_pane(&st, &hub.opts.sock, pid) {
        let _ = tx.send(json!({"t": "error", "error": "a pane of a master-agent window may not manage the paired devices: use the window's own panel (Ctrl-] m) or a shell outside it"}));
        return;
    }
    match cmd {
        "status" => {}
        "watch" => {
            st.watchers.insert(conn, tx.clone());
        }
        "pair" => {
            let Ok(mode) = Mode::parse(v["mode"].as_str().unwrap_or("control")) else { return };
            st.code = Some(Code { secret: wire::random(), mode, until: Instant::now() + hub.opts.pair_ttl });
            // the port and the addresses must exist before the code that carries them
            drop(st);
            hub.look_for_tailscale();
            st = hub.st.lock().unwrap();
            hub.listen(&mut st);
        }
        "cancel" => st.code = None,
        "net" => {
            let Some(n) = net::parse(v["net"].as_str()) else { return };
            st.cfg.net = Some(net::name(n).into());
            let _ = hub.store.save_config(&st.cfg);
            st.tail_at = None;
            drop(st);
            hub.look_for_tailscale();
            st = hub.st.lock().unwrap();
            hub.listen(&mut st);
        }
        "revoke" => {
            if let Some(id) = v["device"].as_str() {
                hub.revoke(&mut st, Some(id));
            }
        }
        "revoke_all" => hub.revoke(&mut st, None),
        "mode" => {
            if let (Some(id), Ok(mode)) = (v["device"].as_str(), Mode::parse(v["mode"].as_str().unwrap_or(""))) {
                hub.set_mode(&mut st, id, mode);
            }
        }
        "quit" => hub.quit.store(true, Ordering::SeqCst),
        _ => {
            let _ = tx.send(json!({"t": "error", "error": format!("unknown command {cmd:?}")}));
            return;
        }
    }
    // what is served follows at once (the last device revoked: nothing listens)
    if !matches!(cmd, "status" | "watch" | "quit") {
        hub.listen(&mut st);
    }
    let _ = tx.send(status(&st));
    if !matches!(cmd, "status" | "watch") {
        for (id, w) in &st.watchers {
            if *id != conn {
                let _ = w.send(status(&st));
            }
        }
    }
}

fn source(hub: &Arc<Hub>, conn: u64, pid: Option<u32>, tx: Sender<Value>, hello: &Value, lines: impl Iterator<Item = Value>) {
    let link = hello["link"].as_u64().unwrap_or(0);
    let Some(id) = hello["id"].as_str().filter(|i| !i.is_empty()).map(String::from) else { return };
    if link > LINK || link + 1 < LINK.max(2) {
        let _ = tx.send(json!({"t": "error", "error": format!("this hub speaks link {LINK}, the window {link}: restart the older one")}));
        return;
    }
    let text = |k: &str| hello[k].as_str().unwrap_or("").to_string();
    {
        let mut st = hub.st.lock().unwrap();
        let _ = tx.send(json!({"t": "ok", "link": link}));
        let _ = tx.send(json!({"t": "watched", "on": !st.phones.is_empty()}));
        st.sources.insert(id.clone(), Source { conn, pid, tx, kind: text("kind"), name: text("name"), path: text("path"), state: Value::Null, asked: HashSet::new() });
        tell_watchers(&st);
    }
    for v in lines {
        let mut st = hub.st.lock().unwrap();
        match v["t"].as_str() {
            Some("state") => told(hub, &mut st, &id, conn, v["state"].clone()),
            Some("res") => {
                let Some(p) = v["rid"].as_u64().and_then(|r| st.pending.remove(&r)) else { continue };
                if let Some(phone) = st.phones.get(&p.phone) {
                    let mut reply = v["res"].clone();
                    reply["ev"] = "reply".into();
                    reply["rid"] = p.rid;
                    phone.send(Out::Msg(reply));
                }
            }
            _ => {}
        }
    }
    let mut st = hub.st.lock().unwrap();
    // the same window dialled again already: that one stays
    if st.sources.get(&id).map(|s| s.conn) != Some(conn) {
        return;
    }
    st.sources.remove(&id);
    let lost: Vec<u64> = st.pending.iter().filter(|(_, p)| p.source == id).map(|(k, _)| *k).collect();
    for k in lost {
        if let Some(p) = st.pending.remove(&k) {
            refuse(&st, p.phone, &p.rid, "gone", "the window closed");
        }
    }
    for p in st.phones.values() {
        p.send(Out::Msg(json!({"ev": "gone", "master": id})));
    }
    tell_watchers(&st);
}

/// A window said what it holds now: every connected device hears it, and [Push] hears of questions that are new.
fn told(hub: &Hub, st: &mut State, id: &str, conn: u64, state: Value) {
    let Some(s) = st.sources.get_mut(id).filter(|s| s.conn == conn) else { return };
    s.state = state;
    let mut now = HashSet::new();
    for p in s.state["panes"].as_array().into_iter().flatten() {
        let Some(ask) = p["ask"]["id"].as_str() else { continue };
        let key = format!("{}:{ask}", p["pane"]);
        if !s.asked.contains(&key) {
            let text = |k: &str| p[k].as_str().unwrap_or("");
            let (devices, mac_id, pane) = (&st.devices[..], st.cfg.id.as_str(), p["pane"].as_u64().unwrap_or(0));
            hub.push.attention(&Attention { devices, mac_id, mac: &hub.name, master_id: id, master: &s.name, pane, worker: text("name"), role: text("role"), ask });
        }
        now.insert(key);
    }
    s.asked = now;
    let ev = json!({"ev": "master", "master": s.master(id)});
    for p in st.phones.values() {
        p.send(Out::Msg(ev.clone()));
    }
}

// ---- devices -----------------------------------------------------------------------------------------------------

fn accept(hub: Arc<Hub>, listener: TcpListener, stop: Arc<AtomicBool>, tailnet: bool) {
    for s in listener.incoming() {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let Ok(s) = s else { continue };
        let (Ok(peer), Ok(kill)) = (s.peer_addr(), s.try_clone()) else { continue };
        if hub.conns.fetch_add(1, Ordering::SeqCst) >= MAX_THREADS {
            hub.conns.fetch_sub(1, Ordering::SeqCst);
            continue;
        }
        let ticket = {
            let id = {
                let mut st = hub.st.lock().unwrap();
                st.next += 1;
                st.next
            };
            let mut waiting = hub.waiting.lock().unwrap();
            let ips: Vec<IpAddr> = waiting.iter().map(|w| w.1).collect();
            if let Some(i) = to_drop(&ips, peer.ip()) {
                let _ = waiting.remove(i).2.shutdown(Shutdown::Both);
            }
            waiting.push((id, peer.ip(), kill));
            id
        };
        let hub = hub.clone();
        std::thread::spawn(move || {
            device(&hub, s, tailnet, ticket);
            hub.proved(ticket);
            hub.conns.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

/// Which waiting connection (`ips` oldest first) makes room for one from `new`, if the pool or that address's share of it is full.
fn to_drop(ips: &[IpAddr], new: IpAddr) -> Option<usize> {
    if ips.iter().filter(|ip| **ip == new).count() >= MAX_WAITING_IP {
        return ips.iter().position(|ip| *ip == new);
    }
    (ips.len() >= MAX_WAITING).then_some(0)
}

struct Ws {
    ws: WebSocket<remote::Pipe>,
    channel: Option<wire::Channel>,
}

impl Ws {
    /// A message of the hello, before there is a key.
    fn plain(&mut self, v: &Value) -> bool {
        self.ws.send(Message::text(v.to_string())).is_ok()
    }
    fn put(&mut self, v: &Value) -> bool {
        let Some(c) = &mut self.channel else { return false };
        let s = c.seal(&v.to_string());
        self.ws.write(Message::text(s)).is_ok()
    }
    /// The next whole text message of what was fed; None: nothing yet; Err: over.
    fn text(&mut self) -> Result<Option<String>, ()> {
        match self.ws.read() {
            Ok(Message::Text(t)) => Ok(Some(t.as_str().to_string())),
            Ok(Message::Close(_)) => Err(()),
            Ok(_) => Ok(None),
            Err(tungstenite::Error::Io(e)) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(_) => Err(()),
        }
    }
    fn limit(&mut self, mode: Mode) {
        let n = if mode == Mode::Control { remote::MAX_FRAME } else { remote::SMALL_FRAME };
        self.ws.set_config(|c| {
            c.max_message_size = Some(n);
            c.max_frame_size = Some(n);
        });
    }
}

/// One device's connection, from its HTTP upgrade to its end.
fn device(hub: &Arc<Hub>, mut tcp: TcpStream, tailnet: bool, ticket: u64) {
    let _ = tcp.set_nodelay(true);
    let mut head = vec![];
    let Some(h) = remote::read_head(&mut tcp, &mut head) else { return };
    if !h.upgrade || h.path != "/hub" {
        let _ = tcp.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        return;
    }
    let _ = tcp.set_write_timeout(Some(Duration::from_secs(10)));
    let _ = tcp.set_read_timeout(None);
    let (Ok(mut rd), Ok(out), Ok(kill)) = (tcp.try_clone(), tcp.try_clone(), tcp.try_clone()) else { return };
    let (btx, brx) = bounded::<Vec<u8>>(64);
    std::thread::spawn(move || {
        let mut b = [0u8; 16 * 1024];
        while let Ok(n) = rd.read(&mut b) {
            if n == 0 || btx.send(b[..n].to_vec()).is_err() {
                break;
            }
        }
    });
    let cfg = WebSocketConfig::default().max_message_size(Some(remote::SMALL_FRAME)).max_frame_size(Some(remote::SMALL_FRAME));
    if let Ok(ws) = tungstenite::accept_with_config(remote::Pipe::new(head, out), Some(cfg)) {
        let mut ws = Ws { ws, channel: None };
        session(hub, &mut ws, &brx, kill, tailnet, ticket);
        let _ = ws.ws.close(None);
        let _ = ws.ws.flush();
    }
    let _ = tcp.shutdown(Shutdown::Both);
}

struct Paired {
    conn: u64,
    device: String,
    proto: u32,
    /// too old a side: it reads, it changes nothing
    readonly: bool,
    rx: Receiver<Out>,
}

fn deny<T>(ws: &mut Ws, why: &str) -> Option<T> {
    let _ = ws.plain(&json!({"t": "denied", "reason": why}));
    None
}

/// The hello: who the device is (a paired one by its key, a new one by the code), the welcome, and everything the windows hold.
fn hello(hub: &Arc<Hub>, ws: &mut Ws, brx: &Receiver<Vec<u8>>, sock: TcpStream, tailnet: bool) -> Option<Paired> {
    let nonce = wire::random::<32>();
    if !ws.plain(&json!({"t": "hub", "proto": [wire::PROTO_MIN, wire::PROTO], "nonce": B64.encode(nonce)})) {
        return None;
    }
    let deadline = after(HELLO_WAIT);
    let auth: Value = loop {
        select! {
            recv(brx) -> chunk => ws.ws.get_mut().feed(chunk.ok()?),
            recv(deadline) -> _ => return None,
        }
        if let Some(t) = ws.text().ok()? {
            break serde_json::from_str(&t).ok()?;
        }
    };
    let theirs = B64.decode(auth["nonce"].as_str().unwrap_or("")).unwrap_or_default();
    let (Some("auth"), 32) = (auth["t"].as_str(), theirs.len()) else { return deny(ws, "refused") };
    let salt = wire::salt(&nonce, &theirs);
    let sealed = auth["box"].as_str().unwrap_or("");
    let pairing = auth["pair"] == true;

    let mut st = hub.st.lock().unwrap();
    let now = now_ms();
    if st.phones.len() >= MAX_CONNS {
        return deny(ws, "busy");
    }
    let psk = if pairing {
        match st.code.as_ref().filter(|c| Instant::now() < c.until) {
            Some(c) => c.secret,
            None => return deny(ws, "code"),
        }
    } else {
        match st.devices.iter().find(|d| Some(d.id.as_str()) == auth["device"].as_str() && !d.expired(now)) {
            Some(d) => d.key,
            None => return deny(ws, "unpaired"),
        }
    };
    let mut channel = wire::Channel::new(&psk, &salt, true);
    let Some(said) = channel.open(sealed).ok().and_then(|t| serde_json::from_str::<Value>(&t).ok()) else {
        return deny(ws, if pairing { "code" } else { "unpaired" });
    };
    let range = (said["proto"][0].as_u64().unwrap_or(1) as u32, said["proto"][1].as_u64().unwrap_or(1) as u32);
    let (proto, upgrade) = wire::negotiate((wire::PROTO_MIN, wire::PROTO), range);
    let mut welcome = json!({"t": "welcome", "proto": proto, "upgrade": upgrade, "mac": {"id": st.cfg.id, "name": hub.name}, "addrs": addrs(&st), "relay": hub.push.url(), "version": env!("CARGO_PKG_VERSION")});

    let (device, mode, next) = if pairing {
        let epk: [u8; 32] = B64.decode(auth["epk"].as_str().unwrap_or("")).ok().and_then(|v| v.try_into().ok()).or_else(|| deny(ws, "refused"))?;
        let mine = x25519_dalek::StaticSecret::from(wire::random::<32>());
        let shared = mine.diffie_hellman(&x25519_dalek::PublicKey::from(epk));
        if !shared.was_contributory() {
            return deny(ws, "refused");
        }
        let code = st.code.as_ref()?;
        let (secret, mode) = (code.secret, code.mode);
        let key = wire::device_key(shared.as_bytes(), &secret, &salt);
        let id = wire::hex(&wire::random::<8>());
        st.devices.push(Device { id: id.clone(), key, label: clean_label(said["name"].as_str().unwrap_or("")), mode, created_ms: now, last_seen_ms: now, tailnet, push: None });
        if !hub.opts.reusable_code {
            st.code = None;
        }
        welcome["epk"] = B64.encode(x25519_dalek::PublicKey::from(&mine).as_bytes()).into();
        let label = st.devices.last().map(|d| d.label.clone()).unwrap_or_default();
        eprintln!("hub: a new device was paired: {label} ({}), id {id}", mode.name());
        for s in st.sources.values() {
            let _ = s.tx.send(json!({"t": "paired", "label": label, "mode": mode.name()}));
        }
        (id, mode, Some(wire::Channel::new(&key, &salt, true)))
    } else {
        let d = st.devices.iter_mut().find(|d| Some(d.id.as_str()) == auth["device"].as_str())?;
        (d.last_seen_ms, d.tailnet) = (now, tailnet);
        (d.id.clone(), d.mode, None)
    };
    welcome["device"] = device.clone().into();
    welcome["mode"] = mode.name().into();
    hub.save(&mut st);

    // the welcome is sealed with the key the device already has; a new device switches to its own key after it
    ws.channel = Some(channel);
    ws.limit(mode);
    if !ws.put(&welcome) {
        return None;
    }
    if next.is_some() {
        ws.channel = next;
    }
    st.next += 1;
    let conn = st.next;
    let (tx, rx) = bounded::<Out>(QUEUE);
    // under the same lock as the snapshot: no change falls between them
    for (id, s) in &st.sources {
        let _ = tx.try_send(Out::Msg(json!({"ev": "master", "master": s.master(id)})));
    }
    let _ = tx.try_send(Out::Msg(json!({"ev": "ready"})));
    st.phones.insert(conn, Phone { device: device.clone(), tx, sock });
    hub.set_watched(&st);
    tell_watchers(&st);
    Some(Paired { conn, device, proto, readonly: upgrade.is_some(), rx })
}

fn session(hub: &Arc<Hub>, ws: &mut Ws, brx: &Receiver<Vec<u8>>, sock: TcpStream, tailnet: bool, ticket: u64) {
    let Some(me) = hello(hub, ws, brx, sock, tailnet) else { return };
    hub.proved(ticket);
    let mut last_in = Instant::now();
    let mut rate = (Instant::now(), 0u32);
    'conn: while ws.ws.flush().is_ok() {
        select! {
            recv(brx) -> chunk => {
                let Ok(chunk) = chunk else { break };
                // a big message (an image) takes a while: bytes arriving are a connection that lives
                last_in = Instant::now();
                ws.ws.get_mut().feed(chunk);
                loop {
                    let text = match ws.text() {
                        Ok(Some(t)) => t,
                        Ok(None) => break,
                        Err(()) => break 'conn,
                    };
                    // a message that does not open ends the connection without an answer
                    let Some(v) = ws.channel.as_mut().and_then(|c| c.open(&text).ok()).and_then(|t| serde_json::from_str::<Value>(&t).ok()) else { break 'conn };
                    if rate.0.elapsed() >= Duration::from_secs(1) {
                        rate = (Instant::now(), 0);
                    }
                    rate.1 += 1;
                    if rate.1 > MAX_PER_SEC {
                        let _ = ws.put(&json!({"ev": "bye", "reason": "too many requests"}));
                        break 'conn;
                    }
                    if !request(hub, ws, &me, &v) {
                        break 'conn;
                    }
                }
            }
            recv(me.rx) -> out => match out {
                Ok(Out::Msg(v)) => {
                    if v["ev"] == "mode" {
                        ws.limit(if v["mode"] == "control" { Mode::Control } else { Mode::View });
                    }
                    if !ws.put(&v) {
                        break;
                    }
                }
                Ok(Out::Bye(why)) => {
                    let _ = ws.put(&json!({"ev": "bye", "reason": why}));
                    break;
                }
                // revoked and forgotten: what was queued is out
                Err(_) => break,
            },
            recv(after(IDLE.saturating_sub(last_in.elapsed()))) -> _ => break,
        }
    }
    let mut st = hub.st.lock().unwrap();
    st.phones.remove(&me.conn);
    st.pending.retain(|_, p| p.phone != me.conn);
    if let Some(d) = st.devices.iter_mut().find(|d| d.id == me.device) {
        d.last_seen_ms = now_ms();
        st.dirty = true;
    }
    hub.set_watched(&st);
    tell_watchers(&st);
}

/// The fields of a request that a window gets: nothing else of what the device wrote.
const FORWARDED: [&str; 10] = ["pane", "after", "before", "lines", "text", "images", "queue", "keys", "ask", "choice"];

fn reply(ws: &mut Ws, rid: &Value, mut a: Value) -> bool {
    a["ev"] = "reply".into();
    a["rid"] = rid.clone();
    ws.put(&a)
}

/// One message of a paired device. false: the connection ends.
fn request(hub: &Arc<Hub>, ws: &mut Ws, me: &Paired, v: &Value) -> bool {
    let op = v["op"].as_str().unwrap_or("");
    let rid = v["rid"].clone();
    let mut st = hub.st.lock().unwrap();
    // revoked a moment ago
    let Some(mode) = st.devices.iter().find(|d| d.id == me.device).map(|d| d.mode) else {
        let _ = ws.put(&json!({"ev": "bye", "reason": "revoked"}));
        return false;
    };
    let no = |code: &str, error: &str| json!({"ok": false, "code": code, "error": error});
    let done = json!({"ok": true});
    let writes = matches!(op, "send" | "keys" | "answer" | "commands");
    match op {
        "ping" => return reply(ws, &rid, json!({"ok": true, "ts": v["ts"]})),
        "devices" => return reply(ws, &rid, json!({"ok": true, "devices": device_list(&st, Some(&me.device))})),
        // the device's own settings: its name, and going down to view only (never up: that takes the Mac)
        "rename" => {
            let label = clean_label(v["label"].as_str().unwrap_or(""));
            if let Some(d) = st.devices.iter_mut().find(|d| d.id == me.device) {
                d.label = label;
            }
            hub.save(&mut st);
            tell_watchers(&st);
            return reply(ws, &rid, done);
        }
        "view_only" => {
            let ok = reply(ws, &rid, done);
            hub.set_mode(&mut st, &me.device, Mode::View);
            tell_watchers(&st);
            return ok;
        }
        "logout" => {
            let _ = reply(ws, &rid, done);
            hub.revoke(&mut st, Some(&me.device));
            tell_watchers(&st);
            return false;
        }
        "revoke" => {
            if me.readonly {
                return reply(ws, &rid, no("version", "one side is too old to change anything"));
            }
            if mode != Mode::Control {
                return reply(ws, &rid, no("view_only", "this device may only view"));
            }
            let Some(id) = v["device"].as_str() else { return reply(ws, &rid, no("bad_request", "no device")) };
            let ok = reply(ws, &rid, done);
            hub.revoke(&mut st, Some(id));
            tell_watchers(&st);
            return ok && id != me.device;
        }
        "feed" | "screen" | "send" | "keys" | "answer" | "commands" => {}
        // hearing of questions is reading: a view-only device may, too
        "push_register" => {
            let ticket = match &v["ticket"] {
                Value::Null => None,
                Value::String(t) if !t.is_empty() && t.len() <= MAX_TICKET => Some(t.clone()),
                _ => return reply(ws, &rid, no("bad_request", "not a ticket")),
            };
            // one phone, one ticket: a phone that paired again must not hear everything twice
            for d in st.devices.iter_mut() {
                if d.id == me.device {
                    d.push = ticket.clone();
                } else if d.push == ticket {
                    d.push = None;
                }
            }
            hub.save(&mut st);
            return reply(ws, &rid, done);
        }
        _ => return reply(ws, &rid, no("unknown_op", "this Mac does not know this request")),
    }
    if writes && me.readonly {
        return reply(ws, &rid, no("version", "one side is too old: reading only"));
    }
    if writes && mode != Mode::Control {
        return reply(ws, &rid, no("view_only", "this device may only view"));
    }
    let master = v["master"].as_str().unwrap_or("");
    let Some(tx) = st.sources.get(master).map(|s| s.tx.clone()) else { return reply(ws, &rid, no("gone", "that window is closed")) };
    let mut req: Map<String, Value> = FORWARDED.iter().filter(|k| !v[**k].is_null()).map(|k| (k.to_string(), v[*k].clone())).collect();
    req.insert("op".into(), op.into());
    // pictures only for a device that may control: redaction cannot read pixels
    req.insert("pics".into(), (mode == Mode::Control).into());
    st.next += 1;
    let id = st.next;
    st.pending.insert(id, Pending { phone: me.conn, rid: rid.clone(), source: master.into(), at: Instant::now() });
    if tx.send(json!({"t": "req", "rid": id, "req": req, "proto": me.proto})).is_err() {
        st.pending.remove(&id);
        return reply(ws, &rid, no("gone", "that window is closed"));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(hosts: &[bool]) -> net::Plan {
        net::Plan { hosts: hosts.iter().map(|t| net::Host { name: "h".into(), tailnet: *t }).collect(), ..Default::default() }
    }

    #[test]
    fn the_device_list_says_when_the_phone_needs_tailscale() {
        let mut d = Device { id: "a".into(), key: [0; 32], label: "p".into(), mode: Mode::View, created_ms: 0, last_seen_ms: 0, tailnet: false, push: None };
        assert_eq!(tailscale_need(&plan(&[true, true]), &d), Some("needs"), "no other address is served");
        assert_eq!(tailscale_need(&plan(&[false, true]), &d), None, "it came over the LAN");
        d.tailnet = true;
        assert_eq!(tailscale_need(&plan(&[false, true]), &d), Some("away"), "it came over Tailscale last time");
        assert_eq!(tailscale_need(&plan(&[]), &Device { tailnet: false, ..d }), None);
    }

    #[test]
    fn a_waiting_connection_makes_room_from_its_own_address_first() {
        let ip = |n: u8| IpAddr::from([10, 0, 0, n]);
        let mut full: Vec<IpAddr> = (0..MAX_WAITING as u8).map(|i| ip(i / 8)).collect();
        assert_eq!(to_drop(&full[..7], ip(0)), None);
        assert_eq!(to_drop(&full, ip(2)), Some(16), "its own oldest");
        assert_eq!(to_drop(&full, ip(9)), Some(0), "all full: the oldest");
        full.truncate(9);
        assert_eq!(to_drop(&full, ip(1)), None, "one address at its share does not cost another its place");
    }
}
