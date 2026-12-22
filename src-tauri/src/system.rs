//! Windows integration: preferred languages, launch at startup, notifications, opening links and folders.
use crate::util::{dirs, resource};
use std::path::Path;
use windows::core::{w, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Globalization::{GetUserPreferredUILanguages, MUI_LANGUAGE_NAME};
use windows::Win32::UI::Shell::{SetCurrentProcessExplicitAppUserModelID, ShellExecuteW};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, IDYES, MB_ICONINFORMATION, MB_YESNO, SW_SHOWNORMAL};
use winreg::enums::HKEY_CURRENT_USER;
use winreg::RegKey;

/// Identity of the application for Windows (shortcut made by the installer, notifications, taskbar).
pub const APP_ID: &str = "app.wavedash.desktop";

pub fn set_app_id() { unsafe { let _ = SetCurrentProcessExplicitAppUserModelID(&HSTRING::from(APP_ID)); } }

/// Display languages chosen in Windows, preferred first ("fr-FR"…).
pub fn languages() -> Vec<String> {
    let (mut count, mut len) = (0, 0);
    unsafe {
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, None, &mut len).is_err() { return vec![] }
        let mut buf = vec![0u16; len as usize];
        if GetUserPreferredUILanguages(MUI_LANGUAGE_NAME, &mut count, Some(PWSTR(buf.as_mut_ptr())), &mut len).is_err() { return vec![] }
        buf.split(|c| *c == 0).filter(|s| !s.is_empty()).map(String::from_utf16_lossy).collect()
    }
}

/// Windows build number (22621 = Windows 11 22H2).
fn build() -> u32 {
    RegKey::predef(winreg::enums::HKEY_LOCAL_MACHINE).open_subkey(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion").and_then(|k| k.get_value::<String, _>("CurrentBuildNumber")).ok().and_then(|b| b.parse().ok()).unwrap_or(0)
}
/// Native Mica/Acrylic: Windows 11 22H2 or newer.
pub fn has_native_glass() -> bool { static B: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| build() >= 22621); *B }

/// Launch at startup. Same registry value as the versions before 2.0.
pub fn set_autostart(on: bool) {
    if !dirs().packaged { return }
    let Ok((run, _)) = RegKey::predef(HKEY_CURRENT_USER).create_subkey(r"Software\Microsoft\Windows\CurrentVersion\Run") else { return };
    if on {
        let Ok(exe) = std::env::current_exe() else { return };
        let exe = exe.to_string_lossy().into_owned();
        if run.get_value::<String, _>(APP_ID).ok().as_deref() != Some(&exe) { let _ = run.set_value(APP_ID, &exe); }
    } else { let _ = run.delete_value(APP_ID); }
}

/// Folder of the Steam installation, from the registry.
pub fn steam_dir() -> Option<String> { RegKey::predef(HKEY_CURRENT_USER).open_subkey(r"Software\Valve\Steam").ok()?.get_value("SteamPath").ok() }

fn shell_open(target: &HSTRING) { unsafe { ShellExecuteW(None, w!("open"), target, PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL); } }
/// Web page in the user's browser; anything other than http(s) is refused.
pub fn open_url(url: &str) { if url.starts_with("https://") || url.starts_with("http://") { shell_open(&HSTRING::from(url)) } }
pub fn open_folder(p: &Path) { if p.is_dir() { shell_open(&HSTRING::from(p)) } }

/// Lets the window material (Mica/Acrylic) show through the whole page, as Electron did: Windows only draws it in the
/// window frame, which is extended here to the full window.
pub fn extend_frame(hwnd: windows::Win32::Foundation::HWND, on: bool) {
    use windows::Win32::Graphics::Dwm::DwmExtendFrameIntoClientArea;
    use windows::Win32::UI::Controls::MARGINS;
    let m = if on { -1 } else { 0 };
    unsafe { let _ = DwmExtendFrameIntoClientArea(hwnd, &MARGINS { cxLeftWidth: m, cxRightWidth: m, cyTopHeight: m, cyBottomHeight: m }); }
}

/// Question in a plain Windows box, for when the interface cannot be shown.
pub fn ask(text: &str) -> bool { unsafe { MessageBoxW(None, &HSTRING::from(text), w!("WaveDash"), MB_YESNO | MB_ICONINFORMATION) == IDYES } }

/// Windows notification; a click runs `on_click`.
pub fn notify(title: &str, body: &str, silent: bool, on_click: impl Fn() + Send + 'static) {
    use tauri_winrt_notification::{IconCrop, Sound, Toast};
    let t = Toast::new(APP_ID).title(title).text1(body).icon(&resource(&["icon.png"]), IconCrop::Square, "WaveDash").sound(if silent { None } else { Some(Sound::Default) })
        .on_activated(move |_| { on_click(); Ok(()) });
    if let Err(e) = t.show() { eprintln!("notification: {e}") }
}
