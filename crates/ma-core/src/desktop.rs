//! Notifications outside the window, for a user who looks at something else. [`Notifier`] decides whether one goes out (the user's switch, no repeats, a
//! rate limit); a [`Channel`] is how it gets there: the terminal the window is in ([`Terminal`], its own escape sequence, so its own name and icon), else
//! Notification Center of this Mac through osascript ([`MacOs`]), one of them, never both ([`Outside`]). No server is involved.
//! The caller redacts and shortens the text.
use crate::manager::Manager;
use base64::Engine;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub trait Channel: Send + Sync {
    /// Hand one notification over. Bounded in time; Ok names the way it went, Err says why it did not go out.
    fn send(&self, title: &str, body: &str) -> Result<String, String>;
}

/// A terminal that shows notifications a program asks for with an escape sequence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Terminal {
    /// `rich`: 3.6 and later take a title of its own (OSC 1337 Notification=), older ones one text (OSC 9)
    ITerm2 { rich: bool },
    Ghostty,
    WezTerm,
    Kitty,
}

impl Terminal {
    /// From the environment of the window. None (osascript is used) for a terminal without such a sequence, an unknown one, and inside a multiplexer:
    /// tmux and screen drop the sequence unless told otherwise, and the terminal around them may be another one than the environment says.
    pub fn detect(get: &dyn Fn(&str) -> Option<String>) -> Option<Terminal> {
        let set = |k: &str| get(k).is_some_and(|v| !v.is_empty());
        let term = get("TERM").unwrap_or_default();
        if ["TMUX", "STY", "ZELLIJ"].iter().any(|k| set(k)) || term.starts_with("tmux") || term.starts_with("screen") {
            return None;
        }
        // kitty and Alacritty set no TERM_PROGRAM: started from another terminal's shell they inherit that one's
        if term == "xterm-kitty" {
            return Some(Terminal::Kitty);
        }
        if ["KITTY_WINDOW_ID", "ALACRITTY_WINDOW_ID", "ALACRITTY_SOCKET"].iter().any(|k| set(k)) || term.starts_with("alacritty") {
            return None;
        }
        match get("TERM_PROGRAM").unwrap_or_default().as_str() {
            "iTerm.app" => {
                let v = get("TERM_PROGRAM_VERSION").unwrap_or_default();
                let mut n = v.split('.').map(|p| p.parse::<u32>().unwrap_or(0));
                Some(Terminal::ITerm2 { rich: (n.next().unwrap_or(0), n.next().unwrap_or(0)) >= (3, 6) })
            }
            "ghostty" => Some(Terminal::Ghostty),
            "WezTerm" => Some(Terminal::WezTerm),
            _ => None,
        }
    }

    pub fn from_env() -> Option<Terminal> {
        Terminal::detect(&|k| std::env::var(k).ok())
    }

    pub fn name(self) -> &'static str {
        match self {
            Terminal::ITerm2 { .. } => "iTerm2",
            Terminal::Ghostty => "Ghostty",
            Terminal::WezTerm => "WezTerm",
            Terminal::Kitty => "kitty",
        }
    }

    /// The name an attached window gave, when it is one of ours (it is shown in the tool result).
    pub fn known(name: &str) -> Option<&'static str> {
        ["iTerm2", "Ghostty", "WezTerm", "kitty"].into_iter().find(|n| *n == name)
    }

    /// The bytes that make the terminal show it. No control character of the texts gets in, so they cannot end the sequence or start another one.
    /// iTerm2: iterm2.com/documentation-escape-codes.html; Ghostty and WezTerm: OSC 777;notify;title;body (WezTerm cuts a body at a `;`);
    /// kitty: sw.kovidgoyal.net/kitty/desktop-notifications (`id` joins the title and the body; one of its own per notification).
    pub fn sequence(self, title: &str, body: &str, id: u64) -> String {
        let clean = |s: &str| s.chars().filter(|c| !c.is_control()).collect::<String>();
        let (title, body) = (clean(title), clean(body));
        let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
        match self {
            Terminal::ITerm2 { rich: true } => format!("\x1b]1337;Notification=title={};message={}\x1b\\", b64(&title), b64(&body)),
            // (a text that starts with a number and `;` is another command: the word before it keeps it a text)
            Terminal::ITerm2 { rich: false } => format!("\x1b]9;notification: {title}: {body}\x1b\\"),
            Terminal::Ghostty | Terminal::WezTerm => format!("\x1b]777;notify;{};{}\x1b\\", title.replace(';', ","), body.replace(';', ",")),
            Terminal::Kitty => format!("\x1b]99;i=master-agent-{id}:d=0:e=1;{}\x1b\\\x1b]99;i=master-agent-{id}:p=body:e=1;{}\x1b\\", b64(&title), b64(&body)),
        }
    }
}

