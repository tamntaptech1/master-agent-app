//! Lane D: the PR lane and the DUE timer. A port of sweep.py's --fast lane (one `gh pr list` per GitHub root, `glab mr list` for GitLab
//! ones), over the same state file (focus/<id>/state/sweep-state.json: routed, conflict, ci_red, merged, items_seen, fast_fail), so a
//! line is never told twice by the skill and the window. Every call is cut off at 8 s (BRIDGE_PR_CALL_S); a failing call is silent.
//! Not ported (workflow, not harness): deploy tracking, evidence copy, ARCHIVE_READY, the duty focus's unowned PRs, CD alerts.
use crate::worker_files::{unix_now, write_json};
use crate::worker_text::py_strip;
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::BTreeMap;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::channel;
use std::time::{Duration, Instant};

const FAST_FIELDS: &str = "number,title,isDraft,mergeable,headRefName,headRefOid,state,mergedAt,mergeCommit,reviews,statusCheckRollup";
const FAST_LIMIT: &str = "30";
const FAST_BUDGET_S: f64 = 30.0;
const FLOOR_S: f64 = 10.0;
const RED_STATES: [&str; 4] = ["FAILURE", "TIMED_OUT", "STARTUP_FAILURE", "ERROR"];
const NO_REMOTE_HINTS: [&str; 3] = ["no git remotes found", "none of the git remotes", "known github host"];

#[derive(Clone)]
pub struct PrCfg {
    pub gh: String,
    pub glab: String,
    /// one call's cap (BRIDGE_PR_CALL_S)
    pub call_s: f64,
    /// PATH of the tools it runs (None: this process's)
    pub path: Option<String>,
}

impl Default for PrCfg {
    fn default() -> Self {
        PrCfg { gh: "gh".into(), glab: "glab".into(), call_s: std::env::var("BRIDGE_PR_CALL_S").ok().and_then(|v| v.parse().ok()).unwrap_or(8.0), path: None }
    }
}

/// One line of the lane: `TAG\tlabel\tdetail` (detail may hold newlines, as the skill's).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Line {
    pub tag: String,
    pub label: String,
    pub detail: String,
}

impl Line {
    fn new(tag: &str, label: String, detail: String) -> Line {
        Line { tag: tag.into(), label, detail }
    }
}

// -- running tools ----------------------------------------------------------------------------------------------------------
/// (exit code, stdout, stderr), trimmed. Own session, no terminal; past `timeout` the call and what it started are killed.
fn run(cfg: &PrCfg, cmd: &[&str], cwd: Option<&Path>, timeout: f64) -> (i32, String, String) {
    let mut c = Command::new(cmd[0]);
    c.args(&cmd[1..]).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    for (k, v) in [("GIT_TERMINAL_PROMPT", "0"), ("GCM_INTERACTIVE", "never"), ("GIT_ASKPASS", "true")] {
        if std::env::var_os(k).is_none() {
            c.env(k, v);
        }
    }
    if let Some(p) = &cfg.path {
        c.env("PATH", p);
    }
    if let Some(d) = cwd {
        c.current_dir(d);
    }
    unsafe {
        c.pre_exec(|| {
            libc::setsid();
            Ok(())
        });
    }
    let child = match c.spawn() {
        Ok(c) => c,
        Err(e) => return (1, String::new(), e.to_string()),
    };
    let pid = child.id() as i32;
    let (tx, rx) = channel();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(Duration::from_secs_f64(timeout.max(0.05))) {
        Ok(Ok(o)) => (
            o.status.code().unwrap_or(1),
            String::from_utf8_lossy(&o.stdout).trim().to_string(),
            String::from_utf8_lossy(&o.stderr).trim().to_string(),
        ),
        Ok(Err(e)) => (1, String::new(), e.to_string()),
        Err(_) => {
            unsafe {
                libc::kill(-pid, libc::SIGKILL);
            }
            (1, String::new(), format!("timed out after {timeout:.0} s"))
        }
    }
}

enum Fail {
    NoRemote,
    #[allow(dead_code)]
    Err(String),
}

fn real(p: &str) -> String {
    std::fs::canonicalize(p).map(|x| x.display().to_string()).unwrap_or_else(|_| p.to_string())
}

fn sval<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

