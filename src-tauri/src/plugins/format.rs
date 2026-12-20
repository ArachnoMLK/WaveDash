//! .wdsh plugin format: manifest validation and cleaning of what a plugin returns.
//! A plugin is a ZIP archive containing `manifest.json` and a JavaScript script (entry point). See docs/PLUGINS.md.
//! The interface has the matching types in `src/shared/plugin.ts`: change both together.
use crate::labels::LANGS;
use crate::util::{clip, js_num, js_string, js_string_or_empty, len16, DAY_MS};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::LazyLock;

/// Plain or translated text: "Price" or { "en": "Price", "fr": "Prix" }.
pub type LocalText = Value;
/// The text in the interface language; otherwise English (French first for a French interface), then any language.
pub fn loc(t: &LocalText, lang: &str) -> String {
    if let Some(s) = t.as_str() { return s.into() }
    let g = |l: &str| t.get(l).and_then(Value::as_str).map(String::from);
    g(lang).or_else(|| if lang == "fr" { g("fr").or_else(|| g("en")) } else { g("en").or_else(|| g("fr")) })
        .or_else(|| t.as_object().and_then(|o| o.values().filter_map(Value::as_str).find(|s| !s.is_empty()).map(String::from))).unwrap_or_default()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Input {
    pub key: String, pub label: LocalText,
    /// text, number, folder or images.
    #[serde(rename = "type")] pub kind: String,
    pub required: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub placeholder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub help: Option<LocalText>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Secret { pub key: String, pub label: LocalText, #[serde(default, skip_serializing_if = "Option::is_none")] pub help: Option<LocalText> }
/// Milestones offered by default for a metric.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MetricMilestone {
    #[serde(default, skip_serializing_if = "Option::is_none")] pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub increment: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub notify_down: Option<bool>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Metric {
    pub key: String, pub label: LocalText,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub unit: Option<String>,
    pub format: String, pub decimals: u8, pub primary: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub milestone: Option<MetricMilestone>,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Column { pub key: String, pub label: LocalText, #[serde(default, skip_serializing_if = "Option::is_none")] pub unit: Option<String> }
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Permissions {
    /// Allowed domains (HTTPS only). `*.example.com` = all subdomains.
    pub network: Vec<String>,
    /// Reading of a folder chosen by the user (non-recursive, never writing).
    pub folder: bool,
    pub folder_extensions: Vec<String>,
    /// Display of images from a folder chosen by the user, without the script having access to it.
    pub images: bool,
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Choice { pub key: String, pub label: LocalText }
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Cross { pub measures: Vec<Choice>, pub dimensions: Vec<Choice> }
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub wdsh: u8, pub id: String, pub name: String, pub version: String, pub author: String, pub description: LocalText,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub min_app_version: Option<String>,
    pub entry: String, pub permissions: Permissions, pub inputs: Vec<Input>, pub secrets: Vec<Secret>, pub metrics: Vec<Metric>, pub item_columns: Vec<Column>,
    /// `replace`: each refresh replaces the item list. `keep`: items are added and kept (same `id` = updated).
    pub items_mode: String,
    pub search: bool, pub notices: bool, pub views: bool, pub players: bool, pub replays: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub cross: Option<Cross>,
    pub refresh_minutes: u32,
}

pub const MAX_ARCHIVE: usize = 5 * 1024 * 1024;
pub const MAX_SCRIPT: usize = 1024 * 1024;
const MAX_ITEMS: usize = 200;
const MAX_HISTORY: usize = 5000;
pub const MAX_STORED_ITEMS: i64 = 20_000;

macro_rules! re { ($n:ident, $r:expr) => { static $n: LazyLock<Regex> = LazyLock::new(|| Regex::new($r).unwrap()); } }
re!(ID_RE, r"^[a-z0-9][a-z0-9._-]{2,63}$");
re!(KEY_RE, r"^[a-zA-Z][a-zA-Z0-9_]{0,31}$");
re!(METRIC_RE, r"^[a-z][a-z0-9_]{0,31}$");
re!(DOMAIN_RE, r"^(\*\.)?([a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z]{2,24}$");
re!(EXT_RE, r"^\.[a-z0-9]{1,10}$");
re!(VERSION_RE, r"^[0-9]{1,4}\.[0-9]{1,4}\.[0-9]{1,4}$");
re!(ENTRY_RE, r"^[A-Za-z0-9_-]+(/[A-Za-z0-9_-]+)*\.js$");
re!(IMAGE_FILE_RE, r"(?i)^[A-Za-z0-9_ .()'&,+-]{1,100}\.(jpg|jpeg|png|webp)$");
re!(PLAYER_KEY_RE, r"^[A-Za-z0-9_.:|-]{1,64}$");
re!(DATA_KEY_RE, r"^[a-zA-Z][a-zA-Z0-9_]{0,15}$");
re!(DAYS_RE, r"^[0-9]{1,5}$");

pub fn is_plugin_id(s: &str) -> bool { ID_RE.is_match(s) }
pub fn is_key(s: &str) -> bool { KEY_RE.is_match(s) }
pub fn is_version(s: &str) -> bool { VERSION_RE.is_match(s) }
pub fn is_image_file(s: &str) -> bool { IMAGE_FILE_RE.is_match(s) }

fn text(v: Option<&Value>, max: usize) -> Option<LocalText> {
    match v? {
        Value::String(s) => (!s.trim().is_empty() && len16(s) <= max).then(|| s.trim().into()),
        Value::Object(o) => {
            let mut out = Map::new();
            for l in LANGS {
                if let Some(x) = o.get(l) {
                    let s = x.as_str().filter(|s| len16(s) <= max)?;
                    out.insert(l.into(), s.trim().into());
                }
            }
            out.values().any(|x| x.as_str() != Some("")).then_some(Value::Object(out))
        }
        _ => None,
    }
}
/// Optional help text ("-", written by the versions before 2.0, means none).
fn help(v: Option<&Value>) -> Option<LocalText> { text(v, 200).filter(|t| t != "-") }
fn unit(x: &Value) -> Option<String> { x.get("unit").and_then(Value::as_str).map(|u| clip(u, 8)) }

/// Menus of the cross tool: 1 to 12 entries each, simple keys, short labels; otherwise the tool is ignored.
fn cross_of(raw: Option<&Value>) -> Option<Cross> {
    let list = |k: &str| -> Option<Vec<Choice>> {
        let a = raw?.get(k)?.as_array()?;
        if a.is_empty() || a.len() > 12 { return None }
        a.iter().map(|x| Some(Choice { key: x.get("key")?.as_str().filter(|k| is_key(k))?.into(), label: text(x.get("label"), 40)? })).collect()
    };
    Some(Cross { measures: list("measures")?, dimensions: list("dimensions")? })
}

/// A missing value or `null` gives the empty list; anything else than a list of at most `max` entries is refused.
fn list(m: &Map<String, Value>, k: &str, max: usize) -> Result<Vec<Value>, ()> {
    match m.get(k) { None | Some(Value::Null) => Ok(vec![]), Some(Value::Array(a)) if a.len() <= max => Ok(a.clone()), _ => Err(()) }
}
fn flag(m: &Map<String, Value>, k: &str) -> Result<bool, ()> { match m.get(k) { None => Ok(false), Some(Value::Bool(b)) => Ok(*b), _ => Err(()) } }
fn unique<'a>(mut it: impl Iterator<Item = &'a String>) -> bool { let mut s = HashSet::new(); it.all(|k| s.insert(k)) }

/// Strict manifest check: anything unrecognized is ignored, anything incorrect is rejected (the error names the field).
pub fn validate_manifest(raw: &Value) -> Result<Manifest, String> {
    let fail = |e: &str| -> Result<Manifest, String> { Err(e.into()) };
    let m = raw.as_object().ok_or("manifest")?;
    if m.get("wdsh").and_then(Value::as_f64) != Some(1.0) { return fail("format_version") }
    let s = |k: &str| m.get(k).and_then(Value::as_str);
    let id = s("id").filter(|x| is_plugin_id(x)).ok_or("id")?;
    let name = s("name").filter(|x| !x.trim().is_empty() && len16(x) <= 60).ok_or("name")?;
    let version = s("version").filter(|x| is_version(x)).ok_or("version")?;
    let author = s("author").filter(|x| len16(x) <= 60).map(str::trim).unwrap_or("");
    let description = text(m.get("description"), 400).unwrap_or_else(|| "-".into());
    let entry = match m.get("entry") { None => "main.js", Some(v) => v.as_str().filter(|x| ENTRY_RE.is_match(x)).ok_or("entry")? };
    let min_app_version = match m.get("minAppVersion") { None => None, Some(v) => Some(v.as_str().filter(|x| is_version(x)).ok_or("minAppVersion")?.to_string()) };

    let empty = Map::new();
    let p = match m.get("permissions") { None | Some(Value::Null) => &empty, Some(Value::Object(o)) => o, _ => return fail("permissions") };
    let strings = |k: &str, re: &Regex| -> Result<Vec<String>, ()> { list(p, k, 10)?.iter().map(|d| d.as_str().filter(|d| re.is_match(d)).map(String::from).ok_or(())).collect() };
    let network = strings("network", &DOMAIN_RE).map_err(|_| "permissions.network")?;
    let folder = flag(p, "folder").map_err(|_| "permissions.folder")?;
    let folder_extensions = strings("folderExtensions", &EXT_RE).map_err(|_| "permissions.folderExtensions")?;

    let mut inputs = vec![];
    for i in list(m, "inputs", 8).map_err(|_| "inputs")? {
        let key = i.get("key").and_then(Value::as_str).filter(|k| is_key(k)).ok_or("inputs")?;
        let kind = i.get("type").and_then(Value::as_str).filter(|t| ["text", "number", "folder", "images"].contains(t)).ok_or("inputs")?;
        inputs.push(Input { key: key.into(), label: text(i.get("label"), 80).ok_or("inputs")?, kind: kind.into(), required: i.get("required") != Some(&Value::Bool(false)),
            placeholder: i.get("placeholder").and_then(Value::as_str).map(|x| clip(x, 80)), help: help(i.get("help")) });
    }
    if !unique(inputs.iter().map(|i| &i.key)) { return fail("inputs") }
    let of_kind = |k: &str| inputs.iter().filter(|i| i.kind == k).count();
    if folder && of_kind("folder") != 1 { return fail("folder_input") }
    if !folder && of_kind("folder") > 0 { return fail("folder_permission") }
    let images = flag(p, "images").map_err(|_| "permissions.images")?;
    if images && of_kind("images") != 1 { return fail("images_input") }
    if !images && of_kind("images") > 0 { return fail("images_permission") }

    let mut secrets = vec![];
    for x in list(m, "secrets", 4).map_err(|_| "secrets")? {
        secrets.push(Secret { key: x.get("key").and_then(Value::as_str).filter(|k| is_key(k)).ok_or("secrets")?.into(), label: text(x.get("label"), 80).ok_or("secrets")?, help: help(x.get("help")) });
    }

    let mut metrics = vec![];
    let raw_metrics = list(m, "metrics", 20).map_err(|_| "metrics")?;
    if raw_metrics.is_empty() { return fail("metrics") }
    for x in raw_metrics {
        let key = x.get("key").and_then(Value::as_str).filter(|k| METRIC_RE.is_match(k)).ok_or("metrics")?;
        let format = match x.get("format") { None => "number", Some(f) => f.as_str().filter(|f| ["number", "percent", "rank", "duration"].contains(f)).ok_or("metrics")? };
        let decimals = x.get("decimals").and_then(Value::as_f64).filter(|d| (0.0..=4.0).contains(d)).map(|d| d as u8).unwrap_or(0);
        let milestone = match x.get("milestone") {
            None => None,
            Some(Value::Object(o)) => {
                let b = |k: &str| match o.get(k) { None => Ok(None), Some(Value::Bool(b)) => Ok(Some(*b)), _ => Err("metrics") };
                let increment = match o.get("increment") { None => None, Some(v) => Some(v.as_f64().filter(|n| n.fract() == 0.0 && (1.0..=1e9).contains(n)).ok_or("metrics")? as u64) };
                Some(MetricMilestone { enabled: b("enabled")?, increment, notify_down: b("notifyDown")? })
            }
            _ => return fail("metrics"),
        };
        metrics.push(Metric { key: key.into(), label: text(x.get("label"), 80).ok_or("metrics")?, unit: unit(&x), format: format.into(), decimals, primary: x.get("primary") == Some(&Value::Bool(true)), milestone });
    }
    if !unique(metrics.iter().map(|x| &x.key)) { return fail("metrics") }

    let mut item_columns = vec![];
    for c in list(m, "itemColumns", 8).map_err(|_| "itemColumns")? {
        item_columns.push(Column { key: c.get("key").and_then(Value::as_str).filter(|k| is_key(k)).ok_or("itemColumns")?.into(), label: text(c.get("label"), 60).ok_or("itemColumns")?, unit: unit(&c) });
    }
    let items_mode = match m.get("itemsMode") { None => "replace", Some(v) => v.as_str().filter(|x| *x == "replace" || *x == "keep").ok_or("itemsMode")? };
    let on = |k: &str| m.get(k) == Some(&Value::Bool(true));
    let refresh_minutes = m.get("refreshMinutes").and_then(Value::as_f64).map(|r| r.round().clamp(5.0, 1440.0) as u32).unwrap_or(30);
    Ok(Manifest { wdsh: 1, id: id.into(), name: name.trim().into(), version: version.into(), author: author.into(), description, min_app_version, entry: entry.into(),
        permissions: Permissions { network, folder, folder_extensions, images }, inputs, secrets, metrics, item_columns, items_mode: items_mode.into(),
        search: on("search"), notices: on("notices"), views: on("views"), players: on("players"), replays: on("replays"), cross: cross_of(m.get("cross")), refresh_minutes })
}

/* ---------- Results returned by a plugin ---------- */
#[derive(Clone, Debug)]
pub struct Item { pub id: String, pub ts: Option<f64>, pub json: Value }
#[derive(Clone, Debug)]
pub struct HistoryPoint { pub ts: f64, pub metrics: Vec<(String, f64)> }
/// Notification sent by a plugin; the same `id` is only shown once per account.
#[derive(Clone, Debug)]
pub struct Notice { pub id: String, pub title: String, pub text: String, pub direction: &'static str }
/// One player seen in one game (`game` is the same for every player who recorded it).
#[derive(Clone, Debug)]
pub struct PlayerRecord { pub key: String, pub name: String, pub game: String, pub ts: f64, pub data: Map<String, Value> }
impl PlayerRecord {
    pub fn json(&self) -> Value { json!({ "key": self.key, "name": self.name, "game": self.game, "ts": js_num(self.ts), "data": self.data }) }
}
#[derive(Clone, Debug, Default)]
pub struct RunResult {
    pub metrics: Vec<(String, f64)>, pub items: Vec<Item>, pub history: Vec<HistoryPoint>,
    /// Account overview (same format as an item detail).
    pub summary: Option<Value>,
    /// Remaining work reported by the plugin: if positive, WaveDash reruns it shortly after.
    pub backlog: i64,
    pub notices: Vec<Notice>, pub filters: Vec<Value>, pub players: Vec<PlayerRecord>,
}

fn num(v: Option<&Value>) -> Option<f64> { v.and_then(Value::as_f64).filter(|n| n.is_finite() && n.abs() < 1e15) }
fn arr<'a>(v: &'a Value, k: &str) -> Option<&'a Vec<Value>> { v.get(k).and_then(Value::as_array) }

/// Top bar filters: at most 4, each with at most 60 values.
pub fn sanitize_filters(raw: Option<&Value>) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    for f in raw.and_then(Value::as_array).into_iter().flatten().take(4) {
        let (Some(key), Some(label), Some(options)) = (f.get("key").and_then(Value::as_str).filter(|k| is_key(k)), f.get("label").and_then(Value::as_str), arr(f, "options")) else { continue };
        let field = f.get("field").and_then(Value::as_str).filter(|x| *x == "$ts" || is_key(x));
        let options: Vec<Value> = options.iter().take(60).filter_map(|o| {
            let v = o.get("value").and_then(Value::as_str).filter(|v| !v.is_empty() && (field != Some("$ts") || DAYS_RE.is_match(v)))?;
            let l = match o.get("label") { None | Some(Value::Null) => v.to_string(), Some(l) => js_string(l) };
            Some(json!({ "value": clip(v, 60), "label": clip(&l, 60) }))
        }).collect();
        if options.is_empty() || out.iter().any(|x| x["key"] == key) { continue }
        let mut o = Map::new();
        o.insert("key".into(), key.into());
        o.insert("label".into(), clip(label, 30).into());
        if let Some(x) = field { o.insert("field".into(), x.into()); }
        o.insert("options".into(), options.into());
        out.push(o.into());
    }
    out
}

/// Most records a plugin may return per run, and most records given to build a player's sheet.
const PLAYERS_PER_RUN: usize = 3000;
pub const SHEET_RECORDS: i64 = 3000;
pub fn sanitize_player_record(r: &Value, now: i64) -> Option<PlayerRecord> {
    let key = |k: &str| r.get(k).and_then(Value::as_str).filter(|x| PLAYER_KEY_RE.is_match(x));
    let ts = num(r.get("ts")).filter(|t| *t > 0.0 && *t <= (now + DAY_MS) as f64)?;
    let (id, game) = (key("key")?, key("game")?);
    let name = r.get("name")?.as_str().map(str::trim).filter(|n| !n.is_empty())?;
    let mut data = Map::new();
    for (k, v) in r.get("data").and_then(Value::as_object).into_iter().flatten().take(40) {
        if !DATA_KEY_RE.is_match(k) { continue }
        let x = match v {
            Value::String(s) => Some(clip(s, 300).into()),
            Value::Array(a) => Some(numbers(a, 16)),
            v => num(Some(v)).map(js_num),
        };
        if let Some(x) = x { data.insert(k.clone(), x); }
    }
    Some(PlayerRecord { key: id.into(), name: clip(name, 40), game: game.into(), ts, data })
}
fn numbers(v: &[Value], max: usize) -> Value { v.iter().take(max).map(|x| js_num(num(Some(x)).unwrap_or(0.0))).collect() }

/// Longest text of a cell, title or name.
const CELL: usize = 80;
fn st(v: Option<&Value>, max: usize) -> Value { clip(&js_string_or_empty(v), max).into() }
fn cell(v: Option<&Value>) -> Value { match v { Some(n @ Value::Number(_)) => n.clone(), v => st(v, CELL) } }
/// Starts an object with its optional title.
fn titled(v: &Value) -> Map<String, Value> {
    let t = v.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty());
    t.map(|t| ("title".to_string(), clip(t, CELL).into())).into_iter().collect()
}
fn detail_table(t: &Value) -> Option<Value> {
    let columns: Vec<Value> = arr(t, "columns")?.iter().take(10).map(|c| st(Some(c), CELL)).collect();
    let rows: Vec<Value> = arr(t, "rows")?.iter().take(80).filter_map(Value::as_array).map(|r| r.iter().take(columns.len()).map(|c| cell(Some(c))).collect()).collect();
    if columns.is_empty() || rows.is_empty() { return None }
    let mut o = titled(t);
    o.insert("columns".into(), columns.into());
    o.insert("rows".into(), rows.into());
    Some(o.into())
}
fn detail_grid(g: &Value) -> Option<Value> {
    let names = |k: &str| -> Option<Vec<Value>> { Some(arr(g, k)?.iter().take(8).map(|x| st(Some(x), 24)).collect()) };
    let (rows, cols, vals) = (names("rows")?, names("cols")?, arr(g, "values")?);
    if rows.is_empty() || cols.is_empty() { return None }
    let v: Vec<Value> = (0..rows.len()).map(|i| (0..cols.len()).map(|j| js_num(num(vals.get(i).and_then(|r| r.get(j))).unwrap_or(0.0))).collect()).collect();
    let mut o = titled(g);
    o.insert("rows".into(), rows.into());
    o.insert("cols".into(), cols.into());
    o.insert("values".into(), v.into());
    Some(o.into())
}
fn detail_series(x: &Value) -> Option<Value> {
    let step = num(x.get("step")).filter(|s| *s > 0.0 && *s <= 86_400.0)?;
    let lines: Vec<Value> = arr(x, "lines")?.iter().take(16).filter_map(|l| Some(json!({ "name": st(l.get("name"), CELL), "values": numbers(arr(l, "values")?, 600) }))).collect();
    if lines.is_empty() { return None }
    let mut o = titled(x);
    if let Some(u) = unit(x) { o.insert("unit".into(), u.into()); }
    o.insert("step".into(), js_num(step));
    o.insert("lines".into(), lines.into());
    Some(o.into())
}
fn detail_bars(x: &Value) -> Option<Value> {
    let categories: Vec<Value> = arr(x, "categories")?.iter().take(60).map(|c| st(Some(c), CELL)).collect();
    let series: Vec<Value> = arr(x, "series")?.iter().take(16).filter_map(|v| {
        let vals = arr(v, "values")?;
        let l: Vec<Value> = (0..categories.len()).map(|i| js_num(num(vals.get(i)).unwrap_or(0.0))).collect();
        Some(json!({ "name": st(v.get("name"), CELL), "values": l }))
    }).collect();
    if categories.is_empty() || series.is_empty() { return None }
    let mut o = titled(x);
    if let Some(u) = unit(x) { o.insert("unit".into(), u.into()); }
    o.insert("stacked".into(), (x.get("stacked") == Some(&Value::Bool(true))).into());
    o.insert("categories".into(), categories.into());
    o.insert("series".into(), series.into());
    Some(o.into())
}
fn detail_timeline(tl: &Value) -> Option<Value> {
    let (lanes, events) = (arr(tl, "lanes")?, arr(tl, "events")?);
    let duration = num(tl.get("duration")).filter(|d| *d > 0.0 && *d <= 86_400.0)?;
    let lanes: Vec<Value> = lanes.iter().take(16).map(|x| st(Some(x), CELL)).collect();
    if lanes.is_empty() { return None }
    let events: Vec<Value> = events.iter().take(400).filter_map(|e| {
        let at = num(e.get("t")).filter(|t| (0.0..=86_400.0).contains(t))?;
        let lane = num(e.get("lane")).filter(|l| l.fract() == 0.0 && *l >= 0.0 && *l < lanes.len() as f64)?;
        let mut o = Map::new();
        o.insert("t".into(), js_num(at));
        o.insert("lane".into(), js_num(lane));
        if let Some(l) = e.get("label").and_then(Value::as_str) { o.insert("label".into(), clip(l, 24).into()); }
        if let Some(k) = e.get("kind").and_then(Value::as_str).filter(|k| *k == "action" || *k == "mark") { o.insert("kind".into(), k.into()); }
        Some(o.into())
    }).collect();
    Some(json!({ "duration": js_num(duration), "lanes": lanes, "events": events }))
}

/// Item detail or overview: bounded sizes, checked types, nothing else is kept.
pub fn sanitize_detail(raw: Option<&Value>) -> Option<Value> {
    let r = raw.filter(|v| v.is_object())?;
    let mut out = Map::new();
    if let Some(file) = r.get("image").and_then(|i| i.get("file")).and_then(Value::as_str).filter(|f| is_image_file(f)) {
        let mut o = Map::new();
        o.insert("file".into(), file.into());
        if let Some(c) = r["image"].get("caption").and_then(Value::as_str).filter(|c| !c.trim().is_empty()) { o.insert("caption".into(), clip(c, CELL).into()); }
        out.insert("image".into(), o.into());
    }
    if let Some(t) = r.get("table").and_then(detail_table) { out.insert("table".into(), t); }
    if let Some(t) = r.get("timeline").and_then(detail_timeline) { out.insert("timeline".into(), t); }
    let lists: [(&str, usize, fn(&Value) -> Option<Value>); 6] = [
        ("chips", 16, |x| Some(st(Some(x), 40)).filter(|x| x != "")),
        ("stats", 24, |x| x.is_object().then(|| json!({ "label": st(x.get("label"), 40), "value": cell(x.get("value")) }))),
        ("tables", 8, detail_table), ("grids", 8, detail_grid), ("series", 4, detail_series), ("bars", 4, detail_bars),
    ];
    for (k, max, f) in lists {
        let l: Vec<Value> = arr(r, k).into_iter().flatten().take(max).filter_map(f).collect();
        if !l.is_empty() { out.insert(k.into(), l.into()); }
    }
    (!out.is_empty()).then_some(Value::Object(out))
}

pub fn sanitize_run_result(r: &Value, m: &Manifest, now: i64) -> RunResult {
    let mut out = RunResult::default();
    if !r.is_object() { return out }
    let keys: HashSet<&str> = m.metrics.iter().map(|x| x.key.as_str()).collect();
    let pick = |src: Option<&Value>| -> Vec<(String, f64)> {
        src.and_then(Value::as_object).into_iter().flatten().filter(|(k, _)| keys.contains(k.as_str())).filter_map(|(k, v)| num(Some(v)).map(|n| (k.clone(), n))).collect()
    };
    let limit = (now + DAY_MS) as f64;
    out.metrics = pick(r.get("metrics"));
    out.summary = sanitize_detail(r.get("summary"));
    if m.views { out.filters = sanitize_filters(r.get("filters")) }
    if m.players { out.players = arr(r, "players").into_iter().flatten().take(PLAYERS_PER_RUN).filter_map(|p| sanitize_player_record(p, now)).collect() }
    out.backlog = num(r.get("backlog")).filter(|b| *b > 0.0).map(|b| b.floor().min(1e7) as i64).unwrap_or(0);
    if m.notices {
        for n in arr(r, "notices").into_iter().flatten().take(3) {
            let s = |k: &str| n.get(k).and_then(Value::as_str);
            let (Some(id), Some(title), Some(text)) = (s("id").filter(|x| !x.trim().is_empty()), s("title").map(str::trim).filter(|x| !x.is_empty()), s("text")) else { continue };
            out.notices.push(Notice { id: clip(id, 80), title: clip(title, 40), text: clip(text.trim(), 200), direction: if s("direction") == Some("down") { "down" } else { "up" } });
        }
    }
    let cols: HashSet<&str> = m.item_columns.iter().map(|c| c.key.as_str()).collect();
    for it in arr(r, "items").into_iter().flatten().take(MAX_ITEMS) {
        let (Some(id), Some(title)) = (it.get("id").and_then(Value::as_str), it.get("title").and_then(Value::as_str)) else { continue };
        let fields: Map<String, Value> = it.get("fields").and_then(Value::as_object).into_iter().flatten().filter(|(k, _)| cols.contains(k.as_str()))
            .filter_map(|(k, v)| match v { Value::String(s) => Some((k.clone(), clip(s, 200).into())), v => num(Some(v)).map(|n| (k.clone(), js_num(n))) }).collect();
        let (id, ts) = (clip(id, 100), num(it.get("ts")).filter(|t| *t > 0.0 && *t < limit));
        let mut o = Map::new();
        o.insert("id".into(), id.clone().into());
        o.insert("title".into(), clip(title, 200).into());
        if let Some(t) = ts { o.insert("ts".into(), js_num(t)); }
        o.insert("fields".into(), fields.into());
        if let Some(d) = sanitize_detail(it.get("detail")) { o.insert("detail".into(), d); }
        out.items.push(Item { id, ts, json: o.into() });
    }
    for h in arr(r, "history").into_iter().flatten().take(MAX_HISTORY) {
        let metrics = pick(h.get("metrics"));
        if let Some(ts) = num(h.get("ts")).filter(|t| *t > 0.0 && *t <= limit && !metrics.is_empty()) { out.history.push(HistoryPoint { ts, metrics }) }
    }
    out
}

/// Account identifier and name returned by `resolve`.
pub fn sanitize_resolve_result(r: &Value) -> Option<(String, String)> {
    let s = |k: &str, max: usize| r.get(k).and_then(Value::as_str).map(str::trim).filter(|x| !x.is_empty()).map(|x| clip(x, max));
    Some((s("externalId", 120)?, s("displayName", 80)?))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn manifest(over: Value) -> Manifest { validate_manifest(&with(over)).unwrap() }
    fn with(over: Value) -> Value {
        let mut b = json!({ "wdsh": 1, "id": "test.plugin", "name": "Test", "version": "1.0.0", "metrics": [{ "key": "n", "label": "N", "primary": true }] });
        b.as_object_mut().unwrap().extend(over.as_object().unwrap().clone());
        b
    }
    fn err(over: Value) -> String { validate_manifest(&with(over)).err().unwrap_or_else(|| "ok".into()) }

    #[test]
    fn bundled_manifests_are_valid_and_stay_identical_once_saved() {
        for d in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/../examples/plugins")).unwrap() {
            let raw: Value = serde_json::from_slice(&std::fs::read(d.unwrap().path().join("manifest.json")).unwrap()).unwrap();
            let m = validate_manifest(&raw).unwrap();
            let again = validate_manifest(&serde_json::to_value(&m).unwrap()).unwrap();
            assert_eq!(serde_json::to_string(&m).unwrap(), serde_json::to_string(&again).unwrap());
        }
    }
    #[test]
    fn manifest_incorrect_values_are_rejected() {
        for (over, e) in [
            (json!({ "wdsh": 2 }), "format_version"), (json!({ "id": "A" }), "id"), (json!({ "id": "../evil" }), "id"), (json!({ "version": "1.0" }), "version"),
            (json!({ "entry": "../x.js" }), "entry"), (json!({ "entry": "C:/x.js" }), "entry"),
            (json!({ "permissions": { "network": ["http://exemple.com"] } }), "permissions.network"), (json!({ "permissions": { "network": ["localhost"] } }), "permissions.network"),
            (json!({ "permissions": { "network": ["*"] } }), "permissions.network"), (json!({ "permissions": { "network": ["192.168.1.1"] } }), "permissions.network"),
            (json!({ "permissions": "all" }), "permissions"), (json!({ "permissions": { "folder": true } }), "folder_input"),
            (json!({ "inputs": [{ "key": "d", "label": "D", "type": "folder" }] }), "folder_permission"), (json!({ "metrics": [] }), "metrics"),
            (json!({ "metrics": [{ "key": "n", "label": "N" }, { "key": "n", "label": "N2" }] }), "metrics"), (json!({ "itemsMode": "append" }), "itemsMode"),
            (json!({ "inputs": [{ "key": "a", "label": "A", "type": "text" }, { "key": "a", "label": "B", "type": "text" }] }), "inputs"),
            (json!({ "metrics": [{ "key": "n", "label": "N", "milestone": { "increment": 0 } }] }), "metrics"), (json!({ "metrics": [{ "key": "n", "label": "N", "milestone": { "increment": 1.5 } }] }), "metrics"),
            (json!({ "metrics": [{ "key": "n", "label": "N", "milestone": "oui" }] }), "metrics"), (json!({ "metrics": [{ "key": "n", "label": "N", "milestone": { "notifyDown": 1 } }] }), "metrics"),
            (json!({ "permissions": { "images": true } }), "images_input"), (json!({ "inputs": [{ "key": "i", "label": "I", "type": "images" }] }), "images_permission"),
        ] { assert_eq!(err(over.clone()), e, "{over}") }
    }
    #[test]
    fn manifest_defaults_and_bounds() {
        let m = manifest(json!({ "refreshMinutes": 1 }));
        assert_eq!((m.refresh_minutes, m.entry.as_str(), m.items_mode.as_str(), m.search), (5, "main.js", "replace", false));
        assert_eq!(manifest(json!({ "refreshMinutes": 99999 })).refresh_minutes, 1440);
        assert_eq!(m.permissions, Permissions::default());
        assert!(manifest(json!({ "cross": { "measures": [{ "key": "m", "label": "M" }], "dimensions": [{ "key": "bad key", "label": "D" }] } })).cross.is_none());
        assert!(manifest(json!({ "cross": { "measures": [{ "key": "m", "label": "M" }], "dimensions": [{ "key": "d", "label": "D" }] } })).cross.is_some());
        let m = manifest(json!({ "metrics": [{ "key": "elo", "label": "ELO", "milestone": { "increment": 100, "notifyDown": true } }] }));
        assert_eq!(m.metrics[0].milestone, Some(MetricMilestone { enabled: None, increment: Some(100), notify_down: Some(true) }));
    }
    #[test]
    fn localized_text() {
        assert_eq!(loc(&json!({ "en": "Price", "fr": "Prix" }), "fr"), "Prix");
        assert_eq!(loc(&json!({ "en": "Price", "fr": "Prix" }), "de"), "Price");
        assert_eq!(loc(&json!({ "ja": "価格" }), "fr"), "価格");
        assert_eq!(loc(&json!("x"), "fr"), "x");
    }
    #[test]
    fn result_only_declared_metrics_finite_numbers_plausible_dates() {
        let (m, now) = (manifest(json!({ "itemColumns": [{ "key": "k", "label": "K" }] })), 1_800_000_000_000i64);
        let r = sanitize_run_result(&json!({
            "metrics": { "n": 5, "other": 3, "bad": null }, "backlog": 12.7,
            "items": [{ "id": "a", "title": "A", "ts": now + 10 * DAY_MS, "fields": { "k": "x".repeat(500), "z": 1 } }, { "id": 3, "title": "bad" }],
            "history": [{ "ts": now - 1000, "metrics": { "n": 4 } }, { "ts": now + 3 * DAY_MS, "metrics": { "n": 9 } }, { "ts": now - 5, "metrics": { "zz": 1 } }]
        }), &m, now);
        assert_eq!(r.metrics, vec![("n".to_string(), 5.0)]);
        assert_eq!((r.backlog, r.items.len(), r.items[0].ts, r.history.len()), (12, 1, None, 1));
        assert_eq!(r.items[0].json["fields"], json!({ "k": "x".repeat(200) }));
        assert_eq!(sanitize_run_result(&Value::Null, &m, now).backlog, 0);
        assert_eq!(sanitize_run_result(&json!({ "metrics": { "n": 1 }, "backlog": -4 }), &m, now).backlog, 0);
    }
    #[test]
    fn detail_bounded_sizes_checked_types() {
        let d = sanitize_detail(Some(&json!({
            "chips": vec!["c"; 50], "stats": [{ "label": "a", "value": 0 }, null],
            "table": { "columns": vec!["col"; 20], "rows": vec![vec![1; 20]; 200] },
            "grids": [{ "rows": ["a"], "cols": ["b"], "values": [["x"]] }],
            "series": [{ "step": 0, "lines": [] }, { "step": 60, "lines": [{ "name": "l", "values": vec![1; 2000] }] }],
            "bars": [{ "categories": ["a", "b"], "series": [{ "name": "s", "values": [1] }] }],
            "timeline": { "duration": 100, "lanes": ["x"], "events": [{ "t": 5, "lane": 0, "kind": "action" }, { "t": 5, "lane": 3 }, { "t": -1, "lane": 0 }, { "t": 6, "lane": 0, "kind": "boum" }] },
            "script": "<script>"
        }))).unwrap();
        let n = |v: &Value| v.as_array().unwrap().len();
        assert_eq!((n(&d["chips"]), n(&d["stats"]), n(&d["table"]["columns"]), n(&d["table"]["rows"]), n(&d["series"]), n(&d["series"][0]["lines"][0]["values"])), (16, 1, 10, 80, 1, 600));
        assert_eq!(d["grids"][0]["values"], json!([[0]]));
        assert_eq!(d["bars"][0]["series"][0]["values"], json!([1, 0]));
        assert_eq!(d["timeline"]["events"], json!([{ "t": 5, "lane": 0, "kind": "action" }, { "t": 6, "lane": 0 }]));
        assert!(d.get("script").is_none());
        assert!(sanitize_detail(Some(&json!({}))).is_none());
        assert!(sanitize_detail(Some(&json!("x"))).is_none());
    }
    #[test]
    fn resolve_identifier_and_name_required() {
        assert_eq!(sanitize_resolve_result(&json!({ "externalId": " a ", "displayName": " B " })), Some(("a".into(), "B".into())));
        assert!(sanitize_resolve_result(&json!({ "externalId": "a" })).is_none());
        assert!(sanitize_resolve_result(&json!({ "externalId": "  ", "displayName": "B" })).is_none());
    }
    #[test]
    fn filters_checked_shape_period_in_days_duplicates_dropped() {
        let f = sanitize_filters(Some(&json!([
            { "key": "mode", "label": "Mode", "field": "mode", "options": [{ "value": "1v1 Ranked", "label": "1v1 Ranked (3)" }, { "value": "" }, "x"] },
            { "key": "mode", "label": "Duplicate", "options": [{ "value": "a" }] },
            { "key": "period", "label": "Period", "field": "$ts", "options": [{ "value": "30", "label": "30 days" }, { "value": "all" }] },
            { "key": "champ", "label": "X", "field": "$.fields.x", "options": [{ "value": "a" }] },
            { "key": "bad", "label": "X", "options": [{ "value": "a" }] }
        ])));
        assert_eq!(f.iter().map(|x| x["key"].as_str().unwrap()).collect::<Vec<_>>(), ["mode", "period", "champ"]);
        assert_eq!(f[0]["options"], json!([{ "value": "1v1 Ranked", "label": "1v1 Ranked (3)" }]));
        assert_eq!(f[1]["options"], json!([{ "value": "30", "label": "30 days" }]));
        assert!(f[2].get("field").is_none());
        assert!(sanitize_run_result(&json!({ "metrics": { "n": 1 }, "filters": [{ "key": "a", "label": "A", "options": [{ "value": "x" }] }] }), &manifest(json!({})), 1).filters.is_empty());
    }
    #[test]
    fn player_records_checked() {
        let now = 1_800_000_000_000i64;
        let rec = |k: &str, n: &str, ts: i64, d: Value| sanitize_player_record(&json!({ "key": k, "name": n, "game": "g1", "ts": ts, "data": d }), now);
        assert!(rec("p 1", "A", now, json!({})).is_none());
        assert!(rec("p1", "  ", now, json!({})).is_none());
        assert!(rec("p1", "A", now + 3 * DAY_MS, json!({})).is_none());
        let r = rec("p1", " Alby ", now, json!({ "L": 3, "md": "x".repeat(500), "g": vec![1; 30], "bad": { "o": 1 }, "1x": 2, "n": null })).unwrap();
        assert_eq!(r.name, "Alby");
        assert_eq!(r.data.keys().collect::<Vec<_>>(), ["L", "md", "g"]);
        assert_eq!((r.data["md"].as_str().unwrap().len(), r.data["g"].as_array().unwrap().len()), (300, 16));
    }
}
