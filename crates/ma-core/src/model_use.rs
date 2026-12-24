//! Which model and effort a pane's claude is on, read from that session's transcript and nothing else (the status line is the
//! user's, and is left alone). Two things in it say so: each answer names the model and effort it was made with, and `/model` and
//! `/effort` write down what they set. A claude that has said neither is on nothing we know of.
use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const EFFORTS: [&str; 5] = crate::picker::EFFORTS;

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    /// empty when only a command named it
    pub id: String,
    pub name: String,
    pub effort: Option<String>,
}

impl Model {
    pub fn json(&self) -> Value {
        let mut v = json!({"id": self.id, "name": self.name});
        if let Some(e) = &self.effort {
            v["effort"] = e.clone().into();
        }
        v
    }

    fn pair(&self) -> (String, Option<String>) {
        (self.id.clone(), self.effort.clone())
    }
}

/// What the transcript of one claude has said so far; [`Tracker::read`] reads what was added.
#[derive(Default)]
pub struct Tracker {
    path: Option<PathBuf>,
    offset: u64,
    /// records older than this were not written by this claude in this session
    since_ms: u64,
    read_ms: u64,
    /// this claude took up the session it was started with: its model is that of the last answer
    restore: bool,
    now: Option<Model>,
    /// what it was on before the last command: an answer that was already on its way still says so
    stale: Option<(String, Option<String>)>,
}

impl Tracker {
    /// `born_ms`: when this claude started. `resumed`: the session it was told to resume without being told a model.
    pub fn read(&mut self, path: &Path, born_ms: impl FnOnce() -> u64, resumed: Option<&str>) -> Option<&Model> {
        if self.path.as_deref() != Some(path) {
            match self.path.replace(path.to_path_buf()) {
                None => {
                    self.since_ms = born_ms();
                    self.restore = resumed.is_some_and(|id| path.file_stem().is_some_and(|s| s == id));
                }
                // the same claude went on in another file (`/clear`, `/resume`): it keeps its model, and only what it writes
                // from here on counts
                Some(_) => (self.since_ms, self.restore) = (self.read_ms, false),
            }
            self.offset = 0;
        }
        self.read_ms = unix_ms();
        let Ok(mut file) = std::fs::File::open(path) else { return self.now.as_ref() };
        if file.metadata().is_ok_and(|m| m.len() < self.offset) {
            self.offset = 0;
        }
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return self.now.as_ref();
        }
        let mut lines = BufReader::new(file);
        let mut line = String::new();
        loop {
            line.clear();
            match lines.read_line(&mut line) {
                // a line still being written is read when it is whole
                Ok(n) if n > 0 && line.ends_with('\n') => self.offset += n as u64,
                _ => break,
            }
            if ["\"assistant\"", "<local-command-stdout>", "\"human\""].iter().any(|k| line.contains(k)) {
                if let Ok(record) = serde_json::from_str(&line) {
                    self.apply(&record);
                }
            }
        }
        self.now.as_ref()
    }

    /// The window has just set this through claude's menu: shown at once, and the transcript has the last word.
    pub fn chose(&mut self, model: Model) {
        self.set(model);
    }

    fn set(&mut self, model: Model) {
        if let Some(old) = self.now.as_ref().filter(|old| old.pair() != model.pair()) {
            self.stale = Some(old.pair());
        }
        self.now = Some(model);
    }

    fn apply(&mut self, r: &Value) {
        let old = r["timestamp"].as_str().and_then(millis).is_none_or(|t| t < self.since_ms);
        match r["type"].as_str() {
            Some("assistant") if r["isSidechain"] != true && r["isApiErrorMessage"] != true => {
                // "<synthetic>": claude code's own words, made by no model
                let Some(id) = r["message"]["model"].as_str().filter(|m| !m.is_empty() && !m.starts_with('<')) else { return };
                let name = name_of(id).unwrap_or_else(|| id.to_string());
                let effort = r["effort"].as_str().map(String::from);
                if old {
                    // a resumed claude takes up the model of the session, not its effort
                    if self.restore {
                        self.now = Some(Model { id: id.into(), name, effort: None });
                    }
                } else if self.stale.as_ref() != Some(&(id.to_string(), effort.clone())) {
                    self.stale = None;
                    self.now = Some(Model { id: id.into(), name, effort });
                }
            }
            Some("user") if !old && r["origin"]["kind"] == "human" => self.stale = None,
            Some("user") if !old && r.get("origin").is_none() => self.command(r["message"]["content"].as_str().unwrap_or("")),
            Some("system") if !old && r["subtype"] == "local_command" => self.command(r["content"].as_str().unwrap_or("")),
            _ => {}
        }
    }

    fn command(&mut self, content: &str) {
        let Some(said) = content.strip_prefix("<local-command-stdout>") else { return };
        let said = plain(said.split("</local-command-stdout>").next().unwrap_or(said));
        let effort_in = |s: &str| EFFORTS.iter().find(|e| s.split(|c: char| !c.is_ascii_alphanumeric()).next() == Some(**e)).map(|e| e.to_string());
        if let Some(rest) = said.strip_prefix("Set model to ") {
            let end = [" for this session", " and saved", " with ", " ("].iter().filter_map(|m| rest.find(m)).min().unwrap_or(rest.len());
            let name = rest[..end].trim().to_string();
            if name.is_empty() {
                return;
            }
            let same = self.now.as_ref().filter(|m| m.name == name);
            let effort = rest[end..].split_once("with ").and_then(|(_, e)| effort_in(e)).or_else(|| same.and_then(|m| m.effort.clone()));
            let id = same.map(|m| m.id.clone()).unwrap_or_default();
            self.set(Model { id, name, effort });
        } else if let Some(model) = self.now.clone() {
            if let Some(rest) = said.strip_prefix("Set effort level to ") {
                if let Some(e) = effort_in(rest) {
                    self.set(Model { effort: Some(e), ..model });
                }
            } else if said.starts_with("Effort level set to auto") {
                self.set(Model { effort: None, ..model });
            }
        }
    }
}

