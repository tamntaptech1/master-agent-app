//! Claims: what a worker will edit, recorded before it starts (the skill's `focus.py claim|release`).
//! Overlaps warn (OVERLAP, USE_WORKTREE), they never block.

use crate::focus::arr;
use crate::json;
use crate::json::Value;
use crate::pyutil::{casefold, gs, is_abs, normpath, realpath, relpath, strip, truthy};
use crate::{err, tl, Lines, Me, Notes, Result};

/// A repo-relative folder or file; a wildcard cuts the path at the folder before it.
pub fn claim_path(raw: &str, repo: &str) -> Result<String> {
    let mut path = strip(raw).to_string();
    if path.is_empty() {
        return err("empty --path");
    }
    if is_abs(&path) {
        let relative = relpath(&realpath(&path), &realpath(repo));
        if relative != ".." && !relative.starts_with("../") {
            path = relative;
        }
    }
    let mut kept: Vec<&str> = vec![];
    let normal = normpath(&path);
    for part in normal.split('/') {
        if part.contains('*') || part.contains('?') {
            break;
        }
        if !part.is_empty() && part != "." {
            kept.push(part);
        }
    }
    let joined = kept.join("/");
    let out = if is_abs(&path) {
        format!("/{joined}")
    } else {
        joined
    };
    Ok(if out.is_empty() { ".".into() } else { out })
}

/// Two claimed paths overlap when one holds the other (the Mac's file system ignores case).
pub fn overlaps(one: &str, other: &str) -> bool {
    let (one, other) = (casefold(one), casefold(other));
    one == "."
        || other == "."
        || one == other
        || one.starts_with(&format!("{other}/"))
        || other.starts_with(&format!("{one}/"))
}

impl Notes {
    /// Before starting a writer: record what it will edit. `name` is the session name.
    pub fn claim(&self, me: &Me, name: &str, paths: &[String]) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let mut records = self.load_all()?;
        let mine_id = self.my_focus(&records, me)?;
        let repo = self.ensure_config()?["repo"]
            .as_str()
            .unwrap_or("")
            .to_string();
        let mut wanted: Vec<String> = vec![];
        for p in paths {
            let c = claim_path(p, &repo)?;
            if !wanted.contains(&c) {
                wanted.push(c);
            }
        }
        let own_index = records[&mine_id]["claims"]
            .as_array()
            .and_then(|cs| cs.iter().position(|c| gs(c, "name") == name));
        let mut found: Vec<(String, String, String, String)> = vec![];
        for r in records.values() {
            for (i, c) in r["claims"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or(&[])
                .iter()
                .enumerate()
            {
                if gs(r, "id") == mine_id && Some(i) == own_index {
                    continue;
                }
                let who = if truthy(&c["name"]) {
                    gs(c, "name")
                } else {
                    gs(c, "worker")
                };
                for theirs in c["paths"]
                    .as_array()
                    .map(Vec::as_slice)
                    .unwrap_or(&[])
                    .iter()
                    .filter_map(Value::as_str)
                {
                    for ours in &wanted {
                        if overlaps(theirs, ours) {
                            found.push((
                                gs(r, "id").to_string(),
                                who.to_string(),
                                theirs.to_string(),
                                ours.clone(),
                            ));
                        }
                    }
                }
            }
        }
        let mine = records.get_mut(&mine_id).unwrap();
        let idx = match own_index {
            Some(i) => i,
            None => {
                let worker = mine["workers"]
                    .as_array()
                    .and_then(|ws| ws.iter().find(|w| gs(w, "name") == name))
                    .map(|w| gs(w, "id").to_string())
                    .unwrap_or_default();
                arr(mine, "claims")
                    .push(json!({"name": name, "worker": worker, "paths": json!([])}));
                arr(mine, "claims").len() - 1
            }
        };
        let claim = &mut arr(mine, "claims")[idx];
        let mut all: Vec<Value> = claim["paths"].as_array().cloned().unwrap_or_default();
        for w in &wanted {
            if !all.iter().any(|p| p.as_str() == Some(w)) {
                all.push(json!(w));
            }
        }
        claim["paths"] = Value::Array(all);
        self.touch_pub(mine, me);
        self.save_record(mine)?;
        let mut out = vec![tl!("CLAIMED", name, wanted.join(","))];
        for (a, b, c, d) in &found {
            out.push(tl!("OVERLAP", a, b, c, d));
        }
        if !found.is_empty() {
            out.push(tl!("USE_WORKTREE", "tell the user; start it with use_worktree true and name the other worker in the brief"));
        }
        Ok(out)
    }

    /// The claim is over (PR merged, worker archived, start failed). By `name` or by `worker` id.
    pub fn release_claim(
        &self,
        me: &Me,
        name: Option<&str>,
        worker: Option<&str>,
    ) -> Result<Lines> {
        let _g = self.focus_lock()?;
        let mut records = self.load_all()?;
        let mine_id = self.my_focus(&records, me)?;
        let (key, value) = match (name, worker) {
            (Some(n), _) => ("name", n),
            (None, Some(w)) => ("worker", w),
            _ => return err("release needs --name or --worker"),
        };
        let mine = records.get_mut(&mine_id).unwrap();
        let before = arr(mine, "claims").len();
        arr(mine, "claims").retain(|c| gs(c, key) != value);
        if arr(mine, "claims").len() == before {
            return err(format!("no claim with {key} {value} in {mine_id}"));
        }
        self.touch_pub(mine, me);
        self.save_record(mine)?;
        Ok(vec![tl!("RELEASED", value, mine_id)])
    }
}
