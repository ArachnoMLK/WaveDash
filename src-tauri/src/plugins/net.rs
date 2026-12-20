//! HTTPS client reserved for plugins: only declared domains, never a local or private address,
//! redirects rechecked, size and duration capped. The IP address is checked when it is resolved for the connection
//! (not before), which prevents bypassing it through "DNS rebinding".
use crate::util::{clip, len16};
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, ACCEPT_ENCODING, USER_AGENT};
use reqwest::Url;
use serde::Serialize;
use serde_json::{Map, Value};
use std::io::Read;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

#[derive(Debug, PartialEq, Clone, Copy)]
pub enum Code { Blocked, Timeout, TooLarge, Network, BadRequest }
#[derive(Debug)]
pub struct NetError { pub code: Code, pub message: String }
fn err<T>(code: Code, message: impl Into<String>) -> Result<T, NetError> { Err(NetError { code, message: message.into() }) }

#[derive(Clone)]
pub struct NetConfig {
    pub allowed_hosts: Vec<String>, pub max_bytes: usize,
    /// Longest wait without receiving anything.
    pub idle: Duration, pub max_redirects: usize,
    /// Tests only: allows localhost and HTTP. Never enabled in production.
    pub allow_local: bool,
}
#[derive(Debug, Serialize)]
pub struct HttpResult { pub status: u16, pub ok: bool, pub headers: Map<String, Value>, pub text: String }

/// Network work of the plugin process.
pub static RUNTIME: LazyLock<tokio::runtime::Runtime> = LazyLock::new(|| tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("network runtime"));

/// Exact `example.com`, or `*.example.com` (all subdomains, not the bare domain).
pub fn host_allowed(host: &str, patterns: &[String]) -> bool {
    let h = host.to_lowercase();
    patterns.iter().any(|p| match p.strip_prefix('*') { Some(s) if s.starts_with('.') => h.len() > s.len() && h.ends_with(s), _ => h == *p })
}

fn in_v4(ip: Ipv4Addr, net: [u8; 4], bits: u32) -> bool { (u32::from(ip) ^ u32::from(Ipv4Addr::from(net))) >> (32 - bits) == 0 }
fn in_v6(ip: Ipv6Addr, net: &str, bits: u32) -> bool { (u128::from(ip) ^ u128::from(net.parse::<Ipv6Addr>().expect("prefix"))) >> (128 - bits) == 0 }

/// Local, private, reserved or broadcast address: forbidden for a plugin.
pub fn is_private_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => [([0, 0, 0, 0], 8), ([10, 0, 0, 0], 8), ([100, 64, 0, 0], 10), ([127, 0, 0, 0], 8), ([169, 254, 0, 0], 16), ([172, 16, 0, 0], 12), ([192, 0, 0, 0], 24),
            ([192, 168, 0, 0], 16), ([198, 18, 0, 0], 15), ([224, 0, 0, 0], 3)].iter().any(|(n, b)| in_v4(v, *n, *b)),
        // IPv6: loopback, private and link-local networks, multicast, documentation, and the prefixes that embed an IPv4
        // address (NAT64, 6to4, Teredo): they could lead to a local address. "Mapped" addresses are judged on their IPv4 part.
        IpAddr::V6(v) => match v.to_ipv4_mapped() {
            Some(m) => is_private_address(m.into()),
            None => [("::", 128), ("::1", 128), ("64:ff9b::", 96), ("64:ff9b:1::", 48), ("2001::", 32), ("2001:db8::", 32), ("2002::", 16), ("fc00::", 7), ("fe80::", 10), ("ff00::", 8)]
                .iter().any(|(n, b)| in_v6(v, n, *b)),
        },
    }
}

