//! The app against a real hub over a real socket: `master-agent hub demo`, with a HOME and folders of its own.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test hub`; without it the test says so and passes.
mod common;
use common::{start, App};
use ma_mobile::{Action, Key, Net, Screen};
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};

struct Hub {
    child: Child,
    url: String,
    home: std::path::PathBuf,
}

impl Hub {
    fn start(bin: &str) -> Hub {
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let home = std::env::temp_dir().join(format!("ma-mobile-hubhome-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        // nothing of the person's: no HOME, socket or state of theirs can be reached from here
        let mut child = Command::new(bin)
            .args(["hub", "demo", "--listen", &format!("127.0.0.1:{port}")])
            .env_clear()
            .env("HOME", &home)
            .env("MASTER_AGENT_HUB_DIR", home.join("hub"))
            .env("MASTER_AGENT_NO_UPDATE", "1")
            // an address nothing listens on: enough for the welcome to name a relay, so that the app asks about notifications
            .env("MASTER_AGENT_RELAY", "http://127.0.0.1:9")
            .stdout(Stdio::piped())
            .spawn()
            .expect("cannot start the hub");
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let url = lines.map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");
        Hub { child, url, home }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        // SIGTERM, so that the demo removes its own folder
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

fn key(app: &App, name: &str) -> Key {
    let mac = &app.rt.app.macs[0];
    let w = mac.saved.masters.iter().find(|w| w.id == "shop" || w.name == "shop-app").expect("shop-app");
    let p = w.panes.iter().find(|p| p.name == name).expect(name);
    Key::new(&mac.saved.id, &w.id, p.pane)
}

#[test]
fn pair_read_answer_and_send_over_a_real_hub() {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return;
    };
    let hub = Hub::start(&std::fs::canonicalize(bin).unwrap().display().to_string());
    let mut app = start("hub");
    app.cmd(&format!("plugin qr set {}", serde_json::json!({"text": hub.url})));
    app.tap("pair");
    app.until("the Mac is paired and says its windows", |a| {
        a.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.saved.masters.len() == 3)
    });
    assert!(matches!(app.rt.app.nav.top(), Screen::Paired(_)), "{}", app.see());
    assert_eq!(app.rt.app.macs[0].saved.name, "Demo Mac");
    assert!(app.rt.app.macs[0].can_control());
    // "Open" asks about notifications, once, when the Mac can send them
    app.tap(&format!("open-paired:{}", app.rt.app.macs[0].saved.id));
    assert!(matches!(app.rt.app.nav.top(), Screen::Consent), "{}", app.see());
    app.tap("consent:false");
    assert!(matches!(app.rt.app.nav.top(), Screen::Home), "{}", app.see());

    // a question, answered: the worker goes on
    let publish = key(&app, "publish-build");
    app.chat(&publish);
    app.until("the chat loads", |a| a.rt.app.chats.get(&publish).is_some_and(|c| !c.items.is_empty()));
    assert!(app.ask_of(&publish).is_some());
    app.answer(&publish, 0);
    app.until("the question goes away", |a| a.ask_of(&publish).is_none());

    // one that changed under the finger: refused, said, and nothing sent
    let migrate = key(&app, "schema-migrate");
    app.chat(&migrate);
    let first = app.ask_of(&migrate).unwrap();
    app.answer(&migrate, 0);
    app.until("the refusal and the new question", |a| a.rt.app.chats.get(&migrate).is_some_and(|c| c.stale) && a.ask_of(&migrate).is_some_and(|id| id != first));
    app.answer(&migrate, 0);
    app.until("the new question is answered", |a| a.ask_of(&migrate).is_none());

    // a message and its reply
    let tests = key(&app, "checkout-tests");
    app.chat(&tests);
    app.until("the chat loads", |a| a.rt.app.chats.get(&tests).is_some_and(|c| !c.items.is_empty()));
    app.cmd(&format!("focus composer:{}/{}/{}", tests.mac, tests.master, tests.pane));
    app.cmd("type Chạy lại toàn bộ test");
    // with a picture from the picker, which goes along and leaves the composer
    app.tap("commands");
    app.tap("photo");
    app.until("the picture is attached", |a| a.rt.app.photos.len() == 1);
    app.tap("send");
    app.until("the Mac took the picture", |a| a.rt.app.photos.is_empty());
    app.until("the message is in the chat", |a| {
        !a.rt.app.drafts.contains_key(&tests) && a.rt.app.chats[&tests].items.iter().any(|e| e.k == "user" && e.text == "Chạy lại toàn bộ test")
    });

    // the commands come from the Mac
    app.tap("commands");
    app.until("the command list", |a| a.see().contains("pick:0"));
    app.act(Action::CloseSheet);

    // a new launch of the app reconnects with what it kept (the key stays in the Keychain's stand-in: the same run)
    app.act(Action::Retry(publish.mac.clone()));
    app.until("back online", |a| a.rt.app.macs[0].net == Net::Online);

    // the Mac goes away: what it last said stays on screen, and nothing can be sent
    app.act(Action::Back);
    let mac = publish.mac.clone();
    while app.rt.app.nav.can_pop() {
        app.act(Action::Back);
    }
    app.act(Action::OpenMaster(mac, publish.master.clone()));
    drop(hub);
    app.until("the Mac is said to be away", |a| a.see().contains("is not answering"));
    assert!(app.see().contains("publish-build") && app.see().contains("Try now"), "{}", app.see());
}
