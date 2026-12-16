//! The worker's files, same paths and keys as the skill: <notes>/workers/<name>/{meta.json,sent.jsonl}, the flock lock files,
//! JSON written like Python's json.dump(indent=1) through tmp + rename. Plus the small clock and id helpers they need.
use serde_json::{json, Map, Value};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

/// A refusal to print as one `ERROR` line (the skill's BridgeError).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BErr(pub String);

impl BErr {
    pub fn new(m: impl Into<String>) -> Self {
        BErr(m.into())
    }
}

impl std::fmt::Display for BErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

pub type R<T> = Result<T, BErr>;

fn io(what: &str, p: &Path, e: std::io::Error) -> BErr {
    BErr(format!("{what} {}: {e}", p.display()))
}

// -- locks ------------------------------------------------------------------------------------------------------------
/// An exclusive flock (Python's fcntl.flock on the same file); released when dropped.
pub struct FileLock(File);

impl FileLock {
    pub fn acquire(path: &Path) -> R<FileLock> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir).map_err(|e| io("cannot create", dir, e))?;
        }
        let f = OpenOptions::new().create(true).append(true).open(path).map_err(|e| io("cannot open", path, e))?;
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX) } != 0 {
            return Err(io("cannot lock", path, std::io::Error::last_os_error()));
        }
        Ok(FileLock(f))
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.0.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

// -- names and paths ---------------------------------------------------------------------------------------------------
pub fn valid_name(name: &str) -> bool {
    let mut cs = name.chars();
    matches!(cs.next(), Some(c) if c.is_ascii_lowercase() || c.is_ascii_digit()) && cs.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-'))
}

/// <notes>/workers/<name> (validates the name).
pub fn folder(notes: &Path, name: &str) -> R<PathBuf> {
    if !valid_name(name) {
        return Err(BErr(format!("not a worker name (use [a-z0-9][a-z0-9_.-]*): {name}")));
    }
    Ok(notes.join("workers").join(name))
}

pub fn meta_path(d: &Path) -> PathBuf {
    d.join("meta.json")
}

// -- JSON like Python's ---------------------------------------------------------------------------------------------------
/// json.dumps(v, ensure_ascii=False, indent=1)
pub fn dump_indent1(v: &Value) -> String {
    fn go(v: &Value, depth: usize, out: &mut String) {
        let pad = |n: usize| " ".repeat(n);
        match v {
            Value::Object(m) if !m.is_empty() => {
                out.push_str("{\n");
                let n = m.len();
                for (i, (k, x)) in m.iter().enumerate() {
                    out.push_str(&pad(depth + 1));
                    out.push_str(&serde_json::to_string(k).unwrap());
                    out.push_str(": ");
                    go(x, depth + 1, out);
                    out.push_str(if i + 1 < n { ",\n" } else { "\n" });
                }
                out.push_str(&pad(depth));
                out.push('}');
            }
            Value::Array(a) if !a.is_empty() => {
                out.push_str("[\n");
                let n = a.len();
                for (i, x) in a.iter().enumerate() {
                    out.push_str(&pad(depth + 1));
                    go(x, depth + 1, out);
                    out.push_str(if i + 1 < n { ",\n" } else { "\n" });
                }
                out.push_str(&pad(depth));
                out.push(']');
            }
            other => out.push_str(&serde_json::to_string(other).unwrap()),
        }
    }
    let mut s = String::new();
    go(v, 0, &mut s);
    s
}

/// `default` when the file is absent. A corrupt file is an error, so it is never overwritten.
pub fn load_json(path: &Path) -> R<Option<Value>> {
    match fs::read_to_string(path) {
        Ok(t) => serde_json::from_str(&t).map(Some).map_err(|e| BErr(format!("unreadable JSON in {}: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io("cannot read", path, e)),
    }
}

pub fn write_json(path: &Path, v: &Value) -> R<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| io("cannot create", dir, e))?;
    }
    let tmp = PathBuf::from(format!("{}.{}.tmp", path.display(), std::process::id()));
    fs::write(&tmp, dump_indent1(v)).map_err(|e| io("cannot write", &tmp, e))?;
    fs::rename(&tmp, path).map_err(|e| io("cannot replace", path, e))
}

/// One JSON line appended with a single write; Python's json.dumps separators.
pub fn append_line(path: &Path, v: &Value) -> R<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| io("cannot create", dir, e))?;
    }
    let mut f = OpenOptions::new().create(true).append(true).mode(0o644).open(path).map_err(|e| io("cannot open", path, e))?;
    f.write_all(format!("{}\n", py_dumps(v)).as_bytes()).map_err(|e| io("cannot write", path, e))
}

