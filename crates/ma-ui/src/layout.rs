//! Where each pane goes. Pure rectangle math: master left; the worker side is a grid of live panes, or the dashboard board
//! (a column per state, drawn by dashboard.rs, no live worker pane); in the grid a worker that does not fit is a card, so every
//! worker is on screen (no paging, nothing scrolls); narrow windows show one pane at a time (the dashboard: the master or the
//! board; under [`MASTER_HIDDEN_BELOW`] columns the board is the view and the master is hidden), zoom shows the focused pane alone.
use crate::dashboard;
use ratatui::layout::Rect;
use std::collections::HashMap;

/// A worker pane shorter than this cuts claude's trust dialog off (measured: 10 pty rows show both options + footer, plus the header row).
pub const MIN_ROWS: u16 = 11;
/// claude's dialogs wrap legibly at 36 columns.
pub const MIN_COLS: u16 = 36;
pub const CARD_COLS: u16 = 24;
pub const NARROW: u16 = 100;
/// Dashboard: below this width the board has the whole body and the master pane is hidden (one key shows it full width, one key brings the board back);
/// from here up the master and the board split the window (from 120) or take turns behind a tab bar (100 to 119).
pub const MASTER_HIDDEN_BELOW: u16 = 100;
/// Top / bottom split: the dashboard's board below the master has at least this many rows (the grid below it, [`MIN_ROWS`]).
pub const STACK_BOARD_ROWS: u16 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Arrange {
    /// master | grid of live worker panes (+ cards for the ones that do not fit)
    #[default]
    Grid,
    /// master | board: a column per state (Open items, Working, Needs you, Idle, Done) of cards; a worker opens fullscreen
    Dashboard,
}

/// Where the master pane is: the worker side (grid or board) has the other side of the divider.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MasterAt {
    #[default]
    Left,
    Right,
    Top,
    Bottom,
}

impl MasterAt {
    /// The position after this one, as the key walks them.
    pub fn next(self) -> MasterAt {
        match self {
            MasterAt::Left => MasterAt::Right,
            MasterAt::Right => MasterAt::Top,
            MasterAt::Top => MasterAt::Bottom,
            MasterAt::Bottom => MasterAt::Left,
        }
    }

    /// The master is above or below the worker side.
    pub fn stacked(self) -> bool {
        matches!(self, MasterAt::Top | MasterAt::Bottom)
    }

