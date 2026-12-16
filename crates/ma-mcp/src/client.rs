//! A client of the control socket for the stdio server and `doctor` (no token: the role comes from the caller's process ancestry).
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::Duration;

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
            let s = UnixStream::connect(&self.sock).map_err(|e| format!("cannot reach the window at {}: {e}", self.sock.display()))?;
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
        match self.once(&fields) {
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
