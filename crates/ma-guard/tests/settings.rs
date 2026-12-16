use ma_guard::master_guard::{apply_master_guard, enabled_with, finish_with, guard_fragment, hook_command_for, DENY_TOOLS, ENV_VAR};
use serde_json::json;
use std::path::Path;

#[test]
fn off_by_default_on_by_flag_or_env() {
    let none = |_: &str| None;
    assert!(!enabled_with(false, &none));
    assert!(enabled_with(true, &none));
    for (v, on) in [("1", true), ("true", true), ("YES", true), (" on ", true), ("0", false), ("", false), ("false", false), ("off", false), ("2", false)] {
        let get = move |k: &str| (k == ENV_VAR).then(|| v.to_string());
        assert_eq!(enabled_with(false, &get), on, "{v:?}");
    }
    assert!(!enabled_with(false, &|k: &str| (k == "SOMETHING_ELSE").then(|| "1".to_string())));
}

#[test]
fn the_fragment_denies_the_edit_tools_and_guards_bash() {
    let f = guard_fragment("'/x/master-agent' guard-bash");
    assert_eq!(f["permissions"]["deny"], json!(["Edit", "Write", "NotebookEdit"]));
    assert_eq!(DENY_TOOLS, ["Edit", "Write", "NotebookEdit"]);
    let g = &f["hooks"]["PreToolUse"][0];
    assert_eq!(g["matcher"], "Bash");
    assert_eq!(g["hooks"][0], json!({"type": "command", "command": "'/x/master-agent' guard-bash"}));
    assert_eq!(hook_command_for(Path::new("/a b/it's/master-agent")), r"'/a b/it'\''s/master-agent' guard-bash");
}

#[test]
fn applying_keeps_the_users_settings_and_the_windows_and_is_idempotent() {
    let mut s = json!({
        "model": "opus",
        "permissions": {"allow": ["mcp__master__*", "Bash(ls:*)"], "deny": ["Read(.env)", "Edit"]},
        "hooks": {"PreToolUse": [{"hooks": [{"type": "command", "command": "'/x/master-agent' hook PreToolUse"}]}], "Stop": [{"hooks": []}]}
    });
    let before = s.clone();
    apply_master_guard(&mut s, "'/x/master-agent' guard-bash");
    assert_eq!(s["model"], "opus");
    assert_eq!(s["permissions"]["allow"], before["permissions"]["allow"]);
    assert_eq!(s["permissions"]["deny"], json!(["Read(.env)", "Edit", "Write", "NotebookEdit"]), "theirs first, each rule once");
    let pre = s["hooks"]["PreToolUse"].as_array().unwrap();
    assert_eq!(pre.len(), 2);
    assert_eq!(pre[0], before["hooks"]["PreToolUse"][0]);
    assert_eq!(pre[1]["matcher"], "Bash");
    assert_eq!(s["hooks"]["Stop"], before["hooks"]["Stop"]);
    let once = s.clone();
    apply_master_guard(&mut s, "'/x/master-agent' guard-bash");
    assert_eq!(s, once);
    // into nothing at all
    let mut empty = json!(null);
    apply_master_guard(&mut empty, "c");
    assert_eq!(empty, guard_fragment("c"));
}

#[test]
fn finish_changes_nothing_while_the_guard_is_off() {
    let base = json!({"permissions": {"allow": ["mcp__master__*"]}});
    assert_eq!(finish_with(base.clone(), false, Some(Path::new("/x/master-agent"))), base);
    assert_eq!(finish_with(base.clone(), true, None), base, "no executable, no hook command: nothing half-applied");
    let on = finish_with(base.clone(), true, Some(Path::new("/x/master-agent")));
    assert_eq!(on["permissions"]["allow"], base["permissions"]["allow"]);
    assert_eq!(on["permissions"]["deny"], json!(["Edit", "Write", "NotebookEdit"]));
    assert_eq!(on["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "'/x/master-agent' guard-bash");
}
