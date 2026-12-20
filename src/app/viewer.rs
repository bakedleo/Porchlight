//! The all-camera viewer: one window, every camera live in a grid (doorbells in a portrait
//! column). Alerting tiles get an orange border. Click a tile to enlarge it, click again to go
//! back; double-click or F11 for full screen; Esc leaves full screen.

use crate::app::gdi::{self, color, Fonts};
use crate::app::mpv::Player;
use crate::app::sys::wide;
use crate::app::ui_queue::{push, Cmd};
use porchlight::core::placement::{viewer_grid, Rect};
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::WindowsAndMessaging::*;

#[derive(Debug, Clone)]
pub enum ViewerCmd {
    Click(usize),
    DoubleClick(usize),
    FullScreen,
    Escape,
    Closed,
    Mpv(usize),
}

pub struct Tile {
    pub camera_id: String,
    pub name: String,
    pub portrait: bool,
    pub alerting: bool,
    pub notice: Option<String>,
    pub player: Option<Player>,
    pub hwnd: HWND,
    pub video: HWND,
    pub url: Option<String>,
    pub retry_at: Option<u64>,
    /// Set while a stream is loading; a watchdog acts if no picture comes.
    pub waiting_since: Option<u64>,
}

pub struct Viewer {
    pub hwnd: HWND,
    pub tiles: Vec<Tile>,
    pub enlarged: Option<usize>,
    pub fullscreen: Option<(WINDOW_STYLE, RECT)>,
}

thread_local! {
    static STATE: RefCell<Option<Rc<RefCell<Vec<TileInfo>>>>> = const { RefCell::new(None) };
}

/// What tile windows need to paint (kept apart from the Viewer so painting never borrows it).
#[derive(Clone)]
struct TileInfo {
    hwnd: isize,
    name: String,
    alerting: bool,
    notice: Option<String>,
}

const CLASS: &str = "PorchlightViewer";
const TILE: &str = "PorchlightTile";

