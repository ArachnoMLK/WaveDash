//! Local SQLite database: accounts, history (snapshots), contents, settings, plugins, player bank.
//! The file and its schema are those of the versions before 2.0: an existing database is opened as is.
use crate::plugins::format::{is_key, HistoryPoint, Item, PlayerRecord, MAX_STORED_ITEMS};
use crate::settings::{defaults, Settings};
use crate::util::{clip, js_num, now_ms};
use rusqlite::types::Value as Sql;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use serde::Serialize;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Mutex, MutexGuard};

static DB: Mutex<Option<Connection>> = Mutex::new(None);

/// The open connection. Never call another function of this module while holding it.
struct Conn(MutexGuard<'static, Option<Connection>>);
impl std::ops::Deref for Conn {
    type Target = Connection;
    fn deref(&self) -> &Connection { self.0.as_ref().expect("database not open") }
}
impl std::ops::DerefMut for Conn {
    fn deref_mut(&mut self) -> &mut Connection { self.0.as_mut().expect("database not open") }
}
fn db() -> Conn { Conn(DB.lock().unwrap_or_else(|e| e.into_inner())) }

/// Number as SQLite stores it: integer when it is one (dates, counters), real otherwise.
fn sql_num(v: f64) -> Sql { if v.fract() == 0.0 && v.abs() < 9e15 { Sql::Integer(v as i64) } else { Sql::Real(v) } }

const SCHEMA: &str = "
    CREATE TABLE IF NOT EXISTS accounts (
      id INTEGER PRIMARY KEY AUTOINCREMENT,
      platform TEXT NOT NULL, input TEXT NOT NULL, display_name TEXT NOT NULL,
      external_id TEXT NOT NULL, avatar TEXT, demo INTEGER NOT NULL DEFAULT 0,
      created_at INTEGER NOT NULL, last_sync_at INTEGER, last_error TEXT
    );
    CREATE TABLE IF NOT EXISTS snapshots (
      account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
      metric TEXT NOT NULL, ts INTEGER NOT NULL, value REAL NOT NULL
    );
    CREATE INDEX IF NOT EXISTS idx_snap ON snapshots(account_id, metric, ts);
    CREATE TABLE IF NOT EXISTS items (
      account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
      external_id TEXT NOT NULL, title TEXT NOT NULL, published_at INTEGER NOT NULL,
      views INTEGER NOT NULL, likes INTEGER NOT NULL, comments INTEGER NOT NULL,
      PRIMARY KEY (account_id, external_id)
    );
    CREATE TABLE IF NOT EXISTS item_snapshots (
      account_id INTEGER NOT NULL, item_external_id TEXT NOT NULL, ts INTEGER NOT NULL,
      views INTEGER NOT NULL, likes INTEGER NOT NULL, comments INTEGER NOT NULL
    );
    CREATE TABLE IF NOT EXISTS legend_stats (
      account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
      legend_id INTEGER NOT NULL, name TEXT NOT NULL, games INTEGER, wins INTEGER, kos INTEGER,
      falls INTEGER, damage_dealt INTEGER, match_time INTEGER, level INTEGER,
      PRIMARY KEY (account_id, legend_id)
    );
    CREATE TABLE IF NOT EXISTS rivals (id INTEGER PRIMARY KEY AUTOINCREMENT, brawlhalla_id TEXT NOT NULL, name TEXT);
    CREATE TABLE IF NOT EXISTS milestones (
      id INTEGER PRIMARY KEY AUTOINCREMENT, platform TEXT, metric TEXT, kind TEXT, value REAL, enabled INTEGER DEFAULT 1
    );
    CREATE TABLE IF NOT EXISTS milestone_events (
      id INTEGER PRIMARY KEY AUTOINCREMENT, account_id INTEGER, metric TEXT, value REAL, direction TEXT, ts INTEGER
    );
    CREATE TABLE IF NOT EXISTS settings (key TEXT PRIMARY KEY, value TEXT NOT NULL);
    -- .wdsh plugins: the installed script, its accounts (linked to a row of the accounts table, platform plugin) and its storage.
    CREATE TABLE IF NOT EXISTS plugins (
      id TEXT PRIMARY KEY, manifest TEXT NOT NULL, script TEXT NOT NULL, enabled INTEGER NOT NULL DEFAULT 1,
      installed_at INTEGER NOT NULL, failures INTEGER NOT NULL DEFAULT 0, last_error TEXT, hash TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS plugin_accounts (
      account_id INTEGER PRIMARY KEY REFERENCES accounts(id) ON DELETE CASCADE,
      plugin_id TEXT NOT NULL REFERENCES plugins(id) ON DELETE CASCADE, inputs TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS plugin_storage (
      plugin_id TEXT NOT NULL REFERENCES plugins(id) ON DELETE CASCADE, account_id INTEGER NOT NULL, key TEXT NOT NULL, value TEXT NOT NULL,
      PRIMARY KEY (plugin_id, account_id, key)
    );
    -- Non-numeric values specific to an account (e.g. plugin log, filters).
    CREATE TABLE IF NOT EXISTS account_meta (
      account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE, key TEXT NOT NULL, value TEXT NOT NULL,
      PRIMARY KEY (account_id, key)
    );
    -- Items returned by a plugin (JSON already validated), read page by page.
    CREATE TABLE IF NOT EXISTS plugin_items (
      account_id INTEGER NOT NULL REFERENCES accounts(id) ON DELETE CASCADE, item_id TEXT NOT NULL, ts INTEGER NOT NULL, data TEXT NOT NULL,
      PRIMARY KEY (account_id, item_id)
    );
    CREATE INDEX IF NOT EXISTS idx_plugin_items ON plugin_items(account_id, ts);
    -- Player bank: one row per player and per game, fed by plugins (origin 'local') or imported from .wdbank files.
    -- The same game recorded by several people has the same identifier, so it is stored once.
    CREATE TABLE IF NOT EXISTS player_bank (
      source TEXT NOT NULL, player TEXT NOT NULL, game TEXT NOT NULL, name TEXT NOT NULL, name_lc TEXT NOT NULL,
      ts INTEGER NOT NULL, data TEXT NOT NULL, origin TEXT NOT NULL,
      PRIMARY KEY (source, player, game)
    );
    CREATE INDEX IF NOT EXISTS idx_player_bank_player ON player_bank(source, player, ts);
";

pub fn init(path: &Path) -> rusqlite::Result<()> {
    let c = Connection::open(path)?;
    c.busy_timeout(std::time::Duration::from_secs(5))?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "foreign_keys", "ON")?;
    c.execute_batch(SCHEMA)?;
    // Migration 0.6.2: plugin items used to be a single JSON in account_meta.
    let old: Vec<(i64, String)> = c.prepare("SELECT account_id, value FROM account_meta WHERE key = 'items'")?.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    // Migration: the milestone_events table (created in 0.1) gets a column for the JSON detail.
    let has_detail = c.prepare("SELECT 1 FROM pragma_table_info('milestone_events') WHERE name = 'detail'")?.exists([])?;
    if !has_detail { c.execute_batch("ALTER TABLE milestone_events ADD COLUMN detail TEXT")? }
    *DB.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
    for (id, value) in old {
        if let Ok(Value::Array(list)) = serde_json::from_str(&value) {
            let items: Vec<Item> = list.into_iter().filter_map(|v| Some(Item { id: v["id"].as_str()?.into(), ts: v["ts"].as_f64(), json: v })).collect();
            save_plugin_items(id, &items, "replace");
        }
        db().execute("DELETE FROM account_meta WHERE account_id = ? AND key = 'items'", [id])?;
    }
    Ok(())
}

/// Closes the database (tests, and application exit: the write-ahead log is folded back into the file).
pub fn close() { DB.lock().unwrap_or_else(|e| e.into_inner()).take(); }

/// Every write goes through here: an error is reported in the log, never a crash.
fn check<T: Default>(what: &str, r: rusqlite::Result<T>) -> T { r.unwrap_or_else(|e| { eprintln!("database, {what}: {e}"); T::default() }) }

/* ---------- Settings ---------- */
/// True when the user (or a previous launch) saved this setting; false when the default applies.
pub fn has_setting(key: &str) -> bool { check("settings", db().query_row("SELECT 1 FROM settings WHERE key = ?", [key], |_| Ok(true)).optional()).unwrap_or(false) }

pub fn get_settings() -> Settings {
    let mut out = defaults().clone();
    let c = db();
    let rows: rusqlite::Result<Vec<(String, String)>> = c.prepare("SELECT key, value FROM settings").and_then(|mut s| s.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect());
    for (k, v) in check("settings", rows) { if let Ok(v) = serde_json::from_str(&v) { out.insert(k, v); } }
    out
}

pub fn set_settings(patch: &Settings) -> Settings {
    let mut c = db();
    check("settings", (|| {
        let tx = c.transaction()?;
        for (k, v) in patch { tx.execute("INSERT INTO settings (key, value) VALUES (?, ?) ON CONFLICT(key) DO UPDATE SET value = excluded.value", params![k, v.to_string()])?; }
        tx.commit()
    })());
    drop(c);
    get_settings()
}

/* ---------- Accounts ---------- */
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    pub id: i64, pub platform: String, pub input: String, pub display_name: String, pub external_id: String,
    #[serde(skip_serializing_if = "Option::is_none")] pub avatar: Option<String>,
    pub demo: bool, pub created_at: i64, pub last_sync_at: Option<i64>, pub last_error: Option<String>,
}
fn account(r: &Row) -> rusqlite::Result<Account> {
    Ok(Account { id: r.get("id")?, platform: r.get("platform")?, input: r.get("input")?, display_name: r.get("display_name")?, external_id: r.get("external_id")?, avatar: r.get("avatar")?,
        demo: r.get::<_, i64>("demo")? != 0, created_at: r.get("created_at")?, last_sync_at: r.get("last_sync_at")?, last_error: r.get("last_error")? })
}
/// Accounts of the built-in platforms (plugin accounts have their own list).
pub fn list_accounts() -> Vec<Account> {
    let c = db();
    let r = c.prepare("SELECT * FROM accounts WHERE platform != 'plugin' ORDER BY id").and_then(|mut s| s.query_map([], account)?.collect());
    check("accounts", r)
}
pub fn get_account(id: i64) -> Option<Account> { check("account", db().query_row("SELECT * FROM accounts WHERE id = ?", [id], account).optional()) }

pub fn insert_account(platform: &str, input: &str, display_name: &str, external_id: &str, avatar: Option<&str>, demo: bool) -> Option<Account> {
    let id = {
        let c = db();
        let r = c.execute("INSERT INTO accounts (platform, input, display_name, external_id, avatar, demo, created_at) VALUES (?,?,?,?,?,?,?)",
            params![platform, input, display_name, external_id, avatar, demo as i64, now_ms()]);
        check("account", r);
        c.last_insert_rowid()
    };
    get_account(id)
}

pub fn delete_account(id: i64) {
    let mut c = db();
    check("account", (|| {
        let tx = c.transaction()?;
        tx.execute("DELETE FROM plugin_storage WHERE account_id = ?", [id])?;   // a plugin's storage has no foreign key to accounts
        tx.execute("DELETE FROM accounts WHERE id = ?", [id])?;
        tx.commit()
    })())
}

/// End of a refresh. An error keeps the date of the last successful one unset, as the interface expects.
pub fn mark_sync(id: i64, error: Option<&str>) {
    check("sync", db().execute("UPDATE accounts SET last_sync_at = ?, last_error = ? WHERE id = ?", params![if error.is_some() { None } else { Some(now_ms()) }, error, id]));
}

/* ---------- History ---------- */
pub fn insert_snapshots<'a>(account: i64, metrics: impl IntoIterator<Item = (&'a String, &'a f64)>, ts: i64) {
    let mut c = db();
    check("history", (|| {
        let tx = c.transaction()?;
        for (m, v) in metrics { if v.is_finite() { tx.execute("INSERT INTO snapshots (account_id, metric, ts, value) VALUES (?,?,?,?)", params![account, m, ts, v])?; } }
        tx.commit()
    })())
}

