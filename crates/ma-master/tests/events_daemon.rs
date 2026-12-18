//! The events lane inside the daemon's real tool layer (ma_master::assemble over real ma-notes): the slots, the real ask_master / report, events and
//! notify_user no longer answered by the stub, and the prompt ledger told about every envelope.
mod ev;
use ev::{fast_cfg, until, texts};
use ma_core::{server, Config, Manager};
use ma_master::events::HEADER;
use ma_master::{assemble, EventsLayer, MasterOpts, NotesAdapter, WorkerCfg};
use ma_proto::tool::{CallCtx, NoTools, Role, ToolLayer};
use ma_proto::SpawnReq;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

fn fake_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_claude_tui.py")
}

#[test]
fn the_daemons_real_layers_deliver_worker_events_questions_and_answer_events_and_notify_user() {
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
    let env = |log: &str, answer: &str| -> BTreeMap<String, String> {
        [
            ("PATH", std::env::var("PATH").unwrap()),
            ("HOME", root.display().to_string()),
            ("FAKE_LOG", root.join(log).display().to_string()),
            ("FAKE_HOOKS", "1".into()),
            ("FAKE_FULL_PROMPT", "1".into()),
            ("FAKE_WORK_S", "1".into()),
            ("FAKE_ANSWER", answer.into()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect()
    };
    let adapter = Arc::new(NotesAdapter::new(m.clone(), &repo).with_claude_cmd(vec!["/usr/bin/false".into()]));
    let events = EventsLayer::new(m.clone(), adapter).with_cfg(fast_cfg());
    let mut opts = MasterOpts::new(&repo, None);
    opts.claude_cmd = Some(vec!["/usr/bin/false".into()]);
    opts.worker_cfg = Some(WorkerCfg {
        words: ma_master::worker_hints::Words::Tool,
        ready_wait: Duration::from_secs(10),
        busy_send_s: 0.0,
        busy_file_s: 0.0,
        home: Some(root.clone()),
        base_env: Some(env("workers.log", "all done")),
        claude: Some(vec!["python3".into(), "-I".into(), fake_path().display().to_string()]),
        ..WorkerCfg::default()
    });
    let a = assemble(m.clone(), opts, events.slots(), Arc::new(NoTools));
    events.attach(&a);
    let ledger = a.ledger.clone();
    let router = Arc::new(a.router);
    server::serve_with(m.clone(), server::bind(&sock).unwrap(), router.clone());
    let master = m
        .spawn(SpawnReq {
            name: "master".into(),
            argv: vec!["python3".into(), "-I".into(), fake_path().display().to_string(), "--settings".into(), m.hook_settings()],
            cwd: root.display().to_string(),
            env: env("master.log", "master saw it"),
            ..SpawnReq::default()
        })
        .unwrap()
        .id;
    m.master.store(master, std::sync::atomic::Ordering::SeqCst);
    events.start();
    let mctx = CallCtx { role: Role::Master, pane: master };
    until("the master pane has its session", || m.pane(master).unwrap().state()["session_id"].is_string() && m.pane(master).unwrap().state()["ui"] == "idle");
    let call = |ctx: &CallCtx, tool: &str, args: Value| {
        let o = router.call(ctx, tool, &args);
        assert!(!o.is_error, "{tool}: {}", o.text);
        o.text
    };
    call(&mctx, "master_start", json!({"title": "web"}));
    call(&mctx, "worker_start", json!({"name": "api", "cwd": repo, "brief": "do it"}));
    let envelopes = || texts(&root.join("master.log")).into_iter().filter(|t| t.starts_with(HEADER)).collect::<Vec<_>>();
    // a new session is told to call master_start through its SessionStart hook (claude's initialUserMessage), never typed: at startup and
    // after /clear (resume and compact only get the RULES_SOURCE context), and only for the master's pane
    let first = |ctx: &CallCtx, source: &str| router.on_hook(ctx, "SessionStart", &json!({"source": source})).and_then(|r| r.stdout);
    let said = first(&mctx, "startup").expect("a fresh master session gets a reply");
    let said: Value = serde_json::from_str(&said).unwrap();
    assert_eq!(said["hookSpecificOutput"]["hookEventName"], "SessionStart");
    let msg = said["hookSpecificOutput"]["initialUserMessage"].as_str().unwrap();
    assert!(msg.starts_with(HEADER) && msg.contains("SESSION\tstartup") && msg.contains("do SESSION:") && msg.contains("master_start"), "{msg}");
    assert!(first(&mctx, "clear").unwrap().contains("SESSION\\tclear"), "/clear starts a session without a focus");
    for source in ["resume", "compact"] {
        let said: Value = serde_json::from_str(&first(&mctx, source).expect("every master session gets the rules statement")).unwrap();
        assert!(said["hookSpecificOutput"]["initialUserMessage"].is_null(), "a session that keeps its context is not told to start ({source})");
        assert!(said["hookSpecificOutput"]["additionalContext"].as_str().unwrap().starts_with("RULES_SOURCE\t"), "{said}");
    }
    let wctx0 = CallCtx { role: Role::Worker, pane: master + 1 };
    assert!(first(&wctx0, "startup").is_none(), "a worker's hook has no reply");
    std::thread::sleep(Duration::from_millis(800));
    assert!(envelopes().iter().all(|t| !t.contains("SESSION")), "nothing was typed into the pane: {:?}", envelopes());
    until("the worker's stop reached the master", || envelopes().iter().any(|t| t.contains("STOPPED\tapi\t")));
    // the real ask_master: files first, then the event
    let meta: Value = serde_json::from_str(&std::fs::read_to_string(repo.join(".claude/session-bridge-notes/workers/api/meta.json")).unwrap()).unwrap();
    let wctx = CallCtx { role: Role::Worker, pane: meta["pane"].as_u64().unwrap() as u32 };
    let t = call(&wctx, "ask_master", json!({"question": "which database? token=abcdef1234567890"}));
    assert!(t.starts_with("ASKED\tapi\t"), "{t}");
    until("the question reached the master", || envelopes().iter().any(|t| t.contains("QUESTION\tapi\twhich database? token=[redacted]")));
    let notes = repo.join(".claude/session-bridge-notes");
    let agents = std::fs::read_dir(notes.join("focus")).unwrap().flatten().map(|e| e.path().join("agents/api.md")).find(|p| p.exists()).expect("agents/api.md");
    assert!(std::fs::read_to_string(agents).unwrap().contains("which database?"), "the durable record is written too");
    // events and notify_user are the real ones now, not the stub
    let t = call(&mctx, "events", json!({}));
    assert!(t.lines().any(|l| l.starts_with("CURSOR\t")) && !t.contains("not implemented"), "{t}");
    assert_eq!(call(&mctx, "notify_user", json!({"text": "hello", "level": "info"})), "NOTIFIED\tinfo");
    assert!(call(&mctx, "master_status", json!({})).lines().any(|l| l.starts_with("EVENTS\t")), "master_status counts the pending events");
    // the prompt ledger heard about every envelope: none of them is something the user typed
    std::thread::sleep(Duration::from_millis(800));
    use ma_guard::PromptLedger;
    let user = ledger.user_prompts(master);
    assert!(user.iter().all(|p| !p.contains("stopped\tapi") && !p.contains("question\tapi")), "an envelope is never the user's word: {user:?}");
    assert!(!envelopes().is_empty());
    events.stop();
    for p in m.panes() {
        let _ = m.kill(p.id, true, true);
    }
}
