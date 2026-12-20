//! A camera window: alert popup, doorbell call or camera window ("wall" window). The video
//! fills the window; the controls float over it and fade out when the mouse is away or still.
//! Drag anywhere to move, drag the edges to resize (the picture's shape is kept), wheel to zoom,
//! double-click for full screen, right-click for every action.
//! The window procedure never touches app state directly: it queues `Cmd`s for the app.

use crate::app::overlay::{self, glyph, rect, Align, BtnState, Font, Scene, AMBER, AMBER_TEXT, BLACK, GREEN, ORANGE, RED, WHITE};
use crate::app::surface::{Surface, WM_MPV};
use crate::app::sys::{mono_ms, wide};
use crate::app::ui_queue::{push, Cmd};
use porchlight::core::layout::{fit_by_priority, keep_aspect, Edge};
use porchlight::core::lifecycle::PopupLife;
use porchlight::core::model::AlertType;
use porchlight::core::placement::Rect;
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::*;

pub use crate::app::overlay::Btn;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Alert,
    Call,
    Wall,
}

#[derive(Debug, Clone, PartialEq)]
pub enum CallState {
    Ringing { since: u64 },
    InCall { since: u64, mic_muted: bool, push_to_talk: bool, talking: bool },
    Ended,
}

pub struct View {
    pub id: u64,
    pub kind: Kind,
    pub camera_id: String,
    pub camera_name: String,
    pub portrait: bool,
    pub chips: Vec<AlertType>,
    pub life: Option<PopupLife>,
    pub muted: bool,
    pub hd: bool,
    pub call: Option<CallState>,
    pub mic_level: f32,
    pub flash_until: u64,
    pub hovered: bool,
    pub surface: Option<Surface>,
    pub hwnd: HWND,
    pub opened_seq: u64,
    /// Rect the user gave it by moving/resizing (alerts: remembered size per camera).
    pub user_sized: bool,
    pub on_top: bool,
    pub fullscreen: Option<RECT>,
    /// Short message over the picture (e.g. "Snapshot saved") and when it goes.
    pub toast: Option<(String, u64)>,
    hot: Option<Btn>,
    pressed: Option<Btn>,
    drag: Option<Drag>,
    last_cursor: POINT,
    last_move: u64,
    last_inside: u64,
    controls: bool,
    scene: Option<Scene>,
    border: u32,
}

#[derive(Clone, Copy)]
struct Drag {
    start: POINT,
    last: POINT,
    panning: bool,
}

pub type ViewRc = Rc<RefCell<View>>;

const CLASS: &str = "PorchlightCamView";
const TIMER_HOVER: usize = 1;
/// Controls hide this long after the mouse stops moving over the picture.
const IDLE_HIDE_MS: u64 = 2600;
const BORDER_DEFAULT: u32 = 0xFFFF_FFFF;
const BORDER_NONE: u32 = 0xFFFF_FFFE;

