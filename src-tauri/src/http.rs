//! Requests made by the application itself (catalog, providers, updates, Studio engine). Plugins have their own client.
use reqwest::blocking::{Client, Response};
use std::io::Read;
use std::sync::LazyLock;
use std::time::Duration;

static CLIENT: LazyLock<Client> = LazyLock::new(|| Client::builder().user_agent("WaveDash").connect_timeout(Duration::from_secs(15)).build().expect("HTTP client"));

pub fn get(url: &str, timeout: Duration) -> reqwest::Result<Response> { CLIENT.get(url).header("accept", "*/*").timeout(timeout).send() }

/// Whole file in memory, at most `max` bytes.
pub fn download(url: &str, max: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    let r = get(url, timeout).map_err(|e| e.without_url().to_string())?;
    if !r.status().is_success() { return Err(format!("HTTP {}", r.status().as_u16())) }
    let mut out = vec![];
    r.take(max as u64 + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() > max { return Err("file too large".into()) }
    Ok(out)
}
