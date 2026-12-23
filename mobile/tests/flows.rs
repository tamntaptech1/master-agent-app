//! The sample data: every feature works with no Mac, and the rules of answering hold.
mod common;
use common::{start, start_sized, App};
use ma_mobile::{Action, Fail, Key, Screen, Tab};

fn sample(name: &str) -> App {
    let mut app = start(name);
    app.tap("sample");
    app
}

fn shop(pane: u64) -> Key {
    Key::new("sample-mbp", "shop", pane)
}

#[test]
fn an_answer_after_face_id_is_sent() {
    let mut app = sample("answer");
    app.chat(&shop(2));
    assert!(app.ask_of(&shop(2)).is_some());
    app.answer(&shop(2), 0);
    assert_eq!(app.ask_of(&shop(2)), None, "{}", app.see());
}

#[test]
fn without_face_id_nothing_is_sent() {
    let mut app = sample("face");
    app.chat(&shop(2));
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.answer(&shop(2), 0);
    assert!(app.ask_of(&shop(2)).is_some(), "an answer went out without Face ID");
}

#[test]
fn a_question_that_changed_is_refused_and_said() {
    let mut app = sample("changed");
    app.chat(&shop(3));
    let first = app.ask_of(&shop(3)).unwrap();
    app.answer(&shop(3), 0);
    let second = app.ask_of(&shop(3)).expect("the new question stays open");
    assert_ne!(first, second);
    assert!(app.see().contains("The question changed"), "{}", app.see());
    app.answer(&shop(3), 0);
    assert_eq!(app.ask_of(&shop(3)), None);
    assert!(!app.rt.app.chats[&shop(3)].stale, "the warning stays after the new question was answered");
}

#[test]
fn a_message_is_typed_sent_and_answered() {
    let mut app = sample("send");
    app.chat(&shop(4));
    app.cmd("focus composer:sample-mbp/shop/4");
    app.cmd("type Chạy lại test nhé");
    assert_eq!(app.rt.app.drafts.get(&shop(4)).map(String::as_str), Some("Chạy lại test nhé"));
    app.tap("send");
    assert!(!app.rt.app.drafts.contains_key(&shop(4)), "the draft stays until the Mac took it");
    assert!(app.see().contains("Chạy lại test nhé"));
}

#[test]
fn slash_commands_fill_the_composer() {
    let mut app = sample("commands");
    app.chat(&shop(4));
    app.tap("commands");
    app.tap("pick:0");
    assert!(app.rt.app.drafts.get(&shop(4)).is_some_and(|d| d.starts_with('/')), "{:?}", app.rt.app.drafts.get(&shop(4)));
}

#[test]
fn a_view_only_mac_offers_no_answer_and_no_composer() {
    let mut app = sample("view");
    app.act(Action::OpenChat(Key::new("sample-studio", "infra", 1)));
    let seen = app.see();
    assert!(!seen.contains("answer:") && !seen.contains("\"send\""), "{seen}");
}

#[test]
fn every_pane_and_tab_draws_on_a_phone_and_a_tablet() {
    for (name, w, h) in [("phone", 393.0, 852.0), ("tablet", 1180.0, 820.0), ("small", 375.0, 667.0)] {
        let mut app = start_sized(&format!("draw-{name}"), w, h);
        app.tap("sample");
        let panes: Vec<Key> = app.rt.app.macs.iter().flat_map(|m| m.saved.masters.iter().flat_map(move |x| x.panes.iter().map(move |p| Key::new(&m.saved.id, &x.id, p.pane)))).collect();
        assert!(panes.len() > 10);
        for key in &panes {
            app.act(Action::OpenMaster(key.mac.clone(), key.master.clone()));
            app.chat(key);
            app.act(Action::Back);
            app.act(Action::Back);
        }
        for tab in [Tab::Items, Tab::Settings, Tab::Masters] {
            app.act(Action::Tab(tab));
        }
        app.act(Action::LeaveSample);
        assert!(app.rt.app.macs.is_empty());
        assert!(app.see().contains("All your masters, here"), "{}", app.see());
    }
}

#[test]
fn the_demo_code_opens_the_demo_on_a_new_install() {
    let mut app = start("demoqr");
    app.cmd("plugin qr set {\"text\":\"masteragent://demo\"}");
    app.tap("pair");
    assert!(app.rt.app.sample_on(), "{}", app.see());
    assert!(app.see().contains("Demo"), "{}", app.see());
    assert!(app.rt.app.push_keys().is_empty());
    app.act(Action::LeaveSample);
    assert!(app.rt.app.macs.is_empty(), "{}", app.see());
}

#[test]
fn only_the_exact_demo_code_opens_the_demo() {
    let mut app = start("nearly");
    app.cmd("plugin qr set {\"text\":\"masteragent://demo/other\"}");
    app.tap("pair");
    let seen = app.see();
    assert!(!app.rt.app.sample_on(), "{seen}");
    assert_eq!(app.rt.app.nav.top(), &Screen::PairFail(Fail::NotOurs), "{seen}");
}

#[test]
fn a_code_from_somewhere_else_pairs_nothing() {
    let mut app = start("foreign");
    app.cmd("plugin qr set {\"text\":\"https://example.com/\"}");
    app.tap("pair");
    let seen = app.see();
    assert_eq!(app.rt.app.nav.top(), &Screen::PairFail(Fail::NotOurs), "{seen}");
    assert!(app.rt.app.macs.is_empty());
}

#[test]
fn a_long_command_is_shown_whole_in_the_question() {
    let mut app = sample("whole");
    app.chat(&shop(2));
    let seen = app.see();
    // the command wraps onto a second line: its last words are on screen
    for word in ["npm", "firebase", "deploy", "--only", "hosting"] {
        assert!(seen.contains(word), "{word} is missing: {seen}");
    }
}

#[test]
fn a_mac_too_old_asks_for_an_update_and_takes_no_answer() {
    let mut app = sample("old");
    app.rt.app.macs[0].upgrade = Some("mac".into());
    app.act(Action::OpenMaster("sample-mbp".into(), "shop".into()));
    assert!(matches!(app.rt.app.nav.top(), Screen::Update(_)), "{}", app.see());
    assert!(!app.rt.app.macs[0].can_control());
}

#[test]
fn a_picture_sent_alone_is_not_an_empty_bubble() {
    let mut app = sample("picture");
    app.chat(&shop(4));
    app.tap("commands");
    app.tap("photo");
    assert_eq!(app.rt.app.photos.len(), 1);
    app.tap("send");
    app.until("the message is in the chat", |a| a.rt.app.chats[&shop(4)].items.iter().any(|e| e.k == "user" && e.text == "1 photo"));
}

#[test]
fn a_tap_answers_the_question_its_card_showed_never_a_newer_one() {
    let mut app = sample("drawn");
    app.chat(&shop(3));
    let first = app.ask_of(&shop(3)).unwrap();
    app.answer(&shop(3), 0);
    let second = app.ask_of(&shop(3)).expect("the new question stays open");
    // a tap that was drawn with the first question arrives when the second one stands there
    app.act(Action::Answer(0, first));
    assert_eq!(app.ask_of(&shop(3)), Some(second), "{}", app.see());
}
