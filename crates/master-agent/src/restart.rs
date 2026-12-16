//! In-app restart (prefix R, or ctl {"op":"layout","action":"restart"}): the window ends every pane, writes what the next start needs to a
//! manifest, and runs the same binary again in the same process (exec: pid and terminal stay). The new start resumes the master's claude
//! session (--resume), runs the home screen's saved command again, and resumes the workers the old window took along. See docs/restart.
use anyhow::Result;
use ma_core::Manager;
use ma_master::{EventsLayer, WorkerLayer};
use ma_proto::tool::{CallCtx, Role, ToolLayer};
use serde_json::{json, Value};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// Set by the old process for the exec: the manifest to take. Removed by the new one before any pane starts (children copy the environment).
pub const ENV_MANIFEST: &str = "MASTER_AGENT_RESTART";
/// The home screen's saved command line (plus --resume), for the master pane's prompt script to run first. Set only around spawn_master.
pub const ENV_RESUME_LINE: &str = "MASTER_AGENT_RESUME_LINE";
/// A manifest older than this is not ours any more (a crash between the write and the exec).
const TTL_S: u64 = 120;

/// What the tool layer of this process is made of: the router the control socket answers with, and the two layers a restart reads / writes.
pub struct Tools {
    pub router: Arc<dyn ToolLayer>,
    pub workers: WorkerLayer,
    pub events: EventsLayer,
}

pub static TOOLS: OnceLock<Tools> = OnceLock::new();

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Manifest {
    pub at: u64,
    /// the master claude's session id; None: no claude was running in the master pane
    pub sid: Option<String>,
    /// the command line the home screen chose (home mode only)
    pub line: Option<String>,
    /// the workers to resume: (name, cwd)
    pub workers: Vec<(String, String)>,
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

pub fn manifest_path(pid: u32) -> PathBuf {
    ma_core::server::socket_dir().join(format!("restart-{pid}.json"))
}

/// Written 0600 (the folder is 0700), whole or not at all.
pub fn write_manifest(path: &Path, m: &Manifest) -> Result<()> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
        std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700))?;
    }
    let v = json!({"v": 1, "at": m.at, "master": {"sid": m.sid, "line": m.line}, "workers": m.workers.iter().map(|(n, c)| json!({"name": n, "cwd": c})).collect::<Vec<_>>()});
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new().create(true).truncate(true).write(true).mode(0o600).open(&tmp)?;
        f.write_all(v.to_string().as_bytes())?;
    }
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// The manifest at `path`, once: the file is deleted whatever it holds. None when it is missing, unreadable or older than TTL_S at `now`.
pub fn take_manifest(path: &Path, now: u64) -> Option<Manifest> {
    let text = std::fs::read_to_string(path);
    let _ = std::fs::remove_file(path);
    let v: Value = serde_json::from_str(&text.ok()?).ok()?;
    let at = v["at"].as_u64()?;
    if v["v"] != 1 || now.saturating_sub(at) > TTL_S {
        return None;
    }
    let s = |x: &Value| x.as_str().filter(|s| !s.is_empty()).map(String::from);
    Some(Manifest {
        at,
        sid: s(&v["master"]["sid"]),
        line: s(&v["master"]["line"]),
        workers: v["workers"].as_array()?.iter().filter_map(|w| Some((w["name"].as_str()?.to_string(), w["cwd"].as_str()?.to_string()))).collect(),
    })
}

/// This process was started by a restart: its manifest (taken, and the variable removed so no pane inherits it).
pub fn take_from_env() -> Option<Manifest> {
    let p = std::env::var_os(ENV_MANIFEST)?;
    std::env::remove_var(ENV_MANIFEST);
    take_manifest(Path::new(&p), now())
}

