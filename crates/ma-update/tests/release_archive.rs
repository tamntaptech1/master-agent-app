//! The archive a release publishes, through every check of the updater with the compiled-in key (opt-in: it needs the release builds).
//!
//!   scripts/sign-release.sh --build-only HEAD /tmp/ma-rehearsal
//!   MA_RELEASE_ARCHIVE=/tmp/ma-rehearsal MA_RELEASE_TARGET=aarch64-apple-darwin cargo test -p ma-update --test release_archive -- --ignored
mod common;
use common::*;
use ma_update::{verify, Phase};

#[test]
#[ignore = "needs MA_RELEASE_ARCHIVE (the folder scripts/sign-release.sh --build-only writes) and MA_RELEASE_TARGET"]
fn the_signed_archive_a_release_publishes_passes_every_check() {
    let (dir, target) = (std::env::var("MA_RELEASE_ARCHIVE").expect("MA_RELEASE_ARCHIVE"), std::env::var("MA_RELEASE_TARGET").expect("MA_RELEASE_TARGET"));
    let version = env!("CARGO_PKG_VERSION");
    let asset = format!("{dir}/master-agent-v{version}-{target}.tar.gz");
    let tar = std::fs::read(&asset).unwrap();
    let sha = std::fs::read_to_string(format!("{asset}.sha256")).unwrap();
    let minisig = std::fs::read_to_string(format!("{asset}.minisig")).unwrap();
    let e = Env::new();
    e.server.publish(version).target(&target).tar(tar).sha_hash(sha.split_whitespace().next().unwrap()).signature(minisig).send();
    let mut c = e.cfg();
    c.target = target.clone();
    c.public_key = verify::RELEASE_PUBLIC_KEY.into();
    c.running = "0.0.1".into(); // an older install: the signature, the Mach-O, its code signature and its --version are checked for real
    let s = ma_update::Updater::new(c).check(true, true);
    assert_eq!((s.phase, s.version.as_deref()), (Phase::Installed, Some(version)), "{s:?}");
    assert_eq!(e.says(), format!("master-agent {version}"), "the installed file is the real binary and runs");
}
