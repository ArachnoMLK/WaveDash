//! Application shell: startup, glass window, system tray, studio:// files, closing.
use crate::plugins::{isolated, manager};
use crate::settings::{Read, Settings};
use crate::util::{self, dirs, lock, Dirs};
use crate::{db, events, ipc, labels, migrations, pdf, player, replay, scheduler, studio, system, updater};
use serde_json::{json, Value};
use std::io::{Read as _, Seek, SeekFrom};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::http::{header, Request, Response, StatusCode};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::utils::config::WindowEffectsConfig;
use tauri::webview::{Color, NewWindowResponse, PageLoadEvent};
use tauri::window::{Effect, EffectsBuilder};
use tauri::{AppHandle, Emitter, LogicalSize, Manager, PhysicalPosition, PhysicalSize, RunEvent, Theme, WebviewUrl, WebviewWindow, WebviewWindowBuilder, WindowEvent};
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2File, ICoreWebView2WebMessageReceivedEventArgs2};
use webview2_com::WebMessageReceivedEventHandler;
use windows::core::{Interface, PWSTR};
use windows::Win32::Foundation::HWND;

static APP: OnceLock<AppHandle> = OnceLock::new();
static TRAY: Mutex<Option<TrayIcon>> = Mutex::new(None);
static QUITTING: AtomicBool = AtomicBool::new(false);
/// Interface zoom (f64 bits).
static ZOOM: AtomicU64 = AtomicU64::new(0x3FF0_0000_0000_0000);

pub fn handle() -> &'static AppHandle { APP.get().expect("application not started") }
fn window() -> Option<WebviewWindow> { APP.get()?.get_webview_window("main") }
pub fn main_hwnd() -> Option<HWND> { window()?.hwnd().ok() }
/// Data of WebView2 (its cache and the interface's local storage).
pub fn webview_dir() -> PathBuf { dirs().data.join("WebView2") }
/// Test instance, with its own data folder: runs next to the installed application and changes nothing outside that folder.
fn test_folder() -> Option<PathBuf> { std::env::var_os("WAVEDASH_USER_DATA").filter(|v| !v.is_empty()).map(PathBuf::from) }

fn find_dirs() -> Dirs {
    let known = |k: &str| PathBuf::from(std::env::var_os(k).unwrap_or_default());
    let exe = std::env::current_exe().ok().and_then(|p| p.parent().map(PathBuf::from)).unwrap_or_default();
    let installed = exe.join("resources");
    let packaged = installed.join("resources").is_dir();
    let source = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/.."));
    let test = test_folder();
    Dirs {
        data: test.clone().unwrap_or_else(|| known("APPDATA").join("WaveDash")),
        documents: handle().path().document_dir().unwrap_or_else(|_| known("USERPROFILE").join("Documents")),
        resources: if packaged { installed.join("resources") } else { source.join("resources") },
        bundled_plugins: if packaged { installed.join("plugins") } else { source.join("examples") },
        packaged: packaged && test.is_none(),
    }
}

/* ---------- Window ---------- */
fn material(s: &Settings) -> &str { if system::has_native_glass() && s.flag("glassEnabled") { s.text("nativeMaterial") } else { "none" } }
fn background(s: &Settings) -> Color {
    match (material(s), s.text("theme")) { ("mica" | "acrylic", _) => Color(0, 0, 0, 0), (_, "light") => Color(0xef, 0xef, 0xef, 0xff), _ => Color(0x0d, 0x0d, 0x0d, 0xff) }
}
fn effects(s: &Settings) -> Option<WindowEffectsConfig> {
    let e = match (material(s), s.text("theme")) { ("mica", "light") => Effect::MicaLight, ("mica", _) => Effect::MicaDark, ("acrylic", _) => Effect::Acrylic, _ => return None };
    Some(EffectsBuilder::new().effect(e).build())
}
fn theme(s: &Settings) -> Theme { if s.text("theme") == "light" { Theme::Light } else { Theme::Dark } }

/// Applies the settings that concern Windows: theme, window material, tray language, launch at startup.
pub fn apply_settings(s: &Settings) {
    if APP.get().is_none() { return }                     // unit tests
    if let Some(w) = window() {
        let _ = w.set_theme(Some(theme(s)));
        if system::has_native_glass() {
            let _ = w.set_effects(effects(s));
            if let Ok(h) = w.hwnd() { system::extend_frame(h, material(s) != "none") }
        }
        let _ = w.set_background_color(Some(background(s)));
    }
    if let (Some(t), Ok(m)) = (lock(&TRAY).as_ref(), tray_menu(s.text("lang"))) { let _ = t.set_menu(Some(m)); }
    system::set_autostart(s.flag("startWithWindows"));
}

