//! The open items of the master's focus reach the manager (`Manager::board_items`, what a window draws and what an attached one is sent):
//! within a second of any change, a nudge at once, and nothing is ever written or created by the looking.
mod mcommon;
use ma_proto::BoardItems;
use mcommon::*;
use serde_json::{json, Value};
use std::time::{Duration, Instant};

fn texts(b: &BoardItems) -> Vec<String> {
    b.items.iter().map(|i| i.text.clone()).collect()
}

fn items_json(g: &G) -> std::path::PathBuf {
    let fid = g.m.board_items().focus.expect("a focus");
    g.notes_dir().join("focus").join(fid).join("items.json")
}

fn tree(root: &std::path::Path) -> Vec<(String, std::time::SystemTime, u64)> {
    fn walk(dir: &std::path::Path, out: &mut Vec<(String, std::time::SystemTime, u64)>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if let Ok(md) = std::fs::metadata(&p) {
                out.push((p.display().to_string(), md.modified().unwrap(), md.len()));
            }
        }
    }
    let mut v = vec![];
    walk(root, &mut v);
    v.sort();
    v
}

#[test]
fn a_nudge_shows_the_items_tool_at_once_and_done_removes_it() {
    let g = G::new();
    // the periodic look is an hour away: whatever shows up now came from the nudge of master_start and items
    g.a.items.set_every(Duration::from_secs(3600), Duration::from_secs(3600));
    g.a.items.start();
    std::thread::sleep(Duration::from_millis(200)); // its first look: no focus yet
    assert_eq!(g.m.board_items(), BoardItems::default());
    g.ok("master_start", json!({"title": "Probe work"}));
    let t = Instant::now();
    g.until("the focus is known", || g.m.board_items().focus.as_deref() == Some("probe-work-sido"));
    assert!(t.elapsed() < Duration::from_millis(800), "a nudge, not the hour: {:?}", t.elapsed());
    g.ok("items", json!({"action": "add", "text": "ask: who pays", "due": "2026-12-20 10:00"}));
    let t = Instant::now();
    g.until("the item shows", || texts(&g.m.board_items()) == ["who pays"]);
    assert!(t.elapsed() < Duration::from_millis(800), "{:?}", t.elapsed());
    let b = g.m.board_items();
    let i = &b.items[0];
    assert_eq!((i.id.as_str(), i.kind.as_str(), i.due.as_str(), i.session.as_str(), i.worker.as_str()), ("i1", "ask", "2026-12-20 10:00", "", ""));
    assert!(i.since.starts_with("20"), "{i:?}");
    let gen = g.m.items_generation();
    g.ok("items", json!({"action": "add", "text": "later: tidy up"}));
    g.until("the second item", || texts(&g.m.board_items()) == ["who pays", "tidy up"]);
    assert!(g.m.items_generation() > gen);
    g.ok("items", json!({"action": "done", "id": "i1"}));
    g.until("the first is gone", || texts(&g.m.board_items()) == ["tidy up"]);
}

