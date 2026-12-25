//! Code in the chat (blocks, diagrams, tool output, diffs, the pane's screen): never re-wrapped and never cut. What is wider
//! than its box swipes sideways inside it.
//!
//! A long press hands a whole chat block to the platform's text view, which holds only what was painted and cuts what a
//! clip of the block hides. So every row is painted twice: whole and see-through while the block is drawn (that is what gets
//! selected and copied), then for the eyes inside the scroll area, after the block was marked selectable (`Sideways::draw`).
use super::kit::*;
use rustcanvas::text::measure_code;
use rustcanvas::*;
use std::cell::RefCell;
use std::collections::HashMap;

/// How wide the fade over an edge with more behind it is.
const FADE: f32 = 24.0;

/// One code line, `dy` under the top of its box.
pub struct Row {
    pub dy: f32,
    pub text: String,
    pub size: f32,
    pub color: u32,
}

/// What stays put beside the rows (a diff's line numbers and signs), `dx` and `dy` from the box's corner.
pub struct Fixed {
    pub dx: f32,
    pub dy: f32,
    pub text: String,
    pub size: f32,
    pub bold: bool,
    pub color: u32,
}

struct Slide {
    id: String,
    area: Rect,
    /// the space left and right of the rows
    pad: f32,
    total: f32,
    /// the colour under the rows, for the fade
    under: u32,
    rows: Vec<Row>,
    fixed: Vec<Fixed>,
}

/// The sideways boxes of one chat block.
pub struct Sideways<'a> {
    /// how far each box was swiped when it was last drawn: the copy to select lies where the one on screen does
    seen: &'a RefCell<HashMap<String, f32>>,
    key: String,
    slides: Vec<Slide>,
}

impl<'a> Sideways<'a> {
    /// `key` tells this block's boxes from every other's.
    pub fn new(seen: &'a RefCell<HashMap<String, f32>>, key: String) -> Self {
        Sideways { seen, key, slides: Vec::new() }
    }

    /// A box of rows at `area`: keeps room for its scroll line under the last row.
    #[allow(clippy::too_many_arguments)]
    pub fn add(&mut self, p: &mut P, area: Rect, pad: f32, under: u32, mut rows: Vec<Row>, fixed: Vec<Fixed>) {
        if !p.draw {
            return;
        }
        for r in &mut rows {
            r.text = r.text.replace('\t', " ");
        }
        let wide = rows.iter().map(|r| measure_code(&r.text, r.size, false)).fold(0.0, f32::max);
        let total = (wide + 2.0 * pad).ceil();
        let id = format!("code:{}:{}", self.key, self.slides.len());
        let off = self.seen.borrow().get(&id).copied().unwrap_or(0.0).clamp(0.0, (total - area.w).max(0.0));
        for r in &rows {
            p.mono(&r.text, area.x + pad - off, area.y + r.dy, r.size, false, r.color & 0x00FF_FFFF);
        }
        self.slides.push(Slide { id, area, pad, total, under, rows, fixed });
    }

    /// Paints what is seen. Call it after the block was marked selectable. `screen`: rows outside it are left out.
    pub fn draw(self, p: &mut P, screen: Rect) {
        if !p.draw {
            return;
        }
        let c = p.c;
        let shows = |y: f32| y + 24.0 >= screen.y && y <= screen.bottom();
        for s in self.slides {
            let a = s.area;
            let mut off = 0.0;
            p.ui.hscroll_area(&s.id, a, s.total, |ui, rect| {
                off = a.x - rect.x;
                let mut p = P { ui, c, draw: true };
                for r in s.rows.iter().filter(|r| shows(a.y + r.dy)) {
                    p.mono(&r.text, rect.x + s.pad, a.y + r.dy, r.size, false, r.color);
                }
            });
            self.seen.borrow_mut().insert(s.id, off);
            for f in s.fixed.iter().filter(|f| shows(a.y + f.dy)) {
                p.mono(&f.text, a.x + f.dx, a.y + f.dy, f.size, f.bold, f.color);
            }
            // the scroll line is under the rows, maybe off the screen of a long box: the edges say it too
            let more = s.total - a.w - off;
            for i in 0..6 {
                let step = FADE / 6.0;
                let alpha = ((6 - i) as f32 / 7.0 * 255.0) as u32;
                let ink = (s.under & 0x00FF_FFFF) | (alpha << 24);
                if more > 1.0 {
                    p.fill(a.right() - (i + 1) as f32 * step, a.y, step, a.h - 6.0, 0.0, ink);
                }
                if off > 1.0 && s.fixed.is_empty() {
                    p.fill(a.x + i as f32 * step, a.y, step, a.h - 6.0, 0.0, ink);
                }
            }
        }
    }
}
