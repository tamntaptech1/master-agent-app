//! The opt-in master guard (default OFF): the master session does not edit the project.
//!
//! Switched on by `--guard-master` or `MASTER_AGENT_GUARD_MASTER=1` (`1`, `true`, `yes`, `on`). It adds to the master's `--settings`:
//!
//! * `permissions.deny`: `Edit`, `Write`, `NotebookEdit` (a deny rule holds in every permission mode, `bypassPermissions` too);
//! * a PreToolUse hook on `Bash` that denies a command that writes a file outside the temp dirs or changes a git repository
//!   (`git commit`, `git push`, `sed -i`, `> file`, `rm` ...; see [`crate::bash`]). Exit code 2 and the reason on stderr: claude shows
//!   the reason to the model and runs nothing.
//!
//! Workers are never guarded: only the settings of the master's own claude get the fragment.
use crate::bash::{self, Scratch};
use serde_json::{json, Value};
use std::io::Read;
use std::path::Path;

pub const ENV_VAR: &str = "MASTER_AGENT_GUARD_MASTER";
pub const DENY_TOOLS: [&str; 3] = ["Edit", "Write", "NotebookEdit"];

/// Is the guard on? `get` reads the environment (a closure, so a test needs no process-wide state).
pub fn enabled_with(flag: bool, get: &dyn Fn(&str) -> Option<String>) -> bool {
    flag || get(ENV_VAR).map_or(false, |v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes" | "on"))
}

/// The environment variable alone (the `--guard-master` flag is the caller's: `enabled_with(flag, ..)`).
pub fn enabled() -> bool {
    enabled_with(false, &|k| std::env::var(k).ok())
}

/// The hook command for an executable: `'<exe>' guard-bash` (the subcommand runs [`bash_hook`]).
pub fn hook_command_for(exe: &Path) -> String {
    format!("'{}' guard-bash", exe.display().to_string().replace('\'', r"'\''"))
}

/// The settings fragment of the guard.
pub fn guard_fragment(hook_command: &str) -> Value {
    json!({
        "permissions": {"deny": DENY_TOOLS},
        "hooks": {"PreToolUse": [{"matcher": "Bash", "hooks": [{"type": "command", "command": hook_command}]}]}
    })
}

/// Merge the fragment into `settings` (the user's settings plus the window's): rules and the hook are added once, the user's stay.
pub fn apply_master_guard(settings: &mut Value, hook_command: &str) {
    if !settings.is_object() {
        *settings = json!({});
    }
    let frag = guard_fragment(hook_command);
    if !settings["permissions"].is_object() {
        settings["permissions"] = json!({});
    }
    if !settings["permissions"]["deny"].is_array() {
        settings["permissions"]["deny"] = json!([]);
    }
    let deny = settings["permissions"]["deny"].as_array_mut().unwrap();
    for rule in frag["permissions"]["deny"].as_array().unwrap() {
        if !deny.contains(rule) {
            deny.push(rule.clone());
        }
    }
    if !settings["hooks"].is_object() {
        settings["hooks"] = json!({});
    }
    if !settings["hooks"]["PreToolUse"].is_array() {
        settings["hooks"]["PreToolUse"] = json!([]);
    }
    let pre = settings["hooks"]["PreToolUse"].as_array_mut().unwrap();
    for g in frag["hooks"]["PreToolUse"].as_array().unwrap() {
        if !pre.contains(g) {
            pre.push(g.clone());
        }
    }
}

/// The call site: `settings` as it leaves `merge_settings`; with the guard on (and this executable known) it carries the guard.
/// Off, or no executable: `settings` unchanged.
pub fn finish(settings: Value) -> Value {
    finish_with(settings, enabled(), std::env::current_exe().ok().as_deref())
}

pub fn finish_with(mut settings: Value, on: bool, exe: Option<&Path>) -> Value {
    if let (true, Some(exe)) = (on, exe) {
        apply_master_guard(&mut settings, &hook_command_for(exe));
    }
    settings
}

/// What the `guard-bash` hook does: `stdin` is the PreToolUse input (JSON). Returns (exit code, text for stderr): 0 allows,
/// 2 denies with the reason. Anything it cannot read is allowed (a guard that breaks the master's shell is worse than none).
pub fn bash_hook(stdin: &str) -> (i32, String) {
    let Ok(v) = serde_json::from_str::<Value>(stdin) else { return (0, String::new()) };
    if v["tool_name"].as_str().map_or(false, |t| t != "Bash") {
        return (0, String::new());
    }
    let Some(command) = v["tool_input"]["command"].as_str() else { return (0, String::new()) };
    let scratch = Scratch::new(v["cwd"].as_str(), &[]);
    match bash::writes(command, &scratch) {
        Some(why) => (
            2,
            format!(
                "master guard: this command {why}. The master does not edit files or change git: start or message a worker for it (worker_start / worker_send). \
                 Writing under /tmp is allowed."
            ),
        ),
        None => (0, String::new()),
    }
}

/// The body of the `guard-bash` subcommand: stdin in, reason on stderr, the exit code out.
pub fn hook_main() -> i32 {
    let mut raw = String::new();
    std::io::stdin().read_to_string(&mut raw).ok();
    let (code, why) = bash_hook(&raw);
    if !why.is_empty() {
        eprint!("{why}");
    }
    code
}
