//! The notes folder this project really runs on, COPIED into a temp dir (the original is only read).
//! Never prints a file's content: a mismatch says where, not what.
mod common;

use common::*;
use ma_notes::pyjson;
use std::path::{Path, PathBuf};

const REAL: &str = "/home/user/projects/app/.claude/session-bridge-notes";

fn real() -> Option<PathBuf> {
    let p = PathBuf::from(std::env::var("MA_REAL_NOTES").unwrap_or_else(|_| REAL.into()));
    p.join("config.json").is_file().then_some(p)
}

fn all_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap().flatten() {
        let p = e.path();
        if p.is_dir() {
            all_files(&p, out);
        } else {
            out.push(p);
        }
    }
}

/// A copy of the real notes without the transient files of running agents' locks.
fn copy_real(from: &Path, to: &Path) {
    let _ = std::fs::remove_dir_all(to);
    copy_dir(from, to);
}

/// Every focus.json, items.json, config.json, sessions.json and plans.json the skill wrote loads and
/// writes back to the very same bytes, unknown keys and all.
#[test]
fn real_notes_files_round_trip_byte_stable() {
    let Some(src) = real() else {
        eprintln!("SKIPPED: the real notes folder is not on this machine");
        return;
    };
    let sb = Sandbox::new();
    let copy = sb.root.join("real");
    copy_real(&src, &copy);
    let mut files = vec![];
    all_files(&copy, &mut files);
    let (mut checked, mut other_json) = (0, 0);
    for f in files {
        let name = f.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".json") {
            continue;
        }
        let bytes = std::fs::read(&f).unwrap();
        let v = pyjson::load_json(&f).unwrap().expect("exists");
        let dumped = pyjson::dump_indent1(&v);
        if matches!(
            name.as_str(),
            "focus.json" | "items.json" | "config.json" | "sessions.json" | "plans.json"
        ) {
            assert!(
                dumped.as_bytes() == bytes.as_slice(),
                "{} does not round trip byte stable (first difference at byte {})",
                f.strip_prefix(&copy).unwrap().display(),
                dumped
                    .bytes()
                    .zip(bytes.iter())
                    .take_while(|(a, b)| a == *b)
                    .count()
            );
            checked += 1;
        } else if dumped.as_bytes() != bytes.as_slice() {
            other_json += 1; // written by the skill's other scripts in their own layout (compact, ...): not ours to rewrite
        }
    }
    assert!(
        checked >= 4,
        "found only {checked} files the skill writes with write_json"
    );
    eprintln!("round trip: {checked} files byte stable; {other_json} other JSON files in another layout (left alone)");
}

