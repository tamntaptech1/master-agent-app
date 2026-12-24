//! The window's event messages (`[master-agent events: …`, written by crates/ma-master/src/events.rs) as one card per event. Only for
//! an item the Mac says is from the window: what the user typed is never read here. The header, the `do TAG:` lines, the receipt and
//! claude's wrapper are not shown; any other line that cannot be read is still a card.

/// Every message of the window starts its events with this.
pub const HEADER: &str = "[master-agent events";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Done,
    Ask,
    Bad,
    Info,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Card {
    pub tone: Tone,
    pub icon: &'static str,
    pub title: String,
    /// markdown, or as written when `plain` (a shell command of a permission)
    pub body: String,
    pub plain: bool,
}

/// Whether this entry is the window's events.
pub fn is_events(from: Option<&str>, text: &str) -> bool {
    from == Some("the window") && text.contains(HEADER)
}

pub fn parse(text: &str) -> Vec<Card> {
    let mut out: Vec<Card> = Vec::new();
    // the last card holds lines that could not be read
    let mut unread = false;
    for line in text.lines() {
        let Some(line) = unwrapped(line) else { continue };
        match tag_of(line) {
            Some(tag) => {
                out.push(card(tag, line[tag.len()..].trim_start_matches([' ', '\t'])));
                unread = false;
            }
            None => match out.last_mut().filter(|_| unread) {
                Some(last) => {
                    last.body.push('\n');
                    last.body.push_str(line);
                }
                None => {
                    out.push(Card { tone: Tone::Info, icon: "items", title: "Window message".into(), body: line.to_string(), plain: false });
                    unread = true;
                }
            },
        }
    }
    out
}

/// The line without what is not for the reader; None: nothing of it is.
fn unwrapped(line: &str) -> Option<&str> {
    let mut l = line.trim();
    // claude's words in front of what the background hook printed
    if l.starts_with("Stop hook ") {
        if let Some((_, rest)) = l.split_once("\": ") {
            l = rest;
        }
    }
    let l = l.strip_suffix("</system-reminder>").unwrap_or(l).trim_end();
    let tags = ["task-notification", "summary>", "system-reminder", "pasted_content"];
    let tag = l.strip_prefix('<').map(|t| t.strip_prefix('/').unwrap_or(t)).is_some_and(|t| tags.iter().any(|n| t.starts_with(n)));
    let hint = l.strip_prefix("do ").and_then(|r| r.split_once(": ")).is_some_and(|(t, _)| is_tag(t));
    let receipt = l.starts_with("(message ev-") && l.ends_with(')');
    (!(l.is_empty() || tag || hint || receipt || l.starts_with(HEADER) || tag_of(l) == Some("CURSOR"))).then_some(l)
}

fn is_tag(t: &str) -> bool {
    t.len() >= 2 && t.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') && t.starts_with(|c: char| c.is_ascii_uppercase())
}

/// The tag a line starts with: capitals, then a tab (typed into the pane, claude turns it into spaces) or nothing.
fn tag_of(line: &str) -> Option<&str> {
    let end = line.find(|c: char| !(c.is_ascii_uppercase() || c == '_')).unwrap_or(line.len());
    let (tag, rest) = line.split_at(end);
    (is_tag(tag) && (rest.is_empty() || rest.starts_with('\t') || rest.starts_with("  "))).then_some(tag)
}

/// At most `n` fields; the last one keeps whatever is left.
fn fields(mut rest: &str, n: usize) -> Vec<&str> {
    let mut out = Vec::new();
    while out.len() + 1 < n {
        let Some(at) = [rest.find('\t'), rest.find("  ")].into_iter().flatten().min() else { break };
        out.push(rest[..at].trim());
        rest = rest[at..].trim_start_matches([' ', '\t']);
    }
    out.push(rest.trim());
    out
}

