//! The one redaction of worker text (bridge-inbox.py `redact`, ported pattern by pattern). Best effort: blank out what looks
//! like a key, token or password. Python's `$` (no MULTILINE) also matches before a final newline: `END` is that.
use fancy_regex::{Captures, Regex};
use std::sync::OnceLock;

const END: &str = r"(?=\n?\z)";

enum Rep {
    Fixed(&'static str),
    /// keep the groups before the secret (1, or 1 and 2), then [redacted]
    Keep(usize),
}

fn patterns() -> &'static Vec<(Regex, Rep)> {
    static P: OnceLock<Vec<(Regex, Rep)>> = OnceLock::new();
    P.get_or_init(|| {
        let raw: Vec<(String, Rep)> = vec![
            (format!(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY-----.*?(?:-----END [A-Z ]*PRIVATE KEY-----|{END})"), Rep::Fixed("[redacted]")),
            (
                r"(?i)((?<![a-z0-9])\w*(?:pass(?:word|wd)?|pwd|token|secret|api[_-]?key|access[_-]?key|credentials?)\w*)(\s*[:=]\s*|\s+is\s+)\S+"
                    .into(),
                Rep::Keep(2),
            ),
            (r"(?i)\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=-]{8,}".into(), Rep::Keep(2)),
            (r#"(?i)(\bauthorization\s*[:=]\s*)(?:(?:bearer|basic|token|digest)\s+)?[^\s"']+"#.into(), Rep::Keep(1)),
            (
                r#"(?i)(--?[\w-]*(?:token|secret|pass(?:word|wd)?|api[_-]?key|auth)[\w-]*)(\s+)(?!-)[^\s"']+"#.into(),
                Rep::Keep(2),
            ),
            (r#"(?i)((?:\s|^)(?:-u|--user))(\s+)[^\s:]+:[^\s"']+"#.into(), Rep::Keep(2)),
            (r"(://[^:/@\s]+:)[^@\s]+@".into(), Rep::Keep(1)), // user:password@host in a URL (the @ is put back below)
            (r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})".into(), Rep::Fixed("[redacted]")),
            (r"\bsk-[A-Za-z0-9_-]{16,}".into(), Rep::Fixed("[redacted]")),
            (r"\bxox[abpr]-[A-Za-z0-9-]{10,}".into(), Rep::Fixed("[redacted]")),
            (r"\bAKIA[0-9A-Z]{16}\b".into(), Rep::Fixed("[redacted]")),
            (r"\b[0-9a-fA-F]{32,}\b".into(), Rep::Fixed("[redacted]")),
            (
                r"(?<![A-Za-z0-9+=_-])(?=[A-Za-z0-9+=_-]*[0-9])(?=[A-Za-z0-9+=_-]*[a-z])(?=[A-Za-z0-9+=_-]*[A-Z])[A-Za-z0-9+=_-]{32,}".into(),
                Rep::Fixed("[redacted]"),
            ),
        ];
        raw.into_iter().map(|(p, r)| (Regex::new(&p).unwrap_or_else(|e| panic!("redact pattern {p}: {e}")), r)).collect()
    })
}

pub fn redact(text: &str) -> String {
    let mut text = text.to_string();
    for (i, (re, rep)) in patterns().iter().enumerate() {
        text = re
            .replace_all(&text, |c: &Captures| match rep {
                Rep::Fixed(s) => s.to_string(),
                Rep::Keep(n) => {
                    let mut s = String::new();
                    for g in 1..=*n {
                        s.push_str(c.get(g).map_or("", |m| m.as_str()));
                    }
                    s.push_str("[redacted]");
                    if i == 6 {
                        s.push('@');
                    }
                    s
                }
            })
            .into_owned();
    }
    text
}
