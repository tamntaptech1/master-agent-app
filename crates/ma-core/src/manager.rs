use crate::config::Config;
use crate::pane::{ApiErr, Pane};
use crate::pane::Snap;
use crate::screen::ScreenEvent;
use crate::tap::{Frame, Remote, Tap};
use crossbeam_channel::{bounded, Receiver, Sender};
use ma_proto::{code, BoardItems, SpawnReq};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// What the UI (or any in-process client) hears about; the headless server drops them.
#[derive(Debug, Clone)]
pub enum UiEvent {
    Dirty(u32),
    Exit(u32),
    Added(u32),
    Removed(u32),
    Screen(u32, ScreenEvent),
    Notify { pane: Option<u32>, text: String, level: String },
    /// The updater's status changed (see `Manager::set_update`)
    Update(Value),
    /// UI side of an attach: the daemon is gone, or another UI took over (the reason)
    Detached(String),
}

/// What the window's updater does when the UI asks (`check`, `auto_on`, `auto_off`, `dismiss`).
pub type UpdateFn = Box<dyn Fn(&str) -> Result<(), String> + Send + Sync>;

pub type LayoutFn = Box<dyn Fn(&str, Option<u32>) -> Result<Value, String> + Send + Sync>;

/// What the window does when the home screen chooses "Resume the last work": the answer says what was resumed.
pub type ResumeFn = Box<dyn Fn() -> Result<Value, String> + Send + Sync>;

pub struct Manager {
    pub cfg: Arc<Config>,
    panes: Mutex<BTreeMap<u32, Arc<Pane>>>,
    next: AtomicU32,
    tx: Sender<UiEvent>,
    rx: Mutex<Option<Receiver<UiEvent>>>,
    sent: Mutex<HashMap<(u32, String), Arc<Mutex<Option<Value>>>>>,
    pub layout: Mutex<Option<LayoutFn>>,
    /// daemon: the attached UI's queue
    attach: Mutex<Option<Arc<Tap>>>,
    /// daemon: layout requests waiting for the attached UI's answer
    pending_layout: Mutex<HashMap<u64, Sender<Result<Value, String>>>>,
    next_rid: AtomicU64,
    /// daemon: the pane the UI treats as the master
    pub master: AtomicU32,
    /// daemon: the master pane starts at the "type the claude command" prompt (the UI labels it "no claude" until claude shows)
    pub ask_master: AtomicBool,
    /// daemon: the CLAUDE_CONFIG_DIR of the master's claude ('' = default), read from the process of its last tool call: a worker runs under it
    pub master_account: Mutex<Option<String>>,
    /// daemon: a client asked to end the daemon
    pub shutdown: AtomicBool,
    /// daemon: the shutdown is a restart (the manifest is written before the panes end)
    pub restart: AtomicBool,
    /// This process is a daemon (attach mode): its windows restart without it, so what a window restart applies differs (master_status's UPDATE line)
    pub is_daemon: AtomicBool,
    /// A restart waits for the busy panes (restart box, `w`): tools and events start no new turn until it happens or is cancelled.
    pub draining: AtomicBool,
    /// The window's own layout (names, not pane ids), left here by the UI when it ends for a restart: focus, zoom, column, divider, last worker.
    pub ui_state: Mutex<Option<Value>>,
    /// The updater's last status (the `update` event's fields), None before the first one.
    update: Mutex<Option<Value>>,
    /// The report of the last restart's restore (what came back, what did not), for master_status; None when this process was not started by one.
    restore_report: Mutex<Option<String>>,
    /// The open items of the master's focus (see `set_items`), and how often they changed.
    items: Mutex<(u64, BoardItems)>,
    /// The process that owns the tool layer installs this; the UI's requests reach the updater through it.
    pub update_hook: Mutex<Option<UpdateFn>>,
    /// The process that owns the tool layer installs this; the home screen's "Resume the last work" reaches it through the control socket.
    pub resume_hook: Mutex<Option<ResumeFn>>,
    /// Run once, before the panes are ended on purpose (quit, restart): the last chance to write down what is running.
    pub quit_hook: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// UI side: this manager mirrors a daemon
    remote: Option<Arc<dyn Remote>>,
}

impl Manager {
    pub fn new(cfg: Config) -> Arc<Manager> {
        Manager::build(cfg, None)
    }

