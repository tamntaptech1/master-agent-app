//! What a paired device may do, and the name it goes by.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mode {
    /// sees the panes, types nothing (enforced by the server, not by the device)
    View,
    Control,
}
impl Mode {
    pub fn parse(s: &str) -> Result<Mode, String> {
        match s {
            "view" => Ok(Mode::View),
            "control" => Ok(Mode::Control),
            _ => Err(format!("mode: view or control, not {s:?}")),
        }
    }
    pub fn name(self) -> &'static str {
        if self == Mode::View {
            "view"
        } else {
            "control"
        }
    }
}

/// A device name as the device says it: printable, short; "phone" when there is none.
pub(crate) fn clean_label(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_control()).take(40).collect();
    let t = t.trim();
    if t.is_empty() { "phone".into() } else { t.into() }
}
