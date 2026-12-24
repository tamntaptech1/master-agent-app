//! `notes`: the delivered notifications that are over are removed. The app says what still waits; the Swift half
//! (ios/App/NotesPlugin.swift, ios/Shared) finds them. The app's own plugin.
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall};
use serde_json::{json, Value};
use std::any::Any;

pub const NS: &str = "notes";

/// Each rule is `{"mac", "keep": ["master:pane:ask"]}`: a notification of that Mac goes unless `keep` names it.
pub fn tidy(cx: &mut Cx, rules: &[Value]) {
    cx.plugin(NS).notify("tidy", json!({ "rules": rules }));
}

/// Headless, the calls are kept: `plugin notes calls` hands them out, once.
#[derive(Default)]
pub struct Notes {
    calls: Vec<Value>,
}

impl Plugin for Notes {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, _: &mut Fake) {
        if call.op == "tidy" {
            self.calls.push(serde_json::from_str(&call.json).unwrap_or_default());
        }
    }
    fn agent(&mut self, _: &str, _: &Value, _: &mut Fake) -> Value {
        json!({ "ok": true, "calls": std::mem::take(&mut self.calls) })
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