/// Text without the colours and the backticks claude puts around names.
fn plain(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\u{1b}' => {
                let _ = chars.by_ref().find(|c| c.is_ascii_alphabetic());
            }
            '`' => {}
            c => out.push(c),
        }
    }
    out.trim().to_string()
}

/// "claude-haiku-4-5-20251001" is "Haiku 4.5", as claude calls it; `None` for an id of another shape.
pub fn name_of(id: &str) -> Option<String> {
    let mut parts = id.split('[').next()?.strip_prefix("claude-")?.split('-');
    let family = parts.next().filter(|f| !f.is_empty() && f.bytes().all(|b| b.is_ascii_lowercase()))?;
    let mut version: Vec<&str> = parts.collect();
    if version.last().is_some_and(|d| d.len() == 8) {
        version.pop();
    }
    if version.is_empty() || !version.iter().all(|v| (1..=2).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_digit())) {
        return None;
    }
    Some(format!("{}{} {}", family[..1].to_ascii_uppercase(), &family[1..], version.join(".")))
}

/// The session a claude was started to resume, when nothing it was started with names a model.
pub fn resumed_session<'a>(argv: &'a [String], env: &std::collections::BTreeMap<String, String>) -> Option<&'a str> {
    if env.get("ANTHROPIC_MODEL").is_some_and(|m| !m.is_empty()) || argv.iter().any(|a| a == "--model" || a.starts_with("--model=")) {
        return None;
    }
    let at = argv.iter().position(|a| a == "--resume" || a == "-r")?;
    argv.get(at + 1).map(String::as_str).filter(|id| !id.starts_with('-'))
}

/// When the process `pid` started, to the second and early rather than late; now, when the system will not say.
pub fn born_ms(pid: u32) -> u64 {
    let age = std::process::Command::new("ps").args(["-o", "etime=", "-p", &pid.to_string()]).output().ok();
    let secs = age.and_then(|o| seconds(String::from_utf8_lossy(&o.stdout).trim())).unwrap_or(0);
    unix_ms().saturating_sub((secs + 1) * 1000)
}

/// `ps`'s "[[days-]hours:]minutes:seconds".
fn seconds(etime: &str) -> Option<u64> {
    let (days, clock) = etime.split_once('-').map_or((Some(0), etime), |(d, c)| (d.parse::<u64>().ok(), c));
    let clock = clock.split(':').try_fold(0u64, |all, part| Some(all * 60 + part.parse::<u64>().ok()?))?;
    Some(days? * 86_400 + clock)
}

pub(crate) fn unix_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_millis() as u64)
}

