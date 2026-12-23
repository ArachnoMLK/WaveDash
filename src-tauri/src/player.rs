//! Second replay player, for the replays the simulator (replay.rs) refuses: the real game's code, run on our harness
//! (Harness.swf). It starts, hidden, the first time it is asked for, and idles at a few frames per second while hidden.
//! Install: WaveDash never ships or downloads game files. "Install the player" copies the user's own Steam Brawlhalla (read
//! only) to %LOCALAPPDATA%\WaveDash\ReplayPlayer\<version>, adds Harness.swf (bundled with WaveDash) and its own AIR
//! descriptor, and runs the game's captive AIR runtime renamed WaveDashPlayer.exe. The copy keeps playing replays of its
//! version after a Brawlhalla patch; the Steam folder is never written.
//! A replay only plays in the game version that recorded it: versions are installed side by side, one runs at a time, and
//! opening a replay of another installed version restarts the player in that version.
//! Control: JSON lines over TCP 127.0.0.1 (the harness CommandServer). Placement: the player window is owned by the WaveDash
//! window (always just above it, minimized with it) and moved over the rectangle the Replays tab reserves for it.
use crate::plugins::manager;
use crate::util::{compare_versions, dirs, lock, now_ms, read_json, resource, sha1_hex, NO_WINDOW};
use crate::{app, dialogs, events, system};
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{mpsc, LazyLock, Mutex};
use std::time::Duration;
use std::{fs, thread};
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowExW, GetWindowThreadProcessId, SetWindowLongPtrW, GWLP_HWNDPARENT};