pub fn set_zoom(z: f64) {
    if !(0.25..=5.0).contains(&z) { return }
    ZOOM.store(z.to_bits(), Ordering::Relaxed);
    if let Some(w) = window() { let _ = w.set_zoom(z); }
    player::follow();
}

pub fn show() { if let Some(w) = window() { let _ = w.unminimize(); let _ = w.show(); let _ = w.set_focus(); } }
/// The interface has drawn its first page: the window can appear.
pub fn page_ready() { if hidden_test() { return } if let Some(w) = window() { if !w.is_visible().unwrap_or(true) && !SHOWN.swap(true, Ordering::Relaxed) { let _ = w.show(); let _ = w.set_focus(); } } }
static SHOWN: AtomicBool = AtomicBool::new(false);
/// Automated tests: the window never appears on the user's screen.
pub fn hidden_test() -> bool { test_folder().is_some() && std::env::var_os("WAVEDASH_HIDDEN").is_some() }

/// Where the page is on the screen, in physical pixels, and how many of them a CSS pixel takes. `None`: not visible.
pub struct Geometry { pub x: i32, pub y: i32, pub css: f64, pub system: f64 }
pub fn geometry() -> Option<Geometry> {
    let w = window()?;
    if !w.is_visible().ok()? || w.is_minimized().ok()? { return None }
    let p = w.inner_position().ok()?;
    Some(Geometry { x: p.x, y: p.y, css: w.scale_factor().ok()? * f64::from_bits(ZOOM.load(Ordering::Relaxed)), system: w.primary_monitor().ok().flatten().map_or(1.0, |m| m.scale_factor()) })
}

pub fn window_command(name: &str) -> Value {
    let Some(w) = window() else { return Value::Null };
    let _ = match name {
        "minimize" => w.minimize(),
        "toggleMaximize" => if w.is_maximized().unwrap_or(false) { w.unmaximize() } else { w.maximize() },
        "close" => w.close(),
        _ => return json!(w.is_maximized().unwrap_or(false)),
    };
    Value::Null
}

/// Windows makes the material (Mica/Acrylic) of a maximized window opaque. "See the desktop in full screen" option: the
/// window then fills the whole work area without being maximized; maximizing again restores the previous size.
/// Bounds of the page itself: the window has invisible resize borders around it, which must stay off the work area.
type Bounds = (PhysicalPosition<i32>, PhysicalSize<u32>);
#[derive(Default)]
struct Placement { normal: Option<Bounds>, before: Option<Bounds>, maximized: bool }
static PLACEMENT: Mutex<Placement> = Mutex::new(Placement { normal: None, before: None, maximized: false });
fn bounds(w: &WebviewWindow) -> Option<Bounds> { Some((w.inner_position().ok()?, w.inner_size().ok()?)) }
fn place(w: &WebviewWindow, (pos, size): Bounds) {
    let (Ok(outer), Ok(inner)) = (w.outer_position(), w.inner_position()) else { return };
    let _ = w.set_position(PhysicalPosition::new(pos.x + outer.x - inner.x, pos.y + outer.y - inner.y));
    let _ = w.set_size(size);
}
fn moved(w: &WebviewWindow) {
    if w.is_minimized().unwrap_or(false) { return }
    let max = w.is_maximized().unwrap_or(false);
    let mut p = lock(&PLACEMENT);
    let was = std::mem::replace(&mut p.maximized, max);
    if max != was { events::emit("window:maximized", json!(max)) }
    if !max { p.normal = bounds(w); return }
    if was { return }
    let s = db::get_settings();
    if !s.flag("seeThroughMaximized") || material(&s) == "none" { return }
    let (Some(normal), Some(area)) = (p.normal, w.current_monitor().ok().flatten().map(|m| (m.work_area().position, m.work_area().size))) else { return };
    let filled = normal == area;
    let target = if filled { p.before.take() } else { p.before = Some(normal); Some(area) };
    drop(p);
    let w = w.clone();
    std::thread::spawn(move || {
        let _ = w.unmaximize();
        // Windows restores the previous size right after leaving the maximized state: resize afterwards.
        std::thread::sleep(Duration::from_millis(60));
        if let Some(b) = target { place(&w, b) }
    });
}