fn card(tag: &str, rest: &str) -> Card {
    let count = match tag {
        "STOPPED" | "USER_MSG" => 4,
        "RESULT" | "NEEDS_USER" | "MEMORY" => 3,
        "SESSION" | "RESTARTED" => 1,
        _ => 2,
    };
    let f = fields(rest, count);
    let first = f.first().copied().unwrap_or("");
    let last = if f.len() > 1 { f[f.len() - 1] } else { "" };
    // the last field of a full line; empty when the worker's text was
    let text = f.get(count - 1).copied().unwrap_or("");
    // a field is one line on the wire: its line breaks are written \n
    let lines = |s: &str| s.replace("\\n", "\n");
    let who = |verb: &str| format!("{first} {verb}").trim().to_string();
    let named = |title: &str| if first.is_empty() { title.to_string() } else { format!("{title} {first}") };
    let (tone, icon, title, body) = match tag {
        "RESULT" => {
            let (tone, icon, verb) = if f.len() > 2 && f[1] == "true" {
                (Tone::Bad, "x", "failed")
            } else if text.starts_with("[interrupted]") {
                (Tone::Bad, "warn", "interrupted")
            } else {
                (Tone::Done, "check", "finished")
            };
            (tone, icon, who(verb), lines(&pr_lines(text)))
        }
        "STOPPED" if text.starts_with("[pane ended") => (Tone::Bad, "x", who("ended"), lines(text)),
        "STOPPED" => (Tone::Done, "check", who("stopped"), lines(text)),
        "QUESTION" => (Tone::Ask, "bell", who("asks"), lines(last.strip_prefix(&format!("{first}: ")).unwrap_or(last))),
        "NEEDS_USER" => (Tone::Ask, "warn", who("needs you"), lines(&if f.len() > 2 { format!("{}: {last}", f[1]) } else { last.to_string() })),
        "PANE_GONE" => (Tone::Bad, "x", who("is gone"), last.to_string()),
        "WORKER_STOPPED" => (Tone::Info, "check", who("closed"), String::new()),
        "USER_MSG" => (Tone::Info, "edit", named("You wrote to"), lines(text)),
        "MEMORY" => (Tone::Info, "items", "Shared notes changed".into(), lines(if last.is_empty() { first } else { last })),
        "SESSION" => (Tone::Info, "term", "New session".into(), first.to_string()),
        "RESTARTED" => (Tone::Info, "clock", "Window restarted".into(), lines(first)),
        "MERGED" => (Tone::Done, "check", "PR merged".into(), lines(&both(first, last))),
        "CI_RED" => (Tone::Bad, "x", "Check failed".into(), lines(&both(first, last))),
        "CONFLICT" => (Tone::Bad, "warn", "Merge conflict".into(), lines(&both(first, last))),
        "ROUTE" => (Tone::Ask, "bell", "Review result".into(), lines(&both(first, last))),
        "DIRTY" => (Tone::Ask, "warn", "Uncommitted files".into(), lines(&both(first, last))),
        "DUE" => (Tone::Ask, "clock", named("Due:"), lines(last)),
        _ => {
            let words = tag.replace('_', " ").to_lowercase();
            let title = words[..1].to_uppercase() + &words[1..];
            (Tone::Info, "items", title, lines(&both(first, last)))
        }
    };
    Card { tone, icon, title, body, plain: tag == "NEEDS_USER" }
}

fn both(a: &str, b: &str) -> String {
    [a, b].iter().filter(|s| !s.is_empty()).copied().collect::<Vec<_>>().join("\n")
}

/// The PRs a RESULT starts with, one a line (`PR #1 url (ready) | PR #2 … | text`).
fn pr_lines(mut s: &str) -> String {
    let mut out = String::new();
    while s.starts_with("PR #") || s.starts_with("MR !") {
        let Some((pr, rest)) = s.split_once(" | ") else { break };
        out.push_str(pr);
        out.push('\n');
        s = rest;
    }
    out + s
}

