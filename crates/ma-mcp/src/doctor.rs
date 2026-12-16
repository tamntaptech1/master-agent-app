//! `master-agent doctor`: why the master tools are (not) there. One line per check: `OK`, `INFO`, `WARN` or `FAIL` (exit 1 on any FAIL).
use crate::client::{reply_error, Client};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Info,
    Warn,
    Fail,
}

pub struct Line {
    pub level: Level,
    pub name: &'static str,
    pub detail: String,
}

impl std::fmt::Display for Line {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let l = match self.level {
            Level::Ok => "OK  ",
            Level::Info => "INFO",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
        };
        write!(f, "{l} {}: {}", self.name, self.detail)
    }
}

fn line(level: Level, name: &'static str, detail: impl Into<String>) -> Line {
    Line { level, name, detail: detail.into() }
}

/// Directories of PATH that hold the window's claude shim (shim-<pid> under the socket dir).
fn is_shim_dir(d: &Path) -> bool {
    d.file_name().map_or(false, |n| n.to_string_lossy().starts_with("shim-"))
}

/// The first executable `name` on `path` (a ':' list); `skip_shims` passes over the window's shim directories.
pub fn which(name: &str, path: &str, skip_shims: bool) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    path.split(':').filter(|d| !d.is_empty()).map(Path::new).filter(|d| !(skip_shims && is_shim_dir(d))).map(|d| d.join(name)).find(|p| {
        p.is_file() && p.metadata().map_or(false, |m| m.permissions().mode() & 0o111 != 0)
    })
}

fn claude_version(claude: &Path) -> Option<String> {
    let out = Command::new(claude).arg("--version").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    String::from_utf8_lossy(&out.stdout).split_whitespace().next().map(str::to_string)
}