/// json.dumps(v, ensure_ascii=False) (separators ", " and ": ")
pub fn py_dumps(v: &Value) -> String {
    match v {
        Value::Object(m) => format!("{{{}}}", m.iter().map(|(k, x)| format!("{}: {}", serde_json::to_string(k).unwrap(), py_dumps(x))).collect::<Vec<_>>().join(", ")),
        Value::Array(a) => format!("[{}]", a.iter().map(py_dumps).collect::<Vec<_>>().join(", ")),
        Value::Number(n) if n.is_f64() && n.as_f64().map_or(false, |f| f.fract() == 0.0 && f.abs() < 1e15) => format!("{:.1}", n.as_f64().unwrap()),
        other => serde_json::to_string(other).unwrap(),
    }
}

// -- meta.json -------------------------------------------------------------------------------------------------------------
pub fn load_meta(d: &Path) -> R<Value> {
    load_json(&meta_path(d))?.ok_or_else(|| BErr(format!("no such worker: {}", d.file_name().map(|n| n.to_string_lossy()).unwrap_or_default())))
}

pub fn write_meta(d: &Path, meta: &Value) -> R<()> {
    write_json(&meta_path(d), meta)?;
    let _ = fs::set_permissions(meta_path(d), fs::Permissions::from_mode(0o600));
    Ok(())
}

/// Merge fields into meta.json under its lock; returns the new meta.
pub fn update_meta(d: &Path, fields: &[(&str, Value)]) -> R<Value> {
    let _g = FileLock::acquire(&d.join("meta.lock"))?;
    let mut meta = load_json(&meta_path(d))?.unwrap_or_else(|| json!({}));
    if !meta.is_object() {
        meta = json!({});
    }
    let m: &mut Map<String, Value> = meta.as_object_mut().unwrap();
    for (k, v) in fields {
        m.insert((*k).to_string(), v.clone());
    }
    write_meta(d, &meta)?;
    Ok(meta)
}

pub fn mkdir_private(d: &Path) -> std::io::Result<()> {
    if let Some(p) = d.parent() {
        fs::create_dir_all(p)?;
    }
    fs::DirBuilder::new().mode(0o700).create(d)
}

/// Ledger of what the tool typed into the worker (hashes and the time only): the inbox must not return it as USER_MSG.
pub fn record_sent(d: &Path, text: &str) -> R<()> {
    let path = d.join("sent.jsonl");
    let t = (unix_now() * 1000.0).round() / 1000.0;
    append_line(&path, &json!({"h": crate::worker_text::echo_hash(text), "t": t}))?;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
    Ok(())
}

// -- clock -----------------------------------------------------------------------------------------------------------------
pub fn unix_now() -> f64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0)
}

fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// datetime.now(UTC).isoformat(timespec="seconds")
pub fn now_iso() -> String {
    iso_of(unix_now() as i64)
}

pub fn iso_of(secs: i64) -> String {
    let (y, m, d) = civil_from_days(secs.div_euclid(86_400));
    let r = secs.rem_euclid(86_400);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}+00:00", r / 3600, r % 3600 / 60, r % 60)
}

/// Seconds since an ISO stamp; infinity when it is missing or unreadable.
pub fn age_seconds(stamp: Option<&str>) -> f64 {
    stamp.and_then(parse_iso).map_or(f64::INFINITY, |t| unix_now() - t)
}

pub fn parse_iso(s: &str) -> Option<f64> {
    let (date, rest) = s.split_once('T')?;
    let mut dp = date.split('-');
    let (y, m, d): (i64, u32, u32) = (dp.next()?.parse().ok()?, dp.next()?.parse().ok()?, dp.next()?.parse().ok()?);
    let (time, off) = match rest.find(|c| c == '+' || c == '-' || c == 'Z') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let mut tp = time.split(':');
    let h: i64 = tp.next()?.parse().ok()?;
    let mi: i64 = tp.next()?.parse().ok()?;
    let sec: f64 = tp.next().unwrap_or("0").parse().ok()?;
    let off_s = match off.as_bytes().first() {
        Some(b'+') | Some(b'-') => {
            let sign = if off.starts_with('-') { -1 } else { 1 };
            let mut op = off[1..].split(':');
            sign * (op.next()?.parse::<i64>().ok()? * 3600 + op.next().unwrap_or("0").parse::<i64>().ok()? * 60)
        }
        _ => 0,
    };
    Some((days_from_civil(y, m, d) * 86_400 + h * 3600 + mi * 60 - off_s) as f64 + sec)
}

