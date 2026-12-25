//! The device's side of the hub protocol's crypto (docs/hub/protocol.md, "Keys"). The hub's side is
//! crates/master-agent/src/hub/wire.rs.
use crate::native::native;
use crate::store::RemoteAt;
use base64::Engine as _;

pub const PROTO: u32 = 1;
pub const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
pub const B64URL: base64::engine::GeneralPurpose = base64::engine::general_purpose::URL_SAFE_NO_PAD;

/// One direction each way: base64(ciphertext and tag), the nonce is the message's number in its direction.
pub struct Channel {
    send: Vec<u8>,
    recv: Vec<u8>,
    sent: u64,
    received: u64,
}

fn nonce(n: u64) -> Vec<u8> {
    let mut b = vec![0u8; 12];
    b[4..].copy_from_slice(&n.to_be_bytes());
    b
}

impl Channel {
    pub fn device(psk: &[u8], salt: &[u8]) -> Channel {
        let key = |info: &str| native().hkdf(psk.to_vec(), salt.to_vec(), info.to_string());
        Channel { send: key("ma-hub/1 c2s"), recv: key("ma-hub/1 s2c"), sent: 0, received: 0 }
    }
    pub fn seal(&mut self, plain: &str) -> String {
        let ct = native().seal(self.send.clone(), nonce(self.sent), plain.as_bytes().to_vec());
        self.sent += 1;
        B64.encode(ct)
    }
    pub fn open(&mut self, msg: &str) -> Option<String> {
        let ct = B64.decode(msg.trim()).ok()?;
        let plain = native().unseal(self.recv.clone(), nonce(self.received), ct)?;
        self.received += 1;
        String::from_utf8(plain).ok()
    }
}

/// The lasting key of a pairing: the X25519 secret and the QR's one-time secret.
pub fn device_key(shared: &[u8], qr: &[u8], salt: &[u8]) -> Vec<u8> {
    native().hkdf([shared, qr].concat(), salt.to_vec(), "ma-hub/1 device".to_string())
}

/// The key of this pairing's notifications, and of nothing else: the only one the notification extension gets.
pub fn push_key(device_key: &[u8]) -> Vec<u8> {
    native().hkdf(device_key.to_vec(), Vec::new(), "ma-hub/1 push".to_string())
}

/// The key of one connection, for both sides once `welcome` is read: a key of this connection's own and the device key, so that what
/// travels cannot be opened later with the device key alone.
pub fn session_key(shared: &[u8], device_key: &[u8], salt: &[u8]) -> Vec<u8> {
    native().hkdf([shared, device_key].concat(), salt.to_vec(), "ma-hub/1 session".to_string())
}

/// What the relay is shown to let this phone in: of a paired device from its key, of a phone that pairs from the QR secret.
pub fn relay_token(device_key: &[u8]) -> String {
    B64URL.encode(native().hkdf(device_key.to_vec(), Vec::new(), "ma-hub/1 relay".to_string()))
}
pub fn pair_token(qr: &[u8]) -> String {
    B64URL.encode(native().hkdf(qr.to_vec(), Vec::new(), "ma-hub/1 relay-pair".to_string()))
}

/// https, or a relay on this machine (tests).
pub fn safe_relay(url: &str) -> bool {
    url.starts_with("https://") || url.strip_prefix("http://127.0.0.1:").is_some_and(|p| p.parse::<u16>().is_ok())
}

/// The relay's address and the Mac's room there, when both are what they should be.
pub fn remote_at(url: &str, room: &str) -> Option<RemoteAt> {
    let room_ok = room.len() == 22 && room.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    let url = url.trim_end_matches('/');
    (safe_relay(url) && room_ok).then(|| RemoteAt { url: url.to_string(), room: room.to_string() })
}

/// What the QR says: `masteragent://pair#v=1&p=<port>&k=<secret>&a=<host>,<host>`, and `&r=<relay>&m=<room>` when the Mac can be
/// reached from anywhere.
#[derive(Debug, PartialEq)]
pub struct PairingUrl {
    pub port: u16,
    pub secret: Vec<u8>,
    pub hosts: Vec<String>,
    pub remote: Option<RemoteAt>,
}

#[derive(Debug, PartialEq)]
pub enum UrlError {
    /// Some other QR code.
    NotOurs,
    /// A newer version of the code: update the app.
    Newer,
}