/// Start `exe mcp` with this environment, shake hands, list the tools: what claude would do.
fn mcp_handshake(exe: &Path) -> Result<(String, usize), String> {
    let mut child = Command::new(exe).arg("mcp").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn().map_err(|e| format!("cannot start {} mcp: {e}", exe.display()))?;
    let mut stdin = child.stdin.take().unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let ask = |stdin: &mut std::process::ChildStdin, out: &mut BufReader<std::process::ChildStdout>, m: Value| -> Result<Value, String> {
        writeln!(stdin, "{m}").map_err(|e| e.to_string())?;
        let mut l = String::new();
        out.read_line(&mut l).map_err(|e| e.to_string())?;
        serde_json::from_str(&l).map_err(|e| format!("bad reply {l:?}: {e}"))
    };
    let r = (|| {
        let init = ask(&mut stdin, &mut out, json!({"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"doctor","version":"0"}}}))?;
        let name = init["result"]["serverInfo"]["name"].as_str().ok_or("no serverInfo in the initialize reply")?.to_string();
        let tools = ask(&mut stdin, &mut out, json!({"jsonrpc":"2.0","id":2,"method":"tools/list"}))?;
        Ok((name, tools["result"]["tools"].as_array().map_or(0, |t| t.len())))
    })();
    drop(stdin);
    // a hung server must not hang the doctor
    let _ = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        let _ = child.kill();
        let _ = child.wait();
    });
    r
}

/// One `name=state` item of the LAYERS line as a doctor line.
fn layer_line(item: &str) -> Option<Line> {
    let (k, state) = item.split_once('=')?;
    let name = match k {
        "notes" => "layer notes",
        "workers" => "layer workers",
        "events" => "layer events",
        "gates" => "layer gates",
        _ => return None,
    };
    Some(match state {
        s if s.starts_with("ok") => line(Level::Ok, name, match s.strip_prefix("ok:") {
            Some(d) => format!("answering, {d}"),
            None => "answering".to_string(),
        }),
        "missing" => line(Level::Info, name, "not installed yet (its tools answer \"not implemented yet\")"),
        s => line(if k == "notes" { Level::Fail } else { Level::Warn }, name, s.to_string()),
    })
}

/// All checks, in order. `path` and the environment are read here so tests can run it in a pane.
pub fn checks(exe: &Path) -> Vec<Line> {
    let mut v = vec![];
    let path = std::env::var("PATH").unwrap_or_default();

    // claude: the real one (not the window's shim) and its version
    match which("claude", &path, true) {
        None => v.push(line(Level::Fail, "claude", "no claude on PATH")),
        Some(p) => match claude_version(&p) {
            Some(ver) if ver == crate::PINNED_CLAUDE => v.push(line(Level::Ok, "claude", format!("{ver} at {}", p.display()))),
            Some(ver) => v.push(line(Level::Warn, "claude", format!("{ver} at {}: the MCP flags and the tests were measured with {}; a newer claude may change them", p.display(), crate::PINNED_CLAUDE))),
            None => v.push(line(Level::Warn, "claude", format!("{} does not answer --version", p.display()))),
        },
    }

    // window: the socket, and who this process is to it
    let in_window = std::env::var("MASTER_AGENT_SOCK").map_or(false, |s| !s.is_empty());
    if !in_window {
        v.push(line(Level::Info, "window", "MASTER_AGENT_SOCK is not set: this shell is not a pane of a master-agent window (the master tools exist only inside one)"));
        return v;
    }
    let sock = std::env::var("MASTER_AGENT_SOCK").unwrap();
    match Client::from_env().and_then(|mut c| c.request("whoami", json!({}))) {
        Err(e) => v.push(line(Level::Fail, "window", format!("{e}: the window or daemon is gone (stale MASTER_AGENT_SOCK)"))),
        Ok(r) if r["ok"] == true => v.push(line(Level::Ok, "window", format!("pane {}, role {}, socket {sock}", r["pane"], r["role"].as_str().unwrap_or("?")))),
        Ok(r) => v.push(line(Level::Fail, "window", format!("{} (this process is not a descendant of a pane: MCP gives it no role)", reply_error(&r)))),
    }

    // shim: does a plain `claude` in this pane get the MCP flags?
    match which("claude", &path, false) {
        Some(p) if p.parent().map_or(false, is_shim_dir) => v.push(line(Level::Ok, "shim", format!("claude resolves to the window's shim {}: it adds --mcp-config and the allow rule", p.display()))),
        Some(p) => v.push(line(Level::Warn, "shim", format!("claude resolves to {}, not the window's shim: an alias with an absolute path (or a PATH reset in your shell rc) skips it, so that claude has no master tools (status bar: MCP ✗)", p.display()))),
        None => {}
    }

    // layers: what answers the tools in this window (master_status ends with a LAYERS line)
    match Client::from_env().and_then(|mut c| c.request("tool", json!({"name": "master_status", "args": {}}))) {
        Ok(r) if r["ok"] == true => {
            let text = r["text"].as_str().unwrap_or("");
            match text.lines().find(|l| l.starts_with("LAYERS\t")) {
                None => v.push(line(Level::Warn, "layers", "master_status printed no LAYERS line (an older daemon?)")),
                Some(l) => v.extend(l.split('\t').skip(1).filter_map(layer_line)),
            }
        }
        Ok(r) if r["code"] == "forbidden" => v.push(line(Level::Info, "layers", "this pane is a worker's: the layers are listed from the master pane")),
        Ok(r) => v.push(line(Level::Warn, "layers", reply_error(&r))),
        Err(e) => v.push(line(Level::Warn, "layers", e)),
    }

    // mcp: the server as claude starts it
    match mcp_handshake(exe) {
        Ok((name, n)) => v.push(line(if n > 0 { Level::Ok } else { Level::Warn }, "mcp", format!("{name} answered, {n} tools{}", if n == 0 { " (no role: not a descendant of a pane)" } else { "" }))),
        Err(e) => v.push(line(Level::Fail, "mcp", e)),
    }
    v
}

/// `master-agent doctor`: prints every line, exit code 1 when one FAILs.
pub fn run(exe: &Path) -> i32 {
    let lines = checks(exe);
    for l in &lines {
        println!("{l}");
    }
    i32::from(lines.iter().any(|l| l.level == Level::Fail))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn which_skips_the_window_shim_when_asked() {
        let d = std::env::temp_dir().join(format!("ma-doctor-{}", std::process::id()));
        let (shim, real) = (d.join("shim-1"), d.join("bin"));
        for x in [&shim, &real] {
            std::fs::create_dir_all(x).unwrap();
            let f = x.join("claude");
            std::fs::write(&f, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&f, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        }
        let path = format!("{}:{}", shim.display(), real.display());
        assert_eq!(which("claude", &path, false), Some(shim.join("claude")));
        assert_eq!(which("claude", &path, true), Some(real.join("claude")));
        assert_eq!(which("nothing", &path, true), None);
        std::fs::remove_dir_all(d).ok();
    }
}