    /// The UI side of a daemon: panes are added by the attach stream, keys and resizes go to `remote`.
    pub fn new_mirror(cfg: Config, remote: Arc<dyn Remote>) -> Arc<Manager> {
        Manager::build(cfg, Some(remote))
    }

    fn build(cfg: Config, remote: Option<Arc<dyn Remote>>) -> Arc<Manager> {
        let (tx, rx) = bounded(4096);
        Arc::new(Manager {
            cfg: Arc::new(cfg),
            panes: Mutex::new(BTreeMap::new()),
            next: AtomicU32::new(1),
            tx,
            rx: Mutex::new(Some(rx)),
            sent: Mutex::new(HashMap::new()),
            layout: Mutex::new(None),
            attach: Mutex::new(None),
            pending_layout: Mutex::new(HashMap::new()),
            next_rid: AtomicU64::new(1),
            master: AtomicU32::new(0),
            ask_master: AtomicBool::new(false),
            master_account: Mutex::new(None),
            shutdown: AtomicBool::new(false),
            restart: AtomicBool::new(false),
            is_daemon: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            ui_state: Mutex::new(None),
            update: Mutex::new(None),
            restore_report: Mutex::new(None),
            items: Mutex::new((0, BoardItems::default())),
            update_hook: Mutex::new(None),
            resume_hook: Mutex::new(None),
            quit_hook: Mutex::new(None),
            remote,
        })
    }

    pub fn remote(&self) -> Option<&Arc<dyn Remote>> {
        self.remote.as_ref()
    }

    pub fn event_sender(&self) -> Sender<UiEvent> {
        self.tx.clone()
    }

    pub fn mirror_add(&self, pane: Arc<Pane>) {
        self.panes.lock().unwrap().insert(pane.id, pane.clone());
        let _ = self.tx.try_send(UiEvent::Added(pane.id));
    }

    pub fn mirror_remove(&self, id: u32) {
        self.panes.lock().unwrap().remove(&id);
        let _ = self.tx.try_send(UiEvent::Removed(id));
    }

    // ---- daemon: the attached UI ---------------------------------------------------------------------------------

    /// Daemon: a UI takes over. Every pane's snapshot and its tap are taken together; a UI that was attached is told and cut off.
    pub fn attach(&self, tap: Arc<Tap>) -> Vec<(Snap, Value)> {
        let panes = self.panes.lock().unwrap();
        let mut slot = self.attach.lock().unwrap();
        if let Some(old) = slot.replace(tap.clone()) {
            old.send(Frame::Json(json!({"ev": "bye", "reason": "another master-agent attach took over"})));
            old.cut();
        }
        panes.values().map(|p| (p.attach(tap.clone()), p.state())).collect()
    }

    /// Daemon: the UI went away (only if it is still the attached one); the panes keep running.
    pub fn detach(&self, tap: &Arc<Tap>) {
        let panes = self.panes.lock().unwrap();
        let mut slot = self.attach.lock().unwrap();
        if slot.as_ref().map_or(false, |t| Arc::ptr_eq(t, tap)) {
            *slot = None;
            for p in panes.values() {
                p.untap();
            }
        }
    }

    pub fn broadcast(&self, v: Value) {
        if let Some(t) = self.attach.lock().unwrap().clone() {
            t.send(Frame::Json(v));
        }
    }

    pub fn attached(&self) -> bool {
        self.attach.lock().unwrap().is_some()
    }

