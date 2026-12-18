//! The window: master pane left, workers right, status bar, prefix keys, mouse, copy mode, overlays.
use crate::caps::Caps;
use crate::copymode::{self, Copy};
use crate::keys;
use crate::outertty;
use crate::layout::{self, Arrange, Layout, Opts};
use crate::overlay::{self, Overlay};
use crate::{cards, clipboard, dots, prefs, render};
use base64::Engine;
use crossbeam_channel::{select, unbounded, Receiver, Sender};
use ma_core::screen::{MouseMode, ScreenEvent};
use ma_core::{Manager, UiEvent};
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};
use ratatui::crossterm::{execute, terminal as cterm};
use ratatui::layout::Rect;
use ratatui::style::{Modifier, Style};
use ratatui::{DefaultTerminal, Frame};
use std::collections::HashMap;
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub struct UiOpts {
    pub prefix: u8,
    pub master: u32,
    pub caps: Caps,
    pub col_pct: u16,
    /// the master pane asks for the claude command first: while no claude shows in it, say so instead of "starting"
    pub ask_master: bool,
    /// Checked before a restart ends anything: Err(why) aborts it ("the new binary does not start"). None: always allowed.
    pub can_restart: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    /// where the grid / rail choice is kept (ui.toml); None = not kept
    pub arrange_file: Option<std::path::PathBuf>,
    /// The layout the window had before a restart (by names, see App::ui_state): applied as the panes appear. None: a plain start.
    pub restore_ui: Option<serde_json::Value>,
}

/// How `run` ended. Restart: the panes are still running (standalone) or the daemon was told to restart (attach); the caller winds
/// down and starts the program again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Exit {
    Quit,
    Restart,
}

static STOP: AtomicBool = AtomicBool::new(false);
/// The kitty keyboard flag was pushed on the outer terminal and still has to be popped (restore_modes also runs from the panic hook).
static KEYS_PUSHED: AtomicBool = AtomicBool::new(false);
/// SIGCONT arrived (the window was stopped and continued): whatever ran meanwhile may have changed the terminal, so it is checked at once.
static CONT: AtomicBool = AtomicBool::new(false);
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}
extern "C" fn on_cont(_: libc::c_int) {
    CONT.store(true, Ordering::SeqCst);
}

enum Cmd {
    Layout(String, Option<u32>),
}

enum Mode {
    Normal,
    Copy(Copy, u32),
    Transcript(Overlay),
    Help,
    Quit,
    Restart,
    /// `u`, or a click on the update chip: what is installed, check now, restart to apply, auto-update on / off
    Update,
    /// `w` in the restart box: the restart happens when no pane is busy any more (Esc cancels)
    RestartWait(Instant),
}

/// What a restart's layout still has to put back, by pane name (the ids are new).
struct Restore {
    focus: Option<String>,
    zoom: Option<String>,
    rail: Option<String>,
    since: Instant,
}

/// What a click on a status bar item does: the same as its key after the prefix.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BarAct {
    /// a session's tab (1-9, Tab)
    Focus(u32),
    /// `z back`: leave the fullscreen pane (z)
    Back,
    Quit,
    Restart,
    Help,
    /// the update chip (u)
    Update,
    /// the `[ grid ]` / `[ rail ]` chip (l)
    Layout,
}

enum Drag {
    Divider,
    /// a press on the fullscreen button: the rest of that gesture (drag, release) belongs to nobody, the layout changed under the pointer
    Swallow,
    Select { pane: u32, from: (u16, u16), to: (u16, u16) },
}

#[derive(Clone, Default)]
struct Info {
    name: String,
    dead: bool,
    ui: String,
    since_ms: u64,
    exit_status: Option<i64>,
    stopped: bool,
    /// the input box holds text the user typed
    draft: bool,
    /// the dashboard's card data (`board::Worker`): time since the pane wrote, time since it ended, the dialog question
    #[allow(dead_code)] // read by the dashboard wiring (lane D)
    quiet_ms: u64,
    #[allow(dead_code)]
    ended_ms: Option<u64>,
    #[allow(dead_code)]
    dialog_title: String,
}

struct App {
    m: Arc<Manager>,
    caps: Caps,
    prefix: u8,
    master: u32,
    ask_master: bool,
    arrange_file: Option<std::path::PathBuf>,
    focus: u32,
    lopts: Opts,
    layout: Layout,
    /// the frame of the animated state dots
    clock: dots::Clock,
    mode: Mode,
    prefix_pending: bool,
    banner: Option<(String, Instant)>,
    /// the terminal may have changed under the window (focus gained, resize): the next loop turn checks that it is still raw
    check_tty: bool,
    /// how long the banner stays (4 s; the "Updated to" line 8 s)
    banner_ttl: Duration,
    /// (state, version) of the last `update` event: a change to "installed" is announced once
    update_seen: Option<(String, Option<String>)>,
    /// the banner stays until a key (the restart report: a failure must not scroll away in 4 s)
    sticky: bool,
    restore: Option<Restore>,
    register: String,
    scroll: HashMap<u32, usize>,
    pending: HashMap<u32, ((u16, u16), Instant)>,
    sized: std::collections::HashSet<u32>,
    drag: Option<Drag>,
    quit: bool,
    /// leaving ends every pane (false: a detach, the daemon's panes keep running)
    quit_all: bool,
    /// leaving is a restart: nothing is ended here, the caller does it and starts the program again
    restart: bool,
    can_restart: Option<Arc<dyn Fn() -> Result<(), String> + Send + Sync>>,
    /// the daemon went away, or another UI attached: why
    lost: Option<String>,
    info: HashMap<u32, Info>,
    info_at: Instant,
    title: String,
    input_tx: Sender<(u32, Vec<u8>)>,
    column_visible: Arc<AtomicBool>,
    /// what `layout {action: "info"}` answers: size, focus, pane rectangles (tests and the terminal matrix click by it)
    info_json: Arc<Mutex<serde_json::Value>>,
    out: std::io::Stdout,
}

/// The state of a session's dot (glyph, colour and animation: dots.rs). `cards`: done (ended with status 0 or stopped on purpose) is a check
/// mark; elsewhere every death stays a cross.
fn dot_state(i: &Info, cards: bool) -> dots::State {
    dots::State::of(&i.ui, i.dead, cards && (i.stopped || i.exit_status == Some(0)))
}

fn bar_act_name(a: BarAct) -> String {
    match a {
        BarAct::Focus(id) => format!("focus:{id}"),
        BarAct::Back => "back".into(),
        BarAct::Quit => "quit".into(),
        BarAct::Restart => "restart".into(),
        BarAct::Help => "help".into(),
        BarAct::Update => "update".into(),
        BarAct::Layout => "layout".into(),
    }
}

fn arrange_name(a: Arrange) -> &'static str {
    if a == Arrange::Rail { "rail" } else { "grid" }
}

fn ago(ms: u64) -> String {
    let s = ms / 1000;
    if s < 60 { format!("{s}s") } else if s < 3600 { format!("{}m", s / 60) } else { format!("{}h", s / 3600) }
}

/// The fullscreen button: the right end of a pane header, 8 cells ("[ full ]" / "[ back ]"). None when the header is too short
/// to keep its text next to it.
const BUTTON_W: u16 = 8;
const BUTTON_MIN_HEADER: u16 = 24;

fn button_label(zoom: bool) -> &'static str {
    if zoom { "[ back ]" } else { "[ full ]" }
}

fn button_rect(header: Rect) -> Option<Rect> {
    (header.height > 0 && header.width >= BUTTON_MIN_HEADER).then(|| Rect { x: header.x + header.width - BUTTON_W, width: BUTTON_W, height: 1, ..header })
}

impl App {
    /// Something to hide (more than one pane in the layout) or to restore (zoomed), and a mouse to click it with.
    fn button_rect(&self, header: Rect) -> Option<Rect> {
        if !self.caps.mouse || !(self.layout.panes.len() > 1 || self.lopts.zoom) {
            return None;
        }
        button_rect(header)
    }

    /// Fullscreen a pane (focus it first), or restore the split when it already is the fullscreen one. None: the focused pane.
    fn toggle_zoom(&mut self, pane: Option<u32>) {
        let p = pane.unwrap_or(self.focus);
        if !self.all().contains(&p) {
            return;
        }
        if self.lopts.zoom && self.focus == p {
            self.lopts.zoom = false;
        } else {
            self.focus_pane(p);
            self.lopts.zoom = true;
        }
    }

    fn workers(&self) -> Vec<u32> {
        self.m.panes().iter().map(|p| p.id).filter(|id| *id != self.master).collect()
    }

    fn anim(&self) -> dots::Anim {
        dots::Anim { frame: self.clock.frame, motion: self.caps.motion, color: self.caps.color, depth: self.caps.depth }
    }

    fn dot(&self, i: &Info, cards: bool) -> dots::Dot {
        dots::dot(dot_state(i, cards), self.anim())
    }

    /// A timer tick: true when the screen has to be drawn for the dots (one is animated and its frame changed).
    fn tick_dots(&mut self, elapsed: Duration) -> bool {
        let animated = dots::animated(self.all().iter().filter_map(|id| self.info.get(id)).map(|i| dot_state(i, true)), self.caps.motion);
        self.clock.tick(elapsed, animated)
    }

    fn all(&self) -> Vec<u32> {
        let mut v = vec![self.master];
        v.extend(self.workers());
        v
    }

