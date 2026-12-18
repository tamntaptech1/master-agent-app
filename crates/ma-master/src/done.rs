//! The workers that were stopped with a summary, kept for the board's Done column after their panes are gone: `<notes>/focus/<id>/done.json`
//! (`{"done": [{name, summary, ended_ms, how, status}]}`, newest first, at most [`KEEP`], one per name), next to the focus's items.json. Written by
//! `worker_stop` (and a `job`'s stop), read by the items watch, so a window that starts later, a restart and an attached UI all see the same.
use crate::worker_files::*;
use ma_proto::EndedWorker;
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

/// The board shows the 10 that ended last; older records are not kept.
pub const KEEP: usize = 10;
/// A summary is 1-3 sentences; more than this is cut.
pub const SUMMARY_MAX: usize = 2000;

fn fid_ok(fid: &str) -> bool {
    !fid.is_empty() && !fid.contains('/') && !fid.contains("..")
}

pub fn path(root: &Path, fid: &str) -> PathBuf {
    root.join("focus").join(fid).join("done.json")
}

/// The summary as it is stored and shown: no control characters (a line break stays, a tab is a space), no trailing blanks, at most [`SUMMARY_MAX`] chars.
pub fn clean_summary(s: &str) -> String {
    let s = s.replace("\r\n", "\n").replace('\r', "\n");
    let s: String = s.chars().map(|c| if c == '\t' { ' ' } else { c }).filter(|c| *c == '\n' || !c.is_control()).collect();
    let s = s.lines().map(str::trim_end).collect::<Vec<_>>().join("\n");
    s.trim().chars().take(SUMMARY_MAX).collect::<String>().trim_end().to_string()
}

fn parse(v: &Value) -> Option<EndedWorker> {
    let name = v["name"].as_str().filter(|n| !n.is_empty())?;
    Some(EndedWorker {
        name: name.to_string(),
        summary: v["summary"].as_str().unwrap_or("").to_string(),
        ended_ms: v["ended_ms"].as_u64().unwrap_or(0),
        how: v["how"].as_str().unwrap_or("").to_string(),
        status: v["status"].as_i64(),
    })
}

/// The records of a focus, newest first. A missing or unreadable file is no records (the board only reads; the next stop rewrites it).
pub fn read(root: &Path, fid: &str) -> Vec<EndedWorker> {
    if !fid_ok(fid) {
        return vec![];
    }
    let Ok(Some(v)) = load_json(&path(root, fid)) else { return vec![] };
    let mut v: Vec<EndedWorker> = v["done"].as_array().into_iter().flatten().filter_map(parse).collect();
    v.sort_by(|a, b| b.ended_ms.cmp(&a.ended_ms));
    v.truncate(KEEP);
    v
}

fn write(root: &Path, fid: &str, recs: &[EndedWorker]) -> R<()> {
    let items: Vec<Value> = recs
        .iter()
        .map(|r| json!({"name": r.name, "summary": r.summary, "ended_ms": r.ended_ms, "how": r.how, "status": r.status}))
        .collect();
    let p = path(root, fid);
    write_json(&p, &json!({"done": items}))?;
    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    Ok(())
}

fn lock(root: &Path, fid: &str) -> R<FileLock> {
    FileLock::acquire(&root.join("state").join(format!("done-{fid}.lock")))
}

/// Add a record at the front, replacing the earlier one of the same name; keep the newest [`KEEP`]. A file that cannot be read is replaced.
pub fn record(root: &Path, fid: &str, rec: EndedWorker) -> R<()> {
    if !fid_ok(fid) {
        return Err(BErr(format!("no focus to keep the ended worker {} in", rec.name)));
    }
    let _g = lock(root, fid)?;
    let mut recs = read(root, fid);
    recs.retain(|r| r.name != rec.name);
    recs.insert(0, rec);
    recs.truncate(KEEP);
    write(root, fid, &recs)
}

/// A worker that runs again is not an ended one: drop its record (no file, no change).
pub fn forget(root: &Path, fid: &str, name: &str) -> R<bool> {
    if !fid_ok(fid) || !path(root, fid).exists() {
        return Ok(false);
    }
    let _g = lock(root, fid)?;
    let mut recs = read(root, fid);
    let n = recs.len();
    recs.retain(|r| r.name != name);
    if recs.len() == n {
        return Ok(false);
    }
    write(root, fid, &recs)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_summary_loses_control_characters_and_blanks_and_is_cut() {
        assert_eq!(clean_summary("  one\u{1b}[31m  \r\ntwo\tx \u{7}\n\n"), "one[31m\ntwo x");
        assert_eq!(clean_summary(" \n\t ").len(), 0);
        assert_eq!(clean_summary(&"é".repeat(5000)).chars().count(), SUMMARY_MAX);
    }

    #[test]
    fn records_are_newest_first_one_per_name_and_ten_at_most() {
        let d = tempfile::tempdir().unwrap();
        let rec = |n: usize, at: u64| EndedWorker { name: format!("w{n}"), summary: format!("s{n}"), ended_ms: at, how: "stopped".into(), status: None };
        for n in 0..12 {
            record(d.path(), "f1", rec(n, 1000 + n as u64)).unwrap();
        }
        let names: Vec<String> = read(d.path(), "f1").into_iter().map(|r| r.name).collect();
        assert_eq!(names, (2..12).rev().map(|n| format!("w{n}")).collect::<Vec<_>>());
        record(d.path(), "f1", EndedWorker { summary: "again".into(), ..rec(5, 5000) }).unwrap();
        let v = read(d.path(), "f1");
        assert_eq!((v[0].name.as_str(), v[0].summary.as_str(), v.len()), ("w5", "again", 10));
        assert!(forget(d.path(), "f1", "w5").unwrap() && !forget(d.path(), "f1", "w5").unwrap());
        assert_eq!(read(d.path(), "f1").len(), 9);
        // other focuses and bad ids are apart
        assert!(read(d.path(), "f2").is_empty() && read(d.path(), "../f1").is_empty());
        assert!(record(d.path(), "../x", rec(1, 1)).is_err());
    }

    #[test]
    fn a_garbage_file_reads_as_nothing_and_the_next_record_replaces_it() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("focus/f1")).unwrap();
        std::fs::write(path(d.path(), "f1"), "{ half").unwrap();
        assert!(read(d.path(), "f1").is_empty());
        record(d.path(), "f1", EndedWorker { name: "a".into(), summary: "s".into(), ended_ms: 1, how: "stopped".into(), status: None }).unwrap();
        assert_eq!(read(d.path(), "f1").len(), 1);
    }
}
