//! Copy to the system clipboard without terminal-specific APIs. clipboard=auto: local macOS -> pbcopy; local Linux ->
//! wl-copy / xclip / xsel; ssh (or nothing installed) -> OSC 52 write (never read: an OSC 52 read is a data-exfil
//! risk); the in-app register always holds the last copy (prefix p pastes it).
use crate::caps::Caps;
use base64::Engine;
use std::io::Write;
use std::process::{Command, Stdio};

pub const OSC52_MAX: usize = 100_000;

fn pipe(cmd: &str, args: &[&str], text: &str) -> bool {
    let Ok(mut c) = Command::new(cmd).args(args).stdin(Stdio::piped()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    if let Some(mut s) = c.stdin.take() {
        if s.write_all(text.as_bytes()).is_err() {
            return false;
        }
    }
    c.wait().map_or(false, |s| s.success())
}

pub fn osc52(text: &str, tmux: bool) -> String {
    let b64 = base64::engine::general_purpose::STANDARD.encode(text);
    let seq = format!("\x1b]52;c;{b64}\x07");
    if tmux { format!("\x1bPtmux;\x1b{}\x1b\\", seq.replace('\x1b', "\x1b\x1b")) } else { seq }
}

/// Returns the method used ("pbcopy", "xclip", "osc52", "register").
pub fn copy(text: &str, caps: &Caps, out: &mut dyn Write) -> &'static str {
    if !caps.ssh {
        if cfg!(target_os = "macos") && pipe("pbcopy", &[], text) {
            return "pbcopy";
        }
        if cfg!(target_os = "linux") {
            for (c, a) in [("wl-copy", vec![]), ("xclip", vec!["-selection", "clipboard"]), ("xsel", vec!["--clipboard", "--input"])] {
                if pipe(c, &a, text) {
                    return c;
                }
            }
        }
    }
    if caps.osc52 && text.len() <= OSC52_MAX {
        let _ = out.write_all(osc52(text, caps.tmux).as_bytes());
        let _ = out.flush();
        return "osc52";
    }
    "register"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn osc52_is_base64_write_only() {
        let s = osc52("héllo", false);
        assert_eq!(s, "\x1b]52;c;aMOpbGxv\x07");
        assert!(!s.contains(";?"), "never a read request");
        assert!(osc52("x", true).starts_with("\x1bPtmux;"));
    }
}
