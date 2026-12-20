//! Settings: defaults, and validation of what comes from a file (theme, configuration backup). The interface owns the
//! exact types (`src/shared/types.ts`); the core keeps them as JSON, like the database does.
use crate::labels::{is_lang, METRICS};
use crate::milestones::rule_key;
use crate::plugins::format::is_plugin_id;
use crate::util::{clip, js_num, len16};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::sync::LazyLock;

pub type Settings = Map<String, Value>;

pub fn defaults() -> &'static Settings {
    static D: LazyLock<Settings> = LazyLock::new(|| {
        let v = json!({
            "theme": "dark", "lang": "en", "refreshMinutes": 30, "chartTypes": {}, "scrapingEnabled": false,
            "startWithWindows": false, "closeToTray": true, "autoUpdate": true,
            "glassEnabled": true, "glass": 70, "glassOpacity": 50, "glassSaturation": 120, "nativeMaterial": "acrylic", "seeThroughMaximized": true,
            "bgMode": "default", "bgColor": "#101010", "bgColor2": "#2a2a2a", "bgAngle": 160, "bgBlur": 8, "bgDim": 35, "ambient": true,
            "accentEnabled": false, "accentColor": "#8ab4ff", "chartPalette": "multi",
            "radius": 18, "density": "comfortable", "uiScale": 100, "fontFamily": "inter", "animations": 60,
            "bgImage": null, "navOrder": ["overview", "goals", "youtube"], "navHidden": [], "navLabels": {}, "pluginNotices": {}, "themePresets": {},
            "notificationsEnabled": true, "notifyRank": true, "notifySound": true, "notifySoundKind": "chime", "notifyVolume": 60,
            "notifyCelebration": true, "notifyTemplates": {}, "milestoneRules": {}
        });
        match v { Value::Object(m) => m, _ => unreachable!() }
    });
    &D
}

/// Typed reads of a settings map, falling back to the default value.
pub trait Read {
    fn text(&self, k: &str) -> &str;
    fn flag(&self, k: &str) -> bool;
    fn number(&self, k: &str) -> f64;
    fn object(&self, k: &str) -> Option<&Map<String, Value>>;
}
impl Read for Settings {
    fn text(&self, k: &str) -> &str { self.get(k).and_then(Value::as_str).or_else(|| defaults().get(k).and_then(Value::as_str)).unwrap_or("") }
    fn flag(&self, k: &str) -> bool { self.get(k).and_then(Value::as_bool).or_else(|| defaults().get(k).and_then(Value::as_bool)).unwrap_or(false) }
    fn number(&self, k: &str) -> f64 { self.get(k).and_then(Value::as_f64).or_else(|| defaults().get(k).and_then(Value::as_f64)).unwrap_or(0.0) }
    fn object(&self, k: &str) -> Option<&Map<String, Value>> { self.get(k).and_then(Value::as_object) }
}

/* ---------- Theme: an imported file is never accepted as is, each value is checked ---------- */
enum Spec { Bool, Num(f64, f64), Enum(&'static [&'static str]), Color }
const THEME_SPEC: [(&str, Spec); 21] = [
    ("theme", Spec::Enum(&["dark", "light"])), ("glassEnabled", Spec::Bool), ("glass", Spec::Num(0.0, 100.0)), ("glassOpacity", Spec::Num(0.0, 100.0)),
    ("glassSaturation", Spec::Num(100.0, 200.0)), ("nativeMaterial", Spec::Enum(&["none", "mica", "acrylic"])),
    ("bgMode", Spec::Enum(&["default", "solid", "gradient", "image"])), ("bgColor", Spec::Color), ("bgColor2", Spec::Color),
    ("bgAngle", Spec::Num(0.0, 360.0)), ("bgBlur", Spec::Num(0.0, 30.0)), ("bgDim", Spec::Num(0.0, 80.0)), ("ambient", Spec::Bool),
    ("accentEnabled", Spec::Bool), ("accentColor", Spec::Color), ("chartPalette", Spec::Enum(&["mono", "accent", "multi"])),
    ("radius", Spec::Num(0.0, 28.0)), ("density", Spec::Enum(&["compact", "comfortable", "spacious"])), ("uiScale", Spec::Num(85.0, 130.0)),
    ("fontFamily", Spec::Enum(&["inter", "system", "serif", "mono"])), ("animations", Spec::Num(0.0, 100.0)),
];

