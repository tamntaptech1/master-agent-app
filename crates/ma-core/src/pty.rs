//! PTY hosting behind a trait (portable-pty today; an openpty+fork replacement is a one-file change).
//!
//! Two kinds of pane child: one this process started (`spawn`) and one it was handed (`adopt`: the master fd came over a socket from the
//! window that started it, see `handoff`). Both read through a [`Gate`], so the reader can be parked between two reads and the master fd
//! handed to another process without a byte being read by both.
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct Spawned {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub ctl: Box<dyn PtyCtl>,
    pub waiter: Box<dyn FnOnce() -> i32 + Send>,
    pub pid: u32,
    /// parks the reader between two reads (a handoff to another process)
    pub gate: Arc<Gate>,
}

pub trait PtyCtl: Send {
    fn resize(&self, rows: u16, cols: u16);
    fn signal(&self, sig: i32);
    fn kill(&mut self);
    /// The master side of the pty, for a handoff (it stays ours: the receiver gets its own copy).
    fn master_fd(&self) -> Option<RawFd>;
}

/// The reader's gate: `pause` returns once the reader sits between two reads (every byte it took is processed), and until `resume` it reads
/// nothing more. What it did not read waits in the kernel's buffer of the pty, for whoever reads next.
#[derive(Default)]
pub struct Gate {
    st: Mutex<GateSt>,
    cv: Condvar,
}

#[derive(Default)]
struct GateSt {
    paused: bool,
    parked: bool,
    /// the reader ended (its child is gone): there is nobody to park, a pause is done at once
    closed: bool,
}

impl Gate {
    pub fn pause(&self, timeout: Duration) -> bool {
        let mut g = self.st.lock().unwrap();
        g.paused = true;
        let end = Instant::now() + timeout;
        while !g.parked && !g.closed {
            let left = end.saturating_duration_since(Instant::now());
            if left.is_zero() {
                g.paused = false;
                self.cv.notify_all();
                return false;
            }
            g = self.cv.wait_timeout(g, left).unwrap().0;
        }
        true
    }

    pub fn resume(&self) {
        self.st.lock().unwrap().paused = false;
        self.cv.notify_all();
    }

    /// The reader's thread has ended (see `close`).
    pub fn is_closed(&self) -> bool {
        self.st.lock().unwrap().closed
    }

    /// The reader's thread ends (end of file): nothing reads any more, so a pause has nothing to wait for.
    pub fn close(&self) {
        self.st.lock().unwrap().closed = true;
        self.cv.notify_all();
    }

    fn paused(&self) -> bool {
        self.st.lock().unwrap().paused
    }

    /// Reader side: park while paused.
    fn park(&self) {
        let mut g = self.st.lock().unwrap();
        while g.paused {
            g.parked = true;
            self.cv.notify_all();
            g = self.cv.wait(g).unwrap();
        }
        g.parked = false;
    }
}

/// Reads the master fd: waits for data with poll (a timeout, so a pause is seen), never reads while the gate is shut.
struct GatedReader {
    file: std::fs::File,
    gate: Arc<Gate>,
}

impl Read for GatedReader {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        loop {
            self.gate.park();
            let mut p = libc::pollfd { fd: self.file.as_raw_fd(), events: libc::POLLIN, revents: 0 };
            let r = unsafe { libc::poll(&mut p, 1, 100) };
            if r < 0 {
                let e = std::io::Error::last_os_error();
                if e.kind() == std::io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(e);
            }
            // a pause that came while we waited: the data stays where it is
            if r == 0 || self.gate.paused() {
                continue;
            }
            return self.file.read(buf);
        }
    }
}

fn dup_cloexec(fd: RawFd) -> std::io::Result<OwnedFd> {
    let n = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, 3) };
    if n < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { OwnedFd::from_raw_fd(n) })
}

struct Ctl {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: u32,
}

impl PtyCtl for Ctl {
    fn resize(&self, rows: u16, cols: u16) {
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
    }
    fn signal(&self, sig: i32) {
        unsafe {
            libc::kill(self.pid as i32, sig);
        }
    }
    fn kill(&mut self) {
        let _ = self.killer.kill();
    }
    fn master_fd(&self) -> Option<RawFd> {
        self.master.as_raw_fd()
    }
}

