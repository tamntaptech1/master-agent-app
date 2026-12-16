//! Where each pane goes. Pure rectangle math: master left; the worker side is a grid of live panes (C) or one large pane
//! with the other workers as cards (B, "rail"); a worker that does not fit the grid is a card too, so every worker is
//! on screen (no paging, nothing scrolls); narrow windows show one pane at a time, zoom shows the focused pane alone.
use ratatui::layout::Rect;
use std::collections::HashMap;

/// A worker pane shorter than this cuts claude's trust dialog off (measured: 10 pty rows show both options + footer, plus the header row).
pub const MIN_ROWS: u16 = 11;
/// claude's dialogs wrap legibly at 36 columns.
pub const MIN_COLS: u16 = 36;
pub const CARD_COLS: u16 = 24;
pub const NARROW: u16 = 100;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Arrange {
    /// C: master | grid of live worker panes (+ cards for the ones that do not fit)
    #[default]
    Grid,
    /// B: master | one large worker pane + a stable list of cards under it (every worker, the large one's highlighted)
    Rail,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opts {
    pub zoom: bool,
    pub column: bool,
    pub master_pct: u16,
    pub arrange: Arrange,
    /// the last focused worker (0 = none): stays a pane while the master has the focus
    pub rail: u32,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { zoom: false, column: true, master_pct: 55, arrange: Arrange::Grid, rail: 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneRect {
    pub id: u32,
    pub header: Rect,
    pub content: Rect,
}

/// A worker without a live pane: 1 or 2 rows, drawn from its state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CardRect {
    pub id: u32,
    pub rect: Rect,
    /// rail: the card of the worker shown in the large pane (drawn highlighted; the list itself never changes)
    pub selected: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub panes: Vec<PaneRect>,
    pub divider: Option<Rect>,
    pub status: Rect,
    /// one pane at a time: the header row of the shown pane is a tab bar
    pub tabbed: bool,
    pub cards: Vec<CardRect>,
    /// vertical rules between the panes of one grid row
    pub rules: Vec<Rect>,
    /// horizontal rules between two grid rows (1 row high, the width of the worker column)
    pub hrules: Vec<Rect>,
    /// (columns, rows) of the grid; (1, 1) for one pane
    pub grid: (u16, u16),
    /// workers that fit neither as a pane nor as a card (the "+N more" line)
    pub more: usize,
    pub more_row: Rect,
}

/// Every cell of a divider / rule with the box-drawing glyph that joins it to its neighbours (│ ─ ├ ┤ ┬ ┴ ┼).
pub fn rule_glyphs(l: &Layout) -> Vec<(u16, u16, char)> {
    // a vertical cell is joined up and down, a horizontal one left and right; a neighbouring rule cell adds its side
    let mut cells: HashMap<(u16, u16), bool> = HashMap::new(); // true = vertical
    for r in l.divider.iter().chain(&l.rules) {
        cells.extend((r.y..r.y + r.height).flat_map(|y| (r.x..r.x + r.width).map(move |x| ((x, y), true))));
    }
    for r in &l.hrules {
        cells.extend((r.y..r.y + r.height).flat_map(|y| (r.x..r.x + r.width).map(move |x| ((x, y), false))));
    }
    let has = |x: Option<u16>, y: Option<u16>| matches!((x, y), (Some(x), Some(y)) if cells.contains_key(&(x, y)));
    let mut out: Vec<(u16, u16, char)> = cells
        .iter()
        .map(|(&(x, y), &vertical)| {
            let (up, down) = (vertical || has(Some(x), y.checked_sub(1)), vertical || has(Some(x), y.checked_add(1)));
            let (left, right) = (!vertical || has(x.checked_sub(1), Some(y)), !vertical || has(x.checked_add(1), Some(y)));
            let g = match (up, down, left, right) {
                (true, true, true, true) => '┼',
                (true, true, false, true) => '├',
                (true, true, true, false) => '┤',
                (false, true, true, true) => '┬',
                (true, false, true, true) => '┴',
                (_, _, true, true) => '─',
                _ => '│',
            };
            (x, y, g)
        })
        .collect();
    out.sort_by_key(|&(x, y, _)| (y, x));
    out
}

fn pane(id: u32, r: Rect) -> PaneRect {
    let header = Rect { height: r.height.min(1), ..r };
    let content = Rect { y: r.y + header.height, height: r.height - header.height, ..r };
    PaneRect { id, header, content }
}

fn ceil_div(a: usize, b: usize) -> usize {
    (a + b - 1) / b
}

/// (columns, rows) for k live panes in w x h, or None when they do not fit (each >= MIN_COLS x MIN_ROWS).
pub fn shape(k: usize, w: u16, h: u16) -> Option<(usize, usize)> {
    let cmax = ((w as usize + 1) / (MIN_COLS as usize + 1)).max(1);
    // rows of >= MIN_ROWS with a 1-row rule between each two
    let rmax = (h as usize + 1) / (MIN_ROWS as usize + 1);
    if k == 0 || rmax == 0 {
        return None;
    }
    let mut rows = 1;
    while rows * rows < k {
        rows += 1;
    }
    let mut cols = ceil_div(k, rows);
    if cols > cmax {
        cols = cmax;
        rows = ceil_div(k, cols);
    }
    if rows > rmax {
        rows = rmax;
        cols = ceil_div(k, rows);
        if cols > cmax {
            return None;
        }
    }
    Some((cols, ceil_div(k, cols)))
}

/// The strip of cards under the panes: row height, columns, how many are shown, how many are left out, strip height.
struct Strip {
    rowh: u16,
    cols: u16,
    shown: usize,
    more: usize,
    h: u16,
}

impl Strip {
    fn all(cards: usize, rowh: u16, cols: u16) -> Strip {
        Strip { rowh, cols, shown: cards, more: 0, h: if cards == 0 { 0 } else { rowh * ceil_div(cards, cols as usize) as u16 } }
    }

    /// 1-row cards in at most `avail` rows; what does not fit becomes a "+N more" line.
    fn capped(cards: usize, cols: u16, avail: u16) -> Strip {
        let need = ceil_div(cards.max(1), cols as usize) as u16;
        if cards == 0 || need <= avail {
            return Strip::all(cards, 1, cols);
        }
        let rows = avail.saturating_sub(1);
        let shown = rows as usize * cols as usize;
        Strip { rowh: 1, cols, shown, more: cards - shown, h: avail }
    }
}

/// Place the cards of `ids` (in order) in the strip; `selected` is the highlighted one. When the strip cannot show them all
/// ("+N more"), the shown window slides so the selected card is on screen (centred when it can be).
fn place_cards(l: &mut Layout, strip_rect: Rect, ids: &[u32], s: &Strip, selected: Option<u32>) {
    let start = match selected.and_then(|id| ids.iter().position(|x| *x == id)) {
        Some(i) if s.more > 0 => i.saturating_sub(s.shown / 2).min(ids.len() - s.shown.min(ids.len())),
        _ => 0,
    };
    let (bw, ex) = (strip_rect.width / s.cols, strip_rect.width % s.cols);
    for (i, id) in ids.iter().skip(start).take(s.shown).enumerate() {
        let (cx, cy) = (i as u16 % s.cols, i as u16 / s.cols);
        let w = bw + if cx < ex { 1 } else { 0 };
        l.cards.push(CardRect { id: *id, rect: Rect { x: strip_rect.x + cx * bw + cx.min(ex), y: strip_rect.y + cy * s.rowh, width: w, height: s.rowh }, selected: selected == Some(*id) });
    }
    if s.more > 0 && strip_rect.height > 0 {
        l.more = s.more;
        l.more_row = Rect { y: strip_rect.y + strip_rect.height - 1, height: 1, ..strip_rect };
    }
}

fn card_cols(w: u16) -> u16 {
    ((w as usize + 1) / (CARD_COLS as usize + 1)).max(1) as u16
}

/// C: k live panes + cards for the rest. The largest k that fits (cards of 2 rows take their strip first); the
/// focused worker always takes a pane (the last slot when it is not among the first k).
fn grid(l: &mut Layout, col: Rect, workers: &[u32], eff: Option<u32>) {
    let n = workers.len();
    let ncol = card_cols(col.width);
    let mut pick = None;
    for k in (1..=n).rev() {
        let s = Strip::all(n - k, 2, ncol);
        if col.height >= s.h {
            if let Some(sh) = shape(k, col.width, col.height - s.h) {
                pick = Some((k, sh, s));
                break;
            }
        }
    }
    // not even one pane + 2-row cards: one pane (>= MIN_ROWS when the window has them) and 1-row cards, then "+N more"
    let (k, (cols, rows), s) = pick.unwrap_or_else(|| (1, (1, 1), Strip::capped(n - 1, ncol, col.height.saturating_sub(MIN_ROWS))));
    let mut slots: Vec<u32> = workers[..k].to_vec();
    if let Some(e) = eff {
        if !slots.contains(&e) {
            slots[k - 1] = e;
        }
    }
    let area = Rect { height: col.height - s.h, ..col };
    let rows_h = area.height - (rows as u16 - 1); // minus one rule row between each two grid rows
    let (base_h, extra_h) = (rows_h / rows as u16, rows_h % rows as u16);
    let mut y = area.y;
    let mut next = 0;
    for r in 0..rows {
        let m = if r + 1 < rows { cols } else { k - cols * (rows - 1) };
        let h = base_h + if (r as u16) < extra_h { 1 } else { 0 };
        let avail = area.width - (m as u16 - 1);
        let (base_w, extra_w) = (avail / m as u16, avail % m as u16);
        let mut x = area.x;
        for c in 0..m {
            let w = base_w + if (c as u16) < extra_w { 1 } else { 0 };
            l.panes.push(pane(slots[next], Rect { x, y, width: w, height: h }));
            next += 1;
            x += w;
            if c + 1 < m {
                l.rules.push(Rect { x, y, width: 1, height: h });
                x += 1;
            }
        }
        y += h;
        if r + 1 < rows {
            l.hrules.push(Rect { x: area.x, y, width: area.width, height: 1 });
            y += 1;
        }
    }
    l.grid = (cols as u16, rows as u16);
    let rest: Vec<u32> = workers.iter().copied().filter(|w| !slots.contains(w)).collect();
    place_cards(l, Rect { y: area.y + area.height, height: s.h, ..col }, &rest, &s, None);
}

/// B: one large pane (the focused worker) and a card for every worker under it (the large one's is `selected`, the list never reorders or shrinks). Cards: 2 rows in one column; when
/// they would take more than half the area, 1 row; then more columns; the large pane never drops below MIN_ROWS.
fn rail(l: &mut Layout, col: Rect, workers: &[u32], eff: Option<u32>) {
    let large = eff.unwrap_or(workers[0]);
    // the list is every worker, in worker order, whoever is selected (the large pane's card is highlighted, not removed);
    // a lone worker has nothing to switch to: no list
    let list: &[u32] = if workers.len() > 1 { workers } else { &[] };
    let ncol = card_cols(col.width);
    let fits = |s: &Strip| s.h * 2 <= col.height && col.height - s.h >= MIN_ROWS;
    let s = [(2, 1), (1, 1)]
        .into_iter()
        .chain((2..=ncol).map(|c| (1, c)))
        .map(|(rowh, cols)| Strip::all(list.len(), rowh, cols))
        .find(fits)
        .unwrap_or_else(|| Strip::capped(list.len(), ncol, col.height.saturating_sub(MIN_ROWS)));
    let area = Rect { height: col.height - s.h, ..col };
    l.panes.push(pane(large, area));
    l.grid = (1, 1);
    place_cards(l, Rect { y: area.y + area.height, height: s.h, ..col }, list, &s, Some(large));
}

pub fn compute(area: Rect, master: u32, workers: &[u32], focus: u32, o: &Opts) -> Layout {
    if area.height < 2 || area.width < 4 {
        return Layout { status: area, ..Layout::default() };
    }
    let status = Rect { y: area.y + area.height - 1, height: 1, ..area };
    let body = Rect { height: area.height - 1, ..area };
    let mut l = Layout { status, grid: (1, 1), ..Layout::default() };
    let known = focus == master || workers.contains(&focus);
    let focus = if known { focus } else { master };
    if o.zoom || workers.is_empty() || !o.column || area.width < NARROW {
        let id = if workers.is_empty() || (!o.zoom && !o.column) { master } else { focus };
        l.tabbed = !o.zoom && !workers.is_empty() && o.column && area.width < NARROW;
        l.panes.push(pane(id, body));
        return l;
    }
    let lw = (area.width as u32 * o.master_pct as u32 / 100) as u16;
    let lw = lw.clamp(40.min(area.width - 2), area.width.saturating_sub(30).max(1));
    l.panes.push(pane(master, Rect { width: lw, ..body }));
    l.divider = Some(Rect { x: body.x + lw, width: 1, ..body });
    let col = Rect { x: body.x + lw + 1, width: body.width - lw - 1, ..body };
    // the worker that stays a pane: the focused one, or the last focused while the master has the focus
    let eff = [focus, o.rail].into_iter().find(|id| workers.contains(id));
    match o.arrange {
        Arrange::Grid => grid(&mut l, col, workers, eff),
        Arrange::Rail => rail(&mut l, col, workers, eff),
    }
    l
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    fn r(w: u16, h: u16) -> Rect {
        Rect { x: 0, y: 0, width: w, height: h }
    }

    fn ws(n: usize) -> Vec<u32> {
        (2..2 + n as u32).collect()
    }

    fn with(a: Arrange) -> Opts {
        Opts { arrange: a, ..Opts::default() }
    }

    fn rect_ids(l: &Layout) -> (Vec<u32>, Vec<u32>) {
        (l.panes[1..].iter().map(|p| p.id).collect(), l.cards.iter().map(|c| c.id).collect())
    }

    #[test]
    fn master_left_workers_stacked_right() {
        let l = compute(r(160, 50), 1, &[2, 3], 1, &Opts::default());
        assert_eq!(l.panes.len(), 3);
        assert_eq!(l.panes[0].header, Rect { x: 0, y: 0, width: 88, height: 1 });
        assert_eq!(l.panes[0].content.height, 48);
        assert_eq!(l.divider, Some(Rect { x: 88, y: 0, width: 1, height: 49 }));
        assert_eq!((l.panes[1].header.x, l.panes[1].header.y, l.panes[1].content.height), (89, 0, 23));
        assert_eq!(l.hrules, vec![Rect { x: 89, y: 24, width: 71, height: 1 }], "one rule between the two worker panes");
        assert_eq!((l.panes[2].header.y, l.panes[2].content.height), (25, 23));
        assert_eq!(l.status, Rect { x: 0, y: 49, width: 160, height: 1 });
    }

    #[test]
    fn grid_shapes_1_to_12_at_160_200_240() {
        // (cols, rows, cards) for 1..=12 workers: the table of docs/grid/README.md (a row costs MIN_ROWS + the 1-row rule above it)
        let t160 = [(1, 1, 0), (1, 2, 0), (1, 3, 0), (1, 3, 1), (1, 3, 2), (1, 3, 3), (1, 3, 4), (1, 2, 6), (1, 2, 7), (1, 2, 8), (1, 2, 9), (1, 2, 10)];
        let t200 = [(1, 1, 0), (1, 2, 0), (2, 2, 0), (2, 2, 0), (2, 3, 0), (2, 3, 0), (2, 4, 0), (2, 4, 0), (2, 4, 1), (2, 4, 2), (2, 4, 3), (2, 3, 6)];
        let t240 = [(1, 1, 0), (1, 2, 0), (2, 2, 0), (2, 2, 0), (2, 3, 0), (2, 3, 0), (2, 4, 0), (2, 4, 0), (2, 5, 0), (2, 5, 0), (2, 4, 3), (2, 4, 4)];
        for ((w, h), table) in [((160, 40), t160), ((200, 50), t200), ((240, 60), t240)] {
            for (i, want) in table.iter().enumerate() {
                let l = compute(r(w, h), 1, &ws(i + 1), 1, &Opts::default());
                assert_eq!((l.grid.0, l.grid.1, l.cards.len()), *want, "{} workers at {w}x{h}", i + 1);
                assert_eq!(l.more, 0);
            }
        }
    }

    #[test]
    fn grid_panes_respect_min_cols_and_rows() {
        for (w, h) in [(100, 24), (120, 30), (160, 40), (200, 50), (240, 60), (300, 80)] {
            for n in 1..=40 {
                let l = compute(r(w, h), 1, &ws(n), 1, &Opts::default());
                for p in &l.panes[1..] {
                    assert!(p.content.width >= MIN_COLS, "{n} workers at {w}x{h}: {p:?}");
                    assert!(p.header.height + p.content.height >= MIN_ROWS, "{n} workers at {w}x{h}: {p:?}");
                }
            }
        }
    }

    #[test]
    fn no_paging_every_worker_is_a_pane_or_a_card() {
        for a in [Arrange::Grid, Arrange::Rail] {
            for (w, h) in [(100, 24), (120, 30), (160, 40), (200, 50), (240, 60), (300, 80)] {
                for n in 1..=40usize {
                    for focus in [1, 2, 2 + n as u32 / 2, 1 + n as u32] {
                        let l = compute(r(w, h), 1, &ws(n), focus, &with(a));
                        let (panes, cards) = rect_ids(&l);
                        let mut all: Vec<u32> = panes.iter().chain(&cards).copied().collect();
                        all.sort();
                        all.dedup();
                        assert_eq!(all.len() + l.more, n, "{a:?} {n} workers at {w}x{h} focus {focus}: panes {panes:?} cards {cards:?} more {}", l.more);
                        assert!(all.iter().all(|id| ws(n).contains(id)));
                        // from 160x40 up, up to 40 workers: every one is on screen, nothing counted as "more"
                        if w >= 160 {
                            assert_eq!((all, l.more), (ws(n), 0), "{a:?} {n} workers at {w}x{h} focus {focus}");
                        }
                        assert!(!l.tabbed);
                    }
                }
            }
        }
        // far beyond what fits: nothing is lost silently, the rest is counted in "+N more"
        let l = compute(r(160, 40), 1, &ws(200), 1, &Opts::default());
        assert!(l.more > 0 && l.panes.len() - 1 + l.cards.len() + l.more == 200, "{} {} {}", l.panes.len(), l.cards.len(), l.more);
        assert_eq!((l.more_row.height, l.more_row.width), (1, 71));
    }

    #[test]
    fn focused_worker_is_always_a_pane_in_grid() {
        // 8 workers at 160x40: 2 panes + 6 cards
        let all = ws(8);
        let l = compute(r(160, 40), 1, &all, 1, &Opts::default());
        assert_eq!(rect_ids(&l).0, vec![2, 3]);
        let l = compute(r(160, 40), 1, &all, 8, &Opts::default());
        assert_eq!(rect_ids(&l).0, vec![2, 8], "a card worker takes the last slot, nothing else moves");
        assert_eq!(rect_ids(&l).1, vec![3, 4, 5, 6, 7, 9]);
        let l = compute(r(160, 40), 1, &all, 3, &Opts::default());
        assert_eq!(rect_ids(&l).0, vec![2, 3]);
        // the master has the focus: the last focused worker stays a pane
        let l = compute(r(160, 40), 1, &all, 1, &Opts { rail: 8, ..Opts::default() });
        assert_eq!(rect_ids(&l).0, vec![2, 8]);
        // a stale remembered worker is ignored
        let l = compute(r(160, 40), 1, &all, 1, &Opts { rail: 99, ..Opts::default() });
        assert_eq!(rect_ids(&l).0, vec![2, 3]);
    }

    #[test]
    fn last_row_stretches() {
        let l = compute(r(200, 50), 1, &ws(3), 1, &Opts::default());
        assert_eq!(l.grid, (2, 2));
        let col = Rect { x: 111, y: 0, width: 89, height: 49 };
        let (a, b, c) = (&l.panes[1], &l.panes[2], &l.panes[3]);
        assert_eq!((a.header.y, b.header.y), (0, 0));
        assert_eq!((c.header.x, c.header.width), (col.x, col.width), "the single pane of the last row has the full width");
        assert_eq!(a.header.width + 1 + b.header.width, col.width);
        assert_eq!(l.rules, vec![Rect { x: a.header.x + a.header.width, y: 0, width: 1, height: a.header.height + a.content.height }]);
        let area: u32 = l.panes[1..].iter().map(|p| (p.header.height + p.content.height) as u32 * p.header.width as u32).sum::<u32>() + l.rules.iter().map(|x| x.height as u32).sum::<u32>() + l.hrules.iter().map(|x| x.width as u32).sum::<u32>();
        assert_eq!(area, col.width as u32 * col.height as u32, "no uncovered cell");
    }

    fn glyphs(l: &Layout) -> std::collections::HashMap<(u16, u16), char> {
        rule_glyphs(l).into_iter().map(|(x, y, c)| ((x, y), c)).collect()
    }

    #[test]
    fn stacked_rows_are_separated_by_a_horizontal_rule() {
        // 3 workers at 160x40: 1 column x 3 rows (col x 89..160 -> x 89, width 71): two rules, each between two panes
        let l = compute(r(160, 40), 1, &ws(3), 1, &Opts::default());
        assert_eq!(l.grid, (1, 3));
        assert_eq!(l.hrules.len(), 2);
        for (i, h) in l.hrules.iter().enumerate() {
            let (above, below) = (&l.panes[1 + i], &l.panes[2 + i]);
            assert_eq!((h.x, h.width, h.height), (above.header.x, above.header.width, 1));
            assert_eq!(h.y, above.content.y + above.content.height, "the rule starts right under the pane above");
            assert_eq!(below.header.y, h.y + 1, "and the pane below starts right under the rule");
        }
        // pane heights + rules = the body height; widths are untouched
        let heights: u16 = l.panes[1..].iter().map(|p| p.header.height + p.content.height).sum::<u16>() + l.hrules.len() as u16;
        assert_eq!(heights, 39);
        assert!(l.panes[1..].iter().all(|p| p.header.width == 71));
        // every cell of a rule gets a glyph: the junction with the master's divider is a ├
        let g = glyphs(&l);
        let d = l.divider.unwrap();
        for h in &l.hrules {
            assert_eq!(g.get(&(d.x, h.y)), Some(&'├'), "junction with the master divider");
            assert!((h.x..h.x + h.width).all(|x| g.get(&(x, h.y)) == Some(&'─')));
        }
        assert_eq!(g.get(&(d.x, 0)), Some(&'│'));
    }

    #[test]
    fn rules_cross_with_junctions_and_the_last_row_stretch_makes_tees() {
        // 3 workers at 200x50: 2 x 2, the last row is one wide pane: ┬ where the column rule meets the rule from above, ┴ for none
        let l = compute(r(200, 50), 1, &ws(3), 1, &Opts::default());
        assert_eq!((l.grid, l.rules.len(), l.hrules.len()), ((2, 2), 1, 1));
        let (v, h) = (l.rules[0], l.hrules[0]);
        let g = glyphs(&l);
        assert_eq!(g.get(&(v.x, h.y)), Some(&'┴'), "the column rule above ends on the horizontal rule");
        // 4 workers: both rows have 2 panes: the rules cross
        let l = compute(r(200, 50), 1, &ws(4), 1, &Opts::default());
        assert_eq!((l.rules.len(), l.hrules.len()), (2, 1));
        let g = glyphs(&l);
        assert_eq!(g.get(&(l.rules[0].x, l.hrules[0].y)), Some(&'┼'));
        // 5 workers: rows of 2, 2, 1: the second horizontal rule is a ┴ under the pair above and the first a ┼
        let l = compute(r(200, 50), 1, &ws(5), 1, &Opts::default());
        assert_eq!((l.grid, l.hrules.len()), ((2, 3), 2));
        let g = glyphs(&l);
        let x = l.rules[0].x;
        assert_eq!((g.get(&(x, l.hrules[0].y)), g.get(&(x, l.hrules[1].y))), (Some(&'┼'), Some(&'┴')));
        // a rule that starts under a horizontal one and has none above is a ┬ (a 1-wide row above is not produced by the grid, so build it)
        let mut m = Layout::default();
        m.hrules.push(Rect { x: 10, y: 5, width: 11, height: 1 });
        m.rules.push(Rect { x: 15, y: 6, width: 1, height: 4 });
        assert_eq!(glyphs(&m).get(&(15, 5)), Some(&'┬'));
    }

    #[test]
    fn one_pane_has_no_divider_and_no_rule() {
        for n in [1] {
            let l = compute(r(200, 50), 1, &ws(n), 1, &Opts::default());
            assert!(l.rules.is_empty() && l.hrules.is_empty());
            assert_eq!(rule_glyphs(&l).len(), 49, "the master divider, one glyph per row");
            assert!(rule_glyphs(&l).iter().all(|(x, _, c)| *c == '│' && Some(*x) == l.divider.map(|d| d.x)), "only the master divider");
        }
        // master alone, zoom, tabs: no rule at all
        for (w, ws_, o) in [(200, ws(0), Opts::default()), (200, ws(3), Opts { zoom: true, ..Opts::default() }), (90, ws(3), Opts::default())] {
            let l = compute(r(w, 50), 1, &ws_, 1, &o);
            assert!(l.rules.is_empty() && l.hrules.is_empty() && rule_glyphs(&l).is_empty());
        }
        // rail: one large pane, nothing to separate
        let l = compute(r(200, 50), 1, &ws(5), 1, &with(Arrange::Rail));
        assert!(l.rules.is_empty() && l.hrules.is_empty());
    }

    #[test]
    fn rows_with_rules_keep_every_pane_at_min_rows() {
        for (w, h) in [(100u16, 24u16), (120, 30), (160, 40), (200, 50), (240, 60), (300, 80)] {
            for n in 1..=40 {
                let l = compute(r(w, h), 1, &ws(n), 1, &Opts::default());
                for p in &l.panes[1..] {
                    assert!(p.header.height + p.content.height >= MIN_ROWS, "{n} workers at {w}x{h}: {p:?}");
                }
                assert_eq!(l.hrules.len(), (l.grid.1 as usize).saturating_sub(1), "{n} workers at {w}x{h}");
            }
        }
    }

    #[test]
    fn rail_one_large_pane_rest_cards() {
        let col = Rect { x: 111, y: 0, width: 89, height: 49 };
        let l = compute(r(200, 50), 1, &ws(5), 3, &with(Arrange::Rail));
        assert_eq!((l.panes.len(), l.panes[1].id), (2, 3));
        assert_eq!(rect_ids(&l).1, vec![2, 3, 4, 5, 6], "every worker keeps its card, the large one (3) too");
        assert!(l.cards.iter().all(|c| c.rect.height == 2 && c.rect.width == col.width));
        let large = l.panes[1].header.height + l.panes[1].content.height;
        assert_eq!((large, l.cards[0].rect.y), (49 - 10, 39), "cards sit under the large pane");
        // the master has the focus: the last focused worker stays large; none yet = the first
        let l = compute(r(200, 50), 1, &ws(5), 1, &Opts { rail: 5, ..with(Arrange::Rail) });
        assert_eq!(l.panes[1].id, 5);
        let l = compute(r(200, 50), 1, &ws(5), 1, &with(Arrange::Rail));
        assert_eq!(l.panes[1].id, 2);
        // one worker: no cards, same as the grid
        let l = compute(r(200, 50), 1, &ws(1), 2, &with(Arrange::Rail));
        assert_eq!((l.panes.len(), l.cards.len(), l.panes[1].content.height), (2, 0, 48));
        // 12 workers at 160x40: 2-row cards would take more than half: 1 row each
        let l = compute(r(160, 40), 1, &ws(12), 2, &with(Arrange::Rail));
        assert!(l.cards.len() == 12 && l.cards.iter().all(|c| c.rect.height == 1 && c.rect.width == 71), "{:?}", l.cards);
        // 30 workers: 1-row cards in 2 columns
        let l = compute(r(160, 40), 1, &ws(30), 2, &with(Arrange::Rail));
        assert!(l.cards.len() == 30 && l.cards[0].rect.width < 71 && l.cards[1].rect.x > l.cards[0].rect.x, "{:?}", &l.cards[..2]);
        // never a large pane below MIN_ROWS, however many workers
        for n in 1..=60 {
            let l = compute(r(160, 40), 1, &ws(n), 2, &with(Arrange::Rail));
            assert!(l.panes[1].header.height + l.panes[1].content.height >= MIN_ROWS, "{n} workers");
        }
    }

    #[test]
    fn rail_list_is_stable_whatever_is_selected() {
        for (w, h, n) in [(200u16, 50u16, 2usize), (200, 50, 5), (200, 50, 8), (160, 40, 12), (160, 40, 30), (240, 60, 12)] {
            let base = compute(r(w, h), 1, &ws(n), 2, &with(Arrange::Rail));
            assert_eq!(base.more, 0, "{n} workers at {w}x{h}");
            for sel in ws(n) {
                let l = compute(r(w, h), 1, &ws(n), sel, &with(Arrange::Rail));
                assert_eq!(l.panes[1].id, sel);
                let ids: Vec<u32> = l.cards.iter().map(|c| c.id).collect();
                assert_eq!(ids, ws(n), "{n} workers at {w}x{h}, {sel} selected: one card per worker, in worker order");
                let flagged: Vec<u32> = l.cards.iter().filter(|c| c.selected).map(|c| c.id).collect();
                assert_eq!(flagged, vec![sel], "{n} workers at {w}x{h}: only the card of the large pane is highlighted");
                // nothing moves: the same rects and the same large pane for every selection
                assert_eq!(l.cards.iter().map(|c| c.rect).collect::<Vec<_>>(), base.cards.iter().map(|c| c.rect).collect::<Vec<_>>());
                assert_eq!(l.panes[1].header, base.panes[1].header);
            }
        }
    }

    #[test]
    fn rail_overflow_scrolls_the_list_to_keep_the_selected_card_on_screen() {
        // 60 workers at 160x40: the strip is capped, "+N more" stays, the selected card is always among the shown ones
        for sel in ws(60) {
            let l = compute(r(160, 40), 1, &ws(60), sel, &with(Arrange::Rail));
            assert!(l.more > 0 && l.cards.len() + l.more == 60, "sel {sel}: {} shown, {} more", l.cards.len(), l.more);
            let flagged: Vec<u32> = l.cards.iter().filter(|c| c.selected).map(|c| c.id).collect();
            assert_eq!(flagged, vec![sel], "the selected card is on screen and highlighted");
            let ids: Vec<u32> = l.cards.iter().map(|c| c.id).collect();
            assert!(ids.windows(2).all(|p| p[0] + 1 == p[1]), "the shown cards keep the worker order: {ids:?}");
        }
    }

    #[test]
    fn grid_cards_are_never_highlighted() {
        let l = compute(r(160, 40), 1, &ws(12), 5, &Opts::default());
        assert!(!l.cards.is_empty() && l.cards.iter().all(|c| !c.selected));
    }

    #[test]
    fn narrow_window_shows_one_pane_with_tabs() {
        let l = compute(r(80, 24), 1, &[2, 3], 3, &Opts::default());
        assert_eq!(l.panes.len(), 1);
        assert_eq!(l.panes[0].id, 3);
        assert!(l.tabbed);
        assert_eq!(l.panes[0].content.width, 80);
    }

    #[test]
    fn narrow_is_tabbed_in_both_modes() {
        for a in [Arrange::Grid, Arrange::Rail] {
            let l = compute(r(90, 30), 1, &ws(12), 5, &with(a));
            assert!(l.tabbed && l.panes.len() == 1 && l.panes[0].id == 5 && l.cards.is_empty() && l.rules.is_empty(), "{a:?}");
        }
    }

    #[test]
    fn zoom_wins_in_both_modes() {
        for a in [Arrange::Grid, Arrange::Rail] {
            let z = compute(r(160, 50), 1, &ws(5), 4, &Opts { zoom: true, ..with(a) });
            assert_eq!((z.panes.len(), z.panes[0].id, z.panes[0].content.width, z.cards.len()), (1, 4, 160, 0), "{a:?}");
            assert!(!z.tabbed && z.divider.is_none());
        }
    }

    #[test]
    fn zoom_and_hidden_column() {
        let z = compute(r(160, 50), 1, &[2], 2, &Opts { zoom: true, ..Opts::default() });
        assert_eq!((z.panes.len(), z.panes[0].id, z.panes[0].content.width), (1, 2, 160));
        assert!(!z.tabbed);
        let h = compute(r(160, 50), 1, &[2], 2, &Opts { column: false, ..Opts::default() });
        assert_eq!((h.panes.len(), h.panes[0].id, h.panes[0].content.width), (1, 1, 160));
        let alone = compute(r(160, 50), 1, &[], 1, &Opts::default());
        assert_eq!(alone.panes[0].content.width, 160);
    }

    #[test]
    fn every_cell_belongs_to_one_pane() {
        for a in [Arrange::Grid, Arrange::Rail] {
            for (w, h) in [(100u16, 24u16), (120, 40), (161, 40), (200, 50)] {
                for n in (1..=12).chain([40]) {
                    for focus in [1, 2 + n as u32 / 2] {
                        let l = compute(r(w, h), 1, &ws(n), focus, &with(a));
                        let mut seen = HashSet::new();
                        let mut rects: Vec<Rect> = l.panes.iter().flat_map(|p| [p.header, p.content]).collect();
                        rects.extend(l.rules.iter().copied());
                        rects.extend(l.hrules.iter().copied());
                        rects.extend(l.cards.iter().map(|c| c.rect));
                        rects.extend(l.divider);
                        rects.push(l.status);
                        if l.more > 0 {
                            rects.push(l.more_row);
                        }
                        for rect in rects {
                            for y in rect.y..rect.y + rect.height {
                                for x in rect.x..rect.x + rect.width {
                                    assert!(x < w && y < h, "outside at {x},{y} {a:?} w={w}x{h} n={n}");
                                    assert!(seen.insert((x, y)), "overlap at {x},{y} {a:?} w={w}x{h} n={n} focus={focus}");
                                }
                            }
                        }
                    }
                }
            }
        }
    }
}
