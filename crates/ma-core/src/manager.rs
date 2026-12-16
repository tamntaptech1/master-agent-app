use crate::config::Config;
use crate::pane::{ApiErr, Pane};
use crate::screen::ScreenEvent;
use crossbeam_channel::{bounded, Receiver, Sender};
use ma_proto::{code, SpawnReq};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU32, Ordering};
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
}

pub type LayoutFn = Box<dyn Fn(&str, Option<u32>) -> Result<Value, String> + Send + Sync>;

pub struct Manager {
    pub cfg: Arc<Config>,
    panes: Mutex<BTreeMap<u32, Arc<Pane>>>,
    next: AtomicU32,
    tx: Sender<UiEvent>,
    rx: Mutex<Option<Receiver<UiEvent>>>,
    sent: Mutex<HashMap<(u32, String), Arc<Mutex<Option<Value>>>>>,
    pub layout: Mutex<Option<LayoutFn>>,
}

impl Manager {
    pub fn new(cfg: Config) -> Arc<Manager> {
        let (tx, rx) = bounded(4096);
        Arc::new(Manager {
            cfg: Arc::new(cfg),
            panes: Mutex::new(BTreeMap::new()),
            next: AtomicU32::new(1),
            tx,
            rx: Mutex::new(Some(rx)),
            sent: Mutex::new(HashMap::new()),
            layout: Mutex::new(None),
        })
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
        let pane = Pane::new(id, spec, self.cfg.clone(), self.tx.clone())?;
        self.panes.lock().unwrap().insert(id, pane.clone());
        let _ = self.tx.try_send(UiEvent::Added(id));
        Ok(pane)
    }

    pub fn respawn(&self, id: u32, argv: Vec<String>, env: Option<BTreeMap<String, String>>, cwd: Option<String>) -> Result<Arc<Pane>, ApiErr> {
        let pane = self.pane(id)?;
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
            let _ = self.tx.try_send(UiEvent::Removed(id));
        }
        Ok(())
    }

    /// One message, once: a repeat of the same msg_id (a retry after a socket error) returns the first result.
    pub fn send(&self, id: u32, msg_id: Option<String>, text: String, queue: bool, force: bool, buffered: bool) -> Result<Value, ApiErr> {
        let pane = self.pane(id)?;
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

    pub fn hook_settings(&self) -> String {
        let q = format!("'{}'", self.cfg.exe.display().to_string().replace('\'', r"'\''"));
        let mut hooks = serde_json::Map::new();
        for ev in ["UserPromptSubmit", "PreToolUse", "PostToolUse", "Notification", "Stop", "SessionStart", "SessionEnd"] {
            hooks.insert(ev.into(), json!([{"hooks": [{"type": "command", "command": format!("{q} hook {ev}")}]}]));
        }
        json!({"hooks": hooks}).to_string()
    }
}
