//! Brawlhalla render engine (BrawlRender.exe): a process started once, one JSON request per line, one answer per line.
use crate::util::{lock, NO_WINDOW};
use serde_json::{Map, Value};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::path::PathBuf;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::Mutex;

struct Pipes { input: ChildStdin, output: BufReader<ChildStdout>, next_id: i64 }
impl Pipes {
    fn line(&mut self) -> Result<Value, String> {
        loop {
            let mut l = vec![];
            match self.output.read_until(b'\n', &mut l) { Ok(n) if n > 0 => {} _ => return Err("engine stopped".into()) }
            if let Ok(v) = serde_json::from_slice::<Value>(&l) { return Ok(v) }
        }
    }
}
fn error_of(v: &Value) -> String { v["error"].as_str().unwrap_or("engine error").to_string() }

/// The child is kept apart from its pipes: it can be stopped while a render is waiting for its answer.
pub struct Engine { exe: PathBuf, game: PathBuf, pipes: Mutex<Option<Pipes>>, child: Mutex<Option<Child>> }

impl Engine {
    pub fn new(exe: PathBuf, game: PathBuf) -> Self { Self { exe, game, pipes: Mutex::new(None), child: Mutex::new(None) } }

    fn start(&self) -> Result<Pipes, String> {
        let mut child = Command::new(&self.exe).arg(&self.game).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).creation_flags(NO_WINDOW).spawn().map_err(|e| e.to_string())?;
        let mut p = Pipes { input: child.stdin.take().unwrap(), output: BufReader::new(child.stdout.take().unwrap()), next_id: 1 };
        *lock(&self.child) = Some(child);
        let hello = p.line().map_err(|_| "the engine stopped during startup".to_string())?;
        if hello["ok"] != true { self.stop(); return Err(error_of(&hello)) }
        Ok(p)
    }

    /// Starts the engine (it loads the game files, about 3 s).
    pub fn warm_up(&self) -> Result<(), String> {
        let mut p = lock(&self.pipes);
        if p.is_none() { *p = Some(self.start()?) }
        Ok(())
    }

    /// Requests go one by one: the engine handles one command at a time.
    pub fn call(&self, cmd: &str, params: Map<String, Value>) -> Result<Value, String> {
        let mut slot = lock(&self.pipes);
        if slot.is_none() { *slot = Some(self.start()?) }
        let p = slot.as_mut().unwrap();
        let id = p.next_id;
        p.next_id += 1;
        let mut msg = Map::from_iter([("cmd".to_string(), Value::from(cmd)), ("id".to_string(), Value::from(id))]);
        msg.extend(params.into_iter().filter(|(_, v)| !v.is_null()));
        let sent = writeln!(p.input, "{}", Value::Object(msg)).and_then(|_| p.input.flush());
        let answer = sent.map_err(|_| "engine stopped".to_string()).and_then(|_| loop { let v = p.line()?; if v["id"] == id { break Ok(v) } });
        match answer {
            Ok(v) if v["ok"] == true => Ok(v),
            Ok(v) => Err(error_of(&v)),
            Err(e) => { *slot = None; self.stop(); Err(e) }
        }
    }

    /// Stops the process (it holds nothing worth saving). A later request starts another one.
    pub fn stop(&self) { if let Some(mut c) = lock(&self.child).take() { let _ = c.kill(); let _ = c.wait(); } }
}
impl Drop for Engine { fn drop(&mut self) { self.stop() } }
