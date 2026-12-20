//! Windows file pickers, attached to the main window. Call from a worker thread (they wait for the answer).
use std::path::PathBuf;
use std::sync::OnceLock;
use tauri::{AppHandle, Manager, Wry};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder};

static APP: OnceLock<AppHandle> = OnceLock::new();
pub fn connect(app: AppHandle) { let _ = APP.set(app); }
fn builder() -> Option<FileDialogBuilder<Wry>> {
    let app = APP.get()?;
    let b = app.dialog().file();
    Some(match app.get_webview_window("main") { Some(w) => b.set_parent(&w), None => b })
}
fn filter(b: FileDialogBuilder<Wry>, name: &str, exts: &[&str]) -> FileDialogBuilder<Wry> { if exts.is_empty() { b } else { b.add_filter(name, exts) } }

pub fn open(name: &str, exts: &[&str]) -> Option<PathBuf> { filter(builder()?, name, exts).blocking_pick_file()?.into_path().ok() }
pub fn open_many(name: &str, exts: &[&str]) -> Option<Vec<PathBuf>> {
    let l: Vec<PathBuf> = filter(builder()?, name, exts).blocking_pick_files()?.into_iter().filter_map(|f| f.into_path().ok()).collect();
    (!l.is_empty()).then_some(l)
}
pub fn folder() -> Option<PathBuf> { builder()?.blocking_pick_folder()?.into_path().ok() }
/// `name`: suggested file name; the extension is added when the user leaves it out.
pub fn save(name: &str, kind: &str, ext: &str) -> Option<PathBuf> {
    let p = filter(builder()?, kind, &[ext]).set_file_name(name).blocking_save_file()?.into_path().ok()?;
    Some(if ext.is_empty() || p.extension().is_some() { p } else { PathBuf::from(format!("{}.{ext}", p.display())) })
}
