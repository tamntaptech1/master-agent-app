//! The saved start commands of the home screen: a name and the command line it runs ("claude-sub" = "CLAUDE_CONFIG_DIR=~/.claude-sub claude").
//! One user-global file, a small TOML subset (no TOML crate: nothing else needs one):
//!
//!     last = "claude-sub"
//!     [[command]]
//!     name = "claude-sub"
//!     line = "CLAUDE_CONFIG_DIR=~/.claude-sub claude"
//!
//! The reader never fails: lines it does not understand are skipped and reported in `notice`; the file is never written until the
//! user changes something (a first run shows one default `claude` entry), and a file that had skipped lines is copied to `.bak` before
//! the first save so nothing the user wrote is lost.
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub line: String,
}

#[derive(Debug)]
pub struct Store {
    pub path: PathBuf,
    pub entries: Vec<Entry>,
    /// the name of the command that was run last (preselected)
    pub last: Option<String>,
    /// what was wrong with the file, for the home screen to show
    pub notice: Option<String>,
    existed: bool,
    backup_due: bool,
}

/// $MASTER_AGENT_CONFIG, else $XDG_CONFIG_HOME/master-agent/commands.toml, else ~/.config/master-agent/commands.toml.
pub fn config_path(get: &dyn Fn(&str) -> Option<String>) -> PathBuf {
    let set = |k: &str| get(k).filter(|v| !v.is_empty());
    if let Some(p) = set("MASTER_AGENT_CONFIG") {
        return PathBuf::from(p);
    }
    let base = set("XDG_CONFIG_HOME").map(PathBuf::from).or_else(|| set("HOME").map(|h| PathBuf::from(h).join(".config"))).unwrap_or_else(|| PathBuf::from(".config"));
    base.join("master-agent").join("commands.toml")
}

fn default_entries() -> Vec<Entry> {
    vec![Entry { name: "claude".into(), line: "claude".into() }]
}