fn obj<'a>(v: &'a mut Value, k: &str) -> &'a mut Map<String, Value> {
    if !v.is_object() {
        *v = json!({});
    }
    let e = v.as_object_mut().unwrap().entry(k.to_string()).or_insert_with(|| json!({}));
    if !e.is_object() {
        *e = json!({});
    }
    e.as_object_mut().unwrap()
}

fn first_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// (scheme, host, port, project path) of a git remote URL, no credentials; None for a local path.
fn parse_remote(url: &str) -> Option<(String, String, Option<u16>, String)> {
    let url = url.trim();
    let (scheme, host, port, path);
    if let Some((sch, rest)) = url.split_once("://") {
        let (auth, p) = rest.split_once('/').unwrap_or((rest, ""));
        let hostport = auth.rsplit('@').next().unwrap_or("");
        let (h, pt) = match hostport.rsplit_once(':') {
            Some((h, pt)) if pt.chars().all(|c| c.is_ascii_digit()) && !pt.is_empty() => (h, pt.parse().ok()),
            _ => (hostport, None),
        };
        scheme = sch.to_lowercase();
        host = h.to_lowercase();
        port = pt;
        path = p.to_string();
    } else {
        let re = Regex::new(r"^(?:[^@/\s]+@)?([^:/\s]+):(.+)$").unwrap();
        let c = re.captures(url)?;
        if c[2].starts_with("//") {
            return None;
        }
        scheme = "ssh".into();
        host = c[1].to_lowercase();
        port = None;
        path = c[2].to_string();
    }
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path).to_string();
    if host.is_empty() || path.is_empty() {
        return None;
    }
    let port = if scheme == "http" || scheme == "https" { port } else { None };
    Some((scheme, host, port, path))
}

/// A GitLab merge request in the shape `gh pr list --json` gives.
fn mr_record(m: &Value, state: &str) -> Option<Value> {
    let pipeline = if m["head_pipeline"].is_object() { &m["head_pipeline"] } else { &m["pipeline"] };
    let conflict = m["has_conflicts"].as_bool().unwrap_or(false) || m["detailed_merge_status"] == "conflict";
    let sha = ["merge_commit_sha", "squash_commit_sha"].iter().map(|k| sval(m, k)).find(|s| !s.is_empty()).unwrap_or("");
    Some(json!({
        "number": m["iid"].as_i64()?, "title": sval(m, "title"), "url": sval(m, "web_url"), "state": state,
        "isDraft": m["draft"].as_bool().unwrap_or(false) || m["work_in_progress"].as_bool().unwrap_or(false),
        "mergeable": if conflict { "CONFLICTING" } else { "MERGEABLE" },
        "headRefName": sval(m, "source_branch"), "headRefOid": sval(m, "sha"),
        "mergeCommit": {"oid": sha}, "reviews": [], "ci": sval(pipeline, "status"),
    }))
}

fn red_checks(pr: &Value) -> Vec<String> {
    let mut found = vec![];
    for c in pr["statusCheckRollup"].as_array().into_iter().flatten() {
        if c.is_object() && (RED_STATES.contains(&sval(c, "conclusion")) || RED_STATES.contains(&sval(c, "state"))) {
            let n = ["name", "context"].iter().map(|k| sval(c, k)).find(|s| !s.is_empty()).unwrap_or("check");
            found.push(n.to_string());
        }
    }
    found
}

/// (verdict, sha, text) of the bot's last review.
fn bot_review(pr: &Value, bot: &str) -> Option<(bool, String, String)> {
    let reviews: Vec<&Value> = pr["reviews"].as_array()?.iter().filter(|r| r["author"]["login"] == bot).collect();
    let body = sval(reviews.last()?, "body");
    let marker = "pr-reviewer:sha=";
    let sha = match body.split_once(marker) {
        Some((_, rest)) => first_chars(rest, 40).trim_matches(|c| c == ' ' || c == '-' || c == '>').to_string(),
        None => String::new(),
    };
    let not_ready = body.contains("Not ready") || body.contains("Undecided");
    let text = py_strip(body.split("<!--").next().unwrap_or("")).to_string();
    Some((not_ready, sha, text))
}

struct Root {
    path: String,
    notes: bool,
    name: String,
    gitlab: bool,
    trees: BTreeMap<String, String>,
    active: bool,
}

