//! Rules in notes.md: found whoever wrote them, never rotated away, brought back from the archive once, and a rewrite of the notes may not
//! lose one. Also the size budget: `add` refuses over it (a rule the user just gave excepted) until the notes are rewritten shorter.
//! Fixtures are made up; nothing here depends on the skill's Python.
use ma_notes::memory::{rules_in, NOTES_MAX_CHARS};
use ma_notes::{Clock, Me, Notes, SessionsArg};
use std::path::PathBuf;

struct Sb {
    _t: tempfile::TempDir,
    store: PathBuf,
}

fn sb() -> Sb {
    let t = tempfile::tempdir().unwrap();
    let store = std::fs::canonicalize(t.path())
        .unwrap()
        .join(".claude/session-bridge-notes");
    std::fs::create_dir_all(store.join("focus")).unwrap();
    std::fs::write(store.join("config.json"), "{\"repo\": \"/work/project\"}").unwrap();
    Sb { _t: t, store }
}

impl Sb {
    fn notes(&self) -> Notes {
        Notes::open_or_create(self.store.to_str().unwrap())
            .unwrap()
            .with_clock(Clock::Fixed {
                unix: 1797330158,
                local_offset: 7 * 3600,
            })
    }
    fn md(&self) -> String {
        std::fs::read_to_string(self.store.join("notes.md")).unwrap_or_default()
    }
    fn put(&self, text: &str) {
        std::fs::write(self.store.join("notes.md"), text).unwrap();
    }
    fn archive(&self, month: &str, text: &str) {
        std::fs::create_dir_all(self.store.join("archive")).unwrap();
        std::fs::write(
            self.store.join(format!("archive/notes-log-{month}.md")),
            text,
        )
        .unwrap();
    }
}

fn me(n: u8) -> Me {
    Me::new(&format!("cli_s{n}"), &format!("s{n}"), "unknown")
}

/// A master holding a new focus; its id.
fn master(n: &Notes, who: &Me, title: &str) -> String {
    let l = n
        .start(who, Some(title), true, None, &SessionsArg::Rows(vec![]))
        .unwrap();
    let created = l
        .iter()
        .find(|x| x.starts_with("CREATED\t"))
        .unwrap_or_else(|| panic!("{l:?}"));
    created.split('\t').nth(1).unwrap().to_string()
}

fn text_of(lines: &[String], tag: &str) -> Option<String> {
    lines
        .iter()
        .find(|l| l.split('\t').next() == Some(tag))
        .cloned()
}

// ---- which lines are rules ------------------------------------------------------------------------------------------------------

/// Protects: hand-written rules count (the upstream change only knew the exact "- date [x] rule:" shape).
#[test]
fn rules_are_found_as_recorded_and_as_hand_written() {
    let text = "# Notes\n\n## Rules\n\n| rule | why |\n| --- | --- |\n| prices wait for nobody | owner decided |\n\n- never deploy on Friday\n  second line\n1. keep the changelog\n\n## Log\n- 2026-12-01 10:00 [alpha-1] rule: ask before a refund\n  more\n- 2026-12-01 10:01 [alpha-1] fact: the api is in apps/api\n- 2026-12-01 10:02 [alpha-1] decision: use postgres\n- rule: no tabs\n* Rule: spaces only\n";
    let got: Vec<(Option<String>, String)> = rules_in(text)
        .into_iter()
        .map(|r| (r.tag, r.text))
        .collect();
    let want: Vec<(Option<&str>, &str)> = vec![
        (None, "| prices wait for nobody | owner decided |"),
        (None, "never deploy on Friday\n  second line"),
        (None, "1. keep the changelog"),
        (
            Some("alpha-1"),
            "2026-12-01 10:00 [alpha-1] rule: ask before a refund\n  more",
        ),
        (None, "rule: no tabs"),
        (None, "Rule: spaces only"),
    ];
    let want: Vec<(Option<String>, String)> = want
        .into_iter()
        .map(|(t, s)| (t.map(String::from), s.to_string()))
        .collect();
    assert_eq!(got, want);
}

