//! Replay player that does not start Brawlhalla: ReplayEngine.exe (its own process) simulates the match from the inputs of the
//! .replay file and makes a "film" of it, which the page draws (src/renderer/src/lib/matchPlayer.js). It reads the pictures,
//! the sounds and the rules in the user's own copy of the game, never written nor shipped.
//! A replay only plays with the files of the game version that recorded it: Steam's folder, the copies made by the player that
//! runs the game (player.rs), and the versions the user asked to keep, so that they still play after a Brawlhalla patch.
use crate::plugins::manager;
use crate::util::{dirs, lock, now_ms, read_json, resource, NO_WINDOW};
use crate::{dialogs, events, player};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::io::{BufReader, Read, Write};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use std::{fs, thread};

type Answer = Result<(Value, Vec<u8>), String>;
struct Engine { child: Child, input: ChildStdin, launch: u64 }
static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
static WAITING: Mutex<Option<HashMap<u64, (u64, mpsc::Sender<Answer>)>>> = Mutex::new(None);
static NEXT: AtomicU64 = AtomicU64::new(1);
/// Counts the uses: a stop planned after the player is closed is dropped when it was opened again.
static USES: AtomicU64 = AtomicU64::new(0);
/// The engine keeps a version of the game in memory (about 300 MB): it leaves this long after the player is closed.
const IDLE: Duration = Duration::from_secs(180);

/* ---------- Engine process ---------- */
fn start() -> Result<Engine, String> {
    let exe = resource(&["replay-engine", "ReplayEngine.exe"]);
    let mut child = Command::new(exe).arg(dirs().data.join("replay-engine")).arg(resource(&["studio", "vgmstream", "vgmstream-cli.exe"]))
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(NO_WINDOW).spawn().map_err(|e| format!("engine:{e}"))?;
    let (input, out, launch) = (child.stdin.take().unwrap(), child.stdout.take().unwrap(), NEXT.fetch_add(1, Ordering::Relaxed));
    thread::spawn(move || {
        let mut out = BufReader::with_capacity(1 << 16, out);
        while let Ok((head, body)) = frame(&mut out) {
            let tx = head["id"].as_u64().and_then(|i| lock(&WAITING).as_mut()?.remove(&i));
            if let Some((_, tx)) = tx { let _ = tx.send(if head["ok"] == true { Ok((head, body)) } else { Err(head["error"].as_str().unwrap_or("engine").to_string()) }); }
        }
        // the engine is gone: those who wait for it are told, by dropping their channel
        if let Some(w) = lock(&WAITING).as_mut() { w.retain(|_, v| v.0 != launch) }
        let mut e = lock(&ENGINE);
        if e.as_ref().is_some_and(|e| e.launch == launch) { if let Some(mut e) = e.take() { let _ = e.child.wait(); } }
    });
    Ok(Engine { child, input, launch })
}
/// One answer: length of the header (u32), length of the body (u64), the header (JSON) and the body.
fn frame(r: &mut impl Read) -> std::io::Result<(Value, Vec<u8>)> {
    let mut n = [0; 12];
    r.read_exact(&mut n)?;
    let (head, body) = (u32::from_le_bytes(n[..4].try_into().unwrap()) as u64, u64::from_le_bytes(n[4..].try_into().unwrap()));
    let mut take = |n: u64| { let mut b = vec![]; r.take(n).read_to_end(&mut b).and_then(|k| if k as u64 == n { Ok(b) } else { Err(std::io::ErrorKind::UnexpectedEof.into()) }) };
    let h = take(head)?;
    Ok((serde_json::from_slice(&h)?, take(body)?))
}
fn ask(cmd: &str, params: Value) -> Answer {
    let (tx, rx) = mpsc::channel();
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut m = Map::from_iter([("id".to_string(), json!(id)), ("cmd".to_string(), json!(cmd))]);
    m.extend(params.as_object().cloned().unwrap_or_default());
    {
        let mut e = lock(&ENGINE);
        if e.is_none() { if cmd == "get" { return Err("closed".into()) } *e = Some(start()?) }
        let e = e.as_mut().unwrap();
        lock(&WAITING).get_or_insert_default().insert(id, (e.launch, tx));
        if writeln!(e.input, "{}", Value::Object(m)).and_then(|_| e.input.flush()).is_err() { if let Some(w) = lock(&WAITING).as_mut() { w.remove(&id); } return Err("engine stopped".into()) }
    }
    rx.recv_timeout(Duration::from_secs(120)).map_err(|_| "engine stopped".to_string())?
}
pub fn stop() { if let Some(mut e) = lock(&ENGINE).take() { let _ = e.child.kill(); let _ = e.child.wait(); } }

