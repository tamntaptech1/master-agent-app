//! The skill's own code as the oracle (worker.py + worker_tui.py + bridge-inbox.py, run as python3 -I): the same flow through the
//! Python backend and through the Rust tools must print the same TAG lines, and the text rules must give the same text.
//! Skipped when the skill folder is absent (MA_ORACLE_DIR overrides where it is).
// NOTE: every key, token and password in this file is a made-up fixture that only has the SHAPE of a secret (to test redaction); none is real.
mod common;
use common::*;
use ma_master::worker_redact::redact;
use ma_master::worker_text::{clean_text, echo_hash, guard_text};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::io::Write;

const A: &str = "local_aaaa1111-0000-0000-0000-000000000000";

fn oracle() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var("MA_ORACLE_DIR").unwrap_or_else(|_| "/nonexistent/oracle-dir".into()));
    (d.join("worker.py").is_file() && d.join("worker_tui.py").is_file()).then_some(d)
}

macro_rules! need_oracle {
    () => {
        match oracle() {
            Some(d) => d,
            None => {
                eprintln!("skipped: the skill folder is absent");
                return;
            }
        }
    };
}

fn py(args: &[&str], env: &[(&str, String)], stdin: &str) -> (i32, String) {
    let mut c = Command::new("python3");
    c.arg("-I").args(args).env_clear().stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in env {
        c.env(k, v);
    }
    let mut child = c.spawn().unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let o = child.wait_with_output().unwrap();
    (o.status.code().unwrap_or(-1), format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr)))
}

#[test]
fn redact_clean_guard_and_hash_equal_the_skills() {
    let skill = need_oracle!();
    let corpus: Vec<String> = vec![
        "password=hunter2hunter2", "my password is swordfish", "DB_PASSWORD: abc123", "GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789",
        "Authorization: Bearer abcdefgh12345678", "curl -H \"Authorization: Token abc\" https://x", "run --token abc123 --verbose", "--api-key abc -x",
        "mysql -u root:secret db", "postgres://user:pa55w0rd@host/db", "sk-abcdefghijklmnop1234", "xoxb-1234567890-abcdef", "AKIAABCDEFGHIJKLMNOP",
        "deadbeefdeadbeefdeadbeefdeadbeefdeadbeef", "Zm9vYmFyQmF6MTIzNDU2Nzg5MEFCQ0RFRkdISUpLTE1O", "/usr/local/lib/python3/site-packages/some_package_name/x.py",
        "-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nafter", "-----BEGIN PRIVATE KEY-----\nunterminated\n", "secret is x\nnext line", "plain text with nothing",
        "basic dXNlcjpwYXNz1234", "tokenizer = 5", "ünïcode pass: wörd", "a\tb  token:xyz  c", "ends with newline token=abc\n",
    ].into_iter().map(String::from).collect();
    let cleans: Vec<String> = vec![
        "a\u{1b}[31mred\u{1b}[0m\r\nb\rc\u{7}d\te", "x\u{1b}]0;title\u{7}y", "x\u{1b}]0;title\u{1b}\\y", "\u{85}\u{2028}\u{2029}\u{9b}\u{80}k", "\u{1b}c\u{1b}Mtail", "tab\tand\nnewline\u{b}\u{c}\u{1f}end", "ü ñ 日本 \u{7f}",
    ].into_iter().map(String::from).collect();
    let guards: Vec<String> = vec!["/clear", "  \n!ls", "see /x", "", "\u{a0}/x", "\u{1f}/x"].into_iter().map(String::from).collect();
    let hashes: Vec<String> = vec!["a  b\nc", "<pasted_content id=\"1\">a b c</pasted_content>", "x\u{a0}y\u{2003}z", "q\u{1f}r", "ü"].into_iter().map(String::from).collect();
    let script = r#"
import json, sys, importlib.util
sys.path.insert(0, sys.argv[1]); sys.dont_write_bytecode = True
import worker_util as u, bridge_common as c
data = json.load(sys.stdin)
def guard(t):
    try: return ["ok", u.guard_text(t)]
    except c.BridgeError as e: return ["err", str(e)]
def brief(t): return u.guard_text(t, brief=True)
json.dump({"redact": [u.redact(t) for t in data["redact"]], "clean": [u.clean_text(t) for t in data["clean"]],
           "guard": [guard(t) for t in data["guard"]], "brief": [brief(t) for t in data["guard"]], "hash": [c.echo_hash(t) for t in data["hash"]]}, sys.stdout)
"#;
    let input = json!({"redact": corpus, "clean": cleans, "guard": guards, "hash": hashes}).to_string();
    let (code, out) = py(&["-c", script, skill.to_str().unwrap()], &[("PATH", std::env::var("PATH").unwrap())], &input);
    assert_eq!(code, 0, "{out}");
    let want: Value = serde_json::from_str(&out).unwrap();
    for (i, t) in corpus.iter().enumerate() {
        assert_eq!(redact(t), want["redact"][i].as_str().unwrap(), "redact {t:?}");
    }
    for (i, t) in cleans.iter().enumerate() {
        assert_eq!(clean_text(t), want["clean"][i].as_str().unwrap(), "clean {t:?}");
    }
    for (i, t) in guards.iter().enumerate() {
        let got = match guard_text(t, false, false) {
            Ok(s) => json!(["ok", s]),
            Err(e) => json!(["err", e]),
        };
        assert_eq!(got, want["guard"][i], "guard {t:?}");
        assert_eq!(guard_text(t, false, true).unwrap(), want["brief"][i].as_str().unwrap(), "brief {t:?}");
    }
    for (i, t) in hashes.iter().enumerate() {
        assert_eq!(echo_hash(t), want["hash"][i].as_str().unwrap(), "hash {t:?}");
    }
}

