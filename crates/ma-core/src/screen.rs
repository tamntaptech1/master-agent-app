//! The terminal emulator behind a trait, so vt100 can be swapped (alacritty_terminal was the P0 alternative).
use std::num::NonZeroU16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Color {
    #[default]
    Default,
    Idx(u8),
    Rgb(u8, u8, u8),
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CellView {
    /// the cell's text: one char, or a char with its combining marks; empty for blank and for the right half of a wide char
    pub text: String,
    pub fg: Color,
    pub bg: Color,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub inverse: bool,
    pub wide: bool,
    pub cont: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MouseMode {
    #[default]
    None,
    Press,
    PressRelease,
    ButtonMotion,
    AnyMotion,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Modes {
    pub bracketed_paste: bool,
    pub app_cursor: bool,
    pub app_keypad: bool,
    pub alt_screen: bool,
    pub mouse: MouseMode,
    pub mouse_sgr: bool,
}

/// Things the child asked the outer terminal for; the UI decides what to do with them (allow-list).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScreenEvent {
    Title(String),
    /// OSC 52 copy: the base64 payload as sent
    Clipboard(String),
    Bell,
}

pub trait Screen: Send {
    fn process(&mut self, bytes: &[u8]);
    fn set_size(&mut self, rows: u16, cols: u16);
    fn size(&self) -> (u16, u16);
    /// the visible rows as plain text, trailing spaces trimmed (like tmux capture-pane -p)
    fn rows(&self) -> Vec<String>;
    fn cell(&self, row: u16, col: u16) -> Option<CellView>;
    fn cursor(&self) -> (u16, u16);
    fn cursor_hidden(&self) -> bool;
    fn modes(&self) -> Modes;
    fn take_events(&mut self) -> Vec<ScreenEvent>;
    fn scrollback_len(&self) -> usize;
    /// shift the viewport back by n rows (0 = live); rows()/cell() follow it
    fn set_scrollback(&mut self, n: usize);
    fn scrollback(&self) -> usize;
    /// ANSI that rebuilds this screen (text, attributes, cursor) in a fresh emulator of the same size: fixtures
    fn state_ansi(&self) -> Vec<u8>;
    /// ANSI that replays the scrollback (oldest first) so that a fresh emulator of the same size ends with the same scrollback
    /// and an empty screen; follow it with state_ansi(). The viewport is left at 0.
    fn scrollback_ansi(&mut self) -> Vec<u8>;
}

/// scrollback + screen as text, the last max_lines lines (the viewport is left at 0)
pub fn text_with_scrollback(s: &mut dyn Screen, max_lines: usize) -> Vec<String> {
    let total = s.scrollback_len().min(max_lines);
    let mut out = Vec::new();
    for k in (1..=total).rev() {
        s.set_scrollback(k);
        out.push(s.rows().into_iter().next().unwrap_or_default());
    }
    s.set_scrollback(0);
    out.extend(s.rows());
    out
}

#[derive(Default)]
struct Cb {
    events: Vec<ScreenEvent>,
}

impl vt100::Callbacks for Cb {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.events.push(ScreenEvent::Bell);
    }
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.events.push(ScreenEvent::Title(String::from_utf8_lossy(title).into_owned()));
    }
    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        self.events.push(ScreenEvent::Clipboard(String::from_utf8_lossy(data).into_owned()));
    }
}

pub struct Vt100Screen {
    p: vt100::Parser<Cb>,
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}

impl Vt100Screen {
    pub fn new(rows: u16, cols: u16, scrollback: usize) -> Self {
        Vt100Screen { p: vt100::Parser::new_with_callbacks(nz(rows), nz(cols), scrollback, Cb::default()) }
    }
}

fn color(c: vt100::Color) -> Color {
    match c {
        vt100::Color::Default => Color::Default,
        vt100::Color::Idx(i) => Color::Idx(i),
        vt100::Color::Rgb(r, g, b) => Color::Rgb(r, g, b),
    }
}

impl Screen for Vt100Screen {
    fn process(&mut self, bytes: &[u8]) {
        self.p.process(bytes);
    }
    fn set_size(&mut self, rows: u16, cols: u16) {
        self.p.screen_mut().set_size(nz(rows), nz(cols));
    }
    fn size(&self) -> (u16, u16) {
        let (r, c) = self.p.screen().size();
        (r.get(), c.get())
    }
    fn rows(&self) -> Vec<String> {
        let (_, c) = self.size();
        self.p.screen().rows(0, c).map(|r| r.trim_end().to_string()).collect()
    }
    fn cell(&self, row: u16, col: u16) -> Option<CellView> {
        let c = self.p.screen().cell(row, col)?;
        Some(CellView {
            text: c.contents().to_string(),
            fg: color(c.fgcolor()),
            bg: color(c.bgcolor()),
            bold: c.bold(),
            dim: c.dim(),
            italic: c.italic(),
            underline: c.underline(),
            inverse: c.inverse(),
            wide: c.is_wide(),
            cont: c.is_wide_continuation(),
        })
    }
    fn cursor(&self) -> (u16, u16) {
        self.p.screen().cursor_position()
    }
    fn cursor_hidden(&self) -> bool {
        self.p.screen().hide_cursor()
    }
    fn modes(&self) -> Modes {
        let s = self.p.screen();
        Modes {
            bracketed_paste: s.bracketed_paste(),
            app_cursor: s.application_cursor(),
            app_keypad: s.application_keypad(),
            alt_screen: s.alternate_screen(),
            mouse: match s.mouse_protocol_mode() {
                vt100::MouseProtocolMode::None => MouseMode::None,
                vt100::MouseProtocolMode::Press => MouseMode::Press,
                vt100::MouseProtocolMode::PressRelease => MouseMode::PressRelease,
                vt100::MouseProtocolMode::ButtonMotion => MouseMode::ButtonMotion,
                vt100::MouseProtocolMode::AnyMotion => MouseMode::AnyMotion,
            },
            mouse_sgr: s.mouse_protocol_encoding() == vt100::MouseProtocolEncoding::Sgr,
        }
    }
    fn take_events(&mut self) -> Vec<ScreenEvent> {
        std::mem::take(&mut self.p.callbacks_mut().events)
    }
    fn scrollback_len(&self) -> usize {
        self.p.screen().scrollback_len()
    }
    fn set_scrollback(&mut self, n: usize) {
        self.p.screen_mut().set_scrollback(n);
    }
    fn scrollback(&self) -> usize {
        self.p.screen().scrollback()
    }
    fn state_ansi(&self) -> Vec<u8> {
        self.p.screen().state_formatted().into_bytes()
    }
    fn scrollback_ansi(&mut self) -> Vec<u8> {
        let (rows, cols) = self.size();
        let total = self.scrollback_len();
        let mut out = Vec::new();
        for k in (1..=total).rev() {
            self.p.screen_mut().set_scrollback(k);
            if let Some(line) = self.p.screen().rows_formatted(0, cols).next() {
                out.extend_from_slice(b"\x1b[m");
                out.extend_from_slice(line.as_bytes());
            }
            out.extend_from_slice(b"\r\n");
        }
        self.p.screen_mut().set_scrollback(0);
        if total > 0 {
            // push the last lines of the replay off the screen too, into the scrollback
            out.extend(std::iter::repeat(b"\r\n").take((rows as usize).saturating_sub(1)).flatten());
        }
        out
    }
}