impl Root {
    fn key(&self, n: i64) -> String {
        if self.notes {
            n.to_string()
        } else {
            format!("{}#{}", self.path, n)
        }
    }

    fn tag(&self, detail: &str) -> String {
        let mut marks = vec![];
        if !self.notes {
            marks.push(format!("repo={}", self.name));
        }
        if self.gitlab {
            marks.push("provider=gitlab".to_string());
        }
        if marks.is_empty() {
            return detail.to_string();
        }
        let (first, rest) = match detail.split_once('\n') {
            Some((f, r)) => (f, Some(r)),
            None => (detail, None),
        };
        let head = format!("{first} {}", marks.join(" ")).trim().to_string();
        match rest {
            Some(r) => format!("{head}
{r}"),
            None => head,
        }
    }
}

fn who_of(worker: Option<&Value>) -> String {
    match worker {
        None => "worker=-".into(),
        Some(w) => {
            let named = !sval(w, "name").is_empty() && sval(w, "id").starts_with("cli_");
            format!("worker={}", if named { sval(w, "name") } else { sval(w, "id") })
        }
    }
}

pub struct PrLane {
    notes: PathBuf,
    fid: String,
    cfg: PrCfg,
}

struct Run<'a> {
    lane: &'a PrLane,
    records: BTreeMap<String, Value>,
    repo: String,
    bot: Option<String>,
    gitlab_hosts: Vec<String>,
    mine: Value,
    root_cache: BTreeMap<String, Option<String>>,
    deadline: Instant,
    init: bool,
    actions: Vec<Line>,
}

fn load(path: &Path) -> Option<Value> {
    serde_json::from_str(&std::fs::read_to_string(path).ok()?).ok()
}

impl PrLane {
    pub fn new(notes: PathBuf, fid: String, cfg: PrCfg) -> PrLane {
        PrLane { notes, fid, cfg }
    }

    fn state_path(&self) -> PathBuf {
        self.notes.join("focus").join(&self.fid).join("state").join("sweep-state.json")
    }

    fn load_state(&self) -> (Value, bool) {
        match load(&self.state_path()) {
            Some(mut s) if s.is_object() => {
                for k in ["routed", "conflict", "ci_red", "fast_fail", "merged", "docs", "questions", "needs_user", "failing", "items_seen"] {
                    obj(&mut s, k);
                }
                (s, false)
            }
            _ => (json!({"routed": {}, "conflict": {}, "ci_red": {}, "fast_fail": {}, "merged": {}, "items_seen": {}}), true),
        }
    }

    fn save_state(&self, s: &Value) {
        let _ = write_json(&self.state_path(), s);
    }

    fn records(&self) -> BTreeMap<String, Value> {
        let mut out = BTreeMap::new();
        let Ok(rd) = std::fs::read_dir(self.notes.join("focus")) else { return out };
        for e in rd.flatten() {
            if let Some(r) = load(&e.path().join("focus.json")) {
                if let Some(id) = r["id"].as_str() {
                    out.insert(id.to_string(), r);
                }
            }
        }
        out
    }

    /// DUE: an open item whose time has passed, once (items_seen, as the skill's sweep marks it). `now` is "YYYY-MM-DD HH:MM" local.
    pub fn due(&self, now: &str) -> Vec<Line> {
        let Some(data) = load(&self.notes.join("focus").join(&self.fid).join("items.json")) else { return vec![] };
        let (mut st, _) = self.load_state();
        let before = st.clone();
        let mut out = vec![];
        let ids: Vec<String> = data["items"].as_array().into_iter().flatten().filter_map(|i| i["id"].as_str().map(String::from)).collect();
        obj(&mut st, "items_seen").retain(|k, _| ids.contains(k));
        for item in data["items"].as_array().into_iter().flatten() {
            let (id, due) = (sval(item, "id"), sval(item, "due"));
            if id.is_empty() || due.is_empty() || !due_ok(due) {
                continue;
            }
            let passed = if due.contains(' ') { due <= now } else { due <= &now[..10] };
            let seen = obj(&mut st, "items_seen");
            let marks = seen.get(id).and_then(|v| v.as_str()).unwrap_or("").to_string();
            if passed && !marks.contains("due") {
                out.push(Line::new("DUE", id.to_string(), format!("{due} {}", sval(item, "text"))));
                seen.insert(id.to_string(), json!(format!("{marks} due")));
            }
        }
        if st != before {
            self.save_state(&st);
        }
        out
    }