    fn banner(&mut self, s: impl Into<String>) {
        self.banner = Some((s.into(), Instant::now()));
        self.banner_ttl = Duration::from_secs(4);
        self.sticky = false;
    }

    /// A banner that stays a little longer (news the user should read, not an acknowledgement).
    fn banner_long(&mut self, s: impl Into<String>) {
        self.banner(s);
        self.banner_ttl = Duration::from_secs(8);
    }

    /// The updater's status, as the manager holds it (the daemon's, in attach mode).
    fn update_now(&self) -> Option<Upd> {
        self.m.update_status().map(|v| Upd::from(&v))
    }

    /// The chip at the right end of the status bar, left of the layout chip: `↻ v0.2.0` (installed, restart to apply) or `↑ v0.2.0` (on offer, this
    /// install cannot take it by itself); the glyph alone in a narrow bar. Hidden once dismissed (until the next version).
    fn update_chip(&self) -> Option<(Rect, String)> {
        let u = self.update_now().filter(|u| !u.dismissed)?;
        let glyph = match u.state.as_str() {
            "installed" => '↻',
            "notice" => '↑',
            _ => return None,
        };
        let s = self.layout.status;
        let label = if s.width < 64 { format!(" {glyph} ") } else { format!(" {glyph} v{} ", u.version.as_deref()?) };
        let w = label.chars().count() as u16;
        let layout_chip = self.chip_rect().map_or(0, |c| c.width);
        (s.width >= 40 + w + layout_chip).then(|| (Rect { x: s.x + s.width - layout_chip - w, width: w, ..s }, label))
    }

    fn update_do(&mut self, action: &str) {
        if let Err(e) = self.m.update_action(action) {
            self.banner(format!("update: {e}"));
        }
    }

    /// An `update` event: announce a new install once; the state itself is read from the manager when drawn.
    fn on_update_event(&mut self, v: &serde_json::Value) {
        let state = v["state"].as_str().unwrap_or("").to_string();
        let version = v["version"].as_str().map(String::from);
        let prev = self.update_seen.replace((state.clone(), version.clone()));
        if v["first_run"] == true {
            self.banner(format!("Auto-update is on. {} u to change.", prefix_name(self.prefix)));
        }
        // the first event is the state the window started with (an update an earlier window installed is not news): only a change is
        if state == "installed" && prev.as_ref().map_or(false, |p| *p != (state.clone(), version.clone())) {
            self.banner_long(format!("Updated to v{}. Restart to apply ({} R).", version.unwrap_or_default(), prefix_name(self.prefix)));
        }
    }

    /// The lines of the update overlay.
    fn update_lines(&self) -> Vec<String> {
        let Some(u) = self.update_now() else { return vec!["No updater in this window.".into(), String::new(), "Esc  close".into()] };
        let ver = u.version.as_deref().unwrap_or("?");
        let mut l = vec![format!("master-agent {} (running)", u.running)];
        l.push(match u.state.as_str() {
            "installed" => format!("installed: v{ver}, restart to apply"),
            "notice" => match (&u.cmd, &u.note) {
                (Some(_), _) => format!("v{ver} is out; this install cannot take it by itself"),
                (None, Some(n)) => format!("v{ver} is out ({n})"),
                _ => format!("v{ver} is out"),
            },
            "checking" => "checking for a newer release...".into(),
            "downloading" => format!("downloading v{ver}..."),
            "failed" => format!("the last check failed: {}", u.error.as_deref().unwrap_or("?")),
            "disabled" => format!("off: {}", u.note.as_deref().unwrap_or("")),
            _ => "up to date".into(),
        });
        l.push(format!("auto-update: {}    last check: {}", if u.auto { "on" } else { "off" }, last_check_text(u.last_check)));
        if let Some(c) = &u.cmd {
            l.push(format!("run: {c}"));
        }
        l.push(String::new());
        let mut keys = vec![];
        if u.state == "installed" {
            keys.push("R restart now");
        }
        if u.state != "disabled" || u.auto == false {
            keys.push("c check now");
        }
        keys.push(if u.auto { "a turn auto-update off" } else { "a turn auto-update on" });
        if matches!(u.state.as_str(), "installed" | "notice") && !u.dismissed {
            keys.push("x dismiss");
        }
        if u.cmd.is_some() {
            keys.push("Enter copy the command");
        }
        keys.push("Esc close");
        l.push(keys.iter().map(|k| format!("[{}] {}", k.split_once(' ').unwrap().0, k.split_once(' ').unwrap().1)).collect::<Vec<_>>().join("   "));
        l
    }

    fn on_update_key(&mut self, k: KeyEvent) {
        let u = self.update_now();
        match k.code {
            KeyCode::Esc | KeyCode::Char('q') => self.mode = Mode::Normal,
            KeyCode::Char('R') if u.as_ref().map_or(false, |u| u.state == "installed") => self.open_restart_box(),
            KeyCode::Char('c') => self.update_do("check"),
            KeyCode::Char('a') => {
                let on = u.as_ref().map_or(true, |u| u.auto);
                self.update_do(if on { "auto_off" } else { "auto_on" });
            }
            KeyCode::Char('x') if u.as_ref().map_or(false, |u| matches!(u.state.as_str(), "installed" | "notice")) => {
                self.update_do("dismiss");
                self.mode = Mode::Normal;
            }
            KeyCode::Enter => {
                if let Some(c) = u.and_then(|u| u.cmd) {
                    self.mode = Mode::Normal;
                    let f = self.focus;
                    self.copy_text(&c, f);
                }
            }
            _ => {}
        }
    }

    fn pane_named(&self, name: &str) -> Option<u32> {
        self.info.iter().find(|(_, i)| i.name == name).map(|(id, _)| *id)
    }

    /// The layout by names, for the next start (a restart gives every pane a new id).
    fn ui_state(&self) -> serde_json::Value {
        let name = |id: u32| self.info.get(&id).map(|i| i.name.clone());
        serde_json::json!({
            "focus": name(self.focus),
            "zoom": if self.lopts.zoom { name(self.focus) } else { None },
            "column": self.lopts.column,
            "master_pct": self.lopts.master_pct,
            "rail": if self.lopts.rail != 0 { name(self.lopts.rail) } else { None },
        })
    }

    /// Put back what the old window had, as each named pane appears; the user's first key or click ends it, and so do 30 s.
    fn apply_restore(&mut self) {
        let Some(mut r) = self.restore.take() else { return };
        if r.since.elapsed() > Duration::from_secs(30) {
            return;
        }
        if let Some(id) = r.rail.as_deref().and_then(|n| self.pane_named(n)) {
            self.lopts.rail = id;
            r.rail = None;
        }
        if let Some(id) = r.focus.as_deref().and_then(|n| self.pane_named(n)) {
            self.focus_pane(id);
            r.focus = None;
        }
        if let Some(id) = r.zoom.as_deref().and_then(|n| self.pane_named(n)) {
            self.focus_pane(id);
            self.lopts.zoom = true;
            r.zoom = None;
        }
        if r.focus.is_some() || r.zoom.is_some() || r.rail.is_some() {
            self.restore = Some(r);
        }
    }

    fn set_drain(&self, on: bool) {
        self.m.draining.store(on, Ordering::SeqCst);
        if let Some(r) = self.m.remote() {
            r.drain(on);
        }
    }

    /// The restart box lists busy panes and unsent drafts: it is drawn from the state as of now, not from the last refresh (up to a second old).
    fn open_restart_box(&mut self) {
        self.info_at = Instant::now() - Duration::from_secs(10);
        self.mode = Mode::Restart;
    }

    fn busy_names(&self) -> Vec<String> {
        self.all().iter().filter_map(|id| self.info.get(id)).filter(|i| i.ui == "busy").map(|i| i.name.clone()).collect()
    }

    fn draft_names(&self) -> Vec<String> {
        self.all().iter().filter_map(|id| self.info.get(id)).filter(|i| i.draft && !i.dead).map(|i| i.name.clone()).collect()
    }

    /// While the restart waits: go when nothing is busy, give up after the cap (MASTER_AGENT_RESTART_WAIT_S, default 600 s).
    fn tick_restart_wait(&mut self) {
        let Mode::RestartWait(since) = self.mode else { return };
        let cap = std::env::var("MASTER_AGENT_RESTART_WAIT_S").ok().and_then(|v| v.parse::<f64>().ok()).unwrap_or(600.0);
        if self.busy_names().is_empty() {
            self.mode = Mode::Normal;
            self.begin_restart();
            if !self.restart {
                self.set_drain(false);
            }
        } else if since.elapsed().as_secs_f64() >= cap {
            self.mode = Mode::Normal;
            self.set_drain(false);
            self.banner("gave up waiting for the busy panes: R asks again");
        }
    }

    fn refresh_info(&mut self) {
        if self.info_at.elapsed() < Duration::from_millis(150) && !self.info.is_empty() {
            return;
        }
        self.info_at = Instant::now();
        self.info.clear();
        for p in self.m.panes() {
            let s = p.state();
            // the master pane asks for the claude command first: until a claude shows in it, it is not "starting"
            let plain = self.ask_master && p.id == self.master && s["ui"] == "starting";
            self.info.insert(
                p.id,
                Info {
                    name: if p.id == self.master { "master".into() } else { p.name.clone() },
                    dead: s["proc"] != "alive",
                    ui: if plain { "no claude".to_string() } else { s["ui"].as_str().unwrap_or("").to_string() },
                    since_ms: s["since_ms"].as_u64().unwrap_or(0),
                    exit_status: s["exit_status"].as_i64(),
                    stopped: s["stopped"].as_bool().unwrap_or(false),
                    draft: s["draft"] == serde_json::json!(true),
                    quiet_ms: s["signals"]["quiet_ms"].as_u64().unwrap_or(0),
                    ended_ms: s["ended_ms"].as_u64(),
                    dialog_title: s["dialog_title"].as_str().unwrap_or("").to_string(),
                },
            );
        }
    }

