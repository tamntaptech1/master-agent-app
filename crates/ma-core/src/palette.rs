//! The outer terminal's colours (default foreground / background / cursor and the 256-entry palette), asked once at start so the
//! child's OSC 10 / 11 / 12 / 4 queries are answered with what the user's terminal really has (claude's "auto" theme reads OSC 11).
//! Values are kept as the terminal wrote them ("rgb:RRRR/GGGG/BBBB"); what the terminal did not tell is never invented.
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TermColors {
    pub fg: Option<String>,
    pub bg: Option<String>,
    pub cursor: Option<String>,
    pub idx: BTreeMap<u8, String>,
}

/// What to write to the real terminal: OSC 10, 11, 12, OSC 4 for the 16 theme colours, then DA1 (every terminal answers it, after
/// the colour answers it has: so its reply marks the end). Entries 16-255 are not asked: they are the fixed xterm cube and gray
/// ramp in practice, and 240 more queries would overflow a pty's input buffer with the answers.
pub fn probe_query() -> Vec<u8> {
    let mut q = String::from("\x1b]10;?\x1b\\\x1b]11;?\x1b\\\x1b]12;?\x1b\\");
    for i in 0..16u8 {
        q.push_str(&format!("\x1b]4;{i};?\x1b\\"));
    }
    q.push_str("\x1b[c");
    q.into_bytes()
}

fn valid(v: &str) -> bool {
    v.starts_with("rgb:") && v.len() <= 40 && v[4..].chars().all(|c| c.is_ascii_hexdigit() || c == '/')
}

/// One complete OSC / CSI sequence at the start of b: (body without the introducer and terminator, terminator is BEL, length).
fn next_seq(b: &[u8]) -> Option<(&[u8], bool, usize)> {
    if b.len() < 2 || b[0] != 0x1b {
        return None;
    }
    match b[1] {
        b']' => {
            for j in 2..b.len() {
                if b[j] == 7 {
                    return Some((&b[2..j], true, j + 1));
                }
                if b[j] == 0x1b && b.get(j + 1) == Some(&b'\\') {
                    return Some((&b[2..j], false, j + 2));
                }
            }
            None
        }
        b'[' => (2..b.len()).find(|&j| (0x40..=0x7e).contains(&b[j])).map(|j| (&b[1..=j], false, j + 1)),
        _ => Some((&b[1..2], false, 2)),
    }
}

/// xterm's 256-colour palette above the 16 theme colours: 6x6x6 cube (16-231) and 24 grays (232-255).
fn standard_256(i: u8) -> (u8, u8, u8) {
    if i >= 232 {
        let g = 8 + 10 * (i - 232);
        return (g, g, g);
    }
    let f = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
    let n = i - 16;
    (f(n / 36), f(n / 6 % 6), f(n % 6))
}

impl TermColors {
    pub fn is_empty(&self) -> bool {
        self.fg.is_none() && self.bg.is_none() && self.cursor.is_none() && self.idx.is_empty()
    }

