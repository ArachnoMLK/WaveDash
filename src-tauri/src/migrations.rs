//! Startup migrations from older versions.
use crate::db;
use crate::labels::{detect_lang, modernize_template};
use crate::plugins::manager::{self, MAX_FAILURES};
use crate::secrets;
use crate::settings::Read;
use serde_json::{json, Map, Value};

const PLUGIN: &str = "wavedash.brawlhalla-api";
const OLD_SECRET: &str = "brawlhalla.apiKey";

fn patch(k: &str, v: Value) { let mut m = Map::new(); m.insert(k.into(), v); db::set_settings(&m); }

/// 1.6.0: the interface follows the Windows language on first launch (it used to default to French). Saved once, so the
/// user's own choice in Settings is kept afterwards. Notification texts move to the English variable names.
pub fn language_defaults(system: &[String]) {
    if !db::has_setting("lang") { patch("lang", detect_lang(system).into()) }
    let s = db::get_settings();
    let old = s.object("notifyTemplates").cloned().unwrap_or_default();
    let new: Map<String, Value> = old.iter().map(|(k, v)| (k.clone(), v.as_str().map(|t| modernize_template(t).into()).unwrap_or_else(|| v.clone()))).collect();
    if new != old { patch("notifyTemplates", new.into()) }
}

/// 1.7.1: compute time used to be measured in wall-clock time, so a busy PC could disable a plugin after 5 timeouts.
/// Plugins disabled that way are enabled again (a plugin that really runs too long is disabled again after 5 failures).
pub fn enable_timed_out_plugins() {
    for p in db::list_plugins() {
        if !p.enabled && p.failures >= MAX_FAILURES && p.last_error.as_deref().is_some_and(|e| e.starts_with("timeout: ")) { db::set_plugin_enabled(&p.id, true) }
    }
}

/// 1.1.0: the built-in Instagram and TikTok platforms, which could only hold demo accounts, are removed.
pub fn remove_social_placeholders() {
    for a in db::list_accounts() { if a.platform == "instagram" || a.platform == "tiktok" { db::delete_account(a.id) } }
}

/// 1.0.1: the built-in Brawlhalla (API key) becomes the "Brawlhalla (official API)" plugin. A demo account is removed; a
/// real account is attached to the plugin, keeping its history, key and milestones. Returns the accounts to refresh.
pub fn builtin_brawlhalla() -> Vec<i64> {
    let (demo, real): (Vec<_>, Vec<_>) = db::list_accounts().into_iter().filter(|a| a.platform == "brawlhalla").partition(|a| a.demo);
    for a in demo { db::delete_account(a.id) }
    if real.is_empty() { move_secret(); return vec![] }
    // Same network access as the old integration (api.brawlhalla.com only): the bundled plugin is installed automatically.
    if db::get_plugin(PLUGIN).is_none() && !manager::install_bundled(PLUGIN) { eprintln!("Brawlhalla migration: plugin not found"); return vec![] }
    move_secret();

    let s = db::get_settings();
    let mut rules: Map<String, Value> = s.object("milestoneRules").into_iter().flatten()
        .map(|(k, v)| (k.strip_prefix("brawlhalla.").map(|m| format!("plugin:{PLUGIN}.{m}")).unwrap_or_else(|| k.clone()), v.clone())).collect();
    // Previous ELO behaviour: a milestone every 100 points, in both directions.
    for m in ["elo_1v1", "elo_2v2"] {
        rules.entry(format!("plugin:{PLUGIN}.{m}")).or_insert_with(|| json!({ "enabled": true, "sequence": false, "increment": 100, "custom": [], "notifyDown": true }));
    }
    patch("milestoneRules", rules.into());
    real.iter().map(|a| { db::convert_to_plugin_account(a.id, PLUGIN, &json!({ "player": a.input })); a.id }).collect()
}

fn move_secret() {
    if !secrets::has(OLD_SECRET) { return }
    let new = format!("plugin:{PLUGIN}:apiKey");
    if let Some(k) = secrets::get(OLD_SECRET).filter(|_| !secrets::has(&new)) { let _ = secrets::set(&new, &k); }
    secrets::delete(OLD_SECRET);
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn brawlhalla_accounts_become_plugin_accounts() {
        let _t = db::tests::fresh();
        db::insert_account("brawlhalla", "1", "Demo", "demo", None, true);
        let a = db::insert_account("brawlhalla", "42", "Real", "42", None, false).unwrap();
        db::insert_account("tiktok", "x", "T", "x", None, true);
        db::insert_snapshots(a.id, &std::collections::HashMap::from([("elo_1v1".to_string(), 1500.0)]), 1000);
        secrets::set(OLD_SECRET, "k").unwrap();
        patch("milestoneRules", json!({ "brawlhalla.elo_1v1": { "enabled": false, "sequence": false, "increment": 50, "custom": [], "notifyDown": true } }));
        assert_eq!(builtin_brawlhalla(), [a.id]);
        remove_social_placeholders();
        assert!(db::list_accounts().is_empty());
        let p = db::get_plugin_account(a.id).unwrap();
        assert_eq!((p.plugin_id.as_str(), p.inputs.as_str()), (PLUGIN, "{\"player\":\"42\"}"));
        assert_eq!(db::get_latest(a.id)["elo_1v1"], 1500.0);
        assert_eq!(secrets::get("plugin:wavedash.brawlhalla-api:apiKey").as_deref(), Some("k"));
        assert!(!secrets::has(OLD_SECRET));
        let r = db::get_settings()["milestoneRules"].clone();
        assert_eq!((&r["plugin:wavedash.brawlhalla-api.elo_1v1"]["increment"], &r["plugin:wavedash.brawlhalla-api.elo_2v2"]["increment"]), (&json!(50), &json!(100)));
        assert!(builtin_brawlhalla().is_empty());
    }
    #[test]
    fn timed_out_plugins_are_enabled_again() {
        let _t = db::tests::fresh();
        for (id, e) in [("a.timeout", "timeout: x"), ("b.script", "script: x")] { db::upsert_plugin(id, "{}", "", "h"); db::set_plugin_state(id, 5, Some(e), true) }
        enable_timed_out_plugins();
        assert!(db::get_plugin("a.timeout").unwrap().enabled && !db::get_plugin("b.script").unwrap().enabled);
    }
    #[test]
    fn language_is_chosen_once() {
        let _t = db::tests::fresh();
        language_defaults(&["de-AT".into()]);
        language_defaults(&["fr-FR".into()]);
        assert_eq!(db::get_settings()["lang"], "de");
    }
}
