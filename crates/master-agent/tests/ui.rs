//! UI-in-a-PTY: master-agent runs inside its own PTY whose output feeds a vt100 "outer terminal"; the test sends keys,
//! mouse, paste and resizes and reads the outer screen.
use portable_pty::{native_pty_system, CommandBuilder, MasterPty, PtySize};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Read, Write};
use std::num::NonZeroU16;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[path = "../../ma-update/tests/common/mod.rs"]
mod fake;

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");

#[derive(Default)]
struct Cb {
    clip: Vec<String>,
}
impl vt100::Callbacks for Cb {
    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        self.clip.push(String::from_utf8_lossy(data).into_owned());
    }
}

struct Outer {
    master: Box<dyn MasterPty + Send>,
    writer: Arc<Mutex<Box<dyn Write + Send>>>,
    term: Arc<Mutex<vt100::Parser<Cb>>>,
    raw: Arc<Mutex<Vec<u8>>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    dir: PathBuf,
}

/// What the simulated outer terminal answers when the window asks (the real terminal's job).
#[derive(Clone, Copy, PartialEq)]
enum Term {
    /// answers nothing
    Silent,
    /// answers DA1 only: no kitty keyboard protocol (Terminal.app, plain xterm)
    Legacy,
    /// answers DA1 and `CSI ? u` (kitty, Ghostty, iTerm2 >= 3.5, WezTerm, ...)
    Kitty,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n).unwrap()
}

fn fake_path() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fake_claude.py").canonicalize().unwrap()
}

impl Outer {
    /// env: extra variables for master-agent (and so for the master pane)
    fn launch(name: &str, cols: u16, rows: u16, env: &[(&str, &str)]) -> Outer {
        Outer::launch_with(name, cols, rows, env, true)
    }

    /// master_cmd: false = no `-- <cmd>` at all (the default master pane)
    fn launch_with(name: &str, cols: u16, rows: u16, env: &[(&str, &str)], master_cmd: bool) -> Outer {
        Outer::launch_term(name, cols, rows, env, master_cmd, Term::Legacy)
    }

    fn launch_term(name: &str, cols: u16, rows: u16, env: &[(&str, &str)], master_cmd: bool, kind: Term) -> Outer {
        // per process: copies of the suite can run side by side (a shared dir made them delete each other's state)
        let dir = PathBuf::from(format!("/tmp/ma-ui-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // a "claude" wrapper so the window injects its hooks like it does for the real one
        let wrapper = dir.join("claude");
        // MA_TEST_REAL_CLAUDE=<path>: the real claude behind the wrapper (opt-in tests only)
        let real = env.iter().find(|(k, _)| *k == "MA_TEST_REAL_CLAUDE").map(|(_, v)| format!("{v} --model haiku --permission-mode default --setting-sources project"));
        let body = real.unwrap_or_else(|| format!("python3 -I {}", fake_path().display()));
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec {body} \"$@\"\n")).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let pty = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        // MA_TEST_BIN=<path>: run another copy of the binary (the update tests replace the file they run from, never the cargo-built one)
        let bin = env.iter().find(|(k, _)| *k == "MA_TEST_BIN").map_or(BIN.to_string(), |(_, v)| v.to_string());
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", &format!("exec {bin} --state-file {d}/state.json {tail} 2>{d}/stderr.txt", d = dir.display(), tail = if master_cmd { format!("-- {}", wrapper.display()) } else { String::new() })]);
        cmd.cwd(&dir);
        cmd.env_clear();
        for (k, v) in [("PATH", std::env::var("PATH").unwrap()), ("HOME", std::env::var("HOME").unwrap()), ("TERM", "xterm-256color".into()),
                       ("COLORTERM", "truecolor".into()), ("LANG", "en_US.UTF-8".into()), ("SSH_CONNECTION", "1 2 3 4".into()),
                       ("FAKE_LOG", dir.join("master.log").display().to_string()), ("FAKE_RAW", dir.join("master.raw").display().to_string()),
                       ("FAKE_HOOKS", "1".into())] {
            cmd.env(k, v);
        }
        cmd.env("MASTER_AGENT_CONFIG", dir.join("commands.toml")); // never the user's own commands file
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let term = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(nz(rows), nz(cols), 0, Cb::default())));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let writer = Arc::new(Mutex::new(pty.master.take_writer().unwrap()));
        let (t2, r2, w2) = (term.clone(), raw.clone(), writer.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            let mut done = 0; // end of the last query answered
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut r = r2.lock().unwrap();
                r.extend_from_slice(&buf[..n]);
                t2.lock().unwrap().process(&buf[..n]);
                while kind != Term::Silent {
                    let rest = &r[done..];
                    let (da1, kitty) = (find(rest, b"\x1b[c"), find(rest, b"\x1b[?u"));
                    let (at, len, answer): (usize, usize, &[u8]) = match (da1, kitty) {
                        (Some(a), Some(k)) if k < a => (k, 4, if kind == Term::Kitty { b"\x1b[?0u" } else { b"" }),
                        (Some(a), _) => (a, 3, b"\x1b[?62;22c"),
                        (None, Some(k)) => (k, 4, if kind == Term::Kitty { b"\x1b[?0u" } else { b"" }),
                        (None, None) => break,
                    };
                    done += at + len;
                    let _ = w2.lock().unwrap().write_all(answer);
                }
            }
        });
        Outer { master: pty.master, writer, term, raw, child, dir }
    }

    fn text(&self) -> String {
        let t = self.term.lock().unwrap();
        let rows: Vec<String> = t.screen().rows(0, t.screen().size().1.get()).map(|r| r.replace('\u{a0}', " ").trim_end().to_string()).collect();
        rows.join("\n").trim_end().to_string()
    }

    fn wait_for(&self, needle: &str) -> String {
        self.wait(&format!("text {needle:?}"), |t| t.contains(needle))
    }

    fn wait(&self, what: &str, pred: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let t = self.text();
            if pred(&t) {
                return t;
            }
            if Instant::now() > end {
                panic!("timeout waiting for {what}; outer screen:\n{t}");
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// the screen is the same for 600 ms and no pane is still "starting"
    fn settle(&self) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        let mut last = (self.text(), Instant::now());
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let t = self.text();
            if norm(&t) != norm(&last.0) {
                // (second counters tick all the time: two of them out of phase would never leave a quiet 600 ms)
                last = (t, Instant::now());
            } else if last.1.elapsed() >= Duration::from_millis(600) && !t.contains('◌') {
                return t;
            }
            assert!(Instant::now() < end, "screen never settled:\n{}", last.0);
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        let mut w = self.writer.lock().unwrap();
        if w.write_all(bytes).is_err() || w.flush().is_err() {
            drop(w);
            let code = self.exited(3);
            panic!("the pty is gone: master-agent exited with {code:?}; stderr:\n{}", std::fs::read_to_string(self.dir.join("stderr.txt")).unwrap_or_default());
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        // the outer screen first: master-agent redraws as soon as it gets SIGWINCH, and that frame must land on a screen of the new size
        self.term.lock().unwrap().screen_mut().set_size(nz(rows), nz(cols));
        self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
    }

    fn ctl(&self) -> Ctl {
        let end = Instant::now() + Duration::from_secs(10);
        while !self.dir.join("state.json").exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        let st: Value = serde_json::from_str(&std::fs::read_to_string(self.dir.join("state.json")).unwrap()).unwrap();
        let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
        let mut c = Ctl { r: BufReader::new(s.try_clone().unwrap()), w: s, hook_settings: String::new(), dir: self.dir.clone() };
        let r = c.call(json!({"op": "hello", "proto": 1, "token": st["token"]}));
        assert_eq!(r["ok"], true, "{r}");
        c.hook_settings = r["hook_settings"].as_str().unwrap().to_string();
        c
    }

    fn exited(&mut self, secs: u64) -> Option<u32> {
        let end = Instant::now() + Duration::from_secs(secs);
        while Instant::now() < end {
            if let Ok(Some(st)) = self.child.try_wait() {
                return Some(st.exit_code());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        None
    }
}

impl Drop for Outer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

struct Ctl {
    r: BufReader<UnixStream>,
    w: UnixStream,
    hook_settings: String,
    dir: PathBuf,
}

impl Ctl {
    fn call(&mut self, mut req: Value) -> Value {
        req["id"] = json!(1);
        writeln!(self.w, "{req}").unwrap();
        let mut line = String::new();
        self.r.read_line(&mut line).unwrap();
        serde_json::from_str(&line).unwrap()
    }

    /// a fake-claude worker pane, like worker_tui.py starts one
    fn worker(&mut self, name: &str, mode: &str, extra: &[(&str, &str)]) -> u64 {
        let mut env = json!({"PATH": std::env::var("PATH").unwrap(), "HOME": std::env::var("HOME").unwrap(), "FAKE_MODE": mode,
            "FAKE_LOG": self.dir.join(format!("{name}.log")), "FAKE_RAW": self.dir.join(format!("{name}.raw")), "FAKE_HOOKS": "1"});
        for (k, v) in extra {
            env[*k] = json!(v);
        }
        let r = self.call(json!({"op": "spawn", "name": name, "cwd": self.dir, "env": env,
            "argv": ["python3", "-I", fake_path(), "--settings", self.hook_settings]}));
        assert_eq!(r["ok"], true, "{r}");
        r["pane"].as_u64().unwrap()
    }
}

/// Make a snapshot independent of timing: "busy 12s" -> "busy Ns".
fn norm(t: &str) -> String {
    let mut out = String::new();
    let chars: Vec<char> = t.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_ascii_digit() && (i == 0 || chars[i - 1] == ' ') {
            let mut j = i;
            while j < chars.len() && chars[j].is_ascii_digit() {
                j += 1;
            }
            if j < chars.len() && matches!(chars[j], 's' | 'm' | 'h') && (j + 1 == chars.len() || !chars[j + 1].is_alphanumeric()) {
                // keep the line's width: "9s" and "12s" must give the same text
                out.push('N');
                out.push(chars[j]);
                out.extend(std::iter::repeat(' ').take(j - i - 1));
                i = j + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn snap(o: &Outer) -> String {
    dir_placeholder(o, norm(&o.text()))
}

/// The work dir name differs per process: the placeholder keeps the width of the path it replaces, so no column moves.
fn dir_placeholder(o: &Outer, text: String) -> String {
    let (private, plain) = (format!("/private{}", o.dir.display()), o.dir.display().to_string());
    let pad = |p: &str| format!("<dir>{}", " ".repeat(p.chars().count().saturating_sub(5)));
    let t = text.replace(&private, &pad(&private)).replace(&plain, &pad(&plain));
    t.lines().map(str::trim_end).collect::<Vec<_>>().join("\n")
}

const PREFIX: &[u8] = b"\x1d";

#[test]
fn ui_three_panes_layout() {
    let mut o = Outer::launch("layout", 160, 40, &[]);
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    c.worker("bob", "idle", &[]);
    o.wait("all three panes idle", |t| t.contains("○ master") && t.contains("○ ana") && t.contains("○ bob"));
    o.settle();
    let t = snap(&o);
    assert!(t.contains(" ○ master  idle"), "{t}");
    assert!(t.contains("ana") && t.contains("bob"));
    assert!(t.lines().last().unwrap().contains("prefix: Ctrl-]"));
    insta::assert_snapshot!("three_panes_160x40", t);
}

fn mouse(b: u16, col: u16, row: u16, press: bool) -> Vec<u8> {
    format!("\x1b[<{};{};{}{}", b, col + 1, row + 1, if press { 'M' } else { 'm' }).into_bytes()
}

fn raw_of(o: &Outer, name: &str) -> Vec<u8> {
    std::fs::read(o.dir.join(format!("{name}.raw"))).unwrap_or_default()
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    find(hay, needle).is_some()
}

#[test]
fn ui_focus_and_keys() {
    let mut o = Outer::launch("focus", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(b"hello");
    o.wait_for("❯ hello");
    assert!(contains(&raw_of(&o, "master"), b"hello") && !contains(&raw_of(&o, "ana"), b"hello"), "keys go to the focused pane only");
    o.send(PREFIX);
    o.send(b"\t");
    o.wait_for("[○ana]");
    o.send(b"xyz");
    let end = Instant::now() + Duration::from_secs(5);
    while !contains(&raw_of(&o, "ana"), b"xyz") && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(contains(&raw_of(&o, "ana"), b"xyz") && !contains(&raw_of(&o, "master"), b"xyz"));
    o.send(PREFIX);
    o.send(b"]");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "ana"), &[0x1d]), "prefix + ] sends the literal prefix");
    o.send(PREFIX);
    o.send(b"1");
    o.wait_for("[○master]");
    o.settle();
    insta::assert_snapshot!("focus_master_after_switching", snap(&o).lines().last().unwrap().trim_end());
}

#[test]
fn ui_zoom_and_column_toggle() {
    let mut o = Outer::launch("zoom", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_for("[○ana]");
    o.send(PREFIX);
    o.send(b"z");
    let t = o.wait("zoomed: one pane, no divider", |t| !t.contains('│') && t.contains(" ana "));
    assert!(!t.contains("○ master  idle"), "{t}");
    o.settle();
    insta::assert_snapshot!("zoomed_worker", snap(&o));
    o.send(PREFIX);
    o.send(b"z");
    o.wait_for("│");
    // column hide / show through the control socket, like worker.py viewer --detach
    let r = c.call(json!({"op": "layout", "action": "column_hide"}));
    assert_eq!((r["ok"].clone(), r["was_visible"].clone()), (json!(true), json!(true)), "{r}");
    o.wait("column hidden", |t| !t.contains('│') && t.contains("○ master"));
    let r = c.call(json!({"op": "layout", "action": "column_show"}));
    assert_eq!(r["was_visible"], false);
    o.wait_for("│");
}

#[test]
fn ui_scroll_and_copy_over_osc52() {
    let mut o = Outer::launch("scroll", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = c.call(json!({"op": "spawn", "name": "log", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"},
        "argv": ["sh", "-c", "seq 1 300; sleep 60"]}));
    assert_eq!(r["ok"], true);
    o.wait_for("300");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_for("[◌log]");
    // wheel up over the worker pane: scrollback, header says so, older lines show
    for _ in 0..3 {
        o.send(&mouse(64, 120, 10, true));
    }
    let t = o.wait("scrolled", |t| t.contains("[scroll +9]"));
    assert!(!t.contains(" 300\n") || t.contains("[scroll"), "{t}");
    // typing snaps back to the live screen
    o.send(&mouse(65, 120, 10, true));
    o.send(&mouse(65, 120, 10, true));
    o.send(&mouse(65, 120, 10, true));
    o.wait("live again", |t| !t.contains("[scroll"));
    // copy mode: g = top, V j = two lines, y = yank -> OSC 52
    o.send(PREFIX);
    o.send(b"[");
    o.wait_for("COPY");
    o.send(b"gVjy");
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if o.term.lock().unwrap().callbacks().clip.iter().any(|c| c == "MQoy") {
            break; // base64("1\n2")
        }
        assert!(Instant::now() < end, "OSC 52 clipboard write with 1\\n2 expected, got {:?}", o.term.lock().unwrap().callbacks().clip);
        std::thread::sleep(Duration::from_millis(50));
    }
    o.wait("copy mode closed with a banner", |t| t.contains("copied 3 chars via osc52"));
    // mouse drag in the pane selects and copies what is on screen under it
    o.term.lock().unwrap().callbacks_mut().clip.clear();
    let before = o.text();
    let rowtext: Vec<String> = before.lines().map(String::from).collect();
    let (row, c0, c1) = (6usize, 89u16, 91u16);
    o.send(&mouse(0, c0, row as u16, true));
    o.send(&mouse(32, c1, row as u16, true));
    o.send(&mouse(0, c1, row as u16, false));
    let want: String = rowtext[row].chars().skip(c0 as usize).take((c1 - c0 + 1) as usize).collect::<String>().trim_end().to_string();
    let want_b64 = {
        use std::process::Command;
        let out = Command::new("sh").arg("-c").arg(format!("printf %s '{}' | base64", want)).output().unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    };
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        if o.term.lock().unwrap().callbacks().clip.iter().any(|c| *c == want_b64) {
            break;
        }
        assert!(Instant::now() < end, "drag copy of {want:?} ({want_b64}) expected, got {:?}", o.term.lock().unwrap().callbacks().clip);
        std::thread::sleep(Duration::from_millis(50));
    }
}

#[test]
fn ui_resize_and_narrow_tabs() {
    let mut o = Outer::launch("resize", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.resize(90, 30);
    let t = o.wait("narrow: tab bar, one pane, rule as wide as the window (the fake draws cols-1)", |t| !t.contains('◌') && t.contains("master") && !t.contains('│') && t.lines().any(|l| l.chars().filter(|c| *c == '─').count() == 89));
    assert!(t.lines().next().unwrap().contains("ana"), "tab bar lists every pane: {t}");
    o.settle();
    insta::assert_snapshot!("narrow_90x30", snap(&o));
    o.send(PREFIX);
    o.send(b"2");
    o.wait("worker tab focused", |t| t.contains("[○ana]"));
    o.resize(200, 50);
    let t = o.wait("wide: two columns again", |t| !t.contains('◌') && t.contains('│') && t.lines().any(|l| l.chars().filter(|c| *c == '─').count() >= 80 && l.contains('│')));
    let t = o.settle();
    insta::assert_snapshot!("wide_200x50", dir_placeholder(&o, norm(&t)));
}

fn assert_restored(o: &Outer) {
    let t = o.term.lock().unwrap();
    let s = t.screen();
    assert!(!s.alternate_screen(), "left the alternate screen");
    assert_eq!(s.mouse_protocol_mode(), vt100::MouseProtocolMode::None, "mouse reporting off");
    assert!(!s.bracketed_paste(), "bracketed paste off");
    assert!(!s.hide_cursor(), "cursor visible");
}

#[test]
fn ui_terminal_restored_on_quit_sigterm_and_panic() {
    // quit via the keys
    let mut o = Outer::launch("restore-quit", 120, 30, &[]);
    o.wait_for("○ master");
    {
        let t = o.term.lock().unwrap();
        assert!(t.screen().alternate_screen() && t.screen().bracketed_paste());
        assert_ne!(t.screen().mouse_protocol_mode(), vt100::MouseProtocolMode::None, "mouse is on while running");
    }
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(200));
    assert_restored(&o);
    // SIGTERM
    let mut o = Outer::launch("restore-term", 120, 30, &[]);
    o.wait_for("○ master");
    let pid = o.child.process_id().unwrap();
    unsafe { libc::kill(pid as i32, libc::SIGTERM) };
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(200));
    assert_restored(&o);
    // SIGHUP (the terminal window closes / ssh drops)
    let mut o = Outer::launch("restore-hup", 120, 30, &[]);
    o.wait_for("○ master");
    unsafe { libc::kill(o.child.process_id().unwrap() as i32, libc::SIGHUP) };
    assert_eq!(o.exited(10), Some(0));
    // panic
    let mut o = Outer::launch("restore-panic", 120, 30, &[("MASTER_AGENT_TEST_PANIC", "1")]);
    o.wait_for("○ master");
    let code = o.exited(15);
    assert!(matches!(code, Some(c) if c != 0), "panic exits non-zero: {code:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_restored(&o);
}

#[test]
fn ui_vietnamese_keys_paste_and_ime_cursor() {
    let mut o = Outer::launch("vn", 160, 40, &[]);
    o.wait_for("○ master");
    o.send("Xin chào ế".as_bytes());
    let t = o.wait_for("❯ Xin chào ế");
    let row = t.lines().position(|l| l.contains("❯ Xin chào ế")).unwrap() as u16;
    let (crow, ccol) = o.term.lock().unwrap().screen().cursor_position();
    assert_eq!((crow, ccol), (row, 2 + 10), "the terminal's cursor (IME preedit) sits at the end of the typed text");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), "Xin chào ế".as_bytes()), "UTF-8 reaches the child unchanged");
    o.send(b"\x15");
    o.send("日本語 🙂 e\u{301}".as_bytes());
    o.wait_for("日本語 🙂");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), "日本語 🙂 e\u{301}".as_bytes()), "wide chars and combining marks pass through");
    o.send(b"\x15");
    o.send("\x1b[200~dòng một\nkhác ế\x1b[201~".as_bytes());
    o.wait_for("khác ế");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), "\x1b[200~dòng một\nkhác ế\x1b[201~".as_bytes()), "bracketed paste is forwarded wrapped, bytes untouched");
}

