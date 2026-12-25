//! Remote access: the app against a real hub and the real relay code on 127.0.0.1 (relay/test/local.mjs, which needs `node`). The relay asks
//! for a pass and takes any transaction: the App Store's part is played by `plugin remote state`.
//!
//! `MA_HUB_BIN=../target/debug/master-agent cargo test --test anywhere`; without it each test says so and passes.
mod common;
use base64::Engine as _;
use common::{start, App};
use ma_mobile::{Net, Screen};
use std::io::{BufRead, BufReader};
use std::process::{Child, ChildStdin, Command, Stdio};

struct Relay {
    child: Child,
    tap: std::path::PathBuf,
    /// closing it ends the relay
    _stdin: ChildStdin,
    url: String,
}

impl Relay {
    /// `tap`: where it writes down everything it is given or passes on.
    fn start(tap: &std::path::Path) -> Relay {
        let script = concat!(env!("CARGO_MANIFEST_DIR"), "/../relay/test/local.mjs");
        let mut child = Command::new("node").arg(script).env("MA_REQUIRE_PASS", "1").env("MA_FAKE_PASS", "1").env("MA_RELAY_TAP", tap).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().expect("cannot start node");
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let port = lines.next().unwrap().unwrap();
        std::thread::spawn(move || lines.for_each(drop));
        let stdin = child.stdin.take().unwrap();
        Relay { child, tap: tap.to_path_buf(), _stdin: stdin, url: format!("http://127.0.0.1:{port}") }
    }
}

impl Drop for Relay {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.tap);
    }
}

struct Hub {
    child: Child,
    url: String,
    home: std::path::PathBuf,
}

impl Hub {
    fn start(bin: &str, relay: &str, name: &str) -> Hub {
        let home = std::env::temp_dir().join(format!("ma-mobile-anywhere-{name}-{}", std::process::id()));
        std::fs::create_dir_all(&home).unwrap();
        let mut child = Command::new(bin)
            .args(["hub", "demo", "--listen", "127.0.0.1:0"])
            .env_clear()
            .env("HOME", &home)
            .env("MASTER_AGENT_HUB_DIR", home.join("hub"))
            .env("MASTER_AGENT_NO_UPDATE", "1")
            .env("MASTER_AGENT_RELAY", relay)
            .stdout(Stdio::piped())
            .spawn()
            .expect("cannot start the hub");
        let lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let url = lines.map_while(Result::ok).find(|l| l.starts_with("masteragent://")).expect("no pairing URL");
        assert!(url.contains("&r=") && url.contains("&m="), "the code offers no relay: {url}");
        Hub { child, url, home }
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        let _ = Command::new("kill").arg(self.child.id().to_string()).status();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.home);
    }
}

/// A relay, a hub that uses it, and the app; `None` without a hub to run.
fn world(name: &str) -> Option<(Relay, Hub, App)> {
    let Ok(bin) = std::env::var("MA_HUB_BIN") else {
        eprintln!("skipped: set MA_HUB_BIN to a master-agent binary");
        return None;
    };
    let tap = std::env::temp_dir().join(format!("ma-mobile-anywhere-{name}-{}.tap", std::process::id()));
    let _ = std::fs::remove_file(&tap);
    let relay = Relay::start(&tap);
    let hub = Hub::start(&std::fs::canonicalize(bin).unwrap().display().to_string(), &relay.url, name);
    Some((relay, hub, start(name)))
}

fn scan(app: &mut App, url: &str) {
    app.cmd(&format!("plugin qr set {}", serde_json::json!({ "text": url })));
    app.tap("pair");
}

/// What the App Store answers: a subscription whose period ends `ends_in` seconds from now.
fn subscribed(app: &mut App, ends_in: i64) {
    let until = ma_mobile::now_ms() as i64 + ends_in * 1000;
    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(format!("{{\"expiresDate\":{until}}}"));
    app.cmd(&format!("plugin remote state {}", serde_json::json!({ "price": "$0.99", "trial": false, "active": true, "until": until, "renews": true, "jws": format!("e30.{payload}.sig") })));
}

fn online(app: &App, via: &str) -> bool {
    app.rt.app.macs.first().is_some_and(|m| m.net == Net::Online && m.via.as_deref() == Some(via) && m.saved.masters.len() == 3)
}

/// Leaves the screens a new pairing shows.
fn home(app: &mut App) {
    let mac = app.rt.app.macs[0].saved.id.clone();
    app.tap(&format!("open-paired:{mac}"));
    if matches!(app.rt.app.nav.top(), Screen::Consent) {
        app.tap("consent:false");
    }
}

