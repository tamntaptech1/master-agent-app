//! The control socket: JSON lines over a unix socket (dir 0700, socket 0600, peer uid checked).
use crate::manager::{Manager, UiEvent};
use crate::pane::ApiErr;
use ma_proto::{code, err, ok, Envelope, Request, PROTO};
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub fn socket_dir() -> PathBuf {
    PathBuf::from(format!("/tmp/master-agent-{}", unsafe { libc::geteuid() }))
}

pub fn bind(path: &Path) -> std::io::Result<UnixListener> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
    }
    if path.exists() {
        if UnixStream::connect(path).is_ok() {
            return Err(std::io::Error::new(std::io::ErrorKind::AddrInUse, "a master-agent already listens there"));
        }
        std::fs::remove_file(path)?;
    }
    let l = UnixListener::bind(path)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    Ok(l)
}

fn peer_is_me(s: &UnixStream) -> bool {
    #[cfg(target_os = "macos")]
    unsafe {
        let (mut uid, mut gid) = (0u32, 0u32);
        libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) == 0 && uid == libc::geteuid()
    }
    #[cfg(not(target_os = "macos"))]
    unsafe {
        let mut cred: libc::ucred = std::mem::zeroed();
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        libc::getsockopt(s.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED, &mut cred as *mut _ as *mut _, &mut len) == 0
            && cred.uid == libc::geteuid()
    }
}

/// Accept connections on a thread; returns at once.
pub fn serve(m: Arc<Manager>, listener: UnixListener) {
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            if !peer_is_me(&conn) {
                continue;
            }
            let m = m.clone();
            std::thread::spawn(move || client(m, conn));
        }
    });
}

fn client(m: Arc<Manager>, conn: UnixStream) {
    let mut authed = m.cfg.token.is_none();
    let Ok(mut out) = conn.try_clone() else { return };
    for line in BufReader::new(conn).lines() {
        let Ok(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Envelope>(&line) {
            Err(e) => err(&Value::Null, code::BAD_REQUEST, e),
            Ok(env) => handle(&m, &env.id, env.req, &mut authed),
        };
        if writeln!(out, "{reply}").is_err() {
            break;
        }
    }
}

fn handle(m: &Arc<Manager>, id: &Value, req: Request, authed: &mut bool) -> Value {
    match req {
        Request::Hello { proto, token } => {
            if proto != PROTO {
                return err(id, code::PROTO_MISMATCH, format!("server speaks proto {PROTO}, client {proto}"));
            }
            if let Some(want) = &m.cfg.token {
                if token.as_deref() != Some(want.as_str()) {
                    return err(id, code::UNAUTHORIZED, "bad token");
                }
            }
            *authed = true;
            return ok(id, json!({"proto": PROTO, "version": env!("CARGO_PKG_VERSION"), "pid": std::process::id(), "hook_settings": m.hook_settings()}));
        }
        Request::Hook { pane, event, payload } => {
            return match m.pane(pane) {
                Ok(p) => {
                    p.on_hook(&event, &payload);
                    ok(id, json!({}))
                }
                Err(e) => fail(id, e),
            };
        }
        _ => {}
    }
    if !*authed {
        return err(id, code::UNAUTHORIZED, "say hello first (with the token)");
    }
    let r: Result<Value, ApiErr> = (|| match req {
        Request::Spawn(spec) => {
            let p = m.spawn(spec)?;
            let pid = p.st.lock().unwrap().pid;
            Ok(json!({"pane": p.id, "pid": pid}))
        }
        Request::Respawn { pane, argv, env, cwd } => {
            let p = m.respawn(pane, argv, env, cwd)?;
            let pid = p.st.lock().unwrap().pid;
            Ok(json!({"pane": p.id, "pid": pid}))
        }
        Request::State { pane } => Ok(m.pane(pane)?.state()),
        Request::List {} => Ok(json!({"panes": m.panes().iter().map(|p| p.state()).collect::<Vec<_>>()})),
        Request::Send { pane, msg_id, text, queue, force, buffered } => m.send(pane, msg_id, text, queue, force, buffered),
        Request::Hold { pane, text } => {
            m.pane(pane)?.hold(text);
            Ok(json!({}))
        }
        Request::Screen { pane, lines, scrollback } => Ok(json!({"rows": m.pane(pane)?.screen_text(lines, scrollback)})),
        Request::Kill { pane, remove, drop_hold } => {
            m.kill(pane, remove, drop_hold)?;
            Ok(json!({}))
        }
        Request::Layout { action, pane } => match m.layout.lock().unwrap().as_ref() {
            Some(f) => f(&action, pane).map_err(|e| ApiErr::new(code::BAD_REQUEST, e)),
            None => Err(ApiErr::new(code::BAD_REQUEST, "no UI attached: layout is not available")),
        },
        Request::Notify { pane, text, level } => {
            let _ = m.sender().try_send(UiEvent::Notify { pane, text, level });
            Ok(json!({}))
        }
        Request::Hello { .. } | Request::Hook { .. } => unreachable!(),
    })();
    match r {
        Ok(v) => ok(id, v),
        Err(e) => fail(id, e),
    }
}

fn fail(id: &Value, e: ApiErr) -> Value {
    err(id, e.code, e.msg)
}
