mod common;
mod scenarios;

use common::*;
use serde_json::Value;

fn golden(name: &str) -> Value {
    serde_json::from_str(
        &std::fs::read_to_string(golden_path(name))
            .unwrap_or_else(|_| panic!("missing golden {name}: run with MASTER_AGENT_RECORD=1")),
    )
    .unwrap()
}

fn check(name: &str, steps: Vec<Step>) {
    let skill = need_skill!();
    let rec = run_both(&skill, &steps);
    if std::env::var("MASTER_AGENT_RECORD").as_deref() == Ok("1") {
        std::fs::create_dir_all(golden_path("")).unwrap();
        std::fs::write(
            golden_path(name),
            serde_json::to_string_pretty(&rec.to_json()).unwrap() + "\n",
        )
        .unwrap();
    }
}

fn golden_check(name: &str, steps: Vec<Step>) {
    let rec = run_rust_only(&steps).to_json();
    let want = golden(name);
    assert_eq!(
        rec["steps"].as_array().unwrap().len(),
        want["steps"].as_array().unwrap().len()
    );
    for (i, (r, w)) in rec["steps"]
        .as_array()
        .unwrap()
        .iter()
        .zip(want["steps"].as_array().unwrap())
        .enumerate()
    {
        assert_eq!(
            r, w,
            "step {i} differs from the Python skill's recorded output"
        );
    }
    assert_eq!(
        rec["tree"], want["tree"],
        "files differ from the Python skill's recorded files"
    );
}

/// Every step of the main scenario prints the same TAG lines and leaves the same bytes as the skill's Python.
#[test]
fn oracle_main_scenario_matches_python() {
    check("main.json", scenarios::main_scenario());
}

#[test]
fn oracle_rotation_matches_python() {
    check("rotation.json", scenarios::rotation_scenario());
}

/// Same, against the recorded Python output: runs without the skill installed.
#[test]
fn golden_main_scenario_matches_recorded_python() {
    golden_check("main.json", scenarios::main_scenario());
}

#[test]
fn golden_rotation_matches_recorded_python() {
    golden_check("rotation.json", scenarios::rotation_scenario());
}