/// "2026-12-24T10:09:09.814Z", as the transcript writes its times.
fn millis(at: &str) -> Option<u64> {
    let n = |from: usize, to: usize| at.get(from..to)?.parse::<u64>().ok();
    let (y, m, d) = (n(0, 4)?, n(5, 7)?, n(8, 10)?);
    // days since 1970, with the year counted from March so that the leap day ends it
    let y = y.checked_sub(u64::from(m <= 2))?;
    let day_of_year = (153 * ((m + 9) % 12) + 2) / 5 + d.checked_sub(1)?;
    let days = (y * 365 + y / 4 - y / 100 + y / 400 + day_of_year).checked_sub(719_468)?;
    Some(((days * 86_400 + n(11, 13)? * 3600 + n(14, 16)? * 60 + n(17, 19)?) * 1000) + n(20, 23).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    const BORN: &str = "2026-06-01T00:00:00.000Z";
    const BEFORE: &str = "2000-01-01T00:00:00.000Z";
    const AFTER: &str = "2099-01-01T00:00:00.000Z";

    fn answer(at: &str, model: &str, effort: Option<&str>) -> Value {
        let mut r = json!({"type": "assistant", "isSidechain": false, "timestamp": at, "message": {"role": "assistant", "model": model, "content": []}});
        if let Some(e) = effort {
            (r["effort"], r["perTurnEffort"]) = (e.into(), e.into());
        }
        r
    }

    fn said(at: &str, text: &str) -> Value {
        json!({"type": "user", "rowSource": "local", "timestamp": at, "message": {"role": "user", "content": format!("<local-command-stdout>{text}</local-command-stdout>")}})
    }

    fn asked(at: &str) -> Value {
        json!({"type": "user", "origin": {"kind": "human"}, "timestamp": at, "message": {"role": "user", "content": "go on"}})
    }

    struct File(PathBuf, Tracker);

    impl File {
        fn new(name: &str) -> File {
            let path = std::env::temp_dir().join(format!("ma-model-use-{}-{name}.jsonl", std::process::id()));
            let _ = std::fs::remove_file(&path);
            File(path, Tracker::default())
        }

        fn add(&mut self, records: &[Value]) -> Option<(String, Option<String>)> {
            let mut f = std::fs::OpenOptions::new().create(true).append(true).open(&self.0).unwrap();
            records.iter().for_each(|r| writeln!(f, "{r}").unwrap());
            self.read(None)
        }

        fn read(&mut self, resumed: Option<&str>) -> Option<(String, Option<String>)> {
            self.1.read(&self.0, || millis(BORN).unwrap(), resumed).map(|m| (m.name.clone(), m.effort.clone()))
        }
    }

    fn on(name: &str, effort: Option<&str>) -> Option<(String, Option<String>)> {
        Some((name.into(), effort.map(String::from)))
    }

    #[test]
    fn answers_say_the_model_and_effort_and_claude_codes_own_words_do_not() {
        let mut f = File::new("answers");
        assert_eq!(f.add(&[asked(AFTER)]), None, "no answer yet: nothing");
        assert_eq!(f.add(&[answer(AFTER, "<synthetic>", None)]), None);
        assert_eq!(f.add(&[answer(AFTER, "claude-sonnet-5-6", Some("high"))]), on("Sonnet 5.6", Some("high")));
        let mut side = answer(AFTER, "claude-opus-5-6", Some("max"));
        side["isSidechain"] = true.into();
        assert_eq!(f.add(&[side, answer(AFTER, "<synthetic>", None)]), on("Sonnet 5.6", Some("high")));
        assert_eq!(f.add(&[answer(AFTER, "claude-haiku-4-5-20251001", None)]), on("Haiku 4.5", None));
        // half a line is not read until it is whole
        let whole = answer(AFTER, "claude-fable-5-2", Some("low")).to_string();
        std::fs::OpenOptions::new().append(true).open(&f.0).unwrap().write_all(&whole.as_bytes()[..40]).unwrap();
        assert_eq!(f.read(None), on("Haiku 4.5", None));
        std::fs::OpenOptions::new().append(true).open(&f.0).unwrap().write_all(format!("{}\n", &whole[40..]).as_bytes()).unwrap();
        assert_eq!(f.read(None), on("Fable 5.2", Some("low")));
    }

    #[test]
    fn model_and_effort_commands_count_at_once_and_an_answer_on_its_way_does_not_undo_them() {
        let mut f = File::new("commands");
        f.add(&[answer(AFTER, "claude-sonnet-5-6", Some("high"))]);
        // the menu names the effort only when it was changed there
        assert_eq!(f.add(&[said(AFTER, "Set model to `Sonnet 5.6` for this session only")]), on("Sonnet 5.6", Some("high")));
        assert_eq!(f.add(&[said(AFTER, "Set model to `Opus 5.6` for this session only with `low` effort")]), on("Opus 5.6", Some("low")));
        assert_eq!(f.add(&[answer(AFTER, "claude-sonnet-5-6", Some("high"))]), on("Opus 5.6", Some("low")), "asked for before the switch");
        assert_eq!(f.add(&[answer(AFTER, "claude-opus-5-6", Some("low"))]), on("Opus 5.6", Some("low")));
        assert_eq!(f.add(&[said(AFTER, "Set model to \u{1b}[1mHaiku 5.5\u{1b}[22m and saved as your default for new sessions")]), on("Haiku 5.5", None), "another model, effort not said: unknown");
        assert_eq!(f.add(&[said(AFTER, "Set effort level to xhigh (saved as your default for new sessions): more")]), on("Haiku 5.5", Some("xhigh")));
        assert_eq!(f.add(&[said(AFTER, "Effort level set to auto")]), on("Haiku 5.5", None));
        let kept = json!({"type": "system", "subtype": "local_command", "timestamp": AFTER, "content": "<local-command-stdout>Kept model as `Haiku 5.5`</local-command-stdout>"});
        assert_eq!(f.add(&[kept]), on("Haiku 5.5", None));
        // the next prompt ends the wait for old answers: what it says then is so
        assert_eq!(f.add(&[asked(AFTER), answer(AFTER, "claude-opus-5-6", Some("low"))]), on("Opus 5.6", Some("low")));
        // words a person typed are not claude's
        let mut typed = asked(AFTER);
        typed["message"]["content"] = "<local-command-stdout>Set model to `Haiku 5.5`</local-command-stdout>".into();
        assert_eq!(f.add(&[typed]), on("Opus 5.6", Some("low")));
    }

    #[test]
    fn a_resumed_claude_takes_up_the_last_answers_model_and_not_what_was_set_after_it() {
        let old = [answer(BEFORE, "claude-haiku-4-5-20251001", None), answer(BEFORE, "claude-sonnet-5-6", Some("high")), said(BEFORE, "Set model to `Opus 5.6` for this session only")];
        let mut f = File::new("resumed");
        let id = f.0.file_stem().unwrap().to_string_lossy().into_owned();
        assert_eq!(f.add(&old), None, "a claude that was not told to resume it has said nothing");
        f.1 = Tracker::default();
        assert_eq!(f.read(Some("another")), None);
        f.1 = Tracker::default();
        assert_eq!(f.read(Some(&id)), on("Sonnet 5.6", None));
        assert_eq!(f.add(&[answer(AFTER, "claude-sonnet-5-6", Some("medium"))]), on("Sonnet 5.6", Some("medium")));
        // started with a model of its own, claude is on that one
        let argv = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let env = Default::default();
        assert_eq!(resumed_session(&argv(&["claude", "--resume", "abc", "--settings", "{}"]), &env), Some("abc"));
        assert_eq!(resumed_session(&argv(&["claude", "--resume", "abc", "--model", "opus"]), &env), None);
        assert_eq!(resumed_session(&argv(&["claude", "--session-id", "abc"]), &env), None);
    }

    #[test]
    fn clear_and_resume_inside_claude_keep_the_model_until_something_new_says_otherwise() {
        let mut first = File::new("clear-1");
        first.add(&[answer(AFTER, "claude-opus-5-6", Some("high"))]);
        let cleared = File::new("clear-2");
        std::fs::write(&cleared.0, "").unwrap();
        first.0 = cleared.0.clone();
        assert_eq!(first.read(None), on("Opus 5.6", Some("high")), "/clear: claude is on the same model");
        // /resume into an older session: its old answers are not what claude runs now
        let other = File::new("clear-3");
        std::fs::write(&other.0, format!("{}\n", answer(BEFORE, "claude-haiku-5-5", Some("low")))).unwrap();
        first.0 = other.0.clone();
        assert_eq!(first.read(None), on("Opus 5.6", Some("high")));
        assert_eq!(first.add(&[answer(AFTER, "claude-sonnet-5-6", Some("low"))]), on("Sonnet 5.6", Some("low")));
    }

    #[test]
    fn times_ages_and_names() {
        assert_eq!(millis("1970-01-01T00:00:01.500Z"), Some(1500));
        assert_eq!(millis("2026-12-24T10:09:09.814Z"), Some(1_798_106_949_814));
        assert_eq!(millis("2024-03-01T00:00:00.000Z"), Some(1_709_251_200_000));
        assert_eq!((seconds("00:07"), seconds("02:03:04"), seconds("1-00:00:01"), seconds("")), (Some(7), Some(7384), Some(86_401), None));
        assert_eq!(name_of("claude-opus-5-6[1m]").as_deref(), Some("Opus 5.6"));
        assert_eq!(name_of("claude-sonnet-5").as_deref(), Some("Sonnet 5"));
        assert_eq!(name_of("us.anthropic.claude-x"), None);
        assert_eq!(name_of("claude-3-5-sonnet-20241022"), None);
    }
}
