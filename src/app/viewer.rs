//! The all-camera viewer: one borderless window, every camera live in a grid (doorbells in a
//! portrait column). Nothing but video until the mouse moves; then names and controls float
//! over the tiles. Click a tile to enlarge it, click again to go back; double-click for full
//! screen. Keys: 1-9 enlarge, 0 / Esc back, arrows step, F full screen, C cycle, T on top.

use crate::app::overlay::{self, glyph, rect, Align, BtnState, Font, Scene, AMBER, AMBER_TEXT, BLACK, WHITE};
use crate::app::surface::{Surface, WM_MPV};
use crate::app::sys::{mono_ms, wide};
use crate::app::ui_queue::{push, Cmd};
use porchlight::core::layout::fit_by_priority;
use porchlight::core::model::AlertType;
use porchlight::core::placement::{viewer_grid, Rect};
use std::cell::RefCell;
use std::collections::HashMap;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

pub use crate::app::overlay::Btn;

#[derive(Debug, Clone)]
pub enum ViewerCmd {
    Click(usize),
    DoubleClick(usize),
    Button(usize, Btn),
    Zoom(usize, f64, i32, i32),
    Pan(usize, i32, i32),
    Menu(usize),
    Key(u32),
    Hover,
    FullScreen,
    Escape,
    Closed,
    Mpv(usize),
    Relayout,
}

pub struct Tile {
    pub camera_id: String,
    pub name: String,
    pub portrait: bool,
    pub alerting: bool,
    pub chips: Vec<AlertType>,
    pub hwnd: HWND,
    pub surface: Surface,
    pub toast: Option<(String, u64)>,
    pub rect: Option<Rect>,
}

pub struct Viewer {
    pub hwnd: HWND,
    pub tiles: Vec<Tile>,
    pub enlarged: Option<usize>,
    pub fullscreen: Option<RECT>,
    pub on_top: bool,
    /// Cycling through the cameras (enlarged), next switch time.
    pub cycle: Option<u64>,
    pub cycle_ms: u64,
    controls: bool,
    last_move: u64,
    last_inside: u64,
    last_cursor: POINT,
    hovered: Option<usize>,
    hot: Option<(usize, Btn)>,
}

thread_local! {
    /// Each tile's last scene, so the tile window can hit-test its buttons.
    static SCENES: RefCell<HashMap<isize, Scene>> = RefCell::new(HashMap::new());
    /// Mouse state of the tile windows: pressed button or drag start.
    static PRESS: RefCell<Option<(isize, Option<Btn>, POINT, POINT)>> = const { RefCell::new(None) };
    static VIEWER_HWND: RefCell<isize> = const { RefCell::new(0) };
}

const CLASS: &str = "PorchlightViewer";
const TILE: &str = "PorchlightTile";
const TIMER_HOVER: usize = 1;

fn register() {
    crate::app::surface::register();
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
                style: CS_DBLCLKS,
                lpfnWndProc: Some(viewer_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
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
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: PCWSTR(t.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&tc);
        }
        *d.borrow_mut() = true;
    });
}