/// Through the terminal of the window (this process's, or the one attached to this daemon), and only when that did not take it through osascript.
pub struct Outside {
    pub m: Arc<Manager>,
    pub mac: MacOs,
}

impl Channel for Outside {
    fn send(&self, title: &str, body: &str) -> Result<String, String> {
        match self.m.alert(title, body) {
            Some(terminal) => Ok(terminal.into()),
            None => self.mac.send(title, body),
        }
    }
}

/// `osascript` with `display notification`. It works in every terminal, in tmux and from a daemon with no window attached, and its exit code says
/// whether macOS took it. macOS lists it under "Script Editor".
pub struct MacOs {
    pub program: String,
    pub timeout: Duration,
}

impl MacOs {
    /// `MASTER_AGENT_OSASCRIPT`: another program in its place (tests).
    pub fn from_env() -> MacOs {
        MacOs { program: std::env::var("MASTER_AGENT_OSASCRIPT").ok().filter(|s| !s.is_empty()).unwrap_or_else(|| "/usr/bin/osascript".into()), timeout: Duration::from_secs(3) }
    }
}

impl Channel for MacOs {
    fn send(&self, title: &str, body: &str) -> Result<String, String> {
        // the texts are arguments of a fixed script, never part of it
        let mut child = Command::new(&self.program)
            .args(["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run", title, body])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("osascript did not start: {e}"))?;
        let end = Instant::now() + self.timeout;
        loop {
            match child.try_wait() {
                Ok(Some(s)) if s.success() => return Ok("osascript".into()),
                Ok(Some(s)) => return Err(format!("osascript failed ({s})")),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                Ok(None) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("osascript did not answer in {} s", self.timeout.as_secs_f32()));
                }
                Err(e) => return Err(format!("osascript: {e}")),
            }
        }
    }
}

/// Who asks for the notification. Each has a limit of its own: a chatty master cannot use up the window's own alert.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    Master,
    Window,
    /// the window, for a worker's dialog: many of them must not use up the alert for the master's own
    Worker,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Pushed {
    /// the way it went: a terminal's name, or osascript
    Sent(String),
    Off(String),
    Repeat,
    Limited,
    Failed(String),
}

impl std::fmt::Display for Pushed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let min = WINDOW.as_secs() / 60;
        match self {
            Pushed::Sent(via) => write!(f, "sent via {via}"),
            Pushed::Off(why) => write!(f, "not sent (off: {why})"),
            Pushed::Repeat => write!(f, "not sent (the same text went out less than {min} min ago)"),
            Pushed::Limited => write!(f, "not sent (limit: {LIMIT} in {min} min)"),
            Pushed::Failed(why) => write!(f, "not sent ({why})"),
        }
    }
}

/// At most LIMIT notifications of one origin in WINDOW, and the master's same text once in it.
pub const LIMIT: usize = 5;
pub const WINDOW: Duration = Duration::from_secs(300);

type WhyOff = Box<dyn Fn() -> Option<String> + Send + Sync>;

pub struct Notifier {
    channel: Box<dyn Channel>,
    /// asked before each one, so the switch works at once, also from another process
    why_off: WhyOff,
    sent: Mutex<Vec<(Origin, Instant, String)>>,
}

