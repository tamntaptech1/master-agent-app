//! Which notifications are removed: the Swift rules on this Mac, and what the app tells them.
mod common;

/// ios/Shared/NoteRules.swift is what the app and its notification extension decide with: tests/notes/main.swift runs it.
#[test]
#[cfg(target_os = "macos")]
fn the_rules_that_remove_a_notification() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let bin = std::env::temp_dir().join(format!("ma-note-rules-{}", std::process::id()));
    let built = std::process::Command::new("xcrun")
        .args(["--sdk", "macosx", "swiftc"])
        .arg(root.join("ios/Shared/NoteRules.swift"))
        .arg(root.join("tests/notes/main.swift"))
        .arg("-o")
        .arg(&bin)
        .status()
        .expect("swiftc runs");
    assert!(built.success(), "the rules do not compile");
    let out = std::process::Command::new(&bin).output().unwrap();
    let _ = std::fs::remove_file(&bin);
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stdout));
}
