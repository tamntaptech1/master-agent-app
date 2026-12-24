//! The browser page: one request head, the Host and Origin checks, the static assets and their headers. A WebSocket upgrade is handed on with the head's bytes.
use std::io::{Read, Write};
use std::net::TcpStream;
use std::time::{Duration, Instant};

const INDEX: &str = include_str!("../../web/index.html");
const APP_JS: &str = include_str!("../../web/app.js");
const MD_JS: &str = include_str!("../../web/md.js");
const WIRE_JS: &str = include_str!("../../web/wire.js");
const CRYPTO_JS: &str = include_str!("../../web/crypto.js");
const APP_CSS: &str = include_str!("../../web/app.css");

pub fn asset(path: &str) -> Option<(&'static str, &'static str)> {
    Some(match path {
        "/" | "/index.html" => ("text/html; charset=utf-8", INDEX),
        "/app.css" => ("text/css; charset=utf-8", APP_CSS),
        "/app.js" => ("application/javascript; charset=utf-8", APP_JS),
        "/md.js" => ("application/javascript; charset=utf-8", MD_JS),
        "/wire.js" => ("application/javascript; charset=utf-8", WIRE_JS),
        "/crypto.js" => ("application/javascript; charset=utf-8", CRYPTO_JS),
        _ => return None,
    })
}

#[derive(Debug, PartialEq, Eq)]
pub struct Head {
    pub path: String,
    pub host: String,
    pub origin: Option<String>,
    pub upgrade: bool,
}

const MAX_HEAD: usize = 8192;
pub const HEAD_WAIT: Duration = Duration::from_secs(5);

/// Parse a request head from `buf`: None = not complete yet, Some(Err) = not acceptable (not a GET, malformed), Some(Ok) = the head.
pub fn parse_head(buf: &[u8]) -> Option<Result<Head, ()>> {
    let mut hs = [httparse::EMPTY_HEADER; 32];
    let mut req = httparse::Request::new(&mut hs);
    match req.parse(buf) {
        Ok(httparse::Status::Complete(_)) => {
            let h = |name: &str| req.headers.iter().find(|h| h.name.eq_ignore_ascii_case(name)).and_then(|h| std::str::from_utf8(h.value).ok()).map(str::to_string);
            if req.method != Some("GET") {
                return Some(Err(()));
            }
            let (Some(path), Some(host)) = (req.path, h("host")) else { return Some(Err(())) };
            let upgrade = h("upgrade").is_some_and(|u| u.eq_ignore_ascii_case("websocket"));
            Some(Ok(Head { path: path.split('?').next().unwrap_or("").to_string(), host, origin: h("origin"), upgrade }))
        }
        Ok(httparse::Status::Partial) if buf.len() < MAX_HEAD => None,
        _ => Some(Err(())),
    }
}

/// Read one request head: blocks on the socket (no polling), gives up after `HEAD_WAIT`. `buf` keeps every byte read (the upgrade needs them).
pub fn read_head(tcp: &mut TcpStream, buf: &mut Vec<u8>) -> Option<Head> {
    let began = Instant::now();
    let mut chunk = [0u8; 2048];
    loop {
        if let Some(r) = parse_head(buf) {
            return r.ok();
        }
        let left = HEAD_WAIT.checked_sub(began.elapsed())?;
        tcp.set_read_timeout(Some(left.max(Duration::from_millis(1)))).ok()?;
        match tcp.read(&mut chunk) {
            Ok(0) | Err(_) => return None,
            Ok(n) => buf.extend_from_slice(&chunk[..n]),
        }
    }
}

/// The only Host the page answers to: the name it is served under. A DNS name an attacker points at this Mac (rebinding) carries another Host.
pub fn host_ok(hosts: &[String], host: &str) -> bool {
    hosts.iter().any(|h| h == host)
}

/// Who may open the socket. `web`: the Host of the HTTPS page, on the listener behind it, where only that page may. None, on a plain address:
/// only what is not a browser (the app sends no Origin; a browser always does), so no page works over plain HTTP.
pub fn socket_ok(web: Option<&str>, origin: Option<&str>) -> bool {
    match web {
        Some(host) => origin.and_then(|o| o.strip_prefix("https://")) == Some(host),
        None => origin.is_none(),
    }
}

