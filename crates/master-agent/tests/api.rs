//! Core + control socket against a fake claude (tests/fake_claude.py) in a real PTY.
use ma_core::{server, Config, Manager};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

static N: AtomicU32 = AtomicU32::new(0);

struct H {
    m: Arc<Manager>,
    dir: PathBuf,
    sock: PathBuf,
    hook_settings: String,
}

impl H {
    fn new() -> H {
        let dir = PathBuf::from(format!("/tmp/ma-t-{}-{}", std::process::id(), N.fetch_add(1, Ordering::SeqCst)));
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("s.sock");
        let cfg = Config {
            exe: PathBuf::from(env!("CARGO_BIN_EXE_master-agent")),
            sock: Some(sock.clone()),
            token: Some("tok".into()),
            paste_pause_ms: 150,
            ..Config::default()
        };
        let m = Manager::new(cfg);
        server::serve(m.clone(), server::bind(&sock).unwrap());
        let hook_settings = m.hook_settings();
        H { m, dir, sock, hook_settings }
    }

    fn client(&self) -> C {
        let s = UnixStream::connect(&self.sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let mut c = C { r: BufReader::new(s.try_clone().unwrap()), w: s };
        let r = c.call(json!({"op": "hello", "proto": 1, "token": "tok"}));
        assert_eq!(r["ok"], true, "{r}");
        c
    }

    fn file(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    fn pane(&self, p: u64) -> Arc<ma_core::pane::Pane> {
        self.m.pane(p as u32).unwrap()
    }

    /// spawn request for the fake claude; extra env as pairs
    fn fake(&self, name: &str, mode: &str, hooks: bool, env: &[(&str, &str)]) -> Value {
        let fake = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake_claude.py");
        let mut argv = vec!["python3".to_string(), "-I".into(), fake.display().to_string()];
        let mut e = json!({
            "PATH": std::env::var("PATH").unwrap(), "HOME": std::env::var("HOME").unwrap(),
            "FAKE_LOG": self.file(&format!("{name}.log")), "FAKE_RAW": self.file(&format!("{name}.raw")),
            "FAKE_MODE": mode, "CLAUDE_CONFIG_DIR": "/tmp/ma-test-config", "TERM_PROGRAM": "iTerm.app",
        });
        if hooks {
            e["FAKE_HOOKS"] = json!("1");
            argv.push("--settings".into());
            argv.push(self.hook_settings.clone());
        }
        for (k, v) in env {
            e[*k] = json!(v);
        }
        json!({"op": "spawn", "name": name, "argv": argv, "cwd": self.dir, "env": e})
    }

    fn log(&self, name: &str) -> Vec<Value> {
        std::fs::read_to_string(self.file(&format!("{name}.log"))).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
    }
    fn raw(&self, name: &str) -> Vec<u8> {
        std::fs::read(self.file(&format!("{name}.raw"))).unwrap_or_default()
    }
}

impl Drop for H {
    fn drop(&mut self) {
        for p in self.m.panes() {
            let _ = self.m.kill(p.id, true, true);
        }
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct C {
    r: BufReader<UnixStream>,
    w: UnixStream,
}

impl C {
    fn call(&mut self, mut req: Value) -> Value {
        req["id"] = json!(1);
        writeln!(self.w, "{req}").unwrap();
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }
    fn state(&mut self, pane: u64) -> Value {
        self.call(json!({"op": "state", "pane": pane}))
    }
    fn wait(&mut self, pane: u64, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let s = self.state(pane);
            if pred(&s) {
                return s;
            }
            if Instant::now() > end {
                let screen = self.call(json!({"op": "screen", "pane": pane, "lines": 50}));
                let rows: Vec<&str> = screen["rows"].as_array().map(|r| r.iter().map(|x| x.as_str().unwrap_or("")).collect()).unwrap_or_default();
                panic!("timeout waiting for {what}; state {s}\nscreen:\n{}", rows.join("\n"));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
    fn idle(&mut self, pane: u64) -> Value {
        self.wait(pane, "ui idle", |s| s["proc"] == "alive" && s["ui"] == "idle")
    }
    fn spawn(&mut self, req: Value) -> u64 {
        let r = self.call(req);
        assert_eq!(r["ok"], true, "{r}");
        r["pane"].as_u64().unwrap()
    }
}

#[test]
fn spawn_send_ack() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", true, &[("FAKE_WORK_S", "1")]));
    let s = c.idle(p);
    assert_eq!(s["draft"], false);
    assert_eq!(s["signals"]["s1_busy"], false);
    let r = c.call(json!({"op": "send", "pane": p, "msg_id": "m1", "text": "hello world"}));
    assert_eq!(r["ok"], true, "{r}");
    // the hook process and the screen race to be first: both prove the turn started
    assert!(r["ack"] == "hook" || r["ack"] == "screen", "{r}");
    let s = c.wait(p, "hook seen", |s| s["signals"]["submits"] == 1);
    assert_eq!(s["ui"], "busy");
    assert!(s["session_id"].as_str().unwrap().starts_with("00000000-0000"), "session id comes from the hook payload: {s}");
    let s = c.wait(p, "turn end", |s| s["signals"]["stops"] == 1 && s["ui"] == "idle");
    assert_eq!(s["signals"]["submits"], 1);
    // a retry of the same msg_id types nothing
    let again = c.call(json!({"op": "send", "pane": p, "msg_id": "m1", "text": "hello world"}));
    assert_eq!(again["delivered"], true);
    std::thread::sleep(Duration::from_millis(300));
    let log = h.log("w");
    assert_eq!(log.len(), 1, "{log:?}");
    assert_eq!(log[0]["text"], "hello world");
}

#[test]
fn busy_rejects_send() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", true, &[("FAKE_WORK_S", "3")]));
    c.idle(p);
    assert_eq!(c.call(json!({"op": "send", "pane": p, "text": "first"}))["ok"], true);
    let r = c.call(json!({"op": "send", "pane": p, "text": "second"}));
    assert_eq!((r["ok"].clone(), r["code"].clone()), (json!(false), json!("busy")), "{r}");
    assert_eq!(h.log("w").len(), 1, "a refused send types nothing");
    let q = c.call(json!({"op": "send", "pane": p, "text": "queued", "queue": true}));
    assert_eq!(q["ok"], true, "queue sends it anyway: {q}");
    assert!(q["ack"] == "box" || q["ack"] == "hook", "already busy: the screen proves nothing, a hook or the emptied input box does: {q}");
    let end = Instant::now() + Duration::from_secs(3);
    while h.log("w").len() < 2 && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(h.log("w").len(), 2);
}

#[test]
fn dialog_never_typed() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "trust", true, &[]));
    let s = c.wait(p, "trust dialog", |s| s["ui"] == "trust");
    assert_eq!(s["proc"], "alive");
    let r = c.call(json!({"op": "send", "pane": p, "text": "must not be typed"}));
    assert_eq!((r["ok"].clone(), r["code"].clone()), (json!(false), json!("dialog")), "{r}");
    std::thread::sleep(Duration::from_millis(500));
    assert!(h.raw("w").is_empty(), "nothing at all reached the dialog: {:?}", h.raw("w"));
    assert!(h.log("w").is_empty());
    // the brief waits in memory (never a file) until the user answered the dialog
    assert_eq!(c.call(json!({"op": "hold", "pane": p, "text": "the brief"}))["ok"], true);
    assert_eq!(c.state(p)["held"], true);
    let r = c.call(json!({"op": "send", "pane": p, "buffered": true}));
    assert_eq!(r["code"], "dialog", "a held brief is not released into a dialog: {r}");
    // the user answers: Down, Enter in the pane (the UI's keyboard path)
    h.pane(p).user_input(b"\x1b[B");
    h.pane(p).user_input(b"\r");
    c.idle(p);
    let r = c.call(json!({"op": "send", "pane": p, "buffered": true}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(h.log("w")[0]["text"], "the brief");
    assert_eq!(c.state(p)["held"], false);
    assert_eq!(c.call(json!({"op": "send", "pane": p, "buffered": true}))["code"], "no_hold");
}

#[test]
fn draft_refused() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", true, &[]));
    c.idle(p);
    h.pane(p).user_input(b"half a thou");
    let s = c.wait(p, "draft seen, box idle", |s| s["draft"] == true && s["ui"] == "idle");
    assert_eq!(s["proc"], "alive");
    let r = c.call(json!({"op": "send", "pane": p, "text": "master text"}));
    assert_eq!((r["ok"].clone(), r["code"].clone()), (json!(false), json!("draft")), "{r}");
    assert_eq!(h.raw("w"), b"half a thou", "the master's text never joined the user's line");
    // the user's own submit still works, and then the box is free again
    h.pane(p).user_input(b"ght\r");
    c.wait(p, "user's turn done", |s| s["signals"]["stops"] == 1);
    assert_eq!(h.log("w")[0]["text"], "half a thought");
    c.idle(p);
    assert_eq!(c.call(json!({"op": "send", "pane": p, "text": "now ok"}))["ok"], true);
}

#[test]
fn a_message_from_the_phone_goes_around_the_text_in_the_box() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", true, &[("FAKE_WORK_S", "0.2")]));
    c.idle(p);
    h.pane(p).user_input(b"half a thou");
    c.wait(p, "draft seen", |s| s["draft"] == true && s["ui"] == "idle");
    h.pane(p).send_around_draft("from the phone", false).unwrap();
    c.wait(p, "turn done, the text is back", |s| s["signals"]["stops"] == 1 && s["draft"] == true && s["ui"] == "idle");
    assert_eq!(h.log("w")[0]["text"], "from the phone", "alone: the box's text did not join it");
    h.pane(p).user_input(b"ght\r");
    c.wait(p, "the person's turn", |s| s["signals"]["stops"] == 2);
    assert_eq!(h.log("w")[1]["text"], "half a thought", "the text came back exactly");
}

#[test]
fn no_second_enter_submits_the_text_that_came_back() {
    let h = H::new();
    let mut c = h.client();
    // no hooks and an answer too quick to be seen working: nothing but the stash note says the message went
    let p = c.spawn(h.fake("w", "idle", false, &[("FAKE_WORK_S", "0")]));
    c.idle(p);
    h.pane(p).user_input(b"not ready to send");
    c.wait(p, "draft", |s| s["draft"] == true && s["ui"] == "idle");
    h.pane(p).send_around_draft("from the phone", false).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    let got: Vec<Value> = h.log("w").iter().map(|l| l["text"].clone()).collect();
    assert_eq!(got, [json!("from the phone")], "the person's text was not submitted");
    assert_eq!(c.state(p)["draft"], true);
}

#[test]
fn the_box_is_left_alone_when_it_cannot_be_set_aside_safely() {
    let h = H::new();
    let mut c = h.client();
    // a stash of the person's own would be overwritten
    let p = c.spawn(h.fake("w", "idle", true, &[]));
    c.idle(p);
    h.pane(p).user_input(b"older\x13newer");
    c.wait(p, "stash and draft", |s| s["draft"] == true && s["ui"] == "idle");
    assert_eq!(h.pane(p).send_around_draft("from the phone", false).unwrap_err().code, "draft");
    assert_eq!(h.raw("w"), b"older\x13newer", "not one byte was typed");
    // a claude whose Ctrl+S does nothing: nothing of the message is typed
    let q = c.spawn(h.fake("n", "idle", true, &[("FAKE_NO_STASH", "1")]));
    c.idle(q);
    h.pane(q).user_input(b"mine");
    c.wait(q, "draft", |s| s["draft"] == true && s["ui"] == "idle");
    assert_eq!(h.pane(q).send_around_draft("from the phone", false).unwrap_err().code, "draft");
    assert_eq!(h.raw("n"), b"mine\x13");
    assert!(h.log("n").is_empty());
}

#[test]
fn user_keys_wait_while_a_send_is_in_flight() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", true, &[("FAKE_WORK_S", "0.5")]));
    c.idle(p);
    let pane = h.pane(p);
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        pane.user_input(b"Z"); // typed in the middle of the master's paste
    });
    let r = c.call(json!({"op": "send", "pane": p, "text": "A long message from the master"}));
    t.join().unwrap();
    assert_eq!(r["ok"], true, "{r}");
    c.wait(p, "done", |s| s["signals"]["stops"] == 1);
    assert_eq!(h.log("w")[0]["text"], "A long message from the master", "the key did not land inside the message");
    c.wait(p, "z replayed after the send", |s| s["draft"] == true);
}

