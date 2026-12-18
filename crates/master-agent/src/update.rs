//! The wiring of ma-update: the updater in the process that owns the tool layer (the standalone window or the daemon), its status on the
//! manager (and from there on the attached window), the UI's requests, and the `update` subcommand.
use ma_core::Manager;
use ma_update::{Config, Phase, Status, Updater};
use serde_json::{json, Value};
use std::sync::Arc;

pub const RUNNING: &str = env!("CARGO_PKG_VERSION");
/// Set by the release workflow only (`MA_RELEASE_TARGET=aarch64-apple-darwin cargo build --release`): a binary that did not come from it never updates itself.
pub const MARKER: Option<&str> = option_env!("MA_RELEASE_TARGET");

pub fn config(flag_off: bool) -> Config {
    Config::detect(RUNNING, MARKER, flag_off, crate::ui_prefs_file(), &|k| std::env::var(k).ok())
}

/// The `update` event's fields (see ma_proto::Request::Update).
pub fn to_json(s: &Status) -> Value {
    json!({"state": s.phase.as_str(), "version": s.version, "cmd": s.cmd, "note": s.note, "error": s.error, "auto": s.auto, "running": s.running, "last_check": s.last_check, "dismissed": s.dismissed})
}

/// Start the updater in this process and hook it to the manager. Never fails: whatever goes wrong is in the status.
pub fn start(m: &Arc<Manager>, flag_off: bool) {
    let mut cfg = config(flag_off);
    let mm = m.clone();
    cfg.on_change = Some(Arc::new(move |s: &Status| mm.set_update(to_json(s))));
    let h = Updater::spawn(cfg);
    let mut first = to_json(&h.status());
    // the line "Auto-update is on" is given once, the first time this machine runs a binary with the updater
    first["first_run"] = h.first_run().into();
    m.set_update(first);
    *m.update_hook.lock().unwrap() = Some(Box::new(move |action| match action {
        "check" => {
            h.check_now();
            Ok(())
        }
        "auto_on" => h.set_auto(true).map_err(|e| e.to_string()),
        "auto_off" => h.set_auto(false).map_err(|e| e.to_string()),
        "dismiss" => {
            h.dismiss();
            Ok(())
        }
        other => Err(format!("unknown update action {other:?}")),
    }));
}

const DEV_HELP: &str = "this build did not come from a release, so it never updates itself. Update it the way it was installed: cargo install --git https://github.com/trmquang93/master-agent-app --force master-agent";

/// `master-agent update [--check | --rollback | auto on|off]`. Exit 0: up to date, updated, or (--check) one is available; 1: failed;
/// 2: nothing was done because of the build or a setting (a dev build, an opt-out, a package manager, a folder that is not writable, no build for this platform).
pub fn run(flag_off: bool, check_only: bool, rollback: bool, args: &[String]) -> i32 {
    let mut cfg = config(flag_off);
    if let [a, how] = args {
        if a == "auto" && (how == "on" || how == "off") {
            return match ma_update::settings::set(&cfg.settings_path, "auto_update", if how == "on" { "true" } else { "false" }) {
                Ok(()) => {
                    println!("auto-update: {how}");
                    0
                }
                Err(e) => {
                    eprintln!("update: cannot write {}: {e}", cfg.settings_path.display());
                    1
                }
            };
        }
    }
    if !args.is_empty() {
        eprintln!("usage: master-agent update [--check | --rollback | auto on|off]");
        return 2;
    }
    cfg.on_change = Some(Arc::new(|s: &Status| match s.phase {
        Phase::Checking => println!("checking for a newer release..."),
        Phase::Downloading => println!("downloading {} and checking it...", s.version.as_deref().map_or(String::new(), |v| format!("v{v}"))),
        _ => {}
    }));
    let u = Updater::new(cfg);
    println!("master-agent {RUNNING} (running)");
    if rollback {
        return match u.rollback() {
            Ok(()) => {
                println!("rolled back: the previous binary is in place. Restart the window to use it ({}).", restart_hint(daemon_running()));
                0
            }
            Err(e) => {
                eprintln!("update: {e}");
                1
            }
        };
    }
    let s = u.check(true, !check_only);
    let v = s.version.clone().unwrap_or_default();
    match s.phase {
        Phase::Disabled => {
            let why = s.note.unwrap_or_default();
            if why.contains("release workflow") || why.contains("pre-release") || why.contains("cargo build folder") {
                println!("update: {DEV_HELP}");
            } else {
                println!("update: off ({why})");
            }
            2
        }
        Phase::Installed => {
            println!("updated: v{v} is installed. Restart the window to use it ({}); running work is not touched.", restart_hint(daemon_running()));
            0
        }
        Phase::Notice if s.note.as_deref() == Some("available") => {
            println!("v{v} is available. Run `master-agent update` to install it.");
            0
        }
        Phase::Notice => {
            match &s.cmd {
                Some(cmd) => println!("v{v} is out but this install cannot replace itself ({}). Run: {cmd}", s.note.unwrap_or_default()),
                None => println!("v{v} is out ({}).", s.note.unwrap_or_default()),
            }
            2
        }
        Phase::Failed => {
            eprintln!("update failed: {}", s.error.unwrap_or_default());
            1
        }
        _ => {
            println!("up to date");
            0
        }
    }
}

/// The key to name after an install. With a daemon running (attach mode) Ctrl-] R restarts the window only: the daemon needs `e` too.
fn restart_hint(daemon: bool) -> &'static str {
    if daemon {
        "Ctrl-] R, y: the window only; Ctrl-] R, e: the running daemon too"
    } else {
        "Ctrl-] R"
    }
}

/// A daemon of this user answers to daemon.json and its pid is alive.
fn daemon_running() -> bool {
    let f = ma_core::server::socket_dir().join("daemon.json");
    std::fs::read_to_string(f).ok().and_then(|s| serde_json::from_str::<Value>(&s).ok()).and_then(|v| v["pid"].as_i64()).map_or(false, |pid| unsafe { libc::kill(pid as i32, 0) } == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_restart_hint_names_the_daemon_only_when_one_runs() {
        assert_eq!(restart_hint(false), "Ctrl-] R", "standalone text unchanged");
        assert!(restart_hint(true).contains("the window only") && restart_hint(true).contains("Ctrl-] R, e"));
    }
}