#[test]
fn away_from_the_mac_pairing_is_free_and_the_subscription_opens_the_way() {
    let Some((_relay, hub, mut app)) = world("away") else { return };
    app.rt.app.relay_only = true;
    scan(&mut app, &hub.url);
    app.until("paired through the relay, then asked for a pass", |a| a.rt.app.macs.first().is_some_and(|m| m.pass_needed));
    home(&mut app);
    let seen = app.see();
    assert!(seen.contains("away from its Wi-Fi") && seen.contains("Get remote access"), "{seen}");
    assert_eq!(app.rt.app.macs[0].via, None);

    // the sheet says the price the store says, the trial, how to stop and the two documents
    app.cmd("plugin remote calls");
    app.tap("subscribe");
    app.cmd(&format!("plugin remote state {}", serde_json::json!({ "price": "$0.99", "trial": true })));
    let sheet = app.see();
    for words in ["Try 7 days free", "Restore purchases", "Terms of Use", "Privacy Policy"] {
        assert!(sheet.contains(words), "{words} is not on the sheet: {sheet}");
    }
    app.tap("buy");
    app.tap("restore");
    let calls = app.cmd("plugin remote calls");
    assert!(calls.contains("\"buy\"") && calls.contains("\"restore\""), "{calls}");

    // a period that is over opens nothing: the offer stays
    app.cmd("plugin remote calls");
    subscribed(&mut app, -60);
    // on the relay's "no" the app asks the store again
    app.until("the relay has said no", |a| a.cmd("plugin remote calls").contains("\"status\""));
    assert!(app.rt.app.macs[0].pass_needed && app.rt.app.macs[0].net != Net::Online);

    subscribed(&mut app, 3600);
    app.until("online through the relay", |a| online(a, "relay"));
    assert!(app.rt.app.sheet.is_none() && !app.rt.app.macs[0].pass_needed);
    app.until("the way and the time are said", |a| a.see().contains("Internet · "));
    app.tap("tab:settings");
    let seen = app.see();
    assert!(seen.contains("Control · Internet") && seen.contains("Manage subscription"), "{seen}");
}

#[test]
fn on_the_macs_network_the_relay_is_left_alone_and_it_takes_over_when_no_address_answers() {
    let Some((_relay, hub, mut app)) = world("near") else { return };
    scan(&mut app, &hub.url);
    app.until("paired on the network", |a| online(a, "wifi"));
    assert!(app.rt.app.macs[0].saved.remote.is_some() && !app.rt.app.macs[0].saved.outdated);
    home(&mut app);
    app.until("the way is said", |a| a.see().contains("Wi-Fi · "));
    subscribed(&mut app, 3600);
    // a second is what the addresses get before the relay is tried
    for _ in 0..50 {
        app.settle();
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    assert!(online(&app, "wifi"));

    // the address is gone (another network): the relay, with a pass
    let real = app.rt.app.macs[0].saved.addrs.clone();
    app.rt.app.macs[0].saved.addrs = vec!["127.0.0.1:1".into()];
    app.cmd("plugin lifecycle Background {}");
    app.cmd("plugin lifecycle Foreground {}");
    app.until("online through the relay", |a| online(a, "relay"));

    // back home: the phone notices the change of network and moves to the address
    assert!(!real.is_empty() && app.rt.app.macs[0].saved.addrs.iter().any(|a| real.contains(a)), "the welcome named the Mac's address");
    app.cmd("plugin remote path {}");
    app.until("back on the network", |a| online(a, "wifi"));
}

/// Away from the Mac the app offers to unlock it, and does; the relay sees neither the password nor the request.
#[test]
fn away_from_the_mac_the_app_unlocks_it_and_the_relay_sees_only_ciphertext() {
    let Some((relay, hub, mut app)) = world("unlock") else { return };
    app.rt.app.relay_only = true;
    subscribed(&mut app, 3600);
    scan(&mut app, &hub.url);
    app.until("online through the relay", |a| online(a, "relay"));
    home(&mut app);
    let id = app.rt.app.macs[0].saved.id.clone();
    app.until("the button, over the relay", |a| a.rt.app.macs[0].locked && a.see().contains("Unlock Mac"));
    // the demo's screen opens for this and nothing else
    app.cmd(&format!("plugin unlock set {}", serde_json::json!({ "type": "demo" })));
    app.tap(&format!("unlock-mac:{id}"));
    app.until("unlocked", |a| !a.rt.app.macs[0].locked && !a.rt.app.macs[0].unlocking);
    assert_eq!(app.rt.app.macs[0].via.as_deref(), Some("relay"));
    assert_eq!(app.rt.app.toast.as_ref().map(|t| t.0.as_str()), Some("Mac unlocked."));

    let seen = std::fs::read_to_string(&relay.tap).unwrap();
    assert!(seen.contains(r#"\"t\":\"auth\""#), "the tap sees the wire: {seen}");
    for plain in ["password", r#"unlock\""#, r#"\"demo\""#, "locked"] {
        assert!(!seen.contains(plain), "the relay saw {plain:?}: {seen}");
    }
    for line in seen.lines() {
        let v: serde_json::Value = serde_json::from_str(line).unwrap();
        if let Some(bytes) = v["data"].as_str().and_then(|d| base64::engine::general_purpose::STANDARD.decode(d).ok()) {
            let text = String::from_utf8_lossy(&bytes);
            assert!(!text.contains("\"op\"") && !text.contains("demo"), "a message that is not sealed: {line}");
        }
    }
}