/// What both backends print, without what differs by nature: the pane number, ids, ages, the paths.
fn normal(text: &str, repo: &Path) -> Vec<String> {
    let re_uuid = regex::Regex::new(r"[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}").unwrap();
    let repo = repo.display().to_string();
    let mut rows = vec![];
    for line in text.lines() {
        let line = re_uuid.replace_all(&line.replace(&repo, "<repo>"), "<sid>").into_owned();
        let mut f: Vec<String> = line.split('\t').map(String::from).collect();
        if f[0].starts_with("VIEW") || line.starts_with("do VIEW") || f[0] == "READ" || f[0] == "NOTICE" {
            continue;
        }
        if (f[0] == "STARTED" || f[0] == "CLI_WORKER") && f.len() > 4 {
            f[3] = "<backend>".into();
            f[4] = "<pane>".into();
        }
        if f[0] == "CLI_WORKER" {
            for x in f.iter_mut().filter(|x| x.starts_with("last=")) {
                *x = "last=<n>s".into();
            }
        }
        rows.push(f.join("\t"));
    }
    rows
}

/// worker_tui.py's output for one flow (tests/test_worker_tui.py GOLDEN, with the REMOVED line kept).
fn golden() -> Vec<Vec<String>> {
    let g: Vec<Vec<&str>> = vec![
        vec!["OWNED\tcli_<sid>\tweb-aaaa", "STARTED\tapi\t<sid>\t<backend>\t<pane>"],
        vec!["SENT\tapi"],
        vec!["ERROR\tbusy: worker api is working; wait for its result (`worker.py wait --name api`), or --queue to type it anyway (it joins the running turn: one combined answer); --force when the pane is idle and this is a misdetection"],
        vec!["SENT\tapi"],
        vec!["RESULT\tapi\tdone", "REPORT\tapi\tall done"],
        vec!["CLI_WORKER\tapi\talive\t<backend>\t<pane>\t<repo>\t<sid>\tbusy=no\tlast=<n>s\tacct=default"],
        vec!["ERROR\tworker api is dead: `worker.py resume --name api` continues it"],
        vec!["CLI_WORKER\tapi\tdead\t<backend>\t<pane>\t<repo>\t<sid>\tbusy=no\tlast=<n>s\tacct=default", "PANE_GONE\tapi\tdead"],
        vec!["REMOVED\tcli_<sid>\tweb-aaaa", "WORKER_STOPPED\tapi\t<sid>"],
    ];
    g.into_iter().map(|s| s.into_iter().map(String::from).collect()).collect()
}