/// `film://<film>/json`, `/image/<n>`, `/sound/<n>` and `film://tune/<name>`: what the page draws and plays.
pub fn serve(path: &str) -> Option<(String, Vec<u8>)> {
    let (h, b) = ask("get", json!({ "path": path })).ok()?;
    Some((h["type"].as_str()?.to_string(), b))
}

/* ---------- Game folders ---------- */
fn kept_root() -> PathBuf {
    // tests keep to their own data folder
    if std::env::var_os("WAVEDASH_USER_DATA").is_some_and(|v| !v.is_empty()) { return dirs().data.join("ReplayVersions") }
    PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("WaveDash").join("ReplayVersions")
}
fn is_version(v: &str) -> bool { v.split_once('.').is_some_and(|(a, b)| [a, b].iter().all(|x| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit()))) }
/// Versions kept by the user: finished copies only (a copy under way has another name).
fn kept() -> Vec<(String, PathBuf)> { fs::read_dir(kept_root()).into_iter().flatten().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path())).filter(|(v, _)| is_version(v)).collect() }
/// Folders added by the user (an old copy of the game kept somewhere): they are read where they are.
fn added() -> Vec<PathBuf> { read_json(&dirs().data.join("replay-games.json")).and_then(|v| Some(v.as_array()?.iter().filter_map(|p| p.as_str().map(PathBuf::from)).filter(|d| is_game(d)).collect())).unwrap_or_default() }
fn is_game(d: &Path) -> bool { d.join("BrawlhallaAir.swf").is_file() && d.join("Game.swz").is_file() && d.join("anims").is_dir() }
fn add() -> Value {
    let Some(d) = dialogs::folder() else { return json!({ "ok": false }) };
    // the folder itself, or the game just inside
    let Some(d) = [d.clone(), d.join("game"), d.join("Brawlhalla")].into_iter().find(|d| is_game(d)) else { return json!({ "ok": false, "error": "not-game" }) };
    let mut l = added();
    if !l.contains(&d) { l.push(d) }
    match fs::write(dirs().data.join("replay-games.json"), json!(l).to_string()) { Ok(()) => json!({ "ok": true }), Err(e) => json!({ "ok": false, "error": e.to_string() }) }
}
/// Every copy of the game on this computer, with its version when it is known.
fn games() -> Vec<(Option<String>, PathBuf)> {
    let mut l: Vec<(Option<String>, PathBuf)> = vec![];
    if let Some(d) = player::find_game_dir() { l.push((player::version_of(&d), d)) }
    l.extend(kept().into_iter().chain(player::installed()).map(|(v, d)| (Some(v), d)));
    l.extend(added().into_iter().map(|d| (player::version_of(&d), d)));
    l
}
/// Folders worth a try for a version: those known to hold it, then the unknown ones.
fn folders(want: Option<&str>) -> Vec<PathBuf> {
    let l = games();
    let mut out: Vec<PathBuf> = l.iter().filter(|g| want.is_none() || g.0.as_deref() == want).map(|g| g.1.clone()).collect();
    out.extend(l.into_iter().filter(|g| want.is_some() && g.0.is_none()).map(|g| g.1));
    out
}

