//! A fake GitHub on 127.0.0.1 (the real http.rs, the real curl) and a throw-away install: nothing here touches the network, the home folder or the real config.
#![allow(dead_code)]
use ma_update::{Config, Handle, Updater};
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct Req {
    pub path: String,
    pub if_none_match: Option<String>,
    pub headers: Vec<String>,
}

#[derive(Clone, Debug)]
pub enum Fault {
    Status(u16),
    /// 403 with a reset time this many seconds ahead
    RateLimited(u64),
    /// promise more bytes than are sent
    Truncate,
    /// answer after this long
    Hang(u64),
}

#[derive(Default)]
struct Inner {
    api_body: Option<String>,
    etag: String,
    assets: HashMap<String, Vec<u8>>,
    log: Vec<Req>,
    api_fault: Option<Fault>,
    asset_fault: Option<Fault>,
    asset_delay_ms: u64,
}

pub struct Server {
    pub base: String,
    inner: Arc<Mutex<Inner>>,
}

impl Server {
    pub fn start() -> Server {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let inner = Arc::new(Mutex::new(Inner::default()));
        let i2 = inner.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let i = i2.clone();
                std::thread::spawn(move || serve(s, i));
            }
        });
        Server { base, inner }
    }

    pub fn requests(&self) -> Vec<Req> {
        self.inner.lock().unwrap().log.clone()
    }
    pub fn api_requests(&self) -> Vec<Req> {
        self.requests().into_iter().filter(|r| r.path.ends_with("/releases/latest")).collect()
    }
    pub fn downloads(&self, suffix: &str) -> usize {
        self.requests().iter().filter(|r| r.path.starts_with("/dl/") && r.path.ends_with(suffix)).count()
    }
    pub fn api_fault(&self, f: Option<Fault>) {
        self.inner.lock().unwrap().api_fault = f;
    }
    pub fn asset_fault(&self, f: Option<Fault>) {
        self.inner.lock().unwrap().asset_fault = f;
    }
    pub fn asset_delay_ms(&self, ms: u64) {
        self.inner.lock().unwrap().asset_delay_ms = ms;
    }
    /// The API says there is no release at all.
    pub fn nothing(&self) {
        self.inner.lock().unwrap().api_body = Some("{\"message\":\"Not Found\"}".into());
    }

    pub fn publish(&self, version: &str) -> Publish<'_> {
        Publish { s: self, tag: format!("v{version}"), version: version.into(), target: "test".into(), draft: false, prerelease: false, says: version.into(), tar: None, sha_hash: None, sha_name: None, digest: None, announced_size: None, no_sha: false, stub: None, signature: Signed::ByTestKey }
    }
}