fn quote(s: &str) -> String {
    let mut o = String::from('"');
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\r' => o.push_str("\\r"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 || c as u32 == 0x7f => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// A TOML basic or literal string at the start of `s`, then only a comment or nothing.
fn parse_string(s: &str) -> Option<String> {
    let s = s.trim();
    let mut it = s.chars();
    match it.next()? {
        '\'' => {
            let rest = &s[1..];
            let end = rest.find('\'')?;
            let tail = rest[end + 1..].trim();
            (tail.is_empty() || tail.starts_with('#')).then(|| rest[..end].to_string())
        }
        '"' => {
            let mut out = String::new();
            loop {
                match it.next()? {
                    '"' => break,
                    '\\' => match it.next()? {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        'u' => {
                            let h: String = (0..4).filter_map(|_| it.next()).collect();
                            out.push(char::from_u32(u32::from_str_radix(&h, 16).ok()?)?);
                        }
                        _ => return None,
                    },
                    c => out.push(c),
                }
            }
            let tail = it.as_str().trim();
            (tail.is_empty() || tail.starts_with('#')).then_some(out)
        }
        _ => None,
    }
}

/// Entries, last, and one line about everything that was skipped.
fn parse(text: &str) -> (Vec<Entry>, Option<String>, Option<String>) {
    let mut entries: Vec<Entry> = vec![];
    let mut last = None;
    let (mut skipped, mut first_bad) = (0, String::new());
    let mut bad = |what: String, skipped: &mut u32| {
        if *skipped == 0 {
            first_bad = what;
        }
        *skipped += 1;
    };
    // the entry being read: (name, line, line number of its header)
    let mut cur: Option<(Option<String>, Option<String>, usize)> = None;
    let mut in_other_table = false;
    let flush = |cur: &mut Option<(Option<String>, Option<String>, usize)>, entries: &mut Vec<Entry>, skipped: &mut u32, bad: &mut dyn FnMut(String, &mut u32)| {
        if let Some((n, l, at)) = cur.take() {
            match (n, l) {
                (Some(name), Some(line)) if !name.trim().is_empty() && !line.trim().is_empty() => {
                    if entries.iter().any(|e| e.name.eq_ignore_ascii_case(name.trim())) {
                        bad(format!("line {at}: duplicate name {name:?}"), skipped);
                    } else {
                        entries.push(Entry { name: name.trim().to_string(), line: line.trim().to_string() });
                    }
                }
                _ => bad(format!("line {at}: a [[command]] needs a name and a line"), skipped),
            }
        }
    };
    for (i, raw) in text.lines().enumerate() {
        let (n, l) = (i + 1, raw.trim());
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        if l == "[[command]]" || l.starts_with("[[command]]") && l[11..].trim_start().starts_with('#') {
            flush(&mut cur, &mut entries, &mut skipped, &mut bad);
            cur = Some((None, None, n));
            in_other_table = false;
            continue;
        }
        if l.starts_with('[') {
            flush(&mut cur, &mut entries, &mut skipped, &mut bad);
            in_other_table = true;
            bad(format!("line {n}: unknown table {l}"), &mut skipped);
            continue;
        }
        let Some((k, v)) = l.split_once('=') else {
            bad(format!("line {n}: not key = value"), &mut skipped);
            continue;
        };
        let (k, v) = (k.trim(), parse_string(v));
        match (k, v, cur.as_mut()) {
            ("name", Some(v), Some(c)) if !in_other_table => c.0 = Some(v),
            ("line", Some(v), Some(c)) if !in_other_table => c.1 = Some(v),
            ("last", Some(v), None) if !in_other_table => last = Some(v),
            (k, None, _) => bad(format!("line {n}: {k} is not a string"), &mut skipped),
            (k, _, _) => bad(format!("line {n}: unknown key {k}"), &mut skipped),
        }
    }
    flush(&mut cur, &mut entries, &mut skipped, &mut bad);
    let notice = (skipped > 0).then(|| format!("commands file: {skipped} line(s) ignored ({first_bad})"));
    (entries, last, notice)
}

impl Store {
    pub fn load(path: PathBuf) -> Store {
        match std::fs::read(&path) {
            Ok(bytes) => {
                let (entries, last, notice) = parse(&String::from_utf8_lossy(&bytes));
                let backup_due = notice.is_some();
                Store { path, entries, last, notice, existed: true, backup_due }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Store { path, entries: default_entries(), last: None, notice: None, existed: false, backup_due: false },
            Err(e) => Store { notice: Some(format!("cannot read {}: {e}", path.display())), path, entries: default_entries(), last: None, existed: false, backup_due: false },
        }
    }

    pub fn find(&self, name: &str) -> Option<usize> {
        self.entries.iter().position(|e| e.name == name)
    }

    /// The row to preselect: the last used command, else the first.
    pub fn preselect(&self) -> usize {
        self.last.as_deref().and_then(|n| self.find(n)).unwrap_or(0)
    }

    /// Err = what to tell the user. `editing` is the entry being edited (its own name is fine).
    pub fn validate(&self, name: &str, line: &str, editing: Option<usize>) -> Result<(String, String), String> {
        let (name, line) = (name.trim(), line.trim());
        if name.is_empty() {
            return Err("the name cannot be empty".into());
        }
        if line.is_empty() {
            return Err("the command cannot be empty".into());
        }
        if self.entries.iter().enumerate().any(|(i, e)| Some(i) != editing && e.name.eq_ignore_ascii_case(name)) {
            return Err(format!("there is already a command named {name:?}"));
        }
        Ok((name.to_string(), line.to_string()))
    }

    /// Add (editing = None) or replace an entry; returns its index. Saves.
    pub fn upsert(&mut self, editing: Option<usize>, name: String, line: String) -> usize {
        let at = match editing {
            Some(i) => {
                if self.last.as_deref() == Some(self.entries[i].name.as_str()) {
                    self.last = Some(name.clone());
                }
                self.entries[i] = Entry { name, line };
                i
            }
            None => {
                self.entries.push(Entry { name, line });
                self.entries.len() - 1
            }
        };
        self.save();
        at
    }

    pub fn remove(&mut self, i: usize) {
        let e = self.entries.remove(i);
        if self.last.as_deref() == Some(e.name.as_str()) {
            self.last = None;
        }
        self.save();
    }

    /// The command was run: remember it. A first run that picks the default entry writes nothing (it is what is preselected anyway).
    pub fn used(&mut self, i: usize) {
        let name = self.entries[i].name.clone();
        if self.last.as_deref() == Some(name.as_str()) || (!self.existed && i == 0) {
            return;
        }
        self.last = Some(name);
        self.save();
    }

    fn render(&self) -> String {
        let mut s = String::from("# master-agent: the start commands of the home screen (edit here or on the home screen)\n");
        if let Some(l) = &self.last {
            s += &format!("last = {}\n", quote(l));
        }
        for e in &self.entries {
            s += &format!("\n[[command]]\nname = {}\nline = {}\n", quote(&e.name), quote(&e.line));
        }
        s
    }

    fn save(&mut self) {
        if let Err(e) = self.write() {
            self.notice = Some(format!("cannot save {}: {e}", self.path.display()));
        } else {
            self.existed = true;
        }
    }

    fn write(&mut self) -> std::io::Result<()> {
        if let Some(dir) = self.path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir)?;
        }
        if self.backup_due {
            let mut bak = self.path.clone().into_os_string();
            bak.push(".bak");
            if std::fs::copy(&self.path, Path::new(&bak)).is_ok() {
                self.backup_due = false;
                self.notice = Some(format!("the old file was kept as {}", Path::new(&bak).display()));
            }
        }
        let mut tmp = self.path.clone().into_os_string();
        tmp.push(format!(".tmp{}", std::process::id()));
        let tmp = PathBuf::from(tmp);
        std::fs::write(&tmp, self.render())?;
        std::fs::set_permissions(&tmp, std::os::unix::fs::PermissionsExt::from_mode(0o600))?;
        std::fs::rename(&tmp, &self.path)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ma-commands-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d.join("commands.toml")
    }

    #[test]
    fn path_precedence_override_then_xdg_then_home_never_dot_claude() {
        let env = |pairs: &'static [(&'static str, &'static str)]| move |k: &str| pairs.iter().find(|(a, _)| *a == k).map(|(_, v)| v.to_string());
        assert_eq!(config_path(&env(&[("MASTER_AGENT_CONFIG", "/x/c.toml"), ("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/h")])), PathBuf::from("/x/c.toml"));
        assert_eq!(config_path(&env(&[("XDG_CONFIG_HOME", "/xdg"), ("HOME", "/h")])), PathBuf::from("/xdg/master-agent/commands.toml"));
        assert_eq!(config_path(&env(&[("XDG_CONFIG_HOME", ""), ("HOME", "/h")])), PathBuf::from("/h/.config/master-agent/commands.toml"));
        assert!(!config_path(&env(&[("HOME", "/h")])).to_string_lossy().contains(".claude"));
    }

    #[test]
    fn first_run_is_one_default_claude_and_nothing_is_written() {
        let p = tmp("first");
        let mut s = Store::load(p.clone());
        assert_eq!(s.entries, default_entries());
        assert_eq!(s.preselect(), 0);
        s.used(0); // running the preselected default changes nothing worth a file
        assert!(!p.exists());
        assert!(s.notice.is_none());
    }

    #[test]
    fn saved_commands_survive_a_restart_with_awkward_characters() {
        let p = tmp("roundtrip");
        let mut s = Store::load(p.clone());
        let i = s.upsert(None, "claude-sub".into(), "CLAUDE_CONFIG_DIR=~/.claude-sub claude --model 'a \"b\"' \\ x".into());
        s.used(i);
        let t = Store::load(p.clone());
        assert_eq!(t.entries, s.entries);
        assert_eq!(t.last.as_deref(), Some("claude-sub"));
        assert_eq!(t.preselect(), 1);
        assert!(t.notice.is_none(), "{:?}", t.notice);
        assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode_bits() & 0o777, 0o600);
    }

    trait ModeBits {
        fn mode_bits(&self) -> u32;
    }
    impl ModeBits for std::fs::Permissions {
        fn mode_bits(&self) -> u32 {
            std::os::unix::fs::PermissionsExt::mode(self)
        }
    }

    #[test]
    fn validation_rejects_empty_and_duplicate_names_but_allows_keeping_the_own_name() {
        let mut s = Store::load(tmp("validate"));
        s.upsert(None, "work".into(), "claude".into());
        assert!(s.validate("", "claude", None).unwrap_err().contains("name"));
        assert!(s.validate("  ", "claude", None).unwrap_err().contains("name"));
        assert!(s.validate("x", " ", None).unwrap_err().contains("command"));
        assert!(s.validate("Work", "claude", None).unwrap_err().contains("already"), "names are compared without case");
        assert!(s.validate("claude", "claude", Some(1)).unwrap_err().contains("already"), "renaming onto another entry");
        assert_eq!(s.validate(" work ", " cc ", Some(1)).unwrap(), ("work".into(), "cc".into()));
    }

    #[test]
    fn edit_delete_and_last_follow_the_entry() {
        let p = tmp("edit");
        let mut s = Store::load(p.clone());
        let i = s.upsert(None, "a".into(), "aa".into());
        s.used(i);
        s.upsert(Some(i), "b".into(), "bb".into());
        assert_eq!(s.last.as_deref(), Some("b"), "renaming the last used keeps it last");
        s.remove(i);
        assert_eq!(s.last, None);
        let t = Store::load(p);
        assert_eq!(t.entries, default_entries());
        s.remove(0);
        assert!(Store::load(s.path.clone()).entries.is_empty(), "an emptied list stays empty (the default is only for no file)");
    }

    #[test]
    fn garbage_and_unknown_keys_do_not_crash_keep_what_is_valid_and_are_backed_up_before_the_first_save() {
        let p = tmp("garbage");
        std::fs::write(&p, "last = \"b\"\nweird = 3\n[[command]]\nname = \"a\"\nline = \"aa\"\nextra = \"x\"\n[[command]]\nname = \"b\"\n\x01\x02 not toml at all\n[other]\nx = 1\n[[command]]\nname = \"a\"\nline = \"dup\"\n[[command]]\nname = \"c\"\nline = \"cc\" # trailing comment\n").unwrap();
        let mut s = Store::load(p.clone());
        assert_eq!(s.entries.iter().map(|e| (e.name.as_str(), e.line.as_str())).collect::<Vec<_>>(), [("a", "aa"), ("c", "cc")]);
        assert!(s.notice.as_deref().unwrap().contains("ignored"), "{:?}", s.notice);
        assert_eq!(s.preselect(), 0, "last names an entry that is not there: the first");
        let before = std::fs::read_to_string(&p).unwrap();
        s.upsert(None, "d".into(), "dd".into());
        assert_eq!(std::fs::read_to_string(p.with_extension("toml.bak")).unwrap(), before, "the old file is kept");
        assert_eq!(Store::load(p).entries.len(), 3);
        // binary junk and a directory in place of the file
        let q = tmp("binary");
        std::fs::write(&q, [0xff, 0xfe, 0, 1, 2, b'=', b'\n', b'[']).unwrap();
        assert!(Store::load(q).notice.is_some());
        let d = tmp("isdir");
        std::fs::create_dir(&d).unwrap();
        let s = Store::load(d);
        assert!(s.notice.as_deref().unwrap().contains("cannot read") && s.entries == default_entries());
    }
}
