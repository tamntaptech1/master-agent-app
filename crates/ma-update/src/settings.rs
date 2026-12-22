//! `ui.toml` next to commands.toml: the window's few preferences, one `key = value` per line. A write replaces the one line (or appends it) and keeps
//! every other line, comment and key as it was; a missing, unreadable or garbage file is "nothing set", never an error.
use std::path::Path;

fn parse_line(l: &str) -> Option<(&str, String)> {
    let l = l.trim();
    if l.starts_with('#') {
        return None;
    }
    let (k, v) = l.split_once('=')?;
    let v = v.split('#').next().unwrap_or("").trim();
    Some((k.trim(), v.trim_matches('"').to_string()))
}

/// The value of `key` in `text` (the last line that sets it).
pub fn get_in(text: &str, key: &str) -> Option<String> {
    text.lines().filter_map(parse_line).filter(|(k, _)| *k == key).map(|(_, v)| v).last()
}

pub fn get(path: &Path, key: &str) -> Option<String> {
    get_in(&std::fs::read_to_string(path).ok()?, key)
}

/// `text` with `key = value` set: the first line of that key replaced, later duplicates dropped, else appended. `value` is written as given.
pub fn set_in(text: &str, key: &str, value: &str) -> String {
    let mut out: Vec<String> = vec![];
    let mut done = false;
    for l in text.lines() {
        if parse_line(l).map_or(false, |(k, _)| k == key) {
            if !done {
                out.push(format!("{key} = {value}"));
                done = true;
            }
        } else {
            out.push(l.to_string());
        }
    }
    if !done {
        out.push(format!("{key} = {value}"));
    }
    let mut s = out.join("\n");
    s.push('\n');
    s
}

/// Write `key = value` into the file, keeping everything else; whole or not at all (temp file + rename).
pub fn set(path: &Path, key: &str, value: &str) -> std::io::Result<()> {
    let old = std::fs::read_to_string(path).unwrap_or_default();
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension(format!("tmp{}", std::process::id()));
    std::fs::write(&tmp, set_in(&old, key, value))?;
    std::fs::rename(&tmp, path)
}

/// A switch that is on by default: false only when the file says `false` (or `"false"`, `0`, `off`, `no`); anything else, garbage included, is on.
pub fn on_in(text: &str, key: &str) -> bool {
    !matches!(get_in(text, key).as_deref().map(str::to_ascii_lowercase).as_deref(), Some("false" | "0" | "off" | "no"))
}

pub fn on(path: &Path, key: &str) -> bool {
    std::fs::read_to_string(path).map_or(true, |t| on_in(&t, key))
}

pub fn auto_update_in(text: &str) -> bool {
    on_in(text, "auto_update")
}

pub fn auto_update(path: &Path) -> bool {
    std::fs::read_to_string(path).map_or(true, |t| auto_update_in(&t))
}

/// Who may do what: the environment variable and the flag stop everything (a manual check too); the file stops only the automatic checks.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Optout {
    pub env: bool,
    pub flag: bool,
    pub file_off: bool,
}

impl Optout {
    pub fn auto_allowed(&self) -> bool {
        !self.env && !self.flag && !self.file_off
    }
    pub fn manual_allowed(&self) -> bool {
        !self.env && !self.flag
    }
}

/// `MASTER_AGENT_NO_UPDATE`: any value but empty, `0` and `false`.
pub fn env_says_no(v: Option<&str>) -> bool {
    v.map_or(false, |v| !matches!(v.trim().to_ascii_lowercase().as_str(), "" | "0" | "false"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_write_keeps_every_other_line() {
        let t = "# my prefs\narrange = \"rail\"\nextra = 1 # keep\n";
        let s = set_in(t, "auto_update", "false");
        assert_eq!(s, "# my prefs\narrange = \"rail\"\nextra = 1 # keep\nauto_update = false\n");
        assert_eq!(set_in(&s, "arrange", "\"grid\""), "# my prefs\narrange = \"grid\"\nextra = 1 # keep\nauto_update = false\n");
        assert_eq!(set_in("", "auto_update", "true"), "auto_update = true\n");
        assert_eq!(set_in("a = 1\na = 2\n", "a", "3"), "a = 3\n", "duplicates collapse");
    }

    #[test]
    fn garbage_means_on() {
        for t in ["", "auto_update = maybe", "auto_update", "\u{0}\u{1}garbage", "auto_update = 7", "# auto_update = false", "xauto_update = false"] {
            assert!(auto_update_in(t), "{t:?}");
        }
        for t in ["auto_update = false", "auto_update=\"false\"", "auto_update = 0 # off", "auto_update = OFF", "auto_update = no"] {
            assert!(!auto_update_in(t), "{t:?}");
        }
        assert!(auto_update(Path::new("/nonexistent/ui.toml")));
        assert!(on(Path::new("/nonexistent/ui.toml"), "notify") && on_in("auto_update = false", "notify") && !on_in("notify = false", "notify"));
    }

    #[test]
    fn precedence_env_and_flag_beat_the_file_for_manual_checks() {
        assert!(Optout::default().auto_allowed() && Optout::default().manual_allowed());
        let file = Optout { file_off: true, ..Default::default() };
        assert!(!file.auto_allowed() && file.manual_allowed(), "auto_update=false still allows a check the user types");
        for o in [Optout { env: true, ..Default::default() }, Optout { flag: true, ..Default::default() }] {
            assert!(!o.auto_allowed() && !o.manual_allowed());
        }
        assert!(env_says_no(Some("1")) && env_says_no(Some("yes")) && !env_says_no(Some("")) && !env_says_no(Some("0")) && !env_says_no(Some("False")) && !env_says_no(None));
    }
}
