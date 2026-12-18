//! After a restart every session is back: the master (its pane was started with --resume by the caller), then each worker the old window took
//! along, in the old pane order, each under its own session id. Nobody waits for the master. One report says what came back and what did not.
//! A turn the restart cut gets one fixed "continue" message (never the earlier prompt), once per cut turn; nothing the user typed is kept.
use crate::restart::{Manifest, TOOLS};
use ma_core::Manager;
use ma_master::{Continued, WorkerSnap};
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// The only text the window types for the user after a restart.
pub const CONTINUE: &str = "The window restarted (update). Your last turn was cut. Continue it from where it stopped; do not redo steps that are already finished.";
/// The same, after a crash, a power loss or a kill: the home screen's "Resume the last work".
pub const CONTINUE_RESUME: &str = "The window was closed unexpectedly (crash, power loss or kill). Your last turn was cut. Continue it from where it stopped; do not redo steps that are already finished.";

/// Where the sessions come back from: the manifest of a restart (the window ended them on purpose), or the saved state the home screen resumes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Restart,
    Resume,
}
/// claude processes loading at the same time (a 20-worker window must not start 20 at once).
const MAX_STARTING: usize = 4;
const CONFIRM_S: u64 = 30;
const RETRY_AFTER_S: u64 = 5;

#[derive(Debug, Clone, PartialEq)]
enum Fate {
    Waiting,
    /// resumed; the string is a note ("" none)
    Resumed(String),
    Failed(String),
}

struct Slot {
    name: String,
    snap: Option<WorkerSnap>,
    fate: Fate,
    deadline: Instant,
    retry_at: Option<Instant>,
    retried: bool,
}

/// Why a standalone restart that was to keep the panes running ended them instead (the handoff failed): said first in the banner and the event.
pub static NOTE: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// After the master pane started: bring the workers back, say so to the master (RESTARTED event) and the user (a banner that stays).
pub fn after_boot(m: Arc<Manager>, mf: Manifest, mode: Mode) {
    std::thread::spawn(move || {
        let (mut full, mut short) = run(&m, &mf, mode);
        if let Some(n) = NOTE.get() {
            full = format!("{n}; {full}");
            short = format!("{n}; {short}");
        }
        crate::resume::restored();
        m.set_restore_report(full.clone()); // master_status keeps it (RESTORE) until the next restart
        if let Some(t) = TOOLS.get() {
            t.events.push("RESTARTED", &[full]);
        }
        // the banner stays until a key and must fit one line: who came back is in the event, here only what needs the user's eye
        m.notify(None, short, "report".into());
    });
}

fn starting(m: &Manager, names: &[String], t: &ma_master::WorkerLayer) -> usize {
    names.iter().filter(|n| t.worker_session(n).is_none() && t.worker_alive(n).0).count().min(m.panes().len())
}

