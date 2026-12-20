//! Built-in platform: YouTube Data API v3 (free API key), public statistics only, about 4 units per refresh out of
//! 10,000 a day. Also the simulated data of the demo mode, which lets you try the whole interface without an API key.
//! Error codes are translated by the interface (i18n key `err.<code>`).
use crate::db::ContentItem;
use crate::util::{now_ms, DAY_MS};
use crate::{http, secrets};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;
use url::Url;

pub type Metrics = HashMap<String, f64>;
pub struct Resolved { pub external_id: String, pub name: String, pub avatar: Option<String> }
pub struct Stats { pub metrics: Metrics, pub items: Vec<ContentItem> }
type Res<T> = Result<T, &'static str>;

const BASE: &str = "https://www.googleapis.com/youtube/v3/";

fn get_json(path: &str, params: &[(&str, &str)]) -> Res<Value> {
    let key = secrets::get("youtube.apiKey").ok_or("missing_key")?;
    let url = Url::parse_with_params(&format!("{BASE}{path}"), params.iter().copied().chain([("key", key.as_str())])).map_err(|_| "invalid_input")?;
    let r = http::get(url.as_str(), Duration::from_secs(30)).map_err(|_| "network")?;
    match r.status().as_u16() {
        200..=299 => r.json().map_err(|_| "api"),
        404 => Err("not_found"), 429 => Err("rate_limit"), 401 | 403 => Err("missing_key"), _ => Err("api"),
    }
}

/// Extracts a usable identifier from a link, an @handle or a channel ID: (API parameter, value).
fn parse_input(raw: &str) -> Res<(&'static str, String)> {
    let s = raw.trim();
    let word = |x: &str| x.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if s.strip_prefix("UC").is_some_and(|r| r.len() >= 20 && word(r)) { return Ok(("id", s.into())) }
    if s.starts_with('@') { return Ok(("forHandle", s.into())) }
    let u = Url::parse(&if s.starts_with("http") { s.to_string() } else { format!("https://{s}") }).map_err(|_| "invalid_input")?;
    let parts: Vec<&str> = u.path().split('/').filter(|p| !p.is_empty()).collect();
    match parts[..] {
        [h, ..] if h.starts_with('@') => Ok(("forHandle", h.into())),
        ["channel", id, ..] => Ok(("id", id.into())),
        ["user", name, ..] => Ok(("forUsername", name.into())),
        ["c", name, ..] => Ok(("forHandle", format!("@{name}"))),
        _ => Err("invalid_input"),
    }
}

/// Turns what the user entered (link, @handle, ID) into an identified account.
pub fn resolve(platform: &str, input: &str) -> Res<Resolved> {
    if platform != "youtube" { return Err("unsupported") }
    let (param, value) = parse_input(input)?;
    let data = get_json("channels", &[("part", "snippet"), (param, &value)])?;
    let ch = data["items"].get(0).ok_or("not_found")?;
    let id = ch["id"].as_str().ok_or("not_found")?;
    Ok(Resolved { external_id: id.into(), name: ch["snippet"]["title"].as_str().unwrap_or(id).into(), avatar: ch["snippet"]["thumbnails"]["default"]["url"].as_str().map(String::from) })
}

/// Fetches the current statistics.
pub fn fetch(platform: &str, channel: &str) -> Res<Stats> {
    if platform != "youtube" { return Err("unsupported") }
    let data = get_json("channels", &[("part", "statistics,contentDetails"), ("id", channel)])?;
    let ch = data["items"].get(0).filter(|c| c["statistics"].is_object()).ok_or("not_found")?;
    // The API writes its counters as text.
    let n = |v: &Value| v.as_str().and_then(|s| s.parse::<f64>().ok()).unwrap_or(0.0);
    let mut metrics: Metrics = [("subscribers", "subscriberCount"), ("views", "viewCount"), ("videos", "videoCount")].iter().map(|(m, k)| (m.to_string(), n(&ch["statistics"][k]))).collect();

    // Likes and comments: sum over the last 50 videos (the API gives no channel total).
    let mut items = vec![];
    if let Some(uploads) = ch["contentDetails"]["relatedPlaylists"]["uploads"].as_str() {
        let list = get_json("playlistItems", &[("part", "contentDetails"), ("maxResults", "50"), ("playlistId", uploads)])?;
        let ids: Vec<&str> = list["items"].as_array().into_iter().flatten().filter_map(|i| i["contentDetails"]["videoId"].as_str()).collect();
        if !ids.is_empty() {
            let videos = get_json("videos", &[("part", "snippet,statistics"), ("id", &ids.join(","))])?;
            for v in videos["items"].as_array().into_iter().flatten() {
                let st = |k: &str| n(&v["statistics"][k]) as i64;
                items.push(ContentItem {
                    external_id: v["id"].as_str().unwrap_or("").into(), title: v["snippet"]["title"].as_str().unwrap_or("").into(),
                    published_at: v["snippet"]["publishedAt"].as_str().and_then(|d| chrono::DateTime::parse_from_rfc3339(d).ok()).map(|d| d.timestamp_millis()).unwrap_or(0),
                    views: st("viewCount"), likes: st("likeCount"), comments: st("commentCount"),
                });
            }
        }
    }
    metrics.insert("likes".into(), items.iter().map(|i| i.likes as f64).sum());
    metrics.insert("comments".into(), items.iter().map(|i| i.comments as f64).sum());
    Ok(Stats { metrics, items })
}

