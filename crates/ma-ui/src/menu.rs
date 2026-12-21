//! Where the status bar's menu entries go: rows of the window's width, two blank cells between entries, an entry never cut. The chips
//! (update, phone, grid / dash) sit at the right end of the last row, so that row has less room.

/// Blank cells between two entries.
pub const GAP: u16 = 2;

/// (x, row) of every entry (None: left out) and the number of rows. `reserve`: cells the chips take at the right of the last row. More than
/// `max_rows` rows are never taken: entries are then left out whole, the last ones first, and never `keep`.
pub fn flow(widths: &[u16], width: u16, reserve: u16, max_rows: u16, keep: &[usize]) -> (u16, Vec<Option<(u16, u16)>>) {
    let mut used: Vec<bool> = widths.iter().map(|w| *w <= width).collect();
    loop {
        for rows in 1..=max_rows.max(1) {
            if let Some(at) = place(widths, &used, width, reserve, rows) {
                return (rows, at);
            }
        }
        let Some(i) = (0..widths.len()).rev().find(|i| used[*i] && !keep.contains(i)).or_else(|| (0..widths.len()).rev().find(|i| used[*i])) else {
            return (1, vec![None; widths.len()]);
        };
        used[i] = false;
    }
}

/// The entries of `used` in exactly `rows` rows or fewer, the last row `reserve` cells short. None: they do not fit.
fn place(widths: &[u16], used: &[bool], width: u16, reserve: u16, rows: u16) -> Option<Vec<Option<(u16, u16)>>> {
    let (mut x, mut row) = (0u16, 0u16);
    let mut at = vec![None; widths.len()];
    for (i, w) in widths.iter().enumerate() {
        if !used[i] {
            continue;
        }
        loop {
            // the chips keep one blank cell before them
            let room = if row + 1 == rows && reserve > 0 { width.saturating_sub(reserve + 1) } else { width };
            if x.saturating_add(*w) <= room {
                break;
            }
            if row + 1 >= rows {
                return None;
            }
            (x, row) = (0, row + 1);
        }
        at[i] = Some((x, row));
        x = x.saturating_add(*w + GAP);
    }
    Some(at)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every entry whole, inside the window, off the chips, none over another: at every width that can hold the widest one.
    #[test]
    fn entries_wrap_and_are_never_cut_at_any_width() {
        let w = [14, 9, 8, 6, 8, 8, 6, 5, 7, 8, 8, 8, 7, 9, 6, 6];
        for width in 14..=220u16 {
            for reserve in [0, 8] {
                if reserve > 0 && width < 60 {
                    continue;
                }
                let (rows, at) = flow(&w, width, reserve, 40, &[0]);
                for (i, p) in at.iter().enumerate() {
                    let (x, y) = p.unwrap_or_else(|| panic!("{width}: entry {i} is missing"));
                    assert!(y < rows && x + w[i] <= width, "{width}: entry {i} is cut");
                    assert!(reserve == 0 || y + 1 < rows || x + w[i] < width - reserve, "{width}: entry {i} is under the chips");
                }
                for (i, a) in at.iter().enumerate() {
                    for (j, b) in at.iter().enumerate().skip(i + 1) {
                        let (a, b) = (a.unwrap(), b.unwrap());
                        assert!(a.1 != b.1 || a.0 + w[i] + GAP <= b.0, "{width}: {i} and {j} touch");
                    }
                }
            }
        }
    }

    #[test]
    fn a_wide_window_has_one_row() {
        assert_eq!(flow(&[10, 10], 22, 0, 8, &[]), (1, vec![Some((0, 0)), Some((12, 0))]));
        assert_eq!(flow(&[10, 10], 21, 0, 8, &[]), (2, vec![Some((0, 0)), Some((0, 1))]));
    }

    #[test]
    fn a_short_window_leaves_whole_entries_out_and_keeps_the_named_ones() {
        let (rows, at) = flow(&[10, 10, 10, 10], 22, 0, 1, &[3]);
        assert_eq!((rows, at), (1, vec![Some((0, 0)), None, None, Some((12, 0))]));
    }
}
