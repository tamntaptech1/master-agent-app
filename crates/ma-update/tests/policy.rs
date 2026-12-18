//! Who may update, and what happens when this build cannot (or may not) replace itself.
mod common;
use common::*;
use ma_update::{Config, Phase, Updater};

fn requests(e: &Env) -> usize {
    e.server.requests().len()
}

#[test]
fn opt_out_means_no_request() {
    for (what, apply) in [
        ("MASTER_AGENT_NO_UPDATE", Box::new(|c: &mut Config| c.env_off = true) as Box<dyn Fn(&mut Config)>),
        ("--no-auto-update", Box::new(|c: &mut Config| c.flag_off = true)),
    ] {
        let e = Env::new();
        e.server.publish("0.2.0").send();
        let mut c = e.cfg();
        apply(&mut c);
        let u = Updater::new(c);
        assert_eq!(u.status().phase, Phase::Disabled, "{what}");
        for manual in [false, true] {
            let s = u.check(manual, true);
            assert_eq!(s.phase, Phase::Disabled, "{what} manual={manual}: {s:?}");
        }
        assert_eq!((requests(&e), e.says().as_str()), (0, "master-agent 0.1.0"), "{what}: not one request, manual checks included");
    }
    // the file: no automatic check, but a check the user types still works
    let e = Env::new();
    e.server.publish("0.2.0").send();
    ma_update::settings::set(&e.settings, "auto_update", "false").unwrap();
    let u = e.updater();
    assert_eq!((u.status().phase, u.status().auto), (Phase::Disabled, false));
    assert_eq!(u.check(false, true).phase, Phase::Disabled);
    assert_eq!(requests(&e), 0, "the timer asks nothing when the file says off");
    let s = u.check(true, true);
    assert_eq!((s.phase, s.version.as_deref()), (Phase::Installed, Some("0.2.0")), "{s:?}");
    assert!(requests(&e) > 0);
    // flipping it back on needs no restart
    u.set_auto(true).unwrap();
    assert!(u.status().auto);
}

#[test]
fn a_dev_build_makes_no_request_at_all() {
    // no release marker, no loopback test API: what `cargo build` / `cargo install` produce
    let e = Env::new();
    e.server.publish("0.2.0").send();
    let mut c = e.cfg();
    c.test_api = false;
    c.target = String::new();
    let u = Updater::new(c);
    assert_eq!(u.status().phase, Phase::Disabled);
    assert!(u.status().note.unwrap().contains("release workflow"));
    for manual in [false, true] {
        assert_eq!(u.check(manual, true).phase, Phase::Disabled);
    }
    assert_eq!(requests(&e), 0);
    // a release marker but a development version, or a cargo folder
    for (running, exe) in [("0.2.0-dev", e.exe.clone()), ("0.1.0+abc", e.exe.clone())] {
        let mut c = e.cfg();
        c.test_api = false;
        c.marker = Some("aarch64-apple-darwin".into());
        c.running = running.into();
        c.exe = exe;
        assert_eq!(Updater::new(c).check(true, true).phase, Phase::Disabled, "{running}");
    }
    let cargo_dir = e.root().join("proj/target/debug");
    std::fs::create_dir_all(&cargo_dir).unwrap();
    std::fs::copy(&e.exe, cargo_dir.join("master-agent")).unwrap();
    let mut c = e.cfg();
    c.test_api = false;
    c.marker = Some("aarch64-apple-darwin".into());
    c.exe = cargo_dir.join("master-agent");
    assert_eq!(Updater::new(c).check(true, true).phase, Phase::Disabled, "a target/debug binary");
    assert_eq!(requests(&e), 0);
}

