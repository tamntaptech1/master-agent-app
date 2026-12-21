//! This Mac's Tailscale node, as `tailscale status --json` says it (read only: nothing here changes Tailscale). The one path to a 100.64/10
//! address: the LAN picker (lan.rs) goes on refusing that range.
use serde_json::Value;
use std::io::Read;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Tailnet {
    pub ip: Ipv4Addr,
    /// the MagicDNS name, without the final dot; None when MagicDNS is off
    pub name: Option<String>,
}

/// The window waits for the command this long at most.
const TIMEOUT: Duration = Duration::from_secs(2);
const APP_CLI: &str = "/Applications/Tailscale.app/Contents/MacOS/Tailscale";

pub const NOT_INSTALLED: &str = "Tailscale is not installed (no `tailscale` command and no Tailscale app)";
const NOT_ANSWERING: &str = "Tailscale is not running: `tailscale status` did not answer (open the Tailscale app)";

/// 100.64.0.0/10, the range Tailscale gives its nodes.
fn in_tailnet_range(ip: Ipv4Addr) -> bool {
    let [a, b, ..] = ip.octets();
    a == 100 && (64..128).contains(&b)
}

/// The node in the JSON of `tailscale status --json`, or the one line that says why there is none.
pub fn parse_status(json: &str) -> Result<Tailnet, String> {
    let v: Value = serde_json::from_str(json).map_err(|_| NOT_ANSWERING.to_string())?;
    match v["BackendState"].as_str().unwrap_or("") {
        "Running" => {}
        "NeedsLogin" | "NoState" => return Err("Tailscale is not logged in: sign in from the Tailscale app (or `tailscale up`)".into()),
        "Stopped" => return Err("Tailscale is stopped: turn it on in the Tailscale app (or `tailscale up`)".into()),
        "NeedsMachineAuth" => return Err("Tailscale: this Mac still waits for approval in the tailnet's admin console".into()),
        s => return Err(format!("Tailscale is not ready (state {s:?}): try again in a moment")),
    }
    let ip = v["Self"]["TailscaleIPs"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| a.as_str()?.parse::<Ipv4Addr>().ok())
        .find(|ip| in_tailnet_range(*ip))
        .ok_or_else(|| "Tailscale is running but this Mac has no tailnet IPv4 address".to_string())?;
    let magic = v["CurrentTailnet"]["MagicDNSEnabled"].as_bool() == Some(true);
    let name = v["Self"]["DNSName"].as_str().map(|n| n.trim_end_matches('.').to_ascii_lowercase()).filter(|n| magic && !n.is_empty());
    Ok(Tailnet { ip, name })
}

/// The commands to try: `tailscale` on PATH, the usual places (a window opened by the Finder has a short PATH), the app's own.
fn candidates() -> Vec<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut v: Vec<PathBuf> = std::env::split_paths(&path).map(|d| d.join("tailscale")).collect();
    v.extend(["/opt/homebrew/bin/tailscale", "/usr/local/bin/tailscale", APP_CLI].map(PathBuf::from));
    let mut seen = std::collections::HashSet::new();
    v.retain(|p| p.is_file() && seen.insert(p.clone()));
    v
}

pub fn detect() -> Result<Tailnet, String> {
    detect_with(&candidates(), TIMEOUT)
}

/// The first command that gives a status decides; one that fails or hangs leaves it to the next.
fn detect_with(clis: &[PathBuf], timeout: Duration) -> Result<Tailnet, String> {
    if clis.is_empty() {
        return Err(NOT_INSTALLED.into());
    }
    match clis.iter().find_map(|c| status_json(c, timeout)) {
        Some(out) => parse_status(&out),
        None => Err(NOT_ANSWERING.into()),
    }
}

fn status_json(cli: &PathBuf, timeout: Duration) -> Option<String> {
    let mut child = Command::new(cli)
        .args(["status", "--json"])
        .env("TAILSCALE_BE_CLI", "1") // the app's binary: be the command line, not the app
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut pipe = child.stdout.take()?;
    // read beside the wait: a status with many peers is larger than the pipe's buffer
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = tx.send(pipe.read_to_string(&mut s).map(|_| s));
    });
    let began = Instant::now();
    let out = rx.recv_timeout(timeout).ok().and_then(Result::ok);
    // the output is closed or the time is up: give the process what is left to end, then end it
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if out.is_some() && began.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break;
            }
        }
    }
    out.filter(|s| s.trim_start().starts_with('{'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn status(state: &str, ips: &str, dns: &str, magic: bool) -> String {
        format!(r#"{{"BackendState":"{state}","Self":{{"DNSName":"{dns}","TailscaleIPs":[{ips}]}},"CurrentTailnet":{{"MagicDNSEnabled":{magic}}}}}"#)
    }

    #[test]
    fn a_running_node_gives_its_ipv4_and_magic_dns_name() {
        let ips = r#""fd7a:115c:a1e0::1","100.101.102.103""#;
        let t = parse_status(&status("Running", ips, "My-Mac.tail1.ts.net.", true)).unwrap();
        assert_eq!(t, Tailnet { ip: "100.101.102.103".parse().unwrap(), name: Some("my-mac.tail1.ts.net".into()) });
        assert_eq!(parse_status(&status("Running", ips, "my-mac.tail1.ts.net.", false)).unwrap().name, None, "MagicDNS off: the name resolves nowhere");
        assert_eq!(parse_status(&status("Running", ips, "", true)).unwrap().name, None);
    }

    #[test]
    fn every_way_of_not_being_there_says_why_in_one_line() {
        for (json, say) in [
            (status("Stopped", "", "", true), "stopped"),
            (status("NeedsLogin", "", "", true), "not logged in"),
            (status("NeedsMachineAuth", "", "", true), "approval"),
            (status("Starting", "", "", true), "not ready"),
            (status("Running", r#""192.168.1.2","100.200.0.1""#, "", true), "no tailnet IPv4"),
            ("failed to connect".into(), "not running"),
        ] {
            let e = parse_status(&json).unwrap_err();
            assert!(e.contains(say) && !e.contains('\n'), "{json}: {e}");
        }
    }

    fn script(dir: &std::path::Path, name: &str, body: &str) -> PathBuf {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        p
    }

    #[test]
    fn no_command_a_broken_one_and_a_hanging_one() {
        let d = tempfile::tempdir().unwrap();
        let wait = Duration::from_secs(20);
        assert_eq!(detect_with(&[], wait).unwrap_err(), NOT_INSTALLED);
        let broken = script(d.path(), "broken", "echo 'failed to connect' >&2; exit 1");
        assert_eq!(detect_with(std::slice::from_ref(&broken), wait).unwrap_err(), NOT_ANSWERING);
        let good = script(d.path(), "good", &format!("echo '{}'", status("Running", r#""100.64.0.1""#, "a.ts.net.", true)));
        assert_eq!(detect_with(&[broken, good], wait).unwrap().name.as_deref(), Some("a.ts.net"), "the next command is tried");
        let hangs = script(d.path(), "hangs", "exec sleep 60");
        let began = Instant::now();
        assert_eq!(detect_with(&[hangs], Duration::from_millis(100)).unwrap_err(), NOT_ANSWERING);
        assert!(began.elapsed() < Duration::from_secs(30), "the command is ended, the window goes on");
    }
}
