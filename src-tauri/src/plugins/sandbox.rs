//! Plugin sandbox: the script runs in QuickJS, an isolated JavaScript engine that has, by design, no `process`, no
//! `require`, no network and no disk. The plugin sees ONLY the `host` object below, each function of which is checked on
//! the WaveDash side according to the manifest permissions. Every run uses a fresh engine, in a process of its own (see
//! isolated.rs), with limits on memory, compute time and requests.
use super::files::FolderAccess;
use super::net::{http_request, NetConfig, RUNTIME};
use crate::util::{clip, len16};
use regex::Regex;
use rquickjs::context::EvalOptions;
use rquickjs::{CatchResultExt, CaughtError, Context, Ctx, Error, Exception, FromJs, Function, Persistent, Runtime, TypedArray, Value as Js};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::{mpsc, LazyLock};
use std::time::{Duration, Instant};

/// `code`: engine, script, timeout, memory, blocked, blocked_promise, invalid_result or no_function (shown by the interface).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PluginError { pub code: String, pub message: String }
impl PluginError {
    pub fn new(code: &str, message: impl Into<String>) -> Self { PluginError { code: code.into(), message: message.into() } }
    fn too_long() -> Self { Self::new("timeout", "Compute time exceeded") }
    fn memory() -> Self { Self::new("memory", "Memory exceeded") }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Limits {
    pub memory: usize, pub stack: usize,
    /// Cumulated JavaScript compute time (waits excluded), in CPU time: a PC busy with other programs never makes a plugin fail.
    pub cpu_ms: u64,
    /// Maximum total duration, network included.
    pub wall_ms: u64,
    pub requests: usize, pub response_bytes: usize, pub http_idle_ms: u64,
    pub file_bytes: u64, pub file_total: u64,
    pub storage_value: usize, pub storage_keys: usize, pub log_lines: usize, pub result_len: usize,
}
impl Default for Limits {
    fn default() -> Self {
        Limits {
            // JavaScript values take about twice the room in a 64-bit engine: this equals the 48 MB of the versions before 2.0.
            memory: 96 << 20, stack: 1 << 20, cpu_ms: 8000, wall_ms: 45_000, requests: 30, response_bytes: 5 << 20, http_idle_ms: 15_000,
            file_bytes: 8 << 20, file_total: 64 << 20, storage_value: 64 * 1024, storage_keys: 100, log_lines: 100, result_len: 2 << 20,
        }
    }
}
/// Native stack of the threads running plugins: well above `Limits::stack`, so the engine's own limit comes first.
pub const THREAD_STACK: usize = 8 << 20;

/// Everything a run needs; `storage` is a copy, the changes come back in the outcome.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub script: String,
    /// resolve, refresh, search, cross, view or player.
    pub function: String,
    /// What the plugin function receives.
    pub ctx: Value,
    /// Domains allowed by the manifest.
    pub network: Vec<String>,
    /// Present only if the manifest asks for the "folder" permission and the user picked one.
    pub folder: Option<FolderAccess>,
    pub storage: HashMap<String, String>,
    pub limits: Limits,
    /// Tests only.
    #[serde(skip)]
    pub allow_local: bool,
}
#[derive(Debug, Serialize, Deserialize)]
pub struct Outcome { pub result: Result<Value, PluginError>, pub logs: Vec<String>, pub changes: HashMap<String, String> }

/// Code run in the engine before the plugin script: it builds the `host` object then removes the internal functions.
const BOOTSTRAP: &str = r#"(() => {
  const g = globalThis;
  const L = g.__log, SG = g.__sget, SS = g.__sset, H = g.__http, FL = g.__flist, FT = g.__ftext, FB = g.__fbytes;
  const fmt = (a) => { try { return typeof a === 'string' ? a : JSON.stringify(a); } catch (e) { return String(a); } };
  const log = (...args) => L(args.map(fmt).join(' '));
  const files = {
    list: () => JSON.parse(FL()),
    readText: (name) => FT(String(name)),
    readBytes: (name) => FB(String(name))
  };
  g.host = Object.freeze({
    log: log,
    storage: Object.freeze({ get: (k) => { const v = SG(String(k)); return v === undefined ? null : v; }, set: (k, v) => SS(String(k), String(v)) }),
    http: (url, opts) => new Promise((ok, no) => H(String(url), JSON.stringify(opts || {}), ok, no)).then(
      (s) => { const r = JSON.parse(s); r.json = () => JSON.parse(r.text); return r; },
      (e) => { throw new Error(String(e)); }),
    files: Object.freeze(files)
  });
  g.console = { log: log, info: log, warn: log, error: log };
  for (const k of ['__log', '__sget', '__sset', '__http', '__flist', '__ftext', '__fbytes']) delete g[k];
})()"#;