fn own_page(u: &tauri::Url) -> bool { matches!(u.host_str(), Some("tauri.localhost")) || u.scheme() == "tauri" || u.as_str() == "about:blank" || (cfg!(debug_assertions) && u.host_str() == Some("localhost")) }

fn create_window(app: &AppHandle) -> tauri::Result<()> {
    let s = db::get_settings();
    let mut b = WebviewWindowBuilder::new(app, "main", WebviewUrl::App("index.html".into()))
        .title("WaveDash").inner_size(1280.0, 820.0).min_inner_size(980.0, 640.0).center().visible(false)
        .decorations(false).transparent(true).shadow(true).theme(Some(theme(&s))).background_color(background(&s))
        .data_directory(webview_dir()).disable_drag_drop_handler()
        // External links open in the browser, never in the app.
        .on_new_window(|u, _| { system::open_url(u.as_str()); NewWindowResponse::Deny })
        .on_navigation(|u| { let ok = own_page(u); if !ok { system::open_url(u.as_str()) } ok })
        .on_page_load(|_, p| if p.event() == PageLoadEvent::Finished { std::thread::spawn(|| { std::thread::sleep(Duration::from_millis(500)); page_ready() }); });
    if let Some(e) = effects(&s) { b = b.effects(e) }
    let w = b.build()?;
    let _ = w.set_min_size(Some(LogicalSize::new(980.0, 640.0)));
    if let (true, Ok(h)) = (system::has_native_glass() && material(&s) != "none", w.hwnd()) { system::extend_frame(h, true) }
    dropped_files(&w);
    let x = w.clone();
    w.on_window_event(move |e| match e {
        WindowEvent::CloseRequested { api, .. } if !QUITTING.load(Ordering::Relaxed) => {
            api.prevent_close();
            if db::get_settings().flag("closeToTray") { let _ = x.hide(); player::follow() } else { quit() }
        }
        WindowEvent::Moved(_) | WindowEvent::Resized(_) | WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Focused(true) => { moved(&x); player::follow() }
        _ => {}
    });
    // Safety net: the window shows up even if the page never reports.
    std::thread::spawn(|| { std::thread::sleep(Duration::from_secs(4)); page_ready() });
    Ok(())
}

/// Files dropped on the page: the browser hides their real path, WebView2 gives it to the application only. The page sends
/// the files with a number, and receives `files:paths` with the same number.
fn dropped_files(w: &WebviewWindow) {
    let _ = w.with_webview(|v| unsafe {
        let Ok(core) = v.controller().CoreWebView2() else { return };
        let h = WebMessageReceivedEventHandler::create(Box::new(|_, args| {
            let Some(args) = args else { return Ok(()) };
            let mut text = PWSTR::null();
            if args.TryGetWebMessageAsString(&mut text).is_err() { return Ok(()) }
            let text = webview2_com::take_pwstr(text);
            let Some(id) = text.strip_prefix("wavedash:files:") else { return Ok(()) };
            let list = args.cast::<ICoreWebView2WebMessageReceivedEventArgs2>()?.AdditionalObjects()?;
            let mut n = 0;
            list.Count(&mut n)?;
            let mut paths = vec![];
            for i in 0..n {
                let Ok(f) = list.GetValueAtIndex(i).and_then(|o| o.cast::<ICoreWebView2File>()) else { continue };
                let mut p = PWSTR::null();
                f.Path(&mut p)?;
                paths.push(webview2_com::take_pwstr(p));
            }
            events::emit("files:paths", json!({ "id": id, "paths": paths }));
            Ok(())
        }));
        let mut token = Default::default();
        let _ = core.add_WebMessageReceived(&h, &mut token);
    });
}

/* ---------- Tray ---------- */
fn tray_menu(lang: &str) -> tauri::Result<Menu<tauri::Wry>> {
    let (app, [open, refresh, quit]) = (handle(), labels::tray(lang));
    let item = |id: &str, text: &str| MenuItem::with_id(app, id, text, true, None::<&str>);
    Menu::with_items(app, &[&item("open", open)?, &item("refresh", refresh)?, &PredefinedMenuItem::separator(app)?, &item("quit", quit)?])
}
fn create_tray(app: &AppHandle) -> tauri::Result<()> {
    let icon = tauri::image::Image::from_bytes(include_bytes!("../../resources/tray.png"))?;
    let t = TrayIconBuilder::new().icon(icon).tooltip("WaveDash").menu(&tray_menu(db::get_settings().text("lang"))?).show_menu_on_left_click(false)
        .on_menu_event(|_, e| match e.id().as_ref() { "open" => show(), "refresh" => { std::thread::spawn(scheduler::refresh_all); } "quit" => quit(), _ => {} })
        .on_tray_icon_event(|_, e| if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = e { show() })
        .build(app)?;
    *lock(&TRAY) = Some(t);
    Ok(())
}

