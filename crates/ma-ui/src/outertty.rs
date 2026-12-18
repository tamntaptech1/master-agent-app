//! The outer terminal must stay raw for as long as the window runs: in cooked mode nothing typed reaches the window (the line is held until Enter,
//! echoed under the panes, the prefix key does nothing). Whatever turns it cooked (a panic hook, another program on the same tty, a stray `stty`),
//! the window notices within a second and puts it back, and says so (banner and ui.log) so the cause can be found.
use std::io::Write;
use std::sync::Mutex;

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
