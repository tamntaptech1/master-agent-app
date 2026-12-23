//! The outer terminal must stay raw for as long as the window runs: in cooked mode nothing typed reaches the window (the line is held until Enter,
//! echoed under the panes, the prefix key does nothing). Whatever turns it cooked (a panic hook, another program on the same tty, a stray `stty`),
//! the window notices within a second and puts it back, and says so (banner and ui.log) so the cause can be found.
//!
//! And it must still be there. A terminal that goes away (its tmux server killed, the pane closed, an ssh dropped, the shell that ran us killed)
//! does not always send a signal, and crossterm reads a gone terminal forever: end of file (or EIO) again and again, inside the call, one core
//! busy, whoever waits for that call stuck with it. So a thread of its own looks (`watch_gone`).
use std::io::Write;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once};
use std::time::Duration;

static GONE: AtomicBool = AtomicBool::new(false);

/// The terminal went away: the window (or home screen) ends.
pub fn gone() -> bool {
    GONE.load(Ordering::SeqCst)
}

/// How often the watcher looks.
const LOOK: Duration = Duration::from_millis(200);

/// Who ran us and which of stdin / stdout / stderr were the terminal, as they were at the start (a revoked one no longer says it is one).
struct Seen {
    parent: libc::pid_t,
    ttys: Vec<i32>,
}

fn seen() -> &'static Seen {
    static SEEN: std::sync::OnceLock<Seen> = std::sync::OnceLock::new();
    SEEN.get_or_init(|| Seen { parent: unsafe { libc::getppid() }, ttys: (0..3).filter(|&fd| unsafe { libc::isatty(fd) } == 1).collect() })
}

/// The other end of this terminal is closed, or the terminal was revoked.
fn hung_up(fd: i32) -> bool {
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    if unsafe { libc::poll(&mut p, 1, 0) } <= 0 {
        return false;
    }
    if p.revents & (libc::POLLHUP | libc::POLLERR) != 0 {
        return true;
    }
    // macOS answers POLLNVAL for a healthy /dev/tty too: it counts only when the terminal no longer answers either
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    p.revents & libc::POLLNVAL != 0 && unsafe { libc::tcgetattr(fd, &mut t) } != 0
}

/// Who ran us is gone and the terminal is somebody else's now (the shell above took it back): nothing typed reaches us any more.
fn orphaned(parent: libc::pid_t) -> bool {
    unsafe { libc::getppid() != parent && libc::tcgetpgrp(0) != libc::getpgrp() }
}

/// Look once. When the terminal is gone: `last_words` is written (it still reaches a terminal that is only no longer ours), then stdin, stdout
/// and stderr stop being the terminal. Stdin becomes an empty pipe that never ends, so a read in flight says "nothing yet" and returns to its
/// timeout; output goes to /dev/null, so nothing draws over the shell and no later print fails.
pub fn check_gone(last_words: fn()) -> bool {
    static DONE: Once = Once::new();
    let s = seen();
    if !gone() && !s.ttys.is_empty() && (orphaned(s.parent) || s.ttys.iter().any(|&fd| hung_up(fd))) {
        DONE.call_once(|| {
            log_line("the terminal is gone: ending");
            GONE.store(true, Ordering::SeqCst);
            last_words();
            unsafe {
                let mut pipe = [-1; 2];
                let null = libc::open(c"/dev/null".as_ptr(), libc::O_WRONLY | libc::O_CLOEXEC);
                if libc::pipe(pipe.as_mut_ptr()) == 0 {
                    // the write end stays open for the life of the process: the read end must never reach end of file
                    libc::fcntl(pipe[0], libc::F_SETFL, libc::O_NONBLOCK);
                    libc::fcntl(pipe[0], libc::F_SETFD, libc::FD_CLOEXEC);
                    libc::fcntl(pipe[1], libc::F_SETFD, libc::FD_CLOEXEC);
                }
                for &fd in &s.ttys {
                    let to = if fd == 0 { pipe[0] } else { null };
                    if to >= 0 {
                        libc::dup2(to, fd);
                    }
                }
            }
        });
    }
    gone()
}

/// Start looking, once per process. Call before the first read of the terminal through crossterm.
pub fn watch_gone(last_words: fn()) {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if seen().ttys.is_empty() {
            return;
        }
        std::thread::spawn(move || {
            while !check_gone(last_words) {
                std::thread::sleep(LOOK);
            }
        });
    });
}