    fn send_keys(&mut self, id: u32, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.scroll.remove(&id);
            let _ = self.input_tx.send((id, bytes));
        }
    }

    fn focus_pane(&mut self, id: u32) {
        if self.all().contains(&id) {
            self.focus = id;
            if id != self.master {
                self.lopts.rail = id;
            }
        }
    }

    fn layout_body_h(&self) -> u16 {
        self.layout.status.y.max(1)
    }

    // ---- layout ----------------------------------------------------------------------------------------------

    fn relayout(&mut self, area: Rect) {
        if !self.all().contains(&self.focus) {
            self.focus = self.master;
        }
        if !self.lopts.column && self.focus != self.master && !self.lopts.zoom {
            self.focus = self.master;
        }
        let ws = self.workers();
        self.layout = layout::compute(area, self.master, &ws, self.focus, &self.lopts);
        let rect = |r: Rect| serde_json::json!({"x": r.x, "y": r.y, "w": r.width, "h": r.height});
        *self.info_json.lock().unwrap() = serde_json::json!({
            "cols": area.width, "rows": area.height, "focus": self.focus, "zoom": self.lopts.zoom, "column": self.lopts.column,
            "tabbed": self.layout.tabbed, "scroll": self.scroll.iter().map(|(k, v)| (k.to_string(), serde_json::json!(*v))).collect::<serde_json::Map<_, _>>(), "mode": match self.mode { Mode::Normal => "normal", Mode::Copy(..) => "copy", Mode::Transcript(..) => "transcript", Mode::Help => "help", Mode::Quit => "quit", Mode::Restart => "restart", Mode::Update => "update", Mode::RestartWait(_) => "restart_wait" },
            "panes": self.layout.panes.iter().map(|p| serde_json::json!({"pane": p.id, "header": rect(p.header), "content": rect(p.content), "button": self.button_rect(p.header).map_or(serde_json::Value::Null, rect)})).collect::<Vec<_>>(),
            "arrange": arrange_name(self.lopts.arrange), "grid": [self.layout.grid.0, self.layout.grid.1], "more": self.layout.more,
            "cards": self.layout.cards.iter().map(|c| serde_json::json!({"pane": c.id, "rect": rect(c.rect), "selected": c.selected})).collect::<Vec<_>>(),
            "rules": self.layout.rules.iter().map(|r| rect(*r)).collect::<Vec<_>>(),
            "hrules": self.layout.hrules.iter().map(|r| rect(*r)).collect::<Vec<_>>(),
            "chip": self.chip_rect().map(rect),
            "update_chip": self.update_chip().map(|(r, label)| serde_json::json!({"rect": rect(r), "label": label})),
            "bar": self.bar_hits().into_iter().map(|(r, act)| serde_json::json!({"act": bar_act_name(act), "rect": rect(r)})).collect::<Vec<_>>(),
        });
        let now = Instant::now();
        for pr in self.layout.panes.clone() {
            let Ok(p) = self.m.pane(pr.id) else { continue };
            let want = (pr.content.height.max(1), pr.content.width.max(1));
            if p.st.lock().unwrap().screen.size() == want {
                self.pending.remove(&pr.id);
                self.sized.insert(pr.id);
                continue;
            }
            match self.pending.get(&pr.id) {
                Some((w, since)) if *w == want && now.duration_since(*since) >= Duration::from_millis(50) => {
                    p.resize(want.0, want.1);
                    self.pending.remove(&pr.id);
                }
                Some((w, _)) if *w == want => {}
                _ if !self.sized.contains(&pr.id) => {
                    p.resize(want.0, want.1);
                    self.sized.insert(pr.id);
                }
                _ => {
                    self.pending.insert(pr.id, (want, now));
                }
            }
        }
    }

    // ---- drawing ---------------------------------------------------------------------------------------------

    fn render(&self, f: &mut Frame) {
        let area = f.area();
        let buf = f.buffer_mut();
        render::fill(buf, area, Style::default());
        let tabs: Vec<u32> = if self.layout.tabbed { self.all() } else { vec![] };
        for pr in &self.layout.panes {
            let focused = pr.id == self.focus;
            self.header(buf, pr.header, pr.id, focused, &tabs);
            match &self.mode {
                Mode::Copy(c, id) if *id == pr.id => render::copy_view(buf, pr.content, c),
                _ => {
                    if let Ok(p) = self.m.pane(pr.id) {
                        let mut st = p.st.lock().unwrap();
                        let off = self.scroll.get(&pr.id).copied().unwrap_or(0);
                        let sel = match &self.drag {
                            Some(Drag::Select { pane, from, to }) if *pane == pr.id => Some((*from, *to)),
                            _ => None,
                        };
                        render::pane_cells(buf, pr.content, &mut *st.screen, off, &self.caps, sel);
                    }
                }
            }
        }
        // the master divider and the rules between grid panes: one dim line, joined where they meet
        for (x, y, g) in layout::rule_glyphs(&self.layout) {
            render::put(buf, x, y, x + 1, g.encode_utf8(&mut [0; 4]), Style::default().add_modifier(Modifier::DIM));
        }
        for c in &self.layout.cards {
            self.card(buf, c.rect, c.id, c.selected);
        }
        if self.layout.more > 0 {
            let m = self.layout.more_row;
            render::put(buf, m.x, m.y, m.x + m.width, &format!(" +{} more: Tab", self.layout.more), Style::default().add_modifier(Modifier::DIM));
        }
        let body = Rect { height: self.layout.status.y.saturating_sub(area.y), ..area };
        match &self.mode {
            Mode::Transcript(o) => {
                render::overlay_view(buf, body, o);
            }
            Mode::Help => {
                render::popup(buf, body, "master-agent keys", HELP);
            }
            Mode::Update => {
                let l = self.update_lines();
                render::popup(buf, body, "update", &l.iter().map(String::as_str).collect::<Vec<_>>());
            }
            Mode::Quit => {
                let n = self.workers().len();
                let mut l = vec![format!("Ends the master and {n} worker(s) now.")];
                l.extend(self.busy_line());
                l.extend(["Worker sessions stay on disk: worker_start resume continues them.".into(), String::new(), "y  quit      any other key  stay".into()]);
                render::popup(buf, body, "quit?", &l.iter().map(String::as_str).collect::<Vec<_>>());
            }
            Mode::Restart => {
                let n = self.workers().len();
                let mut l = vec!["Ends every pane, then starts master-agent again here.".to_string(), format!("The master resumes its session; {n} worker(s) resume.")];
                let busy = self.busy_names();
                if !busy.is_empty() {
                    l.push(format!("Busy: {} (their turn is cut, then continued once with a fixed message).", busy.join(", ")));
                }
                let drafts = self.draft_names();
                if !drafts.is_empty() {
                    l.push(format!("Unsent text in: {}. It is NOT kept: send or clear it first.", drafts.join(", ")));
                }
                l.push(String::new());
                l.push(if busy.is_empty() { "y  restart   any other key  stay".into() } else { "y  restart   w  wait for the busy ones   any other key  stay".into() });
                render::popup(buf, body, "restart?", &l.iter().map(String::as_str).collect::<Vec<_>>());
            }
            Mode::RestartWait(_) => {
                let l = vec![format!("Waiting for {} to finish; nothing new is sent meanwhile.", self.busy_names().join(", ")), "The restart happens by itself at the first idle moment.".to_string(), String::new(), "Esc  cancel".into()];
                render::popup(buf, body, "restart waits", &l.iter().map(String::as_str).collect::<Vec<_>>());
            }
            _ => {}
        }
        self.status(buf);
        // the real cursor of the focused pane (the terminal's IME preedit appears there)
        if matches!(self.mode, Mode::Normal) && self.scroll.get(&self.focus).copied().unwrap_or(0) == 0 {
            if let (Some(pr), Ok(p)) = (self.layout.panes.iter().find(|p| p.id == self.focus), self.m.pane(self.focus)) {
                let st = p.st.lock().unwrap();
                if !st.screen.cursor_hidden() && st.proc == ma_proto::Proc::Alive {
                    let (r, c) = st.screen.cursor();
                    if r < pr.content.height && c < pr.content.width {
                        f.set_cursor_position((pr.content.x + c, pr.content.y + r));
                    }
                }
            }
        }
        if let Mode::Copy(c, id) = &self.mode {
            if let Some(pr) = self.layout.panes.iter().find(|p| p.id == *id) {
                let row = c.cur.0.saturating_sub(c.top) as u16;
                let col: usize = c.lines[c.cur.0].chars().take(c.cur.1).map(|ch| unicode_width::UnicodeWidthChar::width(ch).unwrap_or(0)).sum();
                if row < pr.content.height && (col as u16) < pr.content.width {
                    f.set_cursor_position((pr.content.x + col as u16, pr.content.y + row));
                }
            }
        }
    }

    /// "Busy: ana, bob (their turn is cut)." when a pane is in the middle of a turn
    fn busy_line(&self) -> Option<String> {
        let busy: Vec<String> = self.all().iter().filter_map(|id| self.info.get(id)).filter(|i| i.ui == "busy").map(|i| i.name.clone()).collect();
        (!busy.is_empty()).then(|| format!("Busy: {} (their turn is cut).", busy.join(", ")))
    }

    fn header(&self, buf: &mut ratatui::buffer::Buffer, r: Rect, id: u32, focused: bool, tabs: &[u32]) {
        if r.height == 0 {
            return;
        }
        let base = if focused { Style::default().add_modifier(Modifier::REVERSED) } else { Style::default().add_modifier(Modifier::DIM) };
        render::fill(buf, r, base);
        if !tabs.is_empty() {
            let (spans, left, right) = self.tab_spans(r.width);
            for (t, x0, x1) in spans {
                let i = self.info.get(&t).cloned().unwrap_or_default();
                let st = if t == self.focus { Style::default().add_modifier(Modifier::REVERSED | Modifier::BOLD) } else { Style::default().add_modifier(Modifier::DIM) };
                let mut x = render::put(buf, r.x + x0, r.y, r.x + x1, " ", st);
                x = dots::put(buf, x, r.y, r.x + x1, st, &self.dot(&i, false));
                render::put(buf, x, r.y, r.x + x1, &format!(" {} ", i.name), st);
            }
            if left {
                render::put(buf, r.x, r.y, r.x + 1, "‹", base);
            }
            if right {
                render::put(buf, r.x + r.width - 1, r.y, r.x + r.width, "›", base);
            }
            return;
        }
        let i = self.info.get(&id).cloned().unwrap_or_default();
        let mut t = format!(" {}  {}", i.name, if i.dead { format!("ended (status {})", i.exit_status.unwrap_or(-1)) } else { format!("{} {}", i.ui, ago(i.since_ms)) });
        if let Some(off) = self.scroll.get(&id).filter(|o| **o > 0) {
            t.push_str(&format!("  [scroll +{off}]"));
        }
        if let Mode::Copy(_, cid) = &self.mode {
            if *cid == id {
                t.push_str("  [copy mode]");
            }
        }
        let btn = self.button_rect(r);
        let end = btn.map_or(r.x + r.width, |b| b.x.saturating_sub(1));
        let x = render::put(buf, r.x, r.y, end, " ", base);
        let x = dots::put(buf, x, r.y, end, base, &self.dot(&i, false));
        render::put(buf, x, r.y, end, &t, base);
        if let Some(b) = btn {
            render::put(buf, b.x, b.y, b.x + b.width, button_label(self.lopts.zoom), base.add_modifier(Modifier::BOLD));
        }
    }

    /// The right text of the status bar, in pieces: the ones that have an action are clickable (the same action as their key after the prefix).
    fn bar_right(&self) -> Vec<(String, Option<BarAct>)> {
        let plain = |s: &str| (s.to_string(), None);
        if self.prefix_pending {
            return vec![plain(" PREFIX: Tab pane · 1-9 · z fullscreen · [ copy · t log · c col · q quit · R restart · ? help ")];
        }
        if let Mode::Copy(c, _) = &self.mode {
            return vec![match &c.typing {
                Some((fwd, t)) => (format!(" {}{} ", if *fwd { "/" } else { "?" }, t), None),
                None => plain(" COPY  j/k move · v/V select · y copy · / search · q quit "),
            }];
        }
        let prefix = (format!(" prefix: {}  ", prefix_name(self.prefix)), None);
        let help = ("? help".to_string(), Some(BarAct::Help));
        if self.lopts.zoom {
            vec![prefix, ("z back".to_string(), Some(BarAct::Back)), plain("  "), help, plain(" ")]
        } else if self.layout.status.width >= 64 {
            vec![prefix, ("q quit".to_string(), Some(BarAct::Quit)), plain("  "), ("R restart".to_string(), Some(BarAct::Restart)), plain("  "), help, plain(" ")]
        } else {
            vec![prefix, help, plain(" ")] // a narrow bar keeps its room for the panes
        }
    }

    /// Where the status bar is cut: (x of the right text, end of the right text). The sessions are drawn left of the first, the chips sit right of the second.
    fn bar_cuts(&self, right_w: u16) -> (u16, u16) {
        let r = self.layout.status;
        let end = (r.x + r.width).saturating_sub(self.chip_rect().map_or(0, |c| c.width) + self.update_chip().map_or(0, |(c, _)| c.width));
        (r.x + end.saturating_sub(r.x).saturating_sub(right_w), end)
    }

    /// The sessions of the bar, left of the text (not while a banner has its place).
    fn bar_tabs<'a>(&self, infos: &'a [Info]) -> Vec<dots::Tab<'a>> {
        self.all()
            .iter()
            .zip(infos)
            .map(|(id, i)| {
                let extra = if i.dead { "(dead)".to_string() } else if matches!(i.ui.as_str(), "trust" | "dialog" | "permission" | "held") { format!("({})", i.ui) } else { String::new() };
                dots::Tab { name: &i.name, extra, state: dot_state(i, false), focused: *id == self.focus }
            })
            .collect()
    }

    fn bar_infos(&self) -> Vec<Info> {
        self.all().iter().map(|id| self.info.get(id).cloned().unwrap_or_default()).collect()
    }

    /// Everything in the status bar that a click does something with, as drawn: each session's tab (when no banner covers them), the right text's
    /// items, the update chip and the layout chip.
    fn bar_hits(&self) -> Vec<(Rect, BarAct)> {
        let r = self.layout.status;
        if r.width == 0 || r.height == 0 {
            return vec![];
        }
        let cell = |x0: u16, x1: u16, act| (x1 > x0).then_some((Rect { x: x0, width: x1 - x0, height: 1, ..r }, act));
        let right = self.bar_right();
        let rw: u16 = right.iter().map(|(s, _)| s.chars().count() as u16).sum();
        let (left_max, end) = self.bar_cuts(rw);
        let mut hits = vec![];
        if self.banner.is_none() {
            let infos = self.bar_infos();
            let tabs = self.bar_tabs(&infos);
            let ids = self.all();
            hits.extend(dots::tab_spans(r.x, left_max, &tabs).into_iter().zip(ids).filter_map(|((x0, x1), id)| cell(x0, x1, BarAct::Focus(id))));
        }
        let mut x = left_max;
        for (s, act) in &right {
            let x1 = (x + s.chars().count() as u16).min(end);
            if let Some(act) = act {
                hits.extend(cell(x.min(end), x1, *act));
            }
            x = x1;
        }
        hits.extend(self.update_chip().map(|(c, _)| (c, BarAct::Update)));
        hits.extend(self.chip_rect().map(|c| (c, BarAct::Layout)));
        hits
    }

    /// A click on a bar item.
    fn bar_click(&mut self, act: BarAct) {
        match act {
            BarAct::Focus(id) => self.focus_pane(id),
            BarAct::Back => self.toggle_zoom(None),
            BarAct::Quit => self.mode = Mode::Quit,
            BarAct::Restart => self.mode = Mode::Restart,
            BarAct::Help => self.mode = Mode::Help,
            BarAct::Update => self.mode = Mode::Update,
            BarAct::Layout => self.toggle_arrange(),
        }
    }

    fn status(&self, buf: &mut ratatui::buffer::Buffer) {
        let r = self.layout.status;
        if r.width == 0 {
            return;
        }
        let bar = Style::default().add_modifier(Modifier::REVERSED);
        render::fill(buf, r, bar);
        let right = self.bar_right();
        let (left_max, end) = self.bar_cuts(right.iter().map(|(s, _)| s.chars().count() as u16).sum());
        if let Some((b, _)) = &self.banner {
            render::put(buf, r.x, r.y, left_max, &format!(" {b}"), bar.add_modifier(Modifier::BOLD));
        } else {
            let infos = self.bar_infos();
            dots::tabs(buf, r.x, r.y, left_max, bar, &self.bar_tabs(&infos), self.anim());
        }
        let mut x = left_max;
        for (s, _) in &right {
            x = render::put(buf, x, r.y, end, s, bar);
        }
        if let Some((c, label)) = self.update_chip() {
            render::put(buf, c.x, c.y, c.x + c.width, &label, bar.add_modifier(Modifier::BOLD));
        }
        if let Some(c) = self.chip_rect() {
            render::put(buf, c.x, c.y, c.x + c.width, &format!("[ {} ]", arrange_name(self.lopts.arrange)), bar.add_modifier(Modifier::BOLD));
        }
    }

    /// A worker without a live pane: icon, name, state; second row = what it says or asks.
    /// `selected`: the card of the worker in the large pane (rail): the whole card in reverse video, marker and text kept.
    fn card(&self, buf: &mut ratatui::buffer::Buffer, r: Rect, id: u32, selected: bool) {
        if r.height == 0 || r.width < 4 {
            return;
        }
        let i = self.info.get(&id).cloned().unwrap_or_default();
        let rv = if selected { Modifier::REVERSED } else { Modifier::empty() };
        let base = Style::default().add_modifier(rv);
        if selected {
            render::fill(buf, r, base);
        }
        let (end, dim) = (r.x + r.width, base.add_modifier(Modifier::DIM));
        let name = if id == self.focus || selected { base.add_modifier(Modifier::BOLD) } else { base };
        let state = if i.dead { "ended".to_string() } else { format!("{} {}", i.ui, ago(i.since_ms)) };
        let mut x = render::put(buf, r.x, r.y, end, " ", base);
        x = dots::put(buf, x, r.y, end, base, &self.dot(&i, true));
        x = render::put(buf, x, r.y, end, &format!(" {}", i.name), name);
        render::put(buf, x, r.y, end, &format!("  {state}"), dim);
        if r.height >= 2 {
            let detail = match i.ui.as_str() {
                _ if i.dead => format!("ended (status {})", i.exit_status.unwrap_or(-1)),
                "trust" => "asks you: trust folder".to_string(),
                "permission" => "asks you: permission".to_string(),
                "dialog" | "held" => "asks you: dialog".to_string(),
                _ => match self.m.pane(id) {
                    Ok(p) => {
                        let st = p.st.lock().unwrap();
                        cards::last_line(&st.screen.rows(), &st.title)
                    }
                    Err(_) => String::new(),
                },
            };
            render::put(buf, r.x + 3, r.y + 1, end, &detail, dim);
        }
    }

    /// The grid / rail chip at the right end of the status bar: shown while the split view is.
    fn chip_rect(&self) -> Option<Rect> {
        let s = self.layout.status;
        self.layout.divider.filter(|_| s.width >= 60).map(|_| Rect { x: s.x + s.width - 8, width: 8, ..s })
    }

    /// The tab bar of a narrow window: (pane, x0, x1) of the tabs shown, windowed around the focus, and whether tabs are cut left / right.
    fn tab_spans(&self, width: u16) -> (Vec<(u32, u16, u16)>, bool, bool) {
        let tabs = self.all();
        // every dot frame is one cell wide: "○" stands for any
        let w: Vec<u16> = tabs.iter().map(|t| format!(" ○ {} ", self.info.get(t).map_or("", |i| i.name.as_str())).chars().count() as u16).collect();
        let fi = tabs.iter().position(|t| *t == self.focus).unwrap_or(0);
        let mut s = 0;
        if w.iter().sum::<u16>() > width {
            while s < fi && 2 + w[s..=fi].iter().sum::<u16>() > width {
                s += 1;
            }
        }
        let (mut x, mut right, mut out) = (if s > 0 { 1 } else { 0 }, false, vec![]);
        for i in s..tabs.len() {
            if i > fi && x + w[i] > width - (i + 1 < tabs.len()) as u16 {
                right = true;
                break;
            }
            out.push((tabs[i], x, (x + w[i]).min(width)));
            x += w[i];
        }
        (out, s > 0, right)
    }

    /// The user's key or click: switch grid <-> rail and keep the choice. (ctl / MCP switches do not write.)
    fn toggle_arrange(&mut self) {
        self.lopts.arrange = if self.lopts.arrange == Arrange::Grid { Arrange::Rail } else { Arrange::Grid };
        if let Some(f) = &self.arrange_file {
            let _ = prefs::save(f, self.lopts.arrange);
        }
        if self.layout.tabbed {
            self.banner(format!("layout: {} (applies at 100+ columns)", arrange_name(self.lopts.arrange)));
        }
    }

    // ---- input -----------------------------------------------------------------------------------------------

    fn pane_at(&self, col: u16, row: u16) -> Option<(u32, Rect, bool)> {
        self.layout.panes.iter().find_map(|p| {
            let inside = |r: Rect| col >= r.x && col < r.x + r.width && row >= r.y && row < r.y + r.height;
            if inside(p.content) { Some((p.id, p.content, false)) } else if inside(p.header) { Some((p.id, p.header, true)) } else { None }
        })
    }

    fn on_event(&mut self, ev: Event) {
        match ev {
            Event::Key(k) if k.kind != KeyEventKind::Release => {
                if self.sticky {
                    self.banner = None;
                    self.sticky = false;
                }
                self.restore = None;
                self.on_key(k)
            }
            Event::Paste(s) => self.on_paste(s),
            Event::Mouse(m) => {
                self.restore = None;
                self.on_mouse(m)
            }
            Event::FocusGained | Event::Resize(..) => self.check_tty = true,
            _ => {}
        }
    }

    fn on_paste(&mut self, s: String) {
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        let Ok(p) = self.m.pane(self.focus) else { return };
        let bracketed = p.st.lock().unwrap().screen.modes().bracketed_paste;
        // bracketed when the child asked for it; else the markers are dropped (and the text typed as is)
        let clean = s.replace("\x1b[200~", "").replace("\x1b[201~", "");
        let mut bytes = Vec::with_capacity(clean.len() + 12);
        if bracketed {
            bytes.extend_from_slice(b"\x1b[200~");
        }
        bytes.extend_from_slice(clean.as_bytes());
        if bracketed {
            bytes.extend_from_slice(b"\x1b[201~");
        }
        for chunk in bytes.chunks(4096) {
            self.send_keys(self.focus, chunk.to_vec());
        }
    }

    fn on_key(&mut self, k: KeyEvent) {
        let (width, body_h) = (self.layout_width(), self.layout_body_h());
        match &mut self.mode {
            Mode::Copy(c, id) => {
                let id = *id;
                match c.key(&k) {
                    copymode::Out::Exit => self.mode = Mode::Normal,
                    copymode::Out::Yank(t) => {
                        self.mode = Mode::Normal;
                        self.copy_text(&t, id);
                    }
                    copymode::Out::None => {}
                }
                return;
            }
            Mode::Transcript(o) => {
                let (total, h) = (o.lines(width).len(), body_h.saturating_sub(1) as usize);
                if o.key(&k, total, h) {
                    self.mode = Mode::Normal;
                }
                return;
            }
            Mode::Help => {
                self.mode = Mode::Normal;
                return;
            }
            Mode::Update => {
                self.on_update_key(k);
                return;
            }
            Mode::Quit => {
                if matches!(k.code, KeyCode::Char('y') | KeyCode::Char('Y')) {
                    self.quit = true;
                }
                self.mode = Mode::Normal;
                return;
            }
            Mode::Restart => {
                self.mode = Mode::Normal;
                match k.code {
                    KeyCode::Char('y') | KeyCode::Char('Y') => self.begin_restart(),
                    KeyCode::Char('w') | KeyCode::Char('W') if !self.busy_names().is_empty() => match self.can_restart.as_ref().map_or(Ok(()), |f| f()) {
                        Ok(()) => {
                            self.set_drain(true);
                            self.mode = Mode::RestartWait(Instant::now());
                        }
                        Err(e) => self.banner(format!("restart aborted: {e}")),
                    },
                    _ => {}
                }
                return;
            }
            Mode::RestartWait(_) => {
                if k.code == KeyCode::Esc {
                    self.mode = Mode::Normal;
                    self.set_drain(false);
                    self.banner("restart cancelled");
                }
                return;
            }
            Mode::Normal => {}
        }
        if self.prefix_pending {
            self.prefix_pending = false;
            self.prefix_cmd(k);
            return;
        }
        if keys::is_prefix(&k, self.prefix) {
            self.prefix_pending = true;
            return;
        }
        let Ok(p) = self.m.pane(self.focus) else { return };
        let (modes, alive) = {
            let st = p.st.lock().unwrap();
            (st.screen.modes(), st.proc == ma_proto::Proc::Alive)
        };
        if alive {
            self.send_keys(self.focus, keys::encode_key(&k, &modes));
        }
    }

    fn layout_width(&self) -> usize {
        self.layout.status.width as usize
    }

    fn prefix_cmd(&mut self, k: KeyEvent) {
        let all = self.all();
        let idx = all.iter().position(|i| *i == self.focus).unwrap_or(0);
        match k.code {
            KeyCode::Tab | KeyCode::Char('o') | KeyCode::Char('n') => self.focus_pane(all[(idx + 1) % all.len()]),
            KeyCode::BackTab | KeyCode::Char('p') if k.code == KeyCode::BackTab => self.focus_pane(all[(idx + all.len() - 1) % all.len()]),
            KeyCode::Char(c @ '1'..='9') => {
                if let Some(id) = all.get(c as usize - '1' as usize) {
                    self.focus_pane(*id);
                }
            }
            KeyCode::Char('z') => self.toggle_zoom(None),
            KeyCode::Char('l') => self.toggle_arrange(),
            KeyCode::Char('c') => {
                self.lopts.column = !self.lopts.column;
                self.column_visible.store(self.lopts.column, Ordering::SeqCst);
                if !self.lopts.column {
                    self.focus = self.master;
                }
            }
            KeyCode::Char('[') => self.enter_copy(),
            KeyCode::Char('t') => self.enter_transcript(),
            KeyCode::Char(']') => {
                let f = self.focus;
                self.send_keys(f, vec![self.prefix]);
            }
            KeyCode::Char('p') => {
                let t = self.register.clone();
                if t.is_empty() {
                    self.banner("the register is empty (copy something first)");
                } else {
                    self.on_paste(t);
                }
            }
            KeyCode::Char('d') => {
                if self.m.remote().is_some() {
                    self.quit_all = false;
                    self.quit = true;
                } else {
                    self.banner("detach needs the daemon: start with master-agent attach");
                }
            }
            KeyCode::Char('q') => self.mode = Mode::Quit,
            KeyCode::Char('R') => self.open_restart_box(),
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char('u') => self.mode = Mode::Update,
            KeyCode::Char('r') => {
                let dead = self.info.get(&self.focus).map_or(false, |i| i.dead);
                if dead && self.focus == self.master {
                    let argv = self.m.pane(self.master).map(|p| p.st.lock().unwrap().spec.argv.clone()).unwrap_or_default();
                    if self.m.respawn(self.master, argv, None, None).is_err() {
                        self.banner("could not restart the master");
                    }
                } else {
                    self.banner("r restarts the master pane when it has ended");
                }
            }
            KeyCode::Esc => {}
            _ => self.banner(format!("unknown prefix key (? for help)")),
        }
    }

    /// Leave for a restart, unless the program could not start again (then nothing is touched and the user is told why).
    fn begin_restart(&mut self) {
        match self.can_restart.as_ref().map_or(Ok(()), |f| f()) {
            Ok(()) => {
                self.restart = true;
                self.quit = true;
            }
            Err(e) => self.banner(format!("restart aborted: {e}")),
        }
    }

    fn enter_copy(&mut self) {
        let Ok(p) = self.m.pane(self.focus) else { return };
        let lines = p.screen_text(200_000, true);
        let h = self.layout.panes.iter().find(|x| x.id == self.focus).map_or(20, |x| x.content.height as usize);
        self.mode = Mode::Copy(Copy::new(lines, h), self.focus);
    }

    fn enter_transcript(&mut self) {
        let Ok(p) = self.m.pane(self.focus) else { return };
        let path = p.st.lock().unwrap().s1.transcript.clone().filter(|t| !t.is_empty());
        let Some(path) = path else {
            self.banner("no transcript yet: no session hook seen for this pane");
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(t) => {
                let name = self.info.get(&self.focus).map(|i| i.name.clone()).unwrap_or_default();
                self.mode = Mode::Transcript(Overlay { title: format!("transcript: {name}"), entries: overlay::parse(&t), scroll: None });
            }
            Err(e) => self.banner(format!("cannot read the transcript: {e}")),
        }
    }

    fn copy_text(&mut self, text: &str, _pane: u32) {
        if text.is_empty() {
            return;
        }
        self.register = text.to_string();
        let how = clipboard::copy(text, &self.caps, &mut self.out);
        let hint = if how == "register" { " (no clipboard path here: prefix p pastes it)" } else { "" };
        self.banner(format!("copied {} chars via {how}{hint}", text.chars().count()));
    }

    fn on_mouse(&mut self, m: MouseEvent) {
        if !matches!(self.mode, Mode::Normal) {
            return;
        }
        if let Some(Drag::Swallow) = self.drag {
            match m.kind {
                MouseEventKind::Up(MouseButton::Left) => {
                    self.drag = None;
                    return;
                }
                MouseEventKind::Down(MouseButton::Left) => self.drag = None, // the release got lost: a new gesture
                _ => return,
            }
        }
        // divider drag
        if let Some(Drag::Divider) = self.drag {
            match m.kind {
                MouseEventKind::Drag(MouseButton::Left) => {
                    let w = self.layout.status.width.max(1) as u32;
                    self.lopts.master_pct = (m.column as u32 * 100 / w).clamp(20, 80) as u16;
                }
                _ => self.drag = None,
            }
            return;
        }
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            let at = |r: Rect| m.column >= r.x && m.column < r.x + r.width && m.row >= r.y && m.row < r.y + r.height;
            // the status bar: an item acts, the rest of the bar does nothing, and none of it reaches a pane
            if at(self.layout.status) {
                if let Some((_, act)) = self.bar_hits().into_iter().find(|(r, _)| at(*r)) {
                    self.bar_click(act);
                }
                return;
            }
            // a card: that worker takes a pane (C) or the large pane (B)
            if let Some(id) = self.layout.cards.iter().find(|c| at(c.rect)).map(|c| c.id) {
                self.focus_pane(id);
                return;
            }
            // narrow window: a click on a tab focuses it
            if self.layout.tabbed && at(self.layout.panes[0].header) {
                let x = m.column - self.layout.panes[0].header.x;
                if let Some(id) = self.tab_spans(self.layout.panes[0].header.width).0.iter().find(|(_, x0, x1)| x >= *x0 && x < *x1).map(|t| t.0) {
                    self.focus_pane(id);
                }
                return;
            }
        }
        let hit = self.pane_at(m.column, m.row);
        if let MouseEventKind::Down(MouseButton::Left) = m.kind {
            if self.layout.divider.map_or(false, |d| d.x == m.column && m.row >= d.y && m.row < d.y + d.height) {
                self.drag = Some(Drag::Divider);
                return;
            }
            if let Some((id, _, true)) = hit {
                let on_button = self.layout.panes.iter().find(|p| p.id == id).and_then(|p| self.button_rect(p.header)).map_or(false, |b| m.column >= b.x && m.column < b.x + b.width);
                if on_button {
                    self.toggle_zoom(Some(id));
                    self.drag = Some(Drag::Swallow);
                    return;
                }
            }
            if let Some((id, _, _)) = hit {
                if id != self.focus {
                    self.focus_pane(id);
                }
            }
        }
        // an ongoing selection drag
        if let Some(Drag::Select { pane, from, .. }) = &self.drag {
            let (pane, from) = (*pane, *from);
            if let Some(pr) = self.layout.panes.iter().find(|p| p.id == pane) {
                let c = pr.content;
                let to = (m.column.clamp(c.x, c.x + c.width - 1) - c.x, m.row.clamp(c.y, c.y + c.height - 1) - c.y);
                match m.kind {
                    MouseEventKind::Drag(MouseButton::Left) => self.drag = Some(Drag::Select { pane, from, to }),
                    MouseEventKind::Up(MouseButton::Left) => {
                        self.drag = None;
                        let text = self.selection_text(pane, from, to);
                        self.copy_text(&text, pane);
                    }
                    _ => {}
                }
            } else {
                self.drag = None;
            }
            return;
        }
        let Some((id, rect, header)) = hit else { return };
        if header {
            return;
        }
        if id != self.focus {
            // the wheel scrolls the pane under the pointer without moving the focus (its own scrollback; the
            // focused pane is the one whose program gets mouse reports)
            if let Ok(p) = self.m.pane(id) {
                let sb_len = p.st.lock().unwrap().screen.scrollback_len();
                match m.kind {
                    MouseEventKind::ScrollUp => {
                        let o = self.scroll.entry(id).or_insert(0);
                        *o = (*o + 3).min(sb_len);
                    }
                    MouseEventKind::ScrollDown => {
                        let o = self.scroll.entry(id).or_insert(0);
                        *o = o.saturating_sub(3);
                    }
                    _ => {}
                }
            }
            return;
        }
        let Ok(p) = self.m.pane(id) else { return };
        let (modes, sb_len) = {
            let st = p.st.lock().unwrap();
            (st.screen.modes(), st.screen.scrollback_len())
        };
        let (lc, lr) = (m.column - rect.x, m.row - rect.y);
        if modes.mouse != MouseMode::None && !m.modifiers.contains(KeyModifiers::SHIFT) {
            if let Some(b) = keys::encode_mouse(&m, lc, lr, &modes) {
                self.send_keys(id, b);
            }
            return;
        }
        match m.kind {
            MouseEventKind::ScrollUp => {
                let o = self.scroll.entry(id).or_insert(0);
                *o = (*o + 3).min(sb_len);
            }
            MouseEventKind::ScrollDown => {
                let o = self.scroll.entry(id).or_insert(0);
                *o = o.saturating_sub(3);
            }
            MouseEventKind::Down(MouseButton::Left) => self.drag = Some(Drag::Select { pane: id, from: (lc, lr), to: (lc, lr) }),
            _ => {}
        }
    }

    fn selection_text(&self, pane: u32, a: (u16, u16), b: (u16, u16)) -> String {
        let Ok(p) = self.m.pane(pane) else { return String::new() };
        let mut st = p.st.lock().unwrap();
        let off = self.scroll.get(&pane).copied().unwrap_or(0);
        if off > 0 {
            st.screen.set_scrollback(off);
        }
        let (a, b) = if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) };
        let mut lines = Vec::new();
        for y in a.1..=b.1 {
            let (x0, x1) = (if y == a.1 { a.0 } else { 0 }, if y == b.1 { b.0 } else { u16::MAX });
            let mut line = String::new();
            let mut x = x0;
            while x <= x1 {
                match st.screen.cell(y, x) {
                    Some(c) => {
                        if !c.cont {
                            line.push_str(if c.text.is_empty() { " " } else { &c.text });
                        }
                    }
                    None => break,
                }
                x += 1;
            }
            lines.push(line.trim_end().to_string());
        }
        if off > 0 {
            st.screen.set_scrollback(0);
        }
        lines.join("\n")
    }

    fn on_ui(&mut self, e: UiEvent) -> bool {
        match e {
            UiEvent::Dirty(_) | UiEvent::Added(_) => true,
            // the updater's status is read from the manager when it is drawn
            UiEvent::Update(v) => {
                self.on_update_event(&v);
                true
            }
            UiEvent::Removed(id) => {
                self.scroll.remove(&id);
                self.pending.remove(&id);
                if self.lopts.zoom && self.focus == id {
                    // the fullscreen pane is gone: back to the split, not a silent fullscreen master
                    self.lopts.zoom = false;
                    self.focus = self.master;
                }
                true
            }
            UiEvent::Exit(id) => {
                if let Some(i) = self.info.get(&id).map(|i| i.name.clone()) {
                    self.banner(format!("{i} ended"));
                }
                true
            }
            UiEvent::Detached(why) => {
                self.lost = Some(why);
                self.quit = true;
                self.quit_all = false;
                true
            }
            UiEvent::Notify { text, level, .. } => {
                let _ = self.out.write_all(b"\x07");
                self.banner(text);
                self.sticky = level == "report";
                true
            }
            UiEvent::Screen(id, ev) => {
                match ev {
                    ScreenEvent::Title(t) if id == self.focus => {
                        let t = format!("master-agent: {}", t.chars().filter(|c| !c.is_control()).collect::<String>());
                        if t != self.title {
                            let _ = write!(self.out, "\x1b]2;{t}\x07");
                            self.title = t;
                        }
                    }
                    ScreenEvent::Clipboard(b64) => {
                        // child copy (OSC 52 write): same path as ours; reads never get through
                        if b64 != "?" && b64.len() <= clipboard::OSC52_MAX * 2 {
                            if let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(b64.as_bytes()) {
                                if let Ok(t) = String::from_utf8(bytes) {
                                    self.copy_text(&t, id);
                                }
                            }
                        }
                    }
                    ScreenEvent::Bell => {
                        let _ = self.out.write_all(b"\x07");
                    }
                    _ => {}
                }
                false
            }
        }
    }

    fn on_cmd(&mut self, c: Cmd) {
        match c {
            Cmd::Layout(action, pane) => match action.as_str() {
                "column_show" => {
                    self.lopts.column = true;
                    self.column_visible.store(true, Ordering::SeqCst);
                }
                "column_hide" => {
                    self.lopts.column = false;
                    self.column_visible.store(false, Ordering::SeqCst);
                    self.focus = self.master;
                }
                "focus" => {
                    if let Some(p) = pane {
                        // a focused worker is on screen: hidden, the column comes back (relayout would hand the focus to the master)
                        if self.all().contains(&p) && p != self.master && !self.lopts.column {
                            self.lopts.column = true;
                            self.column_visible.store(true, Ordering::SeqCst);
                        }
                        self.focus_pane(p);
                    }
                }
                "zoom" => self.toggle_zoom(pane),
                // the request was checked (preflight) where it came in; no box: an explicit request
                "restart" => {
                    self.restart = true;
                    self.quit = true;
                }
                // from a master (worker_view): changes the window now, never the user's saved choice
                "arrange_grid" => self.lopts.arrange = Arrange::Grid,
                // lane E bridge: worker_view dashboard / rail both send arrange_dashboard now; until the dashboard is wired (lane D) it shows the rail. Lane D replaces this line.
                "arrange_rail" | "arrange_dashboard" => self.lopts.arrange = Arrange::Rail,
                "arrange_toggle" => self.lopts.arrange = if self.lopts.arrange == Arrange::Grid { Arrange::Rail } else { Arrange::Grid },
                _ => {}
            },
        }
    }
}

