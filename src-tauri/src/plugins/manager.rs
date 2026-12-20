//! Plugin management: install (with validation), accounts, refresh, keys.
use super::catalog;
use super::files::FolderAccess;
use super::format::{is_image_file, is_key, loc, sanitize_detail, sanitize_resolve_result, sanitize_run_result, validate_manifest, Manifest, Permissions, MAX_ARCHIVE, MAX_SCRIPT, SHEET_RECORDS};
use super::isolated;
use super::sandbox::{Job, Limits, PluginError};
use super::zip::{read_zip, LIMITS};
use crate::db::{self, PluginAccountRow, PluginRow};
use crate::settings::Read;
use crate::util::{b64, clip, compare_versions, dirs, ext_of, js_parse_number, js_string_or_empty, len16, lock, now_ms, random_hex, real_path, sha1_hex, sha256_hex, APP_VERSION, DAY_MS};
use crate::{events, milestones, secrets};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::Duration;

/// After 5 consecutive failures, the plugin is disabled so it does not run in a loop.
pub const MAX_FAILURES: i64 = 5;
/// Delay before running again a plugin that reports remaining work (`backlog`).
const CATCH_UP: Duration = Duration::from_secs(5);
/// Quick reruns without the backlog going down before stopping (the plugin resumes at the next normal refresh).
const MAX_STALLED: i64 = 3;

fn secret_key(plugin: &str, key: &str) -> String { format!("plugin:{plugin}:{key}") }
fn fail(error: &str) -> Value { json!({ "ok": false, "error": error }) }

/// Revalidated on every use: the database is never taken at its word.
pub fn load_manifest(row: &PluginRow) -> Result<Manifest, PluginError> {
    let bad = |e: String| PluginError::new("script", format!("Invalid manifest: {e}"));
    validate_manifest(&serde_json::from_str(&row.manifest).map_err(|e| bad(e.to_string()))?).map_err(bad)
}

/* ---------- Installation ---------- */
struct Pending { manifest: Manifest, script: String, hash: String, expires: i64 }
static PENDING: LazyLock<Mutex<HashMap<String, Pending>>> = LazyLock::new(Default::default);

pub struct Inspected { pub token: String, pub manifest: Manifest, pub installed: Option<String> }

/// Checks a .wdsh file; the token returned lets the user confirm the installation within 10 minutes.
pub fn inspect(path: &Path) -> Result<Inspected, String> {
    if !path.to_string_lossy().to_lowercase().ends_with(".wdsh") { return Err("not_wdsh".into()) }
    let m = fs::metadata(path).map_err(|_| "unreadable")?;
    if !m.is_file() || m.len() > MAX_ARCHIVE as u64 { return Err("too_large".into()) }
    let buf = fs::read(path).map_err(|_| "unreadable")?;
    let zip = |e: &str| format!("zip:{e}");

    let mf = read_zip(&buf, |n| n == "manifest.json", LIMITS).map_err(zip)?.remove("manifest.json").ok_or("missing_manifest")?;
    let manifest = validate_manifest(&serde_json::from_slice(&mf).map_err(|_| "manifest")?).map_err(|e| format!("manifest:{e}"))?;
    if manifest.min_app_version.as_ref().is_some_and(|v| compare_versions(v, APP_VERSION) > 0) { return Err("needs_newer_app".into()) }
    let script = read_zip(&buf, |n| n == manifest.entry, super::zip::Limits { entry_bytes: MAX_SCRIPT, ..LIMITS }).map_err(zip)?.remove(&manifest.entry).ok_or("missing_entry")?;

    let installed = db::get_plugin(&manifest.id).and_then(|r| load_manifest(&r).ok()).map(|m| m.version);
    let token = random_hex(16);
    let mut p = lock(&PENDING);
    p.retain(|_, x| x.expires > now_ms());
    p.insert(token.clone(), Pending { manifest: manifest.clone(), script: String::from_utf8_lossy(&script).into_owned(), hash: sha256_hex(&buf), expires: now_ms() + 600_000 });
    Ok(Inspected { token, manifest, installed })
}
/// Same, as the interface expects it.
pub fn inspect_json(path: &Path) -> Value {
    match inspect(path) {
        Ok(i) => json!({ "ok": true, "inspect": { "token": i.token, "manifest": i.manifest, "installedVersion": i.installed } }),
        Err(e) => fail(&e),
    }
}

pub fn install_pending(token: &str) -> Value {
    match lock(&PENDING).remove(token).filter(|p| p.expires > now_ms()) {
        Some(p) => { db::upsert_plugin(&p.manifest.id, &serde_json::to_string(&p.manifest).unwrap_or_default(), &p.script, &p.hash); json!({ "ok": true }) }
        None => fail("expired"),
    }
}

