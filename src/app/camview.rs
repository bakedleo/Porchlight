//! A camera window: alert popup, doorbell call popup or camera-wall tile. Borderless, always on
//! top, live video from libmpv in a child window, chrome drawn with GDI.
//! The window procedure never touches app state directly: it queues `Cmd`s for the app.

use crate::app::gdi::{self, color, glyph, Fonts};
use crate::app::mpv::Player;
use crate::app::sys::{mono_ms, wide};
use crate::app::ui_queue::{push, Cmd};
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
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_MPV: u32 = WM_APP + 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Alert,
    Call,
    Wall,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Btn {
    Pin,
    Mute,
    Hd,
    Open,
    Close,
    Answer,
    Ignore,
    MuteMic,
    Talk,
    HangUp,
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
    pub chips: Vec<AlertType>,
    pub life: Option<PopupLife>,
    pub muted: bool,
    pub hd: bool,
    pub call: Option<CallState>,
    /// Shown over the video area until mpv shows a picture (connecting, errors).
    pub notice: Option<String>,
    pub mic_level: f32,
    pub flash_until: u64,
    pub hovered: bool,
    hot: Option<Btn>,
    pressed: Option<Btn>,
    pub player: Option<Player>,
    pub video: HWND,
    pub hwnd: HWND,
    fonts: Option<Fonts>,
    pub opened_seq: u64,
    /// Rect the user gave it by moving/resizing (alerts: remembered size per camera).
    pub user_sized: bool,
    pub stream_url: Option<String>,
    pub retry_at: Option<u64>,
    /// Set while a stream is loading; a watchdog acts if no picture comes.
    pub waiting_since: Option<u64>,
}

pub type ViewRc = Rc<RefCell<View>>;

const CLASS: &str = "PorchlightCamView";
const VIDEO_CLASS: &str = "PorchlightVideo";

