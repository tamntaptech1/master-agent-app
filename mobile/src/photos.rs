//! `photos`: the system photo picker, for pictures sent with a message. The app's own plugin: Swift half in ios/App/PhotosPlugin.swift.
use rustcanvas::plugin::Fake;
use rustcanvas::{Cx, Plugin, PluginCall, PluginEvent};
use serde_json::json;
use std::any::Any;

pub const NS: &str = "photos";

/// Picks up to `max` pictures. They arrive as one `picked` event, each a JPEG in base64.
pub fn pick(cx: &mut Cx, max: usize) {
    cx.plugin(NS).call("pick", json!({ "max": max }));
}

pub fn parse(ev: &PluginEvent) -> Option<Vec<String>> {
    (ev.ns == NS && ev.name == "picked").then(|| ev.value()["images"].as_array().into_iter().flatten().filter_map(|v| v.as_str().map(String::from)).collect())
}

/// Headless, the picker returns one tiny picture.
#[derive(Default)]
pub struct Photos;

impl Plugin for Photos {
    fn ns(&self) -> &'static str {
        NS
    }
    fn fake(&mut self, call: &PluginCall, fx: &mut Fake) {
        if call.op == "pick" {
            fx.emit("picked", json!({ "images": ["/9j/4AAQSkZJRg=="] }));
        }
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
