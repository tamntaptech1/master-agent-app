//! The detector on the real claude 2.1.348 screens captured in P0 (fixtures/screens): the S3 helpers must agree with
//! the heuristics that produced fixtures/screens/expected.json.
use ma_core::detect::{self, Inputs, Timing, S1};
use ma_core::screen::{Screen, Vt100Screen};
use ma_proto::Ui;
use serde_json::Value;
use std::path::PathBuf;

fn dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/screens")
}

fn size_of(name: &str) -> (u16, u16) {
    match name {
        "w80" => (24, 80),
        "w40" => (20, 40),
        "w200" => (50, 200),
        _ => (40, 120),
    }
}

fn names() -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir()).unwrap().filter_map(|e| {
        let n = e.unwrap().file_name().into_string().unwrap();
        n.strip_suffix(".ansi").map(|s| s.to_string())
    }).collect();
    v.sort();
    v
}

fn load(name: &str) -> Vt100Screen {
    let (r, c) = size_of(name);
    let mut s = Vt100Screen::new(r, c, 100);
    s.process(&std::fs::read(dir().join(format!("{name}.ansi"))).unwrap());
    s
}

#[test]
fn fixtures_replay_to_the_recorded_text() {
    for n in names() {
        let s = load(&n);
        let text = std::fs::read_to_string(dir().join(format!("{n}.txt"))).unwrap();
        let want: Vec<String> = text.lines().map(|l| l.trim_end().to_string()).collect();
        let got = s.rows();
        let strip = |v: &[String]| -> String { v.join("").chars().filter(|c| !c.is_whitespace()).collect() };
        assert_eq!(strip(&got), strip(&want), "fixture {n}");
    }
}

#[test]
fn fixtures_match_tmux_heuristics() {
    let exp: Value = serde_json::from_str(&std::fs::read_to_string(dir().join("expected.json")).unwrap()).unwrap();
    assert!(names().len() >= 10);
    for n in names() {
        let rows = load(&n).rows();
        let e = &exp[&n];
        let title = detect::dialog_title(&rows);
        let dialog = !title.is_empty() || detect::trust_options(&rows);
        assert_eq!(dialog, e["dialog_shown"], "{n} dialog_shown");
        assert_eq!(detect::busy_shown(&rows), e["busy_shown"], "{n} busy_shown");
        assert_eq!(title, e["dialog_title"].as_str().unwrap(), "{n} dialog_title");
        // the python prompt_shown has no permission/draft notion: compare it as is
        assert_eq!(detect::prompt_shown(&rows), e["prompt_shown"], "{n} prompt_shown");
        assert_eq!(matches!(detect::dialog_kind(&rows), Some(Ui::Trust)), e["trust_shown"], "{n} trust_shown");
    }
}

fn verdict(name: &str, s1: &S1, quiet_ms: u64) -> (Ui, bool, bool) {
    let s = load(name);
    let rows = s.rows();
    let draft = detect::draft_shown(&s);
    let v = detect::ui(&Inputs { rows: &rows, s1, quiet_ms, since_send_ms: None, draft }, &Timing::default());
    (v.ui, draft, v.healed)
}

#[test]
fn fixtures_ui_state_and_draft() {
    let none = S1::default();
    let table: [(&str, Ui, bool); 15] = [
        ("trust", Ui::Trust, false),
        ("permission", Ui::Permission, false),
        ("idle", Ui::Idle, false),
        ("done", Ui::Idle, false),
        ("interrupted", Ui::Idle, false),
        ("cancelled", Ui::Idle, false),
        ("busy", Ui::Busy, false),
        ("busy_tool", Ui::Busy, false),
        ("draft", Ui::Idle, true),
        ("multiline_draft", Ui::Idle, true),
        ("vn_draft", Ui::Idle, true),
        ("slash_menu", Ui::Idle, true),
        // the resize recordings were taken with a "/" still typed in the box
        ("w80", Ui::Idle, true),
        ("w40", Ui::Idle, true),
        ("w200", Ui::Idle, true),
    ];
    for (n, ui, draft) in table {
        let (got_ui, got_draft, _) = verdict(n, &none, 1000);
        assert_eq!((got_ui, got_draft), (ui, draft), "fixture {n}");
    }
}

#[test]
fn empty_box_placeholder_is_not_a_draft() {
    // P0: the placeholder after the prompt is dim and the text changes per launch
    assert!(!detect::draft_shown(&load("idle")));
    assert!(!detect::draft_shown(&load("done")));
    assert!(detect::draft_shown(&load("draft")));
}

#[test]
fn interrupt_without_stop_hook_heals_busy() {
    // P0: Esc mid-turn sends UserPromptSubmit but no Stop: S1 stays busy, the idle screen must win after the silence
    let mut s1 = S1::default();
    s1.on_hook("UserPromptSubmit", &Value::Null);
    assert!(s1.busy);
    assert_eq!(verdict("interrupted", &s1, 500).0, Ui::Busy, "quiet too short: still busy");
    let (ui, _, healed) = verdict("interrupted", &s1, 2500);
    assert_eq!((ui, healed), (Ui::Idle, true));
    // a real busy screen is not healed by silence alone
    assert_eq!(verdict("busy_tool", &s1, 5000).0, Ui::Busy);
}

#[test]
fn hooks_drive_s1() {
    let mut s1 = S1::default();
    let payload = serde_json::json!({"session_id": "abc", "transcript_path": "/tmp/x.jsonl"});
    s1.on_hook("SessionStart", &payload);
    assert_eq!(s1.session_id.as_deref(), Some("abc"));
    s1.on_hook("PostToolUse", &Value::Null);
    assert!(!s1.busy, "a late tool hook must not make an idle pane busy");
    s1.on_hook("UserPromptSubmit", &Value::Null);
    s1.on_hook("Notification", &serde_json::json!({"message": "Claude needs your permission"}));
    assert!(s1.busy && s1.attention.is_some());
    s1.on_hook("Stop", &Value::Null);
    assert!(!s1.busy && s1.stops == 1 && s1.attention.is_none());
}

#[test]
fn attention_title_is_the_question_a_pane_waits_on() {
    let perm = load("permission").rows();
    assert_eq!(detect::permission_title(&perm), "Do you want to proceed?");
    assert_eq!(detect::attention_title(&perm, Ui::Permission), "Do you want to proceed?");
    assert!(detect::permission_shown(&perm));
    let trust = load("trust").rows();
    assert!(detect::attention_title(&trust, Ui::Trust).starts_with("Quick safety check: Is this a project you created or one you trust?"));
    // a pane that waits for nothing has no question, whatever is on its screen
    assert_eq!(detect::attention_title(&perm, Ui::Idle), "");
    assert_eq!(detect::attention_title(&trust, Ui::Busy), "");
    assert_eq!(detect::attention_title(&load("idle").rows(), Ui::Permission), "");
    assert!(!detect::permission_shown(&load("idle").rows()));
}