pub fn spawn(argv: &[String], cwd: &str, env: &BTreeMap<String, String>, rows: u16, cols: u16) -> Result<Spawned, String> {
    let pair = native_pty_system()
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| e.to_string())?;
    let mut b = CommandBuilder::new(argv.first().ok_or("empty argv")?);
    for a in &argv[1..] {
        b.arg(a);
    }
    b.cwd(cwd);
    b.env_clear();
    for (k, v) in env {
        b.env(k, v);
    }
    let mut child = pair.slave.spawn_command(b).map_err(|e| e.to_string())?;
    drop(pair.slave);
    let pid = child.process_id().unwrap_or(0);
    let gate = Arc::new(Gate::default());
    let reader = match pair.master.as_raw_fd().and_then(|fd| dup_cloexec(fd).ok()) {
        Some(fd) => Box::new(GatedReader { file: std::fs::File::from(fd), gate: gate.clone() }) as Box<dyn Read + Send>,
        None => pair.master.try_clone_reader().map_err(|e| e.to_string())?,
    };
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let killer = child.clone_killer();
    let waiter = Box::new(move || match child.wait() {
        Ok(st) => st.exit_code() as i32,
        Err(_) => -1,
    });
    Ok(Spawned { reader, writer, ctl: Box::new(Ctl { master: pair.master, killer, pid }), waiter, pid, gate })
}

// ---- a child this process did not start: its master fd came from another process ---------------------------------------------------------

struct AdoptedCtl {
    fd: OwnedFd,
    pid: u32,
}

impl PtyCtl for AdoptedCtl {
    fn resize(&self, rows: u16, cols: u16) {
        let ws = libc::winsize { ws_row: rows, ws_col: cols, ws_xpixel: 0, ws_ypixel: 0 };
        unsafe {
            libc::ioctl(self.fd.as_raw_fd(), libc::TIOCSWINSZ as _, &ws);
        }
    }
    fn signal(&self, sig: i32) {
        unsafe {
            libc::kill(self.pid as i32, sig);
        }
    }
    fn kill(&mut self) {
        unsafe {
            libc::kill(self.pid as i32, libc::SIGKILL);
        }
    }
    fn master_fd(&self) -> Option<RawFd> {
        Some(self.fd.as_raw_fd())
    }
}

/// A pane's child that runs already (pid) behind this master fd. The child is not ours (we cannot wait for it): the waiter watches the pid,
/// see [`proc_state`].
pub fn adopt(master: OwnedFd, pid: u32) -> Result<Spawned, String> {
    let (r, w) = (dup_cloexec(master.as_raw_fd()).map_err(|e| e.to_string())?, dup_cloexec(master.as_raw_fd()).map_err(|e| e.to_string())?);
    let gate = Arc::new(Gate::default());
    Ok(Spawned {
        reader: Box::new(GatedReader { file: std::fs::File::from(r), gate: gate.clone() }),
        writer: Box::new(std::fs::File::from(w)),
        ctl: Box::new(AdoptedCtl { fd: master, pid }),
        waiter: Box::new(move || watch(pid)),
        pid,
        gate,
    })
}

/// What a process is, seen from a process that is not its parent.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ProcState {
    Running,
    /// ended, not yet waited for by its parent: the wait status (as waitpid gives it)
    Zombie(i32),
    /// no such process: it ended and its parent (or init) has waited for it
    Gone,
}

#[cfg(target_os = "macos")]
pub fn proc_state(pid: u32) -> ProcState {
    // kinfo_proc is 648 bytes on arm64 and x86_64: kp_proc.p_stat (u8) at 36, kp_proc.p_xstat (u16, the wait status) at 280
    let mut buf = [0u8; 648];
    let mut len = buf.len();
    let mut mib = [libc::CTL_KERN, libc::KERN_PROC, libc::KERN_PROC_PID, pid as i32];
    let r = unsafe { libc::sysctl(mib.as_mut_ptr(), 4, buf.as_mut_ptr().cast(), &mut len, std::ptr::null_mut(), 0) };
    if r != 0 || len < 300 {
        return ProcState::Gone;
    }
    match buf[36] {
        5 => ProcState::Zombie(u16::from_ne_bytes([buf[280], buf[281]]) as i32),
        _ => ProcState::Running,
    }
}

#[cfg(not(target_os = "macos"))]
pub fn proc_state(pid: u32) -> ProcState {
    // /proc/<pid>/stat: "pid (comm) S ppid ...", exit_code is field 52 (since Linux 3.5); comm may hold spaces and parentheses
    let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else { return ProcState::Gone };
    let Some(rest) = stat.rfind(')').map(|i| &stat[i + 1..]) else { return ProcState::Gone };
    let f: Vec<&str> = rest.split_whitespace().collect();
    match f.first() {
        Some(&"Z") | Some(&"X") => ProcState::Zombie(f.get(49).and_then(|s| s.parse().ok()).unwrap_or(-1)),
        Some(_) => ProcState::Running,
        None => ProcState::Gone,
    }
}

/// The exit status of a wait status as the panes report it: the code, 1 for a signal (what portable-pty reports), -1 when it is not known.
pub fn exit_code_of(wait_status: i32) -> i32 {
    if libc::WIFEXITED(wait_status) {
        libc::WEXITSTATUS(wait_status)
    } else if libc::WIFSIGNALED(wait_status) {
        1
    } else {
        -1
    }
}