const CALL: &str = r#"globalThis.__state = 'pending'; globalThis.__out = '';
(async () => {
  const p = (typeof plugin === 'undefined') ? undefined : plugin;
  if (!p || typeof p[__fn] !== 'function') throw new Error('NO_FUNCTION:' + __fn);
  const v = await p[__fn](JSON.parse(__ctx));
  return JSON.stringify(v === undefined ? null : v);
})().then((v) => { __out = v; __state = 'ok'; }, (e) => { __out = (e && e.message) ? String(e.message) : String(e); __state = 'err'; });"#;

fn ellipsis(s: &str, n: usize) -> String { if len16(s) > n { clip(s, n) + "…" } else { s.into() } }

fn map_message(msg: &str) -> PluginError {
    let m = msg.to_lowercase();
    if m.contains("interrupted") { PluginError::too_long() }
    else if m.contains("out of memory") { PluginError::memory() }
    else if m.contains("stack") && (m.contains("overflow") || m.contains("exceeded")) { PluginError::new("memory", "Stack exceeded") }
    else { PluginError::new("script", ellipsis(msg, 300)) }
}
fn map_caught(e: CaughtError) -> PluginError {
    match e {
        CaughtError::Exception(x) => map_message(&x.message().unwrap_or_default()),
        CaughtError::Value(v) if v.is_null() || v.is_undefined() => PluginError::memory(),   // not even room for the error
        CaughtError::Value(v) => map_message(&text_of(&v).unwrap_or_else(|| "error".into())),
        CaughtError::Error(Error::Allocation) => PluginError::memory(),
        CaughtError::Error(e) => PluginError::new("engine", format!("Engine error: {}", clip(&e.to_string(), 200))),
    }
}
/// Text of a string value (an unpaired surrogate is replaced instead of failing).
fn text_of(v: &Js) -> Option<String> { v.as_string()?.to_string_lossy().ok() }
/// Text argument of a host function.
struct Text(String);
impl<'js> FromJs<'js> for Text {
    fn from_js(ctx: &Ctx<'js>, v: Js<'js>) -> rquickjs::Result<Self> { text_of(&v).map(Text).ok_or_else(|| Exception::throw_type(ctx, "text expected")) }
}

/// CPU time used by this thread, in milliseconds.
fn thread_cpu_ms() -> u64 {
    use windows::Win32::{Foundation::FILETIME, System::Threading::{GetCurrentThread, GetThreadTimes}};
    let mut t = [FILETIME::default(); 4];
    let [created, exited, kernel, user] = &mut t;
    let _ = unsafe { GetThreadTimes(GetCurrentThread(), created, exited, kernel, user) };
    let n = |f: &FILETIME| ((f.dwHighDateTime as u64) << 32) | f.dwLowDateTime as u64;
    (n(&t[2]) + n(&t[3])) / 10_000
}

fn eval<'js, V: FromJs<'js>>(ctx: &Ctx<'js>, code: &str, file: &str) -> Result<V, PluginError> {
    let mut o = EvalOptions::default();
    o.strict = false;
    o.filename = Some(file.into());
    ctx.eval_with_options::<V, _>(code, o).catch(ctx).map_err(map_caught)
}

