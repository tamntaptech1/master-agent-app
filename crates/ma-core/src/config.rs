use crate::detect::Timing;
use std::path::PathBuf;

#[derive(Clone, Debug)]
pub struct Config {
    /// this executable: what the hooks run (`master-agent hook <event>`)
    pub exe: PathBuf,
    pub sock: Option<PathBuf>,
    pub token: Option<String>,
    /// the outer terminal has 24-bit colour: then (only then) the child gets COLORTERM=truecolor
    pub truecolor: bool,
    pub scrollback: usize,
    pub default_size: (u16, u16),
    /// between the paste and Enter (worker_tmux PAUSE_S)
    pub paste_pause_ms: u64,
    /// how long a send waits for proof that the turn started (worker_tmux SUBMIT_WAIT_S)
    pub ack_wait_ms: u64,
    /// SIGTERM -> SIGKILL grace on kill
    pub kill_grace_ms: u64,
    pub timing: Timing,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            exe: std::env::current_exe().unwrap_or_else(|_| PathBuf::from("master-agent")),
            sock: None,
            token: None,
            truecolor: true,
            scrollback: 10_000,
            default_size: (40, 120),
            paste_pause_ms: 400,
            ack_wait_ms: 3000,
            kill_grace_ms: 3000,
            timing: Timing::default(),
        }
    }
}

/// Variables that name the outer terminal: the child must not assume iTerm/Ghostty/tmux features.
pub fn is_terminal_identity(k: &str) -> bool {
    const PREFIX: [&str; 11] = ["TERM_", "ITERM", "LC_TERMINAL", "TMUX", "KITTY_", "WEZTERM_", "GHOSTTY_", "ALACRITTY_", "VTE_", "WT_", "TERMINFO"];
    k == "TERM" || k == "COLORTERM" || PREFIX.iter().any(|p| k.starts_with(p))
}
