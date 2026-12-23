//! What the app must never do: approve what it cannot show, answer twice, drop its own guard or its key for a stranger.
mod common;
use common::{start, App};
use ma_mobile::{Action, Key, Switch};

fn sample(name: &str) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", 2);
    app.chat(&key);
    (app, key)
}

/// The Mac says it cannot show all of a question: the card offers no choice, only cancelling it.
#[test]
fn a_blind_question_offers_no_yes() {
    let (mut app, key) = sample("blind");
    let mac = &mut app.rt.app.macs[0];
    let pane = mac.saved.masters.iter_mut().find(|m| m.id == key.master).unwrap().panes.iter_mut().find(|p| p.pane == key.pane).unwrap();
    let ask = pane.ask.as_mut().unwrap();
    let id = ask.id.clone();
    (ask.blind, ask.options) = ("cut".into(), vec![]);
    app.settle();
    let seen = app.see();
    assert!(seen.contains("Cancel the question"), "{seen}");
    assert!(!seen.contains(&format!("answer:0:{id}")) && !seen.contains("\"Enter\""), "{seen}");
}

#[test]
fn switching_face_id_off_takes_face_id() {
    let mut app = start("faceoff");
    app.tap("sample");
    app.cmd("plugin biometric set {\"fail\":\"cancelled\"}");
    app.act(Action::Toggle(Switch::FaceId));
    assert!(app.rt.app.settings.face_id, "switched off without Face ID");
    app.cmd("plugin biometric set {}");
    app.act(Action::Toggle(Switch::FaceId));
    assert!(!app.rt.app.settings.face_id);
    app.act(Action::Toggle(Switch::FaceId));
    assert!(app.rt.app.settings.face_id, "switching it on asks nothing");
}

/// What "always allow" covers is said at the end of the choice: nothing of the question or its choices is cut off with an ellipsis.
#[test]
fn a_long_question_and_choice_are_drawn_to_their_end() {
    let (mut app, key) = sample("long");
    let mac = &mut app.rt.app.macs[0];
    let pane = mac.saved.masters.iter_mut().find(|m| m.id == key.master).unwrap().panes.iter_mut().find(|p| p.pane == key.pane).unwrap();
    let ask = pane.ask.as_mut().unwrap();
    ask.title = format!("{}TITLE-END", "a question that goes on ".repeat(14));
    ask.options[0].text = format!("{}CHOICE-END", "and does not ask again ".repeat(14));
    app.settle();
    let seen = app.see();
    for end in ["TITLE-END", "CHOICE-END"] {
        assert!(seen.contains(end), "{end} is not on screen: {seen}");
    }
}
