//! Online plugin catalog: index.json of the ArachnoMLK/WaveDash-Plugins repository (fixed address, not editable).
//! Each downloaded package is checked (size, SHA-256 hash from the index) before being offered for install.
use super::format::{is_plugin_id, is_version};
use crate::http::download;
use crate::util::{b64_decode, compare_versions, dirs, len16, lock, now_ms, sha256_hex, APP_VERSION};
use crate::db;
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

const BASE: &str = "https://raw.githubusercontent.com/ArachnoMLK/WaveDash-Plugins/main/";
const MAX_INDEX: usize = 1024 * 1024;
const MAX_PACKAGE: usize = 5 * 1024 * 1024;
const TTL: i64 = 3 * 3_600_000;
const TIMEOUT: Duration = Duration::from_secs(20);
/// Catalog public key: index.json must be signed (Ed25519) by the owner's private key, which is never online.
const CATALOG_KEY: &str = "MCowBQYDK2VwAyEAt6yhLud7hcezlS7tvMLEh+twMsuZ2xg+GvZo2KHd1Dc=";

fn signed_by_owner(index: &[u8], signature: &[u8]) -> bool {
    let key = || -> Option<[u8; 32]> { b64_decode(CATALOG_KEY)?.last_chunk().copied() };   // the raw key ends the standard encoding
    let check = || ed25519_dalek::VerifyingKey::from_bytes(&key()?).ok()?.verify_strict(index, &ed25519_dalek::Signature::from_slice(signature).ok()?).ok();
    check().is_some()
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Entry {
    pub id: String, pub version: String, file: String, sha256: String, size: usize, pub name: String, author: String, description: Value,
    #[serde(skip_serializing_if = "Option::is_none")] min_app_version: Option<String>,
    permissions: Value,
    #[serde(rename = "installedVersion")] pub installed: Option<String>,
}
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct View { pub entries: Vec<Entry>, pub fetched_at: Option<i64>, pub offline: bool }

static CACHE: Mutex<Option<(Vec<Entry>, i64)>> = Mutex::new(None);
fn dir() -> PathBuf { let d = dirs().data.join("catalog"); let _ = std::fs::create_dir_all(&d); d }

/// Strict check of every entry: anything incorrect is dropped.
fn parse_index(raw: &[u8]) -> Vec<Entry> {
    static FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^packages/[a-z0-9._-]+\.wdsh$").unwrap());
    let doc: Value = serde_json::from_slice(raw).unwrap_or_default();
    doc["plugins"].as_array().into_iter().flatten().take(500).filter_map(|p| {
        let s = |k: &str, max: usize| p.get(k).and_then(Value::as_str).filter(|v| len16(v) <= max).map(String::from);
        let strings = |v: &Value| -> Vec<Value> { v.as_array().into_iter().flatten().filter(|x| x.is_string()).take(10).cloned().collect() };
        let id = s("id", 64).filter(|x| is_plugin_id(x))?;
        let perms = &p["permissions"];
        Some(Entry {
            version: s("version", 16).filter(|v| is_version(v))?, file: s("file", 120).filter(|f| FILE.is_match(f))?,
            sha256: s("sha256", 64).filter(|h| h.len() == 64 && h.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))?,
            size: p["size"].as_u64().filter(|n| (1..=MAX_PACKAGE as u64).contains(n))? as usize, name: s("name", 60).unwrap_or_else(|| id.clone()), author: s("author", 60).unwrap_or_default(),
            description: Some(&p["description"]).filter(|d| d.is_string() || d.is_object()).cloned().unwrap_or_else(|| "".into()), min_app_version: s("minAppVersion", 16),
            permissions: json!({ "network": strings(&perms["network"]), "folder": perms["folder"] == true, "folderExtensions": strings(&perms["folderExtensions"]) }), installed: None, id,
        })
    }).collect()
}

