//! Redaction of secret-looking text: every tool output and every event text goes through [`redact`].
//!
//! The first block of rules is the master-agent skill's (bridge-inbox.py `SECRETS`), rule for rule and in the same order, so the
//! output is byte-equal to the skill's on its cases ([`redact_skill`]; the differential test runs the Python function). Python's
//! look-around is rewritten for the `regex` crate (prefix group, run predicate); the replacement text is the same.
//! [`redact`] adds rules the skill lacks: GitLab/npm/Stripe/Google keys, JWTs, PGP key blocks and the bare body lines of a PEM or
//! .p8 key whose header scrolled out of view.
use ma_proto::tool::{CallCtx, HookReply, ToolLayer, ToolOut};
use regex::{Captures, Regex};
use serde_json::Value;
use std::sync::OnceLock;

pub const REDACTED: &str = "[redacted]";
/// Event text (STOPPED / USER_MSG / QUESTION) is redacted whole, then cut to this many characters: the cut never hides a secret.
pub const EVENT_TEXT_CHARS: usize = 300;

struct Rules {
    pem: Regex,
    assignments: Vec<(Regex, &'static str)>,
    long_mixed: Regex,
    extra: Vec<(Regex, &'static str)>,
    pem_body_line: Regex,
}

fn re(p: &str) -> Regex {
    Regex::new(p).unwrap_or_else(|e| panic!("redact rule {p}: {e}"))
}

fn rules() -> &'static Rules {
    static R: OnceLock<Rules> = OnceLock::new();
    R.get_or_init(|| Rules {
        // a private key block, also one that is cut off (no END line: everything after BEGIN goes)
        pem: re(r"(?s)-----BEGIN [A-Z ]*PRIVATE KEY[A-Z ]*-----.*?(?:-----END [A-Z ]*PRIVATE KEY[A-Z ]*-----|\z)"),
        assignments: vec![
            // name = value, name: value, "my password is value"; also DB_PASSWORD=, GITHUB_TOKEN=, AWS_SECRET_ACCESS_KEY=
            // (python: (?<![a-z0-9]) before the name; here the char before is a captured prefix)
            (
                re(r"(?i)(^|[^A-Za-z0-9])(\w*(?:pass(?:word|wd)?|pwd|token|secret|api[_-]?key|access[_-]?key|credentials?)\w*)(\s*[:=]\s*|\s+is\s+)\S+"),
                "${1}${2}${3}[redacted]",
            ),
            (re(r"(?i)\b(bearer|basic)(\s+)[A-Za-z0-9._~+/=-]{8,}"), "${1}${2}[redacted]"),
            // an HTTP auth header whatever its scheme, and a flag that names a secret with its value after a space
            (re(r#"(?i)(\bauthorization\s*[:=]\s*)(?:(?:bearer|basic|token|digest)\s+)?[^\s"']+"#), "${1}[redacted]"),
            // python: (?!-)[^\s"']+  ->  the first char is not '-'
            (re(r#"(?i)(--?[\w-]*(?:token|secret|pass(?:word|wd)?|api[_-]?key|auth)[\w-]*)(\s+)[^\s"'-][^\s"']*"#), "${1}${2}[redacted]"),
            (re(r#"(?i)((?:\s|^)(?:-u|--user))(\s+)[^\s:]+:[^\s"']+"#), "${1}${2}[redacted]"),
            (re(r"(://[^:/@\s]+:)[^@\s]+@"), "${1}[redacted]@"), // user:password@host in a URL
            (re(r"\b(?:gh[pousr]_[A-Za-z0-9]{20,}|github_pat_[A-Za-z0-9_]{20,})"), REDACTED),
            (re(r"\bsk-[A-Za-z0-9_-]{16,}"), REDACTED),
            (re(r"\bxox[abpr]-[A-Za-z0-9-]{10,}"), REDACTED),
            (re(r"\bAKIA[0-9A-Z]{16}\b"), REDACTED),
            (re(r"\b[0-9a-fA-F]{32,}\b"), REDACTED),
        ],
        // runs of the base64-like alphabet; kept only when the run holds a digit, a lower and an upper case letter ('/' is not in
        // the alphabet, so paths stay readable). A regex match is a maximal run, which is what python's look-behind guaranteed.
        long_mixed: re(r"[A-Za-z0-9+=_-]{32,}"),
        extra: vec![
            (re(r"\bglpat-[A-Za-z0-9_-]{20,}"), REDACTED),
            (re(r"\bnpm_[A-Za-z0-9]{36}\b"), REDACTED),
            (re(r"\b[spr]k_(?:live|test)_[A-Za-z0-9]{10,}"), REDACTED),
            (re(r"\bAIza[0-9A-Za-z_-]{35}"), REDACTED),
            (re(r"\beyJ[A-Za-z0-9_-]{8,}\.[A-Za-z0-9_-]{4,}\.[A-Za-z0-9_-]*"), REDACTED),
            (re(r"(?s)-----BEGIN PGP PRIVATE KEY BLOCK-----.*?(?:-----END PGP PRIVATE KEY BLOCK-----|\z)"), REDACTED),
        ],
        pem_body_line: re(r"(?m)^[ \t]*[A-Za-z0-9+/]{40,}={0,2}[ \t]*$"),
    })
}

/// The skill's `redact`, nothing more.
pub fn redact_skill(text: &str) -> String {
    let r = rules();
    let mut t = r
        .pem
        .replace_all(text, |c: &Captures| {
            let m = &c[0];
            // python's `$` also stops before a final newline: an unterminated block keeps that newline
            if m.ends_with('\n') && !m.contains("-----END") {
                format!("{REDACTED}\n")
            } else {
                REDACTED.to_string()
            }
        })
        .into_owned();
    for (rx, with) in &r.assignments {
        t = rx.replace_all(&t, *with).into_owned();
    }
    t = r
        .long_mixed
        .replace_all(&t, |c: &Captures| {
            let run = &c[0];
            let (d, lo, up) = (run.bytes().any(|b| b.is_ascii_digit()), run.bytes().any(|b| b.is_ascii_lowercase()), run.bytes().any(|b| b.is_ascii_uppercase()));
            if d && lo && up {
                REDACTED.to_string()
            } else {
                run.to_string()
            }
        })
        .into_owned();
    t
}

/// Best effort: blank out what looks like a key, token, password, Authorization header or private key.
pub fn redact(text: &str) -> String {
    let r = rules();
    // bare body lines of a key (the BEGIN line is not in view): a line of >= 40 base64 chars with all three kinds of character that is
    // not a path (a path starts with '/'). First: the skill's long-run rule would leave the tail after a '/' of the line.
    let t = r
        .pem_body_line
        .replace_all(text, |c: &Captures| {
            let line = c[0].trim();
            let mixed = line.bytes().any(|b| b.is_ascii_digit()) && line.bytes().any(|b| b.is_ascii_lowercase()) && line.bytes().any(|b| b.is_ascii_uppercase());
            if mixed && !line.starts_with('/') {
                REDACTED.to_string()
            } else {
                c[0].to_string()
            }
        })
        .into_owned();
    let mut t = redact_skill(&t);
    for (rx, with) in &r.extra {
        t = rx.replace_all(&t, *with).into_owned();
    }
    t
}

/// The skill's `one_line`: whitespace runs become one space, cut to `limit` characters.
pub fn one_line(text: &str, limit: usize) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(limit).collect()
}

/// An event text: one line, redacted whole, then cut to `chars` (the last one is "…" when it was cut). `EVENT_TEXT_CHARS` for events.
pub fn excerpt(text: &str, chars: usize) -> String {
    let t = redact(&one_line(text, 4 * chars));
    if t.chars().count() <= chars {
        t
    } else {
        let mut cut: String = t.chars().take(chars.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

/// A tool layer whose every answer is redacted. `skip` names tools whose output is the user's own notes (editing needs the real text).
pub struct Redacting<L> {
    inner: L,
    skip: Vec<&'static str>,
}

impl<L> Redacting<L> {
    pub fn new(inner: L) -> Self {
        Redacting { inner, skip: vec![] }
    }
    pub fn skip(mut self, tools: &[&'static str]) -> Self {
        self.skip.extend_from_slice(tools);
        self
    }
}

impl<L: ToolLayer> ToolLayer for Redacting<L> {
    fn call(&self, ctx: &CallCtx, name: &str, args: &Value) -> ToolOut {
        let mut out = self.inner.call(ctx, name, args);
        if !self.skip.contains(&name) {
            out.text = redact(&out.text);
        }
        out
    }

    fn on_hook(&self, ctx: &CallCtx, event: &str, payload: &Value) -> Option<HookReply> {
        self.inner.on_hook(ctx, event, payload)
    }
}
