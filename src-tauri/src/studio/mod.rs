//! Brawlhalla Studio: renders of legends and cosmetics from the installed game files.
//! BrawlRender.exe draws, ffmpeg writes the exports, vgmstream decodes the Wwise music. The interface receives the images
//! through the studio:// protocol (see `media`).
mod engine;
pub mod presets;

use crate::util::{self, dirs, ext_of, lock, now_ms, read_json, resource, safe_file_name, sha1_hex, sort_key, NO_WINDOW};
use crate::{db, dialogs};
use engine::Engine;
use presets::{AnimListing, Hero, Item, Powers, Row, WEAPON_ANM};
use regex::Regex;
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::ffi::OsStr;
use std::fs;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

type Res<T> = Result<T, String>;
const DEFAULT_GAME: &str = r"C:\Program Files (x86)\Steam\steamapps\common\Brawlhalla";

/* ---------- Folders and configuration ---------- */
fn dir(parts: &[&str]) -> PathBuf {
    let d = parts.iter().fold(dirs().data.join("studio"), |p, x| p.join(x));
    let _ = fs::create_dir_all(&d);
    d
}
fn env_path(name: &str) -> Option<PathBuf> { std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from) }
fn engine_path() -> PathBuf { env_path("WAVEDASH_STUDIO_ENGINE").unwrap_or_else(|| resource(&["studio", "engine", "BrawlRender.exe"])) }
fn ffmpeg_path() -> PathBuf {
    let p = resource(&["studio", "ffmpeg.exe"]);
    if p.exists() { p } else { dirs().resources.join("..").join("node_modules").join("ffmpeg-static").join("ffmpeg.exe") }
}
fn run<S: AsRef<OsStr>>(exe: &Path, args: impl IntoIterator<Item = S>) -> Res<String> {
    let o = Command::new(exe).args(args).creation_flags(NO_WINDOW).output().map_err(|e| e.to_string())?;
    if o.status.success() { return Ok(String::from_utf8_lossy(&o.stdout).into_owned()) }
    let e: Vec<char> = String::from_utf8_lossy(&o.stderr).trim().chars().collect();
    Err(e[e.len().saturating_sub(300)..].iter().collect())
}

struct State { game: PathBuf, engine: Option<Arc<Engine>>, state: &'static str, error: Option<String>, powers: Option<Arc<Powers>>, assets: HashMap<String, Arc<Vec<String>>> }
static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    let game = read_json(&dir(&[]).join("config.json")).and_then(|v| v["gamePath"].as_str().map(PathBuf::from)).unwrap_or_else(|| DEFAULT_GAME.into());
    Mutex::new(State { game, engine: None, state: "starting", error: None, powers: None, assets: HashMap::new() })
});
static BUSY: AtomicI64 = AtomicI64::new(0);
fn game() -> PathBuf { lock(&STATE).game.clone() }
fn game_ok(p: &Path) -> bool { p.join("Game.swz").exists() && p.join("anims").exists() }
/// Cache key: changes with every game patch.
fn game_stamp() -> String {
    let t = fs::metadata(game().join("Game.swz")).and_then(|m| m.modified()).ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    t.map_or("0".into(), |d| format!("{:.0}", (d.as_secs_f64() * 1000.0).round()))
}

/* ---------- Engine ---------- */
fn engine() -> Res<Arc<Engine>> {
    let mut s = lock(&STATE);
    if !engine_path().exists() { s.state = "missing-engine"; return Err("Render engine missing".into()) }
    if !game_ok(&s.game) { s.state = "missing-game"; return Err("Brawlhalla folder not found".into()) }
    if let Some(e) = &s.engine { return Ok(e.clone()) }
    let e = Arc::new(Engine::new(engine_path(), s.game.clone()));
    (s.engine, s.state) = (Some(e.clone()), "starting");
    let started = e.clone();
    std::thread::spawn(move || {
        let r = started.warm_up();
        let mut s = lock(&STATE);
        if !s.engine.as_ref().is_some_and(|x| Arc::ptr_eq(x, &started)) { return }     // another folder was picked meanwhile
        match r {
            Ok(()) => { (s.state, s.error) = ("ready", None); drop(s); preload() }
            Err(m) => { (s.state, s.error, s.engine) = ("error", Some(m), None) }
        }
    });
    Ok(e)
}
fn call(cmd: &str, params: Value) -> Res<Value> {
    BUSY.fetch_add(1, Ordering::Relaxed);
    let r = engine().and_then(|e| e.call(cmd, params.as_object().cloned().unwrap_or_default()));
    BUSY.fetch_sub(1, Ordering::Relaxed);
    r
}