pub fn list_plugins() -> Vec<Value> {
    db::list_plugins().into_iter().filter_map(|r| {
        let m = load_manifest(&r).ok()?;
        let set: Vec<&str> = m.secrets.iter().map(|s| s.key.as_str()).filter(|k| secrets::has(&secret_key(&r.id, k))).collect();
        Some(json!({ "id": r.id, "manifest": m, "enabled": r.enabled, "installedAt": r.installed_at, "failures": r.failures, "lastError": r.last_error, "secretsSet": set }))
    }).collect()
}

fn inputs_of(a: &PluginAccountRow) -> Map<String, Value> { serde_json::from_str(&a.inputs).unwrap_or_default() }
pub fn list_accounts() -> Vec<Value> {
    db::list_plugin_accounts().iter().map(|a| json!({ "id": a.account_id, "pluginId": a.plugin_id, "displayName": a.display_name, "inputs": inputs_of(a),
        "createdAt": a.created_at, "lastSyncAt": a.last_sync_at, "lastError": a.last_error })).collect()
}

pub fn uninstall(id: &str) {
    let Some(row) = db::get_plugin(id) else { return };
    for s in load_manifest(&row).into_iter().flat_map(|m| m.secrets) { secrets::delete(&secret_key(id, &s.key)) }
    db::delete_plugin(id);
}

/* ---------- Keys ---------- */
fn declares_secret(plugin: &str, key: &str) -> bool { db::get_plugin(plugin).and_then(|r| load_manifest(&r).ok()).is_some_and(|m| m.secrets.iter().any(|s| s.key == key)) }
pub fn set_secret(plugin: &str, key: &str, value: &str) -> bool {
    declares_secret(plugin, key) && !value.trim().is_empty() && len16(value) <= 500 && secrets::set(&secret_key(plugin, key), value).is_ok()
}
pub fn delete_secret(plugin: &str, key: &str) { if declares_secret(plugin, key) { secrets::delete(&secret_key(plugin, key)) } }

/* ---------- Run ---------- */
/// "Imported" folder of an account, in Documents\WaveDash: imported files are copied there, and read in addition to the chosen folder.
pub fn import_dir(account: i64) -> PathBuf {
    let (id, docs) = (account.to_string(), dirs().documents.join("WaveDash"));
    let dir = docs.join("Imported").join(&id);
    // Previous locations: a French name before 1.6.0, the app's hidden folder before 0.9.3.
    for old in [docs.join("Parties importées").join(&id), dirs().data.join("plugin-imports").join(&id)] {
        if !old.exists() { continue }
        let moved = || -> std::io::Result<()> {
            fs::create_dir_all(&dir)?;
            for e in fs::read_dir(&old)?.flatten() { let to = dir.join(e.file_name()); if !to.exists() { fs::rename(e.path(), to)? } }
            fs::remove_dir_all(&old)
        };
        let _ = moved();   // otherwise retried on the next access
    }
    dir
}

fn folder_of(m: &Manifest, inputs: &Map<String, Value>, account: Option<i64>) -> Result<Option<FolderAccess>, PluginError> {
    if !m.permissions.folder { return Ok(None) }
    let dir = m.inputs.iter().find(|i| i.kind == "folder").and_then(|i| inputs.get(&i.key)).and_then(Value::as_str).map(Path::new);
    // Folder deleted, moved or inaccessible?
    let real = dir.filter(|d| d.is_dir()).and_then(|d| real_path(d).ok()).ok_or_else(|| PluginError::new("blocked", "The chosen folder was not found"))?;
    Ok(Some(FolderAccess { dir: real, extra: account.map(import_dir), extensions: m.permissions.folder_extensions.clone() }))
}

struct Call<'a> { row: &'a PluginRow, m: &'a Manifest, inputs: &'a Map<String, Value>, account: Option<&'a PluginAccountRow> }
impl Call<'_> {
    /// `extra`: what only some functions receive (query, cross, filters).
    fn run(&self, function: &str, extra: Value) -> (Result<Value, PluginError>, Vec<String>) {
        let folder = match folder_of(self.m, self.inputs, self.account.map(|a| a.account_id)) { Ok(f) => f, Err(e) => return (Err(e), vec![]) };
        let keys: Map<String, Value> = self.m.secrets.iter().map(|s| (s.key.clone(), secrets::get(&secret_key(&self.row.id, &s.key)).unwrap_or_default().into())).collect();
        // The image folder only concerns the interface: the script does not even get its path.
        let inputs: Map<String, Value> = self.inputs.iter().filter(|(k, _)| !self.m.inputs.iter().any(|i| i.key == **k && i.kind == "images")).map(|(k, v)| (k.clone(), v.clone())).collect();
        let mut ctx = json!({ "inputs": inputs, "secrets": keys, "lang": db::get_settings().text("lang") });
        if let Some(a) = self.account { ctx["account"] = json!({ "externalId": a.external_id, "displayName": a.display_name }) }
        for (k, v) in extra.as_object().into_iter().flatten() { ctx[k] = v.clone() }
        run_job(self.row, self.m, function, ctx, folder, self.account.map(|a| a.account_id))
    }
}
/// `account`: whose storage is given to the script, and saved afterwards; without it, the storage is forgotten.
fn run_job(row: &PluginRow, m: &Manifest, function: &str, ctx: Value, folder: Option<FolderAccess>, account: Option<i64>) -> (Result<Value, PluginError>, Vec<String>) {
    let storage = account.map(|a| db::plugin_storage(&row.id, a)).unwrap_or_default();
    let o = isolated::run(&Job { script: row.script.clone(), function: function.into(), ctx, network: m.permissions.network.clone(), folder, storage, limits: Limits::default(), allow_local: false });
    if let Some(a) = account { db::save_plugin_storage(&row.id, a, &o.changes) }
    (o.result, o.logs)
}

