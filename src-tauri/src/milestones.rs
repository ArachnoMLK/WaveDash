//! Milestones: threshold values (same rules as `src/shared/milestones.ts`, used by the interface for the goals), detection of
//! the milestones crossed up and down, notifications sent by plugins.
use crate::labels::{default_template, fmt_num, metric_name, platform_name, render_template, sample_account, METRICS};
use crate::plugins::format::{loc, Manifest, Metric, Notice};
use crate::settings::{Read, Settings};
use crate::util::{js_num, now_ms};
use crate::{db, events};
use serde_json::{json, Map, Value};
use std::collections::HashMap;

#[derive(Clone, Debug, PartialEq)]
pub struct Rule { pub enabled: bool, pub sequence: bool, pub increment: f64, pub custom: Vec<f64>, pub notify_down: bool }
impl Rule {
    /// A saved rule replaces the default one field by field.
    fn with(mut self, saved: Option<&Value>) -> Rule {
        let Some(s) = saved.and_then(Value::as_object) else { return self };
        let b = |k: &str, d: bool| s.get(k).and_then(Value::as_bool).unwrap_or(d);
        self.enabled = b("enabled", self.enabled);
        self.sequence = b("sequence", self.sequence);
        self.notify_down = b("notifyDown", self.notify_down);
        self.increment = s.get("increment").and_then(Value::as_f64).unwrap_or(self.increment);
        if let Some(c) = s.get("custom").and_then(Value::as_array) { self.custom = c.iter().filter_map(Value::as_f64).collect() }
        self
    }
}

pub fn rule_key(platform: &str, metric: &str) -> String { format!("{platform}.{metric}") }
pub fn plugin_rule_key(plugin: &str, metric: &str) -> String { format!("plugin:{plugin}.{metric}") }

/// Rule of a built-in statistic: sequence 10-20-50… for the main counters by default.
pub fn platform_rule(s: &Settings, platform: &str, metric: &str) -> Rule {
    Rule { enabled: ["subscribers", "views", "likes"].contains(&metric), sequence: true, increment: 0.0, custom: vec![], notify_down: false }
        .with(s.object("milestoneRules").and_then(|r| r.get(&rule_key(platform, metric))))
}
/// Rule of a plugin metric: the one offered by the manifest, otherwise the sequence on the main metric only.
pub fn plugin_rule(s: &Settings, plugin: &str, x: &Metric) -> Rule {
    let d = match &x.milestone {
        Some(m) => Rule { enabled: m.enabled.unwrap_or(true), sequence: m.increment.is_none(), increment: m.increment.unwrap_or(0) as f64, custom: vec![], notify_down: m.notify_down.unwrap_or(false) },
        None => Rule { enabled: x.primary && x.format == "number", sequence: true, increment: 0.0, custom: vec![], notify_down: false },
    };
    d.with(s.object("milestoneRules").and_then(|r| r.get(&plugin_rule_key(plugin, &x.key))))
}

/// 10, 20, 50, 100, 200, 500… up to 5 × 10^15.
fn sequence() -> impl Iterator<Item = f64> { (1..=15).flat_map(|k| [1.0, 2.0, 5.0].map(|m| m * 10f64.powi(k))) }

/// Smallest milestone strictly greater than v.
pub fn next_threshold(r: &Rule, v: f64) -> Option<f64> {
    let mut c: Vec<f64> = r.custom.iter().copied().filter(|x| *x > v).collect();
    if r.sequence { c.extend(sequence().find(|t| *t > v)) }
    if r.increment > 0.0 { c.push(((v / r.increment).floor() + 1.0) * r.increment) }
    c.into_iter().reduce(f64::min)
}
/// Largest milestone less than or equal to v.
pub fn prev_threshold(r: &Rule, v: f64) -> Option<f64> {
    let mut c: Vec<f64> = r.custom.iter().copied().filter(|x| *x <= v).collect();
    if r.sequence { c.extend(sequence().take_while(|t| *t <= v).last()) }
    if r.increment > 0.0 { let i = (v / r.increment).floor() * r.increment; if i > 0.0 { c.push(i) } }
    c.into_iter().reduce(f64::max)
}
/// Milestone crossed upwards between `from` and `to` (the closest to `to`).
pub fn crossed_up(r: &Rule, from: f64, to: f64) -> Option<f64> { if to <= from { None } else { prev_threshold(r, to).filter(|p| *p > from) } }
/// Milestone crossed downwards between `from` and `to` (the closest to `to`).
pub fn crossed_down(r: &Rule, from: f64, to: f64) -> Option<f64> { if to >= from { None } else { next_threshold(r, to).filter(|n| *n <= from) } }

