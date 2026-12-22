//! Notifications outside the window: what notify_user sends through the notifier and says about it, and the one automatic case (the master is stuck
//! at a dialog, or died). A fake channel stands in for macOS.
mod ev;
use ev::fast_cfg;
use ma_core::desktop::{Channel, Notifier};
use ma_core::{Config, Manager};
use ma_master::{EventsCfg, EventsLayer, FakeNotes};
use ma_proto::tool::{CallCtx, Role, ToolLayer};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
struct Fake {
    got: Arc<Mutex<Vec<(String, String)>>>,
    broken: Arc<AtomicBool>,
}

impl Channel for Fake {
    fn send(&self, title: &str, body: &str) -> Result<String, String> {
        if self.broken.load(Ordering::SeqCst) {
            return Err("no Notification Center".into());
        }
        self.got.lock().unwrap().push((title.into(), body.into()));
        Ok("fake".into())
    }
}

/// A window whose master pane runs `sh -c <script>`.
struct W {
    m: Arc<Manager>,
    events: EventsLayer,
    out: Fake,
    ctx: CallCtx,
    _dir: tempfile::TempDir,
}

impl W {
    fn new(script: &str) -> W {
        let dir = tempfile::tempdir().unwrap();
        let m = Manager::new(Config::default());
        let notes = Arc::new(FakeNotes::new(dir.path().join("shop/.claude/session-bridge-notes"), "web-aaaa"));
        let events = EventsLayer::new(m.clone(), notes).with_cfg(EventsCfg { stuck_after: Duration::from_millis(1500), ..fast_cfg() });
        let out = Fake::default();
        events.set_notifier(Arc::new(Notifier::new(out.clone(), || None)));
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())].into();
        let pane = m.spawn(SpawnReq { name: "master".into(), argv: vec!["/bin/sh".into(), "-c".into(), script.into()], cwd: "/tmp".into(), env, rows: Some(40), cols: Some(120), ..SpawnReq::default() }).unwrap().id;
        m.master.store(pane, Ordering::SeqCst);
        events.start();
        W { m, events, out, ctx: CallCtx { role: Role::Master, pane }, _dir: dir }
    }

    fn got(&self) -> Vec<(String, String)> {
        self.out.got.lock().unwrap().clone()
    }

    fn notify(&self, text: &str) -> String {
        let o = self.events.call(&self.ctx, "notify_user", &json!({"text": text, "level": "warn"}));
        assert!(!o.is_error, "{}", o.text);
        o.text
    }

    /// a hook of the master's claude: the pane hears it first, then the layer, as in the socket
    fn hook(&self, event: &str, payload: Value) {
        self.m.pane(self.ctx.pane).unwrap().on_hook(event, &payload);
        self.events.on_hook(&self.ctx, event, &payload);
    }

    fn quiet(&self, why: &str) {
        std::thread::sleep(Duration::from_millis(3000));
        assert_eq!(self.got(), [], "{why}");
    }
}

impl Drop for W {
    fn drop(&mut self) {
        self.events.stop();
        for p in self.m.panes() {
            let _ = self.m.kill(p.id, true, true);
        }
    }
}

fn screen(name: &str) -> String {
    format!("cat '{}'; exec sleep 600", Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("../../fixtures/screens/{name}.ansi")).display())
}

const WAITS: &str = "The master waits for your answer in its pane.";
const DIED: &str = "The master ended unexpectedly. Start it again in the window.";

#[test]
fn notify_user_sends_one_short_redacted_line_and_says_what_became_of_it() {
    let w = W::new("exec sleep 600");
    assert_eq!(w.notify("api asks: which database?\ntoken=abcdef1234567890"), "NOTIFIED\twarn\tmac: sent via fake");
    let got = w.got();
    assert_eq!(got[0].0, "master-agent: web-aaaa", "the title is the focus");
    assert!(got[0].1.starts_with("api asks: which database?") && got[0].1.contains("[redacted]") && !got[0].1.contains("abcdef"), "{got:?}");
    assert!(w.notify("api asks: which database?\ntoken=abcdef1234567890").contains("mac: not sent (the same text"));
    w.notify(&"long ".repeat(200));
    assert_eq!(w.got()[1].1.chars().count(), ma_master::events::NOTICE_CHARS);
    w.out.broken.store(true, Ordering::SeqCst);
    assert_eq!(w.notify("web is done"), "NOTIFIED\twarn\tmac: not sent (no Notification Center)", "a failure is said; the call itself worked");
    assert_eq!(w.got().len(), 2);
}