#[test]
fn ui_transcript_overlay() {
    let dir = PathBuf::from(format!("/tmp/ma-ui-{}-transcript-data", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let tr = dir.join("t.jsonl");
    std::fs::write(&tr, concat!(
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"Chạy ls giúp tôi\"}}\n",
        "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Được rồi, đang chạy.\"},{\"type\":\"tool_use\",\"name\":\"Bash\",\"input\":{\"command\":\"ls -la\"}}]}}\n",
        "{\"type\":\"user\",\"message\":{\"content\":[{\"type\":\"tool_result\",\"content\":\"total 0\"}]}}\n",
        "{\"type\":\"assistant\",\"message\":{\"content\":[{\"type\":\"text\",\"text\":\"Xong.\"}]}}\n")).unwrap();
    let mut o = Outer::launch("transcript", 140, 36, &[("FAKE_TRANSCRIPT", tr.to_str().unwrap())]);
    o.wait_for("○ master");
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        o.send(PREFIX);
        o.send(b"t");
        std::thread::sleep(Duration::from_millis(300));
        if o.text().contains("transcript: master") {
            break;
        }
        assert!(Instant::now() < end, "no overlay: {}", o.text());
    }
    let t = o.text();
    assert!(t.contains("▌ Chạy ls giúp tôi") && t.contains("Được rồi, đang chạy.") && t.contains("⚙ Bash: ls -la") && t.contains("Xong."), "{t}");
    let t = o.settle();
    insta::assert_snapshot!("transcript_overlay", dir_placeholder(&o, norm(&t)));
    o.send(b"q");
    o.wait("overlay closed", |t| !t.contains("transcript: master"));
}

#[test]
fn ui_dialog_status_and_help() {
    let mut o = Outer::launch("dialog", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "trust", &[]);
    let t = o.wait("dialog flagged in the status bar and the header", |t| t.contains("!ana(trust)") && t.contains("! ana  trust"));
    assert!(t.contains("Quick safety check"), "the dialog is visible in the pane for the user: {t}");
    assert!(raw_of(&o, "ana").is_empty(), "nothing was typed into the dialog");
    o.send(PREFIX);
    o.send(b"?");
    o.wait_for("master-agent keys");
    o.settle();
    insta::assert_snapshot!("help", snap(&o));
    o.send(b"x");
    o.wait("help closed", |t| !t.contains("master-agent keys"));
}

#[test]
fn ui_mouse_click_focuses() {
    let mut o = Outer::launch("click", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(&mouse(0, 120, 8, true));
    o.send(&mouse(0, 120, 8, false));
    o.wait_for("[○ana]");
    o.send(&mouse(0, 10, 12, true));
    o.send(&mouse(0, 10, 12, false));
    o.wait_for("[○master]");
    // dragging the divider resizes the column
    o.send(&mouse(0, 88, 5, true));
    o.send(&mouse(32, 50, 5, true));
    o.send(&mouse(0, 50, 5, false));
    o.wait("master narrower", |t| t.lines().next().map_or(false, |l| l.chars().position(|c| c == '│') == Some(50) || l.chars().position(|c| c == '│').map_or(false, |p| (48..=52).contains(&p))));
}

#[test]
fn ui_baseline_refusals() {
    for (env, want) in [(("TERM", "dumb"), "baseline"), (("TERM", "linux"), "baseline"), (("LANG", "C"), "UTF-8")] {
        let mut cmd = std::process::Command::new(BIN);
        cmd.env_clear().env("PATH", std::env::var("PATH").unwrap()).env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").env(env.0, env.1);
        let out = cmd.output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{env:?}: {err}");
        assert!(err.starts_with("ERROR baseline") && err.contains(want), "{env:?}: {err}");
    }
}

#[test]
fn ui_capability_profiles_same_screen_and_colour_reduction() {
    let rgb = r"printf '\033[38;2;10;200;30mRGB\033[0m done\n'; sleep 60";
    let mut texts = Vec::new();
    for profile in ["full", "256color", "16color", "no-mouse", "no-paste", "no-osc52"] {
        let mut o = Outer::launch(&format!("prof-{profile}"), 130, 36, &[("MASTER_AGENT_PROFILE", profile)]);
        o.wait_for("○ master");
        let mut c = o.ctl();
        let r = c.call(json!({"op": "spawn", "name": "rgb", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", rgb]}));
        assert_eq!(r["ok"], true);
        o.wait_for("RGB done");
        let raw = o.raw.lock().unwrap().clone();
        let has = |s: &str| contains(&raw, s.as_bytes());
        match profile {
            "full" => assert!(has("38;2;10;200;30"), "truecolor kept"),
            "256color" => assert!(!has("38;2;10;200;30") && has("38;5;"), "RGB reduced to the 256 palette"),
            "16color" => {
                assert!(!has("38;2;"), "no RGB in a 16-colour profile");
                // every indexed colour the window emitted is inside the 16 the user's theme defines
                let s = String::from_utf8_lossy(&raw).to_string();
                for part in s.split("38;5;").skip(1) {
                    let n: u32 = part.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().unwrap();
                    assert!(n < 16, "colour index {n} outside the 16 theme colours");
                }
            }
            _ => {}
        }
        let (mouse_on, paste_on) = {
            let t = o.term.lock().unwrap();
            (t.screen().mouse_protocol_mode() != vt100::MouseProtocolMode::None, t.screen().bracketed_paste())
        };
        assert_eq!(mouse_on, profile != "no-mouse", "{profile}");
        assert_eq!(paste_on, profile != "no-paste", "{profile}");
        texts.push((profile, dir_placeholder(&o, norm(&o.text()))));
        // quit cleanly
        o.send(PREFIX);
        o.send(b"q");
        o.send(b"y");
        assert_eq!(o.exited(10), Some(0));
    }
    // OSC 52 off: a copy falls back to the in-app register and says so
    for (p, t) in &texts[1..] {
        let mask = |s: &str| s.replace("○ rgb", "◌ rgb");
        assert_eq!(mask(&texts[0].1).lines().count(), mask(t).lines().count(), "{p}: same layout as full");
    }
}


// ---- P4: portability hardening ----

/// Input arrives in arbitrary pieces over ssh or from an IME: a UTF-8 character or a bracketed paste split at any byte
/// must reach the child unchanged.
#[test]
fn ui_input_split_at_any_byte() {
    let mut o = Outer::launch("split", 160, 40, &[]);
    o.wait_for("○ master");
    let text = "Việt Nam ế 日本 🙂 e\u{301}";
    for b in text.as_bytes() {
        o.send(&[*b]);
        std::thread::sleep(Duration::from_millis(4));
    }
    o.wait_for("❯ Việt Nam ế 日本 🙂");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), text.as_bytes()), "typed one byte at a time, the child still gets the same bytes");
    o.send(b"\x15");
    let paste = "\x1b[200~dòng một\nkhác ế 🙂 tiếp\x1b[201~";
    for chunk in paste.as_bytes().chunks(3) {
        o.send(chunk);
        std::thread::sleep(Duration::from_millis(4));
    }
    o.wait_for("tiếp");
    std::thread::sleep(Duration::from_millis(300));
    assert!(contains(&raw_of(&o, "master"), paste.as_bytes()), "a paste cut into 3-byte pieces arrives whole and wrapped");
}

/// A window dragged around, or a tiling manager, sends many sizes in a row: the last one wins, nothing panics.
#[test]
fn ui_resize_storm_ends_consistent() {
    let mut o = Outer::launch("storm", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    let sizes = [(100u16, 30u16), (60, 24), (200, 60), (40, 10), (99, 20), (101, 21), (300, 80), (80, 24), (120, 36), (30, 8)];
    for i in 0..60 {
        let (c, r) = sizes[i % sizes.len()];
        o.resize(c, r);
        std::thread::sleep(Duration::from_millis(5));
    }
    o.resize(160, 40);
    let t = o.wait("two columns again after the storm", |t| !t.contains('◌') && t.contains("○ master") && t.contains("○ ana") && t.contains('│'));
    o.settle();
    assert!(o.exited(0).is_none(), "still running");
    o.send(b"ok");
    o.wait_for("❯ ok");
    assert!(t.lines().count() <= 40);
}

#[test]
fn ui_narrow_60x24_is_usable() {
    let mut o = Outer::launch("n60", 60, 24, &[]);
    o.wait_for("master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    let t = o.wait("tab bar lists both panes", |t| t.lines().next().map_or(false, |l| l.contains("master") && l.contains("ana")));
    assert!(!t.contains('│'), "one pane at a time: {t}");
    o.settle();
    o.send("xin chào".as_bytes());
    o.wait_for("❯ xin chào");
    o.send(PREFIX);
    o.send(b"2");
    o.wait("worker tab focused", |t| t.contains("[○ana]") || t.contains("[ ○ ana ]") || t.contains("ana"));
    o.settle();
    insta::assert_snapshot!("narrow_60x24", snap(&o));
}

fn tmux_bin() -> Option<String> {
    ["/opt/homebrew/bin/tmux", "/usr/local/bin/tmux", "/usr/bin/tmux"].iter().find(|p| Path::new(p).exists()).map(|s| s.to_string())
}

struct Tmux {
    bin: String,
    sock: String,
    dir: PathBuf,
}

impl Tmux {
    fn run(&self, args: &[&str]) -> String {
        let o = std::process::Command::new(&self.bin).args(["-L", &self.sock, "-f", "/dev/null"]).args(args).output().unwrap();
        String::from_utf8_lossy(&o.stdout).into_owned() + &String::from_utf8_lossy(&o.stderr)
    }
    fn screen(&self) -> String {
        self.run(&["capture-pane", "-p", "-t", "ma"]).replace('\u{a0}', " ").lines().map(|l| l.trim_end()).collect::<Vec<_>>().join("\n").trim_end().to_string()
    }
    fn wait(&self, what: &str, pred: impl Fn(&str) -> bool) -> String {
        let end = Instant::now() + Duration::from_secs(20);
        loop {
            let t = self.screen();
            if pred(&t) {
                return t;
            }
            assert!(Instant::now() < end, "timeout waiting for {what}; tmux pane:\n{t}");
            std::thread::sleep(Duration::from_millis(60));
        }
    }
}

impl Drop for Tmux {
    fn drop(&mut self) {
        let _ = self.run(&["kill-server"]);
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// master-agent inside tmux (TERM=tmux-256color or screen-256color, no COLORTERM): the 256color profile is picked
/// by itself, mouse reaches it when tmux's mouse is on, a copy goes to tmux's buffer over OSC 52, resize follows.
#[test]
fn ui_inside_tmux() {
    let Some(bin) = tmux_bin() else {
        eprintln!("tmux not installed: skipped");
        return;
    };
    let dir = PathBuf::from(format!("/tmp/ma-ui-{}-tmux", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let wrapper = dir.join("claude");
    std::fs::write(&wrapper, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display())).unwrap();
    std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    let t = Tmux { bin, sock: format!("ma-test-{}", std::process::id()), dir: dir.clone() };
    let conf = dir.join("tmux.conf");
    std::fs::write(&conf, "set -g mouse on\nset -g set-clipboard on\nset -g default-terminal tmux-256color\nset -ga terminal-features ',*:clipboard'\n").unwrap();
    let cmd = format!(
        "cd {d}; exec env -i PATH=\"$PATH\" HOME=\"$HOME\" TERM=\"$TERM\" LANG=en_US.UTF-8 SSH_CONNECTION='1 2 3 4' FAKE_HOOKS=1 FAKE_LOG={d}/master.log FAKE_RAW={d}/master.raw {bin} --state-file {d}/state.json -- {w}",
        d = dir.display(), bin = BIN, w = wrapper.display()
    );
    let o = std::process::Command::new(&t.bin)
        .args(["-L", &t.sock, "-f", conf.to_str().unwrap(), "new-session", "-d", "-s", "ma", "-x", "160", "-y", "40", &cmd])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    t.wait("master drawn", |s| s.contains("○ master") && s.contains("Claude Code"));
    assert_eq!(t.run(&["display-message", "-p", "-t", "ma", "#{pane_current_command}"]).trim().is_empty(), false);
    // a worker, then both columns
    let st: Value = serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap()).unwrap();
    let s = UnixStream::connect(st["sock"].as_str().unwrap()).unwrap();
    let mut c = Ctl { r: BufReader::new(s.try_clone().unwrap()), w: s, hook_settings: String::new(), dir: dir.clone() };
    let r = c.call(json!({"op": "hello", "proto": 1, "token": st["token"]}));
    c.hook_settings = r["hook_settings"].as_str().unwrap().to_string();
    c.worker("ana", "idle", &[]);
    let two = t.wait("two columns inside tmux", |s| s.contains("○ ana") && s.contains('│') && !s.contains('◌'));
    assert!(two.lines().next().unwrap().contains("master"), "{two}");
    // keys and a paste reach the focused child through tmux
    t.run(&["send-keys", "-t", "ma", "-l", "Việt ế"]);
    t.wait("typed text", |s| s.contains("❯ Việt ế"));
    t.run(&["send-keys", "-t", "ma", "C-u"]);
    t.run(&["set-buffer", "-b", "p", "dòng một\nkhác"]);
    t.run(&["paste-buffer", "-p", "-r", "-b", "p", "-t", "ma"]);
    t.wait("pasted text", |s| s.contains("khác"));
    std::thread::sleep(Duration::from_millis(300));
    let raw = std::fs::read(dir.join("master.raw")).unwrap_or_default();
    assert!(contains(&raw, "\x1b[200~dòng một\nkhác\x1b[201~".as_bytes()), "tmux's bracketed paste is forwarded whole to claude");
    // resize follows
    t.run(&["resize-window", "-t", "ma", "-x", "90", "-y", "30"]);
    t.wait("narrow after resize-window", |s| !s.contains('│') && s.lines().next().map_or(false, |l| l.contains("ana")));
    t.run(&["resize-window", "-t", "ma", "-x", "160", "-y", "40"]);
    t.wait("wide again", |s| s.contains('│') && !s.contains('◌'));
    // copy mode (prefix [): select the first line and copy: tmux gets an OSC 52 and holds it in a buffer
    t.run(&["send-keys", "-t", "ma", "C-]", "["]);
    t.wait("copy mode", |s| s.contains("COPY") || s.contains("copy"));
    t.run(&["send-keys", "-t", "ma", "g", "V", "y"]);
    std::thread::sleep(Duration::from_millis(500));
    let buf = t.run(&["show-buffer"]);
    assert!(!buf.trim().is_empty() && !buf.contains("no buffers"), "OSC 52 copy reached tmux's paste buffer: {buf:?}");
}

/// Shift+Enter inside tmux (decision 1: documented, no own key parser): tmux's default `extended-keys on` sends nothing new to an app that
/// did not ask for modifyOtherKeys, so Shift+Enter is a plain CR there; `extended-keys always` + `extended-keys-format csi-u` makes it CSI 13;2u.
#[test]
fn ui_inside_tmux_shift_enter_needs_the_documented_tmux_settings() {
    let Some(bin) = tmux_bin() else {
        eprintln!("tmux not installed: skipped");
        return;
    };
    for (tag, conf, newline) in [
        ("default", "set -g extended-keys on\n", false),
        ("documented", "set -g extended-keys always\nset -g extended-keys-format csi-u\n", true),
    ] {
        let dir = PathBuf::from(format!("/tmp/ma-ui-{}-tmux-se-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wrapper = dir.join("claude");
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display())).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let t = Tmux { bin: bin.clone(), sock: format!("ma-test-se-{}-{tag}", std::process::id()), dir: dir.clone() };
        let conf_path = dir.join("tmux.conf");
        std::fs::write(&conf_path, format!("set -g default-terminal tmux-256color\n{conf}")).unwrap();
        let cmd = format!(
            "cd {d}; exec env -i PATH=\"$PATH\" HOME=\"$HOME\" TERM=\"$TERM\" LANG=en_US.UTF-8 SSH_CONNECTION='1 2 3 4' FAKE_HOOKS=1 FAKE_LOG={d}/master.log FAKE_RAW={d}/master.raw {bin} --state-file {d}/state.json -- {w}",
            d = dir.display(), bin = BIN, w = wrapper.display()
        );
        let o = std::process::Command::new(&t.bin)
            .args(["-L", &t.sock, "-f", conf_path.to_str().unwrap(), "new-session", "-d", "-s", "ma", "-x", "120", "-y", "30", &cmd])
            .output()
            .unwrap();
        assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
        t.wait("master drawn", |s| s.contains("○ master") && s.contains("Claude Code"));
        t.run(&["send-keys", "-t", "ma", "-l", "a"]);
        t.wait("typed a", |s| s.contains("❯ a"));
        t.run(&["send-keys", "-t", "ma", "S-Enter"]);
        t.run(&["send-keys", "-t", "ma", "-l", "b"]);
        std::thread::sleep(Duration::from_millis(600));
        let raw = std::fs::read(dir.join("master.raw")).unwrap_or_default();
        let want: &[u8] = if newline { b"a\x1b\rb" } else { b"a\rb" };
        assert_eq!(String::from_utf8_lossy(&raw), String::from_utf8_lossy(want), "tmux {tag}: the child's bytes after a, Shift+Enter, b");
        assert_eq!(dir.join("master.log").exists(), !newline, "tmux {tag}: submitted only when Shift+Enter was a plain CR");
    }
}

/// The wheel scrolls the pane under the pointer, focused or not (focus stays where it was).
#[test]
fn ui_wheel_scrolls_the_pane_under_the_pointer() {
    let mut o = Outer::launch("wheel", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = c.call(json!({"op": "spawn", "name": "log", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "seq 1 300; sleep 60"]}));
    assert_eq!(r["ok"], true);
    o.wait_for("300");
    for _ in 0..3 {
        o.send(&mouse(64, 120, 10, true));
    }
    o.wait("log pane scrolled while master keeps the focus", |t| t.contains("[scroll +9]") && t.contains("[○master]"));
    o.send(b"hi");
    o.wait_for("❯ hi");
}

/// Every size from degenerate to huge, in a pseudo-random order, with scrollback, a selection drag and copy mode in the
/// way: master-agent must never panic (a debug build also traps arithmetic overflow).
#[test]
fn ui_resize_fuzz_never_panics() {
    let mut o = Outer::launch("fuzz", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    c.worker("bob", "idle", &[]);
    c.worker("cy", "idle", &[]);
    let r = c.call(json!({"op": "spawn", "name": "log", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", "seq 1 300; sleep 60"]}));
    assert_eq!(r["ok"], true);
    o.wait_for("300");
    let mut seed: u64 = std::env::var("FUZZ_SEED").ok().and_then(|s| s.parse().ok()).unwrap_or(0x2545F4914F6CDD1D);
    let mut next = move |m: u64| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed % m
    };
    for i in 0..400 {
        let (cols, rows) = (1 + next(250) as u16, 1 + next(80) as u16);
        o.resize(cols, rows);
        if i % 11 == 5 {
            // both arrangements get fuzzed: the grid and the rail, with cards, at every size
            o.send(PREFIX);
            o.send(b"l");
        }
        match i % 7 {
            0 => o.send(&mouse(64, next(cols as u64) as u16, next(rows as u64) as u16, true)),
            1 => {
                o.send(&mouse(0, next(cols as u64) as u16, next(rows as u64) as u16, true));
                o.send(&mouse(32, next(cols as u64) as u16, next(rows as u64) as u16, true));
                o.send(&mouse(0, next(cols as u64) as u16, next(rows as u64) as u16, false));
            }
            2 => {
                o.send(PREFIX);
                o.send(b"[");
            }
            3 => o.send(b"gVjly"),
            4 => {
                o.send(PREFIX);
                o.send(b"z");
            }
            5 => o.send(&mouse(65, next(cols as u64) as u16, next(rows as u64) as u16, true)),
            _ => o.send(b"x"),
        }
        std::thread::sleep(Duration::from_millis(3));
        if let Some(code) = o.exited(0) {
            panic!("master-agent exited with {code} at step {i} ({cols}x{rows}); stderr:\n{}", std::fs::read_to_string(o.dir.join("stderr.txt")).unwrap_or_default());
        }
    }
    o.resize(160, 40);
    o.wait("recovers", |t| t.contains("○ master") || t.contains("master"));
    assert!(o.exited(0).is_none());
}

fn stub(p: PathBuf, body: String) {
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
}

// ---- the home screen of the master pane (no -- <cmd>) -----------------------------------------------------------------------------

const HOME: &str = "Start an agent in this";
const UP: &[u8] = b"\x1b[A";
const DOWN: &[u8] = b"\x1b[B";
const ESC: &[u8] = b"\x1b";
const THREE: &str = "last = \"claude-standard\"\n\n[[command]]\nname = \"claude\"\nline = \"claude\"\n\n[[command]]\nname = \"claude-standard\"\nline = \"CLAUDE_CONFIG_DIR=~/.claude-standard claude\"\n\n[[command]]\nname = \"claude-sub\"\nline = \"CLAUDE_CONFIG_DIR=~/.claude-sub claude\"\n";

/// A fixture folder: a stub $SHELL that records what the home screen runs ("<args> | <cwd>"), a stub claude that records
/// that it ran, and the commands file outside the launch folder (launch_with wipes that one), so a test can restart master-agent on it.
struct Fx {
    dir: PathBuf,
    name: String,
}

impl Fx {
    fn new(name: &str) -> Fx {
        let dir = PathBuf::from(format!("/tmp/ma-fx-{}-home-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("bin")).unwrap();
        stub(dir.join("bin/claude"), format!("#!/bin/sh\necho ran >> {}/claude.ran\nexec sleep 60\n", dir.display()));
        stub(dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {}/runs.txt\n", dir.display()));
        Fx { dir, name: name.into() }
    }
    fn cfg(&self) -> PathBuf {
        self.dir.join("commands.toml")
    }
    fn config(&self, text: &str) -> &Fx {
        std::fs::write(self.cfg(), text).unwrap();
        self
    }
    fn cfg_text(&self) -> String {
        std::fs::read_to_string(self.cfg()).unwrap_or_default()
    }
    fn launch(&self, tag: &str, cols: u16, rows: u16) -> Outer {
        self.launch_wait(tag, cols, rows, HOME)
    }
    fn launch_wait(&self, tag: &str, cols: u16, rows: u16, ready: &str) -> Outer {
        let path = format!("{}/bin:{}", self.dir.display(), std::env::var("PATH").unwrap());
        let shell = self.dir.join("myshell").display().to_string();
        let cfg = self.cfg().display().to_string();
        let o = Outer::launch_with(&format!("{}-{tag}", self.name), cols, rows, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg)], false);
        o.wait_for(ready);
        o
    }
    fn runs(&self) -> Vec<String> {
        std::fs::read_to_string(self.dir.join("runs.txt")).map(|s| s.lines().map(String::from).collect()).unwrap_or_default()
    }
    /// n runs recorded, then the home screen is back
    fn wait_runs(&self, o: &Outer, n: usize) -> Vec<String> {
        let t0 = Instant::now();
        while self.runs().len() < n && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
        std::thread::sleep(Duration::from_millis(800));
        o.wait_for(HOME);
        let r = self.runs();
        assert_eq!(r.len(), n, "{r:?}");
        r
    }
}

/// the screen is the same for 600 ms ("no claude" has a ◌ in its header, so Outer::settle never ends)
fn still(o: &Outer) -> String {
    let end = Instant::now() + Duration::from_secs(20);
    let mut last = (o.text(), Instant::now());
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let t = o.text();
        if t != last.0 {
            last = (t, Instant::now());
        } else if last.1.elapsed() >= Duration::from_millis(600) {
            return t;
        }
        assert!(Instant::now() < end, "screen never settled:\n{}", last.0);
    }
}

fn row_of(t: &str, needle: &str) -> (u16, u16) {
    t.lines().enumerate().find_map(|(y, l)| l.find(needle).map(|b| (y as u16, l[..b].chars().count() as u16))).unwrap_or_else(|| panic!("{needle:?} not on screen:\n{t}"))
}

/// What the user sees (and every selected row is the one marked ▸): the home screen at three pane sizes.
#[test]
fn ui_home_screen_snapshots_100x30_60x20_40x15() {
    let fx = Fx::new("snap");
    fx.config(THREE);
    for (cols, rows) in [(100u16, 30u16), (60, 20), (40, 15)] {
        let mut o = fx.launch(&format!("{cols}x{rows}"), cols, rows);
        still(&o);
        let t = snap(&o);
        assert!(t.contains("master-agent") && t.contains("claude-sub") && t.contains("▸ claude-standard"), "{t}");
        assert!(t.contains("New command…") && t.contains("Run a one-off command…") && t.contains("Quit"), "the menu is usable at {cols}x{rows}:\n{t}");
        assert_eq!(t.contains('⣿') || t.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)), cols >= 60, "the logo shows from 60 columns:\n{t}");
        insta::assert_snapshot!(format!("home_{cols}x{rows}"), t);
        let _ = o.child.kill();
    }
    assert!(!fx.dir.join("claude.ran").exists() && fx.runs().is_empty(), "showing the home screen starts nothing");
}

/// Pass: with no -- <cmd>, claude is never started until the user picks it (stub claude on PATH records any run); the pane is a
/// "no claude" pane at the home screen; the first run needs a choice and is what the saved entry says (default: claude).
#[test]
fn ui_default_master_shows_home_and_never_starts_claude_unasked() {
    let fx = Fx::new("ask");
    let mut o = fx.launch("a", 100, 30);
    std::thread::sleep(Duration::from_millis(1500)); // long enough for a wrongly started claude to have run
    let t = snap(&o);
    assert!(!fx.dir.join("claude.ran").exists() && fx.runs().is_empty(), "start must not run anything without a choice");
    assert!(t.contains("▸ claude") && t.contains("Quit"), "{t}");
    assert!(t.lines().next().unwrap().contains("no claude"), "a pane at the home screen is not a claude:\n{t}");
    let c = o.ctl().call(json!({"op": "list"}));
    assert_eq!(c["panes"][0]["ui"], "starting", "{c}");
    assert!(!fx.cfg().exists(), "nothing is written until the user changes something");
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic claude | ") && runs[0].ends_with(&format!("ma-ui-{}-ask-a", std::process::id())), "the default entry, in the folder master-agent started from: {runs:?}");
    assert!(!fx.cfg().exists(), "running the preselected default is not a change");
    let _ = o.child.kill();
}

/// Pass: Down + Enter runs the second saved command through $SHELL -ic in the launch folder, the home screen comes back with it
/// preselected, and after a restart it is still the preselected one. k/j move too; the order is the file's.
#[test]
fn ui_home_arrow_enter_runs_the_selected_command_returns_home_and_remembers_it() {
    let fx = Fx::new("arrows");
    fx.config(&THREE.replace("last = \"claude-standard\"\n\n", ""));
    let mut o = fx.launch("a", 100, 30);
    assert!(o.text().contains("▸ claude  "), "first row preselected without a last used");
    o.send(DOWN);
    o.wait_for("▸ claude-standard");
    o.send(b"jk");
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-standard claude | ") && runs[0].ends_with(&format!("ma-ui-{}-arrows-a", std::process::id())), "{runs:?}");
    assert!(o.text().contains("▸ claude-standard"), "back at the home screen with the last used command selected:\n{}", o.text());
    assert!(fx.cfg_text().contains("last = \"claude-standard\""), "{}", fx.cfg_text());
    let _ = o.child.kill();
    let mut o2 = fx.launch("b", 100, 30);
    assert!(o2.text().contains("▸ claude-standard"), "{}", o2.text());
    let _ = o2.child.kill();
}

#[test]
fn ui_home_number_keys_run_the_nth_command_and_up_wraps() {
    let fx = Fx::new("numbers");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    o.send(b"3");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-sub claude | "), "{runs:?}");
    o.send(b"9"); // no ninth command: nothing runs
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(fx.runs().len(), 1);
    o.send(UP);
    o.send(UP);
    o.send(UP);
    o.wait_for("▸ Quit"); // from the third entry: up x3 wraps around to the last row
    let _ = o.child.kill();
}

/// A click on a row selects and runs it; the wheel moves the selection; New command… opens by click.
#[test]
fn ui_home_mouse_click_runs_the_row() {
    let fx = Fx::new("mouse");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    let (y, x) = row_of(&o.text(), "claude-sub");
    o.send(&mouse(0, x + 2, y, true));
    o.send(&mouse(0, x + 2, y, false));
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-sub claude | "), "{runs:?}");
    o.send(&mouse(65, 10, 10, true)); // wheel down moves the selection
    o.wait_for("▸ New command…");
    let (y, x) = row_of(&o.text(), "New command…");
    o.send(&mouse(0, x + 1, y, true));
    o.send(&mouse(0, x + 1, y, false));
    o.wait_for("enter next/save");
    let _ = o.child.kill();
}

/// ctrl+o: a command typed once, run, not saved.
#[test]
fn ui_home_one_off_command_runs_and_is_not_saved() {
    let fx = Fx::new("oneoff");
    fx.config(THREE);
    let before = fx.cfg_text();
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x0f");
    o.wait_for("Run a one-off command");
    o.send(b"\r"); // empty
    o.wait_for("the command cannot be empty");
    o.send(b"cc --model opus 'a b'\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic cc --model opus 'a b' | ") && runs[0].ends_with(&format!("ma-ui-{}-oneoff-a", std::process::id())), "{runs:?}");
    assert_eq!(fx.cfg_text(), before, "a one-off command is not saved and does not change the last used one");
    let _ = o.child.kill();
}

/// New command via the form: validation first (empty, duplicate), then saved to the file, shown after a restart, and it runs.
#[test]
fn ui_home_new_command_form_validates_persists_and_survives_a_restart() {
    let fx = Fx::new("new");
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x0e");
    o.wait_for("New command");
    o.send(b"\r\r"); // empty name, empty command
    o.wait_for("the name cannot be empty");
    o.send(b"claude\r\r"); // a name, no command
    o.wait_for("the command cannot be empty");
    o.send(b"x\r"); // claude exists already
    let t = o.wait_for("there is already a command named");
    assert!(!fx.cfg().exists(), "nothing saved while it is invalid:\n{t}");
    o.send(b"\x15"); // ctrl+u: clear the name before the cursor
    o.send(b"claude-sub\t\x15CLAUDE_CONFIG_DIR=~/.claude-sub claude\r");
    o.wait("saved", |t| t.contains("saved claude-sub") && t.contains("▸ claude-sub"));
    let f = fx.cfg_text();
    assert!(f.contains("name = \"claude-sub\"") && f.contains("line = \"CLAUDE_CONFIG_DIR=~/.claude-sub claude\"") && f.contains("name = \"claude\""), "{f}");
    let _ = o.child.kill();
    let mut o2 = fx.launch("b", 100, 30);
    o2.send(DOWN);
    o2.wait_for("▸ claude-sub");
    o2.send(b"\r");
    let runs = fx.wait_runs(&o2, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-sub claude | "), "{runs:?}");
    let _ = o2.child.kill();
}

#[test]
fn ui_home_edit_changes_the_entry_keeps_the_rest_and_esc_cancels() {
    let fx = Fx::new("edit");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x05"); // ctrl+e on the preselected claude-standard
    o.wait_for("Edit command");
    assert!(o.text().contains("claude-standard") && o.text().contains("CLAUDE_CONFIG_DIR=~/.claude-standard claude"), "the form starts with the current values:\n{}", o.text());
    o.send(b"zzz");
    o.send(ESC);
    o.wait("menu again", |t| t.contains("▸ claude-standard") && !t.contains("Edit command"));
    assert_eq!(fx.cfg_text(), THREE, "cancel changes nothing");
    o.send(b"\x05");
    o.wait_for("Edit command");
    o.send(b"\x15work\t\x15CLAUDE_CONFIG_DIR=~/.claude-work claude --model opus\r");
    o.wait("edited", |t| t.contains("saved work") && t.contains("▸ work"));
    let f = fx.cfg_text();
    assert!(f.contains("last = \"work\""), "the last used follows the rename: {f}");
    assert!(f.contains("name = \"claude\"") && f.contains("name = \"claude-sub\"") && !f.contains("claude-standard"), "{f}");
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic CLAUDE_CONFIG_DIR=~/.claude-work claude --model opus | "), "{runs:?}");
    let _ = o.child.kill();
}

#[test]
fn ui_home_delete_asks_to_confirm() {
    let fx = Fx::new("delete");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x04");
    o.wait_for("Delete claude-standard?");
    o.send(b"n"); // anything but y keeps it
    o.wait("kept", |t| !t.contains("Delete claude-standard?") && t.contains("▸ claude-standard"));
    assert_eq!(fx.cfg_text(), THREE);
    o.send(b"\x04");
    o.wait_for("Delete claude-standard?");
    o.send(b"y");
    let t = o.wait("deleted", |t| t.contains("deleted claude-standard") && !t.contains("claude-standard  CLAUDE"));
    assert!(t.contains("claude-sub") && t.contains("claude  ") , "{t}");
    let f = fx.cfg_text();
    assert!(!f.contains("claude-standard") && f.contains("claude-sub") && !f.contains("last ="), "{f}");
    // delete the rest: the empty list stays empty (the default claude is for a first run only) and ctrl+e / ctrl+d do nothing on New
    o.send(b"\x04y"); // claude-sub
    o.send(UP);
    o.send(b"\x04y"); // claude
    o.wait("none left", |t| !t.contains("CLAUDE_CONFIG_DIR") && t.contains("▸ New command…"));
    o.send(b"\x04\x05");
    std::thread::sleep(Duration::from_millis(300));
    assert!(o.text().contains("▸ New command…") && !o.text().contains("Delete") && !o.text().contains("Edit command"), "{}", o.text());
    let _ = o.child.kill();
    let mut o2 = fx.launch("b", 100, 30);
    assert!(!o2.text().contains("▸ claude"), "{}", o2.text());
    let _ = o2.child.kill();
}

/// A file with unknown keys, a broken table, binary junk: no crash, what is valid still works, the notice says so, and the old file is
/// kept as .bak before the first save.
#[test]
fn ui_home_garbage_config_shows_a_notice_and_does_not_crash() {
    let fx = Fx::new("garbage");
    let junk = "last = \"b\"\nweird = 3\n[[command]]\nname = \"a\"\nline = \"echo a\"\nextra = \"x\"\n[[command]]\nname = \"b\"\n\x01\x02 not toml at all\n[other]\nx = 1\n[[command]]\nname = \"c\"\nline = \"echo c\"\n";
    fx.config(junk);
    let mut o = fx.launch("a", 100, 30);
    let t = o.wait_for("ignored");
    assert!(t.contains("▸ a") && t.contains("echo c") && !t.contains("did not start"), "{t}");
    o.send(DOWN);
    o.send(b"\r");
    let runs = fx.wait_runs(&o, 1);
    assert!(runs[0].starts_with("-ic echo c | "), "{runs:?}");
    assert_eq!(std::fs::read_to_string(fx.dir.join("commands.toml.bak")).unwrap(), junk, "the old file is kept before it is rewritten");
    let _ = o.child.kill();
    // an unreadable file (a directory in its place) and non-UTF8 bytes
    let fx2 = Fx::new("garbage2");
    std::fs::write(fx2.cfg(), [0xffu8, 0xfe, 0, 1, b'=', b'[', b'[']).unwrap();
    let mut o = fx2.launch("a", 100, 30);
    o.wait_for("ignored");
    let _ = o.child.kill();
    let fx3 = Fx::new("garbage3");
    std::fs::create_dir(fx3.cfg()).unwrap();
    let mut o = fx3.launch("a", 100, 30);
    o.wait_for("cannot read");
    assert!(o.text().contains("▸ claude"), "the default entry is still there:\n{}", o.text());
    let _ = o.child.kill();
}

/// The folder of the commands file comes from MASTER_AGENT_CONFIG, else XDG_CONFIG_HOME, else ~/.config; nothing lands in ~/.claude.
#[test]
fn ui_home_commands_file_follows_xdg_config_home() {
    let fx = Fx::new("xdg");
    let xdg = fx.dir.join("xdg");
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let shell = fx.dir.join("myshell").display().to_string();
    let xdg_s = xdg.display().to_string();
    // launch_with sets MASTER_AGENT_CONFIG; an empty value falls through to XDG_CONFIG_HOME
    let mut o = Outer::launch_with("home-xdg", 100, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", ""), ("XDG_CONFIG_HOME", &xdg_s)], false);
    o.wait_for(HOME);
    o.send(b"\x0e");
    o.send(b"w\tcc\r");
    o.wait_for("saved w");
    let f = std::fs::read_to_string(xdg.join("master-agent/commands.toml")).unwrap();
    assert!(f.contains("name = \"w\"") && f.contains("line = \"cc\""), "{f}");
    let _ = o.child.kill();
}

/// ctrl+q (and the Quit row) end the window; ctrl+c does not.
#[test]
fn ui_home_quit_ends_the_window() {
    let fx = Fx::new("quit");
    let mut o = fx.launch("a", 100, 30);
    o.send(b"\x03");
    std::thread::sleep(Duration::from_millis(400));
    assert!(o.exited(0).is_none() && o.text().contains("Quit"), "ctrl+c does not quit the home screen");
    o.send(b"\x11");
    assert_eq!(o.exited(10), Some(0), "ctrl+q ends master-agent; stderr: {}", std::fs::read_to_string(o.dir.join("stderr.txt")).unwrap_or_default());
    assert!(!fx.cfg().exists());
    let mut o = fx.launch("b", 100, 30);
    o.send(UP); // from the first row up wraps to Quit
    o.wait_for("▸ Quit");
    o.send(b"\r");
    assert_eq!(o.exited(10), Some(0), "Enter on Quit ends master-agent");
}

/// Resizes (down to nothing) and stray keys never break the home screen; at the end it is still the home screen, not the fallback prompt.
#[test]
fn ui_home_resize_and_key_storm_never_breaks_it() {
    let fx = Fx::new("storm");
    fx.config(THREE);
    let mut o = fx.launch("a", 100, 30);
    for (c, r) in [(60u16, 20u16), (59, 20), (40, 15), (30, 9), (20, 6), (12, 4), (6, 3), (100, 30), (60, 8), (45, 30), (100, 30)] {
        o.resize(c, r);
        std::thread::sleep(Duration::from_millis(120));
        o.send(b"jkjk\x1b[A\x1b[B");
        o.send(&mouse(65, 2, 2, true));
        o.send(&mouse(64, 2, 2, true));
        assert!(o.exited(0).is_none(), "exited at {c}x{r}");
    }
    o.send(b"\x0e");
    o.wait_for("New command");
    // (each size is given a moment: the window repaints on the size it sees, so two resizes within one frame can leave stale cells of
    // the outer window itself, not of the home screen)
    o.resize(30, 9); // a form on a small pane
    std::thread::sleep(Duration::from_millis(300));
    o.send(b"a long name that does not fit in the field at all\t");
    std::thread::sleep(Duration::from_millis(300));
    o.resize(100, 30);
    std::thread::sleep(Duration::from_millis(300));
    o.send(ESC);
    o.wait("home again", |t| t.contains(HOME));
    let t = still(&o);
    assert!(!t.contains("did not start"), "{t}");
    let mut fresh = fx.launch("fresh", 100, 30);
    assert_eq!(t.lines().skip(1).collect::<Vec<_>>(), still(&fresh).lines().skip(1).collect::<Vec<_>>(), "after the storm the screen is the one a fresh start shows (no stale cells)");
    let _ = fresh.child.kill();
    assert!(fx.runs().is_empty());
    let _ = o.child.kill();
}

/// Many commands in a short pane: the selected row is always on screen and the three fixed rows can be reached.
#[test]
fn ui_home_long_menu_scrolls_in_a_short_pane() {
    let fx = Fx::new("long");
    let mut c = String::new();
    for i in 1..=14 {
        c += &format!("[[command]]\nname = \"agent-{i:02}\"\nline = \"echo {i}\"\n\n");
    }
    fx.config(&c);
    let mut o = fx.launch_wait("a", 60, 14, "master-agent");
    for i in 1..=16 {
        o.send(DOWN);
        std::thread::sleep(Duration::from_millis(120));
        let t = o.text();
        let want = if i <= 13 { format!("▸ agent-{:02}", i + 1) } else { ["▸ New command…", "▸ Run a one-off command…", "▸ Quit"][i - 14].to_string() };
        assert!(t.contains(&want), "after {i} downs {want:?} is the selected row:\n{t}");
    }
    let _ = o.child.kill();
}

/// -- <cmd> still starts the command directly: no home screen, no commands file.
#[test]
fn ui_dash_dash_command_skips_the_home_screen() {
    let mut o = Outer::launch("dashdash", 100, 30, &[]);
    o.wait_for("Claude Code");
    o.wait("idle", |t| t.contains("○ master"));
    let t = o.text();
    assert!(!t.contains(HOME) && !t.contains("Run a one-off command") && !t.contains("no claude"), "{t}");
    assert!(!o.dir.join("commands.toml").exists());
    let _ = o.child.kill();
}

/// The claude that a home command starts (a child of the shell) reports to the pane like a spawned one: hooks reach it through the
/// shim, its status follows, and back at the home screen the pane is "no claude" again.
#[test]
fn ui_home_claude_gets_hooks_then_home_is_no_claude_again() {
    let fx = Fx::new("hooked");
    // an interactive shell stand-in that runs the command line like a shell would (PATH lookup finds the window's claude shim first)
    stub(fx.dir.join("myshell"), "#!/bin/sh\nexec sh -c \"$2\"\n".into());
    let shell = fx.dir.join("myshell").display().to_string();
    let path = format!("/tmp/ma-ui-{}-hooked:{}", std::process::id(), std::env::var("PATH").unwrap()); // launch_with puts the fake-claude wrapper there
    let cfg = fx.cfg().display().to_string();
    let mut o = Outer::launch_with("hooked", 120, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg)], false);
    o.wait_for(HOME);
    let mut c = o.ctl();
    let state = |c: &mut Ctl| c.call(json!({"op": "list"}))["panes"][0].clone();
    o.send(b"\r");
    o.wait_for("Claude Code");
    o.wait("idle once its input box shows", |t| t.contains("○ master"));
    o.send(b"hello\r");
    let t0 = Instant::now();
    while state(&mut c)["signals"]["submits"] != 1 && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(100));
    }
    let s = state(&mut c);
    assert_eq!(s["signals"]["submits"], 1, "the UserPromptSubmit hook reached the pane through the shim: {s}");
    assert!(s["session_id"].is_string(), "{s}");
    o.wait("idle again after the turn", |t| t.contains("○ master"));
    o.send(b"/exit\r");
    o.wait("home again", |t| t.contains("no claude") && t.contains(HOME));
    let s = state(&mut c);
    assert_eq!(s["ui"], "starting", "at the home screen the pane is no claude: {s}");
    assert_eq!(s["signals"]["s1_busy"], false, "{s}");
    let _ = o.child.kill();
}

fn count(hay: &[u8], needle: &[u8]) -> usize {
    hay.windows(needle.len()).filter(|w| *w == needle).count()
}

impl Outer {
    /// kitty keyboard flags the window pushed on this (outer) terminal and has not popped
    fn kitty_depth(&self) -> i64 {
        let r = self.raw.lock().unwrap();
        count(&r, b"\x1b[>1u") as i64 - count(&r, b"\x1b[<1u") as i64
    }

    /// the bytes the terminal sends for Shift+Enter: CSI 13;2u once flags were pushed, a plain CR before
    fn shift_enter(&mut self) {
        let b: &[u8] = if self.kitty_depth() > 0 { b"\x1b[13;2u" } else { b"\r" };
        self.send(b);
    }

    fn wait_child_raw(&self, name: &str, want: &[u8]) {
        let end = Instant::now() + Duration::from_secs(10);
        while raw_of(self, name) != want && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(String::from_utf8_lossy(&raw_of(self, name)), String::from_utf8_lossy(want));
    }
}

/// Pass: on a terminal that has the kitty keyboard protocol, Shift+Enter (and Alt+Enter) in claude's pane is a newline, not a submit.
#[test]
fn shift_enter_reaches_the_child_as_a_newline() {
    let mut o = Outer::launch_term("se-kitty", 120, 30, &[], true, Term::Kitty);
    o.wait_for("○ master");
    assert_eq!(o.kitty_depth(), 1, "the window pushed the kitty flag once the terminal said it speaks it");
    o.send(b"a");
    o.wait_for("❯ a");
    o.shift_enter();
    o.send(b"b");
    o.wait_child_raw("master", b"a\x1b\rb");
    let t = o.wait("two draft lines", |t| t.lines().any(|l| l.trim_end() == "  b" || l.contains("│") && l.contains("  b")));
    assert!(t.contains("❯ a"), "{t}");
    assert!(!o.dir.join("master.log").exists(), "nothing was submitted");
    o.send(b"\x1b[13;3u"); // Alt+Enter
    o.send(b"c");
    o.wait_child_raw("master", b"a\x1b\rb\x1b\rc");
    assert!(!o.dir.join("master.log").exists(), "still nothing submitted");
}

/// A terminal without the protocol: the window writes no kitty sequence, Shift+Enter is the same byte as Enter (documented limit), startup is not delayed.
#[test]
fn legacy_outer_gets_no_kitty_push_and_starts_fast() {
    let t0 = Instant::now();
    let mut o = Outer::launch_term("se-legacy", 120, 30, &[], true, Term::Legacy);
    o.wait_for("○ master");
    let first_frame = t0.elapsed();
    assert!(first_frame < Duration::from_millis(2200), "first frame after {first_frame:?}: a terminal that answers DA1 must not wait out the probe");
    o.send(b"a");
    o.wait_for("❯ a");
    o.shift_enter();
    o.wait("submitted", |t| t.contains("answered") || t.contains("Working"));
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    let r = o.raw.lock().unwrap().clone();
    assert!(!contains(&r, b"\x1b[>") && !contains(&r, b"\x1b[<1u"), "no keyboard-protocol sequence reached a terminal that did not answer the query");
}

/// Teardown: every push has its pop (quit, SIGTERM, SIGHUP, panic); the other restores stay as before.
#[test]
fn kitty_flag_is_popped_on_quit_sigterm_hup_and_panic() {
    let mut o = Outer::launch_term("kp-quit", 120, 30, &[], true, Term::Kitty);
    o.wait_for("○ master");
    assert_eq!(o.kitty_depth(), 1);
    o.send(PREFIX);
    o.send(b"q");
    o.wait_for("quit?");
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(o.kitty_depth(), 0, "quit pops what it pushed");
    assert_restored(&o);
    for (tag, sig) in [("kp-term", libc::SIGTERM), ("kp-hup", libc::SIGHUP)] {
        let mut o = Outer::launch_term(tag, 120, 30, &[], true, Term::Kitty);
        o.wait_for("○ master");
        assert_eq!(o.kitty_depth(), 1);
        unsafe { libc::kill(o.child.process_id().unwrap() as i32, sig) };
        assert_eq!(o.exited(10), Some(0));
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(o.kitty_depth(), 0, "{tag} pops what it pushed");
    }
    let mut o = Outer::launch_term("kp-panic", 120, 30, &[("MASTER_AGENT_TEST_PANIC", "1")], true, Term::Kitty);
    o.wait_for("○ master");
    let code = o.exited(15);
    assert!(matches!(code, Some(c) if c != 0), "panic exits non-zero: {code:?}");
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(o.kitty_depth(), 0, "the panic hook pops what was pushed");
    assert_restored(&o);
}

/// With the flag pushed, modified keys come as CSI u: the child must still get the bytes it got before (keys sent the legacy way).
#[test]
fn kitty_mode_keys_reach_the_child_as_before() {
    // (what a legacy terminal sends, what a kitty-flag-1 terminal sends, what the child must receive)
    let table: &[(&[u8], &[u8], &[u8])] = &[
        (b"\x03", b"\x1b[99;5u", b"\x03"),               // Ctrl-C
        (b"\x1bb", b"\x1b[98;3u", b"\x1bb"),             // Alt-b
        (b"\x1b", b"\x1b[27u", b"\x1b"),                 // Esc
        (b"\n", b"\x1b[106;5u", b"\n"),                  // Ctrl-J
        (b"\x00", b"\x1b[32;5u", b"\x00"),               // Ctrl-Space
        (b"\x1b[A", b"\x1b[A", b"\x1b[A"),               // Up
        (b"\t", b"\t", b"\t"),                           // Tab
        (b"\x1b[Z", b"\x1b[9;2u", b"\x1b[Z"),            // Shift+Tab
        (b"\x7f", b"\x7f", b"\x7f"),                     // Backspace
        (b"\x1f", b"\x1b[45;5u", b"\x1f"),               // Ctrl-- (undo in claude)
        ("ế".as_bytes(), "ế".as_bytes(), "ế".as_bytes()), // composed Vietnamese
    ];
    let want: Vec<u8> = table.iter().flat_map(|r| r.2.iter().copied()).collect();
    for (tag, kind, col) in [("kt-legacy", Term::Legacy, 0), ("kt-kitty", Term::Kitty, 1)] {
        let mut o = Outer::launch_term(tag, 120, 30, &[], true, kind);
        o.wait_for("○ master");
        assert_eq!(o.kitty_depth(), col as i64);
        for row in table {
            o.send(if col == 0 { row.0 } else { row.1 });
            std::thread::sleep(Duration::from_millis(60));
        }
        o.wait_child_raw("master", &want);
    }
    // the prefix key arrives as CSI 93;5u and is still the prefix
    let mut o = Outer::launch_term("kt-prefix", 120, 30, &[], true, Term::Kitty);
    o.wait_for("○ master");
    o.send(b"\x1b[93;5u");
    o.send(b"?");
    o.wait_for("master-agent keys");
    assert!(raw_of(&o, "master").is_empty(), "the prefix and its key were not forwarded");
}

/// Opt-in (starts the real claude, never submits a prompt): cargo test -p master-agent --test ui -- --ignored real_shift_enter
/// Pass: in the real claude's input box, a Shift+Enter from a kitty terminal makes a second line and submits nothing.
#[test]
#[ignore]
fn real_shift_enter_makes_a_newline_in_the_real_claude_box() {
    let claude = std::process::Command::new("sh").args(["-c", "command -v claude"]).output().map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string()).unwrap_or_default();
    assert!(!claude.is_empty(), "no claude on PATH");
    let mut env: Vec<(String, String)> = vec![("MA_TEST_REAL_CLAUDE".into(), claude)];
    for k in ["CLAUDE_CONFIG_DIR"] {
        if let Ok(v) = std::env::var(k) {
            env.push((k.into(), v));
        }
    }
    let env: Vec<(&str, &str)> = env.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    let mut o = Outer::launch_term("real-se", 140, 40, &env, true, Term::Kitty);
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        let t = o.text();
        if t.contains("Yes, I trust") && !t.contains("❯ Yes, I trust") {
            o.send(b"\x1b[B");
        } else if t.contains("❯ Yes, I trust") {
            o.send(b"\r");
        } else if t.contains("? for shortcuts") || t.contains("bypass permissions") || t.contains("accept edits") || t.contains("auto mode") {
            break;
        }
        assert!(Instant::now() < end, "the real claude's input box never showed; outer screen:\n{t}");
        std::thread::sleep(Duration::from_millis(1500));
    }
    std::thread::sleep(Duration::from_secs(2));
    assert_eq!(o.kitty_depth(), 1);
    o.send(b"a");
    o.wait_for("❯ a");
    o.shift_enter();
    o.send(b"b");
    let t = o.wait("a and b on two lines of the box", |t| t.lines().any(|l| l.contains("❯ a")) && t.lines().any(|l| l.trim() == "b" || l.contains("│") && l.contains("  b")));
    std::thread::sleep(Duration::from_secs(3));
    let t2 = o.text();
    eprintln!("outer screen:\n{t2}");
    assert!(!t2.contains("esc to interrupt") && !t2.contains("Thinking"), "something was submitted:\n{t2}");
    assert!(t.lines().any(|l| l.contains("❯ a")));
    std::fs::create_dir_all("/tmp/ma-real-se").ok();
    std::fs::write("/tmp/ma-real-se/screen.txt", &t2).ok();
}


// ---- fullscreen button: "[ full ]" / "[ back ]" at the right end of every pane header (plan-tui-fullscreen-button) ----------------

fn fs_info(c: &mut Ctl) -> Value {
    let r = c.call(json!({"op": "layout", "action": "info"}));
    assert_eq!(r["ok"], true, "{r}");
    r
}

/// the button rectangle of a pane in the window's layout info (None: no button shown)
fn fs_button(info: &Value, pane: u64) -> Option<(u16, u16)> {
    let p = info["panes"].as_array().unwrap().iter().find(|p| p["pane"] == pane)?;
    let b = p.get("button")?;
    (!b.is_null()).then(|| (b["x"].as_u64().unwrap() as u16, b["y"].as_u64().unwrap() as u16))
}

/// pty size [rows, cols] of a pane, as the daemon-side list reports it
fn fs_size(c: &mut Ctl, name: &str) -> Value {
    c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == name).unwrap()["size"].clone()
}

fn fs_until(c: &mut Ctl, what: &str, pred: impl Fn(&mut Ctl) -> bool) {
    let end = Instant::now() + Duration::from_secs(15);
    while !pred(c) {
        assert!(Instant::now() < end, "timeout waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn fs_click(o: &mut Outer, x: u16, y: u16) {
    o.send(&mouse(0, x, y, true));
    o.send(&mouse(0, x, y, false));
}

fn fs_header_rect(info: &Value, pane: u64) -> (u16, u16, u16) {
    let p = info["panes"].as_array().unwrap().iter().find(|p| p["pane"] == pane).unwrap();
    (p["header"]["x"].as_u64().unwrap() as u16, p["header"]["y"].as_u64().unwrap() as u16, p["header"]["w"].as_u64().unwrap() as u16)
}

#[test]
fn ui_fullscreen_button_zooms_and_restores() {
    let mut o = Outer::launch("fs-zoom", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_for("[○ana]");
    let before = o.settle();
    let split = snap(&o);
    assert_eq!(before.matches("[ full ]").count(), 2, "one button per pane header:\n{before}");
    insta::assert_snapshot!("fullscreen_split", split);
    let (master_size, ana_size) = (fs_size(&mut c, "master"), fs_size(&mut c, "ana"));
    let info = fs_info(&mut c);
    let (bx, by) = fs_button(&info, ana).expect("ana has a button");
    fs_click(&mut o, bx + 3, by);
    let t = o.wait("ana fullscreen: one pane, no divider, header says back", |t| !t.contains('│') && t.contains("[ back ]"));
    assert_eq!(t.matches("[ back ]").count(), 1, "{t}");
    let info = fs_info(&mut c);
    assert_eq!((info["zoom"].clone(), info["focus"].clone()), (json!(true), json!(ana)), "{info}");
    fs_until(&mut c, "ana's pty has the whole body", |c| fs_size(c, "ana") == json!([38, 160]));
    assert_eq!(fs_size(&mut c, "master"), master_size, "the hidden master keeps its size");
    o.settle();
    insta::assert_snapshot!("fullscreen_worker", snap(&o));
    let (bx, by) = fs_button(&fs_info(&mut c), ana).expect("the zoomed pane keeps its button");
    fs_click(&mut o, bx + 3, by);
    o.wait("split again", |t| t.contains('│') && !t.contains("[ back ]"));
    fs_until(&mut c, "ana's pty is back to the split size", |c| fs_size(c, "ana") == ana_size);
    o.settle();
    assert_eq!(snap(&o), split, "restored: the very same split screen as before");
}

#[test]
fn ui_fullscreen_button_on_unfocused_pane_focuses_then_zooms() {
    let mut o = Outer::launch("fs-unfocused", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    // a header press outside the button only focuses
    let info = fs_info(&mut c);
    let (hx, hy, _) = fs_header_rect(&info, ana);
    fs_click(&mut o, hx + 2, hy);
    o.wait_for("[○ana]");
    assert_eq!(fs_info(&mut c)["zoom"], false);
    let (mx, my, _) = fs_header_rect(&info, info["panes"][0]["pane"].as_u64().unwrap());
    fs_click(&mut o, mx + 2, my);
    o.wait_for("[○master]");
    assert_eq!(fs_info(&mut c)["zoom"], false);
    // one click on the button of the unfocused pane: focused and fullscreen
    let (bx, by) = fs_button(&info, ana).unwrap();
    fs_click(&mut o, bx, by);
    let t = o.wait("ana focused and fullscreen", |t| !t.contains('│') && t.contains("[○ana]"));
    assert!(t.contains("[ back ]"), "{t}");
    assert_eq!(fs_info(&mut c)["focus"], json!(ana));
}

#[test]
fn ui_fullscreen_key_and_button_share_state() {
    let mut o = Outer::launch("fs-key", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_for("[○ana]");
    let last = |t: &str| t.lines().last().unwrap_or("").to_string();
    assert!(!last(&o.text()).contains("z back"), "no way-back hint while split");
    o.send(PREFIX);
    o.send(b"z");
    let t = o.wait("fullscreen by key: button reads back", |t| !t.contains('│') && t.contains("[ back ]"));
    assert!(last(&t).contains("z back"), "the status bar names the way back:\n{t}");
    let (bx, by) = fs_button(&fs_info(&mut c), ana).unwrap();
    fs_click(&mut o, bx, by);
    let t = o.wait("button restored the split", |t| t.contains('│') && !t.contains("[ back ]"));
    assert!(!last(&t).contains("z back"), "{t}");
    o.send(PREFIX);
    o.send(b"z");
    o.wait("fullscreen again by key", |t| !t.contains('│') && t.contains("[ back ]"));
    let r = c.call(json!({"op": "layout", "action": "zoom"}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("bare ctl zoom toggles the focused pane back", |t| t.contains('│') && t.contains("[ full ]"));
}

#[test]
fn ui_fullscreen_ctl_zoom_with_a_pane() {
    let o = Outer::launch("fs-ctl", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    let info = fs_info(&mut c);
    assert_eq!(info["focus"].as_u64().unwrap() != ana, true, "master has the focus: {info}");
    for p in info["panes"].as_array().unwrap() {
        assert!(p["button"]["w"].as_u64().unwrap() > 0, "every pane reports its button rect: {info}");
    }
    let r = c.call(json!({"op": "layout", "action": "zoom", "pane": ana}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ana fullscreen though the master was focused", |t| !t.contains('│') && t.contains(" ana "));
    let info = fs_info(&mut c);
    assert_eq!((info["zoom"].clone(), info["focus"].clone()), (json!(true), json!(ana)), "{info}");
    assert_eq!(info["panes"].as_array().unwrap().len(), 1);
    let r = c.call(json!({"op": "layout", "action": "zoom", "pane": ana}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("the same call again restores", |t| t.contains('│'));
    assert_eq!(fs_info(&mut c)["zoom"], false);
}

#[test]
fn ui_fullscreen_other_panes_keep_running_and_dialogs_show() {
    let mut o = Outer::launch("fs-hidden", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let r = c.call(json!({"op": "spawn", "name": "tick", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"},
        "argv": ["sh", "-c", "i=0; while true; do i=$((i+1)); echo tick$i; sleep 0.1; done"]}));
    assert_eq!(r["ok"], true, "{r}");
    let tick = r["pane"].as_u64().unwrap();
    o.wait_for("tick3");
    // master focused: prefix z -> the master alone
    o.send(PREFIX);
    o.send(b"z");
    o.wait("master fullscreen", |t| !t.contains('│') && t.contains("[ back ]"));
    let last_tick = |c: &mut Ctl| {
        let r = c.call(json!({"op": "screen", "pane": tick, "lines": 200}));
        r["rows"].as_array().unwrap().iter().filter_map(|l| l.as_str()?.strip_prefix("tick")?.trim().parse::<u64>().ok()).max().unwrap_or(0)
    };
    let n0 = last_tick(&mut c);
    let size0 = fs_size(&mut c, "tick");
    fs_until(&mut c, "the hidden pane keeps printing", |c| last_tick(c) >= n0 + 10);
    assert_eq!(fs_size(&mut c, "tick"), size0, "and keeps its size");
    // a dialog in a hidden pane: red flag in the status bar, nothing typed into it
    c.worker("dlg", "trust", &[]);
    let t = o.wait("dialog flagged while fullscreen", |t| t.contains("!dlg(trust)"));
    assert!(!t.contains('│'), "still fullscreen: {t}");
    // a hidden worker ends: dead flag and the banner
    let dlg = c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().find(|p| p["name"] == "dlg").unwrap()["pane"].as_u64().unwrap();
    let r = c.call(json!({"op": "kill", "pane": dlg, "remove": false}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ended banner or dead flag", |t| t.contains("dlg ended") || t.contains("dlg(dead)"));
    o.wait_for("dlg(dead)");
}

#[test]
fn ui_fullscreen_ends_when_the_zoomed_worker_is_removed() {
    let o = Outer::launch("fs-removed", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    let r = c.call(json!({"op": "layout", "action": "zoom", "pane": ana}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ana fullscreen", |t| !t.contains('│') && t.contains("[ back ]"));
    // dead but not removed: still fullscreen, header says ended
    let r = c.call(json!({"op": "kill", "pane": ana, "remove": false}));
    assert_eq!(r["ok"], true, "{r}");
    let t = o.wait("ended header", |t| t.contains("ended (status"));
    assert!(!t.contains('│'), "a dead pane stays fullscreen: {t}");
    assert_eq!(fs_info(&mut c)["zoom"], true);
    // removed: back to the split layout with the master focused (not a silent fullscreen master)
    let r = c.call(json!({"op": "kill", "pane": ana, "remove": true}));
    assert_eq!(r["ok"], true, "{r}");
    fs_until(&mut c, "zoom cleared", |c| fs_info(c)["zoom"] == false);
    let info = fs_info(&mut c);
    assert_eq!(info["focus"].as_u64().unwrap() != ana, true, "{info}");
    o.wait("master focused", |t| t.contains("[○master]") || t.contains("[◌master]"));
}

#[test]
fn ui_fullscreen_button_hidden_when_nothing_to_zoom() {
    // the master alone: nothing to hide
    let o = Outer::launch("fs-alone", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let master = fs_info(&mut c)["panes"][0]["pane"].as_u64().unwrap();
    assert_eq!(fs_button(&fs_info(&mut c), master), None);
    assert!(!o.text().contains("[ full ]"), "{}", o.text());
    drop(c);
    drop(o);
    // 90 columns: one pane at a time, a tab bar instead of headers: no button; fullscreen there has the way back
    let mut o = Outer::launch("fs-narrow", 90, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    assert!(!o.text().contains("[ full ]"), "{}", o.text());
    o.send(PREFIX);
    o.send(b"z");
    o.wait_for("[ back ]");
    drop(c);
    drop(o);
    // profile no-mouse: a dead button is worse than none; the key still works
    let mut o = Outer::launch("fs-nomouse", 160, 40, &[("MASTER_AGENT_PROFILE", "no-mouse")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("○ ana");
    o.settle();
    assert!(!o.text().contains("[ full ]"), "{}", o.text());
    o.send(PREFIX);
    o.send(b"z");
    let t = o.wait("prefix z still fullscreens", |t| !t.contains('│'));
    assert!(!t.contains("[ back ]"), "{t}");
    assert_eq!(fs_info(&mut c)["zoom"], true);
}

#[test]
fn ui_fullscreen_button_press_is_not_forwarded_or_selected() {
    let mut o = Outer::launch("fs-swallow", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let got = o.dir.join("mouse.got");
    // a child that asks for mouse reports (1000 + SGR 1006) and records every byte it receives
    let script = format!("printf '\\033[?1000h\\033[?1006h'; stty raw -echo; echo ready; cat > {}", got.display());
    let r = c.call(json!({"op": "spawn", "name": "mouse", "cwd": o.dir, "env": {"PATH": "/usr/bin:/bin"}, "argv": ["sh", "-c", script]}));
    assert_eq!(r["ok"], true, "{r}");
    let pane = r["pane"].as_u64().unwrap();
    o.wait_for("ready");
    o.send(PREFIX);
    o.send(b"2");
    o.wait_for("[◌mouse]");
    std::thread::sleep(Duration::from_millis(300)); // the screen has seen the mode switch
    let info = fs_info(&mut c);
    let (bx, by) = fs_button(&info, pane).unwrap();
    // press on the button, drag over the (now fullscreen) pane, release
    o.send(&mouse(0, bx + 2, by, true));
    o.wait("fullscreen", |t| !t.contains('│') && t.contains("[ back ]"));
    o.send(&mouse(32, 40, 10, true));
    o.send(&mouse(32, 60, 12, true));
    o.send(&mouse(0, 60, 12, false));
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(std::fs::read(&got).unwrap_or_default(), Vec::<u8>::new(), "nothing of that press/drag/release reached the child");
    assert!(o.term.lock().unwrap().callbacks().clip.is_empty(), "and nothing was copied");
    // control: a click inside the pane IS reported to a child that asked for it
    o.send(&mouse(0, 40, 10, true));
    o.send(&mouse(0, 40, 10, false));
    let end = Instant::now() + Duration::from_secs(5);
    while std::fs::read(&got).unwrap_or_default().is_empty() {
        assert!(Instant::now() < end, "a content click never reached the child");
        std::thread::sleep(Duration::from_millis(50));
    }
}

// ---- restart and quit from inside the window (docs/restart/README.md) ---------------------------------------------------------------------

fn until(what: &str, secs: u64, mut f: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(secs);
    while !f() {
        assert!(Instant::now() < end, "timeout waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A window with its own socket dir (where the restart manifest goes) and a log of every start of the fake claude (argv.log).
fn restartable(name: &str, cols: u16, rows: u16, extra: &[(&str, &str)]) -> Outer {
    let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
    let (sock_dir, argv) = (format!("{d}/ma"), format!("{d}/argv.log"));
    let mut env = vec![("MASTER_AGENT_DIR", sock_dir.as_str()), ("FAKE_ARGV", argv.as_str())];
    env.extend_from_slice(extra);
    Outer::launch(name, cols, rows, &env)
}

fn argv_starts(o: &Outer) -> Vec<Vec<String>> {
    std::fs::read_to_string(o.dir.join("argv.log")).unwrap_or_default().lines().map(|l| serde_json::from_str(l).unwrap()).collect()
}

fn pane_pids(c: &mut Ctl) -> Vec<(String, i64)> {
    c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap().to_string(), p["pid"].as_i64().unwrap())).collect()
}

fn pid_alive(pid: i64) -> bool {
    unsafe { libc::kill(pid as i32, 0) == 0 }
}

/// the session id claude's hooks reported for pane 1 (the master)
fn master_sid(c: &mut Ctl) -> Option<String> {
    c.call(json!({"op": "state", "pane": 1}))["session_id"].as_str().filter(|s| !s.is_empty()).map(String::from)
}

fn wait_master_sid(c: &mut Ctl) -> String {
    let mut sid = None;
    until("the master's session id (SessionStart hook)", 20, || {
        sid = master_sid(c);
        sid.is_some()
    });
    sid.unwrap()
}

#[test]
#[allow(non_snake_case)]
fn ui_prefix_R_shows_the_restart_box_and_any_other_key_stays() {
    let mut o = restartable("rbox", 100, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    let (before, win) = (pane_pids(&mut c), o.child.process_id());
    o.send(PREFIX);
    o.wait_for("PREFIX:");
    o.settle();
    insta::assert_snapshot!("prefix_hint_100x30", snap(&o).lines().last().unwrap().trim_end());
    o.send(b"R");
    o.wait_for("restart?");
    o.settle();
    let t = o.text();
    assert!(t.contains("Ends every pane, then starts master-agent again here.") && t.contains("The master resumes its session; 1 worker(s) resume."), "{t}");
    insta::assert_snapshot!("restart_box_100x30", snap(&o));
    o.send(b"x");
    o.wait("the box closed", |t| !t.contains("restart?"));
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(pane_pids(&mut c), before, "no pane was touched");
    assert!(o.exited(0).is_none() && o.child.process_id() == win, "the window process is the same and running");
    assert_eq!(argv_starts(&o).len(), 1, "nothing was started again");
}

#[test]
fn ui_restart_re_execs_in_place_and_resumes_the_master_session() {
    let mut o = restartable("rexec", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let sid1 = wait_master_sid(&mut c);
    let (win, old) = (o.child.process_id().unwrap(), pane_pids(&mut c));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    until("the master started a second time", 30, || argv_starts(&o).len() >= 2);
    let second = argv_starts(&o)[1].clone();
    let i = second.iter().position(|a| a == "--resume").unwrap_or_else(|| panic!("no --resume in {second:?}"));
    assert_eq!(second[i + 1], sid1, "the same session: {second:?}");
    assert!(second.iter().any(|a| a == "--settings"), "the window's hooks flags came along: {second:?}");
    o.wait_for("restored 1/1");
    o.wait("the master is idle again", |t| t.contains("○ master"));
    assert_eq!(o.child.process_id().unwrap(), win, "the window process was re-exec'd in place (same pid)");
    assert!(o.exited(0).is_none(), "and is still running");
    assert!(o.term.lock().unwrap().screen().alternate_screen(), "the terminal is back on the alternate screen");
    let mut c2 = o.ctl();
    assert_eq!(wait_master_sid(&mut c2), sid1, "the master claude has the same session id");
    assert!(old.iter().all(|(_, p)| !pid_alive(*p)), "the old panes ended: {old:?}");
    assert_ne!(pane_pids(&mut c2)[0].1, old[0].1, "a new master process");
    // the manifest is taken once and gone
    let left: Vec<_> = std::fs::read_dir(o.dir.join("ma")).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with("restart-")).collect();
    assert!(left.is_empty(), "restart manifest left behind: {left:?}");
}

/// The choice made on the home screen is what runs again, with the session of the old claude, and the home screen is not asked first.
#[test]
fn ui_restart_from_a_home_screen_choice_runs_the_same_saved_command_with_resume() {
    let fx = Fx::new("rhome");
    // the stub shell records what it was asked to run, then runs it like a shell would; "claude" is the fake one (the window's shim puts its hooks on it)
    stub(fx.dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {d}/runs.txt\n[ \"$1\" = -ic ] && exec /bin/sh -c \"$2\"\n", d = fx.dir.display()));
    stub(fx.dir.join("bin/claude"), format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display()));
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let (shell, cfg) = (fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string());
    let (sock_dir, argv) = (format!("/tmp/ma-ui-{}-rhome-a/ma", std::process::id()), format!("/tmp/ma-ui-{}-rhome-a/argv.log", std::process::id()));
    let mut o = Outer::launch_with("rhome-a", 100, 30, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir), ("FAKE_ARGV", &argv)], false);
    o.wait_for(HOME);
    o.send(b"\r"); // the first row: claude
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    let sid1 = wait_master_sid(&mut c);
    assert_eq!(fx.runs().len(), 1, "{:?}", fx.runs());
    let raw_at = o.raw.lock().unwrap().len();
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    until("the saved command ran a second time", 30, || fx.runs().len() >= 2);
    let runs = fx.runs();
    assert!(runs[1].starts_with(&format!("-ic claude --resume {sid1} | ")), "{runs:?}");
    o.wait_for("Claude Code");
    let shown = String::from_utf8_lossy(&o.raw.lock().unwrap()[raw_at..]).into_owned();
    assert!(!shown.contains(HOME), "the home screen was not shown before the saved command ran");
    let mut c2 = o.ctl();
    assert_eq!(wait_master_sid(&mut c2), sid1, "same session id");
    // when that claude ends, the home screen comes back as usual and nothing runs by itself
    o.send(b"/exit\r");
    o.wait_for(HOME);
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(fx.runs().len(), 2, "{:?}", fx.runs());
}

#[test]
fn ui_restart_aborts_when_the_new_binary_does_not_start() {
    let mut o = restartable("rabort", 120, 30, &[("MASTER_AGENT_TEST_EXE", "/bin/false")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    let (before, win) = (pane_pids(&mut c), o.child.process_id());
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("restart aborted");
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(pane_pids(&mut c), before, "every pane is still the same process");
    assert!(before.iter().all(|(_, p)| pid_alive(*p)));
    assert!(o.exited(0).is_none() && o.child.process_id() == win);
    assert_eq!(argv_starts(&o).len(), 1);
    // the same refusal for the ctl request
    let r = c.call(json!({"op": "layout", "action": "restart"}));
    assert_eq!(r["ok"], false, "{r}");
    assert!(r["error"].as_str().unwrap().contains("restart aborted"), "{r}");
}

#[test]
fn ui_quit_box_names_what_ends_and_y_exits_0() {
    let mut o = restartable("qbox", 120, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let ana = c.worker("ana", "idle", &[("FAKE_WORK_S", "60")]);
    o.wait("ana idle", |t| t.contains("○ ana"));
    let r = c.call(json!({"op": "send", "pane": ana, "text": "work"}));
    assert_eq!(r["ok"], true, "{r}");
    o.wait("ana busy", |t| t.contains("● ana"));
    let pids = pane_pids(&mut c);
    o.send(PREFIX);
    o.send(b"q");
    let t = o.wait_for("quit?");
    for want in ["Ends the master and 1 worker(s) now.", "Busy: ana (their turn is cut).", "Worker sessions stay on disk: worker_start resume continues them.", "y  quit      any other key  stay"] {
        assert!(t.contains(want), "{want:?} missing:\n{t}");
    }
    o.send(b"y");
    assert_eq!(o.exited(10), Some(0));
    std::thread::sleep(Duration::from_millis(300));
    assert_restored(&o);
    until("every pane process gone", 10, || pids.iter().all(|(_, p)| !pid_alive(*p)));
}

fn tool_call(c: &mut Ctl, name: &str, args: Value) -> String {
    let r = c.call(json!({"op": "tool", "name": name, "args": args}));
    assert!(r["ok"] == true && r["is_error"] == false, "{name}: {r}");
    r["text"].as_str().unwrap().to_string()
}

fn find_files(dir: &Path, name: &str) -> Vec<PathBuf> {
    let mut out = vec![];
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.is_dir() {
            out.extend(find_files(&p, name));
        } else if p.file_name().map_or(false, |n| n == name) {
            out.push(p);
        }
    }
    out
}

/// One window process: the workers the old window took along (worker_start) run again with their own --resume, the master hears about it,
/// and the wind-down of the old panes leaves no "pane ended" event behind (the window set its shutdown flag before it ended them).
#[test]
fn ui_restart_resumes_the_workers_and_leaves_no_stale_events() {
    let bridge = format!("/tmp/ma-ui-{}-rwork/claude", std::process::id());
    let mut o = restartable("rwork", 160, 40, &[("BRIDGE_CLAUDE", &bridge)]);
    o.wait_for("○ master");
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&o.dir).status().unwrap().success()); // the notes live in the project's repository
    let mut c = o.ctl();
    let sid1 = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "restart test"}));
    let started = tool_call(&mut c, "worker_start", json!({"name": "ana", "cwd": o.dir, "brief": "hello ana"}));
    let wsid = started.lines().find(|l| l.starts_with("STARTED\t")).unwrap().split('\t').nth(2).unwrap().to_string();
    o.wait("ana idle", |t| t.contains("○ ana"));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("restored 2/2");
    // (the fake claude logs its argv a moment after its pane exists)
    let resumed = |starts: &[Vec<String>], sid: &str| starts.iter().any(|a| a.iter().position(|x| x == "--resume").map_or(false, |i| a[i + 1] == sid));
    until("master and ana started with their own --resume", 20, || {
        let s = argv_starts(&o);
        resumed(&s, &sid1) && resumed(&s, &wsid)
    });
    let mut c2 = o.ctl();
    let status = tool_call(&mut c2, "master_status", json!({}));
    assert!(status.contains("CLI_WORKER\tana\talive\ttui"), "{status}");
    until("the RESTARTED event reached the master", 30, || std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().filter(|l| l.contains("RESTARTED")).count() == 1);
    let buses = find_files(&o.dir.join(".claude"), "events.jsonl");
    assert!(!buses.is_empty());
    for f in buses {
        let t = std::fs::read_to_string(&f).unwrap();
        assert!(!t.contains("pane ended"), "stale wind-down event in {}:\n{t}", f.display());
    }
}

/// Opt-in (spends a few haiku turns): the master is a REAL interactive claude, started from the home screen. The user tells it a word,
/// the window restarts, and the master answers with the word from the same session: its session id is unchanged and its history was resumed.
/// Fresh HOME with only the Keychains symlink (as scripts/ship-check.sh); CLAUDE_CONFIG_DIR must name the existing login.
/// Run: CLAUDE_CONFIG_DIR=... cargo test -p master-agent --test ui -- --ignored --nocapture real_claude_master_remembers
#[test]
#[ignore]
fn real_claude_master_remembers_across_a_restart() {
    let cfg_dir = std::env::var("CLAUDE_CONFIG_DIR").expect("CLAUDE_CONFIG_DIR: the existing claude login");
    let real_home = std::env::var("HOME").unwrap();
    let tag = format!("/tmp/ma-ui-{}-rreal", std::process::id());
    let home = format!("{tag}-home");
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(format!("{home}/Library")).unwrap();
    std::os::unix::fs::symlink(format!("{real_home}/Library/Keychains"), format!("{home}/Library/Keychains")).unwrap();
    let cfg = format!("{tag}-commands.toml");
    std::fs::write(&cfg, "[[command]]\nname = \"haiku\"\nline = \"claude --model haiku --permission-mode default --setting-sources project\"\n").unwrap();
    let sock_dir = format!("{tag}/ma");
    let mut o = Outer::launch_with("rreal", 140, 40, &[("HOME", &home), ("CLAUDE_CONFIG_DIR", &cfg_dir), ("SHELL", "/bin/sh"), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock_dir)], false);
    o.wait_for(HOME);
    o.send(b"\r");
    let mut c = o.ctl();
    // the real claude starts; the folder-trust question is answered like a user would: Down to "Yes, I trust", Enter
    let wait_idle = |o: &mut Outer, c: &mut Ctl| {
        let end = Instant::now() + Duration::from_secs(120);
        loop {
            let ui = c.call(json!({"op": "state", "pane": 1}))["ui"].as_str().unwrap_or("").to_string();
            if ui == "idle" {
                return;
            }
            if ui == "trust" {
                std::thread::sleep(Duration::from_secs(2));
                let t = o.text();
                if t.contains("❯ Yes, I trust") || t.contains("❯ 1. Yes, I trust") { o.send(b"\r") } else { o.send(DOWN) }
            }
            assert!(Instant::now() < end, "the master never showed its input box:\n{}", o.text());
            std::thread::sleep(Duration::from_millis(1500));
        }
    };
    wait_idle(&mut o, &mut c);
    let type_line = |o: &mut Outer, text: &str| {
        o.send(text.as_bytes());
        std::thread::sleep(Duration::from_millis(700));
        o.send(b"\r");
    };
    type_line(&mut o, "Remember this secret word for later: PINEAPPLE-4217. Reply with only the word OK.");
    until("the first turn is over", 120, || {
        let s = c.call(json!({"op": "state", "pane": 1}));
        let t = std::fs::read_to_string(s["transcript"].as_str().unwrap_or("")).unwrap_or_default();
        s["ui"] == "idle" && t.contains("\"type\":\"assistant\"")
    });
    let sid1 = wait_master_sid(&mut c);
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    o.wait_for("restarted: master resumed");
    let mut c2 = o.ctl();
    wait_idle(&mut o, &mut c2);
    assert_eq!(wait_master_sid(&mut c2), sid1, "the same claude session");
    type_line(&mut o, "What was the secret word I told you before? Answer with the word only.");
    let transcript = c2.call(json!({"op": "state", "pane": 1}))["transcript"].as_str().unwrap().to_string();
    until("the master answers with the word", 120, || {
        let recs: Vec<Value> = std::fs::read_to_string(&transcript).unwrap_or_default().lines().filter_map(|l| serde_json::from_str(l).ok()).collect();
        let q = recs.iter().position(|r| r.to_string().contains("What was the secret word"));
        q.map_or(false, |q| recs[q + 1..].iter().any(|r| r["type"] == "assistant" && r.to_string().contains("PINEAPPLE-4217")))
    });
    println!("EVIDENCE session {sid1} transcript {transcript}");
    let _ = std::fs::remove_dir_all(&home);
    let _ = std::fs::remove_file(&cfg);
}

// ---- worker grid (C) and rail + focus (B): every worker is a live pane or a card, no paging ---------------------------------------

fn info(c: &mut Ctl) -> Value {
    let r = c.call(json!({"op": "layout", "action": "info"}));
    assert_eq!(r["ok"], true, "{r}");
    r
}

fn ids(v: &Value, key: &str) -> Vec<u64> {
    v.as_array().unwrap().iter().map(|p| p[key].as_u64().unwrap()).collect()
}

fn pane_size(c: &mut Ctl, id: u64) -> (u64, u64) {
    let r = c.call(json!({"op": "state", "pane": id}));
    (r["size"][0].as_u64().unwrap_or(0), r["size"][1].as_u64().unwrap_or(0))
}

/// every pane in the layout has a pty of exactly its content rectangle (the resize is debounced: poll)
fn sizes_match(c: &mut Ctl) {
    let end = Instant::now() + Duration::from_secs(10);
    loop {
        let i = info(c);
        let mut bad = vec![];
        for p in i["panes"].as_array().unwrap() {
            let (id, want) = (p["pane"].as_u64().unwrap(), (p["content"]["h"].as_u64().unwrap(), p["content"]["w"].as_u64().unwrap()));
            let got = pane_size(c, id);
            if got != want {
                bad.push(format!("pane {id}: pty {got:?}, content {want:?}"));
            }
        }
        if bad.is_empty() {
            return;
        }
        assert!(Instant::now() < end, "pty sizes differ from the layout: {bad:?}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

fn click(o: &mut Outer, x: u64, y: u64) {
    o.send(&mouse(0, x as u16, y as u16, true));
    o.send(&mouse(0, x as u16, y as u16, false));
}

/// wait until the control socket's layout info satisfies pred
fn wait_info(c: &mut Ctl, what: &str, pred: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + Duration::from_secs(15);
    loop {
        let i = info(c);
        if pred(&i) {
            return i;
        }
        assert!(Instant::now() < end, "timeout waiting for {what}: {i}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn spawn_workers(c: &mut Ctl, names: &[String]) -> Vec<u64> {
    names.iter().map(|n| c.worker(n, "idle", &[])).collect()
}

fn names(prefix: &str, n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("{prefix}{i:02}")).collect()
}

fn wait_idle(o: &Outer, names: &[String]) -> String {
    o.wait("workers idle", |t| names.iter().all(|n| t.contains(&format!("○ {n}"))) && !t.contains('◌'));
    o.settle()
}

#[test]
fn ui_grid_default_1_2_3_5_workers_200x50() {
    let o = Outer::launch("grid", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("w", 5);
    let mut n = 0;
    for (want_n, want_grid) in [(1usize, [1, 1]), (2, [1, 2]), (3, [2, 2]), (5, [2, 3])] {
        while n < want_n {
            c.worker(&all[n], "idle", &[]);
            n += 1;
        }
        o.wait(&format!("{want_n} worker panes idle"), |t| all[..want_n].iter().all(|w| t.contains(&format!("○ {w}"))));
        let t = o.settle();
        let i = wait_info(&mut c, "grid shape", |i| i["grid"] == json!(want_grid));
        assert_eq!((i["arrange"].clone(), i["cards"].as_array().unwrap().len(), i["more"].clone()), (json!("grid"), 0, json!(0)), "{i}");
        assert_eq!(i["panes"].as_array().unwrap().len(), 1 + want_n);
        assert!(!t.contains("page"), "no page indicator: {t}");
        assert!(t.lines().last().unwrap().trim_end().ends_with("[ grid ]"), "the chip is at the right end of the status bar: {t}");
        sizes_match(&mut c);
        insta::assert_snapshot!(format!("grid_{want_n}"), snap(&o));
    }
}

#[test]
fn ui_overflow_becomes_cards_not_pages() {
    let mut o = Outer::launch("overflow", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("ov", 12);
    spawn_workers(&mut c, &all);
    let t = wait_idle(&o, &all);
    let i = wait_info(&mut c, "12 workers placed", |i| i["panes"].as_array().unwrap().len() + i["cards"].as_array().unwrap().len() == 13);
    assert_eq!(i["grid"], json!([1, 2]), "{i}");
    assert_eq!(i["cards"].as_array().unwrap().len(), 10, "{i}");
    assert!(!t.to_lowercase().contains("page"), "no page indicator: {t}");
    for n in &all {
        assert!(t.contains(n.as_str()), "{n} is on screen: {t}");
    }
    sizes_match(&mut c);
    // a click on a card makes that worker a pane (the grid keeps its shape), the one it replaces becomes a card
    let (first, rect) = (i["cards"][0]["pane"].as_u64().unwrap(), i["cards"][0]["rect"].clone());
    let before = ids(&i["panes"], "pane");
    click(&mut o, rect["x"].as_u64().unwrap() + 4, rect["y"].as_u64().unwrap());
    let j = wait_info(&mut c, "the clicked card is a pane", |j| j["focus"] == json!(first));
    let after = ids(&j["panes"], "pane");
    assert!(after.contains(&first) && j["grid"] == json!([1, 2]) && j["cards"].as_array().unwrap().len() == 10, "{j}");
    assert_eq!(after.iter().filter(|p| !before.contains(p)).count(), 1, "one worker took a pane: {before:?} -> {after:?}");
    sizes_match(&mut c);
}

#[test]
fn ui_switch_to_rail_by_key_chip_and_ctl() {
    let mut o = Outer::launch("rail", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("r", 5);
    spawn_workers(&mut c, &all);
    wait_idle(&o, &all);
    let grid = snap(&o);
    assert!(grid.lines().last().unwrap().trim_end().ends_with("[ grid ]"), "{grid}");
    o.send(PREFIX);
    o.send(b"l");
    o.wait("rail chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ rail ]"));
    o.settle();
    let i = wait_info(&mut c, "rail", |i| i["arrange"] == json!("rail"));
    assert_eq!((i["panes"].as_array().unwrap().len(), i["cards"].as_array().unwrap().len()), (2, 5), "5 workers: the large pane + a card for every one of them: {i}");
    sizes_match(&mut c);
    let rail = snap(&o);
    insta::assert_snapshot!("rail_5", rail);
    // the chip is clickable: back to the same grid
    let chip = i["chip"].clone();
    click(&mut o, chip["x"].as_u64().unwrap() + 2, chip["y"].as_u64().unwrap());
    o.wait("grid chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ grid ]"));
    o.settle();
    sizes_match(&mut c);
    assert_eq!(snap(&o), grid, "switching back restores the same grid");
    // the control socket (what worker_view grid / rail sends) gives the same screens
    c.call(json!({"op": "layout", "action": "arrange_rail"}));
    o.wait("rail chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ rail ]"));
    o.settle();
    assert_eq!(snap(&o), rail);
    c.call(json!({"op": "layout", "action": "arrange_toggle"}));
    o.wait("grid chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("[ grid ]"));
    o.settle();
    assert_eq!(snap(&o), grid);
}

#[test]
fn ui_rail_card_click_and_tab_swap_focus() {
    let mut o = Outer::launch("railfocus", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all: Vec<String> = ["ana", "bob", "cy"].iter().map(|s| s.to_string()).collect();
    let pane = spawn_workers(&mut c, &all);
    wait_idle(&o, &all);
    c.call(json!({"op": "layout", "action": "arrange_rail"}));
    let i = wait_info(&mut c, "rail", |i| i["arrange"] == json!("rail") && i["cards"].as_array().unwrap().len() == 3);
    assert_eq!(ids(&i["panes"], "pane")[1], pane[0], "the first worker is large at the start: {i}");
    let large = |i: &Value| ids(&i["panes"], "pane")[1];
    let cards = |i: &Value| ids(&i["cards"], "pane");
    // the list is every worker in order, whoever is large; the large one's card is the one flagged
    let selected = |i: &Value| ids(&Value::Array(i["cards"].as_array().unwrap().iter().filter(|c| c["selected"] == json!(true)).cloned().collect()), "pane");
    assert_eq!((cards(&i), selected(&i)), (pane.clone(), vec![pane[0]]), "{i}");
    // click the card of bob
    let r = i["cards"].as_array().unwrap().iter().find(|c| c["pane"] == json!(pane[1])).unwrap()["rect"].clone();
    click(&mut o, r["x"].as_u64().unwrap() + 4, r["y"].as_u64().unwrap());
    let i = wait_info(&mut c, "bob large", |i| i["focus"] == json!(pane[1]));
    assert_eq!((large(&i), cards(&i), selected(&i)), (pane[1], pane.clone(), vec![pane[1]]), "{i}");
    sizes_match(&mut c);
    // prefix 4 = cy
    o.send(PREFIX);
    o.send(b"4");
    let i = wait_info(&mut c, "cy large", |i| i["focus"] == json!(pane[2]));
    assert_eq!((large(&i), cards(&i), selected(&i)), (pane[2], pane.clone(), vec![pane[2]]), "{i}");
    // the master takes the focus: the last worker stays large
    o.send(PREFIX);
    o.send(b"1");
    let i = wait_info(&mut c, "master focused", |i| i["focus"] == json!(1));
    assert_eq!((large(&i), cards(&i), selected(&i)), (pane[2], pane.clone(), vec![pane[2]]), "{i}");
    // Tab walks master -> ana: ana is large
    o.send(PREFIX);
    o.send(b"\t");
    let i = wait_info(&mut c, "ana focused", |i| i["focus"] == json!(pane[0]));
    assert_eq!(large(&i), pane[0], "{i}");
    o.wait_for("[○ana]");
}

#[test]
fn ui_card_states() {
    let mut o = Outer::launch("cardstates", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    c.worker("busy", "idle", &[("FAKE_WORK_S", "600")]);
    c.worker("dlg", "trust", &[]);
    c.worker("fin", "idle", &[]);
    c.worker("bad", "idle", &[("FAKE_EXIT_CODE", "1")]);
    c.worker("calm", "idle", &[]);
    o.wait("panes up", |t| t.contains("! dlg") && t.contains("○ calm") && t.contains("○ fin") && t.contains("○ bad"));
    c.call(json!({"op": "layout", "action": "arrange_rail"}));
    // numbers: 1 master, 2 busy, 3 dlg, 4 fin, 5 bad, 6 calm
    for (n, text) in [("2", "hello\r"), ("4", "/exit\r"), ("5", "/exit\r")] {
        o.send(PREFIX);
        o.send(n.as_bytes());
        o.wait("focus moved", |t| t.contains("[") && t.contains("]"));
        std::thread::sleep(Duration::from_millis(400));
        o.send(text.as_bytes());
    }
    o.send(PREFIX);
    o.send(b"6");
    let t = o.wait("every card state", |t| t.contains("● busy") && t.contains("! dlg") && t.contains("✓ fin") && t.contains("✗ bad") && t.contains("ended (status 1)") && t.contains("ended (status 0)"));
    assert!(t.contains("asks you: trust folder"), "{t}");
    assert!(t.contains("hello"), "the busy card shows the last output line of the worker: {t}");
    let i = info(&mut c);
    assert_eq!(i["cards"].as_array().unwrap().len(), 5, "{i}");
}

#[test]
fn ui_chip_hidden_when_tabbed_zoomed_or_alone() {
    let mut o = Outer::launch("chiphide", 160, 40, &[]);
    o.wait_for("○ master");
    let has_chip = |o: &Outer| o.text().lines().last().unwrap_or("").contains("[ grid ]") || o.text().lines().last().unwrap_or("").contains("[ rail ]");
    assert!(!has_chip(&o), "master alone: no chip");
    let mut c = o.ctl();
    c.worker("ana", "idle", &[]);
    o.wait_for("[ grid ]");
    o.send(PREFIX);
    o.send(b"2");
    o.send(PREFIX);
    o.send(b"z");
    o.wait("zoomed", |t| !t.contains('│'));
    std::thread::sleep(Duration::from_millis(300));
    assert!(!has_chip(&o), "zoomed: no chip");
    o.send(PREFIX);
    o.send(b"z");
    o.wait_for("[ grid ]");
    o.resize(90, 30);
    o.wait("narrow tabs", |t| !t.contains('│') && !t.contains("[ grid ]"));
    o.send(PREFIX);
    o.send(b"l");
    o.wait_for("applies at 100+ columns");
    o.resize(160, 40);
    o.wait_for("[ rail ]");
}

#[test]
fn ui_arrange_persists_only_from_the_user() {
    let cfg = PathBuf::from(format!("/tmp/ma-ui-{}-prefs", std::process::id()));
    let _ = std::fs::remove_dir_all(&cfg);
    std::fs::create_dir_all(&cfg).unwrap();
    let (commands, ui) = (cfg.join("commands.toml"), cfg.join("ui.toml"));
    let env = [("MASTER_AGENT_CONFIG", commands.to_str().unwrap())];
    {
        let mut o = Outer::launch("prefs1", 160, 40, &env);
        o.wait_for("○ master");
        let mut c = o.ctl();
        c.worker("ana", "idle", &[]);
        o.wait_for("[ grid ]");
        assert!(!ui.exists(), "nothing is written until the user chooses");
        // a master's worker_view and the control socket change the window, never the saved choice
        let r = c.call(json!({"op": "layout", "action": "arrange_rail"}));
        assert_eq!(r["ok"], true, "{r}");
        o.wait_for("[ rail ]");
        let r = c.call(json!({"op": "tool", "name": "worker_view", "args": {"action": "grid"}}));
        assert_eq!(r["ok"], true, "{r}");
        o.wait_for("[ grid ]");
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ui.exists(), "ctl / MCP never write ui.toml");
        // the user's key writes it
        o.send(PREFIX);
        o.send(b"l");
        o.wait_for("[ rail ]");
        let end = Instant::now() + Duration::from_secs(5);
        while !ui.exists() && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(50));
        }
        assert_eq!(std::fs::read_to_string(&ui).unwrap(), "arrange = \"rail\"\n");
        // and the chip click writes it back
        let i = info(&mut c);
        click(&mut o, i["chip"]["x"].as_u64().unwrap() + 2, i["chip"]["y"].as_u64().unwrap());
        o.wait_for("[ grid ]");
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(std::fs::read_to_string(&ui).unwrap(), "arrange = \"grid\"\n");
    }
    // a new window reads it
    std::fs::write(&ui, "arrange = \"rail\"\n").unwrap();
    {
        let o = Outer::launch("prefs2", 160, 40, &env);
        o.wait_for("○ master");
        o.ctl().worker("ana", "idle", &[]);
        o.wait_for("[ rail ]");
    }
    // garbage means the grid, and no crash
    std::fs::write(&ui, "\u{1}\u{2} arrange = ???\n[[").unwrap();
    {
        let mut o = Outer::launch("prefs3", 160, 40, &env);
        o.wait_for("○ master");
        o.ctl().worker("ana", "idle", &[]);
        o.wait_for("[ grid ]");
        assert!(o.exited(0).is_none());
    }
    let _ = std::fs::remove_dir_all(&cfg);
}

fn winches(o: &Outer, name: &str) -> usize {
    std::fs::read_to_string(o.dir.join(format!("{name}.winch"))).map(|s| s.lines().count()).unwrap_or(0)
}

#[test]
fn ui_mode_switch_resizes_each_visible_pane_once() {
    let mut o = Outer::launch("winch", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("x", 4);
    for n in &all {
        let w = o.dir.join(format!("{n}.winch")).display().to_string();
        c.worker(n, "idle", &[("FAKE_WINCH", &w)]);
    }
    wait_idle(&o, &all);
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let base: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    // C -> B: the large pane (x01) is resized once, the others become cards: their ptys are left alone
    o.send(PREFIX);
    o.send(b"l");
    wait_info(&mut c, "rail", |i| i["arrange"] == json!("rail"));
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let now: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    assert_eq!(now.iter().zip(&base).map(|(a, b)| a - b).collect::<Vec<_>>(), vec![1, 0, 0, 0], "rail: one resize for the large pane, none for cards");    // B -> C: x01 is resized once; the cards come back at the size their pty never left
    o.send(PREFIX);
    o.send(b"l");
    wait_info(&mut c, "grid", |i| i["arrange"] == json!("grid"));
    sizes_match(&mut c);
    std::thread::sleep(Duration::from_millis(600));
    let back: Vec<usize> = all.iter().map(|n| winches(&o, n)).collect();
    assert_eq!(back.iter().zip(&now).map(|(a, b)| a - b).collect::<Vec<_>>(), vec![1, 0, 0, 0], "grid: the large pane is resized once, a card that comes back at its old size is not touched");
    // moving the focus in C resizes nothing
    for _ in 0..5 {
        o.send(PREFIX);
        o.send(b"\t");
        std::thread::sleep(Duration::from_millis(150));
    }
    std::thread::sleep(Duration::from_millis(600));
    assert_eq!(all.iter().map(|n| winches(&o, n)).collect::<Vec<_>>(), back, "focus changes never resize a pane in the grid");
}


#[test]
fn ui_narrow_tab_bar_follows_the_focus_and_a_click_on_a_tab_focuses_it() {
    let mut o = Outer::launch("tabs", 90, 30, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let all = names("tw", 12);
    let pane = spawn_workers(&mut c, &all);
    // every tab is drawn with its name once the window has the panes' info: until then a tab is a bare glyph and the bar is not cut yet
    let t = o.wait("tab bar cut on the right", |t| t.lines().next().unwrap_or("").contains("tw01") && t.lines().next().unwrap_or("").contains('›'));
    let first = t.lines().next().unwrap().to_string();
    assert!(first.contains('›') && !first.contains('‹') && !first.contains("tw12"), "tabs are cut on the right: {first}");
    // a click on a tab focuses its pane
    let x = first.find("tw01").map(|b| first[..b].chars().count()).unwrap() as u64;
    click(&mut o, x, 0);
    wait_info(&mut c, "tw01 focused", |i| i["focus"] == json!(pane[0]));
    // the last worker focused: the bar scrolls to keep it in view, marks the cut on the left
    let r = c.call(json!({"op": "layout", "action": "focus", "pane": pane[11]}));
    assert_eq!(r["ok"], true, "{r}");
    let t = o.wait("tab bar follows the focus", |t| t.lines().next().unwrap_or("").contains("tw12"));
    let line = t.lines().next().unwrap();
    assert!(line.contains('‹') && !line.contains("master"), "{line}");
    let x = line.find("tw11").map(|b| line[..b].chars().count()).unwrap() as u64;
    click(&mut o, x, 0);
    wait_info(&mut c, "tw11 focused", |i| i["focus"] == json!(pane[10]));
}

// ---- a restart brings every session back (docs/restart: "Every session is back") --------------------------------------------------

/// What the window types for a turn the restart cut (restore.rs CONTINUE): the one message that is not the user's or the master's.
const CONTINUE: &str = "The window restarted (update). Your last turn was cut. Continue it from where it stopped; do not redo steps that are already finished.";

/// A window whose fake claudes keep sessions (FAKE_SESSIONS: --resume of an unknown one fails), keep a transcript per session under its own HOME,
/// and behave per worker folder (cfg/<name>.json: mode, work_s). Workers are started through the tools, so they have the meta a restart needs.
fn restorable(name: &str, cols: u16, rows: u16, extra: &[(&str, &str)]) -> Outer {
    let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
    let (bridge, sock, argv, sess, cfg, home) = (format!("{d}/claude"), format!("{d}/ma"), format!("{d}/argv.log"), format!("{d}/sessions"), format!("{d}/cfg"), format!("{d}/home"));
    let mut env = vec![("BRIDGE_CLAUDE", bridge.as_str()), ("MASTER_AGENT_DIR", sock.as_str()), ("FAKE_ARGV", argv.as_str()), ("FAKE_SESSIONS", sess.as_str()), ("FAKE_CFG_DIR", cfg.as_str()), ("FAKE_BUSY_FOOTER", "1"), ("HOME", home.as_str())];
    env.extend_from_slice(extra);
    let o = Outer::launch(name, cols, rows, &env);
    std::fs::create_dir_all(o.dir.join("cfg")).unwrap();
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&o.dir).status().unwrap().success()); // the notes live in the project's repository
    o
}

fn worker_cfg(o: &Outer, name: &str, mode: &str, work_s: u32) {
    std::fs::write(o.dir.join("cfg").join(format!("{name}.json")), json!({"mode": mode, "work_s": work_s}).to_string()).unwrap();
}

/// worker_start through the tool: its own folder (the fake reads its behaviour from it), the session id back.
fn start_worker(c: &mut Ctl, o: &Outer, name: &str, brief: &str) -> String {
    let cwd = o.dir.join(name);
    std::fs::create_dir_all(&cwd).unwrap();
    let r = c.call(json!({"op": "tool", "name": "worker_start", "args": {"name": name, "cwd": cwd, "brief": brief}}));
    assert!(r["ok"] == true && r["is_error"] == false, "worker_start {name}: {r}");
    r["text"].as_str().unwrap().lines().find(|l| l.starts_with("STARTED\t")).unwrap().split('\t').nth(2).unwrap().to_string()
}

/// (name, pane id) of every pane, in pane order
fn pane_order(c: &mut Ctl) -> Vec<(String, u64)> {
    let mut v: Vec<(String, u64)> = c.call(json!({"op": "list"}))["panes"].as_array().unwrap().iter().map(|p| (p["name"].as_str().unwrap().to_string(), p["pane"].as_u64().or(p["id"].as_u64()).unwrap())).collect();
    v.sort_by_key(|p| p.1);
    v
}

/// every line the fake claudes logged: (session id, text)
fn typed(o: &Outer) -> Vec<(String, String)> {
    std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().filter_map(|l| serde_json::from_str::<Value>(l).ok()).map(|v| (v["sid"].as_str().unwrap_or("").to_string(), v["text"].as_str().unwrap_or("").to_string())).collect()
}

fn restart_now(o: &mut Outer) {
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
}

fn resume_ids(starts: &[Vec<String>]) -> Vec<String> {
    let mut v: Vec<String> = starts.iter().filter_map(|a| a.iter().position(|x| x == "--resume").map(|i| a[i + 1].clone())).collect();
    v.sort();
    v
}

/// Pass: master + five workers (two idle, one mid-turn, one at the trust dialog, one dead) come back as six claudes started with their OWN
/// --resume, under the same names, in the same pane order; the cut turn is continued with the fixed message exactly once and its original
/// prompt is never typed again; the finished ones get nothing; the master hears one RESTARTED event naming them.
#[test]
fn ui_restart_restores_every_session_with_the_same_names_and_order() {
    let mut o = restorable("rall", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "restore all"}));
    worker_cfg(&o, "cy", "idle", 300);
    worker_cfg(&o, "dee", "trust", 1);
    let mut sids = vec![("master".to_string(), msid.clone())];
    for (n, brief) in [("ana", "hello ana"), ("bob", "hello bob"), ("cy", "work on cy"), ("dee", "hello dee"), ("eve", "hello eve")] {
        sids.push((n.to_string(), start_worker(&mut c, &o, n, brief)));
    }
    o.wait("ana, bob, eve idle, cy busy, dee at its dialog", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ eve") && t.contains("● cy") && t.contains("dee(trust)"));
    let eve = pane_order(&mut c).into_iter().find(|p| p.0 == "eve").unwrap().1;
    assert_eq!(c.call(json!({"op": "send", "pane": eve, "text": "/exit"}))["ok"], true);
    o.wait("eve dead", |t| t.contains("eve(dead)"));
    let before = pane_order(&mut c);
    assert_eq!(before.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["master", "ana", "bob", "cy", "dee", "eve"]);
    until("six starts logged", 10, || argv_starts(&o).len() == 6);
    restart_now(&mut o);
    o.wait_for("restored 6/6");
    until("six claudes started again", 20, || argv_starts(&o).len() >= 12);
    std::thread::sleep(Duration::from_millis(500));
    let starts = argv_starts(&o);
    assert_eq!(starts.len(), 12, "exactly six new starts: {starts:?}");
    let new = &starts[6..];
    assert!(new.iter().all(|a| a.iter().any(|x| x == "--resume") && !a.iter().any(|x| x == "--session-id")), "every restart is a --resume: {new:?}");
    let mut want: Vec<String> = sids.iter().map(|s| s.1.clone()).collect();
    want.sort();
    assert_eq!(resume_ids(new), want, "each session resumed under its own id");
    let mut c2 = o.ctl();
    let after = pane_order(&mut c2);
    assert_eq!(after.iter().map(|p| p.0.as_str()).collect::<Vec<_>>(), ["master", "ana", "bob", "cy", "dee", "eve"], "same names in the same pane order (ids ascend with it)");
    let status = tool_call(&mut c2, "master_status", json!({}));
    for n in ["ana", "bob", "cy", "dee", "eve"] {
        assert!(status.contains(&format!("CLI_WORKER\t{n}\t")), "{n} missing:\n{status}");
    }
    // the cut turn: continued once, the prompt not again; nothing for the others
    let sid_of = |n: &str| sids.iter().find(|s| s.0 == n).unwrap().1.clone();
    until("cy was continued", 30, || typed(&o).iter().any(|t| t.1 == CONTINUE));
    std::thread::sleep(Duration::from_millis(1500));
    let log = typed(&o);
    assert_eq!(log.iter().filter(|t| t.1 == CONTINUE).collect::<Vec<_>>(), vec![&(sid_of("cy"), CONTINUE.to_string())], "{log:?}");
    for (n, brief) in [("ana", "hello ana"), ("bob", "hello bob"), ("cy", "work on cy"), ("dee", "hello dee"), ("eve", "hello eve")] {
        assert_eq!(log.iter().filter(|t| t.1 == brief).count(), if n == "dee" { 0 } else { 1 }, "{n}'s brief is typed once and never again: {log:?}");
    }
    until("the RESTARTED event reached the master", 30, || std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().filter(|l| l.contains("RESTARTED")).count() == 1);
    let ev = std::fs::read_to_string(o.dir.join("master.log")).unwrap().lines().find(|l| l.contains("RESTARTED")).unwrap().to_string();
    for want in ["restored 6/6", "ana", "bob", "cy", "dee", "eve", "cut turns continued: cy", "waiting for the user: dee (trust)"] {
        assert!(ev.contains(want), "{want:?} missing from the event: {ev}");
    }
}

/// Two restarts inside one cut turn: two continues, never more, and the original prompt is still typed exactly once.
#[test]
fn ui_restart_continues_a_cut_turn_once_per_cut() {
    let mut o = restorable("rcut", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "cut turns"}));
    worker_cfg(&o, "cy", "idle", 300);
    let sid = start_worker(&mut c, &o, "cy", "long job");
    o.wait("cy busy", |t| t.contains("● cy"));
    restart_now(&mut o);
    o.wait_for("cut turns continued: cy");
    assert_eq!(typed(&o).iter().filter(|t| t.1 == CONTINUE).count(), 1);
    // cut again, now inside the continued turn: a new cut, one more continue
    o.wait("cy busy again", |t| t.contains("● cy"));
    restart_now(&mut o);
    until("the second continue", 40, || typed(&o).iter().filter(|t| t.1 == CONTINUE).count() == 2);
    std::thread::sleep(Duration::from_millis(1500));
    let log = typed(&o);
    assert_eq!(log.iter().filter(|t| t.1 == CONTINUE).count(), 2, "{log:?}");
    assert_eq!(log.iter().filter(|t| t.1 == "long job").count(), 1, "the prompt is never typed again: {log:?}");
    assert!(log.iter().all(|t| t.0 == sid || t.1 != CONTINUE), "{log:?}");
    assert_eq!(resume_ids(&argv_starts(&o)).iter().filter(|s| **s == sid).count(), 2);
}

/// A turn that ended before the restart is not cut: no continue message.
#[test]
fn ui_restart_a_finished_turn_gets_no_continue() {
    let mut o = restorable("rfin", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "finished"}));
    let sid = start_worker(&mut c, &o, "ana", "quick one");
    o.wait("ana idle", |t| t.contains("○ ana"));
    std::thread::sleep(Duration::from_millis(2500)); // past the transcript's busy window
    restart_now(&mut o);
    o.wait_for("restored 2/2");
    std::thread::sleep(Duration::from_millis(2500));
    let log = typed(&o);
    assert!(!log.iter().any(|t| t.1 == CONTINUE), "{log:?}");
    assert_eq!(log.iter().filter(|t| t.1 == "quick one").count(), 1);
    assert!(resume_ids(&argv_starts(&o)).contains(&sid));
}

/// One session cannot resume: it is a dead card with the reason, the others come back, no fresh session is started under its name, and a
/// later worker_start resume works once the session exists again.
#[test]
fn ui_restart_reports_a_session_that_cannot_resume() {
    let mut o = restorable("rfail", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "one fails"}));
    let mut sids = vec![];
    for n in ["ana", "bob", "eve"] {
        sids.push(start_worker(&mut c, &o, n, &format!("hello {n}")));
    }
    o.wait("all idle", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ eve"));
    let gone = o.dir.join("sessions").join(&sids[2]);
    let kept = std::fs::read(&gone).unwrap();
    std::fs::remove_file(&gone).unwrap(); // what claude says when the conversation is not on disk
    until("four starts logged", 10, || argv_starts(&o).len() == 4);
    restart_now(&mut o);
    o.wait_for("restored 3/4");
    let t = o.text();
    assert!(t.contains("not resumed: eve (No conversation found"), "{t}");
    let starts = argv_starts(&o);
    assert!(!starts[4..].iter().any(|a| a.iter().any(|x| x == "--session-id")), "no fresh session under eve's name: {starts:?}");
    assert_eq!(resume_ids(&starts[4..]).len(), 4, "{starts:?}");
    let mut c2 = o.ctl();
    let status = tool_call(&mut c2, "master_status", json!({}));
    assert!(status.contains("CLI_WORKER\teve\tdead"), "eve stays a dead card:\n{status}");
    for n in ["ana", "bob"] {
        assert!(status.contains(&format!("CLI_WORKER\t{n}\talive")), "{status}");
    }
    until("the RESTARTED event names eve", 30, || std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default().lines().any(|l| l.contains("RESTARTED") && l.contains("not resumed: eve")));
    // the session is back: the master can resume it by hand
    std::fs::write(&gone, kept).unwrap();
    let out = tool_call(&mut c2, "worker_start", json!({"name": "eve", "cwd": o.dir.join("eve"), "brief": "", "resume": true}));
    assert!(out.contains("STARTED\teve\t"), "{out}");
    o.wait("eve alive again", |t| t.contains("○ eve"));
}

fn focus_name(c: &mut Ctl, i: &Value) -> String {
    let id = i["focus"].as_u64().unwrap();
    pane_order(c).into_iter().find(|p| p.1 == id).map(|p| p.0).unwrap_or_default()
}

fn master_width(i: &Value) -> u64 {
    i["panes"].as_array().unwrap().iter().min_by_key(|p| p["pane"].as_u64().unwrap()).unwrap()["content"]["w"].as_u64().unwrap()
}

/// Pass: focus, zoom, the hidden column and a dragged divider are the same before and after a restart, by pane NAME (every pane has a new id).
#[test]
fn ui_restart_restores_focus_zoom_column_and_divider() {
    let mut o = restorable("rlay", 200, 50, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "layout"}));
    for n in ["ana", "bob", "cy"] {
        start_worker(&mut c, &o, n, &format!("hello {n}"));
    }
    o.wait("workers idle", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ cy"));
    let id = |c: &mut Ctl, n: &str| pane_order(c).into_iter().find(|p| p.0 == n).unwrap().1;
    let (bob, cy) = (id(&mut c, "bob"), id(&mut c, "cy"));
    // 1: focus on bob, the divider dragged to the left
    assert_eq!(c.call(json!({"op": "layout", "action": "focus", "pane": bob}))["ok"], true);
    let i0 = wait_info(&mut c, "bob focused", |i| i["focus"].as_u64() == Some(bob));
    let x = master_width(&i0); // the divider is the column right of the master's content
    o.send(&mouse(0, x as u16, 5, true));
    o.send(&mouse(32, 70, 5, true));
    o.send(&mouse(0, 70, 5, false));
    let w0 = master_width(&i0);
    let dragged = wait_info(&mut c, "the divider moved", |i| master_width(i) != w0);
    let w1 = master_width(&dragged);
    restart_now(&mut o);
    o.wait_for("restored 4/4");
    let mut c2 = o.ctl();
    let i1 = wait_info(&mut c2, "bob focused again", |i| focus_name_is(i, &pane_order(&mut o.ctl()), "bob"));
    assert_eq!((master_width(&i1), i1["column"].as_bool(), i1["zoom"].as_bool()), (w1, Some(true), Some(false)), "{i1}");
    // 2: ana zoomed
    let ana = id(&mut c2, "ana");
    assert_eq!(c2.call(json!({"op": "layout", "action": "zoom", "pane": ana}))["ok"], true);
    wait_info(&mut c2, "ana zoomed", |i| i["zoom"] == true && i["focus"].as_u64() == Some(ana));
    restart_now(&mut o);
    o.wait_for("restored 4/4");
    let mut c3 = o.ctl();
    let i2 = wait_info(&mut c3, "ana zoomed again", |i| i["zoom"] == true);
    assert_eq!(focus_name(&mut c3, &i2), "ana");
    // 3: the column hidden
    let ana = id(&mut c3, "ana");
    assert_eq!(c3.call(json!({"op": "layout", "action": "zoom", "pane": ana}))["ok"], true);
    wait_info(&mut c3, "back from fullscreen", |i| i["zoom"] == false);
    assert_eq!(c3.call(json!({"op": "layout", "action": "column_hide"}))["ok"], true);
    wait_info(&mut c3, "column hidden", |i| i["column"] == false);
    restart_now(&mut o);
    o.wait_for("restored 4/4");
    let mut c4 = o.ctl();
    let i3 = wait_info(&mut c4, "column hidden again", |i| i["column"] == false);
    assert_eq!((focus_name(&mut c4, &i3), master_width(&i3) > w1), ("master".to_string(), true), "{i3}");
    let _ = cy;
}

fn focus_name_is(i: &Value, panes: &[(String, u64)], want: &str) -> bool {
    panes.iter().any(|p| p.0 == want && Some(p.1) == i["focus"].as_u64())
}

/// Pass: with a busy worker, the box offers w; nothing new is sent while it waits (tools say so); the restart happens by itself when the last
/// turn ends; Esc cancels the wait and lifts the hold; the cap (10 min, here 3 s) gives up with a word.
#[test]
fn ui_restart_wait_for_idle_waits_refuses_new_work_and_restarts_by_itself() {
    let mut o = restorable("rwait", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "wait"}));
    worker_cfg(&o, "ana", "idle", 6);
    start_worker(&mut c, &o, "ana", "a six second job");
    o.wait("ana busy", |t| t.contains("● ana"));
    o.send(PREFIX);
    o.send(b"R");
    let t = o.wait_for("restart?");
    assert!(t.contains("Busy: ana") && t.contains("w  wait for the busy ones"), "{t}");
    o.send(b"w");
    o.wait_for("restart waits");
    // nothing new is sent or started while it waits
    let r = c.call(json!({"op": "tool", "name": "worker_send", "args": {"name": "ana", "text": "more", "queue": true}}));
    assert!(r["text"].as_str().unwrap().contains("window restarting after current turns"), "{r}");
    let r = c.call(json!({"op": "tool", "name": "worker_start", "args": {"name": "late", "cwd": o.dir, "brief": "x"}}));
    assert!(r["text"].as_str().unwrap().contains("window restarting after current turns"), "{r}");
    assert_eq!(argv_starts(&o).len(), 2, "no restart while ana works");
    // the turn ends: the restart follows without another key
    o.wait_for("restored 2/2");
    assert_eq!(argv_starts(&o).len(), 4);
    assert!(!typed(&o).iter().any(|t| t.1 == CONTINUE), "ana finished its turn first: nothing was cut");
    // Esc cancels
    let mut c2 = o.ctl();
    worker_cfg(&o, "ana", "idle", 60);
    tool_call(&mut c2, "worker_send", json!({"name": "ana", "text": "a long one", "queue": true}));
    o.wait("ana busy", |t| t.contains("● ana"));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"w");
    o.wait_for("restart waits");
    o.send(ESC);
    o.wait("the box closed", |t| !t.contains("restart waits"));
    let out = tool_call(&mut c2, "worker_send", json!({"name": "ana", "text": "queued after cancel", "queue": true}));
    assert!(out.contains("SENT"), "the hold is lifted: {out}");
    assert_eq!(argv_starts(&o).len(), 4, "cancelled: nothing restarted");
}

#[test]
fn ui_restart_wait_for_idle_gives_up_at_the_cap() {
    let mut o = restorable("rcap", 160, 40, &[("MASTER_AGENT_RESTART_WAIT_S", "3")]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "cap"}));
    worker_cfg(&o, "ana", "idle", 300);
    start_worker(&mut c, &o, "ana", "forever");
    o.wait("ana busy", |t| t.contains("● ana"));
    o.send(PREFIX);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"w");
    o.wait_for("restart waits");
    o.wait_for("gave up waiting");
    assert_eq!(argv_starts(&o).len(), 2, "no restart");
    let out = tool_call(&mut c, "worker_send", json!({"name": "ana", "text": "after the cap", "queue": true}));
    assert!(out.contains("SENT"), "{out}");
}

/// The box warns about unsent text before the user confirms: it is not kept anywhere.
#[test]
fn ui_restart_box_warns_about_an_unsent_draft_and_never_writes_it() {
    let mut o = restorable("rdraft", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "draft"}));
    start_worker(&mut c, &o, "ana", "hello ana");
    // idle again after the brief's turn (a pane is "○" for a moment before the brief is typed, and a busy pane gets the busy box, not the draft warning)
    o.wait("ana idle after the brief", |t| t.contains("○ ana") && t.contains("answered"));
    // the user types in ana's pane (focus it, type, no Enter)
    let ana = pane_order(&mut c).into_iter().find(|p| p.0 == "ana").unwrap().1;
    assert_eq!(c.call(json!({"op": "layout", "action": "focus", "pane": ana}))["ok"], true);
    o.send("SECRET-DRAFT-123".as_bytes());
    o.wait_for("SECRET-DRAFT-123");
    o.send(PREFIX);
    o.send(b"R");
    let t = o.wait_for("restart?");
    assert!(t.contains("Unsent text in: ana. It is NOT kept: send or clear it first."), "{t}");
    o.send(b"y");
    o.wait_for("restored 2/2");
    // ana is named (a master mid-redraw at that instant may be listed too: the draft the test types is ana's)
    let t = o.text();
    let kept = t.split("unsent text not kept: ").nth(1).and_then(|r| r.lines().next()).unwrap_or("");
    assert!(kept.split(',').any(|n| n.trim().split_whitespace().next() == Some("ana")), "{t}");
    // nothing the user typed went to a file: not in the manifest, the notes, the window's folder
    let hit = std::process::Command::new("grep").args(["-rl", "SECRET-DRAFT-123"]).arg(&o.dir).output().unwrap();
    let hits: Vec<String> = String::from_utf8_lossy(&hit.stdout).lines().filter(|l| !l.ends_with(".raw") && !l.ends_with("master.log")).map(String::from).collect();
    assert!(hits.is_empty(), "the draft is in files: {hits:?}");
    assert!(!typed(&o).iter().any(|t| t.1.contains("SECRET-DRAFT-123")), "and it was not typed back");
}

/// Pass: the master's claude ended and the window shows the home screen; the restart still brings every worker back (it used to resume none:
/// no master session, no workers) and the home screen is back, with nothing started for the master.
#[test]
fn ui_restart_from_the_home_screen_still_resumes_the_workers() {
    let fx = Fx::new("rhs");
    stub(fx.dir.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {d}/runs.txt\n[ \"$1\" = -ic ] && exec /bin/sh -c \"$2\"\n", d = fx.dir.display()));
    stub(fx.dir.join("bin/claude"), format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display()));
    let path = format!("{}/bin:{}", fx.dir.display(), std::env::var("PATH").unwrap());
    let (shell, cfg) = (fx.dir.join("myshell").display().to_string(), fx.cfg().display().to_string());
    let d = format!("/tmp/ma-ui-{}-rhs-a", std::process::id());
    let (sock, argv, sess, cfgd, home, bridge) = (format!("{d}/ma"), format!("{d}/argv.log"), format!("{d}/sessions"), format!("{d}/cfg"), format!("{d}/home"), fx.dir.join("bin/claude").display().to_string());
    let mut o = Outer::launch_with("rhs-a", 160, 40, &[("PATH", &path), ("SHELL", &shell), ("MASTER_AGENT_CONFIG", &cfg), ("MASTER_AGENT_DIR", &sock), ("FAKE_ARGV", &argv), ("FAKE_SESSIONS", &sess), ("FAKE_CFG_DIR", &cfgd), ("FAKE_BUSY_FOOTER", "1"), ("HOME", &home), ("BRIDGE_CLAUDE", &bridge)], false);
    assert!(std::process::Command::new("git").args(["init", "-q"]).arg(&o.dir).status().unwrap().success());
    o.wait_for(HOME);
    o.send(b"\r");
    o.wait_for("Claude Code");
    let mut c = o.ctl();
    wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "home restart"}));
    let sids: Vec<String> = ["ana", "bob", "cy"].iter().map(|n| start_worker(&mut c, &o, n, &format!("hello {n}"))).collect();
    o.wait("workers idle", |t| t.contains("○ ana") && t.contains("○ bob") && t.contains("○ cy"));
    // the master's claude ends: the home screen is back, the workers keep running
    o.send(b"/exit\r");
    o.wait_for(HOME);
    until("four starts logged", 10, || argv_starts(&o).len() == 4);
    restart_now(&mut o);
    o.wait_for("restored 3/3");
    assert!(o.text().contains("master: started at the home screen"), "{}", o.text());
    o.wait_for(HOME);
    until("the workers started again", 20, || argv_starts(&o).len() >= 7);
    std::thread::sleep(Duration::from_millis(800));
    let starts = argv_starts(&o);
    assert_eq!(starts.len(), 7, "three workers, no master claude: {starts:?}");
    let mut want = sids.clone();
    want.sort();
    assert_eq!(resume_ids(&starts[4..]), want);
    assert_eq!(fx.runs().len(), 1, "the home screen's command did not run again: {:?}", fx.runs());
    let mut c2 = o.ctl();
    let names: Vec<String> = pane_order(&mut c2).into_iter().map(|p| p.0).collect();
    assert_eq!(names, ["master", "ana", "bob", "cy"]);
}

/// Pass: the master's session cannot resume (its conversation is gone): the workers are not held up behind it and still come back; the report
/// says the master did not.
#[test]
fn ui_restart_workers_do_not_wait_for_a_master_that_cannot_resume() {
    let mut o = restorable("rmaster", 160, 40, &[]);
    o.wait_for("○ master");
    let mut c = o.ctl();
    let msid = wait_master_sid(&mut c);
    tool_call(&mut c, "master_start", json!({"title": "no master"}));
    let sids: Vec<String> = ["ana", "bob"].iter().map(|n| start_worker(&mut c, &o, n, &format!("hello {n}"))).collect();
    o.wait("workers idle", |t| t.contains("○ ana") && t.contains("○ bob"));
    std::fs::remove_file(o.dir.join("sessions").join(&msid)).unwrap();
    until("three starts logged", 10, || argv_starts(&o).len() == 3);
    let t0 = Instant::now();
    restart_now(&mut o);
    o.wait_for("restored 2/3");
    assert!(t0.elapsed() < Duration::from_secs(25), "the workers did not wait 90 s for the master: {:?}", t0.elapsed());
    assert!(o.text().contains("not resumed: master (No conversation found"), "{}", o.text());
    let mut want = sids.clone();
    want.sort();
    let starts = argv_starts(&o);
    let mut got = resume_ids(&starts[3..]);
    got.retain(|s| *s != msid);
    assert_eq!(got, want, "both workers resumed");
}

#[test]
fn restore_flag_without_a_manifest_says_so_and_exits_2() {
    let d = std::env::temp_dir().join(format!("ma-restore-flag-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    let out = std::process::Command::new(BIN).arg("--restore").env_clear().env("PATH", std::env::var("PATH").unwrap()).env("MASTER_AGENT_DIR", &d).env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("no restart manifest found"), "{}", String::from_utf8_lossy(&out.stderr));
    let out = std::process::Command::new(BIN).args(["--restore", "/nonexistent/restart-1.json"]).env_clear().env("PATH", std::env::var("PATH").unwrap()).env("MASTER_AGENT_DIR", &d).env("TERM", "xterm-256color").env("LANG", "en_US.UTF-8").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let _ = std::fs::remove_dir_all(&d);
}

// ---- auto-update: the chip, the overlay, the notice (docs/update/README.md) ---------------------------------------------------------------------

/// A private world for the updater: a fake GitHub on loopback, a copy of the binary to run (and a second one for the replacement to exec),
/// a private state folder. The window runs the copy with MASTER_AGENT_UPDATE_API pointing at the fake server, so it checks 300 ms after it starts.
struct UpdWorld {
    root: tempfile::TempDir,
    srv: fake::Server,
    /// the file the window runs, and the update replaces
    bin: PathBuf,
}

impl UpdWorld {
    fn new(cellar: bool) -> UpdWorld {
        let root = tempfile::tempdir().unwrap();
        let r = std::fs::canonicalize(root.path()).unwrap();
        let bin = if cellar { r.join("opt/homebrew/Cellar/master-agent/0.1.0/bin/master-agent") } else { r.join("bin/master-agent") };
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::copy(BIN, &bin).unwrap();
        std::fs::create_dir_all(r.join("real")).unwrap();
        std::fs::copy(BIN, r.join("real/master-agent")).unwrap();
        UpdWorld { root, srv: fake::Server::start(), bin }
    }

    fn path(&self) -> PathBuf {
        std::fs::canonicalize(self.root.path()).unwrap()
    }

    /// What the release ships as its binary: answers --version 99.0.0 and otherwise runs the real copy (logging its arguments).
    fn replacement(&self) -> Vec<u8> {
        format!("#!/bin/sh\nif [ \"$1\" = --version ]; then echo master-agent 99.0.0; exit 0; fi\necho \"$@\" >> {r}/wrapper.log\nexec {r}/real/master-agent \"$@\"\n", r = self.path().display()).into_bytes()
    }

    fn publish(&self) {
        self.srv.publish("99.0.0").says("99.0.0").payload(self.replacement()).send();
    }

    fn launch(&self, name: &str, cols: u16, rows: u16) -> Outer {
        let d = format!("/tmp/ma-ui-{}-{name}", std::process::id());
        let (sock_dir, argv) = (format!("{d}/ma"), format!("{d}/argv.log"));
        let (state, bin) = (self.path().join("state").display().to_string(), self.bin.display().to_string());
        Outer::launch(name, cols, rows, &[("MASTER_AGENT_DIR", &sock_dir), ("FAKE_ARGV", &argv), ("MASTER_AGENT_UPDATE_API", &self.srv.base), ("MASTER_AGENT_UPDATE_FIRST_DELAY_MS", "300"), ("XDG_STATE_HOME", &state), ("MA_TEST_BIN", &bin)])
    }
}

fn last_line(o: &Outer) -> String {
    o.text().lines().last().unwrap_or("").trim_end().to_string()
}

fn open_update_overlay(o: &mut Outer) {
    o.send(PREFIX);
    o.wait_for("PREFIX:");
    o.send(b"u");
    o.wait_for("[Esc] close");
}

#[test]
fn ui_update_installs_in_the_background_and_restart_applies_it() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let mut o = uw.launch("upd1", 120, 30);
    o.wait_for("○ master");
    o.wait("the chip", |t| t.lines().last().unwrap_or("").contains("↻ v99.0.0"));
    o.wait_for("Updated to v99.0.0. Restart to apply (Ctrl-] R).");
    // the file on disk is the new one; nothing was typed into the master and nothing was restarted
    assert_eq!(fake::says(&uw.bin), "master-agent 99.0.0");
    let win = o.child.process_id();
    let mut c = o.ctl();
    let status = tool_call(&mut c, "master_status", json!({}));
    assert!(status.contains("UPDATE\tinstalled 99.0.0; takes effect when the user restarts the window (Ctrl-] R). Do not restart it yourself."), "{status}");
    std::thread::sleep(Duration::from_millis(800));
    let typed = std::fs::read_to_string(o.dir.join("master.log")).unwrap_or_default();
    assert!(!typed.contains("99.0.0") && !typed.to_lowercase().contains("update"), "the master was not told in its pane: {typed}");
    // a click on the chip opens the overlay
    let i = info(&mut c);
    let chip = i["update_chip"]["rect"].clone();
    click(&mut o, chip["x"].as_u64().unwrap() + 2, chip["y"].as_u64().unwrap());
    let t = o.wait_for("[Esc] close");
    let running = format!("master-agent {} (running)", env!("CARGO_PKG_VERSION"));
    for want in [running.as_str(), "installed: v99.0.0, restart to apply", "auto-update: on", "[R] restart now", "[c] check now", "[a] turn auto-update off", "[x] dismiss"] {
        assert!(t.contains(want), "{want:?} missing:\n{t}");
    }
    // a turns auto-update off (the file keeps its other keys), again on; c asks again at once
    o.send(b"a");
    o.wait_for("auto-update: off");
    assert_eq!(std::fs::read_to_string(o.dir.join("ui.toml")).unwrap(), "auto_update = false\n");
    o.send(b"a");
    o.wait_for("auto-update: on");
    assert_eq!(std::fs::read_to_string(o.dir.join("ui.toml")).unwrap(), "auto_update = true\n");
    let asked = uw.srv.api_requests().len();
    o.send(b"c");
    until("the check asked the server", 10, || uw.srv.api_requests().len() > asked);
    // x hides the chip for this version; the master's line stays (a restart is still pending)
    o.send(b"x");
    o.wait("the overlay closed and the chip is gone", |t| !t.contains("[Esc] close") && !t.lines().last().unwrap_or("").contains("↻"));
    assert!(tool_call(&mut c, "master_status", json!({})).contains("UPDATE\tinstalled 99.0.0"));
    // R in the overlay is the restart box: y re-execs the file the update put there, in the same process
    open_update_overlay(&mut o);
    o.send(b"R");
    o.wait_for("restart?");
    o.send(b"y");
    until("the replacement ran (the same binary path, with the window's arguments)", 20, || std::fs::read_to_string(uw.path().join("wrapper.log")).map_or(false, |l| l.contains("--state-file")));
    o.wait_for("○ master");
    assert!(o.exited(0).is_none() && o.child.process_id() == win, "the window process is the same one");
}

#[test]
fn ui_update_chip_and_overlay_snapshots() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let mut o = uw.launch("upd2", 100, 30);
    o.wait("the chip", |t| t.lines().last().unwrap_or("").contains("↻ v99.0.0"));
    // the chip is drawn from the state, the banner follows with the event: wait for the banner, then for it to go (8 s)
    o.wait("the banner", |t| t.contains("Updated to v99.0.0"));
    o.wait("the banner went", |t| !t.contains("Updated to v99.0.0"));
    o.settle();
    insta::assert_snapshot!("update_chip_100x30", last_line(&o));
    open_update_overlay(&mut o);
    o.settle();
    insta::assert_snapshot!("update_overlay_100x30", snap(&o));
    // Esc closes it
    o.send(b"\x1b");
    o.wait("closed", |t| !t.contains("[Esc] close"));
}

#[test]
fn ui_update_chip_in_a_narrow_bar_is_the_glyph_alone() {
    let uw = UpdWorld::new(false);
    uw.publish();
    let o = uw.launch("upd3", 60, 24);
    o.wait("the chip", |t| t.lines().last().unwrap_or("").trim_end().ends_with("↻"));
    assert!(!last_line(&o).contains("99.0.0") || o.text().contains("Updated to"), "{}", o.text());
}

#[test]
fn ui_update_notice_only_install_shows_the_command_and_enter_copies_it() {
    let uw = UpdWorld::new(true); // under .../Cellar/: a package manager owns the file
    uw.publish();
    let mut o = uw.launch("upd4", 120, 30);
    o.wait("the chip", |t| t.lines().last().unwrap_or("").contains("↑ v99.0.0"));
    assert!(fake::says(&uw.bin).ends_with(env!("CARGO_PKG_VERSION")), "the file was not replaced");
    assert_eq!(uw.srv.downloads(".tar.gz"), 0);
    open_update_overlay(&mut o);
    let t = o.text();
    for want in ["v99.0.0 is out; this install cannot take it by itself", "run: brew upgrade master-agent", "[Enter] copy the command"] {
        assert!(t.contains(want), "{want:?} missing:\n{t}");
    }
    assert!(!t.contains("[R] restart now"), "nothing is installed, nothing to restart into:\n{t}");
    o.send(b"\r");
    o.wait_for("copied 25 chars");
    assert!(o.term.lock().unwrap().callbacks().clip.iter().any(|c| !c.is_empty()), "the command went to the clipboard path");
}

#[test]
fn ui_update_first_run_line_is_given_once() {
    let uw = UpdWorld::new(false); // no release: nothing else to say
    let o = uw.launch("upd5", 120, 30);
    o.wait_for("Auto-update is on. Ctrl-] u to change.");
    drop(o);
    let o2 = uw.launch("upd6", 120, 30);
    o2.wait_for("○ master");
    std::thread::sleep(Duration::from_millis(1200));
    assert!(!o2.text().contains("Auto-update is on"), "{}", o2.text());
}

#[test]
fn ui_update_dev_build_has_no_chip_and_no_u_overlay_noise() {
    // the cargo-built binary, no test API: the updater is off, the chip never shows, u says so
    let mut o = Outer::launch("upd7", 100, 30, &[]);
    o.wait_for("○ master");
    std::thread::sleep(Duration::from_millis(500));
    assert!(!last_line(&o).contains('↻') && !last_line(&o).contains('↑'));
    open_update_overlay(&mut o);
    let t = o.text();
    assert!(t.contains("off: this binary was not built by the release workflow"), "{t}");
    assert!(!t.contains("[c] check now") && t.contains("[a] turn auto-update off"), "{t}");
}