/// Validates the fields entered according to the manifest.
fn clean_inputs(m: &Manifest, raw: &Value) -> Result<Map<String, Value>, String> {
    let mut out = Map::new();
    for i in &m.inputs {
        let v = js_string_or_empty(raw.get(&i.key)).trim().to_string();
        let invalid = || Err(format!("input_invalid:{}", i.key));
        if len16(&v) > 500 { return invalid() }
        if v.is_empty() { if i.required { return Err(format!("input_required:{}", i.key)) } continue }
        if i.kind == "number" && js_parse_number(&v).is_none() { return invalid() }
        if (i.kind == "folder" || i.kind == "images") && !Path::new(&v).is_dir() { return invalid() }
        out.insert(i.key.clone(), v.into());
    }
    Ok(out)
}

pub fn add_account(plugin: &str, raw: &Value) -> Value {
    let Some(row) = db::get_plugin(plugin).filter(|r| r.enabled) else { return fail("disabled") };
    let Ok(m) = load_manifest(&row) else { return fail("disabled") };
    let inputs = match clean_inputs(&m, raw) { Ok(i) => i, Err(e) => return fail(&e) };

    // The plugin can validate inputs and provide a display name (optional `resolve` function).
    let mut external = sha1_hex(Value::Object(inputs.clone()).to_string().as_bytes())[..16].to_string();
    let shown = m.inputs.iter().filter(|i| i.kind != "folder" && i.kind != "images").find_map(|i| inputs.get(&i.key)).and_then(Value::as_str);
    let mut name = shown.unwrap_or(&m.name).to_string();
    match (Call { row: &row, m: &m, inputs: &inputs, account: None }).run("resolve", json!({})).0 {
        Ok(v) => match sanitize_resolve_result(&v) { Some((e, n)) => { external = e; name = n } None => return fail("resolve_invalid") },
        Err(e) if e.code == "no_function" => {}
        Err(e) => return json!({ "ok": false, "error": e.code, "detail": clip(&e.message, 300) }),
    }
    if db::list_plugin_accounts().iter().any(|a| a.plugin_id == plugin && a.external_id == external) { return fail("already_added") }
    refresh_account(db::insert_plugin_account(plugin, &name, &external, &inputs));
    json!({ "ok": true })
}

fn account_and_plugin(account: i64) -> Option<(PluginAccountRow, PluginRow)> {
    let a = db::get_plugin_account(account)?;
    let r = db::get_plugin(&a.plugin_id)?;
    Some((a, r))
}

/// Changes an account's fields (e.g. adding the image folder); the account identity does not change.
pub fn update_account(account: i64, raw: &Value) -> Value {
    let Some(m) = account_and_plugin(account).and_then(|(_, r)| load_manifest(&r).ok()) else { return fail("disabled") };
    match clean_inputs(&m, raw) { Ok(i) => { db::set_plugin_account_inputs(account, &i); json!({ "ok": true }) } Err(e) => fail(&e) }
}

/// Image from an account's image folder (`images` permission), as a data URL: a plain file name, image only, at most 3 MB.
/// The plugin script never has access to it; only the interface shows it.
pub fn image(account: i64, file: &str) -> Option<String> {
    let (a, r) = account_and_plugin(account).filter(|_| is_image_file(file))?;
    let m = load_manifest(&r).ok().filter(|m| m.permissions.images)?;
    let inputs = inputs_of(&a);
    let dir = inputs.get(&m.inputs.iter().find(|i| i.kind == "images")?.key)?.as_str()?;
    let access = FolderAccess { dir: real_path(Path::new(dir)).ok()?, extra: None, extensions: [".jpg", ".jpeg", ".png", ".webp"].map(String::from).to_vec() };
    let kind = match ext_of(file).as_str() { ".png" => "png", ".webp" => "webp", _ => "jpeg" };
    Some(format!("data:image/{kind};base64,{}", b64(&access.read(file, 3 << 20).ok()?)))
}

