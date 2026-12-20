//! Data export (CSV, JSON, PDF report) and configuration backup / restore (no keys or accounts).
use crate::db;
use crate::labels::{self, fmt_date, fmt_num};
use crate::settings::{self, Read, Settings};
use crate::util::{self, iso, js_num, now_ms, APP_VERSION, DAY_MS};
use crate::{dialogs, pdf, plugins::manager};
use serde_json::{json, Map, Value};
use std::fs;

/// Day of the file names, in UTC.
fn stamp() -> String { iso(now_ms())[..10].to_string() }

/// Escapes a CSV field; also neutralizes formula starts (=, +, -, @) read by spreadsheets.
fn csv_field(s: &str) -> String {
    let s = if s.starts_with(['=', '+', '-', '@', '\t', '\r']) { format!("'{s}") } else { s.to_string() };
    if s.contains([',', '"', '\n', '\r']) { format!("\"{}\"", s.replace('"', "\"\"")) } else { s }
}
fn csv() -> String {
    let mut out = String::from("\u{feff}platform,account,metric,timestamp,value\r\n");      // BOM: correct accents in Excel
    for r in db::all_snapshot_rows() { out += &format!("{},{},{},{},{}\r\n", csv_field(&r.platform), csv_field(&r.account), csv_field(&r.metric), iso(r.ts as i64), js_num(r.value)) }
    out
}

fn series<'a>(account: i64, metrics: impl Iterator<Item = &'a str>) -> Map<String, Value> {
    metrics.filter_map(|m| {
        let pts = db::get_series(account, m, 0.0);
        (!pts.is_empty()).then(|| (m.to_string(), pts.iter().map(|(t, v)| json!([js_num(*t), js_num(*v)])).collect()))
    }).collect()
}
fn json_export() -> String {
    let accounts: Vec<Value> = db::list_accounts().iter().map(|a| json!({
        "platform": a.platform, "displayName": a.display_name, "externalId": a.external_id, "demo": a.demo, "metrics": series(a.id, labels::METRICS.into_iter()), "items": db::get_items(a.id)
    })).collect();
    // Plugin accounts: series of the metrics declared in the plugin manifest.
    let plugin_accounts: Vec<Value> = db::list_plugin_accounts().iter().map(|a| {
        let metrics = db::get_plugin(&a.plugin_id).and_then(|r| manager::load_manifest(&r).ok()).map(|m| m.metrics).unwrap_or_default();
        json!({ "plugin": a.plugin_id, "displayName": a.display_name, "metrics": series(a.account_id, metrics.iter().map(|m| m.key.as_str())) })
    }).collect();
    let v = json!({ "wavedashExport": 1, "appVersion": APP_VERSION, "exportedAt": iso(now_ms()), "accounts": accounts, "pluginAccounts": plugin_accounts, "events": db::list_events(500) });
    serde_json::to_string_pretty(&v).unwrap_or_default()
}

/* ---------- PDF report: a plain HTML page, printed by WebView2 ---------- */
fn esc(s: &str) -> String { s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\'', "&#39;") }

