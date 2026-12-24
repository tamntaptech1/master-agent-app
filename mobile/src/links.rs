//! Markdown links of an answer: `[label](target)`. The label is shown; a web address opens in Safari, a picture the Mac sent opens full screen,
//! and a link that leads nowhere from a phone is only its label.

/// The link that starts at `ch[i]` (`[` or `![`): its label, its target and where it ends.
pub fn at(ch: &[char], i: usize) -> Option<(String, String, usize)> {
    let open = if ch.get(i) == Some(&'!') { i + 1 } else { i };
    if ch.get(open) != Some(&'[') {
        return None;
    }
    // where the bracket opened at `from` closes, on the same line
    let close = |from: usize, a: char, b: char| {
        let mut depth = 0;
        for (k, &c) in ch.iter().enumerate().skip(from) {
            if c == '\n' {
                return None;
            }
            if c == a {
                depth += 1;
            } else if c == b {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
        }
        None
    };
    let label_end = close(open, '[', ']')?;
    if ch.get(label_end + 1) != Some(&'(') {
        return None;
    }
    let end = close(label_end + 1, '(', ')')?;
    let inside: String = ch[label_end + 2..end].iter().collect();
    let inside = inside.trim();
    let target = match inside.strip_prefix('<').and_then(|t| t.split_once('>')) {
        Some((t, _)) => t,
        None => inside.split_once(" \"").map_or(inside, |(t, _)| t).trim(),
    };
    let label: String = ch[open + 1..label_end].iter().collect::<String>().replace("**", "").replace('`', "");
    let label = if label.trim().is_empty() { target.to_string() } else { label };
    (!target.is_empty()).then(|| (label, target.to_string(), end + 1))
}

pub fn web(target: &str) -> bool {
    target.starts_with("https://") || target.starts_with("http://")
}

/// The text with every link a phone cannot follow replaced by its label; code is left as written.
pub fn prune(text: &str, has_picture: impl Fn(&str) -> bool) -> String {
    let mut fenced = false;
    let lines: Vec<String> = text
        .split('\n')
        .map(|line| {
            if line.trim_start().starts_with("```") {
                fenced = !fenced;
                return line.to_string();
            }
            if fenced || !line.contains("](") {
                return line.to_string();
            }
            let ch: Vec<char> = line.chars().collect();
            let (mut out, mut code, mut i) = (String::new(), false, 0);
            while i < ch.len() {
                code ^= ch[i] == '`';
                match (!code && (ch[i] == '[' || ch[i] == '!')).then(|| at(&ch, i)).flatten() {
                    Some((label, target, end)) if !web(&target) && !has_picture(&target) => {
                        out.push_str(&label);
                        i = end;
                    }
                    Some((_, _, end)) => {
                        out.extend(&ch[i..end]);
                        i = end;
                    }
                    None => {
                        out.push(ch[i]);
                        i += 1;
                    }
                }
            }
            out
        })
        .collect();
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_link_is_its_label_unless_the_phone_can_follow_it() {
        let text = "xem [sheet.png](/a b/sheet.png) va [doc](/x/n.md), [site](https://x.test/a), ![i](<c d.png>) `[raw](/r)`\n```\n[in code](/y)\n```";
        let got = prune(text, |t| t == "/a b/sheet.png");
        assert_eq!(got, "xem [sheet.png](/a b/sheet.png) va doc, [site](https://x.test/a), i `[raw](/r)`\n```\n[in code](/y)\n```");
        assert_eq!(prune("a [b] (c) [d](", |_| false), "a [b] (c) [d](");
    }
}
