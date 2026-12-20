//! Small helpers shared by the whole core: JavaScript-compatible numbers and strings (the interface, the database and the
//! plugins were written for JavaScript semantics), time, versions, paths.
use serde_json::{Number, Value};
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

/// Creation flag of helper programs: no console window.
pub const NO_WINDOW: u32 = 0x0800_0000;
/// Locks a mutex even if another thread panicked while holding it.
pub fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> { m.lock().unwrap_or_else(|e| e.into_inner()) }

pub const DAY_MS: i64 = 86_400_000;

pub fn now_ms() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

/// JSON number written like JavaScript does: 5 and not 5.0.
pub fn js_num(v: f64) -> Value {
    if v.fract() == 0.0 && v.abs() < 9_007_199_254_740_992.0 { Value::from(v as i64) } else { Number::from_f64(v).map(Value::Number).unwrap_or(Value::Null) }
}

/// `s.slice(0, max)` of JavaScript: lengths count UTF-16 units; a character is never cut in half.
pub fn clip(s: &str, max: usize) -> String {
    let mut n = 0;
    for (i, c) in s.char_indices() {
        n += c.len_utf16();
        if n > max { return s[..i].to_string() }
    }
    s.to_string()
}

/// `s.length` of JavaScript.
pub fn len16(s: &str) -> usize { s.encode_utf16().count() }

/// `String(v)` of JavaScript for JSON values.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { js_string(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
        Value::Number(n) => n.as_f64().map(js_num).map(|x| x.to_string()).unwrap_or_else(|| n.to_string()),
        other => other.to_string(),
    }
}

/// `String(v ?? '')`
pub fn js_string_or_empty(v: Option<&Value>) -> String {
    match v { None | Some(Value::Null) => String::new(), Some(x) => js_string(x) }
}

/// `Number(text)`: empty text is 0, anything else must be a whole number literal.
pub fn js_parse_number(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() { return Some(0.0) }
    if let Some(h) = t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) { return u64::from_str_radix(h, 16).ok().map(|x| x as f64) }
    if !t.bytes().all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'-' | b'+' | b'e' | b'E')) { return None }
    t.parse::<f64>().ok().filter(|x| x.is_finite())
}

/// Negative, zero or positive, like `a.b.c` versions compared number by number.
pub fn compare_versions(a: &str, b: &str) -> i64 {
    let p = |s: &str| -> Vec<i64> { s.split('.').map(|x| x.parse().unwrap_or(0)).collect() };
    let (pa, pb) = (p(a), p(b));
    for i in 0..3 {
        let (x, y) = (pa.get(i).copied().unwrap_or(0), pb.get(i).copied().unwrap_or(0));
        if x != y { return x - y }
    }
    0
}

/// File name safe for Windows: everything outside letters, digits, `_`, space, dot and dash becomes `_`.
pub fn safe_file_name(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_alphanumeric() || matches!(c, '_' | ' ' | '.' | '-') { c } else { '_' }).collect()
}

/// ISO date in UTC, as `new Date(ts).toISOString()`.
pub fn iso(ts_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(ts_ms).map(|d| d.format("%Y-%m-%dT%H:%M:%S%.3fZ").to_string()).unwrap_or_default()
}

/// Extension with its dot, lower case ('' when there is none), as Node's `extname`.
pub fn ext_of(name: &str) -> String {
    match name.rfind('.') { Some(i) if i > 0 => name[i..].to_lowercase(), _ => String::new() }
}

pub fn hex(b: &[u8]) -> String { b.iter().map(|x| format!("{x:02x}")).collect() }
pub fn sha1_hex(b: &[u8]) -> String { use sha1::Digest; hex(&sha1::Sha1::digest(b)) }
pub fn sha256_hex(b: &[u8]) -> String { use sha2::Digest; hex(&sha2::Sha256::digest(b)) }
pub fn random_hex(bytes: usize) -> String { hex(&(0..bytes).map(|_| rand::random::<u8>()).collect::<Vec<_>>()) }

pub fn b64(b: &[u8]) -> String { use base64::Engine; base64::engine::general_purpose::STANDARD.encode(b) }
pub fn b64_decode(s: &str) -> Option<Vec<u8>> { use base64::Engine; base64::engine::general_purpose::STANDARD.decode(s.trim()).ok() }