/// Python and this crate run the same commands on two copies of the real notes (as the real master of its
/// focus): same output, same files, and the files this crate does not own stay as they were.
#[test]
fn oracle_real_notes_commands_match_python() {
    let skill = need_skill!();
    let Some(src) = real() else {
        eprintln!("SKIPPED: the real notes folder is not on this machine");
        return;
    };
    // Who holds a focus there, and when it last beat: the clock starts a minute after.
    let focus_files: Vec<PathBuf> = {
        let mut v = vec![];
        all_files(&src.join("focus"), &mut v);
        v.into_iter()
            .filter(|p| p.file_name().unwrap() == "focus.json")
            .collect()
    };
    let mut holder = None;
    let mut latest = 0i64;
    for f in &focus_files {
        let v = pyjson::load_json(f).unwrap().unwrap();
        for s in [
            v.get("session").cloned().unwrap_or_default(),
            serde_json::json!(null),
        ] {
            if let Some(h) = s.get("host").and_then(|h| h.as_str()) {
                let beat = ma_notes::clock::parse_iso(s["heartbeat"].as_str().unwrap_or(""))
                    .unwrap_or(0.0) as i64;
                if holder.is_none() || beat > latest {
                    latest = beat;
                    holder = Some(h.to_string());
                }
            }
        }
    }
    let holder = holder.expect("a focus with a session in the real notes");
    let id: &'static str = Box::leak(
        holder
            .strip_prefix("cli_")
            .expect("the real master is a CLI session")
            .to_string()
            .into_boxed_str(),
    );
    let me = Who::cli("real", id);
    let now = latest - T0 + 60; // the fake clock = last heartbeat + 1 minute
                                // One snapshot of the (live) real folder, copied into both sides: they start identical.
    let staging = std::sync::Arc::new(std::sync::Mutex::new(None::<tempfile::TempDir>));
    let staged = staging.clone();
    let src2 = src.clone();
    let steps = vec![
        Step::Setup(
            "copy the real notes",
            Box::new(move |s| {
                let mut g = staged.lock().unwrap();
                let dir = g.get_or_insert_with(|| {
                    let d = tempfile::tempdir().unwrap();
                    copy_dir(&src2, &d.path().join("snap"));
                    d
                });
                copy_real(&dir.path().join("snap"), &s.notes);
            }),
        ),
        cmd(&me, now, &["focus", "join"]),
        cmd(&me, now + 1, &["focus", "list"]),
        cmd(&me, now + 2, &["focus", "duty"]),
        cmd(&me, now + 3, &["focus", "heartbeat"]),
        cmd(&me, now + 4, &["items", "render"]),
        cmd(
            &me,
            now + 5,
            &[
                "items",
                "add",
                "--kind",
                "later",
                "--due",
                "2027-01-02 08:00",
                "Café | test item",
            ],
        ),
        cmd(&me, now + 6, &["items", "list"]),
        cmd(
            &me,
            now + 7,
            &["memory", "add", "--kind", "fact", "differential test entry"],
        ),
        cmd(&me, now + 8, &["memory", "lock"]),
        cmd(&me, now + 9, &["memory", "unlock", "--changed", "x"]),
        cmd(
            &me,
            now + 10,
            &[
                "focus", "claim", "--name", "diff-w", "--path", "src/x", "--path", "src/*",
            ],
        ),
        cmd(
            &me,
            now + 11,
            &["focus", "claim", "--name", "diff-w2", "--path", "src/x/y"],
        ),
        cmd(&me, now + 12, &["focus", "release", "--name", "diff-w"]),
        cmd(&me, now + 13, &["focus", "release", "--name", "diff-w2"]),
        cmd(
            &me,
            now + 14,
            &[
                "focus",
                "own",
                "--worker",
                "cli_diff-0001",
                "--name",
                "diff-w",
                "--pr",
                "7",
            ],
        ),
        cmd(
            &me,
            now + 15,
            &["focus", "own", "--worker", "cli_diff-0001", "--remove"],
        ),
        cmd(&me, now + 16, &["focus", "prune"]),
        cmd(&me, now + 17, &["items", "done", "i999"]),
    ];
    let rec = run_both_opts(&skill, &steps, true);
    assert_eq!(rec.steps.len(), 18);
    // what the commands do not own is untouched: byte equal to the snapshot
    let snap = staging.lock().unwrap();
    let before = tree_text_of(&snap.as_ref().unwrap().path().join("snap"));
    for (k, v) in before.iter().filter(|(k, _)| {
        k.starts_with("workers/")
            || k.contains("/briefs/")
            || k.ends_with("plans.json")
            || k.starts_with("state/user-msg/")
    }) {
        assert!(
            rec.tree.get(k).map(|a| a == v).unwrap_or(false),
            "file {k} the commands do not own changed"
        );
    }
    assert!(
        before.keys().any(|k| k.ends_with("plans.json")),
        "the real notes have an unknown file (plans.json) to preserve"
    );
}

fn tree_text_of(root: &Path) -> std::collections::BTreeMap<String, String> {
    tree(root)
        .into_iter()
        .map(|(k, v)| (k, String::from_utf8_lossy(&v).into_owned()))
        .collect()
}