/// JSON result cached on disk for the current game version.
fn cached(name: &str, produce: impl FnOnce() -> Res<Value>) -> Res<Value> {
    static UNSAFE: LazyLock<Regex> = LazyLock::new(|| Regex::new("[^A-Za-z0-9_.-]").unwrap());
    let file = dir(&["cache", &game_stamp()]).join(format!("{}.json", UNSAFE.replace_all(name, "_")));
    if let Some(v) = read_json(&file) { return Ok(v) }
    let v = produce()?;
    let _ = fs::write(file, v.to_string());
    Ok(v)
}
fn swz_file(name: &str) -> Res<String> {
    cached(&format!("swz-{name}"), || Ok(call("swzfile", json!({ "swz": "Game.swz", "name": name }))?["content"].clone())).map(|v| v.as_str().unwrap_or("").to_string())
}
/// "anims2": since engine r5 the list also gives the end of the loop (recoveryStart); the older cache does not have it.
fn listing(anm: &str) -> Res<AnimListing> { Ok(AnimListing::read(&cached(&format!("anims2-{anm}"), || call("anims", json!({ "file": format!("anims/{anm}.anm") })))?)) }
fn symbols(file: &str) -> Res<Vec<String>> {
    let v = cached(&format!("symbols-{file}"), || call("symbols", json!({ "file": file })))?;
    Ok(serde_json::from_value(v["symbols"].clone()).unwrap_or_default())
}

/// Background reading of the heavy files (emotes: about 40 s the first time), so everything is instant afterwards.
fn preload() {
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::Relaxed) { return }
    for f in std::iter::once("Animation_Emote").chain(WEAPON_ANM.iter().map(|w| w.1)) { if listing(f).is_err() { break } }     // retried on demand
    RUNNING.store(false, Ordering::Relaxed);
}

/* ---------- Catalog and animations ---------- */
fn heroes() -> Res<Vec<Hero>> { Ok(presets::parse_heroes(&swz_file("HeroTypes.xml")?)) }
fn hero(name: &str) -> Res<Option<Hero>> { Ok(heroes()?.into_iter().find(|h| h.name == name)) }
fn engine_catalog() -> Res<Value> { cached("catalog", || call("catalog", json!({}))) }

fn catalog() -> Res<Value> {
    let cat = engine_catalog()?;
    let known: HashMap<String, Hero> = heroes()?.into_iter().map(|h| (h.name.clone(), h)).collect();
    let mut list: Vec<(String, Value)> = cat["heroes"].as_array().into_iter().flatten().filter_map(|h| {
        let (name, bio) = (h["name"].as_str()?, h["bio"].as_str().unwrap_or(""));
        let weapons = &known.get(name)?.weapons;
        if ["DEFAULT_CHARACTER", "Random"].contains(&name) || weapons.is_empty() { return None }
        Some((sort_key(bio), json!({ "name": name, "bio": bio, "weapons": weapons })))
    }).collect();
    list.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(json!({ "heroes": list.into_iter().map(|x| x.1).collect::<Vec<_>>(), "costumes": cat["costumes"], "colors": cat["colors"] }))
}

/// Weapon skins matching a legend's weapons: the legend's own first, then the others by name.
fn weapon_skins(name: &str) -> Res<Value> {
    let Some(h) = hero(name)? else { return Ok(json!({})) };
    let rows = cached("weapon-skins", || {
        let g = |r: &Row, k: &str| r.get(k).cloned().unwrap_or_default();
        Ok(presets::parse_csv(&swz_file("weaponSkinTypes.csv")?).iter().filter(|r| !["", "Template"].contains(&g(r, "WeaponSkinName").as_str()))
            .map(|r| json!({ "name": g(r, "WeaponSkinName"), "base": g(r, "BaseWeapon"), "owner": g(r, "OwnerHero"), "key": g(r, "DisplayNameKey") })).collect())
    })?;
    let cat = engine_catalog()?;
    let display: HashMap<&str, &str> = cat["weapons"].as_array().into_iter().flatten().filter_map(|w| Some((w["name"].as_str()?, w["display"].as_str().filter(|d| !d.is_empty())?))).collect();
    let mut out = Map::new();
    for w in &h.weapons {
        let mut l: Vec<(bool, String, Value)> = rows.as_array().into_iter().flatten().filter(|r| r["base"] == w.as_str()).filter_map(|r| {
            let (n, own) = (r["name"].as_str()?, r["owner"] == name);
            let d = display.get(n).copied();
            (d.is_some() || own).then(|| { let d = d.unwrap_or(n); (!own, sort_key(d), json!({ "name": n, "display": d, "own": own })) })
        }).collect();
        l.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        out.insert(w.clone(), l.into_iter().map(|x| x.2).collect());
    }
    Ok(Value::Object(out))
}

fn legend_anims(name: &str) -> Res<Value> {
    let Some(h) = hero(name)? else { return Ok(json!([])) };
    let known = lock(&STATE).powers.clone();
    let powers = match known {
        Some(p) => p,
        None => {
            let p = Arc::new(Powers::new(presets::parse_csv(&swz_file("powerTypes.csv")?).into_iter().filter_map(|r| Some((r.get("PowerName")?.clone(), r)))));
            lock(&STATE).powers = Some(p.clone());
            p
        }
    };
    let mut listings = HashMap::new();
    for f in h.weapons.iter().filter_map(|w| presets::weapon_anm(w)) { listings.insert(f.to_string(), listing(f)?); }
    let lang = db::get_settings()["lang"].as_str().unwrap_or("en").to_string();
    Ok(json!(presets::legend_groups(&h, &powers, &listings, &listing("Animation_Emote")?, &lang)))
}