#[test]
fn vn_paste_roundtrip() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", true, &[("FAKE_WORK_S", "0.2")]));
    c.idle(p);
    let nfc = "Xin chào, tôi là Hoang. Tiếng Việt: ươ ế ợ ñ 日本語 🙂 é à";
    let nfd = "Tie\u{302}\u{301}ng Vie\u{323}\u{302}t: e\u{301} a\u{300} u\u{31b}\u{301}o\u{31b}\u{300}";
    let multi = "line one\n  indented — dòng hai\n\nline four";
    let mut big = String::new();
    while big.len() < 100_000 {
        big.push_str("Dòng dài ươ ế ợ 日本 🙂 0123456789\n");
    }
    let cases = [nfc.to_string(), nfd.to_string(), multi.to_string(), big];
    for (i, t) in cases.iter().enumerate() {
        c.wait(p, "idle", |s| s["ui"] == "idle" && s["signals"]["stops"] == i as u64);
        let r = c.call(json!({"op": "send", "pane": p, "msg_id": format!("vn{i}"), "text": t}));
        assert_eq!(r["ok"], true, "case {i}: {r}");
    }
    c.wait(p, "last turn", |s| s["signals"]["stops"] == cases.len() as u64);
    let log = h.log("w");
    assert_eq!(log.len(), cases.len());
    for (i, t) in cases.iter().enumerate() {
        assert_eq!(log[i]["text"].as_str().unwrap(), t.as_str(), "case {i} must arrive byte for byte (NFC and NFD untouched)");
        assert_eq!(log[i]["nbytes"].as_u64().unwrap() as usize, t.len());
    }
    assert_ne!(nfc, nfd);
}