#[test]
fn homebrew_is_notice_only() {
    let e = Env::new();
    let cellar = e.root().join("opt/homebrew/Cellar/master-agent/0.1.0/bin");
    std::fs::create_dir_all(&cellar).unwrap();
    let exe = cellar.join("master-agent");
    std::fs::copy(&e.exe, &exe).unwrap();
    let before = std::fs::read(&exe).unwrap();
    e.server.publish("0.2.0").send();
    let mut c = e.cfg();
    c.exe = exe.clone();
    let s = Updater::new(c).check(true, true);
    assert_eq!((s.phase, s.version.as_deref(), s.cmd.as_deref()), (Phase::Notice, Some("0.2.0"), Some("brew upgrade master-agent")), "{s:?}");
    assert_eq!((e.server.downloads(""), std::fs::read(&exe).unwrap()), (0, before), "a package manager owns the file: nothing downloaded, nothing replaced");
    assert!(e.staging_is_empty());
}

#[test]
fn not_writable_dir_gives_the_manual_command() {
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("SKIPPED: running as root, a read-only folder is still writable");
        return;
    }
    let e = Env::new();
    let before = e.exe_bytes();
    e.server.publish("0.2.0").send();
    let dir = e.exe.parent().unwrap().to_path_buf();
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o555)).unwrap();
    let s = e.updater().check(true, true);
    std::fs::set_permissions(&dir, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
    assert_eq!((s.phase, s.version.as_deref()), (Phase::Notice, Some("0.2.0")), "{s:?}");
    let cmd = s.cmd.unwrap();
    let staged = e.state.join("staging/master-agent-0.2.0");
    assert_eq!(cmd, format!("sudo install -m 755 {} {}", staged.display(), e.exe.display()));
    assert_eq!(says(&staged), "master-agent 0.2.0", "the staged file was verified and runs");
    assert_eq!(e.exe_bytes(), before, "the installed binary is untouched");
    assert!(e.exe_dir_is_clean());
}

#[test]
fn a_release_without_a_build_for_this_platform_is_a_notice() {
    let e = Env::new();
    e.server.publish("0.2.0").target("x86_64-unknown-linux-gnu").send();
    let s = e.updater().check(true, true);
    assert_eq!((s.phase, s.note.as_deref(), s.cmd.as_deref()), (Phase::Notice, Some("no build for this platform"), None), "{s:?}");
    assert_eq!(e.server.downloads(""), 0);
}

#[test]
fn check_only_looks_and_installs_nothing() {
    let e = Env::new();
    e.server.publish("0.2.0").send();
    let s = e.updater().check(true, false);
    assert_eq!((s.phase, s.version.as_deref(), s.note.as_deref()), (Phase::Notice, Some("0.2.0"), Some("available")), "{s:?}");
    assert_eq!((e.server.downloads(""), e.says().as_str()), (0, "master-agent 0.1.0"));
}

#[test]
fn an_install_waiting_for_a_restart_is_shown_even_when_updating_is_off_but_never_on_a_dev_build() {
    let e = Env::new();
    ma_update::state::State { installed: Some("0.3.0".into()), ..Default::default() }.save(&e.state).unwrap();
    ma_update::settings::set(&e.settings, "auto_update", "false").unwrap();
    let s = e.updater().status();
    assert_eq!((s.phase, s.version.as_deref(), s.auto), (Phase::Installed, Some("0.3.0"), false), "the file on disk is newer whatever the setting says");
    let mut c = e.cfg();
    c.env_off = true;
    assert_eq!(Updater::new(c).status().phase, Phase::Installed);
    let mut c = e.cfg();
    c.test_api = false;
    c.target = String::new();
    assert_eq!(Updater::new(c).status().phase, Phase::Disabled, "a build that is not a release says nothing");
}

#[test]
fn the_toggle_moves_the_status_between_disabled_and_idle_without_a_restart() {
    let e = Env::new();
    let u = e.updater();
    assert_eq!((u.status().phase, u.status().auto), (Phase::Idle, true));
    u.set_auto(false).unwrap();
    assert_eq!((u.status().phase, u.status().auto), (Phase::Disabled, false));
    u.set_auto(true).unwrap();
    assert_eq!((u.status().phase, u.status().auto), (Phase::Idle, true));
}