type Reply = (usize, Result<String, String>);
type Callback = Persistent<Function<'static>>;
/// State shared between the functions given to the plugin.
struct Host {
    job: Job, logs: RefCell<Vec<String>>, store: RefCell<HashMap<String, String>>, changes: RefCell<HashMap<String, String>>,
    /// Requests in progress: what to call with the answer, or with the error.
    callbacks: RefCell<HashMap<usize, (Callback, Callback)>>,
    requests: Cell<usize>, read: Cell<u64>, tx: mpsc::Sender<Reply>,
}

impl Host {
    fn log(&self, m: &str) {
        let mut l = self.logs.borrow_mut();
        if l.len() < self.job.limits.log_lines { l.push(ellipsis(m, 400)) }
    }
    fn set(&self, key: String, value: String) -> Result<(), &'static str> {
        static KEY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{1,64}$").unwrap());
        if !KEY.is_match(&key) { return Err("invalid storage key") }
        if len16(&value) > self.job.limits.storage_value { return Err("storage value too large") }
        let mut s = self.store.borrow_mut();
        if !s.contains_key(&key) && s.len() >= self.job.limits.storage_keys { return Err("too many storage keys") }
        s.insert(key.clone(), value.clone());
        self.changes.borrow_mut().insert(key, value);
        Ok(())
    }
    fn folder(&self) -> Result<&FolderAccess, &'static str> { self.job.folder.as_ref().ok_or("\"folder\" permission not granted") }
    fn list(&self) -> Result<String, &'static str> {
        let l = self.folder()?.list().map_err(|_| "unreadable folder")?;
        Ok(serde_json::to_string(&l).unwrap_or_default())
    }
    fn read(&self, name: &str) -> Result<Vec<u8>, &'static str> {
        let b = self.folder()?.read(name, self.job.limits.file_bytes)?;
        self.read.set(self.read.get() + b.len() as u64);
        if self.read.get() > self.job.limits.file_total { return Err("read volume exceeded") }
        Ok(b)
    }
    fn request(&self, url: String, options: String, ok: Callback, no: Callback) {
        let id = self.requests.get();
        self.requests.set(id + 1);
        self.callbacks.borrow_mut().insert(id, (ok, no));
        let (tx, l) = (self.tx.clone(), &self.job.limits);
        if id >= l.requests { let _ = tx.send((id, Err("too many requests for one run".into()))); return }
        let cfg = NetConfig { allowed_hosts: self.job.network.clone(), max_bytes: l.response_bytes, idle: Duration::from_millis(l.http_idle_ms), max_redirects: 3, allow_local: self.job.allow_local };
        let wall = Duration::from_millis(l.wall_ms);
        RUNTIME.spawn(async move {
            let options = serde_json::from_str(&options).unwrap_or(Value::Null);
            let r = match tokio::time::timeout(wall, http_request(&url, &options, &cfg)).await {
                Ok(Ok(r)) => Ok(serde_json::to_string(&r).unwrap_or_default()),
                Ok(Err(e)) => Err(e.message),
                Err(_) => Err("timed out".into()),
            };
            let _ = tx.send((id, r));
        });
    }
}