pub fn respond(tcp: &mut TcpStream, status: &str, ctype: &str, body: &[u8], host: &str) {
    // the page and its socket only ever talk to this one origin
    let csp = format!("default-src 'none'; script-src 'self'; style-src 'self'; img-src 'self' data:; font-src 'self'; connect-src 'self' wss://{host}; base-uri 'none'; form-action 'none'; frame-ancestors 'none'");
    let _ = write!(
        tcp,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nReferrer-Policy: no-referrer\r\nX-Frame-Options: DENY\r\nX-Content-Type-Options: nosniff\r\nCross-Origin-Resource-Policy: same-origin\r\nContent-Security-Policy: {csp}\r\nConnection: close\r\n\r\n",
        body.len()
    );
    let _ = tcp.write_all(body);
    let _ = tcp.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hosts() -> Vec<String> {
        vec!["192.168.1.10:7788".into()]
    }

    #[test]
    fn only_the_bound_address_is_a_host() {
        assert!(host_ok(&hosts(), "192.168.1.10:7788"));
        for bad in ["evil.example.com", "evil.example.com:7788", "192.168.1.10", "192.168.1.10:80", "127.0.0.1:7788", "192.168.1.10:7788.evil.com", ""] {
            assert!(!host_ok(&hosts(), bad), "{bad}");
        }
    }

    #[test]
    fn a_websocket_origin_is_the_https_page_or_no_browser_at_all() {
        let web = Some("mac.t.ts.net:8443");
        assert!(socket_ok(web, Some("https://mac.t.ts.net:8443")));
        for bad in [None, Some("http://mac.t.ts.net:8443"), Some("https://mac.t.ts.net"), Some("https://mac.t.ts.net:8443.evil.com"), Some("https://evil.example.com"), Some("null")] {
            assert!(!socket_ok(web, bad), "{bad:?}");
        }
        assert!(socket_ok(None, None), "the app, on the plain address");
        for bad in ["http://192.168.1.10:7788", "https://192.168.1.10:7788", "null"] {
            assert!(!socket_ok(None, Some(bad)), "no browser page on a plain address: {bad}");
        }
    }

    #[test]
    fn a_head_is_read_when_whole_and_only_for_a_get() {
        let get = b"GET /app.js?x=1 HTTP/1.1\r\nHost: a:1\r\nOrigin: http://a:1\r\nUpgrade: WebSocket\r\n\r\n";
        assert_eq!(parse_head(&get[..20]), None, "half a head: wait");
        let h = parse_head(get).unwrap().unwrap();
        assert_eq!((h.path.as_str(), h.host.as_str(), h.origin.as_deref(), h.upgrade), ("/app.js", "a:1", Some("http://a:1"), true));
        assert!(parse_head(b"POST / HTTP/1.1\r\nHost: a\r\n\r\n").unwrap().is_err());
        assert!(parse_head(b"GET / HTTP/1.1\r\n\r\n").unwrap().is_err(), "no Host");
        assert!(parse_head(&vec![b'a'; MAX_HEAD + 1]).unwrap().is_err(), "a head that never ends");
    }

    #[test]
    fn the_csp_allows_no_script_but_our_own() {
        // built by respond(); the assets it serves must not need more
        for (_, body) in ["/", "/app.js", "/md.js", "/wire.js", "/crypto.js"].iter().filter_map(|p| asset(p)) {
            assert!(!body.contains("eval("), "no eval");
        }
        let (_, index) = asset("/").unwrap();
        assert!(!index.contains("<script>") && !index.contains("onclick="), "no inline script in the page");
    }

    #[test]
    fn the_page_loads_only_its_own_files_and_every_one_of_them_is_served() {
        let (ct, index) = asset("/").unwrap();
        assert!(ct.starts_with("text/html"));
        // every src/href of the page is a path on this server (no CDN, no font service), and each of them is an embedded asset
        let mut refs = vec![];
        for attr in ["src=\"", "href=\""] {
            for part in index.split(attr).skip(1) {
                refs.push(part.split('"').next().unwrap().to_string());
            }
        }
        assert!(refs.len() >= 5, "{refs:?}");
        for r in refs {
            if r.starts_with("data:") || r.starts_with('#') {
                continue;
            }
            assert!(r.starts_with('/') && !r.starts_with("//"), "{r} leaves this server");
            assert!(asset(&r).is_some(), "{r} is not embedded");
        }
        assert_eq!(asset("/app.css").unwrap().0, "text/css; charset=utf-8");
        for (_, body) in ["/app.js", "/md.js", "/wire.js", "/app.css"].iter().filter_map(|p| asset(p)) {
            assert!(!body.contains("https://"), "nothing is fetched from the internet");
        }
    }
}