const FORBIDDEN: &str = "forbidden network address";
struct CheckedDns { allow_local: bool }
impl Resolve for CheckedDns {
    fn resolve(&self, name: Name) -> Resolving {
        let local = self.allow_local;
        Box::pin(async move {
            let ok: Vec<SocketAddr> = tokio::net::lookup_host((name.as_str(), 0)).await?.filter(|a| local || !is_private_address(a.ip())).collect();
            if ok.is_empty() { return Err(FORBIDDEN.into()) }
            Ok(Box::new(ok.into_iter()) as Addrs)
        })
    }
}
fn client(cfg: &NetConfig) -> reqwest::Result<reqwest::Client> {
    reqwest::Client::builder().no_proxy().redirect(reqwest::redirect::Policy::none()).dns_resolver(Arc::new(CheckedDns { allow_local: cfg.allow_local }))
        .connect_timeout(cfg.idle).read_timeout(cfg.idle).pool_max_idle_per_host(0).build()
}

fn map_error(e: reqwest::Error) -> NetError {
    if e.is_timeout() { return NetError { code: Code::Timeout, message: "timed out".into() } }
    let mut last: &dyn std::error::Error = &e;
    while let Some(s) = last.source() { last = s }
    let text = last.to_string();
    if text.contains(FORBIDDEN) { return NetError { code: Code::Blocked, message: FORBIDDEN.into() } }
    NetError { code: Code::Network, message: clip(&text, 120) }
}

const DROPPED_HEADERS: [&str; 6] = ["host", "content-length", "connection", "transfer-encoding", "upgrade", "expect"];
const SECRET_HEADERS: [&str; 3] = ["authorization", "cookie", "proxy-authorization"];
/// Text of a header, one byte per character as on the wire.
fn latin1(s: &str) -> Option<Vec<u8>> { s.chars().map(|c| u8::try_from(c as u32).ok()).collect() }

async fn once(c: &reqwest::Client, url: &Url, method: &str, headers: &[(String, String)], body: Option<&str>, cfg: &NetConfig) -> Result<(u16, Map<String, Value>, Vec<u8>), NetError> {
    let bad = || NetError { code: Code::Network, message: "invalid header".into() };
    let mut h = HeaderMap::new();
    h.insert(USER_AGENT, HeaderValue::from_static("WaveDash-plugin"));
    h.insert(ACCEPT_ENCODING, HeaderValue::from_static("gzip, deflate, br"));
    for (k, v) in headers {
        let k = k.to_lowercase();
        if DROPPED_HEADERS.contains(&k.as_str()) { continue }
        let value = latin1(&clip(v, 2000)).and_then(|b| HeaderValue::from_bytes(&b).ok()).ok_or_else(bad)?;
        h.insert(HeaderName::from_bytes(k.as_bytes()).map_err(|_| bad())?, value);
    }
    let mut req = c.request(reqwest::Method::from_bytes(method.as_bytes()).map_err(|_| bad())?, url.clone()).headers(h);
    if let Some(b) = body.filter(|_| method != "GET" && method != "HEAD") { req = req.body(b.to_string()) }
    let mut res = req.send().await.map_err(map_error)?;
    let mut out = Map::new();
    for (k, v) in res.headers() {
        let text: String = v.as_bytes().iter().map(|b| *b as char).collect();
        match out.get_mut(k.as_str()) { Some(Value::String(s)) => { s.push_str(", "); s.push_str(&text) } _ => { out.insert(k.as_str().into(), text.into()); } }
    }
    let mut data = vec![];
    while let Some(c) = res.chunk().await.map_err(map_error)? {
        if data.len() + c.len() > cfg.max_bytes { return err(Code::TooLarge, "response too large") }
        data.extend_from_slice(&c);
    }
    Ok((res.status().as_u16(), out, data))
}

fn decode(body: Vec<u8>, encoding: &str, max: usize) -> Result<String, NetError> {
    fn read(r: impl Read, max: usize) -> Option<Vec<u8>> { let mut v = vec![]; r.take(max as u64 + 1).read_to_end(&mut v).ok()?; (v.len() <= max).then_some(v) }
    let raw = match encoding.to_lowercase().as_str() {
        _ if body.is_empty() => Some(body),
        "gzip" => read(flate2::read::MultiGzDecoder::new(&body[..]), max),
        "deflate" => read(flate2::read::ZlibDecoder::new(&body[..]), max),
        "br" => read(brotli::Decompressor::new(&body[..], 4096), max),
        _ => Some(body),
    };
    match raw { Some(r) => Ok(String::from_utf8_lossy(&r).into_owned()), None => err(Code::TooLarge, "unreadable or too large response") }
}