impl Viewer {
    /// `cams`: (id, name, portrait). `r` = window rect, or None for a default size.
    pub fn open(cams: &[(String, String, bool)], r: Option<Rect>, on_top: bool) -> Viewer {
        register();
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let c = wide(CLASS);
            let title = wide("Porchlight - All cameras");
            let (x, y, w, h) = match r {
                Some(r) if r.w > 200 && r.h > 150 => (r.x, r.y, r.w, r.h),
                _ => {
                    let m = crate::app::sys::monitor_for("").work;
                    let w = (m.w as f32 * 0.7) as i32;
                    let h = w * 9 / 16 + 2;
                    (m.x + (m.w - w) / 2, m.y + (m.h - h.min(m.h)) / 2, w, h.min(m.h))
                }
            };
            let mut ex = WINDOW_EX_STYLE::default();
            if on_top {
                ex |= WS_EX_TOPMOST;
            }
            let hwnd = CreateWindowExW(ex, PCWSTR(c.as_ptr()), PCWSTR(title.as_ptr()), WS_POPUP | WS_THICKFRAME | WS_SYSMENU | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_CLIPCHILDREN, x, y, w, h, None, None, hinst, None).expect("viewer window");
            VIEWER_HWND.with(|v| *v.borrow_mut() = hwnd.0 as isize);
            let pref = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, 4);
            let none: u32 = 0xFFFF_FFFE;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &none as *const _ as *const _, 4);
            let dark: i32 = 1;
            let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
            let t = wide(TILE);
            let mut tiles = vec![];
            for (i, (id, name, portrait)) in cams.iter().enumerate() {
                let tile = CreateWindowExW(WINDOW_EX_STYLE::default(), PCWSTR(t.as_ptr()), PCWSTR::null(), WS_CHILD | WS_VISIBLE | WS_CLIPCHILDREN, 0, 0, 10, 10, hwnd, HMENU(i as *mut _), hinst, None).expect("tile");
                let mut surface = Surface::new(tile, tile, i, true, name, if *portrait { 0.75 } else { 16.0 / 9.0 });
                surface.fill = true;
                tiles.push(Tile { camera_id: id.clone(), name: name.clone(), portrait: *portrait, alerting: false, chips: vec![], hwnd: tile, surface, toast: None, rect: None });
            }
            let mut v = Viewer { hwnd, tiles, enlarged: None, fullscreen: None, on_top, cycle: None, cycle_ms: 10_000, controls: true, last_move: mono_ms(), last_inside: mono_ms(), last_cursor: POINT::default(), hovered: None, hot: None };
            v.layout();
            let _ = ShowWindow(hwnd, SW_SHOW);
            let _ = SetForegroundWindow(hwnd);
            SetTimer(hwnd, TIMER_HOVER, 80, None);
            v
        }
    }

    fn scale(&self) -> f32 {
        unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 }
    }

    pub fn layout(&mut self) {
        unsafe {
            let mut cr = RECT::default();
            let _ = GetClientRect(self.hwnd, &mut cr);
            let s = self.scale();
            let gap = (2.0 * s).round().max(1.0) as i32;
            let area = Rect::new(0, 0, cr.right, cr.bottom);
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
            for (t, r) in self.tiles.iter_mut().zip(rects) {
                t.rect = r;
                match r {
                    Some(r) => {
                        let _ = SetWindowPos(t.hwnd, None, r.x, r.y, r.w, r.h, SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW);
                        t.surface.layout(0, 0, r.w, r.h);
                    }
                    None => {
                        let _ = ShowWindow(t.hwnd, SW_HIDE);
                    }
                }
            }
            let _ = InvalidateRect(self.hwnd, None, true);
        }
        self.render();
    }

    /// The tile at the window's top-right corner carries the window buttons.
    fn corner_tile(&self) -> Option<usize> {
        let vis: Vec<(usize, Rect)> = self.tiles.iter().enumerate().filter_map(|(i, t)| t.rect.map(|r| (i, r))).collect();
        let top = vis.iter().map(|(_, r)| r.y).min()?;
        vis.iter().filter(|(_, r)| r.y == top).max_by_key(|(_, r)| r.right()).map(|(i, _)| *i)
    }

    pub fn render(&mut self) {
        let now = mono_ms();
        let s = self.scale();
        let corner = self.corner_tile();
        for i in 0..self.tiles.len() {
            let Some(r) = self.tiles[i].rect else { continue };
            let sc = self.tile_scene(i, r.w, r.h, s, now, corner == Some(i));
            let t = &mut self.tiles[i];
            if matches!(&t.toast, Some((_, until)) if *until <= now) {
                t.toast = None;
            }
            t.surface.show(&sc);
            SCENES.with(|m| m.borrow_mut().insert(t.hwnd.0 as isize, sc));
        }
    }

    fn st(&self, i: usize, b: Btn, on: bool) -> BtnState {
        BtnState { hot: self.hot == Some((i, b)), pressed: false, on }
    }

    fn tile_scene(&self, i: usize, w: i32, h: i32, s: f32, now: u64, corner: bool) -> Scene {
        let t = &self.tiles[i];
        let mut sc = Scene::new(w, h, s);
        let small = w < sc.px(260.0);
        let pad = sc.px(if small { 6.0 } else { 9.0 });
        let bs = sc.px(if small { 28.0 } else { 32.0 });
        let gap = sc.px(5.0);
        let controls = self.controls;
        if t.alerting {
            let th = sc.px(3.0);
            for r in [rect(0, 0, w, th), rect(0, h - th, w, h), rect(0, th, th, h - th), rect(w - th, th, w, h - th)] {
                sc.fill(r, 0, AMBER, 1.0);
            }
        }
        if controls {
            sc.grad(rect(0, h - sc.px(64.0), w, h), BLACK, 0.0, 0.7);
            if corner || self.enlarged == Some(i) || t.alerting {
                sc.grad(rect(0, 0, w, sc.px(64.0)), BLACK, 0.55, 0.0);
            }
        }
        let mut top_right_limit = w - pad;
        // window buttons on the corner tile
        if controls && corner {
            let fs = if self.fullscreen.is_some() { glyph::BACK_TO_WINDOW } else { glyph::FULLSCREEN };
            let mut btns: Vec<(Btn, &str, u8, bool)> = vec![(Btn::Cycle, glyph::CYCLE, 3, self.cycle.is_some()), (Btn::OnTop, glyph::PIN, 5, self.on_top), (Btn::FullScreen, fs, 7, false)];
            if self.fullscreen.is_none() {
                btns.push((Btn::Minimize, glyph::MINIMIZE, 4, false));
            }
            btns.push((Btn::Close, glyph::CLOSE, 9, false));
            let keep = fit_by_priority(&btns.iter().map(|b| (bs, b.2)).collect::<Vec<_>>(), gap, w - 2 * pad - sc.px(40.0));
            let n = keep.len() as i32;
            let mut x = w - pad - n * bs - (n - 1).max(0) * gap;
            top_right_limit = x - gap;
            for k in keep {
                let (b, g, _, on) = btns[k];
                sc.icon_button(b, rect(x, pad, x + bs, pad + bs), g, self.st(i, b, on));
                x += bs + gap;
            }
        }
        // top-left: back button when enlarged, alert chip when alerting
        let mut x = pad;
        let cy = pad + bs / 2;
        if controls && self.enlarged == Some(i) {
            let label = if small { "" } else { "All cameras" };
            let f = Font::text(13.0 * s, 600);
            let bw = if label.is_empty() { bs } else { overlay::measure(label, f) + sc.px(44.0) };
            sc.pill_button(Btn::Back, rect(x, pad, x + bw, pad + bs), glyph::BACK, label, BLACK, self.st(i, Btn::Back, false));
            x += bw + gap;
        }
        if t.alerting {
            let what = t.chips.iter().map(|c| c.chip()).collect::<Vec<_>>().join(" \u{00B7} ");
            let text = if what.is_empty() { t.name.clone() } else if controls { what } else { format!("{} \u{00B7} {what}", t.name) };
            if x + sc.px(40.0) < top_right_limit {
                sc.chip(x, cy, &text, AMBER, 1.0, AMBER_TEXT, 12.0 * s);
            }
        }
        if t.surface.zoom.is_zoomed() && controls {
            let zx = if t.alerting { x + sc.px(110.0) } else { x };
            if zx + sc.px(50.0) < top_right_limit {
                sc.chip(zx, cy, &format!("{:.1}\u{00D7}", t.surface.zoom.z), WHITE, 0.25, WHITE, 12.0 * s);
            }
        }
        // bottom: name and the tile's buttons
        if controls {
            let by = h - pad - bs;
            let mut right = w - pad;
            if self.hovered == Some(i) || self.enlarged == Some(i) {
                let mut btns: Vec<(Btn, &str, u8)> = vec![(Btn::Snapshot, glyph::CAMERA, 3), (Btn::Mute, if t.surface.muted { glyph::MUTE } else { glyph::VOLUME }, 4), (Btn::PopOut, glyph::POP_OUT, 2)];
                if t.surface.zoom.is_zoomed() {
                    btns.insert(0, (Btn::ZoomReset, "1\u{00D7}", 5));
                }
                let keep = fit_by_priority(&btns.iter().map(|b| (bs, b.2)).collect::<Vec<_>>(), gap, w - 2 * pad - sc.px(60.0));
                let n = keep.len() as i32;
                let mut bx = w - pad - n * bs - (n - 1).max(0) * gap;
                right = bx - gap;
                for k in keep {
                    let (b, g, _) = btns[k];
                    let r = rect(bx, by, bx + bs, by + bs);
                    if b == Btn::ZoomReset {
                        sc.label_button(b, r, g, self.st(i, b, false));
                    } else {
                        sc.icon_button(b, r, g, self.st(i, b, false));
                    }
                    bx += bs + gap;
                }
            } else if !t.surface.muted {
                sc.text(rect(w - pad - bs, by, w - pad, by + bs), glyph::VOLUME, Font::icon(14.0 * s), WHITE, 0.9, Align::Center, true);
                right = w - pad - bs - gap;
            }
            let num = if self.tiles.len() > 1 && i < 9 { format!("{}  ", i + 1) } else { String::new() };
            let f = Font::text(if small { 12.5 } else { 14.0 } * s, 600);
            let nf = Font::text(if small { 11.0 } else { 12.0 } * s, 700);
            let nw = overlay::measure(&num, nf);
            sc.text(rect(pad + sc.px(2.0), by, pad + sc.px(2.0) + nw, by + bs), &num, nf, WHITE, 0.55, Align::Left, true);
            sc.text(rect(pad + sc.px(2.0) + nw, by, right, by + bs), &t.name, f, WHITE, 1.0, Align::Left, true);
        }
        if let Some(n) = &t.surface.notice {
            sc.notice(n);
        }
        if let Some((msg, until)) = &t.toast {
            if *until > now {
                let f = Font::text(13.0 * s, 600);
                let tw = overlay::measure(msg, f) + sc.px(28.0);
                let th = sc.px(30.0);
                let y = h - pad - bs - gap - th;
                sc.fill(rect(w / 2 - tw / 2, y, w / 2 + tw / 2, y + th), th, BLACK, 0.72);
                sc.text(rect(w / 2 - tw / 2, y, w / 2 + tw / 2, y + th), msg, f, WHITE, 1.0, Align::Center, false);
            }
        }
        sc
    }

    pub fn play(&mut self, i: usize, url: &str) {
        if let Some(t) = self.tiles.get_mut(i) {
            t.surface.play(url);
        }
        self.render();
    }

    pub fn set_notice(&mut self, i: usize, n: Option<String>) {
        if let Some(t) = self.tiles.get_mut(i) {
            t.surface.set_notice(n);
        }
        self.render();
    }

    pub fn set_alerting(&mut self, camera: &str, on: bool, chips: &[AlertType]) {
        for t in self.tiles.iter_mut().filter(|t| t.camera_id == camera) {
            t.alerting = on;
            if on {
                for c in chips {
                    if !t.chips.contains(c) {
                        t.chips.push(*c);
                    }
                }
            } else {
                t.chips.clear();
            }
        }
        self.render();
    }

    pub fn has_camera(&self, camera: &str) -> bool {
        self.tiles.iter().any(|t| t.camera_id == camera)
    }

    pub fn mpv_events(&mut self, i: usize) {
        let changed = self.tiles.get_mut(i).map(|t| t.surface.on_mpv()).unwrap_or(false);
        if changed {
            self.render();
        }
    }

    pub fn tick(&mut self, now: u64) {
        let mut changed = false;
        for t in self.tiles.iter_mut() {
            changed |= t.surface.tick(now);
        }
        if let Some(next) = self.cycle {
            if now >= next && !self.tiles.is_empty() {
                let i = self.enlarged.map(|e| (e + 1) % self.tiles.len()).unwrap_or(0);
                self.enlarged = Some(i);
                self.cycle = Some(now + self.cycle_ms);
                self.layout();
                changed = false;
            }
        }
        if changed {
            self.render();
        }
    }

    pub fn click(&mut self, i: usize) {
        self.enlarged = if self.enlarged == Some(i) { None } else { Some(i) };
        if self.enlarged.is_none() {
            self.cycle = None;
        }
        self.layout();
    }

    pub fn enlarge(&mut self, i: Option<usize>) {
        if i.map(|i| i < self.tiles.len()).unwrap_or(true) {
            self.enlarged = i;
            if i.is_none() {
                self.cycle = None;
            }
            self.layout();
        }
    }

    pub fn step(&mut self, d: i32) {
        let n = self.tiles.len() as i32;
        if n == 0 {
            return;
        }
        let cur = self.enlarged.map(|e| e as i32).unwrap_or(if d > 0 { -1 } else { 0 });
        self.enlarged = Some(((cur + d).rem_euclid(n)) as usize);
        if self.cycle.is_some() {
            self.cycle = Some(mono_ms() + self.cycle_ms);
        }
        self.layout();
    }

    pub fn toggle_cycle(&mut self) {
        if self.cycle.is_some() {
            self.cycle = None;
        } else {
            self.cycle = Some(mono_ms() + self.cycle_ms);
            if self.enlarged.is_none() && !self.tiles.is_empty() {
                self.enlarged = Some(0);
                self.layout();
            }
        }
        self.render();
    }

    pub fn set_on_top(&mut self, on: bool) {
        self.on_top = on;
        if self.fullscreen.is_none() {
            unsafe {
                let _ = SetWindowPos(self.hwnd, if on { HWND_TOPMOST } else { HWND_NOTOPMOST }, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
            }
        }
        self.render();
    }

    /// Unmutes tile `i` (muting the others), or mutes it.
    pub fn toggle_audio(&mut self, i: usize) {
        let on = self.tiles.get(i).map(|t| t.surface.muted).unwrap_or(false);
        for (k, t) in self.tiles.iter_mut().enumerate() {
            t.surface.set_muted(!(on && k == i));
        }
        self.render();
    }

    pub fn set_volume(&mut self, camera: &str, vol: u32) {
        for t in self.tiles.iter_mut().filter(|t| t.camera_id == camera) {
            t.surface.set_volume(vol);
        }
    }

    pub fn toast(&mut self, i: usize, text: &str) {
        if let Some(t) = self.tiles.get_mut(i) {
            t.toast = Some((text.to_string(), mono_ms() + 2500));
        }
        self.render();
    }

    pub fn toggle_fullscreen(&mut self) {
        unsafe {
            match self.fullscreen.take() {
                Some(r) => {
                    let _ = SetWindowPos(self.hwnd, if self.on_top { HWND_TOPMOST } else { HWND_NOTOPMOST }, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_FRAMECHANGED);
                    let pref = DWMWCP_ROUND;
                    let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, 4);
                }
                None => {
                    if IsZoomed(self.hwnd).as_bool() {
                        let _ = ShowWindow(self.hwnd, SW_RESTORE);
                    }
                    let mut r = RECT::default();
                    let _ = GetWindowRect(self.hwnd, &mut r);
                    self.fullscreen = Some(r);
                    let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                    let _ = GetMonitorInfoW(mon, &mut mi);
                    let pref = DWMWCP_DONOTROUND;
                    let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, 4);
                    let m = mi.rcMonitor;
                    let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_FRAMECHANGED);
                }
            }
        }
        self.layout();
    }

    pub fn window_rect(&self) -> Rect {
        let r = match self.fullscreen {
            Some(r) => r,
            None => {
                let mut wp = WINDOWPLACEMENT { length: std::mem::size_of::<WINDOWPLACEMENT>() as u32, ..Default::default() };
                unsafe {
                    let _ = GetWindowPlacement(self.hwnd, &mut wp);
                }
                // normal position (workspace coordinates match screen ones for a WS_POPUP window without a taskbar offset in practice)
                let mut r = RECT::default();
                unsafe {
                    if IsZoomed(self.hwnd).as_bool() || IsIconic(self.hwnd).as_bool() {
                        r = wp.rcNormalPosition;
                    } else {
                        let _ = GetWindowRect(self.hwnd, &mut r);
                    }
                }
                r
            }
        };
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    pub fn close(self) {
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_HOVER);
        }
        let hwnd = self.hwnd;
        for t in &self.tiles {
            SCENES.with(|m| m.borrow_mut().remove(&(t.hwnd.0 as isize)));
        }
        drop(self.tiles); // stops every mpv before the windows go
        VIEWER_HWND.with(|v| *v.borrow_mut() = 0);
        unsafe {
            let _ = DestroyWindow(hwnd);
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

    /// Hover tracking: controls show while the mouse moves over the viewer.
    pub fn hover_tick(&mut self) {
        let now = mono_ms();
        let mut pt = POINT::default();
        let mut wr = RECT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = GetWindowRect(self.hwnd, &mut wr);
        }
        let over = crate::app::sys::is_top_window_at(self.hwnd, pt);
        let inside = over && pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom;
        if inside {
            self.last_inside = now;
            if pt.x != self.last_cursor.x || pt.y != self.last_cursor.y {
                self.last_move = now;
                self.last_cursor = pt;
            }
        }
        let pressing = PRESS.with(|p| p.borrow().is_some());
        let mut hovered = None;
        let mut hot = None;
        if inside {
            for (i, t) in self.tiles.iter().enumerate() {
                if t.rect.is_none() {
                    continue;
                }
                let mut cp = pt;
                let mut tr = RECT::default();
                unsafe {
                    let _ = GetWindowRect(t.hwnd, &mut tr);
                    let _ = ScreenToClient(t.hwnd, &mut cp);
                }
                if pt.x >= tr.left && pt.x < tr.right && pt.y >= tr.top && pt.y < tr.bottom {
                    hovered = Some(i);
                    hot = SCENES.with(|m| m.borrow().get(&(t.hwnd.0 as isize)).and_then(|s| s.hit(cp.x, cp.y))).map(|b| (i, b));
                }
            }
        }
        let idle = now.saturating_sub(self.last_move) > 2600;
        self.controls = pressing || (inside && (!idle || hot.is_some())) || (!inside && now.saturating_sub(self.last_inside) < 400 && self.controls);
        if std::env::var("PORCHLIGHT_HOVERLOG").is_ok() {
            log::info!("viewer hover over={over} inside={inside} idle={idle} hot={:?} controls={} pt={},{}", hot, self.controls, pt.x, pt.y);
        }
        self.hovered = hovered;
        self.hot = hot;
        self.render();
    }

    pub fn zoom(&mut self, i: usize, factor: f64, x: i32, y: i32) {
        if let Some(t) = self.tiles.get_mut(i) {
            t.surface.zoom_at(factor, x, y);
        }
        self.last_move = mono_ms();
        self.render();
    }

    pub fn pan(&mut self, i: usize, dx: i32, dy: i32) {
        if let Some(t) = self.tiles.get_mut(i) {
            t.surface.pan(dx, dy);
        }
        self.render();
    }

    pub fn reset_zoom(&mut self, i: usize) {
        if let Some(t) = self.tiles.get_mut(i) {
            t.surface.reset_zoom();
        }
        self.render();
    }

    /// The tile keys act on: the enlarged one, else the one under the mouse.
    pub fn focus_tile(&self) -> Option<usize> {
        self.enlarged.or(self.hovered)
    }
}

