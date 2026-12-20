//! Plugins run outside the main process: the interface stays smooth while a plugin computes (reading thousands of
//! replays, Discord refresh…) and nothing a script does can reach the database or the keys. A single process, kept open,
//! handles the runs (this same program started with `--plugin-host`); if it exceeds the allowed time or stops, it is
//! restarted on demand. It receives everything a run needs and returns the result and the storage changes.
use super::sandbox::{self, Job, Outcome, PluginError, THREAD_STACK};
use crate::util::{dirs, iso, lock, now_ms};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

pub const HOST_ARG: &str = "--plugin-host";
#[derive(Serialize, Deserialize)]
struct Request { id: u64, job: Job }
#[derive(Serialize, Deserialize)]
struct Reply { id: u64, outcome: Outcome }

fn failed(e: PluginError) -> Outcome { Outcome { result: Err(e), logs: vec![], changes: HashMap::new() } }
fn run_here(job: Job) -> Outcome { std::panic::catch_unwind(|| sandbox::run(job)).unwrap_or_else(|_| failed(PluginError::new("engine", "The plugin stopped the engine"))) }

/// Entry point of the plugin process: one JSON request per line on its input, one JSON reply per line on its output.
/// It ends when the application closes its input, once the runs in progress are finished.
pub fn host_main() {
    let mut threads: Vec<std::thread::JoinHandle<()>> = vec![];
    for line in std::io::stdin().lock().lines().map_while(Result::ok) {
        let Ok(Request { id, job }) = serde_json::from_str::<Request>(&line) else { continue };
        threads.retain(|t| !t.is_finished());
        let t = std::thread::Builder::new().stack_size(THREAD_STACK).spawn(move || {
            let reply = serde_json::to_string(&Reply { id, outcome: run_here(job) }).unwrap_or_default();
            let mut o = std::io::stdout().lock();
            let _ = writeln!(o, "{reply}");
            let _ = o.flush();
        });
        if let Ok(t) = t { threads.push(t) }
    }
    for t in threads { let _ = t.join(); }
}

/// What the process writes to its error output goes to plugin-host.log (app folder), to understand a crash.
fn log(text: &str) {
    let p = dirs().data.join("plugin-host.log");
    if std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0) > 1_000_000 { return }
    if let Ok(mut f) = std::fs::File::options().append(true).create(true).open(p) { let _ = writeln!(f, "[{}] {text}", iso(now_ms())); }
}

struct Host {
    input: Mutex<Option<ChildStdin>>, child: Mutex<Child>,
    /// Runs in progress; None once the process has stopped.
    pending: Mutex<Option<HashMap<u64, mpsc::Sender<Outcome>>>>,
}
/// Last request number, and the process in use.
static HOST: Mutex<(u64, Option<Arc<Host>>)> = Mutex::new((0, None));

fn start() -> std::io::Result<Arc<Host>> {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new(std::env::current_exe()?).arg(HOST_ARG).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).creation_flags(crate::util::NO_WINDOW).spawn()?;
    let (out, err) = (c.stdout.take(), c.stderr.take());
    let host = Arc::new(Host { input: Mutex::new(c.stdin.take()), child: Mutex::new(c), pending: Mutex::new(Some(HashMap::new())) });
    if let Some(e) = err { std::thread::spawn(move || BufReader::new(e).lines().map_while(Result::ok).for_each(|l| log(&l))); }
    let h = host.clone();
    std::thread::spawn(move || {
        for l in out.into_iter().flat_map(|o| BufReader::new(o).lines().map_while(Result::ok)) {
            let Ok(r) = serde_json::from_str::<Reply>(&l) else { log(&l); continue };
            if let Some(tx) = lock(&h.pending).as_mut().and_then(|p| p.remove(&r.id)) { let _ = tx.send(r.outcome); }
        }
        // Process stopped: whoever still waits is told (their channel closes), and no new run is accepted.
        lock(&h.pending).take();
        retire(&h);
        if let Ok(s) = lock(&h.child).wait() { if !s.success() { log(&format!("process stopped ({s})")) } }
    });
    Ok(host)
}
/// No new run goes to this process; it ends by itself once its current runs are finished.
fn retire(h: &Arc<Host>) {
    let mut g = lock(&HOST);
    if g.1.as_ref().is_some_and(|x| Arc::ptr_eq(x, h)) { g.1 = None }
    drop(g);
    lock(&h.input).take();
}

fn send(job: &Job) -> Result<Outcome, PluginError> {
    let stopped = || PluginError::new("engine", "The plugin process stopped");
    let (id, h) = {
        let mut g = lock(&HOST);
        g.0 += 1;
        if g.1.is_none() { g.1 = Some(start().map_err(|e| PluginError::new("engine", format!("Plugin process unavailable: {e}")))?) }
        (g.0, g.1.clone().ok_or_else(stopped)?)
    };
    let (tx, rx) = mpsc::channel();
    lock(&h.pending).as_mut().ok_or_else(stopped)?.insert(id, tx);
    let line = serde_json::to_string(&Request { id, job: job.clone() }).map_err(|_| stopped())?;
    let sent = lock(&h.input).as_mut().map(|i| writeln!(i, "{line}").and_then(|_| i.flush()));
    if !matches!(sent, Some(Ok(()))) { retire(&h); return Err(stopped()) }
    // Safety net: past the total allowed time (+15 s), the process is stopped and restarted on the next run.
    match rx.recv_timeout(Duration::from_millis(job.limits.wall_ms + 15_000)) {
        Ok(o) => {
            // After running out of time or memory, the engine of that run was left as is: the process is replaced.
            if o.result.as_ref().is_err_and(|e| ["timeout", "memory", "engine"].contains(&e.code.as_str())) { retire(&h) }
            Ok(o)
        }
        Err(mpsc::RecvTimeoutError::Timeout) => { retire(&h); let _ = lock(&h.child).kill(); Err(PluginError::new("timeout", "Total time exceeded")) }
        Err(_) => Err(stopped()),
    }
}

/// Runs a plugin in the plugin process.
pub fn run(job: &Job) -> Outcome {
    // Unit tests have no program to start: same code, in place.
    if cfg!(test) {
        let j = job.clone();
        return std::thread::Builder::new().stack_size(THREAD_STACK).spawn(move || run_here(j)).unwrap().join().unwrap();
    }
    // The process stopped during the run (closing, forced stop…): not the plugin's fault, retry once.
    match send(job) { Err(e) if e.code == "engine" => send(job), r => r }.unwrap_or_else(failed)
}

pub fn stop() { if let Some(h) = lock(&HOST).1.take() { let _ = lock(&h.child).kill(); } }
