//! The search of the "/" list: the names that hold the typed letters in order, best first, with the letters found.

/// The match of `query` in `name`: how good it is, and the places (in characters) of the letters; None: not all of them, in order.
pub fn find(name: &str, query: &str) -> Option<(i32, Vec<usize>)> {
    let low = |c: char| c.to_lowercase().next().unwrap_or(c);
    let n: Vec<char> = name.chars().collect();
    let q: Vec<char> = query.chars().map(low).collect();
    if q.is_empty() {
        return Some((0, Vec::new()));
    }
    let word_start = |i: usize| i == 0 || matches!(n[i - 1], '-' | '_' | ':' | '.');
    // best[j][i]: the score and the previous letter's place, with letter j of the query on character i
    let mut best = vec![vec![None::<(i32, usize)>; n.len()]; q.len()];
    for j in 0..q.len() {
        // the best place for letter j-1 with at least one character between it and i
        let mut apart: Option<(i32, usize)> = None;
        for i in 0..n.len() {
            if j > 0 && i >= 2 {
                if let Some((s, _)) = best[j - 1][i - 2] {
                    if apart.is_none_or(|a| s > a.0) {
                        apart = Some((s, i - 2));
                    }
                }
            }
            if low(n[i]) != q[j] {
                continue;
            }
            let here = if word_start(i) { 8 } else { 0 };
            best[j][i] = if j == 0 {
                // the start of the name first, then the start of a word, then the earliest
                Some((here + if i == 0 { 8 } else { 0 } - i as i32, 0))
            } else {
                let next = (i > 0).then(|| best[j - 1][i - 1]).flatten().map(|(s, _)| (s + 10, i - 1));
                let gap = apart.map(|(s, k)| (s - 2, k));
                [next, gap].into_iter().flatten().max_by_key(|x| x.0).map(|(s, k)| (s + here, k))
            };
        }
    }
    let (mut i, score) = best[q.len() - 1].iter().enumerate().filter_map(|(i, c)| c.map(|c| (i, c.0))).max_by_key(|&(i, s)| (s, usize::MAX - i))?;
    let mut at = vec![0; q.len()];
    for j in (0..q.len()).rev() {
        at[j] = i;
        i = best[j][i]?.1;
    }
    Some((score, at))
}

/// The indexes of the names that match, best first (then the shorter, then by name), each with its letters' places.
pub fn rank<'a>(names: impl Iterator<Item = &'a str>, query: &str) -> Vec<(usize, Vec<usize>)> {
    let mut hits: Vec<(i32, usize, &str, usize, Vec<usize>)> = names.enumerate().filter_map(|(i, n)| find(n, query).map(|(s, at)| (s, n.chars().count(), n, i, at))).collect();
    // nothing typed: the list as the Mac gave it
    if !query.is_empty() {
        hits.sort_by(|a, b| b.0.cmp(&a.0).then(a.1.cmp(&b.1)).then(a.2.cmp(b.2)));
    }
    hits.into_iter().map(|h| (h.3, h.4)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn top<'a>(names: &[&'a str], q: &str) -> Vec<&'a str> {
        rank(names.iter().copied(), q).into_iter().map(|(i, _)| names[i]).collect()
    }

    #[test]
    fn letters_in_order_best_first() {
        let names = ["clear", "compact", "code-review", "security-review", "review", "ios-build-test", "anthropic-skills:docx"];
        assert_eq!(top(&names, "rev"), ["review", "code-review", "security-review"]);
        assert_eq!(top(&names, "ibt"), ["ios-build-test"]);
        assert_eq!(top(&names, "cr")[0], "code-review", "word starts beat letters found anywhere");
        assert_eq!(top(&names, "DOCX"), ["anthropic-skills:docx"]);
        assert_eq!(top(&names, "zz"), Vec::<&str>::new());
        assert_eq!(top(&names, ""), names, "nothing typed: the Mac's order");
    }

    #[test]
    fn the_letters_found_are_the_ones_to_highlight() {
        assert_eq!(find("code-review", "cr").unwrap().1, [0, 5]);
        assert_eq!(find("compact", "pac").unwrap().1, [3, 4, 5]);
        assert_eq!(find("clear", "lc"), None, "in order only");
    }
}
