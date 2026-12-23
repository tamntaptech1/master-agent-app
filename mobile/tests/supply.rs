//! What a release is built from: one reviewed RustCanvas commit, and a lock file CI checks for advisories.
use std::path::Path;
use std::process::Command;

fn run(dir: &Path, program: &str, args: &[&str]) -> (bool, String) {
    let out = Command::new(program).args(args).current_dir(dir).env("GIT_CONFIG_GLOBAL", "/dev/null").env_remove("RUSTCANVAS_ANY").output().unwrap();
    (out.status.success(), String::from_utf8_lossy(&[out.stdout, out.stderr].concat()).trim().to_string())
}

#[test]
fn setup_links_only_the_pinned_rustcanvas() {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    let tmp = std::env::temp_dir().join(format!("ma-mobile-supply-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    let (app, canvas) = (tmp.join("app"), tmp.join("canvas"));
    std::fs::create_dir_all(canvas.join("plugins/qr")).unwrap();
    std::fs::create_dir_all(&app).unwrap();
    for f in ["setup.sh", "check-rustcanvas.sh"] {
        std::fs::copy(here.join(f), app.join(f)).unwrap();
    }
    std::fs::write(canvas.join("plugins/qr/lib.rs"), "one").unwrap();
    let git = |args: &[&str]| assert!(run(&canvas, "git", args).0, "git {args:?}");
    git(&["init", "-q"]);
    git(&["add", "."]);
    git(&["-c", "user.name=t", "-c", "user.email=t@example.com", "commit", "-qm", "one"]);
    let setup = || run(&app, "./setup.sh", &[canvas.to_str().unwrap()]);

    std::fs::write(app.join("RUSTCANVAS_REV"), "0000000000000000000000000000000000000000\n").unwrap();
    let (ok, said) = setup();
    assert!(!ok && said.contains("the app is built with"), "{said}");
    assert!(!app.join("vendor/rustcanvas").exists());

    std::fs::write(app.join("RUSTCANVAS_REV"), run(&canvas, "git", &["rev-parse", "HEAD"]).1).unwrap();
    std::fs::write(canvas.join("plugins/qr/lib.rs"), "changed").unwrap();
    assert!(!setup().0, "a checkout with changes of its own");
    git(&["checkout", "-q", "."]);
    let (ok, said) = setup();
    assert!(ok, "{said}");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ci_checks_the_app_lock_file_for_advisories() {
    let ci = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.github/workflows/ci.yml")).unwrap();
    assert!(ci.contains("audit --file mobile/Cargo.lock"));
}
