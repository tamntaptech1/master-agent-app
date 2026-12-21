//! Markdown tables in the pop-ups' text (a worker's summary, an item, the transcript): found in the text and drawn as aligned columns that fit a
//! width, wrapped inside their cells, never cut. Everything that is not a table goes to the caller's own wrapping, unchanged. Pure.
use unicode_width::UnicodeWidthChar;

/// Cells a string takes on the screen, counted char by char as `render::put` draws it.
pub fn cols(s: &str) -> usize {
    s.chars().map(|c| c.width().unwrap_or(0)).sum()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Align {
    Left,
    Center,
    Right,
}

struct Table {
    aligns: Vec<Align>,
    /// the header first; cells without their markers
    rows: Vec<Vec<String>>,
}

/// The cells of a row: split at the pipes that are neither escaped nor inside a code span, the outer pipes dropped. None: no pipe at all.
fn cells(line: &str) -> Option<Vec<String>> {
    let c: Vec<char> = line.trim().chars().collect();
    let (mut out, mut cur, mut pipes, mut i, mut code) = (vec![], String::new(), 0, 0, 0);
    while i < c.len() {
        if c[i] == '\\' && c.get(i + 1) == Some(&'|') {
            cur.push('|');
            i += 2;
        } else if c[i] == '`' {
            let n = c[i..].iter().take_while(|x| **x == '`').count();
            // a run opens a span only when the same run closes it further on
            if code == n {
                code = 0;
            } else if code == 0 && has_run(&c[i + n..], n) {
                code = n;
            }
            cur.extend(std::iter::repeat('`').take(n));
            i += n;
        } else if c[i] == '|' && code == 0 {
            pipes += 1;
            if i > 0 {
                out.push(std::mem::take(&mut cur));
            }
            i += 1;
            if i == c.len() {
                return Some(out.iter().map(|s| s.trim().to_string()).collect());
            }
        } else {
            cur.push(c[i]);
            i += 1;
        }
    }
    out.push(cur);
    (pipes > 0).then(|| out.iter().map(|s| s.trim().to_string()).collect())
}

/// Where a run of exactly `n` backticks starts in `c`.
fn run_at(c: &[char], n: usize) -> Option<usize> {
    let mut i = 0;
    while i < c.len() {
        let run = c[i..].iter().take_while(|x| **x == '`').count();
        if run == n {
            return Some(i);
        }
        i += run.max(1);
    }
    None
}

fn has_run(c: &[char], n: usize) -> bool {
    run_at(c, n).is_some()
}

/// A cell without the markers of code spans and of bold. A marker with no partner is text and stays; so does `**` inside a code span.
fn plain(cell: &str) -> String {
    let c: Vec<char> = cell.chars().collect();
    let (mut out, mut bold, mut open, mut i) = (Vec::<char>::new(), Vec::<usize>::new(), None, 0);
    while i < c.len() {
        if c[i] == '`' {
            let n = c[i..].iter().take_while(|x| **x == '`').count();
            match run_at(&c[i + n..], n) {
                Some(len) => {
                    out.extend(&c[i + n..i + n + len]);
                    i += n + len + n;
                }
                None => {
                    out.extend(&c[i..i + n]);
                    i += n;
                }
            }
        } else if c[i] == '*' && c.get(i + 1) == Some(&'*') {
            // a marker touches the text it marks: it opens before a non-space and closes after one (`x ** 2` is text)
            let text_at = |at: Option<usize>| at.and_then(|at| c.get(at)).is_some_and(|x| !x.is_whitespace());
            if open.is_some() && text_at(i.checked_sub(1)) {
                bold.extend(open.take());
                bold.push(out.len());
            } else if text_at(Some(i + 2)) {
                open = Some(out.len());
            }
            out.extend(['*', '*']);
            i += 2;
        } else {
            out.push(c[i]);
            i += 1;
        }
    }
    for at in bold.into_iter().rev() {
        out.drain(at..at + 2);
    }
    out.into_iter().collect::<String>().trim().to_string()
}

fn align(cell: &str) -> Option<Align> {
    let dashes = cell.strip_prefix(':').unwrap_or(cell);
    let dashes = dashes.strip_suffix(':').unwrap_or(dashes);
    if dashes.is_empty() || !dashes.chars().all(|c| c == '-') {
        return None;
    }
    Some(match (cell.starts_with(':'), cell.ends_with(':')) {
        (true, true) => Align::Center,
        (false, true) => Align::Right,
        _ => Align::Left,
    })
}

/// The table that starts at `lines[0]` (a header row, the `---` row with as many cells, the rows that follow) and how many lines it takes.
fn table_at(lines: &[&str]) -> Option<(Table, usize)> {
    // (a bare "|" line, as in a drawn arrow, has no cells: that is no header)
    let head = cells(lines.first()?).filter(|h| !h.is_empty())?;
    let aligns: Vec<Align> = cells(lines.get(1)?)?.iter().map(|c| align(c)).collect::<Option<_>>()?;
    if aligns.len() != head.len() {
        return None;
    }
    let mut rows = vec![head];
    let mut n = 2;
    while let Some(row) = lines.get(n).and_then(|l| cells(l)) {
        rows.push(row);
        n += 1;
    }
    // a row with more cells than the header gets columns of its own: nothing of it is dropped
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut aligns = aligns;
    aligns.resize(width, Align::Left);
    for r in &mut rows {
        r.resize(width, String::new());
        for c in r.iter_mut() {
            *c = plain(c);
        }
    }
    Some((Table { aligns, rows }, n))
}

enum Block {
    Text(String),
    Table(Table),
}

/// A line that opens or closes a fence: three backticks with no other backtick after them (```ls``` is a code span on its own line).
fn is_fence(line: &str) -> bool {
    line.trim_start().strip_prefix("```").is_some_and(|rest| !rest.trim_start_matches('`').contains('`'))
}

/// `text` as runs of ordinary lines and tables, in order. A table inside a ``` fence is text.
fn blocks(text: &str) -> Vec<Block> {
    let lines: Vec<&str> = text.split('\n').collect();
    let (mut out, mut plain, mut fenced, mut i) = (vec![], Vec::<&str>::new(), false, 0);
    while i < lines.len() {
        fenced ^= is_fence(lines[i]);
        match (!fenced).then(|| table_at(&lines[i..])).flatten() {
            Some((t, n)) => {
                if !plain.is_empty() {
                    out.push(Block::Text(std::mem::take(&mut plain).join("\n")));
                }
                out.push(Block::Table(t));
                i += n;
            }
            None => {
                plain.push(lines[i]);
                i += 1;
            }
        }
    }
    if !plain.is_empty() {
        out.push(Block::Text(plain.join("\n")));
    }
    out
}

/// The lines of `text` at `width` cells: tables laid out here, the rest wrapped by `wrap`.
pub fn layout(text: &str, width: usize, wrap: impl Fn(&str, usize) -> Vec<String>) -> Vec<String> {
    blocks(text)
        .into_iter()
        .flat_map(|b| match b {
            Block::Text(t) => wrap(&t, width),
            Block::Table(t) => draw(&t, width),
        })
        .collect()
}

/// A cell in lines of at most `width` cells: between words, and inside a word that is wider than the line.
fn fold(text: &str, width: usize) -> Vec<String> {
    let (mut out, mut line) = (vec![], String::new());
    for word in text.split_whitespace() {
        if !line.is_empty() && cols(&line) + 1 + cols(word) <= width {
            line.push(' ');
            line.push_str(word);
            continue;
        }
        if !line.is_empty() {
            out.push(std::mem::take(&mut line));
        }
        for ch in word.chars() {
            // (a combining mark takes no cell: it never starts a line)
            if ch.width().unwrap_or(0) > 0 && cols(&line) + ch.width().unwrap_or(0) > width && !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            line.push(ch);
        }
    }
    out.push(line);
    out
}

/// Column widths that fit `room` cells: each as wide as its widest cell, the widest ones narrowed first (not under their longest word while
/// another can give). None: the columns are too many for two cells each.
fn widths(t: &Table, room: usize) -> Option<Vec<usize>> {
    let n = t.aligns.len();
    if room < 2 * n {
        return None;
    }
    let column = |i: usize| t.rows.iter().map(move |r| r[i].as_str());
    let mut w: Vec<usize> = (0..n).map(|i| column(i).map(cols).max().unwrap_or(0).max(1)).collect();
    let floor: Vec<usize> = (0..n).map(|i| column(i).flat_map(str::split_whitespace).map(cols).max().unwrap_or(0).min((room / n).max(2)).max(w[i].min(2))).collect();
    while w.iter().sum::<usize>() > room {
        let widest = |min: &dyn Fn(usize) -> usize| (0..n).filter(|&i| w[i] > min(i)).max_by_key(|&i| w[i]);
        let i = widest(&|i| floor[i]).or_else(|| widest(&|_| 2))?;
        w[i] -= 1;
    }
    Some(w)
}

fn draw(t: &Table, width: usize) -> Vec<String> {
    let n = t.aligns.len();
    let Some(w) = widths(t, width.saturating_sub(3 * n.saturating_sub(1))) else { return records(t, width) };
    let rows: Vec<Vec<Vec<String>>> = t.rows.iter().map(|r| r.iter().zip(&w).map(|(c, w)| fold(c, *w)).collect()).collect();
    let rule = w.iter().map(|w| "─".repeat(*w)).collect::<Vec<_>>().join("─┼─");
    // rows that take several lines get a rule between them, so that one can be told from the next
    let tall = rows.iter().skip(1).any(|r| r.iter().any(|c| c.len() > 1));
    let mut out = vec![];
    for (ri, row) in rows.iter().enumerate() {
        if ri == 1 || (tall && ri > 1) {
            out.push(rule.clone());
        }
        for k in 0..row.iter().map(Vec::len).max().unwrap_or(1) {
            let line: Vec<String> = row
                .iter()
                .enumerate()
                .map(|(i, c)| {
                    let s = c.get(k).map_or("", String::as_str);
                    let pad = w[i].saturating_sub(cols(s));
                    let left = match t.aligns[i] {
                        Align::Left => 0,
                        Align::Center => pad / 2,
                        Align::Right => pad,
                    };
                    format!("{}{s}{}", " ".repeat(left), " ".repeat(pad - left))
                })
                .collect();
            out.push(line.join(" │ ").trim_end().to_string());
        }
    }
    if rows.len() == 1 {
        out.push(rule);
    }
    out
}

/// A table with more columns than the width can hold: each row as "header: value" lines.
fn records(t: &Table, width: usize) -> Vec<String> {
    // a header with nothing under it has no records to label: its cells, one to a line
    if t.rows.len() == 1 {
        return t.rows[0].iter().flat_map(|head| fold(head, width.max(2))).collect();
    }
    let mut out = vec![];
    for row in t.rows.iter().skip(1) {
        if !out.is_empty() {
            out.push(String::new());
        }
        for (head, value) in t.rows[0].iter().zip(row) {
            out.extend(fold(&format!("{head}: {value}"), width.max(2)));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lay(text: &str, width: usize) -> Vec<String> {
        layout(text, width, |t, _| t.split('\n').map(String::from).collect())
    }

    #[test]
    fn a_table_is_drawn_in_aligned_columns_with_the_header_separated_and_no_markers_in_its_cells() {
        let md = "**keep** `this`\n\n| Event | iOS (`Demo`) |\n| --- | ---: |\n| `first_open` | 5 |\n| **Result** | none |\n\nafter";
        assert_eq!(
            lay(md, 40),
            [
                "**keep** `this`",
                "",
                "Event      │ iOS (Demo)",
                "───────────┼───────────",
                "first_open │          5",
                "Result     │       none",
                "",
                "after",
            ]
        );
    }

    #[test]
    fn a_table_wider_than_the_box_wraps_inside_its_cells_and_loses_no_text() {
        let md = "| Màn hình | Kết quả kiểm tra |\n|---|---|\n| Đặt lịch | đã giao đến đích cho cả hai nền tảng, khôngthiếusựkiệnnào |\n| 日本語の画面 | ok |";
        for width in [20, 31, 44] {
            let l = lay(md, width);
            assert!(l.iter().all(|l| cols(l) <= width), "{width}: {l:?}");
            let bar = |l: &String| l.chars().take_while(|c| *c != '│' && *c != '┼').map(|c| c.width().unwrap_or(0)).sum::<usize>();
            assert!(l.iter().all(|x| bar(x) == bar(&l[0])), "{width}: the columns line up: {l:?}");
            let second: String = l.iter().filter_map(|l| l.split_once('│')).map(|(_, r)| r.trim()).collect();
            assert_eq!(second.replace(' ', ""), "Kếtquảkiểmtrađãgiaođến đích cho cả hai nền tảng, khôngthiếusựkiệnnàook".replace(' ', ""), "{width}: {l:?}");
            let first: String = l.iter().filter_map(|l| l.split_once('│')).map(|(a, _)| a.trim()).collect();
            assert_eq!(first.replace(' ', ""), "MànhìnhĐặtlịch日本語の画面", "{width}: {l:?}");
        }
    }

    #[test]
    fn what_is_not_a_table_is_left_alone() {
        for text in ["a | b", "a | b\nc | d", "---\ntext", "| a | b |\n| --- |", "```\n| a |\n| --- |\n```"] {
            assert!(!blocks(text).iter().any(|b| matches!(b, Block::Table(_))), "{text:?}");
            assert_eq!(lay(text, 30).join("\n"), text);
        }
    }

    #[test]
    fn pipes_in_code_or_escaped_stay_in_their_cell_extra_cells_stay_and_too_many_columns_become_records() {
        assert_eq!(lay("| a | b |\n|--|--|\n| `x|y` | p\\|q | more |", 40), ["a   │ b   │", "────┼─────┼─────", "x|y │ p|q │ more"]);
        assert_eq!(lay("| one | two | three |\n|-|-|-|\n| 1 | 2 | 3 |", 10), ["one: 1", "two: 2", "three: 3"]);
    }

    #[test]
    fn a_table_of_a_header_alone_keeps_its_cells_when_its_columns_do_not_fit() {
        assert_eq!(lay("| alpha | beta | gamma | delta | eps |\n|-|-|-|-|-|", 20), ["alpha", "beta", "gamma", "delta", "eps"]);
    }

    #[test]
    fn bare_pipe_lines_are_not_a_table() {
        let arrow = "step one\n  |\n  |\n  v";
        assert_eq!(lay(arrow, 30).join("\n"), arrow);
    }

    #[test]
    fn stars_with_spaces_around_them_are_text_not_bold() {
        assert_eq!(plain("x ** 2 + y ** 2"), "x ** 2 + y ** 2");
        assert_eq!(plain("**bold** and 2 ** 3"), "bold and 2 ** 3");
        assert_eq!(plain("** a **b** c **"), "** a b c **");
    }

    #[test]
    fn a_line_that_opens_and_closes_a_fence_does_not_hide_the_tables_after_it() {
        let l = lay("```ls -la```\n| a | b |\n|-|-|\n| 1 | 2 |", 30);
        assert_eq!(l, ["```ls -la```", "a │ b", "──┼──", "1 │ 2"]);
    }
}
