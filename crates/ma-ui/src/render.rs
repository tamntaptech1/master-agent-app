//! Drawing: pane cells into the ratatui buffer, headers, status bar, overlays.
use crate::caps::{self, Caps};
use crate::copymode::Copy;
use crate::overlay::{Kind, Overlay};
use ma_core::screen::{CellView, Screen};
use ratatui::buffer::Buffer;
use ratatui::layout::Rect;
use ratatui::style::{Color, Modifier, Style};
use unicode_width::UnicodeWidthChar;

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
    fill(buf, r, Style::default());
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

pub fn text_box(buf: &mut Buffer, r: Rect, title: &str, lines: &[&str]) {
    let w = (lines.iter().map(|l| l.chars().count()).max().unwrap_or(10).max(title.chars().count()) + 4).min(r.width as usize) as u16;
    let h = (lines.len() as u16 + 2).min(r.height);
    let box_ = Rect { x: r.x + (r.width.saturating_sub(w)) / 2, y: r.y + (r.height.saturating_sub(h)) / 2, width: w, height: h };
    fill(buf, box_, Style::default());
    let st = Style::default().add_modifier(Modifier::REVERSED);
    put(buf, box_.x, box_.y, box_.x + box_.width, &format!(" {title} "), st);
    for (i, l) in lines.iter().enumerate().take(h.saturating_sub(1) as usize) {
        put(buf, box_.x + 1, box_.y + 1 + i as u16, box_.x + box_.width - 1, l, Style::default());
    }
}
