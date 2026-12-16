//! Python and Rust writers on one notes folder at the same time: no update is lost.
mod common;

use common::*;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::{Arc, Barrier};

/// `total` ops (a quarter each of items add, memory add, claim, own), split half and half between the skill's
/// Python (4 processes at a time) and this crate (2 threads), all against one focus, started together.
fn hammer(total: usize) {
    let skill = need_skill!();
    let sb = Sandbox::new();
    let side = Arc::new(sb.side("shared"));
    let who = Who::cli("H", "eeee5555-0000-4000-8000-0000000000ee");
    assert_eq!(
        run_rs(&side, &who, 0, &["focus", "join", "--title", "hammer"]).code,
        0
    );

    let ops: Vec<usize> = (0..total).collect();
    let python: Vec<usize> = ops.iter().cloned().filter(|i| i % 2 == 0).collect();
    let rust: Vec<usize> = ops.iter().cloned().filter(|i| i % 2 == 1).collect();
    let (py_threads, rs_threads) = (4, 2);
    let barrier = Arc::new(Barrier::new(py_threads + rs_threads));
    let mut handles = vec![];
    let make = |kind: &str, i: usize| -> Vec<String> {
        let (n, text) = (format!("op-{i}"), format!("op-{i}"));
        match i / 2 % 4 {
            0 => vec![
                "items",
                "add",
                "--kind",
                "later",
                "--due",
                "2027-01-01",
                &text,
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            1 => vec!["memory", "add", "--kind", "fact", &text]
                .into_iter()
                .map(String::from)
                .collect(),
            2 => vec![
                "focus",
                "claim",
                "--name",
                &n,
                "--path",
                &format!("dir{i}/f{kind}"),
            ]
            .into_iter()
            .map(String::from)
            .collect(),
            _ => vec![
                "focus",
                "own",
                "--worker",
                &format!("cli_{n}"),
                "--name",
                &n,
                "--branch",
                "b",
            ]
            .into_iter()
            .map(String::from)
            .collect(),
        }
    };
    for t in 0..py_threads {
        let (side, who, skill, barrier) =
            (side.clone(), who.clone(), skill.clone(), barrier.clone());
        let mine: Vec<usize> = python.iter().cloned().skip(t).step_by(py_threads).collect();
        let argvs: Vec<Vec<String>> = mine.iter().map(|i| make("py", *i)).collect();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            argvs
                .iter()
                .map(|a| {
                    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                    run_py(&skill, &side, &who, 0, &refs)
                })
                .collect::<Vec<Out>>()
        }));
    }
    for t in 0..rs_threads {
        let (side, who, barrier) = (side.clone(), who.clone(), barrier.clone());
        let mine: Vec<usize> = rust.iter().cloned().skip(t).step_by(rs_threads).collect();
        let argvs: Vec<Vec<String>> = mine.iter().map(|i| make("rs", *i)).collect();
        handles.push(std::thread::spawn(move || {
            barrier.wait();
            argvs
                .iter()
                .map(|a| {
                    let refs: Vec<&str> = a.iter().map(String::as_str).collect();
                    run_rs(&side, &who, 0, &refs)
                })
                .collect::<Vec<Out>>()
        }));
    }
    let outs: Vec<Out> = handles
        .into_iter()
        .flat_map(|h| h.join().unwrap())
        .collect();
    assert_eq!(outs.len(), total);
    let failed: Vec<&Out> = outs
        .iter()
        .filter(|o| {
            o.code != 0
                || o.lines
                    .iter()
                    .any(|l| l.starts_with("ERROR") || l.starts_with("STDERR"))
        })
        .collect();
    assert!(
        failed.is_empty(),
        "{} ops failed, first: {:?}",
        failed.len(),
        failed.first()
    );

    // what each kind of op must have left behind: every one of them, exactly once
    let kind_of = |i: usize| i / 2 % 4;
    let want = |k: usize| -> Vec<String> {
        (0..total)
            .filter(|i| kind_of(*i) == k)
            .map(|i| format!("op-{i}"))
            .collect()
    };
    let focus_dir = only_focus(&side);

    let items: Value =
        serde_json::from_str(&std::fs::read_to_string(focus_dir.join("items.json")).unwrap())
            .unwrap();
    let texts: Vec<&str> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["text"].as_str().unwrap())
        .collect();
    let ids: HashSet<&str> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(texts.len(), want(0).len(), "items lost or duplicated");
    assert_eq!(texts.iter().collect::<HashSet<_>>().len(), texts.len());
    assert_eq!(ids.len(), texts.len(), "an item id was handed out twice");
    assert_eq!(items["next"].as_i64().unwrap() as usize, texts.len() + 1);
    assert!(want(0).iter().all(|w| texts.contains(&w.as_str())));

    let focus: Value =
        serde_json::from_str(&std::fs::read_to_string(focus_dir.join("focus.json")).unwrap())
            .unwrap();
    let claims: HashSet<&str> = focus["claims"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    let workers: HashSet<&str> = focus["workers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    // an `own` after a `claim` of the same name would attach it; here the names are disjoint
    assert_eq!(
        claims,
        want(2).iter().map(String::as_str).collect::<HashSet<_>>(),
        "claims lost"
    );
    assert_eq!(
        workers,
        want(3).iter().map(String::as_str).collect::<HashSet<_>>(),
        "workers lost"
    );

    let mut log = std::fs::read_to_string(side.notes.join("notes.md")).unwrap();
    if let Ok(rd) = std::fs::read_dir(side.notes.join("archive")) {
        for e in rd.flatten() {
            log.push('\n');
            log.push_str(&std::fs::read_to_string(e.path()).unwrap());
        }
    }
    for w in want(1) {
        let needle = format!("fact: {w}\n");
        assert_eq!(
            log.matches(&needle).count(),
            1,
            "memory entry {w} lost or duplicated"
        );
    }
    assert!(
        !tree(&side.notes).keys().any(|k| k.ends_with(".tmp")),
        "a temp file was left behind"
    );
}

/// 1000 interleaved operations from Python and Rust writers lose no update.
#[test]
fn oracle_1000_interleaved_python_and_rust_ops_lose_no_update() {
    hammer(1000);
}

/// The same with 1000 operations each way (run by hand: `cargo test -- --ignored`).
#[test]
#[ignore]
fn oracle_2000_interleaved_ops_lose_no_update() {
    hammer(2000);
}
