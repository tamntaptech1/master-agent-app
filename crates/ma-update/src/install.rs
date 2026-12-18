//! Replacing the binary: stage next to the target, keep one backup, `rename` (a new inode: the running process and every open window keep the old file),
//! run the new one, and put the backup back when it does not run. Nothing is written into a file that is mapped.
use crate::version::Version;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// Fault injection and overrides between the steps (tests); the real thing uses `NoHooks`.
pub trait Hooks: Send + Sync {
    /// After the backup, right before the rename. Err: the install stops here, the target untouched.
    fn before_rename(&self, _stage: &Path, _target: &Path) -> Result<(), String> {
        Ok(())
    }
    /// The check of the new file in place: its `--version` output.
    fn verify_in_place(&self, exe: &Path) -> Result<String, String> {
        crate::verify::run_version(exe)
    }
}

pub struct NoHooks;
impl Hooks for NoHooks {}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    Replaced,
    /// the new file did not run in place; the old one is back (the reason)
    RolledBack(String),
    /// the user turned auto-update off while it downloaded: nothing replaced
    Cancelled,
}

fn copy_exec(from: &Path, to: &Path) -> Result<(), String> {
    let _ = fs::remove_file(to);
    fs::copy(from, to).map_err(|e| format!("copy {} -> {}: {e}", from.display(), to.display()))?;
    fs::set_permissions(to, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
    fs::File::open(to).and_then(|f| f.sync_all()).map_err(|e| e.to_string())
}

/// Best effort: a file fetched with curl has no quarantine flag, but a manual copy might.
fn strip_quarantine(p: &Path) {
    if cfg!(target_os = "macos") {
        let _ = std::process::Command::new("xattr").args(["-d", "com.apple.quarantine"]).arg(p).stdout(std::process::Stdio::null()).stderr(std::process::Stdio::null()).status();
    }
}

fn sweep_stale(dir: &Path) {
    if let Ok(rd) = fs::read_dir(dir) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().into_owned();
            if n.starts_with(".master-agent.new-") || n.starts_with(".master-agent.restore-") || n.starts_with(".master-agent.probe-") {
                let _ = fs::remove_file(e.path());
            }
        }
    }
}

/// Put `from` at `target` atomically (a temp file in the target's folder, then rename).
fn put_back(from: &Path, target: &Path) -> Result<(), String> {
    let tmp = target.with_file_name(format!(".master-agent.restore-{}", std::process::id()));
    copy_exec(from, &tmp)?;
    fs::rename(&tmp, target).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        format!("rename: {e}")
    })
}

/// Replace `target_exe` (symlinks followed: the file they point to is replaced) by `staged`, which must already have passed every check.
/// `wanted` is asked right before the rename. Err: nothing was replaced and the old binary is untouched.
pub fn install(target_exe: &Path, staged: &Path, backup_dir: &Path, version: &Version, hooks: &dyn Hooks, wanted: &dyn Fn() -> bool) -> Result<Outcome, String> {
    let target = fs::canonicalize(target_exe).map_err(|e| format!("{}: {e}", target_exe.display()))?;
    let dir = target.parent().ok_or("the binary has no folder")?.to_path_buf();
    sweep_stale(&dir);
    let stage = dir.join(format!(".master-agent.new-{}", std::process::id()));
    copy_exec(staged, &stage)?;
    strip_quarantine(&stage);
    let cleanup = |e: String| {
        let _ = fs::remove_file(&stage);
        e
    };
    fs::create_dir_all(backup_dir).map_err(|e| cleanup(e.to_string()))?;
    let tmp_backup = backup_dir.join("master-agent.tmp");
    copy_exec(&target, &tmp_backup).map_err(&cleanup)?;
    fs::rename(&tmp_backup, backup_dir.join("master-agent")).map_err(|e| cleanup(e.to_string()))?;
    hooks.before_rename(&stage, &target).map_err(&cleanup)?;
    if !wanted() {
        let _ = fs::remove_file(&stage);
        return Ok(Outcome::Cancelled);
    }
    fs::rename(&stage, &target).map_err(|e| cleanup(format!("rename: {e}")))?;
    let want = format!("master-agent {version}");
    let bad = match hooks.verify_in_place(&target) {
        Ok(out) if out.trim() == want => return Ok(Outcome::Replaced),
        Ok(out) => format!("the new binary says {:?}, not {want:?}", out.trim()),
        Err(e) => e,
    };
    put_back(&backup_dir.join("master-agent"), &target).map_err(|e| format!("{bad}; and the old binary could not be put back: {e}"))?;
    Ok(Outcome::RolledBack(bad))
}

/// `master-agent update --rollback`: the backup comes back and the binary it replaces becomes the backup (so it can be undone again).
pub fn rollback(target_exe: &Path, backup_dir: &Path) -> Result<(), String> {
    let target = fs::canonicalize(target_exe).map_err(|e| format!("{}: {e}", target_exe.display()))?;
    let backup = backup_dir.join("master-agent");
    if !backup.is_file() {
        return Err("there is no backup to go back to".into());
    }
    sweep_stale(target.parent().ok_or("the binary has no folder")?);
    let cur = backup_dir.join("master-agent.cur");
    copy_exec(&target, &cur)?;
    put_back(&backup, &target)?;
    fs::rename(&cur, &backup).map_err(|e| e.to_string())
}

pub fn backup_path(state_dir: &Path) -> PathBuf {
    state_dir.join("backup")
}
