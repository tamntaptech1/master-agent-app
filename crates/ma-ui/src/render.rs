//! Drawing: pane cells into the ratatui buffer, headers, status bar, overlays.
use crate::caps::{self, Caps};
use crate::copymode::Copy;
use crate::overlay::{Kind, Overlay};
use crate::table;
use ma_core::screen::{CellView, Screen};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

/// Write text at (x, y) up to max_x (exclusive); a zero-width char joins the previous cell. Returns the next x.
pub fn put(buf: &mut Buffer, mut x: u16, y: u16, max_x: u16, s: &str, style: Style) -> u16 {
    let mut last: Option<u16> = None;
    for ch in s.chars() {
        let w = ch.width().unwrap_or(0) as u16;
        if w == 0 {
            if let Some(lx) = last {
                let cell = &mut buf[(lx, y)];
                let mut sym = cell.symbol().to_string();
                sym.push(ch);
                cell.set_symbol(&sym);
            }
            continue;
        }
        if x + w > max_x {
            break;
        }
        let cell = &mut buf[(x, y)];
        cell.set_symbol(ch.encode_utf8(&mut [0; 4])).set_style(style);
        for k in 1..w {
            buf[(x + k, y)].set_symbol("").set_style(style);
        }
        last = Some(x);
        x += w;
    }
    x
}

pub fn fill(buf: &mut Buffer, r: Rect, style: Style) {
    for y in r.y..r.y + r.height {
        for x in r.x..r.x + r.width {
            buf[(x, y)].set_symbol(" ").set_style(style);
        }
    }
}

pub fn cell_style(c: &CellView, caps: &Caps) -> Style {
    let mut s = Style::default().fg(caps::color(c.fg, caps.depth)).bg(caps::color(c.bg, caps.depth));
    let mut m = Modifier::empty();
    if c.bold { m |= Modifier::BOLD }
    if c.dim { m |= Modifier::DIM }
    if c.italic { m |= Modifier::ITALIC }
    if c.underline { m |= Modifier::UNDERLINED }
    if c.inverse { m |= Modifier::REVERSED }
    s = s.add_modifier(m);
    s
}

/// The pane's screen (scrolled back by offset rows) into rect r. sel = a drag selection in pane-local cells.
pub fn pane_cells(buf: &mut Buffer, r: Rect, screen: &mut dyn Screen, offset: usize, caps: &Caps, sel: Option<((u16, u16), (u16, u16))>) {
    if offset > 0 {
        screen.set_scrollback(offset);
    }
    let (rows, cols) = screen.size();
    let sel = sel.map(|(a, b)| if (a.1, a.0) <= (b.1, b.0) { (a, b) } else { (b, a) });
    for y in 0..r.height.min(rows) {
        let mut x = 0;
        while x < r.width.min(cols) {
            let Some(c) = screen.cell(y, x) else { break };
            let mut style = cell_style(&c, caps);
            if let Some((a, b)) = sel {
                if (y, x) >= (a.1, a.0) && (y, x) <= (b.1, b.0) {
                    style = style.add_modifier(Modifier::REVERSED);
                }
            }
            let out = &mut buf[(r.x + x, r.y + y)];
            if c.cont {
                out.set_symbol("").set_style(style);
            } else {
                out.set_symbol(if c.text.is_empty() { " " } else { &c.text }).set_style(style);
            }
            x += 1;
        }
    }
    if caps.osc8 {
        crate::hyperlink::note(buf, r, &screen.link_runs());
    }
    if offset > 0 {
        screen.set_scrollback(0);
    }
}

