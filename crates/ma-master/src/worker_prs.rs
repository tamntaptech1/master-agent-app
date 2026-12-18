//! The PRs a worker opens, told by its own tool hooks (PostToolUse). The PR lane (sweep.rs) tells a worker's PR events only when the PR is
//! matched to a worker by its recorded prs, branch or worktree; a worker that started in the main checkout and made its own worktree and
//! PR has none of the three. What the worker's command printed (pr_seen.rs) is recorded twice:
//!
//! * workers/<name>/meta.json `prs_opened`: the PRs and their URLs and draft/ready state, for the RESULT of the worker (events.rs). It needs no
//!   focus.
//! * the focus record of the worker (ma-notes `record_worker_pr`): the number in `prs`, and `branch` / `worktree` of where the command ran
//!   when they are empty, so the sweep finds the owner. A worker in no focus changes nothing there.
use crate::pr_seen::{self, Seen};
use crate::worker::Inner;
use crate::worker_files::*;
use crate::worker_redact::redact;
use ma_proto::tool::CallCtx;
use serde_json::{json, Value};
use std::path::Path;
use std::process::{Command, Stdio};

fn git(dir: &str, args: &[&str]) -> Option<String> {
    let o = Command::new("git").arg("-C").arg(dir).args(args).env("GIT_OPTIONAL_LOCKS", "0").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
    (o.status.success() && !s.is_empty()).then_some(s)
}

/// (branch, worktree) of the checkout `dir`: None for a detached head, the default branch, or a folder that is no checkout (a PR is never
/// from the default branch; a wrong value would stay, because only an empty field is filled).
fn place(dir: &str) -> Option<(String, String)> {
    if !Path::new(dir).is_dir() {
        return None;
    }
    let tree = git(dir, &["rev-parse", "--show-toplevel"])?;
    let branch = git(dir, &["rev-parse", "--abbrev-ref", "HEAD"])?;
    let default = git(dir, &["symbolic-ref", "--short", "-q", "refs/remotes/origin/HEAD"]).map(|b| b.trim_start_matches("origin/").to_string());
    if branch == "HEAD" || branch == "main" || branch == "master" || default.as_deref() == Some(branch.as_str()) {
        return None;
    }
    Some((branch, tree))
}

impl Inner {
    /// A worker's PostToolUse: record the PRs its command opened. Cheap when the call has nothing to do with a PR.
    pub(crate) fn pr_hook(&self, ctx: &CallCtx, payload: &Value) {
        let (input, output, cwd) = pr_seen::io_of(payload);
        let seen = pr_seen::seen(&input, &output, &cwd);
        if seen.is_empty() {
            return;
        }
        let Ok(pane) = self.m.pane(ctx.pane) else { return };
        let name = pane.name.clone();
        let Ok(d) = self.dir(&name) else { return };
        let Ok(Some(meta)) = load_json(&meta_path(&d)) else { return };
        // a pane that is no worker of this notes folder has no meta.json: nothing to record
        {
            let Ok(_lock) = FileLock::acquire(&self.root().join("state").join(format!("worker-{name}-prs.lock"))) else { return };
            let Ok(Some(meta)) = load_json(&meta_path(&d)) else { return };
            let mut list = meta["prs_opened"].as_array().cloned().unwrap_or_default();
            for s in &seen {
                let mut e = pr_seen::entry(s);
                e["url"] = json!(redact(e["url"].as_str().unwrap_or("")));
                pr_seen::merge_entry(&mut list, &e);
            }
            let _ = update_meta(&d, &[("prs_opened", json!(list))]);
        }
        let sid = meta["session_id"].as_str().filter(|s| !s.is_empty()).or_else(|| payload["session_id"].as_str()).unwrap_or("").to_string();
        if sid.is_empty() {
            return;
        }
        let (branch, tree) = self.place_of(&seen);
        let Ok(notes) = ma_notes::Notes::open(&self.root().display().to_string()) else { return };
        let numbers: Vec<i64> = seen.iter().map(|s| s.number).collect();
        let _ = notes.record_worker_pr(&[&format!("cli_{sid}"), &sid], &numbers, branch.as_deref(), tree.as_deref());
    }

    /// Where the worker works, from the first command that was about the branch checked out where it ran: --head names the branch, else
    /// the checkout's own (git rev-parse of the directory the command ran in).
    fn place_of(&self, seen: &[Seen]) -> (Option<String>, Option<String>) {
        for s in seen.iter().filter(|s| s.here) {
            let Some(dir) = s.dir.as_deref() else { continue };
            match (place(dir), &s.head) {
                (Some((_, tree)), Some(head)) => return (Some(head.clone()), Some(tree)),
                (Some((branch, tree)), None) => return (Some(branch), Some(tree)),
                _ => {}
            }
        }
        (None, None)
    }
}
