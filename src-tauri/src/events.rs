//! Messages from the core to the interface and to Windows. The application plugs the real functions in at startup; without
//! them (tests), nothing is shown.
use serde_json::Value;
use std::sync::OnceLock;

type Emit = Box<dyn Fn(&str, Value) + Send + Sync>;
type Notify = Box<dyn Fn(&str, &str, bool) + Send + Sync>;
static SINK: OnceLock<(Emit, Notify)> = OnceLock::new();

pub fn connect(emit: Emit, notify: Notify) { let _ = SINK.set((emit, notify)); }
/// Event received by the interface (`window.api.on…`).
pub fn emit(channel: &str, payload: Value) { if let Some(s) = SINK.get() { (s.0)(channel, payload) } }
/// Windows notification; a click shows the window.
pub fn notify(title: &str, body: &str, silent: bool) { if let Some(s) = SINK.get() { (s.1)(title, body, silent) } }