fn effect_files() -> Vec<String> {
    let mut l: Vec<String> = fs::read_dir(game()).into_iter().flatten().flatten().filter(|e| e.metadata().is_ok_and(|m| m.len() > 1000)).filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| { let l = n.to_lowercase(); l.starts_with("sfx_") && l.ends_with(".swf") }).collect();
    l.sort();
    l
}

fn items(kind: &str, query: &str, file: &str) -> Res<Vec<Item>> {
    static EFFECT_FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^SFX_[A-Za-z0-9_-]+\.swf$").unwrap());
    let mut list: Vec<Item> = match kind {
        "portrait" => {
            let mut s: Vec<String> = symbols("UI_Icons.swf")?.into_iter().filter(|n| n.starts_with("a_Roster_Pose_") && !n.ends_with('M')).collect();
            s.sort();
            s.into_iter().map(|n| Item { display: presets::spaced(&n["a_Roster_Pose_".len()..]), anim_class: format!("UI_Icons.swf/{n}"), name: n, sequence: None }).collect()
        }
        "effect" => {
            // "*": all files; "hero:Ninja": a legend's effects, filed by the game by weapon (SFX_Sword, SFX_Spear…) and in
            // the rigs of the weapon animation files.
            let h = match file.strip_prefix("hero:") { Some(n) => hero(n)?, None => None };
            let files = if file == "*" || h.is_some() { effect_files() } else if EFFECT_FILE.is_match(file) { vec![file.to_string()] } else { vec![] };
            let mut list = vec![];
            for f in files { list.extend(presets::effect_items(&f, &symbols(&f)?)) }
            if let Some(h) = h {
                for f in h.weapons.iter().filter_map(|w| presets::weapon_anm(w)) {
                    for (cls, _) in listing(f)?.classes {
                        let n = cls.split('/').nth(1).unwrap_or("").to_string();
                        if !n.starts_with("a__") { list.push(Item { display: presets::symbol_name(&n), name: n, anim_class: cls, sequence: None }) }
                    }
                }
                list.retain(|x| presets::hero_effect(&h.name, x.sequence.as_ref().map_or(&x.name, |s| &s[0])));
                // Base effects first, then the ones of the skins (_SwapAang…).
                list.sort_by_cached_key(|x| (x.name.contains("Swap"), sort_key(&x.display)));
            }
            list
        }
        _ => {
            let c = cached("cosmetics", || call("cosmetics", json!({})))?;
            let l: Vec<Item> = serde_json::from_value(c[kind].clone()).unwrap_or_default();
            l.into_iter().map(|x| if x.display.is_empty() { Item { display: x.name.clone(), ..x } } else { x }).collect()
        }
    };
    let q = query.trim().to_lowercase();
    if !q.is_empty() { list.retain(|x| x.display.to_lowercase().contains(&q) || x.name.to_lowercase().contains(&q)) }
    Ok(list)
}

/* ---------- Renders ---------- */
fn text_list(v: &Value, max: usize) -> Option<Vec<&str>> { v.as_array().map(|a| a.iter().filter_map(Value::as_str).take(max).collect()) }
fn engine_request(req: &Value) -> Value {
    let kind = req["kind"].as_str().unwrap_or("");
    let scale = req["scale"].as_f64().filter(|s| *s != 0.0).unwrap_or(2.0).clamp(0.5, 8.0);
    let mut r = json!({ "scale": util::js_num(scale), "flip": req["flip"] == true, "kind": kind });
    let name = |k: &str| req[k].as_str().filter(|s| !s.is_empty());
    let sequence = text_list(&req["sequence"], usize::MAX).filter(|_| kind == "effect");
    match kind {
        "legend" => {
            for (k, v) in [("animClass", req["animClass"].clone()), ("animation", req["animation"].clone()), ("costume", req["costume"].clone()), ("color", json!(name("color"))), ("weapon", json!(name("weapon"))), ("animations", json!(text_list(&req["animations"], 12)))] { r[k] = v }
        }
        "portrait" | "effect" => { r["animClass"] = req["animClass"].clone(); r["animation"] = json!(""); r["kind"] = json!(if sequence.is_some() { "swf" } else { kind }) }
        _ => {}
    }
    match sequence {
        Some(s) => r["sequence"] = s.into_iter().filter(|n| valid_id(n)).take(400).collect(),
        None => r["item"] = req["item"].clone(),
    }
    // Single-frame rig (emojis, symbols) whose drawing may animate on its own: render a loop, reduced to 1 frame if static.
    if ["emoji", "effect", "portrait"].contains(&kind) { r["minFrames"] = json!(48) }
    r
}