/// Protects: another master's rule is not mine (per master), a hand-written one is everyone's; no focus yet means only the hand-written.
#[test]
fn rules_are_per_master_and_hand_written_ones_are_for_every_master() {
    let s = sb();
    let n = s.notes();
    let (a, b) = (master(&n, &me(1), "Alpha"), master(&n, &me(2), "Beta"));
    s.put("## Rules\n- keep it simple\n\n## Log\n");
    n.memory_add(&me(1), "rule", "only alpha pays").unwrap();
    n.memory_add(&me(2), "rule", "only beta ships").unwrap();
    n.memory_add(&me(2), "fact", "beta has a fact").unwrap();
    let mine = n.rules_for(Some(&a)).unwrap();
    assert_eq!(mine.len(), 2, "{mine:?}");
    assert!(
        mine[0] == "keep it simple"
            && mine[1].ends_with("] rule: only alpha pays")
            && mine[1].starts_with("2026-12-15 17:22 ["),
        "{mine:?}"
    );
    let theirs = n.rules_for(Some(&b)).unwrap();
    assert!(
        theirs.len() == 2 && theirs[1].ends_with("rule: only beta ships"),
        "{theirs:?}"
    );
    assert_eq!(
        n.rules_for(None).unwrap(),
        ["keep it simple"],
        "not attached: the hand-written rules only"
    );
}

/// Protects: bad bytes in notes.md do not hide the rules.
#[test]
fn rules_survive_undecodable_bytes() {
    let s = sb();
    std::fs::write(
        s.store.join("notes.md"),
        b"## Log\n- 2026-12-01 10:00 [m] rule: keep \xff this\n",
    )
    .unwrap();
    let r = s.notes().rules_for(None).unwrap();
    assert_eq!(r.len(), 1, "{r:?}");
    assert!(r[0].contains("keep"));
}

/// Protects: a rule whose focus is gone (pruned, replaced, brought back from the archive) is every master's, so no rule drops out of the list
/// because its author left; one of another focus that still exists is not.
#[test]
fn a_rule_of_a_focus_that_is_gone_is_every_masters() {
    let s = sb();
    let n = s.notes();
    let (a, _b) = (master(&n, &me(1), "Alpha"), master(&n, &me(2), "Beta"));
    n.memory_add(&me(2), "rule", "only beta ships").unwrap();
    s.put(&format!(
        "{}- 2026-09-02 10:00 [pruned-focus] rule: never touch prod on weekends\n",
        s.md()
    ));
    let mine = n.rules_for(Some(&a)).unwrap();
    assert_eq!(mine.len(), 1, "{mine:?}");
    assert!(mine[0].ends_with("[pruned-focus] rule: never touch prod on weekends"));
    assert_eq!(n.rules_for(None).unwrap().len(), 1);
}

// ---- rotation and migration ---------------------------------------------------------------------------------------------------

/// Protects: rotation never moves a rule to archive/ (a compacted master lost it there), facts and decisions still go.
#[test]
fn rotation_never_moves_a_rule_out_of_notes() {
    let s = sb();
    let n = s.notes();
    master(&n, &me(1), "Alpha");
    let mut log = String::from("## Log\n- 2026-10-01 09:00 [old] rule: prices wait for the user\n  second line\n- 2026-10-01 09:01 [old] rule-less: a hand rule\n");
    log.push_str("- rule: undated hand-written rule\n");
    for i in 0..160 {
        log.push_str(&format!(
            "- 2026-11-{:02} 09:{:02} [old] fact: entry {i}\n",
            1 + i % 27,
            i % 60
        ));
    }
    s.put(&log);
    let out = n.memory_add(&me(1), "fact", "newest").unwrap();
    assert!(text_of(&out, "ROTATED").is_some(), "{out:?}");
    let md = s.md();
    assert!(
        md.contains("rule: prices wait for the user\n  second line\n")
            && md.contains("- rule: undated hand-written rule\n"),
        "{md}"
    );
    let archived = std::fs::read_dir(s.store.join("archive"))
        .unwrap()
        .map(|e| std::fs::read_to_string(e.unwrap().path()).unwrap())
        .collect::<String>();
    assert!(
        !archived.contains("prices wait") && !archived.contains("undated hand-written"),
        "{archived}"
    );
    assert!(
        archived.contains("fact: entry 0"),
        "the facts still rotate: {archived}"
    );
}