    /// The word in ui.toml.
    pub fn name(self) -> &'static str {
        match self {
            MasterAt::Left => "left",
            MasterAt::Right => "right",
            MasterAt::Top => "top",
            MasterAt::Bottom => "bottom",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opts {
    pub zoom: bool,
    pub column: bool,
    pub master_pct: u16,
    pub master_at: MasterAt,
    /// the master's share of the rows when it is at the top or the bottom (`master_pct`: of the columns)
    pub rows_pct: u16,
    pub arrange: Arrange,
    /// the last focused worker (0 = none): the grid keeps it as a pane while the master has the focus
    pub last_worker: u32,
    /// dashboard: open items and ended workers there are (the board shows with or without them: it is always there)
    pub items: usize,
    /// dashboard, window too narrow to split: show the board (else the master pane); one of the two, behind a tab bar
    pub board_view: bool,
    /// the master pane is the home screen (no claude in it): the dashboard has no board then, the master pane has the window
    pub home: bool,
    /// rows of the status bar (its menu wraps when the window is narrow)
    pub bar_rows: u16,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { zoom: false, column: true, master_pct: 55, master_at: MasterAt::Left, rows_pct: 50, arrange: Arrange::Grid, last_worker: 0, items: 0, board_view: false, home: false, bar_rows: 1 }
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
    /// dashboard: the board's rectangle (None: grid, fullscreen, master alone, or the master tab of a narrow window)
    pub board: Option<Rect>,
    /// the dashboard is the arrangement of this window (a board to show): the chip is there even when the board fills the window
    pub dashboard: bool,
    /// `tabbed`: the tab bar row (the header row of the shown pane, or the row above the board)
    pub tabs_row: Option<Rect>,
    /// dashboard under [`MASTER_HIDDEN_BELOW`] columns with the board in front: the row above the board that says the master is hidden (no tab bar then)
    pub hint_row: Option<Rect>,
}

impl Layout {
    /// The dashboard's board has the whole window and the master pane is not drawn (a small window).
    pub fn master_hidden(&self) -> bool {
        self.hint_row.is_some()
    }
}

/// Every cell of a divider / rule with the box-drawing glyph that joins it to its neighbours (│ ─ ├ ┤ ┬ ┴ ┼).
pub fn rule_glyphs(l: &Layout) -> Vec<(u16, u16, char)> {
    // a vertical cell is joined up and down, a horizontal one left and right; a neighbouring rule cell adds its side
    let mut cells: HashMap<(u16, u16), bool> = HashMap::new(); // true = vertical
    // the master's divider is upright side by side, and lies flat when the window is split top / bottom
    for r in l.divider.iter().filter(|d| d.width == 1).chain(&l.rules) {
        cells.extend((r.y..r.y + r.height).flat_map(|y| (r.x..r.x + r.width).map(move |x| ((x, y), true))));
    }
    for r in l.divider.iter().filter(|d| d.width > 1).chain(&l.hrules) {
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

/// Place the cards of `ids` (in order) in the strip.
fn place_cards(l: &mut Layout, strip_rect: Rect, ids: &[u32], s: &Strip) {
    let (bw, ex) = (strip_rect.width / s.cols, strip_rect.width % s.cols);
    for (i, id) in ids.iter().enumerate().take(s.shown) {
        let (cx, cy) = (i as u16 % s.cols, i as u16 / s.cols);
        let w = bw + if cx < ex { 1 } else { 0 };
        l.cards.push(CardRect { id: *id, rect: Rect { x: strip_rect.x + cx * bw + cx.min(ex), y: strip_rect.y + cy * s.rowh, width: w, height: s.rowh } });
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
    place_cards(l, Rect { y: area.y + area.height, height: s.h, ..col }, &rest, &s);
}

/// The rows a body needs to be split top / bottom: the master, the rule, the worker side.
pub fn stack_rows(arrange: Arrange) -> u16 {
    MIN_ROWS + 1 + if arrange == Arrange::Dashboard { STACK_BOARD_ROWS } else { MIN_ROWS }
}

/// The window is split top / bottom: the user asked for it and the body (the window above the status bar) is tall and wide
/// enough. Else the window is what it is with the master at the left.
pub fn stacks(o: &Opts, width: u16, body_rows: u16) -> bool {
    o.master_at.stacked() && width >= MIN_COLS && body_rows >= stack_rows(o.arrange)
}

/// The master's rectangle, the divider and the worker side of a body split with `master` cells for the master.
fn split_body(body: Rect, at: MasterAt, master: u16) -> (Rect, Rect, Rect) {
    let total = if at.stacked() { body.height } else { body.width };
    let rest = total - master - 1;
    let piece = |from: u16, len: u16| match at.stacked() {
        true => Rect { y: body.y + from, height: len, ..body },
        false => Rect { x: body.x + from, width: len, ..body },
    };
    match at {
        MasterAt::Left | MasterAt::Top => (piece(0, master), piece(master, 1), piece(master + 1, rest)),
        MasterAt::Right | MasterAt::Bottom => (piece(rest + 1, master), piece(rest, 1), piece(0, rest)),
    }
}

pub fn compute(area: Rect, master: u32, workers: &[u32], focus: u32, o: &Opts) -> Layout {
    if area.height < 2 || area.width < 4 {
        return Layout { status: area, ..Layout::default() };
    }
    let bar = o.bar_rows.clamp(1, area.height - 1);
    let status = Rect { y: area.y + area.height - bar, height: bar, ..area };
    let body = Rect { height: area.height - bar, ..area };
    let mut l = Layout { status, grid: (1, 1), ..Layout::default() };
    let known = focus == master || workers.contains(&focus);
    let focus = if known { focus } else { master };
    let dash = o.arrange == Arrange::Dashboard;
    // nothing to put beside the master: no workers in the grid. The dashboard's board is always there (empty lanes too), so it can be used at once
    let empty = workers.is_empty() && !dash;
    // ... except at the home screen: no claude yet (or any more), so nothing to put beside it
    let home = o.home && dash && !o.zoom;
    if o.zoom || empty || !o.column || home {
        let id = if workers.is_empty() || home || (!o.zoom && !o.column) { master } else { focus };
        l.panes.push(pane(id, body));
        return l;
    }
    // the worker that stays a pane in the grid: the focused one, or the last focused while the master has the focus
    let eff = [focus, o.last_worker].into_iter().find(|id| workers.contains(id));
    if stacks(o, body.width, body.height) {
        let below = stack_rows(o.arrange) - MIN_ROWS - 1;
        let rows = (body.height as u32 * o.rows_pct as u32 / 100) as u16;
        let (m, d, rest) = split_body(body, o.master_at, rows.clamp(MIN_ROWS, body.height - 1 - below));
        l.panes.push(pane(master, m));
        l.divider = Some(d);
        if dash {
            l.dashboard = true;
            l.board = Some(rest);
        } else {
            grid(&mut l, rest, workers, eff);
        }
        return l;
    }
    let beside = if o.master_at == MasterAt::Right { MasterAt::Right } else { MasterAt::Left };
    if dash {
        // the dashboard never shows a live worker pane (zoom, above, is the one way to see one): a card is not a pane
        l.dashboard = true;
        match dashboard::split(area.width, o.master_pct) {
            Some(s) => {
                let (m, d, rest) = split_body(body, beside, s.master);
                l.panes.push(pane(master, m));
                l.divider = Some(d);
                l.board = Some(rest);
            }
            // a small window: the board has it (a hint row on top says where the master is); the master's one key away, full width behind a tab bar
            None if o.board_view && area.width < MASTER_HIDDEN_BELOW => {
                l.hint_row = Some(Rect { height: 1, ..body });
                l.board = Some(Rect { y: body.y + 1, height: body.height - 1, ..body });
            }
            None => {
                l.tabbed = true;
                l.tabs_row = Some(Rect { height: 1, ..body });
                if o.board_view {
                    l.board = Some(Rect { y: body.y + 1, height: body.height - 1, ..body });
                } else {
                    l.panes.push(pane(master, body));
                }
            }
        }
        return l;
    }
    if area.width < NARROW {
        l.tabbed = true;
        l.panes.push(pane(focus, body));
        l.tabs_row = l.panes.last().map(|p| p.header);
        return l;
    }
    let lw = (area.width as u32 * o.master_pct as u32 / 100) as u16;
    let lw = lw.clamp(40.min(area.width - 2), area.width.saturating_sub(30).max(1));
    let (m, d, col) = split_body(body, beside, lw);
    l.panes.push(pane(master, m));
    l.divider = Some(d);
    grid(&mut l, col, workers, eff);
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
    fn the_master_sits_on_any_of_the_four_sides() {
        let ws = [2, 3, 4];
        let at = |w: u16, h: u16, arrange, master_at, rows_pct| compute(Rect::new(0, 0, w, h), 1, &ws, 1, &Opts { master_at, rows_pct, arrange, ..Opts::default() });
        use MasterAt::*;
        // the dashboard: right mirrors left
        let (l, r) = (at(200, 40, Arrange::Dashboard, Left, 50), at(200, 40, Arrange::Dashboard, Right, 50));
        assert_eq!((r.panes[0].header.width, r.board.unwrap().width), (l.panes[0].header.width, l.board.unwrap().width));
        assert_eq!((r.board.unwrap().x, r.divider.unwrap().x + 1, r.panes[0].header.right()), (0, r.panes[0].header.x, 200));
        // top and bottom: the whole width each, at widths that could not be split side by side too
        for width in [80, 200] {
            let l = at(width, 40, Arrange::Dashboard, Top, 50);
            assert_eq!((l.panes[0].header, l.panes[0].content.height, l.divider.unwrap()), (Rect::new(0, 0, width, 1), 18, Rect::new(0, 19, width, 1)));
            assert_eq!((l.board.unwrap(), l.tabbed, l.master_hidden()), (Rect::new(0, 20, width, 19), false, false));
            let b = at(width, 40, Arrange::Dashboard, Bottom, 50);
            assert_eq!((b.board.unwrap(), b.divider.unwrap(), b.panes[0].header), (Rect::new(0, 0, width, 19), Rect::new(0, 19, width, 1), Rect::new(0, 20, width, 1)));
            for l in [&l, &b] {
                assert!(rule_glyphs(l).iter().all(|g| g.2 == '─' && g.1 == 19));
            }
        }
        // the grid: workers side by side under or over the master, their rules joined to the flat divider
        for (side, joint, first_row) in [(Top, '┬', 20), (Bottom, '┴', 0)] {
            let l = at(200, 40, Arrange::Grid, side, 50);
            assert_eq!((l.panes.len(), l.grid, l.divider.unwrap().y), (4, (3, 1), 19), "{side:?}");
            assert!(l.panes[1..].iter().all(|p| p.header.y == first_row && p.header.height + p.content.height == 19), "{side:?}");
            assert_eq!(rule_glyphs(&l).iter().filter(|g| g.2 == joint).count(), 2, "{side:?}");
        }
        let l = at(200, 40, Arrange::Grid, Right, 50);
        assert!(l.panes[1..].iter().all(|p| p.header.right() <= l.divider.unwrap().x) && l.panes[0].header.right() == 200);
        // the share is kept inside what both sides need
        for pct in [0, 20, 80, 100] {
            let l = at(120, 30, Arrange::Dashboard, Top, pct);
            assert!(l.panes[0].content.height + 1 >= MIN_ROWS && l.board.unwrap().height >= STACK_BOARD_ROWS, "{pct}");
        }
        // too low for top / bottom: what the window is with the master at the left
        for arrange in [Arrange::Grid, Arrange::Dashboard] {
            for side in [Top, Bottom] {
                let l = at(200, stack_rows(arrange), arrange, side, 50);
                let left = at(200, stack_rows(arrange), arrange, Left, 50);
                assert_eq!((l.panes, l.divider), (left.panes, left.divider));
            }
        }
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
        for a in [Arrange::Grid] {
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
        let l = compute(r(160, 40), 1, &all, 1, &Opts { last_worker: 8, ..Opts::default() });
        assert_eq!(rect_ids(&l).0, vec![2, 8]);
        // a stale remembered worker is ignored
        let l = compute(r(160, 40), 1, &all, 1, &Opts { last_worker: 99, ..Opts::default() });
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
        // dashboard: a board, nothing to separate but the master divider
        let l = compute(r(200, 50), 1, &ws(5), 1, &with(Arrange::Dashboard));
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
    fn narrow_window_shows_one_pane_with_tabs() {
        let l = compute(r(80, 24), 1, &[2, 3], 3, &Opts::default());
        assert_eq!(l.panes.len(), 1);
        assert_eq!(l.panes[0].id, 3);
        assert!(l.tabbed);
        assert_eq!(l.panes[0].content.width, 80);
    }

    #[test]
    fn narrow_grid_is_tabbed_on_the_focused_pane() {
        let l = compute(r(90, 30), 1, &ws(12), 5, &with(Arrange::Grid));
        assert!(l.tabbed && l.panes.len() == 1 && l.panes[0].id == 5 && l.cards.is_empty() && l.rules.is_empty());
        assert_eq!(l.tabs_row, Some(l.panes[0].header));
    }

    fn dash(items: usize) -> Opts {
        Opts { items, ..with(Arrange::Dashboard) }
    }

    #[test]
    fn dashboard_split_rule_master_40_board_79() {
        // the table of the board: master = clamp(55%, 40, width - 80), board = the rest after the 1-cell divider, never under 79
        for w in 120..=300u16 {
            let l = compute(r(w, 40), 1, &ws(3), 1, &dash(0));
            let (m, b) = (l.panes[0].header.width, l.board.unwrap().width);
            assert!(m >= 40 && b >= 79 && m + 1 + b == w, "{w}: master {m} board {b}");
            assert_eq!(l.divider.map(|d| d.x), Some(m));
            assert_eq!((l.panes.len(), l.cards.len(), l.tabbed, l.dashboard), (1, 0, false, true), "no live worker pane, no card strip");
        }
        // 120 wide: the master sits at its minimum
        let l = compute(r(120, 40), 1, &ws(3), 1, &dash(0));
        assert_eq!((l.panes[0].header.width, l.board.unwrap().width), (40, 79));
        let b = l.board.unwrap();
        assert_eq!((b.x, b.y, b.height), (41, 0, 39), "the board is the window less the status bar");
    }

    #[test]
    fn dashboard_below_120_is_one_view_behind_a_tab_bar() {
        // (the master is hidden behind the board's own hint row below MASTER_HIDDEN_BELOW: see dashboard_hides_the_master_below_100_columns)
        for w in [60u16, 79, 90, 100, 119] {
            let master = compute(r(w, 30), 1, &ws(3), 3, &dash(0));
            assert!(master.tabbed && master.board.is_none() && master.dashboard, "{w}");
            assert_eq!((master.panes.len(), master.panes[0].id, master.panes[0].content.width), (1, 1, w), "the master pane, never the focused worker");
            assert_eq!(master.tabs_row, Some(master.panes[0].header));
            if w < MASTER_HIDDEN_BELOW {
                continue;
            }
            let board = compute(r(w, 30), 1, &ws(3), 3, &Opts { board_view: true, ..dash(0) });
            assert!(board.tabbed && board.panes.is_empty() && board.dashboard, "{w}");
            assert_eq!(board.tabs_row, Some(Rect { x: 0, y: 0, width: w, height: 1 }));
            assert_eq!(board.board, Some(Rect { x: 0, y: 1, width: w, height: 28 }), "the board is under the tab bar");
        }
    }

    #[test]
    fn dashboard_hides_the_master_below_100_columns() {
        // the threshold is one named constant, 100: the board has the whole body and the master pane is not in the layout at 99, the tabs are back at 100
        assert_eq!(MASTER_HIDDEN_BELOW, 100);
        let at = |w: u16, n: usize| compute(r(w, 30), 1, &ws(n), 1 + n as u32, &Opts { board_view: true, ..dash(0) });
        for n in [0, 3] {
            let l = at(99, n);
            assert!(l.master_hidden() && l.dashboard && !l.tabbed && l.panes.is_empty() && l.divider.is_none(), "{n}: {l:?}");
            assert_eq!(l.tabs_row, None);
            assert_eq!(l.hint_row, Some(Rect { x: 0, y: 0, width: 99, height: 1 }), "one row on top says the master is hidden");
            assert_eq!(l.board, Some(Rect { x: 0, y: 1, width: 99, height: 28 }), "the board takes the whole body width, under the hint");
            let l = at(100, n);
            assert!(!l.master_hidden() && l.tabbed && l.hint_row.is_none() && l.tabs_row.is_some() && l.board.is_some(), "{n}: {l:?}");
        }
        // the narrowest window the board still draws in, and a tiny one
        for w in [60u16, 79, 90, 98] {
            assert!(at(w, 3).master_hidden(), "{w}");
        }
        // the master view is one key away at 99: the master pane alone, full width, behind the tab bar (as at 100)
        let m = compute(r(99, 30), 1, &ws(3), 3, &dash(0));
        assert!(!m.master_hidden() && m.tabbed && m.board.is_none() && m.hint_row.is_none());
        assert_eq!((m.panes.len(), m.panes[0].id, m.panes[0].content.width), (1, 1, 99));
        // 120 and wider: the split, whatever the view says
        for w in [120u16, 160] {
            let l = compute(r(w, 30), 1, &ws(3), 3, &Opts { board_view: true, ..dash(0) });
            assert!(!l.master_hidden() && l.divider.is_some() && l.panes.len() == 1 && l.hint_row.is_none(), "{w}");
        }
        // unchanged: the home screen, zoom, the hidden column and the grid at 90 columns
        let home = compute(r(90, 30), 1, &ws(3), 1, &Opts { home: true, board_view: true, ..dash(0) });
        assert!(!home.master_hidden() && home.board.is_none() && home.panes.len() == 1 && !home.tabbed);
        let zoom = compute(r(90, 30), 1, &ws(3), 3, &Opts { zoom: true, board_view: true, ..dash(0) });
        assert!(!zoom.master_hidden() && zoom.board.is_none() && zoom.panes[0].id == 3);
        let col = compute(r(90, 30), 1, &ws(3), 1, &Opts { column: false, board_view: true, ..dash(0) });
        assert!(!col.master_hidden() && col.board.is_none() && col.panes[0].id == 1);
        let grid = compute(r(90, 30), 1, &ws(3), 3, &Opts { board_view: true, ..with(Arrange::Grid) });
        assert!(!grid.master_hidden() && grid.tabbed && grid.board.is_none() && grid.panes[0].id == 3);
    }

    #[test]
    fn the_dashboard_board_is_always_there_the_grid_has_none_without_workers() {
        let alone = compute(r(160, 40), 1, &[], 1, &dash(0));
        assert!(alone.board.is_some() && alone.dashboard && alone.panes.len() == 1 && alone.divider.is_some(), "no worker, no item: the board is still there");
        let grid_alone = compute(r(160, 40), 1, &[], 1, &with(Arrange::Grid));
        assert!(grid_alone.board.is_none() && !grid_alone.dashboard && grid_alone.panes[0].content.width == 160 && grid_alone.divider.is_none());
        let narrow = compute(r(100, 30), 1, &[], 1, &Opts { board_view: true, ..dash(0) });
        assert!(narrow.board.is_some() && narrow.tabbed, "narrow: the board view is there too");
        let items_only = compute(r(160, 40), 1, &[], 1, &dash(2));
        assert!(items_only.board.is_some() && items_only.dashboard && items_only.panes.len() == 1);
        let grid_items = compute(r(160, 40), 1, &[], 1, &Opts { items: 2, ..Opts::default() });
        assert!(grid_items.board.is_none() && !grid_items.dashboard, "the grid has no board");
    }

    #[test]
    fn dashboard_has_no_board_at_the_home_screen() {
        // the master pane is the home screen: it has the whole window, at every size, whatever else there is (no tabs, no divider, no board)
        for (w, h) in [(80, 24), (120, 40), (200, 50)] {
            for n in [0, 3] {
                let l = compute(r(w, h), 1, &ws(n), 1, &Opts { home: true, ..dash(0) });
                assert_eq!((l.panes.len(), l.board, l.divider, l.tabbed, l.dashboard), (1, None, None, false, false), "{n} workers at {w}x{h}");
                assert_eq!((l.panes[0].id, l.panes[0].header.width, l.panes[0].content.height), (1, w, h - 2));
                // a worker the focus is on (kept by a window that had them) does not take the window from the home screen
                let l = compute(r(w, h), 1, &ws(n), 1 + n as u32, &Opts { home: true, ..dash(0) });
                assert_eq!(l.panes.iter().map(|p| p.id).collect::<Vec<_>>(), [1], "{n} workers at {w}x{h}");
            }
        }
        // the board is there the moment it is not the home screen, as before (with or without a worker)
        for n in [0, 3] {
            assert!(compute(r(120, 40), 1, &ws(n), 1, &Opts { home: false, ..dash(0) }).board.is_some());
        }
        // zoom still shows the focused worker, and the grid is not the dashboard: both as before
        let z = compute(r(160, 40), 1, &ws(3), 3, &Opts { home: true, zoom: true, ..dash(0) });
        assert_eq!(z.panes.iter().map(|p| p.id).collect::<Vec<_>>(), [3]);
        let g = compute(r(160, 40), 1, &ws(3), 1, &Opts { home: true, ..Opts::default() });
        assert_eq!(g.panes.len(), 4);
    }

    #[test]
    fn dashboard_column_hidden_and_zoom() {
        let hidden = compute(r(160, 40), 1, &ws(3), 3, &Opts { column: false, ..dash(0) });
        assert!(hidden.board.is_none() && hidden.panes[0].id == 1 && !hidden.dashboard);
        let z = compute(r(160, 40), 1, &ws(3), 3, &Opts { zoom: true, ..dash(0) });
        assert_eq!((z.panes.len(), z.panes[0].id, z.panes[0].content.width), (1, 3, 160));
        assert!(z.board.is_none() && !z.tabbed && z.divider.is_none() && !z.dashboard, "zoom wins over the board, at any width");
        let zn = compute(r(90, 30), 1, &ws(3), 3, &Opts { zoom: true, board_view: true, ..dash(0) });
        assert_eq!((zn.panes.len(), zn.panes[0].id, zn.tabbed, zn.board), (1, 3, false, None));
    }

    #[test]
    fn zoom_wins_in_both_modes() {
        for a in [Arrange::Grid, Arrange::Dashboard] {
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
        for a in [Arrange::Grid, Arrange::Dashboard] {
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
                        rects.extend(l.board);
                        rects.extend(l.tabs_row.filter(|_| l.panes.is_empty()));
                        rects.extend(l.hint_row);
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