    /// The PR lane once: ROUTE, CONFLICT, CI_RED, MERGED (and DIRTY for a merged PR's worktree) of the PRs this focus's workers own.
    pub fn poll(&self) -> Vec<Line> {
        let Some(config) = load(&self.notes.join("config.json")) else { return vec![] };
        let Some(repo) = config["repo"].as_str().map(String::from) else { return vec![] };
        let records = self.records();
        if !records.contains_key(&self.fid) {
            return vec![];
        }
        let (mine, fresh) = self.load_state();
        let before = mine.clone();
        let mut r = Run {
            lane: self,
            records,
            repo,
            bot: config["bot"].as_str().filter(|b| !b.is_empty()).map(String::from),
            gitlab_hosts: config["gitlab_hosts"].as_array().into_iter().flatten().filter_map(|h| h.as_str().map(|s| s.to_lowercase())).collect(),
            mine,
            root_cache: BTreeMap::new(),
            deadline: Instant::now() + Duration::from_secs_f64(FAST_BUDGET_S),
            init: fresh,
            actions: vec![],
        };
        r.run();
        if r.mine != before {
            self.save_state(&r.mine);
        }
        r.actions
    }
}

fn due_ok(d: &str) -> bool {
    Regex::new(r"^\d{4}-\d{2}-\d{2}( \d{2}:\d{2})?$").unwrap().is_match(d)
}

impl<'a> Run<'a> {
    fn cfg(&self) -> &PrCfg {
        &self.lane.cfg
    }

    fn git(&self, args: &[&str], cwd: &str) -> (i32, String, String) {
        let mut v = vec!["git"];
        v.extend_from_slice(args);
        run(self.cfg(), &v, Some(Path::new(cwd)), 30.0)
    }

    fn out_of_time(&self) -> bool {
        self.deadline.saturating_duration_since(Instant::now()).as_secs_f64() < FLOOR_S
    }

    fn main_root(&self, path: &str) -> Option<String> {
        let mut p = real(path);
        while !Path::new(&p).is_dir() {
            let parent = Path::new(&p).parent()?.display().to_string();
            if parent == p {
                return None;
            }
            p = parent;
        }
        let (code, out, _) = self.git(&["worktree", "list", "--porcelain"], &p);
        if code != 0 || !out.starts_with("worktree ") {
            return None;
        }
        Some(real(&out.lines().next()?[9..]))
    }

    fn worker_root(&mut self, w: &Value) -> Option<String> {
        let id = sval(w, "id").to_string();
        if let Some(c) = self.root_cache.get(&id) {
            return c.clone();
        }
        let (repo, tree) = (sval(w, "repo"), sval(w, "worktree"));
        let place = |s: &Self, p: &str| s.main_root(p).unwrap_or_else(|| real(p));
        let root = if !repo.is_empty() && !w["repo_auto"].as_bool().unwrap_or(false) {
            Some(place(self, repo))
        } else {
            let mut root = None;
            if !tree.is_empty() && Path::new(tree).is_dir() {
                root = self.main_root(tree);
            }
            if root.is_none() && !repo.is_empty() {
                root = Some(place(self, repo));
            }
            if root.is_none() && !tree.is_empty() {
                root = self.main_root(tree);
            }
            if root.is_none() && tree.is_empty() {
                root = Some(real(&self.repo));
            }
            root
        };
        self.root_cache.insert(id, root.clone());
        root
    }

    fn roots(&mut self) -> Vec<Root> {
        let notes_root = real(&self.repo);
        let mk = |p: String, notes: bool| Root {
            name: p.rsplit('/').next().filter(|s| !s.is_empty()).unwrap_or(&p).split_whitespace().collect::<Vec<_>>().join("_"),
            path: p,
            notes,
            gitlab: false,
            trees: BTreeMap::new(),
            active: false,
        };
        let mut found = vec![mk(notes_root.clone(), true)];
        let mut seen = vec![notes_root];
        let rec = self.records.get(&self.lane.fid).cloned().unwrap_or(json!({}));
        let ws: Vec<Value> = ["workers", "past_work"].iter().flat_map(|k| rec[k].as_array().cloned().unwrap_or_default()).collect();
        for w in ws {
            if let Some(p) = self.worker_root(&w) {
                if !seen.contains(&p) {
                    seen.push(p.clone());
                    found.push(mk(p, false));
                }
            }
        }
        found
    }

