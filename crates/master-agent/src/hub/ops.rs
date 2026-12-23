//! What a window does for a device: the reads and writes of the panes it owns. The hub has already checked who asks and what it may do
//! (server.rs); here each write goes through the same guards as everywhere else (a dialog, a busy pane, typed text on the Mac).
use crate::remote::{self, conn::How};
use ma_core::Manager;
use ma_master::worker_redact::redact;
use serde_json::{json, Value};
use std::path::PathBuf;

/// The keys a device may press. Words are typed by `send`, which knows what is on the screen.
pub const KEYS: [&str; 10] = ["Up", "Down", "Left", "Right", "Enter", "Esc", "Tab", "Space", "Backspace", "C-c"];
const SCREEN_LINES: usize = 200;

fn no(code: &str, error: impl Into<String>) -> Value {
    json!({"ok": false, "code": code, "error": error.into()})
}

pub fn handle(m: &Manager, images: &remote::images::Store, req: &Value) -> Value {
    let op = req["op"].as_str().unwrap_or("");
    let Some(pane) = req["pane"].as_u64().and_then(|p| m.pane(p as u32).ok()) else { return no("no_pane", "no such pane") };
    let transcript = || pane.state()["transcript"].as_str().filter(|p| !p.is_empty()).map(PathBuf::from);
    match op {
        // the chat: the end of the transcript, what was added after `after`, or the page before `before`
        "feed" => {
            let path = transcript();
            let pics = (req["pics"] == true).then(remote::pics::Pics::new);
            let older = req["before"].as_u64();
            let after = req["after"].as_u64();
            let feed = path.as_deref().and_then(|p| match older {
                Some(before) => remote::feed::read_older(p, before, pics),
                None => remote::feed::read_with(p, after, pics),
            });
            match feed {
                Some(f) => json!({"ok": true, "items": f.items, "offset": f.offset, "reset": f.reset || (after.is_none() && older.is_none()), "older": older.is_some() && !f.reset, "more": f.more, "start": f.start}),
                None => json!({"ok": true, "none": true}),
            }
        }
        // for a pane without a transcript, or a question whose choices cannot be read
        "screen" => {
            let lines = req["lines"].as_u64().map_or(60, |n| n as usize).clamp(1, SCREEN_LINES);
            let rows: Vec<String> = redact(&pane.screen_text(lines, false).join("\n")).lines().map(String::from).collect();
            json!({"ok": true, "rows": rows})
        }
        "commands" => {
            let (cwd, config) = pane.launch();
            let at = remote::catalog::Places::of(transcript().as_deref(), cwd, config);
            json!({"ok": true, "items": remote::catalog::catalog(&at)})
        }
        "send" => {
            let text = req["text"].as_str().unwrap_or("").to_string();
            if text.len() > remote::images::MAX_TEXT {
                return no("bad_request", "the message is too long");
            }
            let pictures = req["images"].as_array().cloned().unwrap_or_default();
            let how = if req["queue"] == true { How::Queue } else { How::AroundDraft };
            let mut r = remote::conn::send_with_images(m, images, pane.id, text, &pictures, how);
            if let Value::Object(o) = &mut r {
                o.remove("ev");
                o.remove("pane");
            }
            r
        }
        "answer" => {
            let choice = req["choice"].as_u64().unwrap_or(u64::MAX) as usize;
            match pane.answer_ask(req["ask"].as_str().unwrap_or(""), choice) {
                Ok(_) => json!({"ok": true}),
                Err(e) => no(e.code, e.msg),
            }
        }
        "keys" => {
            let keys: Vec<String> = req["keys"].as_array().into_iter().flatten().filter_map(|k| k.as_str().map(String::from)).collect();
            if keys.len() > 8 || keys.iter().any(|k| !KEYS.contains(&k.as_str())) {
                return no("bad_request", format!("keys are {}", KEYS.join(" ")));
            }
            // with a question on screen a key can answer it: the device must have seen this very question
            match pane.send_keys_seen(req["ask"].as_str(), &keys) {
                Ok(_) => json!({"ok": true}),
                Err(e) => no(e.code, e.msg),
            }
        }
        _ => no("unknown_op", "this window does not know this request: restart it to use the new version"),
    }
}