#[test]
fn a_hand_edit_a_bad_file_and_the_worker_link_are_seen_within_a_poll() {
    let g = G::new();
    g.a.items.start();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.until("the focus", || g.m.board_items().focus.is_some());
    let path = items_json(&g);
    let focus = path.with_file_name("focus.json");
    // a hand edit: an item, linked to a worker of focus.json by its session
    let mut rec: Value = serde_json::from_str(&std::fs::read_to_string(&focus).unwrap()).unwrap();
    rec["workers"] = json!([{"id": "cli_wk1", "name": "ana"}]);
    std::fs::write(&focus, serde_json::to_string_pretty(&rec).unwrap()).unwrap();
    std::fs::write(&path, r#"{"next": 2, "items": [{"id": "i1", "kind": "wait", "text": "review ana's PR", "session": "cli_wk1", "since": "2026-12-18T10:00:00+07:00", "due": ""}]}"#).unwrap();
    let t = Instant::now();
    g.until("the hand edit shows with the worker's name", || g.m.board_items().items.first().map_or(false, |i| i.worker == "ana"));
    assert!(t.elapsed() < Duration::from_millis(2500), "within a poll (1 s) and its slack: {:?}", t.elapsed());
    // a legacy file is counted, not listed
    std::fs::write(path.with_file_name("open-items.legacy.md"), "| # | Item |\n| --- | --- |\n| 1 | old |\n| 2 | older |\n").unwrap();
    g.until("legacy rows", || g.m.board_items().legacy == 2);
    // garbage: no items and the flag; a readable file brings them back
    std::fs::write(&path, "{\"half\": ").unwrap();
    g.until("unreadable", || g.m.board_items().unreadable && g.m.board_items().items.is_empty());
    std::fs::write(&path, r#"{"items": [{"id": "i5", "kind": "later", "text": "back"}]}"#).unwrap();
    g.until("readable again", || texts(&g.m.board_items()) == ["back"] && !g.m.board_items().unreadable);
}

#[test]
fn looking_never_writes_and_a_fresh_project_gets_no_notes_folder() {
    let g = G::new();
    g.a.items.set_every(Duration::from_millis(100), Duration::from_millis(100));
    g.a.items.start();
    std::thread::sleep(Duration::from_millis(1200)); // a dozen looks, with a master whose session id is known and no notes folder
    assert!(!g.repo.join(".claude").exists(), "the board made .claude/ in a project that has no notes: {:?}", std::fs::read_dir(&g.repo).unwrap().flatten().map(|e| e.file_name()).collect::<Vec<_>>());
    assert_eq!(g.m.board_items(), BoardItems::default());
    assert_eq!(g.m.items_generation(), 0, "nothing changed, nothing was announced");
    // with a focus and items, looking leaves every file as it was (same size and modification time)
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("items", json!({"action": "add", "text": "ask: q"}));
    g.until("shown", || texts(&g.m.board_items()) == ["q"]);
    let before = tree(&g.notes_dir());
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(before, tree(&g.notes_dir()), "the board only reads");
    // a master that holds no focus (the other one) sees nothing of it: the board follows the master's own focus
    assert_eq!(g.m.board_items().focus.as_deref(), Some("probe-work-sido"));
}

#[test]
fn a_master_with_no_focus_of_its_own_shows_no_items() {
    let g = G::new();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.ok("items", json!({"action": "add", "text": "ask: q"}));
    // the window's master is the OTHER pane: its session holds no focus
    g.m.master.store(g.other.pane, std::sync::atomic::Ordering::SeqCst);
    g.a.items.set_every(Duration::from_millis(100), Duration::from_millis(100));
    g.a.items.start();
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(g.m.board_items(), BoardItems::default(), "{:?}", g.m.board_items());
    // and when it starts its own focus, it shows that one's items only
    let (e1, t1) = g.call_as(&g.other, "master_start", json!({"title": "Second", "new": true}));
    let (e2, t2) = g.call_as(&g.other, "items", json!({"action": "add", "text": "wait: mine"}));
    assert!(!e1 && !e2, "{t1}\n{t2}");
    g.until("its own item", || texts(&g.m.board_items()) == ["mine"]);
    let focus = g.m.board_items().focus.unwrap();
    assert!(focus.starts_with("second"), "{focus}");
}

#[test]
fn a_worker_stopped_with_a_summary_reaches_the_board_at_once_and_a_window_that_starts_later_reads_it_from_the_files() {
    let g = G::new();
    // the periodic look is an hour away: what shows up came from the nudge of the stop
    g.a.items.set_every(Duration::from_secs(3600), Duration::from_secs(3600));
    g.a.items.start();
    g.ok("master_start", json!({"title": "Probe work"}));
    g.until("the focus", || g.m.board_items().focus.is_some());
    g.ok("worker_start", json!({"name": "ana", "cwd": g.repo, "brief": "b"}));
    assert!(g.m.board_items().done.is_empty());
    let t = Instant::now();
    g.ok("worker_stop", json!({"name": "ana", "summary": "Fixed the parser.\nAll tests pass."}));
    g.until("the ended worker shows", || g.m.board_items().done.len() == 1);
    assert!(t.elapsed() < Duration::from_millis(800), "a nudge, not the hour: {:?}", t.elapsed());
    let b = g.m.board_items();
    let d = &b.done[0];
    assert_eq!((d.name.as_str(), d.summary.as_str(), d.how.as_str(), d.status), ("ana", "Fixed the parser.\nAll tests pass.", "stopped", None));
    assert!(d.ended_ms > 1_700_000_000_000, "{d:?}");
    // the record is a file of the focus (like items.json): a window that starts later, or after a restart, reads the same from it
    let fid = b.focus.clone().unwrap();
    let file = g.notes_dir().join("focus").join(&fid).join("done.json");
    assert!(file.is_file(), "{}", file.display());
    let later = ma_master::items_watch::board(&g.a.notes.notes_existing().unwrap(), &fid);
    assert_eq!(later.done, b.done);
    // a garbage file: no ended workers, no panic, and the items are still there
    g.ok("items", json!({"action": "add", "text": "ask: q"}));
    std::fs::write(&file, "{ half a file").unwrap();
    let broken = ma_master::items_watch::board(&g.a.notes.notes_existing().unwrap(), &fid);
    assert!(broken.done.is_empty() && broken.items.len() == 1, "{broken:?}");
}