/* ---------- studio:// files ---------- */
fn mime(p: &std::path::Path) -> &'static str {
    match util::ext_of(&p.to_string_lossy()).as_str() { ".png" => "image/png", ".jpg" | ".jpeg" => "image/jpeg", ".webp" => "image/webp", ".gif" => "image/gif", ".mp3" => "audio/mpeg", _ => "application/octet-stream" }
}
/// "bytes=100-" or "bytes=100-199" → first and last byte.
fn range_of(v: &str, len: u64) -> Option<(u64, u64)> {
    let (a, b) = v.strip_prefix("bytes=")?.split_once('-')?;
    let (start, end) = match (a.parse::<u64>(), b.parse::<u64>()) { (Ok(a), Ok(b)) => (a, b), (Ok(a), _) => (a, len.checked_sub(1)?), (_, Ok(n)) => (len.saturating_sub(n), len.checked_sub(1)?), _ => return None };
    (start <= end && start < len).then(|| (start, end.min(len - 1)))
}
/// studio://localhost/<host>/<path>. Open CORS: the thumbnail editor draws these images into a canvas it must be able to export.
fn serve(req: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    let build = Response::builder().header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
    let missing = || Response::builder().status(StatusCode::NOT_FOUND).header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*").body(b"not found".to_vec()).unwrap_or_default();
    let path = util::uri_decode(req.uri().path());
    let Some((host, rest)) = path.trim_start_matches('/').split_once('/') else { return missing() };
    if host == "report" { return build.header(header::CONTENT_TYPE, "text/html; charset=utf-8").body(pdf::page().into_bytes()).unwrap_or_default() }
    let Some(file) = studio::media(host, rest) else { return missing() };
    let read = || -> std::io::Result<Response<Vec<u8>>> {
        let mut f = std::fs::File::open(&file)?;
        let len = f.metadata()?.len();
        let b = build.header(header::CONTENT_TYPE, mime(&file)).header(header::ACCEPT_RANGES, "bytes");
        let mut body = vec![];
        let r = match req.headers().get(header::RANGE).and_then(|v| v.to_str().ok()).and_then(|v| range_of(v, len)) {
            Some((a, z)) => { f.seek(SeekFrom::Start(a))?; f.take(z - a + 1).read_to_end(&mut body)?; b.status(StatusCode::PARTIAL_CONTENT).header(header::CONTENT_RANGE, format!("bytes {a}-{z}/{len}")) }
            None => { f.read_to_end(&mut body)?; b }
        };
        r.body(body).map_err(std::io::Error::other)
    };
    read().unwrap_or_else(|_| missing())
}

/* ---------- Requests ---------- */
#[tauri::command]
async fn api(channel: String, args: Vec<Value>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || ipc::dispatch(&channel, args)).await.unwrap_or_else(|e| Err(e.to_string()))
}
/// Same, with a block of bytes: the `x-wavedash` header describes it (channel, arguments, size of each file).
#[tauri::command]
async fn api_files(request: tauri::ipc::Request<'_>) -> Result<Value, String> {
    let head = request.headers().get("x-wavedash").and_then(|h| h.to_str().ok()).map(util::uri_decode).and_then(|h| serde_json::from_str::<Value>(&h).ok()).ok_or("missing header")?;
    let tauri::ipc::InvokeBody::Raw(body) = request.body() else { return Err("bytes expected".into()) };
    let body = body.clone();
    tauri::async_runtime::spawn_blocking(move || ipc::dispatch_files(&head, &body)).await.unwrap_or_else(|e| Err(e.to_string()))
}

/* ---------- Startup and closing ---------- */
/// Path of a .wdsh file passed as an argument (double-click in Explorer).
fn package_arg(args: impl Iterator<Item = String>) -> Option<String> { args.skip(1).find(|a| a.to_lowercase().ends_with(".wdsh") && !a.starts_with("--")) }