fn no_do(rows: Vec<String>) -> Vec<String> {
    rows.into_iter().filter(|r| !r.starts_with("do ")).collect()
}

#[test]
fn the_flow_prints_the_same_tag_lines_as_worker_tui_py_and_the_golden() {
    let skill = need_oracle!();
    let mut h = H::new();
    h.set_env(&[("FAKE_WORK_S", "6")]);
    let root = h.root();
    // -- the Python side: a project of its own, a focus created by focus.py, the same daemon
    let pyrepo = root.join("pyrepo");
    std::fs::create_dir_all(&pyrepo).unwrap();
    let notes = pyrepo.join(".claude/session-bridge-notes");
    let base: Vec<(&str, String)> = vec![
        ("PATH", std::env::var("PATH").unwrap()),
        ("HOME", root.display().to_string()),
        ("BRIDGE_REGISTRY", root.join("bridges.json").display().to_string()),
        ("CLAUDE_CODE_SESSION_ID", "cli-aaaa".into()),
        ("CLAUDE_CODE_HOST_SESSION_ID", A.into()),
        ("CLAUDE_CODE_EXECPATH", "/Users/x/Library/Application Support/Claude/claude-code/1/x/claude".into()),
        ("BRIDGE_TMUX", "/nonexistent/tmux".into()),
        ("BRIDGE_CLAUDE", "/nonexistent/claude".into()),
    ];
    let skill_s = skill.display().to_string();
    let (code, out) = py(&[&format!("{skill_s}/focus.py"), "join", "--notes", notes.to_str().unwrap(), "--title", "web", "--new"], &base, "");
    assert_eq!(code, 0, "{out}");
    assert!(out.contains("CREATED\tweb-aaaa"), "{out}");
    let mut env = base.clone();
    env.retain(|(k, _)| *k != "BRIDGE_CLAUDE");
    for (k, v) in [
        ("MASTER_AGENT_SOCK", h.sock.display().to_string()),
        ("BRIDGE_CLAUDE", format!("python3 -I {}", fake_path().display())),
        ("FAKE_LOG", root.join("py.log").display().to_string()),
        ("FAKE_HOOKS", "1".into()),
        ("FAKE_WORK_S", "6".into()),
        ("FAKE_ANSWER", "all done".into()),
        ("BRIDGE_TMUX_READY_S", "10".into()),
        ("BRIDGE_TMUX_BUSY_S", "0".into()),
        ("BRIDGE_TMUX_FILE_S", "0".into()),
        ("BRIDGE_TMUX_NOFILE_S", "2".into()),
    ] {
        env.push((k, v));
    }
    let worker = |args: &[&str], stdin: &str| -> String {
        let mut a = vec![format!("{skill_s}/worker.py")];
        a.extend(args.iter().map(|s| s.to_string()));
        a.extend(["--notes".into(), notes.display().to_string()]);
        py(&a.iter().map(String::as_str).collect::<Vec<_>>(), &env, stdin).1
    };
    let py_pane = || -> u32 {
        let m: Value = serde_json::from_str(&std::fs::read_to_string(notes.join("workers/api/meta.json")).unwrap()).unwrap();
        m["pane"].as_u64().unwrap() as u32
    };
    let py_state = || h.m.pane(py_pane()).map(|p| p.state()).unwrap_or(json!({}));
    let settled = |s: Value| s["ui"] == "idle" && s["since_ms"].as_u64().unwrap_or(0) > 600;

    let mut want = vec![];
    want.push(worker(&["start", "--name", "api", "--cwd", pyrepo.to_str().unwrap(), "--brief", "-", "--viewer", "none"], "the brief"));
    h.until("py idle", || settled(py_state()));
    want.push(worker(&["send", "--name", "api", "--text", "one"], ""));
    want.push(worker(&["send", "--name", "api", "--text", "two"], ""));
    want.push(worker(&["send", "--name", "api", "--text", "two", "--queue"], ""));
    want.push(worker(&["wait", "--name", "api", "--timeout", "40", "--full"], ""));
    want.push(worker(&["status"], ""));
    h.m.send(py_pane(), None, "/exit".into(), false, true, false).unwrap();
    h.until("py dead", || py_state()["proc"] == "dead");
    want.push(worker(&["send", "--name", "api", "--text", "x"], ""));
    want.push(worker(&["status", "--name", "api"], ""));
    want.push(worker(&["stop", "--name", "api"], ""));

    // -- the Rust side, same steps
    let mut got = vec![];
    got.push(h.start("api", "the brief").join("\n"));
    h.settle("api");
    got.push(h.ok("worker_send", json!({"name": "api", "text": "one"})).join("\n"));
    got.push(h.refused("worker_send", json!({"name": "api", "text": "two"})));
    got.push(h.ok("worker_send", json!({"name": "api", "text": "two", "queue": true})).join("\n"));
    h.settle("api");
    got.push(h.ok("worker_read", json!({"name": "api", "mode": "turn"})).join("\n"));
    got.push(h.layer.status_text(None));
    let pane = h.pane("api");
    h.m.send(pane, None, "/exit".into(), false, true, false).unwrap();
    h.until("rust dead", || h.state("api")["proc"] == "dead");
    got.push(h.refused("worker_send", json!({"name": "api", "text": "x"})));
    got.push(h.layer.status_text(Some("api")));
    got.push(h.ok("worker_stop", json!({"name": "api", "summary": "did the job: all green"})).join("\n"));

    let want_n: Vec<Vec<String>> = want.iter().map(|t| normal(t, &pyrepo)).collect();
    let got_n: Vec<Vec<String>> = got.iter().map(|t| normal(t, &h.repo)).collect();
    // the status commands print no hint lines in the Python parity test either; compare the rest line by line, hints included
    for (i, (w, g)) in want_n.iter().zip(&got_n).enumerate() {
        assert_eq!(g, w, "step {i}: Rust (left) vs worker.py (right)");
    }
    let golden = golden();
    for (i, g) in golden.iter().enumerate() {
        assert_eq!(&no_do(got_n[i].clone()), g, "step {i} against the golden");
    }
}