pub fn copy_view(buf: &mut Buffer, r: Rect, c: &Copy) {
    fill(buf, r, Style::default());
    for row in 0..r.height as usize {
        let li = c.top + row;
        let Some(line) = c.lines.get(li) else { break };
        let mut x = r.x;
        for (ci, ch) in line.chars().enumerate() {
            let w = ch.width().unwrap_or(0) as u16;
            let mut st = Style::default();
            if c.is_selected(li, ci) {
                st = st.add_modifier(Modifier::REVERSED);
            }
            if (li, ci) == c.cur {
                st = st.add_modifier(Modifier::REVERSED | Modifier::BOLD).fg(Color::Yellow);
            }
            if w == 0 {
                continue;
            }
            if x + w > r.x + r.width {
                break;
            }
            put(buf, x, r.y + row as u16, r.x + r.width, ch.encode_utf8(&mut [0; 4]), st);
            x += w;
        }
        // the cursor on an empty position is still visible
        if li == c.cur.0 && c.cur.1 >= line.chars().count() && x < r.x + r.width {
            put(buf, x, r.y + row as u16, r.x + r.width, " ", Style::default().add_modifier(Modifier::REVERSED));
        }
    }
}

pub fn overlay_view(buf: &mut Buffer, r: Rect, o: &Overlay) -> (usize, usize) {
    clear(buf, r);
    let title = format!(" {} · j/k scroll · g/G top/bottom · Esc close ", o.title);
    put(buf, r.x, r.y, r.x + r.width, &title, Style::default().add_modifier(Modifier::REVERSED));
    let body = Rect { y: r.y + 1, height: r.height.saturating_sub(1), ..r };
    let lines = o.lines(body.width as usize);
    let top = o.scroll.unwrap_or(lines.len().saturating_sub(body.height as usize)).min(lines.len());
    for (i, (k, t)) in lines.iter().skip(top).take(body.height as usize).enumerate() {
        let st = match k {
            Kind::User => Style::default().fg(Color::Cyan).add_modifier(Modifier::BOLD),
            Kind::Assistant => Style::default(),
            Kind::Tool => Style::default().add_modifier(Modifier::DIM),
        };
        put(buf, body.x, body.y + i as u16, body.x + body.width, t, st);
    }
    (lines.len(), body.height as usize)
}

/// Empty every cell of r: symbol, colours and modifiers. (`fill` only sets the style it is given on top of what a cell already has,
/// so a pane's colours, underline or reverse video would show through a "cleared" area.)
/// A wide glyph the area cuts in two loses its other half too, so no half glyph is left at the edge.
pub fn clear(buf: &mut Buffer, r: Rect) {
    let r = r.intersection(buf.area);
    if r.is_empty() {
        return;
    }
    for y in r.y..r.bottom() {
        if r.x > buf.area.x && buf[(r.x - 1, y)].symbol().width() > 1 {
            buf[(r.x - 1, y)].set_symbol(" ");
        }
        if r.right() < buf.area.right() && buf[(r.right(), y)].symbol().is_empty() {
            buf[(r.right(), y)].set_symbol(" ");
        }
        for x in r.x..r.right() {
            buf[(x, y)].reset();
        }
    }
}

/// The look of every pop-up: reverse video. The box is filled with the terminal's own foreground colour and its text takes the
/// terminal's own background, so it stands out from the panes on any profile (dark, light, 16 colours, a theme we know nothing
/// about) with no colour of ours that one theme could hide. The rest of the chrome (focused header, status bar) already works this way.
pub fn popup_style() -> Style {
    Style::default().add_modifier(Modifier::REVERSED)
}

/// A pop-up: a box centred in `r` with a rounded border, a bold title in the top edge and one line of text per row. The area is cleared
/// first, so nothing of the pane underneath shows inside it. Every pop-up goes through this one function (help, update, quit and
/// restart boxes), so a new one gets the same look. Returns the box's rect (clipped to `r`).
pub fn popup(buf: &mut Buffer, r: Rect, title: &str, lines: &[&str]) -> Rect {
    // (a line's cells as `put` draws them: a table's right edge must not be clipped by a narrower count)
    let text_w = lines.iter().map(|l| l.width().max(table::cols(l))).max().unwrap_or(10).max(title.width() + 2);
    let w = (text_w + 4).min(r.width as usize) as u16;
    let h = (lines.len() as u16 + 2).min(r.height);
    let box_ = Rect { x: r.x + (r.width.saturating_sub(w)) / 2, y: r.y + (r.height.saturating_sub(h)) / 2, width: w, height: h };
    if box_.is_empty() {
        return box_;
    }
    popup_frame(buf, box_, title);
    let st = popup_style();
    let right = box_.right();
    // a space between the border and the text, unless the window is so narrow that the text would be cut for it
    let pad = if text_w + 4 <= r.width as usize { 2 } else { 1 };
    for (i, l) in lines.iter().enumerate().take(box_.height.saturating_sub(2) as usize) {
        put(buf, box_.x + pad, box_.y + 1 + i as u16, right.saturating_sub(pad).max(box_.x + pad), l, st);
    }
    box_
}

