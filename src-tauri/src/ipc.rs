//! Requests of the interface. One command carries them all: a channel name and its arguments (the same names as before 2.0,
//! see `src/renderer/src/api.ts`).
use crate::db;
use crate::settings::sanitize_theme;
use crate::util::{self, b64, dirs, ext_of, js_string_or_empty, now_ms, read_small, safe_file_name, APP_VERSION};
use crate::{app, bank, dialogs, events, export, legacy, milestones, player, providers, replay, scheduler, secrets, studio, system, updater};
use crate::plugins::{catalog, manager};
use serde_json::{json, Map, Value};
use std::fs;
use std::path::PathBuf;

type Res = Result<Value, String>;

fn updated() { events::emit("data:updated", Value::Null) }
fn done() -> Res { Ok(Value::Null) }

/* ---------- Accounts ---------- */
/// Simple hash of a text: demo accounts differ depending on what is entered.
fn hash(s: &str) -> u32 { s.trim().to_lowercase().chars().fold(7u32, |h, c| h.wrapping_mul(31).wrapping_add(c as u32)) }

fn add_account(a: &Value) -> Value {
    let error = |e: &str| json!({ "ok": false, "error": e });
    let (platform, input) = (a["platform"].as_str().unwrap_or(""), a["input"].as_str().unwrap_or(""));
    let (demo, replace) = (a["demo"] == true, a["replace"] == true);
    // One account per platform; `replace` switches without losing the old one if the new one fails.
    let existing = db::list_accounts().into_iter().find(|x| x.platform == platform);
    if existing.is_some() && !replace { return error("already_added") }
    let (external, name, avatar) = if demo {
        if platform != "youtube" { return error("api") }
        let name = util::clip(input.trim(), 40);
        (format!("demo-{platform}-{}", hash(input)), if name.is_empty() { "Demo channel".into() } else { name }, None)
    } else {
        match providers::resolve(platform, input) { Ok(r) => (r.external_id, r.name, r.avatar), Err(e) => return error(e) }
    };
    if let Some(x) = existing { db::delete_account(x.id) }
    let Some(acc) = db::insert_account(platform, input, &name, &external, avatar.as_deref(), demo) else { return error("api") };
    if demo { for (ts, m) in providers::demo_history(hash(input) as i64) { db::insert_snapshots(acc.id, &m, ts) } }
    scheduler::refresh_account(&acc);
    json!({ "ok": true, "account": db::get_account(acc.id) })
}

/* ---------- Background image: copied into the app folder, read back as a data URL ---------- */
fn remove_backgrounds() {
    for e in fs::read_dir(&dirs().data).into_iter().flatten().flatten() {
        let n = e.file_name().to_string_lossy().into_owned();
        if n.strip_prefix("background-").and_then(|r| r.split_once('.')).is_some_and(|(d, _)| !d.is_empty() && d.bytes().all(|c| c.is_ascii_digit())) { let _ = fs::remove_file(e.path()); }
    }
}
fn pick_background() -> Res {
    let Some(src) = dialogs::open("Images", &["png", "jpg", "jpeg", "webp", "gif"]) else { return Ok(json!({ "ok": false })) };
    if fs::metadata(&src).map_err(|e| e.to_string())?.len() > 20 << 20 { return Ok(json!({ "ok": false, "error": "too_big" })) }
    remove_backgrounds();
    let name = format!("background-{}{}", now_ms(), ext_of(&src.to_string_lossy()));
    fs::copy(&src, dirs().data.join(&name)).map_err(|e| e.to_string())?;
    Ok(json!({ "ok": true, "filename": name }))
}
fn background() -> Option<String> {
    let s = db::get_settings();
    let name = s.get("bgImage")?.as_str().filter(|n| n.starts_with("background-") && !n.contains(['/', '\\']))?;
    let kind = match ext_of(name).as_str() { ".jpg" | ".jpeg" => "jpeg", ".webp" => "webp", ".gif" => "gif", _ => "png" };
    Some(format!("data:image/{kind};base64,{}", b64(&fs::read(dirs().data.join(name)).ok()?)))
}

