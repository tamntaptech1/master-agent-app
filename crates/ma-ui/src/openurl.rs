//! Open a web link a pane shows in the user's browser (a click on it; see Screen::link_at for what counts as one).
use std::process::{Command, Stdio};

/// Ask the system to open an http(s) URL: `open` on macOS, `xdg-open` elsewhere (no shell: the URL is one argument). False when the URL is not a
/// web link or the opener cannot be started.
pub fn open(url: &str) -> bool {
    if !ma_core::screen::is_web(url) {
        return false;
    }
    let opener = if cfg!(target_os = "macos") { "open" } else { "xdg-open" };
    match Command::new(opener).arg(url).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
        Ok(mut child) => {
            // reaped off the UI thread
            std::thread::spawn(move || {
                let _ = child.wait();
            });
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_urls_are_handed_to_the_system() {
        for bad in ["file:///Applications/Calculator.app", "javascript:alert(1)", "ssh://host", "", "https://a b", "-a Calculator", "https://x\n"] {
            assert!(!open(bad), "{bad:?}");
        }
    }
}
