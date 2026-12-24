//! This Mac's Tailscale node, as `tailscale status --json` says it, and the HTTPS front of the web page (`tailscale serve`, which holds the
//! certificate). Only `serve_on` and `serve_off`, both asked for by the person, change anything. The one path to a 100.64/10 address: the LAN
//! picker (lan.rs) goes on refusing that range.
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
    let (_, out) = run(cli, &["status", "--json"], timeout);
    out.filter(|s| s.trim_start().starts_with('{'))
}

/// One command of the CLI: whether it ended well, and what it printed (both pipes; None: it did not close them in time and was ended).
fn run(cli: &PathBuf, args: &[&str], timeout: Duration) -> (bool, Option<String>) {
    let child = Command::new(cli)
        .args(args)
        .env("TAILSCALE_BE_CLI", "1") // the app's binary: be the command line, not the app
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let Ok(mut child) = child else { return (false, None) };
    let (tx, rx) = crossbeam_channel::unbounded();
    let pipes: [Option<Box<dyn Read + Send>>; 2] = [child.stdout.take().map(|p| Box::new(p) as _), child.stderr.take().map(|p| Box::new(p) as _)];
    // read beside the wait: a status with many peers is larger than the pipe's buffer
    for (i, mut pipe) in pipes.into_iter().flatten().enumerate() {
        let tx = tx.clone();
        std::thread::spawn(move || {
            let mut b = [0u8; 4096];
            while let Ok(n) = pipe.read(&mut b) {
                if n == 0 || tx.send((i, b[..n].to_vec())).is_err() {
                    break;
                }
            }
        });
    }
    drop(tx);
    let began = Instant::now();
    let (mut out, mut err, mut whole) = (vec![], vec![], false);
    while let Some(left) = timeout.checked_sub(began.elapsed()) {
        match rx.recv_timeout(left) {
            Ok((0, b)) => out.extend(b),
            Ok((_, b)) => err.extend(b),
            Err(e) => {
                whole = e.is_disconnected();
                break;
            }
        }
    }
    // the output is closed or the time is up: give the process what is left to end, then end it
    let ok = loop {
        match child.try_wait() {
            Ok(Some(s)) => break s.success(),
            Ok(None) if whole && began.elapsed() < timeout => std::thread::sleep(Duration::from_millis(5)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                break false;
            }
        }
    };
    // stdout when the command did its work, else whatever it said about it (also what a command that was ended had said so far)
    let said = if ok || err.is_empty() { out } else { err };
    let said = String::from_utf8_lossy(&said).into_owned();
    (ok, (whole || !said.is_empty()).then_some(said))
}

// ---- the HTTPS front of the web page -----------------------------------------------------------------------------------------------------

/// The tailnet's HTTPS port the page is served on (443 is often already some other app of the person's).
pub const SERVE_PORT: u16 = 8443;
pub const NO_HTTPS: &str = "the web page is served over HTTPS only and none is set up: run `master-agent hub https on` (needs Tailscale with HTTPS certificates)";

/// Where `tailscale serve status --json` says `target` is served: the Host a browser then sends (`name` or `name:port`). Err: it must not be used.
pub fn served_at(json: &str, target: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(json).map_err(|_| NO_HTTPS.to_string())?;
    let https = |port: &str| v["TCP"][port]["HTTPS"] == true;
    let found = v["Web"].as_object().into_iter().flatten().find_map(|(at, web)| {
        let (name, port) = at.rsplit_once(':')?;
        (web["Handlers"]["/"]["Proxy"] == target && https(port)).then_some((at, name, port))
    });
    let Some((at, name, port)) = found else { return Err(NO_HTTPS.into()) };
    if v["AllowFunnel"][at] == true {
        return Err(format!("the web page is not served: Tailscale Funnel puts port {port} on the public internet (`tailscale funnel --https={port} off`)"));
    }
    let name = name.to_ascii_lowercase();
    Ok(if port == "443" { name } else { format!("{name}:{port}") })
}

/// Something other than `target` is served on `port`.
fn taken(json: &str, port: u16, target: &str) -> bool {
    let Ok(v) = serde_json::from_str::<Value>(json) else { return true };
    let p = port.to_string();
    let webs: Vec<&Value> = v["Web"].as_object().into_iter().flatten().filter(|(at, _)| at.ends_with(&format!(":{p}"))).map(|(_, w)| w).collect();
    let ours = !webs.is_empty() && webs.iter().all(|w| w["Handlers"].as_object().is_some_and(|h| h.len() == 1 && h.get("/").is_some_and(|r| r["Proxy"] == target)));
    !v["TCP"][&p].is_null() && !ours
}

fn serve_status(cli: &PathBuf) -> Option<String> {
    let (ok, out) = run(cli, &["serve", "status", "--json"], TIMEOUT);
    out.filter(|s| ok && s.trim_start().starts_with('{'))
}

/// The command that answers, and what it says is served now.
fn serving(clis: &[PathBuf]) -> Result<(&PathBuf, String), String> {
    if clis.is_empty() {
        return Err(NOT_INSTALLED.into());
    }
    clis.iter().find_map(|c| Some((c, serve_status(c)?))).ok_or_else(|| NOT_ANSWERING.into())
}

