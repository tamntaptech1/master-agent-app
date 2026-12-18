//! The master's own notes through the daemon's real tool layer (ma_master::assemble over real ma-notes): what it writes with `memory` is no
//! event (the real focus id is the [tag] of the line), a line another session writes is one MEMORY event that waits instead of starting a turn.
mod ev;
use ev::{fast_cfg, texts, until};
use ma_core::{server, Config, Manager};
use ma_master::events::HEADER;
use ma_master::{assemble, EventsLayer, MasterOpts, NotesAdapter};
use ma_proto::tool::{CallCtx, NoTools, Role, ToolLayer};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn the_masters_memory_add_and_edit_are_no_events_and_another_sessions_note_is_one_that_waits() {
    std::env::set_var("GIT_CONFIG_GLOBAL", "/dev/null");
    std::env::set_var("GIT_CONFIG_SYSTEM", "/dev/null");
    let dir = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    let hook = root.join("hook");
    std::fs::copy(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_hook.py"), &hook).unwrap();
    std::fs::set_permissions(&hook, std::fs::Permissions::from_mode(0o755)).unwrap();
    let repo = root.join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&repo).status().unwrap().success());
    let sock = root.join("s.sock");
    let m = Manager::new(Config { exe: hook, sock: Some(sock.clone()), paste_pause_ms: 150, ..Config::default() });
    let env: BTreeMap<String, String> = [
        ("PATH", std::env::var("PATH").unwrap()),
        ("HOME", root.display().to_string()),
        ("FAKE_LOG", root.join("master.log").display().to_string()),
        ("FAKE_HOOKS", "1".into()),
        ("FAKE_FULL_PROMPT", "1".into()),
        ("FAKE_WORK_S", "1".into()),
        ("FAKE_ANSWER", "master saw it".into()),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    let adapter = Arc::new(NotesAdapter::new(m.clone(), &repo).with_claude_cmd(vec!["/usr/bin/false".into()]));
    let events = EventsLayer::new(m.clone(), adapter).with_cfg(fast_cfg());
    let mut opts = MasterOpts::new(&repo, None);
    opts.claude_cmd = Some(vec!["/usr/bin/false".into()]);
    let a = assemble(m.clone(), opts, events.slots(), Arc::new(NoTools));
    events.attach(&a);
    let router = Arc::new(a.router);
    server::serve_with(m.clone(), server::bind(&sock).unwrap(), router.clone());
    let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude_tui.py");
    let master = m
        .spawn(SpawnReq {
            name: "master".into(),
            argv: vec!["python3".into(), "-I".into(), fake.display().to_string(), "--settings".into(), m.hook_settings()],
            cwd: root.display().to_string(),
            env,
            ..SpawnReq::default()
        })
        .unwrap()
        .id;
    m.master.store(master, std::sync::atomic::Ordering::SeqCst);
    let mctx = CallCtx { role: Role::Master, pane: master };
    until("the master pane has its session", || m.pane(master).unwrap().state()["session_id"].is_string() && m.pane(master).unwrap().state()["ui"] == "idle");
    let call = |tool: &str, args: Value| {
        let o = router.call(&mctx, tool, &args);
        assert!(!o.is_error, "{tool}: {}", o.text);
        o.text
    };
    let started = call("master_start", json!({"title": "web"}));
    // (the watch of the notes takes its baseline at its first look once the master has a session: started before master_start has written notes.md, it
    // would take the empty file as the baseline and tell the new file's "## Log" as a MEMORY event of someone else's)
    events.start();
    let notes = repo.join(".claude/session-bridge-notes/notes.md");
    let sleep_mtime = || std::thread::sleep(Duration::from_millis(1100)); // the mtime has a resolution
    let master_got = || texts(&root.join("master.log"));
    sleep_mtime();
    events.bus(); // the notes folder exists now: the first look of the watch is the baseline
    std::thread::sleep(Duration::from_millis(700));
    // the master's own words
    let t = call("memory", json!({"action": "add", "text": "fact: the master wrote this"}));
    assert!(t.contains("the master wrote this"), "{t}");
    sleep_mtime();
    call("memory", json!({"action": "edit", "old": "the master wrote this", "new": "the master wrote this, edited"}));
    std::thread::sleep(Duration::from_millis(1500));
    assert!(std::fs::read_to_string(&notes).unwrap().contains("the master wrote this, edited"), "{started}");
    assert!(events.bus().since(0).iter().all(|e| e.tag != "MEMORY"), "the master knows what it wrote: {:?}", events.bus().since(0));
    assert!(!master_got().iter().any(|t| t.contains("MEMORY")), "no turn for it: {:?}", master_got());
    // another session's line (its focus is another [tag]): one event, held
    sleep_mtime();
    let mut text = std::fs::read_to_string(&notes).unwrap();
    text.push_str("- 2026-12-18 11:36 [api-bbbb] fact: another session wrote this\n");
    std::fs::write(&notes, text).unwrap();
    until("MEMORY", || events.bus().since(0).iter().any(|e| e.tag == "MEMORY"));
    std::thread::sleep(Duration::from_millis(2000));
    let mem: Vec<_> = events.bus().since(0).into_iter().filter(|e| e.tag == "MEMORY").collect();
    assert_eq!(mem.len(), 1, "{mem:?}");
    assert!(mem[0].fields[2].contains("another session wrote this"), "{mem:?}");
    // held: the only message the window types is the new session's SESSION ask (which then carries the note), never a turn for the note alone
    assert!(master_got().iter().filter(|t| t.starts_with(HEADER)).all(|t| t.contains("SESSION\t")), "never a lone turn: {:?}", master_got());
    assert_eq!(events.pending_count(), usize::from(!master_got().iter().any(|t| t.contains("MEMORY\t"))));
    events.stop();
    for p in m.panes() {
        let _ = m.kill(p.id, true, true);
    }
}