/// Keeps only known keys, with values of the right type and within bounds.
pub fn sanitize_theme(raw: &Value) -> Settings {
    static COLOR: LazyLock<Regex> = LazyLock::new(|| Regex::new("^#[0-9a-fA-F]{6}$").unwrap());
    let mut out = Settings::new();
    let Some(src) = raw.as_object() else { return out };
    for (k, spec) in &THEME_SPEC {
        let Some(v) = src.get(*k) else { continue };
        let ok = match spec {
            Spec::Bool => v.is_boolean().then(|| v.clone()),
            Spec::Num(a, b) => num(Some(v), *a, *b).map(js_num),
            Spec::Enum(l) => v.as_str().filter(|s| l.contains(s)).map(Value::from),
            Spec::Color => v.as_str().filter(|s| COLOR.is_match(s)).map(Value::from),
        };
        if let Some(x) = ok { out.insert((*k).into(), x); }
    }
    // The background image is a local file: it does not travel with a theme.
    if out.get("bgMode").and_then(Value::as_str) == Some("image") { out.insert("bgMode".into(), "default".into()); }
    out
}

fn default_theme() -> Settings { THEME_SPEC.iter().map(|(k, _)| (k.to_string(), defaults()[*k].clone())).collect() }

/* ---------- Configuration backup: settings, milestones, texts, presets. Never API keys or accounts ---------- */
const NAV_IDS: [&str; 5] = ["overview", "goals", "studio", "players", "youtube"];
const CHARTS: [&str; 5] = ["line", "area", "bar", "pie", "radar"];

fn num(v: Option<&Value>, min: f64, max: f64) -> Option<f64> { v.and_then(Value::as_f64).filter(|x| x.is_finite()).map(|x| x.clamp(min, max)) }

fn sanitize_rule(raw: &Value) -> Option<Value> {
    let r = raw.as_object()?;
    let increment = num(r.get("increment"), 0.0, 1e9)?;
    let (enabled, sequence, down) = (r.get("enabled")?.as_bool()?, r.get("sequence")?.as_bool()?, r.get("notifyDown")?.as_bool()?);
    let custom: Vec<Value> = r.get("custom")?.as_array()?.iter().filter_map(|x| num(Some(x), 0.0, 1e12)).take(50).map(js_num).collect();
    Some(json!({ "enabled": enabled, "sequence": sequence, "increment": js_num(increment.round()), "custom": custom, "notifyDown": down }))
}

/// Keeps only known settings, of the right type and within bounds.
pub fn sanitize_backup(raw: &Value) -> Settings {
    static PLUGIN_RULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^plugin:[a-z0-9][a-z0-9._-]{2,63}\.[a-z][a-z0-9_]{0,31}$").unwrap());
    let Some(s) = raw.as_object() else { return Settings::new() };
    let mut out = sanitize_theme(raw);
    if let Some(l) = s.get("lang").and_then(Value::as_str).filter(|l| is_lang(l)) { out.insert("lang".into(), l.into()); }
    if let Some(n) = num(s.get("refreshMinutes"), 5.0, 1440.0) { out.insert("refreshMinutes".into(), js_num(n.round())); }
    for k in ["seeThroughMaximized", "scrapingEnabled", "startWithWindows", "closeToTray", "autoUpdate", "notificationsEnabled", "notifyRank", "notifySound", "notifyCelebration"] {
        if let Some(b) = s.get(k).and_then(Value::as_bool) { out.insert(k.into(), b.into()); }
    }
    if let Some(k) = s.get("notifySoundKind").and_then(Value::as_str).filter(|k| ["chime", "pulse", "bell"].contains(k)) { out.insert("notifySoundKind".into(), k.into()); }
    if let Some(v) = num(s.get("notifyVolume"), 0.0, 100.0) { out.insert("notifyVolume".into(), js_num(v)); }

    let filtered = |k: &str, keep: &dyn Fn(&str, &Value) -> Option<Value>| -> Option<Value> {
        s.get(k).and_then(Value::as_object).map(|m| Value::Object(m.iter().filter_map(|(k, v)| keep(k, v).map(|v| (k.clone(), v))).collect()))
    };
    let mut put = |k: &str, v: Option<Value>| { if let Some(v) = v { out.insert(k.into(), v); } };
    put("chartTypes", filtered("chartTypes", &|k, v| (len16(k) <= 60 && v.as_str().is_some_and(|x| CHARTS.contains(&x))).then(|| v.clone())));
    put("notifyTemplates", filtered("notifyTemplates", &|k, v| if ["up", "down", "rankUp", "rankDown"].contains(&k) { v.as_str().map(|x| clip(x, 200).into()) } else { None }));
    // Platform rules, and plugin metric rules ("plugin:<id>.<metric>").
    put("milestoneRules", filtered("milestoneRules", &|k, v| if METRICS.iter().any(|m| rule_key("youtube", m) == k) || PLUGIN_RULE.is_match(k) { sanitize_rule(v) } else { None }));
    for k in ["navOrder", "navHidden"] {
        put(k, s.get(k).and_then(Value::as_array).map(|a| Value::Array(a.iter().filter(|x| x.as_str().is_some_and(|x| NAV_IDS.contains(&x) && (k == "navOrder" || x != "overview"))).cloned().collect())));
    }
    // Plugin tabs belong to this install: only the base tabs travel.
    put("navLabels", filtered("navLabels", &|k, v| if NAV_IDS.contains(&k) { v.as_str().map(str::trim).filter(|x| !x.is_empty()).map(|x| clip(x, 40).into()) } else { None }));
    put("pluginNotices", filtered("pluginNotices", &|k, v| (is_plugin_id(k) && v.is_boolean()).then(|| v.clone())));
    if let Some(m) = s.get("themePresets").and_then(Value::as_object) {
        let presets: Settings = m.iter().take(30).filter(|(n, _)| *n != "__proto__").map(|(n, v)| {
            let mut t = default_theme();
            t.extend(sanitize_theme(v));
            (clip(n, 40), Value::Object(t))
        }).collect();
        out.insert("themePresets".into(), Value::Object(presets));
    }
    out
}