const HELP: &[&str] = &[
    "prefix (default Ctrl-]) then:",
    "  Tab / o     next pane          1-9   pane by number (1 = master)",
    "  z           fullscreen the focused pane (again: back)",
    "  l           layout: grid of panes / one large pane + cards (or click the chip)",
    "  c           show / hide the worker column",
    "  [           copy mode: j k h l  Ctrl-u Ctrl-d  g G  v V  y  / ? n N  q",
    "  t           transcript of the focused session (clean history)",
    "  ]           send the prefix key itself to the pane",
    "  p           paste the in-app register (last copy)",
    "  r           restart the master pane when it has ended",
    "  q           quit: ends the master and every worker (asks first)",
    "  R           restart the app: same binary again, master + workers resume (asks first)",
    "  u           update: what is installed, check now, restart to apply, auto-update on / off",
    "  d           detach (attach mode): panes keep running     ?  this help",
    "",
    "mouse: click focuses · wheel scrolls (or goes to claude) · drag selects and copies",
    "       click [ full ] in a pane header = fullscreen ([ back ] = restore)",
    "       click a session in the status bar = focus it; its q / R / ? / z items = those keys",
    "       drag the divider to resize · hold Shift (Option in iTerm2) for the terminal's own selection",
    "other keys go to the focused pane unchanged.",
    "Shift+Enter = newline needs the kitty keyboard protocol; otherwise Option+Enter or Ctrl-J.",
    "Terminal.app: enable 'Use Option as Meta key'; iTerm2: Esc+ for Option.",
    "OSC 52 clipboard over ssh: iTerm2 needs 'Applications may access clipboard'.",
    "",
];

