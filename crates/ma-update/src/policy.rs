//! May this binary update itself, and how? Decided before any request or download. First match wins.
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Decision {
    /// the environment variable, the flag or (for automatic checks) the file said no: no request at all
    Disabled(String),
    /// a build that did not come from the release workflow: no request at all
    DevBuild(String),
    /// installed by a package manager: a notice with its command, no download
    Managed { cmd: String },
    /// the folder of the binary is not writable: the update is downloaded and verified, then offered as a command
    NotWritable,
    Go,
}

pub struct Input<'a> {
    pub optout: crate::settings::Optout,
    /// a check the user asked for (not the timer)
    pub manual: bool,
    /// `MA_RELEASE_TARGET`, set at compile time by the release workflow only
    pub marker: Option<&'a str>,
    pub running: &'a str,
    pub exe: &'a Path,
    pub home: Option<&'a Path>,
    /// MASTER_AGENT_UPDATE_API was a loopback address: the marker and path guards are lifted (the test binary is a copy in a temp dir)
    pub test_api: bool,
}

pub fn decide(i: &Input) -> Decision {
    let allowed = if i.manual { i.optout.manual_allowed() } else { i.optout.auto_allowed() };
    if !allowed {
        let why = if i.optout.env { "MASTER_AGENT_NO_UPDATE is set" } else if i.optout.flag { "--no-auto-update" } else { "auto_update = false in ui.toml" };
        return Decision::Disabled(why.into());
    }
    if !i.test_api {
        if i.marker.is_none() {
            return Decision::DevBuild("this binary was not built by the release workflow".into());
        }
        if i.running.contains('-') || i.running.contains('+') {
            return Decision::DevBuild(format!("version {} is a pre-release / build", i.running));
        }
        if dev_path(i.exe, i.home) {
            return Decision::DevBuild("the binary runs from a cargo build folder or ~/.cargo/bin".into());
        }
    }
    let p = i.exe.to_string_lossy();
    if p.contains("/Cellar/") || p.starts_with("/opt/homebrew/") || p.starts_with("/home/linuxbrew/") || p.starts_with("/usr/local/Cellar/") {
        return Decision::Managed { cmd: "brew upgrade master-agent".into() };
    }
    if !dir_writable(i.exe.parent().unwrap_or(Path::new("/"))) {
        return Decision::NotWritable;
    }
    Decision::Go
}

fn dev_path(exe: &Path, home: Option<&Path>) -> bool {
    let comps: Vec<_> = exe.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    if comps.windows(2).any(|w| w[0] == "target" && (w[1] == "debug" || w[1] == "release")) {
        return true;
    }
    home.map_or(false, |h| exe.starts_with(h.join(".cargo/bin")))
}

/// access(W_OK) on the folder, then a real temp file in it (a read-only mount can pass access()).
pub fn dir_writable(dir: &Path) -> bool {
    let Ok(c) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes().to_vec()) else { return false };
    if unsafe { libc::access(c.as_ptr(), libc::W_OK) } != 0 {
        return false;
    }
    let probe = dir.join(format!(".master-agent.probe-{}", std::process::id()));
    let ok = std::fs::write(&probe, b"x").is_ok();
    let _ = std::fs::remove_file(&probe);
    ok
}

/// The command that installs a staged binary by hand.
pub fn manual_command(staged: &Path, exe: &Path) -> String {
    format!("sudo install -m 755 {} {}", shell_word(staged), shell_word(exe))
}

fn shell_word(p: &Path) -> String {
    let s = p.to_string_lossy();
    if s.chars().all(|c| c.is_ascii_alphanumeric() || "/._-+@%:,=".contains(c)) { s.into_owned() } else { format!("'{}'", s.replace('\'', "'\\''")) }
}

pub fn canonical_exe(exe: &Path) -> PathBuf {
    std::fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Optout;

    fn input<'a>(exe: &'a Path, marker: Option<&'a str>, running: &'a str) -> Input<'a> {
        Input { optout: Optout::default(), manual: false, marker, running, exe, home: Some(Path::new("/Users/x")), test_api: false }
    }

    #[test]
    fn dev_builds_never_update() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("master-agent");
        std::fs::write(&exe, "x").unwrap();
        assert_eq!(decide(&input(&exe, Some("aarch64-apple-darwin"), "0.1.0")), Decision::Go);
        assert!(matches!(decide(&input(&exe, None, "0.1.0")), Decision::DevBuild(_)), "no marker: cargo build / install / a test binary");
        assert!(matches!(decide(&input(&exe, Some("t"), "0.2.0-dev")), Decision::DevBuild(_)));
        assert!(matches!(decide(&input(&exe, Some("t"), "0.2.0+abc")), Decision::DevBuild(_)));
        assert!(matches!(decide(&input(Path::new("/w/proj/target/debug/master-agent"), Some("t"), "0.1.0")), Decision::DevBuild(_)));
        assert!(matches!(decide(&input(Path::new("/w/proj/target/release/master-agent"), Some("t"), "0.1.0")), Decision::DevBuild(_)));
        assert!(matches!(decide(&input(Path::new("/Users/x/.cargo/bin/master-agent"), Some("t"), "0.1.0")), Decision::DevBuild(_)));
        let mut t = input(Path::new("/w/proj/target/debug/master-agent"), None, "0.1.0-dev");
        t.test_api = true;
        assert_ne!(decide(&t), Decision::DevBuild(String::new()), "the loopback test API lifts the guards");
    }

    #[test]
    fn opt_out_beats_everything_and_the_file_spares_manual_checks() {
        let d = tempfile::tempdir().unwrap();
        let exe = d.path().join("master-agent");
        std::fs::write(&exe, "x").unwrap();
        for (o, manual, off) in [
            (Optout { env: true, ..Default::default() }, false, true),
            (Optout { env: true, ..Default::default() }, true, true),
            (Optout { flag: true, ..Default::default() }, true, true),
            (Optout { file_off: true, ..Default::default() }, false, true),
            (Optout { file_off: true, ..Default::default() }, true, false),
        ] {
            let mut i = input(&exe, Some("t"), "0.1.0");
            i.optout = o;
            i.manual = manual;
            assert_eq!(matches!(decide(&i), Decision::Disabled(_)), off, "{o:?} manual={manual}");
        }
    }

    #[test]
    fn homebrew_is_managed_and_a_read_only_folder_is_not_writable() {
        for p in ["/opt/homebrew/Cellar/master-agent/0.1.0/bin/master-agent", "/opt/homebrew/bin/master-agent", "/usr/local/Cellar/master-agent/0.1.0/bin/master-agent"] {
            assert_eq!(decide(&input(Path::new(p), Some("t"), "0.1.0")), Decision::Managed { cmd: "brew upgrade master-agent".into() }, "{p}");
        }
        assert_eq!(decide(&input(Path::new("/usr/bin/master-agent"), Some("t"), "0.1.0")), Decision::NotWritable);
        assert_eq!(manual_command(Path::new("/s/staged"), Path::new("/usr/bin/master-agent")), "sudo install -m 755 /s/staged /usr/bin/master-agent");
        assert_eq!(manual_command(Path::new("/s/a b"), Path::new("/x/it's")), "sudo install -m 755 '/s/a b' '/x/it'\\''s'");
    }
}
