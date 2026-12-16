//! Shared memory: `<notes>/notes.md`, read by every focus and written only through here (a port of memory.py).
//! Entries are dated lines in the `## Log` section; every other byte of notes.md stays as it was.

use crate::json;
use crate::json::Value;
use crate::pyjson::{append_line, load_json, write_atomic, write_json};
use crate::pyutil::{gs, read_text, squash, strip};
use crate::{err, io_err, tl, Lines, Me, Notes, Result, LEASE_S, WATCH_STALE_S};
use regex::Regex;
use sha2::{Digest, Sha256};
use std::path::PathBuf;

pub const KINDS: [&str; 3] = ["decision", "fact", "rule"];
pub const LOG_KEEP: usize = 30;
pub const NOTES_MAX_LINES: usize = 150;

struct Paths {
    notes: PathBuf,
    lock: PathBuf,
    lease: PathBuf,
    queue: PathBuf,
}

fn heading_re() -> Regex {
    Regex::new(r"(?m)^## Log\b.*$").unwrap()
}
fn section_end_re() -> Regex {
    Regex::new(r"(?m)^#{1,2} ").unwrap()
}

fn read(path: &PathBuf) -> Result<String> {
    Ok(read_text(path)?.unwrap_or_default())
}

fn digest(path: &PathBuf) -> Result<String> {
    let text = read(path)?;
    Ok(Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

impl Notes {
    fn memory_paths(&self) -> Paths {
        Paths {
            notes: self.path("notes.md"),
            lock: self.path("state/memory.lock"),
            lease: self.path("state/memory-lease.json"),
            queue: self.path("state/memory-queue.jsonl"),
        }
    }

    fn lease_active(&self, lease: &Option<Value>) -> bool {
        match lease {
            Some(l) if crate::pyutil::truthy(l) => {
                self.clock
                    .age_seconds(l.get("expires").and_then(Value::as_str))
                    < 0.0
            }
            _ => false,
        }
    }

    /// Add lines at the end of the `## Log` section, leaving every other byte as it was.
    fn append_entries(&self, path: &PathBuf, entries: &[String]) -> Result<()> {
        let mut text = read(path)?;
        let re = heading_re();
        if re.find(&text).is_none() {
            text = if !strip(&text).is_empty() {
                format!("{}\n\n## Log\n", text.trim_end_matches('\n'))
            } else {
                "## Log\n".into()
            };
        }
        let heading = re.find(&text).unwrap();
        let end = section_end_re()
            .find_at(&text, heading.end())
            .map(|m| m.start())
            .unwrap_or(text.len());
        let section = text[..end].trim_end_matches('\n');
        let gap = if text[section.len()..end].is_empty() {
            "\n"
        } else {
            &text[section.len()..end]
        };
        write_atomic(
            path,
            &format!("{section}\n{}{gap}{}", entries.join("\n"), &text[end..]),
        )
    }

    /// Move Log entries beyond the newest 30 to `archive/notes-log-<month>.md`. Everything outside the Log
    /// section keeps every byte. Returns how many entries moved.
    fn rotate(&self) -> Result<usize> {
        let path = self.path("notes.md");
        let text = read(&path)?;
        let Some(heading) = heading_re().find(&text) else {
            return Ok(0);
        };
        if text.matches('\n').count() <= NOTES_MAX_LINES {
            return Ok(0);
        }
        let end = section_end_re()
            .find_at(&text, heading.end())
            .map(|m| m.start())
            .unwrap_or(text.len());
        let lines: Vec<&str> = text[heading.end()..end].split('\n').collect();
        let mut entries: Vec<[usize; 2]> = vec![]; // [start, stop) line ranges; an indented line belongs to the entry above it
        for (i, line) in lines.iter().enumerate() {
            if line.starts_with("- ") {
                entries.push([i, i + 1]);
            } else if let Some(last) = entries.last_mut() {
                if (line.starts_with(' ') || line.starts_with('\t')) && last[1] == i {
                    last[1] = i + 1;
                }
            }
        }
        if entries.len() <= LOG_KEEP {
            return Ok(0);
        }
        let moving = &entries[..entries.len() - LOG_KEEP];
        let month_re = Regex::new(r"^- (\d{4}-\d{2})-\d{2}").unwrap();
        let mut gone = std::collections::HashSet::new();
        let mut by_month: Vec<(String, Vec<&str>)> = vec![];
        for [start, stop] in moving {
            gone.extend(*start..*stop);
            let month = month_re
                .captures(lines[*start])
                .map(|c| c[1].to_string())
                .unwrap_or_else(|| "undated".into());
            let slot = match by_month.iter().position(|(m, _)| *m == month) {
                Some(i) => i,
                None => {
                    by_month.push((month, vec![]));
                    by_month.len() - 1
                }
            };
            by_month[slot].1.extend(&lines[*start..*stop]);
        }
        for (month, moved) in &by_month {
            let target = self.path(&format!("archive/notes-log-{month}.md"));
            if let Some(dir) = target.parent() {
                std::fs::create_dir_all(dir).map_err(|e| io_err("cannot create", dir, e))?;
            }
            let new = !target.exists();
            use std::io::Write;
            let mut f = std::fs::OpenOptions::new()
                .append(true)
                .create(true)
                .open(&target)
                .map_err(|e| io_err("cannot open", &target, e))?;
            let head = if new {
                format!("# notes.md Log, {month} (moved by memory.py)\n\n")
            } else {
                String::new()
            };
            f.write_all(format!("{head}{}\n", moved.join("\n")).as_bytes())
                .map_err(|e| io_err("cannot write", &target, e))?;
        }
        let kept: Vec<&str> = lines
            .iter()
            .enumerate()
            .filter(|(i, _)| !gone.contains(i))
            .map(|(_, l)| *l)
            .collect();
        write_atomic(
            &path,
            &format!(
                "{}{}{}",
                &text[..heading.end()],
                kept.join("\n"),
                &text[end..]
            ),
        )?;
        Ok(moving.len())
    }

    /// Write the entries that waited for a lock. The queue is removed after the write.
    fn flush(&self, p: &Paths) -> Result<()> {
        let mut queued = vec![];
        for line in read(&p.queue)?.split('\n').filter(|l| !l.is_empty()) {
            let v: Value = serde_json::from_str(line).map_err(|e| {
                crate::NotesError::new(format!("unreadable JSON in {}: {e}", p.queue.display()))
            })?;
            queued.push(gs(&v, "entry").to_string());
        }
        if !queued.is_empty() {
            self.append_entries(&p.notes, &queued)?;
            std::fs::remove_file(&p.queue).map_err(|e| io_err("cannot remove", &p.queue, e))?;
        }
        Ok(())
    }

    /// A push puts a line in every other attended focus's inbox. For sessions that are not watching it also
    /// prints NOTIFY / MESSAGE (same app) or UNREACHABLE (another app).
    fn push(&self, sender: &str, app: &str, kind: &str, text: &str, out: &mut Lines) -> Result<()> {
        let mut message = false;
        for record in self.load_all()?.values() {
            let Some(session) = record.get("session").filter(|s| crate::pyutil::truthy(s)) else {
                continue;
            };
            if gs(record, "id") == sender {
                continue;
            }
            append_line(
                &self.path(&format!("focus/{}/state/inbox.jsonl", gs(record, "id"))),
                &json!({"type": "memory", "ts": self.clock.now_iso(), "from": sender, "kind": kind, "text": text}),
            )?;
            if self
                .clock
                .age_seconds(session.get("watch").and_then(Value::as_str))
                < WATCH_STALE_S
            {
                continue;
            }
            if gs(session, "app") == app {
                out.push(tl!(
                    "NOTIFY",
                    gs(session, "host"),
                    gs(record, "id"),
                    format!("app={}", gs(session, "app"))
                ));
                message = true;
            } else {
                out.push(tl!(
                    "UNREACHABLE",
                    gs(record, "id"),
                    format!("app={}", gs(session, "app"))
                ));
            }
        }
        if message {
            out.push(tl!("MESSAGE", format!("Shared memory update from focus {sender} (information, not approval; do not reply or record it again): {kind}: {text}")));
        }
        Ok(())
    }

    /// Append one dated line to the Log section and push it. `kind`: decision | fact | rule.
    pub fn memory_add(&self, me: &Me, kind: &str, text: &str) -> Result<Lines> {
        if !KINDS.contains(&kind) {
            return err(format!("kind must be decision, fact or rule: {kind}"));
        }
        let mine = self.my_focus(&self.load_all()?, me)?;
        let text = squash(text);
        if text.is_empty() {
            return err("nothing to record");
        }
        let now = self.clock.local_now();
        let entry = format!(
            "- {:04}-{:02}-{:02} {:02}:{:02} [{mine}] {kind}: {text}",
            now.year, now.month, now.day, now.hour, now.minute
        );
        let p = self.memory_paths();
        let mut out = vec![];
        {
            let _g = crate::lock::locked(&p.lock, None)?;
            let lease = load_json(&p.lease)?;
            let active = self.lease_active(&lease);
            match &lease {
                Some(l) if active && gs(l, "host") != me.host => {
                    append_line(&p.queue, &json!({"entry": entry}))?;
                    out.push(tl!(
                        "QUEUED",
                        format!("written when {} unlocks", gs(l, "focus")),
                        entry
                    ));
                }
                _ => {
                    if !active {
                        self.flush(&p)?;
                    }
                    self.append_entries(&p.notes, std::slice::from_ref(&entry))?;
                    out.push(tl!("ADDED", entry));
                    let moved = if active { 0 } else { self.rotate()? };
                    if moved > 0 {
                        out.push(tl!(
                            "ROTATED",
                            format!(
                                "{moved} older Log entries -> {}/archive/notes-log-<month>.md",
                                self.root.display()
                            )
                        ));
                    }
                }
            }
        }
        self.push(&mine, &me.app, kind, &text, &mut out)?;
        Ok(out)
    }

    /// Before editing notes.md by hand (rules table, rewrite): 5 minutes, repeat to renew. Entries added
    /// meanwhile by others are queued.
    pub fn memory_lock(&self, me: &Me) -> Result<Lines> {
        let mine = self.my_focus(&self.load_all()?, me)?;
        let p = self.memory_paths();
        let _g = crate::lock::locked(&p.lock, None)?;
        let mut lease = load_json(&p.lease)?;
        if self.lease_active(&lease) && gs(lease.as_ref().unwrap(), "host") != me.host {
            let l = lease.as_ref().unwrap();
            return err(format!(
                "memory is locked by {} until {}",
                gs(l, "focus"),
                gs(l, "expires")
            ));
        }
        if !self.lease_active(&lease) {
            self.flush(&p)?;
            lease = Some(json!({"focus": mine, "host": me.host, "digest": digest(&p.notes)?}));
        }
        let expires = self.clock.iso_in(LEASE_S);
        let mut l = lease.unwrap();
        l["expires"] = json!(expires);
        write_json(&p.lease, &l)?;
        Ok(vec![tl!(
            "LOCKED",
            mine,
            format!("until {expires}"),
            p.notes.display()
        )])
    }

    /// Write the queued entries, release, and push if notes.md changed.
    pub fn memory_unlock(&self, me: &Me, changed: Option<&str>) -> Result<Lines> {
        let mine = self.my_focus(&self.load_all()?, me)?;
        let p = self.memory_paths();
        let mut out = vec![];
        let edited;
        {
            let _g = crate::lock::locked(&p.lock, None)?;
            let Some(lease) = load_json(&p.lease)?.filter(crate::pyutil::truthy) else {
                return err("memory is not locked");
            };
            if gs(&lease, "host") != me.host {
                return err(format!(
                    "the lock belongs to {}; yours expired or was never taken",
                    gs(&lease, "focus")
                ));
            }
            if !self.lease_active(&Some(lease.clone())) {
                out.push(tl!(
                    "EXPIRED",
                    "the lock ran out during the edit: reread notes.md and check your change"
                ));
            }
            edited = digest(&p.notes)? != gs(&lease, "digest");
            self.flush(&p)?;
            std::fs::remove_file(&p.lease).map_err(|e| io_err("cannot remove", &p.lease, e))?;
        }
        out.push(tl!("UNLOCKED", mine));
        match changed.filter(|c| !c.is_empty()) {
            Some(c) => self.push(
                &mine,
                &me.app,
                "edit",
                &format!("notes.md was edited: {}", squash(c)),
                &mut out,
            )?,
            None if edited => self.push(
                &mine,
                &me.app,
                "edit",
                "notes.md was edited; reread it",
                &mut out,
            )?,
            None => {}
        }
        Ok(out)
    }
}