/// Letters, digits, `_` and `-`: render ids and symbol names.
fn valid_id(id: &str) -> bool { !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') }
fn new_id() -> String { format!("{}-{}", chrono::Utc::now().format("%Y%m%d%H%M%S"), util::random_hex(2)) }
fn read_render(id: &str) -> Option<Value> { if valid_id(id) { read_json(&dir(&["renders"]).join(id).join("render.json")) } else { None } }
fn files_of(meta: &Value) -> Vec<String> { serde_json::from_value(meta["files"].clone()).unwrap_or_default() }

/// Loop of a legend render, from the game data: an emote plays its intro once, repeats its loop (loopStart to
/// recoveryStart), then its ending. Multi-part move: the loop of the last part.
fn loop_of(req: &Value, animation: &str) -> Option<(i64, i64)> {
    static FILE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^Animation_[A-Za-z0-9_]+$").unwrap());
    if req["kind"] != "legend" { return None }
    let class = req["animClass"].as_str()?;
    let file = class.split('/').next()?;
    let file = file.strip_suffix(".swf").unwrap_or(file);
    if !FILE.is_match(file) { return None }
    let l = listing(file).ok()?;
    let list = l.class(class)?;
    let parts = text_list(&req["animations"], 12).filter(|p| !p.is_empty()).unwrap_or_else(|| vec![animation]);
    let mut offset = 0;
    for (i, p) in parts.iter().enumerate() {
        let a = list.iter().find(|x| x.name == *p)?;
        if i == parts.len() - 1 {
            let start = a.loop_start.filter(|s| (0..a.frames).contains(s))?;
            return Some((offset + start, offset + a.recovery_start.filter(|r| *r > start && *r <= a.frames).unwrap_or(a.frames)));
        }
        offset += a.frames;
    }
    None
}

#[derive(Clone, Serialize)]
struct Job { id: String, status: &'static str, label: String, #[serde(skip_serializing_if = "Option::is_none")] error: Option<String>, #[serde(skip_serializing_if = "Option::is_none")] result: Option<Value> }
static JOBS: LazyLock<Mutex<HashMap<String, Job>>> = LazyLock::new(Default::default);

fn render(req: Value) -> Job {
    let text = |k: &str| req[k].as_str().filter(|s| !s.is_empty());
    let label = text("label").or(text("animation")).or(text("item")).or(text("animClass").and_then(|c| c.split('/').nth(1))).unwrap_or("Render");
    let job = Job { id: new_id(), status: "running", label: util::clip(label, 80), error: None, result: None };
    lock(&JOBS).insert(job.id.clone(), job.clone());
    let mut j = job.clone();
    std::thread::spawn(move || {
        let out = dir(&["renders"]).join(&j.id);
        match render_to(&req, &j, &out) {
            Ok(meta) => { j.status = "done"; j.result = Some(meta) }
            Err(e) => { j.status = "error"; j.error = Some(e); let _ = fs::remove_dir_all(&out); }
        }
        lock(&JOBS).insert(j.id.clone(), j);
    });
    job
}
fn render_to(req: &Value, job: &Job, out: &Path) -> Res<Value> {
    let mut r = engine_request(req);
    r["outDir"] = json!(out);
    let m = call("render", r)?;
    let mut meta = json!({ "id": job.id, "label": job.label, "kind": req["kind"], "animation": m["animation"], "frames": m["frames"], "width": m["width"], "height": m["height"], "files": m["files"], "created": now_ms() });
    let count = files_of(&meta).len() as i64;
    if let Some((start, end)) = loop_of(req, m["animation"].as_str().unwrap_or("")).filter(|l| l.0 < count) {
        meta["loopStart"] = json!(start);
        if end > start && end < count { meta["loopEnd"] = json!(end) }
    }
    fs::write(out.join("render.json"), meta.to_string()).map_err(|e| e.to_string())?;
    Ok(meta)
}

/// Same key as the versions before 2.0: their thumbnails are reused.
fn thumb_key(req: &Value) -> String {
    let mut r = req.clone();
    r["label"] = json!("");
    sha1_hex(format!("{r}{}", game_stamp()).as_bytes())[..20].to_string()
}
fn at_scale(req: &Value, scale: f64) -> Value { let mut r = req.clone(); r["scale"] = json!(scale); engine_request(&r) }
/// Thumbnail: first frame, small scale, cached.
fn thumb(req: &Value) -> Option<String> {
    if !req.is_object() { return None }
    let key = thumb_key(req);
    let out = dir(&["thumbs"]).join(&key);
    if !out.join("frame_0000.png").exists() {
        let scale = match req["kind"].as_str() { Some("portrait") => 1.0, Some("legend") => 0.7, _ => 0.9 };
        // Some effects start empty (nothing on the first frame): try a few frames further.
        let tries: &[i64] = if req["kind"] == "effect" { &[0, 3, 8, 15, 30] } else { &[0] };
        if !tries.iter().any(|f| { let mut r = at_scale(req, scale); (r["start"], r["end"], r["outDir"]) = (json!(f), json!(f), json!(out)); call("render", r).is_ok() }) { return None }
    }
    Some(format!("studio://thumbs/{key}/frame_0000.png"))
}

/// Animated preview (hovering a thumbnail): all frames at small size, stored with the thumbnails, outside the library.
fn preview(req: &Value) -> Option<Value> {
    static ACTIVE: LazyLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = LazyLock::new(Default::default);
    if !req.is_object() { return None }
    let key = format!("p-{}", thumb_key(req));
    let one = lock(&ACTIVE).entry(key.clone()).or_default().clone();      // the same preview asked twice is drawn once
    let _g = lock(&one);
    let out = dir(&["thumbs"]).join(&key);
    if !out.join("meta.json").exists() {
        let mut r = at_scale(req, if req["kind"] == "legend" { 0.6 } else { 0.7 });
        r["outDir"] = json!(out);
        call("render", r).ok()?;
    }
    Some(json!({ "base": format!("studio://thumbs/{key}/"), "files": read_json(&out.join("meta.json"))?["files"] }))
}

/// Merged composition (several renders stacked): saved as a render of the library.
pub fn save_composite(frames: &[&[u8]], label: &str, width: f64, height: f64) -> Res<Value> {
    let id = new_id();
    let out = dir(&["renders", &id]);
    let mut files = vec![];
    for (i, f) in frames.iter().take(2000).enumerate() {
        let name = format!("frame_{i:04}.png");
        fs::write(out.join(&name), f).map_err(|e| e.to_string())?;
        files.push(name);
    }
    let label = util::clip(if label.is_empty() { "Composition" } else { label }, 80);
    let meta = json!({ "id": id, "label": label, "kind": "composite", "animation": "", "frames": files.len(), "width": width.round() as i64, "height": height.round() as i64, "files": files, "created": now_ms() });
    fs::write(out.join("render.json"), meta.to_string()).map_err(|e| e.to_string())?;
    Ok(meta)
}

fn library() -> Vec<Value> {
    let mut l: Vec<Value> = fs::read_dir(dir(&["renders"])).into_iter().flatten().flatten().filter_map(|e| read_render(e.file_name().to_str()?)).collect();
    l.sort_by_key(|r| -r["created"].as_i64().unwrap_or(0));
    l
}

/* ---------- Exports ---------- */
fn cancelled() -> Value { json!({ "ok": false }) }
fn saved(p: &Path) -> Value { json!({ "ok": true, "path": p }) }
fn failed(e: impl ToString) -> Value { json!({ "ok": false, "error": e.to_string() }) }
fn name_of(meta: &Value, id: &str) -> String { let n = safe_file_name(meta["label"].as_str().unwrap_or("")); if n.is_empty() { id.into() } else { n } }

/// One frame of a render, saved as PNG.
fn export_frame(id: &str, index: f64) -> Value {
    let Some(meta) = read_render(id) else { return cancelled() };
    let files = files_of(&meta);
    if files.is_empty() { return cancelled() }
    let i = (index.max(0.0) as usize).min(files.len() - 1);
    let Some(p) = dialogs::save(&format!("{} - image {}.png", name_of(&meta, id), i + 1), "PNG", "png") else { return cancelled() };
    match fs::copy(dir(&["renders", id]).join(&files[i]), &p) { Ok(_) => saved(&p), Err(e) => failed(e) }
}

/// Frames of an export, in order: the render's own folder, or a renumbered copy deleted at the end (a folder per export:
/// two exports at the same time do not clash).
struct Frames { src: PathBuf, files: Vec<String>, temporary: bool }
impl Drop for Frames { fn drop(&mut self) { if self.temporary { let _ = fs::remove_dir_all(&self.src); } } }
fn frames_of(id: &str, meta: &Value, opts: &Value) -> Res<Frames> {
    let (src, files) = (dir(&["renders", id]), files_of(meta));
    let at = |k: &str| meta[k].as_u64().map(|x| x as usize);
    let seq = presets::export_sequence(files.len(), opts, at("loopStart"), at("loopEnd"));
    if seq.iter().copied().eq(0..files.len()) { return Ok(Frames { src, files, temporary: false }) }
    let tmp = std::env::temp_dir().join(format!("wavedash-sel-{id}-{}", util::random_hex(3)));
    fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let mut out = Frames { src: tmp, files: vec![], temporary: true };
    for (k, i) in seq.iter().enumerate() {
        let f = format!("frame_{k:04}.png");
        fs::copy(src.join(&files[*i]), out.src.join(&f)).map_err(|e| e.to_string())?;
        out.files.push(f);
    }
    Ok(out)
}
fn export_args(format: &str, fps: i64, input: &str, output: &str) -> Option<Vec<String>> {
    let green = format!("color=c=0x00ff00:s=16x16:r={fps}[c];[c][0:v]scale2ref[c2][v];[c2][v]overlay=shortest=1,pad=ceil(iw/2)*2:ceil(ih/2)*2,format=yuv420p");
    let codec: &[&str] = match format {
        "gif" => &["-vf", "split[a][b];[a]palettegen=reserve_transparent=1[p];[b][p]paletteuse", "-loop", "0"],
        "apng" => &["-plays", "0", "-f", "apng"],
        "webm" => &["-c:v", "libvpx-vp9", "-pix_fmt", "yuva420p", "-b:v", "0", "-crf", "24"],
        "mov" => &["-c:v", "prores_ks", "-profile:v", "4444", "-pix_fmt", "yuva444p10le"],
        // MP4 has no transparency: green background, ready for keying in CapCut. The background follows the export frame
        // rate (otherwise 25 fps by default: duplicated frames, slight stutter).
        "mp4" => &["-filter_complex", &green, "-c:v", "libx264", "-crf", "16"],
        _ => return None,
    };
    let rate = fps.to_string();
    Some(["-y", "-framerate", &rate, "-i", input].iter().chain(codec).chain(&[output]).map(|s| s.to_string()).collect())
}
fn encode(format: &str, fps: i64, frames: &Frames, out: &Path) -> Res<()> {
    let input = frames.src.join("frame_%04d.png");
    let args = export_args(format, fps, &input.to_string_lossy(), &out.to_string_lossy()).ok_or("unknown format")?;
    run(&ffmpeg_path(), args).map(|_| ())
}
fn export_render(id: &str, format: &str, opts: &Value) -> Value {
    let Some(meta) = read_render(id) else { return failed("not found") };
    let name = name_of(&meta, id);
    if format == "png" {
        let Some(base) = dialogs::folder() else { return cancelled() };
        let target = base.join(&name);
        let copy = || -> Res<()> {
            let f = frames_of(id, &meta, opts)?;
            fs::create_dir_all(&target).map_err(|e| e.to_string())?;
            f.files.iter().try_for_each(|x| fs::copy(f.src.join(x), target.join(x)).map(|_| ())).map_err(|e| e.to_string())
        };
        return match copy() { Ok(()) => saved(&target), Err(e) => failed(e) };
    }
    if export_args(format, 1, "", "").is_none() { return failed("unknown format") }
    let Some(p) = dialogs::save(&format!("{name}.{format}"), &format.to_uppercase(), format) else { return cancelled() };
    match frames_of(id, &meta, opts).and_then(|f| encode(format, presets::export_fps(opts), &f, &p)) { Ok(()) => saved(&p), Err(e) => failed(e) }
}

/* ---------- Assets (image files of the game) ---------- */
/// Files under `base` (inside the game folder) with one of these extensions, as paths relative to the game folder.
fn walk(game: &Path, base: &Path, exts: &[&str], out: &mut Vec<String>) {
    for e in fs::read_dir(base).into_iter().flatten().flatten() {
        let p = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) { walk(game, &p, exts, out) }
        else if exts.contains(&ext_of(&e.file_name().to_string_lossy()).as_str()) { if let Ok(r) = p.strip_prefix(game) { out.push(r.to_string_lossy().replace('\\', "/")) } }
    }
}
fn files_in(sub: &[&str], exts: &[&str]) -> Vec<String> {
    let g = game();
    let mut out = vec![];
    walk(&g, &sub.iter().fold(g.clone(), |p, x| p.join(x)), exts, &mut out);
    out
}
fn asset_list(kind: &str) -> Arc<Vec<String>> {
    if let Some(l) = lock(&STATE).assets.get(kind) { return l.clone() }
    let img = [".png", ".jpg", ".jpeg"];
    let mut l = match kind {
        // Each banner is cut into pieces (1a, 1b, 2c…, for the flag animation): only one per banner.
        "banners" => files_in(&["sprites"], &img).into_iter().filter(|f| f.to_lowercase().contains("/a_flag1a_")).collect(),
        "avatars" => files_in(&["sprites"], &img).into_iter().filter(|f| f.to_lowercase().contains("sprites_avatars")).collect(),
        "sprites" => files_in(&["sprites"], &img),
        "backgrounds" => files_in(&["mapArt", "Backgrounds"], &img),
        "maps" => files_in(&["mapArt"], &img).into_iter().filter(|f| !f.contains("/Backgrounds/")).collect(),
        "images" => files_in(&["images"], &img),
        _ => vec![],
    };
    l.sort_by_cached_key(|f| sort_key(f));
    let l = Arc::new(l);
    lock(&STATE).assets.insert(kind.into(), l.clone());
    l
}
fn assets(kind: &str, query: &str, offset: i64, limit: i64) -> Value {
    let q = query.trim().to_lowercase();
    let list = asset_list(kind);
    let all: Vec<&String> = list.iter().filter(|f| q.is_empty() || f.to_lowercase().contains(&q)).collect();
    json!({ "total": all.len(), "items": all.iter().skip(offset.max(0) as usize).take(limit.clamp(0, 300) as usize).collect::<Vec<_>>() })
}
/// File of a folder, refusing anything that would leave it ("..", drive letters).
fn inside(base: &Path, rel: &str) -> Option<PathBuf> {
    let parts: Vec<&str> = rel.split(['/', '\\']).filter(|p| !p.is_empty()).collect();
    if parts.is_empty() || parts.iter().any(|p| *p == ".." || *p == "." || p.contains(':')) { return None }
    let full = parts.iter().fold(base.to_path_buf(), |p, x| p.join(x));
    full.is_file().then_some(full)
}
fn save_copy(src: &Path, name: &str) -> bool {
    let ext = ext_of(name).trim_start_matches('.').to_string();
    dialogs::save(name, &ext.to_uppercase(), &ext).is_some_and(|p| fs::copy(src, p).is_ok())
}

/* ---------- Music (Wwise → MP3) ---------- */
fn vgmstream() -> PathBuf { resource(&["studio", "vgmstream", "vgmstream-cli.exe"]) }
fn tracks() -> Res<Value> {
    static DURATION: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"play duration: \d+ samples \((\d+):([\d.]+) seconds\)").unwrap());
    cached("tracks", || {
        let g = game();
        files_in(&["audio"], &[".wem"]).iter().filter(|f| fs::metadata(g.join(f)).is_ok_and(|m| m.len() >= 1_000_000)).map(|f| {
            let out = run(&vgmstream(), [OsStr::new("-m"), g.join(f).as_os_str()])?;
            let secs = DURATION.captures(&out).map_or(0.0, |m| m[1].parse::<f64>().unwrap_or(0.0) * 60.0 + m[2].parse::<f64>().unwrap_or(0.0));
            Ok(json!({ "id": track_id(f), "duration": util::js_num(secs) }))
        }).collect()
    })
}
fn track_id(f: &str) -> &str { let n = f.rsplit('/').next().unwrap_or(f); n.rsplit_once('.').map_or(n, |x| x.0) }
fn track_mp3(id: &str) -> Option<PathBuf> {
    static ONE: Mutex<()> = Mutex::new(());
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) { return None }
    let mp3 = dir(&["music"]).join(format!("{id}.mp3"));
    if mp3.exists() { return Some(mp3) }
    let _g = lock(&ONE);
    if mp3.exists() { return Some(mp3) }
    let src = game().join(files_in(&["audio"], &[".wem"]).into_iter().find(|f| track_id(f) == id)?);
    let (wav, part) = (mp3.with_extension("wav"), mp3.with_extension("part.mp3"));
    let r = run(&vgmstream(), [OsStr::new("-o"), wav.as_os_str(), src.as_os_str()])
        .and_then(|_| run(&ffmpeg_path(), [OsStr::new("-y"), OsStr::new("-i"), wav.as_os_str(), OsStr::new("-b:a"), OsStr::new("160k"), part.as_os_str()]));
    let _ = fs::remove_file(&wav);
    r.ok()?;
    fs::rename(&part, &mp3).ok()?;
    Some(mp3)
}