/// Full path of one of an account's files (chosen folder first, then its imports), for the replay player.
/// Same checks as the plugin's own reads: plain file name, declared extension, no link, no subfolder.
pub fn file_of(account: i64, name: &str) -> Option<PathBuf> {
    let (a, r) = account_and_plugin(account)?;
    folder_of(&load_manifest(&r).ok()?, &inputs_of(&a), Some(account)).ok()??.find(name).ok()
}

pub fn remove_account(account: i64) {
    if db::get_plugin_account(account).is_none() { return }
    db::delete_account(account);
    let _ = fs::remove_dir_all(import_dir(account));
}

/// Copies the files chosen by the user into the account's import folder, keeping their date
/// (plugins use it to date the data). Only the extensions allowed by the manifest are accepted.
pub fn import_files(account: i64, paths: &[String]) -> Value {
    let Some(m) = account_and_plugin(account).and_then(|(_, r)| load_manifest(&r).ok()).filter(|m| m.permissions.folder) else { return json!({ "imported": 0, "skipped": paths.len() }) };
    let dir = import_dir(account);
    let _ = fs::create_dir_all(&dir);
    let (mut imported, mut skipped) = (0, 0);
    for p in paths.iter().take(5000) {
        if import_file(Path::new(p), &dir, &m.permissions.folder_extensions) == Some(true) { imported += 1 } else { skipped += 1 }
    }
    json!({ "imported": imported, "skipped": skipped })
}
/// Some(true) when the file was copied; a file already imported (same name and content) is not.
fn import_file(p: &Path, dir: &Path, extensions: &[String]) -> Option<bool> {
    let (m, name) = (fs::metadata(p).ok()?, p.file_name()?.to_str()?);
    let ext = ext_of(name);
    if !m.is_file() || (!extensions.is_empty() && !extensions.contains(&ext)) || m.len() > 8 << 20 { return None }
    let mut target = dir.join(name);
    for n in 2.. {
        if !target.exists() { break }
        if fs::metadata(&target).ok()?.len() == m.len() && fs::read(&target).ok()? == fs::read(p).ok()? { return Some(false) }
        target = dir.join(format!("{} (import {n}){ext}", &name[..name.len() - ext.len()]));
    }
    fs::copy(p, &target).ok()?;
    let times = fs::FileTimes::new().set_accessed(m.accessed().ok()?).set_modified(m.modified().ok()?);
    fs::File::options().write(true).open(&target).ok()?.set_times(times).ok()?;
    Some(true)
}

/* ---------- Refresh ---------- */
static RUNNING: LazyLock<Mutex<HashSet<i64>>> = LazyLock::new(Default::default);
/// Accounts with a quick rerun planned, and the number of that plan (a refresh in between cancels it).
static CATCH_UPS: LazyLock<Mutex<HashMap<i64, u64>>> = LazyLock::new(Default::default);

fn catch_up(account: i64) {
    let id = rand::random::<u64>();
    lock(&CATCH_UPS).insert(account, id);
    std::thread::spawn(move || {
        std::thread::sleep(CATCH_UP);
        if lock(&CATCH_UPS).get(&account) != Some(&id) { return }
        refresh_account(account);
        events::emit("data:updated", Value::Null);
    });
}

fn meta_num(account: i64, key: &str) -> i64 { db::get_meta(account, key).and_then(|v| v.parse().ok()).unwrap_or(0) }

/// Runs the plugin for an account and saves the result. Errors are kept for display.
pub fn refresh_account(account: i64) {
    let Some((a, row)) = account_and_plugin(account).filter(|(_, r)| r.enabled) else { return };
    if !lock(&RUNNING).insert(account) { return }
    lock(&CATCH_UPS).remove(&account);
    let (r, logs) = match load_manifest(&row) {
        Ok(m) => {
            let (r, logs) = Call { row: &row, m: &m, inputs: &inputs_of(&a), account: Some(&a) }.run("refresh", json!({}));
            (r.and_then(|v| save_result(&a, &row, &m, &v)), logs)
        }
        Err(e) => (Err(e), vec![]),
    };
    db::set_meta(account, "log", &json!(logs).to_string());
    match r {
        Ok(()) => { db::set_meta(account, "error", ""); db::mark_sync(account, None); db::set_plugin_state(&row.id, 0, None, false) }
        Err(e) => {
            let message = clip(&e.message, 300);
            db::set_meta(account, "error", &message);
            db::mark_sync(account, Some(&e.code));
            let failures = row.failures + 1;
            db::set_plugin_state(&row.id, failures, Some(&format!("{}: {message}", e.code)), failures >= MAX_FAILURES);
        }
    }
    lock(&RUNNING).remove(&account);
}

