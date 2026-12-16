//! PTY hosting behind a trait (portable-pty today; an openpty+fork replacement is a one-file change).
use portable_pty::{native_pty_system, ChildKiller, CommandBuilder, MasterPty, PtySize};
use std::collections::BTreeMap;
use std::io::{Read, Write};

pub struct Spawned {
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
    pub ctl: Box<dyn PtyCtl>,
    pub waiter: Box<dyn FnOnce() -> i32 + Send>,
    pub pid: u32,
}

pub trait PtyCtl: Send {
    fn resize(&self, rows: u16, cols: u16);
    fn signal(&self, sig: i32);
    fn kill(&mut self);
}

struct Ctl {
    master: Box<dyn MasterPty + Send>,
    killer: Box<dyn ChildKiller + Send + Sync>,
    pid: u32,
}

impl PtyCtl for Ctl {
    fn resize(&self, rows: u16, cols: u16) {
        let _ = self.master.resize(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 });
    }
    fn signal(&self, sig: i32) {
        unsafe {
            libc::kill(self.pid as i32, sig);
        }
    }
    fn kill(&mut self) {
        let _ = self.killer.kill();
    }
}

pub fn spawn(argv: &[String], cwd: &str, env: &BTreeMap<String, String>, rows: u16, cols: u16) -> Result<Spawned, String> {
    let pair = native_pty_system()
        .openpty(PtySize { rows, cols, pixel_width: 0, pixel_height: 0 })
        .map_err(|e| e.to_string())?;
    let mut b = CommandBuilder::new(argv.first().ok_or("empty argv")?);
    for a in &argv[1..] {
        b.arg(a);
    }
    b.cwd(cwd);
    b.env_clear();
    for (k, v) in env {
        b.env(k, v);
    }
    let mut child = pair.slave.spawn_command(b).map_err(|e| e.to_string())?;
    drop(pair.slave);
    let pid = child.process_id().unwrap_or(0);
    let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let killer = child.clone_killer();
    let waiter = Box::new(move || match child.wait() {
        Ok(st) => st.exit_code() as i32,
        Err(_) => -1,
    });
    Ok(Spawned { reader, writer, ctl: Box::new(Ctl { master: pair.master, killer, pid }), waiter, pid })
}