pub fn web_host(target: &str) -> Result<String, String> {
    served_at(&serving(&candidates())?.1, target)
}

/// Serve `target` over HTTPS to the tailnet; returns the Host of the page. Kept by Tailscale until `serve_off`, certificate renewal included.
pub fn serve_on(target: &str) -> Result<String, String> {
    serve_on_with(&candidates(), target)
}

fn serve_on_with(clis: &[PathBuf], target: &str) -> Result<String, String> {
    let (cli, now) = serving(clis)?;
    if taken(&now, SERVE_PORT, target) {
        return Err(format!("port {SERVE_PORT} of `tailscale serve` is already in use by something else (`tailscale serve status`): nothing was changed"));
    }
    if served_at(&now, target).is_err() {
        let (ok, said) = run(cli, &["serve", "--bg", &format!("--https={SERVE_PORT}"), target], Duration::from_secs(30));
        if !ok {
            return Err(format!("`tailscale serve` failed: {}", said.unwrap_or_default().trim()));
        }
    }
    served_at(&serve_status(cli).ok_or(NOT_ANSWERING)?, target)
}

/// Take the page off the tailnet's HTTPS again; false: it was not on it.
pub fn serve_off(target: &str) -> Result<bool, String> {
    let clis = candidates();
    let (cli, now) = serving(&clis)?;
    if taken(&now, SERVE_PORT, target) || served_at(&now, target) == Err(NO_HTTPS.into()) {
        return Ok(false);
    }
    let (ok, said) = run(cli, &["serve", &format!("--https={SERVE_PORT}"), "off"], Duration::from_secs(30));
    if !ok {
        return Err(format!("`tailscale serve` failed: {}", said.unwrap_or_default().trim()));
    }
    Ok(true)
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
    #[test]
    fn only_an_https_front_of_the_page_that_is_not_public_is_used() {
        let t = "http://127.0.0.1:47833";
        let served = |port: u16, proxy: &str, more: &str| format!(r#"{{"TCP":{{"{port}":{{"HTTPS":true}}}},"Web":{{"Mac.t.ts.net:{port}":{{"Handlers":{{"/":{{"Proxy":"{proxy}"}}}}}}}}{more}}}"#);
        assert_eq!(served_at(&served(8443, t, ""), t).unwrap(), "mac.t.ts.net:8443");
        assert_eq!(served_at(&served(443, t, ""), t).unwrap(), "mac.t.ts.net", "a browser leaves the usual port out");
        assert_eq!(served_at("{}", t).unwrap_err(), NO_HTTPS);
        assert_eq!(served_at(&served(8443, "http://127.0.0.1:8799", ""), t).unwrap_err(), NO_HTTPS, "somebody else's app");
        assert_eq!(served_at(&served(8443, t, "").replace("\"HTTPS\":true", "\"HTTP\":true"), t).unwrap_err(), NO_HTTPS, "plain http is never used");
        let public = served_at(&served(8443, t, r#","AllowFunnel":{"Mac.t.ts.net:8443":true}"#), t).unwrap_err();
        assert!(public.contains("public internet"), "{public}");
        assert!(taken(&served(8443, "http://127.0.0.1:8799", ""), 8443, t) && taken(r#"{"TCP":{"8443":{"TCPForward":"x:1"}}}"#, 8443, t));
        assert!(!taken(&served(8443, t, ""), 8443, t) && !taken(&served(443, "http://127.0.0.1:8799", ""), 8443, t) && !taken("{}", 8443, t));
    }

    #[test]
    fn turning_https_on_leaves_what_another_app_serves_alone() {
        let d = tempfile::tempdir().unwrap();
        let t = "http://127.0.0.1:47833";
        let calls = d.path().join("calls");
        let busy = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"a.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:1"}}}}}"#;
        let cli = script(d.path(), "ts", &format!("echo \"$@\" >> {}; echo '{busy}'", calls.display()));
        let e = serve_on_with(&[cli], t).unwrap_err();
        assert!(e.contains("already in use"), "{e}");
        assert_eq!(std::fs::read_to_string(&calls).unwrap(), "serve status --json\n", "nothing but the look");
        // free: it is set up, then read back
        let done = d.path().join("done");
        let ours = r#"{"TCP":{"8443":{"HTTPS":true}},"Web":{"a.ts.net:8443":{"Handlers":{"/":{"Proxy":"http://127.0.0.1:47833"}}}}}"#;
        let cli = script(d.path(), "ts2", &format!("case \"$2\" in status) if [ -f {done} ]; then echo '{ours}'; else echo '{{}}'; fi;; --bg) touch {done};; esac", done = done.display()));
        assert_eq!(serve_on_with(&[cli], t).unwrap(), "a.ts.net:8443");
        let fails = script(d.path(), "ts3", "case \"$2\" in status) echo '{}';; *) echo 'HTTPS is not enabled' >&2; exit 1;; esac");
        let e = serve_on_with(&[fails], t).unwrap_err();
        assert!(e.contains("HTTPS is not enabled"), "{e}");
    }
}