/* ---------- Folders of the application ---------- */
#[derive(Clone, Debug)]
pub struct Dirs {
    /// %APPDATA%\WaveDash: database, keys, catalog copy, Studio cache (same folder as the versions before 2.0).
    pub data: PathBuf,
    pub documents: PathBuf,
    /// Folder holding `resources` (icons, Studio binaries, replay player) and `plugins` (bundled .wdsh files).
    pub resources: PathBuf,
    pub bundled_plugins: PathBuf,
    /// Installed application (updates and launch at startup are off in development).
    pub packaged: bool,
}
static DIRS: RwLock<Option<&'static Dirs>> = RwLock::new(None);
/// Set once at startup (the value is kept for the whole life of the program).
pub fn set_dirs(d: Dirs) { *DIRS.write().unwrap_or_else(|e| e.into_inner()) = Some(Box::leak(Box::new(d))) }
pub fn dirs() -> &'static Dirs { DIRS.read().unwrap_or_else(|e| e.into_inner()).expect("folders not set") }
pub fn resource(parts: &[&str]) -> PathBuf { parts.iter().fold(dirs().resources.clone(), |p, x| p.join(x)) }

pub const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

/// `realpath` without the `\\?\` prefix Windows adds.
pub fn real_path(p: &Path) -> std::io::Result<PathBuf> {
    let r = std::fs::canonicalize(p)?;
    let s = r.to_string_lossy();
    Ok(match s.strip_prefix(r"\\?\") { Some(x) if !x.starts_with("UNC\\") => PathBuf::from(x), _ => r })
}

pub fn read_json(p: &Path) -> Option<Value> { serde_json::from_slice(&std::fs::read(p).ok()?).ok() }

/// Text file, refused above `max` bytes.
pub fn read_small(p: &Path, max: u64) -> Option<String> { if std::fs::metadata(p).ok()?.len() > max { None } else { std::fs::read_to_string(p).ok() } }

/// `decodeURIComponent` (an invalid sequence stays as is).
pub fn uri_decode(s: &str) -> String {
    let (b, mut out, mut i) = (s.as_bytes(), vec![], 0);
    while i < b.len() {
        match (b[i] == b'%').then(|| b.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(std::str::from_utf8(h).ok()?, 16).ok())).flatten() { Some(c) => { out.push(c); i += 3 } None => { out.push(b[i]); i += 1 } }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/* ---------- Processes ---------- */
pub fn kill_process(pid: u32) {
    use windows::Win32::{Foundation::CloseHandle, System::Threading::{OpenProcess, TerminateProcess, PROCESS_TERMINATE}};
    unsafe { if let Ok(h) = OpenProcess(PROCESS_TERMINATE, false, pid) { let _ = TerminateProcess(h, 1); let _ = CloseHandle(h); } }
}
/// Waits for a process to end; false when it still runs after `max`.
pub fn wait_process(pid: u32, max: std::time::Duration) -> bool {
    use windows::Win32::{Foundation::{CloseHandle, WAIT_TIMEOUT}, System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE}};
    unsafe { let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return true }; let r = WaitForSingleObject(h, max.as_millis() as u32); let _ = CloseHandle(h); r != WAIT_TIMEOUT }
}

/// Sort key close to `localeCompare`: case and the usual Latin accents ignored, punctuation before digits before letters.
pub fn sort_key(s: &str) -> String {
    const PUNCTUATION: &str = " _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";
    s.chars().flat_map(|c| c.to_lowercase()).map(|c| match c {
        'à' | 'á' | 'â' | 'ä' | 'ã' | 'å' => 'a', 'ç' => 'c', 'è' | 'é' | 'ê' | 'ë' => 'e', 'ì' | 'í' | 'î' | 'ï' => 'i', 'ñ' => 'n',
        'ò' | 'ó' | 'ô' | 'ö' | 'õ' => 'o', 'ù' | 'ú' | 'û' | 'ü' => 'u', 'ý' | 'ÿ' => 'y',
        x => PUNCTUATION.find(x).map_or(x, |i| char::from(i as u8 + 1)),
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn javascript_numbers_and_strings() {
        assert_eq!(js_num(5.0).to_string(), "5");
        assert_eq!(js_num(0.5).to_string(), "0.5");
        assert_eq!(clip("a😀b", 2), "a");
        assert_eq!(clip("a😀b", 3), "a😀");
        assert_eq!(js_parse_number("12.5"), Some(12.5));
        assert_eq!(js_parse_number("inf"), None);
        assert_eq!(js_parse_number("12a"), None);
        assert_eq!(ext_of("A.Replay"), ".replay");
        assert_eq!(ext_of(".x"), "");
        assert_eq!(iso(0), "1970-01-01T00:00:00.000Z");
    }
    #[test]
    fn versions() {
        assert!(compare_versions("1.10.0", "1.9.9") > 0);
        assert_eq!(compare_versions("2.0.0", "2.0.0"), 0);
        assert!(compare_versions("0.9.0", "1.0.0") < 0);
    }
}
