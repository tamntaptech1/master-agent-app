//! crossterm events -> the bytes a child terminal expects (legacy xterm encoding; the child never gets the kitty keyboard protocol).
//! The window itself asks the outer terminal for kitty "disambiguate" (app.rs), so Shift+Enter arrives here as Enter+SHIFT.
use ma_core::screen::{Modes, MouseMode};
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind};

/// The prefix key as crossterm reports it: Ctrl-] arrives as 0x1d, which crossterm turns into Ctrl-5 on some
/// terminals and Ctrl-] on others.
pub fn is_prefix(k: &KeyEvent, prefix: u8) -> bool {
    if !k.modifiers.contains(KeyModifiers::CONTROL) {
        return false;
    }
    match k.code {
        KeyCode::Char(c) => {
            let b = c as u32;
            // Ctrl-] is 0x1d = ']' - 0x40; crossterm reports 0x1c..0x1f as Ctrl-4..Ctrl-7 on some terminals
            b < 128 && (b as u8 == prefix + 0x40 || ((0x1c..=0x1f).contains(&prefix) && b as u8 == b'4' + (prefix - 0x1c)))
        }
        _ => false,
    }
}

fn mod_param(m: KeyModifiers) -> u8 {
    1 + m.contains(KeyModifiers::SHIFT) as u8 + 2 * m.contains(KeyModifiers::ALT) as u8 + 4 * m.contains(KeyModifiers::CONTROL) as u8
}

pub fn encode_key(k: &KeyEvent, modes: &Modes) -> Vec<u8> {
    let m = k.modifiers;
    let alt = m.contains(KeyModifiers::ALT);
    let ctrl = m.contains(KeyModifiers::CONTROL);
    let shift = m.contains(KeyModifiers::SHIFT);
    let with_alt = |mut v: Vec<u8>| {
        if alt {
            v.insert(0, 0x1b);
        }
        v
    };
    let csi = |final_: u8, num: Option<u8>| -> Vec<u8> {
        let p = mod_param(m);
        match (num, p) {
            (None, 1) => vec![0x1b, b'[', final_],
            (None, p) => format!("\x1b[1;{}{}", p, final_ as char).into_bytes(),
            (Some(n), 1) => format!("\x1b[{}{}", n, final_ as char).into_bytes(),
            (Some(n), p) => format!("\x1b[{};{}{}", n, p, final_ as char).into_bytes(),
        }
    };
    let arrow = |c: u8| -> Vec<u8> {
        if mod_param(m) == 1 && modes.app_cursor {
            vec![0x1b, b'O', c]
        } else {
            csi(c, None)
        }
    };
    match k.code {
        KeyCode::Char(c) => {
            let mut buf = [0u8; 4];
            if ctrl {
                let b = c as u32;
                let byte = match c {
                    '@' | ' ' | '2' => Some(0),
                    'a'..='z' => Some((b as u8) - b'a' + 1),
                    'A'..='Z' => Some((b as u8) - b'A' + 1),
                    '[' | '3' => Some(0x1b),
                    '\\' | '4' => Some(0x1c),
                    ']' | '5' => Some(0x1d),
                    '^' | '6' => Some(0x1e),
                    '_' | '7' | '/' | '-' => Some(0x1f),
                    '8' | '?' => Some(0x7f),
                    _ => None,
                };
                if let Some(x) = byte {
                    return with_alt(vec![x]);
                }
            }
            with_alt(c.encode_utf8(&mut buf).as_bytes().to_vec())
        }
        // Shift/Alt+Enter: the ESC CR claude accepts as a newline. Shift only reaches us on a terminal that sends CSI 13;2u (kitty flag pushed in app.rs);
        // on a legacy terminal Shift+Enter is the same byte as Enter and cannot be told apart (Option+Enter and Ctrl-J still work)
        KeyCode::Enter => if shift || alt { vec![0x1b, b'\r'] } else { vec![b'\r'] },
        KeyCode::Tab => with_alt(vec![b'\t']),
        KeyCode::BackTab => vec![0x1b, b'[', b'Z'],
        KeyCode::Backspace => with_alt(vec![if ctrl { 0x08 } else { 0x7f }]),
        KeyCode::Esc => vec![0x1b],
        KeyCode::Up => arrow(b'A'),
        KeyCode::Down => arrow(b'B'),
        KeyCode::Right => arrow(b'C'),
        KeyCode::Left => arrow(b'D'),
        KeyCode::Home => arrow(b'H'),
        KeyCode::End => arrow(b'F'),
        KeyCode::PageUp => csi(b'~', Some(5)),
        KeyCode::PageDown => csi(b'~', Some(6)),
        KeyCode::Insert => csi(b'~', Some(2)),
        KeyCode::Delete => csi(b'~', Some(3)),
        KeyCode::F(n) => match n {
            1..=4 => {
                let c = b'P' + n - 1;
                if mod_param(m) == 1 { vec![0x1b, b'O', c] } else { format!("\x1b[1;{}{}", mod_param(m), c as char).into_bytes() }
            }
            5..=12 => csi(b'~', Some([15, 17, 18, 19, 20, 21, 23, 24][(n - 5) as usize])),
            _ => vec![],
        },
        _ => vec![],
    }
}

