//! The dashboard board's colours and glyphs. Backgrounds are mixed from the terminal's own background (asked at start, see
//! `termprobe`), so cards read on a dark and on a light theme. 24-bit and 256 colours get tinted cards; a 16-colour terminal
//! gets no backgrounds (its palette is the user's), only named accents; without colour nothing is set at all.
//! The rest of the window's chrome stays in the user's own palette.
use crate::caps::{idx_to_rgb, Depth};
use ma_core::palette::TermColors;
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};

type Rgb = (u8, u8, u8);

/// What a colour is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ink {
    /// names
    Bright,
    Text,
    Dim,
    Border,
    Red,
    Amber,
    Green,
    Cyan,
    Blue,
    Purple,
    Grey,
}

/// What a background is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fill {
    /// a column
    Panel,
    /// a card of a side column
    Card,
    /// a finished card
    Done,
    Need,
    Work,
    Idle,
    /// the card under the cursor
    Selected,
    /// folder and branch labels, the count of a column
    Chip,
    AskTag,
    WaitTag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Theme {
    pub depth: Depth,
    /// false: NO_COLOR
    pub color: bool,
    /// false: plain ASCII lines and marks
    pub unicode: bool,
    bg: Rgb,
    fg: Rgb,
}

fn mix(a: Rgb, b: Rgb, t: u32) -> Rgb {
    let f = |x: u8, y: u8| ((x as u32 * (100 - t) + y as u32 * t) / 100) as u8;
    (f(a.0, b.0), f(a.1, b.1), f(a.2, b.2))
}

/// "rgb:RRRR/GGGG/BBBB" (1 to 4 hex digits each) as the terminal answered it.
fn parse(v: &str) -> Option<Rgb> {
    let mut it = v.strip_prefix("rgb:")?.split('/').map(|p| {
        let max = (1u32 << (4 * p.len().clamp(1, 4))) - 1;
        u32::from_str_radix(p, 16).ok().map(|n| (n.min(max) * 255 / max) as u8)
    });
    Some((it.next()??, it.next()??, it.next()??))
}

/// The nearest of the 240 fixed colours (the cube and the grey ramp): close to the asked tint, greys stay grey.
fn nearest_256((r, g, b): Rgb) -> u8 {
    (16..=255u8)
        .min_by_key(|i| {
            let (x, y, z) = idx_to_rgb(*i);
            let d = |a: u8, b: u8| (a as i32 - b as i32).pow(2);
            d(r, x) + d(g, y) + d(b, z)
        })
        .unwrap_or(16)
}

impl Default for Theme {
    fn default() -> Self {
        Theme::new(Depth::C16, true, true, &TermColors::default())
    }
}

impl Theme {
    /// A terminal that did not say its colours is taken as dark: cards then set their text colour too, so they read either way.
    pub fn new(depth: Depth, color: bool, unicode: bool, term: &TermColors) -> Theme {
        let bg = term.bg.as_deref().and_then(parse).unwrap_or((0x21, 0x25, 0x2b));
        let light = (bg.0 as u32 * 3 + bg.1 as u32 * 6 + bg.2 as u32) / 10 > 140;
        let fg = term.fg.as_deref().and_then(parse).unwrap_or(if light { (0x24, 0x29, 0x2f) } else { (0xc8, 0xcc, 0xd4) });
        Theme { depth, color, unicode, bg, fg }
    }

    fn light(&self) -> bool {
        (self.bg.0 as u32 * 3 + self.bg.1 as u32 * 6 + self.bg.2 as u32) / 10 > 140
    }

    /// Cards and columns have a background of their own.
    pub fn tinted(&self) -> bool {
        self.color && self.depth != Depth::C16
    }

    fn convert(&self, c: Rgb) -> Color {
        match self.depth {
            Depth::True => Color::Rgb(c.0, c.1, c.2),
            _ => Color::Indexed(nearest_256(c)),
        }
    }

    fn accent(&self, ink: Ink) -> Rgb {
        let light = self.light();
        let pick = |dark: Rgb, l: Rgb| if light { l } else { dark };
        match ink {
            Ink::Bright => mix(self.fg, if light { (0, 0, 0) } else { (255, 255, 255) }, 70),
            Ink::Text => self.fg,
            Ink::Dim => mix(self.bg, self.fg, 58),
            Ink::Border => mix(self.bg, self.fg, 24),
            Ink::Red => pick((0xff, 0x6b, 0x74), (0xc4, 0x1e, 0x3a)),
            Ink::Amber => pick((0xe5, 0xa2, 0x67), (0x9a, 0x54, 0x0c)),
            Ink::Green => pick((0x98, 0xc3, 0x79), (0x2e, 0x7d, 0x32)),
            Ink::Cyan => pick((0x56, 0xb6, 0xc2), (0x0b, 0x72, 0x80)),
            Ink::Blue => pick((0x61, 0xaf, 0xef), (0x1f, 0x5f, 0xbf)),
            Ink::Purple => pick((0xc6, 0x78, 0xdd), (0x8e, 0x3b, 0xa8)),
            Ink::Grey => mix(self.bg, self.fg, 45),
        }
    }

