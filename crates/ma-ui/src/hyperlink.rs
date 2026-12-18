//! OSC 8 hyperlinks for the outer terminal. vt100 drops a link's target and ratatui draws cells without one, so the outer terminal never
//! learnt that a pane's text was a link and its own Cmd/Option-click (iTerm, kitty, WezTerm, ...) had nothing to open.
//!
//! How: after every pane is drawn, each cell of a link gets its glyph wrapped in the sequences of the link, `ESC ] 8 ; id=ID ; URI ESC \\ glyph
//! ESC ] 8 ; ; ESC \\`, and is told it is as wide as the glyph (`CellDiffOption::ForcedWidth`: ratatui would count the bytes of the sequence).
//! Every cell is wrapped on its own, not only the first and the last of a run, because ratatui writes just the cells that changed: a middle cell
//! that is rewritten alone must open and close its link itself, or it would write the link away (or leave it open over the next cell). One id
//! per link keeps the cells of a link (and its two rows, when it wraps) one link for the terminal. The sequences end with ST, not BEL.
//!
//! The wrapping is the last step of the frame ([finish]), and only on a cell that still holds what the pane put there, so a pop-up, a header or
//! the status bar drawn over a link cell is never left with a stale width or a link.
use ma_core::screen::{clean_uri, LinkRun};
use ratatui::buffer::{Buffer, Cell, CellDiffOption};
use ratatui::layout::Rect;
use std::cell::RefCell;
use std::num::NonZeroU16;

/// The longest target passed on (xterm and most terminals read about 2000 bytes of one); a longer link is simply not a link outside.
pub const MAX_URI: usize = 2048;

/// A link cell the pane drew: where, what the buffer held there (the cell, and its second column for a wide glyph), and the link.
struct Pending {
    x: u16,
    y: u16,
    expect: Vec<Cell>,
    uri: String,
    id: String,
}

thread_local! {
    static PENDING: RefCell<Vec<Pending>> = const { RefCell::new(Vec::new()) };
}

/// The id of a link for the outer terminal: the same for the same link of the child (its `id`, or its text, and its target) wherever it is
/// drawn, and not shared with a different target (the children of two panes may both say `id=1`).
fn link_id(group: &str, uri: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in group.bytes().chain(std::iter::once(0)).chain(uri.bytes()) {
        h = (h ^ b as u64).wrapping_mul(0x100000001b3);
    }
    format!("ma{h:016x}")
}

/// `glyph` as a cell of the link: open, glyph, close. None when the target is not fit to send (see [clean_uri]) or the glyph holds a control
/// character. Whatever `uri` holds, the result has exactly two OSC sequences, each ending in ST.
pub fn wrap(glyph: &str, id: &str, uri: &str) -> Option<String> {
    let uri = clean_uri(uri, MAX_URI)?;
    let id: String = id.chars().filter(char::is_ascii_alphanumeric).collect();
    if glyph.chars().any(char::is_control) {
        return None;
    }
    Some(format!("\x1b]8;id={id};{uri}\x1b\\{glyph}\x1b]8;;\x1b\\"))
}

/// Remember the link cells of a pane just drawn into `buf` at `r`: its `runs` (the pane's own columns and rows).
pub fn note(buf: &Buffer, r: Rect, runs: &[LinkRun]) {
    PENDING.with(|p| {
        let mut p = p.borrow_mut();
        for run in runs {
            let (id, mut col) = (link_id(&run.group, &run.uri), run.col);
            let y = r.y + run.row;
            if run.row >= r.height || clean_uri(&run.uri, MAX_URI).is_none() {
                continue;
            }
            while col < run.col + run.cols && col < r.width {
                let x = r.x + col;
                let Some(cell) = buf.cell((x, y)) else { break };
                // a glyph two columns wide: its second column is an empty cell right after it
                let wide = buf.cell((x + 1, y)).is_some_and(|n| n.symbol().is_empty()) && col + 1 < r.width;
                let mut expect = vec![cell.clone()];
                if wide {
                    expect.push(buf[(x + 1, y)].clone());
                }
                col += expect.len() as u16;
                if cell.symbol().is_empty() {
                    continue; // the second half of a glyph whose first half is not in the pane
                }
                p.push(Pending { x, y, expect, uri: run.uri.clone(), id: id.clone() });
            }
        }
    });
}