    fn setup(&self, root: &mut Root) {
        if !root.notes && !Path::new(&root.path).is_dir() {
            return;
        }
        let (code, _, err) = self.git(&["rev-parse", "--git-dir"], &root.path);
        if code != 0 && err.contains("not a git repository") {
            return;
        }
        let mut host = String::new();
        let mut port = None;
        if code == 0 {
            let (c, out, _) = self.git(&["remote"], &root.path);
            let remotes: Vec<&str> = out.split_whitespace().collect();
            if c == 0 && remotes.is_empty() {
                return;
            }
            if !remotes.is_empty() {
                let which = if remotes.contains(&"origin") { "origin" } else { remotes[0] };
                let (c, url, _) = self.git(&["remote", "get-url", which], &root.path);
                if c == 0 {
                    if let Some((_, h, p, _)) = parse_remote(&url) {
                        host = h;
                        port = p;
                    }
                }
            }
        }
        if !host.is_empty() && (host.contains("gitlab") || self.gitlab_hosts.contains(&host) || port.map_or(false, |p| self.gitlab_hosts.contains(&format!("{host}:{p}")))) {
            root.gitlab = true;
        }
        root.active = true;
    }

    fn worktrees(&self, repo: &str) -> BTreeMap<String, String> {
        let (_, out, _) = self.git(&["worktree", "list", "--porcelain"], repo);
        let (mut res, mut path) = (BTreeMap::new(), None::<String>);
        for l in out.lines() {
            if let Some(p) = l.strip_prefix("worktree ") {
                path = Some(p.to_string());
            } else if let (Some(b), Some(p)) = (l.strip_prefix("branch refs/heads/"), &path) {
                res.insert(b.to_string(), p.clone());
            }
        }
        res
    }

    fn json_call(&self, args: &[&str], cwd: &str) -> Result<Value, Fail> {
        let (code, out, err) = run(self.cfg(), args, Some(Path::new(cwd)), self.cfg().call_s);
        if code != 0 {
            let text = if err.is_empty() { out } else { err };
            if NO_REMOTE_HINTS.iter().any(|h| text.to_lowercase().contains(h)) {
                return Err(Fail::NoRemote);
            }
            return Err(Fail::Err(text));
        }
        serde_json::from_str(if out.is_empty() { "[]" } else { &out }).map_err(|_| Fail::Err("output is not JSON".into()))
    }

    /// Open and merged PRs of one root.
    fn list_prs(&self, root: &Root) -> Result<Vec<Value>, Fail> {
        if !root.gitlab {
            let gh = self.cfg().gh.clone();
            let v = self.json_call(&[&gh, "pr", "list", "--state", "all", "--limit", FAST_LIMIT, "--json", FAST_FIELDS], &root.path)?;
            return v.as_array().cloned().ok_or(Fail::Err("not a list".into()));
        }
        let glab = self.cfg().glab.clone();
        let mut out = vec![];
        for (extra, state) in [(vec![], "OPEN"), (vec!["--merged"], "MERGED")] {
            let mut args = vec![glab.as_str(), "mr", "list", "-F", "json", "--per-page", "100"];
            args.extend(extra);
            let v = self.json_call(&args, &root.path)?;
            for m in v.as_array().ok_or(Fail::Err("not a list".into()))? {
                out.push(mr_record(m, state).ok_or(Fail::Err("unexpected merge request data".into()))?);
            }
        }
        Ok(out)
    }

    fn run(&mut self) {
        let mut roots = self.roots();
        for root in roots.iter_mut() {
            if !root.notes && self.out_of_time() {
                break;
            }
            self.setup(root);
            if !root.active {
                continue;
            }
            root.trees = self.worktrees(&root.path);
            let fails = self.mine["fast_fail"].clone();
            match self.list_prs(root) {
                Ok(prs) => {
                    let open: Vec<&Value> = prs.iter().filter(|p| p["state"] == "OPEN").collect();
                    let merged: Vec<&Value> = prs.iter().filter(|p| p["state"] == "MERGED").collect();
                    self.open_prs(root, &open);
                    self.merged_prs(root, &merged);
                    obj(&mut self.mine, "fast_fail").remove(&root.path);
                }
                Err(Fail::NoRemote) => {}
                Err(Fail::Err(_)) => {
                    // silent: only the count of polls that failed in a row is kept (the skill's key)
                    let n = fails[&root.path].as_i64().unwrap_or(0) + 1;
                    obj(&mut self.mine, "fast_fail").insert(root.path.clone(), json!(n));
                }
            }
        }
    }