fn crossing(r: &Rule, from: Option<f64>, to: Option<f64>) -> Option<(f64, &'static str, f64, f64)> {
    let (from, to) = (from?, to?);
    if !r.enabled || from == to { return None }
    crossed_up(r, from, to).map(|t| (t, "up", from, to)).or_else(|| if r.notify_down { crossed_down(r, from, to).map(|t| (t, "down", from, to)) } else { None })
}

/// Final message: custom text if any, otherwise the default text of the language.
fn message(s: &Settings, dir: &str, platform: &str, account: &str, stat: &str, threshold: f64, from: f64, to: f64) -> String {
    let lang = s.text("lang");
    let custom = s.object("notifyTemplates").and_then(|t| t.get(dir)).and_then(Value::as_str).map(str::trim).filter(|t| !t.is_empty());
    render_template(custom.unwrap_or_else(|| default_template(lang, dir)), &HashMap::from([
        ("platform", platform.to_string()), ("stat", stat.to_string()), ("value", fmt_num(to, lang)), ("threshold", fmt_num(threshold, lang)),
        ("previous", fmt_num(from, lang)), ("account", account.to_string()), ("rank", String::new()), ("oldRank", String::new()),
    ]))
}

/// Windows notification (silent: the interface plays the chosen sound) and event for the interface (sound, celebration).
fn deliver(s: &Settings, e: &Value) {
    if !s.flag("notificationsEnabled") { return }
    let t = |k: &str| e[k].as_str().unwrap_or("");
    let source = if t("platform") == "plugin" { e["source"].as_str().unwrap_or("Plugin") } else { platform_name(t("platform")) };
    let title = format!("WaveDash · {source}{}", if e["demo"] == true { " (demo)" } else { "" });
    events::notify(&title, t("message"), true);
    events::emit("milestone:fired", e.clone());
}

/// Saves the event (everything but the id goes in the detail column), then shows it.
fn record(s: &Settings, e: Map<String, Value>) {
    let id = db::insert_event(&e);
    let mut e = e;
    e.insert("id".into(), id.into());
    deliver(s, &Value::Object(e));
}

/// Compares the previous values of a built-in account with the new ones. Call BEFORE saving the new reading.
/// The very first reading of an account triggers nothing (nothing to compare).
pub fn process_refresh(a: &db::Account, prev: &HashMap<String, f64>, next: &HashMap<String, f64>) {
    if prev.is_empty() { return }
    let s = db::get_settings();
    for metric in METRICS {
        let rule = platform_rule(&s, &a.platform, metric);
        let Some((threshold, dir, from, to)) = crossing(&rule, prev.get(metric).copied(), next.get(metric).copied()) else { continue };
        let msg = message(&s, dir, platform_name(&a.platform), &a.display_name, metric_name(s.text("lang"), metric), threshold, from, to);
        record(&s, obj(json!({ "accountId": a.id, "platform": a.platform, "account": a.display_name, "metric": metric, "threshold": js_num(threshold), "previous": js_num(from),
            "value": js_num(to), "direction": dir, "ts": now_ms(), "demo": a.demo, "message": msg })));
    }
}

/// Same for a plugin account: by default on the main metric if it is a number; a rule saved in the settings replaces it.
pub fn process_plugin_refresh(account_id: i64, account: &str, m: &Manifest, prev: &HashMap<String, f64>, next: &[(String, f64)]) {
    if prev.is_empty() { return }
    let s = db::get_settings();
    for x in m.metrics.iter().filter(|x| x.format == "number" || x.format == "percent") {
        let to = next.iter().find(|(k, _)| *k == x.key).map(|(_, v)| *v);
        let Some((threshold, dir, from, to)) = crossing(&plugin_rule(&s, &m.id, x), prev.get(&x.key).copied(), to) else { continue };
        let label = loc(&x.label, s.text("lang"));
        let msg = message(&s, dir, &m.name, account, &label, threshold, from, to);
        record(&s, obj(json!({ "accountId": account_id, "platform": "plugin", "source": m.name, "account": account, "metric": x.key, "label": label, "threshold": js_num(threshold),
            "previous": js_num(from), "value": js_num(to), "direction": dir, "ts": now_ms(), "demo": false, "message": msg })));
    }
}