struct Py {
    skill: String,
    env: Vec<(&'static str, String)>,
    notes: PathBuf,
    repo: PathBuf,
}

impl Py {
    fn new(h: &H, skill: &Path, extra: &[(&'static str, String)]) -> Py {
        let root = h.root();
        let repo = root.join("pyrepo");
        std::fs::create_dir_all(&repo).unwrap();
        let notes = repo.join(".claude/session-bridge-notes");
        let mut env: Vec<(&'static str, String)> = vec![
            ("PATH", std::env::var("PATH").unwrap()),
            ("HOME", root.display().to_string()),
            ("BRIDGE_REGISTRY", root.join("bridges.json").display().to_string()),
            ("CLAUDE_CODE_SESSION_ID", "cli-aaaa".into()),
            ("CLAUDE_CODE_HOST_SESSION_ID", A.into()),
            ("CLAUDE_CODE_EXECPATH", "/Users/x/Library/Application Support/Claude/claude-code/1/x/claude".into()),
            ("BRIDGE_TMUX", "/nonexistent/tmux".into()),
            ("BRIDGE_CLAUDE", "/nonexistent/claude".into()),
        ];
        let skill = skill.display().to_string();
        let (code, out) = py(&[&format!("{skill}/focus.py"), "join", "--notes", notes.to_str().unwrap(), "--title", "web", "--new"], &env, "");
        assert!(code == 0 && out.contains("CREATED\tweb-aaaa"), "{out}");
        env.retain(|(k, _)| *k != "BRIDGE_CLAUDE");
        env.push(("MASTER_AGENT_SOCK", h.sock.display().to_string()));
        env.push(("BRIDGE_CLAUDE", format!("python3 -I {}", fake_path().display())));
        env.push(("FAKE_LOG", root.join("py.log").display().to_string()));
        env.push(("FAKE_HOOKS", "1".into()));
        env.push(("FAKE_WORK_S", "1.5".into()));
        env.push(("FAKE_ANSWER", "all done".into()));
        env.push(("BRIDGE_TMUX_READY_S", "10".into()));
        env.push(("BRIDGE_TMUX_BUSY_S", "0".into()));
        env.push(("BRIDGE_TMUX_FILE_S", "0".into()));
        env.extend(extra.iter().cloned());
        Py { skill, env, notes, repo }
    }

    fn worker(&self, args: &[&str], stdin: &str) -> String {
        let mut a = vec![format!("{}/worker.py", self.skill)];
        a.extend(args.iter().map(|s| s.to_string()));
        a.extend(["--notes".into(), self.notes.display().to_string()]);
        py(&a.iter().map(String::as_str).collect::<Vec<_>>(), &self.env, stdin).1
    }

    fn pane(&self, name: &str) -> u32 {
        let m: Value = serde_json::from_str(&std::fs::read_to_string(self.notes.join(format!("workers/{name}/meta.json"))).unwrap()).unwrap();
        m["pane"].as_u64().unwrap() as u32
    }
}

#[test]
fn a_dialog_a_resume_and_a_history_read_print_what_worker_tui_py_prints() {
    let skill = need_oracle!();
    let mut h = H::new();
    h.set_env(&[("FAKE_MODE", "trust")]);
    let mut p = Py::new(&h, &skill, &[("FAKE_MODE", "trust".into())]);
    let r = p.repo.to_str().unwrap().to_string();
    let mut want = vec![];
    want.push(p.worker(&["start", "--name", "api", "--cwd", &r, "--brief", "-", "--viewer", "none"], "the brief"));
    want.push(p.worker(&["send", "--name", "api", "--text", "x"], ""));
    want.push(p.worker(&["status"], ""));
    let mut got = vec![];
    got.push(h.start("api", "the brief").join("\n"));
    got.push(h.refused("worker_send", json!({"name": "api", "text": "x"})));
    got.push(h.layer.status_text(None));
    // the user answers the dialog in both panes, then the held brief is typed
    for pane in [p.pane("api"), h.pane("api")] {
        let _ = h.m.send(pane, None, "\x1b[B".into(), false, true, false);
    }
    h.until("both idle", || [p.pane("api"), h.pane("api")].iter().all(|x| h.m.pane(*x).map_or(false, |q| q.state()["ui"] == "idle")));
    want.push(p.worker(&["send", "--name", "api", "--buffered"], ""));
    got.push(h.ok("worker_send", json!({"name": "api", "text": "", "buffered": true})).join("\n"));
    h.until("both settled", || [p.pane("api"), h.pane("api")].iter().all(|x| h.m.pane(*x).map_or(false, |q| { let s = q.state(); s["ui"] == "idle" && s["since_ms"].as_u64().unwrap_or(0) > 600 })));
    want.push(p.worker(&["read", "--name", "api", "--history"], ""));
    got.push(h.ok("worker_read", json!({"name": "api", "mode": "history"})).join("\n"));
    want.push(p.worker(&["stop", "--name", "api"], ""));
    got.push(h.ok("worker_stop", json!({"name": "api", "summary": "did the job: all green"})).join("\n"));
    h.set_env(&[("FAKE_MODE", "idle")]);
    p.env.push(("FAKE_MODE", "idle".into()));
    want.push(p.worker(&["resume", "--name", "api", "--brief", "-"], "welcome back"));
    got.push(h.ok("worker_start", json!({"name": "api", "cwd": h.repo, "brief": "welcome back", "resume": true})).join("\n"));
    for (i, (w, g)) in want.iter().zip(&got).enumerate() {
        assert_eq!(normal(g, &h.repo), normal(w, &p.repo), "step {i}: Rust (left) vs worker.py (right)");
    }
}
