//! Notifications: the relay registration and what a tapped notification says. The sealed note itself is opened by the notification service
//! extension (ios/NotificationService), which is why the app only sees the opened fields.
use crate::native::native;
use crate::wire::{self, B64};
use base64::Engine as _;
use serde_json::{json, Value};

/// Register again when the ticket is this old (it lives 30 days).
pub const RENEW_MS: u64 = 7 * 24 * 3600 * 1000;

/// `apns` or `apns-sandbox`, from the push plugin's environment.
pub fn service(environment: &str) -> &'static str {
    match environment {
        "sandbox" => "apns-sandbox",
        "fcm" => "fcm",
        _ => "apns",
    }
}

/// `POST <relay>/v1/register`: the ticket comes back as a push, never here. Blocks.
pub fn register(relay: &str, service: &str, token: &str) -> u16 {
    let url = format!("{}/v1/register", relay.trim_end_matches('/'));
    if !url.starts_with("https://") {
        return 0;
    }
    native().post(url, json!({"service": service, "token": token}).to_string())
}

/// The ticket in a notification's data, if it is one.
pub fn ticket_of(data: &Value) -> Option<&str> {
    data["ma_ticket"].as_str().filter(|t| !t.is_empty() && t.len() <= 2048)
}

/// A sealed note opened with one Mac's device key: the pane it is about. `None`: another Mac's, or not a note.
pub fn open_note(device_key: &[u8], sealed: &str) -> Option<(String, String, u64)> {
    let bytes = B64.decode(sealed).ok()?;
    let (nonce, boxed) = bytes.split_at_checked(12)?;
    let plain = native().unseal(wire::push_key(device_key), nonce.to_vec(), boxed.to_vec())?;
    let note: Value = serde_json::from_slice(&plain).ok()?;
    Some((note["mac"]["id"].as_str()?.to_string(), note["master"]["id"].as_str()?.to_string(), note["pane"].as_u64()?))
}

/// The pane a notification is about: (Mac id, master id, pane).
pub fn target_of(data: &Value) -> Option<(String, String, u64)> {
    Some((data["mac"].as_str()?.to_string(), data["master"].as_str()?.to_string(), data["pane"].as_u64()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_opens_only_with_the_key_of_the_mac_that_sealed_it() {
        let (key, other) = ([7u8; 32], [8u8; 32]);
        let nonce = [1u8; 12];
        let plain = json!({"v": 1, "mac": {"id": "m1", "name": "Mac"}, "master": {"id": "w1", "name": "shop"}, "pane": 3});
        let boxed = native().seal(wire::push_key(&key), nonce.to_vec(), plain.to_string().into_bytes());
        let sealed = B64.encode([nonce.to_vec(), boxed].concat());
        assert_eq!(open_note(&key, &sealed), Some(("m1".into(), "w1".into(), 3)));
        assert_eq!(open_note(&other, &sealed), None);
        assert_eq!(open_note(&key, "bm90IGEgbm90ZQ=="), None);
    }
}