    // -- who owns a PR ----------------------------------------------------------------------------------------------------
    fn find_owner(&mut self, root: &Root, number: i64, branch: &str, tree: &str) -> (Option<String>, Option<Value>) {
        let mut held: Vec<(String, Value)> = vec![];
        for key in ["workers", "past_work"] {
            for r in self.records.clone().values() {
                for w in r[key].as_array().into_iter().flatten() {
                    held.push((sval(r, "id").to_string(), w.clone()));
                }
            }
        }
        let want = real(&root.path);
        let mut kept = vec![];
        for (fid, w) in held {
            if self.worker_root(&w).as_deref() == Some(want.as_str()) {
                kept.push((fid, w));
            }
        }
        let tree = if !tree.is_empty() && real(tree) != want { real(tree) } else { String::new() };
        let tests: Vec<Box<dyn Fn(&Value) -> bool>> = {
            let (b, t) = (branch.to_string(), tree.clone());
            let mut v: Vec<Box<dyn Fn(&Value) -> bool>> = vec![Box::new(move |w: &Value| w["prs"].as_array().map_or(false, |a| a.iter().any(|x| x.as_i64() == Some(number) || x.as_str() == Some(&number.to_string()))))];
            if !b.is_empty() {
                v.push(Box::new(move |w: &Value| sval(w, "branch") == b));
            }
            if !t.is_empty() {
                v.push(Box::new(move |w: &Value| !sval(w, "worktree").is_empty() && real(sval(w, "worktree")) == t));
            }
            v
        };
        for t in tests {
            if let Some((fid, w)) = kept.iter().find(|(_, w)| t(w)) {
                return (Some(fid.clone()), Some(w.clone()));
            }
        }
        (None, None)
    }

    /// The owner of a PR; else the live window worker whose folder is the PR's worktree (or below it).
    fn owner(&mut self, root: &Root, number: i64, branch: &str) -> (Option<String>, Option<Value>) {
        let tree = root.trees.get(branch).cloned().unwrap_or_default();
        let (fid, w) = self.find_owner(root, number, branch, &tree);
        if w.is_some() || tree.is_empty() || real(&tree) == real(&root.path) {
            return (fid, w);
        }
        let tree = real(&tree);
        let Ok(rd) = std::fs::read_dir(self.lane.notes.join("workers")) else { return (None, None) };
        let mut names: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        names.sort();
        for d in names {
            let Some(meta) = load(&d.join("meta.json")) else { continue };
            let (sid, cwd) = (sval(&meta, "session_id"), sval(&meta, "cwd"));
            if meta["backend"] != "tui" || meta["stopped"].as_bool().unwrap_or(false) || sid.is_empty() || cwd.is_empty() {
                continue;
            }
            let cwd = real(cwd);
            if cwd != tree && !cwd.starts_with(&format!("{tree}/")) {
                continue;
            }
            for r in self.records.values() {
                for w in r["workers"].as_array().into_iter().flatten() {
                    if [format!("cli_{sid}"), sid.to_string()].contains(&sval(w, "id").to_string()) {
                        return (Some(sval(r, "id").to_string()), Some(w.clone()));
                    }
                }
            }
        }
        (None, None)
    }

