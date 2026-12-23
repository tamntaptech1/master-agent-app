//! `master-agent update` and the rules that keep a build that is not a release from touching the network. A fake GitHub on loopback (the one of
//! ma-update's tests), the real binary, a private HOME / state / config.
#[path = "../../ma-update/tests/common/mod.rs"]
mod fake;

use fake::{Env, Fault};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

const BIN: &str = env!("CARGO_BIN_EXE_master-agent");

struct Run {
    out: String,
    err: String,
    code: i32,
}

/// `exe update ...` in a private world: state and config under the Env's folder, the loopback API unless `api` is None.
fn run(e: &Env, exe: &Path, api: bool, extra_env: &[(&str, &str)], args: &[&str]) -> Run {
    let mut c = Command::new(exe);
    c.args(args).env_clear().env("PATH", std::env::var("PATH").unwrap()).env("HOME", e.root()).env("XDG_STATE_HOME", e.root().join("state")).env("MASTER_AGENT_CONFIG", e.settings.with_file_name("commands.toml"));
    if api {
        c.env("MASTER_AGENT_UPDATE_API", &e.server.base).env("MASTER_AGENT_UPDATE_PUBKEY", fake::test_public_key());
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    let o: Output = c.output().unwrap();
    Run { out: String::from_utf8_lossy(&o.stdout).into_owned(), err: String::from_utf8_lossy(&o.stderr).into_owned(), code: o.status.code().unwrap_or(-1) }
}

/// A copy of the cargo-built binary in the Env's bin folder (the real one must never be replaced).
fn copy_of_binary(e: &Env) -> PathBuf {
    let exe = e.root().join("bin/master-agent-copy");
    std::fs::copy(BIN, &exe).unwrap();
    exe
}

#[test]
fn dev_build_and_opt_out_make_no_request() {
    let e = Env::new();
    e.server.publish("99.0.0").send();
    // a binary cargo built, run as it is: no release marker, so no request at all
    let r = run(&e, Path::new(BIN), false, &[], &["update"]);
    assert_eq!(r.code, 2, "{} {}", r.out, r.err);
    assert!(r.out.contains("never updates itself") && r.out.contains("cargo install"), "{}", r.out);
    // the loopback test API lifts that, the flag and the variable put it back (a manual check too)
    for (what, env, args) in [("--no-auto-update", vec![], vec!["--no-auto-update", "update"]), ("MASTER_AGENT_NO_UPDATE=1", vec![("MASTER_AGENT_NO_UPDATE", "1")], vec!["update"]), ("=yes", vec![("MASTER_AGENT_NO_UPDATE", "yes")], vec!["update", "--check"])] {
        let r = run(&e, Path::new(BIN), true, &env, &args);
        assert_eq!(r.code, 2, "{what}: {} {}", r.out, r.err);
        assert!(r.out.contains("off"), "{what}: {}", r.out);
    }
    assert!(e.server.requests().is_empty(), "not one request: {:?}", e.server.requests());
    // the window itself (not the subcommand) starts no updater thread that asks anything: a dev build made no request above either; and `=0` is not an opt-out
    let r = run(&e, &copy_of_binary(&e), true, &[("MASTER_AGENT_NO_UPDATE", "0")], &["update", "--check"]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(!e.server.requests().is_empty());
}

#[test]
fn update_subcommand_check_install_and_rollback() {
    let e = Env::new();
    let exe = copy_of_binary(&e);
    let original = std::fs::read(&exe).unwrap();
    // nothing newer
    e.server.publish(env!("CARGO_PKG_VERSION")).send();
    let r = run(&e, &exe, true, &[], &["update"]);
    assert_eq!((r.code, r.out.contains("up to date")), (0, true), "{} {}", r.out, r.err);
    // a newer one: --check only says so
    e.server.publish("99.0.0").says("99.0.0").send();
    let r = run(&e, &exe, true, &[], &["update", "--check"]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(r.out.contains("v99.0.0 is available"), "{}", r.out);
    assert_eq!((std::fs::read(&exe).unwrap(), e.server.downloads(".tar.gz")), (original.clone(), 0));
    // update installs it, step by step
    let r = run(&e, &exe, true, &[], &["update"]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(r.out.contains("checking for a newer release") && r.out.contains("downloading v99.0.0") && r.out.contains("updated: v99.0.0 is installed. Restart the window"), "{}", r.out);
    assert_eq!(fake::says(&exe), "master-agent 99.0.0");
    // (the rollback itself runs from the binary that was replaced, a stub here: ma-update's manual_rollback tests cover it) with nothing to go back to it says so
    let fresh = Env::new();
    let r = run(&fresh, &copy_of_binary(&fresh), true, &[], &["update", "--rollback"]);
    assert_eq!(r.code, 1, "{} {}", r.out, r.err);
    assert!(r.err.contains("no backup"), "{}", r.err);
}

#[test]
fn a_failed_update_exits_1_and_changes_nothing() {
    let e = Env::new();
    let exe = copy_of_binary(&e);
    let before = std::fs::read(&exe).unwrap();
    e.server.publish("99.0.0").says("99.0.0").send();
    e.server.api_fault(Some(Fault::Status(500)));
    let r = run(&e, &exe, true, &[], &["update"]);
    assert_eq!(r.code, 1, "{} {}", r.out, r.err);
    assert!(r.err.contains("update failed: HTTP 500"), "{}", r.err);
    e.server.api_fault(None);
    let wrong = "0".repeat(64);
    e.server.publish("99.0.0").says("99.0.0").sha_hash(&wrong).send();
    let r = run(&e, &exe, true, &[], &["update"]);
    assert_eq!(r.code, 1, "{} {}", r.out, r.err);
    assert!(r.err.contains("differs"), "{}", r.err);
    assert_eq!(std::fs::read(&exe).unwrap(), before);
}

#[test]
fn a_package_manager_install_prints_its_command_and_exits_2() {
    let e = Env::new();
    let cellar = e.root().join("opt/homebrew/Cellar/master-agent/0.1.0/bin");
    std::fs::create_dir_all(&cellar).unwrap();
    let exe = cellar.join("master-agent");
    std::fs::copy(BIN, &exe).unwrap();
    e.server.publish("99.0.0").says("99.0.0").send();
    let r = run(&e, &exe, true, &[], &["update"]);
    assert_eq!(r.code, 2, "{} {}", r.out, r.err);
    assert!(r.out.contains("brew upgrade master-agent"), "{}", r.out);
    assert_eq!(e.server.downloads(".tar.gz"), 0);
}

#[test]
fn auto_on_off_writes_one_line_and_keeps_the_rest() {
    let e = Env::new();
    std::fs::create_dir_all(e.settings.parent().unwrap()).unwrap();
    std::fs::write(&e.settings, "arrange = \"rail\"\n").unwrap();
    let r = run(&e, Path::new(BIN), false, &[], &["update", "auto", "off"]);
    assert_eq!((r.code, r.out.trim()), (0, "auto-update: off"), "{}", r.err);
    assert_eq!(std::fs::read_to_string(&e.settings).unwrap(), "arrange = \"rail\"\nauto_update = false\n");
    // the file stops the timer but not a check the user types
    let exe = copy_of_binary(&e);
    e.server.publish(env!("CARGO_PKG_VERSION")).send();
    let r = run(&e, &exe, true, &[], &["update", "--check"]);
    assert_eq!(r.code, 0, "{} {}", r.out, r.err);
    assert!(!e.server.requests().is_empty());
    let r = run(&e, Path::new(BIN), false, &[], &["update", "auto", "on"]);
    assert_eq!(r.code, 0);
    assert_eq!(std::fs::read_to_string(&e.settings).unwrap(), "arrange = \"rail\"\nauto_update = true\n");
    assert_eq!(run(&e, Path::new(BIN), false, &[], &["update", "auto", "maybe"]).code, 2);
}
