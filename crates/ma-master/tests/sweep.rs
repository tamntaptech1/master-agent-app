//! The PR lane and the DUE timer against a git fixture with a fake gh / glab on PATH, and against the skill's own sweep.py --fast as oracle.
mod ev;
use ev::*;
use ma_master::{Line, PrLane};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::Instant;

fn lane(f: &Fixture) -> PrLane {
    PrLane::new(f.notes.clone(), FOCUS.into(), f.cfg())
}

fn text(lines: &[Line]) -> String {
    lines.iter().map(|l| format!("{}\t{}\t{}\n", l.tag, l.label, l.detail)).collect()
}

fn red() -> Value {
    json!([{"name": "build", "conclusion": "FAILURE"}, {"name": "lint", "conclusion": "SUCCESS"}, {"context": "ci/x", "state": "ERROR"}])
}

const A: &str = "aaaa1111aaaa1111aaaa1111aaaa1111aaaa1111";
const B: &str = "bbbb2222bbbb2222bbbb2222bbbb2222bbbb2222";
const C: &str = "cccc3333cccc3333cccc3333cccc3333cccc3333";

fn world(a_head: &str) -> Value {
    world_with(a_head, true)
}

fn world_with(a_head: &str, unowned: bool) -> Value {
    let mut p7 = pr(7, "fix login", "feat-a", a_head, "OPEN");
    p7["mergeable"] = json!("CONFLICTING");
    p7["statusCheckRollup"] = red();
    let mut p8 = pr(8, "add search", "feat-b", B, "OPEN");
    p8["reviews"] = json!([{"author": {"login": "review-bot"}, "body": "Not ready: handle empty input in search.rs:12\n<!-- pr-reviewer:sha=bbbb2222 -->"}]);
    let mut p9 = pr(9, "docs", "feat-c", C, "MERGED");
    p9["mergeCommit"] = json!({"oid": C});
    let mut p10 = pr(10, "nobody's", "feat-z", "dddd", "OPEN");
    p10["statusCheckRollup"] = red();
    if unowned {
        json!([p7, p8, p9, p10])
    } else {
        json!([p7, p8, p9])
    }
}

fn dirty_wt_c(f: &Fixture) {
    std::fs::write(f.root().join("wt-c/f.txt"), "changed\n").unwrap();
}

#[test]
fn ci_red_conflict_route_merged_dirty_each_exactly_once_per_head() {
    let f = Fixture::new("github.com");
    dirty_wt_c(&f);
    f.set_prs("gh", world(A));
    let l = lane(&f).poll();
    let tags: Vec<&str> = l.iter().map(|x| x.tag.as_str()).collect();
    assert_eq!(tags, ["CONFLICT", "CI_RED", "ROUTE", "MERGED", "DIRTY"], "PR 10 is nobody's: not told. {l:?}");
    let wt_a = f.root().join("wt-a").display().to_string();
    assert_eq!((l[0].label.as_str(), l[0].detail.as_str()), ("#7 fix login", format!("worker=api head aaaa1111 | {wt_a}").as_str()));
    assert_eq!(l[1].detail, format!("worker=api head aaaa1111 | {wt_a}\nbuild, ci/x"), "the failed checks, not the green one");
    assert_eq!(l[2].detail, format!("worker=web worktree unknown\nNot ready: handle empty input in search.rs:12"));
    assert_eq!((l[3].label.as_str(), l[3].detail.as_str()), ("#9 docs", "cccc3333 | no deploy expected | worker=docs"));
    assert_eq!(l[4].detail, format!("{}: 1 uncommitted file(s)", f.root().join("wt-c").display()));
    assert_eq!(f.calls().len(), 1, "one gh call per poll: {:?}", f.calls());
    assert!(f.calls()[0].contains("pr list --state all --limit 30 --json"), "{:?}", f.calls());
    assert!(lane(&f).poll().is_empty(), "nothing new: silent");
    // a new head that is still red and conflicting is news again, the same head is not
    f.set_prs("gh", world("eeee5555eeee5555eeee5555eeee5555eeee5555"));
    let l = lane(&f).poll();
    assert_eq!(l.iter().map(|x| x.tag.as_str()).collect::<Vec<_>>(), ["CONFLICT", "CI_RED"]);
    assert!(l[0].detail.contains("head eeee5555"));
    assert!(lane(&f).poll().is_empty());
    // the worktree is cleaned and dirtied again: DIRTY is told again only after it was clean
    sh(&f.root().join("wt-c"), "git checkout -q f.txt");
    assert!(lane(&f).poll().is_empty());
    dirty_wt_c(&f);
    assert_eq!(lane(&f).poll().iter().map(|x| x.tag.clone()).collect::<Vec<_>>(), ["DIRTY"]);
    let s = f.state();
    assert_eq!(s["conflict"]["7"], "eeee5555eeee5555eeee5555eeee5555eeee5555");
    assert_eq!(s["routed"]["8"], "bbbb2222");
    assert_eq!(s["merged"]["9"]["sha"], C);
}