#[test]
fn dead_pane_respawn() {
    let h = H::new();
    let mut c = h.client();
    let mut spec = h.fake("w", "idle", true, &[("FAKE_EXIT_CODE", "7")]);
    spec["on_exit"] = json!(["sh", "-c", format!("echo {{status}} >> {}", h.file("exit.txt").display())]);
    let p = c.spawn(spec);
    c.idle(p);
    let r = c.call(json!({"op": "send", "pane": p, "text": "/exit"}));
    assert_eq!(r["ok"], true, "/exit ends the pane: that is an ack: {r}");
    let s = c.wait(p, "dead", |s| s["proc"] == "dead");
    assert_eq!(s["exit_status"], 7);
    let end = Instant::now() + Duration::from_secs(5);
    while !h.file("exit.txt").exists() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(std::fs::read_to_string(h.file("exit.txt")).unwrap().trim(), "7", "on_exit ran with the status");
    // the screen is kept and the dead pane refuses a send
    let screen = c.call(json!({"op": "screen", "pane": p, "lines": 50}));
    assert!(screen["rows"].to_string().contains("Claude Code"), "last screen stays: {screen}");
    let r = c.call(json!({"op": "send", "pane": p, "text": "x"}));
    assert_eq!(r["code"], "dead");
    // respawn in place: same pane id, fresh child, works again
    let fake = h.fake("w", "idle", true, &[]);
    let r = c.call(json!({"op": "respawn", "pane": p, "argv": fake["argv"], "env": fake["env"]}));
    assert_eq!(r["ok"], true, "{r}");
    assert_eq!(r["pane"], p);
    let s = c.idle(p);
    assert_eq!(s["exit_status"], Value::Null);
    assert_eq!(c.call(json!({"op": "send", "pane": p, "text": "back again"}))["ok"], true);
    assert_eq!(h.log("w").last().unwrap()["text"], "back again");
}

