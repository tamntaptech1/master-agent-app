use crate::config::{is_terminal_identity, Config};
use crate::detect::{self, Inputs, S1};
use crate::pty::{self, PtyCtl};
use crate::tap::{Frame, Remote, Tap};
use crate::screen::{text_with_scrollback, Screen, ScreenEvent, Vt100Screen};
use crate::UiEvent;
use crossbeam_channel::Sender;
use ma_proto::{code, Proc, SpawnReq, Ui};
use serde_json::{json, Value};
use std::io::{Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub struct ApiErr {
    pub code: &'static str,
    pub msg: String,
}

impl ApiErr {
    pub fn new(code: &'static str, msg: impl Into<String>) -> Self {
        ApiErr { code, msg: msg.into() }
    }
}

struct InputState {
    /// a send (paste + Enter + ack wait) is in flight: user keys and query replies wait here
    sending: bool,
    pending: Vec<u8>,
}

pub struct PaneState {
    pub screen: Box<dyn Screen>,
    pub spec: SpawnReq,
    pub pid: u32,
    gen: u64,
    pub proc: Proc,
    pub exit_status: Option<i32>,
    pub last_output: Instant,
    pub last_send: Option<Instant>,
    pub s1: S1,
    pub hold: Option<String>,
    pub title: String,
    carry: Vec<u8>,
    /// the end of the output that the screen's parser has taken but not finished (an escape sequence or a UTF-8 character cut by a read): an attach hands
    /// it to the mirror after the snapshot, so the mirror's parser is in the same state when the rest arrives
    partial: Vec<u8>,
    ui_last: (Ui, Instant),
    pub stopped: bool,
    pub bell: bool,
}

pub struct Pane {
    pub id: u32,
    pub name: String,
    cfg: Arc<Config>,
    tx: Sender<UiEvent>,
    pub st: Mutex<PaneState>,
    input: Mutex<InputState>,
    writer: Mutex<Option<Box<dyn Write + Send>>>,
    ctl: Mutex<Option<Box<dyn PtyCtl>>>,
    /// daemon side: the attached UI's queue (lock order: st, then tap)
    tap: Mutex<Option<Arc<Tap>>>,
    /// UI side: this pane lives in a daemon; keys and resizes go there, the screen is fed from its stream
    remote: Option<Arc<dyn Remote>>,
    cached: Mutex<Value>,
    /// the pane's claude has an MCP connection to this window (set by the first whoami / tool call from a process of this pane)
    pub mcp: AtomicBool,
}

/// What an attach needs of one pane.
pub struct Snap {
    pub info: Value,
    pub ansi: Vec<u8>,
}

fn child_env(cfg: &Config, spec: &SpawnReq, id: u32) -> std::collections::BTreeMap<String, String> {
    let mut env: std::collections::BTreeMap<String, String> =
        spec.env.iter().filter(|(k, _)| !is_terminal_identity(k)).map(|(k, v)| (k.clone(), v.clone())).collect();
    env.insert("TERM".into(), cfg.term.clone().unwrap_or_else(|| "xterm-256color".into()));
    if cfg.truecolor {
        env.insert("COLORTERM".into(), cfg.colorterm.clone().unwrap_or_else(|| "truecolor".into()));
    }
    env.insert("MASTER_AGENT_PANE".into(), id.to_string());
    if let Some(s) = &cfg.sock {
        env.insert("MASTER_AGENT_SOCK".into(), s.display().to_string());
    }
    env
}

impl Pane {
    pub fn new(id: u32, spec: SpawnReq, cfg: Arc<Config>, tx: Sender<UiEvent>, tap: Option<Arc<Tap>>) -> Result<Arc<Pane>, ApiErr> {
        let pane = Pane::build(id, spec.clone(), cfg, tx, tap, None);
        if let Some(t) = pane.tap.lock().unwrap().as_ref() {
            let mut info = pane.info();
            info["ev"] = "added".into();
            t.send(Frame::Json(info));
        }
        pane.start(spec)?;
        Ok(pane)
    }

    /// The UI's copy of a daemon pane: no child, its screen starts from the snapshot.
    pub fn mirror(id: u32, name: &str, argv: Vec<String>, rows: u16, cols: u16, remote: Arc<dyn Remote>, cfg: Arc<Config>, tx: Sender<UiEvent>) -> Arc<Pane> {
        let spec = SpawnReq { name: name.to_string(), argv, rows: Some(rows), cols: Some(cols), ..SpawnReq::default() };
        Pane::build(id, spec, cfg, tx, None, Some(remote))
    }

    fn build(id: u32, spec: SpawnReq, cfg: Arc<Config>, tx: Sender<UiEvent>, tap: Option<Arc<Tap>>, remote: Option<Arc<dyn Remote>>) -> Arc<Pane> {
        let (rows, cols) = (spec.rows.unwrap_or(cfg.default_size.0), spec.cols.unwrap_or(cfg.default_size.1));
        Arc::new(Pane {
            id,
            name: spec.name.clone(),
            cfg: cfg.clone(),
            tx,
            st: Mutex::new(PaneState {
                screen: Box::new(Vt100Screen::new(rows, cols, cfg.scrollback)),
                spec: spec.clone(),
                pid: 0,
                gen: 0,
                proc: Proc::Dead,
                exit_status: None,
                last_output: Instant::now(),
                last_send: None,
                s1: S1::default(),
                hold: None,
                title: String::new(),
                carry: vec![],
                partial: vec![],
                ui_last: (Ui::Starting, Instant::now()),
                stopped: false,
                bell: false,
            }),
            input: Mutex::new(InputState { sending: false, pending: vec![] }),
            writer: Mutex::new(None),
            ctl: Mutex::new(None),
            tap: Mutex::new(tap),
            remote,
            cached: Mutex::new(json!({})),
            mcp: AtomicBool::new(false),
        })
    }

    pub fn info(&self) -> Value {
        let st = self.st.lock().unwrap();
        let (rows, cols) = st.screen.size();
        json!({"pane": self.id, "name": self.name, "argv": st.spec.argv, "rows": rows, "cols": cols})
    }

    /// Daemon: hand this pane to an attached UI. The snapshot and the tap are taken under one lock, so no byte is lost or doubled.
    pub fn attach(&self, tap: Arc<Tap>) -> Snap {
        let mut st = self.st.lock().unwrap();
        let (rows, cols) = st.screen.size();
        let mut ansi = st.screen.scrollback_ansi();
        ansi.extend(st.screen.state_ansi());
        ansi.extend_from_slice(&st.partial);
        let info = json!({"pane": self.id, "name": self.name, "argv": st.spec.argv, "rows": rows, "cols": cols});
        *self.tap.lock().unwrap() = Some(tap);
        Snap { info, ansi }
    }

    pub fn untap(&self) {
        *self.tap.lock().unwrap() = None;
    }

    // ---- UI side (mirror) --------------------------------------------------------------------------------------

    pub fn is_mirror(&self) -> bool {
        self.remote.is_some()
    }

    /// Bytes from the daemon: the screen only (the daemon answers the child's terminal queries).
    pub fn feed(&self, bytes: &[u8]) {
        let events = {
            let mut st = self.st.lock().unwrap();
            st.screen.process(bytes);
            st.last_output = Instant::now();
            let events = st.screen.take_events();
            for e in &events {
                match e {
                    ScreenEvent::Title(t) => st.title = t.clone(),
                    ScreenEvent::Bell => st.bell = true,
                    _ => {}
                }
            }
            events
        };
        for e in events {
            let _ = self.tx.try_send(UiEvent::Screen(self.id, e));
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// The daemon restarted the child: a fresh screen.
    pub fn reset_screen(&self, rows: u16, cols: u16) {
        self.st.lock().unwrap().screen = Box::new(Vt100Screen::new(rows, cols, self.cfg.scrollback));
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// The daemon's state() of this pane (what the header shows).
    pub fn apply_state(&self, v: &Value) {
        {
            let mut st = self.st.lock().unwrap();
            if let Ok(p) = serde_json::from_value::<Proc>(v["proc"].clone()) {
                st.proc = p;
            }
            st.exit_status = v["exit_status"].as_i64().map(|x| x as i32);
            st.pid = v["pid"].as_u64().unwrap_or(0) as u32;
            st.s1.transcript = v["transcript"].as_str().map(String::from);
            st.s1.session_id = v["session_id"].as_str().map(String::from);
        }
        *self.cached.lock().unwrap() = v.clone();
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    /// (Re)start the child in this pane: fresh screen, fresh signals.
    pub fn start(self: &Arc<Self>, spec: SpawnReq) -> Result<(), ApiErr> {
        let (rows, cols) = (spec.rows.unwrap_or(self.cfg.default_size.0), spec.cols.unwrap_or(self.cfg.default_size.1));
        let env = child_env(&self.cfg, &spec, self.id);
        let sp = pty::spawn(&spec.argv, &spec.cwd, &env, rows, cols).map_err(|e| ApiErr::new(code::SPAWN_FAILED, e))?;
        let gen;
        {
            let mut st = self.st.lock().unwrap();
            st.gen += 1;
            gen = st.gen;
            st.screen = Box::new(Vt100Screen::new(rows, cols, self.cfg.scrollback));
            st.spec = spec;
            st.pid = sp.pid;
            st.proc = Proc::Alive;
            st.exit_status = None;
            st.last_output = Instant::now();
            st.last_send = None;
            st.s1 = S1::default();
            st.hold = None;
            st.carry.clear();
            st.stopped = false;
            st.ui_last = (Ui::Starting, Instant::now());
        }
        if let Some(t) = self.tap.lock().unwrap().as_ref() {
            t.send(Frame::Json(json!({"ev": "reset", "pane": self.id, "rows": rows, "cols": cols})));
        }
        *self.writer.lock().unwrap() = Some(sp.writer);
        *self.ctl.lock().unwrap() = Some(sp.ctl);
        {
            let mut i = self.input.lock().unwrap();
            i.sending = false;
            i.pending.clear();
        }
        let reader_done = Arc::new(AtomicBool::new(false));
        let (me, rd_done) = (self.clone(), reader_done.clone());
        let mut reader = sp.reader;
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 16384];
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                if !me.on_output(gen, &buf[..n]) {
                    break;
                }
            }
            rd_done.store(true, Ordering::SeqCst);
        });
        let me = self.clone();
        let waiter = sp.waiter;
        std::thread::spawn(move || {
            let status = waiter();
            let t = Instant::now();
            while !reader_done.load(Ordering::SeqCst) && t.elapsed() < Duration::from_millis(500) {
                std::thread::sleep(Duration::from_millis(10));
            }
            me.on_exit(gen, status);
        });
        Ok(())
    }

    fn on_output(&self, gen: u64, data: &[u8]) -> bool {
        let mut replies = Vec::new();
        let events;
        {
            let mut st = self.st.lock().unwrap();
            if st.gen != gen {
                return false;
            }
            let mut carry = std::mem::take(&mut st.carry);
            let found = crate::responder::scan(&mut carry, data);
            st.carry = carry;
            let mut last = 0;
            for f in found {
                let end = f.end.min(data.len()).max(last);
                st.screen.process(&data[last..end]);
                last = end;
                if let Some(r) = crate::responder::reply(&f.seq, st.screen.cursor(), st.screen.size(), &self.cfg.colors.read().unwrap()) {
                    replies.push(r);
                }
            }
            st.screen.process(&data[last..]);
            let partial = std::mem::take(&mut st.partial);
            st.partial = unfinished_tail(partial, data);
            st.last_output = Instant::now();
            events = st.screen.take_events();
            for e in &events {
                match e {
                    ScreenEvent::Title(t) => st.title = t.clone(),
                    ScreenEvent::Bell => st.bell = true,
                    _ => {}
                }
            }
            let mut tap = self.tap.lock().unwrap();
            if let Some(t) = tap.as_ref() {
                if !t.send(Frame::Out(self.id, data.to_vec())) {
                    *tap = None;
                }
            }
        }
        for r in replies {
            self.write_internal(&r);
        }
        for e in events {
            let _ = self.tx.try_send(UiEvent::Screen(self.id, e));
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
        true
    }

    fn on_exit(&self, gen: u64, status: i32) {
        let (on_exit, stopped, name) = {
            let mut st = self.st.lock().unwrap();
            if st.gen != gen {
                return;
            }
            st.proc = Proc::Dead;
            st.exit_status = Some(status);
            (st.spec.on_exit.clone(), st.stopped, st.spec.name.clone())
        };
        if let Some(t) = self.tap.lock().unwrap().as_ref() {
            t.send(Frame::Json(json!({"ev": "exit", "pane": self.id, "status": status})));
        }
        let _ = self.tx.try_send(UiEvent::Exit(self.id));
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
        if let (Some(argv), false) = (on_exit, stopped) {
            if let Some((prog, rest)) = argv.split_first() {
                let rest: Vec<String> = rest.iter().map(|a| a.replace("{status}", &status.to_string())).collect();
                let mut c = std::process::Command::new(prog);
                c.args(rest).env("MASTER_AGENT_PANE", self.id.to_string()).env("MASTER_AGENT_NAME", name);
                c.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null());
                if let Ok(mut child) = c.spawn() {
                    std::thread::spawn(move || {
                        let _ = child.wait();
                    });
                }
            }
        }
    }

    // ---- input -----------------------------------------------------------------------------------------------

    fn write_raw(&self, bytes: &[u8]) -> std::io::Result<()> {
        let mut w = self.writer.lock().unwrap();
        match w.as_mut() {
            Some(w) => {
                w.write_all(bytes)?;
                w.flush()
            }
            None => Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "no pty")),
        }
    }

    /// Bytes from the user's keyboard, or a reply to a terminal query: held while a send is in flight, then replayed.
    pub fn write_internal(&self, bytes: &[u8]) {
        if let Some(r) = &self.remote {
            r.input(self.id, bytes);
            return;
        }
        let mut i = self.input.lock().unwrap();
        if i.sending {
            i.pending.extend_from_slice(bytes);
        } else {
            let _ = self.write_raw(bytes);
        }
    }

    pub fn user_input(&self, bytes: &[u8]) {
        self.write_internal(bytes);
    }

    fn set_sending(&self, on: bool) {
        let mut i = self.input.lock().unwrap();
        i.sending = on;
        if !on && !i.pending.is_empty() {
            let p = std::mem::take(&mut i.pending);
            let _ = self.write_raw(&p);
        }
    }

    pub fn resize(&self, rows: u16, cols: u16) {
        {
            let mut st = self.st.lock().unwrap();
            if st.screen.size() == (rows, cols) {
                return;
            }
            st.screen.set_size(rows, cols);
        }
        if let Some(r) = &self.remote {
            r.resize(self.id, rows, cols);
        }
        if let Some(c) = self.ctl.lock().unwrap().as_ref() {
            c.resize(rows, cols);
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    // ---- state -----------------------------------------------------------------------------------------------

    /// proc, ui and the raw signals.
    pub fn state(&self) -> Value {
        if self.remote.is_some() {
            return self.cached.lock().unwrap().clone();
        }
        let mut st = self.st.lock().unwrap();
        let rows = st.screen.rows();
        let draft = detect::draft_shown(&*st.screen);
        let v = detect::ui(
            &Inputs {
                rows: &rows,
                s1: &st.s1,
                quiet_ms: st.last_output.elapsed().as_millis() as u64,
                since_send_ms: st.last_send.map(|t| t.elapsed().as_millis() as u64),
                draft,
            },
            &self.cfg.timing,
        );
        if st.ui_last.0 != v.ui {
            st.ui_last = (v.ui, Instant::now());
        }
        json!({
            "pane": self.id, "name": self.name, "proc": st.proc, "ui": v.ui, "size": [st.screen.size().0, st.screen.size().1],
            "since_ms": st.ui_last.1.elapsed().as_millis() as u64,
            "exit_status": st.exit_status, "pid": st.pid,
            "session_id": st.s1.session_id, "transcript": st.s1.transcript,
            "draft": draft, "held": st.hold.is_some(), "title": st.title, "stopped": st.stopped,
            "mcp": self.mcp.load(Ordering::SeqCst),
            "signals": {"s1_busy": st.s1.busy, "s3_busy": v.s3_busy, "prompt": v.prompt, "healed": v.healed,
                        "quiet_ms": st.last_output.elapsed().as_millis() as u64,
                        "submits": st.s1.submits, "stops": st.s1.stops, "attention": st.s1.attention},
        })
    }

    pub fn screen_text(&self, lines: usize, scrollback: bool) -> Vec<String> {
        let mut st = self.st.lock().unwrap();
        let mut rows = if scrollback { text_with_scrollback(&mut *st.screen, lines.max(1)) } else { st.screen.rows() };
        while rows.last().map_or(false, |r| r.is_empty()) {
            rows.pop();
        }
        let n = rows.len();
        rows.split_off(n.saturating_sub(lines))
    }

    pub fn on_hook(&self, event: &str, payload: &Value) {
        self.st.lock().unwrap().s1.on_hook(event, payload);
        let _ = self.tx.try_send(UiEvent::Dirty(self.id));
    }

    pub fn hold(&self, text: String) {
        self.st.lock().unwrap().hold = Some(text);
    }

    // ---- keys ------------------------------------------------------------------------------------------------

    /// Type named keys (see [`crate::keys`]) without an Enter of their own, encoded for the keyboard mode the pane's program asked for.
    /// Refuses a pane that is not running, and any entry that cannot be typed (then nothing is typed). Returns the bytes written.
    /// Whether the pane may be typed into (a dialog needs the user's word) is the caller's rule, as for `send`.
    pub fn send_keys(&self, keys: &[String]) -> Result<usize, ApiErr> {
        let bytes = {
            let st = self.st.lock().unwrap();
            if st.proc != Proc::Alive {
                return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
            }
            crate::keys::encode(keys, &st.screen.modes()).map_err(|e| ApiErr::new(code::BAD_REQUEST, e))?
        };
        self.write_internal(&bytes);
        Ok(bytes.len())
    }

    // ---- send ------------------------------------------------------------------------------------------------

    /// Type one message (bracketed paste, pause, Enter) and wait for proof that the turn started.
    /// Refuses (never types) when the pane is dead, shows a dialog, is busy (unless queue), or holds a typed draft.
    pub fn send(&self, text: &str, queue: bool, force: bool) -> Result<&'static str, ApiErr> {
        let s = self.state();
        if s["proc"] != json!(Proc::Alive) {
            return Err(ApiErr::new(code::DEAD, format!("pane {} is not running", self.id)));
        }
        let ui: Ui = serde_json::from_value(s["ui"].clone()).unwrap_or(Ui::Starting);
        if !force {
            if matches!(ui, Ui::Trust | Ui::Dialog | Ui::Permission | Ui::Held) {
                return Err(ApiErr::new(code::DIALOG, format!("{}", s["ui"].as_str().unwrap_or("dialog"))));
            }
            if ui == Ui::Busy && !queue {
                return Err(ApiErr::new(code::BUSY, "the pane is working"));
            }
            if s["draft"] == json!(true) {
                return Err(ApiErr::new(code::DRAFT, "the input box holds a typed draft"));
            }
        }
        let was_busy = ui == Ui::Busy;
        let (before_sub, before_size, bracketed) = {
            let st = self.st.lock().unwrap();
            (st.s1.submits, transcript_size(&st.s1), st.screen.modes().bracketed_paste)
        };
        self.set_sending(true);
        let r = self.deliver(text, bracketed, before_sub, before_size, was_busy);
        self.set_sending(false);
        r
    }

    fn deliver(&self, text: &str, bracketed: bool, before_sub: u64, before_size: u64, was_busy: bool) -> Result<&'static str, ApiErr> {
        let io = |e: std::io::Error| ApiErr::new(code::DEAD, format!("write failed: {e}"));
        // like tmux paste-buffer: a newline in the text is typed as CR
        let body = text.replace("\r\n", "\n").replace('\n', "\r");
        if bracketed {
            self.write_raw(b"\x1b[200~").map_err(io)?;
        }
        for chunk in body.as_bytes().chunks(4096) {
            self.write_raw(chunk).map_err(io)?;
        }
        if bracketed {
            self.write_raw(b"\x1b[201~").map_err(io)?;
        }
        std::thread::sleep(Duration::from_millis(self.cfg.paste_pause_ms));
        self.st.lock().unwrap().last_send = Some(Instant::now());
        self.write_raw(b"\r").map_err(io)?;
        if let Some(a) = self.wait_ack(before_sub, before_size, was_busy) {
            return Ok(a);
        }
        self.write_raw(b"\r").map_err(io)?;
        if let Some(a) = self.wait_ack(before_sub, before_size, was_busy) {
            return Ok(a);
        }
        Err(ApiErr::new(code::NOT_SUBMITTED, "the pane did not start a turn"))
    }

    /// Proof that the Enter took: the hook said so, the transcript grew, the screen shows work (a pane that was
    /// already busy shows work anyway: there the proof is that the input box emptied).
    fn wait_ack(&self, before_sub: u64, before_size: u64, was_busy: bool) -> Option<&'static str> {
        let start = Instant::now();
        let end = start + Duration::from_millis(self.cfg.ack_wait_ms);
        loop {
            {
                let st = self.st.lock().unwrap();
                if st.proc != Proc::Alive {
                    return Some("exit");
                }
                if st.s1.submits > before_sub {
                    return Some("hook");
                }
                if transcript_size(&st.s1) > before_size {
                    return Some("transcript");
                }
                if !was_busy && detect::busy_shown(&st.screen.rows()) {
                    return Some("screen");
                }
                if was_busy && start.elapsed() >= Duration::from_millis(150) && !detect::draft_shown(&*st.screen) {
                    return Some("box");
                }
            }
            if Instant::now() >= end {
                return None;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    // ---- kill ------------------------------------------------------------------------------------------------

    /// SIGTERM (P0: claude exits cleanly on it; a hard kill of a fresh claude counts as a fullscreen-renderer strike),
    /// SIGKILL after the grace.
    pub fn kill(&self, drop_hold: bool) {
        if self.remote.is_some() {
            return; // the daemon owns the child; ending it is the daemon's shutdown
        }
        {
            let mut st = self.st.lock().unwrap();
            st.stopped = true;
            if drop_hold {
                st.hold = None;
            }
            if st.proc != Proc::Alive {
                return;
            }
        }
        if let Some(c) = self.ctl.lock().unwrap().as_ref() {
            c.signal(libc::SIGTERM);
        }
        let end = Instant::now() + Duration::from_millis(self.cfg.kill_grace_ms);
        while Instant::now() < end {
            if self.st.lock().unwrap().proc != Proc::Alive {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        if let Some(c) = self.ctl.lock().unwrap().as_mut() {
            c.kill();
        }
        let end = Instant::now() + Duration::from_millis(1500);
        while Instant::now() < end && self.st.lock().unwrap().proc == Proc::Alive {
            std::thread::sleep(Duration::from_millis(25));
        }
    }
}

fn transcript_size(s1: &S1) -> u64 {
    s1.transcript.as_ref().and_then(|p| std::fs::metadata(p).ok()).map_or(0, |m| m.len())
}

/// The bytes at the end of `prev ++ data` that a terminal parser has consumed without finishing: an escape sequence without its final byte, a string
/// (OSC, DCS, ...) without its terminator, or a UTF-8 character without its last bytes. Empty when the output ends at a boundary.
fn unfinished_tail(prev: Vec<u8>, data: &[u8]) -> Vec<u8> {
    const MAX: usize = 1 << 16; // a longer string is not worth carrying (and not a screen update)
    let joined;
    let b: &[u8] = if prev.is_empty() {
        data
    } else {
        joined = [prev.as_slice(), data].concat();
        &joined
    };
    let mut start = b.len();
    // a UTF-8 character cut short
    for back in 1..=3.min(b.len()) {
        let c = b[b.len() - back];
        if c & 0xC0 == 0x80 {
            continue;
        }
        let need = match c {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => 1,
        };
        if need > back {
            start = b.len() - back;
        }
        break;
    }
    // an escape sequence cut short: only the last ESC can be unfinished
    if let Some(p) = b.iter().rposition(|c| *c == 0x1b) {
        let rest = &b[p + 1..];
        let open = match rest.first() {
            None => true,
            Some(b'[') => !rest[1..].iter().any(|c| (0x40..=0x7e).contains(c) || *c >= 0x80 || *c == 0x18 || *c == 0x1a),
            Some(b']') => !rest[1..].iter().any(|c| matches!(c, 0x07 | 0x18 | 0x1a)),
            Some(b'P' | b'X' | b'^' | b'_') => !rest[1..].iter().any(|c| matches!(c, 0x18 | 0x1a)),
            Some(0x20..=0x2f) => rest.iter().all(|c| (0x20..=0x2f).contains(c)),
            Some(_) => false,
        };
        if open {
            start = start.min(p);
        }
    }
    if b.len() - start > MAX {
        return vec![];
    }
    b[start..].to_vec()
}



#[cfg(test)]
mod tests {
    use super::unfinished_tail as tail;

    fn t(prev: &[u8], data: &[u8]) -> Vec<u8> {
        tail(prev.to_vec(), data)
    }

    #[test]
    fn output_that_ends_at_a_boundary_has_no_unfinished_tail() {
        assert!(t(b"", b"plain text\r\n").is_empty());
        assert!(t(b"", b"\x1b[31mred\x1b[0m").is_empty());
        assert!(t(b"", "日本語 ế".as_bytes()).is_empty());
        assert!(t(b"", b"\x1b]0;title\x07").is_empty());
        assert!(t(b"", b"\x1b]0;title\x1b\\").is_empty());
        assert!(t(b"", b"\x1b7\x1b(B").is_empty());
    }

    #[test]
    fn a_cut_escape_sequence_or_character_is_the_tail() {
        assert_eq!(t(b"", b"abc\x1b"), b"\x1b");
        assert_eq!(t(b"", b"abc\x1b[3"), b"\x1b[3");
        assert_eq!(t(b"", b"x\x1b[38;2;1"), b"\x1b[38;2;1");
        assert_eq!(t(b"", b"x\x1b]0;tit"), b"\x1b]0;tit");
        assert_eq!(t(b"", b"x\x1b("), b"\x1b(");
        assert_eq!(t(b"", b"x\x1bPq#0"), b"\x1bPq#0");
        assert_eq!(t(b"", &"日".as_bytes()[..2]), &"日".as_bytes()[..2]);
        assert_eq!(t(b"", &"ế".as_bytes()[..1]), &"ế".as_bytes()[..1]);
        // a cut character after a finished sequence
        let mut d = b"\x1b[0m".to_vec();
        d.extend_from_slice(&"日".as_bytes()[..1]);
        assert_eq!(t(b"", &d), &"日".as_bytes()[..1]);
    }

    #[test]
    fn the_tail_carries_over_until_the_sequence_is_finished() {
        let first = t(b"", b"line \x1b[3");
        assert_eq!(first, b"\x1b[3");
        let second = tail(first, b"1");
        assert_eq!(second, b"\x1b[31");
        assert!(tail(second, b"mred").is_empty());
    }
}
