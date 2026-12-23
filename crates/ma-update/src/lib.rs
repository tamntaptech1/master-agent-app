//! Auto-update of Master Agent from GitHub Releases. No dependency on the rest of the workspace.
//!
//! check -> newer? -> policy -> download -> verify -> stage -> replace -> verify again -> mark installed.
//! Running work is never touched: the new binary takes over when the user restarts the window.
pub mod http;
pub mod install;
pub mod policy;
pub mod release;
pub mod settings;
pub mod state;
pub mod verify;
pub mod version;

pub use install::{Hooks, NoHooks};
pub use policy::Decision;

use http::{Http, HttpError};
use settings::Optout;
use state::{Lock, State};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;
use version::Version;

/// The repository releases are read from (GitHub: owner/name).
pub const REPO: &str = "trmquang93/master-agent-app";
pub const API: &str = "https://api.github.com";
const MAX_DOWNLOAD: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    Idle,
    Checking,
    Downloading,
    /// a new binary is on disk and waits for a restart
    Installed,
    /// a newer version exists and this build cannot install it by itself (see `cmd`/`note`)
    Notice,
    Failed,
    /// no update activity in this process (opt-out, dev build); `note` says why
    Disabled,
}

impl Phase {
    pub fn as_str(self) -> &'static str {
        match self {
            Phase::Idle => "idle",
            Phase::Checking => "checking",
            Phase::Downloading => "downloading",
            Phase::Installed => "installed",
            Phase::Notice => "notice",
            Phase::Failed => "failed",
            Phase::Disabled => "disabled",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Status {
    pub phase: Phase,
    /// the version that is installed (waiting for a restart) or on offer, "0.2.0"
    pub version: Option<String>,
    /// the command that installs it by hand (managed / not writable), when there is one
    pub cmd: Option<String>,
    /// a short reason or remark: why disabled, why only a notice
    pub note: Option<String>,
    /// the last error (the overlay shows it, nothing else does)
    pub error: Option<String>,
    /// automatic checks are on (the file's `auto_update`)
    pub auto: bool,
    pub running: String,
    pub last_check: u64,
    /// the user dismissed this version's chip
    pub dismissed: bool,
}

pub struct Config {
    pub repo: String,
    pub api_base: String,
    /// `MA_RELEASE_TARGET`, or `test` with the loopback API
    pub target: String,
    pub marker: Option<String>,
    pub running: String,
    /// the path of the running binary, captured at startup
    pub exe: PathBuf,
    pub home: Option<PathBuf>,
    pub state_dir: PathBuf,
    pub settings_path: PathBuf,
    pub env_off: bool,
    pub flag_off: bool,
    pub test_api: bool,
    /// the minisign key a release must be signed with
    pub public_key: String,
    pub first_delay: Duration,
    pub interval: Duration,
    pub jitter: Duration,
    pub hooks: Arc<dyn Hooks>,
    /// called (from the updater's thread) whenever the status changed
    pub on_change: Option<Arc<dyn Fn(&Status) + Send + Sync>>,
}

impl Config {
    /// From the environment. `marker` is `option_env!("MA_RELEASE_TARGET")` of the binary; `settings_path` is the `ui.toml`.
    pub fn detect(running: &str, marker: Option<&str>, flag_off: bool, settings_path: PathBuf, env: &dyn Fn(&str) -> Option<String>) -> Config {
        let loopback = env("MASTER_AGENT_UPDATE_API").and_then(|s| release::loopback_base(&s));
        let test_api = loopback.is_some();
        let exe = std::env::current_exe().map(|e| policy::canonical_exe(&e)).unwrap_or_default();
        Config {
            repo: REPO.into(),
            api_base: loopback.unwrap_or_else(|| API.into()),
            target: if test_api { "test".into() } else { marker.unwrap_or("").into() },
            marker: marker.map(String::from),
            running: running.into(),
            exe,
            home: env("HOME").map(PathBuf::from),
            state_dir: state::dir_default(env),
            settings_path,
            env_off: settings::env_says_no(env("MASTER_AGENT_NO_UPDATE").as_deref()),
            flag_off,
            test_api,
            // tests sign with a key of their own; a release build knows the maintainer's only
            public_key: env("MASTER_AGENT_UPDATE_PUBKEY").filter(|_| test_api && cfg!(debug_assertions)).unwrap_or_else(|| verify::RELEASE_PUBLIC_KEY.into()),
            first_delay: if test_api { env("MASTER_AGENT_UPDATE_FIRST_DELAY_MS").and_then(|s| s.parse().ok()).map_or(Duration::from_secs(20), Duration::from_millis) } else { Duration::from_secs(20) },
            interval: Duration::from_secs(6 * 3600),
            jitter: Duration::from_secs(600),
            hooks: Arc::new(NoHooks),
            on_change: None,
        }
    }
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

struct Wake {
    manual: bool,
    stop: bool,
}

pub struct Updater {
    cfg: Config,
    status: Mutex<Status>,
    run: Mutex<()>,
    wake: Mutex<Wake>,
    cv: Condvar,
    spawned: AtomicBool,
}

/// A running updater (or one used synchronously, as the `update` subcommand does).
#[derive(Clone)]
pub struct Handle(Arc<Updater>);

impl std::ops::Deref for Handle {
    type Target = Updater;
    fn deref(&self) -> &Updater {
        &self.0
    }
}

impl Updater {
    /// An updater that does nothing until asked (`check`): its first status needs no network.
    pub fn new(cfg: Config) -> Handle {
        let u = Updater {
            status: Mutex::new(Status { phase: Phase::Idle, version: None, cmd: None, note: None, error: None, auto: true, running: cfg.running.clone(), last_check: 0, dismissed: false }),
            cfg,
            run: Mutex::new(()),
            wake: Mutex::new(Wake { manual: false, stop: false }),
            cv: Condvar::new(),
            spawned: AtomicBool::new(false),
        };
        let h = Handle(Arc::new(u));
        h.0.refresh();
        h
    }

    /// Start the background thread `ma-update`: first check after `first_delay`, then every `interval` ± `jitter`.
    pub fn spawn(cfg: Config) -> Handle {
        let h = Updater::new(cfg);
        if !h.0.spawned.swap(true, Ordering::SeqCst) {
            let me = h.clone();
            let _ = std::thread::Builder::new().name("ma-update".into()).spawn(move || me.0.run_loop());
        }
        h
    }

    pub fn status(&self) -> Status {
        self.status.lock().unwrap().clone()
    }

    /// Ask the thread for a check now (a check the user asked for: ignores the min gap and `auto_update = false`).
    pub fn check_now(&self) {
        let mut w = self.wake.lock().unwrap();
        w.manual = true;
        self.cv.notify_all();
    }

    pub fn stop(&self) {
        let mut w = self.wake.lock().unwrap();
        w.stop = true;
        self.cv.notify_all();
    }

    /// `auto_update` on/off, written key-preserving to the settings file.
    pub fn set_auto(&self, on: bool) -> std::io::Result<()> {
        settings::set(&self.cfg.settings_path, "auto_update", if on { "true" } else { "false" })?;
        self.refresh();
        Ok(())
    }

    /// Hide the chip for the version on offer; it is back for the next one.
    pub fn dismiss(&self) {
        let v = self.status().version;
        if let Some(v) = v {
            let mut st = State::load(&self.cfg.state_dir);
            st.dismissed = Some(v);
            let _ = st.save(&self.cfg.state_dir);
            self.set(|s| s.dismissed = true);
        }
    }

    /// True once, the first time ever (the "Auto-update is on" line); remembered in the state file.
    pub fn first_run(&self) -> bool {
        if !matches!(self.decision(false), Decision::Go | Decision::NotWritable | Decision::Managed { .. }) {
            return false;
        }
        let mut st = State::load(&self.cfg.state_dir);
        if st.announced_first_run {
            return false;
        }
        st.announced_first_run = true;
        st.save(&self.cfg.state_dir).is_ok()
    }

    /// `update --rollback`.
    /// The version that was rolled back from is not installed any more and is not tried again until a newer one is out.
    pub fn rollback(&self) -> Result<(), String> {
        install::rollback(&self.cfg.exe, &install::backup_path(&self.cfg.state_dir))?;
        let mut st = State::load(&self.cfg.state_dir);
        if let Some(v) = st.installed.take() {
            st.bad = Some(v);
        }
        let _ = st.save(&self.cfg.state_dir);
        self.set(|s| {
            if s.phase == Phase::Installed {
                s.phase = Phase::Idle;
                s.version = None;
            }
        });
        Ok(())
    }

    pub fn decision(&self, manual: bool) -> Decision {
        let c = &self.cfg;
        policy::decide(&policy::Input {
            optout: Optout { env: c.env_off, flag: c.flag_off, file_off: !settings::auto_update(&c.settings_path) },
            manual,
            marker: c.marker.as_deref(),
            running: &c.running,
            exe: &c.exe,
            home: c.home.as_deref(),
            test_api: c.test_api,
        })
    }

    fn set(&self, f: impl FnOnce(&mut Status)) {
        let (changed, now) = {
            let mut s = self.status.lock().unwrap();
            let before = s.clone();
            f(&mut s);
            (before != *s, s.clone())
        };
        if changed {
            if let Some(cb) = &self.cfg.on_change {
                cb(&now);
            }
        }
    }

    /// The status that needs no network: the opt-out state, and an install that waits for a restart (shown even when updating is off: the file on
    /// disk is newer whatever the setting says; a build that is not a release shows nothing).
    fn refresh(&self) {
        let auto = settings::auto_update(&self.cfg.settings_path);
        let decision = self.decision(false);
        let st = State::load(&self.cfg.state_dir);
        let running = Version::parse(&self.cfg.running);
        let pending = st.installed.as_deref().and_then(Version::parse).filter(|v| Some(*v) > running);
        let c = &self.cfg;
        let dev = matches!(policy::decide(&policy::Input { optout: Optout::default(), manual: false, marker: c.marker.as_deref(), running: &c.running, exe: &c.exe, home: c.home.as_deref(), test_api: c.test_api }), Decision::DevBuild(_));
        self.set(|s| {
            s.auto = auto;
            s.last_check = st.last_check;
            s.error = st.last_error.clone();
            let pending = pending.filter(|_| !dev);
            match (&decision, pending) {
                (_, Some(v)) => {
                    s.phase = Phase::Installed;
                    s.version = Some(v.to_string());
                    s.note = None;
                    s.dismissed = st.dismissed.as_deref() == Some(&v.to_string());
                }
                (Decision::Disabled(why) | Decision::DevBuild(why), None) => {
                    s.phase = Phase::Disabled;
                    s.note = Some(why.clone());
                    s.version = None;
                    s.cmd = None;
                }
                (_, None) => {
                    if s.phase == Phase::Disabled {
                        s.phase = Phase::Idle;
                        s.note = None;
                    }
                }
            }
        });
    }

    fn run_loop(&self) {
        let mut wait = self.cfg.first_delay;
        loop {
            let manual = {
                let mut w = self.wake.lock().unwrap();
                let end = std::time::Instant::now() + wait;
                while !w.stop && !w.manual {
                    let left = end.saturating_duration_since(std::time::Instant::now());
                    if left.is_zero() {
                        break;
                    }
                    w = self.cv.wait_timeout(w, left).unwrap().0;
                }
                if w.stop {
                    return;
                }
                std::mem::take(&mut w.manual)
            };
            self.check(manual, true);
            let j = self.cfg.jitter.as_secs();
            let off = if j == 0 { 0 } else { (now() ^ u64::from(std::process::id()).wrapping_mul(2654435761)) % (2 * j) };
            wait = (self.cfg.interval + Duration::from_secs(off)).saturating_sub(Duration::from_secs(j));
        }
    }

    fn fail(&self, st: &mut State, now: u64, why: String, wait: Option<u64>) {
        st.etag = None; // a failure must be retried in full, never answered by a 304
        st.failed(now, &why, wait);
        let _ = st.save(&self.cfg.state_dir);
        self.set(|s| {
            if s.phase != Phase::Installed {
                s.phase = Phase::Failed;
            }
            s.error = Some(why);
            s.last_check = now;
        });
    }

    /// One cycle, in this thread. `manual`: a check the user asked for. `install`: false only looks (`update --check`).
    /// Returns the status afterwards; every error is in it (nothing is printed here).
    pub fn check(&self, manual: bool, install: bool) -> Status {
        let Ok(_run) = self.run.try_lock() else { return self.status() };
        self.refresh();
        if !matches!(self.decision(manual), Decision::Go | Decision::NotWritable | Decision::Managed { .. }) {
            return self.status();
        }
        let c = &self.cfg;
        let t = now();
        let Some(running) = Version::parse(&c.running) else { return self.status() };
        if !manual && !State::load(&c.state_dir).due(t) {
            return self.status();
        }
        let Some(_lock) = Lock::try_acquire(&c.state_dir) else { return self.status() };
        let mut st = State::load(&c.state_dir);
        if !manual && !st.due(t) {
            return self.status();
        }
        sweep_staging(&c.state_dir.join("staging"));
        let installed = st.installed.as_deref().and_then(Version::parse);
        let top = installed.map_or(running, |i| i.max(running));
        self.set(|s| {
            if !matches!(s.phase, Phase::Installed) {
                s.phase = Phase::Checking;
            }
        });
        let _ = std::fs::create_dir_all(c.state_dir.join("staging"));
        let work = c.state_dir.join("staging").join(format!("work-{}-{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos())));
        let _ = std::fs::create_dir_all(&work);
        let out = self.cycle(&mut st, t, manual, install, top, &work);
        let _ = std::fs::remove_dir_all(&work);
        if let Err((why, wait)) = out {
            self.fail(&mut st, t, why, wait);
        }
        self.status()
    }

    fn cycle(&self, st: &mut State, t: u64, manual: bool, install: bool, top: Version, work: &Path) -> Result<(), (String, Option<u64>)> {
        let c = &self.cfg;
        let http = Http::new(format!("master-agent/{}", c.running), c.test_api);
        let url = format!("{}/repos/{}/releases/latest", c.api_base, c.repo);
        // a 304 is only an answer when there is nothing newer to act on
        let up_to_date = st.latest_seen.as_deref().and_then(Version::parse).map_or(false, |v| v <= top);
        let reply = http.get_json(&url, if up_to_date { st.etag.as_deref() } else { None }, work).map_err(|e| match e {
            HttpError::Status { code, wait } => (format!("HTTP {code}"), wait),
            e => (e.to_string(), None),
        })?;
        let idle = |s: &mut Status| {
            if s.phase != Phase::Installed {
                s.phase = Phase::Idle;
                s.version = None;
                s.cmd = None;
                s.note = None;
            }
        };
        if reply.status == 304 {
            st.succeeded(t);
            let _ = st.save(&c.state_dir);
            self.set(|s| {
                idle(s);
                s.last_check = t;
                s.error = None;
            });
            return Ok(());
        }
        let rel = match release::parse_release(&reply.body) {
            Ok(r) => r,
            Err(_) => {
                // a draft, a prerelease, a tag that is not vX.Y.Z, or a body that is not a release: nothing to do, and not an error
                st.succeeded(t);
                let _ = st.save(&c.state_dir);
                self.set(|s| {
                    idle(s);
                    s.last_check = t;
                    s.error = None;
                });
                return Ok(());
            }
        };
        st.latest_seen = Some(rel.version.to_string());
        st.etag = reply.etag.clone();
        if rel.version <= top || st.bad.as_deref() == Some(&rel.version.to_string()) {
            st.succeeded(t);
            let _ = st.save(&c.state_dir);
            self.set(|s| {
                idle(s);
                s.last_check = t;
                s.error = None;
            });
            return Ok(());
        }
        let ver = rel.version.to_string();
        let dismissed = st.dismissed.as_deref() == Some(&ver);
        let notice = |this: &Self, cmd: Option<String>, note: &str| {
            this.set(|s| {
                s.phase = Phase::Notice;
                s.version = Some(ver.clone());
                s.cmd = cmd;
                s.note = Some(note.into());
                s.error = None;
                s.last_check = t;
                s.dismissed = dismissed;
            });
        };
        let Some((tar, sum)) = rel.assets_for(&c.target) else {
            st.succeeded(t);
            let _ = st.save(&c.state_dir);
            notice(self, None, "no build for this platform");
            return Ok(());
        };
        if let Decision::Managed { cmd } = self.decision(manual) {
            st.succeeded(t);
            let _ = st.save(&c.state_dir);
            notice(self, Some(cmd), "installed by a package manager");
            return Ok(());
        }
        if !install {
            st.succeeded(t);
            let _ = st.save(&c.state_dir);
            notice(self, None, "available");
            return Ok(());
        }
        self.set(|s| {
            s.phase = Phase::Downloading;
            s.version = Some(ver.clone());
        });
        let staged = self.fetch_and_verify(&http, &rel, tar, sum, work).map_err(|e| (e, None))?;
        if matches!(self.decision(manual), Decision::NotWritable) {
            let keep = c.state_dir.join("staging").join(format!("master-agent-{ver}"));
            std::fs::copy(&staged, &keep).map_err(|e| (e.to_string(), None))?;
            let _ = std::fs::set_permissions(&keep, std::os::unix::fs::PermissionsExt::from_mode(0o755));
            st.succeeded(t);
            let _ = st.save(&c.state_dir);
            notice(self, Some(policy::manual_command(&keep, &c.exe)), "the folder of the binary is not writable");
            return Ok(());
        }
        let (settings_path, env_off, flag_off) = (c.settings_path.clone(), c.env_off, c.flag_off);
        let wanted = move || manual || (settings::auto_update(&settings_path) && !env_off && !flag_off);
        match install::install(&c.exe, &staged, &install::backup_path(&c.state_dir), &rel.version, &*c.hooks, &wanted) {
            Ok(install::Outcome::Replaced) => {
                st.installed = Some(ver.clone());
                st.succeeded(t);
                let _ = st.save(&c.state_dir);
                self.set(|s| {
                    s.phase = Phase::Installed;
                    s.version = Some(ver.clone());
                    s.cmd = None;
                    s.note = None;
                    s.error = None;
                    s.last_check = t;
                    s.dismissed = dismissed;
                });
                Ok(())
            }
            Ok(install::Outcome::Cancelled) => {
                st.etag = None;
                st.succeeded(t);
                let _ = st.save(&c.state_dir);
                self.set(|s| {
                    idle(s);
                    s.last_check = t;
                });
                Ok(())
            }
            Ok(install::Outcome::RolledBack(why)) => {
                st.bad = Some(ver);
                Err((format!("the new binary did not run in place, the old one is back: {why}"), None))
            }
            Err(e) => Err((e, None)),
        }
    }

    fn fetch_and_verify(&self, http: &Http, rel: &release::Release, tar: &release::Asset, sum: &release::Asset, work: &Path) -> Result<PathBuf, String> {
        let c = &self.cfg;
        let (tar_path, sum_path) = (work.join(&tar.name), work.join(&sum.name));
        http.download(&sum.url, &sum_path, 4096).map_err(|e| format!("checksum file: {e}"))?;
        let sig = rel.signature_for(&c.target).ok_or("the release is not signed: it has no .minisig beside the archive")?;
        let sig_path = work.join(&sig.name);
        http.download(&sig.url, &sig_path, 4096).map_err(|e| format!("signature file: {e}"))?;
        if tar.size > MAX_DOWNLOAD {
            return Err(format!("{} announces {} bytes: too big", tar.name, tar.size));
        }
        http.download(&tar.url, &tar_path, if tar.size > 0 { tar.size } else { MAX_DOWNLOAD }).map_err(|e| format!("download: {e}"))?;
        let sha_text = std::fs::read_to_string(&sum_path).map_err(|e| format!("checksum file: {e}"))?;
        verify::check_checksums(&tar_path, &tar.name, &sha_text, tar.digest.as_deref(), tar.size)?;
        let sig_text = std::fs::read_to_string(&sig_path).map_err(|e| format!("signature file: {e}"))?;
        verify::verify_signature(&tar_path, &sig_text, &c.public_key)?;
        verify::check_archive(&tar_path, &rel.version, &c.target)?;
        let dir = work.join("x");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let bin = verify::extract(&tar_path, &rel.version, &c.target, &dir)?;
        verify::check_binary_kind(&bin, &c.target)?;
        std::fs::set_permissions(&bin, std::os::unix::fs::PermissionsExt::from_mode(0o755)).map_err(|e| e.to_string())?;
        verify::check_codesign(&bin, &c.target)?;
        let said = verify::run_version(&bin)?;
        if said != format!("master-agent {}", rel.version) {
            return Err(format!("the new binary says {said:?}, not master-agent {}", rel.version));
        }
        Ok(bin)
    }
}

/// Leftovers of an earlier run (a crash, a kill): anything in staging older than a day.
fn sweep_staging(dir: &Path) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let old = e.metadata().and_then(|m| m.modified()).ok().and_then(|m| m.elapsed().ok()).map_or(false, |a| a > Duration::from_secs(86400));
        if old {
            let p = e.path();
            let _ = if p.is_dir() { std::fs::remove_dir_all(&p) } else { std::fs::remove_file(&p) };
        }
    }
}