#[test]
fn a_master_stuck_at_a_dialog_is_told_once() {
    let w = W::new(&screen("permission"));
    std::thread::sleep(Duration::from_millis(700));
    assert_eq!(w.got(), [], "not at once: the user may be answering it");
    ev::until("the notification", || !w.got().is_empty());
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(w.got(), [("master-agent: web-aaaa".to_string(), WAITS.to_string())], "once for one dialog");
}

#[test]
fn a_question_only_the_hook_knows_counts_and_an_open_input_box_does_not() {
    let ask = "printf 'Which database?\\n\\n❯ 1. Postgres\\n  2. SQLite\\n'; exec sleep 600";
    let turn = |w: &W, message: &str| {
        w.hook("UserPromptSubmit", json!({"session_id": "s1", "prompt": "go"}));
        w.hook("Notification", json!({"session_id": "s1", "message": message}));
    };
    let w = W::new(ask);
    turn(&w, "Claude needs your permission to use AskUserQuestion");
    ev::until("the notification", || !w.got().is_empty());
    assert_eq!(w.got()[0].1, WAITS);
    let idle = W::new(&screen("idle"));
    turn(&idle, "Claude needs your permission to use Bash");
    idle.quiet("the input box is back: the user said no with Esc, which has no hook");
    let waiting = W::new(ask);
    turn(&waiting, "Claude is waiting for your input");
    waiting.quiet("claude's own idle reminder is no dialog");
}

#[test]
fn a_master_that_crashed_is_told_and_one_that_was_quit_is_not() {
    // `-- claude`: the pane's own program ends
    let w = W::new("exit 3");
    ev::until("the notification", || !w.got().is_empty());
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(w.got(), [("master-agent: web-aaaa".to_string(), DIED.to_string())]);
    W::new("exit 0").quiet("a clean exit is the user's own");
    // the home screen's loop: the pane lives on, its SessionEnd (no session id) follows every run
    let w = W::new("exec sleep 600");
    w.hook("SessionStart", json!({"session_id": "s1", "source": "resume"}));
    w.hook("SessionEnd", json!({"session_id": "s1", "reason": "prompt_input_exit"}));
    w.hook("SessionEnd", Value::Null);
    w.hook("SessionEnd", Value::Null); // a command that never started a session
    w.quiet("claude said goodbye itself");
    w.hook("SessionStart", json!({"session_id": "s2", "source": "resume"}));
    w.hook("SessionEnd", Value::Null);
    ev::until("the notification", || !w.got().is_empty());
    assert_eq!(w.got()[0].1, DIED);
}

#[test]
fn a_workers_dialog_that_still_stands_is_told_once_and_leaves_the_masters_own_alert_its_limit() {
    let w = W::new("exec sleep 600");
    let show = |name: &str, script: String| {
        let env = [("PATH".to_string(), "/usr/bin:/bin".to_string())].into();
        let argv = vec!["/bin/sh".into(), "-c".into(), script];
        w.m.spawn(SpawnReq { name: name.into(), argv, cwd: "/tmp".into(), env, rows: Some(40), cols: Some(120), ..SpawnReq::default() }).unwrap().id
    };
    show("quick", screen("permission").replace("exec sleep 600", "sleep 2; printf '\\033[2J'; exec sleep 600"));
    w.quiet("answered soon: no news");
    let api = show("api", screen("permission"));
    w.events.on_hook(&CallCtx { role: Role::Worker, pane: api }, "PermissionRequest", &json!({"tool_name": "Bash", "tool_input": {"command": "git push token=abcdef1234567890"}}));
    ev::until("the notification", || !w.got().is_empty());
    std::thread::sleep(Duration::from_millis(2500));
    assert_eq!(w.got(), [("master-agent: web-aaaa".to_string(), "api waits for an answer: Bash: git push token=[redacted]".to_string())], "once for one dialog");
    for i in 0..6 {
        show(&format!("w{i}"), screen("permission"));
    }
    ev::until("the limit of the workers' notifications", || w.got().len() == ma_core::desktop::LIMIT);
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(w.got().len(), ma_core::desktop::LIMIT);
    assert!(w.notify("mine").contains("sent via fake"), "the master's limit is its own");
}
