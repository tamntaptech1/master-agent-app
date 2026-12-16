//! The environment of another process of the same user (the master's claude hands its MCP server its own CLAUDE_CONFIG_DIR).

/// The `KEY=VALUE` strings of a process's environment; None when it cannot be read (gone, other user, unsupported).
pub fn proc_env(pid: u32) -> Option<Vec<String>> {
    #[cfg(target_os = "macos")]
    unsafe {
        let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid as i32];
        let mut size: usize = 0;
        if libc::sysctl(mib.as_mut_ptr(), 3, std::ptr::null_mut(), &mut size, std::ptr::null_mut(), 0) != 0 || size < 4 {
            return None;
        }
        let mut buf = vec![0u8; size];
        if libc::sysctl(mib.as_mut_ptr(), 3, buf.as_mut_ptr() as *mut _, &mut size, std::ptr::null_mut(), 0) != 0 {
            return None;
        }
        buf.truncate(size);
        // argc (i32), the exec path, NUL padding, argc argument strings, then the environment strings
        let argc = i32::from_ne_bytes(buf.get(..4)?.try_into().ok()?).max(0) as usize;
        let mut it = buf[4..].split(|b| *b == 0);
        it.next()?;
        let mut it = it.skip_while(|p| p.is_empty());
        for _ in 0..argc {
            it.next()?;
        }
        Some(it.take_while(|p| !p.is_empty()).filter(|p| p.contains(&b'=')).map(|p| String::from_utf8_lossy(p).into_owned()).collect())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let raw = std::fs::read(format!("/proc/{pid}/environ")).ok()?;
        Some(raw.split(|b| *b == 0).filter(|p| p.contains(&b'=')).map(|p| String::from_utf8_lossy(p).into_owned()).collect())
    }
}

/// One variable of a process's environment: Some(None) = readable and not set.
pub fn proc_env_var(pid: u32, key: &str) -> Option<Option<String>> {
    let prefix = format!("{key}=");
    proc_env(pid).map(|e| e.iter().find_map(|s| s.strip_prefix(&prefix).map(String::from)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn reads_the_environment_of_a_running_child() {
        // a platform binary (/bin/sleep) hides its environment from other processes: the child is this test binary itself
        let mut c = Command::new(std::env::current_exe().unwrap()).args(["--exact", "procenv::tests::sleeper"]).env("MA_TEST_SLEEP", "1").env("MA_TEST_ACCT", "/x/.claude-other").env_remove("MA_TEST_UNSET").spawn().unwrap();
        let pid = c.id();
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert_eq!(proc_env_var(pid, "MA_TEST_ACCT"), Some(Some("/x/.claude-other".to_string())));
        assert_eq!(proc_env_var(pid, "MA_TEST_UNSET"), Some(None));
        let _ = c.kill();
        let _ = c.wait();
    }

    /// Only the child of the test above runs this for real.
    #[test]
    fn sleeper() {
        if std::env::var_os("MA_TEST_SLEEP").is_some() {
            std::thread::sleep(std::time::Duration::from_secs(10));
        }
    }

    #[test]
    fn a_gone_process_is_unreadable() {
        let mut c = Command::new("true").spawn().unwrap();
        let pid = c.id();
        c.wait().unwrap();
        assert_eq!(proc_env_var(pid, "PATH"), None);
    }
}