fn register() {
    crate::app::camview::register();
    thread_local!(static DONE: RefCell<bool> = const { RefCell::new(false) });
    DONE.with(|d| {
        if *d.borrow() {
            return;
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let c = wide(CLASS);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(viewer_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: CreateSolidBrush(color::BG_DARK),
                lpszClassName: PCWSTR(c.as_ptr()),
                hIcon: crate::app::tray::app_icon(),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let t = wide(TILE);
            let tc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(tile_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_HAND).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: PCWSTR(t.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&tc);
        }
        *d.borrow_mut() = true;
    });
}

fn label_h(s: f32) -> i32 {
    (24.0 * s) as i32
}

fn border(s: f32) -> i32 {
    (3.0 * s) as i32
}

impl Viewer {
    /// `cams`: (id, name, portrait). `r` = window rect, or None for a default size.
    pub fn open(cams: &[(String, String, bool)], r: Option<Rect>) -> Viewer {
        register();
        let info = Rc::new(RefCell::new(Vec::<TileInfo>::new()));
        STATE.with(|s| *s.borrow_mut() = Some(info.clone()));
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let c = wide(CLASS);
            let title = wide("Porchlight - All cameras");
            let (x, y, w, h) = match r {
                Some(r) if r.w > 200 && r.h > 150 => (r.x, r.y, r.w, r.h),
                _ => (CW_USEDEFAULT, CW_USEDEFAULT, 1500, 720),
            };
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                PCWSTR(c.as_ptr()),
                PCWSTR(title.as_ptr()),
                WS_OVERLAPPEDWINDOW | WS_CLIPCHILDREN,
                x,
                y,
                w,
                h,
                None,
                None,
                hinst,
                None,
            )
            .expect("viewer window");
            let t = wide(TILE);
            let mut tiles = vec![];
            for (i, (id, name, portrait)) in cams.iter().enumerate() {
                let tile = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    PCWSTR(t.as_ptr()),
                    PCWSTR::null(),
                    WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN,
                    0,
                    0,
                    10,
                    10,
                    hwnd,
                    HMENU(i as *mut _),
                    hinst,
                    None,
                )
                .expect("tile");
                // the video child: clicks fall through to the tile
                let vcls = wide("PorchlightVideo");
                let video = CreateWindowExW(WINDOW_EX_STYLE::default(), PCWSTR(vcls.as_ptr()), PCWSTR::null(), WS_CHILD | WS_VISIBLE, 0, 0, 10, 10, tile, None, hinst, None).unwrap_or_default();
                tiles.push(Tile {
                    camera_id: id.clone(),
                    name: name.clone(),
                    portrait: *portrait,
                    alerting: false,
                    notice: Some("Connecting...".into()),
                    player: None,
                    hwnd: tile,
                    video,
                    url: None,
                    retry_at: None,
                    waiting_since: None,
                });
            }
            let v = Viewer { hwnd, tiles, enlarged: None, fullscreen: None };
            v.sync_info();
            v.layout();
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            v
        }
    }

    fn sync_info(&self) {
        STATE.with(|s| {
            if let Some(info) = s.borrow().as_ref() {
                if let Ok(mut i) = info.try_borrow_mut() {
                    *i = self.tiles.iter().map(|t| TileInfo { hwnd: t.hwnd.0 as isize, name: t.name.clone(), alerting: t.alerting, notice: t.notice.clone() }).collect();
                }
            }
        });
    }

    pub fn layout(&self) {
        unsafe {
            let mut cr = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut cr);
            let s = GetDpiForWindow(self.hwnd) as f32 / 96.0;
            let gap = (4.0 * s) as i32;
            let area = Rect::new(gap, gap, cr.right - 2 * gap, cr.bottom - 2 * gap);
            let rects: Vec<Option<Rect>> = match self.enlarged {
                Some(e) => (0..self.tiles.len()).map(|i| if i == e { Some(area) } else { None }).collect(),
                None => {
                    let land: Vec<usize> = (0..self.tiles.len()).filter(|&i| !self.tiles[i].portrait).collect();
                    let port: Vec<usize> = (0..self.tiles.len()).filter(|&i| self.tiles[i].portrait).collect();
                    let (lr, pr) = viewer_grid(area, land.len(), port.len(), gap);
                    let mut out = vec![None; self.tiles.len()];
                    for (k, &i) in land.iter().enumerate() {
                        out[i] = lr.get(k).copied();
                    }
                    for (k, &i) in port.iter().enumerate() {
                        out[i] = pr.get(k).copied();
                    }
                    out
                }
            };
            for (t, r) in self.tiles.iter().zip(rects) {
                match r {
                    Some(r) => {
                        let _ = SetWindowPos(t.hwnd, None, r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                        let b = border(s);
                        let lh = label_h(s);
                        let _ = SetWindowPos(t.video, None, b, b + lh, (r.w - 2 * b).max(1), (r.h - 2 * b - lh).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
                    }
                    None => {
                        let _ = ShowWindow(t.hwnd, SW_HIDE);
                    }
                }
            }
            let _ = InvalidateRect(self.hwnd, None, true);
        }
    }

    pub fn play(&mut self, i: usize, url: &str) {
        let Some(t) = self.tiles.get_mut(i) else { return };
        t.url = Some(url.to_string());
        if t.player.is_none() {
            match Player::new(t.video.0 as isize, &crate::app::mpv::live_options(true)) {
                Ok(p) => {
                    p.set_wakeup(tile_wakeup, t.hwnd.0);
                    t.player = Some(p);
                }
                Err(e) => {
                    t.notice = Some(format!("Video unavailable: {e:#}"));
                    self.sync_info();
                    return;
                }
            }
        }
        if let Some(p) = &t.player {
            crate::app::mpv::load_stream(p, url);
            t.waiting_since = Some(crate::app::sys::mono_ms());
        }
    }

    pub fn set_notice(&mut self, i: usize, n: Option<String>) {
        if let Some(t) = self.tiles.get_mut(i) {
            t.notice = n;
            unsafe {
                let _ = InvalidateRect(t.hwnd, None, true);
            }
        }
        self.sync_info();
    }

    pub fn set_alerting(&mut self, camera: &str, on: bool) {
        let mut changed = false;
        for t in self.tiles.iter_mut().filter(|t| t.camera_id == camera) {
            if t.alerting != on {
                t.alerting = on;
                changed = true;
                unsafe {
                    let _ = InvalidateRect(t.hwnd, None, true);
                }
            }
        }
        if changed {
            self.sync_info();
        }
    }

    pub fn has_camera(&self, camera: &str) -> bool {
        self.tiles.iter().any(|t| t.camera_id == camera)
    }

    pub fn mpv_events(&mut self, i: usize, now: u64) {
        let mut evs = vec![];
        if let Some(p) = self.tiles.get(i).and_then(|t| t.player.as_ref()) {
            while let Some(e) = p.next_event() {
                evs.push(e);
            }
        }
        for (id, extra) in evs {
            match id {
                crate::app::mpv::EV_PLAYBACK_RESTART => {
                    if let Some(t) = self.tiles.get_mut(i) {
                        t.waiting_since = None;
                    }
                    self.set_notice(i, None)
                }
                crate::app::mpv::EV_END_FILE => {
                    if let Some((reason, _)) = extra {
                        if reason == crate::app::mpv::END_REASON_ERROR || reason == crate::app::mpv::END_REASON_EOF {
                            self.set_notice(i, Some("Video lost. Retrying...".into()));
                            if let Some(t) = self.tiles.get_mut(i) {
                                t.retry_at = Some(now + 3000);
                                t.waiting_since = None;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
    }

    pub fn tick(&mut self, now: u64) {
        let mut changed = false;
        for t in self.tiles.iter_mut() {
            if let (Some(at), Some(url)) = (t.retry_at, t.url.clone()) {
                if now >= at {
                    t.retry_at = None;
                    if let Some(p) = &t.player {
                        crate::app::mpv::load_stream(p, &url);
                        t.waiting_since = Some(now);
                    }
                }
            }
            if let (Some(since), Some(url)) = (t.waiting_since, t.url.clone()) {
                if now >= since + crate::app::camview::WATCHDOG_MS {
                    log::info!("{}: no picture after 15 s, reloading", t.name);
                    t.notice = Some(crate::app::camview::NO_PICTURE.into());
                    changed = true;
                    if let Some(p) = &t.player {
                        crate::app::mpv::load_stream(p, &url);
                    }
                    t.waiting_since = Some(now);
                    unsafe {
                        let _ = InvalidateRect(t.hwnd, None, true);
                    }
                }
            }
        }
        if changed {
            self.sync_info();
        }
    }

    pub fn click(&mut self, i: usize) {
        self.enlarged = if self.enlarged == Some(i) { None } else { Some(i) };
        self.layout();
    }

    pub fn toggle_fullscreen(&mut self) {
        unsafe {
            match self.fullscreen.take() {
                Some((style, r)) => {
                    SetWindowLongPtrW(self.hwnd, GWL_STYLE, style.0 as isize);
                    let _ = SetWindowPos(self.hwnd, HWND_NOTOPMOST, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED);
                }
                None => {
                    let style = WINDOW_STYLE(GetWindowLongPtrW(self.hwnd, GWL_STYLE) as u32);
                    let mut r = RECT::default();
                    let _ = GetWindowRect(self.hwnd, &mut r);
                    self.fullscreen = Some((style, r));
                    let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                    let _ = GetMonitorInfoW(mon, &mut mi);
                    SetWindowLongPtrW(self.hwnd, GWL_STYLE, ((style & !WS_OVERLAPPEDWINDOW) | WS_POPUP).0 as isize);
                    let m = mi.rcMonitor;
                    let _ = SetWindowPos(self.hwnd, HWND_TOP, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED);
                }
            }
        }
        self.layout();
    }

    pub fn window_rect(&self) -> Rect {
        let r = match self.fullscreen {
            Some((_, r)) => r,
            None => {
                let mut r = RECT::default();
                unsafe {
                    let _ = GetWindowRect(self.hwnd, &mut r);
                }
                r
            }
        };
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    pub fn close(mut self) {
        for t in self.tiles.iter_mut() {
            t.player = None;
        }
        STATE.with(|s| *s.borrow_mut() = None);
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }

    pub fn focus(&self) {
        unsafe {
            if IsIconic(self.hwnd).as_bool() {
                let _ = ShowWindow(self.hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(self.hwnd);
        }
    }
}

unsafe extern "C" fn tile_wakeup(data: *mut std::ffi::c_void) {
    let _ = PostMessageW(HWND(data), crate::app::camview::WM_MPV, WPARAM(0), LPARAM(0));
}

fn tile_index(hwnd: HWND) -> usize {
    unsafe { GetDlgCtrlID(hwnd) as usize }
}

unsafe extern "system" fn viewer_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            push(Cmd::Viewer(ViewerCmd::Mpv(usize::MAX))); // relayout via the app
            LRESULT(0)
        }
        WM_KEYDOWN => {
            match wp.0 as u32 {
                0x7A => push(Cmd::Viewer(ViewerCmd::FullScreen)), // F11
                0x1B => push(Cmd::Viewer(ViewerCmd::Escape)),
                _ => {}
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            push(Cmd::Viewer(ViewerCmd::Closed));
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            mm.ptMinTrackSize = POINT { x: 400, y: 260 };
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe extern "system" fn tile_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let s = GetDpiForWindow(hwnd) as f32 / 96.0;
            let info = STATE.with(|st| st.borrow().as_ref().and_then(|i| i.try_borrow().ok().and_then(|v| v.iter().find(|t| t.hwnd == hwnd.0 as isize).cloned())));
            let buf = gdi::Buffer::new(dc, cr.right, cr.bottom);
            let alerting = info.as_ref().map(|i| i.alerting).unwrap_or(false);
            gdi::fill(buf.dc, cr, if alerting { color::ORANGE } else { color::LINE });
            let b = border(s);
            gdi::fill(buf.dc, gdi::rect(b, b, cr.right - b, cr.bottom - b), color::BG);
            if let Some(i) = &info {
                let f = Fonts::new(s);
                gdi::text(buf.dc, f.chip, &i.name, gdi::rect(b + (8.0 * s) as i32, b, cr.right - b, b + label_h(s)), color::TEXT, gdi::LEFT_MID);
                if let Some(n) = &i.notice {
                    gdi::fill(buf.dc, gdi::rect(b, b + label_h(s), cr.right - b, cr.bottom - b), COLORREF(0));
                    gdi::text(buf.dc, f.small, n, gdi::rect(b, b + label_h(s), cr.right - b, cr.bottom - b), color::TEXT_DIM, gdi::CENTER);
                }
            }
            buf.blit(dc, cr.right, cr.bottom);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_LBUTTONUP => {
            push(Cmd::Viewer(ViewerCmd::Click(tile_index(hwnd))));
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            push(Cmd::Viewer(ViewerCmd::DoubleClick(tile_index(hwnd))));
            LRESULT(0)
        }
        m if m == crate::app::camview::WM_MPV => {
            push(Cmd::Viewer(ViewerCmd::Mpv(tile_index(hwnd))));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