pub fn register() {
    crate::app::surface::register();
    thread_local!(static DONE: RefCell<bool> = const { RefCell::new(false) });
    DONE.with(|r| {
        if *r.borrow() {
            return;
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let cls = wide(CLASS);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: PCWSTR(cls.as_ptr()),
                hIcon: crate::app::tray::app_icon(),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        *r.borrow_mut() = true;
    });
}

impl View {
    pub fn new(id: u64, kind: Kind, camera_id: &str, camera_name: &str) -> View {
        View {
            id,
            kind,
            camera_id: camera_id.into(),
            camera_name: camera_name.into(),
            portrait: false,
            chips: vec![],
            life: None,
            muted: true,
            hd: false,
            call: None,
            mic_level: 0.0,
            flash_until: 0,
            hovered: false,
            surface: None,
            hwnd: HWND::default(),
            opened_seq: 0,
            user_sized: false,
            on_top: true,
            fullscreen: None,
            toast: None,
            hot: None,
            pressed: None,
            drag: None,
            last_cursor: POINT::default(),
            last_move: 0,
            last_inside: 0,
            controls: false,
            scene: None,
            border: 0,
        }
    }

    pub fn scale(&self) -> f32 {
        if self.hwnd.0.is_null() {
            return 1.0;
        }
        unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 }
    }

    /// Width / height of the picture (a guess until the stream reports it).
    pub fn aspect(&self) -> f64 {
        self.surface.as_ref().map(|s| s.aspect).unwrap_or(if self.portrait { 0.75 } else { 16.0 / 9.0 })
    }

    fn call_active(&self) -> bool {
        matches!(self.call, Some(CallState::Ringing { .. }) | Some(CallState::InCall { .. }))
    }

    fn st(&self, b: Btn) -> BtnState {
        let pinned = self.life.as_ref().map(|l| l.pinned).unwrap_or(false);
        let on = match b {
            Btn::Pin => pinned,
            Btn::OnTop => self.on_top,
            Btn::Hd => self.hd,
            Btn::MuteMic => matches!(self.call, Some(CallState::InCall { mic_muted: true, .. })),
            Btn::Talk => matches!(self.call, Some(CallState::InCall { talking: true, .. })),
            _ => false,
        };
        BtnState { hot: self.hot == Some(b), pressed: self.pressed == Some(b), on }
    }

    /// Redraws the overlay (cheap: mpv only gets it when it changed).
    pub fn invalidate(&mut self) {
        self.render();
    }

    fn render(&mut self) {
        let Some(surf) = &self.surface else { return };
        let (w, h) = (surf.w, surf.h);
        let now = mono_ms();
        let s = self.scale();
        let mut sc = Scene::new(w, h, s);
        let call_active = self.call_active();
        let controls = self.controls || call_active;
        let pad = sc.px(10.0);
        let bs = sc.px(34.0).max(22);
        let gap = sc.px(6.0);
        let ringing = matches!(self.call, Some(CallState::Ringing { .. }));

        // attention frames
        if self.flash_until > now && (now / 400) % 2 == 0 {
            let t = sc.px(4.0);
            frame(&mut sc, ORANGE, t, 1.0);
        }
        if ringing {
            let pulse = 0.55 + 0.45 * ((now % 1200) as f32 / 1200.0 * std::f32::consts::TAU).sin().abs();
            let t = sc.px(4.0);
            frame(&mut sc, GREEN, t, pulse);
        }
        if controls {
            sc.grad(rect(0, 0, w, sc.px(78.0)), BLACK, 0.6, 0.0);
            sc.grad(rect(0, h - sc.px(96.0), w, h), BLACK, 0.0, 0.7);
        }

        // top row: close on the right, label on the left
        let mut right_limit = w - pad;
        if controls {
            let r = rect(w - pad - bs, pad, w - pad, pad + bs);
            sc.icon_button(Btn::Close, r, glyph::CLOSE, self.st(Btn::Close));
            right_limit = r.left - gap;
        }
        let pinned = self.life.as_ref().map(|l| l.pinned).unwrap_or(false);
        let alerting = self.life.as_ref().map(|l| l.is_active()).unwrap_or(false);
        if controls || self.kind != Kind::Wall || self.surface.as_ref().map(|s| s.zoom.is_zoomed()).unwrap_or(false) {
            let mut chips: Vec<(String, u32, f32, u32)> = vec![];
            match &self.call {
                Some(CallState::Ringing { .. }) => chips.push(("Ringing".into(), GREEN, 1.0, WHITE)),
                Some(CallState::InCall { since, .. }) => {
                    let t = now.saturating_sub(*since) / 1000;
                    chips.push((format!("On call {}:{:02}", t / 60, t % 60), GREEN, 1.0, WHITE));
                }
                _ => {
                    for c in &self.chips {
                        chips.push((c.chip().to_string(), AMBER, if alerting || pinned { 1.0 } else { 0.75 }, AMBER_TEXT));
                    }
                }
            }
            if let Some(z) = self.surface.as_ref().map(|s| s.zoom).filter(|z| z.is_zoomed()) {
                chips.push((format!("{:.1}\u{00D7}", z.z), WHITE, 0.25, WHITE));
            }
            let name_font = Font::text(16.0 * s, 600);
            let chip_px = 12.0 * s;
            let cy = pad + bs / 2;
            let dot = self.kind != Kind::Wall;
            let dot_w = if dot { sc.px(14.0) } else { 0 };
            let name_w = overlay::measure(&self.camera_name, name_font);
            let chip_ws: Vec<i32> = chips.iter().map(|c| overlay::measure(&c.0, Font::text(chip_px, 600)) + (chip_px * 1.3) as i32).collect();
            let mut total = dot_w + name_w + chip_ws.iter().map(|w| w + sc.px(6.0)).sum::<i32>();
            let x0 = pad + if controls { sc.px(4.0) } else { sc.px(10.0) };
            let max_w = right_limit - x0;
            if !controls {
                total = total.min(max_w);
                sc.fill(rect(pad, pad + sc.px(3.0), x0 + total + sc.px(10.0), pad + bs - sc.px(3.0)), bs, BLACK, 0.5);
            }
            let mut x = x0;
            if dot {
                let c = if call_active { overlay::GREEN_LIGHT } else if pinned { overlay::BLUE } else if alerting { AMBER } else { 0x9ca3af };
                let d = sc.px(8.0);
                sc.fill(rect(x, cy - d / 2, x + d, cy - d / 2 + d), d, c, 1.0);
                x += dot_w;
            }
            let room_for_name = (right_limit - x).max(0);
            sc.text(rect(x, pad, x + name_w.min(room_for_name), pad + bs), &self.camera_name, name_font, WHITE, 1.0, Align::Left, controls);
            x += name_w.min(room_for_name) + sc.px(12.0);
            for (c, cw) in chips.iter().zip(chip_ws) {
                if x + cw > right_limit {
                    break;
                }
                sc.chip(x, cy, &c.0, c.1, c.2, c.3, chip_px);
                x += cw + sc.px(6.0);
            }
        }

        // bottom: call controls (always while ringing / in a call) or the button bar
        let by = h - pad - bs;
        match &self.call {
            Some(CallState::Ringing { .. }) => {
                let ph = sc.px(44.0);
                let pw = sc.px(150.0).min((w - 2 * pad - gap) / 2);
                let y = h - pad - ph;
                let x = w / 2 - pw - gap / 2;
                sc.pill_button(Btn::Answer, rect(x, y, x + pw, y + ph), glyph::PHONE, "Answer", GREEN, self.st(Btn::Answer));
                sc.pill_button(Btn::Ignore, rect(x + pw + gap, y, x + 2 * pw + gap, y + ph), glyph::HANG_UP, "Decline", RED, self.st(Btn::Ignore));
            }
            Some(CallState::InCall { mic_muted, push_to_talk, .. }) => {
                let ph = sc.px(40.0);
                let y = h - pad - ph;
                let mut pills: Vec<(Btn, &str, &str, u32)> = vec![(Btn::MuteMic, if *mic_muted { glyph::MIC_OFF } else { glyph::MIC }, if *mic_muted { "Unmute" } else { "Mute" }, if *mic_muted { overlay::BLUE } else { BLACK })];
                if *push_to_talk {
                    pills.push((Btn::Talk, glyph::MIC, "Hold to talk", if self.st(Btn::Talk).on { GREEN } else { BLACK }));
                }
                pills.push((Btn::HangUp, glyph::HANG_UP, "Hang up", RED));
                let meter_w = if w > sc.px(380.0) { sc.px(96.0) } else { 0 };
                let n = pills.len() as i32;
                let pw = sc.px(130.0).min((w - 2 * pad - meter_w - (n - 1) * gap) / n);
                let total = n * pw + (n - 1) * gap;
                let mut x = (w - total + meter_w) / 2;
                if meter_w > 0 {
                    // mic level
                    let mx = x - meter_w;
                    let lvl = if *mic_muted { 0.0 } else { self.mic_level.clamp(0.0, 1.0) };
                    sc.text(rect(mx, y, mx + sc.px(22.0), y + ph), if *mic_muted { glyph::MIC_OFF } else { glyph::MIC }, Font::icon(15.0 * s), WHITE, 0.9, Align::Left, true);
                    let bars = 7;
                    let bw = sc.px(5.0);
                    let lit = (lvl * bars as f32).ceil() as i32;
                    for i in 0..bars {
                        let bh = sc.px(6.0 + i as f32 * 2.5);
                        let l = mx + sc.px(24.0) + i * (bw + sc.px(3.0));
                        let bottom = y + ph / 2 + sc.px(9.0);
                        sc.fill(rect(l, bottom - bh, l + bw, bottom), sc.px(2.0), if i < lit { overlay::GREEN_LIGHT } else { WHITE }, if i < lit { 1.0 } else { 0.25 });
                    }
                }
                for (b, g, label, c) in pills {
                    sc.pill_button(b, rect(x, y, x + pw, y + ph), g, label, c, self.st(b));
                    x += pw + gap;
                }
            }
            _ if controls => {
                let keep_btn = if self.kind == Kind::Wall { Btn::OnTop } else { Btn::Pin };
                let fs = if self.fullscreen.is_some() { glyph::BACK_TO_WINDOW } else { glyph::FULLSCREEN };
                let pin_glyph = if keep_btn == Btn::Pin && pinned { glyph::PINNED } else { glyph::PIN };
                let mut btns: Vec<(Btn, &str, u8)> = vec![
                    (Btn::Snapshot, glyph::CAMERA, 4),
                    (Btn::Mute, if self.muted { glyph::MUTE } else { glyph::VOLUME }, 5),
                    (Btn::Hd, "HD", 3),
                    (keep_btn, pin_glyph, 6),
                    (Btn::FullScreen, fs, 2),
                    (Btn::Open, glyph::GLOBE, 1),
                ];
                if self.surface.as_ref().map(|s| s.zoom.is_zoomed()).unwrap_or(false) {
                    btns.insert(0, (Btn::ZoomReset, "1\u{00D7}", 7));
                }
                let status_min = sc.px(70.0);
                let keep = fit_by_priority(&btns.iter().map(|b| (bs, b.2)).collect::<Vec<_>>(), gap, w - 2 * pad - status_min);
                let n = keep.len() as i32;
                let mut x = w - pad - n * bs - (n - 1).max(0) * gap;
                let first_x = x;
                for i in keep {
                    let (b, g, _) = btns[i];
                    let r = rect(x, by, x + bs, by + bs);
                    if b == Btn::Hd || b == Btn::ZoomReset {
                        sc.label_button(b, r, g, self.st(b));
                    } else {
                        sc.icon_button(b, r, g, self.st(b));
                    }
                    x += bs + gap;
                }
                // status on the left
                let status = match &self.life {
                    Some(l) => l.status_text(now),
                    None if self.surface.as_ref().map(|s| s.playing).unwrap_or(false) => "Live".into(),
                    None => String::new(),
                };
                if !status.is_empty() {
                    let f = Font::text(13.0 * s, 600);
                    let mut tx = pad + sc.px(4.0);
                    if self.life.is_none() {
                        let d = sc.px(8.0);
                        sc.fill(rect(tx, by + bs / 2 - d / 2, tx + d, by + bs / 2 - d / 2 + d), d, overlay::RED, 1.0);
                        tx += sc.px(14.0);
                    }
                    sc.text(rect(tx, by, first_x - gap, by + bs), &status, f, WHITE, 0.95, Align::Left, true);
                }
            }
            _ => {}
        }

        // alert countdown: a thin bar along the bottom edge
        if let Some(l) = &self.life {
            if !l.pinned && !l.is_active() && !call_active {
                let f = l.linger_fraction().clamp(0.0, 1.0);
                sc.fill(rect(0, h - sc.px(3.0), (w as f32 * f) as i32, h), 0, AMBER, 0.95);
            }
        }
        if let Some(n) = self.surface.as_ref().and_then(|s| s.notice.clone()) {
            sc.notice(&n);
        }
        match &self.toast {
            Some((t, until)) if *until > now => {
                let f = Font::text(13.5 * s, 600);
                let tw = overlay::measure(t, f) + sc.px(28.0);
                let th = sc.px(32.0);
                let y = if controls { by - gap - th } else { h - pad - th };
                sc.fill(rect(w / 2 - tw / 2, y, w / 2 + tw / 2, y + th), th, BLACK, 0.72);
                sc.text(rect(w / 2 - tw / 2, y, w / 2 + tw / 2, y + th), t, f, WHITE, 1.0, Align::Center, false);
            }
            Some(_) => self.toast = None,
            None => {}
        }

        // window border colour (Windows 11) mirrors the state
        let border = if self.fullscreen.is_some() {
            BORDER_NONE
        } else if self.flash_until > now {
            ORANGE
        } else if call_active {
            GREEN
        } else if pinned {
            overlay::BLUE
        } else if alerting {
            AMBER
        } else if self.life.is_some() {
            0x8a6a2e
        } else {
            BORDER_DEFAULT
        };
        if border != self.border {
            self.border = border;
            let c: u32 = if border >= BORDER_NONE { border } else { overlay::colorref(border).0 };
            unsafe {
                let _ = DwmSetWindowAttribute(self.hwnd, DWMWA_BORDER_COLOR, &c as *const _ as *const _, 4);
            }
        }
        if let Some(surf) = &mut self.surface {
            surf.show(&sc);
        }
        self.scene = Some(sc);
    }

    pub fn rect(&self) -> Rect {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    pub fn set_notice(&mut self, n: Option<String>) {
        if let Some(s) = &mut self.surface {
            s.set_notice(n);
        }
        self.render();
    }

    /// Starts (or restarts) playback of a stream spec.
    pub fn play(&mut self, url: &str) {
        if let Some(s) = &mut self.surface {
            s.play(url);
        }
        self.render();
    }

    pub fn set_muted(&mut self, m: bool) {
        self.muted = m;
        if let Some(s) = &mut self.surface {
            s.set_muted(m);
        }
        self.render();
    }

    pub fn show_toast(&mut self, text: &str, ms: u64) {
        self.toast = Some((text.to_string(), mono_ms() + ms));
        self.render();
    }

    /// Called by the app's tick: retry playback when due, watchdog.
    pub fn tick_retry(&mut self, now: u64) {
        if let Some(s) = &mut self.surface {
            s.tick(now);
        }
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

    fn topmost(&self) -> bool {
        self.kind != Kind::Wall || self.on_top
    }

    pub fn toggle_fullscreen(&mut self) {
        unsafe {
            match self.fullscreen.take() {
                Some(r) => {
                    let _ = SetWindowPos(self.hwnd, if self.topmost() { HWND_TOPMOST } else { HWND_NOTOPMOST }, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOACTIVATE);
                    set_corners(self.hwnd, true);
                }
                None => {
                    let mut r = RECT::default();
                    let _ = GetWindowRect(self.hwnd, &mut r);
                    self.fullscreen = Some(r);
                    let mon = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                    let mut mi = MONITORINFO { cbSize: std::mem::size_of::<MONITORINFO>() as u32, ..Default::default() };
                    let _ = GetMonitorInfoW(mon, &mut mi);
                    let m = mi.rcMonitor;
                    set_corners(self.hwnd, false);
                    let _ = SetWindowPos(self.hwnd, HWND_TOPMOST, m.left, m.top, m.right - m.left, m.bottom - m.top, SWP_NOACTIVATE);
                }
            }
        }
        layout(self);
    }

    fn zoom_center(&mut self, factor: f64) {
        if let Some(s) = &mut self.surface {
            let (x, y) = (s.w / 2, s.h / 2);
            s.zoom_at(factor, x, y);
        }
        self.render();
    }

    /// Hover, auto-hide and hot-button tracking (runs on a fast timer).
    fn hover_tick(&mut self) {
        let now = mono_ms();
        let mut pt = POINT::default();
        let mut wr = RECT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
            let _ = GetWindowRect(self.hwnd, &mut wr);
        }
        let inside = pt.x >= wr.left && pt.x < wr.right && pt.y >= wr.top && pt.y < wr.bottom && self.is_top_at(pt);
        if inside {
            self.last_inside = now;
            if pt.x != self.last_cursor.x || pt.y != self.last_cursor.y {
                self.last_move = now;
                self.last_cursor = pt;
            }
        }
        let idle = now.saturating_sub(self.last_move) > IDLE_HIDE_MS;
        let over_button = inside && self.hot.is_some();
        let want = self.pressed.is_some() || self.drag.is_some() || (inside && (!idle || over_button)) || (!inside && now.saturating_sub(self.last_inside) < 400 && self.controls);
        self.controls = want;
        let hot = if inside {
            let mut cp = pt;
            unsafe {
                let _ = ScreenToClient(self.hwnd, &mut cp);
            }
            self.scene.as_ref().and_then(|s| s.hit(cp.x, cp.y))
        } else {
            None
        };
        if self.pressed.is_none() {
            self.hot = hot;
        }
        self.render();
    }

    /// True when this window is what the cursor is over (not covered by another window).
    fn is_top_at(&self, pt: POINT) -> bool {
        unsafe {
            let _ = GA_ROOT;
            crate::app::sys::is_top_window_at(self.hwnd, pt)
        }
    }
}

fn frame(sc: &mut Scene, color: u32, t: i32, opacity: f32) {
    let (w, h) = (sc.w, sc.h);
    sc.fill(rect(0, 0, w, t), 0, color, opacity);
    sc.fill(rect(0, h - t, w, h), 0, color, opacity);
    sc.fill(rect(0, t, t, h - t), 0, color, opacity);
    sc.fill(rect(w - t, t, w, h - t), 0, color, opacity);
}

fn set_corners(hwnd: HWND, round: bool) {
    let pref = if round { DWMWCP_ROUND } else { DWMWCP_DONOTROUND };
    unsafe {
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, std::mem::size_of_val(&pref) as u32);
    }
}

