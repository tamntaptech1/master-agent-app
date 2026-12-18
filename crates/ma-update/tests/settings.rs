//! `ui.toml` is shared by the prefs writer of the window and the updater: either one keeps the other's keys.
mod common;
use common::*;
use ma_update::settings;

#[test]
fn key_preserving_prefs() {
    let e = Env::new();
    std::fs::create_dir_all(e.settings.parent().unwrap()).unwrap();
    std::fs::write(&e.settings, "# mine\narrange = \"rail\"\n").unwrap();
    let u = e.updater();
    u.set_auto(false).unwrap();
    let t = std::fs::read_to_string(&e.settings).unwrap();
    assert_eq!(t, "# mine\narrange = \"rail\"\nauto_update = false\n");
    // the window's own writer changes arrange and leaves auto_update alone
    settings::set(&e.settings, "arrange", "\"grid\"").unwrap();
    assert_eq!(settings::get(&e.settings, "auto_update").as_deref(), Some("false"));
    assert_eq!(settings::get(&e.settings, "arrange").as_deref(), Some("grid"));
    u.set_auto(true).unwrap();
    assert_eq!(std::fs::read_to_string(&e.settings).unwrap(), "# mine\narrange = \"grid\"\nauto_update = true\n");
    assert!(!std::fs::read_dir(e.settings.parent().unwrap()).unwrap().flatten().any(|f| f.file_name().to_string_lossy().contains("tmp")), "no temp file left");
}

#[test]
fn a_missing_or_garbage_file_means_on_and_is_never_an_error() {
    let e = Env::new();
    assert!(e.updater().status().auto, "no file");
    std::fs::create_dir_all(e.settings.parent().unwrap()).unwrap();
    for junk in ["", "\u{0}\u{1}\u{2}", "auto_update = maybe", "= = =", "auto_update"] {
        std::fs::write(&e.settings, junk).unwrap();
        assert!(e.updater().status().auto, "{junk:?}");
    }
    std::fs::write(&e.settings, [0xffu8, 0xfe, 0x00]).unwrap();
    assert!(e.updater().status().auto, "not even UTF-8");
    // writing over garbage works and keeps what can be kept
    std::fs::write(&e.settings, "garbage line\n").unwrap();
    e.updater().set_auto(false).unwrap();
    assert!(!e.updater().status().auto);
}