#[test]
fn gone_pane_and_kill() {
    let h = H::new();
    let mut c = h.client();
    assert_eq!(c.call(json!({"op": "state", "pane": 99}))["code"], "no_pane");
    let p = c.spawn(h.fake("w", "idle", false, &[]));
    c.idle(p);
    assert_eq!(c.call(json!({"op": "kill", "pane": p}))["ok"], true);
    assert_eq!(c.call(json!({"op": "state", "pane": p}))["code"], "no_pane", "kill removes the pane");
}

#[test]
fn interrupt_heals_busy_without_stop() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", true, &[("FAKE_WORK_S", "60")]));
    c.idle(p);
    assert_eq!(c.call(json!({"op": "send", "pane": p, "text": "long job"}))["ok"], true);
    c.wait(p, "busy", |s| s["ui"] == "busy");
    h.pane(p).user_input(b"\x1b");
    let s = c.wait(p, "idle again", |s| s["ui"] == "idle");
    assert_eq!(s["signals"]["stops"], 0, "Esc sends no Stop hook (P0): the screen had to heal it");
    assert_eq!(s["signals"]["healed"], true);
}

#[test]
fn queries_are_answered() {
    let h = H::new();
    let mut c = h.client();
    let p = c.spawn(h.fake("w", "idle", false, &[("FAKE_QUERIES", "1")]));
    c.idle(p);
    std::thread::sleep(Duration::from_millis(300));
    let raw = String::from_utf8_lossy(&h.raw("w")).to_string();
    assert!(raw.contains("\x1b[?62;22c"), "DA1 reply in {raw:?}");
    assert!(raw.contains("\x1bP>|master-agent"), "XTVERSION reply");
    assert!(raw.contains("\x1b[?0u"), "kitty keyboard query: unsupported");
    assert!(raw.contains("R"), "cursor position report");
}