/// The last step of a frame: wrap every noted cell that still shows what the pane drew.
pub fn finish(buf: &mut Buffer) {
    for p in PENDING.with(|p| std::mem::take(&mut *p.borrow_mut())) {
        let still = p.expect.iter().enumerate().all(|(k, e)| buf.cell((p.x + k as u16, p.y)).is_some_and(|c| c == e));
        if !still {
            continue;
        }
        let Some(w) = NonZeroU16::new(p.expect.len() as u16) else { continue };
        let Some(sym) = wrap(p.expect[0].symbol(), &p.id, &p.uri) else { continue };
        let cell = &mut buf[(p.x, p.y)];
        cell.set_symbol(&sym);
        cell.set_diff_option(CellDiffOption::ForcedWidth(w));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::caps::{self, Caps};
    use crate::render::pane_cells;
    use ma_core::screen::{Screen, Vt100Screen};
    use ratatui::backend::CrosstermBackend;
    use ratatui::{Terminal, TerminalOptions, Viewport};

    const ST: &str = "\x1b\\";

    fn caps() -> Caps {
        caps::detect(&|k| match k {
            "TERM" => Some("xterm-256color".into()),
            "LANG" => Some("en_US.UTF-8".into()),
            _ => None,
        })
        .unwrap()
    }

    #[derive(Clone, Default)]
    struct Sink(std::rc::Rc<RefCell<Vec<u8>>>);
    impl std::io::Write for Sink {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.borrow_mut().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    /// A terminal that writes into a Vec, as the real one writes to the outer terminal.
    struct Out {
        t: Terminal<CrosstermBackend<Sink>>,
        sink: Sink,
    }

    impl Out {
        fn take(&self) -> Vec<u8> {
            std::mem::take(&mut *self.sink.0.borrow_mut())
        }
    }

    fn terminal(w: u16, h: u16) -> Out {
        let sink = Sink::default();
        let t = Terminal::with_options(CrosstermBackend::new(sink.clone()), TerminalOptions { viewport: Viewport::Fixed(Rect::new(0, 0, w, h)) }).unwrap();
        Out { t, sink }
    }

    /// One frame: the screen as the pane, then `over` (what a pop-up or header could draw on top), then the last step. The bytes it wrote.
    fn frame(t: &mut Out, s: &mut Vt100Screen, sel: Option<((u16, u16), (u16, u16))>, over: impl Fn(&mut Buffer)) -> Vec<u8> {
        let caps = caps();
        t.t.draw(|f| {
            let r = f.area();
            pane_cells(f.buffer_mut(), r, s, 0, &caps, sel);
            over(f.buffer_mut());
            finish(f.buffer_mut());
        })
        .unwrap();
        t.take()
    }

    /// (id, target, text) of the OSC 8 links in the bytes (neighbouring cells of one link joined), and the bytes without them. Panics on an
    /// OSC 8 that is not ended by ST or holds a control character, and on any escape that is not a CSI (what ratatui itself writes).
    fn parse(bytes: &[u8]) -> (Vec<(String, String, String)>, String) {
        let s = String::from_utf8(bytes.to_vec()).unwrap();
        let (mut links, mut plain, mut rest): (Vec<(String, String, String)>, String, &str) = (Vec::new(), String::new(), &s[..]);
        let (mut open, mut just_closed) = (None::<usize>, false);
        while let Some(i) = rest.find('\x1b') {
            let (before, tail) = rest.split_at(i);
            match open {
                Some(k) => links[k].2.push_str(before),
                None => plain.push_str(before),
            }
            let adjacent = before.is_empty();
            if let Some(body) = tail.strip_prefix("\x1b]8;") {
                let end = body.find(ST).expect("an OSC 8 without ST");
                let body_s = &body[..end];
                assert!(!body_s.contains(['\x07', '\x1b']), "{body_s:?}");
                let (params, uri) = body_s.split_once(';').expect("params;uri");
                if uri.is_empty() {
                    assert!(open.take().is_some(), "a close without an open");
                    just_closed = true;
                } else {
                    assert!(open.is_none(), "an open inside a link");
                    let id = params.strip_prefix("id=").expect("an id").to_string();
                    match links.last() {
                        Some(l) if just_closed && adjacent && l.0 == id && l.1 == uri => open = Some(links.len() - 1),
                        _ => {
                            links.push((id, uri.to_string(), String::new()));
                            open = Some(links.len() - 1);
                        }
                    }
                    just_closed = false;
                }
                rest = &body[end + ST.len()..];
            } else {
                let csi = tail.strip_prefix("\x1b[").unwrap_or_else(|| panic!("an escape that is not a CSI: {:?}", &tail[..tail.len().min(20)]));
                let n = csi.find(|c: char| ('\x40'..='\x7e').contains(&c)).unwrap();
                assert!(open.is_none(), "a CSI inside a link cell");
                plain.push_str(&tail[..2 + n + 1]);
                rest = &csi[n + 1..];
                just_closed = false;
            }
        }
        plain.push_str(rest);
        assert!(open.is_none(), "a link left open");
        (links, plain)
    }

    /// what an outer terminal shows after the bytes
    fn shown(bytes: &[u8], w: u16, h: u16) -> Vec<String> {
        let mut t = Vt100Screen::new(h, w, 0);
        t.process(bytes);
        t.rows()
    }

    fn screen(w: u16, h: u16, bytes: &str) -> Vt100Screen {
        let mut s = Vt100Screen::new(h, w, 0);
        s.process(bytes.as_bytes());
        s
    }

    const DOCS: &str = "https://example.com/docs";
    const LONG: &str = "https://example.com/long/url";

    /// the panes bytes: a link inside text, claude's link wrapped over two rows (one OSC 8 per row, one id), a plain URL, a link with wide glyphs
    fn linked() -> String {
        format!(
            "read \x1b]8;id=k1;{DOCS}\x07the docs\x1b]8;;\x07 and more\r\n\x1b]8;id=w;{LONG}\x07https://example.com/\x1b]8;;\x07\r\n\x1b]8;id=w;{LONG}\x07long/url\x1b]8;;\x07\r\nplain https://example.com/plain ok\r\n日本\x1b]8;;{DOCS}\x07語の\x1b]8;;\x07x"
        )
    }

    fn unlinked() -> String {
        let mut out = String::new();
        let mut it = linked().split("\x1b]8;").map(String::from).collect::<Vec<_>>().into_iter();
        out.push_str(&it.next().unwrap());
        for part in it {
            out.push_str(part.split_once('\x07').unwrap().1);
        }
        out
    }

    #[test]
    fn a_link_reaches_the_terminal_as_osc8_one_id_per_link_the_target_before_the_text_and_the_close_after_it() {
        let (mut t, mut s) = (terminal(40, 8), screen(40, 8, &linked()));
        let bytes = frame(&mut t, &mut s, None, |_| {});
        let (links, plain) = parse(&bytes);
        let texts: Vec<_> = links.iter().map(|l| (l.1.as_str(), l.2.as_str())).collect();
        assert_eq!(texts, [(DOCS, "the docs"), (LONG, "https://example.com/"), (LONG, "long/url"), (DOCS, "語"), (DOCS, "の")], "{links:?}");
        assert_eq!(links[1].0, links[2].0, "the two rows of a wrapped link are one link for the terminal");
        assert_eq!(links[3].0, links[4].0, "and the cells of a link are one link");
        assert_ne!(links[0].0, links[1].0, "another target, another id");
        assert!(!plain.contains("plain https://example.com/plain ok\x1b]"), "no OSC 8 around a plain URL");
        let first = String::from_utf8_lossy(&bytes);
        let (open, text, close) = (first.find(&format!(";{DOCS}{ST}t")).unwrap(), first.find("t\x1b]8;;").unwrap(), first.find("s\x1b]8;;").unwrap());
        assert!(open < text && text < close, "open {open}, first glyph {text}, close {close}");
    }

    #[test]
    fn the_text_around_a_link_does_not_move_with_or_without_links_wide_glyphs_included() {
        let with = {
            let (mut t, mut s) = (terminal(40, 8), screen(40, 8, &linked()));
            frame(&mut t, &mut s, None, |_| {})
        };
        let without = {
            let (mut t, mut s) = (terminal(40, 8), screen(40, 8, &unlinked()));
            frame(&mut t, &mut s, None, |_| {})
        };
        assert!(parse(&without).0.is_empty() && !parse(&with).0.is_empty());
        let (a, b) = (shown(&with, 40, 8), shown(&without, 40, 8));
        assert_eq!(a, b, "the outer screen is the same");
        assert_eq!(a[0], "read the docs and more");
        assert_eq!(a[4], "日本語のx", "wide glyphs of a link keep their columns and what follows");
        // and the cells after a wide glyph of a link are written at their own columns
        let (mut t, mut s) = (terminal(40, 8), screen(40, 8, &linked()));
        let mut moved = frame(&mut t, &mut s, None, |_| {});
        moved.extend(frame(&mut t, &mut s, None, |_| {}));
        assert_eq!(shown(&moved, 40, 8), a);
    }

    #[test]
    fn a_cell_of_a_link_rewritten_alone_carries_its_link() {
        let (mut t, mut s) = (terminal(40, 8), screen(40, 8, &linked()));
        let first = parse(&frame(&mut t, &mut s, None, |_| {})).0;
        // the selection (reverse video) over the middle of the text changes only those cells
        let bytes = frame(&mut t, &mut s, Some(((7, 0), (8, 0))), |_| {});
        let (links, plain) = parse(&bytes);
        assert_eq!(links.len(), 1, "{links:?}");
        assert_eq!((links[0].0.as_str(), links[0].1.as_str(), links[0].2.as_str()), (first[0].0.as_str(), DOCS, "e "), "the two cells, each closed: the next cell written is not in the link");
        assert!(!plain.contains("the") && !plain.contains("cs"), "only the changed cells were written: {plain:?}");
    }

    #[test]
    fn something_drawn_over_a_link_cell_is_left_as_drawn() {
        // a pop-up over the 'e' of "the": that cell is the pop-up's, with no link, and the cells next to it keep theirs
        let (mut t, mut s) = (terminal(40, 8), screen(40, 8, &linked()));
        let bytes = frame(&mut t, &mut s, None, |b| {
            b[(7, 0)].reset();
            b[(7, 0)].set_symbol("#");
        });
        let (links, _) = parse(&bytes);
        assert_eq!((links[0].2.as_str(), links[1].2.as_str()), ("th", " docs"), "{links:?}");
        assert_eq!(shown(&bytes, 40, 8)[0], "read th# docs and more");
        // over the second column of a wide glyph of a link: the glyph is not wrapped (its width is no longer what the pane drew)
        let mut b = Buffer::empty(Rect::new(0, 0, 40, 8));
        pane_cells(&mut b, Rect::new(0, 0, 40, 8), &mut screen(40, 8, &linked()), 0, &caps(), None);
        b[(5, 4)].set_symbol("@");
        finish(&mut b);
        assert_eq!((b[(4, 4)].symbol(), b[(4, 4)].diff_option), ("語", CellDiffOption::None));
        assert_eq!(b[(6, 4)].diff_option, CellDiffOption::ForcedWidth(NonZeroU16::new(2).unwrap()), "the next glyph of the link is still wrapped");
        // and nothing is left behind for the next frame
        finish(&mut b);
        assert!(!b[(0, 0)].symbol().contains('\x1b'));
    }

    #[test]
    fn a_target_cannot_inject_other_escape_sequences() {
        let hostile = "https://e.com/\x1b]8;;\x07\x1b\\\x1b[31mevil\x07\u{9c}\u{9b}";
        let w = wrap("x", "a:b;c\x1b", hostile).unwrap();
        assert_eq!(w.matches('\x1b').count(), 4, "two sequences and nothing else: {w:?}");
        assert!(!w.contains(['\x07', '\u{9c}', '\u{9b}']), "{w:?}");
        assert_eq!(w, "\x1b]8;id=abc;https://e.com/]8;;\\[31mevil\x1b\\x\x1b]8;;\x1b\\");
        assert_eq!(wrap("x", "a", &format!("https://e.com/{}", "a".repeat(MAX_URI))), None, "too long");
        assert_eq!(wrap("x", "a", "\x1b\x07"), None);
        assert_eq!(wrap("\x1b[2J", "a", DOCS), None, "a glyph is never a sequence");
        // end to end: the bytes of a frame have no escape but the two kinds
        let (mut t, mut s) = (terminal(40, 3), Vt100Screen::new(3, 40, 0));
        s.process(b"\x1b]8;;https://e.com/ok\x07click\x1b]8;;\x07");
        let bytes = frame(&mut t, &mut s, None, |_| {});
        assert_eq!(parse(&bytes).0.len(), 1);
    }

    #[test]
    fn a_link_too_long_to_pass_on_is_drawn_as_plain_text() {
        let long = format!("https://example.com/{}", "a".repeat(MAX_URI));
        let (mut t, mut s) = (terminal(40, 3), screen(40, 3, &format!("\x1b]8;;{long}\x07click\x1b]8;;\x07 me")));
        let bytes = frame(&mut t, &mut s, None, |_| {});
        let (links, plain) = parse(&bytes);
        assert!(links.is_empty() && plain.contains("click") && plain.contains("me"), "{links:?} {plain:?}");
    }

    #[test]
    fn the_same_link_has_the_same_id_wherever_it_is_and_another_target_has_another() {
        assert_eq!(link_id("k1", DOCS), link_id("k1", DOCS));
        assert_ne!(link_id("k1", DOCS), link_id("k1", LONG), "two panes may both say id=k1");
        assert_ne!(link_id("k1", DOCS), link_id("k2", DOCS));
        assert!(link_id("x", DOCS).chars().all(|c| c.is_ascii_alphanumeric()));
    }

    #[test]
    fn no_osc8_profile_draws_no_link() {
        let mut caps = caps();
        caps.osc8 = false;
        let (mut t, mut s) = (terminal(40, 8), screen(40, 8, &linked()));
        t.t.draw(|f| {
            let r = f.area();
            pane_cells(f.buffer_mut(), r, &mut s, 0, &caps, None);
            finish(f.buffer_mut());
        })
        .unwrap();
        assert!(parse(&t.take()).0.is_empty());
    }
}