/// The updater's status (the `update` event's fields).
struct Upd {
    state: String,
    version: Option<String>,
    cmd: Option<String>,
    note: Option<String>,
    error: Option<String>,
    auto: bool,
    running: String,
    last_check: u64,
    dismissed: bool,
}

impl Upd {
    fn from(v: &serde_json::Value) -> Upd {
        let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        Upd { state: s("state").unwrap_or_default(), version: s("version"), cmd: s("cmd"), note: s("note"), error: s("error"), auto: v["auto"].as_bool().unwrap_or(true), running: s("running").unwrap_or_default(), last_check: v["last_check"].as_u64().unwrap_or(0), dismissed: v["dismissed"].as_bool().unwrap_or(false) }
    }
}

fn last_check_text(at: u64) -> String {
    if at == 0 {
        return "never".into();
    }
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let s = now.saturating_sub(at);
    if s < 60 { "just now".into() } else if s < 3600 { format!("{} min ago", s / 60) } else if s < 86400 { format!("{} h ago", s / 3600) } else { format!("{} d ago", s / 86400) }
}

fn prefix_name(p: u8) -> String {
    if p < 0x20 { format!("Ctrl-{}", (p + 0x40) as char) } else { (p as char).to_string() }
}

fn restore_modes(out: &mut impl Write) {
    if KEYS_PUSHED.swap(false, Ordering::SeqCst) {
        let _ = execute!(out, event::PopKeyboardEnhancementFlags);
    }
    let _ = execute!(
        out,
        event::DisableMouseCapture,
        event::DisableBracketedPaste,
        event::DisableFocusChange,
        cterm::EndSynchronizedUpdate
    );
}

