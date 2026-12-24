//! Claude Code's `/model` menu as the screen shows it (2.1.358): the rows, the effort under them, and the "Switch model?" question
//! that can follow. Only used to move through the menu; what a session runs on is read from its status line, never from here.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Kind {
    Model,
    /// the "More models" row, open or closed
    More(bool),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub name: String,
    pub cursor: bool,
    pub kind: Kind,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picker {
    pub rows: Vec<Row>,
    /// "low" .. "max" ([`EFFORTS`]); None on a row without effort
    pub effort: Option<String>,
    /// the key that applies the highlighted row to this session only, as the menu's own footer names it
    pub session_key: Option<String>,
}

/// Effort levels, lowest first: the order Left and Right walk through them.
pub const EFFORTS: [&str; 5] = ["low", "medium", "high", "xhigh", "max"];

/// The menu, while it is on screen.
pub fn picker(screen: &[String]) -> Option<Picker> {
    let title = screen.iter().rposition(|r| r.trim() == "Select model")?;
    let body = &screen[title + 1..];
    let footer = body.iter().position(|r| r.contains("to navigate"))?;
    let (mut rows, mut effort) = (vec![], None);
    for line in &body[..footer] {
        let t = line.trim_start();
        let (cursor, t) = match t.strip_prefix('❯') {
            Some(rest) => (true, rest.trim_start()),
            None => (false, t.trim_start_matches(['↑', '↓']).trim_start()),
        };
        if let Some(rest) = t.strip_prefix(['▸', '▾']) {
            if rest.trim() == "More models" {
                rows.push(Row { name: "More models".into(), cursor, kind: Kind::More(t.starts_with('▾')) });
            }
        } else if let Some((n, rest)) = t.split_once('.').filter(|(n, _)| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit())) {
            let _ = n;
            // the name ends where the column of descriptions begins
            let name = rest.trim_start().split("  ").next().unwrap_or("").trim().trim_end_matches('✔').trim_end();
            rows.push(Row { name: name.to_string(), cursor, kind: Kind::Model });
        } else if t.contains("←/→") {
            // "◐ Medium effort (default) ←/→ to adjust"
            if let Some((level, _)) = t.split_once(" effort") {
                let level = level.split_whitespace().last().unwrap_or("").to_lowercase();
                effort = EFFORTS.contains(&level.as_str()).then_some(level);
            }
        }
    }
    let foot = body[footer..].iter().map(|r| r.trim()).collect::<Vec<_>>().join(" ");
    let session_key = foot.split_once(" to use this session only").and_then(|(before, _)| before.split_whitespace().last()).map(String::from);
    (!rows.is_empty()).then_some(Picker { rows, effort, session_key })
}

/// "Switch model?" / "Change effort level?" after a choice in a conversation that has a cache. Some(true): the cursor is on "Yes".
pub fn confirm(screen: &[String]) -> Option<bool> {
    let title = screen.iter().rposition(|r| matches!(r.trim(), "Switch model?" | "Change effort level?"))?;
    let cursor = screen[title..].iter().find_map(|r| r.trim_start().strip_prefix('❯'))?;
    Some(cursor.trim_start().starts_with("1. Yes"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn screen(s: &str) -> Vec<String> {
        s.lines().map(String::from).collect()
    }

    // captured from claude 2.1.358
    const MENU: &str = "❯ /model
▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔▔
  Select model
  Your pick is the default for new sessions. For other models, use --model.

    1.  Default (recommended)  Sonnet 5.6 · Most efficient for simpler tasks
    2.  Opus 5.6               For complex work and everyday tasks
  ❯ 3.  Sonnet 5.6 ✔           Most efficient for simpler tasks
    ▸   More models

  ◉ xHigh effort ←/→ to adjust

  ↑/↓ to navigate · s to use this session only · enter to save · esc to cancel";

    #[test]
    fn the_menu_is_read_row_by_row() {
        let p = picker(&screen(MENU)).unwrap();
        assert_eq!(p.rows.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Default (recommended)", "Opus 5.6", "Sonnet 5.6", "More models"]);
        assert_eq!(p.rows.iter().position(|r| r.cursor), Some(2));
        assert_eq!(p.rows[3].kind, Kind::More(false));
        assert_eq!(p.effort.as_deref(), Some("xhigh"));
        assert_eq!(p.session_key.as_deref(), Some("s"));
        // a narrow pane wraps the footer
        let narrow = MENU.replace("· s to use this session only ·", "· s to use\n  this session only ·");
        assert_eq!(picker(&screen(&narrow)).unwrap().session_key.as_deref(), Some("s"));
        assert_eq!(picker(&screen("❯ /model\n  ⎿  Kept model as Sonnet 5.6")), None);
    }

    #[test]
    fn the_question_after_a_choice_is_seen_with_its_cursor() {
        let q = "  Switch model?\n  Your next response will be slower\n\n  ❯ 1. Yes, switch to Sonnet 5.6\n    2. No, go back\n\n  enter to confirm";
        assert_eq!(confirm(&screen(q)), Some(true));
        assert_eq!(confirm(&screen(&q.replace("  ❯ 1.", "    1.").replace("    2.", "  ❯ 2."))), Some(false));
        assert_eq!(confirm(&screen(MENU)), None);
    }
}