thread_local! {
    static REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

pub fn register() {
    REGISTERED.with(|r| {
        if *r.borrow() {
            return;
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let cls = wide(CLASS);
            let wc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS | CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(wndproc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH::default(),
                lpszClassName: PCWSTR(cls.as_ptr()),
                hIcon: crate::app::tray::app_icon(),
                ..Default::default()
            };
            RegisterClassExW(&wc);
            let vcls = wide(VIDEO_CLASS);
            let vc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_DBLCLKS,
                lpfnWndProc: Some(video_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: PCWSTR(vcls.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&vc);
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
            chips: vec![],
            life: None,
            muted: true,
            hd: false,
            call: None,
            notice: Some("Connecting...".into()),
            mic_level: 0.0,
            flash_until: 0,
            hovered: false,
            hot: None,
            pressed: None,
            player: None,
            video: HWND::default(),
            hwnd: HWND::default(),
            fonts: None,
            opened_seq: 0,
            user_sized: false,
            stream_url: None,
            retry_at: None,
            waiting_since: None,
        }
    }

    pub fn scale(&self) -> f32 {
        if self.hwnd.0.is_null() {
            return 1.0;
        }
        unsafe { GetDpiForWindow(self.hwnd) as f32 / 96.0 }
    }

    fn header_h(&self, s: f32) -> i32 {
        ((if self.kind == Kind::Wall { 30.0 } else { 40.0 }) * s) as i32
    }

    fn footer_h(&self, s: f32) -> i32 {
        let v = match (&self.kind, &self.call) {
            (Kind::Wall, _) => 0.0,
            (_, Some(CallState::Ringing { .. })) | (_, Some(CallState::InCall { .. })) => 64.0,
            _ => 32.0,
        };
        (v * s) as i32
    }

    fn border(&self, s: f32) -> i32 {
        ((if self.kind == Kind::Wall { 2.0 } else { 3.0 }) * s).max(2.0) as i32
    }

    /// Extra height around the video for a given video height.
    pub fn chrome_h(&self, s: f32) -> i32 {
        self.header_h(s) + self.footer_h(s) + 2 * self.border(s)
    }

    pub fn chrome_w(&self, s: f32) -> i32 {
        2 * self.border(s)
    }

    pub fn video_rect(&self, w: i32, h: i32) -> RECT {
        let s = self.scale();
        let b = self.border(s);
        gdi::rect(b, b + self.header_h(s), w - b, h - b - self.footer_h(s))
    }

    fn header_buttons(&self) -> Vec<Btn> {
        match self.kind {
            Kind::Alert => vec![Btn::Pin, Btn::Mute, Btn::Hd, Btn::Open, Btn::Close],
            Kind::Call => match self.call {
                Some(CallState::InCall { .. }) => vec![Btn::Hd, Btn::Open, Btn::Close],
                Some(CallState::Ringing { .. }) => vec![Btn::Open, Btn::Close],
                _ => vec![Btn::Pin, Btn::Mute, Btn::Hd, Btn::Open, Btn::Close],
            },
            Kind::Wall => vec![Btn::Mute, Btn::Hd, Btn::Close],
        }
    }

    fn footer_buttons(&self) -> Vec<Btn> {
        match &self.call {
            Some(CallState::Ringing { .. }) => vec![Btn::Answer, Btn::Ignore],
            Some(CallState::InCall { push_to_talk, .. }) => {
                if *push_to_talk {
                    vec![Btn::MuteMic, Btn::Talk, Btn::HangUp]
                } else {
                    vec![Btn::MuteMic, Btn::HangUp]
                }
            }
            _ => vec![],
        }
    }

    /// Button rectangles for the current size.
    pub fn buttons(&self, w: i32, h: i32) -> Vec<(Btn, RECT)> {
        let s = self.scale();
        let b = self.border(s);
        let hh = self.header_h(s);
        let bs = ((if self.kind == Kind::Wall { 26.0 } else { 32.0 }) * s) as i32;
        let mut out = vec![];
        let mut x = w - b - (4.0 * s) as i32;
        let y = b + (hh - bs) / 2;
        for btn in self.header_buttons().into_iter().rev() {
            x -= bs;
            out.push((btn, gdi::rect(x, y, x + bs, y + bs)));
            x -= (2.0 * s) as i32;
        }
        let fb = self.footer_buttons();
        if !fb.is_empty() {
            let fh = self.footer_h(s);
            let pad = (12.0 * s) as i32;
            let top = h - b - fh + (10.0 * s) as i32;
            let bottom = h - b - (10.0 * s) as i32;
            let in_call = matches!(self.call, Some(CallState::InCall { .. }));
            // in a call the left part shows the mic meter
            let left = if in_call { b + (w / 3).min((150.0 * s) as i32) } else { b + pad };
            let right = w - b - pad;
            let gap = (8.0 * s) as i32;
            let n = fb.len() as i32;
            let bw = (right - left - gap * (n - 1)) / n;
            for (i, btn) in fb.into_iter().enumerate() {
                let l = left + i as i32 * (bw + gap);
                out.push((btn, gdi::rect(l, top, l + bw, bottom)));
            }
        }
        out
    }

    fn border_color(&self, now: u64) -> COLORREF {
        if self.flash_until > now {
            return if (now / 400) % 2 == 0 { color::ORANGE } else { color::AMBER_DIM };
        }
        match self.kind {
            Kind::Wall => color::LINE,
            Kind::Call if matches!(self.call, Some(CallState::Ringing { .. }) | Some(CallState::InCall { .. })) => color::GREEN,
            _ => match &self.life {
                Some(l) if l.pinned => color::BLUE,
                Some(l) if l.is_active() => color::AMBER,
                Some(_) => color::AMBER_DIM,
                None => color::LINE,
            },
        }
    }

    fn paint(&mut self, dc: HDC, w: i32, h: i32) {
        let now = mono_ms();
        let s = self.scale();
        if self.fonts.as_ref().map(|f| (f.scale - s).abs() > 0.01).unwrap_or(true) {
            self.fonts = Some(Fonts::new(s));
        }
        let f = self.fonts.as_ref().unwrap();
        let b = self.border(s);
        let hh = self.header_h(s);
        let bc = self.border_color(now);
        gdi::fill(dc, gdi::rect(0, 0, w, h), bc);
        gdi::fill(dc, gdi::rect(b, b, w - b, h - b), color::BG);

        // header: dot, name, chips
        let mut x = b + (12.0 * s) as i32;
        let cy = b + hh / 2;
        let dot = match &self.call {
            Some(CallState::Ringing { .. }) | Some(CallState::InCall { .. }) => color::GREEN,
            _ => bc,
        };
        if self.kind != Kind::Wall {
            gdi::ellipse(dc, x + (4.0 * s) as i32, cy, (4.5 * s) as i32, dot);
            x += (16.0 * s) as i32;
        }
        let btns = self.buttons(w, h);
        let first_btn_x = btns.iter().filter(|(_, r)| r.top < b + hh).map(|(_, r)| r.left).min().unwrap_or(w - b);
        let name_w = gdi::text_width(dc, f.title, &self.camera_name).min(first_btn_x - x - (8.0 * s) as i32).max(0);
        gdi::text(dc, f.title, &self.camera_name, gdi::rect(x, b, x + name_w, b + hh), color::TEXT, gdi::LEFT_MID);
        x += name_w + (8.0 * s) as i32;
        let mut chips: Vec<(String, COLORREF, COLORREF)> = self.chips.iter().map(|t| (t.chip().to_string(), color::CHIP_BG, color::CHIP_TEXT)).collect();
        match &self.call {
            Some(CallState::Ringing { .. }) => chips = vec![("Ringing".into(), color::GREEN_CHIP_BG, color::GREEN_CHIP_TEXT)],
            Some(CallState::InCall { since, .. }) => {
                let t = now.saturating_sub(*since) / 1000;
                chips = vec![(format!("On call {}:{:02}", t / 60, t % 60), color::GREEN_CHIP_BG, color::GREEN_CHIP_TEXT)];
            }
            _ => {}
        }
        if self.hd {
            chips.push(("HD".into(), color::BLUE_BG, color::BLUE_TEXT));
        }
        let ch = (20.0 * s) as i32;
        for (label, bg, fg) in chips {
            let tw = gdi::text_width(dc, f.chip, &label) + (16.0 * s) as i32;
            if x + tw > first_btn_x - (4.0 * s) as i32 {
                break;
            }
            let r = gdi::rect(x, cy - ch / 2, x + tw, cy + ch / 2);
            gdi::round_rect(dc, r, ch, Some(bg), None);
            gdi::text(dc, f.chip, &label, r, fg, gdi::CENTER);
            x += tw + (6.0 * s) as i32;
        }

        // buttons
        let pinned = self.life.as_ref().map(|l| l.pinned).unwrap_or(false);
        for (btn, r) in &btns {
            let hot = self.hot == Some(*btn);
            let (label, icon, bg, fg): (&str, bool, Option<COLORREF>, COLORREF) = match btn {
                Btn::Pin => (if pinned { glyph::PINNED } else { glyph::PIN }, true, if pinned { Some(color::BLUE_BG) } else { None }, if pinned { color::BLUE_TEXT } else { color::TEXT_DIM }),
                Btn::Mute => (if self.muted { glyph::MUTE } else { glyph::VOLUME }, true, None, color::TEXT_DIM),
                Btn::Hd => ("HD", false, if self.hd { Some(color::BLUE_BG) } else { None }, if self.hd { color::BLUE_TEXT } else { color::TEXT_DIM }),
                Btn::Open => (glyph::OPEN, true, None, color::TEXT_DIM),
                Btn::Close => (glyph::CLOSE, true, None, color::TEXT_DIM),
                Btn::Answer => ("Answer", false, Some(color::GREEN_BTN), color::TEXT),
                Btn::Ignore => ("Ignore", false, None, color::TEXT),
                Btn::MuteMic => {
                    let m = matches!(self.call, Some(CallState::InCall { mic_muted: true, .. }));
                    (if m { "Unmute mic" } else { "Mute mic" }, false, if m { Some(color::BLUE_BG) } else { None }, color::TEXT)
                }
                Btn::Talk => {
                    let t = matches!(self.call, Some(CallState::InCall { talking: true, .. }));
                    ("Hold to talk", false, if t { Some(color::GREEN_BTN) } else { None }, color::TEXT)
                }
                Btn::HangUp => ("Hang up", false, Some(color::RED), color::TEXT),
            };
            let footer_btn = matches!(btn, Btn::Answer | Btn::Ignore | Btn::MuteMic | Btn::Talk | Btn::HangUp);
            let radius = ((if footer_btn { 8.0 } else { 6.0 }) * s) as i32;
            match bg {
                Some(c) => gdi::round_rect(dc, *r, radius, Some(if hot { lighten(c) } else { c }), None),
                None if footer_btn => gdi::round_rect(dc, *r, radius, if hot { Some(color::HOVER) } else { None }, Some((color::OUTLINE, (1.0 * s).max(1.0) as i32))),
                None if hot => gdi::round_rect(dc, *r, radius, Some(color::HOVER), None),
                None => {}
            }
            let font = if icon { f.icon } else if footer_btn { f.button } else { f.chip };
            gdi::text(dc, font, label, *r, fg, gdi::CENTER);
        }

        // footer
        let fh = self.footer_h(s);
        if fh > 0 {
            let top = h - b - fh;
            gdi::line(dc, b, top, w - b, top, color::LINE, 1);
            let pad = (14.0 * s) as i32;
            match &self.call {
                Some(CallState::InCall { mic_muted, .. }) => {
                    let mid = top + fh / 2;
                    let mx = b + pad;
                    gdi::text(dc, f.icon, if *mic_muted { glyph::MIC_OFF } else { glyph::MIC }, gdi::rect(mx, top, mx + (18.0 * s) as i32, h - b), if *mic_muted { color::TEXT_FAINT } else { color::GREEN_CHIP_TEXT }, gdi::CENTER);
                    // level bars
                    let bars = 8;
                    let bw = (5.0 * s) as i32;
                    let lvl = if *mic_muted { 0.0 } else { self.mic_level.clamp(0.0, 1.0) };
                    let lit = (lvl * bars as f32).ceil() as i32;
                    let left = mx + (24.0 * s) as i32;
                    for i in 0..bars {
                        let bh = ((6 + i * 2) as f32 * s) as i32;
                        let l = left + i * (bw + (3.0 * s) as i32);
                        let r = gdi::rect(l, mid + (8.0 * s) as i32 - bh, l + bw, mid + (8.0 * s) as i32);
                        if l + bw > btns.iter().filter(|(_, r)| r.top >= top).map(|(_, r)| r.left).min().unwrap_or(w) - 4 {
                            break;
                        }
                        gdi::round_rect(dc, r, (2.0 * s) as i32, Some(if i < lit { color::GREEN } else { color::OUTLINE }), None);
                    }
                }
                Some(CallState::Ringing { .. }) => {}
                _ => {
                    let (left_text, right_text, frac) = match &self.life {
                        Some(l) => {
                            let st = l.status_text(now);
                            let hint = if l.pinned {
                                "Stays open until you close it"
                            } else if l.is_active() {
                                "then linger"
                            } else {
                                "Hover pauses - Pin keeps it"
                            };
                            (st, hint.to_string(), if l.is_active() || l.pinned { None } else { Some(l.linger_fraction()) })
                        }
                        None => (String::new(), String::new(), None),
                    };
                    let mut tx = b + pad;
                    let mid = top + fh / 2;
                    match frac {
                        Some(fr) => {
                            let rr = (7.0 * s) as i32;
                            gdi::ring(dc, tx + rr, mid, rr, fr, (2.5 * s).max(2.0) as i32, color::OUTLINE, color::AMBER);
                            tx += 2 * rr + (8.0 * s) as i32;
                        }
                        None => {
                            let active = self.life.as_ref().map(|l| l.is_active() && !l.pinned).unwrap_or(false);
                            gdi::ellipse(dc, tx + (4.0 * s) as i32, mid, (4.0 * s) as i32, if active { color::RED_DOT } else { color::BLUE });
                            tx += (14.0 * s) as i32;
                        }
                    }
                    gdi::text(dc, f.text, &left_text, gdi::rect(tx, top, w / 2 + (40.0 * s) as i32, h - b), color::TEXT, gdi::LEFT_MID);
                    gdi::text(dc, f.small, &right_text, gdi::rect(w / 2, top, w - b - pad, h - b), color::TEXT_FAINT, gdi::RIGHT_MID);
                }
            }
        }
        // resize grip hint (bottom-right) for alerts and wall tiles
        let _ = now;
    }

    pub fn invalidate(&self) {
        if !self.hwnd.0.is_null() {
            unsafe {
                let _ = InvalidateRect(self.hwnd, None, false);
            }
        }
    }

    pub fn rect(&self) -> Rect {
        let mut r = RECT::default();
        unsafe {
            let _ = GetWindowRect(self.hwnd, &mut r);
        }
        Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top)
    }

    pub fn set_notice(&mut self, n: Option<String>) {
        self.notice = n;
        unsafe {
            let _ = InvalidateRect(self.video, None, true);
        }
    }

    /// Starts (or restarts) playback of `url`.
    pub fn play(&mut self, url: &str) {
        self.stream_url = Some(url.to_string());
        self.retry_at = None;
        if self.player.is_none() {
            match Player::new(self.video.0 as isize, &crate::app::mpv::live_options(self.muted)) {
                Ok(p) => {
                    p.set_wakeup(wakeup, self.hwnd.0);
                    self.player = Some(p);
                }
                Err(e) => {
                    self.set_notice(Some(format!("Video unavailable: {e:#}")));
                    return;
                }
            }
        }
        if let Some(p) = &self.player {
            crate::app::mpv::load_stream(p, url);
            self.waiting_since = Some(mono_ms());
        }
    }

    pub fn set_muted(&mut self, m: bool) {
        self.muted = m;
        if let Some(p) = &self.player {
            p.set("mute", if m { "yes" } else { "no" });
        }
        self.invalidate();
    }

    /// Drains mpv events: shows errors, schedules reconnects.
    fn mpv_events(&mut self) {
        let mut events = vec![];
        if let Some(p) = &self.player {
            while let Some(e) = p.next_event() {
                events.push(e);
            }
        }
        for (id, extra) in events {
            match id {
                crate::app::mpv::EV_PLAYBACK_RESTART => {
                    self.waiting_since = None;
                    if self.notice.is_some() {
                        self.set_notice(None);
                    }
                }
                crate::app::mpv::EV_END_FILE => {
                    if let Some((reason, err)) = extra {
                        if reason == crate::app::mpv::END_REASON_ERROR || reason == crate::app::mpv::END_REASON_EOF {
                            let why = if reason == crate::app::mpv::END_REASON_ERROR {
                                self.player.as_ref().map(|p| p.error_text(err)).unwrap_or_default()
                            } else {
                                "stream ended".into()
                            };
                            log::info!("{}: video stopped ({why}), retrying", self.camera_name);
                            self.set_notice(Some(format!("Video lost ({why}). Retrying...")));
                            self.retry_at = Some(mono_ms() + 3000);
                            self.waiting_since = None;
                        }
                    }
                }
                _ => {}
            }
        }
    }

    /// Called by the app's tick: retry playback when due.
    pub fn tick_retry(&mut self, now: u64) {
        if let (Some(at), Some(url)) = (self.retry_at, self.stream_url.clone()) {
            if now >= at {
                self.retry_at = None;
                if let Some(p) = &self.player {
                    crate::app::mpv::load_stream(p, &url);
                    self.waiting_since = Some(now);
                }
            }
        }
        if let (Some(since), Some(url)) = (self.waiting_since, self.stream_url.clone()) {
            if now >= since + WATCHDOG_MS {
                log::info!("{}: no picture after {} s, reloading", self.camera_name, WATCHDOG_MS / 1000);
                self.set_notice(Some(NO_PICTURE.into()));
                if let Some(p) = &self.player {
                    crate::app::mpv::load_stream(p, &url);
                }
                self.waiting_since = Some(now);
            }
        }
    }
}

fn lighten(c: COLORREF) -> COLORREF {
    let v = c.0;
    let f = |x: u32| (x + (255 - x) / 6).min(255);
    COLORREF(f(v & 0xff) | (f((v >> 8) & 0xff) << 8) | (f((v >> 16) & 0xff) << 16))
}

unsafe extern "C" fn wakeup(data: *mut std::ffi::c_void) {
    let _ = PostMessageW(HWND(data), WM_MPV, WPARAM(0), LPARAM(0));
}

/// Creates the window (hidden) and its video child. Call `show` after positioning.
pub fn create(view: View, r: Rect, topmost: bool, activate: bool) -> ViewRc {
    register();
    let rc = Rc::new(RefCell::new(view));
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let cls = wide(CLASS);
        let title = wide(&rc.borrow().camera_name);
        let mut ex = WS_EX_TOOLWINDOW;
        if topmost {
            ex |= WS_EX_TOPMOST;
        }
        if !activate {
            ex |= WS_EX_NOACTIVATE;
        }
        let ptr = Rc::into_raw(rc.clone()) as *const std::ffi::c_void;
        let hwnd = CreateWindowExW(
            ex,
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_CLIPCHILDREN,
            r.x,
            r.y,
            r.w,
            r.h,
            None,
            None,
            hinst,
            Some(ptr),
        )
        .expect("create camera window");
        let pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, std::mem::size_of_val(&pref) as u32);
        let vcls = wide(VIDEO_CLASS);
        let video = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(vcls.as_ptr()),
            PCWSTR::null(),
            WS_CHILD | WS_VISIBLE | WS_CLIPSIBLINGS | WS_CLIPCHILDREN,
            0,
            0,
            10,
            10,
            hwnd,
            None,
            hinst,
            Some(ptr),
        )
        .expect("create video window");
        {
            let mut v = rc.borrow_mut();
            v.hwnd = hwnd;
            v.video = video;
        }
        layout(&rc.borrow());
    }
    rc
}