/// Creates the window (hidden) with its video. Call `show` after positioning.
pub fn create(view: View, r: Rect, topmost: bool, _activate: bool) -> ViewRc {
    // `activate`: show it focused (wall windows the user opened); alerts appear without focus
    register();
    let kind = view.kind;
    let portrait = view.portrait;
    let muted = view.muted;
    let name = view.camera_name.clone();
    let rc = Rc::new(RefCell::new(view));
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let cls = wide(CLASS);
        let title = wide(&name);
        let mut ex = if kind == Kind::Wall { WS_EX_APPWINDOW } else { WS_EX_TOOLWINDOW };
        if topmost {
            ex |= WS_EX_TOPMOST;
        }
        let mut style = WS_POPUP | WS_CLIPCHILDREN;
        if kind == Kind::Wall {
            style |= WS_SYSMENU | WS_MINIMIZEBOX;
        }
        let ptr = Rc::into_raw(rc.clone()) as *const std::ffi::c_void;
        let hwnd = CreateWindowExW(ex, PCWSTR(cls.as_ptr()), PCWSTR(title.as_ptr()), style, r.x, r.y, r.w, r.h, None, None, hinst, Some(ptr)).expect("create camera window");
        set_corners(hwnd, true);
        let surface = Surface::new(hwnd, hwnd, 0, muted, &name, if portrait { 0.75 } else { 16.0 / 9.0 });
        {
            let mut v = rc.borrow_mut();
            v.hwnd = hwnd;
            v.on_top = topmost;
            v.surface = Some(surface);
        }
        layout(&mut rc.borrow_mut());
        SetTimer(hwnd, TIMER_HOVER, 80, None);
    }
    rc
}

