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

/// A stretch of one row that is (part of) an OSC 8 link. A link that wraps over rows is one run per row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LinkRun {
    pub row: u16,
    pub col: u16,
    /// width in columns (a wide glyph counts 2)
    pub cols: u16,
    /// the target, control characters removed
    pub uri: String,
    /// runs with the same group and target are one link: the `id=` the child gave it, else its text
    pub group: String,
}

pub trait Screen: Send {
    fn process(&mut self, bytes: &[u8]);
    /// the child is inside a frame it marked as unfinished (synchronized output, DEC mode 2026): the rows are part old, part new
    fn drawing(&self) -> bool;
    fn set_size(&mut self, rows: u16, cols: u16);
    fn size(&self) -> (u16, u16);
    /// the visible rows as plain text, trailing spaces trimmed (like tmux capture-pane -p)
    fn rows(&self) -> Vec<String>;
    fn cell(&self, row: u16, col: u16) -> Option<CellView>;
    /// the link under a cell that a click may try to open: the target of an OSC 8 link the child printed over that text (a web link, or a `file:`
    /// one: the window decides whether that is a folder it opens), else a plain http(s) URL in the text
    fn link_at(&self, row: u16, col: u16) -> Option<String>;
    /// every OSC 8 link of the child that is on the screen now (scrolled back or not), one run per row: what the outer terminal is told so
    /// that its own link handling works on it. Empty when the child printed none.
    fn link_runs(&self) -> Vec<LinkRun> {
        Vec::new()
    }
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

/// How many OSC 8 links a screen remembers (the newest).
const MAX_LINKS: usize = 64;

/// A link target that is safe to put back into an escape sequence: the control characters (ESC, BEL, the C1 string terminator, ...) are
/// removed, so a child cannot end the sequence early and inject its own. None when nothing is left or it is longer than `max` bytes.
pub fn clean_uri(uri: &str, max: usize) -> Option<String> {
    let u: String = uri.chars().filter(|c| !c.is_control()).collect();
    (!u.is_empty() && u.len() <= max).then_some(u)
}

/// The longest target a screen remembers.
const MAX_URI: usize = 4096;

/// One OSC 8 link the child printed.
struct Link {
    /// the text it showed
    label: String,
    uri: String,
    /// the `id=` it was given, else empty
    id: String,
    /// where its text started (row, col) on the screen at the time it ended, and how long the scrollback was then
    at: (u16, u16),
    sb: usize,
}

/// the `id` among the `key=value` pairs (separated by ':') of OSC 8's second field
fn osc8_id(params: &[u8]) -> String {
    String::from_utf8_lossy(params).split(':').find_map(|kv| kv.strip_prefix("id=")).unwrap_or_default().to_string()
}

#[derive(Default)]
struct Cb {
    events: Vec<ScreenEvent>,
    drawing: bool,
    /// The OSC 8 links the child printed, oldest first: (the text it showed, its target). vt100 keeps no link per cell, so a click finds
    /// the link again by the text under it (which also follows the text when the screen scrolls, and forgets it when it is repainted).
    links: Vec<Link>,
    /// the OSC 8 link being printed: its target, its id, the cursor where its text starts and the scrollback length then
    open: Option<(String, String, (u16, u16), usize)>,
}

impl Cb {
    /// the link being printed ends here: remember its text
    fn close_link(&mut self, s: &vt100::Screen) {
        let Some((uri, id, (r0, c0), sb0)) = self.open.take() else { return };
        let (r1, c1) = s.cursor_position();
        // a link that made the screen scroll started that many rows higher
        let r0 = r0.saturating_sub(s.scrollback_len().saturating_sub(sb0).min(u16::MAX as usize) as u16);
        let label: String = s.contents_between(r0, c0, r1, c1).chars().filter(|c| *c != '\n').collect();
        let label = label.trim().to_string();
        if label.chars().count() < 2 {
            return;
        }
        self.links.retain(|l| !(l.label == label && l.uri == uri));
        self.links.push(Link { label, uri, id, at: (r0, c0), sb: s.scrollback_len() });
        if self.links.len() > MAX_LINKS {
            self.links.remove(0);
        }
    }
}

/// A `file:` target, for the window to resolve (it opens a folder or a picture, nothing else): no control characters, not absurdly long.
pub fn is_file_link(url: &str) -> bool {
    url.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("file:")) && url.len() <= 4096 && !url.chars().any(|c| c.is_control())
}

