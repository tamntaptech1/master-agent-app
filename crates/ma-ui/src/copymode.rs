//! Copy mode: a vi-like cursor over the pane's text (scrollback + screen, snapshot at entry).
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sel {
    pub anchor: (usize, usize),
    pub line_wise: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Out {
    None,
    Exit,
    Yank(String),
}

pub struct Copy {
    pub lines: Vec<String>,
    pub cur: (usize, usize),
    pub top: usize,
    pub sel: Option<Sel>,
    pub height: usize,
    /// typing a search: (forward, text so far)
    pub typing: Option<(bool, String)>,
    pub last_search: Option<(bool, String)>,
}

fn nchars(s: &str) -> usize {
    s.chars().count()
}

impl Copy {
    pub fn new(mut lines: Vec<String>, height: usize) -> Copy {
        if lines.is_empty() {
            lines.push(String::new());
        }
        let last = lines.len() - 1;
        let top = (last + 1).saturating_sub(height);
        Copy { lines, cur: (last, 0), top, sel: None, height: height.max(1), typing: None, last_search: None }
    }

    fn clamp(&mut self) {
        let last = self.lines.len() - 1;
        self.cur.0 = self.cur.0.min(last);
        self.cur.1 = self.cur.1.min(nchars(&self.lines[self.cur.0]).saturating_sub(1));
        if self.cur.0 < self.top {
            self.top = self.cur.0;
        }
        if self.cur.0 >= self.top + self.height {
            self.top = self.cur.0 + 1 - self.height;
        }
    }

    fn mv(&mut self, dl: isize, dc: isize) {
        self.cur.0 = (self.cur.0 as isize + dl).clamp(0, self.lines.len() as isize - 1) as usize;
        self.cur.1 = (self.cur.1 as isize + dc).max(0) as usize;
        self.clamp();
    }

    /// The selected text (or the cursor line when nothing is selected).
    pub fn selection_text(&self) -> String {
        let Some(sel) = self.sel else { return self.lines[self.cur.0].clone() };
        let (a, b) = if sel.anchor <= self.cur { (sel.anchor, self.cur) } else { (self.cur, sel.anchor) };
        let mut out = Vec::new();
        for l in a.0..=b.0 {
            let chars: Vec<char> = self.lines[l].chars().collect();
            let (from, to) = if sel.line_wise { (0, chars.len()) } else {
                (if l == a.0 { a.1.min(chars.len()) } else { 0 }, if l == b.0 { (b.1 + 1).min(chars.len()) } else { chars.len() })
            };
            out.push(chars[from..to.max(from)].iter().collect::<String>().trim_end().to_string());
        }
        out.join("\n")
    }

    pub fn is_selected(&self, line: usize, col: usize) -> bool {
        let Some(sel) = self.sel else { return false };
        let (a, b) = if sel.anchor <= self.cur { (sel.anchor, self.cur) } else { (self.cur, sel.anchor) };
        if line < a.0 || line > b.0 {
            return false;
        }
        sel.line_wise || ((line > a.0 || col >= a.1) && (line < b.0 || col <= b.1))
    }

    fn search(&mut self, forward: bool, needle: &str, from_cursor: bool) -> bool {
        if needle.is_empty() {
            return false;
        }
        let n = self.lines.len();
        let (l0, c0) = self.cur;
        for i in 0..=n {
            let l = if forward { (l0 + i) % n } else { (l0 + n - i % n) % n };
            let chars: Vec<char> = self.lines[l].chars().collect();
            let hay: String = chars.iter().collect();
            let hits: Vec<usize> = hay.match_indices(needle).map(|(b, _)| hay[..b].chars().count()).collect();
            let pick = if forward {
                hits.into_iter().find(|&c| i > 0 || !from_cursor || c > c0)
            } else {
                hits.into_iter().rev().find(|&c| i > 0 || !from_cursor || c < c0)
            };
            if let Some(c) = pick {
                self.cur = (l, c);
                self.clamp();
                return true;
            }
        }
        false
    }

    pub fn key(&mut self, k: &KeyEvent) -> Out {
        if let Some((fwd, mut text)) = self.typing.take() {
            match k.code {
                KeyCode::Esc => return Out::None,
                KeyCode::Enter => {
                    self.search(fwd, &text, true);
                    self.last_search = Some((fwd, text));
                    return Out::None;
                }
                KeyCode::Backspace => {
                    text.pop();
                }
                KeyCode::Char(c) => text.push(c),
                _ => {}
            }
            self.typing = Some((fwd, text));
            return Out::None;
        }
        let ctrl = k.modifiers.contains(KeyModifiers::CONTROL);
        let half = (self.height / 2).max(1) as isize;
        match k.code {
            KeyCode::Char('q') => return Out::Exit,
            KeyCode::Esc => {
                if self.sel.is_some() {
                    self.sel = None;
                } else {
                    return Out::Exit;
                }
            }
            KeyCode::Char('j') | KeyCode::Down => self.mv(1, 0),
            KeyCode::Char('k') | KeyCode::Up => self.mv(-1, 0),
            KeyCode::Char('h') | KeyCode::Left => self.mv(0, -1),
            KeyCode::Char('l') | KeyCode::Right => self.mv(0, 1),
            KeyCode::Char('d') if ctrl => self.mv(half, 0),
            KeyCode::Char('u') if ctrl => self.mv(-half, 0),
            KeyCode::PageDown | KeyCode::Char('f') if ctrl || k.code == KeyCode::PageDown => self.mv(self.height as isize - 1, 0),
            KeyCode::PageUp | KeyCode::Char('b') if ctrl || k.code == KeyCode::PageUp => self.mv(-(self.height as isize - 1), 0),
            KeyCode::Char('g') => {
                self.cur = (0, 0);
                self.clamp();
            }
            KeyCode::Char('G') => {
                self.cur = (self.lines.len() - 1, 0);
                self.clamp();
            }
            KeyCode::Char('0') | KeyCode::Home => {
                self.cur.1 = 0;
            }
            KeyCode::Char('$') | KeyCode::End => {
                self.cur.1 = nchars(&self.lines[self.cur.0]).saturating_sub(1);
            }
            KeyCode::Char('v') => self.sel = if self.sel.map_or(false, |s| !s.line_wise) { None } else { Some(Sel { anchor: self.cur, line_wise: false }) },
            KeyCode::Char('V') => self.sel = if self.sel.map_or(false, |s| s.line_wise) { None } else { Some(Sel { anchor: self.cur, line_wise: true }) },
            KeyCode::Char('y') | KeyCode::Enter => return Out::Yank(self.selection_text()),
            KeyCode::Char('/') => self.typing = Some((true, String::new())),
            KeyCode::Char('?') => self.typing = Some((false, String::new())),
            KeyCode::Char('n') => {
                if let Some((f, t)) = self.last_search.clone() {
                    self.search(f, &t, true);
                }
            }
            KeyCode::Char('N') => {
                if let Some((f, t)) = self.last_search.clone() {
                    self.search(!f, &t, true);
                }
            }
            _ => {}
        }
        Out::None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    fn k(c: KeyCode) -> KeyEvent {
        KeyEvent { code: c, modifiers: KeyModifiers::NONE, kind: KeyEventKind::Press, state: KeyEventState::NONE }
    }
    fn text(c: &mut Copy, keys: &str) {
        for ch in keys.chars() {
            c.key(&k(KeyCode::Char(ch)));
        }
    }

    fn sample() -> Copy {
        Copy::new((1..=30).map(|i| format!("line {i} ươ ế")).collect(), 10)
    }

    #[test]
    fn starts_at_the_bottom_and_moves() {
        let mut c = sample();
        assert_eq!((c.cur.0, c.top), (29, 20));
        text(&mut c, "kk");
        assert_eq!(c.cur.0, 27);
        text(&mut c, "g");
        assert_eq!((c.cur.0, c.top), (0, 0));
        c.key(&KeyEvent { modifiers: KeyModifiers::CONTROL, ..k(KeyCode::Char('d')) });
        assert_eq!(c.cur.0, 5);
        text(&mut c, "G");
        assert_eq!(c.cur.0, 29);
    }

    #[test]
    fn select_and_yank_vietnamese() {
        let mut c = sample();
        text(&mut c, "g0vllllllllll");
        assert_eq!(c.key(&k(KeyCode::Char('y'))), Out::Yank("line 1 ươ ế".into()));
        let mut c = sample();
        text(&mut c, "ggVj");
        assert_eq!(c.key(&k(KeyCode::Char('y'))), Out::Yank("line 1 ươ ế\nline 2 ươ ế".into()));
        // no selection: the cursor line
        let mut c = sample();
        assert_eq!(c.key(&k(KeyCode::Enter)), Out::Yank("line 30 ươ ế".into()));
    }

    #[test]
    fn search_both_ways() {
        let mut c = sample();
        text(&mut c, "/line 12");
        c.key(&k(KeyCode::Enter));
        assert_eq!(c.cur.0, 11);
        text(&mut c, "g");
        text(&mut c, "/ế");
        c.key(&k(KeyCode::Enter));
        assert_eq!((c.cur.0, c.cur.1), (0, 10));
        text(&mut c, "n");
        assert_eq!(c.cur.0, 1);
        text(&mut c, "N");
        assert_eq!(c.cur.0, 0);
    }

    #[test]
    fn escape_clears_selection_then_exits() {
        let mut c = sample();
        text(&mut c, "v");
        assert_eq!(c.key(&k(KeyCode::Esc)), Out::None);
        assert_eq!(c.key(&k(KeyCode::Esc)), Out::Exit);
    }
}