pub fn parse_pairing(url: &str) -> Result<PairingUrl, UrlError> {
    let rest = url.trim().strip_prefix("masteragent://pair#").ok_or(UrlError::NotOurs)?;
    let get = |k: &str| rest.split('&').find_map(|p| p.strip_prefix(k).and_then(|p| p.strip_prefix('=')));
    if get("v").ok_or(UrlError::NotOurs)? != "1" {
        return Err(UrlError::Newer);
    }
    let port = get("p").and_then(|p| p.parse().ok()).ok_or(UrlError::NotOurs)?;
    let secret = get("k").and_then(|k| B64URL.decode(k).ok()).filter(|k| k.len() == 32).ok_or(UrlError::NotOurs)?;
    let hosts: Vec<String> = get("a").ok_or(UrlError::NotOurs)?.split(',').filter(|h| !h.is_empty()).map(String::from).collect();
    if hosts.is_empty() {
        return Err(UrlError::NotOurs);
    }
    let remote = get("r").zip(get("m")).and_then(|(r, m)| remote_at(r, m));
    Ok(PairingUrl { port, secret, hosts, remote })
}

/// `host` and `port` as one address; an IPv6 address gets its brackets.
pub fn address(host: &str, port: u16) -> String {
    if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

/// Whether an address (`host:port`) is one of the local network. Used by the "local network only" switch: a VPN's addresses
/// (100.64.0.0/10, `*.ts.net`, fd7a:115c:a1e0::/48) are not.
pub fn is_local(addr: &str) -> bool {
    use std::net::IpAddr;
    let host = addr.rsplit_once(':').map_or(addr, |(h, _)| h).trim_start_matches('[').trim_end_matches(']');
    match host.parse::<IpAddr>() {
        Ok(IpAddr::V4(ip)) => ip.is_private() || ip.is_link_local() || ip.is_loopback(),
        Ok(IpAddr::V6(ip)) => {
            let s = ip.segments();
            let vpn = s[..3] == [0xfd7a, 0x115c, 0xa1e0];
            !vpn && (ip.is_loopback() || s[0] & 0xfe00 == 0xfc00 || s[0] & 0xffc0 == 0xfe80)
        }
        Err(_) => {
            let h = host.trim_end_matches('.').to_ascii_lowercase();
            h == "localhost" || h.ends_with(".local") || !h.contains('.')
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_pairing_url_is_read_and_others_are_refused() {
        let k = B64URL.encode([7u8; 32]);
        let p = parse_pairing(&format!("masteragent://pair#v=1&p=7788&k={k}&a=192.168.1.4,mac.local")).unwrap();
        assert_eq!((p.port, p.secret, p.hosts, p.remote), (7788, vec![7u8; 32], vec!["192.168.1.4".to_string(), "mac.local".to_string()], None));
        let room = "a".repeat(22);
        let at = |r: &str, m: &str| parse_pairing(&format!("masteragent://pair#v=1&p=1&k={k}&a=x&r={r}&m={m}")).unwrap().remote;
        assert_eq!(at("https://relay.example/", &room), Some(RemoteAt { url: "https://relay.example".into(), room: room.clone() }));
        // a code cannot send the phone to a relay in the clear, nor to a made-up path
        assert_eq!(at("http://relay.example", &room), None);
        assert_eq!(at("https://relay.example", "../x"), None);
        assert_eq!(parse_pairing("https://example.com"), Err(UrlError::NotOurs));
        assert_eq!(parse_pairing(&format!("masteragent://pair#v=2&p=1&k={k}&a=x")), Err(UrlError::Newer));
        assert_eq!(parse_pairing("masteragent://pair#v=1&p=7788&k=short&a=x"), Err(UrlError::NotOurs));
    }

    #[test]
    fn local_network_only_refuses_vpn_and_public_addresses() {
        for a in ["192.168.1.4:7", "10.0.0.2:7", "172.20.0.1:7", "127.0.0.1:7", "my-mac.local:7", "[fe80::1]:7", "[fd12::1]:7", "macbook:7"] {
            assert!(is_local(a), "{a}");
        }
        for a in ["100.101.102.103:7", "8.8.8.8:7", "mac.tail1234.ts.net:7", "[fd7a:115c:a1e0::1]:7", "example.com:7", "[2001:db8::1]:7"] {
            assert!(!is_local(a), "{a}");
        }
    }
}