#[test]
fn the_first_look_at_a_notes_folder_does_not_announce_old_merges_but_tells_open_trouble() {
    let f = Fixture::new("github.com");
    std::fs::remove_file(f.state_path()).unwrap();
    f.set_prs("gh", world(A));
    let l = lane(&f).poll();
    assert_eq!(l.iter().map(|x| x.tag.as_str()).collect::<Vec<_>>(), ["CONFLICT", "CI_RED", "ROUTE"], "{l:?}");
    assert_eq!(f.state()["merged"]["9"]["closed"], true, "recorded as known");
    assert!(lane(&f).poll().is_empty());
}

#[test]
fn a_failing_or_slow_call_is_silent_and_never_longer_than_its_cap() {
    let f = Fixture::new("github.com");
    f.set_prs("gh", world(A));
    std::fs::write(f.data.join("fail"), "HTTP 401: not logged in").unwrap();
    assert!(lane(&f).poll().is_empty());
    assert!(lane(&f).poll().is_empty());
    assert_eq!(f.state()["fast_fail"][f.repo.canonicalize().unwrap().display().to_string()], 2, "counted for the skill's key, never printed");
    std::fs::remove_file(f.data.join("fail")).unwrap();
    std::fs::write(f.data.join("sleep"), "20").unwrap();
    let mut cfg = f.cfg();
    cfg.call_s = 0.6;
    let t = Instant::now();
    assert!(PrLane::new(f.notes.clone(), FOCUS.into(), cfg).poll().is_empty());
    assert!(t.elapsed().as_secs_f64() < 5.0, "cut off at the cap: {:?}", t.elapsed());
    std::fs::remove_file(f.data.join("sleep")).unwrap();
    assert_eq!(lane(&f).poll().len(), 4, "and works again afterwards");
    assert!(f.state()["fast_fail"].as_object().unwrap().is_empty(), "a good poll resets the count");
}

#[test]
fn a_gitlab_root_goes_through_glab_with_the_provider_on_the_line() {
    let f = Fixture::new("gitlab.example.com");
    let mr = |iid: i64, br: &str, sha: &str, conflict: bool, merge: &str| json!({"iid": iid, "title": format!("mr {iid}"), "web_url": "u", "draft": false, "has_conflicts": conflict, "source_branch": br, "sha": sha, "merge_commit_sha": merge});
    f.set_prs("glab", json!([mr(7, "feat-a", A, true, "")]));
    std::fs::write(f.data.join("glab-merged.json"), json!([mr(9, "feat-c", C, false, C)]).to_string()).unwrap();
    let l = lane(&f).poll();
    assert_eq!(l.iter().map(|x| x.tag.as_str()).collect::<Vec<_>>(), ["CONFLICT", "MERGED"], "{l:?}");
    assert!(l[0].detail.ends_with(" provider=gitlab") || l[0].detail.contains(" provider=gitlab"), "{}", l[0].detail);
    assert_eq!(l[1].detail, "cccc3333 | no deploy expected | worker=docs provider=gitlab");
    assert!(f.calls().iter().all(|c| c.starts_with("mr list -F json")), "{:?}", f.calls());
    assert!(lane(&f).poll().is_empty());
}

#[test]
fn due_items_are_told_once_and_the_skills_is_due_agrees() {
    let f = Fixture::new("github.com");
    let items = json!({"items": [
        {"id": "i1", "text": "call x", "due": "2026-12-16 09:00"},
        {"id": "i2", "text": "later", "due": "2026-12-16 18:00"},
        {"id": "i3", "text": "a day", "due": "2026-12-16"},
        {"id": "i4", "text": "past day", "due": "2026-12-15"},
        {"id": "i5", "text": "future day", "due": "2026-12-17"},
        {"id": "i6", "text": "no due"},
    ]});
    std::fs::write(f.notes.join(format!("focus/{FOCUS}/items.json")), items.to_string()).unwrap();
    let l = lane(&f).due("2026-12-16 10:00");
    assert_eq!(text(&l), "DUE\ti1\t2026-12-16 09:00 call x\nDUE\ti3\t2026-12-16 a day\nDUE\ti4\t2026-12-15 past day\n");
    assert!(lane(&f).due("2026-12-16 10:05").is_empty(), "once");
    assert_eq!(text(&lane(&f).due("2026-12-16 18:00")), "DUE\ti2\t2026-12-16 18:00 later\n");
    assert_eq!(f.state()["items_seen"]["i1"].as_str().unwrap().trim(), "due", "the skill's own mark");
    // the skill's items.is_due on the same instants
    let Some(skill) = oracle() else { return };
    let script = format!(
        "import sys, json, datetime; sys.path.insert(0, {:?}); import items; now = datetime.datetime(2026, 12, 16, 10, 0); \
         print(json.dumps([i['id'] for i in json.load(open({:?}))['items'] if items.is_due(i, now)]))",
        skill.display().to_string(), f.notes.join(format!("focus/{FOCUS}/items.json")).display().to_string()
    );
    let o = Command::new(python()).arg("-I").arg("-c").arg(script).output().unwrap();
    if o.status.success() {
        assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), r#"["i1", "i3", "i4"]"#);
    }
}

