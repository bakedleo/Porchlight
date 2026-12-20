//! Tray icon, its menu, balloon notifications and global hotkeys, on one hidden window.

use crate::app::sys::wide;
use crate::app::ui_queue::{push, Cmd};
use porchlight::core::icon::render_icon;
use std::cell::RefCell;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS, MOD_NOREPEAT};
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 10;
/// Sent by a second Porchlight start: open Settings.
pub const WM_SHOW_SETTINGS: u32 = WM_APP + 11;
const TRAY_ID: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Connected,
    Connecting,
    Error,
}

/// One item of the tray menu.
pub enum MenuItem {
    Item { id: u32, text: String, enabled: bool, checked: bool, bold: bool },
    Sub { text: String, items: Vec<MenuItem> },
    Sep,
}

thread_local! {
    static TRAY: RefCell<Option<Tray>> = const { RefCell::new(None) };
    static TASKBAR_CREATED: RefCell<u32> = const { RefCell::new(0) };
}

pub struct Tray {
    pub hwnd: HWND,
    icon: HICON,
    tip: String,
}

pub fn app_icon() -> HICON {
    make_icon(32, None)
}

pub fn make_icon(size: u32, dot: Option<u32>) -> HICON {
    let px = render_icon(size, dot);
    unsafe {
        let bi = BITMAPV5HEADER {
            bV5Size: std::mem::size_of::<BITMAPV5HEADER>() as u32,
            bV5Width: size as i32,
            bV5Height: -(size as i32),
            bV5Planes: 1,
            bV5BitCount: 32,
            bV5Compression: BI_BITFIELDS,
            bV5RedMask: 0x00ff0000,
            bV5GreenMask: 0x0000ff00,
            bV5BlueMask: 0x000000ff,
            bV5AlphaMask: 0xff000000,
            ..Default::default()
        };
        let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
        let dc = GetDC(None);
        let color = CreateDIBSection(dc, &bi as *const _ as *const BITMAPINFO, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
        ReleaseDC(None, dc);
        if !bits.is_null() {
            std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, px.len());
        }
        let mask = CreateBitmap(size as i32, size as i32, 1, 1, None);
        let info = ICONINFO { fIcon: TRUE, xHotspot: 0, yHotspot: 0, hbmMask: mask, hbmColor: color };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        let _ = DeleteObject(color);
        let _ = DeleteObject(mask);
        icon
    }
}

pub fn create() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let cls = wide("PorchlightTray");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: PCWSTR(cls.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let hwnd = CreateWindowExW(WINDOW_EX_STYLE::default(), PCWSTR(cls.as_ptr()), PCWSTR(cls.as_ptr()), WS_OVERLAPPED, 0, 0, 0, 0, None, None, hinst, None).expect("tray window");
        TASKBAR_CREATED.with(|t| *t.borrow_mut() = RegisterWindowMessageW(PCWSTR(wide("TaskbarCreated").as_ptr())));
        let tray = Tray { hwnd, icon: make_icon(icon_size(), Some(0xf59e0b)), tip: "Porchlight".into() };
        tray.add();
        TRAY.with(|t| *t.borrow_mut() = Some(tray));
    }
}

fn icon_size() -> u32 {
    unsafe { GetSystemMetrics(SM_CXSMICON).max(16) as u32 }
}

fn copy_into(dst: &mut [u16], s: &str) {
    let w: Vec<u16> = s.encode_utf16().take(dst.len() - 1).collect();
    dst[..w.len()].copy_from_slice(&w);
    dst[w.len()] = 0;
}

impl Tray {
    fn data(&self) -> NOTIFYICONDATAW {
        let mut d = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP | NIF_SHOWTIP,
            uCallbackMessage: WM_TRAY,
            hIcon: self.icon,
            ..Default::default()
        };
        copy_into(&mut d.szTip, &self.tip);
        d
    }

    fn add(&self) {
        unsafe {
            let d = self.data();
            let _ = Shell_NotifyIconW(NIM_ADD, &d);
            let mut v = d;
            v.Anonymous.uVersion = NOTIFYICON_VERSION_4;
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &v);
        }
    }
}

pub fn hwnd() -> HWND {
    TRAY.with(|t| t.borrow().as_ref().map(|t| t.hwnd).unwrap_or_default())
}

pub fn set_status(status: Status, tip: &str) {
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().as_mut() {
            let dot = match status {
                Status::Connected => 0x22c55e,
                Status::Connecting => 0xf59e0b,
                Status::Error => 0xef4444,
            };
            let old = t.icon;
            t.icon = make_icon(icon_size(), Some(dot));
            t.tip = tip.chars().take(120).collect();
            unsafe {
                let d = t.data();
                let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
                let _ = DestroyIcon(old);
            }
        }
    });
}

/// A balloon / toast from the tray icon.
pub fn notify(title: &str, body: &str) {
    TRAY.with(|t| {
        if let Some(t) = t.borrow().as_ref() {
            let mut d = t.data();
            d.uFlags = NIF_INFO;
            copy_into(&mut d.szInfoTitle, title);
            copy_into(&mut d.szInfo, body);
            d.dwInfoFlags = NIIF_USER | NIIF_LARGE_ICON;
            d.hBalloonIcon = make_icon(32, None);
            unsafe {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
            }
        }
    });
}