/// `options`: { method?, headers?, body? } as given by the plugin.
pub async fn http_request(url: &str, options: &Value, cfg: &NetConfig) -> Result<HttpResult, NetError> {
    let Ok(mut url) = Url::parse(url) else { return err(Code::BadRequest, "invalid URL") };
    let mut method = match options.get("method") { None | Some(Value::Null) => "GET".to_string(), Some(Value::String(m)) => m.to_uppercase(), _ => return err(Code::BadRequest, "invalid method") };
    if !(3..=7).contains(&method.len()) || !method.bytes().all(|b| b.is_ascii_uppercase()) { return err(Code::BadRequest, "invalid method") }
    let mut body = match options.get("body") { None => None, Some(Value::String(b)) if len16(b) <= 100_000 => Some(b.clone()), _ => return err(Code::BadRequest, "request body too large") };
    let mut headers: Vec<(String, String)> = options.get("headers").and_then(Value::as_object).into_iter().flatten().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect();
    let client = client(cfg).map_err(map_error)?;

    for _ in 0..=cfg.max_redirects {
        if url.scheme() != "https" && !(cfg.allow_local && url.scheme() == "http") { return err(Code::Blocked, "HTTPS required") }
        if !url.username().is_empty() || url.password().is_some() { return err(Code::Blocked, "credentials in the URL are not allowed") }
        if !cfg.allow_local && !matches!(url.host(), Some(url::Host::Domain(_))) { return err(Code::Blocked, "direct IP address not allowed") }
        let host = url.host_str().unwrap_or("").to_string();
        if !host_allowed(&host, &cfg.allowed_hosts) { return err(Code::Blocked, format!("domain not allowed: {host}")) }

        let (status, h, data) = once(&client, &url, &method, &headers, body.as_deref(), cfg).await?;
        let location = h.get("location").and_then(Value::as_str).filter(|l| !l.is_empty() && [301, 302, 303, 307, 308].contains(&status));
        if let Some(l) = location {
            let from = (host, url.port_or_known_default());
            let Ok(next) = url.join(l) else { return err(Code::BadRequest, "invalid redirect") };
            url = next;
            // To another host: credentials (bot token, cookies) do not follow the redirect.
            if (url.host_str().unwrap_or("").to_string(), url.port_or_known_default()) != from { headers.retain(|(k, _)| !SECRET_HEADERS.contains(&k.to_lowercase().as_str())) }
            if status == 303 || (status <= 302 && method == "POST") { method = "GET".into(); body = None }
            continue;
        }
        let text = decode(data, h.get("content-encoding").and_then(Value::as_str).unwrap_or(""), cfg.max_bytes)?;
        return Ok(HttpResult { status, ok: (200..300).contains(&status), headers: h, text });
    }
    err(Code::Blocked, "too many redirects")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::server;
    use serde_json::json;
    use std::io::Write;
    use std::sync::Mutex;

    fn cfg(hosts: &[&str]) -> NetConfig { NetConfig { allowed_hosts: hosts.iter().map(|h| h.to_string()).collect(), max_bytes: 1000, idle: Duration::from_secs(3), max_redirects: 3, allow_local: false } }
    fn get(url: &str, o: Value, c: &NetConfig) -> Result<HttpResult, NetError> { RUNTIME.block_on(http_request(url, &o, c)) }
    fn code(url: &str, o: Value, c: &NetConfig) -> Option<Code> { get(url, o, c).err().map(|e| e.code) }

    #[test]
    fn allowed_domains() {
        let ok = |h: &str, p: &str| host_allowed(h, &[p.to_string()]);
        assert!(ok("exemple.com", "exemple.com") && ok("API.Exemple.com", "*.exemple.com"));
        assert!(!ok("exemple.com", "*.exemple.com") && !ok("evilexemple.com", "*.exemple.com") && !ok("exemple.com.evil.io", "exemple.com") && !ok("exemple.com.", "exemple.com"));
    }
    #[test]
    fn local_and_private_addresses() {
        for ip in ["127.0.0.1", "10.1.2.3", "192.168.0.10", "172.20.0.1", "169.254.169.254", "0.0.0.0", "100.64.1.1", "255.255.255.255", "::1", "::", "fe80::1", "fd00::1",
            "::ffff:127.0.0.1", "::ffff:7f00:1", "::ffff:c0a8:1", "64:ff9b::a00:1"] { assert!(is_private_address(ip.parse().unwrap()), "{ip}") }
        for ip in ["8.8.8.8", "1.1.1.1", "172.32.0.1", "2606:4700:4700::1111", "::ffff:8.8.8.8"] { assert!(!is_private_address(ip.parse().unwrap()), "{ip}") }
    }
    #[test]
    fn refused_before_any_connection() {
        let c = cfg(&["exemple.com"]);
        for u in ["http://exemple.com/", "https://autre.com/", "https://user:pw@exemple.com/"] { assert_eq!(code(u, json!({}), &c), Some(Code::Blocked), "{u}") }
        assert_eq!(code("https://127.0.0.1/", json!({}), &cfg(&["127.0.0.1"])), Some(Code::Blocked));
        assert_eq!(code("https://[::1]/", json!({}), &cfg(&["[::1]"])), Some(Code::Blocked));
        assert_eq!(code("not a url", json!({}), &c), Some(Code::BadRequest));
        assert_eq!(code("https://exemple.com/", json!({ "method": "GET /x" }), &c), Some(Code::BadRequest));
        assert_eq!(code("https://exemple.com/", json!({ "method": "POST", "body": "x".repeat(100_001) }), &c), Some(Code::BadRequest));
        // A name pointing to a local address is rejected when it is resolved for the connection.
        assert_eq!(code("https://localhost/", json!({}), &cfg(&["localhost"])), Some(Code::Blocked));
    }
    #[test]
    fn size_compression_and_redirects() {
        static SEEN: Mutex<Vec<(String, bool)>> = Mutex::new(vec![]);
        let gz = |b: &[u8]| { let mut e = flate2::write::GzEncoder::new(vec![], flate2::Compression::default()); e.write_all(b).unwrap(); e.finish().unwrap() };
        let port = server(move |path, head, port| {
            SEEN.lock().unwrap().push((path.into(), head.to_lowercase().contains("authorization: bot secret")));
            let redirect = |to: &str| (302, format!("location: {to}\r\n"), vec![]);
            match path {
                "/big" => (200, String::new(), vec![b'x'; 5000]),
                "/gz" => (200, "content-encoding: gzip\r\n".into(), gz(b"ok")),
                "/bomb" => (200, "content-encoding: gzip\r\n".into(), gz(&vec![0; 1_000_000])),
                "/out" => redirect("https://interdit.com/"),
                "/other" => redirect(&format!("http://localhost:{port}/landing")),
                "/loop" => redirect("/loop"),
                _ => (200, String::new(), b"fin".to_vec()),
            }
        });
        let c = NetConfig { allow_local: true, ..cfg(&["127.0.0.1", "localhost"]) };
        let u = |p: &str| format!("http://127.0.0.1:{port}{p}");
        assert_eq!(code(&u("/big"), json!({}), &c), Some(Code::TooLarge));
        assert_eq!(get(&u("/gz"), json!({}), &c).unwrap().text, "ok");
        assert_eq!(code(&u("/bomb"), json!({}), &c), Some(Code::TooLarge));
        assert_eq!(code(&u("/out"), json!({}), &c), Some(Code::Blocked));
        assert_eq!(code(&u("/loop"), json!({}), &c), Some(Code::Blocked));
        // To another host (even an allowed one), the authorization header is not sent.
        assert_eq!(get(&u("/other"), json!({ "headers": { "Authorization": "Bot secret" } }), &c).unwrap().text, "fin");
        let seen = SEEN.lock().unwrap();
        assert!(seen.contains(&("/other".into(), true)) && seen.contains(&("/landing".into(), false)));
    }
}