    /// Take in every colour answer found in bytes (anything else is skipped). True once a DA1 answer (CSI ? ... c) was seen.
    pub fn absorb(&mut self, bytes: &[u8]) -> bool {
        let mut done = false;
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != 0x1b {
                i += 1;
                continue;
            }
            let Some((body, _, len)) = next_seq(&bytes[i..]) else { break };
            let text = String::from_utf8_lossy(body);
            if bytes[i + 1] == b'[' {
                done |= text.starts_with("[?") && text.ends_with('c');
            } else if bytes[i + 1] == b']' {
                let mut parts = text.split(';');
                match parts.next() {
                    Some("10") => self.fg = parts.next().filter(|v| valid(v)).map(String::from).or(self.fg.take()),
                    Some("11") => self.bg = parts.next().filter(|v| valid(v)).map(String::from).or(self.bg.take()),
                    Some("12") => self.cursor = parts.next().filter(|v| valid(v)).map(String::from).or(self.cursor.take()),
                    Some("4") => {
                        while let (Some(n), Some(v)) = (parts.next(), parts.next()) {
                            if let (Ok(n), true) = (n.parse::<u8>(), valid(v)) {
                                self.idx.insert(n, v.to_string());
                            }
                        }
                    }
                    _ => {}
                }
            }
            i += len;
        }
        done
    }

    /// The answer to the OSC query with this body (e.g. "11;?" or "4;1;?;7;?"); None when it is no colour query or nothing is known.
    /// bel: the query ended with BEL, so does the answer (like a real terminal).
    pub fn answer(&self, body: &str, bel: bool) -> Option<Vec<u8>> {
        let st = if bel { "\x07" } else { "\x1b\\" };
        let mut parts = body.split(';');
        let out = match parts.next()? {
            k @ ("10" | "11" | "12") => {
                if parts.next()? != "?" {
                    return None;
                }
                let v = match k {
                    "10" => &self.fg,
                    "11" => &self.bg,
                    _ => &self.cursor,
                };
                format!("\x1b]{k};{}{st}", v.as_ref()?)
            }
            "4" => {
                let mut out = String::new();
                while let (Some(n), Some(q)) = (parts.next(), parts.next()) {
                    if q != "?" {
                        continue;
                    }
                    let Ok(k) = n.parse::<u8>() else { continue };
                    // the terminal answered the theme colours, so it answers OSC 4: 16-255 are the standard cube / gray ramp
                    let v = match self.idx.get(&k) {
                        Some(v) => v.clone(),
                        None if k >= 16 && !self.idx.is_empty() => {
                            let (r, g, b) = standard_256(k);
                            format!("rgb:{0:02x}{0:02x}/{1:02x}{1:02x}/{2:02x}{2:02x}", r, g, b)
                        }
                        None => continue,
                    };
                    out.push_str(&format!("\x1b]4;{n};{v}{st}"));
                }
                out
            }
            _ => return None,
        };
        (!out.is_empty()).then(|| out.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absorbs_the_terminals_answers_and_stops_at_da1() {
        let mut c = TermColors::default();
        let done = c.absorb(b"\x1b]10;rgb:1111/2222/3333\x1b\\\x1b]11;rgb:fafa/f0f0/e6e6\x07\x1b]4;1;rgb:aaaa/0000/0000\x1b\\junk\x1b]4;300;rgb:0/0/0\x07\x1b]12;nonsense\x07");
        assert!(!done);
        assert_eq!((c.fg.as_deref(), c.bg.as_deref(), c.cursor.as_deref()), (Some("rgb:1111/2222/3333"), Some("rgb:fafa/f0f0/e6e6"), None));
        assert_eq!(c.idx.get(&1).map(String::as_str), Some("rgb:aaaa/0000/0000"));
        assert_eq!(c.idx.len(), 1);
        assert!(c.absorb(b"\x1b[?62;22c"));
    }

    #[test]
    fn answers_only_what_is_known_in_the_terminator_of_the_query() {
        let mut c = TermColors::default();
        assert_eq!(c.answer("11;?", true), None, "unknown stays unanswered");
        c.bg = Some("rgb:fafa/f0f0/e6e6".into());
        c.idx.insert(2, "rgb:0000/ffff/0000".into());
        assert_eq!(c.answer("11;?", true).unwrap(), b"\x1b]11;rgb:fafa/f0f0/e6e6\x07");
        assert_eq!(c.answer("11;?", false).unwrap(), b"\x1b]11;rgb:fafa/f0f0/e6e6\x1b\\");
        assert_eq!(c.answer("4;1;?;2;?", false).unwrap(), b"\x1b]4;2;rgb:0000/ffff/0000\x1b\\");
        assert_eq!(c.answer("11;rgb:0000/0000/0000", true), None, "a set is not a query");
        assert_eq!(c.answer("52;c;?", true), None);
        // 16-255 follow the standard cube once the terminal showed it answers OSC 4; 232 = first gray, 196 = pure red
        assert_eq!(c.answer("4;196;?;232;?", true).unwrap(), b"\x1b]4;196;rgb:ffff/0000/0000\x07\x1b]4;232;rgb:0808/0808/0808\x07");
        assert_eq!(TermColors::default().answer("4;196;?", true), None, "a terminal that answered nothing gets nothing invented");
    }
}