/* ---------- Keeping a version ---------- */
/// What the player reads in the game folder.
const PARTS: [&str; 4] = ["anims", "audio", "bones", "mapArt"];
fn parts(game: &Path) -> std::io::Result<Vec<(PathBuf, u64)>> {
    let mut out = vec![];
    for e in fs::read_dir(game)?.flatten() {
        let (p, n) = (e.path(), e.file_name().to_string_lossy().to_lowercase());
        if p.is_file() && (n.ends_with(".swf") || n.ends_with(".swz")) { out.push((p.clone(), e.metadata()?.len())) }
    }
    for d in PARTS { if game.join(d).is_dir() { player::list_files(&game.join(d), &mut out)? } }
    Ok(out)
}
static KEEPING: Mutex<Option<f64>> = Mutex::new(None);
fn copy(game: &Path, version: &str) -> std::io::Result<()> {
    let (dest, tmp) = (kept_root().join(version), kept_root().join(format!("{version}.partial")));
    let _ = fs::remove_dir_all(&tmp);
    let files = parts(game)?;
    let total = files.iter().map(|f| f.1).sum::<u64>().max(1);
    let (mut done, mut last) = (0, 0);
    for (f, size) in files {
        let to = tmp.join(f.strip_prefix(game).map_err(std::io::Error::other)?);
        if let Some(p) = to.parent() { fs::create_dir_all(p)? }
        fs::copy(&f, to)?;
        done += size;
        if now_ms() - last > 250 { last = now_ms(); *lock(&KEEPING) = Some(done as f64 / total as f64); notify() }
    }
    // Steam may have patched the game meanwhile: a mix of two versions is worth nothing
    if player::version_of(&tmp).as_deref() != Some(version) || player::version_of(game).as_deref() != Some(version) { let _ = fs::remove_dir_all(&tmp); return Err(std::io::Error::other("the game changed during the copy")) }
    if dest.exists() { fs::remove_dir_all(&dest)? }
    fs::rename(tmp, dest)
}
/// Copies what the player needs from the Steam game, so that its replays still play after the next Brawlhalla patch.
fn keep() -> Result<(), String> {
    { let mut k = lock(&KEEPING); if k.is_some() { return Ok(()) } *k = Some(0.0) }
    notify();
    let r = player::find_game_dir().ok_or_else(|| "no game".to_string()).and_then(|g| { let v = player::version_of(&g).ok_or("unknown version")?; copy(&g, &v).map_err(|e| e.to_string()) });
    *lock(&KEEPING) = None;
    notify();
    r
}
/// The version Steam has, those that will still be there after its next patch, and what keeping the current one takes (bytes).
fn status() -> Value {
    let steam = player::find_game_dir();
    let version = steam.as_deref().and_then(player::version_of);
    let mut safe: Vec<String> = kept().into_iter().chain(player::installed()).map(|k| k.0).chain(added().iter().filter_map(|d| player::version_of(d))).collect();
    safe.sort();
    safe.dedup();
    let size = steam.filter(|_| version.as_ref().is_some_and(|v| !safe.contains(v))).and_then(|g| parts(&g).ok()).map_or(0, |l| l.iter().map(|f| f.1).sum());
    json!({ "steam": version, "kept": safe, "size": size, "keeping": *lock(&KEEPING) })
}
fn notify() { events::emit("replay:status", json!({ "keeping": *lock(&KEEPING) })) }

/* ---------- Requests of the interface (`replay:…`) ---------- */
/// A refusal of the engine is "code:text"; the page has a text for each code.
fn refusal(e: String, patch: Option<String>) -> Value { let (code, text) = e.split_once(':').unwrap_or((&e, "")); json!({ "ok": false, "error": code, "detail": text, "version": patch }) }
fn film(cmd: &str, a: &[Value]) -> Value {
    let v = |i: usize| a.get(i).unwrap_or(&Value::Null);
    let Some(path) = manager::file_of(v(0).as_i64().unwrap_or(0), v(1).as_str().unwrap_or("")) else { return refusal("file".into(), None) };
    let patch = fs::File::open(&path).ok().and_then(player::replay_patch);
    match ask(cmd, json!({ "path": path, "sound": v(2) == true, "games": folders(patch.as_deref()) })) { Ok((h, _)) => h, Err(e) => refusal(e, patch) }
}
pub fn handle(name: &str, a: &[Value]) -> Result<Value, String> {
    if matches!(name, "warm" | "open" | "tune") { USES.fetch_add(1, Ordering::Relaxed); }
    Ok(match name {
        "status" => status(),
        // the list of replays is on screen: the first replay will open faster
        "warm" => { thread::spawn(|| { let _ = ask("warm", json!({ "games": folders(None) })); idle(); }); Value::Null }
        "open" | "tune" => film(name, a),
        "add" => add(),
        "close" => { idle(); Value::Null }
        "keep" => match keep() { Ok(()) => json!({ "ok": true }), Err(e) => json!({ "ok": false, "error": e }) },
        _ => return Err(format!("unknown request: replay:{name}")),
    })
}
fn idle() {
    let n = USES.load(Ordering::Relaxed);
    thread::spawn(move || { thread::sleep(IDLE); if USES.load(Ordering::Relaxed) == n { stop() } });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn frames() {
        let mut b = vec![];
        for (h, d) in [(r#"{"id":1,"ok":true}"#, &b"abc"[..]), (r#"{"id":2}"#, b"")] { b.extend((h.len() as u32).to_le_bytes()); b.extend((d.len() as u64).to_le_bytes()); b.extend(h.as_bytes()); b.extend(d) }
        let mut r = &b[..];
        assert_eq!(frame(&mut r).unwrap(), (json!({ "id": 1, "ok": true }), b"abc".to_vec()));
        assert_eq!(frame(&mut r).unwrap().0["id"], 2);
        assert!(frame(&mut r).is_err());
        assert!(frame(&mut &b[..20]).is_err());
    }
    #[test]
    fn refusals_have_a_code() {
        assert_eq!(refusal("mode:horde".into(), Some("11.02".into())), json!({ "ok": false, "error": "mode", "detail": "horde", "version": "11.02" }));
        assert_eq!(refusal("game".into(), None)["error"], "game");
    }
    #[test]
    fn version_names() { assert!(is_version("11.02")); for v in ["11.02.partial", "shots", "11", ".1", "1."] { assert!(!is_version(v)) } }
}