fn save_result(a: &PluginAccountRow, row: &PluginRow, m: &Manifest, value: &Value) -> Result<(), PluginError> {
    let (id, now) = (a.account_id, now_ms());
    let r = sanitize_run_result(value, m, now);
    if r.metrics.is_empty() && r.history.is_empty() { return Err(PluginError::new("invalid_result", "No declared metric was returned")) }
    // Milestones: compared with the previous reading, before saving the new one.
    milestones::process_plugin_refresh(id, &a.display_name, m, &db::get_latest(id), &r.metrics);
    milestones::process_plugin_notices(id, &a.display_name, m, &r.notices);
    db::insert_history(id, &r.history, now);
    db::insert_snapshots(id, r.metrics.iter().map(|(k, v)| (k, v)), now);
    db::save_plugin_items(id, &r.items, &m.items_mode);
    if m.players && !r.players.is_empty() { db::save_player_records(&row.id, &r.players, "local"); }
    // Safety net: a backlog that never goes down (buggy plugin) must not rerun the plugin every 5 s forever.
    let stalled = if r.backlog > 0 && r.backlog >= meta_num(id, "backlog") { meta_num(id, "stalled") + 1 } else { 0 };
    db::set_meta(id, "stalled", &stalled.to_string());
    db::set_meta(id, "backlog", &r.backlog.to_string());
    if let Some(s) = &r.summary { db::set_meta(id, "summary", &s.to_string()) }
    if m.views { db::set_meta(id, "filters", &json!(r.filters).to_string()) }
    // Remaining work (e.g. files not read yet): rerun soon, without waiting for the next refresh.
    if r.backlog > 0 && stalled < MAX_STALLED && !cfg!(test) { catch_up(id) }
    Ok(())
}

/// Refreshes the plugin accounts that are due, one at a time to bound the load.
pub fn refresh_all() {
    for a in db::list_plugin_accounts() {
        let Some(m) = db::get_plugin(&a.plugin_id).filter(|r| r.enabled).and_then(|r| load_manifest(&r).ok()) else { continue };
        // An account that is still behind (backlog) is rerun even if it was just refreshed (e.g. after a restart).
        let behind = meta_num(a.account_id, "backlog") > 0 && meta_num(a.account_id, "stalled") < MAX_STALLED;
        if !behind && a.last_sync_at.is_some_and(|t| ((now_ms() - t) as f64) < m.refresh_minutes as f64 * 60_000.0 * 0.9) { continue }
        refresh_account(a.account_id);
    }
}

/* ---------- Data shown by the interface ---------- */
fn meta_json(account: i64, key: &str, default: Value) -> Value { db::get_meta(account, key).and_then(|t| serde_json::from_str(&t).ok()).unwrap_or(default) }
pub fn account_data(account: i64) -> Value {
    json!({ "logs": meta_json(account, "log", json!([])), "error": db::get_meta(account, "error").filter(|e| !e.is_empty()), "backlog": meta_num(account, "backlog"),
        "summary": meta_json(account, "summary", Value::Null), "filters": meta_json(account, "filters", json!([])) })
}

/// Filters chosen in the top bar, limited to those the plugin offered (known key and value).
#[derive(Default)]
struct Chosen { all: Map<String, Value>, matches: Vec<(String, String)>, since: f64 }
fn clean_filters(account: i64, raw: &Value) -> Chosen {
    let mut out = Chosen::default();
    if !raw.is_object() { return out }
    for f in meta_json(account, "filters", json!([])).as_array().into_iter().flatten() {
        let Some((k, v)) = f["key"].as_str().and_then(|k| Some((k, raw.get(k)?.as_str()?))) else { continue };
        if !f["options"].as_array().is_some_and(|o| o.iter().any(|o| o["value"] == v)) { continue }
        out.all.insert(k.into(), v.into());
        match f["field"].as_str() {
            Some("$ts") => out.since = out.since.max(now_ms() as f64 - v.parse::<f64>().unwrap_or(0.0) * DAY_MS as f64),
            Some(field) => out.matches.push((field.into(), v.into())),
            None => {}
        }
    }
    out
}

/// A page of an account's items. `q`: { offset, limit, month?, sort?, desc?, query?, scope?, filters? }.
pub fn account_items(account: i64, q: &Value) -> Value {
    static MONTH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[0-9]{4}-[0-9]{2}$").unwrap());
    let s = |k: &str| q.get(k).and_then(Value::as_str);
    let n = |k: &str| q.get(k).and_then(Value::as_f64).unwrap_or(0.0) as i64;
    let cols: Vec<String> = account_and_plugin(account).and_then(|(_, r)| load_manifest(&r).ok()).map(|m| m.item_columns.into_iter().map(|c| c.key).collect()).unwrap_or_default();
    let f = clean_filters(account, q.get("filters").unwrap_or(&Value::Null));
    let query = clip(s("query").unwrap_or(""), 100);
    db::list_plugin_items(account, &db::ItemQuery {
        offset: n("offset").max(0), limit: if n("limit") == 0 { 50 } else { n("limit").clamp(1, 200) }, month: s("month").filter(|m| MONTH.is_match(m)),
        sort: s("sort").filter(|k| is_key(k)).unwrap_or("ts"), desc: q.get("desc") != Some(&Value::Bool(false)), query: &query,
        scope: s("scope").filter(|x| *x == "title" || cols.iter().any(|c| c == x)).unwrap_or("all"), stats: cols.clone(), matches: f.matches, since: f.since,
    })
}

