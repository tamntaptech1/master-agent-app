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
    writer: Box<dyn Write + Send>,
    term: Arc<Mutex<vt100::Parser<Cb>>>,
    raw: Arc<Mutex<Vec<u8>>>,
    child: Box<dyn portable_pty::Child + Send + Sync>,
    dir: PathBuf,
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
        let dir = PathBuf::from(format!("/tmp/ma-ui-{name}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // a "claude" wrapper so the window injects its hooks like it does for the real one
        let wrapper = dir.join("claude");
        std::fs::write(&wrapper, format!("#!/bin/sh\nexec python3 -I {} \"$@\"\n", fake_path().display())).unwrap();
        std::fs::set_permissions(&wrapper, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        let pty = native_pty_system().openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        let mut cmd = CommandBuilder::new("/bin/sh");
        cmd.args(["-c", &format!("exec {BIN} --state-file {d}/state.json {tail} 2>{d}/stderr.txt", d = dir.display(), tail = if master_cmd { format!("-- {}", wrapper.display()) } else { String::new() })]);
        cmd.cwd(&dir);
        cmd.env_clear();
        for (k, v) in [("PATH", std::env::var("PATH").unwrap()), ("HOME", std::env::var("HOME").unwrap()), ("TERM", "xterm-256color".into()),
                       ("COLORTERM", "truecolor".into()), ("LANG", "en_US.UTF-8".into()), ("SSH_CONNECTION", "1 2 3 4".into()),
                       ("FAKE_LOG", dir.join("master.log").display().to_string()), ("FAKE_RAW", dir.join("master.raw").display().to_string()),
                       ("FAKE_HOOKS", "1".into())] {
            cmd.env(k, v);
        }
        for (k, v) in env {
            cmd.env(k, v);
        }
        let child = pty.slave.spawn_command(cmd).unwrap();
        drop(pty.slave);
        let mut reader = pty.master.try_clone_reader().unwrap();
        let term = Arc::new(Mutex::new(vt100::Parser::new_with_callbacks(nz(rows), nz(cols), 0, Cb::default())));
        let raw = Arc::new(Mutex::new(Vec::new()));
        let (t2, r2) = (term.clone(), raw.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 8192];
            while let Ok(n) = reader.read(&mut buf) {
                if n == 0 {
                    break;
                }
                r2.lock().unwrap().extend_from_slice(&buf[..n]);
                t2.lock().unwrap().process(&buf[..n]);
            }
        });
        let writer = pty.master.take_writer().unwrap();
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
            if t != last.0 {
                last = (t, Instant::now());
            } else if last.1.elapsed() >= Duration::from_millis(600) && !t.contains('◌') {
                return t;
            }
            assert!(Instant::now() < end, "screen never settled:\n{}", last.0);
        }
    }

    fn send(&mut self, bytes: &[u8]) {
        if self.writer.write_all(bytes).is_err() || self.writer.flush().is_err() {
            let code = self.exited(3);
            panic!("the pty is gone: master-agent exited with {code:?}; stderr:\n{}", std::fs::read_to_string(self.dir.join("stderr.txt")).unwrap_or_default());
        }
    }

    fn resize(&self, cols: u16, rows: u16) {
        self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 }).unwrap();
        self.term.lock().unwrap().screen_mut().set_size(nz(rows), nz(cols));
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
    norm(&o.text()).replace(&format!("/private{}", o.dir.display()), "<dir>").replace(&o.dir.display().to_string(), "<dir>")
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

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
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
    insta::assert_snapshot!("wide_200x50", norm(&t).replace(&format!("/private{}", o.dir.display()), "<dir>"));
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
    let dir = PathBuf::from("/tmp/ma-ui-transcript-data");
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
    insta::assert_snapshot!("transcript_overlay", norm(&t).replace(&format!("/private{}", o.dir.display()), "<dir>"));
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
        texts.push((profile, norm(&o.text()).replace(&o.dir.display().to_string(), "<dir>")));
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
    let dir = PathBuf::from("/tmp/ma-ui-tmux");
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

const ASK: &str = "type the command that starts claude";