impl Notifier {
    pub fn new(channel: impl Channel + 'static, why_off: impl Fn() -> Option<String> + Send + Sync + 'static) -> Notifier {
        Notifier { channel: Box::new(channel), why_off: Box::new(why_off), sent: Mutex::new(vec![]) }
    }

    /// None: on. Else what turned it off.
    pub fn why_off(&self) -> Option<String> {
        (self.why_off)()
    }

    pub fn push(&self, from: Origin, title: &str, body: &str) -> Pushed {
        self.push_at(Instant::now(), from, title, body)
    }

    fn push_at(&self, now: Instant, from: Origin, title: &str, body: &str) -> Pushed {
        if let Some(why) = self.why_off() {
            return Pushed::Off(why);
        }
        let text = format!("{title}\n{body}");
        {
            let mut sent = self.sent.lock().unwrap();
            sent.retain(|(_, at, _)| now.saturating_duration_since(*at) < WINDOW);
            // (the window tells its own repeats apart: a second dialog has the same words and is news)
            if from == Origin::Master && sent.iter().any(|(o, _, t)| *o == from && *t == text) {
                return Pushed::Repeat;
            }
            if sent.iter().filter(|(o, _, _)| *o == from).count() >= LIMIT {
                return Pushed::Limited;
            }
            sent.push((from, now, text.clone()));
        }
        match self.channel.send(title, body) {
            Ok(via) => Pushed::Sent(via),
            Err(e) => {
                // it did not go out: trying it again is no repeat
                let mut sent = self.sent.lock().unwrap();
                if let Some(i) = sent.iter().position(|(o, at, t)| (*o, *at, t) == (from, now, &text)) {
                    sent.remove(i);
                }
                Pushed::Failed(e)
            }
        }
    }