/// Protects: rules archived before rules were kept come back once, with their dates, without duplicates; archives stay as they were.
#[test]
fn archived_rules_come_back_once_and_only_once() {
    let s = sb();
    let n = s.notes();
    let old = "# notes.md Log, 2026-09 (moved by memory.py)\n\n- 2026-09-02 10:00 [old] rule: never touch prod on weekends\n  and not on holidays\n- 2026-09-03 10:00 [old] fact: a fact stays archived\n- 2026-09-04 10:00 [old] rule: already back\n";
    s.archive("2026-09", old);
    s.archive("2026-10", "- 2026-10-05 08:00 [old2] rule: ask before refunds\n- 2026-10-05 08:00 [old2] rule: ask before refunds\n");
    s.put(
        "## Log\n- 2026-12-01 09:00 [x] fact: here\n- 2026-09-04 10:00 [old] rule: already back\n",
    );
    assert_eq!(n.migrate_archived_rules().unwrap(), 2);
    let md = s.md();
    assert!(
        md.contains(
            "- 2026-09-02 10:00 [old] rule: never touch prod on weekends\n  and not on holidays\n"
        ),
        "dates and lines kept: {md}"
    );
    assert_eq!(
        md.matches("rule: already back").count(),
        1,
        "no duplicate of a rule notes.md has: {md}"
    );
    assert_eq!(
        md.matches("rule: ask before refunds").count(),
        1,
        "no duplicate between archives: {md}"
    );
    assert!(!md.contains("a fact stays archived"));
    assert_eq!(
        std::fs::read_to_string(s.store.join("archive/notes-log-2026-09.md")).unwrap(),
        old,
        "archives are left as they were"
    );
    assert!(s.store.join("state/rules-migrated").exists());
    assert_eq!(n.migrate_archived_rules().unwrap(), 0);
    s.put(&format!("{md}- 2026-12-02 09:00 [x] fact: later\n"));
    assert_eq!(
        n.migrate_archived_rules().unwrap(),
        0,
        "done once: nothing is brought back again, even a rule the user removed since"
    );
}

/// Protects: the first add after an upgrade brings the archived rules back too (no master has to ask for it).
#[test]
fn the_first_add_brings_archived_rules_back() {
    let s = sb();
    let n = s.notes();
    master(&n, &me(1), "Alpha");
    s.archive(
        "2026-09",
        "- 2026-09-02 10:00 [old] rule: never touch prod on weekends\n",
    );
    s.put("## Log\n");
    n.memory_add(&me(1), "fact", "something").unwrap();
    assert!(
        s.md()
            .contains("2026-09-02 10:00 [old] rule: never touch prod on weekends"),
        "{}",
        s.md()
    );
}

// ---- the budget ---------------------------------------------------------------------------------------------------------------

fn nearly_full(s: &Sb, extra: &str) {
    let line = format!("- 2026-11-01 09:00 [old] fact: {}\n", "x".repeat(2300));
    s.put(&format!("## Log\n{}{extra}", line.repeat(5)));
    assert!(s.md().chars().count() < NOTES_MAX_CHARS);
}

/// Protects: a rule the user just gave is always taken, the add after it is refused until the notes are rewritten.
#[test]
fn over_the_budget_only_a_rule_is_taken_and_the_next_add_waits() {
    let s = sb();
    let n = s.notes();
    master(&n, &me(1), "Alpha");
    nearly_full(&s, "");
    n.memory_add(&me(1), "fact", "fits").unwrap();
    let out = n
        .memory_add(
            &me(1),
            "rule",
            &format!("never ship on red {}", "y".repeat(900)),
        )
        .unwrap();
    assert!(
        text_of(&out, "ADDED").is_some() && text_of(&out, "NOTES_LONG").is_some(),
        "{out:?}"
    );
    assert!(s.md().chars().count() > NOTES_MAX_CHARS);
    for kind in ["fact", "decision"] {
        let e = n.memory_add(&me(1), kind, "one more").unwrap_err().message;
        assert!(
            e.starts_with("TOO_LONG:") && e.contains("lock") && e.contains("unlock"),
            "{e}"
        );
    }
    assert!(!s.md().contains("one more"));
    assert!(
        n.memory_add(&me(1), "rule", "a second rule the user gave")
            .is_ok(),
        "a rule is always taken"
    );
}