/* ---------- Demo mode ---------- */
/// Deterministic pseudo-random numbers between 0 and 1 (mulberry32).
fn rng(seed: i64) -> impl FnMut() -> f64 {
    let mut s = seed as u32;
    move || {
        s = s.wrapping_add(0x6d2b_79f5);
        let mut t = (s ^ (s >> 15)).wrapping_mul(1 | s);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        (t ^ (t >> 14)) as f64 / 4_294_967_296.0
    }
}
const DEMO: [(&str, f64); 5] = [("subscribers", 1840.0), ("views", 96_400.0), ("likes", 5200.0), ("comments", 410.0), ("videos", 42.0)];

/// Next values: small random change from the last known value.
fn demo_metrics(last: &Metrics, seed: i64) -> Metrics {
    let mut r = rng(seed);
    DEMO.iter().map(|(k, base)| { let p = last.get(*k).copied().unwrap_or(*base); (k.to_string(), (p + p * 0.0015 * r() + r() * 3.0).round()) }).collect()
}
pub fn demo(last: &Metrics) -> Stats {
    let (now, mut r) = (now_ms(), rng(now_ms()));
    let items = (1..=12).map(|i| {
        let views = (500.0 + r() * 14_000.0).round();
        let likes = (views * (0.03 + r() * 0.05)).round() as i64;
        ContentItem { external_id: format!("demo{}", i - 1), title: format!("Demo video {i}"), published_at: now - i * 6 * DAY_MS, views: views as i64, likes, comments: (views * 0.004 * r()).round() as i64 }
    }).collect();
    Stats { metrics: demo_metrics(last, now), items }
}
/// Simulated history over 30 days, so the charts are not empty; `salt` makes each demo account different.
pub fn demo_history(salt: i64) -> Vec<(i64, Metrics)> {
    let scale = 0.4 + (salt % 160) as f64 / 50.0;
    let mut last: Metrics = DEMO.iter().map(|(k, v)| (k.to_string(), v * 0.9 * scale)).collect();
    let start = now_ms() - 30 * DAY_MS;
    (0..30).map(|d| {
        // Daily change made stronger, for readable curves.
        let next = demo_metrics(&last, 1000 + d + salt);
        last = next.iter().map(|(k, v)| { let p = last[k]; (k.clone(), (p + (v - p) * 18.0).round()) }).collect();
        (start + d * DAY_MS, last.clone())
    }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn channel_links() {
        let id = "UCabcdefghijklmnopqrstuv";
        for (i, p, v) in [(id, "id", id), ("@Name", "forHandle", "@Name"), ("youtube.com/@Name/videos", "forHandle", "@Name"), ("https://www.youtube.com/channel/UCx", "id", "UCx"),
            ("https://youtube.com/user/bob", "forUsername", "bob"), ("https://youtube.com/c/bob", "forHandle", "@bob")] { assert_eq!(parse_input(i), Ok((p, v.to_string()))) }
        assert!(parse_input("hello").is_err() && parse_input("").is_err());
    }
    #[test]
    fn demo_random_sequence_is_the_same_as_before() {
        // Values of the JavaScript version for seed 1000.
        let mut r = rng(1000);
        let (a, b) = (r(), r());
        assert!((a - JS_1000.0).abs() < 1e-12 && (b - JS_1000.1).abs() < 1e-12, "{a} {b}");
        assert_eq!(demo_history(3).len(), 30);
    }
    const JS_1000: (f64, f64) = (0.7951949068810791, 0.8276879135519266);
}