/* ---------- Themes: a .wdtheme file (validated JSON) ---------- */
fn export_theme(name: &str, theme: &Value) -> Res {
    let file = safe_file_name(if name.is_empty() { "WaveDash" } else { name });
    let Some(p) = dialogs::save(&format!("{file}.wdtheme"), "WaveDash theme", "wdtheme") else { return Ok(json!(false)) };
    let v = json!({ "wavedashTheme": 1, "name": name, "theme": sanitize_theme(theme) });
    fs::write(p, serde_json::to_string_pretty(&v).unwrap_or_default()).map_err(|e| e.to_string())?;
    Ok(json!(true))
}
fn import_theme() -> Value {
    let Some(p) = dialogs::open("WaveDash theme", &["wdtheme"]) else { return json!({ "ok": false }) };
    let v: Value = read_small(&p, 100_000).and_then(|t| serde_json::from_str(t.trim_start_matches('\u{feff}')).ok()).unwrap_or_default();
    if v["wavedashTheme"] != 1 { return json!({ "ok": false, "error": "invalid" }) }
    let name = v.get("name").filter(|n| !n.is_null()).map_or("Theme".into(), util::js_string);
    json!({ "ok": true, "name": util::clip(&name, 40), "theme": sanitize_theme(&v["theme"]) })
}

/* ---------- Plugins ---------- */
/// Import, then refresh of the account when something was imported.
fn import_files(id: i64, paths: &[String]) -> Value {
    let r = manager::import_files(id, paths);
    if r["imported"].as_f64().unwrap_or(0.0) > 0.0 { manager::refresh_account(id); updated() }
    r
}
fn texts(v: &Value, max: usize) -> Vec<String> { v.as_array().into_iter().flatten().filter_map(Value::as_str).filter(|s| s.len() < 1000).take(max).map(String::from).collect() }
fn strings(l: Vec<PathBuf>) -> Vec<String> { l.into_iter().map(|p| p.to_string_lossy().into_owned()).collect() }
fn import_dialog(id: i64, exts: &Value) -> Value {
    let l: Vec<String> = texts(exts, 50).iter().filter_map(|x| x.strip_prefix('.')).filter(|x| (1..=10).contains(&x.len()) && x.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())).map(String::from).collect();
    let l: Vec<&str> = l.iter().map(String::as_str).collect();
    dialogs::open_many(&l.join(", "), &l).map_or(Value::Null, |p| import_files(id, &strings(p)))
}

const BANK: (&str, &str) = ("WaveDash player bank", "wdbank");