pub fn remove() {
    TRAY.with(|t| {
        if let Some(t) = t.borrow_mut().take() {
            unsafe {
                let d = t.data();
                let _ = Shell_NotifyIconW(NIM_DELETE, &d);
                let _ = DestroyWindow(t.hwnd);
            }
        }
    });
}

/// Registers hotkeys: (id, mods, vk). Returns the ids that failed (taken by another app).
pub fn set_hotkeys(keys: &[(i32, u32, u32)]) -> Vec<i32> {
    let h = hwnd();
    let mut failed = vec![];
    unsafe {
        for id in 1..=20 {
            let _ = UnregisterHotKey(h, id);
        }
        for &(id, mods, vk) in keys {
            if RegisterHotKey(h, id, HOT_KEY_MODIFIERS(mods) | MOD_NOREPEAT, vk).is_err() {
                failed.push(id);
            }
        }
    }
    failed
}

fn build(menu: HMENU, items: &[MenuItem]) {
    unsafe {
        for it in items {
            match it {
                MenuItem::Item { id, text, enabled, checked, bold } => {
                    let w = wide(text);
                    let mut flags = MF_STRING;
                    if !enabled {
                        flags |= MF_GRAYED;
                    }
                    if *checked {
                        flags |= MF_CHECKED;
                    }
                    let _ = AppendMenuW(menu, flags, *id as usize, PCWSTR(w.as_ptr()));
                    if *bold {
                        let _ = SetMenuDefaultItem(menu, *id, 0);
                    }
                }
                MenuItem::Sub { text, items } => {
                    let sub = CreatePopupMenu().unwrap();
                    build(sub, items);
                    let w = wide(text);
                    let _ = AppendMenuW(menu, MF_POPUP | MF_STRING, sub.0 as usize, PCWSTR(w.as_ptr()));
                }
                MenuItem::Sep => {
                    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                }
            }
        }
    }
}

/// Shows a menu at the cursor; the chosen id comes back as Cmd::Menu.
pub fn show_menu(items: Vec<MenuItem>) {
    let h = hwnd();
    unsafe {
        let menu = CreatePopupMenu().unwrap();
        build(menu, &items);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        if let Some((x, y, ms)) = SCRIPTED_MENU.with(|s| s.borrow_mut().take()) {
            pt = POINT { x, y };
            SetTimer(h, 77, ms, Some(end_menu_timer));
        }
        let _ = SetForegroundWindow(h);
        let id = TrackPopupMenuEx(menu, (TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN).0, pt.x, pt.y, h, None);
        let _ = PostMessageW(h, WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(menu);
        if id.0 != 0 {
            push(Cmd::Menu(id.0 as u32));
        }
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let tc = TASKBAR_CREATED.with(|t| *t.borrow());
    if msg == tc && tc != 0 {
        TRAY.with(|t| {
            if let Ok(t) = t.try_borrow() {
                if let Some(t) = t.as_ref() {
                    t.add();
                }
            }
        });
        return LRESULT(0);
    }
    match msg {
        WM_TRAY => {
            let ev = (lp.0 & 0xffff) as u32;
            match ev {
                // Version 4 icons send WM_RBUTTONUP and then WM_CONTEXTMENU (and WM_LBUTTONUP, then
                // NIN_SELECT) for one click: act on one of each, or the menu opens twice.
                WM_CONTEXTMENU => push(Cmd::TrayMenu),
                0x400 | 0x401 => push(Cmd::TrayClick),
                0x405 => push(Cmd::BalloonClick),
                _ => {}
            }
            LRESULT(0)
        }
        WM_SHOW_SETTINGS => {
            push(Cmd::Menu(22));
            LRESULT(0)
        }
        WM_HOTKEY => {
            push(Cmd::Hotkey(wp.0 as i32));
            LRESULT(0)
        }
        WM_POWERBROADCAST => {
            if wp.0 as u32 == PBT_APMRESUMEAUTOMATIC {
                push(Cmd::Resumed);
            }
            LRESULT(1)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

thread_local! {
    /// Test scripts: show the menu at this point and close it after this many ms.
    pub static SCRIPTED_MENU: RefCell<Option<(i32, i32, u32)>> = const { RefCell::new(None) };
}

unsafe extern "system" fn end_menu_timer(h: HWND, _: u32, id: usize, _: u32) {
    let _ = KillTimer(h, id);
    let _ = EndMenu();
}

/// Where the tray icon is on screen, when Windows says (it may be in the overflow area).
pub fn icon_rect() -> Option<porchlight::core::placement::Rect> {
    let hwnd = hwnd();
    let id = NOTIFYICONIDENTIFIER { cbSize: std::mem::size_of::<NOTIFYICONIDENTIFIER>() as u32, hWnd: hwnd, uID: TRAY_ID, ..Default::default() };
    let r = unsafe { Shell_NotifyIconGetRect(&id) }.ok()?;
    if r.right <= r.left {
        return None;
    }
    Some(porchlight::core::placement::Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top))
}