/* ---------- Thumbnail editor ---------- */
const IMAGE_EXTS: [&str; 5] = ["png", "jpg", "jpeg", "webp", "gif"];
/// Image added by the user: copied into the Studio so the project finds it again.
pub fn store_upload(bytes: &[u8], ext: &str) -> Res<String> {
    let e = ext.to_lowercase();
    let name = format!("{}.{}", &sha1_hex(bytes)[..16], if IMAGE_EXTS.contains(&e.as_str()) { &e } else { "png" });
    let out = dir(&["uploads"]).join(&name);
    if !out.exists() { fs::write(&out, bytes).map_err(|e| e.to_string())? }
    Ok(format!("studio://uploads/{name}"))
}
fn import_image() -> Res<Option<String>> {
    let Some(p) = dialogs::open("Images", &IMAGE_EXTS) else { return Ok(None) };
    store_upload(&fs::read(&p).map_err(|e| e.to_string())?, ext_of(&p.to_string_lossy()).trim_start_matches('.')).map(Some)
}
pub fn save_image(bytes: &[u8], name: &str, ext: &str) -> Value {
    let e = if ["png", "jpg", "webp"].contains(&ext) { ext } else { "png" };
    let name = if name.is_empty() { "thumbnail" } else { name };
    let Some(p) = dialogs::save(&format!("{}.{e}", safe_file_name(name)), &e.to_uppercase(), e) else { return cancelled() };
    match fs::write(&p, bytes) { Ok(()) => saved(&p), Err(e) => failed(e) }
}
const PROJECT: (&str, &str) = ("WaveDash thumbnail", "wdmini");
fn save_project(json: &str, path: &str) -> Value {
    let p = if path.ends_with(".wdmini") { PathBuf::from(path) } else { match dialogs::save("thumbnail.wdmini", PROJECT.0, PROJECT.1) { Some(p) => p, None => return cancelled() } };
    match fs::write(&p, json) { Ok(()) => saved(&p), Err(e) => failed(e) }
}
fn open_project() -> Res<Value> {
    let Some(p) = dialogs::open(PROJECT.0, &[PROJECT.1]) else { return Ok(Value::Null) };
    Ok(json!({ "path": p, "json": fs::read_to_string(&p).map_err(|e| e.to_string())? }))
}

