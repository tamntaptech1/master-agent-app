//! `join` (master_start without arguments) lists only the focuses of the master's own folder; attaching by id is not scoped.
use ma_notes::{Me, Notes, SessionsArg};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

struct Sb {
    _t: tempfile::TempDir,
    /// two project folders; the notes store sits in B (as in a store shared by masters of two folders)
    a: PathBuf,
    b: PathBuf,
    store: PathBuf,
    home: PathBuf,
}

fn sb() -> Sb {
    let t = tempfile::tempdir().unwrap();
    let root = std::fs::canonicalize(t.path()).unwrap();
    let (a, b, home) = (root.join("a"), root.join("b"), root.join("home"));
    for d in [&a, &b, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let store = b.join(".claude/session-bridge-notes");
    std::fs::create_dir_all(store.join("focus")).unwrap();
    std::fs::write(store.join("config.json"), json!({"repo": b}).to_string()).unwrap();
    Sb { _t: t, a, b, store, home }
}

impl Sb {
    /// The notes store as a master working in `folder` sees it.
    fn notes(&self, folder: &Path) -> Notes {
        let mut n = Notes::open_or_create(self.store.to_str().unwrap()).unwrap().with_folder(folder);
        n.home = self.home.clone();
        n
    }

    /// The store seen by the skill's CLI: no folder, nothing scoped.
    fn unscoped(&self) -> Notes {
        let mut n = Notes::open_or_create(self.store.to_str().unwrap()).unwrap();
        n.home = self.home.clone();
        n
    }

    fn rec(&self, id: &str) -> PathBuf {
        self.store.join("focus").join(id).join("focus.json")
    }

    /// A focus nobody holds and with a worker: join says ASK for it.
    fn orphan(&self, id: &str, session: &str) {
        std::fs::create_dir_all(self.store.join("focus").join(id)).unwrap();
        let rec = json!({"id": id, "title": id, "session": null,
            "past_sessions": [{"host": format!("cli_{session}"), "cli": session, "app": "unknown", "attached": "2026-12-16T07:16:23+00:00", "heartbeat": "2026-12-16T07:20:00+00:00"}],
            "workers": [{"id": "cli_w", "name": "w"}], "claims": []});
        std::fs::write(self.rec(id), rec.to_string()).unwrap();
    }

    fn transcript(&self, session: &str, cwd: &Path) {
        let dir = self.home.join(".claude/projects/slug");
        std::fs::create_dir_all(&dir).unwrap();
        let lines = format!("{}\n{}\n", json!({"type": "summary"}), json!({"type": "user", "cwd": cwd}));
        std::fs::write(dir.join(format!("{session}.jsonl")), lines).unwrap();
    }
}

fn me(session: &str) -> Me {
    Me::new(&format!("cli_{session}"), session, "unknown")
}

fn join(n: &Notes, who: &Me) -> Vec<String> {
    n.join(who, None, false, &SessionsArg::Rows(vec![])).unwrap()
}

fn focus_ids(lines: &[String]) -> Vec<String> {
    lines.iter().filter(|l| l.starts_with("FOCUS\t")).map(|l| l.split('\t').nth(1).unwrap().to_string()).collect()
}

fn ask(lines: &[String]) -> String {
    lines.iter().find(|l| l.starts_with("ASK\t")).map(|l| l.split('\t').nth(1).unwrap().to_string()).unwrap_or_default()
}

const SID_A: &str = "aaaaaaaa-0000-4000-8000-000000000001";
const SID_B: &str = "bbbbbbbb-0000-4000-8000-000000000002";
const SID_A2: &str = "aaaaaaaa-0000-4000-8000-000000000003";
const SID_B2: &str = "bbbbbbbb-0000-4000-8000-000000000004";

/// Two folders share one store: a master in one folder is not shown (nor offered with ASK) the other's focus.
#[test]
fn master_start_lists_only_the_focuses_of_its_own_folder() {
    let s = sb();
    let rows = SessionsArg::Rows(vec![]);
    let la = s.notes(&s.a).start(&me(SID_A), Some("Alpha"), false, None, &rows).unwrap();
    let lb = s.notes(&s.b).start(&me(SID_B), Some("Beta"), false, None, &rows).unwrap();
    let (alpha, beta) = (la[0].split('\t').nth(1).unwrap().to_string(), lb[0].split('\t').nth(1).unwrap().to_string());
    let on_disk: Value = serde_json::from_str(&std::fs::read_to_string(s.rec(&alpha)).unwrap()).unwrap();
    assert_eq!(on_disk["folder"], json!(s.a), "a new focus records its folder");

    // both masters leave; their focuses keep a worker, so a new master is asked about them
    for id in [&alpha, &beta] {
        let mut v: Value = serde_json::from_str(&std::fs::read_to_string(s.rec(id)).unwrap()).unwrap();
        v["session"] = Value::Null;
        v["workers"] = json!([{"id": "cli_w", "name": "w"}]);
        std::fs::write(s.rec(id), v.to_string()).unwrap();
    }

    let from_b = join(&s.notes(&s.b), &me(SID_B2));
    assert_eq!(focus_ids(&from_b), [beta.clone()], "{from_b:?}");
    assert_eq!(ask(&from_b), beta, "{from_b:?}");
    let from_a = join(&s.notes(&s.a), &me(SID_A2));
    assert_eq!(focus_ids(&from_a), [alpha.clone()], "{from_a:?}");
    assert_eq!(ask(&from_a), alpha, "{from_a:?}");
    assert!(!from_a.concat().contains(&beta) && !from_b.concat().contains(&alpha));

    let all = join(&s.unscoped(), &me(SID_B2));
    assert_eq!(focus_ids(&all).len(), 2, "without a folder (the skill's CLI) nothing is scoped: {all:?}");

    // only the listing is scoped: a focus of the other folder can still be attached by id
    let l = s.notes(&s.b).attach(&me(SID_B2), &alpha, false, &rows).unwrap();
    assert!(l[0].starts_with(&format!("ATTACHED\t{alpha}\t")), "{l:?}");
}

/// A focus from before folders were recorded: it belongs where its master sessions ran (the cwd in their transcripts).
#[test]
fn focus_without_a_folder_belongs_where_its_master_session_ran() {
    let s = sb();
    s.orphan("old-a", SID_A);
    s.orphan("old-b", SID_B);
    s.transcript(SID_A, &s.a);
    s.transcript(SID_B, &s.b);
    let from_a = join(&s.notes(&s.a), &me(SID_A2));
    assert_eq!((focus_ids(&from_a), ask(&from_a)), (vec!["old-a".to_string()], "old-a".to_string()), "{from_a:?}");
    let from_b = join(&s.notes(&s.b), &me(SID_B2));
    assert_eq!((focus_ids(&from_b), ask(&from_b)), (vec!["old-b".to_string()], "old-b".to_string()), "{from_b:?}");
}

/// No folder and no transcript to read: the focus belongs to the folder that holds the notes (config.json repo).
#[test]
fn focus_without_a_folder_or_transcript_belongs_to_the_folder_holding_the_notes() {
    let s = sb();
    s.orphan("old", SID_A);
    let from_b = join(&s.notes(&s.b), &me(SID_B2));
    assert_eq!(focus_ids(&from_b), ["old".to_string()], "{from_b:?}");
    let from_a = join(&s.notes(&s.a), &me(SID_A2));
    assert!(focus_ids(&from_a).is_empty() && ask(&from_a).is_empty(), "{from_a:?}");
}
