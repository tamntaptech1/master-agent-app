//! The session list cache (`state/sessions.json`) and the plain CLI's `claude agents` source.

use crate::lock::locked;
use crate::pyjson::{load_json, write_json};
use crate::pyutil::realpath;
use crate::{Notes, Result};
use serde_json::{json, Map, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub const AGENTS_TIMEOUT_S: u64 = 8;
pub const SESSIONS_FRESH_S: f64 = 10.0 * 60.0;
pub const CLI_FRESH_S: f64 = 60.0;

fn which(name: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|d| d.join(name))
        .find(|p| {
            use std::os::unix::fs::PermissionsExt;
            p.is_file()
                && p.metadata()
                    .map(|m| m.permissions().mode() & 0o111 != 0)
                    .unwrap_or(false)
        })
}

/// `datetime.fromtimestamp(t, utc).isoformat()`.
fn iso_micro(t: f64) -> String {
    let secs = t.floor();
    let mut us = ((t - secs) * 1e6).round_ties_even() as i64;
    let mut s = secs as i64;
    if us >= 1_000_000 {
        s += 1;
        us -= 1_000_000;
    }
    let base = crate::clock::iso(s);
    if us == 0 {
        base
    } else {
        base.replace("+00:00", &format!(".{us:06}+00:00"))
    }
}

impl Notes {
    pub fn sessions_cache_path(&self) -> PathBuf {
        self.path("state/sessions.json")
    }

    /// Merge List sessions rows into the cache (a short listing must not forget older rows).
    pub fn save_sessions(&self, rows: &[Value]) -> Result<()> {
        let path = self.sessions_cache_path();
        let mut lock = path.as_os_str().to_owned();
        lock.push(".lock");
        let _g = locked(Path::new(&lock), None)?;
        let cache = load_json(&path)?.unwrap_or_else(|| json!({}));
        let mut known: Map<String, Value> = Map::new();
        for s in cache
            .get("sessions")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(id) = s
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|i| !i.is_empty())
            {
                known.insert(id.to_string(), s.clone());
            }
        }
        for row in rows {
            if let Some(id) = row
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|i| !i.is_empty())
            {
                known.insert(id.to_string(), row.clone());
            }
        }
        write_json(
            &path,
            &json!({ "at": self.clock.now_iso(), "sessions": known.into_iter().map(|(_, v)| v).collect::<Vec<_>>() }),
        )
    }

    /// The cached rows, or None when there is no cache or it is older than `max_age` seconds.
    pub fn cached_sessions(&self, max_age: f64) -> Option<Vec<Value>> {
        let cache = load_json(&self.sessions_cache_path()).ok()??;
        if !crate::pyutil::truthy(&cache)
            || self
                .clock
                .age_seconds(cache.get("at").and_then(Value::as_str))
                > max_age
        {
            return None;
        }
        Some(
            cache
                .get("sessions")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default(),
        )
    }

    /// A session's transcript path: `<projects>/<cwd-slug>/<id>.jsonl` under CLAUDE_CONFIG_DIR, then ~/.claude,
    /// then any other ~/.claude*/ that holds the id.
    pub fn find_transcript(&self, session_id: &str) -> Option<PathBuf> {
        if session_id.is_empty() {
            return None;
        }
        let mut configs: Vec<PathBuf> = vec![];
        configs.extend(self.claude_config_dir.clone());
        configs.push(self.home.join(".claude"));
        if let Ok(rd) = std::fs::read_dir(&self.home) {
            let mut extra: Vec<PathBuf> = rd
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with(".claude"))
                .map(|e| e.path())
                .collect();
            extra.sort();
            configs.extend(extra);
        }
        let mut seen = vec![];
        for config in configs {
            let config = realpath(&config.to_string_lossy());
            if seen.contains(&config) {
                continue;
            }
            seen.push(config.clone());
            let Ok(rd) = std::fs::read_dir(config.join("projects")) else {
                continue;
            };
            let mut found: Vec<PathBuf> = rd
                .flatten()
                .filter(|e| !e.file_name().to_string_lossy().starts_with('.'))
                .map(|e| e.path().join(format!("{session_id}.jsonl")))
                .filter(|p| p.exists())
                .collect();
            found.sort();
            if let Some(first) = found.into_iter().next() {
                return Some(first);
            }
        }
        None
    }

    /// The plain CLI has no List sessions: `claude agents --json --all` lists its live sessions. Rows in the
    /// list_sessions shape, or None on any failure (no claude, timeout, bad JSON).
    pub fn claude_sessions(&self) -> Option<Vec<Value>> {
        let mut cmd = self.claude_cmd.clone();
        if cmd.len() == 1 && !cmd[0].contains('/') {
            if let Some(p) = which(&cmd[0]) {
                cmd[0] = p.to_string_lossy().into_owned();
            }
        }
        let mut child = Command::new(cmd.first()?)
            .args(&cmd[1..])
            .args(["agents", "--json", "--all"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let mut stdout = child.stdout.take()?;
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            let _ = stdout.read_to_string(&mut s);
            s
        });
        let give_up = Instant::now() + Duration::from_secs(AGENTS_TIMEOUT_S);
        let status = loop {
            match child.try_wait().ok()? {
                Some(s) => break s,
                None if Instant::now() > give_up => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return None;
                }
                None => std::thread::sleep(Duration::from_millis(20)),
            }
        };
        let text = reader.join().ok()?;
        if !status.success() {
            return None;
        }
        let data: Value = serde_json::from_str(&text).ok()?;
        let mut rows = vec![];
        for a in data.as_array()? {
            let Some(sid) = a
                .get("sessionId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
            else {
                continue;
            };
            let name = a.get("name").and_then(Value::as_str).unwrap_or("");
            let mut row = json!({
                "sessionId": sid, "name": name, "title": name,
                "cwd": a.get("cwd").and_then(Value::as_str).unwrap_or(""),
                "isArchived": false, "isRunning": a.get("status").and_then(Value::as_str) == Some("busy"),
            });
            let mut stamp = a
                .get("startedAt")
                .and_then(Value::as_f64)
                .map(|t| t / 1000.0);
            // the transcript grows with every turn, startedAt never changes: READ fires once per turn
            if let Some(m) = self
                .find_transcript(sid)
                .and_then(|p| p.metadata().ok())
                .and_then(|m| m.modified().ok())
            {
                if let Ok(d) = m.duration_since(std::time::UNIX_EPOCH) {
                    stamp = Some(d.as_secs_f64());
                }
            }
            if let Some(t) = stamp {
                row["lastActivityAt"] = json!(iso_micro(t));
            }
            let mut twin = row.clone();
            twin["sessionId"] = json!(format!("cli_{sid}"));
            rows.push(row);
            rows.push(twin);
        }
        Some(rows)
    }

    /// `claude_sessions()` into the sessions cache; the rows, or None when `claude agents` gave none.
    pub fn refresh_cli_sessions(&self) -> Result<Option<Vec<Value>>> {
        let rows = self.claude_sessions();
        if let Some(r) = &rows {
            self.save_sessions(r)?;
        }
        Ok(rows)
    }

    /// The plain CLI's rows: the cache when under a minute old, else `claude agents` again; when that fails,
    /// an older cache (or None).
    pub(crate) fn cli_sessions_cache(&self) -> Result<Option<Vec<Value>>> {
        let mut rows = self.cached_sessions(CLI_FRESH_S);
        if rows.is_none() {
            rows = self.refresh_cli_sessions()?;
        }
        Ok(rows.or_else(|| self.cached_sessions(SESSIONS_FRESH_S)))
    }
}