pub fn show(v: &View, activate: bool) {
    unsafe {
        let _ = ShowWindow(v.hwnd, if activate { SW_SHOW } else { SW_SHOWNOACTIVATE });
        if v.kind != Kind::Wall {
            let _ = SetWindowPos(v.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
}

pub fn destroy(rc: &ViewRc) {
    let hwnd = {
        let mut v = rc.borrow_mut();
        v.player = None; // stops mpv before its window goes away
        v.hwnd
    };
    unsafe {
        let _ = DestroyWindow(hwnd);
    }
}

fn layout(v: &View) {
    unsafe {
        let mut cr = RECT::default();
        let _ = GetClientRect(v.hwnd, &mut cr);
        let r = v.video_rect(cr.right, cr.bottom);
        let _ = SetWindowPos(v.video, None, r.left, r.top, (r.right - r.left).max(1), (r.bottom - r.top).max(1), SWP_NOZORDER | SWP_NOACTIVATE);
    }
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
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let buf = gdi::Buffer::new(dc, cr.right, cr.bottom);
            v.paint(buf.dc, cr.right, cr.bottom);
            buf.blit(dc, cr.right, cr.bottom);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            layout(&v);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let r = &*(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let (sx, sy) = lparam_xy(lp);
            let mut pt = POINT { x: sx, y: sy };
            let _ = ScreenToClient(hwnd, &mut pt);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let s = v.scale();
            let grip = (7.0 * s) as i32;
            let (x, y, w, h) = (pt.x, pt.y, cr.right, cr.bottom);
            let l = x < grip;
            let r = x >= w - grip;
            let t = y < grip;
            let b = y >= h - grip;
            let hit = match (l, r, t, b) {
                (true, _, true, _) => HTTOPLEFT,
                (_, true, true, _) => HTTOPRIGHT,
                (true, _, _, true) => HTBOTTOMLEFT,
                (_, true, _, true) => HTBOTTOMRIGHT,
                (true, ..) => HTLEFT,
                (_, true, ..) => HTRIGHT,
                (_, _, true, _) => HTTOP,
                (_, _, _, true) => HTBOTTOM,
                _ => {
                    if v.buttons(w, h).iter().any(|(_, r)| gdi::contains(r, x, y)) {
                        HTCLIENT
                    } else if y < v.border(s) + v.header_h(s) {
                        HTCAPTION
                    } else {
                        HTCLIENT
                    }
                }
            };
            LRESULT(hit as isize)
        }
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let hot = v.buttons(cr.right, cr.bottom).into_iter().find(|(_, r)| gdi::contains(r, x, y)).map(|(b, _)| b);
            if hot != v.hot {
                v.hot = hot;
                let _ = InvalidateRect(hwnd, None, false);
            }
            let mut tme = windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT {
                cbSize: std::mem::size_of::<windows::Win32::UI::Input::KeyboardAndMouse::TRACKMOUSEEVENT>() as u32,
                dwFlags: windows::Win32::UI::Input::KeyboardAndMouse::TME_LEAVE,
                hwndTrack: hwnd,
                dwHoverTime: 0,
            };
            let _ = windows::Win32::UI::Input::KeyboardAndMouse::TrackMouseEvent(&mut tme);
            LRESULT(0)
        }
        0x02A3 /* WM_MOUSELEAVE */ => {
            if v.hot.is_some() {
                v.hot = None;
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = lparam_xy(lp);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            v.pressed = v.buttons(cr.right, cr.bottom).into_iter().find(|(_, r)| gdi::contains(r, x, y)).map(|(b, _)| b);
            if v.pressed == Some(Btn::Talk) {
                push(Cmd::Talk { view: id, down: true });
            }
            SetCapture(hwnd);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let (x, y) = lparam_xy(lp);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let up = v.buttons(cr.right, cr.bottom).into_iter().find(|(_, r)| gdi::contains(r, x, y)).map(|(b, _)| b);
            let pressed = v.pressed.take();
            if pressed == Some(Btn::Talk) {
                push(Cmd::Talk { view: id, down: false });
            } else if let (Some(p), Some(u)) = (pressed, up) {
                if p == u {
                    push(Cmd::Button { view: id, btn: u });
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK | WM_NCLBUTTONDBLCLK => {
            push(Cmd::DoubleClick { view: id });
            LRESULT(0)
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
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            let s = v.scale();
            mm.ptMinTrackSize = POINT { x: (220.0 * s) as i32, y: (160.0 * s) as i32 };
            LRESULT(0)
        }
        WM_MPV => {
            v.mpv_events();
            LRESULT(0)
        }
        WM_MOUSEACTIVATE if v.kind != Kind::Wall => LRESULT(MA_NOACTIVATE as isize),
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

unsafe extern "system" fn video_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_NCCREATE => {
            let cs = &*(lp.0 as *const CREATESTRUCTW);
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, cs.lpCreateParams as isize);
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            gdi::fill(dc, cr, COLORREF(0));
            let p = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<View>;
            if !p.is_null() {
                if let Ok(v) = (*p).try_borrow() {
                    if let Some(n) = &v.notice {
                        let s = GetDpiForWindow(hwnd) as f32 / 96.0;
                        let f = Fonts::new(s);
                        let mut r = cr;
                        r.left += (12.0 * s) as i32;
                        r.right -= (12.0 * s) as i32;
                        let mut w: Vec<u16> = n.encode_utf16().collect();
                        let of = SelectObject(dc, f.text);
                        SetBkMode(dc, TRANSPARENT);
                        SetTextColor(dc, color::TEXT_DIM);
                        let mut measure = r;
                        DrawTextW(dc, &mut w, &mut measure, DT_CENTER | DT_WORDBREAK | DT_CALCRECT | DT_NOPREFIX);
                        let th = measure.bottom - measure.top;
                        r.top = (cr.bottom - th) / 2;
                        r.bottom = r.top + th;
                        DrawTextW(dc, &mut w, &mut r, DT_CENTER | DT_WORDBREAK | DT_NOPREFIX);
                        SelectObject(dc, of);
                    }
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let parent = GetParent(hwnd).unwrap_or_default();
            if let Some(rc) = view_of(parent) {
                if let Ok(v) = rc.try_borrow() {
                    push(Cmd::DoubleClick { view: v.id });
                }
            }
            LRESULT(0)
        }
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// How long a stream may load before the watchdog says so and reloads it.
pub const WATCHDOG_MS: u64 = 15_000;
pub const NO_PICTURE: &str = "No picture after 15 s, retrying. Check that RTSP is on for this camera in Protect.";
