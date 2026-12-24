//! The model pill over the message box: what the session runs on, and changing it.
mod common;
use common::{start, App};
use ma_mobile::{Action, Key};

fn shop(name: &str, pane: u64) -> (App, Key) {
    let mut app = start(name);
    app.tap("sample");
    let key = Key::new("sample-mbp", "shop", pane);
    app.chat(&key);
    (app, key)
}

fn on(app: &App, key: &Key) -> (String, Option<String>) {
    let m = app.rt.app.pane(key).unwrap().2.model.clone().unwrap();
    (m.name, m.effort)
}

#[test]
fn the_pill_names_the_model_and_the_picker_changes_it() {
    let (mut app, key) = shop("model-worker", 4);
    let seen = app.see();
    assert!(seen.contains("Model: Sonnet 5.6 High") && seen.contains("stop:"), "{seen}");
    app.tap(&format!("models:{}/{}/{}", key.mac, key.master, key.pane));
    let seen = app.see();
    assert!(seen.contains("For this session only") && !seen.contains("Haiku 4.5"), "{seen}");
    app.tap("more-models");
    assert!(app.see().contains("Haiku 4.5"), "{}", app.see());
    app.tap("model:0");
    app.tap("effort:max");
    app.tap("use-model");
    assert_eq!(on(&app, &key), ("Opus 5.6".into(), Some("max".into())));
    assert!(app.rt.app.sheet.is_none() && app.rt.app.switching.is_none());

    // a model without effort levels offers none and sends none
    app.tap(&format!("models:{}/{}/{}", key.mac, key.master, key.pane));
    app.tap("more-models");
    app.tap("model:4");
    assert!(!app.see().contains("effort:"), "{}", app.see());
    app.tap("use-model");
    assert_eq!(on(&app, &key), ("Haiku 4.5".into(), None));
}

#[test]
fn the_master_has_the_pill_too_and_a_phone_that_only_views_cannot_change_it() {
    let (mut app, key) = shop("model-master", 1);
    assert!(app.see().contains("Model: Opus 5.6 High"), "{}", app.see());
    app.act(Action::Back);
    app.act(Action::OpenMaster("sample-mbp".into(), "shop".into()));
    assert!(app.see().contains("Model: Opus 5.6 High"), "the window's message box is the master's: {}", app.see());

    app.rt.app.macs.iter_mut().for_each(|m| m.saved.mode = "view".into());
    app.settle();
    app.act(Action::Models(key));
    assert!(app.rt.app.sheet.is_none());
    assert!(!app.see().contains("models:"), "{}", app.see());
}

#[test]
fn right_after_a_command_at_the_mac_the_picker_finds_the_model_by_its_name() {
    let (mut app, key) = shop("model-named", 4);
    for m in &mut app.rt.app.macs {
        for p in m.saved.masters.iter_mut().flat_map(|w| &mut w.panes) {
            p.model = Some(serde_json::from_value(serde_json::json!({"id": "", "name": "Opus 5.6"})).unwrap());
        }
    }
    app.settle();
    assert!(app.see().contains("Model: Opus 5.6"), "{}", app.see());
    app.tap(&format!("models:{}/{}/{}", key.mac, key.master, key.pane));
    assert!(app.see().contains("Use Opus 5.6"), "{}", app.see());
}

#[test]
fn an_older_mac_shows_no_pill() {
    let (mut app, key) = shop("model-old", 4);
    for m in &mut app.rt.app.macs {
        m.saved.masters.iter_mut().flat_map(|w| &mut w.panes).for_each(|p| p.model = None);
    }
    app.settle();
    let seen = app.see();
    assert!(!seen.contains("Model:") && !seen.contains("models:"), "{seen}");
    app.act(Action::Models(key));
    assert!(app.rt.app.sheet.is_none());
}