pub fn dispatch(channel: &str, a: Vec<Value>) -> Res {
    let v = |i: usize| a.get(i).unwrap_or(&Value::Null);
    let s = |i: usize| js_string_or_empty(a.get(i));
    let n = |i: usize| v(i).as_f64().or_else(|| v(i).as_str().and_then(|s| s.parse().ok())).unwrap_or(0.0);
    let id = n(0) as i64;
    if let Some(x) = channel.strip_prefix("studio:") { return studio::handle(x, &a) }
    if let Some(x) = channel.strip_prefix("replay:") { return replay::handle(x, &a) }
    if let Some(x) = channel.strip_prefix("replayPlayer:") { return player::handle(x, &a) }
    Ok(match channel {
        "app:info" => json!({ "version": APP_VERSION, "nativeGlass": system::has_native_glass(), "encryptionAvailable": true }),
        "app:started" => { app::page_ready(); Value::Null }
        "legacy:storage" => json!(legacy::local_storage()),
        "settings:get" => json!(db::get_settings()),
        "settings:set" => {
            let patch = v(0).as_object().cloned().unwrap_or_default();
            let s = db::set_settings(&patch);
            app::apply_settings(&s);
            if patch.contains_key("refreshMinutes") { scheduler::start() }
            json!(s)
        }
        "window:zoom" => { app::set_zoom(n(0)); Value::Null }
        "window:minimize" | "window:toggleMaximize" | "window:close" | "window:isMaximized" => app::window_command(&channel[7..]),

        "accounts:list" => json!(db::list_accounts()),
        "accounts:add" => { let r = add_account(v(0)); updated(); r }
        "accounts:remove" => { db::delete_account(id); updated(); Value::Null }
        "data:series" => db::get_series(id, &s(1), n(2)).into_iter().map(|(t, x)| json!({ "ts": util::js_num(t), "value": util::js_num(x) })).collect(),
        "data:latest" => db::get_latest(id).into_iter().map(|(k, x)| (k, util::js_num(x))).collect::<Map<_, _>>().into(),
        "data:items" => json!(db::get_items(id)),
        "data:refresh" => { scheduler::refresh_all(); Value::Null }

        "bg:pick" => pick_background()?,
        "bg:get" => json!(background()),
        "bg:clear" => { remove_backgrounds(); Value::Null }
        "theme:export" => export_theme(&s(0), v(1))?,
        "theme:import" => import_theme(),

        "milestones:events" => json!(db::list_events(v(0).as_i64().unwrap_or(50).clamp(1, 200))),
        "notify:test" => { milestones::fire_test(); Value::Null }
        "export:data" => export::data(&s(0)),
        "backup:export" => json!(export::save_backup()?),
        "backup:import" => match export::read_backup() {
            None => json!({ "ok": false }),
            Some(None) => json!({ "ok": false, "error": "invalid" }),
            Some(Some(p)) => { app::apply_settings(&db::set_settings(&p)); scheduler::start(); json!({ "ok": true }) }
        },

        "plugins:list" => json!(manager::list_plugins()),
        "plugins:accounts" => json!(manager::list_accounts()),
        "plugins:bundled" => json!(manager::list_bundled()),
        "plugins:pickPackage" => json!(dialogs::open("WaveDash plugin", &["wdsh"])),
        "plugins:pickFolder" => json!(dialogs::folder()),
        "plugins:importFiles" => import_dialog(id, v(1)),
        "plugins:importPaths" => import_files(id, &texts(v(1), 5000)),
        "plugins:image" => json!(manager::image(id, &s(1))),
        "plugins:openImportDir" => { let d = manager::import_dir(id); let _ = fs::create_dir_all(&d); system::open_folder(&d); json!(d) }
        "plugins:inspect" => manager::inspect_json(&PathBuf::from(s(0))),
        "plugins:install" => { let r = manager::install_pending(&s(0)); updated(); r }
        "plugins:setEnabled" => { db::set_plugin_enabled(&s(0), v(1) == true); updated(); Value::Null }
        "plugins:uninstall" => { manager::uninstall(&s(0)); updated(); Value::Null }
        "plugins:accountAdd" => { let r = manager::add_account(&s(0), v(1)); updated(); r }
        "plugins:accountUpdate" => { let r = manager::update_account(id, v(1)); if r["ok"] == true { manager::refresh_account(id) } updated(); r }
        "plugins:accountRemove" => { manager::remove_account(id); updated(); Value::Null }
        "plugins:accountRefresh" => { manager::refresh_account(id); updated(); Value::Null }
        "plugins:accountData" => manager::account_data(id),
        "plugins:accountItems" => manager::account_items(id, &json!({ "offset": v(1), "limit": v(2), "month": v(3), "sort": v(4), "desc": v(5), "query": v(6), "scope": v(7), "filters": v(8) })),
        "plugins:accountSearch" => manager::account_search(id, &s(1), v(2)),
        "plugins:accountCross" => manager::account_cross(id, v(1), v(2)),
        "plugins:accountView" => manager::account_view(id, v(1)),
        "plugins:secretSet" => { let ok = manager::set_secret(&s(0), &s(1), &s(2)); updated(); json!(ok) }
        "plugins:secretDelete" => { manager::delete_secret(&s(0), &s(1)); updated(); Value::Null }
        "plugins:takePendingFile" => json!(manager::take_pending_file()),
        "plugins:catalog" => json!(catalog::get(v(0) == true)),
        "plugins:catalogFetch" => match catalog::fetch_package(&s(0)) { Ok(p) => json!({ "ok": true, "path": p }), Err(e) => json!({ "ok": false, "error": e }) },

        "bank:search" => json!(db::search_players(&util::clip(&s(0), 60), 50)),
        "bank:sheet" => manager::player_sheet(&s(0), &s(1)),
        "bank:stats" => db::bank_stats(),
        "bank:forget" => json!(if s(0).starts_with("import:") { db::forget_bank_origin(&s(0)) } else { 0 }),
        "bank:export" => match dialogs::save(&format!("WaveDash-players-{}.wdbank", chrono::Local::now().format("%Y-%m-%d")), BANK.0, BANK.1) {
            Some(p) => json!({ "rows": bank::export(&p).map_err(|e| e.to_string())? }),
            None => Value::Null,
        },
        "bank:import" => dialogs::open_many(BANK.0, &[BANK.1]).map_or(Value::Null, |l| l.iter().take(50).map(|p| bank::import(p)).collect()),

        "update:check" => { updater::check(); Value::Null }
        "update:install" => { if updater::install_now() { app::quit() } Value::Null }
        "update:status" => updater::status(),

        "secret:has" => json!(known_secret(&s(0)) && secrets::has(&s(0))),
        "secret:set" => { if !known_secret(&s(0)) { return Err("unknown key".into()) } secrets::set(&s(0), &s(1))?; return done() }
        "secret:delete" => { if known_secret(&s(0)) { secrets::delete(&s(0)) } Value::Null }
        _ => return Err(format!("unknown request: {channel}")),
    })
}
/// Keys the interface may handle directly (the ones of the plugins go through their manifest).
fn known_secret(k: &str) -> bool { k == "youtube.apiKey" }

