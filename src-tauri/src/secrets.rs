//! Secret vault: values encrypted with a key that Windows (DPAPI) only gives to this user account.
//! Secrets never leave the core: the interface can only write them or test their presence.
//!
//! Same files as the versions before 2.0, which were built on Electron (Chromium's format): `secrets.json` holds
//! base64("v10" + nonce + AES-256-GCM), and the key is in `Local State`, itself encrypted by DPAPI.
use crate::util::{b64, b64_decode, dirs, read_json};
use aes_gcm::aead::{Aead, KeyInit};
use aes_gcm::Aes256Gcm;
use serde_json::{json, Map, Value};
use std::path::PathBuf;

const PREFIX: &[u8] = b"v10";
const NONCE: usize = 12;

fn file() -> PathBuf { dirs().data.join("secrets.json") }
fn load() -> Map<String, Value> { read_json(&file()).and_then(|v| v.as_object().cloned()).unwrap_or_default() }
fn save(m: Map<String, Value>) -> std::io::Result<()> { std::fs::write(file(), Value::Object(m).to_string()) }

/// Windows encryption tied to the user account.
fn dpapi(data: &[u8], protect: bool) -> Option<Vec<u8>> {
    use windows::Win32::Foundation::{LocalFree, HLOCAL};
    use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
    let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
    let mut out = CRYPT_INTEGER_BLOB::default();
    // SAFETY: both blobs stay valid during the call; the buffer returned by Windows is copied, then freed.
    unsafe {
        if protect { CryptProtectData(&input, None, None, None, None, 0, &mut out) } else { CryptUnprotectData(&input, None, None, None, None, 0, &mut out) }.ok()?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(Some(HLOCAL(out.pbData.cast())));
        Some(v)
    }
}

fn cipher(create: bool) -> Option<Aes256Gcm> {
    let p = dirs().data.join("Local State");
    let mut state = read_json(&p).unwrap_or_else(|| json!({}));
    let saved = state["os_crypt"]["encrypted_key"].as_str().and_then(b64_decode).and_then(|k| dpapi(k.strip_prefix(b"DPAPI")?, false));
    let key = match saved {
        Some(k) => k,
        // First secret of a new installation: a key is created, in the same format.
        None if create && state["os_crypt"]["encrypted_key"].is_null() => {
            let k: [u8; 32] = rand::random();
            state["os_crypt"]["encrypted_key"] = b64(&[b"DPAPI", &dpapi(&k, true)?[..]].concat()).into();
            std::fs::write(p, state.to_string()).ok()?;
            k.to_vec()
        }
        None => return None,
    };
    Aes256Gcm::new_from_slice(&key).ok()
}

pub fn set(key: &str, value: &str) -> Result<(), String> {
    let nonce: [u8; NONCE] = rand::random();
    let enc = cipher(true).and_then(|c| c.encrypt(&nonce.into(), value.trim().as_bytes()).ok()).ok_or("System encryption is not available.")?;
    let mut all = load();
    all.insert(key.into(), b64(&[PREFIX, &nonce, &enc].concat()).into());
    save(all).map_err(|e| e.to_string())
}

pub fn get(key: &str) -> Option<String> {
    let raw = b64_decode(load().get(key)?.as_str()?)?;
    let plain = match raw.strip_prefix(PREFIX) {
        Some(x) if x.len() > NONCE => { let (n, data) = x.split_at(NONCE); cipher(false)?.decrypt(&<[u8; NONCE]>::try_from(n).ok()?.into(), data).ok()? }
        _ => dpapi(&raw, false)?,   // very first versions: DPAPI directly
    };
    String::from_utf8(plain).ok()
}

pub fn has(key: &str) -> bool { load().get(key).and_then(Value::as_str).is_some_and(|v| !v.is_empty()) }
pub fn delete(key: &str) { let mut all = load(); if all.remove(key).is_some() { let _ = save(all); } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn round_trip_and_old_format() {
        let _t = crate::db::tests::fresh();
        set("a", "  hidden ").unwrap();
        assert!(has("a") && !std::fs::read_to_string(file()).unwrap().contains("hidden"));
        assert_eq!(get("a").as_deref(), Some("hidden"));
        let mut all = load();
        all.insert("old".into(), b64(&dpapi(b"direct", true).unwrap()).into());
        all.insert("broken".into(), b64(b"v10nonsense-nonsense-nonsense").into());
        save(all).unwrap();
        assert_eq!((get("old").as_deref(), get("broken"), get("absent")), (Some("direct"), None, None));
        delete("a");
        assert!(!has("a"));
    }
}
