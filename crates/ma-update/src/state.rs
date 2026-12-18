//! What the updater remembers between runs (`update.json`, 0600) and the lock that keeps two windows from updating at once.
use serde_json::{json, Value};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// Between two network checks of any process on this machine.
pub const MIN_GAP_S: u64 = 3600;
/// After errors: 1 h, 6 h, 24 h (reset by a success).
pub const BACKOFF_S: [u64; 3] = [3600, 6 * 3600, 24 * 3600];

#[derive(Debug, Clone, Default, PartialEq)]
pub struct State {
    pub last_check: u64,
    pub etag: Option<String>,
    pub latest_seen: Option<String>,
    /// the version installed on disk and waiting for a restart
    pub installed: Option<String>,
    pub dismissed: Option<String>,
    /// a version that failed to run once installed: not tried again until a newer tag
    pub bad: Option<String>,
    pub announced_first_run: bool,
    pub last_error: Option<String>,
    pub errors: u32,
    /// no network before this time (rate limit, backoff)
    pub next_allowed: u64,
}

pub fn dir_default(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let base = get("XDG_STATE_HOME").filter(|s| !s.is_empty()).map(PathBuf::from).or_else(|| get("HOME").map(|h| PathBuf::from(h).join(".local/state"))).unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("master-agent")
}

impl State {
    pub fn load(dir: &Path) -> State {
        let v: Value = std::fs::read_to_string(dir.join("update.json")).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(Value::Null);
        let s = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        State {
            last_check: v["last_check"].as_u64().unwrap_or(0),
            etag: s("etag"),
            latest_seen: s("latest_seen"),
            installed: s("installed"),
            dismissed: s("dismissed"),
            bad: s("bad"),
            announced_first_run: v["announced_first_run"].as_bool().unwrap_or(false),
            last_error: s("last_error"),
            errors: v["errors"].as_u64().unwrap_or(0) as u32,
            next_allowed: v["next_allowed"].as_u64().unwrap_or(0),
        }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let v = json!({"last_check": self.last_check, "etag": self.etag, "latest_seen": self.latest_seen, "installed": self.installed, "dismissed": self.dismissed,
                       "bad": self.bad, "announced_first_run": self.announced_first_run, "last_error": self.last_error, "errors": self.errors, "next_allowed": self.next_allowed});
        let tmp = dir.join(format!("update.json.tmp{}", std::process::id()));
        {
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&tmp)?;
            f.write_all(v.to_string().as_bytes())?;
        }
        std::fs::rename(&tmp, dir.join("update.json"))
    }

    /// An error: remember it (for the overlay only), and stay away for longer each time.
    pub fn failed(&mut self, now: u64, why: &str, wait: Option<u64>) {
        self.last_error = Some(why.chars().take(200).collect());
        let step = BACKOFF_S[(self.errors as usize).min(BACKOFF_S.len() - 1)];
        self.errors = self.errors.saturating_add(1);
        self.last_check = now;
        self.next_allowed = now + wait.map_or(step, |w| w.max(step.min(3600)));
    }

    pub fn succeeded(&mut self, now: u64) {
        self.last_error = None;
        self.errors = 0;
        self.last_check = now;
        self.next_allowed = 0;
    }

    /// May an automatic check use the network now?
    pub fn due(&self, now: u64) -> bool {
        now >= self.next_allowed && now.saturating_sub(self.last_check) >= MIN_GAP_S
    }
}

/// The exclusive lock of `update.lock`: held for as long as the value lives; None when another process holds it.
pub struct Lock(#[allow(dead_code)] std::fs::File);

impl Lock {
    /// Waits up to half a second for the lock: a process that was forked while another thread of this one held it (a pane starting) keeps the lock
    /// open until its exec, which is a few milliseconds. A holder that is really downloading outlasts that and the cycle is skipped.
    pub fn try_acquire(dir: &Path) -> Option<Lock> {
        std::fs::create_dir_all(dir).ok()?;
        let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).mode(0o600).open(dir.join("update.lock")).ok()?;
        for _ in 0..25 {
            if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                return Some(Lock(f));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn state_round_trips_0600_and_garbage_is_empty() {
        let d = tempfile::tempdir().unwrap();
        let s = State { last_check: 5, etag: Some("W/\"x\"".into()), latest_seen: Some("0.2.0".into()), installed: Some("0.2.0".into()), dismissed: Some("0.1.9".into()), bad: Some("0.1.5".into()), announced_first_run: true, last_error: Some("x".into()), errors: 2, next_allowed: 9 };
        s.save(d.path()).unwrap();
        assert_eq!(State::load(d.path()), s);
        assert_eq!(std::os::unix::fs::PermissionsExt::mode(&std::fs::metadata(d.path().join("update.json")).unwrap().permissions()) & 0o777, 0o600);
        std::fs::write(d.path().join("update.json"), "not json").unwrap();
        assert_eq!(State::load(d.path()), State::default());
        assert_eq!(State::load(Path::new("/nonexistent")), State::default());
    }

    #[test]
    fn backoff_grows_1h_6h_24h_and_a_success_resets_it() {
        let mut s = State::default();
        let mut gaps = vec![];
        for i in 0..5 {
            s.failed(1000 * (i + 1), "offline", None);
            gaps.push(s.next_allowed - s.last_check);
        }
        assert_eq!(gaps, [3600, 6 * 3600, 24 * 3600, 24 * 3600, 24 * 3600]);
        assert!(!s.due(s.last_check + 3600) && s.due(s.next_allowed + 1));
        s.succeeded(10_000_000);
        assert_eq!((s.errors, s.next_allowed, s.last_error.clone()), (0, 0, None));
        assert!(!s.due(10_000_000 + 3599) && s.due(10_000_000 + 3600), "the minimum gap between two network checks");
        // a server that says wait longer is obeyed
        let mut s = State::default();
        s.failed(100, "rate limited", Some(5000));
        assert_eq!(s.next_allowed, 100 + 5000);
    }

    #[test]
    fn the_lock_has_one_holder() {
        let d = tempfile::tempdir().unwrap();
        let a = Lock::try_acquire(d.path()).unwrap();
        assert!(Lock::try_acquire(d.path()).is_none());
        drop(a);
        assert!(Lock::try_acquire(d.path()).is_some());
    }
}
