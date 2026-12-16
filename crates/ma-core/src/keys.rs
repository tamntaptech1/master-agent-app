//! Named keys -> the bytes a terminal sends for them (what worker_keys types into a pane). Arrows follow the pane's cursor-key mode
//! like a real terminal does: `ESC [ B` normally, `ESC O B` once the program asked for application cursor keys (claude does).
use crate::screen::Modes;

/// Most entries one call may type.
pub const MAX_KEYS: usize = 64;
/// Most bytes of literal text one entry may hold.
pub const MAX_TEXT: usize = 4096;

/// The names a call may use (matched ignoring case), besides `C-<letter>`.
pub const NAMES: &[&str] = &["Up", "Down", "Left", "Right", "Enter", "Esc", "Tab", "Space", "Backspace"];

/// The bytes of one entry: a key name, `C-<letter>` (Ctrl), or else literal text typed as it is.
/// An entry that is exactly a key name is that key; to type the word itself, put it in a longer text.
fn one(entry: &str, modes: &Modes) -> Result<Vec<u8>, String> {
    let arrow = |c: u8| if modes.app_cursor { vec![0x1b, b'O', c] } else { vec![0x1b, b'[', c] };
    match entry.to_ascii_lowercase().as_str() {
        "up" => return Ok(arrow(b'A')),
        "down" => return Ok(arrow(b'B')),
        "right" => return Ok(arrow(b'C')),
        "left" => return Ok(arrow(b'D')),
        "enter" => return Ok(vec![b'\r']),
        "esc" | "escape" => return Ok(vec![0x1b]),
        "tab" => return Ok(vec![b'\t']),
        "space" => return Ok(vec![b' ']),
        "backspace" => return Ok(vec![0x7f]),
        _ => {}
    }
    let b = entry.as_bytes();
    if b.len() == 3 && b[..2].eq_ignore_ascii_case(b"C-") {
        return match b[2].to_ascii_lowercase() {
            c @ b'a'..=b'z' => Ok(vec![c - b'a' + 1]),
            _ => Err(format!("{entry:?}: C-<letter> takes a letter (C-c, C-u, ...)")),
        };
    }
    if entry.is_empty() {
        return Err("an empty entry types nothing".into());
    }
    if entry.len() > MAX_TEXT {
        return Err(format!("a text entry is at most {MAX_TEXT} bytes"));
    }
    if entry.chars().any(|c| c.is_control()) {
        return Err(format!("{entry:?}: control characters are not typed as text; use the key names ({})", NAMES.join(" ")));
    }
    Ok(entry.as_bytes().to_vec())
}

/// All entries in order, no Enter added. An error names the entry; nothing is typed then.
pub fn encode(keys: &[String], modes: &Modes) -> Result<Vec<u8>, String> {
    if keys.is_empty() {
        return Err(format!("keys is empty: name the keys to type ({}, C-<letter>, or literal text)", NAMES.join(" ")));
    }
    if keys.len() > MAX_KEYS {
        return Err(format!("at most {MAX_KEYS} keys per call"));
    }
    let mut out = vec![];
    for k in keys {
        out.extend(one(k, modes)?);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn enc(keys: &[&str], app_cursor: bool) -> Result<Vec<u8>, String> {
        encode(&keys.iter().map(|s| s.to_string()).collect::<Vec<_>>(), &Modes { app_cursor, ..Modes::default() })
    }

    #[test]
    fn the_named_keys_are_what_a_terminal_sends() {
        assert_eq!(enc(&["Up", "Down", "Right", "Left"], false).unwrap(), b"\x1b[A\x1b[B\x1b[C\x1b[D");
        assert_eq!(enc(&["Enter"], false).unwrap(), b"\r");
        assert_eq!(enc(&["Esc", "Tab", "Space", "Backspace"], false).unwrap(), b"\x1b\t \x7f");
        assert_eq!(enc(&["C-c", "C-U", "c-a"], false).unwrap(), [3, 0x15, 1]);
        assert_eq!(enc(&["DOWN", "enter", "ESCAPE"], false).unwrap(), b"\x1b[B\r\x1b");
    }

    #[test]
    fn arrows_follow_the_panes_cursor_key_mode() {
        assert_eq!(enc(&["Down"], false).unwrap(), b"\x1b[B");
        assert_eq!(enc(&["Down"], true).unwrap(), b"\x1bOB", "application cursor keys on: ESC O B, as claude asks for");
        assert_eq!(enc(&["Up", "Left", "Right"], true).unwrap(), b"\x1bOA\x1bOD\x1bOC");
        assert_eq!(enc(&["Enter", "Esc"], true).unwrap(), b"\r\x1b", "only the arrows depend on the mode");
    }

    #[test]
    fn literal_text_is_typed_as_it_is_and_no_enter_is_added() {
        assert_eq!(enc(&["y"], false).unwrap(), b"y");
        assert_eq!(enc(&["hello wörld"], false).unwrap(), "hello wörld".as_bytes());
        assert_eq!(enc(&["Down", "2"], false).unwrap(), b"\x1b[B2");
        assert_eq!(enc(&["Up arrow"], false).unwrap(), b"Up arrow", "only an exact name is a key");
        assert_eq!(enc(&["C-3PO"], false).unwrap(), b"C-3PO");
    }

    #[test]
    fn what_cannot_be_typed_is_refused_whole() {
        assert!(enc(&[], false).unwrap_err().contains("keys is empty"));
        assert!(enc(&["Down", ""], false).is_err());
        assert!(enc(&["a\nb"], false).unwrap_err().contains("control characters"));
        assert!(enc(&["\x1b[31m"], false).is_err(), "no raw escape sequences");
        assert!(enc(&["C-1"], false).unwrap_err().contains("C-<letter>"));
        assert!(enc(&["Down", "x\x07"], false).is_err(), "one bad entry: nothing is typed");
        assert!(enc(&vec!["a"; MAX_KEYS + 1], false).is_err());
        assert!(enc(&[&"a".repeat(MAX_TEXT + 1)], false).is_err());
    }
}