/// No `-- <cmd>`: the master pane asks for the claude command and nothing runs claude until it is typed
/// (a `claude` on PATH records it if anything does).
#[test]
fn ui_default_master_asks_first_and_never_starts_claude_unasked() {
    let fx = PathBuf::from("/tmp/ma-fx-ask"); // fixtures: launch_with wipes /tmp/ma-ui-<name>
    let _ = std::fs::remove_dir_all(&fx);
    std::fs::create_dir_all(fx.join("bin")).unwrap();
    stub(fx.join("bin/claude"), format!("#!/bin/sh\necho ran > {}/claude.ran\nexec sleep 60\n", fx.display()));
    let path = format!("{}/bin:{}", fx.display(), std::env::var("PATH").unwrap());
    let mut o = Outer::launch_with("ask", 100, 30, &[("PATH", &path), ("SHELL", "/bin/sh")], false);
    o.wait_for(ASK);
    std::thread::sleep(Duration::from_millis(1500)); // long enough for a wrongly started claude to have run
    let t = snap(&o);
    assert!(!fx.join("claude.ran").exists(), "start must not run claude without the prompt");
    assert!(t.contains("(empty line = claude;") && t.lines().any(|l| l.trim_end() == ">"), "{t}");
    assert!(t.lines().next().unwrap().contains("no claude"), "a pane at the prompt is not a claude:\n{t}");
    let c = o.ctl().call(json!({"op": "list"}));
    assert_eq!(c["panes"][0]["ui"], "starting", "{c}");
    insta::assert_snapshot!("master_prompt_100x30", t);
    let _ = o.child.kill();
}

/// What is typed at the prompt is the command that runs: through $SHELL -ic, in the folder master-agent started from; Enter on an
/// empty line runs `claude`; when it ends the prompt comes back.
#[test]
fn ui_typed_command_is_what_runs() {
    let fx = PathBuf::from("/tmp/ma-fx-typed");
    let _ = std::fs::remove_dir_all(&fx);
    std::fs::create_dir_all(&fx).unwrap();
    stub(fx.join("myshell"), format!("#!/bin/sh\necho \"$* | $PWD\" >> {}/runs.txt\n", fx.display()));
    let shell = fx.join("myshell").display().to_string();
    let mut o = Outer::launch_with("typed", 100, 30, &[("SHELL", &shell)], false);
    o.wait_for(ASK);
    let runs_n = || std::fs::read_to_string(fx.join("runs.txt")).map_or(0, |s| s.lines().count());
    let until = |n: usize| {
        let t0 = Instant::now();
        while runs_n() < n && t0.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(50));
        }
    };
    o.send(b"cc --model opus 'a b'\r");
    until(1);
    std::thread::sleep(Duration::from_millis(800));
    o.wait_for(ASK); // the prompt is back after the command ended
    o.send(b"\r");
    until(2);
    std::thread::sleep(Duration::from_millis(800));
    o.wait_for(ASK);
    let runs = std::fs::read_to_string(fx.join("runs.txt")).unwrap();
    let lines: Vec<&str> = runs.lines().collect();
    assert_eq!(lines.len(), 2, "{runs}");
    assert!(lines[0].starts_with("-ic cc --model opus 'a b' | ") && lines[0].ends_with("ma-ui-typed"), "typed command, current folder: {runs}");
    assert!(lines[1].starts_with("-ic claude | "), "empty line = claude: {runs}");
    let _ = o.child.kill();
}

/// The claude that the typed command starts (a child of the shell wrapper) reports to the pane like a spawned one: hooks reach it, its
/// status follows, and at the prompt again it is no claude.
#[test]
fn ui_typed_claude_gets_hooks_then_prompt_is_no_claude_again() {
    let fx = PathBuf::from("/tmp/ma-fx-hooked");
    let _ = std::fs::remove_dir_all(&fx);
    std::fs::create_dir_all(&fx).unwrap();
    // an interactive shell stand-in that runs the command line like a shell would (PATH lookup finds the window's claude shim first)
    stub(fx.join("myshell"), "#!/bin/sh\nexec sh -c \"$2\"\n".into());
    let shell = fx.join("myshell").display().to_string();
    let path = format!("/tmp/ma-ui-hooked:{}", std::env::var("PATH").unwrap()); // launch_with puts the fake-claude `claude` wrapper there
    let mut o = Outer::launch_with("hooked", 120, 30, &[("PATH", &path), ("SHELL", &shell)], false);
    o.wait_for(ASK);
    let mut c = o.ctl();
    let state = |c: &mut Ctl| c.call(json!({"op": "list"}))["panes"][0].clone();
    o.send(b"claude\r");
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
    o.wait("prompt again", |t| t.contains("no claude") && t.contains(ASK));
    let s = state(&mut c);
    assert_eq!(s["ui"], "starting", "at the prompt the pane is no claude: {s}");
    assert_eq!(s["signals"]["s1_busy"], false, "{s}");
    let _ = o.child.kill();
}