/// The box of a pop-up: cleared, filled with the pop-up look, a rounded border and a bold title in the top edge. The text (or, for the quick look,
/// a pane) goes inside it.
pub fn popup_frame(buf: &mut Buffer, box_: Rect, title: &str) {
    if box_.is_empty() {
        return;
    }
    clear(buf, box_);
    let st = popup_style();
    for y in box_.y..box_.bottom() {
        for x in box_.x..box_.right() {
            buf[(x, y)].set_style(st);
        }
    }
    let (right, w) = (box_.right(), box_.width);
    if w >= 2 && box_.height >= 2 {
        let edge = |l: &str, m: &str, rr: &str| format!("{l}{}{rr}", m.repeat(w as usize - 2));
        put(buf, box_.x, box_.y, right, &edge("╭", "─", "╮"), st);
        put(buf, box_.x, box_.bottom() - 1, right, &edge("╰", "─", "╯"), st);
        for y in box_.y + 1..box_.bottom() - 1 {
            put(buf, box_.x, y, right, "│", st);
            put(buf, right - 1, y, right, "│", st);
        }
        put(buf, box_.x + 2, box_.y, right - 1, &format!(" {title} "), st.add_modifier(Modifier::BOLD));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pane full of text in every colour and attribute the popup could inherit by mistake.
    fn busy(w: u16, h: u16) -> Buffer {
        let mut b = Buffer::empty(Rect::new(0, 0, w, h));
        for y in 0..h {
            for x in 0..w {
                let st = match (x + y) % 5 {
                    0 => Style::default().fg(Color::Red).bg(Color::Blue),
                    1 => Style::default().fg(Color::Indexed(200)).add_modifier(Modifier::UNDERLINED | Modifier::BOLD),
                    2 => Style::default().bg(Color::Rgb(10, 200, 30)).add_modifier(Modifier::DIM),
                    3 => Style::default().add_modifier(Modifier::REVERSED | Modifier::ITALIC),
                    _ => Style::default(),
                };
                b[(x, y)].set_symbol(if (x + y) % 2 == 0 { "§" } else { "¶" }).set_style(st);
            }
        }
        b
    }

    fn popup_style_ok(c: &ratatui::buffer::Cell) -> bool {
        c.fg == Color::Reset && c.bg == Color::Reset && c.underline_color == Color::Reset && (c.modifier - Modifier::BOLD) == Modifier::REVERSED
    }

    #[test]
    fn a_popup_over_busy_content_carries_its_own_look_and_none_of_what_is_under_it() {
        let before = busy(60, 16);
        let mut b = before.clone();
        let r = popup(&mut b, Rect::new(0, 0, 60, 16), "title", &["first line", "", "second line is the longest of them"]);
        assert!(r.width >= 38 && r.height == 5, "{r:?}");
        for y in 0..16 {
            for x in 0..60 {
                let inside = r.contains(ratatui::layout::Position::new(x, y));
                if inside {
                    let c = &b[(x, y)];
                    assert!(popup_style_ok(c), "({x},{y}) {c:?}: reverse video on the terminal's own colours, nothing inherited");
                    assert!(c.symbol() != "§" && c.symbol() != "¶", "({x},{y}) the pane shows through");
                } else {
                    assert_eq!(b[(x, y)], before[(x, y)], "({x},{y}) outside the box nothing changes");
                }
            }
        }
        let rows: Vec<String> = (r.y..r.bottom()).map(|y| (r.x..r.right()).map(|x| b[(x, y)].symbol().to_string()).collect()).collect();
        assert!(rows[0].starts_with("╭─ title ─") && rows[0].ends_with('╮'), "{rows:?}");
        assert!(rows[4].starts_with('╰') && rows[4].ends_with('╯'));
        assert!(rows[1].starts_with("│ first line") && rows[3].contains("second line is the longest of them"), "{rows:?}");
        assert!(b[(r.x + 3, r.y)].modifier.contains(Modifier::BOLD), "the title is bold");
    }

    #[test]
    fn a_popup_is_centred_and_clipped_to_a_small_area_without_panicking() {
        let lines = ["a fairly long line of text that does not fit", "x"];
        for (w, h) in [(0, 0), (1, 1), (2, 2), (3, 1), (4, 3), (10, 2), (12, 4), (80, 1), (80, 24)] {
            let before = busy(w.max(1), h.max(1));
            let mut b = before.clone();
            let area = Rect::new(0, 0, w, h);
            let r = popup(&mut b, area, "a title that is wider than the box", &lines);
            assert!(area.contains_rect_or_empty(r), "{r:?} in {area:?}");
            for y in 0..before.area.height {
                for x in 0..before.area.width {
                    if !r.contains(ratatui::layout::Position::new(x, y)) {
                        assert_eq!(b[(x, y)], before[(x, y)], "{w}x{h} ({x},{y}) outside the box nothing changes");
                    }
                }
            }
        }
        let mut b = busy(40, 20);
        let r = popup(&mut b, Rect::new(0, 0, 40, 20), "t", &["abc"]);
        assert_eq!((r.x, r.y), ((40 - r.width) / 2, (20 - r.height) / 2), "centred");
    }

    trait Contains {
        fn contains_rect_or_empty(&self, r: Rect) -> bool;
    }
    impl Contains for Rect {
        fn contains_rect_or_empty(&self, r: Rect) -> bool {
            r.is_empty() || (r.x >= self.x && r.y >= self.y && r.right() <= self.right() && r.bottom() <= self.bottom())
        }
    }

    #[test]
    fn a_popup_never_leaves_half_of_a_wide_glyph_at_its_edge() {
        // wide glyphs everywhere; the box lands on an even and an odd column across the widths, so each edge cuts a glyph in some run
        let mut cut = 0;
        for w in 36..=44u16 {
            let mut b = Buffer::empty(Rect::new(0, 0, w, 5));
            for y in 0..5 {
                put(&mut b, 0, y, w, &"日".repeat(w as usize / 2), Style::default().fg(Color::Green));
            }
            let r = popup(&mut b, Rect::new(0, 0, w, 5), "t", &["x"]);
            for y in 0..5 {
                for x in 0..w {
                    let wide = b[(x, y)].symbol().width() > 1;
                    let cont = b[(x, y)].symbol().is_empty();
                    if wide {
                        assert!(x + 1 < w && b[(x + 1, y)].symbol().is_empty(), "w={w} ({x},{y}): a wide glyph without its second half");
                    }
                    if cont {
                        assert!(x > 0 && b[(x - 1, y)].symbol().width() > 1, "w={w} ({x},{y}): a second half without its glyph");
                    }
                }
                if y == 1 {
                    let was_cut = |x: u16| x < w && x >= 1 && (x % 2 == 1);
                    cut += was_cut(r.x) as u32 + was_cut(r.right()) as u32;
                }
            }
        }
        assert!(cut > 0, "the widths never cut a glyph at an edge: the test proves nothing");
    }

    #[test]
    fn the_transcript_overlay_does_not_inherit_the_panes_styles() {
        let mut b = busy(50, 10);
        let o = Overlay { title: "t".into(), entries: vec![(Kind::Assistant, "hello".into())], scroll: None };
        overlay_view(&mut b, Rect::new(0, 0, 50, 10), &o);
        for y in 1..10 {
            for x in 0..50 {
                let c = &b[(x, y)];
                assert!(c.symbol() != "§" && c.symbol() != "¶", "({x},{y}) pane text shows through");
                assert!(c.fg == Color::Reset && c.bg == Color::Reset && c.modifier.is_empty(), "({x},{y}) {c:?}");
            }
        }
    }
}