/* ---------- Interface ---------- */
fn status() -> Value {
    let s = lock(&STATE);
    let state = if !engine_path().exists() { "missing-engine" } else if !game_ok(&s.game) { "missing-game" } else { s.state };
    let mut v = json!({ "state": state, "gamePath": s.game, "enginePath": engine_path(), "busy": BUSY.load(Ordering::Relaxed) });
    if let Some(e) = &s.error { v["error"] = json!(e) }
    v
}
fn set_game_path() -> Value {
    if let Some(p) = dialogs::folder().filter(|p| game_ok(p)) {
        let _ = fs::write(dir(&[]).join("config.json"), json!({ "gamePath": p }).to_string());
        let old = { let mut s = lock(&STATE); s.game = p; s.assets.clear(); s.powers = None; s.engine.take() };
        if let Some(e) = old { e.stop() }
        let _ = engine();
    }
    status()
}

/// Local file behind a studio:// address: renders/<id>/<file>, thumbs/<key>/<file>, uploads/<file>, game/<path>, music/<id>.mp3.
pub fn media(host: &str, path: &str) -> Option<PathBuf> {
    match host {
        "renders" | "thumbs" | "uploads" => inside(&dir(&[host]), path),
        "game" => inside(&game(), path),
        "music" => track_mp3(path.strip_suffix(".mp3").unwrap_or(path)),
        _ => None,
    }
}

