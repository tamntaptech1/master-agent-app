//! A client of the control socket for the stdio server and `doctor` (no token: the role comes from the caller's process ancestry).
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

/// Connect to the window's socket, trying again every 50 ms until `budget` is spent when it is not there (yet): the daemon may be between two
/// lives of its socket. Only a failed connect is retried (nothing was sent), so a request is never delivered twice by this.
pub fn connect_retry(sock: &std::path::Path, budget: Duration) -> std::io::Result<UnixStream> {
    let end = std::time::Instant::now() + budget;
    loop {
        match UnixStream::connect(sock) {
            Ok(s) => return Ok(s),
            Err(e) if std::time::Instant::now() + Duration::from_millis(50) < end && matches!(e.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::ConnectionRefused) => {
                std::thread::sleep(Duration::from_millis(50));
            }
            Err(e) => return Err(e),
        }
    }
}

/// How long a hook or an MCP call waits for a socket that is not there (the hook has 2 s in all).
pub const CONNECT_BUDGET: Duration = Duration::from_millis(1200);

pub struct Client {
    sock: PathBuf,
    conn: Option<(UnixStream, BufReader<UnixStream>)>,
    next: u64,
    timeout: Duration,
}

impl Client {
    pub fn new(sock: impl Into<PathBuf>) -> Client {
        Client { sock: sock.into(), conn: None, next: 1, timeout: Duration::from_secs(120) }
    }

    /// The window's socket from MASTER_AGENT_SOCK (set in every pane's environment).
    pub fn from_env() -> Result<Client, String> {
        match std::env::var("MASTER_AGENT_SOCK") {
            Ok(s) if !s.is_empty() => Ok(Client::new(s)),
            _ => Err("MASTER_AGENT_SOCK is not set: this process is not inside a master-agent window".into()),
        }
    }

    pub fn with_timeout(mut self, t: Duration) -> Client {
        self.timeout = t;
        self
    }

    fn connect(&mut self) -> Result<(), String> {
        if self.conn.is_none() {
            let s = connect_retry(&self.sock, CONNECT_BUDGET).map_err(|e| format!("cannot reach the window at {}: {e}", self.sock.display()))?;
            s.set_read_timeout(Some(self.timeout)).ok();
            s.set_write_timeout(Some(Duration::from_secs(10))).ok();
            let r = BufReader::new(s.try_clone().map_err(|e| e.to_string())?);
            self.conn = Some((s, r));
        }
        Ok(())
    }

    fn once(&mut self, req: &Value) -> Result<Value, String> {
        self.connect()?;
        let (w, r) = self.conn.as_mut().unwrap();
        writeln!(w, "{req}").map_err(|e| e.to_string())?;
        let mut line = String::new();
        let n = r.read_line(&mut line).map_err(|e| e.to_string())?;
        if n == 0 {
            return Err("the window closed the connection".into());
        }
        serde_json::from_str(&line).map_err(|e| format!("bad reply: {e}"))
    }

    /// One request, one reply (the whole reply object: check `ok`). A dropped connection is retried once on a fresh one
    /// (every op that matters is idempotent per msg_id, and a tool call that never reached the window is the common case).
    pub fn request(&mut self, op: &str, mut fields: Value) -> Result<Value, String> {
        let id = self.next;
        self.next += 1;
        fields["id"] = json!(id);
        fields["op"] = json!(op);
        // the window answered "send it again" (it is handing its panes to a daemon, the request was not looked at): the new owner of the socket takes it
        let mut again = 0;
        let mut r = self.once(&fields);
        while matches!(&r, Ok(v) if v["code"] == "handoff") && again < 100 {
            again += 1;
            self.conn = None;
            std::thread::sleep(Duration::from_millis(100));
            r = self.once(&fields);
        }
        match r {
            Ok(v) => Ok(v),
            Err(first) => {
                self.conn = None;
                self.once(&fields).map_err(|second| if first == second { first } else { format!("{first}; retry: {second}") })
            }
        }
    }
}

/// The error text of a failed reply: `code: message`.
pub fn reply_error(v: &Value) -> String {
    format!("{}: {}", v["code"].as_str().unwrap_or("error"), v["error"].as_str().unwrap_or("failed"))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A call made while the window's socket is briefly absent (its daemon between two lives of the socket) lands once it is back.
    #[test]
    fn a_request_made_while_the_socket_is_briefly_absent_still_lands() {
        let dir = std::env::temp_dir().join(format!("ma-mcp-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let sock = dir.join("late.sock");
        let s2 = sock.clone();
        let server = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            let l = std::os::unix::net::UnixListener::bind(&s2).unwrap();
            let (conn, _) = l.accept().unwrap();
            let mut r = BufReader::new(conn.try_clone().unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
            let mut w = conn;
            writeln!(w, "{}", json!({"id": 1, "ok": true, "echo": line.trim()})).unwrap();
        });
        let mut c = Client::new(&sock);
        let r = c.request("whoami", json!({})).expect("the request landed after the socket came back");
        assert_eq!(r["ok"], true, "{r}");
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// With no socket at all the wait is bounded and the error names the socket.
    #[test]
    fn no_socket_at_all_fails_within_the_budget() {
        let started = std::time::Instant::now();
        let e = Client::new("/tmp/ma-no-such-socket-xyz").request("whoami", json!({})).unwrap_err();
        assert!(e.contains("cannot reach the window") && started.elapsed() < Duration::from_secs(4), "{e} {:?}", started.elapsed());
    }
}