/// A target a click may open: http or https, no spaces or control characters.
pub fn is_web(url: &str) -> bool {
    let l = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    (l.starts_with("http://") || l.starts_with("https://")) && url.len() <= 4096 && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

impl vt100::Callbacks for Cb {
    fn unhandled_csi(&mut self, _: &mut vt100::Screen, i1: Option<u8>, _: Option<u8>, params: &[&[u16]], c: char) {
        if i1 == Some(b'?') && matches!(c, 'h' | 'l') && params.iter().any(|p| *p == [2026]) {
            self.drawing = c == 'h';
        }
    }
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.events.push(ScreenEvent::Bell);
    }
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.events.push(ScreenEvent::Title(String::from_utf8_lossy(title).into_owned()));
    }
    fn copy_to_clipboard(&mut self, _: &mut vt100::Screen, _ty: &[u8], data: &[u8]) {
        self.events.push(ScreenEvent::Clipboard(String::from_utf8_lossy(data).into_owned()));
    }
    /// OSC 8: `8;params;target` starts a link, an empty target ends it (a ';' inside the target splits it into more params)
    fn unhandled_osc(&mut self, s: &mut vt100::Screen, params: &[&[u8]]) {
        if params.len() < 3 || params[0] != b"8" {
            return;
        }
        self.close_link(s);
        let uri = String::from_utf8_lossy(&params[2..].join(&b';')).into_owned();
        if let Some(uri) = clean_uri(&uri, MAX_URI) {
            self.open = Some((uri, osc8_id(params[1]), s.cursor_position(), s.scrollback_len()));
        }
    }
}

pub struct Vt100Screen {
    p: vt100::Parser<Cb>,
    /// the start of a character whose other bytes are in the next read
    cut: Vec<u8>,
}

/// How many bytes at the end are the start of a UTF-8 character that is not complete yet.
fn cut_char(b: &[u8]) -> usize {
    (1..=b.len().min(3)).find(|n| std::str::from_utf8(&b[b.len() - n..]).is_err_and(|e| e.valid_up_to() == 0 && e.error_len().is_none())).unwrap_or(0)
}

/// The plain http(s) URL that covers byte `at` of the text. Ends before whitespace, quotes, angle brackets and box-drawing characters
/// (a pane's border), and without the punctuation or closing bracket that belongs to the sentence around it.
fn url_at(text: &str, at: usize) -> Option<String> {
    use std::sync::OnceLock;
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r#"(?i)\bhttps?://[^\s<>"'`\x{2500}-\x{257F}]+"#).unwrap());
    for m in re.find_iter(text) {
        let mut url = m.as_str();
        loop {
            let Some(last) = url.chars().last() else { break };
            let open = match last {
                ')' => Some('('),
                ']' => Some('['),
                '}' => Some('{'),
                _ => None,
            };
            let unbalanced = open.is_some_and(|o| url.matches(last).count() > url.matches(o).count());
            if matches!(last, '.' | ',' | ';' | ':' | '!' | '?') || unbalanced {
                url = &url[..url.len() - last.len_utf8()];
            } else {
                break;
            }
        }
        if m.start() <= at && at < m.start() + url.len() && is_web(url) {
            return Some(url.to_string());
        }
    }
    None
}

fn nz(n: u16) -> NonZeroU16 {
    NonZeroU16::new(n.max(1)).unwrap()
}