/// Closes the application (not just the window).
pub fn quit() {
    if QUITTING.swap(true, Ordering::Relaxed) { return }
    if let Some(w) = window() { let _ = w.hide(); }
    handle().exit(0);
}
fn close_everything() {
    QUITTING.store(true, Ordering::Relaxed);
    isolated::stop();
    studio::stop();
    player::stop();
    replay::stop();
    db::close();
    updater::install_on_quit();
}

fn setup(app: &AppHandle) -> Result<(), Box<dyn std::error::Error>> {
    let _ = APP.set(app.clone());
    util::set_dirs(find_dirs());
    std::fs::create_dir_all(&dirs().data)?;
    system::set_app_id();
    events::connect(
        Box::new(|channel, payload| { if let Some(a) = APP.get() { let _ = a.emit_to("main", channel, payload); } }),
        Box::new(|title, body, silent| system::notify(title, body, silent, show)),
    );
    db::init(&dirs().data.join("wavedash.sqlite"))?;
    let up = manager::sync_bundled();
    if !up.is_empty() { println!("Plugins updated: {}", up.join(", ")) }
    migrations::language_defaults(&system::languages());
    migrations::builtin_brawlhalla();                // refreshed with the other accounts below
    migrations::remove_social_placeholders();
    migrations::enable_timed_out_plugins();
    manager::set_pending_file(package_arg(std::env::args()));
    create_window(app)?;
    create_tray(app)?;
    system::set_autostart(db::get_settings().flag("startWithWindows"));

    std::thread::spawn(scheduler::refresh_all);
    scheduler::start();
    studio::start();
    updater::start();
    // Silent plugin updates from the catalog when the permissions are identical, at startup then every 3 h: a plugin
    // published to the catalog arrives without restarting the app.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(20));
        loop {
            let up = manager::sync_catalog();
            if !up.is_empty() { println!("Catalog: {}", up.join(", ")); events::emit("data:updated", Value::Null) }
            std::thread::sleep(Duration::from_secs(3 * 3600));
        }
    });
    Ok(())
}

pub fn run() {
    // Part of Windows 11 and of up-to-date Windows 10, but it can be missing from others.
    if tauri::webview_version().is_err() {
        if system::ask(labels::webview_missing(labels::detect_lang(&system::languages()))) { system::open_url("https://developer.microsoft.com/microsoft-edge/webview2/consumer/") }
        return;
    }
    let mut b = tauri::Builder::default().plugin(tauri_plugin_dialog::init());
    // Only one instance at a time (tests with their own data folder excepted).
    if test_folder().is_none() {
        b = b.plugin(tauri_plugin_single_instance::init(|_, args, _| {
            if let Some(f) = package_arg(args.into_iter()) { events::emit("plugin:file", json!(f)) }
            show();
        }));
    }
    b.register_asynchronous_uri_scheme_protocol("studio", |_, req, out| { std::thread::spawn(move || out.respond(serve(&req))); })
        .register_asynchronous_uri_scheme_protocol("film", |_, req, out| { std::thread::spawn(move || {
            let b = Response::builder().header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*");
            out.respond(match replay::serve(req.uri().path()) { Some((t, d)) => b.header(header::CONTENT_TYPE, t).body(d), None => b.status(StatusCode::NOT_FOUND).body(vec![]) }.unwrap_or_default());
        }); })
        .invoke_handler(tauri::generate_handler![api, api_files])
        .setup(|app| setup(app.handle()))
        .build(tauri::generate_context!())
        .expect("WaveDash could not start")
        .run(|_, e| match e {
            // The application stays in the tray when its window is gone.
            RunEvent::ExitRequested { api, code: None, .. } if !QUITTING.load(Ordering::Relaxed) => api.prevent_exit(),
            RunEvent::Exit => close_everything(),
            _ => {}
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn byte_ranges() {
        assert_eq!(range_of("bytes=0-", 10), Some((0, 9)));
        assert_eq!(range_of("bytes=2-4", 10), Some((2, 4)));
        assert_eq!(range_of("bytes=-3", 10), Some((7, 9)));
        assert_eq!(range_of("bytes=4-99", 10), Some((4, 9)));
        assert_eq!(range_of("bytes=10-", 10), None);
        assert_eq!(range_of("x", 10), None);
    }
    #[test]
    fn package_argument() {
        let a = |l: &[&str]| package_arg(l.iter().map(|s| s.to_string()));
        assert_eq!(a(&["wavedash.exe", r"C:\x\Plugin.WDSH"]).as_deref(), Some(r"C:\x\Plugin.WDSH"));
        assert_eq!(a(&["x.wdsh", "--y.wdsh"]), None);
    }
}