/// Runs one of the functions that compute a detail for display; nothing is saved and a failure does not count as a plugin fault.
fn detail(account: i64, function: &str, wanted: impl Fn(&Manifest) -> Option<Value>, filters: &Value) -> Value {
    let Some((a, row)) = account_and_plugin(account).filter(|(_, r)| r.enabled) else { return json!({ "ok": false }) };
    let Ok(m) = load_manifest(&row) else { return json!({ "ok": false }) };
    let Some(mut extra) = wanted(&m) else { return json!({ "ok": false }) };
    extra["filters"] = clean_filters(account, filters).all.into();
    detail_reply(Call { row: &row, m: &m, inputs: &inputs_of(&a), account: Some(&a) }.run(function, extra).0)
}
fn detail_reply(r: Result<Value, PluginError>) -> Value {
    match r {
        Ok(v) => { let mut o = json!({ "ok": true }); if let Some(d) = sanitize_detail(Some(&v)) { o["detail"] = d } o }
        Err(e) if e.code == "no_function" => json!({ "ok": false, "unsupported": true }),
        Err(e) => fail(&clip(&e.message, 300)),
    }
}

/// Free search (top bar): the plugin's `search` function, if any, computes a detail for the query (e.g. all the stats of a player).
pub fn account_search(account: i64, query: &str, filters: &Value) -> Value {
    let q = clip(query.trim(), 100);
    if len16(&q) < 2 { return json!({ "ok": false }) }
    detail(account, "search", |_| Some(json!({ "query": q })), filters)
}

/// "Cross your data" tool: the plugin's `cross` function gets the player, the measure and the two chosen axes
/// (values limited to the manifest menus) and returns a detail (bars, table).
pub fn account_cross(account: i64, req: &Value, filters: &Value) -> Value {
    detail(account, "cross", |m| {
        let c = m.cross.as_ref()?;
        let pick = |k: &str, l: &[super::format::Choice]| req.get(k).and_then(Value::as_str).filter(|v| l.iter().any(|c| c.key == *v)).map(String::from);
        Some(json!({ "cross": { "who": clip(js_string_or_empty(req.get("who")).trim(), 60), "measure": pick("measure", &c.measures).unwrap_or_else(|| c.measures[0].key.clone()),
            "a": pick("a", &c.dimensions).unwrap_or_else(|| c.dimensions[0].key.clone()), "b": pick("b", &c.dimensions).unwrap_or_else(|| "none".into()) } }))
    }, filters)
}

/// Top bar: the plugin's `view` function recomputes the overview for the chosen filters (e.g. a single mode).
pub fn account_view(account: i64, filters: &Value) -> Value { detail(account, "view", |m| m.views.then(|| json!({})), filters) }

/// A player's sheet: the plugin that recorded them builds it from their records (`player` function).
/// Only the resulting detail leaves this function.
pub fn player_sheet(source: &str, key: &str) -> Value {
    let Some((row, m)) = db::get_plugin(source).filter(|r| r.enabled).and_then(|r| { let m = load_manifest(&r).ok()?; Some((r, m)) }).filter(|(_, m)| m.players) else { return fail("plugin_missing") };
    let records: Vec<Value> = db::player_records(source, key, SHEET_RECORDS).iter().map(|r| r.json()).collect();
    if records.is_empty() { return fail("not_found") }
    let ctx = json!({ "inputs": {}, "secrets": {}, "lang": db::get_settings().text("lang"), "records": records });
    detail_reply(run_job(&row, &m, "player", ctx, None, None).0)
}

/* ---------- .wdsh file received on open (double-click) ---------- */
static PENDING_FILE: Mutex<Option<String>> = Mutex::new(None);
pub fn set_pending_file(p: Option<String>) { *lock(&PENDING_FILE) = p }
pub fn take_pending_file() -> Option<String> { lock(&PENDING_FILE).take() }

/* ---------- Plugins bundled with the app, and updates ---------- */
fn same_permissions(a: &Permissions, b: &Permissions) -> bool {
    let sorted = |l: &[String]| { let mut l = l.to_vec(); l.sort(); l };
    sorted(&a.network) == sorted(&b.network) && a.folder == b.folder && a.images == b.images && sorted(&a.folder_extensions) == sorted(&b.folder_extensions)
}

