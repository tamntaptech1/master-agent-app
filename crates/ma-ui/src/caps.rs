//! What the outer terminal can do, from the environment only (no terminal-specific API). Section 8 of the plan.
use ratatui::style::Color;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Depth {
    True,
    C256,
    C16,
}

#[derive(Clone, Debug)]
pub struct Caps {
    pub depth: Depth,
    pub mouse: bool,
    pub paste: bool,
    pub osc52: bool,
    /// the links of a pane are passed on to the terminal as OSC 8 (false: Terminal.app, which has none, or the profile says "no-osc8")
    pub osc8: bool,
    pub ssh: bool,
    /// colour on the state dots (false: NO_COLOR is set)
    pub color: bool,
    /// the state dots move (false: MASTER_AGENT_REDUCE_MOTION is set, or the profile says "reduce-motion")
    pub motion: bool,
    /// box and mark characters (false: the profile says "ascii"; the board then draws with plain ASCII)
    pub unicode: bool,
    pub tmux: bool,
    pub profile: String,
}

pub fn detect(get: &dyn Fn(&str) -> Option<String>) -> Result<Caps, String> {
    let term = get("TERM").unwrap_or_default();
    if term.is_empty() || term == "dumb" || term == "linux" {
        return Err(format!("baseline: TERM={term:?} has no xterm-style cursor addressing; run master-agent in a terminal emulator"));
    }
    let loc = ["LC_ALL", "LC_CTYPE", "LANG"].iter().find_map(|k| get(k).filter(|v| !v.is_empty())).unwrap_or_default().to_lowercase();
    if !(loc.contains("utf-8") || loc.contains("utf8")) {
        return Err("baseline: no UTF-8 locale (set LANG=en_US.UTF-8)".into());
    }
    let ct = get("COLORTERM").unwrap_or_default().to_lowercase();
    let prog = get("TERM_PROGRAM").unwrap_or_default();
    let mut depth = if ct == "truecolor" || ct == "24bit" {
        Depth::True
    } else if term.contains("256color") || term.contains("ghostty") || term.contains("kitty") || prog == "Apple_Terminal" {
        Depth::C256
    } else {
        Depth::C16
    };
    let mut c = Caps {
        depth,
        mouse: true,
        paste: true,
        osc52: prog != "Apple_Terminal",
        osc8: prog != "Apple_Terminal",
        color: !get("NO_COLOR").is_some_and(|v| !v.is_empty()),
        motion: !get("MASTER_AGENT_REDUCE_MOTION").is_some_and(|v| !v.is_empty() && v != "0"),
        unicode: true,
        ssh: get("SSH_CONNECTION").map_or(false, |v| !v.is_empty()),
        tmux: get("TMUX").map_or(false, |v| !v.is_empty()) || term.starts_with("screen") || term.starts_with("tmux"),
        profile: "auto".into(),
    };
    // test and support profiles: MASTER_AGENT_PROFILE=256color,no-mouse,...
    if let Some(p) = get("MASTER_AGENT_PROFILE") {
        for part in p.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match part {
                "full" => depth = Depth::True,
                "256color" => depth = Depth::C256,
                "16color" => depth = Depth::C16,
                "no-mouse" => c.mouse = false,
                "no-paste" => c.paste = false,
                "no-osc52" => c.osc52 = false,
                "no-osc8" => c.osc8 = false,
                "reduce-motion" => c.motion = false,
                "ascii" => c.unicode = false,
                _ => {}
            }
        }
        c.depth = depth;
        c.profile = p;
    }
    Ok(c)
}

pub fn from_env() -> Result<Caps, String> {
    detect(&|k| std::env::var(k).ok())
}

fn cube(v: u8) -> u8 {
    if v < 48 { 0 } else if v < 115 { 1 } else { ((v as u16 - 35) / 40) as u8 }
}

pub fn rgb_to_256(r: u8, g: u8, b: u8) -> u8 {
    if r == g && g == b {
        return if r < 8 { 16 } else if r > 248 { 231 } else { 232 + ((r as u16 - 8) * 24 / 247) as u8 };
    }
    16 + 36 * cube(r) + 6 * cube(g) + cube(b)
}

pub(crate) fn idx_to_rgb(i: u8) -> (u8, u8, u8) {
    match i {
        0..=15 => [(0, 0, 0), (205, 0, 0), (0, 205, 0), (205, 205, 0), (0, 0, 238), (205, 0, 205), (0, 205, 205), (229, 229, 229),
                   (127, 127, 127), (255, 0, 0), (0, 255, 0), (255, 255, 0), (92, 92, 255), (255, 0, 255), (0, 255, 255), (255, 255, 255)][i as usize],
        16..=231 => {
            let n = i - 16;
            let f = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            (f(n / 36), f(n / 6 % 6), f(n % 6))
        }
        _ => {
            let g = 8 + 10 * (i - 232);
            (g, g, g)
        }
    }
}

