//! Where each pane goes. Pure rectangle math: master left, workers stacked right (max 4 visible, each >= 8 rows,
//! more = next page), narrow windows show one pane at a time, zoom shows the focused pane alone.
use ratatui::layout::Rect;

/// A worker pane shorter than this cuts claude's trust dialog off (worker_tmux MIN_PANE_ROWS).
pub const MIN_ROWS: u16 = 8;
pub const NARROW: u16 = 100;
pub const MAX_VISIBLE: usize = 4;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Opts {
    pub zoom: bool,
    pub column: bool,
    pub master_pct: u16,
    pub page: usize,
}

impl Default for Opts {
    fn default() -> Self {
        Opts { zoom: false, column: true, master_pct: 55, page: 0 }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PaneRect {
    pub id: u32,
    pub header: Rect,
    pub content: Rect,
}

#[derive(Clone, Debug, Default)]
pub struct Layout {
    pub panes: Vec<PaneRect>,
    pub divider: Option<Rect>,
    pub status: Rect,
    /// (current page, pages) of the worker column
    pub pages: (usize, usize),
    /// one pane at a time: the header row of the shown pane is a tab bar
    pub tabbed: bool,
}

pub fn per_page(body_h: u16, workers: usize) -> usize {
    MAX_VISIBLE.min(workers).min((body_h / MIN_ROWS).max(1) as usize).max(1)
}

pub fn page_of(workers: &[u32], id: u32, body_h: u16) -> Option<usize> {
    let n = per_page(body_h, workers.len());
    workers.iter().position(|w| *w == id).map(|i| i / n)
}

fn pane(id: u32, r: Rect) -> PaneRect {
    let header = Rect { height: r.height.min(1), ..r };
    let content = Rect { y: r.y + header.height, height: r.height - header.height, ..r };
    PaneRect { id, header, content }
}

pub fn compute(area: Rect, master: u32, workers: &[u32], focus: u32, o: &Opts) -> Layout {
    if area.height < 2 || area.width < 4 {
        return Layout { status: area, ..Layout::default() };
    }
    let status = Rect { y: area.y + area.height - 1, height: 1, ..area };
    let body = Rect { height: area.height - 1, ..area };
    let mut l = Layout { status, pages: (0, 1), ..Layout::default() };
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
    let n = per_page(body.height, workers.len());
    let pages = (workers.len() + n - 1) / n;
    let page = o.page.min(pages - 1);
    let shown = &workers[page * n..workers.len().min((page + 1) * n)];
    let (base, extra) = (col.height / shown.len() as u16, col.height % shown.len() as u16);
    let mut y = col.y;
    for (i, id) in shown.iter().enumerate() {
        let h = base + if (i as u16) < extra { 1 } else { 0 };
        l.panes.push(pane(*id, Rect { y, height: h, ..col }));
        y += h;
    }
    l.pages = (page, pages);
    l
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(w: u16, h: u16) -> Rect {
        Rect { x: 0, y: 0, width: w, height: h }
    }

    #[test]
    fn master_left_workers_stacked_right() {
        let l = compute(r(160, 50), 1, &[2, 3], 1, &Opts::default());
        assert_eq!(l.panes.len(), 3);
        assert_eq!(l.panes[0].header, Rect { x: 0, y: 0, width: 88, height: 1 });
        assert_eq!(l.panes[0].content.height, 48);
        assert_eq!(l.divider, Some(Rect { x: 88, y: 0, width: 1, height: 49 }));
        assert_eq!((l.panes[1].header.x, l.panes[1].header.y, l.panes[1].content.height), (89, 0, 24));
        assert_eq!((l.panes[2].header.y, l.panes[2].content.height), (25, 23));
        assert_eq!(l.status, Rect { x: 0, y: 49, width: 160, height: 1 });
    }

    #[test]
    fn at_most_four_visible_and_eight_rows_each_then_pages() {
        let ws: Vec<u32> = (2..12).collect();
        let l = compute(r(160, 50), 1, &ws, 1, &Opts::default());
        assert_eq!(l.panes.len(), 1 + 4);
        assert_eq!(l.pages, (0, 3));
        assert!(l.panes[1..].iter().all(|p| p.header.height + p.content.height >= MIN_ROWS));
        let l2 = compute(r(160, 50), 1, &ws, 1, &Opts { page: 2, ..Opts::default() });
        assert_eq!(l2.panes.iter().map(|p| p.id).collect::<Vec<_>>(), vec![1, 10, 11]);
        // a short window shows fewer panes, each still >= 8 rows
        let l3 = compute(r(160, 20), 1, &ws, 1, &Opts::default());
        assert_eq!(l3.panes.len(), 1 + 2);
        assert!(l3.panes[1..].iter().all(|p| p.header.height + p.content.height >= MIN_ROWS));
        assert_eq!(page_of(&ws, 10, 49), Some(2));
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
        for w in [100u16, 120, 161, 200] {
            for n in 1..7u32 {
                let ws: Vec<u32> = (2..2 + n).collect();
                let l = compute(r(w, 40), 1, &ws, 1, &Opts::default());
                let mut seen = std::collections::HashSet::new();
                for p in &l.panes {
                    for rect in [p.header, p.content] {
                        for y in rect.y..rect.y + rect.height {
                            for x in rect.x..rect.x + rect.width {
                                assert!(seen.insert((x, y)), "overlap at {x},{y} w={w} n={n}");
                            }
                        }
                    }
                }
                assert!(seen.len() as u32 + l.divider.map_or(0, |d| d.height as u32) <= w as u32 * 39);
            }
        }
    }
}
