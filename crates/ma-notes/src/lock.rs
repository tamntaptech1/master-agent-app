//! `fcntl.flock` exclusive locks on lock files, as the skill's `common.locked`.

use crate::{io_err, NotesError, Result};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::path::Path;
use std::time::{Duration, Instant};

/// Held until dropped.
pub struct Guard(File);

impl Drop for Guard {
    fn drop(&mut self) {
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Exclusive lock on `path` (created, with its folder). With `timeout` seconds a lock held longer
/// fails with `lock busy` instead of waiting.
pub fn locked(path: &Path, timeout: Option<f64>) -> Result<Guard> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| io_err("cannot create", dir, e))?;
    }
    let file = OpenOptions::new()
        .append(true)
        .create(true)
        .open(path)
        .map_err(|e| io_err("cannot open", path, e))?;
    let fd = file.as_raw_fd();
    let give_up = timeout.map(|t| Instant::now() + Duration::from_secs_f64(t));
    loop {
        let flags = if give_up.is_some() {
            libc::LOCK_EX | libc::LOCK_NB
        } else {
            libc::LOCK_EX
        };
        if unsafe { libc::flock(fd, flags) } == 0 {
            return Ok(Guard(file));
        }
        let e = std::io::Error::last_os_error();
        match e.raw_os_error() {
            Some(libc::EINTR) => continue,
            Some(libc::EWOULDBLOCK) => {
                if Instant::now() > give_up.unwrap() {
                    return Err(NotesError::new(format!("lock busy: {}", path.display())));
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            _ => return Err(io_err("cannot lock", path, e)),
        }
    }
}