    // -- the lines ----------------------------------------------------------------------------------------------------------
    fn open_prs(&mut self, root: &Root, prs: &[&Value]) {
        for pr in prs {
            let Some(n) = pr["number"].as_i64() else { continue };
            let (head, branch) = (sval(pr, "headRefOid"), sval(pr, "headRefName"));
            let key = root.key(n);
            let (owner, worker) = self.owner(root, n, branch);
            if owner.as_deref() != Some(self.lane.fid.as_str()) {
                continue;
            }
            let who = who_of(worker.as_ref());
            let tree = root.trees.get(branch).cloned().unwrap_or_else(|| "worktree unknown".into());
            let label = format!("#{n} {}", first_chars(sval(pr, "title"), 70));
            let h8 = first_chars(head, 8);
            if pr["mergeable"] == "CONFLICTING" && obj(&mut self.mine, "conflict").get(&key).and_then(|v| v.as_str()) != Some(head) {
                self.actions.push(Line::new("CONFLICT", label.clone(), root.tag(&format!("{who} head {h8} | {tree}"))));
                obj(&mut self.mine, "conflict").insert(key.clone(), json!(head));
            }
            let red = red_checks(pr);
            if !red.is_empty() && obj(&mut self.mine, "ci_red").get(&key).and_then(|v| v.as_str()) != Some(head) {
                self.actions.push(Line::new("CI_RED", label.clone(), root.tag(&format!("{who} head {h8} | {tree}
{}", red.join(", ")))));
                obj(&mut self.mine, "ci_red").insert(key.clone(), json!(head));
            }
            if pr["isDraft"].as_bool().unwrap_or(false) {
                continue;
            }
            let Some(bot) = (if root.gitlab { None } else { self.bot.clone() }) else { continue };
            let Some((not_ready, sha, text)) = bot_review(pr, &bot) else { continue };
            if !sha.is_empty() && !head.starts_with(&first_chars(&sha, 8)) && !sha.starts_with(&first_chars(head, 8)) {
                continue; // the bot has not reviewed this head
            }
            if not_ready && obj(&mut self.mine, "routed").get(&key).and_then(|v| v.as_str()) != Some(sha.as_str()) {
                self.actions.push(Line::new("ROUTE", label, root.tag(&format!("{who} {tree}
{text}"))));
                obj(&mut self.mine, "routed").insert(key, json!(sha));
            }
        }
    }

    fn merged_prs(&mut self, root: &Root, prs: &[&Value]) {
        for pr in prs {
            let Some(n) = pr["number"].as_i64() else { continue };
            let branch = sval(pr, "headRefName");
            let key = root.key(n);
            let sha = pr["mergeCommit"]["oid"].as_str().unwrap_or("").to_string();
            let label = format!("#{n} {}", first_chars(sval(pr, "title"), 70));
            let (mut owner, worker) = self.owner(root, n, branch);
            let following = root.notes && !self.mine["merged"].get(&key).map_or(true, |e| e["closed"].as_bool().unwrap_or(true));
            if owner.is_none() && following {
                owner = Some(self.lane.fid.clone());
            }
            if owner.as_deref() != Some(self.lane.fid.as_str()) {
                continue;
            }
            if self.mine["merged"].get(&key).is_none() {
                if self.init {
                    // the first look at this notes folder: what was merged before is not news
                    obj(&mut self.mine, "merged").insert(key, json!({"sha": sha, "deploy": false, "deployed": true, "closed": true}));
                    continue;
                }
                let who = if worker.is_some() { format!(" | {}", who_of(worker.as_ref())) } else { String::new() };
                self.actions.push(Line::new("MERGED", label.clone(), root.tag(&format!("{} | no deploy expected{who}", first_chars(&sha, 8)))));
                obj(&mut self.mine, "merged").insert(key.clone(), json!({"sha": sha, "deploy": false, "deployed": true, "closed": false, "branch": branch}));
            }
            // DIRTY: the merged PR's worktree still holds uncommitted files, once until it is clean
            let entry = self.mine["merged"][&key].clone();
            if entry["closed"].as_bool().unwrap_or(false) {
                continue;
            }
            let Some(tree) = root.trees.get(entry["branch"].as_str().unwrap_or(branch)).cloned() else { continue };
            let (_, dirty, _) = self.git(&["status", "--porcelain", "--untracked-files=no"], &tree);
            let told = entry["dirty_told"].as_bool().unwrap_or(false);
            if !dirty.is_empty() && !told {
                self.actions.push(Line::new("DIRTY", label, root.tag(&format!("{tree}: {} uncommitted file(s)", dirty.lines().count()))));
                obj(&mut self.mine, "merged").get_mut(&key).unwrap()["dirty_told"] = json!(true);
            } else if dirty.is_empty() && told {
                obj(&mut self.mine, "merged").get_mut(&key).unwrap().as_object_mut().unwrap().remove("dirty_told");
            }
        }
    }
}

#[allow(dead_code)]
fn _unused() -> f64 {
    unix_now()
}
