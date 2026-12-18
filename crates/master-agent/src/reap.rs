//! The children of a window that handed its panes to a daemon stay children of that window's process (the pid survives the exec into the new
//! window). The daemon reads how they ended (their wait status, while they are zombies); this process, their parent, is what removes them
//! from the process table, a moment later, so the daemon has had its look.
use ma_core::pty::{proc_state, ProcState};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long an ended child is left as it is before it is waited for: the daemon looks every 100 ms.
const GRACE: Duration = Duration::from_millis(1500);

static PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// The children of the previous process image (restart::ENV_REAP): wait for them from now on.
pub fn start_from_env() {
    let Some(v) = std::env::var_os(crate::restart::ENV_REAP) else { return };
    std::env::remove_var(crate::restart::ENV_REAP);
    let pids: Vec<u32> = v.to_string_lossy().split(',').filter_map(|p| p.trim().parse().ok()).collect();
    if pids.is_empty() {
        return;
    }
    *PIDS.lock().unwrap() = pids;
    std::thread::spawn(|| {
        let mut ended: Vec<(u32, Instant)> = vec![];
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let mut pids = PIDS.lock().unwrap();
            pids.retain(|&pid| match proc_state(pid) {
                ProcState::Running => true,
                ProcState::Gone => false,
                ProcState::Zombie(_) => {
                    let since = match ended.iter().find(|(p, _)| *p == pid) {
                        Some((_, t)) => *t,
                        None => {
                            ended.push((pid, Instant::now()));
                            Instant::now()
                        }
                    };
                    if since.elapsed() < GRACE {
                        return true;
                    }
                    // waitpid fails with ECHILD when it is not ours (a pid that came round again): then it is not ours to wait for
                    unsafe { libc::waitpid(pid as i32, std::ptr::null_mut(), libc::WNOHANG) };
                    false
                }
            });
            if pids.is_empty() {
                return;
            }
        }
    });
}

/// The pids still waited for, for the next exec of this process.
pub fn export() -> Option<String> {
    let p = PIDS.lock().unwrap();
    (!p.is_empty()).then(|| p.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(","))
}