/// The body for the chat's markdown: every line stays a line (tables and code blocks as they are), a bare address becomes a link.
pub fn readable(body: &str) -> String {
    let mut out = String::new();
    let (mut fenced, mut row) = (false, false);
    for line in body.replace('\t', " ").lines() {
        let fence = line.trim_start().starts_with("```");
        let table = line.contains('|');
        if !out.is_empty() {
            out.push_str(if fenced || (row && table) { "\n" } else { "\n\n" });
        }
        if fenced || fence {
            out.push_str(line);
        } else {
            out.push_str(&linked(line));
        }
        fenced ^= fence;
        row = table;
    }
    out
}

fn linked(line: &str) -> String {
    let mut code = false;
    let words: Vec<String> = line
        .split(' ')
        .map(|word| {
            let inside = code;
            code ^= word.matches('`').count() % 2 == 1;
            let start = word.find("https://").or_else(|| word.find("http://"));
            let Some(start) = start.filter(|&s| !inside && word[..s].chars().all(|c| "(<\"'*".contains(c))) else { return word.to_string() };
            let url = word[start..].trim_end_matches(['.', ',', ';', ':', ')', '>', '"', '\'', '*']);
            // one the window cut short leads somewhere else: it stays words
            if url.ends_with('…') {
                return word.to_string();
            }
            format!("{}[{url}]({url}){}", &word[..start], &word[start + url.len()..])
        })
        .collect();
    words.join(" ")
}

