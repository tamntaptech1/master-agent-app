//! What the app needs from the platform as a plain function call: the ciphers of the hub's protocol (CryptoKit on the iPhone, so the app
//! carries none of its own) and one HTTPS POST (to the push relay). The host installs it with `set_native` before the app starts; off the
//! phone a Rust implementation stands in.
use std::sync::{Arc, OnceLock};

#[uniffi::export(callback_interface)]
pub trait Native: Send + Sync {
    /// `n` bytes from the system's random source.
    fn random(&self, n: u32) -> Vec<u8>;
    /// HKDF-SHA256, 32 bytes.
    fn hkdf(&self, ikm: Vec<u8>, salt: Vec<u8>, info: String) -> Vec<u8>;
    /// ChaCha20-Poly1305: ciphertext followed by the tag. Empty on a bad key or nonce.
    fn seal(&self, key: Vec<u8>, nonce: Vec<u8>, plain: Vec<u8>) -> Vec<u8>;
    /// The reverse of `seal`; `None` when it does not open. (Not `open`: a Swift keyword the generated C header cannot carry.)
    fn unseal(&self, key: Vec<u8>, nonce: Vec<u8>, sealed: Vec<u8>) -> Option<Vec<u8>>;
    /// The X25519 public key of a 32-byte secret.
    fn x25519_public(&self, secret: Vec<u8>) -> Vec<u8>;
    fn x25519(&self, secret: Vec<u8>, peer: Vec<u8>) -> Option<Vec<u8>>;
    /// POST a JSON body over HTTPS; the status, or 0 when nobody answered. Blocks: call it off the main thread.
    fn post(&self, url: String, body: String) -> u16;
    /// Whether the phone itself is set to dark.
    fn system_dark(&self) -> bool;
    /// What the phone's time zone adds to UTC, in seconds.
    fn utc_offset(&self) -> i32;
}

static NATIVE: OnceLock<Arc<dyn Native>> = OnceLock::new();

/// The first one wins.
#[uniffi::export]
pub fn set_native(native: Box<dyn Native>) {
    let _ = NATIVE.set(Arc::from(native));
}

pub fn native() -> Arc<dyn Native> {
    NATIVE.get_or_init(fallback).clone()
}

#[cfg(target_os = "ios")]
fn fallback() -> Arc<dyn Native> {
    panic!("set_native was not called before the app started")
}

#[cfg(not(target_os = "ios"))]
fn fallback() -> Arc<dyn Native> {
    Arc::new(soft::Soft)
}

#[cfg(not(target_os = "ios"))]
mod soft {
    use chacha20poly1305::aead::{Aead, KeyInit};
    use chacha20poly1305::ChaCha20Poly1305;
    use std::io::Read as _;
    use x25519_dalek::{PublicKey, StaticSecret};

    pub struct Soft;

    fn arr<const N: usize>(v: &[u8]) -> Option<[u8; N]> {
        v.try_into().ok()
    }

    impl super::Native for Soft {
        fn random(&self, n: u32) -> Vec<u8> {
            let mut b = vec![0u8; n as usize];
            std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom");
            b
        }
        fn hkdf(&self, ikm: Vec<u8>, salt: Vec<u8>, info: String) -> Vec<u8> {
            let mut out = [0u8; 32];
            hkdf::Hkdf::<sha2::Sha256>::new(Some(&salt), &ikm).expand(info.as_bytes(), &mut out).expect("32 bytes");
            out.to_vec()
        }
        fn seal(&self, key: Vec<u8>, nonce: Vec<u8>, plain: Vec<u8>) -> Vec<u8> {
            let (Some(k), Some(n)) = (arr::<32>(&key), arr::<12>(&nonce)) else { return vec![] };
            ChaCha20Poly1305::new(&k.into()).encrypt(&n.into(), plain.as_slice()).unwrap_or_default()
        }
        fn unseal(&self, key: Vec<u8>, nonce: Vec<u8>, sealed: Vec<u8>) -> Option<Vec<u8>> {
            let (k, n) = (arr::<32>(&key)?, arr::<12>(&nonce)?);
            ChaCha20Poly1305::new(&k.into()).decrypt(&n.into(), sealed.as_slice()).ok()
        }
        fn x25519_public(&self, secret: Vec<u8>) -> Vec<u8> {
            arr::<32>(&secret).map(|s| PublicKey::from(&StaticSecret::from(s)).to_bytes().to_vec()).unwrap_or_default()
        }
        fn x25519(&self, secret: Vec<u8>, peer: Vec<u8>) -> Option<Vec<u8>> {
            let s = StaticSecret::from(arr::<32>(&secret)?);
            let shared = s.diffie_hellman(&PublicKey::from(arr::<32>(&peer)?));
            shared.was_contributory().then(|| shared.to_bytes().to_vec())
        }
        fn post(&self, _url: String, _body: String) -> u16 {
            0
        }
        fn system_dark(&self) -> bool {
            true
        }
        fn utc_offset(&self) -> i32 {
            0
        }
    }
}