/// An SGR (1006) mouse report for a child that asked for mouse events; (col,row) are 0-based, pane-local.
/// None when the child did not ask for this kind of event (or does not speak SGR).
pub fn encode_mouse(e: &MouseEvent, col: u16, row: u16, modes: &Modes) -> Option<Vec<u8>> {
    if modes.mouse == MouseMode::None || !modes.mouse_sgr {
        return None;
    }
    let btn = |b: MouseButton| match b {
        MouseButton::Left => 0u16,
        MouseButton::Middle => 1,
        MouseButton::Right => 2,
    };
    let (code, press) = match e.kind {
        MouseEventKind::Down(b) => (btn(b), true),
        MouseEventKind::Up(b) => (btn(b), false),
        MouseEventKind::Drag(b) if matches!(modes.mouse, MouseMode::ButtonMotion | MouseMode::AnyMotion) => (btn(b) + 32, true),
        MouseEventKind::Moved if modes.mouse == MouseMode::AnyMotion => (3 + 32, true),
        MouseEventKind::ScrollUp => (64, true),
        MouseEventKind::ScrollDown => (65, true),
        MouseEventKind::ScrollLeft => (66, true),
        MouseEventKind::ScrollRight => (67, true),
        _ => return None,
    };
    if modes.mouse == MouseMode::Press && !press {
        return None;
    }
    let m = e.modifiers;
    let code = code + 4 * m.contains(KeyModifiers::SHIFT) as u16 + 8 * m.contains(KeyModifiers::ALT) as u16 + 16 * m.contains(KeyModifiers::CONTROL) as u16;
    Some(format!("\x1b[<{};{};{}{}", code, col + 1, row + 1, if press { 'M' } else { 'm' }).into_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::crossterm::event::{KeyEventKind, KeyEventState};

    fn key(code: KeyCode, m: KeyModifiers) -> KeyEvent {
        KeyEvent { code, modifiers: m, kind: KeyEventKind::Press, state: KeyEventState::NONE }
    }
    fn enc(code: KeyCode, m: KeyModifiers, app: bool) -> Vec<u8> {
        encode_key(&key(code, m), &Modes { app_cursor: app, ..Modes::default() })
    }
    const N: KeyModifiers = KeyModifiers::NONE;

    #[test]
    fn key_table() {
        assert_eq!(enc(KeyCode::Char('a'), N, false), b"a");
        assert_eq!(enc(KeyCode::Char('é'), N, false), "é".as_bytes());
        assert_eq!(enc(KeyCode::Char('ế'), N, false), "ế".as_bytes());
        assert_eq!(enc(KeyCode::Char('c'), KeyModifiers::CONTROL, false), [3]);
        assert_eq!(enc(KeyCode::Char('u'), KeyModifiers::CONTROL, false), [0x15]);
        assert_eq!(enc(KeyCode::Char('b'), KeyModifiers::ALT, false), b"\x1bb", "Option/Alt = ESC prefix");
        assert_eq!(enc(KeyCode::Enter, N, false), b"\r");
        assert_eq!(enc(KeyCode::Enter, KeyModifiers::SHIFT, false), b"\x1b\r", "Shift+Enter degrades to ESC CR");
        assert_eq!(enc(KeyCode::Backspace, N, false), [0x7f]);
        assert_eq!(enc(KeyCode::Esc, N, false), [0x1b]);
        assert_eq!(enc(KeyCode::BackTab, KeyModifiers::SHIFT, false), b"\x1b[Z");
        assert_eq!(enc(KeyCode::Delete, N, false), b"\x1b[3~");
        assert_eq!(enc(KeyCode::PageUp, N, false), b"\x1b[5~");
        assert_eq!(enc(KeyCode::F(1), N, false), b"\x1bOP");
        assert_eq!(enc(KeyCode::F(5), N, false), b"\x1b[15~");
        assert_eq!(enc(KeyCode::F(12), N, false), b"\x1b[24~");
    }

    #[test]
    fn shift_enter_and_ctrl_dash() {
        assert_eq!(enc(KeyCode::Enter, KeyModifiers::SHIFT, false), b"\x1b\r", "Shift+Enter (CSI 13;2u on a kitty terminal) is the ESC CR claude takes as a newline");
        assert_eq!(enc(KeyCode::Enter, KeyModifiers::ALT, false), b"\x1b\r");
        assert_eq!(enc(KeyCode::Enter, N, false), b"\r", "plain Enter still submits");
        assert_eq!(enc(KeyCode::Char('-'), KeyModifiers::CONTROL, false), [0x1f], "Ctrl+- arrives as CSI 45;5u once flags are pushed");
    }

    #[test]
    fn arrows_follow_the_childs_cursor_key_mode() {
        assert_eq!(enc(KeyCode::Up, N, false), b"\x1b[A");
        assert_eq!(enc(KeyCode::Up, N, true), b"\x1bOA", "DECCKM on: ESC O A");
        assert_eq!(enc(KeyCode::Right, KeyModifiers::CONTROL, true), b"\x1b[1;5C", "modified arrows stay CSI");
        assert_eq!(enc(KeyCode::Home, N, true), b"\x1bOH");
        assert_eq!(enc(KeyCode::Left, KeyModifiers::ALT, false), b"\x1b[1;3D");
    }

    #[test]
    fn prefix_detection() {
        assert!(is_prefix(&key(KeyCode::Char(']'), KeyModifiers::CONTROL), 0x1d));
        assert!(is_prefix(&key(KeyCode::Char('5'), KeyModifiers::CONTROL), 0x1d), "crossterm reports 0x1d as Ctrl-5 on some terminals");
        assert!(!is_prefix(&key(KeyCode::Char(']'), N), 0x1d));
        assert!(!is_prefix(&key(KeyCode::Char('b'), KeyModifiers::CONTROL), 0x1d));
        assert_eq!(enc(KeyCode::Char(']'), KeyModifiers::CONTROL, false), [0x1d], "the literal prefix is 0x1d");
    }

    #[test]
    fn mouse_reports_only_when_the_child_asked() {
        let ev = |kind| MouseEvent { kind, column: 5, row: 7, modifiers: N };
        let off = Modes::default();
        let on = Modes { mouse: MouseMode::AnyMotion, mouse_sgr: true, ..Modes::default() };
        assert!(encode_mouse(&ev(MouseEventKind::Down(MouseButton::Left)), 4, 6, &off).is_none());
        assert_eq!(encode_mouse(&ev(MouseEventKind::Down(MouseButton::Left)), 4, 6, &on).unwrap(), b"\x1b[<0;5;7M");
        assert_eq!(encode_mouse(&ev(MouseEventKind::Up(MouseButton::Left)), 4, 6, &on).unwrap(), b"\x1b[<0;5;7m");
        assert_eq!(encode_mouse(&ev(MouseEventKind::ScrollUp), 0, 0, &on).unwrap(), b"\x1b[<64;1;1M");
        let press_only = Modes { mouse: MouseMode::Press, mouse_sgr: true, ..Modes::default() };
        assert!(encode_mouse(&ev(MouseEventKind::Up(MouseButton::Left)), 0, 0, &press_only).is_none());
        assert!(encode_mouse(&ev(MouseEventKind::Drag(MouseButton::Left)), 0, 0, &press_only).is_none());
    }
}