/// Keys saved in a backup (everything except the local background image).
const BACKUP_KEYS: [&str; 42] = [
    "theme", "glassEnabled", "glass", "glassOpacity", "glassSaturation", "nativeMaterial", "seeThroughMaximized", "bgMode", "bgColor", "bgColor2", "bgAngle", "bgBlur", "bgDim", "ambient",
    "accentEnabled", "accentColor", "chartPalette", "radius", "density", "uiScale", "fontFamily", "animations",
    "lang", "refreshMinutes", "chartTypes", "scrapingEnabled", "startWithWindows", "closeToTray", "autoUpdate",
    "notificationsEnabled", "notifyRank", "notifySound", "notifySoundKind", "notifyVolume", "notifyCelebration", "notifyTemplates", "milestoneRules",
    "navOrder", "navHidden", "navLabels", "pluginNotices", "themePresets",
];
pub fn backup_of(s: &Settings) -> Settings { BACKUP_KEYS.iter().filter_map(|k| s.get(*k).map(|v| (k.to_string(), v.clone()))).collect() }

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_values_are_checked() {
        let t = sanitize_theme(&json!({ "theme": "dark", "glass": 500, "bgColor": "red", "accentColor": "#12aB34", "bgMode": "image", "evil": 1, "ambient": "yes" }));
        assert_eq!(Value::Object(t), json!({ "theme": "dark", "glass": 100, "bgMode": "default", "accentColor": "#12aB34" }));
    }
    #[test]
    fn backup_round_trip_and_rejections() {
        let all = Value::Object(backup_of(defaults()));
        let back = sanitize_backup(&all);
        for (k, v) in all.as_object().unwrap() { assert_eq!(back.get(k), Some(v), "{k}") }
        let b = sanitize_backup(&json!({ "lang": "xx", "refreshMinutes": 1, "navHidden": ["overview", "goals", "plugin:x"], "navLabels": { "goals": "  Targets ", "x": "y" },
            "milestoneRules": { "youtube.views": { "enabled": true, "sequence": false, "increment": 10.4, "custom": [5, "x", -3], "notifyDown": false },
                "plugin:a.b-c.elo": { "enabled": true, "sequence": false, "increment": 100, "custom": [], "notifyDown": true }, "evil": { "enabled": true }, "youtube.likes": { "enabled": 1 } },
            "themePresets": { "Mine": { "theme": "light", "glass": -5 } }, "pluginNotices": { "wavedash.x": false, "NO": true }, "secret": "x" }));
        assert_eq!(b.get("lang"), None);
        assert_eq!(b["refreshMinutes"], json!(5));
        assert_eq!(b["navHidden"], json!(["goals"]));
        assert_eq!(b["navLabels"], json!({ "goals": "Targets" }));
        assert_eq!(b["milestoneRules"]["youtube.views"], json!({ "enabled": true, "sequence": false, "increment": 10, "custom": [5, 0], "notifyDown": false }));
        assert_eq!(b["milestoneRules"].as_object().unwrap().len(), 2);
        assert_eq!(b["themePresets"]["Mine"]["theme"], "light");
        assert_eq!(b["themePresets"]["Mine"]["glass"], 0);
        assert_eq!(b["themePresets"]["Mine"]["radius"], 18);
        assert_eq!(b["pluginNotices"], json!({ "wavedash.x": false }));
        assert_eq!(b.get("secret"), None);
    }
}