fn serve(mut s: TcpStream, inner: Arc<Mutex<Inner>>) {
    let _ = s.set_read_timeout(Some(Duration::from_secs(5)));
    let mut buf = vec![];
    let mut b = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut b) {
            Ok(0) | Err(_) => return,
            Ok(n) => buf.extend_from_slice(&b[..n]),
        }
    }
    let text = String::from_utf8_lossy(&buf).into_owned();
    let mut lines = text.lines();
    let path = lines.next().unwrap_or("").split_whitespace().nth(1).unwrap_or("").to_string();
    let headers: Vec<String> = lines.take_while(|l| !l.is_empty()).map(String::from).collect();
    let inm = headers.iter().find_map(|h| h.strip_prefix("If-None-Match: ").map(String::from));
    let (resp, delay): (Vec<u8>, u64);
    {
        let mut g = inner.lock().unwrap();
        g.log.push(Req { path: path.clone(), if_none_match: inm.clone(), headers });
        let is_api = path.starts_with("/repos/") && path.ends_with("/releases/latest");
        let fault = if is_api { g.api_fault.clone() } else { g.asset_fault.clone() };
        delay = if is_api { 0 } else { g.asset_delay_ms };
        let mk = |status: &str, extra: &str, body: &[u8], declared: usize| {
            let mut r = format!("HTTP/1.1 {status}\r\nContent-Length: {declared}\r\nConnection: close\r\n{extra}\r\n").into_bytes();
            r.extend_from_slice(body);
            r
        };
        resp = match fault {
            Some(Fault::Status(c)) => mk(&format!("{c} Err"), "", b"oops", 4),
            Some(Fault::RateLimited(secs)) => {
                let reset = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs() + secs;
                mk("403 Forbidden", &format!("X-RateLimit-Remaining: 0\r\nX-RateLimit-Reset: {reset}\r\n"), b"rate limited", 12)
            }
            Some(Fault::Truncate) => mk("200 OK", "", b"{\"tag_name\":", 500),
            Some(Fault::Hang(ms)) => {
                drop(g);
                std::thread::sleep(Duration::from_millis(ms));
                return;
            }
            None if is_api => match g.api_body.clone() {
                None => mk("404 Not Found", "", b"{}", 2),
                Some(body) if inm.as_deref() == Some(g.etag.as_str()) && body.starts_with('{') && !body.contains("Not Found") => mk("304 Not Modified", &format!("ETag: {}\r\n", g.etag), b"", 0),
                Some(body) => mk("200 OK", &format!("ETag: {}\r\nContent-Type: application/json\r\n", g.etag), body.as_bytes(), body.len()),
            },
            None => match g.assets.get(path.trim_start_matches("/dl/")) {
                Some(bytes) => mk("200 OK", "", bytes, bytes.len()),
                None => mk("404 Not Found", "", b"no", 2),
            },
        };
    }
    std::thread::sleep(Duration::from_millis(delay));
    let _ = s.write_all(&resp);
}

pub enum Kind {
    File(Vec<u8>, u32),
    Dir,
    Symlink(String),
}

/// A ustar archive, gzipped: names and kinds exactly as given (the system tar would refuse to write the hostile ones).
pub fn tar_gz(entries: &[(&str, Kind)]) -> Vec<u8> {
    let mut tar = vec![];
    for (name, kind) in entries {
        let mut h = [0u8; 512];
        h[..name.len()].copy_from_slice(name.as_bytes());
        let (mode, size, flag, link): (u32, usize, u8, &str) = match kind {
            Kind::File(d, m) => (*m, d.len(), b'0', ""),
            Kind::Dir => (0o755, 0, b'5', ""),
            Kind::Symlink(t) => (0o777, 0, b'2', t.as_str()),
        };
        h[100..108].copy_from_slice(format!("{mode:07o}\0").as_bytes());
        h[108..116].copy_from_slice(b"0000000\0");
        h[116..124].copy_from_slice(b"0000000\0");
        h[124..136].copy_from_slice(format!("{size:011o}\0").as_bytes());
        h[136..148].copy_from_slice(b"00000000000\0");
        h[148..156].copy_from_slice(b"        ");
        h[156] = flag;
        h[157..157 + link.len()].copy_from_slice(link.as_bytes());
        h[257..263].copy_from_slice(b"ustar\0");
        h[263..265].copy_from_slice(b"00");
        let sum: u32 = h.iter().map(|b| *b as u32).sum();
        h[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
        tar.extend_from_slice(&h);
        if let Kind::File(d, _) = kind {
            tar.extend_from_slice(d);
            tar.extend(std::iter::repeat(0u8).take((512 - d.len() % 512) % 512));
        }
    }
    tar.extend(std::iter::repeat(0u8).take(1024));
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("a.tar");
    std::fs::write(&p, &tar).unwrap();
    let out = std::process::Command::new("gzip").args(["-n", "-c"]).arg(&p).output().unwrap();
    assert!(out.status.success());
    out.stdout
}

pub fn stub(says: &str) -> Vec<u8> {
    format!("#!/bin/sh\nif [ \"$1\" = hold ]; then sleep 30; exit 0; fi\necho master-agent {says}\n").into_bytes()
}

/// The key this test run signs releases with (the updater under test is told its public half).
pub fn test_key() -> &'static minisign::KeyPair {
    static KEY: std::sync::OnceLock<minisign::KeyPair> = std::sync::OnceLock::new();
    KEY.get_or_init(new_key)
}