fn sparkline(points: &[(f64, f64)]) -> String {
    if points.len() < 2 { return String::new() }
    let p: Vec<(f64, f64)> = points.iter().copied().step_by((points.len() / 80).max(1)).collect();
    let range = |f: fn(&(f64, f64)) -> f64| { let (a, b) = p.iter().map(f).fold((f64::MAX, f64::MIN), |(a, b), x| (a.min(x), b.max(x))); (a, if b > a { b - a } else { 1.0 }) };
    let ((x0, w), (y0, h)) = (range(|q| q.0), range(|q| q.1));
    let pts: Vec<String> = p.iter().map(|q| format!("{:.1},{:.1}", (q.0 - x0) / w * 120.0, 22.0 - (q.1 - y0) / h * 20.0)).collect();
    format!(r##"<svg width="120" height="24" viewBox="0 0 120 24"><polyline points="{}" fill="none" stroke="#333" stroke-width="1.4"/></svg>"##, pts.join(" "))
}

fn report_html(s: &Settings) -> String {
    let (lang, now) = (s.text("lang"), now_ms());
    let l = labels::report(lang);
    let gain = |id: i64, m: &str, days: i64, cur: f64| match db::value_at(id, m, now - days * DAY_MS) {
        None => "—".to_string(),
        Some(v) => { let d = cur - v; format!("{}{}", if d > 0.0 { "+" } else if d < 0.0 { "−" } else { "" }, fmt_num(d.abs(), lang)) }
    };
    let mut body = String::new();
    for a in db::list_accounts() {
        let demo = if a.demo { format!(" <small>({})</small>", l.demo) } else { String::new() };
        body += &format!("<h2>{} · {}{demo}</h2><table><tr><th>{}</th><th>{}</th><th>{}</th><th>{}</th><th>{}</th></tr>", esc(labels::platform_name(&a.platform)), esc(&a.display_name), l.stat, l.now, l.d7, l.d30, l.trend);
        for m in labels::METRICS {
            let Some(cur) = db::value_at(a.id, m, now) else { continue };
            body += &format!("<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>", esc(labels::metric_name(lang, m)), fmt_num(cur, lang), gain(a.id, m, 7, cur), gain(a.id, m, 30, cur),
                sparkline(&db::get_series(a.id, m, (now - 30 * DAY_MS) as f64)));
        }
        body += "</table>";
    }
    if body.is_empty() { body = format!("<p>{}</p>", l.none) }
    let events: String = db::list_events(15).iter().map(|e| format!("<li>{} {} <small>{}</small></li>", if e["direction"] == "up" { '▲' } else { '▼' }, esc(e["message"].as_str().unwrap_or("")), fmt_date(e["ts"].as_i64().unwrap_or(0), lang))).collect();
    if !events.is_empty() { body += &format!("<h2>{}</h2><ul>{events}</ul>", l.events) }
    format!(r#"<!doctype html><html><head><meta charset="utf-8"><style>
    body{{font-family:'Segoe UI',Arial,sans-serif;color:#111;margin:0;font-size:12px}}
    h1{{font-size:22px;margin:0 0 4px}}h2{{font-size:15px;margin:22px 0 6px;border-bottom:1px solid #bbb;padding-bottom:4px}}small{{color:#666;font-weight:400}}
    table{{width:100%;border-collapse:collapse}}th,td{{text-align:left;padding:5px 6px;border-bottom:1px solid #e3e3e3}}th{{color:#555;font-weight:600}}
    ul{{padding-left:16px}}li{{margin:3px 0}}
  </style></head><body><h1>{}</h1><div style="color:#666">{} · v{APP_VERSION}</div>{body}</body></html>"#, l.title, fmt_date(now, lang))
}

/// Asks where to save, then writes the export.
pub fn data(format: &str) -> Value {
    if !["csv", "json", "pdf"].contains(&format) { return json!({ "ok": false }) }
    let Some(p) = dialogs::save(&format!("wavedash-{}.{format}", stamp()), &format.to_uppercase(), format) else { return json!({ "ok": false }) };
    let r = match format {
        "csv" => fs::write(&p, csv()).map_err(|e| e.to_string()),
        "json" => fs::write(&p, json_export()).map_err(|e| e.to_string()),
        _ => pdf::write(report_html(&db::get_settings()), &p),
    };
    match r { Ok(()) => json!({ "ok": true }), Err(e) => { eprintln!("export: {e}"); json!({ "ok": false, "error": "write" }) } }
}

/* ---------- Backup ---------- */
fn backup_json(s: &Settings) -> String { serde_json::to_string_pretty(&json!({ "wavedashBackup": 1, "appVersion": APP_VERSION, "settings": settings::backup_of(s) })).unwrap_or_default() }
fn parse_backup(text: &str) -> Option<Settings> {
    let v: Value = serde_json::from_str(text.trim_start_matches('\u{feff}')).ok()?;
    (v["wavedashBackup"] == 1).then(|| settings::sanitize_backup(&v["settings"]))
}
pub fn save_backup() -> Result<bool, String> {
    let Some(p) = dialogs::save(&format!("wavedash-config-{}.wdbackup", stamp()), "WaveDash backup", "wdbackup") else { return Ok(false) };
    fs::write(p, backup_json(&db::get_settings())).map(|_| true).map_err(|e| e.to_string())
}
/// `None`: cancelled; `Some(None)`: not a valid backup.
pub fn read_backup() -> Option<Option<Settings>> {
    let p = dialogs::open("WaveDash backup", &["wdbackup"])?;
    Some(util::read_small(&p, 500_000).and_then(|t| parse_backup(&t)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::fresh;

    #[test]
    fn exports_hold_the_data_and_neutralize_formulas() {
        let _t = fresh();
        let a = db::insert_account("youtube", "@x", "=cmd|\"x\",1", "UC1", None, false).unwrap();
        db::insert_snapshots(a.id, &std::collections::HashMap::from([("views".to_string(), 1234.0)]), now_ms() - 1000);
        let c = csv();
        assert!(c.starts_with("\u{feff}platform,account,metric,timestamp,value\r\n") && c.contains("youtube,\"'=cmd|\"\"x\"\",1\",views,") && c.ends_with(",1234\r\n"), "{c}");
        let j: Value = serde_json::from_str(&json_export()).unwrap();
        assert_eq!(j["accounts"][0]["metrics"]["views"][0][1], 1234);
        let mut s = db::get_settings();
        s.insert("lang".into(), "fr".into());
        let h = report_html(&s);
        assert!(h.contains("Rapport WaveDash") && h.contains("=cmd|&quot;x&quot;,1") && h.contains("1\u{202f}234"), "{h}");
    }
    #[test]
    fn backup_round_trip() {
        let _t = fresh();
        let s = db::get_settings();
        assert_eq!(parse_backup(&backup_json(&s)).unwrap().get("lang"), s.get("lang"));
        assert!(parse_backup("{}").is_none() && parse_backup("x").is_none());
    }
}