/// time.strftime("%Y-%m-%dT%H:%M:%S%z") in local time (the inbox's stamp)
pub fn local_stamp() -> String {
    unsafe {
        let t = libc::time(std::ptr::null_mut());
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&t, &mut tm);
        let mut buf = [0u8; 64];
        let fmt = std::ffi::CString::new("%Y-%m-%dT%H:%M:%S%z").unwrap();
        let n = libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), fmt.as_ptr(), &tm);
        String::from_utf8_lossy(&buf[..n]).into_owned()
    }
}

/// A random version 4 UUID (claude wants one for --session-id) and a short random hex (a send's msg_id).
pub fn uuid4() -> String {
    let mut b = [0u8; 16];
    if let Ok(mut f) = File::open("/dev/urandom") {
        let _ = f.read_exact(&mut b);
    }
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let h: String = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
}

pub fn hex_id() -> String {
    uuid4().replace('-', "")
}

pub fn file_age(path: Option<&Path>) -> f64 {
    path.and_then(|p| fs::metadata(p).ok()).and_then(|m| m.modified().ok()).and_then(|t| t.elapsed().ok()).map_or(1e9, |d| d.as_secs_f64())
}

// -- transcripts ---------------------------------------------------------------------------------------------------------------
/// A session's transcript path or None: <projects>/<cwd-slug>/<id>.jsonl under the account's config dir, then ~/.claude,
/// then any other ~/.claude*/ that holds the id (bridge_common.find_transcript).
pub fn find_transcript(home: &Path, config_dir: &str, session_id: &str) -> Option<PathBuf> {
    if session_id.is_empty() {
        return None;
    }
    let mut roots: Vec<PathBuf> = vec![];
    if !config_dir.is_empty() {
        roots.push(PathBuf::from(config_dir));
    }
    roots.push(home.join(".claude"));
    let mut others: Vec<PathBuf> = fs::read_dir(home)
        .map(|rd| rd.filter_map(|e| e.ok()).filter(|e| e.file_name().to_string_lossy().starts_with(".claude")).map(|e| e.path()).collect())
        .unwrap_or_default();
    others.sort();
    roots.extend(others);
    let mut seen: Vec<PathBuf> = vec![];
    for root in roots {
        let root = fs::canonicalize(&root).unwrap_or(root);
        if seen.contains(&root) {
            continue;
        }
        seen.push(root.clone());
        let mut found: Vec<PathBuf> = fs::read_dir(root.join("projects"))
            .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path().join(format!("{session_id}.jsonl"))).filter(|p| p.is_file()).collect())
            .unwrap_or_default();
        found.sort();
        if let Some(p) = found.into_iter().next() {
            return Some(p);
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_is_written_like_python_indent_1() {
        let v = json!({"a": 1, "b": [1, 2], "c": {"d": "é\n"}, "e": [], "f": {}});
        assert_eq!(dump_indent1(&v), "{\n \"a\": 1,\n \"b\": [\n  1,\n  2\n ],\n \"c\": {\n  \"d\": \"é\\n\"\n },\n \"e\": [],\n \"f\": {}\n}");
        assert_eq!(py_dumps(&json!({"h": "ab", "t": 1.5, "n": 2})), "{\"h\": \"ab\", \"t\": 1.5, \"n\": 2}");
    }

    #[test]
    fn iso_round_trips() {
        assert_eq!(iso_of(0), "1970-01-01T00:00:00+00:00");
        assert_eq!(iso_of(1_765_882_220), "2025-12-16T10:50:20+00:00");
        assert_eq!(parse_iso("2025-12-16T10:50:20+00:00"), Some(1_765_882_220.0));
        assert_eq!(parse_iso("2025-12-16T17:50:20+07:00"), Some(1_765_882_220.0));
    }

    #[test]
    fn names_follow_the_skill() {
        assert!(valid_name("api") && valid_name("a1_b.c-d"));
        assert!(!valid_name("") && !valid_name("-x") && !valid_name("A") && !valid_name("a b"));
    }

    #[test]
    fn uuid4_is_valid() {
        let u = uuid4();
        assert_eq!((u.len(), u.as_bytes()[14], u.as_bytes()[8]), (36, b'4', b'-'));
        assert_ne!(u, uuid4());
    }
}