/// Starts the engine in the background, so the Studio is ready when opened.
pub fn start() { std::thread::spawn(|| { let _ = engine(); }); }
pub fn stop() { let e = lock(&STATE).engine.take(); if let Some(e) = e { e.stop() } }

/// Requests of the interface (`studio:…`).
pub fn handle(name: &str, a: &[Value]) -> Res<Value> {
    let v = |i: usize| a.get(i).cloned().unwrap_or(Value::Null);
    let s = |i: usize| util::js_string_or_empty(a.get(i));
    let n = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.0);
    Ok(match name {
        "status" => status(),
        "setGamePath" => set_game_path(),
        "catalog" => catalog()?,
        "legendAnims" => legend_anims(&s(0))?,
        "weaponSkins" => weapon_skins(&s(0))?,
        "items" => json!(items(&s(0), &s(1), &s(2))?),
        "effectFiles" => json!(effect_files()),
        "thumb" => json!(thumb(&v(0))),
        "preview" => json!(preview(&v(0))),
        "render" => json!(render(v(0))),
        "job" => json!(lock(&JOBS).get(&s(0))),
        "library" => json!(library()),
        "remove" => { if valid_id(&s(0)) { let _ = fs::remove_dir_all(dir(&["renders"]).join(s(0))); } Value::Null }
        "export" => export_render(&s(0), &s(1), &v(2)),
        "exportFrame" => export_frame(&s(0), n(1)),
        "assets" => assets(&s(0), &s(1), n(2) as i64, if n(3) == 0.0 { 120 } else { n(3) as i64 }),
        "saveAsset" => json!(inside(&game(), &s(0)).is_some_and(|f| save_copy(&f, s(0).rsplit('/').next().unwrap_or("image.png")))),
        "tracks" => tracks()?,
        "saveTrack" => json!(track_mp3(&s(0)).is_some_and(|f| save_copy(&f, &format!("brawlhalla_{}.mp3", s(0))))),
        "importImage" => json!(import_image()?),
        "saveProject" => save_project(&s(0), &s(1)),
        "openProject" => open_project()?,
        _ => return Err(format!("unknown request: studio:{name}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn engine_requests() {
        let r = engine_request(&json!({ "kind": "legend", "animClass": "Animation_Sword.swf/a__1", "animation": "Ready", "costume": "Ninja", "color": "", "scale": 99, "animations": ["A", 3, "B"] }));
        assert_eq!((r["scale"].clone(), r["color"].clone(), r["animations"].clone(), r["kind"].clone()), (json!(8), Value::Null, json!(["A", "B"]), json!("legend")));
        let r = engine_request(&json!({ "kind": "effect", "animClass": "SFX_X.swf/a2", "sequence": ["a1", "../x", "a2"] }));
        assert_eq!((r["kind"].clone(), r["sequence"].clone(), r["minFrames"].clone()), (json!("swf"), json!(["a1", "a2"]), json!(48)));
    }
    #[test]
    fn files_stay_inside_their_folder() {
        let t = crate::testing::temp_dir();
        fs::create_dir_all(t.join("a/b")).unwrap();
        fs::write(t.join("a/b/x.png"), "x").unwrap();
        fs::write(t.join("secret"), "x").unwrap();
        assert!(inside(&t.join("a"), "b/x.png").is_some());
        for p in ["../secret", "b/../../secret", "", "b", r"..\secret", "C:/Windows/win.ini"] { assert!(inside(&t.join("a"), p).is_none(), "{p}") }
        let _ = fs::remove_dir_all(t);
    }
}
