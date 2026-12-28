//! Small Windows helpers: paths, logging, DPAPI, autostart, opening URLs, wide strings.

use anyhow::{anyhow, Result};
use base64::Engine;
use std::fs::OpenOptions;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use windows::core::{HSTRING, PCWSTR};
use windows::Win32::Foundation::{HLOCAL, LocalFree};
use windows::Win32::Security::Cryptography::{CryptProtectData, CryptUnprotectData, CRYPT_INTEGER_BLOB};
use porchlight::core::monitor::MonitorId;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}
/// %AppData%\Porchlight (settings); PORCHLIGHT_HOME overrides it for tests.
pub fn config_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("PORCHLIGHT_HOME") {
        let d = PathBuf::from(h).join("config");
        let _ = std::fs::create_dir_all(&d);
        return d;
    }
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("Porchlight");
    let _ = std::fs::create_dir_all(&d);
    d
}

/// %LocalAppData%\Porchlight (log, thumbnails, update staging).
pub fn data_dir() -> PathBuf {
    if let Some(h) = std::env::var_os("PORCHLIGHT_HOME") {
        let d = PathBuf::from(h).join("data");
        let _ = std::fs::create_dir_all(&d);
        return d;
    }
    let base = std::env::var_os("LOCALAPPDATA").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let d = base.join("Porchlight");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub fn exe_dir() -> PathBuf {
    std::env::current_exe().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| PathBuf::from("."))
}

// ---------------------------------------------------------------- logging

struct FileLog {
    file: Mutex<Option<std::fs::File>>,
}

impl log::Log for FileLog {
    fn enabled(&self, m: &log::Metadata) -> bool {
        m.level() <= log::Level::Info || m.target().starts_with("porchlight")
    }
    fn log(&self, r: &log::Record) {
        if !self.enabled(r.metadata()) {
            return;
        }
        let line = format!("{} {:5} {}: {}\n", chrono::Local::now().format("%Y-%m-%d %H:%M:%S%.3f"), r.level(), r.target(), r.args());
        if let Ok(mut g) = self.file.lock() {
            if let Some(f) = g.as_mut() {
                let _ = f.write_all(line.as_bytes());
            }
        }
        if cfg!(debug_assertions) {
            eprint!("{line}");
        }
    }
    fn flush(&self) {}
}

pub fn init_logging() {
    let path = data_dir().join("porchlight.log");
    // keep the log small: start over above 2 MB, keeping one old copy
    if std::fs::metadata(&path).map(|m| m.len() > 2_000_000).unwrap_or(false) {
        let _ = std::fs::rename(&path, data_dir().join("porchlight.old.log"));
    }
    let file = OpenOptions::new().create(true).append(true).open(&path).ok();
    let logger = Box::leak(Box::new(FileLog { file: Mutex::new(file) }));
    let _ = log::set_logger(logger);
    log::set_max_level(log::LevelFilter::Debug);
}

// ---------------------------------------------------------------- DPAPI

pub fn protect(plain: &str) -> Result<String> {
    if plain.is_empty() {
        return Ok(String::new());
    }
    unsafe {
        let bytes = plain.as_bytes();
        let input = CRYPT_INTEGER_BLOB { cbData: bytes.len() as u32, pbData: bytes.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptProtectData(&input, &HSTRING::from("Porchlight"), None, None, None, 0, &mut out)?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as _));
        Ok(base64::engine::general_purpose::STANDARD.encode(v))
    }
}

pub fn unprotect(enc: &str) -> Result<String> {
    if enc.is_empty() {
        return Ok(String::new());
    }
    let data = base64::engine::general_purpose::STANDARD.decode(enc)?;
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        CryptUnprotectData(&input, None, None, None, None, 0, &mut out).map_err(|e| anyhow!("cannot decrypt (made on another PC or user?): {e}"))?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(HLOCAL(out.pbData as _));
        Ok(String::from_utf8(v)?)
    }
}

// ---------------------------------------------------------------- autostart

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn autostart_enabled() -> bool {
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), 0, KEY_READ, &mut key).is_err() {
            return false;
        }
        let ok = RegQueryValueExW(key, &HSTRING::from("Porchlight"), None, None, None, None).is_ok();
        let _ = RegCloseKey(key);
        ok
    }
}