pub fn new_key() -> minisign::KeyPair {
    minisign::KeyPair::generate_unencrypted_keypair(minisign::KeyAlgorithm::Ed25519).unwrap()
}

pub fn test_public_key() -> String {
    test_key().pk.to_base64()
}

/// What `minisign -S` writes for `data`.
pub fn sign(data: &[u8], key: &minisign::KeyPair) -> String {
    minisign::sign(None, &key.sk, std::io::Cursor::new(data), None, None).unwrap().into_string()
}

pub struct Publish<'a> {
    s: &'a Server,
    tag: String,
    version: String,
    target: String,
    draft: bool,
    prerelease: bool,
    says: String,
    tar: Option<Vec<u8>>,
    sha_hash: Option<String>,
    sha_name: Option<String>,
    digest: Option<String>,
    announced_size: Option<u64>,
    no_sha: bool,
    stub: Option<Vec<u8>>,
    signature: Signed,
}

enum Signed {
    ByTestKey,
    /// this text as the .minisig
    With(String),
    No,
}

impl<'a> Publish<'a> {
    pub fn tag(mut self, t: &str) -> Self {
        self.tag = t.into();
        self
    }
    pub fn draft(mut self) -> Self {
        self.draft = true;
        self
    }
    pub fn prerelease(mut self) -> Self {
        self.prerelease = true;
        self
    }
    /// what the binary answers to `--version`
    pub fn says(mut self, v: &str) -> Self {
        self.says = v.into();
        self
    }
    pub fn payload(mut self, bytes: Vec<u8>) -> Self {
        self.stub = Some(bytes);
        self
    }
    pub fn target(mut self, t: &str) -> Self {
        self.target = t.into();
        self
    }
    pub fn tar(mut self, bytes: Vec<u8>) -> Self {
        self.tar = Some(bytes);
        self
    }
    pub fn sha_hash(mut self, h: &str) -> Self {
        self.sha_hash = Some(h.into());
        self
    }
    pub fn sha_names(mut self, n: &str) -> Self {
        self.sha_name = Some(n.into());
        self
    }
    pub fn digest(mut self, d: &str) -> Self {
        self.digest = Some(d.into());
        self
    }
    pub fn announced_size(mut self, n: u64) -> Self {
        self.announced_size = Some(n);
        self
    }
    pub fn no_sha(mut self) -> Self {
        self.no_sha = true;
        self
    }

    pub fn signature(mut self, text: String) -> Self {
        self.signature = Signed::With(text);
        self
    }
    pub fn unsigned(mut self) -> Self {
        self.signature = Signed::No;
        self
    }