/// Plugins shipped with the app (one version per plugin, the latest).
fn bundled() -> Vec<(PathBuf, Inspected)> {
    let mut best: Vec<(PathBuf, Inspected)> = vec![];
    for e in fs::read_dir(&dirs().bundled_plugins).into_iter().flatten().flatten() {
        let Ok(i) = inspect(&e.path()) else { continue };
        match best.iter_mut().find(|(_, b)| b.manifest.id == i.manifest.id) {
            Some(b) => if compare_versions(&i.manifest.version, &b.1.manifest.version) > 0 { *b = (e.path(), i) },
            None => best.push((e.path(), i)),
        }
    }
    best
}
pub fn list_bundled() -> Vec<Value> {
    bundled().iter().map(|(p, i)| json!({ "path": p, "id": i.manifest.id, "name": i.manifest.name, "version": i.manifest.version, "description": i.manifest.description, "installedVersion": i.installed })).collect()
}
/// Installs a bundled plugin without asking (migration of a feature that used to be built in).
pub fn install_bundled(id: &str) -> bool { bundled().iter().find(|(_, i)| i.manifest.id == id).is_some_and(|(_, i)| install_pending(&i.token)["ok"] == true) }

/// Installs a newer version silently, only if the permissions are identical (otherwise the user confirms from the Plugins page).
fn update_silently(i: &Inspected) -> bool {
    let newer = i.installed.as_ref().is_some_and(|v| compare_versions(&i.manifest.version, v) > 0);
    let same = || db::get_plugin(&i.manifest.id).and_then(|r| load_manifest(&r).ok()).is_some_and(|m| same_permissions(&m.permissions, &i.manifest.permissions));
    newer && same() && install_pending(&i.token)["ok"] == true
}
/// At startup: updates the installed plugins for which the app ships a newer version.
pub fn sync_bundled() -> Vec<String> { bundled().iter().filter(|(_, i)| update_silently(i)).map(|(_, i)| format!("{} {}", i.manifest.name, i.manifest.version)).collect() }

/// Updates from the online catalog.
pub fn sync_catalog() -> Vec<String> {
    let mut updated = vec![];
    for e in catalog::get(false).entries {
        if !e.installed.as_ref().is_some_and(|v| compare_versions(&e.version, v) > 0) { continue }
        match catalog::fetch_package(&e.id).and_then(|p| inspect(&p)) {
            Ok(i) => if update_silently(&i) {
                updated.push(format!("{} {}", e.name, e.version));
                // The plugin's accounts benefit from the new version right away, without waiting for their next refresh.
                for a in db::list_plugin_accounts().iter().filter(|a| a.plugin_id == e.id) { refresh_account(a.account_id) }
            },
            Err(x) => eprintln!("catalog, {}: {x}", e.id),
        }
    }
    updated
}