/// Gives the functions of `host` to the engine; a refusal becomes a JavaScript error that the plugin can catch.
fn define(ctx: &Ctx, host: &Rc<Host>) -> rquickjs::Result<()> {
    fn refuse<T>(c: &Ctx, r: Result<T, &'static str>) -> rquickjs::Result<T> { r.map_err(|e| Exception::throw_message(c, e)) }
    let g = ctx.globals();
    let h = host.clone();
    g.set("__log", Function::new(ctx.clone(), move |m: Text| h.log(&m.0))?)?;
    let h = host.clone();
    g.set("__sget", Function::new(ctx.clone(), move |k: Text| h.store.borrow().get(&k.0).cloned())?)?;
    let h = host.clone();
    g.set("__sset", Function::new(ctx.clone(), move |c: Ctx<'_>, k: Text, v: Text| refuse(&c, h.set(k.0, v.0)))?)?;
    let h = host.clone();
    g.set("__http", Function::new(ctx.clone(), move |url: Text, options: Text, ok: Callback, no: Callback| h.request(url.0, options.0, ok, no))?)?;
    let h = host.clone();
    g.set("__flist", Function::new(ctx.clone(), move |c: Ctx<'_>| refuse(&c, h.list()))?)?;
    let h = host.clone();
    g.set("__ftext", Function::new(ctx.clone(), move |c: Ctx<'_>, name: Text| refuse(&c, h.read(&name.0)).map(|b| String::from_utf8_lossy(&b).into_owned()))?)?;
    let h = host.clone();
    g.set("__fbytes", Function::new(ctx.clone(), move |c: Ctx<'_>, name: Text| -> rquickjs::Result<Persistent<TypedArray<'static, u8>>> {
        let b = refuse(&c, h.read(&name.0))?;
        Ok(Persistent::save(&c, TypedArray::<u8>::new_copy(c.clone(), b)?))
    })?)?;
    Ok(())
}

/// Runs a plugin function. Must be called from a thread with a stack of `THREAD_STACK`.
pub fn run(job: Job) -> Outcome {
    let (tx, rx) = mpsc::channel();
    let store = RefCell::new(job.storage.clone());
    let host = Rc::new(Host { job, logs: Default::default(), store, changes: Default::default(), callbacks: Default::default(), requests: Cell::new(0), read: Cell::new(0), tx });
    let result = execute(&host, rx);
    Outcome { result, logs: host.logs.take(), changes: host.changes.take() }
}

fn execute(host: &Rc<Host>, rx: mpsc::Receiver<Reply>) -> Result<Value, PluginError> {
    let l = &host.job.limits;
    let engine = |e: Error| PluginError::new("engine", format!("Plugin engine unavailable: {e}"));
    let rt = Runtime::new().map_err(engine)?;
    rt.set_memory_limit(l.memory);
    rt.set_max_stack_size(l.stack);
    let (start, limit) = (thread_cpu_ms(), l.cpu_ms);
    let exceeded = Rc::new(Cell::new(false));
    let flag = exceeded.clone();
    rt.set_interrupt_handler(Some(Box::new(move || { if thread_cpu_ms() - start > limit { flag.set(true) } flag.get() })));
    let ctx = Context::full(&rt).map_err(engine)?;

    let r = turn(host, &ctx, rx, &exceeded);
    host.callbacks.borrow_mut().clear();
    match r {
        // Whatever the script saw when it was interrupted, the cause is the compute time.
        Err(_) if exceeded.get() => { abandon(ctx, rt); Err(PluginError::too_long()) }
        Err(e) if e.code == "memory" || e.code == "engine" => { abandon(ctx, rt); Err(e) }
        r => r,
    }
}
/// After running out of memory or time the engine may be inconsistent: releasing it could stop the whole process.
/// It is left as is; the process is replaced afterwards (see isolated.rs).
fn abandon(ctx: Context, rt: Runtime) { std::mem::forget(ctx); std::mem::forget(rt); }

fn turn(host: &Rc<Host>, ctx: &Context, rx: mpsc::Receiver<Reply>, exceeded: &Cell<bool>) -> Result<Value, PluginError> {
    let (job, l) = (&host.job, &host.job.limits);
    ctx.with(|c| {
        define(&c, host).catch(&c).map_err(map_caught)?;
        eval::<Js>(&c, BOOTSTRAP, "bootstrap.js")?;
        eval::<Js>(&c, &job.script, "plugin.js")?;
        c.globals().set("__fn", job.function.as_str()).catch(&c).map_err(map_caught)?;
        c.globals().set("__ctx", job.ctx.to_string()).catch(&c).map_err(map_caught)?;
        eval::<Js>(&c, CALL, "call.js").map(|_| ())
    })?;
    let deadline = Instant::now() + Duration::from_millis(l.wall_ms);
    let state = loop {
        let state = ctx.with(|c| {
            if let Err(e) = c.drain_jobs() {
                let v = e.into_value(&c).ok();
                return Err(map_message(&v.and_then(|v| v.as_exception().and_then(|x| x.message()).or_else(|| text_of(&v))).unwrap_or_default()));
            }
            eval::<String>(&c, "__state", "state.js")
        })?;
        if exceeded.get() { return Err(PluginError::too_long()) }
        if state != "pending" { break state }
        if host.callbacks.borrow().is_empty() { return Err(PluginError::new("blocked_promise", "The plugin waits for a promise that never resolves")) }
        let Ok((id, reply)) = rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) else { return Err(PluginError::new("timeout", "Maximum duration exceeded")) };
        let Some((ok, no)) = host.callbacks.borrow_mut().remove(&id) else { continue };
        ctx.with(|c| {
            let (f, text) = match &reply { Ok(t) => (ok, t), Err(t) => (no, t) };
            f.restore(&c).and_then(|f| f.call::<_, ()>((text.as_str(),))).catch(&c).map_err(map_caught)
        })?;
    };
    let out = ctx.with(|c| eval::<Js>(&c, "__out", "state.js").map(|v| text_of(&v)))?;
    let Some(out) = out else { return Err(PluginError::new("invalid_result", "Unreadable result")) };
    if state == "err" {
        return Err(match out.strip_prefix("NO_FUNCTION:") { Some(f) => PluginError::new("no_function", format!("The plugin does not define \"{f}\"")), None => map_message(&out) })
    }
    if len16(&out) > l.result_len { return Err(PluginError::new("invalid_result", "Result too large")) }
    serde_json::from_str(&out).map_err(|_| PluginError::new("invalid_result", "Unreadable result"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{server, temp_dir};
    use serde_json::json;

    fn job(body: &str) -> Job {
        Job { script: format!("var plugin = {{ refresh: async function (ctx) {{ {body} }} }}"), function: "refresh".into(), ctx: json!({ "inputs": { "a": "1" }, "secrets": {}, "lang": "fr" }),
            network: vec![], folder: None, storage: HashMap::new(), limits: Limits::default(), allow_local: false }
    }
    fn go(j: Job) -> Outcome { std::thread::Builder::new().stack_size(THREAD_STACK).spawn(move || run(j)).unwrap().join().unwrap() }
    fn value(j: Job) -> Value { go(j).result.unwrap() }
    fn code(j: Job) -> String { match go(j).result { Ok(_) => "ok".into(), Err(e) => e.code } }

    #[test]
    fn simple_run_context_and_log() {
        let r = go(job("host.log('salut', { a: 1 }); console.log('c'); return { metrics: { n: Number(ctx.inputs.a) } }"));
        assert_eq!(r.result.unwrap(), json!({ "metrics": { "n": 1 } }));
        assert_eq!(r.logs, ["salut {\"a\":1}", "c"]);
    }
    #[test]
    fn nothing_but_host() {
        assert_eq!(value(job("return [typeof require, typeof process, typeof fetch, typeof setTimeout, typeof std, typeof __http, typeof __fbytes, Object.isFrozen(host)]")),
            json!(["undefined", "undefined", "undefined", "undefined", "undefined", "undefined", "undefined", true]));
    }
    /// Summer and winter dates both use the offset of their own day (patched engine, see Cargo.toml).
    #[test]
    fn local_time_follows_daylight_saving() {
        use chrono::{Local, TimeZone, Timelike};
        for ts in [1_781_733_165_034i64, 1_766_000_000_000, 1_500_000_000_000] {
            let d = Local.timestamp_millis_opt(ts).unwrap();
            let js = format!("const d = new Date({ts}); return [d.getHours(), d.getMinutes(), new Date(d.getFullYear(), d.getMonth(), d.getDate(), d.getHours(), d.getMinutes()).getTime()]");
            assert_eq!(value(job(&js)), json!([d.hour(), d.minute(), ts - ts % 60_000]));
        }
    }
    #[test]
    fn storage_keys_and_sizes_checked() {
        let r = go(job("host.storage.set('a.b-1', 'v'); return [host.storage.get('a.b-1'), host.storage.get('none')]"));
        assert_eq!(r.result.unwrap(), json!(["v", null]));
        assert_eq!(r.changes["a.b-1"], "v");
        assert_eq!(code(job("host.storage.set('a:b', 'v')")), "script");
        assert_eq!(code(job("host.storage.set('k', 'x'.repeat(70000))")), "script");
        assert_eq!(code(job("for (let i = 0; i < 101; i++) host.storage.set('k' + i, 'x')")), "script");
    }
    #[test]
    fn limits() {
        let with = |body: &str, f: fn(&mut Limits)| { let mut j = job(body); f(&mut j.limits); code(j) };
        assert_eq!(with("for (;;) {}", |l| l.cpu_ms = 300), "timeout");
        assert_eq!(with("for (;;) await null", |l| l.cpu_ms = 300), "timeout");
        assert_eq!(with("for (;;) { try { for (;;) {} } catch (e) {} }", |l| l.cpu_ms = 300), "timeout");
        assert_eq!(with("const a = []; for (;;) a.push('x'.repeat(1e5) + a.length)", |l| { l.memory = 8 << 20; l.cpu_ms = 60_000 }), "memory");
        assert_eq!(with("const f = () => f(); f()", |l| l.cpu_ms = 60_000), "memory");
        assert_eq!(code(job("return 'x'.repeat(3e6)")), "invalid_result");
        assert_eq!(code(job("await new Promise(() => {})")), "blocked_promise");
        assert_eq!(code(job("throw new Error('boum')")), "script");
        assert_eq!(code(Job { function: "search".into(), ..job("") }), "no_function");
        assert_eq!(code(Job { script: "var plugin = {".into(), ..job("") }), "script");
        assert_eq!(value(Job { script: "notDeclared = 2; var plugin = { refresh: () => notDeclared }".into(), ..job("") }), 2);   // not strict mode, as always
    }
    #[test]
    fn files_only_with_the_folder_permission() {
        assert_eq!(code(job("return host.files.list()")), "script");
        let dir = temp_dir();
        std::fs::write(dir.join("a.bin"), [0, 1, 2, 254, 255, 0]).unwrap();
        std::fs::write(dir.join("b.txt"), "text é").unwrap();
        let folder = || Some(FolderAccess { dir: dir.clone(), extra: None, extensions: vec![".bin".into(), ".txt".into()] });
        assert_eq!(value(Job { folder: folder(), ..job("const b = host.files.readBytes('a.bin'); return { names: host.files.list().map((f) => f.name).sort(), u8: b instanceof Uint8Array, bytes: Array.from(b), text: host.files.readText('b.txt') }") }),
            json!({ "names": ["a.bin", "b.txt"], "u8": true, "bytes": [0, 1, 2, 254, 255, 0], "text": "text é" }));
        assert_eq!(code(Job { folder: folder(), ..job("return host.files.readText('../secret.txt')") }), "script");
        let mut j = Job { folder: folder(), ..job("return host.files.readText('a.bin')") };
        j.limits.file_total = 2;
        assert_eq!(code(j), "script");
    }
    #[test]
    fn network_declared_domains_only_and_pending_requests() {
        let port = server(|p, _, _| (if p == "/never" { 0 } else { 200 }, String::new(), b"{\"v\":42}".to_vec()));
        let local = |body: String| Job { network: vec!["127.0.0.1".into()], allow_local: true, ..job(&body) };
        assert_eq!(value(local(format!("const l = await Promise.all([1, 2, 3].map(() => host.http('http://127.0.0.1:{port}/'))); return l.map((r) => r.json().v)"))), json!([42, 42, 42]));
        // A request still pending when the plugin has finished does not hold the run.
        assert_eq!(value(local(format!("new Promise(() => {{}}); host.http('http://127.0.0.1:{port}/never').catch(() => {{}}); return 1"))), 1);
        let blocked = |body: &str| Job { network: vec!["exemple.com".into()], ..job(body) };
        assert!(value(blocked("try { await host.http('https://interdit.com/') } catch (e) { return String(e.message) }")).as_str().unwrap().contains("not allowed"));
        let mut j = blocked("let n = 0; for (let i = 0; i < 40; i++) { try { await host.http('https://interdit.com/') } catch (e) { if (/too many/.test(e.message)) n++ } } return n");
        j.limits.requests = 3;
        assert_eq!(value(j), 37);
    }
}
