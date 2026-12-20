//! Requests made by the application itself (catalog, providers, updates, Studio engine). Plugins have their own client.
use reqwest::blocking::{Client, Response};
use std::io::Read;
use std::sync::LazyLock;
use std::time::Duration;

static CLIENT: LazyLock<Client> = LazyLock::new(|| Client::builder().user_agent("WaveDash").connect_timeout(Duration::from_secs(15)).build().expect("HTTP client"));

pub fn get(url: &str, timeout: Duration) -> reqwest::Result<Response> { CLIENT.get(url).header("accept", "*/*").timeout(timeout).send() }

/// Error message with its cause, without the address.
pub fn explain(e: reqwest::Error) -> String {
    let e = e.without_url();
    let mut out = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(x) = src { out += &format!(": {x}"); src = x.source(); }
    out
}

/// Whole file in memory, at most `max` bytes.
pub fn download(url: &str, max: usize, timeout: Duration) -> Result<Vec<u8>, String> {
    let r = get(url, timeout).map_err(explain)?;
    if !r.status().is_success() { return Err(format!("HTTP {}", r.status().as_u16())) }
    let mut out = vec![];
    r.take(max as u64 + 1).read_to_end(&mut out).map_err(|e| e.to_string())?;
    if out.len() > max { return Err("file too large".into()) }
    Ok(out)
}
