//! The parts of the Swift host that hold a promise of PRIVACY.md, compiled and run on this Mac.
use std::process::Command;

#[test]
fn the_data_folder_stays_out_of_backups() {
    if !cfg!(target_os = "macos") {
        return;
    }
    let dir = std::env::temp_dir().join(format!("ma-mobile-host-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let main = dir.join("main.swift");
    std::fs::write(&main, r#"import Foundation
let dir = privateDataDir(URL(fileURLWithPath: CommandLine.arguments[1]))
let excluded = try URL(fileURLWithPath: dir.path).resourceValues(forKeys: [.isExcludedFromBackupKey]).isExcludedFromBackup
print(excluded == true ? "excluded" : "backed up")
"#).unwrap();
    let source = concat!(env!("CARGO_MANIFEST_DIR"), "/ios/App/DataDir.swift");
    let bin = dir.join("check");
    let built = Command::new("xcrun").args(["swiftc", source]).arg(&main).arg("-o").arg(&bin).status().expect("swiftc");
    assert!(built.success(), "DataDir.swift does not compile");
    let out = Command::new(&bin).arg(dir.join("data")).output().unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout).trim(), "excluded");
    // and the host uses it
    let view = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/ios/App/ContentView.swift")).unwrap();
    assert!(view.contains("privateDataDir(url).path"));
    let _ = std::fs::remove_dir_all(&dir);
}