// -- the skill's sweep.py --fast as the oracle ------------------------------------------------------------------------------
fn oracle() -> Option<PathBuf> {
    let d = PathBuf::from(std::env::var("MA_ORACLE_DIR").unwrap_or_else(|_| "/home/user/skills/master-agent".into()));
    d.join("sweep.py").is_file().then_some(d)
}

fn python() -> String {
    std::env::var("MA_ORACLE_PYTHON").unwrap_or_else(|_| "python3".into())
}

fn skill_fast(skill: &PathBuf, f: &Fixture) -> Option<String> {
    let o = Command::new(python())
        .arg("-I")
        .arg(skill.join("sweep.py"))
        .args(["--notes", &f.notes.display().to_string(), "--fast"])
        .env_clear()
        .env("PATH", f.path())
        .env("HOME", f.root())
        .env("CLAUDE_CODE_SESSION_ID", "master-session")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    if !o.status.success() {
        eprintln!("sweep.py failed: {}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
        return None;
    }
    // the skill also prints CD_ALERT fast-poll after 3 failed polls: a CD concept the window does not have
    Some(String::from_utf8_lossy(&o.stdout).lines().filter(|l| !l.starts_with("CD_ALERT\tfast-poll")).map(|l| format!("{l}\n")).collect())
}

fn norm(s: &str, f: &Fixture) -> String {
    s.replace(&f.root().display().to_string(), "<ROOT>")
}

fn state_core(f: &Fixture) -> Value {
    let mut s = f.state();
    for k in ["routed", "conflict", "ci_red", "merged"] {
        if let Some(o) = s[k].as_object_mut() {
            for v in o.values_mut() {
                if let Some(e) = v.as_object_mut() {
                    e.remove("dirty_told");
                }
            }
        }
    }
    json!({"routed": s["routed"], "conflict": s["conflict"], "ci_red": s["ci_red"], "merged": s["merged"]})
}

#[test]
fn the_tag_lines_equal_the_skills_sweep_fast_step_by_step() {
    let Some(skill) = oracle() else {
        eprintln!("skipped: the skill folder is absent");
        return;
    };
    let (py, rs) = (Fixture::new("github.com"), Fixture::new("github.com"));
    for f in [&py, &rs] {
        dirty_wt_c(f);
    }
    let mut compared = 0;
    let steps: Vec<(&str, Option<Value>, Option<&str>)> = vec![
        ("all four kinds at once", Some(world_with(A, false)), None),
        ("the same data again", None, None),
        ("a new head, still red and conflicting", Some(world_with("eeee5555eeee5555eeee5555eeee5555eeee5555", false)), None),
        ("a failing gh", None, Some("HTTP 502")),
        ("a failing gh, again", None, Some("HTTP 502")),
        ("a failing gh, 3rd: the skill's CD_ALERT is filtered", None, Some("HTTP 502")),
        ("recovered, nothing new", None, None),
    ];
    for (what, data, fail) in steps {
        for f in [&py, &rs] {
            if let Some(d) = &data {
                f.set_prs("gh", d.clone());
            }
            let p = f.data.join("fail");
            match fail {
                Some(t) => std::fs::write(p, t).unwrap(),
                None => {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        let want = match skill_fast(&skill, &py) {
            Some(w) => norm(&w, &py),
            None => {
                eprintln!("skipped: this python cannot run the skill's sweep.py (MA_ORACLE_PYTHON picks the interpreter)");
                return;
            }
        };
        let got = norm(&text(&lane(&rs).poll()), &rs);
        // the skill's fast lane never prints DIRTY (its full sweep does, differently): the window's own line
        let got_core: String = got.split_inclusive('\n').filter(|l| !l.starts_with("DIRTY\t")).collect();
        assert_eq!(got_core, want, "step: {what}");
        compared += want.lines().count();
    }
    assert!(compared >= 4, "the steps really printed something ({compared} lines)");
    assert_eq!(norm(&state_core(&rs).to_string(), &rs), norm(&state_core(&py).to_string(), &py), "the same state file keys");
}
