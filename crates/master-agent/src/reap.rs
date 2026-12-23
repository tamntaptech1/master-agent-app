//! The children of a window that handed its panes to a daemon stay children of that window's process (the pid survives the exec into the new
//! window). The daemon reads how they ended (their wait status, while they are zombies, see `ma_core::pty::proc_state`); this process, their
//! parent, is what removes them from the process table. Once it does, the status is gone for good, so it does not do it before the daemon has
//! taken the status: it asks the daemon (the `list` of the control socket, which every version answers) and waits, however late the daemon is
//! (stopped, swapped out, a machine under load). Only when nobody can be waiting for the status, or after a long cap, is the child removed.
use ma_core::pty::{proc_state, ProcState};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// How long an ended child is left when no daemon runs to ask (the one that started the handoff is gone, or never was).
const GRACE: Duration = Duration::from_millis(1500);
/// The longest an ended child is kept for a daemon that has not taken its status (a daemon stuck for this long does not read it any more).
const CAP: Duration = Duration::from_secs(120);
/// How long one look at the daemon waits for its answer.
const ASK: Duration = Duration::from_secs(1);

static PIDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

/// What the daemon says about the children.
#[derive(Debug, PartialEq)]
pub enum Daemon {
    /// nothing answers on daemon.json: no daemon runs, nobody waits for a status
    Nobody,
    /// it runs but did not answer in time (stopped, or swapped out): it may still be about to read a status
    Slow,
    /// its panes: (pid, status taken: the pane is dead and has its exit status)
    Panes(Vec<(u32, bool)>),
}

/// Remove an ended child that has been one for `since`? Not before the daemon took its status.
pub fn remove_now(since: Duration, daemon: &Daemon, pid: u32) -> bool {
    match daemon {
        Daemon::Nobody => since >= GRACE,
        Daemon::Slow => since >= CAP,
        Daemon::Panes(panes) => match panes.iter().find(|(p, _)| *p == pid) {
            Some((_, taken)) => *taken || since >= CAP,
            // the daemon has no such pane (it was removed): no status is waited for
            None => true,
        },
    }
}

fn ask_daemon() -> Daemon {
    let Some(v) = std::fs::read_to_string(crate::daemon_files().1).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()) else { return Daemon::Nobody };
    let Some(Ok(s)) = v["sock"].as_str().map(UnixStream::connect) else { return Daemon::Nobody };
    let (Ok(mut w), Ok(r)) = (s.try_clone(), s.try_clone()) else { return Daemon::Nobody };
    let _ = (s.set_read_timeout(Some(ASK)), s.set_write_timeout(Some(ASK)));
    let mut r = BufReader::new(r);
    let mut call = |req: Value| -> Result<Value, bool> {
        writeln!(w, "{req}").map_err(|e| matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut))?;
        let mut line = String::new();
        match r.read_line(&mut line) {
            Ok(n) if n > 0 => serde_json::from_str::<Value>(&line).map_err(|_| false),
            Ok(_) => Err(false),
            Err(e) => Err(matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut)),
        }
    };
    let slow = |timed_out: bool| if timed_out { Daemon::Slow } else { Daemon::Nobody };
    match call(json!({"id": 0, "op": "hello", "proto": ma_proto::PROTO, "token": v["token"]})) {
        Ok(h) if h["ok"] == true => {}
        Ok(h) => return refused(&h),
        Err(t) => return slow(t),
    }
    match call(json!({"id": 1, "op": "list"})) {
        Ok(l) if l["ok"] == true => {
            Daemon::Panes(panes_of(&l))
        }
        Ok(h) => refused(&h),
        Err(t) => slow(t),
    }
}

/// (pid, status taken) of each pane in a `list` reply.
fn panes_of(list: &Value) -> Vec<(u32, bool)> {
    let panes = list["panes"].as_array().or_else(|| list["result"]["panes"].as_array()).cloned().unwrap_or_default();
    panes.iter().filter_map(|p| Some((p["pid"].as_u64()? as u32, p["proc"] == "dead" && p["exit_status"].is_i64()))).collect()
}

/// A daemon that answered "not now": it is handing its panes over (the same answer a hook gets: send it again), so it is not gone.
/// Any other refusal (another proto, another token) is a daemon this window has nothing to ask.
fn refused(reply: &Value) -> Daemon {
    if reply["code"] == ma_proto::code::HANDOFF {
        Daemon::Slow
    } else {
        Daemon::Nobody
    }
}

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
            let zombies: Vec<u32> = PIDS.lock().unwrap().iter().copied().filter(|p| matches!(proc_state(*p), ProcState::Zombie(_))).collect();
            // (the daemon is asked once a round, and only when a child has ended; the lock is not held while it answers)
            let daemon = (!zombies.is_empty()).then(ask_daemon);
            let mut pids = PIDS.lock().unwrap();
            pids.retain(|&pid| match proc_state(pid) {
                ProcState::Running => true,
                ProcState::Gone => false,
                ProcState::Zombie(_) => {
                    let since = match ended.iter().find(|(p, _)| *p == pid) {
                        Some((_, t)) => t.elapsed(),
                        None => {
                            ended.push((pid, Instant::now()));
                            Duration::ZERO
                        }
                    };
                    match &daemon {
                        Some(d) if !remove_now(since, d, pid) => return true,
                        // (it ended after the daemon was asked: the next round looks at it)
                        None => return true,
                        _ => {}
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

#[cfg(test)]
mod tests {
    use super::*;

    const S: fn(u64) -> Duration = Duration::from_secs;

    /// Pass: however late the daemon is, an ended child is kept until it has taken the status.
    #[test]
    fn an_ended_child_stays_until_the_daemon_took_its_status() {
        let waiting = Daemon::Panes(vec![(7, false), (8, true)]);
        assert!(!remove_now(S(10), &waiting, 7), "the daemon has not read pid 7 yet: kept, 10 s on");
        assert!(!remove_now(S(100), &Daemon::Slow, 7), "a daemon that does not answer (stopped) may still read it");
        assert!(remove_now(S(0), &waiting, 8), "taken: removed at once");
        assert!(remove_now(S(0), &waiting, 9), "no such pane in the daemon: nobody waits");
    }

    #[test]
    fn a_status_is_taken_only_when_the_pane_is_dead_and_has_one_and_a_handoff_answer_is_a_slow_daemon() {
        let l = json!({"ok": true, "panes": [
            {"pid": 1, "proc": "alive", "exit_status": null},
            {"pid": 2, "proc": "dead", "exit_status": null},
            {"pid": 3, "proc": "dead", "exit_status": -1},
            {"pid": 4, "proc": "dead", "exit_status": 0},
            {"name": "no pid"}]});
        assert_eq!(panes_of(&l), vec![(1, false), (2, false), (3, true), (4, true)]);
        assert_eq!(refused(&json!({"ok": false, "code": ma_proto::code::HANDOFF})), Daemon::Slow);
        assert_eq!(refused(&json!({"ok": false, "code": "unauthorized"})), Daemon::Nobody);
    }

    #[test]
    fn without_a_daemon_to_wait_for_the_old_short_grace_applies_and_a_cap_ends_every_wait() {
        assert!(!remove_now(S(1), &Daemon::Nobody, 7) && remove_now(S(2), &Daemon::Nobody, 7));
        assert!(remove_now(S(121), &Daemon::Slow, 7) && remove_now(S(121), &Daemon::Panes(vec![(7, false)]), 7));
    }
}