    /// Daemon: send the panes' state to the attached UI every now and then (headers, status).
    pub fn spawn_state_ticker(self: &Arc<Self>) {
        let m = self.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_millis(250));
            if m.shutdown.load(Ordering::SeqCst) {
                return;
            }
            if m.attached() {
                let states: Vec<Value> = m.panes().iter().map(|p| p.state()).collect();
                m.broadcast(json!({"ev": "state", "panes": states}));
            }
        });
    }

    /// A layout action for the UI that is attached to this daemon: it runs there, the answer comes back as a layout_reply.
    pub fn remote_layout(&self, action: &str, pane: Option<u32>) -> Result<Value, String> {
        let tap = self.attach.lock().unwrap().clone().ok_or("no UI attached: layout is not available")?;
        let rid = self.next_rid.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = bounded(1);
        self.pending_layout.lock().unwrap().insert(rid, tx);
        tap.send(Frame::Json(json!({"ev": "layout", "rid": rid, "action": action, "pane": pane})));
        let r = rx.recv_timeout(std::time::Duration::from_secs(3)).map_err(|_| "the attached UI did not answer".to_string());
        self.pending_layout.lock().unwrap().remove(&rid);
        r?
    }

    pub fn layout_reply(&self, rid: u64, r: Result<Value, String>) {
        if let Some(tx) = self.pending_layout.lock().unwrap().get(&rid) {
            let _ = tx.try_send(r);
        }
    }

    pub fn notify(&self, pane: Option<u32>, text: String, level: String) {
        self.broadcast(json!({"ev": "notify", "pane": pane, "text": text, "level": level}));
        let _ = self.tx.try_send(UiEvent::Notify { pane, text, level });
    }

    /// The updater's status changed: remember it (a UI that attaches later gets it in the attach reply), tell the attached UI, and the in-process one.
    pub fn set_update(&self, v: Value) {
        *self.update.lock().unwrap() = Some(v.clone());
        let mut ev = v.clone();
        if let Value::Object(o) = &mut ev {
            o.insert("ev".into(), "update".into());
        }
        self.broadcast(ev);
        let _ = self.tx.try_send(UiEvent::Update(v));
    }

    /// UI side of an attach: the daemon's status arrived (no broadcast, there is nobody behind us).
    pub fn mirror_update(&self, v: Value) {
        *self.update.lock().unwrap() = Some(v.clone());
        let _ = self.tx.try_send(UiEvent::Update(v));
    }

    pub fn set_restore_report(&self, report: String) {
        *self.restore_report.lock().unwrap() = Some(report);
    }

    pub fn restore_report(&self) -> Option<String> {
        self.restore_report.lock().unwrap().clone()
    }

    /// The master's open items changed: remember them (a UI that attaches later gets them in the attach reply), tell the attached UI, and
    /// redraw the in-process one. Same items as before: nothing happens.
    pub fn set_items(&self, v: BoardItems) {
        {
            let mut g = self.items.lock().unwrap();
            if g.1 == v {
                return;
            }
            *g = (g.0 + 1, v.clone());
        }
        self.broadcast(self.items_event(&v));
        let _ = self.tx.try_send(UiEvent::Dirty(self.master.load(Ordering::SeqCst)));
    }

    /// UI side of an attach: the daemon's items arrived (no broadcast, there is nobody behind us).
    pub fn mirror_items(&self, v: BoardItems) {
        {
            let mut g = self.items.lock().unwrap();
            if g.1 == v {
                return;
            }
            *g = (g.0 + 1, v);
        }
        let _ = self.tx.try_send(UiEvent::Dirty(self.master.load(Ordering::SeqCst)));
    }

    /// The open items of the master's focus (empty until the first `set_items`).
    pub fn board_items(&self) -> BoardItems {
        self.items.lock().unwrap().1.clone()
    }

    /// How many times the items changed: a drawing that cached them knows when to read again.
    pub fn items_generation(&self) -> u64 {
        self.items.lock().unwrap().0
    }

    /// `{"ev":"items","focus","items":[...],"legacy":N,"unreadable":bool,"done":[...]}`, also the attach reply's `"items"` (without `ev`).
    pub fn items_event(&self, v: &BoardItems) -> Value {
        let mut ev = serde_json::to_value(v).unwrap_or_else(|_| json!({}));
        ev["ev"] = "items".into();
        ev
    }

    pub fn update_status(&self) -> Option<Value> {
        self.update.lock().unwrap().clone()
    }

    /// The UI asks the updater for something: through the daemon when this window is attached to one, else to the hook of this process.
    pub fn update_action(&self, action: &str) -> Result<(), String> {
        if let Some(r) = &self.remote {
            r.update(action);
            return Ok(());
        }
        match self.update_hook.lock().unwrap().as_ref() {
            Some(f) => f(action),
            None => Err("no updater in this process".into()),
        }
    }

    /// The home screen asks this window to resume the last saved work (see master-agent's resume.rs).
    pub fn resume_last(&self) -> Result<Value, String> {
        match self.resume_hook.lock().unwrap().as_ref() {
            Some(f) => f(),
            None => Err("this window cannot resume saved work".into()),
        }
    }

    /// The panes are about to be ended on purpose (quit, restart): runs the quit hook.
    pub fn quitting(&self) {
        if let Some(f) = self.quit_hook.lock().unwrap().as_ref() {
            f();
        }
    }

    /// The single event stream for the UI; None after the first call.
    pub fn take_events(&self) -> Option<Receiver<UiEvent>> {
        self.rx.lock().unwrap().take()
    }

    pub fn sender(&self) -> Sender<UiEvent> {
        self.tx.clone()
    }

    pub fn pane(&self, id: u32) -> Result<Arc<Pane>, ApiErr> {
        self.panes.lock().unwrap().get(&id).cloned().ok_or_else(|| ApiErr::new(code::NO_PANE, format!("no pane {id}")))
    }

    pub fn panes(&self) -> Vec<Arc<Pane>> {
        self.panes.lock().unwrap().values().cloned().collect()
    }

    pub fn spawn(&self, spec: SpawnReq) -> Result<Arc<Pane>, ApiErr> {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        // the panes lock is held across the start so an attach cannot slip in between the tap and the insert
        let mut panes = self.panes.lock().unwrap();
        let tap = self.attach.lock().unwrap().clone();
        let pane = Pane::new(id, spec, self.cfg.clone(), self.tx.clone(), tap)?;
        panes.insert(id, pane.clone());
        drop(panes);
        let _ = self.tx.try_send(UiEvent::Added(id));
        Ok(pane)
    }

    pub fn respawn(&self, id: u32, argv: Vec<String>, env: Option<BTreeMap<String, String>>, cwd: Option<String>) -> Result<Arc<Pane>, ApiErr> {
        let pane = self.pane(id)?;
        if let Some(r) = &self.remote {
            r.respawn(id, argv);
            return Ok(pane);
        }
        let mut spec = pane.st.lock().unwrap().spec.clone();
        spec.argv = argv;
        if let Some(e) = env {
            spec.env = e;
        }
        if let Some(c) = cwd {
            spec.cwd = c;
        }
        pane.kill(true);
        spec.rows = Some(pane.st.lock().unwrap().screen.size().0);
        spec.cols = Some(pane.st.lock().unwrap().screen.size().1);
        pane.start(spec)?;
        Ok(pane)
    }

    pub fn kill(&self, id: u32, remove: bool, drop_hold: bool) -> Result<(), ApiErr> {
        let pane = self.pane(id)?;
        pane.kill(drop_hold);
        if remove {
            self.panes.lock().unwrap().remove(&id);
            self.broadcast(json!({"ev": "removed", "pane": id}));
            let _ = self.tx.try_send(UiEvent::Removed(id));
        }
        Ok(())
    }

    /// One message, once: a repeat of the same msg_id (a retry after a socket error) returns the first result.
    pub fn send(&self, id: u32, msg_id: Option<String>, text: String, queue: bool, force: bool, buffered: bool) -> Result<Value, ApiErr> {
        let pane = self.pane(id)?;
        if self.draining.load(Ordering::SeqCst) {
            return Err(ApiErr::new(code::BUSY, "the window is restarting after the current turns: nothing new is sent"));
        }
        let slot = msg_id.as_ref().map(|m| {
            let mut sent = self.sent.lock().unwrap();
            if sent.len() > 512 {
                sent.clear();
            }
            sent.entry((id, m.clone())).or_default().clone()
        });
        let mut guard = slot.as_ref().map(|s| s.lock().unwrap());
        if let Some(Some(done)) = guard.as_deref() {
            return Ok(done.clone());
        }
        let text = if buffered {
            pane.st.lock().unwrap().hold.clone().ok_or_else(|| ApiErr::new(code::NO_HOLD, "nothing is held"))?
        } else {
            text
        };
        let ack = pane.send(&text, queue, force)?;
        if buffered {
            pane.st.lock().unwrap().hold = None;
        }
        let r = json!({"delivered": true, "ack": ack});
        if let Some(g) = guard.as_deref_mut() {
            *g = Some(r.clone());
        }
        Ok(r)
    }

    /// Named keys into a pane, no Enter added (see [`crate::keys`]); the bytes written.
    pub fn keys(&self, id: u32, keys: &[String]) -> Result<usize, ApiErr> {
        self.pane(id)?.send_keys(keys)
    }

    pub fn hook_settings(&self) -> String {
        let q = format!("'{}'", self.cfg.exe.display().to_string().replace('\'', r"'\''"));
        let mut hooks = serde_json::Map::new();
        for ev in ["UserPromptSubmit", "PreToolUse", "PostToolUse", "Notification", "Stop", "SessionStart", "SessionEnd"] {
            hooks.insert(ev.into(), json!([{"hooks": [{"type": "command", "command": format!("{q} hook {ev}")}]}]));
        }
        json!({"hooks": hooks}).to_string()
    }
}