pub fn to_16(r: u8, g: u8, b: u8) -> u8 {
    (0..16u8)
        .min_by_key(|i| {
            let (pr, pg, pb) = idx_to_rgb(*i);
            let d = |a: u8, b: u8| (a as i32 - b as i32).pow(2);
            d(r, pr) + d(g, pg) + d(b, pb)
        })
        .unwrap()
}

pub fn named(i: u8) -> Color {
    [Color::Black, Color::Red, Color::Green, Color::Yellow, Color::Blue, Color::Magenta, Color::Cyan, Color::Gray,
     Color::DarkGray, Color::LightRed, Color::LightGreen, Color::LightYellow, Color::LightBlue, Color::LightMagenta, Color::LightCyan, Color::White][i as usize & 15]
}

/// The child's colour as the outer terminal can show it. Indexed 0-15 and the default colours are passed through
/// as they are (the user's theme and transparency win); only RGB / 256 are reduced.
pub fn color(c: ma_core::screen::Color, depth: Depth) -> Color {
    use ma_core::screen::Color as C;
    match c {
        C::Default => Color::Reset,
        C::Idx(i) if i < 16 => named(i),
        C::Idx(i) => match depth {
            Depth::C16 => {
                let (r, g, b) = idx_to_rgb(i);
                named(to_16(r, g, b))
            }
            _ => Color::Indexed(i),
        },
        C::Rgb(r, g, b) => match depth {
            Depth::True => Color::Rgb(r, g, b),
            Depth::C256 => Color::Indexed(rgb_to_256(r, g, b)),
            Depth::C16 => named(to_16(r, g, b)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let m: HashMap<String, String> = pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |k| m.get(k).cloned()
    }

    #[test]
    fn profiles_of_the_matrix() {
        let iterm = detect(&env(&[("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("LANG", "en_US.UTF-8")])).unwrap();
        assert_eq!((iterm.depth, iterm.osc52, iterm.ssh), (Depth::True, true, false));
        let apple = detect(&env(&[("TERM", "xterm-256color"), ("TERM_PROGRAM", "Apple_Terminal"), ("LANG", "en_US.UTF-8")])).unwrap();
        assert_eq!((apple.depth, apple.osc52), (Depth::C256, false));
        let ghostty_ssh = detect(&env(&[("TERM", "xterm-ghostty"), ("COLORTERM", "truecolor"), ("SSH_CONNECTION", "1 2 3 4"), ("LC_ALL", "en_US.UTF-8")])).unwrap();
        assert_eq!((ghostty_ssh.depth, ghostty_ssh.ssh), (Depth::True, true));
        let tmux = detect(&env(&[("TERM", "tmux-256color"), ("TMUX", "/tmp/x"), ("LANG", "C.UTF-8")])).unwrap();
        assert!(tmux.tmux);
        let forced = detect(&env(&[("TERM", "xterm-256color"), ("COLORTERM", "truecolor"), ("LANG", "en_US.UTF-8"), ("MASTER_AGENT_PROFILE", "16color,no-mouse")])).unwrap();
        assert_eq!((forced.depth, forced.mouse), (Depth::C16, false));
    }

    #[test]
    fn no_color_and_reduced_motion_are_read_from_the_environment() {
        let base = [("TERM", "xterm-256color"), ("LANG", "en_US.UTF-8")];
        let with = |extra: &[(&str, &str)]| detect(&env(&[&base[..], extra].concat())).unwrap();
        let plain = with(&[]);
        assert!(plain.color && plain.motion);
        assert!(!with(&[("NO_COLOR", "1")]).color);
        assert!(with(&[("NO_COLOR", "")]).color, "an empty NO_COLOR does not count");
        assert!(!with(&[("MASTER_AGENT_REDUCE_MOTION", "1")]).motion);
        assert!(with(&[("MASTER_AGENT_REDUCE_MOTION", "0")]).motion);
        assert!(!with(&[("MASTER_AGENT_PROFILE", "reduce-motion")]).motion);
    }

    #[test]
    fn baseline_refusals() {
        assert!(detect(&env(&[("TERM", "linux"), ("LANG", "en_US.UTF-8")])).unwrap_err().starts_with("baseline"));
        assert!(detect(&env(&[("TERM", "dumb")])).is_err());
        assert!(detect(&env(&[("TERM", "xterm-256color"), ("LANG", "C")])).unwrap_err().contains("UTF-8"));
    }

    #[test]
    fn theme_colours_are_not_converted() {
        use ma_core::screen::Color as C;
        assert_eq!(color(C::Default, Depth::C16), Color::Reset);
        assert_eq!(color(C::Idx(1), Depth::C16), Color::Red);
        assert_eq!(color(C::Idx(200), Depth::C256), Color::Indexed(200));
        assert_eq!(color(C::Rgb(136, 136, 136), Depth::True), Color::Rgb(136, 136, 136));
        assert!(matches!(color(C::Rgb(136, 136, 136), Depth::C256), Color::Indexed(n) if n >= 232));
        assert_eq!(color(C::Rgb(250, 10, 10), Depth::C16), Color::LightRed);
    }
}
