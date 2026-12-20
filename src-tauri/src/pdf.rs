//! PDF report: an invisible window, without JavaScript, lays out an HTML page and WebView2 prints it to a file.
use crate::util::lock;
use std::path::Path;
use std::sync::{mpsc, Mutex};
use std::time::Duration;
use tauri::webview::PageLoadEvent;
use tauri::{WebviewUrl, WebviewWindow, WebviewWindowBuilder};
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2Environment6, ICoreWebView2_7};
use webview2_com::PrintToPdfCompletedHandler;
use windows::core::{Interface, HSTRING};

static PAGE: Mutex<String> = Mutex::new(String::new());
/// Page served at studio://report/ while a report is printed.
pub fn page() -> String { lock(&PAGE).clone() }

type Done = mpsc::Sender<Result<(), String>>;
fn print(w: &WebviewWindow, path: HSTRING, done: Done) {
    let failed = done.clone();
    let r = w.with_webview(move |v| {
        let tx = done.clone();
        let start = || -> windows::core::Result<()> {
            unsafe {
                let s = v.environment().cast::<ICoreWebView2Environment6>()?.CreatePrintSettings()?;
                // A4, in inches.
                s.SetPageWidth(8.27)?;
                s.SetPageHeight(11.69)?;
                s.SetMarginTop(0.6)?;
                s.SetMarginBottom(0.6)?;
                s.SetMarginLeft(0.6)?;
                s.SetMarginRight(0.6)?;
                s.SetShouldPrintBackgrounds(true)?;
                let h = PrintToPdfCompletedHandler::create(Box::new(move |e, ok| { let _ = tx.send(e.map_err(|e| e.to_string()).and_then(|_| if ok { Ok(()) } else { Err("the file could not be written".into()) })); Ok(()) }));
                v.controller().CoreWebView2()?.cast::<ICoreWebView2_7>()?.PrintToPdf(&path, &s, &h)
            }
        };
        if let Err(e) = start() { let _ = done.send(Err(e.to_string())); }
    });
    if let Err(e) = r { let _ = failed.send(Err(e.to_string())); }
}

/// Call from a worker thread.
pub fn write(html: String, path: &Path) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _g = lock(&ONE);
    *lock(&PAGE) = html;
    let (tx, rx) = mpsc::channel();
    let (file, loaded) = (HSTRING::from(path), Mutex::new(Some(tx)));
    let url = "studio://localhost/report/".parse().map_err(|_| "address")?;
    let w = WebviewWindowBuilder::new(crate::app::handle(), "report", WebviewUrl::CustomProtocol(url)).visible(false).focused(false).skip_taskbar(true).disable_javascript()
        .data_directory(crate::app::webview_dir())
        .on_page_load(move |w, p| if p.event() == PageLoadEvent::Finished { if let Some(tx) = lock(&loaded).take() { print(&w, file.clone(), tx) } })
        .build().map_err(|e| e.to_string())?;
    let r = rx.recv_timeout(Duration::from_secs(30)).unwrap_or_else(|_| Err("no answer from the printer".into()));
    let _ = w.destroy();
    lock(&PAGE).clear();
    r
}