/// The cooked-mode flags (name, where, bit) that must be off in raw mode: the ones that keep keys from reaching the window.
const FLAGS: [(&str, bool, libc::tcflag_t); 6] = [
    ("icanon", false, libc::ICANON),
    ("echo", false, libc::ECHO),
    ("isig", false, libc::ISIG),
    ("iexten", false, libc::IEXTEN),
    ("icrnl", true, libc::ICRNL),
    ("ixon", true, libc::IXON),
];

/// The tty the window reads: stdin when it is one, else the controlling terminal (what crossterm's raw mode uses too).
fn open_tty() -> Option<(i32, bool)> {
    if unsafe { libc::isatty(0) } == 1 {
        return Some((0, false));
    }
    let fd = unsafe { libc::open(c"/dev/tty".as_ptr(), libc::O_RDWR | libc::O_NOCTTY) };
    (fd >= 0).then_some((fd, true))
}

/// Which cooked-mode flags are set in `t`.
fn cooked(t: &libc::termios) -> Vec<&'static str> {
    FLAGS.iter().filter(|(_, input, bit)| (if *input { t.c_iflag } else { t.c_lflag }) & bit != 0).map(|(n, ..)| *n).collect()
}

/// Check the outer terminal; when it is no longer raw, make it raw again and return the flags that had come back. None: it was raw (or there is no tty).
pub fn heal() -> Option<Vec<&'static str>> {
    if gone() {
        return None;
    }
    let (fd, owned) = open_tty()?;
    let mut t: libc::termios = unsafe { std::mem::zeroed() };
    let healed = (unsafe { libc::tcgetattr(fd, &mut t) } == 0)
        .then(|| cooked(&t))
        .filter(|back| !back.is_empty())
        .filter(|_| {
            unsafe { libc::cfmakeraw(&mut t) }; // the same call crossterm's enable_raw_mode makes
            let ok = unsafe { libc::tcsetattr(fd, libc::TCSANOW, &t) };
            ok == 0
        });
    if owned {
        unsafe { libc::close(fd) };
    }
    healed
}

fn log_path() -> std::path::PathBuf {
    ma_core::server::socket_dir().join("ui.log")
}

/// One line in ui.log (next to the control socket): what happened to the window's terminal or threads, with the time and the pid.
pub fn log_line(msg: &str) {
    let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let _ = std::fs::create_dir_all(ma_core::server::socket_dir());
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(log_path()) {
        let _ = writeln!(f, "{at} pid {}: {}", std::process::id(), msg.replace('\n', " | "));
    }
}

/// What a panic on a thread other than the window's own left for the window to report (message, "where").
static BACKGROUND_PANICS: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// A thread other than the window's own panicked: that thread is gone, the window goes on and keeps its terminal (the panic must not touch it).
/// Nothing is printed (stderr is the terminal the window draws on); the report goes to ui.log and the banner.
pub fn background_panic(info: &std::panic::PanicHookInfo<'_>) {
    let t = std::thread::current();
    let what = info.payload().downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| info.payload().downcast_ref::<String>().cloned()).unwrap_or_default();
    let at = info.location().map(|l| format!("{}:{}", l.file(), l.line())).unwrap_or_default();
    let msg = format!("thread '{}' panicked at {at}: {what}", t.name().unwrap_or("unnamed"));
    log_line(&msg);
    if let Ok(mut v) = BACKGROUND_PANICS.lock() {
        v.push(format!("a thread panicked ({what}); details in {}", log_path().display()));
    }
}

/// The first unreported background panic, for the banner.
pub fn take_background_panic() -> Option<String> {
    let mut v = BACKGROUND_PANICS.lock().ok()?;
    (!v.is_empty()).then(|| v.remove(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn raw_termios() -> libc::termios {
        let mut t: libc::termios = unsafe { std::mem::zeroed() };
        unsafe { libc::cfmakeraw(&mut t) };
        t
    }

    #[test]
    fn a_raw_termios_has_none_of_the_cooked_flags_and_each_flag_is_named() {
        let mut t = raw_termios();
        assert!(cooked(&t).is_empty());
        t.c_lflag |= libc::ICANON | libc::ECHO;
        t.c_iflag |= libc::ICRNL;
        assert_eq!(cooked(&t), ["icanon", "echo", "icrnl"]);
        t.c_lflag |= libc::ISIG | libc::IEXTEN;
        t.c_iflag |= libc::IXON;
        assert_eq!(cooked(&t), ["icanon", "echo", "isig", "iexten", "icrnl", "ixon"]);
    }
}