/// Requests carrying files (images): one block of bytes, cut according to `sizes`.
pub fn dispatch_files(head: &Value, body: &[u8]) -> Res {
    let mut files: Vec<&[u8]> = vec![];
    let mut at = 0usize;
    for s in head["sizes"].as_array().into_iter().flatten() {
        let end = at.checked_add(s.as_u64().unwrap_or(0) as usize).filter(|e| *e <= body.len()).ok_or("incomplete data")?;
        files.push(&body[at..end]);
        at = end;
    }
    let a = head["args"].as_array().cloned().unwrap_or_default();
    let s = |i: usize| js_string_or_empty(a.get(i));
    let n = |i: usize| a.get(i).and_then(Value::as_f64).unwrap_or(0.0);
    let first = || files.first().copied().ok_or("no file".to_string());
    Ok(match head["channel"].as_str().unwrap_or("") {
        "studio:storeImage" => json!(studio::store_upload(first()?, &s(0))?),
        "studio:saveImage" => studio::save_image(first()?, &s(0), &s(1)),
        "studio:saveComposite" => studio::save_composite(&files, &s(0), n(1), n(2))?,
        c => return Err(format!("unknown request: {c}")),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::fresh;
    #[test]
    fn demo_account_then_data() {
        let _t = fresh();
        let r = dispatch("accounts:add", vec![json!({ "platform": "youtube", "input": "Test", "demo": true })]).unwrap();
        assert_eq!((r["ok"].clone(), r["account"]["displayName"].clone()), (json!(true), json!("Test")));
        let id = r["account"]["id"].clone();
        assert!(dispatch("data:series", vec![id.clone(), json!("views"), json!(0)]).unwrap().as_array().unwrap().len() > 10);
        assert!(dispatch("data:latest", vec![id.clone()]).unwrap()["views"].as_f64().unwrap() > 0.0);
        assert_eq!(dispatch("accounts:add", vec![json!({ "platform": "youtube", "input": "B", "demo": true })]).unwrap()["error"], "already_added");
        dispatch("accounts:remove", vec![id]).unwrap();
        assert_eq!(dispatch("accounts:list", vec![]).unwrap(), json!([]));
        assert!(dispatch("nope", vec![]).is_err());
    }
    #[test]
    fn settings_are_merged() {
        let _t = fresh();
        assert_eq!(dispatch("settings:set", vec![json!({ "lang": "de" })]).unwrap()["lang"], "de");
        assert_eq!(dispatch("settings:get", vec![]).unwrap()["lang"], "de");
    }
    #[test]
    fn files_are_cut_by_size() {
        let _t = fresh();
        let h = json!({ "channel": "studio:saveComposite", "args": ["x", 10, 20], "sizes": [2, 3] });
        assert_eq!(dispatch_files(&h, b"aabbb").unwrap()["frames"], 2);
        assert!(dispatch_files(&h, b"aab").is_err());
    }
}