    /// The user's own "send a test": no limit.
    pub fn test(&self) -> Pushed {
        match self.why_off() {
            Some(why) => Pushed::Off(why),
            None => self.channel.send("master-agent: test", "This is a test notification.").map_or_else(Pushed::Failed, Pushed::Sent),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    #[derive(Clone, Default)]
    struct Fake(Arc<Mutex<Vec<String>>>, Arc<AtomicBool>);
    impl Channel for Fake {
        fn send(&self, title: &str, body: &str) -> Result<String, String> {
            if self.1.load(Ordering::SeqCst) {
                return Err("broken".into());
            }
            self.0.lock().unwrap().push(format!("{title}|{body}"));
            Ok("fake".into())
        }
    }

    fn sent() -> Pushed {
        Pushed::Sent("fake".into())
    }

    fn detect(env: &[(&str, &str)]) -> Option<Terminal> {
        Terminal::detect(&|k| env.iter().find(|(n, _)| *n == k).map(|(_, v)| v.to_string()))
    }

    #[test]
    fn a_terminal_with_a_sequence_is_known_by_its_environment_and_every_doubt_means_osascript() {
        let iterm = [("TERM", "xterm-256color"), ("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "3.7.10")];
        assert_eq!(detect(&iterm), Some(Terminal::ITerm2 { rich: true }));
        assert_eq!(detect(&[("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "3.6.0beta1")]), Some(Terminal::ITerm2 { rich: true }));
        assert_eq!(detect(&[("TERM_PROGRAM", "iTerm.app"), ("TERM_PROGRAM_VERSION", "3.5.14")]), Some(Terminal::ITerm2 { rich: false }));
        assert_eq!(detect(&[("TERM_PROGRAM", "iTerm.app")]), Some(Terminal::ITerm2 { rich: false }));
        assert_eq!(detect(&[("TERM", "xterm-ghostty"), ("TERM_PROGRAM", "ghostty")]), Some(Terminal::Ghostty));
        assert_eq!(detect(&[("TERM_PROGRAM", "WezTerm")]), Some(Terminal::WezTerm));
        assert_eq!(detect(&[("TERM", "xterm-kitty"), ("KITTY_WINDOW_ID", "1"), ("TERM_PROGRAM", "iTerm.app")]), Some(Terminal::Kitty), "started from an iTerm2 shell");
        for more in [("TMUX", "/tmp/t,1,0"), ("STY", "1.x"), ("ZELLIJ", "0"), ("TERM", "tmux-256color"), ("TERM", "screen"), ("TERM", "alacritty"), ("ALACRITTY_WINDOW_ID", "1")] {
            assert_eq!(detect(&[&[more], &iterm[..]].concat()), None, "{more:?}");
        }
        for p in ["Apple_Terminal", "vscode", "tmux", "", "Unknown"] {
            assert_eq!(detect(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", p)]), None, "{p}");
        }
        for t in [Terminal::ITerm2 { rich: true }, Terminal::Ghostty, Terminal::WezTerm, Terminal::Kitty] {
            assert_eq!(Terminal::known(t.name()), Some(t.name()));
        }
        assert_eq!(Terminal::known("x\x1b"), None);
    }

    #[test]
    fn each_terminal_gets_its_own_sequence_and_no_text_can_break_out_of_it() {
        let rich = Terminal::ITerm2 { rich: true };
        assert_eq!(rich.sequence("Build", "Đã xong", 1), "\x1b]1337;Notification=title=QnVpbGQ=;message=xJDDoyB4b25n\x1b\\");
        assert_eq!(Terminal::ITerm2 { rich: false }.sequence("4;1", "b", 1), "\x1b]9;notification: 4;1: b\x1b\\", "never OSC 9;4, the progress bar");
        for t in [Terminal::Ghostty, Terminal::WezTerm] {
            assert_eq!(t.sequence("a;b", "c;d", 1), "\x1b]777;notify;a,b;c,d\x1b\\", "a ; would move the title into the body");
        }
        assert_eq!(Terminal::Kitty.sequence("Build", "Done", 7), "\x1b]99;i=master-agent-7:d=0:e=1;QnVpbGQ=\x1b\\\x1b]99;i=master-agent-7:p=body:e=1;RG9uZQ==\x1b\\");
        let hostile = "a\x07b\x1b\\\x1b]52;c;eA==\x07\u{9c}\u{9d}\r\n\0\x7fz";
        for t in [rich, Terminal::ITerm2 { rich: false }, Terminal::Ghostty, Terminal::WezTerm, Terminal::Kitty] {
            let s = t.sequence(hostile, hostile, 1);
            let sequences = if t == Terminal::Kitty { 2 } else { 1 };
            assert_eq!(s.matches('\x1b').count(), 2 * sequences, "{s:?}");
            assert_eq!(s.chars().filter(|c| c.is_control()).count(), 2 * sequences, "nothing but its own start and end: {s:?}");
            assert!(s.starts_with("\x1b]") && s.ends_with("\x1b\\"));
        }
    }

    #[test]
    fn it_goes_through_the_terminal_or_through_osascript_never_both() {
        use crate::manager::UiEvent;
        let d = std::env::temp_dir().join(format!("ma-outside-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let log = d.join("log");
        let m = Manager::new(crate::Config::default());
        let out = Outside { m: m.clone(), mac: script(&d, &format!("echo x >> {}", log.display())) };
        let osascripts = || std::fs::read_to_string(&log).unwrap_or_default().lines().count();
        assert_eq!(out.send("t", "b").unwrap(), "osascript", "no window at all");
        assert_eq!(osascripts(), 1);
        *m.terminal.lock().unwrap() = Some(Terminal::Ghostty);
        let rx = m.take_events().unwrap();
        let ui = std::thread::spawn(move || {
            let mut got = vec![];
            while let Ok(e) = rx.recv_timeout(Duration::from_secs(5)) {
                if let UiEvent::Alert(a) = e {
                    got.push((a.title.clone(), a.body.clone()));
                    assert!(a.take());
                    break;
                }
            }
            got
        });
        assert_eq!(out.send("t", "b").unwrap(), "Ghostty");
        assert_eq!(ui.join().unwrap(), [("t".to_string(), "b".to_string())]);
        assert_eq!(osascripts(), 1, "the terminal took it");
        assert_eq!(out.send("t", "b").unwrap(), "osascript", "the window is gone (its queue has no reader)");
        assert_eq!(osascripts(), 2);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_window_that_wakes_up_late_drops_what_osascript_already_showed() {
        let (a, _) = crate::manager::Alert::new("t", "b", crate::manager::now_ms() - 1);
        assert!(!a.take());
    }

    #[test]
    fn the_same_text_goes_out_once_and_a_chatty_master_is_cut_off_without_silencing_the_window() {
        let f = Fake::default();
        let n = Notifier::new(f.clone(), || None);
        let t0 = Instant::now();
        assert_eq!(n.push_at(t0, Origin::Master, "p", "which db?"), sent());
        assert_eq!(n.push_at(t0, Origin::Master, "p", "which db?"), Pushed::Repeat);
        for i in 1..LIMIT {
            assert_eq!(n.push_at(t0, Origin::Master, "p", &format!("q{i}")), sent());
        }
        assert_eq!(n.push_at(t0, Origin::Master, "p", "one more"), Pushed::Limited);
        assert_eq!(n.push_at(t0, Origin::Window, "p", "stuck"), sent(), "the alert that the master cannot send itself still goes out");
        assert_eq!(n.push_at(t0, Origin::Window, "p", "stuck"), sent(), "a second dialog is news");
        assert_eq!(f.0.lock().unwrap().len(), LIMIT + 2);
        assert_eq!(n.push_at(t0 + WINDOW, Origin::Master, "p", "which db?"), sent(), "later it is asked again");
    }

    #[test]
    fn off_sends_nothing_and_a_failure_is_said_and_can_be_tried_again() {
        let (f, off) = (Fake::default(), Arc::new(AtomicBool::new(true)));
        let o = off.clone();
        let n = Notifier::new(f.clone(), move || o.load(Ordering::SeqCst).then(|| "turned off".to_string()));
        assert_eq!(n.push(Origin::Master, "p", "x"), Pushed::Off("turned off".into()));
        assert_eq!(n.test(), Pushed::Off("turned off".into()));
        assert!(f.0.lock().unwrap().is_empty());
        off.store(false, Ordering::SeqCst);
        f.1.store(true, Ordering::SeqCst);
        assert_eq!(n.push(Origin::Master, "p", "x").to_string(), "not sent (broken)");
        f.1.store(false, Ordering::SeqCst);
        assert_eq!(n.push(Origin::Master, "p", "x"), sent(), "a failed one is no repeat");
    }

    fn script(dir: &std::path::Path, body: &str) -> MacOs {
        let p = dir.join("osa");
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        MacOs { program: p.display().to_string(), timeout: Duration::from_millis(5000) }
    }

    #[test]
    fn the_text_is_an_argument_never_script_and_a_failing_or_hanging_program_is_an_error() {
        let d = std::env::temp_dir().join(format!("ma-desktop-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let out = d.join("args");
        let hostile = "x\" & (do shell script \"id\") & \"";
        script(&d, &format!("printf '%s\\n' \"$@\" > {}", out.display())).send("t", hostile).unwrap();
        let args: Vec<String> = std::fs::read_to_string(&out).unwrap().lines().map(String::from).collect();
        assert_eq!(args[..6], ["-e", "on run argv", "-e", "display notification (item 2 of argv) with title (item 1 of argv)", "-e", "end run"]);
        assert_eq!(args[6..], ["t", hostile]);
        assert!(script(&d, "exit 1").send("t", "b").unwrap_err().contains("failed"));
        let slow = MacOs { timeout: Duration::from_millis(200), ..script(&d, "exec sleep 30") };
        let began = Instant::now();
        assert!(slow.send("t", "b").unwrap_err().contains("did not answer"));
        assert!(began.elapsed() < Duration::from_secs(10), "it is not waited for");
        assert!(MacOs { program: "/nonexistent/osascript".into(), timeout: Duration::from_secs(1) }.send("t", "b").unwrap_err().contains("did not start"));
        let _ = std::fs::remove_dir_all(&d);
    }
}