pub fn get_series(account: i64, metric: &str, since: f64) -> Vec<(f64, f64)> {
    let c = db();
    let r = c.prepare_cached("SELECT ts, value FROM snapshots WHERE account_id = ? AND metric = ? AND ts >= ? ORDER BY ts")
        .and_then(|mut s| s.query_map(params![account, metric, since], |r| Ok((real(r, 0)?, real(r, 1)?)))?.collect());
    check("history", r)
}
/// Column read as a number whatever its storage class (dates given by plugins may have decimals).
fn real(r: &Row, i: usize) -> rusqlite::Result<f64> { Ok(match r.get::<_, Sql>(i)? { Sql::Integer(n) => n as f64, Sql::Real(x) => x, _ => 0.0 }) }

pub fn get_latest(account: i64) -> HashMap<String, f64> {
    let c = db();
    let r: rusqlite::Result<Vec<(String, f64)>> = c.prepare_cached("SELECT metric, value FROM snapshots s WHERE account_id = ?
        AND ts = (SELECT MAX(ts) FROM snapshots WHERE account_id = s.account_id AND metric = s.metric)").and_then(|mut s| s.query_map([account], |r| Ok((r.get(0)?, real(r, 1)?)))?.collect());
    check("history", r).into_iter().collect()
}

/// Last known value of a metric at time `ts` (or before).
pub fn value_at(account: i64, metric: &str, ts: i64) -> Option<f64> {
    check("history", db().query_row("SELECT value FROM snapshots WHERE account_id = ? AND metric = ? AND ts <= ? ORDER BY ts DESC LIMIT 1", params![account, metric, ts], |r| real(r, 0)).optional())
}

/// History returned by a plugin: it is authoritative from its first point until now. For each metric, the points already
/// recorded over that period are replaced: a plugin that fills in past data thus corrects the totals computed before.
pub fn insert_history(account: i64, points: &[HistoryPoint], now: i64) {
    let mut span: HashMap<&str, (f64, f64)> = HashMap::new();
    for p in points { for (m, _) in &p.metrics {
        let s = span.entry(m).or_insert((p.ts, p.ts));
        *s = (s.0.min(p.ts), s.1.max(p.ts));
    } }
    let mut c = db();
    check("history", (|| {
        let tx = c.transaction()?;
        for (m, (a, b)) in &span { tx.execute("DELETE FROM snapshots WHERE account_id = ? AND metric = ? AND ts BETWEEN ? AND ?", params![account, m, a, b.max(now as f64)])?; }
        {
            let mut ins = tx.prepare("INSERT INTO snapshots (account_id, metric, ts, value) VALUES (?,?,?,?)")?;
            for p in points { for (m, v) in &p.metrics { ins.execute(params![account, m, sql_num(p.ts), v])?; } }
        }
        tx.commit()
    })())
}

/* ---------- Contents (videos) ---------- */
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ContentItem { pub external_id: String, pub title: String, pub published_at: i64, pub views: i64, pub likes: i64, pub comments: i64 }

pub fn save_items(account: i64, items: &[ContentItem]) {
    let now = now_ms();
    let mut c = db();
    check("contents", (|| {
        let tx = c.transaction()?;
        for i in items {
            tx.execute("INSERT INTO items (account_id, external_id, title, published_at, views, likes, comments) VALUES (?,?,?,?,?,?,?) ON CONFLICT(account_id, external_id) DO UPDATE SET
                title = excluded.title, views = excluded.views, likes = excluded.likes, comments = excluded.comments", params![account, i.external_id, i.title, i.published_at, i.views, i.likes, i.comments])?;
            tx.execute("INSERT INTO item_snapshots VALUES (?,?,?,?,?,?)", params![account, i.external_id, now, i.views, i.likes, i.comments])?;
        }
        tx.commit()
    })())
}
pub fn get_items(account: i64) -> Vec<ContentItem> {
    let c = db();
    let r = c.prepare("SELECT external_id, title, published_at, views, likes, comments FROM items WHERE account_id = ? ORDER BY views DESC LIMIT 50").and_then(|mut s| s.query_map([account], |r|
        Ok(ContentItem { external_id: r.get(0)?, title: r.get(1)?, published_at: r.get(2)?, views: r.get(3)?, likes: r.get(4)?, comments: r.get(5)? }))?.collect());
    check("contents", r)
}

/* ---------- Per-account values ---------- */
pub fn get_meta(account: i64, key: &str) -> Option<String> { check("values", db().query_row("SELECT value FROM account_meta WHERE account_id = ? AND key = ?", params![account, key], |r| r.get(0)).optional()) }
pub fn set_meta(account: i64, key: &str, value: &str) {
    check("values", db().execute("INSERT INTO account_meta VALUES (?,?,?) ON CONFLICT(account_id, key) DO UPDATE SET value = excluded.value", params![account, key, value]));
}

/* ---------- Milestone events ---------- */
pub fn insert_event(e: &Map<String, Value>) -> i64 {
    let c = db();
    let r = c.execute("INSERT INTO milestone_events (account_id, metric, value, direction, ts, detail) VALUES (?,?,?,?,?,?)",
        params![e["accountId"].as_i64(), e["metric"].as_str(), e["threshold"].as_f64(), e["direction"].as_str(), e["ts"].as_i64(), Value::Object(e.clone()).to_string()]);
    check("milestone", r);
    c.last_insert_rowid()
}
pub fn list_events(limit: i64) -> Vec<Value> {
    let c = db();
    let r: rusqlite::Result<Vec<(i64, String)>> = c.prepare("SELECT id, detail FROM milestone_events WHERE detail IS NOT NULL ORDER BY ts DESC, id DESC LIMIT ?").and_then(|mut s| s.query_map([limit], |r| Ok((r.get(0)?, r.get(1)?)))?.collect());
    check("milestones", r).into_iter().filter_map(|(id, d)| { let mut v: Value = serde_json::from_str(&d).ok()?; v.as_object_mut()?.insert("id".into(), id.into()); Some(v) }).collect()
}

/* ---------- Export ---------- */
pub struct SnapshotRow { pub platform: String, pub account: String, pub metric: String, pub ts: f64, pub value: f64 }
pub fn all_snapshot_rows() -> Vec<SnapshotRow> {
    let c = db();
    let r = c.prepare("SELECT COALESCE('plugin:' || pa.plugin_id, a.platform), a.display_name, s.metric, s.ts, s.value
        FROM snapshots s JOIN accounts a ON a.id = s.account_id LEFT JOIN plugin_accounts pa ON pa.account_id = a.id ORDER BY 1, s.metric, s.ts")
        .and_then(|mut s| s.query_map([], |r| Ok(SnapshotRow { platform: r.get(0)?, account: r.get(1)?, metric: r.get(2)?, ts: real(r, 3)?, value: real(r, 4)? }))?.collect());
    check("export", r)
}

/* ---------- Plugins ---------- */
#[derive(Clone, Debug)]
pub struct PluginRow { pub id: String, pub manifest: String, pub script: String, pub enabled: bool, pub installed_at: i64, pub failures: i64, pub last_error: Option<String> }
#[derive(Clone, Debug)]
pub struct PluginAccountRow { pub account_id: i64, pub plugin_id: String, pub inputs: String, pub display_name: String, pub external_id: String, pub created_at: i64, pub last_sync_at: Option<i64>, pub last_error: Option<String> }

fn plugin_row(r: &Row) -> rusqlite::Result<PluginRow> {
    Ok(PluginRow { id: r.get("id")?, manifest: r.get("manifest")?, script: r.get("script")?, enabled: r.get::<_, i64>("enabled")? != 0, installed_at: r.get("installed_at")?, failures: r.get("failures")?, last_error: r.get("last_error")? })
}
pub fn get_plugin(id: &str) -> Option<PluginRow> { check("plugin", db().query_row("SELECT * FROM plugins WHERE id = ?", [id], plugin_row).optional()) }
pub fn list_plugins() -> Vec<PluginRow> {
    let c = db();
    let r = c.prepare("SELECT * FROM plugins ORDER BY installed_at").and_then(|mut s| s.query_map([], plugin_row)?.collect());
    check("plugins", r)
}
/// Installs or updates a plugin; its accounts, keys and storage are kept.
pub fn upsert_plugin(id: &str, manifest: &str, script: &str, hash: &str) {
    check("plugin", db().execute("INSERT INTO plugins (id, manifest, script, enabled, installed_at, failures, last_error, hash) VALUES (?,?,?,1,?,0,NULL,?)
        ON CONFLICT(id) DO UPDATE SET manifest = excluded.manifest, script = excluded.script, hash = excluded.hash, enabled = 1, failures = 0, last_error = NULL", params![id, manifest, script, now_ms(), hash]));
}
/// Enabling a plugin also forgets its failures.
pub fn set_plugin_enabled(id: &str, on: bool) {
    let sql = if on { "UPDATE plugins SET enabled = 1, failures = 0, last_error = NULL WHERE id = ?" } else { "UPDATE plugins SET enabled = 0 WHERE id = ?" };
    check("plugin", db().execute(sql, [id]));
}
pub fn set_plugin_state(id: &str, failures: i64, last_error: Option<&str>, disable: bool) {
    check("plugin", db().execute("UPDATE plugins SET failures = ?, last_error = ?, enabled = CASE WHEN ? THEN 0 ELSE enabled END WHERE id = ?", params![failures, last_error, disable, id]));
}
/// Removes the plugin, its accounts (and their history) and its storage.
pub fn delete_plugin(id: &str) {
    let mut c = db();
    check("plugin", (|| {
        let tx = c.transaction()?;
        tx.execute("DELETE FROM accounts WHERE id IN (SELECT account_id FROM plugin_accounts WHERE plugin_id = ?)", [id])?;
        tx.execute("DELETE FROM plugins WHERE id = ?", [id])?;
        tx.commit()
    })())
}
pub fn set_plugin_account_inputs(account: i64, inputs: &Map<String, Value>) {
    check("account", db().execute("UPDATE plugin_accounts SET inputs = ? WHERE account_id = ?", params![Value::Object(inputs.clone()).to_string(), account]));
}
/// Attaches an existing account (and all its history) to a plugin.
pub fn convert_to_plugin_account(account: i64, plugin: &str, inputs: &Value) {
    let mut c = db();
    check("account", (|| {
        let tx = c.transaction()?;
        tx.execute("UPDATE accounts SET platform = 'plugin', input = '' WHERE id = ?", [account])?;
        tx.execute("INSERT OR REPLACE INTO plugin_accounts (account_id, plugin_id, inputs) VALUES (?,?,?)", params![account, plugin, inputs.to_string()])?;
        tx.execute("DELETE FROM legend_stats WHERE account_id = ?", [account])?;
        tx.execute("DELETE FROM account_meta WHERE account_id = ? AND key = 'tier'", [account])?;
        tx.commit()
    })())
}
pub fn insert_plugin_account(plugin: &str, display_name: &str, external_id: &str, inputs: &Map<String, Value>) -> i64 {
    let mut c = db();
    check("account", (|| {
        let tx = c.transaction()?;
        tx.execute("INSERT INTO accounts (platform, input, display_name, external_id, avatar, demo, created_at) VALUES ('plugin', '', ?, ?, NULL, 0, ?)", params![display_name, external_id, now_ms()])?;
        let id = tx.last_insert_rowid();
        tx.execute("INSERT INTO plugin_accounts (account_id, plugin_id, inputs) VALUES (?,?,?)", params![id, plugin, Value::Object(inputs.clone()).to_string()])?;
        tx.commit()?;
        Ok(id)
    })())
}
const PA_SELECT: &str = "SELECT pa.account_id, pa.plugin_id, pa.inputs, a.display_name, a.external_id, a.created_at, a.last_sync_at, a.last_error FROM plugin_accounts pa JOIN accounts a ON a.id = pa.account_id";
fn plugin_account(r: &Row) -> rusqlite::Result<PluginAccountRow> {
    Ok(PluginAccountRow { account_id: r.get(0)?, plugin_id: r.get(1)?, inputs: r.get(2)?, display_name: r.get(3)?, external_id: r.get(4)?, created_at: r.get(5)?, last_sync_at: r.get(6)?, last_error: r.get(7)? })
}
pub fn list_plugin_accounts() -> Vec<PluginAccountRow> {
    let c = db();
    let r = c.prepare(&format!("{PA_SELECT} ORDER BY pa.account_id")).and_then(|mut s| s.query_map([], plugin_account)?.collect());
    check("accounts", r)
}
pub fn get_plugin_account(id: i64) -> Option<PluginAccountRow> { check("account", db().query_row(&format!("{PA_SELECT} WHERE pa.account_id = ?"), [id], plugin_account).optional()) }

/// All the storage of a plugin account (copied into the plugin process before a run).
pub fn plugin_storage(plugin: &str, account: i64) -> HashMap<String, String> {
    let c = db();
    let r: rusqlite::Result<Vec<(String, String)>> = c.prepare("SELECT key, value FROM plugin_storage WHERE plugin_id = ? AND account_id = ?").and_then(|mut s| s.query_map(params![plugin, account], |r| Ok((r.get(0)?, r.get(1)?)))?.collect());
    check("storage", r).into_iter().collect()
}
pub fn save_plugin_storage(plugin: &str, account: i64, changes: &HashMap<String, String>) {
    if changes.is_empty() { return }
    let mut c = db();
    check("storage", (|| {
        let tx = c.transaction()?;
        for (k, v) in changes { tx.execute("INSERT INTO plugin_storage VALUES (?,?,?,?) ON CONFLICT(plugin_id, account_id, key) DO UPDATE SET value = excluded.value", params![plugin, account, k, v])?; }
        tx.commit()
    })())
}

/* ---------- Plugin items ---------- */
/// `replace`: the list replaces the old one. `keep`: add or update by identifier, keeping the newest ones only.
pub fn save_plugin_items(account: i64, items: &[Item], mode: &str) {
    let mut c = db();
    check("items", (|| {
        let tx = c.transaction()?;
        if mode == "replace" { tx.execute("DELETE FROM plugin_items WHERE account_id = ?", [account])?; }
        {
            let mut up = tx.prepare("INSERT INTO plugin_items VALUES (?,?,?,?) ON CONFLICT(account_id, item_id) DO UPDATE SET ts = excluded.ts, data = excluded.data")?;
            for it in items { up.execute(params![account, it.id, sql_num(it.ts.unwrap_or(0.0)), it.json.to_string()])?; }
        }
        if mode == "keep" { tx.execute("DELETE FROM plugin_items WHERE account_id = ? AND item_id NOT IN (SELECT item_id FROM plugin_items WHERE account_id = ? ORDER BY ts DESC LIMIT ?)", params![account, account, MAX_STORED_ITEMS])?; }
        tx.commit()
    })())
}

/// What to list: `month` (YYYY-MM), `sort` ('ts', 'title' or a column key; items without a value go last), `query` with its
/// `scope` ('all': the whole item, detail included; 'title'; or a column key), `matches` (columns equal to a value),
/// `since` (items dated at or after this time). During a search, stats are computed on the `stats` columns.
#[derive(Clone, Debug)]
pub struct ItemQuery<'a> { pub offset: i64, pub limit: i64, pub month: Option<&'a str>, pub sort: &'a str, pub desc: bool, pub query: &'a str, pub scope: &'a str, pub stats: Vec<String>, pub matches: Vec<(String, String)>, pub since: f64 }
impl Default for ItemQuery<'_> {
    fn default() -> Self { ItemQuery { offset: 0, limit: 50, month: None, sort: "ts", desc: true, query: "", scope: "all", stats: vec![], matches: vec![], since: 0.0 } }
}

const MONTH: &str = "strftime('%Y-%m', ts / 1000, 'unixepoch', 'localtime')";

/// A page of items with the total, the months available and, during a search, the stats of the items found.
pub fn list_plugin_items(account: i64, q: &ItemQuery) -> Value {
    let mut filter = "account_id = ?".to_string();
    let mut args: Vec<Sql> = vec![account.into()];
    if let Some(m) = q.month { filter += &format!(" AND ts > 0 AND {MONTH} = ?"); args.push(m.to_string().into()) }
    for (k, v) in q.matches.iter().filter(|(k, _)| is_key(k)) {
        filter += " AND json_extract(data, ?) = ?";
        args.extend([format!("$.fields.{k}").into(), v.clone().into()]);
    }
    if q.since > 0.0 { filter += " AND ts >= ?"; args.push(sql_num(q.since)) }
    let target = match q.scope { "all" => "data", "title" => "json_extract(data, '$.title')", _ => "json_extract(data, ?)" };
    for word in q.query.split_whitespace().take(6) {
        filter += &format!(" AND {target} LIKE ? ESCAPE '\\'");
        if target == "json_extract(data, ?)" { args.push(format!("$.fields.{}", q.scope).into()) }
        let escaped: String = word.chars().flat_map(|c| if matches!(c, '\\' | '%' | '_') { vec!['\\', c] } else { vec![c] }).collect();
        args.push(format!("%{escaped}%").into());
    }
    let (expr, dir) = (if q.sort == "ts" { "ts" } else { "json_extract(data, ?)" }, if q.desc { "DESC" } else { "ASC" });
    let mut paged = args.clone();
    if q.sort != "ts" { let p: Sql = if q.sort == "title" { "$.title".to_string() } else { format!("$.fields.{}", q.sort) }.into(); paged.extend([p.clone(), p]) }
    paged.extend([q.limit.into(), q.offset.into()]);

    let c = db();
    let r: rusqlite::Result<Value> = (|| {
        let rows: Vec<String> = c.prepare_cached(&format!("SELECT data FROM plugin_items WHERE {filter} ORDER BY ({expr}) IS NULL, ({expr}) {dir}, ts DESC, item_id LIMIT ? OFFSET ?"))?
            .query_map(params_from_iter(paged), |r| r.get(0))?.collect::<Result<_, _>>()?;
        let total: i64 = c.query_row(&format!("SELECT COUNT(*) FROM plugin_items WHERE {filter}"), params_from_iter(&args), |r| r.get(0))?;
        let months: Vec<Value> = c.prepare_cached(&format!("SELECT {MONTH} AS month, COUNT(*) FROM plugin_items WHERE account_id = ? AND ts > 0 GROUP BY month ORDER BY month DESC"))?
            .query_map([account], |r| Ok(json!({ "month": r.get::<_, String>(0)?, "count": r.get::<_, i64>(1)? })))?.collect::<Result<_, _>>()?;
        let items: Vec<Value> = rows.iter().filter_map(|d| serde_json::from_str(d).ok()).collect();
        let mut out = json!({ "items": items, "total": total, "months": months });
        if !q.query.trim().is_empty() {
            let mut stats = vec![];
            for k in &q.stats { stats.extend(column_stat(&c, &filter, &args, k)?) }
            out["stats"] = stats.into();
        }
        Ok(out)
    })();
    r.unwrap_or_else(|e| { eprintln!("database, items: {e}"); json!({ "items": [], "total": 0, "months": [] }) })
}

/// Stats of a column over the filtered items: numbers (average, min, max, total), "m:ss" durations, or the most frequent values.
fn column_stat(c: &Connection, filter: &str, args: &[Sql], key: &str) -> rusqlite::Result<Option<Value>> {
    let mut a: Vec<Sql> = vec![format!("$.fields.{key}").into()];
    a.extend_from_slice(args);
    let inner = format!("(SELECT json_extract(data, ?) v FROM plugin_items WHERE {filter})");
    let (n, avg, min, max, sum) = c.query_row(&format!("SELECT COUNT(v), AVG(v), MIN(v), MAX(v), SUM(v) FROM {inner} WHERE typeof(v) IN ('integer', 'real')"), params_from_iter(&a), |r|
        Ok((r.get::<_, i64>(0)?, real(r, 1)?, real(r, 2)?, real(r, 3)?, real(r, 4)?)))?;
    if n > 0 { return Ok(Some(json!({ "key": key, "kind": "num", "n": n, "avg": js_num(avg), "min": js_num(min), "max": js_num(max), "sum": js_num(sum) }))) }
    let groups: Vec<(String, i64)> = c.prepare_cached(&format!("SELECT v, COUNT(*) n FROM {inner} WHERE typeof(v) = 'text' AND v NOT IN ('', '—') GROUP BY v ORDER BY n DESC LIMIT 5000"))?
        .query_map(params_from_iter(&a), |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<Result<_, _>>()?;
    if groups.is_empty() { return Ok(None) }
    let n: i64 = groups.iter().map(|g| g.1).sum();
    let seconds: Option<Vec<(f64, i64)>> = groups.iter().map(|(v, n)| duration(v).map(|s| (s, *n))).collect();
    if let Some(d) = seconds {
        let sum: f64 = d.iter().map(|(s, n)| s * *n as f64).sum();
        let (min, max) = d.iter().fold((f64::INFINITY, 0f64), |(a, b), (s, _)| (a.min(*s), b.max(*s)));
        return Ok(Some(json!({ "key": key, "kind": "dur", "n": n, "avg": js_num(sum / n as f64), "min": js_num(min), "max": js_num(max), "sum": js_num(sum) })))
    }
    let top: Vec<Value> = groups.iter().take(6).map(|(v, n)| json!({ "value": clip(v, 60), "n": n })).collect();
    Ok(Some(json!({ "key": key, "kind": "cat", "n": n, "top": top })))
}
/// "12:05" → 725 seconds.
fn duration(v: &str) -> Option<f64> {
    let (m, s) = v.split_once(':')?;
    let digits = |x: &str| x.bytes().all(|b| b.is_ascii_digit());
    ((1..=3).contains(&m.len()) && s.len() == 2 && digits(m) && digits(s)).then(|| m.parse::<f64>().unwrap_or(0.0) * 60.0 + s.parse::<f64>().unwrap_or(0.0))
}

/* ---------- Player bank ---------- */
/// Saves player records. Local records (read by a plugin on this PC) replace an older copy of the same row; imported ones
/// never overwrite what is already known. Returns how many rows were new.
pub fn save_player_records(source: &str, rows: &[PlayerRecord], origin: &str) -> i64 {
    let mut c = db();
    check("player bank", (|| {
        let tx = c.transaction()?;
        let mut added = 0;
        {
            let mut has = tx.prepare("SELECT 1 FROM player_bank WHERE source = ? AND player = ? AND game = ?")?;
            let mut st = tx.prepare(&format!("INSERT OR {} INTO player_bank (source, player, game, name, name_lc, ts, data, origin) VALUES (?, ?, ?, ?, ?, ?, ?, ?)", if origin == "local" { "REPLACE" } else { "IGNORE" }))?;
            for r in rows {
                if !has.exists(params![source, r.key, r.game])? { added += 1 }
                st.execute(params![source, r.key, r.game, r.name, r.name.to_lowercase(), r.ts.round() as i64, Value::Object(r.data.clone()).to_string(), origin])?;
            }
        }
        tx.commit()?;
        Ok(added)
    })())
}

/// Players whose current or former name contains the text, or whose key is exactly the text; most seen first.
pub fn search_players(query: &str, limit: i64) -> Vec<Value> {
    let q = query.trim();
    if q.is_empty() { return vec![] }
    let c = db();
    let r = c.prepare_cached("SELECT b.source, b.player, COUNT(*) AS games, MAX(b.ts) AS last,
          (SELECT name FROM player_bank n WHERE n.source = b.source AND n.player = b.player ORDER BY n.ts DESC LIMIT 1) AS name
        FROM player_bank b WHERE (b.source, b.player) IN (SELECT DISTINCT source, player FROM player_bank WHERE instr(name_lc, ?) > 0 OR player = ?)
        GROUP BY b.source, b.player ORDER BY games DESC LIMIT ?").and_then(|mut s| s.query_map(params![q.to_lowercase(), q, limit.clamp(1, 200)], |r|
            Ok(json!({ "source": r.get::<_, String>(0)?, "key": r.get::<_, String>(1)?, "name": r.get::<_, String>(4)?, "games": r.get::<_, i64>(2)?, "last": r.get::<_, i64>(3)? })))?.collect());
    check("player bank", r)
}

fn record(r: &Row) -> rusqlite::Result<Option<PlayerRecord>> {
    let data: String = r.get("data")?;
    Ok(serde_json::from_str(&data).ok().map(|data| PlayerRecord { key: r.get_unwrap("player"), game: r.get_unwrap("game"), name: r.get_unwrap("name"), ts: r.get_unwrap::<_, i64>("ts") as f64, data }))
}
/// A player's records, newest first.
pub fn player_records(source: &str, key: &str, limit: i64) -> Vec<PlayerRecord> {
    let c = db();
    let r: rusqlite::Result<Vec<Option<PlayerRecord>>> = c.prepare("SELECT player, game, name, ts, data FROM player_bank WHERE source = ? AND player = ? ORDER BY ts DESC LIMIT ?")
        .and_then(|mut s| s.query_map(params![source, key, limit], record)?.collect());
    check("player bank", r).into_iter().flatten().collect()
}
/// Every record of one origin (export), grouped by source.
pub fn bank_records_of(origin: &str) -> Vec<(String, Vec<PlayerRecord>)> {
    let c = db();
    let r: rusqlite::Result<Vec<(String, Option<PlayerRecord>)>> = c.prepare("SELECT source, player, game, name, ts, data FROM player_bank WHERE origin = ? ORDER BY source, ts")
        .and_then(|mut s| s.query_map([origin], |r| Ok((r.get("source")?, record(r)?)))?.collect());
    let mut out: Vec<(String, Vec<PlayerRecord>)> = vec![];
    for (source, rec) in check("player bank", r) {
        let Some(rec) = rec else { continue };
        match out.last_mut() { Some((s, l)) if *s == source => l.push(rec), _ => out.push((source, vec![rec])) }
    }
    out
}
pub fn bank_stats() -> Value {
    let c = db();
    let r: rusqlite::Result<Value> = (|| {
        let (rows, players, games) = c.query_row("SELECT COUNT(*), COUNT(DISTINCT source || char(0) || player), COUNT(DISTINCT game) FROM player_bank", [], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?)))?;
        let origins: Vec<Value> = c.prepare("SELECT origin, COUNT(*) FROM player_bank GROUP BY origin ORDER BY origin")?.query_map([], |r| Ok(json!({ "origin": r.get::<_, String>(0)?, "rows": r.get::<_, i64>(1)? })))?.collect::<Result<_, _>>()?;
        Ok(json!({ "rows": rows, "players": players, "games": games, "origins": origins }))
    })();
    r.unwrap_or_else(|_| json!({ "rows": 0, "players": 0, "games": 0, "origins": [] }))
}
/// Forgets every record of one origin (e.g. an imported file); local records are rebuilt by the plugins.
pub fn forget_bank_origin(origin: &str) -> usize { check("player bank", db().execute("DELETE FROM player_bank WHERE origin = ?", [origin])) }

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::plugins::format::sanitize_player_record;

    /// Tests share the single database of the process: each one takes this lock and starts from an empty one.
    static LOCK: Mutex<()> = Mutex::new(());
    pub struct TestDb { _lock: MutexGuard<'static, ()>, pub dir: std::path::PathBuf }
    impl Drop for TestDb { fn drop(&mut self) { close(); let _ = std::fs::remove_dir_all(&self.dir); } }
    pub fn fresh() -> TestDb {
        let lock = LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = crate::testing::temp_dir();
        crate::util::set_dirs(crate::util::Dirs { data: dir.clone(), documents: dir.join("Documents"), resources: dir.clone(),
            bundled_plugins: concat!(env!("CARGO_MANIFEST_DIR"), "/../examples").into(), packaged: false });
        init(&dir.join("wavedash.sqlite")).unwrap();
        TestDb { _lock: lock, dir }
    }
    fn ts(local: &str) -> i64 { use chrono::TimeZone; chrono::Local.from_local_datetime(&chrono::NaiveDateTime::parse_from_str(local, "%Y-%m-%dT%H:%M").unwrap()).unwrap().timestamp_millis() }
    fn item(id: &str, date: &str, fields: Value, title: &str) -> Item {
        let t = ts(date);
        Item { id: id.into(), ts: Some(t as f64), json: json!({ "id": id, "title": title, "ts": t, "fields": fields }) }
    }
    fn ids(v: &Value) -> Vec<&str> { v["items"].as_array().unwrap().iter().map(|i| i["id"].as_str().unwrap()).collect() }
    fn account() -> i64 { upsert_plugin("test.plugin", "{}", "", "h"); insert_plugin_account("test.plugin", "Account", "ext", &Map::new()) }

    #[test]
    fn items_sorting_search_and_stats() {
        let _t = fresh();
        let acc = account();
        save_plugin_items(acc, &[item("1", "2026-09-01T12:00", json!({ "mode": "2v2", "dur": "3:10", "kos": 3 }), "Game 1"), item("2", "2026-10-02T12:00", json!({ "mode": "1v1", "dur": "2:50", "kos": 1 }), "Game 2")], "keep");
        save_plugin_items(acc, &[item("2", "2026-10-02T12:00", json!({ "mode": "1v1", "dur": "2:50", "kos": 5 }), "Game 2"), item("3", "2026-10-05T12:00", json!({ "mode": "2v2", "dur": "4:00", "kos": 2 }), "100%_vrai")], "keep");
        let l = |q: ItemQuery| list_plugin_items(acc, &q);
        let p = l(ItemQuery::default());
        assert_eq!((p["total"].as_i64(), ids(&p)), (Some(3), vec!["3", "2", "1"]));
        assert_eq!(p["items"][1]["fields"]["kos"], 5);
        assert_eq!(p["months"], json!([{ "month": "2026-10", "count": 2 }, { "month": "2026-09", "count": 1 }]));
        assert!(p.get("stats").is_none());

        assert_eq!(ids(&l(ItemQuery { sort: "kos", desc: false, ..Default::default() })), ["3", "1", "2"]);
        assert_eq!(ids(&l(ItemQuery { sort: "title", ..Default::default() })), ["2", "1", "3"]);
        assert_eq!(ids(&l(ItemQuery { month: Some("2026-09"), ..Default::default() })), ["1"]);
        assert_eq!(ids(&l(ItemQuery { offset: 1, limit: 1, ..Default::default() })), ["2"]);
        assert_eq!(ids(&l(ItemQuery { sort: "nothing", ..Default::default() })).len(), 3);

        assert_eq!(ids(&l(ItemQuery { query: "2v2", ..Default::default() })), ["3", "1"]);
        assert_eq!(ids(&l(ItemQuery { query: "100%", ..Default::default() })), ["3"]);
        for (q, n) in [("%", 1), ("_", 1), ("'; DROP TABLE plugin_items; --", 0)] { assert_eq!(l(ItemQuery { query: q, ..Default::default() })["total"], n, "{q}") }
        assert_eq!(ids(&l(ItemQuery { query: "Game", scope: "title", ..Default::default() })), ["2", "1"]);
        assert_eq!(ids(&l(ItemQuery { query: "1v1", scope: "mode", ..Default::default() })), ["2"]);
        assert_eq!(ids(&l(ItemQuery { matches: vec![("mode".into(), "2v2".into())], since: ts("2026-10-01T00:00") as f64, ..Default::default() })), ["3"]);
        let st = l(ItemQuery { query: "v", stats: vec!["kos".into(), "dur".into(), "mode".into()], ..Default::default() })["stats"].clone();
        assert_eq!(st[0], json!({ "key": "kos", "kind": "num", "n": 3, "avg": 10.0 / 3.0, "min": 2, "max": 5, "sum": 10 }));
        assert_eq!((&st[1]["kind"], &st[1]["sum"]), (&json!("dur"), &json!(600)));
        assert_eq!(st[2]["top"], json!([{ "value": "2v2", "n": 2 }, { "value": "1v1", "n": 1 }]));
    }
    #[test]
    fn history_given_by_a_plugin_is_authoritative_from_its_first_point() {
        let _t = fresh();
        let acc = account();
        let n = |v: f64| HashMap::from([("n".to_string(), v)]);
        insert_snapshots(acc, &n(1.0), ts("2026-08-01T00:00"));
        insert_snapshots(acc, &n(99.0), ts("2026-10-01T00:00"));
        let p = |d: &str, v: f64| HistoryPoint { ts: ts(d) as f64, metrics: vec![("n".into(), v)] };
        insert_history(acc, &[p("2026-09-01T00:00", 5.0), p("2026-09-15T00:00", 7.0)], ts("2026-10-10T00:00"));
        assert_eq!(get_series(acc, "n", 0.0).iter().map(|p| p.1).collect::<Vec<_>>(), [1.0, 5.0, 7.0]);
        assert_eq!(get_latest(acc)["n"], 7.0);
        assert_eq!(value_at(acc, "n", ts("2026-09-02T00:00")), Some(5.0));
    }
    #[test]
    fn deleting_an_account_removes_everything_and_settings_have_defaults() {
        let _t = fresh();
        let acc = account();
        save_plugin_storage("test.plugin", acc, &HashMap::from([("k".into(), "v".into())]));
        set_meta(acc, "backlog", "3");
        assert_eq!(plugin_storage("test.plugin", acc)["k"], "v");
        delete_account(acc);
        assert!(plugin_storage("test.plugin", acc).is_empty());
        assert_eq!(get_meta(acc, "backlog"), None);
        assert!(!has_setting("lang"));
        assert_eq!(get_settings()["seeThroughMaximized"], true);
        let patch = json!({ "seeThroughMaximized": false }).as_object().unwrap().clone();
        assert_eq!(set_settings(&patch)["seeThroughMaximized"], false);
    }
    #[test]
    fn bank_one_row_per_player_and_game_search_by_former_names_and_key() {
        let _t = fresh();
        let t0 = 1_767_225_600_000i64;
        let rec = |k: &str, n: &str, g: &str, t: i64| sanitize_player_record(&json!({ "key": k, "name": n, "game": g, "ts": t, "data": { "L": 3 } }), now_ms()).unwrap();
        let local = [rec("p42", "OldName", "gA", t0), rec("p42", "NewName", "gB", t0 + 1000), rec("p7", "Other", "gA", t0)];
        assert_eq!(save_player_records("wavedash.x", &local, "local"), 3);
        assert_eq!(save_player_records("wavedash.x", &local, "local"), 0);
        let f = search_players("oldna", 50);
        assert_eq!((f.len(), &f[0]["key"], &f[0]["name"], &f[0]["games"]), (1, &json!("p42"), &json!("NewName"), &json!(2)));
        assert_eq!(search_players("p7", 50)[0]["name"], "Other");
        assert_eq!(player_records("wavedash.x", "p42", 10).iter().map(|r| r.game.as_str()).collect::<Vec<_>>(), ["gB", "gA"]);
        assert_eq!(bank_stats(), json!({ "rows": 3, "players": 2, "games": 2, "origins": [{ "origin": "local", "rows": 3 }] }));
    }
}