/// Protects: unlock measures again: shorter reopens adds, still long says STILL_LONG and keeps them refused.
#[test]
fn unlock_measures_again_and_still_long_keeps_adds_refused() {
    let s = sb();
    let n = s.notes();
    master(&n, &me(1), "Alpha");
    nearly_full(&s, "");
    n.memory_add(&me(1), "rule", &format!("keep {}", "r".repeat(900)))
        .unwrap();
    n.memory_lock(&me(1)).unwrap();
    // a rewrite that is still too long
    s.put(&s.md().replacen(&"x".repeat(2300), &"x".repeat(2250), 1));
    let out = n.memory_unlock(&me(1), None).unwrap();
    assert!(text_of(&out, "STILL_LONG").is_some(), "{out:?}");
    assert!(n
        .memory_add(&me(1), "fact", "still blocked")
        .unwrap_err()
        .message
        .starts_with("TOO_LONG"));
    // a rewrite that is short enough
    n.memory_lock(&me(1)).unwrap();
    s.put(&s.md().replace(&"x".repeat(2300), "x"));
    let out = n
        .memory_unlock(&me(1), Some("merged the old facts"))
        .unwrap();
    assert!(
        text_of(&out, "STILL_LONG").is_none() && text_of(&out, "UNLOCKED").is_some(),
        "{out:?}"
    );
    assert!(n.memory_add(&me(1), "fact", "fits again").is_ok());
}

/// Protects: a rewrite is a summary too: it cannot drop or change a rule unless the master says the user agreed.
#[test]
fn unlock_refuses_a_rewrite_that_removes_or_changes_a_rule_unless_the_user_agreed() {
    let s = sb();
    let n = s.notes();
    master(&n, &me(1), "Alpha");
    s.put("## Rules\n- keep it simple\n\n## Log\n");
    n.memory_add(&me(1), "rule", "prices wait for the user")
        .unwrap();
    n.memory_add(&me(1), "fact", "a fact").unwrap();
    let before = s.md();
    // changed
    n.memory_lock(&me(1)).unwrap();
    s.put(&before.replace("prices wait for the user", "prices never wait"));
    let e = n.memory_unlock(&me(1), None).unwrap_err().message;
    assert!(
        e.starts_with("RULE_CHANGED:") && e.contains("prices wait for the user"),
        "{e}"
    );
    assert!(
        s.store.join("state/memory-lease.json").exists(),
        "the lock stays: the rewrite is not accepted"
    );
    // removed (a hand-written one)
    s.put(&before.replace("- keep it simple\n", ""));
    assert!(n
        .memory_unlock(&me(1), None)
        .unwrap_err()
        .message
        .starts_with("RULE_CHANGED:"));
    // put back: fine, even with other edits
    s.put(&before.replace("a fact", "a merged fact"));
    let out = n.memory_unlock(&me(1), None).unwrap();
    assert!(
        text_of(&out, "UNLOCKED").is_some() && text_of(&out, "RULES_CHANGED").is_none(),
        "{out:?}"
    );
    // removed with the user's agreement
    n.memory_lock(&me(1)).unwrap();
    s.put(&before.replace("- keep it simple\n", ""));
    let out = n
        .memory_unlock_agreed(&me(1), None, Some("  yes, drop the simple rule "))
        .unwrap();
    let said = text_of(&out, "RULES_CHANGED").unwrap();
    assert!(
        said.contains("with the user's agreement: yes, drop the simple rule"),
        "{said}"
    );
    assert!(!s.store.join("state/memory-lease.json").exists());
}

/// Protects: only a master holds rules: a session with no focus (a worker has none) cannot record one.
#[test]
fn a_session_without_a_focus_cannot_record_a_rule() {
    let s = sb();
    let n = s.notes();
    master(&n, &me(1), "Alpha");
    let e = n
        .memory_add(&me(9), "rule", "ship on fridays")
        .unwrap_err()
        .message;
    assert!(e.starts_with("NOT_ATTACHED"), "{e}");
    assert!(!s.md().contains("ship on fridays"));
}
