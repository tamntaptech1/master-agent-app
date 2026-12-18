//! The archive the release workflow builds, through every check of the updater (opt-in: it needs a release build, see docs/update/README.md).
//!
//!   MA_RELEASE_TARGET=aarch64-apple-darwin cargo build --release --target aarch64-apple-darwin -p master-agent
//!   (the workflow's Sign and Package steps, for tag v0.1.0, in a folder)
//!   MA_RELEASE_ARCHIVE=<that folder> MA_RELEASE_TARGET=aarch64-apple-darwin cargo test -p ma-update --test release_archive -- --ignored
mod common;
use common::*;
use ma_update::Phase;

#[test]
#[ignore = "needs MA_RELEASE_ARCHIVE (a folder with the workflow's tar.gz and .sha256 of tag v0.1.0) and MA_RELEASE_TARGET"]
fn the_archive_the_release_workflow_builds_passes_every_check() {
    let (dir, target) = (std::env::var("MA_RELEASE_ARCHIVE").expect("MA_RELEASE_ARCHIVE"), std::env::var("MA_RELEASE_TARGET").expect("MA_RELEASE_TARGET"));
    let tar = std::fs::read(format!("{dir}/master-agent-v0.1.0-{target}.tar.gz")).unwrap();
    let sha = std::fs::read_to_string(format!("{dir}/master-agent-v0.1.0-{target}.tar.gz.sha256")).unwrap();
    let e = Env::new();
    e.server.publish("0.1.0").target(&target).tar(tar).sha_hash(sha.split_whitespace().next().unwrap()).send();
    let mut c = e.cfg();
    c.target = target.clone();
    c.running = "0.0.1".into(); // an older install: the Mach-O, its signature and its --version are checked for real
    let s = ma_update::Updater::new(c).check(true, true);
    assert_eq!((s.phase, s.version.as_deref()), (Phase::Installed, Some("0.1.0")), "{s:?}");
    assert_eq!(e.says(), "master-agent 0.1.0", "the installed file is the real binary and runs");
}