const TITLE: &str = "WaveDash replay player";
const EXE: &str = "WaveDashPlayer.exe";
/// Game versions the bundled harness supports, by SHA-1 of BrawlhallaAir.swf (names inside the game change every patch).
const SUPPORTED: [(&str, &str); 2] = [("52490cdf9e3c65c23ade5996a2bbfd553ddef340", "11.01"), ("d38c94fec2565ec6706d6542c6387b320d66552b", "11.02")];
/// Older versions, for the simulator only.
const OLDER: [(&str, &str); 1] = [("4999cb459b205dfb9b0e6d55864d8e926ddcc814", "11.00")];
/// The development setup only runs this version.
const DEV_VERSION: &str = "11.01";
/// Replay format version -> patch: it goes up by one at every patch (checked on 10,700+ local replays).
const FIRST_FORMAT: u32 = 261;
const PATCHES: [&str; 13] = ["10.02", "10.03", "10.04", "10.05", "10.06", "10.07", "10.08", "10.09", "10.10", "10.11", "11.00", "11.01", "11.02"];
/// Development tests can run next to an installed WaveDash (another port, no bh-harness fallback).
static PORT: LazyLock<u16> = LazyLock::new(|| std::env::var("WAVEDASH_PLAYER_PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(47831));

type Rect = [f64; 4];
#[derive(Default)]
struct Player {
    /// Game version of the running (or starting) player.
    running: String,
    state: &'static str, error: String, progress: f64, replay: Option<String>, analysed: bool,
    /// Counts the launches: the threads of a previous launch stop by themselves.
    launch: u64,
    pid: Option<u32>, sock: Option<TcpStream>, hwnd: isize, shown: bool, bounds: [i32; 4], rect: Option<Rect>,
    reply: Option<mpsc::Sender<Value>>,
}
static P: LazyLock<Mutex<Player>> = LazyLock::new(|| Mutex::new(Player { state: "off", ..Default::default() }));
impl Player {
    fn send(&mut self, msg: Value) { if let Some(s) = &mut self.sock { let _ = s.write_all(format!("{msg}\n").as_bytes()); } }
    fn hide(&mut self) { if self.shown { self.shown = false; self.send(json!({ "cmd": "window", "visible": false })) } }
}

/* ---------- Where the player is ---------- */
fn install_root() -> PathBuf { PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap_or_default()).join("WaveDash").join("ReplayPlayer") }
fn kit(version: &str) -> PathBuf { resource(&["replay-player", version, "Harness.swf"]) }

/// Installed players, newest version first: folders with WaveDashPlayer.exe and Harness.swf.
pub fn installed() -> Vec<(String, PathBuf)> {
    let mut l: Vec<(String, PathBuf)> = fs::read_dir(install_root()).into_iter().flatten().flatten().map(|e| (e.file_name().to_string_lossy().into_owned(), e.path()))
        .filter(|(v, d)| v.split_once('.').is_some_and(|(a, b)| [a, b].iter().all(|x| !x.is_empty() && x.bytes().all(|c| c.is_ascii_digit()))) && d.join(EXE).exists() && d.join("Harness.swf").exists()).collect();
    l.sort_by(|a, b| compare_versions(&b.0, &a.0).cmp(&0));
    l
}
/// Versions this computer can play, newest first.
fn versions() -> Vec<String> {
    let l: Vec<String> = installed().into_iter().map(|i| i.0).collect();
    if l.is_empty() && dev_setup().is_some() { vec![DEV_VERSION.into()] } else { l }
}

/// Patch of a replay ("11.02"), "v274" for a format we do not know yet, None when the content is not a replay. Read from the
/// content (zlib, then XOR), not from the file name, so a renamed file still works.
pub fn replay_patch(file: impl Read) -> Option<String> {
    let mut b = [0; 4];
    flate2::read::ZlibDecoder::new(file).read_exact(&mut b).ok()?;
    let v = u32::from_be_bytes(b) ^ 0x6b10de3c;                                // first bytes of the game's XOR key
    match PATCHES.get(v.wrapping_sub(FIRST_FORMAT) as usize) { Some(p) => Some(p.to_string()), None => (1..10000).contains(&v).then(|| format!("v{v}")) }
}

/// Development setup (bh-harness folder run by the AIR SDK's adl64); the installed player does not use it.
fn dev_setup() -> Option<(PathBuf, PathBuf)> {
    if std::env::var_os("WAVEDASH_NO_DEV_PLAYER").is_some() { return None }
    let ok = |d: &Path| d.join("harness/application-wavedash.xml").exists() && d.join("runtime-11.01/Harness.swf").exists();
    let cfg = read_json(&dirs().data.join("replay-player.json")).unwrap_or_default();
    let path = |k: &str| cfg[k].as_str().filter(|s| !s.is_empty()).map(PathBuf::from);
    let dir = path("dir").filter(|d| ok(d)).or_else(|| if dirs().packaged { None } else { Some(dirs().resources.join("../../bh-harness")).filter(|d| ok(d)) })?;
    let adl = path("adl").filter(|p| p.exists()).or_else(|| {
        let mut c = vec![dir.join("airsdk/bin/adl64.exe")];
        let mut sdks: Vec<PathBuf> = fs::read_dir(PathBuf::from(std::env::var_os("USERPROFILE")?).join("AIRSDKs")).into_iter().flatten().flatten().map(|e| e.path()).collect();
        sdks.sort();
        c.extend(sdks.iter().rev().map(|s| s.join("bin/adl64.exe")));
        c.into_iter().find(|p| p.exists())
    })?;
    Some((dir, adl))
}

pub fn status() -> Value {
    let l = versions();
    let p = lock(&P);
    let mut v = json!({ "state": p.state, "replay": p.replay, "analysed": p.analysed, "progress": p.progress, "installed": !l.is_empty() });
    if !p.error.is_empty() { v["error"] = json!(p.error) }
    if let Some(x) = Some(&p.running).filter(|r| !r.is_empty()).or(l.first()) { v["version"] = json!(x) }
    v["versions"] = json!(l);
    v
}
fn notify() { events::emit("replayPlayer:status", status()) }
fn set_state(s: &'static str, err: &str) { { let mut p = lock(&P); (p.state, p.error) = (s, err.to_string()) } notify() }

/* ---------- Install from the user's Steam Brawlhalla ---------- */
fn is_game_dir(d: &Path) -> bool { d.join("BrawlhallaAir.swf").exists() && d.join("Brawlhalla.exe").exists() && d.join("META-INF/AIR/extensions").exists() }
/// Steam libraries (registry + libraryfolders.vdf), then the usual places.
pub fn find_game_dir() -> Option<PathBuf> {
    let mut roots: BTreeSet<PathBuf> = [r"C:\Program Files (x86)\Steam", r"C:\Program Files\Steam"].iter().map(PathBuf::from).collect();
    if let Some(s) = system::steam_dir() { roots.insert(PathBuf::from(s.replace('/', "\\"))); }
    let path = regex::Regex::new(r#""path"\s+"([^"]+)""#).unwrap();
    for r in roots.clone() {
        let vdf = fs::read_to_string(r.join("steamapps/libraryfolders.vdf")).unwrap_or_default();
        for c in path.captures_iter(&vdf) { roots.insert(PathBuf::from(c[1].replace("\\\\", "\\"))); }
    }
    roots.into_iter().map(|r| r.join(r"steamapps\common\Brawlhalla")).find(|d| is_game_dir(d))
}

/// Version of a copy of the game we know ("11.02"), None for a newer one. The answer is kept: the file is large.
pub fn version_of(dir: &Path) -> Option<String> {
    type Seen = std::collections::HashMap<PathBuf, (Option<std::time::SystemTime>, u64, Option<String>)>;
    static SEEN: LazyLock<Mutex<Seen>> = LazyLock::new(Default::default);
    let f = dir.join("BrawlhallaAir.swf");
    let m = fs::metadata(&f).ok()?;
    let (date, size) = (m.modified().ok(), m.len());
    if let Some(s) = lock(&SEEN).get(&f).filter(|s| (s.0, s.1) == (date, size)) { return s.2.clone() }
    let hash = sha1_hex(&fs::read(&f).ok()?);
    let v = SUPPORTED.iter().chain(&OLDER).find(|s| s.0 == hash).map(|s| s.1.to_string());
    lock(&SEEN).insert(f, (date, size, v.clone()));
    v
}

/// AIR descriptor of the player: our own id (so its own app storage, never the real game's), only the 3 native extensions it
/// needs, hidden borderless window. The captive runtime wants `<filename>` = the exe name.
const DESCRIPTOR: &str = r#"<?xml version="1.0" encoding="utf-8" ?>
<application xmlns="http://ns.adobe.com/air/application/51.0">
  <id>WaveDashReplayPlayer</id>
  <versionNumber>1.0</versionNumber>
  <filename>WaveDashPlayer</filename>
  <architecture>64</architecture>
  <name>WaveDash replay player</name>
  <extensions>
    <extensionID>WindowsExtensionWrapper</extensionID>
    <extensionID>DesktopExtension</extensionID>
    <extensionID>SoundEngineExtension</extensionID>
  </extensions>
  <supportedProfiles>extendedDesktop</supportedProfiles>
  <initialWindow>
    <title>WaveDash replay player</title>
    <content>Harness.swf</content>
    <systemChrome>none</systemChrome>
    <transparent>false</transparent>
    <visible>false</visible>
    <renderMode>direct</renderMode>
  </initialWindow>
</application>
"#;

pub fn list_files(d: &Path, out: &mut Vec<(PathBuf, u64)>) -> std::io::Result<()> {
    for e in fs::read_dir(d)? {
        let (e, t) = { let e = e?; let t = e.file_type()?; (e, t) };
        if t.is_dir() { list_files(&e.path(), out)? } else if t.is_file() { out.push((e.path(), e.metadata()?.len())) }
    }
    Ok(())
}
fn copy_game(src: &Path, version: &str) -> std::io::Result<()> {
    let (dest, tmp) = (install_root().join(version), install_root().join(format!("{version}.partial")));
    let _ = fs::remove_dir_all(&tmp);
    let mut files = vec![];
    list_files(src, &mut files)?;
    let total = files.iter().map(|f| f.1).sum::<u64>().max(1);
    let (mut done, mut last) = (0, 0);
    for (f, size) in files {
        let to = tmp.join(f.strip_prefix(src).map_err(std::io::Error::other)?);
        if let Some(p) = to.parent() { fs::create_dir_all(p)? }
        fs::copy(&f, to)?;
        done += size;
        if now_ms() - last > 250 { last = now_ms(); lock(&P).progress = done as f64 / total as f64; notify() }
    }
    fs::copy(kit(version), tmp.join("Harness.swf"))?;
    fs::rename(tmp.join("Brawlhalla.exe"), tmp.join(EXE))?;
    fs::write(tmp.join("META-INF/AIR/application.xml"), DESCRIPTOR)?;
    fs::write(tmp.join("wavedash-player.json"), json!({ "version": version, "source": src, "installed": crate::util::iso(now_ms()) }).to_string())?;
    if dest.exists() { fs::remove_dir_all(&dest)? }
    fs::rename(tmp, dest)
}
/// An install that cannot be done. Another version may already be installed and running: it is left alone.
fn refuse(e: &str) {
    { let mut p = lock(&P); p.error = e.to_string(); if p.pid.is_none() { p.state = "missing" } }
    notify()
}
/// `want`: the version a replay needs; nothing is copied when the Steam game is another one.
fn install(want: Option<&str>) {
    static ONE: Mutex<()> = Mutex::new(());
    let Ok(_g) = ONE.try_lock() else { return };
    let src = match find_game_dir() { Some(s) => s, None => match dialogs::folder() { Some(s) if is_game_dir(&s) => s, Some(_) => return refuse("not-game"), None => return } };
    let hash = fs::read(src.join("BrawlhallaAir.swf")).map(|b| sha1_hex(&b)).unwrap_or_default();
    let Some((_, version)) = SUPPORTED.iter().find(|(h, v)| *h == hash && kit(v).exists()) else { return refuse("unsupported") };
    if want.is_some_and(|w| w != *version) { return refuse("other-version") }
    stop();
    lock(&P).progress = 0.0;
    set_state("installing", "");
    match copy_game(&src, version) {
        Ok(()) => { lock(&P).progress = 1.0; set_state("off", ""); start_version(Some(version)) }
        Err(e) => set_state("missing", &e.to_string()),
    }
}
fn uninstall() {
    stop();
    let e = if install_root().exists() { fs::remove_dir_all(install_root()).err().map(|e| e.to_string()) } else { None };
    set_state("missing", &e.unwrap_or_default());
}

/* ---------- Harness process and command channel ---------- */
fn address() -> SocketAddr { (Ipv4Addr::LOCALHOST, *PORT).into() }
/// Starts the hidden player (WaveDash startup). Does nothing when it is not installed.
pub fn start() { start_version(None) }
/// Starts the player in `want`, or in the newest installed version.
fn start_version(want: Option<&str>) {
    if lock(&P).pid.is_some() { return }
    let l = installed();
    let found = l.iter().find(|i| Some(i.0.as_str()) == want).or(l.first()).cloned();
    let running = found.as_ref().map_or(DEV_VERSION.to_string(), |i| i.0.clone());
    let mut cmd = if let Some((_, dir)) = found {
        let mut c = Command::new(dir.join(EXE));
        c.current_dir(dir);
        c
    } else if let Some((dir, adl)) = dev_setup() {
        let mut c = Command::new(adl);
        c.args(["-nodebug", "-profile", "extendedDesktop"]);
        let ext = dir.join("exp1").join("ext");
        if ext.exists() { c.arg("-extdir").arg(ext); }
        c.arg(dir.join("harness").join("application-wavedash.xml")).arg(dir.join(format!("runtime-{DEV_VERSION}"))).arg("--").current_dir(dir.join("harness"));
        c
    } else { lock(&P).running.clear(); return set_state("missing", "") };
    lock(&P).running = running;
    set_state("loading", "");
    // A player left over by a WaveDash that did not quit cleanly still holds the port: ask it to quit first.
    if let Ok(mut s) = TcpStream::connect_timeout(&address(), Duration::from_millis(300)) {
        let _ = s.write_all(b"{\"cmd\":\"quit\"}\n");
        thread::sleep(Duration::from_secs(2));
    }
    cmd.arg("host=1").arg(format!("port={}", *PORT)).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).creation_flags(NO_WINDOW);
    let mut child = match cmd.spawn() { Ok(c) => c, Err(e) => return set_state("error", &e.to_string()) };
    let mine = { let mut p = lock(&P); p.launch += 1; (p.pid, p.hwnd, p.replay, p.shown) = (Some(child.id()), 0, None, false); p.launch };
    thread::spawn(move || connection(mine));
    thread::spawn(move || {
        let code = child.wait().ok().and_then(|s| s.code());
        {
            let mut p = lock(&P);
            if p.launch != mine || p.pid.is_none() { return }                  // stopped on purpose
            (p.pid, p.sock, p.hwnd, p.replay, p.shown) = (None, None, 0, None, false);
        }
        set_state("error", &format!("player stopped ({})", code.map_or("?".into(), |c| c.to_string())))
    });
}

/// Connects to the player once it listens (up to 2 min), then reads its messages.
fn connection(mine: u64) {
    let current = || { let p = lock(&P); p.launch == mine && p.pid.is_some() };
    thread::sleep(Duration::from_millis(1500));
    for _ in 0..240 {
        if !current() { return }
        if let Ok(s) = TcpStream::connect_timeout(&address(), Duration::from_millis(500)) {
            let _ = s.set_nodelay(true);
            lock(&P).sock = s.try_clone().ok();
            for l in BufReader::new(s).lines().map_while(Result::ok) { if let Ok(m) = serde_json::from_str::<Value>(&l) { on_message(&m) } }
            if !current() { return }
            lock(&P).sock = None;
        }
        thread::sleep(Duration::from_millis(500));
    }
}
fn on_message(m: &Value) {
    match m["event"].as_str().unwrap_or("") {
        "hello" if m["ready"] == true => ready(),
        "ready" => ready(),
        "opened" => { { let mut p = lock(&P); p.replay = m["path"].as_str().map(String::from); p.analysed = false } notify(); reply(m) }
        "error" => reply(m),
        "analysed" => { lock(&P).analysed = true; notify() }
        _ => {}
    }
}
fn reply(m: &Value) { if let Some(tx) = lock(&P).reply.take() { let _ = tx.send(m.clone()); } }

/// Window of a player process. By process too: another player (previous version closing, second WaveDash) has the same title.
fn find_window(pid: u32) -> Option<HWND> {
    let (title, mut after) = (HSTRING::from(TITLE), None);
    while let Ok(h) = unsafe { FindWindowExW(None, after, PCWSTR::null(), &title) } {
        let mut owner = 0;
        unsafe { GetWindowThreadProcessId(h, Some(&mut owner)) };
        if owner == pid { return Some(h) }
        after = Some(h);
    }
    None
}
/// The game is loaded: its window becomes owned by WaveDash's (always just above it, minimized and hidden with it).
fn ready() {
    let Some(pid) = lock(&P).pid else { return };
    for _ in 0..20 {
        if let Some(h) = find_window(pid) {
            if let Some(w) = app::main_hwnd() { unsafe { SetWindowLongPtrW(h, GWLP_HWNDPARENT, w.0 as isize); } }
            lock(&P).hwnd = h.0 as isize;
            break;
        }
        thread::sleep(Duration::from_millis(500));
    }
    set_state("ready", "");
    follow();
}
/// Window of the player, when it exists (tests).
pub fn window() -> Option<HWND> { Some(lock(&P).hwnd).filter(|h| *h != 0).map(|h| HWND(h as *mut _)) }

pub fn stop() {
    let pid = { let mut p = lock(&P); p.send(json!({ "cmd": "quit" })); p.sock = None; p.hwnd = 0; p.shown = false; p.replay = None; p.pid.take() };
    if let Some(pid) = pid { if !crate::util::wait_process(pid, Duration::from_millis(1500)) { crate::util::kill_process(pid) } }
}

/* ---------- Placement ---------- */
/// Moves the player over its rectangle, or hides it. Called when the window moves, changes size or visibility.
pub fn follow() {
    // Read before taking the lock: the window answers from the main thread, which may be waiting for the lock itself.
    let g = app::geometry();
    let mut p = lock(&P);
    if p.state != "ready" || p.hwnd == 0 { return }
    let (Some(r), Some(g)) = (p.rect, g) else { return p.hide() };
    // AIR is DPI-unaware: Windows gives it coordinates scaled by the system DPI (primary display), and the game only follows
    // a size it set itself (an outside resize leaves its stage at the old size). So: physical pixels / system scale, applied
    // by AIR through the window command.
    let px = |v: f64| (v * g.css).round() / g.system;
    let b = [(g.x as f64 / g.system + px(r[0])).round() as i32, (g.y as f64 / g.system + px(r[1])).round() as i32, px(r[2]).round() as i32, px(r[3]).round() as i32];
    if b == p.bounds && p.shown { return }
    let mut m = json!({ "cmd": "window", "x": b[0], "y": b[1], "width": b[2], "height": b[3] });
    if !p.shown { m["visible"] = json!(true) }
    (p.bounds, p.shown) = (b, true);
    p.send(m);
}

/// Opens a replay. When it needs another installed version, the player restarts in that version (state loading, then ready)
/// and the page asks again.
fn open(account: i64, file: &str) -> Value {
    let fail = |e: &str| json!({ "ok": false, "error": e });
    let Some(path) = manager::file_of(account, file) else { return fail("replay file not found") };
    let need = fs::File::open(&path).ok().and_then(replay_patch);
    let l = versions();
    let (tx, rx) = mpsc::channel();
    {
        let mut p = lock(&P);
        match p.state { "ready" => {} "missing" | "installing" => return fail("player not installed"), _ => return fail("player still loading") }
        p.error.clear();                                                       // an install refused for the previous replay
        match need.filter(|n| *n != p.running) {
            None => { p.reply = Some(tx); p.send(json!({ "cmd": "open", "path": path })) }
            Some(n) => {
                (p.replay, p.analysed) = (None, false);
                if l.contains(&n) {
                    p.state = "loading";
                    let n = n.clone();
                    thread::spawn(move || { stop(); start_version(Some(&n)) });
                } else {
                    // The previous replay must not keep playing (with sound) behind the message.
                    p.shown = false;
                    p.send(json!({ "cmd": "close" }));
                }
                drop(p);
                notify();
                if l.contains(&n) { return json!({ "ok": true }) }
                let known = SUPPORTED.iter().any(|(_, v)| *v == n);
                return json!({ "ok": false, "error": if known { "version-missing" } else { "version-unsupported" }, "version": n });
            }
        }
    }
    match rx.recv_timeout(Duration::from_secs(8)) {
        Err(_) => fail("no answer from the player"),
        Ok(m) if m["event"] == "error" => fail(&crate::util::js_string_or_empty(m.get("message"))),
        Ok(_) => json!({ "ok": true }),
    }
}

/// Requests of the interface (`replayPlayer:…`).
pub fn handle(name: &str, a: &[Value]) -> Result<Value, String> {
    let v = |i: usize| a.get(i).unwrap_or(&Value::Null);
    match name {
        "status" => {}
        "start" => start(),
        "open" => return Ok(open(v(0).as_i64().unwrap_or(0), v(1).as_str().unwrap_or(""))),
        "place" => {
            let r = v(0);
            let n = |k: &str| r[k].as_f64();
            let rect = (|| Some([n("x")?, n("y")?, n("width")?, n("height")?]))();
            lock(&P).rect = rect;
            follow();
            return Ok(Value::Null);
        }
        "close" => {
            { let mut p = lock(&P); (p.shown, p.rect, p.replay, p.analysed) = (false, None, None, false); p.send(json!({ "cmd": "close" })) }
            notify();
            return Ok(Value::Null);
        }
        "command" => {
            let cmd = v(0).as_str().unwrap_or("");
            if ["pause", "seek", "speed"].contains(&cmd) {
                let mut m = v(1).as_object().cloned().unwrap_or_default();
                m.insert("cmd".into(), json!(cmd));
                lock(&P).send(Value::Object(m));
            }
            return Ok(Value::Null);
        }
        "install" => install(v(0).as_str()),
        "uninstall" => uninstall(),
        _ => return Err(format!("unknown request: replayPlayer:{name}")),
    }
    Ok(status())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn replay(format: u32) -> Vec<u8> {
        let mut z = flate2::write::ZlibEncoder::new(vec![], flate2::Compression::default());
        z.write_all(&(format ^ 0x6b10de3c).to_be_bytes()).unwrap();
        z.write_all(&(0..20000u32).map(|i| (i * 7919 % 251) as u8).collect::<Vec<_>>()).unwrap();
        z.finish().unwrap()
    }
    #[test]
    fn replay_patch_reads_the_content() {
        for (v, p) in [(261, "10.02"), (271, "11.00"), (272, "11.01"), (273, "11.02"), (274, "v274")] { assert_eq!(replay_patch(&replay(v)[..]).as_deref(), Some(p)) }
        assert_eq!(replay_patch(&replay(273)[..100]).as_deref(), Some("11.02"));
        assert_eq!(replay_patch(&b"hello"[..]), None);
        assert_eq!(replay_patch(&b""[..]), None);
    }
    /// Every version the player supports has its harness in the resources and a known replay format.
    #[test]
    fn supported_versions_are_complete() {
        for (_, v) in SUPPORTED {
            assert!(PATCHES.contains(&v));
            assert!(Path::new(env!("CARGO_MANIFEST_DIR")).join("../resources/replay-player").join(v).join("Harness.swf").exists());
        }
    }
}
