//! Ask the real terminal for its colours once, before anything else uses the terminal (the master pane may query at once).
//! The answers are cached in Config and given to the child when it asks (OSC 10/11/12/4). A terminal that answers nothing is
//! left alone: the child then gets no answer either, exactly as on that terminal itself.
use ma_core::palette::{probe_query, TermColors};
use std::io::Write;
use std::time::{Duration, Instant};

/// First answer within this long (a terminal that answers nothing costs exactly this once), then a short idle gap, hard cap.
const FIRST: Duration = Duration::from_millis(400);
const IDLE: Duration = Duration::from_millis(150);
const CAP: Duration = Duration::from_millis(2000);

fn readable(fd: i32, wait: Duration) -> bool {
    let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
    unsafe { libc::poll(&mut p, 1, wait.as_millis() as i32) > 0 && p.revents & libc::POLLIN != 0 }
}

pub fn probe() -> TermColors {
    let mut colors = TermColors::default();
    if std::env::var_os("MASTER_AGENT_NO_PROBE").is_some() || unsafe { libc::isatty(0) == 0 || libc::isatty(1) == 0 } {
        return colors;
    }
    if ratatui::crossterm::terminal::enable_raw_mode().is_err() {
        return colors;
    }
    let mut out = std::io::stdout();
    if out.write_all(&probe_query()).and_then(|_| out.flush()).is_ok() {
        let (start, mut last) = (Instant::now(), None::<Instant>);
        let mut buf = Vec::new();
        loop {
            let wait = match last {
                None => FIRST.saturating_sub(start.elapsed()),
                Some(l) => IDLE.saturating_sub(l.elapsed()),
            }
            .min(CAP.saturating_sub(start.elapsed()));
            if wait.is_zero() || !readable(0, wait) {
                break;
            }
            let mut chunk = [0u8; 4096];
            let n = unsafe { libc::read(0, chunk.as_mut_ptr() as *mut _, chunk.len()) };
            if n <= 0 {
                break;
            }
            last = Some(Instant::now());
            buf.extend_from_slice(&chunk[..n as usize]);
            if colors.absorb(&buf) {
                break;
            }
            // keep a possibly half-received sequence for the next read; whole ones were already taken in
            if let Some(p) = buf.iter().rposition(|&b| b == 0x1b) {
                buf.drain(..p);
            } else {
                buf.clear();
            }
        }
    }
    let _ = ratatui::crossterm::terminal::disable_raw_mode();
    colors
}