    /// The foreground for `ink`; None: the terminal's own.
    pub fn fg(&self, ink: Ink) -> Option<Color> {
        if !self.color {
            return None;
        }
        if self.depth != Depth::C16 {
            return Some(self.convert(self.accent(ink)));
        }
        match ink {
            Ink::Bright | Ink::Text | Ink::Dim => None,
            Ink::Border | Ink::Grey => Some(Color::DarkGray),
            Ink::Red => Some(Color::Red),
            Ink::Amber => Some(Color::Yellow),
            Ink::Green => Some(Color::Green),
            Ink::Cyan => Some(Color::Cyan),
            Ink::Blue => Some(Color::Blue),
            Ink::Purple => Some(Color::Magenta),
        }
    }

    pub fn bg(&self, fill: Fill) -> Option<Color> {
        if !self.tinted() {
            return None;
        }
        let tone = |t| mix(self.bg, self.fg, t);
        let tint = |base: u32, ink, t| mix(tone(base), self.accent(ink), t);
        Some(self.convert(match fill {
            Fill::Panel => tone(4),
            Fill::Card => tone(10),
            Fill::Done => tone(7),
            Fill::Need => tint(6, Ink::Red, 14),
            Fill::Work => tint(9, Ink::Amber, 5),
            Fill::Idle => tone(8),
            Fill::Selected => tint(12, Ink::Amber, 10),
            Fill::Chip => tone(19),
            Fill::AskTag => tint(8, Ink::Red, 22),
            Fill::WaitTag => tint(8, Ink::Cyan, 22),
        }))
    }

    /// Text in `ink`. Without tints the quiet inks are the terminal's own text, dimmed.
    pub fn ink(&self, ink: Ink) -> Style {
        let mut s = Style::new();
        if let Some(c) = self.fg(ink) {
            s = s.fg(c);
        }
        if !self.tinted() && matches!(ink, Ink::Dim | Ink::Grey) {
            s = s.add_modifier(Modifier::DIM);
        }
        s
    }

    /// Plain ASCII in place of the board's own lines and marks (text in other scripts is left as it is).
    pub fn flatten(&self, buf: &mut Buffer, r: Rect) {
        if self.unicode {
            return;
        }
        for y in r.y..r.y + r.height {
            for x in r.x..r.x + r.width {
                let cell = &mut buf[(x, y)];
                let Some(c) = cell.symbol().chars().next().filter(|c| !c.is_ascii()) else { continue };
                let to = match c {
                    '╭' | '╮' | '╰' | '╯' => "+",
                    '─' => "-",
                    '│' | '▎' => "|",
                    '┏' | '┓' | '┗' | '┛' => "+",
                    '━' => "=",
                    '┃' => "#",
                    '●' => "*",
                    '○' => "o",
                    '◌' => ".",
                    '✓' => "v",
                    '✗' => "x",
                    '▸' => ">",
                    '⎇' => "@",
                    '↵' => "<",
                    '▲' => "^",
                    '▼' => "v",
                    '…' => "~",
                    '·' => "-",
                    '▄' | '▀' => " ",
                    '⠀'..='⣿' => "*",
                    _ => continue,
                };
                cell.set_symbol(to);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term(bg: &str) -> TermColors {
        TermColors { bg: Some(bg.into()), ..TermColors::default() }
    }

    #[test]
    fn tints_follow_the_terminals_background_and_depth() {
        let dark = Theme::new(Depth::True, true, true, &term("rgb:1010/1010/1010"));
        let light = Theme::new(Depth::True, true, true, &term("rgb:ffff/ffff/ffff"));
        let lum = |c: Option<Color>| match c {
            Some(Color::Rgb(r, g, b)) => r as u32 + g as u32 + b as u32,
            other => panic!("{other:?}"),
        };
        assert!(lum(dark.bg(Fill::Card)) < 200 && lum(light.bg(Fill::Card)) > 600, "a card stays near the terminal's background");
        assert!(lum(dark.fg(Ink::Text)) > 500 && lum(light.fg(Ink::Text)) < 200, "and its text stands off it");
        let c256 = Theme::new(Depth::C256, true, true, &term("rgb:1010/1010/1010"));
        assert!(matches!(c256.bg(Fill::Need), Some(Color::Indexed(n)) if n >= 16));
        let c16 = Theme::new(Depth::C16, true, true, &TermColors::default());
        assert_eq!((c16.bg(Fill::Card), c16.fg(Ink::Text), c16.fg(Ink::Red)), (None, None, Some(Color::Red)));
        let none = Theme::new(Depth::True, false, true, &TermColors::default());
        assert_eq!((none.bg(Fill::Card), none.fg(Ink::Red)), (None, None));
    }

    #[test]
    fn the_terminals_answer_is_read_at_any_width() {
        assert_eq!(parse("rgb:ff/80/00"), Some((255, 128, 0)));
        assert_eq!(parse("rgb:ffff/8080/0000"), Some((255, 128, 0)));
        assert_eq!(parse("#fff"), None);
    }
}
