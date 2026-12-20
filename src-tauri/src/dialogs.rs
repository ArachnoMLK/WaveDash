//! Windows file pickers, attached to the main window. Call from a worker thread (they wait for the answer).
use std::path::PathBuf;
use tauri::{Manager, Wry};
use tauri_plugin_dialog::{DialogExt, FileDialogBuilder};

/// Automated tests have nobody to answer: a folder stands in for the user's choices (files to open: `open.<extension>`).
fn scripted() -> Option<PathBuf> { if crate::app::hidden_test() { std::env::var_os("WAVEDASH_DIALOGS").map(PathBuf::from) } else { None } }
fn builder() -> Option<FileDialogBuilder<Wry>> {
    let app = crate::app::handle();
    let b = app.dialog().file();
    Some(match app.get_webview_window("main") { Some(w) => b.set_parent(&w), None => b })
}
fn filter(b: FileDialogBuilder<Wry>, name: &str, exts: &[&str]) -> FileDialogBuilder<Wry> { if exts.is_empty() { b } else { b.add_filter(name, exts) } }

pub fn open(name: &str, exts: &[&str]) -> Option<PathBuf> {
    if let Some(d) = scripted() { return exts.iter().map(|e| d.join(format!("open.{e}"))).find(|p| p.exists()) }
    filter(builder()?, name, exts).blocking_pick_file()?.into_path().ok()
}
pub fn open_many(name: &str, exts: &[&str]) -> Option<Vec<PathBuf>> {
    if scripted().is_some() { return open(name, exts).map(|p| vec![p]) }
    let l: Vec<PathBuf> = filter(builder()?, name, exts).blocking_pick_files()?.into_iter().filter_map(|f| f.into_path().ok()).collect();
    (!l.is_empty()).then_some(l)
}
pub fn folder() -> Option<PathBuf> {
    if let Some(d) = scripted() { return Some(d) }
    builder()?.blocking_pick_folder()?.into_path().ok()
}
/// `name`: suggested file name; the extension is added when the user leaves it out.
pub fn save(name: &str, kind: &str, ext: &str) -> Option<PathBuf> {
    if let Some(d) = scripted() { return Some(d.join(name)) }
    let p = filter(builder()?, kind, &[ext]).set_file_name(name).blocking_save_file()?.into_path().ok()?;
    Some(if ext.is_empty() || p.extension().is_some() { p } else { PathBuf::from(format!("{}.{ext}", p.display())) })
}