pub fn show(v: &View, activate: bool) {
    unsafe {
        let _ = ShowWindow(v.hwnd, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
        if v.topmost() {
            let _ = SetWindowPos(v.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

pub fn destroy(rc: &ViewRc) {
    let hwnd = {
        let mut v = rc.borrow_mut();
        v.surface = None; // stops mpv before its window goes away
        v.hwnd
    };
    unsafe {
        let _ = KillTimer(hwnd, TIMER_HOVER);
        let _ = DestroyWindow(hwnd);
    }
}

fn layout(v: &mut View) {
    unsafe {
        let mut cr = RECT::default();
        let _ = GetClientRect(v.hwnd, &mut cr);
        if let Some(s) = &mut v.surface {
            s.layout(0, 0, cr.right, cr.bottom);
        }
    }
    v.render();
}

unsafe fn view_of(hwnd: HWND) -> Option<ViewRc> {
    let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<View>;
    if p.is_null() {
        return None;
    }
    Rc::increment_strong_count(p);
    Some(Rc::from_raw(p))
}

fn lparam_xy(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xffff) as i16 as i32, ((l.0 >> 16) & 0xffff) as i16 as i32)
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = &*(lp.0 as *const CREATESTRUCTW);
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    if msg == WM_NCDESTROY {
        let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<View>;
        if !p.is_null() {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Rc::from_raw(p));
        }
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let Some(rc) = view_of(hwnd) else { return DefWindowProcW(hwnd, msg, wp, lp) };
    let Ok(mut v) = rc.try_borrow_mut() else { return DefWindowProcW(hwnd, msg, wp, lp) };
    let id = v.id;
    match msg {
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            crate::app::gdi::fill(dc, ps.rcPaint, COLORREF(0));
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_SIZE => {
            layout(&mut v);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            drop(v);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_TIMER if wp.0 == TIMER_HOVER => {
            v.hover_tick();
            LRESULT(0)
        }
        WM_NCHITTEST => {
            if v.fullscreen.is_some() {
                return LRESULT(HTCLIENT as isize);
            }
            let (sx, sy) = lparam_xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let grip = (7.0 * v.scale()) as i32;
            let (x, y, w, h) = (pt.x, pt.y, cr.right, cr.bottom);
            let on_button = v.scene.as_ref().and_then(|s| s.hit(x, y)).is_some();
            if on_button {
                return LRESULT(HTCLIENT as isize);
            }
            let hit = match (x < grip, x >= w - grip, y < grip, y >= h - grip) {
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
        WM_SETCURSOR if (lp.0 & 0xffff) as u32 == HTCLIENT => {
            let zoomed = v.surface.as_ref().map(|s| s.zoom.is_zoomed()).unwrap_or(false);
            let cur = if zoomed && v.hot.is_none() { IDC_SIZEALL } else { IDC_ARROW };
            SetCursor(LoadCursorW(None, cur).unwrap_or_default());
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            v.last_move = mono_ms();
            v.controls = true;
            if let Some(mut d) = v.drag {
                let mut sp = POINT { x, y };
                let _ = ClientToScreen(hwnd, &mut sp);
                let zoomed = v.surface.as_ref().map(|s| s.zoom.is_zoomed()).unwrap_or(false);
                if zoomed {
                    let (dx, dy) = (sp.x - d.last.x, sp.y - d.last.y);
                    d.last = sp;
                    d.panning = true;
                    v.drag = Some(d);
                    if let Some(s) = &mut v.surface {
                        s.pan(dx, dy);
                    }
                    v.render();
                } else if (sp.x - d.start.x).abs() > GetSystemMetrics(SM_CXDRAG) || (sp.y - d.start.y).abs() > GetSystemMetrics(SM_CYDRAG) {
                    v.drag = None;
                    drop(v);
                    let _ = ReleaseCapture();
                    // let Windows move the window (snapping and WM_EXITSIZEMOVE included)
                    SendMessageW(hwnd, WM_SYSCOMMAND, WPARAM(0xF012), LPARAM(0));
                }
            } else {
                let hot = v.scene.as_ref().and_then(|s| s.hit(x, y));
                if hot != v.hot && v.pressed.is_none() {
                    v.hot = hot;
                    v.render();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lp);
            let hit = v.scene.as_ref().and_then(|s| s.hit(x, y));
            match hit {
                Some(b) => {
                    v.pressed = Some(b);
                    if b == Btn::Talk {
                        push(Cmd::Talk { view: id, down: true });
                    }
                    SetCapture(hwnd);
                    v.render();
                }
                None if msg == WM_LBUTTONDBLCLK => {
                    v.drag = None;
                    push(Cmd::Button { view: id, btn: Btn::FullScreen });
                }
                None => {
                    let mut sp = POINT { x, y };
                    let _ = ClientToScreen(hwnd, &mut sp);
                    v.drag = Some(Drag { start: sp, last: sp, panning: false });
                    SetCapture(hwnd);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let (x, y) = lparam_xy(lp);
            let up = v.scene.as_ref().and_then(|s| s.hit(x, y));
            let pressed = v.pressed.take();
            v.drag = None;
            if pressed == Some(Btn::Talk) {
                push(Cmd::Talk { view: id, down: false });
            } else if let (Some(p), Some(u)) = (pressed, up) {
                if p == u {
                    push(Cmd::Button { view: id, btn: u });
                }
            }
            v.render();
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            if v.pressed == Some(Btn::Talk) {
                push(Cmd::Talk { view: id, down: false });
            }
            v.pressed = None;
            v.drag = None;
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as f64 / 120.0;
            let (sx, sy) = lparam_xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            if let Some(s) = &mut v.surface {
                s.zoom_at(1.25f64.powf(delta), pt.x, pt.y);
            }
            v.controls = true;
            v.last_move = mono_ms();
            v.render();
            LRESULT(0)
        }
        WM_CONTEXTMENU | WM_RBUTTONUP => {
            push(Cmd::ViewMenu { view: id });
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let ctrl = GetKeyState(VK_CONTROL.0 as i32) < 0;
            match wp.0 as u32 {
                0x1B => {
                    if v.fullscreen.is_some() {
                        v.toggle_fullscreen();
                    } else if v.surface.as_ref().map(|s| s.zoom.is_zoomed()).unwrap_or(false) {
                        if let Some(s) = &mut v.surface {
                            s.reset_zoom();
                        }
                        v.render();
                    }
                }
                0x7A | 0x46 | 0x0D => push(Cmd::Button { view: id, btn: Btn::FullScreen }), // F11, F, Enter
                0x4D => push(Cmd::Button { view: id, btn: Btn::Mute }),                     // M
                0x26 => push(Cmd::Volume { view: id, up: true }),                           // Up
                0x28 => push(Cmd::Volume { view: id, up: false }),                          // Down
                0x53 | 0x43 if !ctrl || wp.0 == 0x43 => push(Cmd::Button { view: id, btn: Btn::Snapshot }), // S, Ctrl+C
                0x48 => push(Cmd::Button { view: id, btn: Btn::Hd }),                       // H
                0x54 | 0x50 => push(Cmd::Button { view: id, btn: if v.kind == Kind::Wall { Btn::OnTop } else { Btn::Pin } }), // T, P
                0x30 | 0x60 => {
                    if let Some(s) = &mut v.surface {
                        s.reset_zoom();
                    }
                    v.render();
                }
                0xBB | 0x6B => v.zoom_center(1.25),
                0xBD | 0x6D => v.zoom_center(0.8),
                0x57 if ctrl => push(Cmd::Button { view: id, btn: Btn::Close }), // Ctrl+W
                _ => {}
            }
            LRESULT(0)
        }
        WM_SIZING => {
            if let Some(edge) = Edge::from_wmsz(wp.0 as u32) {
                let r = &mut *(lp.0 as *mut RECT);
                let min_w = (200.0 * v.scale()) as i32;
                let k = keep_aspect(edge, Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top), v.aspect(), min_w);
                *r = RECT { left: k.x, top: k.y, right: k.right(), bottom: k.bottom() };
            }
            LRESULT(1)
        }
        WM_EXITSIZEMOVE => {
            push(Cmd::Moved { view: id });
            LRESULT(0)
        }
        WM_MOVING => {
            if v.kind == Kind::Wall {
                let r = &mut *(lp.0 as *mut RECT);
                let cur = Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
                let snapped = crate::app::ui_queue::snap_wall(hwnd, cur);
                r.left = snapped.x;
                r.top = snapped.y;
                r.right = snapped.x + snapped.w;
                r.bottom = snapped.y + snapped.h;
                return LRESULT(1);
            }
            drop(v);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            let s = v.scale();
            mm.ptMinTrackSize = POINT { x: (200.0 * s) as i32, y: (112.0 * s) as i32 };
            LRESULT(0)
        }
        WM_MPV => {
            let changed = v.surface.as_mut().map(|s| s.on_mpv()).unwrap_or(false);
            if changed {
                v.render();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            push(Cmd::Button { view: id, btn: Btn::Close });
            LRESULT(0)
        }
        _ => {
            drop(v);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}