    pub fn send(self) -> String {
        let stem = format!("master-agent-v{}-{}", self.version, self.target);
        let tar = self.tar.unwrap_or_else(|| {
            tar_gz(&[
                (&format!("{stem}/"), Kind::Dir),
                (&format!("{stem}/master-agent"), Kind::File(self.stub.clone().unwrap_or_else(|| stub(&self.says)), 0o755)),
                (&format!("{stem}/LICENSE"), Kind::File(b"MIT".to_vec(), 0o644)),
                (&format!("{stem}/README.md"), Kind::File(b"readme".to_vec(), 0o644)),
                (&format!("{stem}/CHANGELOG.md"), Kind::File(b"changes".to_vec(), 0o644)),
            ])
        });
        let tar_name = format!("{stem}.tar.gz");
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join("t");
        std::fs::write(&p, &tar).unwrap();
        let real = ma_update::verify::sha256_file(&p).unwrap();
        let sha_text = format!("{}  {}\n", self.sha_hash.clone().unwrap_or(real.clone()), self.sha_name.clone().unwrap_or(tar_name.clone()));
        let mut assets = vec![serde_json::json!({"name": tar_name, "size": self.announced_size.unwrap_or(tar.len() as u64), "digest": format!("sha256:{}", self.digest.clone().unwrap_or(real.clone())),
            "browser_download_url": format!("{}/dl/{}", self.s.base, tar_name)})];
        let minisig = match self.signature {
            Signed::ByTestKey => Some(sign(&tar, test_key())),
            Signed::With(s) => Some(s),
            Signed::No => None,
        };
        let mut g = self.s.inner.lock().unwrap();
        if let Some(s) = minisig {
            let n = format!("{tar_name}.minisig");
            assets.push(serde_json::json!({"name": n, "size": s.len(), "browser_download_url": format!("{}/dl/{}", self.s.base, n)}));
            g.assets.insert(n, s.into_bytes());
        }
        g.assets.insert(tar_name.clone(), tar);
        if !self.no_sha {
            let n = format!("{tar_name}.sha256");
            assets.push(serde_json::json!({"name": n, "size": sha_text.len(), "browser_download_url": format!("{}/dl/{}", self.s.base, n)}));
            g.assets.insert(n, sha_text.into_bytes());
        }
        let body = serde_json::json!({"tag_name": self.tag, "draft": self.draft, "prerelease": self.prerelease, "assets": assets}).to_string();
        g.etag = format!("\"{:x}\"", body.bytes().fold(14695981039346656037u64, |h, b| (h ^ b as u64).wrapping_mul(1099511628211)));
        g.api_body = Some(body);
        real
    }
}

pub struct Env {
    pub dir: tempfile::TempDir,
    pub server: Server,
    pub exe: PathBuf,
    pub state: PathBuf,
    pub settings: PathBuf,
}

impl Env {
    /// An install running 0.1.0 (a stub script) beside a fake release server.
    pub fn new() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let bin = root.join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        let exe = bin.join("master-agent");
        std::fs::write(&exe, stub("0.1.0")).unwrap();
        std::fs::set_permissions(&exe, std::os::unix::fs::PermissionsExt::from_mode(0o755)).unwrap();
        Env { state: root.join("state/master-agent"), settings: root.join("config/ui.toml"), exe, server: Server::start(), dir }
    }

    pub fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path()).unwrap()
    }

    pub fn cfg(&self) -> Config {
        let base = self.server.base.clone();
        let st = self.root().join("state");
        let env = move |k: &str| match k {
            "MASTER_AGENT_UPDATE_API" => Some(base.clone()),
            "XDG_STATE_HOME" => Some(st.to_string_lossy().into_owned()),
            _ => None,
        };
        let mut c = Config::detect("0.1.0", None, false, self.settings.clone(), &env);
        c.public_key = test_public_key();
        c.exe = self.exe.clone();
        c.home = None;
        c
    }

    pub fn updater(&self) -> Handle {
        Updater::new(self.cfg())
    }

    pub fn exe_bytes(&self) -> Vec<u8> {
        std::fs::read(&self.exe).unwrap()
    }

    /// What the installed binary answers to `--version`.
    pub fn says(&self) -> String {
        says(&self.exe)
    }

    pub fn st(&self) -> ma_update::state::State {
        ma_update::state::State::load(&self.state)
    }

    pub fn staging_is_empty(&self) -> bool {
        std::fs::read_dir(self.state.join("staging")).map_or(true, |mut d| d.next().is_none())
    }

    /// No `.master-agent.*` temp file beside the binary.
    pub fn exe_dir_is_clean(&self) -> bool {
        std::fs::read_dir(self.exe.parent().unwrap()).unwrap().flatten().all(|e| !e.file_name().to_string_lossy().starts_with(".master-agent."))
    }
}

pub fn says(p: &Path) -> String {
    let o = std::process::Command::new(p).arg("--version").output().unwrap();
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}