/// The input modes the window asks the outer terminal for (again, when the terminal was found changed).
fn enable_modes(out: &mut impl Write, caps: &Caps) -> std::io::Result<()> {
    if caps.paste {
        execute!(out, event::EnableBracketedPaste)?;
    }
    if caps.mouse {
        execute!(out, event::EnableMouseCapture)?;
    }
    execute!(out, event::EnableFocusChange)
}

/// Run the window until quit. The caller has spawned the master pane (id = opts.master) and the control server.
pub fn run(m: Arc<Manager>, opts: UiOpts) -> anyhow::Result<Exit> {
    unsafe {
        for s in [libc::SIGTERM, libc::SIGHUP, libc::SIGINT] {
            libc::signal(s, on_signal as *const () as usize);
        }
        libc::signal(libc::SIGCONT, on_cont as *const () as usize);
    }
    // ratatui::init() installs a panic hook that gives the terminal back (raw mode off, alternate screen left) when ANY thread panics. A thread
    // other than this one dying does not end the window, which then ran on with a cooked terminal (nothing typed reached it). The hook below
    // replaces it: the terminal is given back only when this thread panics (the window ends); a panic elsewhere is reported, not acted on.
    let ui_thread = std::thread::current().id();
    let orig = std::panic::take_hook();
    let mut terminal = ratatui::init();
    std::panic::set_hook(Box::new(move |info| {
        if std::thread::current().id() == ui_thread {
            restore_modes(&mut std::io::stdout());
            ratatui::restore();
            orig(info);
        } else {
            outertty::background_panic(info);
        }
    }));
    let mut out = std::io::stdout();
    // Without this the terminal sends Shift+Enter as a plain CR. Only a terminal that answers the kitty query gets the flag:
    // the answer comes with DA1, so a real terminal is instant and a silent one costs crossterm's 2 s once.
    let tty = unsafe { libc::isatty(0) != 0 && libc::isatty(1) != 0 };
    if tty && std::env::var_os("MASTER_AGENT_NO_PROBE").is_none() && cterm::supports_keyboard_enhancement().unwrap_or(false) {
        execute!(out, event::PushKeyboardEnhancementFlags(event::KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES))?;
        KEYS_PUSHED.store(true, Ordering::SeqCst);
    }
    enable_modes(&mut out, &opts.caps)?;
    let r = run_loop(&mut terminal, m, opts);
    restore_modes(&mut std::io::stdout());
    ratatui::restore();
    r
}