/// A claude command line with its own session flags replaced by `--resume <sid>`. Only for a `claude` (by file name); anything else, and no sid, is
/// returned as given. `--resume` / `-r` take the next word when it is not a flag; `--continue` / `-c` / `--session-id X` are dropped.
pub fn with_resume(argv: &[String], sid: Option<&str>) -> Vec<String> {
    let is_claude = argv.first().map_or(false, |a| Path::new(a).file_name().map_or(false, |n| n == "claude"));
    let (Some(sid), true) = (sid, is_claude) else { return argv.to_vec() };
    let mut out = vec![argv[0].clone()];
    let mut i = 1;
    while i < argv.len() {
        let a = argv[i].as_str();
        i += 1;
        match a {
            "--resume" | "-r" => {
                if argv.get(i).map_or(false, |n| !n.starts_with('-')) {
                    i += 1;
                }
            }
            "--session-id" => i += 1,
            "--continue" | "-c" => {}
            _ if a.starts_with("--resume=") || a.starts_with("--session-id=") => {}
            _ => out.push(a.to_string()),
        }
    }
    out.extend(["--resume".to_string(), sid.to_string()]);
    out
}

/// What the new binary has to do: answer `--version` in 3 s. MASTER_AGENT_TEST_EXE replaces the binary (tests).
pub fn preflight() -> Result<(), String> {
    let exe = match std::env::var_os("MASTER_AGENT_TEST_EXE") {
        Some(e) => PathBuf::from(e),
        None => std::env::current_exe().map_err(|e| format!("cannot find the executable: {e}"))?,
    };
    let mut c = std::process::Command::new(&exe).arg("--version").stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).spawn().map_err(|e| format!("{}: {e}", exe.display()))?;
    let end = Instant::now() + Duration::from_secs(3);
    loop {
        match c.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(()),
            Ok(Some(st)) => return Err(format!("{} --version failed ({st})", exe.display())),
            Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(20)),
            Ok(None) => {
                let _ = c.kill();
                let _ = c.wait();
                return Err(format!("{} --version did not answer in 3 s", exe.display()));
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Run this binary again with the same arguments, in this process. Returns only when that failed.
pub fn exec_again(manifest: Option<&Path>) -> anyhow::Error {
    let exe = match std::env::current_exe() {
        Ok(e) => e,
        Err(e) => return anyhow::anyhow!("restart failed: cannot find the executable: {e}"),
    };
    let mut c = std::process::Command::new(&exe);
    c.args(std::env::args_os().skip(1));
    if let Some(m) = manifest {
        c.env(ENV_MANIFEST, m);
    }
    let e = std::os::unix::process::CommandExt::exec(&mut c);
    anyhow::anyhow!("restart failed: cannot run {}: {e}{}", exe.display(), manifest.map_or(String::new(), |m| format!(" (restart manifest: {})", m.display())))
}

/// At wind-down, before the panes end: what the next start needs. `shim`: the home-screen mode's shim dir (its home-choice file holds the
/// command that is running); None: `-- <cmd>` mode, where a live master pane is the claude.
pub fn snapshot(m: &Manager, workers: Vec<(String, String)>, shim: Option<&Path>) -> Manifest {
    let st = m.pane(m.master.load(std::sync::atomic::Ordering::SeqCst)).map(|p| p.state()).unwrap_or(Value::Null);
    let line = shim.and_then(|s| std::fs::read_to_string(s.join("home-choice")).ok()).map(|l| l.trim().to_string()).filter(|l| !l.is_empty());
    let running = if shim.is_some() { line.is_some() } else { st["proc"] == "alive" };
    let sid = st["session_id"].as_str().filter(|s| !s.is_empty() && running).map(String::from);
    Manifest { at: now(), line: line.filter(|_| sid.is_some()), sid, workers }
}

/// The master pane's command for this start. Home mode (no `-- <cmd>`): the saved line goes to the pane's prompt script in ENV_RESUME_LINE
/// (call `spawn_done` after spawn_master); `-- <cmd>`: the command with --resume.
pub fn master_argv(claude: &[String], mf: Option<&Manifest>) -> Vec<String> {
    let Some(mf) = mf else { return claude.to_vec() };
    if claude.is_empty() {
        if let (Some(line), Some(sid)) = (&mf.line, &mf.sid) {
            std::env::set_var(ENV_RESUME_LINE, format!("{line} --resume {sid}"));
        }
        return vec![];
    }
    with_resume(claude, mf.sid.as_deref())
}

pub fn spawn_done() {
    std::env::remove_var(ENV_RESUME_LINE);
}

/// After the master pane started: wait for its claude to report the session it resumed, then resume the workers the way the master would
/// (worker_start resume), tell the master (RESTARTED event) and the user (banner).
pub fn after_boot(m: Arc<Manager>, mf: Manifest) {
    std::thread::spawn(move || {
        let text = resume_all(&m, &mf);
        if let Some(t) = TOOLS.get() {
            t.events.push("RESTARTED", &[text.clone()]);
        }
        m.notify(None, text, "info".into());
    });
}

fn resume_all(m: &Arc<Manager>, mf: &Manifest) -> String {
    let master = m.master.load(std::sync::atomic::Ordering::SeqCst);
    let Some(sid) = &mf.sid else { return "restarted: master started fresh (no session known)".into() };
    let end = Instant::now() + Duration::from_secs(90);
    loop {
        let seen = m.pane(master).ok().and_then(|p| p.state()["session_id"].as_str().filter(|s| !s.is_empty()).map(String::from));
        match seen {
            Some(s) if &s == sid => break,
            Some(_) => return "restarted: master has a new session, workers not resumed (master_status)".into(),
            None if Instant::now() > end => return "restarted: master session not confirmed in 90 s, workers not resumed (master_status)".into(),
            None => std::thread::sleep(Duration::from_millis(200)),
        }
    }
    let Some(t) = TOOLS.get() else { return "restarted: master resumed".into() };
    let ctx = CallCtx { role: Role::Master, pane: master };
    let (mut ok, mut failed) = (vec![], vec![]);
    for (name, cwd) in &mf.workers {
        let out = t.router.call(&ctx, "worker_start", &json!({"name": name, "cwd": cwd, "brief": "", "resume": true}));
        if out.is_error { failed.push(name.clone()) } else { ok.push(name.clone()) }
    }
    let mut s = "restarted: master resumed".to_string();
    if !ok.is_empty() {
        s.push_str(&format!(", workers resumed: {}", ok.join(", ")));
    }
    if !failed.is_empty() {
        s.push_str(&format!("; not resumed: {} (master_status)", failed.join(", ")));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(s: &str) -> Vec<String> {
        s.split_whitespace().map(String::from).collect()
    }

    #[test]
    fn with_resume_replaces_session_flags_and_only_for_claude() {
        let r = |a: &str, sid: Option<&str>| with_resume(&v(a), sid).join(" ");
        assert_eq!(r("/x/claude", Some("S")), "/x/claude --resume S");
        assert_eq!(r("claude --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude --resume old --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude -r old", Some("S")), "claude --resume S");
        assert_eq!(r("claude --resume=old", Some("S")), "claude --resume S");
        assert_eq!(r("claude --resume --model m", Some("S")), "claude --model m --resume S", "a picker --resume has no value to eat");
        assert_eq!(r("claude -c --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude --continue", Some("S")), "claude --resume S");
        assert_eq!(r("claude --session-id old --model m", Some("S")), "claude --model m --resume S");
        assert_eq!(r("claude --session-id=old", Some("S")), "claude --resume S");
        // not claude, or nothing to resume: as given
        assert_eq!(r("/bin/sh -c x", Some("S")), "/bin/sh -c x");
        assert_eq!(r("claude --resume old", None), "claude --resume old");
        assert!(with_resume(&[], Some("S")).is_empty());
    }

    #[test]
    fn restart_manifest_is_0600_taken_once_and_expires() {
        let dir = std::env::temp_dir().join(format!("ma-restart-unit-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let p = dir.join("restart-1.json");
        let m = Manifest { at: 1000, sid: Some("S".into()), line: Some("claude --model x".into()), workers: vec![("ana".into(), "/w/a".into())] };
        write_manifest(&p, &m).unwrap();
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o777, 0o600);
        assert_eq!(std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777, 0o700);
        assert_eq!(take_manifest(&p, 1005), Some(m.clone()));
        assert_eq!(take_manifest(&p, 1005), None, "taken once");
        assert!(!p.exists());
        write_manifest(&p, &m).unwrap();
        assert_eq!(take_manifest(&p, 1000 + TTL_S), Some(m.clone()), "120 s is still fresh");
        write_manifest(&p, &m).unwrap();
        assert_eq!(take_manifest(&p, 1000 + TTL_S + 1), None, "121 s old: not ours any more");
        assert!(!p.exists(), "and deleted");
        std::fs::write(&p, "not json").unwrap();
        assert_eq!(take_manifest(&p, 1000), None);
        assert!(!p.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