/// Wait for a process that is not our child to end: poll its state (a zombie counts as ended; `kill(pid, 0)` would say it still runs).
/// -1: it was gone before its status could be read (its parent had waited for it already).
fn watch(pid: u32) -> i32 {
    loop {
        match proc_state(pid) {
            ProcState::Running => std::thread::sleep(Duration::from_millis(100)),
            ProcState::Zombie(st) => return exit_code_of(st),
            ProcState::Gone => return -1,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env() -> BTreeMap<String, String> {
        [("PATH".to_string(), "/usr/bin:/bin".to_string())].into()
    }

    fn argv(s: &str) -> Vec<String> {
        vec!["/bin/sh".into(), "-c".into(), s.into()]
    }

    /// What a pane's reader thread does: read in a loop, forward every chunk.
    fn pump(mut r: Box<dyn Read + Send>) -> std::sync::mpsc::Receiver<String> {
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 || tx.send(String::from_utf8_lossy(&buf[..n]).into_owned()).is_err() {
                    break;
                }
            }
        });
        rx
    }

    /// Collect until `needle` shows up (or 5 s).
    fn until(rx: &std::sync::mpsc::Receiver<String>, needle: &str) -> String {
        let end = Instant::now() + Duration::from_secs(5);
        let mut got = String::new();
        while !got.contains(needle) && Instant::now() < end {
            if let Ok(s) = rx.recv_timeout(Duration::from_millis(100)) {
                got.push_str(&s);
            }
        }
        got
    }

    /// The master fd of a running child goes to a second owner (a dup, as after a SCM_RIGHTS transfer) while the first owner's reader is parked:
    /// the child lives on, the new owner reads what came after the park and nothing the first one took, and the exit status is read from the pid.
    #[test]
    fn an_adopted_master_keeps_the_child_alive_reads_the_rest_and_sees_its_exit_status() {
        let a = spawn(&argv("echo one; sleep 0.6; echo two; sleep 0.3; exit 7"), "/tmp", &env(), 24, 80).unwrap();
        let (gate, pid) = (a.gate.clone(), a.pid);
        let rx_a = pump(a.reader);
        let first = until(&rx_a, "one");
        assert!(first.contains("one"), "{first:?}");
        assert!(gate.pause(Duration::from_secs(2)), "the reader parks between two reads");
        let copy = dup_cloexec(a.ctl.master_fd().unwrap()).unwrap();
        let b = adopt(copy, pid).unwrap();
        let rx_b = pump(b.reader);
        std::thread::sleep(Duration::from_millis(900)); // "two" arrives while A is parked
        assert!(rx_a.try_recv().is_err(), "the parked reader took nothing");
        let rest = until(&rx_b, "two");
        assert!(rest.contains("two") && !rest.contains("one"), "the new owner gets what the parked reader left: {rest:?}");
        // the pid is the child's (it is ours here, the watcher does not care): its own status, once it has ended
        let st = (b.waiter)();
        assert!(st == 7 || st == -1, "{st}");
        drop(a.writer);
        drop(a.ctl);
    }

    #[test]
    fn a_parked_reader_reads_nothing_until_it_is_resumed() {
        let a = spawn(&argv("sleep 0.5; echo late; sleep 5"), "/tmp", &env(), 24, 80).unwrap();
        let rx = pump(a.reader);
        assert!(a.gate.pause(Duration::from_secs(2)));
        std::thread::sleep(Duration::from_millis(900));
        assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "nothing is read while the gate is shut");
        a.gate.resume();
        let got = until(&rx, "late");
        assert!(got.contains("late"), "{got:?}");
        a.ctl.signal(libc::SIGKILL);
    }

    #[test]
    fn a_process_that_is_not_ours_is_seen_running_then_ended_with_its_status() {
        // a child of THIS process that we do not wait for is a zombie when it ends: seen from outside, as a non-parent would see it
        let c = std::process::Command::new("/bin/sh").args(["-c", "sleep 0.4; exit 3"]).spawn().unwrap();
        let pid = c.id();
        assert_eq!(proc_state(pid), ProcState::Running);
        std::thread::sleep(Duration::from_millis(900));
        match proc_state(pid) {
            ProcState::Zombie(st) => assert_eq!(exit_code_of(st), 3, "wait status {st:#x}"),
            s => panic!("{s:?}"),
        }
        let mut c = c;
        c.wait().unwrap();
        assert_eq!(proc_state(pid), ProcState::Gone);
        // a signal is a 1, an unknown status a -1
        assert_eq!((exit_code_of(11), exit_code_of(0x300), exit_code_of(0x137f)), (1, 3, -1));
        assert_eq!(watch(pid), -1, "gone before it could be read");
    }
}