impl Vt100Screen {
    pub fn new(rows: u16, cols: u16, scrollback: usize) -> Self {
        Vt100Screen { p: vt100::Parser::new_with_callbacks(nz(rows), nz(cols), scrollback, Cb::default()), cut: vec![] }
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
        // whole characters only: vte 0.15 loses the character behind one that was cut between two reads ("· ←" became "·←")
        let mut all = std::mem::take(&mut self.cut);
        all.extend_from_slice(bytes);
        let n = all.len() - cut_char(&all);
        self.cut = all.split_off(n);
        self.p.process(&all);
    }
    fn drawing(&self) -> bool {
        self.p.callbacks().drawing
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
    fn link_at(&self, row: u16, col: u16) -> Option<String> {
        let s = self.p.screen();
        // the screen as text, the blanks at the end of every row cut: where each cell starts in it, and the text of every row
        // joined (a) as it is, for the OSC 8 texts (claude wraps a long URL itself and links each row) and (b) with a line break
        // after every row the terminal did not wrap, for plain URLs
        let (rows, cols) = self.size();
        let (mut glued, mut lines, mut at) = (String::new(), String::new(), None);
        for r in 0..rows {
            let mut cells = Vec::new();
            for c in 0..cols {
                let Some(cell) = s.cell(r, c) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                cells.push((c, if cell.has_contents() { cell.contents().to_string() } else { " ".to_string() }));
            }
            while cells.last().is_some_and(|(_, t)| t == " ") {
                cells.pop();
            }
            for (c, t) in cells {
                // a wide glyph's second cell is the same position
                if r == row && (c == col || (c + 1 == col && s.cell(r, c).is_some_and(|x| x.is_wide()))) {
                    at = Some((glued.len(), lines.len()));
                }
                glued.push_str(&t);
                lines.push_str(&t);
            }
            if !s.row_wrapped(r) {
                lines.push('\n');
            }
        }
        let (g, l) = at?;
        let cb = self.p.callbacks();
        if let Some(l) = cb.links.iter().rev().filter(|l| is_web(&l.uri) || is_file_link(&l.uri)).find(|l| glued.match_indices(l.label.as_str()).any(|(i, _)| i <= g && g < i + l.label.len())) {
            return Some(l.uri.clone());
        }
        url_at(&lines, l)
    }
    fn link_runs(&self) -> Vec<LinkRun> {
        let cb = self.p.callbacks();
        if cb.links.is_empty() {
            return Vec::new();
        }
        let s = self.p.screen();
        let (rows, cols) = self.size();
        // the screen as text like link_at has it (the blanks at the end of every row cut, the rows glued), and where each cell is in it:
        // (byte offset, row, col, width in columns)
        let mut glued = String::new();
        let mut cells: Vec<(usize, u16, u16, u16)> = Vec::new();
        for r in 0..rows {
            let mut row = Vec::new();
            for c in 0..cols {
                let Some(cell) = s.cell(r, c) else { continue };
                if cell.is_wide_continuation() {
                    continue;
                }
                row.push((c, if cell.has_contents() { cell.contents().to_string() } else { " ".to_string() }, if cell.is_wide() { 2 } else { 1 }));
            }
            while row.last().is_some_and(|(_, t, _)| t == " ") {
                row.pop();
            }
            for (c, t, w) in row {
                cells.push((glued.len(), r, c, w));
                glued.push_str(&t);
            }
        }
        // vt100 keeps no link per cell: a link is found again by its text. Where its text started (shifted by what has scrolled since, and
        // by the scrolled-back view) is the cell it belongs to; if the text is no longer there, it is the one place showing it, if only one does
        // (the same words elsewhere are not the link).
        let view = s.scrollback() as i64;
        let now = s.scrollback_len();
        let mut owner: Vec<Option<usize>> = vec![None; cells.len()];
        for (li, l) in cb.links.iter().enumerate() {
            let at = (l.at.0 as i64 - now.saturating_sub(l.sb) as i64 + view, l.at.1);
            let found: Vec<usize> = glued.match_indices(l.label.as_str()).map(|(i, _)| i).collect();
            let here = |i: usize| cells.binary_search_by_key(&i, |c| c.0).ok().is_some_and(|k| (cells[k].1 as i64, cells[k].2) == at);
            let start = found.iter().copied().find(|&i| here(i)).or_else(|| (found.len() == 1).then(|| found[0]));
            if let Some(i) = start {
                let (k0, k1) = (cells.partition_point(|c| c.0 < i), cells.partition_point(|c| c.0 < i + l.label.len()));
                owner[k0..k1].fill(Some(li));
            }
        }
        let mut runs: Vec<LinkRun> = Vec::new();
        let mut open: Option<(usize, u16)> = None; // (link, the column the previous cell of the run ended at) of the run being built
        for (k, &(_, r, c, w)) in cells.iter().enumerate() {
            let Some(li) = owner[k] else {
                open = None;
                continue;
            };
            let l = &cb.links[li];
            match (&open, runs.last_mut()) {
                (Some((o, end)), Some(run)) if *o == li && *end == c && run.row == r => run.cols += w,
                _ => runs.push(LinkRun { row: r, col: c, cols: w, uri: l.uri.clone(), group: if l.id.is_empty() { l.label.clone() } else { l.id.clone() } }),
            }
            open = Some((li, c + w));
        }
        runs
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_read_that_ends_inside_a_character_loses_nothing() {
        let text = "cycle) · ← for ⚡é 🎉 x\u{a0}y".as_bytes();
        let mut whole = Vt100Screen::new(2, 60, 0);
        whole.process(text);
        assert!(whole.rows()[0].starts_with("cycle) · ← for ⚡é 🎉 x"));
        for i in 0..=text.len() {
            for j in i..=text.len() {
                let mut s = Vt100Screen::new(2, 60, 0);
                for part in [&text[..i], &text[i..j], &text[j..]] {
                    s.process(part);
                }
                assert_eq!(s.rows(), whole.rows(), "cut at {i} and {j}");
            }
        }
        let mut s = Vt100Screen::new(2, 60, 0);
        s.process(b"a\xc2");
        s.process(b"\x1b[1mb\xff");
        s.process(b"c");
        assert!(s.rows()[0].ends_with('c') && s.rows()[0].contains('b'), "bytes that are no character hold nothing up: {:?}", s.rows());
    }
}