fn run_loop(terminal: &mut DefaultTerminal, m: Arc<Manager>, opts: UiOpts) -> anyhow::Result<Exit> {
    let (in_tx, in_rx) = unbounded::<Event>();
    std::thread::spawn(move || {
        while let Ok(ev) = event::read() {
            if in_tx.send(ev).is_err() {
                break;
            }
        }
    });
    let (key_tx, key_rx) = unbounded::<(u32, Vec<u8>)>();
    {
        // writes to a child can block when it does not read: never on the UI thread
        let m = m.clone();
        std::thread::spawn(move || {
            while let Ok((id, bytes)) = key_rx.recv() {
                if let Ok(p) = m.pane(id) {
                    p.user_input(&bytes);
                }
            }
        });
    }
    let ui_rx: Receiver<UiEvent> = m.take_events().expect("one UI per manager");
    let (cmd_tx, cmd_rx) = unbounded::<Cmd>();
    let column_visible = Arc::new(AtomicBool::new(true));
    let info_json = Arc::new(Mutex::new(serde_json::json!({})));
    {
        let cv = column_visible.clone();
        let ij = info_json.clone();
        let can_restart = opts.can_restart.clone();
        *m.layout.lock().unwrap() = Some(Box::new(move |action, pane| {
            if action == "info" {
                return Ok(ij.lock().unwrap().clone());
            }
            if action == "restart" {
                can_restart.as_ref().map_or(Ok(()), |f| f()).map_err(|e| format!("restart aborted: {e}"))?;
            }
            let was = cv.load(Ordering::SeqCst);
            cmd_tx.send(Cmd::Layout(action.to_string(), pane)).map_err(|e| e.to_string())?;
            // a focus the window did not take is an error, not a success: wait (briefly) until the layout shows it
            if let (true, Some(p)) = (action == "focus", pane) {
                let end = Instant::now() + Duration::from_secs(2);
                while ij.lock().unwrap()["focus"].as_u64() != Some(p as u64) {
                    if Instant::now() >= end {
                        return Err(format!("the window did not focus pane {p}"));
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            Ok(serde_json::json!({"was_visible": was}))
        }));
    }
    let opts_restore = opts.restore_ui.clone();
    let mut app = App {
        m: m.clone(),
        caps: opts.caps,
        prefix: opts.prefix,
        master: opts.master,
        ask_master: opts.ask_master,
        arrange_file: opts.arrange_file.clone(),
        focus: opts.master,
        lopts: Opts { master_pct: opts.col_pct, arrange: prefs::load(opts.arrange_file.as_deref()), ..Opts::default() },
        layout: Layout::default(),
        clock: dots::Clock::default(),
        mode: Mode::Normal,
        prefix_pending: false,
        banner: None,
        check_tty: false,
        banner_ttl: Duration::from_secs(4),
        update_seen: None,
        sticky: false,
        restore: None,
        register: String::new(),
        scroll: HashMap::new(),
        pending: HashMap::new(),
        sized: Default::default(),
        drag: None,
        quit: false,
        quit_all: true,
        restart: false,
        can_restart: opts.can_restart,
        lost: None,
        info: HashMap::new(),
        info_at: Instant::now() - Duration::from_secs(10),
        title: String::new(),
        input_tx: key_tx,
        column_visible,
        info_json,
        out: std::io::stdout(),
    };
    if let Some(st) = &opts_restore {
        if let Some(c) = st["column"].as_bool() {
            app.lopts.column = c;
        }
        if let Some(p) = st["master_pct"].as_u64() {
            app.lopts.master_pct = (p as u16).clamp(20, 80);
        }
        let s = |k: &str| st[k].as_str().map(String::from);
        app.restore = Some(Restore { focus: s("focus").filter(|n| n != "master"), zoom: s("zoom"), rail: s("rail"), since: Instant::now() });
    }
    let started = Instant::now();
    let test_panic = std::env::var_os("MASTER_AGENT_TEST_PANIC").is_some(); // test hook: proves the terminal is restored after a panic
    if std::env::var_os("MASTER_AGENT_TEST_THREAD_PANIC").is_some() {
        // test hook: a thread other than the window's own panics while the window goes on
        std::thread::spawn(|| {
            std::thread::sleep(Duration::from_millis(1500));
            panic!("MASTER_AGENT_TEST_THREAD_PANIC");
        });
    }
    let frame_gap = Duration::from_millis(16);
    let mut last_draw = Instant::now() - frame_gap;
    let mut dirty = true;
    let mut last_tick = Instant::now();
    let mut last_heal = Instant::now();
    while !app.quit && !STOP.load(Ordering::SeqCst) && !m.shutdown.load(Ordering::SeqCst) {
        let wait = if dirty { frame_gap.saturating_sub(last_draw.elapsed()) } else if app.pending.is_empty() { Duration::from_millis(100) } else { Duration::from_millis(25) };
        select! {
            recv(in_rx) -> ev => { if let Ok(ev) = ev { app.on_event(ev); dirty = true; } else { break; } }
            recv(ui_rx) -> e => { if let Ok(e) = e { dirty |= app.on_ui(e); } }
            recv(cmd_rx) -> c => { if let Ok(c) = c { app.on_cmd(c); dirty = true; } }
            default(wait) => {}
        }
        while let Ok(ev) = in_rx.try_recv() {
            app.on_event(ev);
            dirty = true;
        }
        while let Ok(e) = ui_rx.try_recv() {
            dirty |= app.on_ui(e);
        }
        while let Ok(c) = cmd_rx.try_recv() {
            app.on_cmd(c);
            dirty = true;
        }
        if last_tick.elapsed() >= Duration::from_millis(100) {
            last_tick = Instant::now();
            if !app.sticky && app.banner.as_ref().map_or(false, |(_, t)| t.elapsed() > app.banner_ttl) {
                app.banner = None;
                dirty = true;
            }
            app.apply_restore();
            app.tick_restart_wait();
            dirty |= app.tick_dots(started.elapsed());
            // headers and the status bar show state and age: keep them fresh (faster while a pane is not settled)
            let settled = app.info.values().all(|i| i.ui == "idle" || i.ui == "no claude" || i.dead);
            if !app.pending.is_empty() || app.info_at.elapsed() > Duration::from_millis(if settled { 1000 } else { 250 }) {
                dirty = true;
            }
        }
        // the outer terminal must still be raw (cheap: one tcgetattr): at once after a focus-in, a resize or a SIGCONT, else once a second
                if app.check_tty || CONT.swap(false, Ordering::SeqCst) || last_heal.elapsed() >= Duration::from_secs(1) {
            app.check_tty = false;
            last_heal = Instant::now();
            if let Some(back) = outertty::heal() {
                let why = back.join(" ");
                outertty::log_line(&format!("the outer terminal had left raw mode ({why}): raw mode put back"));
                let _ = enable_modes(&mut std::io::stdout(), &app.caps);
                // what the cooked terminal echoed is on the screen: wipe it and repaint everything (Terminal::clear would ask the terminal
                // where the cursor is and wait up to 2 s for the answer)
                let _ = execute!(std::io::stdout(), cterm::Clear(cterm::ClearType::All));
                terminal.swap_buffers();
                app.banner_long(format!("terminal had left raw mode ({why}): restored (see ui.log)"));
                dirty = true;
            }
        }
        if let Some(msg) = outertty::take_background_panic() {
            app.banner_long(msg);
            dirty = true;
        }
        if test_panic && started.elapsed() > Duration::from_millis(1500) {
            panic!("MASTER_AGENT_TEST_PANIC");
        }
        if dirty && last_draw.elapsed() >= frame_gap {
            app.refresh_info();
            let size = terminal.size()?;
            app.relayout(Rect { x: 0, y: 0, width: size.width, height: size.height });
            let _ = execute!(std::io::stdout(), cterm::BeginSynchronizedUpdate);
            terminal.draw(|f| {
                // the window may have been resized between size() and draw(): lay out for the buffer being drawn
                let area = f.area();
                if area.width != size.width || area.height != size.height {
                    app.relayout(area);
                }
                app.render(f)
            })?;
            let _ = execute!(std::io::stdout(), cterm::EndSynchronizedUpdate);
            last_draw = Instant::now();
            dirty = false;
        }
    }
    if app.restart && app.lost.is_none() {
        app.info_at = Instant::now() - Duration::from_secs(10);
        app.refresh_info();
        *m.ui_state.lock().unwrap() = Some(app.ui_state());
        // restart: the daemon is told (attach), or the caller ends the panes itself (standalone); nothing is ended here
        if let Some(remote) = m.remote() {
            remote.restart();
        }
        return Ok(Exit::Restart);
    }
    if let Some(remote) = m.remote() {
        // attached to a daemon: leaving is a detach; only quit (prefix q, y) ends the daemon and its panes
        if app.quit && app.quit_all && app.lost.is_none() {
            remote.shutdown();
        }
        return match app.lost.take() {
            Some(why) => Err(anyhow::anyhow!("{why}")),
            None => Ok(Exit::Quit),
        };
    }
    // quit: no pane-ended events for what we end now; every pane gets SIGTERM at once (claude exits cleanly), then the process ends
    m.quitting(); // what is running is written down first (the "Resume the last work" state)
    m.shutdown.store(true, Ordering::SeqCst);
    let handles: Vec<_> = m.panes().into_iter().map(|p| std::thread::spawn(move || p.kill(true))).collect();
    for h in handles {
        let _ = h.join();
    }
    Ok(Exit::Quit)
}

#[cfg(test)]
mod fullscreen_button_tests {
    use super::*;

    fn h(x: u16, w: u16) -> Rect {
        Rect { x, y: 3, width: w, height: 1 }
    }

    #[test]
    fn button_rect_is_the_right_end_of_the_header_8_wide() {
        let b = button_rect(h(89, 71)).unwrap();
        assert_eq!((b.x, b.y, b.width, b.height), (89 + 71 - 8, 3, 8, 1));
        assert_eq!(b.x + b.width, 89 + 71, "flush with the header's right edge");
    }

    #[test]
    fn button_rect_is_hidden_when_the_header_cannot_keep_its_text_next_to_it() {
        assert!(button_rect(h(0, BUTTON_MIN_HEADER)).is_some());
        assert!(button_rect(h(0, BUTTON_MIN_HEADER - 1)).is_none());
        assert!(button_rect(Rect { height: 0, ..h(0, 80) }).is_none());
    }

    #[test]
    fn button_label_names_the_next_state_and_both_labels_are_as_wide_as_the_button() {
        assert_eq!(button_label(false), "[ full ]");
        assert_eq!(button_label(true), "[ back ]");
        assert_eq!(button_label(false).len() as u16, BUTTON_W);
        assert_eq!(button_label(true).len() as u16, BUTTON_W);
    }
}