#[test]
fn env_is_exact() {
    let h = H::new();
    let mut c = h.client();
    let out = h.file("env.txt");
    let script = format!("echo \"$TERM|$COLORTERM|$TERM_PROGRAM|$MASTER_AGENT_PANE|$CLAUDE_CONFIG_DIR|$MASTER_AGENT_TOKEN|$HOME\" > {}", out.display());
    let p = c.spawn(json!({"op": "spawn", "name": "e", "cwd": h.dir, "argv": ["sh", "-c", script],
        "env": {"PATH": "/usr/bin:/bin", "TERM_PROGRAM": "iTerm.app", "TERM": "screen", "CLAUDE_CONFIG_DIR": "/some/dir"}}));
    c.wait(p, "exit", |s| s["proc"] == "dead");
    let got = std::fs::read_to_string(&out).unwrap();
    assert_eq!(got.trim(), format!("xterm-256color|truecolor||{p}|/some/dir||"), "TERM forced, terminal identity dropped, config dir passed, nothing invented");
}

#[test]
fn auth_and_proto() {
    let h = H::new();
    let s = UnixStream::connect(&h.sock).unwrap();
    let mut c = C { r: BufReader::new(s.try_clone().unwrap()), w: s };
    assert_eq!(c.call(json!({"op": "list"}))["code"], "unauthorized");
    assert_eq!(c.call(json!({"op": "hello", "proto": 1, "token": "wrong"}))["code"], "unauthorized");
    assert_eq!(c.call(json!({"op": "hello", "proto": 99, "token": "tok"}))["code"], "proto_mismatch");
    let r = c.call(json!({"op": "hello", "proto": 1, "token": "tok"}));
    assert!(r["hook_settings"].as_str().unwrap().contains("hook Stop"));
    assert_eq!(c.call(json!({"op": "list"}))["ok"], true);
    assert_eq!(c.call(json!({"op": "nonsense"}))["code"], "bad_request");
    // the socket is private
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&h.sock).unwrap().permissions().mode() & 0o777, 0o600);
    assert_eq!(std::fs::metadata(h.sock.parent().unwrap()).unwrap().permissions().mode() & 0o777, 0o700);
}

#[test]
fn serve_headless_binary() {
    let dir = PathBuf::from(format!("/tmp/ma-t-bin-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("state.json");
    let sock = dir.join("s.sock");
    let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_master-agent"))
        .args(["serve", "--headless", "--sock", sock.to_str().unwrap(), "--state-file", state.to_str().unwrap()])
        .spawn()
        .unwrap();
    // the state file is written (atomically) once the socket is bound: wait for that, with a deadline that a loaded machine cannot reach, and
    // say so if the server died instead of leaving a bare unwrap
    let end = Instant::now() + Duration::from_secs(60);
    while !state.exists() {
        if let Some(code) = child.try_wait().unwrap() {
            panic!("master-agent serve exited ({code}) before it wrote its state file");
        }
        if Instant::now() > end {
            let _ = child.kill();
            let _ = child.wait();
            panic!("no state file {} after 60 s", state.display());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let st: Value = serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(std::fs::metadata(&state).unwrap().permissions().mode() & 0o777, 0o600, "the token file is private");
    let s = UnixStream::connect(&sock).unwrap();
    let mut c = C { r: BufReader::new(s.try_clone().unwrap()), w: s };
    assert_eq!(c.call(json!({"op": "hello", "proto": 1, "token": st["token"]}))["ok"], true);
    assert_eq!(c.call(json!({"op": "list"}))["panes"], json!([]));
    // the ctl subcommand speaks the same protocol
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_master-agent"))
        .args(["ctl", r#"{"op":"list"}"#, "--sock", sock.to_str().unwrap()])
        .env("MASTER_AGENT_TOKEN", st["token"].as_str().unwrap())
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"panes\":[]"), "{:?}", out);
    unsafe { libc::kill(child.id() as i32, libc::SIGTERM) };
    child.wait().unwrap();
    assert!(!sock.exists() && !state.exists(), "clean shutdown removes the socket and the token file");
    let _ = std::fs::remove_dir_all(&dir);
}
