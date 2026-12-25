//! `unlock`: the Mac's login password, kept only in this phone's Keychain behind Face ID. The app's own plugin: Swift half in
//! ios/App/UnlockPlugin.swift. The app sees the password only on its way to the Mac, and nothing that is logged shows it.
use rustcanvas::plugin::{Fake, Token};
use rustcanvas::{Cx, Plugin, PluginCall, PluginEvent};
use serde_json::{json, Value};
use std::any::Any;
use std::collections::BTreeMap;

pub const NS: &str = "unlock";

fn call(cx: &mut Cx, op: &str, mac: &str, name: &str) -> Token {
    cx.plugin(NS).call(op, json!({ "mac": mac, "name": name }))
}

/// Face ID, then the password kept for this Mac.
pub fn read(cx: &mut Cx, mac: &str, name: &str) -> Token {
    call(cx, "read", mac, name)
}

/// Ask for the password in a system prompt and keep it.
pub fn save(cx: &mut Cx, mac: &str, name: &str) -> Token {
    call(cx, "save", mac, name)
}

pub fn forget(cx: &mut Cx, mac: &str) {
    call(cx, "forget", mac, "");
}

#[derive(Debug, PartialEq)]
pub enum UnlockEvent {
    /// Face ID passed. None: nothing is kept for this Mac.
    Password { token: Token, password: Option<String> },
    Saved { token: Token },
    /// `cancelled`, or why the phone could not.
    Failed { token: Token, why: String },
}

impl UnlockEvent {
    pub fn parse(ev: &PluginEvent) -> Option<Self> {
        if ev.ns != NS {
            return None;
        }
        let token = ev.token()?;
        if let Some(why) = ev.error() {
            return Some(UnlockEvent::Failed { token, why });
        }
        let v = ev.value();
        match v.get("password") {
            Some(p) => Some(UnlockEvent::Password { token, password: p.as_str().map(String::from) }),
            None => (v["saved"] == true).then_some(UnlockEvent::Saved { token }),
        }
    }
}

/// Headless: passwords in memory, and the person passes Face ID and types `fake-password` until a test says otherwise
/// (`plugin unlock set {"fail":"cancelled","type":"…"}`).
#[derive(Default)]
pub struct Unlock {
    kept: BTreeMap<String, String>,
    refuse: Option<String>,
    typed: Option<String>,
}

impl Plugin for Unlock {
    fn ns(&self) -> &'static str {
        NS
    }

    fn fake(&mut self, call: &PluginCall, fx: &mut Fake) {
        let v = call.value();
        let mac = v["mac"].as_str().unwrap_or_default().to_string();
        if let (Some(why), "read" | "save") = (&self.refuse, call.op.as_str()) {
            return fx.fail(call.token, why);
        }
        match call.op.as_str() {
            "read" => fx.reply(call.token, json!({ "password": self.kept.get(&mac) })),
            "save" => {
                self.kept.insert(mac, self.typed.clone().unwrap_or_else(|| "fake-password".into()));
                fx.reply(call.token, json!({ "saved": true }));
            }
            "forget" => {
                self.kept.remove(&mac);
                fx.reply(call.token, json!({}));
            }
            other => fx.fail(call.token, &format!("unknown op '{other}'")),
        }
    }

    fn agent(&mut self, op: &str, args: &Value, _: &mut Fake) -> Value {
        if op != "set" {
            return json!({ "error": "ops: set {fail?, type?}" });
        }
        self.refuse = args["fail"].as_str().map(str::to_string);
        self.typed = args["type"].as_str().map(str::to_string);
        json!({ "ok": true })
    }

    fn redact(&self, _: &str, json: &Value) -> Value {
        let mut v = json.clone();
        if v["password"].is_string() {
            v["password"] = json!("<hidden>");
        }
        v
    }

    fn state(&self) -> Value {
        json!({ "kept": self.kept.len() })
    }

    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