/// (the report with names, the same without the list of who came back)
fn run(m: &Arc<Manager>, mf: &Manifest, mode: Mode) -> (String, String) {
    let master = m.master.load(Ordering::SeqCst);
    let Some(tools) = TOOLS.get() else { return ("restarted".into(), "restarted".into()) };
    let w = &tools.workers;
    let mut slots: Vec<Slot> = vec![];
    // the master: its session id comes from its own hook; no wait for it below
    let master_slot = mf.sid.as_ref().map(|_| Slot { name: "master".into(), snap: None, fate: Fate::Waiting, deadline: Instant::now() + Duration::from_secs(CONFIRM_S), retry_at: None, retried: true });
    // workers: started in the old pane order (the order the new panes get their numbers in), never more than MAX_STARTING loading at once
    let mut started: Vec<String> = vec![];
    for snap in &mf.workers {
        let gate = Instant::now() + Duration::from_secs(60);
        while starting(m, &started, w) >= MAX_STARTING && Instant::now() < gate {
            std::thread::sleep(Duration::from_millis(100));
        }
        let mut slot = Slot { name: snap.name.clone(), snap: Some(snap.clone()), fate: Fate::Waiting, deadline: Instant::now() + Duration::from_secs(CONFIRM_S), retry_at: None, retried: false };
        if let Err(e) = w.restore_worker(master, &snap.name) {
            // a start that failed once is tried once more (claude not ready, a spawn error)
            std::thread::sleep(Duration::from_secs(RETRY_AFTER_S));
            slot.retried = true;
            if let Err(e2) = w.restore_worker(master, &snap.name) {
                slot.fate = Fate::Failed(one_line(&format!("{e2} (first try: {e})")));
            }
        }
        if slot.fate == Fate::Waiting {
            started.push(snap.name.clone());
        }
        slots.push(slot);
    }
    slots.extend(master_slot);
    // confirm: each session reports its id (SessionStart hook); a pane that ends is a dead card with the reason
    loop {
        let now = Instant::now();
        for s in slots.iter_mut().filter(|s| s.fate == Fate::Waiting) {
            if s.name == "master" {
                let st = m.pane(master).map(|p| p.state()).unwrap_or_default();
                match st["session_id"].as_str().filter(|x| !x.is_empty()) {
                    Some(sid) if Some(sid) == mf.sid.as_deref() => s.fate = Fate::Resumed(String::new()),
                    Some(_) => s.fate = Fate::Resumed("new session".into()),
                    None if st["proc"] != "alive" => s.fate = Fate::Failed(last_line(m, master)),
                    None if now > s.deadline => s.fate = Fate::Resumed("not confirmed".into()),
                    None => {}
                }
                continue;
            }
            if let Some(at) = s.retry_at {
                if now >= at {
                    s.retry_at = None;
                    s.deadline = now + Duration::from_secs(CONFIRM_S);
                    if let Err(e) = w.restore_worker(master, &s.name) {
                        s.fate = Fate::Failed(one_line(&e));
                    }
                }
                continue;
            }
            let want = s.snap.as_ref().map(|x| x.sid.as_str()).unwrap_or("");
            // a pane at its dialog has no session id to report before the user answers: alive is all there is to confirm
            let at_dialog = s.snap.as_ref().map_or(false, |x| x.dialog.is_some());
            match w.worker_session(&s.name).or_else(|| (at_dialog && w.worker_alive(&s.name).0).then(|| want.to_string())) {
                Some(sid) => s.fate = Fate::Resumed(if want.is_empty() || sid == want { String::new() } else { "new session".into() }),
                None => {
                    let (alive, why) = w.worker_alive(&s.name);
                    if !alive {
                        // "No conversation found" will not get better; anything else (claude was not ready) is tried once more
                        if !s.retried && !why.contains("No conversation found") {
                            s.retried = true;
                            s.retry_at = Some(now + Duration::from_secs(RETRY_AFTER_S));
                        } else {
                            s.fate = Fate::Failed(one_line(&why));
                        }
                    } else if now > s.deadline {
                        s.fate = Fate::Resumed("not confirmed".into());
                    }
                }
            }
        }
        if slots.iter().all(|s| s.fate != Fate::Waiting) {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // one action per resumed session: a cut turn is continued, once
    let (mut continued, mut not_continued) = (vec![], vec![]);
    for s in &slots {
        let (Some(snap), Fate::Resumed(_)) = (&s.snap, &s.fate) else { continue };
        let Some(key) = &snap.cut else { continue };
        if snap.state != "alive" {
            continue;
        }
        match w.continue_cut(&snap.name, key, if mode == Mode::Resume { CONTINUE_RESUME } else { CONTINUE }) {
            Continued::Sent => continued.push(snap.name.clone()),
            Continued::Skipped(_) => {}
            Continued::Failed(e) => not_continued.push(format!("{} ({})", snap.name, one_line(&e))),
        }
    }
    (report(mode, mf, &slots, &continued, &not_continued, true), report(mode, mf, &slots, &continued, &not_continued, false))
}

fn report(mode: Mode, mf: &Manifest, slots: &[Slot], continued: &[String], not_continued: &[String], names: bool) -> String {
    let total = slots.len();
    let ok: Vec<String> = slots
        .iter()
        .filter_map(|s| match &s.fate {
            Fate::Resumed(n) if n.is_empty() => Some(s.name.clone()),
            Fate::Resumed(n) => Some(format!("{} ({n})", s.name)),
            _ => None,
        })
        .collect();
    let bad: Vec<String> = slots.iter().filter_map(|s| if let Fate::Failed(why) = &s.fate { Some(format!("{} ({why})", s.name)) } else { None }).collect();
    let mut t = format!("restored {}/{}", ok.len(), total);
    if mode == Mode::Resume {
        // "resumed: master, workers: ana, bob": the master first, then the workers (a note like "(new session)" stays with its name)
        let (master, workers): (Vec<&String>, Vec<&String>) = ok.iter().partition(|n| n.as_str() == "master" || n.starts_with("master ("));
        let mut parts: Vec<String> = master.into_iter().cloned().collect();
        if !workers.is_empty() {
            parts.push(format!("workers: {}", workers.into_iter().cloned().collect::<Vec<_>>().join(", ")));
        }
        t = format!("resumed: {}", if parts.is_empty() { "nothing".to_string() } else { parts.join(", ") });
    } else if names && !ok.is_empty() {
        t.push_str(&format!(": {}", ok.join(", ")));
    }
    if mf.sid.is_none() {
        t.push_str(if mode == Mode::Resume { "; master: not resumed (it stays at the home screen)" } else { "; master: started at the home screen" });
    }
    if !bad.is_empty() {
        t.push_str(&format!("; not resumed: {}", bad.join(", ")));
    }
    if mf.master_cut && slots.iter().any(|s| s.name == "master" && matches!(s.fate, Fate::Resumed(_))) {
        t.push_str("; master: your last turn was cut");
    }
    if !continued.is_empty() {
        t.push_str(&format!("; cut turns continued: {}", continued.join(", ")));
    }
    if !not_continued.is_empty() {
        t.push_str(&format!("; cut turns NOT continued: {}", not_continued.join(", ")));
    }
    let dialogs: Vec<String> = mf.workers.iter().filter(|w| w.dialog.is_some()).map(|w| format!("{} ({})", w.name, w.dialog.clone().unwrap_or_default())).collect();
    if !dialogs.is_empty() {
        t.push_str(&format!("; waiting for the user: {} (brief not delivered)", dialogs.join(", ")));
    }
    let held: Vec<&str> = mf.workers.iter().filter(|w| w.held).map(|w| w.name.as_str()).collect();
    if !held.is_empty() {
        t.push_str(&format!("; held messages lost: {}", held.join(", ")));
    }
    let mut drafts: Vec<&str> = if mf.master_draft { vec!["master"] } else { vec![] };
    drafts.extend(mf.workers.iter().filter(|w| w.draft).map(|w| w.name.as_str()));
    if !drafts.is_empty() {
        t.push_str(&format!("; unsent text not kept: {}", drafts.join(", ")));
    }
    t
}

fn last_line(m: &Manager, pane: u32) -> String {
    m.pane(pane).map(|p| p.screen_text(12, false).into_iter().rev().map(|l| l.trim().to_string()).find(|l| !l.is_empty()).unwrap_or_else(|| "the pane ended".into())).unwrap_or_default()
}

fn one_line(s: &str) -> String {
    let l = s.split_whitespace().collect::<Vec<_>>().join(" ");
    l.chars().take(120).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn slot(name: &str, fate: Fate) -> Slot {
        Slot { name: name.into(), snap: None, fate, deadline: Instant::now(), retry_at: None, retried: false }
    }

    #[test]
    fn the_report_names_what_came_back_and_what_did_not() {
        let mf = Manifest {
            sid: Some("S".into()),
            master_cut: true,
            master_draft: true,
            workers: vec![
                WorkerSnap { name: "cy".into(), dialog: Some("trust".into()), held: true, ..Default::default() },
                WorkerSnap { name: "ana".into(), draft: true, ..Default::default() },
            ],
            ..Default::default()
        };
        let slots = vec![slot("cy", Fate::Resumed(String::new())), slot("ana", Fate::Resumed("not confirmed".into())), slot("eve", Fate::Failed("No conversation found".into())), slot("master", Fate::Resumed(String::new()))];
        let t = report(Mode::Restart, &mf, &slots, &["bob".into()], &[], true);
        assert_eq!(
            t,
            "restored 3/4: cy, ana (not confirmed), master; not resumed: eve (No conversation found); master: your last turn was cut; cut turns continued: bob; \
             waiting for the user: cy (trust) (brief not delivered); held messages lost: cy; unsent text not kept: master, ana"
        );
        // a resume says it in one line: the master first, then the workers
        assert_eq!(
            report(Mode::Resume, &mf, &slots, &["bob".into()], &[], false),
            "resumed: master, workers: cy, ana (not confirmed); not resumed: eve (No conversation found); master: your last turn was cut; cut turns continued: bob; \
             waiting for the user: cy (trust) (brief not delivered); held messages lost: cy; unsent text not kept: master, ana"
        );
        assert_eq!(report(Mode::Resume, &Manifest::default(), &[slot("ana", Fate::Resumed(String::new()))], &[], &[], true), "resumed: workers: ana; master: not resumed (it stays at the home screen)");
        let home = report(Mode::Restart, &Manifest::default(), &[slot("ana", Fate::Resumed(String::new()))], &[], &[], true);
        assert_eq!(report(Mode::Restart, &Manifest::default(), &[slot("ana", Fate::Resumed(String::new()))], &[], &[], false), "restored 1/1; master: started at the home screen");
        assert_eq!(home, "restored 1/1: ana; master: started at the home screen");
    }
}