fn fetch() -> Result<Vec<Entry>, String> {
    // Unique parameter: bypasses the GitHub cache (up to 5 min), to see a release right away.
    let v = now_ms();
    let index = download(&format!("{BASE}index.json?v={v}"), MAX_INDEX, TIMEOUT)?;
    let signature = String::from_utf8_lossy(&download(&format!("{BASE}index.json.sig?v={v}"), 1024, TIMEOUT)?).into_owned();
    let signature = b64_decode(&signature).filter(|s| signed_by_owner(&index, s)).ok_or("invalid catalog signature")?;
    let _ = std::fs::write(dir().join("index.json"), &index);
    let _ = std::fs::write(dir().join("index.json.sig"), signature);
    Ok(parse_index(&index))
}
/// The last saved copy, only if its signature is valid too.
fn saved() -> Option<Vec<Entry>> {
    let (index, sig) = (std::fs::read(dir().join("index.json")).ok()?, std::fs::read(dir().join("index.json.sig")).ok()?);
    signed_by_owner(&index, &sig).then(|| parse_index(&index))
}

/// Catalog index (3 h cache; on network failure, the last saved copy).
pub fn get(force: bool) -> View {
    let mut c = lock(&CACHE);
    let mut offline = false;
    if force || !c.as_ref().is_some_and(|(_, at)| now_ms() - at <= TTL) {
        match fetch() { Ok(e) => *c = Some((e, now_ms())), Err(_) => { offline = true; if c.is_none() { *c = saved().map(|e| (e, 0)) } } }
    }
    let (mut entries, at) = c.clone().unwrap_or_default();
    drop(c);
    entries.retain(|e| !e.min_app_version.as_ref().is_some_and(|v| compare_versions(v, APP_VERSION) > 0));
    let installed = db::list_plugins();
    for e in &mut entries {
        e.installed = installed.iter().find(|r| r.id == e.id).map(|r| serde_json::from_str::<Value>(&r.manifest).ok().and_then(|m| m["version"].as_str().map(String::from)).unwrap_or_default());
    }
    View { entries, fetched_at: Some(at).filter(|t| *t > 0), offline }
}

/// Downloads a catalog package and checks size and hash. Returns the path of the verified file.
pub fn fetch_package(id: &str) -> Result<PathBuf, String> {
    let e = get(false).entries.into_iter().find(|e| e.id == id).ok_or("plugin not in the catalog")?;
    let buf = download(&format!("{BASE}{}", e.file), MAX_PACKAGE, TIMEOUT)?;
    if buf.len() != e.size || sha256_hex(&buf) != e.sha256 { return Err("hash mismatch: package rejected".into()) }
    let path = dir().join(format!("{}-{}.wdsh", e.id, e.version));
    std::fs::write(&path, buf).map_err(|e| e.to_string())?;
    Ok(path)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn incorrect_entries_are_dropped() {
        let ok = json!({ "id": "a.b", "version": "1.0.0", "file": "packages/a.b-1.0.0.wdsh", "sha256": "0".repeat(64), "size": 10, "permissions": { "network": ["x.com", 3] } });
        let with = |k: &str, v: Value| { let mut o = ok.clone(); o[k] = v; o };
        let list = json!({ "plugins": [ok, with("id", json!("../x")), with("file", json!("packages/../x.wdsh")), with("sha256", json!("zz")), with("size", json!(1e9)), with("version", json!("1")), null] });
        let e = parse_index(list.to_string().as_bytes());
        assert_eq!(e.len(), 1);
        assert_eq!((e[0].name.as_str(), &e[0].permissions["network"]), ("a.b", &json!(["x.com"])));
        assert!(parse_index(b"[]").is_empty());
    }
    /// Network: the real catalog (`cargo test -- --ignored`).
    #[test]
    #[ignore]
    fn the_published_catalog_is_signed_and_readable() { assert!(fetch().unwrap().len() >= 5) }
}
