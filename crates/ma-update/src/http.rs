//! HTTP through `/usr/bin/curl`: no TLS stack in the binary, the system trust store and proxy settings just work. https only (tls >= 1.2),
//! short timeouts, nothing sent but the headers named here: no cookie, no token, no body. `loopback`: plain http to 127.0.0.1 (tests only).
use crate::release::url_allowed;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, PartialEq)]
pub enum HttpError {
    /// curl could not run, or the network failed (DNS, refused, timeout, TLS)
    Offline(String),
    /// an HTTP status that is not success; `wait` seconds the server asks us to stay away (Retry-After / X-RateLimit-Reset)
    Status { code: u16, wait: Option<u64> },
    /// the URL, or where a redirect ended, is not an allowed one
    Refused(String),
    /// the body is bigger than it should be
    TooBig,
}

impl std::fmt::Display for HttpError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HttpError::Offline(e) => write!(f, "network: {e}"),
            HttpError::Status { code, .. } => write!(f, "HTTP {code}"),
            HttpError::Refused(u) => write!(f, "refused {u}"),
            HttpError::TooBig => write!(f, "download larger than announced"),
        }
    }
}

pub struct Reply {
    pub status: u16,
    pub body: String,
    pub etag: Option<String>,
}

pub struct Http {
    pub user_agent: String,
    pub loopback: bool,
    pub curl: String,
}

fn header(headers: &str, name: &str) -> Option<String> {
    headers.lines().rev().find_map(|l| {
        let (k, v) = l.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim().to_string())
    })
}

impl Http {
    pub fn new(user_agent: String, loopback: bool) -> Http {
        Http { user_agent, loopback, curl: std::env::var("MASTER_AGENT_CURL").unwrap_or_else(|_| "curl".into()) }
    }

    fn base(&self, max_time: &str) -> Command {
        let mut c = Command::new(&self.curl);
        c.args(["-sS", "--tlsv1.2", "--max-time", max_time, "--connect-timeout", "5", "-A", &self.user_agent]);
        if self.loopback {
            c.args(["--proto", "=http,https", "--noproxy", "127.0.0.1,localhost"]);
        } else {
            c.args(["--proto", "=https", "--proto-redir", "=https"]);
        }
        c.stdin(std::process::Stdio::null());
        c
    }

    /// GET (conditional with `etag`). 200 and 304 are replies; other statuses are errors.
    pub fn get_json(&self, url: &str, etag: Option<&str>, tmp: &Path) -> Result<Reply, HttpError> {
        if !url_allowed(url, self.loopback) {
            return Err(HttpError::Refused(url.into()));
        }
        let (hdr, body) = (tmp.join("headers.txt"), tmp.join("body.json"));
        let mut c = self.base("10");
        c.args(["-H", "Accept: application/vnd.github+json", "-H", "X-GitHub-Api-Version: 2022-11-28"]);
        if let Some(e) = etag {
            c.args(["-H", &format!("If-None-Match: {e}")]);
        }
        c.arg("-D").arg(&hdr).arg("-o").arg(&body).args(["-w", "%{http_code}", url]);
        let out = c.output().map_err(|e| HttpError::Offline(format!("{}: {e}", self.curl)))?;
        let headers = std::fs::read_to_string(&hdr).unwrap_or_default();
        let _ = std::fs::remove_file(&hdr);
        let text = std::fs::read_to_string(&body).unwrap_or_default();
        let _ = std::fs::remove_file(&body);
        let code: u16 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap_or(0);
        if !out.status.success() || code == 0 {
            return Err(HttpError::Offline(String::from_utf8_lossy(&out.stderr).trim().to_string()));
        }
        match code {
            200 | 304 => Ok(Reply { status: code, body: text, etag: header(&headers, "etag") }),
            _ => {
                let wait = header(&headers, "retry-after").and_then(|v| v.parse::<u64>().ok()).or_else(|| {
                    // X-RateLimit-Reset is an epoch second: wait until then
                    let reset = header(&headers, "x-ratelimit-reset")?.parse::<u64>().ok()?;
                    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
                    Some(reset.saturating_sub(now))
                });
                Err(HttpError::Status { code, wait })
            }
        }
    }

    /// Download `url` to `dest` (at most `max` bytes). The URL where the redirects ended must be an allowed one too.
    pub fn download(&self, url: &str, dest: &Path, max: u64) -> Result<(), HttpError> {
        if !url_allowed(url, self.loopback) {
            return Err(HttpError::Refused(url.into()));
        }
        let mut c = self.base("120");
        c.args(["-fL", "--max-redirs", "5", "--max-filesize", &max.to_string(), "-o"]).arg(dest).args(["-w", "%{url_effective}", url]);
        let out = c.output().map_err(|e| HttpError::Offline(format!("{}: {e}", self.curl)))?;
        if !out.status.success() {
            let _ = std::fs::remove_file(dest);
            return Err(match out.status.code() {
                Some(63) => HttpError::TooBig,
                Some(22) => {
                    let e = String::from_utf8_lossy(&out.stderr);
                    let code = e.split("error: ").nth(1).and_then(|s| s.split_whitespace().next()).and_then(|s| s.parse().ok()).unwrap_or(0);
                    HttpError::Status { code, wait: None }
                }
                _ => HttpError::Offline(String::from_utf8_lossy(&out.stderr).trim().to_string()),
            });
        }
        let end = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !url_allowed(&end, self.loopback) {
            let _ = std::fs::remove_file(dest);
            return Err(HttpError::Refused(end));
        }
        if std::fs::metadata(dest).map_or(true, |m| m.len() > max) {
            let _ = std::fs::remove_file(dest);
            return Err(HttpError::TooBig);
        }
        Ok(())
    }
}
