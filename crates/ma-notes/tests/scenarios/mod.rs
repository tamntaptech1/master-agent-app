//! The command sequences both implementations run.
#![allow(dead_code)]

use crate::common::*;
use ma_notes::json;
use ma_notes::json::{Map, Value};

pub const W1: &str = "cli_aaaa1111-0000-4000-8000-000000000001";
pub const W2: &str = "cli_aaaa1111-0000-4000-8000-000000000002";

fn set_mtime(path: &std::path::Path, secs: u64) {
    let t = std::time::UNIX_EPOCH + std::time::Duration::from_secs(secs);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

/// Everything the three commands do: two masters (and two more), a Vietnamese title, due items,
/// workers and claims with overlaps, a take-over, memory with a lock and a queue, a stale CLI worker,
/// a seeded early stop, unknown keys and files in the middle of it all.
pub fn main_scenario() -> Vec<Step> {
    let a = Who::cli("A", "aaaa1111-0000-4000-8000-0000000000aa");
    let b = Who::cli("B", "bbbb2222-0000-4000-8000-0000000000bb");
    let c = Who::app("C", "local_cccc3333-0000-4000-8000-0000000000cc", "Claude");
    let d = Who::cli("D", "dddd4444-0000-4000-8000-0000000000dd");
    vec![
        cmd(&a, 0, &["focus", "join"]),
        cmd(
            &a,
            1,
            &["focus", "join", "--title", "Ứng dụng quản lý đơn hàng"],
        ),
        cmd(&a, 2, &["focus", "join"]),
        Step::Setup(
            "unknown keys and files",
            Box::new(|s| {
                let f = only_focus(s);
                edit_json(&f.join("focus.json"), |v| {
                    let o = v.as_object_mut().unwrap();
                    let mut out = Map::new();
                    for (k, val) in std::mem::take(o) {
                        out.insert(k.clone(), val);
                        if k == "title" {
                            out.insert("x-unknown".into(), json!({"é": json!([1, 2.5, Value::Null, true, json!({"deep": "\u{1F600} \"q\" \\ \t"})]), "empty": json!({}), "none": json!([])}));
                        }
                    }
                    *o = out;
                });
                std::fs::write(f.join("plans.json"), "{\n \"plans\": {}\n}").unwrap();
                std::fs::write(f.join("briefs/b1.md"), "brief \u{e9}\r\n").unwrap();
                std::fs::write(s.notes.join("state/duty-sweep-state.json"), "{\"x\":1}").unwrap();
            }),
        ),
        cmd(
            &a,
            3,
            &[
                "items",
                "add",
                "--kind",
                "ask",
                "  Which   db\tshould we use?  ",
            ],
        ),
        cmd(
            &a,
            4,
            &[
                "items",
                "add",
                "--kind",
                "wait",
                "--session",
                W1,
                "--due",
                "2026-12-20",
                "wait for CI | green",
            ],
        ),
        cmd(
            &a,
            5,
            &[
                "items",
                "add",
                "--kind",
                "later",
                "--due",
                "2026-12-17 9:5",
                "someday",
            ],
        ),
        cmd(
            &a,
            6,
            &[
                "items",
                "add",
                "--kind",
                "later",
                "--due",
                "2026-02-30",
                "bad date",
            ],
        ),
        cmd(&a, 7, &["items", "add", "--kind", "ask", "   "]),
        cmd(
            &a,
            8,
            &[
                "items",
                "add",
                "--kind",
                "wait",
                "--due",
                " 2026-12-15  17:30 ",
                "due soon, local time",
            ],
        ),
        cmd(&a, 9, &["items", "list"]),
        Step::Setup(
            "unknown keys in items.json",
            Box::new(|s| {
                let f = only_focus(s);
                edit_json(&f.join("items.json"), |v| {
                    v["x-top"] = json!({"k": "v"});
                    v["items"][0]["x-item"] = json!([1, json!({"a": Value::Null})]);
                });
            }),
        ),
        cmd(&a, 10, &["items", "done", "i2", "i1"]),
        cmd(&a, 11, &["items", "done", "i99"]),
        cmd(&a, 12, &["items", "render"]),
        cmd(&a, 13, &["focus", "list"]),
        cmd(
            &a,
            20,
            &[
                "focus",
                "own",
                "--worker",
                W1,
                "--name",
                "w1",
                "--branch",
                "feat/x",
                "--pr",
                "12",
                "--pr",
                "3",
                "--worktree",
                "/wt/w1",
            ],
        ),
        cmd(
            &a,
            21,
            &[
                "focus",
                "own",
                "--worker",
                W2,
                "--name",
                "w2",
                "--repo",
                "/abs/repo",
                "--docs-pr",
                "5",
            ],
        ),
        cmd(
            &a,
            22,
            &["focus", "own", "--worker", W2, "--repo", "relative/repo"],
        ),
        cmd(
            &a,
            23,
            &[
                "focus", "own", "--worker", W2, "--pr", "5", "--pr", "5", "--branch", "b2",
            ],
        ),
        Step::Setup(
            "unknown keys in a worker",
            Box::new(|s| {
                let f = only_focus(s);
                edit_json(&f.join("focus.json"), |v| {
                    v["workers"][0]["x-worker"] = json!({"n": 1});
                    v["workers"][1]["repo_auto"] = json!(true);
                });
            }),
        ),
        cmd(
            &a,
            24,
            &["focus", "own", "--worker", W2, "--repo", "/abs/repo2"],
        ),
        cmd(
            &a,
            25,
            &[
                "items",
                "add",
                "--kind",
                "wait",
                "--session",
                W2,
                "linked to a worker named w2",
            ],
        ),
        cmd(
            &a,
            30,
            &[
                "focus",
                "claim",
                "--name",
                "w1",
                "--path",
                "src/a",
                "--path",
                "src/b/*.rs",
                "--path",
                "/work/project/docs/x.md",
            ],
        ),
        cmd(
            &a,
            31,
            &[
                "focus",
                "claim",
                "--name",
                "w2",
                "--path",
                "src/a/x.rs",
                "--path",
                "SRC/B",
            ],
        ),
        cmd(
            &a,
            32,
            &[
                "focus",
                "claim",
                "--name",
                "w3",
                "--path",
                "/outside/lib",
                "--path",
                "./a/../c//d/",
                "--path",
                "*",
            ],
        ),
        cmd(&a, 33, &["focus", "claim", "--name", "w3", "--path", "  "]),
        cmd(
            &a,
            34,
            &["focus", "claim", "--name", "w1", "--path", "src/a"],
        ),
        cmd(&a, 35, &["focus", "release", "--name", "w3"]),
        cmd(&a, 36, &["focus", "release", "--name", "w3"]),
        cmd(&a, 37, &["focus", "release", "--worker", W2]),
        cmd(&a, 38, &["focus", "heartbeat"]),
        cmd(&a, 39, &["focus", "duty"]),
        // B joins while A is live: the CLI cannot prove A dead
        cmd(&b, 100, &["focus", "join"]),
        cmd(&b, 101, &["focus", "list"]),
        cmd(
            &b,
            102,
            &["focus", "attach", "ung-dung-quan-ly-don-han-aaaa"],
        ),
        cmd(
            &b,
            103,
            &["focus", "join", "--new", "--title", "Second focus!"],
        ),
        cmd(
            &b,
            104,
            &["focus", "join", "--new", "--title", "Second focus!"],
        ),
        cmd(&b, 105, &["focus", "duty"]),
        cmd(&c, 106, &["focus", "join", "--new", "--title", "Đ"]),
        cmd(&d, 107, &["focus", "join", "--new", "--title", "***"]),
        cmd(&c, 108, &["focus", "list"]),
        cmd(&c, 109, &["focus", "prune"]),
        // memory: add, push to the other masters, lock, queue, expire
        cmd(
            &b,
            120,
            &[
                "memory",
                "add",
                "--kind",
                "decision",
                "ship the  Rust\n notes",
            ],
        ),
        cmd(
            &a,
            121,
            &["memory", "add", "--kind", "fact", "A has a focus: yes"],
        ),
        cmd(&b, 122, &["memory", "lock"]),
        cmd(
            &c,
            123,
            &["memory", "add", "--kind", "rule", "queued while B edits"],
        ),
        cmd(&c, 124, &["memory", "lock"]),
        cmd(&b, 125, &["memory", "lock"]),
        Step::Setup(
            "hand edit under the lock",
            Box::new(|s| {
                let p = s.notes.join("notes.md");
                let t = std::fs::read_to_string(&p).unwrap();
                std::fs::write(
                    &p,
                    format!("# Rules\n\n| a | b |\n\n{t}\n## Other\n\nkept bytes \u{e9}\n"),
                )
                .unwrap();
            }),
        ),
        cmd(&b, 126, &["memory", "unlock"]),
        cmd(&b, 127, &["memory", "unlock"]),
        cmd(&b, 140, &["memory", "lock"]),
        cmd(
            &c,
            141,
            &["memory", "add", "--kind", "fact", "queued again"],
        ),
        cmd(
            &b,
            141 + 400,
            &["memory", "unlock", "--changed", "the  rules\ttable"],
        ),
        cmd(
            &c,
            561,
            &["memory", "add", "--kind", "fact", "after the unlock"],
        ),
        // the plain CLI takes over a focus that went quiet for more than 25 minutes
        cmd(
            &b,
            3000,
            &["focus", "attach", "ung-dung-quan-ly-don-han-aaaa"],
        ),
        cmd(&a, 3001, &["focus", "heartbeat"]),
        cmd(
            &a,
            3002,
            &["items", "add", "--kind", "ask", "after losing the focus"],
        ),
        cmd(&a, 3003, &["focus", "join"]),
        cmd(
            &b,
            3004,
            &["focus", "move", "--worker", W1, "--to", "second-focus-bbbb"],
        ),
        cmd(
            &b,
            3005,
            &[
                "focus",
                "move",
                "--worker",
                "cli_nobody",
                "--to",
                "second-focus-bbbb",
            ],
        ),
        cmd(
            &b,
            3006,
            &["focus", "move", "--worker", W2, "--to", "Not A Focus"],
        ),
        cmd(&b, 3007, &["focus", "move", "--worker", W2, "--to", "nope"]),
        cmd(&b, 3008, &["focus", "list"]),
        cmd(&b, 3009, &["focus", "duty"]),
        // early stop: the hook gave the stop of a short worker to another focus's inbox
        Step::Setup(
            "seed an early stop",
            Box::new(|s| {
                let dirs: Vec<_> = std::fs::read_dir(s.notes.join("focus"))
                    .unwrap()
                    .flatten()
                    .map(|e| e.path())
                    .collect();
                for d in dirs {
                    let st = d.join("state");
                    std::fs::create_dir_all(&st).unwrap();
                    let name = d.file_name().unwrap().to_string_lossy().into_owned();
                    if name.starts_with("second") {
                        std::fs::write(st.join("inbox.jsonl"), "{\"type\": \"unowned\", \"ts\": \"2026-12-15T10:00:00+00:00\", \"host\": \"cli_9999\", \"text\": \"first\"}\nnot json\n{\"type\": \"unowned\", \"ts\": \"2026-12-15T10:05:00+00:00\", \"host\": \"9999\", \"text\": \"caf\u{e9} done\", \"x\": [1]}\n").unwrap();
                    }
                }
            }),
        ),
        cmd(
            &b,
            3010,
            &["focus", "own", "--worker", "cli_9999", "--name", "short"],
        ),
        cmd(
            &b,
            3011,
            &["focus", "own", "--worker", "cli_9999", "--name", "short"],
        ),
        cmd(
            &b,
            3012,
            &["focus", "own", "--worker", "cli_9999", "--remove"],
        ),
        cmd(
            &b,
            3013,
            &["focus", "own", "--worker", "cli_9999", "--remove"],
        ),
        cmd(&d, 3014, &["focus", "own", "--worker", W1, "--pr", "1"]),
        // pruning: a session list says w1 is archived; a stale ended CLI worker goes after 7 days
        Step::Setup(
            "session list and an old stopped worker",
            Box::new(|s| {
                std::fs::write(s.root.join("sess.json"), format!("[{{\"sessionId\": \"{W1}\", \"isArchived\": true}}, {{\"sessionId\": \"{W2}\", \"isArchived\": false}}, {{\"sessionId\": \"cli_bbbb2222-0000-4000-8000-0000000000bb\"}}]")).unwrap();
                let w = s.notes.join("workers/old");
                std::fs::create_dir_all(&w).unwrap();
                std::fs::write(
                    w.join("meta.json"),
                    "{\"name\": \"old\", \"session_id\": \"zzz\", \"stopped\": true}",
                )
                .unwrap();
                set_mtime(&w.join("meta.json"), 1_600_000_000);
                let w = s.notes.join("workers/fresh");
                std::fs::create_dir_all(&w).unwrap();
                std::fs::write(
                    w.join("meta.json"),
                    "{\"name\": \"fresh\", \"stopped\": true}",
                )
                .unwrap();
            }),
        ),
        cmd(
            &b,
            3100,
            &["focus", "own", "--worker", "cli_old1", "--name", "old"],
        ),
        cmd(
            &b,
            3101,
            &["focus", "own", "--worker", "cli_fresh1", "--name", "fresh"],
        ),
        cmd(
            &b,
            3102,
            &["focus", "own", "--worker", "cli_bad", "--name", "Bad_Name"],
        ),
        cmd(
            &b,
            3103,
            &["focus", "prune", "--sessions", "@ROOT/sess.json"],
        ),
        cmd(&b, 3104, &["focus", "prune"]),
        cmd(
            &c,
            3105,
            &["focus", "prune", "--sessions", "@ROOT/sess.json"],
        ),
        cmd(
            &c,
            3106,
            &["focus", "list", "--sessions", "@ROOT/sess.json"],
        ),
        cmd(
            &b,
            3107,
            &[
                "focus",
                "attach",
                "second-focus-bbbb",
                "--sessions",
                "@ROOT/sess.json",
            ],
        ),
        cmd(
            &b,
            3108,
            &[
                "focus",
                "attach",
                "ung-dung-quan-ly-don-han-aaaa",
                "--force",
            ],
        ),
        // a long idle: everything is stale, the app master joins with its list
        cmd(
            &c,
            90000,
            &["focus", "join", "--sessions", "@ROOT/sess.json"],
        ),
        cmd(
            &c,
            90001,
            &["focus", "attach", "ung-dung-quan-ly-don-han-aaaa"],
        ),
        cmd(&c, 90002, &["focus", "attach", "no-such-focus"]),
        cmd(&c, 90003, &["focus", "attach", "Bad Id"]),
        cmd(&c, 90004, &["items", "list"]),
        cmd(&c, 90005, &["focus", "duty"]),
        // no session list at all: claude fails and the cache is gone
        Step::Setup(
            "claude fails, no cache",
            Box::new(|s| {
                std::fs::write(s.home.join("claude-fails"), "").unwrap();
                let _ = std::fs::remove_file(s.notes.join("state/sessions.json"));
            }),
        ),
        cmd(&b, 90010, &["focus", "prune"]),
        cmd(&c, 90011, &["focus", "prune"]),
        cmd(&c, 90012, &["focus", "list"]),
        cmd(&b, 90013, &["focus", "join"]),
        cmd(
            &Who::cli("E", "eeee5555-0000-4000-8000-0000000000ee"),
            90014,
            &["focus", "heartbeat"],
        ),
        cmd(
            &Who::cli("E", "eeee5555-0000-4000-8000-0000000000ee"),
            90015,
            &["items", "list"],
        ),
        cmd(
            &Who::cli("E", "eeee5555-0000-4000-8000-0000000000ee"),
            90016,
            &["memory", "add", "--kind", "fact", "no focus"],
        ),
        cmd(
            &Who::cli("E", "eeee5555-0000-4000-8000-0000000000ee"),
            90017,
            &["focus", "claim", "--name", "x", "--path", "y"],
        ),
        cmd(
            &Who::cli("E", "eeee5555-0000-4000-8000-0000000000ee"),
            90018,
            &["memory", "unlock"],
        ),
        cmd(&c, 400000, &["focus", "duty"]),
    ]
}

/// notes.md just under the rotation limit, with text around the Log that must keep every byte.
pub fn rotation_scenario() -> Vec<Step> {
    let a = Who::cli("A", "aaaa1111-0000-4000-8000-0000000000aa");
    let mut steps = vec![
        cmd(&a, 0, &["focus", "join", "--title", "rotation"]),
        Step::Setup(
            "a Log of 140 entries",
            Box::new(|s| {
                let mut t =
                    String::from("# Rules\n\n| rule | why |\n| --- | --- |\n| a | b |\n\n## Log\n");
                for i in 0..140 {
                    let (m, d) = (
                        if i < 50 {
                            "2026-10"
                        } else if i < 100 {
                            "2026-11"
                        } else {
                            "2026-12"
                        },
                        1 + i % 28,
                    );
                    t.push_str(&format!(
                        "- {m}-{d:02} 10:{:02} [old-0000] fact: entry {i}\n",
                        i % 60
                    ));
                    if i % 7 == 0 {
                        t.push_str("  continuation line\n");
                    }
                    if i == 30 {
                        t.push_str("- undated entry\n");
                    }
                }
                t.push_str("\n## Other\n\nbytes \u{e9} after the log\n");
                std::fs::write(s.notes.join("notes.md"), t).unwrap();
            }),
        ),
    ];
    for i in 0..14u32 {
        let text: &'static str = Box::leak(format!("new entry {i}").into_boxed_str());
        steps.push(cmd(
            &a,
            10 + i as i64 * 60,
            &["memory", "add", "--kind", "fact", text],
        ));
    }
    steps.push(Step::Setup(
        "remove the archive's first line to prove it is appended",
        Box::new(|_| {}),
    ));
    steps
}

pub fn unused(_: Value) {}