fn tile_index(hwnd: HWND) -> usize {
    unsafe { GetDlgCtrlID(hwnd) as usize }
}

fn lparam_xy(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xffff) as i16 as i32, ((l.0 >> 16) & 0xffff) as i16 as i32)
}

fn frame_size(hwnd: HWND) -> i32 {
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        GetSystemMetricsForDpi(SM_CXSIZEFRAME, dpi) + GetSystemMetricsForDpi(SM_CXPADDEDBORDER, dpi)
    }
}

unsafe extern "system" fn viewer_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCALCSIZE if wp.0 != 0 => {
            // no frame: the tiles reach the window edge (inset when maximized, which overhangs)
            if IsZoomed(hwnd).as_bool() {
                let p = &mut *(lp.0 as *mut NCCALCSIZE_PARAMS);
                let f = frame_size(hwnd);
                p.rgrc[0].left += f;
                p.rgrc[0].top += f;
                p.rgrc[0].right -= f;
                p.rgrc[0].bottom -= f;
            }
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let (sx, sy) = lparam_xy(lp);
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            if IsZoomed(hwnd).as_bool() || wr.right - wr.left >= GetSystemMetrics(SM_CXVIRTUALSCREEN) {
                return LRESULT(HTCLIENT as isize);
            }
            let g = (7.0 * GetDpiForWindow(hwnd) as f32 / 96.0) as i32;
            let (l, r, t, b) = (sx < wr.left + g, sx >= wr.right - g, sy < wr.top + g, sy >= wr.bottom - g);
            let hit = match (l, r, t, b) {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                (true, ..) => HTLEFT,
                (_, true, ..) => HTRIGHT,
                (_, _, true, _) => HTTOP,
                (_, _, _, true) => HTBOTTOM,
                _ => HTCLIENT,
            };
            LRESULT(hit as isize)
        }
        WM_SIZE => {
            push(Cmd::Viewer(ViewerCmd::Relayout));
            LRESULT(0)
        }
        WM_DPICHANGED => {
            // moved to a monitor with other scaling: take the size Windows suggests
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_HOVER => {
            push(Cmd::Viewer(ViewerCmd::Hover));
            LRESULT(0)
        }
        WM_KEYDOWN => {
            push(Cmd::Viewer(ViewerCmd::Key(wp.0 as u32)));
            LRESULT(0)
        }
        WM_CLOSE => {
            push(Cmd::Viewer(ViewerCmd::Closed));
            LRESULT(0)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            mm.ptMinTrackSize = POINT { x: 360, y: 220 };
            LRESULT(0)
        }
        WM_ERASEBKGND => {
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            crate::app::gdi::fill(HDC(wp.0 as *mut _), cr, COLORREF(0));
            LRESULT(1)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn viewer_hwnd() -> HWND {
    VIEWER_HWND.with(|v| HWND(*v.borrow() as *mut _))
}

unsafe extern "system" fn tile_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let i = tile_index(hwnd);
    let hit_at = |x: i32, y: i32| SCENES.with(|m| m.borrow().get(&(hwnd.0 as isize)).and_then(|s| s.hit(x, y)));
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            crate::app::gdi::fill(dc, ps.rcPaint, COLORREF(0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_NCHITTEST => {
            // near the viewer's outer edge: let the viewer resize
            let v = viewer_hwnd();
            let (sx, sy) = lparam_xy(lp);
            let mut wr = RECT::default();
            let _ = GetWindowRect(v, &mut wr);
            let g = (7.0 * GetDpiForWindow(hwnd) as f32 / 96.0) as i32;
            let full = IsZoomed(v).as_bool() || (wr.right - wr.left) >= GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let mut cp = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut cp);
            if !full && hit_at(cp.x, cp.y).is_none() && (sx < wr.left + g || sx >= wr.right - g || sy < wr.top + g || sy >= wr.bottom - g) {
                return LRESULT(HTTRANSPARENT as isize);
            }
            LRESULT(HTCLIENT as isize)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lp);
            let hit = hit_at(x, y);
            if hit.is_none() && msg == WM_LBUTTONDBLCLK {
                PRESS.with(|p| *p.borrow_mut() = None);
                push(Cmd::Viewer(ViewerCmd::DoubleClick(i)));
                return LRESULT(0);
            }
            let mut sp = POINT { x, y };
            let _ = ClientToScreen(hwnd, &mut sp);
            PRESS.with(|p| *p.borrow_mut() = Some((hwnd.0 as isize, hit, sp, sp)));
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            let mut sp = POINT { x, y };
            let _ = ClientToScreen(hwnd, &mut sp);
            let st = PRESS.with(|p| *p.borrow());
            if let Some((h, None, start, last)) = st {
                if h == hwnd.0 as isize {
                    let zoomed = SCENES.with(|m| m.borrow().get(&(hwnd.0 as isize)).is_some()) && is_zoomed_tile(i);
                    if zoomed {
                        PRESS.with(|p| *p.borrow_mut() = Some((h, None, start, sp)));
                        push(Cmd::Viewer(ViewerCmd::Pan(i, sp.x - last.x, sp.y - last.y)));
                    } else if (sp.x - start.x).abs() > GetSystemMetrics(SM_CXDRAG) || (sp.y - start.y).abs() > GetSystemMetrics(SM_CYDRAG) {
                        PRESS.with(|p| *p.borrow_mut() = None);
                        let _ = ReleaseCapture();
                        let v = viewer_hwnd();
                        if !IsZoomed(v).as_bool() {
                            SendMessageW(v, WM_SYSCOMMAND, WPARAM(0xF012), LPARAM(0));
                        }
                    }
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let (x, y) = lparam_xy(lp);
            let st = PRESS.with(|p| p.borrow_mut().take());
            if let Some((h, pressed, start, last)) = st {
                if h == hwnd.0 as isize {
                    match pressed {
                        Some(b) if hit_at(x, y) == Some(b) => push(Cmd::Viewer(ViewerCmd::Button(i, b))),
                        Some(_) => {}
                        None if start.x == last.x && start.y == last.y => push(Cmd::Viewer(ViewerCmd::Click(i))),
                        None => {}
                    }
                }
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            PRESS.with(|p| {
                let mut p = p.borrow_mut();
                if p.map(|x| x.0 == hwnd.0 as isize).unwrap_or(false) && GetCapture() != hwnd {
                    *p = None;
                }
            });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as f64 / 120.0;
            let (sx, sy) = lparam_xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            push(Cmd::Viewer(ViewerCmd::Zoom(i, 1.25f64.powf(delta), pt.x, pt.y)));
            LRESULT(0)
        }
        WM_RBUTTONUP | WM_CONTEXTMENU => {
            push(Cmd::Viewer(ViewerCmd::Menu(i)));
            LRESULT(0)
        }
        m if m == WM_MPV => {
            push(Cmd::Viewer(ViewerCmd::Mpv(i)));
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

thread_local! {
    static ZOOMED: RefCell<Vec<bool>> = const { RefCell::new(Vec::new()) };
}

fn is_zoomed_tile(i: usize) -> bool {
    ZOOMED.with(|z| z.borrow().get(i).copied().unwrap_or(false))
}

/// Keeps the tile windows' view of which tiles are zoomed (they pan instead of moving the window).
pub fn sync_zoomed(v: &Viewer) {
    ZOOMED.with(|z| *z.borrow_mut() = v.tiles.iter().map(|t| t.surface.zoom.is_zoomed()).collect());
}