/// Name of a plugin metric in the interface language, with its plugin's name (exports).
pub fn metric_label(plugin: &str, metric: &str, lang: &str) -> Option<(String, String)> {
    let m = load_manifest(&db::get_plugin(plugin)?).ok()?;
    let label = m.metrics.iter().find(|x| x.key == metric).map(|x| loc(&x.label, lang)).unwrap_or_else(|| metric.into());
    Some((m.name, label))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::fresh;
    use crate::plugins::zip::tests::{e, zip};

    fn package(dir: &Path, over: Value, script: &str) -> PathBuf {
        let mut m = json!({ "wdsh": 1, "id": "test.plugin", "name": "Test", "version": "1.0.0", "metrics": [{ "key": "n", "label": "N", "primary": true }] });
        m.as_object_mut().unwrap().extend(over.as_object().unwrap().clone());
        let p = dir.join(format!("{}.wdsh", random_hex(4)));
        fs::write(&p, zip(&[e("manifest.json", m.to_string().as_bytes()), e("main.js", script.as_bytes())])).unwrap();
        p
    }
    fn install(dir: &Path, over: Value, script: &str) { assert_eq!(install_pending(&inspect(&package(dir, over, script)).unwrap().token)["ok"], true) }
    fn add(inputs: Value) -> i64 { assert_eq!(add_account("test.plugin", &inputs), json!({ "ok": true })); db::list_plugin_accounts().last().unwrap().account_id }

    #[test]
    fn install_run_backlog_and_disable_after_failures() {
        let t = fresh();
        assert_eq!(inspect(&t.dir.join("x.zip")).err().unwrap(), "not_wdsh");
        assert_eq!(inspect(&package(&t.dir, json!({ "minAppVersion": "99.0.0" }), "")).err().unwrap(), "needs_newer_app");
        assert_eq!(inspect(&package(&t.dir, json!({ "entry": "other.js" }), "")).err().unwrap(), "missing_entry");
        let i = inspect(&package(&t.dir, json!({}), "")).unwrap();
        assert_eq!(install_pending(&i.token)["ok"], true);
        assert_eq!(install_pending(&i.token), fail("expired"));

        install(&t.dir, json!({ "version": "1.1.0", "inputs": [{ "key": "a", "label": "A", "type": "number" }] }),
            "var plugin = { resolve: (c) => ({ externalId: 'x' + c.inputs.a, displayName: 'Name' }), refresh: (c) => { const n = Number(host.storage.get('n') || 0) + 1; host.storage.set('n', n); return { metrics: { n }, backlog: 5 } } }");
        assert_eq!(add_account("test.plugin", &json!({})), fail("input_required:a"));
        assert_eq!(add_account("test.plugin", &json!({ "a": "zz" })), fail("input_invalid:a"));
        let acc = add(json!({ "a": "1" }));
        assert_eq!(add_account("test.plugin", &json!({ "a": "1" })), fail("already_added"));
        assert_eq!((account_data(acc)["backlog"].as_i64(), meta_num(acc, "stalled")), (Some(5), 0 + (5 >= 0) as i64));
        refresh_account(acc);
        assert_eq!((db::get_latest(acc)["n"], meta_num(acc, "stalled")), (2.0, 2));

        install(&t.dir, json!({ "version": "1.2.0" }), "var plugin = { refresh: () => { throw new Error('boum') } }");
        for _ in 0..7 { refresh_account(acc) }
        let p = db::get_plugin("test.plugin").unwrap();
        assert_eq!((p.enabled, p.failures, p.last_error.as_deref()), (false, MAX_FAILURES, Some("script: boum")));
        assert_eq!(db::get_plugin_account(acc).unwrap().last_error.as_deref(), Some("script"));
        uninstall("test.plugin");
        assert!(db::list_plugin_accounts().is_empty());
    }
    #[test]
    fn filters_search_cross_view_and_players() {
        let t = fresh();
        let cross = json!({ "measures": [{ "key": "wins", "label": "W" }], "dimensions": [{ "key": "mode", "label": "M" }] });
        install(&t.dir, json!({ "views": true, "players": true, "search": true, "cross": cross, "itemColumns": [{ "key": "mode", "label": "Mode" }] }), r#"
            const show = (o) => ({ chips: [JSON.stringify(o)] });
            var plugin = {
              refresh: () => ({ metrics: { n: 1 }, items: [{ id: 'a', title: 'A', ts: 1000, fields: { mode: '1v1' } }, { id: 'b', title: 'B', ts: Date.now(), fields: { mode: '2v2' } }],
                filters: [{ key: 'mode', label: 'Mode', field: 'mode', options: [{ value: '1v1' }, { value: '2v2' }] }, { key: 'days', label: 'D', field: '$ts', options: [{ value: '7' }] }],
                players: [{ key: 'p1', name: 'Alby', game: 'g1', ts: 1000, data: { w: 1 } }, { key: 'p1', name: 'Alby', game: 'g2', ts: 2000, data: { w: 0 } }] }),
              search: (c) => show([c.query, c.filters]), cross: (c) => show(c.cross), view: (c) => show(c.filters), player: (c) => show(c.records.map((r) => [r.game, r.data.w])) }"#);
        let acc = add(json!({}));
        let total = |f: Value| account_items(acc, &json!({ "offset": 0, "limit": 10, "filters": f }))["total"].as_i64().unwrap();
        assert_eq!((total(Value::Null), total(json!({ "mode": "1v1" })), total(json!({ "mode": "evil" })), total(json!({ "days": "7" }))), (2, 1, 2, 1));
        let chip = |v: Value| -> Value { serde_json::from_str(v["detail"]["chips"][0].as_str().unwrap_or_else(|| panic!("{v}"))).unwrap() };
        assert_eq!(chip(account_search(acc, " ab ", &json!({ "mode": "1v1", "x": "y" }))), json!(["ab", { "mode": "1v1" }]));
        assert_eq!(account_search(acc, "a", &Value::Null), json!({ "ok": false }));
        assert!(account_cross(acc, &json!({ "who": "Z", "measure": "evil" }), &Value::Null)["detail"]["chips"][0].as_str().unwrap().contains("\"measure\":\"wins\""));
        assert_eq!(chip(account_view(acc, &json!({ "mode": "2v2" }))), json!({ "mode": "2v2" }));
        assert_eq!(chip(player_sheet("test.plugin", "p1")), json!([["g2", 0], ["g1", 1]]));
        assert_eq!(player_sheet("test.plugin", "zz"), fail("not_found"));
        assert_eq!(player_sheet("missing", "p1"), fail("plugin_missing"));
    }
    #[test]
    fn images_stay_out_of_reach_of_the_script() {
        let t = fresh();
        install(&t.dir, json!({ "permissions": { "images": true }, "inputs": [{ "key": "i", "label": "I", "type": "images" }] }), "var plugin = { refresh: (c) => { host.log(JSON.stringify(c.inputs)); return { metrics: { n: 1 } } } }");
        fs::write(t.dir.join("map.png"), b"PNG").unwrap();
        fs::write(t.dir.join("note.txt"), b"x").unwrap();
        let acc = add(json!({ "i": t.dir }));
        assert_eq!(account_data(acc)["logs"], json!(["{}"]));
        assert_eq!(image(acc, "map.png").unwrap(), "data:image/png;base64,UE5H");
        for n in ["note.txt", "../map.png", "absent.png"] { assert!(image(acc, n).is_none(), "{n}") }
    }
}
