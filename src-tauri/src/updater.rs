//! Automatic updates through GitHub Releases: reads the `latest.yml` published with each version, downloads the installer,
//! checks its SHA-512, then installs on demand or when the application closes.
use crate::settings::Read as _;
use crate::util::{b64, compare_versions, dirs, lock, APP_VERSION};
use crate::{db, events, http, labels};
use serde_json::{json, Value};
use sha2::Digest;
use std::io::{Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

const FEED: &str = "https://github.com/ArachnoMLK/WaveDash/releases/latest/download/";
const MAX_SIZE: u64 = 1 << 30;

#[derive(Debug, PartialEq)]
struct Release { version: String, file: String, sha512: String }

/// The few fields needed from `latest.yml` (written by electron-builder).
fn parse_feed(text: &str) -> Option<Release> {
    let field = |k: &str| text.lines().find_map(|l| l.strip_prefix(k)?.strip_prefix(": ")).map(|v| v.trim().trim_matches(['\'', '"']).to_string()).filter(|v| !v.is_empty());
    let r = Release { version: field("version")?, file: field("path")?, sha512: field("sha512")? };
    let plain = |s: &str| s.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_')) && !s.contains("..");
    (plain(&r.version) && plain(&r.file) && r.file.ends_with(".exe")).then_some(r)
}

static STATUS: Mutex<Value> = Mutex::new(Value::Null);
static READY: Mutex<Option<PathBuf>> = Mutex::new(None);
pub fn status() -> Value { let s = lock(&STATUS).clone(); if s.is_null() { json!({ "state": if dirs().packaged { "idle" } else { "dev" } }) } else { s } }
fn set(s: Value) { *lock(&STATUS) = s.clone(); events::emit("update:status", s) }

/// Downloads to `out` and returns whether the content matches the expected SHA-512.
fn download(url: &str, out: &Path, sha512: &str, progress: &mut dyn FnMut(i64)) -> Result<(), String> {
    let mut r = http::get(url, Duration::from_secs(3600)).map_err(http::explain)?;
    if !r.status().is_success() { return Err(format!("HTTP {}", r.status().as_u16())) }
    let total = r.content_length().unwrap_or(0);
    let mut f = std::fs::File::create(out).map_err(|e| e.to_string())?;
    let (mut hash, mut done, mut last, mut buf) = (sha2::Sha512::new(), 0u64, -1, vec![0u8; 1 << 16]);
    loop {
        let n = r.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 { break }
        done += n as u64;
        if done > MAX_SIZE { return Err("file too large".into()) }
        hash.update(&buf[..n]);
        f.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        let p = if total > 0 { (done * 100 / total) as i64 } else { 0 };
        if p != last { last = p; progress(p) }
    }
    if b64(&hash.finalize()) == sha512 { Ok(()) } else { Err("checksum mismatch".into()) }
}

fn run() -> Result<(), String> {
    set(json!({ "state": "checking" }));
    let feed = http::download(&format!("{FEED}latest.yml"), 100_000, Duration::from_secs(30))?;
    let r = parse_feed(&String::from_utf8_lossy(&feed)).ok_or("invalid update information")?;
    if compare_versions(&r.version, APP_VERSION) <= 0 { set(json!({ "state": "none" })); return Ok(()) }
    let dir = std::env::temp_dir().join("wavedash-update");
    let _ = std::fs::remove_dir_all(&dir);           // leftovers of an older update
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let out = dir.join(&r.file);
    download(&format!("{FEED}{}", r.file), &out, &r.sha512, &mut |p| set(json!({ "state": "downloading", "version": r.version, "percent": p })))?;
    *lock(&READY) = Some(out);
    set(json!({ "state": "ready", "version": r.version }));
    events::notify("WaveDash", &labels::update_ready(db::get_settings().text("lang"), &r.version), false);
    Ok(())
}

/// Checks now (nothing in development, during a check, or when an update is already waiting).
pub fn check() {
    static ONE: Mutex<()> = Mutex::new(());
    if !dirs().packaged { set(json!({ "state": "dev" })); return }
    let Ok(_g) = ONE.try_lock() else { return };
    if lock(&READY).is_some() { return }
    if let Err(e) = run() { set(json!({ "state": "error", "message": crate::util::clip(&e, 200) })) }
}

/// Check 15 s after startup, then every 4 h.
pub fn start() {
    if !dirs().packaged { return }
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(15));
        loop {
            if db::get_settings().flag("autoUpdate") { check() }
            std::thread::sleep(Duration::from_secs(4 * 3600));
        }
    });
}

fn launch(installer: &Path, restart: bool) {
    let args: &[&str] = if restart { &["--updated", "/S", "--force-run"] } else { &["--updated", "/S"] };
    let r = Command::new(installer).args(args).spawn();
    // 740: installed for all users, Windows must ask for the administrator permission.
    if r.is_err_and(|e| e.raw_os_error() == Some(740)) {
        let list = args.iter().map(|a| format!("'{a}'")).collect::<Vec<_>>().join(",");
        let script = format!("Start-Process -FilePath '{}' -ArgumentList {list} -Verb RunAs", installer.display().to_string().replace('\'', "''"));
        let _ = Command::new("powershell.exe").args(["-NoProfile", "-NonInteractive", "-Command", &script]).creation_flags(crate::util::NO_WINDOW).spawn();
    }
}
/// Silent install then restart. True when the application must now quit.
pub fn install_now() -> bool { match lock(&READY).take() { Some(p) => { launch(&p, true); true } None => false } }
/// The application is closing: a downloaded update is installed silently.
pub fn install_on_quit() { if let Some(p) = lock(&READY).take() { launch(&p, false) } }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn feed() {
        let y = "version: 2.1.0\nfiles:\n  - url: WaveDash-Setup-2.1.0.exe\n    sha512: other==\n    size: 12\npath: WaveDash-Setup-2.1.0.exe\nsha512: abc==\nreleaseDate: '2026-01-01T00:00:00.000Z'\n";
        assert_eq!(parse_feed(y), Some(Release { version: "2.1.0".into(), file: "WaveDash-Setup-2.1.0.exe".into(), sha512: "abc==".into() }));
        assert_eq!(parse_feed(&y.replace("path: WaveDash", "path: ../WaveDash")), None);
        assert_eq!(parse_feed("version: 2.1.0"), None);
    }
    #[test]
    fn a_download_must_match_its_checksum() {
        let port = crate::testing::server(|_, _, _| (200, String::new(), b"installer".to_vec()));
        let t = crate::testing::temp_dir();
        let (url, good) = (format!("http://127.0.0.1:{port}/x.exe"), b64(&sha2::Sha512::digest(b"installer")));
        let mut seen = vec![];
        assert_eq!(download(&url, &t.join("a"), &good, &mut |p| seen.push(p)), Ok(()));
        assert_eq!(seen.last(), Some(&100));
        assert!(download(&url, &t.join("a"), "AAAA", &mut |_| ()).is_err());
        let _ = std::fs::remove_dir_all(t);
    }
}
