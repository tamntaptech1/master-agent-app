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
            fx.emit("picked", json!({ "images": ["/9j/4AAQSkZJRgABAQAAAQABAAD/2wBDABALDA4MChAODQ4SERATGCgaGBYWGDEjJR0oOjM9PDkzODdASFxOQERXRTc4UG1RV19iZ2hnPk1xeXBkeFxlZ2P/2wBDARESEhgVGC8aGi9jQjhCY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2NjY2P/wAARCAAGAAgDASIAAhEBAxEB/8QAHwAAAQUBAQEBAQEAAAAAAAAAAAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAkM2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKTlJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QAHwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdhcRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hpanN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDNooopHmn/2Q=="] }));
        }
    }
    fn as_any(&mut self) -> &mut dyn Any {
        self
    }
}