/// Notifications sent by a plugin (e.g. new rank): each `id` is sent only once per account; the "Plugin notifications"
/// setting can turn them off. Recorded in the history like milestones.
pub fn process_plugin_notices(account_id: i64, account: &str, m: &Manifest, notices: &[Notice]) {
    if notices.is_empty() { return }
    let seen: Vec<String> = db::get_meta(account_id, "notices").and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default();
    let fresh: Vec<&Notice> = notices.iter().filter(|n| !seen.contains(&n.id)).collect();
    if fresh.is_empty() { return }
    let mut all = seen;
    all.extend(fresh.iter().map(|n| n.id.clone()));
    let from = all.len().saturating_sub(200);
    db::set_meta(account_id, "notices", &serde_json::to_string(&all[from..]).unwrap_or_default());
    let s = db::get_settings();
    if s.object("pluginNotices").and_then(|p| p.get(&m.id)) == Some(&Value::Bool(false)) { return }
    for n in fresh {
        record(&s, obj(json!({ "accountId": account_id, "platform": "plugin", "source": m.name, "account": account, "metric": "notice", "threshold": 0, "previous": 0, "value": 0,
            "direction": n.direction, "ts": now_ms(), "toRank": n.title, "message": n.text, "demo": false })));
    }
}

/// Test notification (not recorded in the history), shown even if notifications are turned off.
pub fn fire_test() {
    let mut s = db::get_settings();
    s.insert("notificationsEnabled".into(), true.into());
    let lang = s.text("lang").to_string();
    let account = sample_account(&lang);
    let msg = message(&s, "up", "YouTube", account, metric_name(&lang, "subscribers"), 1000.0, 998.0, 1002.0);
    deliver(&s, &json!({ "id": 0, "accountId": 0, "platform": "youtube", "account": account, "metric": "subscribers", "threshold": 1000, "previous": 998, "value": 1002,
        "direction": "up", "ts": now_ms(), "demo": true, "message": msg }));
}

fn obj(v: Value) -> Map<String, Value> { match v { Value::Object(m) => m, _ => Map::new() } }

#[cfg(test)]
mod tests {
    use super::*;
    fn rule(sequence: bool, increment: f64, custom: &[f64]) -> Rule { Rule { enabled: true, sequence, increment, custom: custom.to_vec(), notify_down: true } }
    #[test]
    fn thresholds() {
        let seq = rule(true, 0.0, &[]);
        assert_eq!(next_threshold(&seq, 0.0), Some(10.0));
        assert_eq!(next_threshold(&seq, 10.0), Some(20.0));
        assert_eq!(next_threshold(&seq, 1234.0), Some(2000.0));
        assert_eq!(prev_threshold(&seq, 9.0), None);
        assert_eq!(prev_threshold(&seq, 1234.0), Some(1000.0));
        let inc = rule(false, 100.0, &[1550.0]);
        assert_eq!(next_threshold(&inc, 1500.0), Some(1550.0));
        assert_eq!(next_threshold(&inc, 1550.0), Some(1600.0));
        assert_eq!(prev_threshold(&inc, 99.0), None);
        assert_eq!(next_threshold(&rule(false, 0.0, &[]), 5.0), None);
    }
    #[test]
    fn crossings() {
        let inc = rule(false, 100.0, &[]);
        assert_eq!(crossed_up(&inc, 1480.0, 1720.0), Some(1700.0));
        assert_eq!(crossed_up(&inc, 1500.0, 1510.0), None);
        assert_eq!(crossed_up(&inc, 1499.0, 1500.0), Some(1500.0));
        assert_eq!(crossed_down(&inc, 1720.0, 1480.0), Some(1500.0));
        assert_eq!(crossed_down(&inc, 1500.0, 1499.0), Some(1500.0));
        assert_eq!(crossed_down(&inc, 1480.0, 1410.0), None);
    }
    #[test]
    fn saved_rules_replace_the_default_field_by_field() {
        let mut s = Settings::new();
        s.insert("milestoneRules".into(), json!({ "youtube.views": { "increment": 50, "sequence": false } }));
        assert_eq!(platform_rule(&s, "youtube", "views"), Rule { enabled: true, sequence: false, increment: 50.0, custom: vec![], notify_down: false });
        assert!(!platform_rule(&s, "youtube", "videos").enabled);
    }
}