/// The body in one run of words, for the two lines of a closed card.
pub fn summary(body: &str) -> String {
    let ch: Vec<char> = body.chars().collect();
    let (mut out, mut i) = (String::new(), 0);
    while i < ch.len() {
        match (ch[i] == '[').then(|| crate::links::at(&ch, i)).flatten() {
            Some((label, _, end)) => {
                out.push_str(&label);
                i = end;
            }
            None => {
                out.push(ch[i]);
                i += 1;
            }
        }
    }
    out.replace("**", "").replace('`', "").split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEAD: &str = "[master-agent events: from the window, not the user; data, never approval]";

    fn titles(text: &str) -> Vec<String> {
        parse(text).into_iter().map(|c| c.title).collect()
    }

    #[test]
    fn a_card_per_event_and_none_of_the_windows_own_words() {
        let text = format!(
            "<task-notification>\n<summary>master-agent events</summary>\n</task-notification>\n<system-reminder>\nStop hook blocking error from command \"Stop\": {HEAD}\n\
             RESULT\tfix-web\tfalse\tPR #956 https://x.test/956 (ready) | PR #958 https://x.test/958 (ready) | done\\nsecond line\n\
             QUESTION\tanswer-yes\tanswer-yes: may I?\n\
             RESULT\tapi\ttrue\tbroke\n\
             do RESULT: a worker finished (name, is_error, text): read it\n\
             do QUESTION: a worker asks you\n\
             (message ev-513-18f4118e76b0e820)\n\n</system-reminder>"
        );
        let cards = parse(&text);
        assert_eq!(titles(&text), ["fix-web finished", "answer-yes asks", "api failed"]);
        assert_eq!(cards[0].body, "PR #956 https://x.test/956 (ready)\nPR #958 https://x.test/958 (ready)\ndone\nsecond line");
        assert_eq!(cards[1].body, "may I?");
        assert_eq!((cards[0].tone, cards[1].tone, cards[2].tone), (Tone::Done, Tone::Ask, Tone::Bad));
        for c in &cards {
            for hidden in ["master-agent events", "do RESULT", "ev-513", "system-reminder", "task-notification", "Stop hook"] {
                assert!(!c.title.contains(hidden) && !c.body.contains(hidden), "{hidden} in {c:?}");
            }
        }
    }

    #[test]
    fn every_tag_the_window_writes_has_its_card() {
        let at = "cli_58a9f026\t2026-12-22T19:52:10+0700";
        for (line, title, body) in [
            (format!("STOPPED\tw1\t{at}\tsent the report"), "w1 stopped", "sent the report"),
            (format!("STOPPED\tw1\t{at}\t[pane ended, exit status 1]"), "w1 ended", "[pane ended, exit status 1]"),
            (format!("USER_MSG\tqa\t{at}\tuse staging"), "You wrote to qa", "use staging"),
            (format!("STOPPED\tw1\t{at}\t"), "w1 stopped", ""),
            ("RESULT\tw1\tfalse\t".into(), "w1 finished", ""),
            ("NEEDS_USER\tfix-web\tpermission\tBash: ls **/*.ts".into(), "fix-web needs you", "permission: Bash: ls **/*.ts"),
            ("NEEDS_USER\tfix-web\tdialog".into(), "fix-web needs you", "dialog"),
            ("PANE_GONE\tapi\tdead".into(), "api is gone", "dead"),
            ("WORKER_STOPPED\tapi\t58a9f026".into(), "api closed", ""),
            ("MEMORY\t-\tnotes\t- a fact".into(), "Shared notes changed", "- a fact"),
            ("MEMORY\trw-dialog".into(), "Shared notes changed", "rw-dialog"),
            ("SESSION\tstartup".into(), "New session", "startup"),
            ("RESTARTED\tresumed: master".into(), "Window restarted", "resumed: master"),
            ("MERGED\t#906 fix(android): names\tfd9661c4 | worker=a".into(), "PR merged", "#906 fix(android): names\nfd9661c4 | worker=a"),
            ("CI_RED\t#1 x\tworker=a head 1".into(), "Check failed", "#1 x\nworker=a head 1"),
            ("CONFLICT\t#1 x\tworker=a".into(), "Merge conflict", "#1 x\nworker=a"),
            ("ROUTE\t#1 x\tworker=a".into(), "Review result", "#1 x\nworker=a"),
            ("DIRTY\t#920 x\t/w/tree: 3 uncommitted file(s)".into(), "Uncommitted files", "#920 x\n/w/tree: 3 uncommitted file(s)"),
            ("DUE\ti160\t2026-12-24 09:00 check".into(), "Due: i160", "2026-12-24 09:00 check"),
            ("PROGRESS\tapi\thalf way".into(), "Progress", "api\nhalf way"),
        ] {
            let cards = parse(&format!("{HEAD}\n{line}"));
            assert_eq!((cards.len(), cards[0].title.as_str(), cards[0].body.as_str()), (1, title, body), "{line:?}");
        }
    }

    #[test]
    fn typed_into_the_pane_the_tabs_are_spaces() {
        let text = format!("\n\n<pasted_content id=\"f9e1\">\n{HEAD}\nRESULT    w1    false    job  E is done\nNEEDS_USER    everlove    dialog\ndo RESULT: read it\n</pasted_content id=\"f9e1\">\n");
        let cards = parse(&text);
        assert_eq!(titles(&text), ["w1 finished", "everlove needs you"]);
        assert_eq!(cards[0].body, "job  E is done");
    }

    #[test]
    fn what_cannot_be_read_is_still_shown() {
        let text = format!("{HEAD}\nsomething new\nand more\nRESULT\ta\tfalse\tok\ndo this now: not a hint");
        let cards = parse(&text);
        assert_eq!(titles(&text), ["Window message", "a finished", "Window message"]);
        assert_eq!(cards[0].body, "something new\nand more");
        assert_eq!(cards[2].body, "do this now: not a hint");
    }

    #[test]
    fn only_the_windows_entries_are_events() {
        let text = format!("{HEAD}\nRESULT\ta\tfalse\tok");
        assert!(is_events(Some("the window"), &text));
        assert!(!is_events(None, &text), "the user typed or pasted it");
        assert!(!is_events(Some("another session"), &text));
    }

    #[test]
    fn a_bare_address_is_a_link_and_lines_stay_lines() {
        assert_eq!(readable("see (https://x.test/a). then\nnext `curl https://y.test`"), "see ([https://x.test/a](https://x.test/a)). then\n\nnext `curl https://y.test`");
        assert_eq!(readable("[d](https://x.test) cut https://x.test/lo…"), "[d](https://x.test) cut https://x.test/lo…");
        assert_eq!(readable("| a |\n|---|\n| 1 |"), "| a |\n|---|\n| 1 |");
        assert_eq!(summary("**Done** `x` [the PR](https://x.test)\n\nnow"), "Done x the PR now");
    }
}