pub fn set_autostart(on: bool) -> Result<()> {
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(RUN_KEY), 0, KEY_SET_VALUE, &mut key).ok()?;
        let r = if on {
            let exe = std::env::current_exe()?;
            let v = wide(&format!("\"{}\" --autostart", exe.display()));
            let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
            RegSetValueExW(key, &HSTRING::from("Porchlight"), 0, REG_SZ, Some(bytes))
        } else {
            RegDeleteValueW(key, &HSTRING::from("Porchlight"))
        };
        let _ = RegCloseKey(key);
        r.ok()?;
        Ok(())
    }
}

pub fn open_url(url: &str) {
    let u = wide(url);
    let verb = wide("open");
    unsafe {
        ShellExecuteW(None, PCWSTR(verb.as_ptr()), PCWSTR(u.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
    }
}

/// For a text file without an extension, which Windows would ask about.
pub fn open_in_notepad(path: &Path) {
    let notepad = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows")).join("System32").join("notepad.exe");
    if let Err(e) = std::process::Command::new(notepad).arg(path).spawn() {
        log::warn!("open {}: {e}", path.display());
    }
}

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// Monotonic milliseconds since the app started.
pub fn mono_ms() -> u64 {
    use std::sync::OnceLock;
    use std::time::Instant;
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

// ---------------------------------------------------------------- monitors and dialogs

#[derive(Debug, Clone)]
pub struct Monitor {
    pub device: String,
    pub work: porchlight::core::placement::Rect,
    pub full: porchlight::core::placement::Rect,
    pub primary: bool,
}

pub fn monitors() -> Vec<Monitor> {
    use windows::Win32::Foundation::{BOOL, LPARAM, RECT};
    use windows::Win32::Graphics::Gdi::*;
    unsafe extern "system" fn cb(h: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> BOOL {
        let out = &mut *(data.0 as *mut Vec<Monitor>);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        if GetMonitorInfoW(h, &mut mi as *mut _ as *mut MONITORINFO).as_bool() {
            let r = |r: RECT| porchlight::core::placement::Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
            let len = mi.szDevice.iter().position(|&c| c == 0).unwrap_or(mi.szDevice.len());
            out.push(Monitor {
                device: String::from_utf16_lossy(&mi.szDevice[..len]),
                work: r(mi.monitorInfo.rcWork),
                full: r(mi.monitorInfo.rcMonitor),
                primary: mi.monitorInfo.dwFlags & 1 != 0,
            });
        }
        true.into()
    }
    let mut out: Vec<Monitor> = vec![];
    unsafe {
        let _ = EnumDisplayMonitors(None, None, Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// The names and lasting ids of `all`, in the same order.
pub fn monitor_ids(all: &[Monitor]) -> Vec<MonitorId> {
    use windows::Win32::Graphics::Gdi::{EnumDisplayDevicesW, DISPLAY_DEVICEW};
    const INTERFACE_NAME: u32 = 1; // EDD_GET_DEVICE_INTERFACE_NAME
    all.iter()
        .map(|m| {
            let name = wide(&m.device);
            let mut d = DISPLAY_DEVICEW { cb: std::mem::size_of::<DISPLAY_DEVICEW>() as u32, ..Default::default() };
            let ok = unsafe { EnumDisplayDevicesW(PCWSTR(name.as_ptr()), 0, &mut d, INTERFACE_NAME) }.as_bool();
            let len = d.DeviceID.iter().position(|&c| c == 0).unwrap_or(d.DeviceID.len());
            MonitorId { device: m.device.clone(), id: if ok { String::from_utf16_lossy(&d.DeviceID[..len]) } else { String::new() }, primary: m.primary }
        })
        .collect()
}

/// The monitor chosen in Settings, while it is connected.
pub fn chosen_monitor(device: &str, id: &str) -> Option<Monitor> {
    if device.is_empty() && id.is_empty() {
        return None;
    }
    let all = monitors();
    let i = porchlight::core::monitor::find(&monitor_ids(&all), device, id)?;
    all.get(i).cloned()
}

/// The monitor named `device`, else the primary one.
pub fn monitor_for(device: &str) -> Monitor {
    let all = monitors();
    all.iter()
        .find(|m| !device.is_empty() && m.device == device)
        .or_else(|| all.iter().find(|m| m.primary))
        .or(all.first())
        .cloned()
        .unwrap_or(Monitor {
            device: String::new(),
            work: porchlight::core::placement::Rect::new(0, 0, 1920, 1040),
            full: porchlight::core::placement::Rect::new(0, 0, 1920, 1080),
            primary: true,
        })
}

/// DPI scale of the monitor holding `r`.
pub fn scale_at(r: porchlight::core::placement::Rect) -> f32 {
    dpi_at(r) as f32 / 96.0
}

pub fn dpi_at(r: porchlight::core::placement::Rect) -> u32 {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    unsafe {
        let m = MonitorFromPoint(POINT { x: r.x + r.w / 2, y: r.y + r.h / 2 }, MONITOR_DEFAULTTOPRIMARY);
        let (mut x, mut y) = (96u32, 96u32);
        let _ = GetDpiForMonitor(m, MDT_EFFECTIVE_DPI, &mut x, &mut y);
        x
    }
}

/// Open or save file dialog over the window `owner`; call it on a thread of its own, as alerts go
/// on while it is open. `filter`: pairs of (description, pattern) like ("Sounds", "*.wav;*.mp3").
pub fn file_dialog(owner: isize, save: bool, title: &str, filter: &[(&str, &str)], default_name: &str) -> Option<PathBuf> {
    use windows::core::PWSTR;
    use windows::Win32::UI::Controls::Dialogs::*;
    let mut f: Vec<u16> = vec![];
    for (d, p) in filter {
        f.extend(d.encode_utf16());
        f.push(0);
        f.extend(p.encode_utf16());
        f.push(0);
    }
    f.push(0);
    let mut buf = vec![0u16; 1024];
    for (i, c) in default_name.encode_utf16().take(1000).enumerate() {
        buf[i] = c;
    }
    let t = wide(title);
    let ext = wide("json");
    let mut ofn = OPENFILENAMEW {
        lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
        hwndOwner: windows::Win32::Foundation::HWND(owner as *mut _),
        lpstrFilter: PCWSTR(f.as_ptr()),
        lpstrFile: PWSTR(buf.as_mut_ptr()),
        nMaxFile: buf.len() as u32,
        lpstrTitle: PCWSTR(t.as_ptr()),
        lpstrDefExt: if save { PCWSTR(ext.as_ptr()) } else { PCWSTR::null() },
        Flags: if save { OFN_OVERWRITEPROMPT | OFN_NOCHANGEDIR } else { OFN_FILEMUSTEXIST | OFN_NOCHANGEDIR },
        ..Default::default()
    };
    let ok = unsafe { if save { GetSaveFileNameW(&mut ofn).as_bool() } else { GetOpenFileNameW(&mut ofn).as_bool() } };
    if !ok {
        return None;
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(PathBuf::from(String::from_utf16_lossy(&buf[..len])))
}

/// Asks for a folder (the Windows folder picker). Also for a thread of its own.
pub fn folder_dialog(owner: isize, title: &str) -> Option<PathBuf> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::*;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let d: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let opts = d.GetOptions().ok()?;
        d.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
        let t = wide(title);
        let _ = d.SetTitle(PCWSTR(t.as_ptr()));
        d.Show(windows::Win32::Foundation::HWND(owner as *mut _)).ok()?;
        let item = d.GetResult().ok()?;
        let p = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// Asks where to save a file. `Ok(None)`: the user closed the dialog. Call it on a thread of its
/// own: alerts go on while it is open.
pub fn save_dialog(owner: isize, title: &str, name: &str, kind: &str, ext: &str) -> anyhow::Result<Option<PathBuf>> {
    use windows::Win32::System::Com::*;
    use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
    use windows::Win32::UI::Shell::*;
    unsafe {
        CoInitializeEx(None, COINIT_APARTMENTTHREADED).ok()?;
        let r = (|| -> anyhow::Result<Option<PathBuf>> {
            let d: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = d.GetOptions()?;
            d.SetOptions(opts | FOS_OVERWRITEPROMPT | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            let (title, name, kind, spec, ext) = (wide(title), wide(name), wide(kind), wide(&format!("*.{ext}")), wide(ext));
            d.SetTitle(PCWSTR(title.as_ptr()))?;
            d.SetFileName(PCWSTR(name.as_ptr()))?;
            d.SetFileTypes(&[COMDLG_FILTERSPEC { pszName: PCWSTR(kind.as_ptr()), pszSpec: PCWSTR(spec.as_ptr()) }])?;
            d.SetDefaultExtension(PCWSTR(ext.as_ptr()))?;
            if let Ok(v) = SHGetKnownFolderItem::<_, IShellItem>(&FOLDERID_Videos, KF_FLAG_DEFAULT, None) {
                let _ = d.SetDefaultFolder(&v); // until the user picks another; Windows remembers that
            }
            match d.Show(windows::Win32::Foundation::HWND(owner as *mut _)) {
                Err(e) if e.code() == windows::core::HRESULT(0x800704C7u32 as i32) => return Ok(None), // cancelled
                r => r?,
            }
            let p = d.GetResult()?.GetDisplayName(SIGDN_FILESYSPATH)?;
            let s = p.to_string();
            CoTaskMemFree(Some(p.0 as *const _));
            Ok(Some(PathBuf::from(s?)))
        })();
        CoUninitialize();
        r
    }
}

/// Shows a message, and does not wait for the user to close it.
pub fn message_box(text: &str) {
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONINFORMATION, MB_OK, MB_SETFOREGROUND};
    let t = wide(text);
    let c = wide("Porchlight");
    std::thread::spawn(move || unsafe {
        MessageBoxW(None, PCWSTR(t.as_ptr()), PCWSTR(c.as_ptr()), MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND);
    });
}

const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\{570646CF-8F56-4BCB-851C-9024A1AB3BB3}_is1";

fn reg_read_string(key: HKEY, name: &str) -> Option<String> {
    unsafe {
        let mut len = 0u32;
        RegQueryValueExW(key, &HSTRING::from(name), None, None, None, Some(&mut len)).ok().ok()?;
        let mut buf = vec![0u16; (len as usize / 2) + 1];
        let mut len2 = (buf.len() * 2) as u32;
        RegQueryValueExW(key, &HSTRING::from(name), None, None, Some(buf.as_mut_ptr() as *mut u8), Some(&mut len2)).ok().ok()?;
        let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        Some(String::from_utf16_lossy(&buf[..n]))
    }
}

/// When this copy was put in place by the installer, keeps the version shown in
/// Apps and Features in step after a self-update (the updater swaps files in the install folder).
pub fn sync_installed_version() {
    if set_uninstall_values(&[("DisplayVersion", porchlight::VERSION), ("DisplayName", "Porchlight")]) {
        log::info!("Apps and Features entry now shows {}", porchlight::VERSION);
        // Windows caches an exe's icon by path: after an update it must look again
        if let Ok(exe) = std::env::current_exe() {
            crate::app::shortcuts::refresh(&exe);
            crate::app::shortcuts::refresh_all();
        }
    }
}

/// The icon of Porchlight in the list of installed apps.
pub fn set_installed_icon(ico: &std::path::Path) {
    set_uninstall_values(&[("DisplayIcon", &ico.to_string_lossy())]);
}

/// The uninstaller Windows starts for this copy.
pub fn installed_uninstaller() -> Option<PathBuf> {
    let s = reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, "UninstallString")?;
    let p = PathBuf::from(s.trim().trim_matches('"'));
    let ours = p.file_name()?.to_string_lossy().to_lowercase();
    (ours.starts_with("unins") && ours.ends_with(".exe")).then_some(p)
}

/// True when this exe is the one the installer put on this PC.
pub fn is_installed_copy() -> bool {
    let Some(loc) = reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, "InstallLocation").filter(|l| !l.is_empty()) else { return false };
    PathBuf::from(loc.trim_end_matches('\\')).canonicalize().ok() == exe_dir().canonicalize().ok()
}

/// Writes values of the installer's entry in Windows; only from the installed copy, and only when
/// one differs. True when written.
fn set_uninstall_values(values: &[(&str, &str)]) -> bool {
    if !is_installed_copy() || values.iter().all(|(n, v)| reg_string(HKEY_CURRENT_USER, UNINSTALL_KEY, n).as_deref() == Some(*v)) {
        return false;
    }
    unsafe {
        let mut key = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, &HSTRING::from(UNINSTALL_KEY), 0, KEY_SET_VALUE, &mut key).is_err() {
            return false;
        }
        for (name, value) in values {
            let v = wide(value);
            let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
            let _ = RegSetValueExW(key, &HSTRING::from(*name), 0, REG_SZ, Some(bytes));
        }
        let _ = RegCloseKey(key);
    }
    true
}

/// Reads a string value under `root\path` (None if missing).
pub fn reg_string(root: HKEY, path: &str, name: &str) -> Option<String> {
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(root, &HSTRING::from(path), 0, KEY_READ, &mut key).ok().ok()?;
        let v = reg_read_string(key, name);
        let _ = RegCloseKey(key);
        v
    }
}

/// Reads a DWORD value under `root\path` (None if missing).
pub fn reg_dword(root: HKEY, path: &str, name: &str) -> Option<u32> {
    unsafe {
        let mut key = HKEY::default();
        RegOpenKeyExW(root, &HSTRING::from(path), 0, KEY_READ, &mut key).ok().ok()?;
        let mut v = 0u32;
        let mut len = 4u32;
        let r = RegQueryValueExW(key, &HSTRING::from(name), None, None, Some(&mut v as *mut u32 as *mut u8), Some(&mut len));
        let _ = RegCloseKey(key);
        r.ok().ok().map(|_| v)
    }
}

/// The user's Pictures\Porchlight folder (created on demand).
pub fn snapshots_dir() -> PathBuf {
    let base = std::env::var_os("USERPROFILE").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    let pics = known_pictures().unwrap_or_else(|| base.join("Pictures"));
    let d = pics.join("Porchlight");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn known_pictures() -> Option<PathBuf> {
    use windows::Win32::UI::Shell::{FOLDERID_Pictures, SHGetKnownFolderPath, KF_FLAG_DEFAULT};
    unsafe {
        let p = SHGetKnownFolderPath(&FOLDERID_Pictures, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        windows::Win32::System::Com::CoTaskMemFree(Some(p.0 as *const _));
        s.map(PathBuf::from)
    }
}

/// True when `root` is the top-level window the user sees at screen point `pt`. Unlike
/// WindowFromPoint, this skips cloaked windows (on another virtual desktop, or hidden by
/// the shell) that would otherwise count as covering ours.
pub fn is_top_window_at(root: windows::Win32::Foundation::HWND, pt: windows::Win32::Foundation::POINT) -> bool {
    use windows::Win32::Foundation::{HWND, RECT};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::UI::WindowsAndMessaging::*;
    unsafe {
        let w = WindowFromPoint(pt);
        if !w.0.is_null() && (w == root || GetAncestor(w, GA_ROOT) == root) {
            return true;
        }
        // walk the top-level windows from the top of the z-order
        let mut h = GetTopWindow(None).unwrap_or(HWND::default());
        let mut guard = 0;
        while !h.0.is_null() && guard < 2000 {
            guard += 1;
            if h == root {
                return true;
            }
            if IsWindowVisible(h).as_bool() && !IsIconic(h).as_bool() {
                let mut cloaked: u32 = 0;
                let _ = DwmGetWindowAttribute(h, DWMWA_CLOAKED, &mut cloaked as *mut _ as *mut _, 4);
                let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
                let transparent = ex & WS_EX_TRANSPARENT.0 != 0 && ex & WS_EX_LAYERED.0 != 0;
                let mut r = RECT::default();
                let _ = GetWindowRect(h, &mut r);
                if cloaked == 0 && !transparent && pt.x >= r.left && pt.x < r.right && pt.y >= r.top && pt.y < r.bottom {
                    return false;
                }
            }
            h = GetWindow(h, GW_HWNDNEXT).unwrap_or(HWND::default());
        }
        false
    }
}

/// Title bar in the theme's colours (Windows 11; Windows 10 only takes light or dark).
pub fn set_title_bar(hwnd: windows::Win32::Foundation::HWND, dark: bool, bg: u32, text: u32) {
    use windows::Win32::Graphics::Dwm::*;
    let set = |attr, v: u32| unsafe {
        let _ = DwmSetWindowAttribute(hwnd, attr, &v as *const u32 as *const _, 4);
    };
    set(DWMWA_USE_IMMERSIVE_DARK_MODE, dark as u32);
    set(DWMWA_CAPTION_COLOR, crate::app::overlay::colorref(bg).0);
    set(DWMWA_TEXT_COLOR, crate::app::overlay::colorref(text).0);
}

static STEP: std::sync::Mutex<&str> = std::sync::Mutex::new("");

/// Notes what closing down is doing, for the log if it hangs.
pub fn closing(step: &'static str) {
    if let Ok(mut s) = STEP.lock() {
        *s = step;
    }
}

/// Ends the process in 3 seconds if closing down has not done so by then.
pub fn end_soon() {
    std::thread::spawn(|| {
        std::thread::sleep(std::time::Duration::from_secs(3));
        log::error!("closing hung ({}); ending the process", STEP.lock().map(|s| *s).unwrap_or(""));
        end_process();
    });
}

/// Ends the process once everything is saved and closed. A normal exit runs the unload code of
/// every DLL, and one of them can block there for good: the process stays and keeps the exe locked.
pub fn end_process() -> ! {
    use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    log::logger().flush();
    unsafe {
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::exit(0)
}
