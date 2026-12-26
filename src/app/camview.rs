//! A camera window: one per camera, opened by the user (permanent) or by an alert (temporary,
//! closes after the alert's linger). A doorbell ring turns it into a call. The video fills the
//! window; the controls float over it and fade out when the mouse is away or still. An alert
//! shows as a light red bar along the bottom. Drag anywhere to move, drag the edges to resize
//! (the picture's shape is kept), wheel to zoom, double-click for full screen, right-click for
//! every action. The window procedure never touches app state directly: it queues `Cmd`s.

use crate::app::overlay::{self, glyph, rect, Align, BtnState, Font, Scene, BLACK, GREEN, RED, WHITE};
use crate::app::surface::{Surface, WM_MPV};
use crate::app::sys::{mono_ms, wide};
use crate::app::ui_queue::{push, Cmd};
use porchlight::core::clip::{clock, ClipData};
use porchlight::core::hold::Hold;
use porchlight::core::layout::{fit_by_priority, fit_pills, keep_aspect, Edge, PillStyle};
use porchlight::core::lifecycle::PopupLife;
use porchlight::core::model::AlertType;
use porchlight::core::placement::Rect;
use porchlight::core::rules::StreamQuality;
use porchlight::core::shared_stack::Values;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL};
use windows::Win32::UI::WindowsAndMessaging::*;

pub use crate::app::overlay::Btn;

/// Light red of the alert bar, its text, and the countdown strip.
pub const ALERT_BAR: u32 = 0xfca5a5;
pub const ALERT_TEXT: u32 = 0x7f1d1d;
pub const ALERT_STRONG: u32 = 0xef4444;

#[derive(Debug, Clone, PartialEq)]
pub enum CallState {
    Ringing { since: u64 },
    InCall { since: u64, mic_muted: bool, push_to_talk: bool, talking: bool },
}

/// The recording a window plays.
pub struct Clip {
    pub data: Arc<ClipData>,
    /// The small version, once it is here.
    pub small: Option<Arc<ClipData>>,
    /// Its time span (ms).
    pub from: i64,
    pub to: i64,
    /// When the alert was, as shown in the window.
    pub label: String,
}

pub struct View {
    pub id: u64,
    /// Set for a window that plays a recording (always permanent, and not the camera's window).
    pub clip: Option<Clip>,
    /// Its recording could not be had, and the notice says so.
    pub clip_over: bool,
    /// "Save clip" is at work.
    pub saving: bool,
    /// Opened by the user, or kept (moved, resized, pinned): stays until closed.
    /// Otherwise opened by an alert and closes when the alert's linger runs out.
    pub permanent: bool,
    /// Opened by a doorbell ring (closes when the call is declined or ends, unless permanent).
    pub ring_opened: bool,
    pub camera_id: String,
    pub camera_name: String,
    pub portrait: bool,
    /// Alert types shown in the alert bar while `life` runs.
    pub chips: Vec<AlertType>,
    /// The current alert: active while Protect reports it, then the linger.
    pub life: Option<PopupLife>,
    pub muted: bool,
    pub quality: StreamQuality,
    /// Qualities the camera offers (known once a stream was fetched).
    pub qualities: Vec<StreamQuality>,
    /// The console gave no video address: when to ask again, and how often that failed so far.
    pub ask_again: Option<(u64, u32)>,
    /// The rule whose alert opened it, and that rule's cooldown (starts when the window closes).
    pub cooldown: Option<(String, u32)>,
    /// When the video address was last asked for.
    pub asked_at: u64,
    /// Quality to go back to when leaving full screen.
    pub fs_quality: Option<StreamQuality>,
    pub call: Option<CallState>,
    /// The call's line in the history (its time).
    pub call_line: i64,
    /// Whether the sound was off before the call.
    pub muted_before: Option<bool>,
    pub mic_level: f32,
    pub hovered: bool,
    pub surface: Option<Surface>,
    pub hwnd: HWND,
    pub opened_seq: u64,
    /// Size the user gave it by resizing (kept until the window closes).
    pub size: Option<(i32, i32)>,
    /// Dragged out of the stack: stays where it was put.
    pub floating: bool,
    /// The user pulls at an edge (not: Windows changed its size on another monitor).
    pub resized: bool,
    /// Its place in the stack: lower numbers are nearer the corner (see core::shared_stack).
    pub order: u64,
    /// What it last told other apps about its place in the stack.
    pub published: Option<Values>,
    /// The mouse has it: the stack leaves it where it is.
    pub hold: Hold,
    /// Where the app last put it (to tell the user's moves from its own).
    pub placed: Rect,
    anim: Option<Anim>,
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

/// A slide to a new place in the stack.
#[derive(Clone, Copy)]
struct Anim {
    from: Rect,
    to: Rect,
    start: u64,
}

pub type ViewRc = Rc<RefCell<View>>;

const CLASS: &str = "PorchlightCamView";
const TIMER_HOVER: usize = 1;
const TIMER_ANIM: usize = 2;
const ANIM_MS: u64 = 180;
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
                hIcon: crate::app::tray::app_icon(32),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        *r.borrow_mut() = true;
    });
}

impl View {
    pub fn new(id: u64, permanent: bool, camera_id: &str, camera_name: &str) -> View {
        View {
            id,
            clip: None,
            clip_over: false,
            saving: false,
            permanent,
            ring_opened: false,
            camera_id: camera_id.into(),
            camera_name: camera_name.into(),
            portrait: false,
            chips: vec![],
            life: None,
            muted: true,
            quality: StreamQuality::Medium,
            qualities: vec![],
            ask_again: None,
            cooldown: None,
            asked_at: 0,
            fs_quality: None,
            call: None,
            call_line: 0,
            muted_before: None,
            mic_level: 0.0,
            hovered: false,
            surface: None,
            hwnd: HWND::default(),
            opened_seq: 0,
            size: None,
            floating: false,
            resized: false,
            order: 0,
            published: None,
            hold: Hold::default(),
            placed: Rect::new(0, 0, 0, 0),
            anim: None,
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
        let on = match b {
            Btn::OnTop => self.on_top,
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

    /// True while an alert's bar shows (active alert, or its linger).
    pub fn alerting(&self) -> bool {
        self.life.is_some() && !self.call_active()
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
        let alerting = self.alerting();
        let zoomed = self.surface.as_ref().map(|s| s.zoom.is_zoomed()).unwrap_or(false);
        // the alert bar along the bottom edge; the controls sit above it
        let bar_h = if alerting { sc.px(26.0) } else { 0 };

        if ringing {
            let pulse = 0.55 + 0.45 * ((now % 1200) as f32 / 1200.0 * std::f32::consts::TAU).sin().abs();
            let t = sc.px(4.0);
            frame(&mut sc, GREEN, t, pulse);
        }
        if controls {
            sc.grad(rect(0, 0, w, sc.px(78.0)), BLACK, 0.6, 0.0);
            sc.grad(rect(0, h - bar_h - sc.px(96.0), w, h - bar_h), BLACK, 0.0, 0.7);
        }

        // top row: close on the right, name (and call state) on the left
        let mut right_limit = w - pad;
        if controls {
            let r = rect(w - pad - bs, pad, w - pad, pad + bs);
            sc.icon_button(Btn::Close, r, glyph::CLOSE, self.st(Btn::Close));
            right_limit = r.left - gap;
        }
        let title = match &self.clip {
            Some(c) => format!("{} \u{00B7} {}", self.camera_name, c.label),
            None => self.camera_name.clone(),
        };
        if controls || !self.permanent || call_active || zoomed || self.clip.is_some() {
            let mut chips: Vec<(String, u32, f32, u32)> = vec![];
            match &self.call {
                Some(CallState::Ringing { .. }) => chips.push(("Ringing".into(), GREEN, 1.0, WHITE)),
                Some(CallState::InCall { since, .. }) => {
                    let t = now.saturating_sub(*since) / 1000;
                    chips.push((format!("On Call {}:{:02}", t / 60, t % 60), GREEN, 1.0, WHITE));
                }
                _ => {}
            }
            if let Some(z) = self.surface.as_ref().map(|s| s.zoom).filter(|z| z.is_zoomed()) {
                chips.push((format!("{:.1}\u{00D7}", z.z), WHITE, 0.25, WHITE));
            }
            let ch = overlay::chrome();
            // over the dark shade behind the controls the name is white; on its own pill it follows the theme
            let name_c = if controls { WHITE } else { ch.fg };
            let name_font = Font::text(16.0 * s, 600);
            let chip_px = 12.0 * s;
            let cy = pad + bs / 2;
            let dot = !self.permanent || call_active;
            let dot_w = if dot { sc.px(14.0) } else { 0 };
            let name_w = overlay::measure(&title, name_font);
            let chip_ws: Vec<i32> = chips.iter().map(|c| overlay::measure(&c.0, Font::text(chip_px, 600)) + (chip_px * 1.3) as i32).collect();
            let mut total = dot_w + name_w + chip_ws.iter().map(|w| w + sc.px(6.0)).sum::<i32>();
            let x0 = pad + if controls { sc.px(4.0) } else { sc.px(10.0) };
            let max_w = right_limit - x0;
            if !controls {
                total = total.min(max_w);
                sc.fill(rect(pad, pad + sc.px(3.0), x0 + total + sc.px(10.0), pad + bs - sc.px(3.0)), bs, ch.bg.0, 0.8);
            }
            let mut x = x0;
            if dot {
                let c = if call_active { overlay::GREEN_LIGHT } else if alerting { ALERT_STRONG } else { 0x9ca3af };
                let d = sc.px(8.0);
                sc.fill(rect(x, cy - d / 2, x + d, cy - d / 2 + d), d, c, 1.0);
                x += dot_w;
            }
            let room_for_name = (right_limit - x).max(0);
            sc.text(rect(x, pad, x + name_w.min(room_for_name), pad + bs), &title, name_font, name_c, 1.0, Align::Left, controls);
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
        let by = h - bar_h - pad - bs;
        match &self.call {
            Some(CallState::Ringing { .. }) => {
                let ph = sc.px(44.0);
                let y = h - pad - ph;
                let pills = [(Btn::Answer, glyph::PHONE, "Answer", GREEN), (Btn::Ignore, glyph::HANG_UP, "Decline", RED)];
                let shown = |g: &'static str, label: &'static str, style: PillStyle| match style {
                    PillStyle::Full => (g, label),
                    PillStyle::Text => ("", label),
                    PillStyle::Short => (g, ""),
                };
                let (style, k, widths) = fit_pills(w - 2 * pad - gap, sc.px(150.0), sc.px(9.0), |style, k| {
                    pills
                        .iter()
                        .map(|&(_, g, label, _)| {
                            let (g, label) = shown(g, label, style);
                            let (iw, tw) = overlay::pill_content(ph, g, label, k);
                            iw + tw
                        })
                        .collect()
                });
                let mut x = (w - widths.iter().sum::<i32>() - gap) / 2;
                for ((b, g, label, c), pw) in pills.into_iter().zip(widths) {
                    let (g, label) = shown(g, label, style);
                    sc.pill_button(b, rect(x, y, x + pw, y + ph), g, label, Some((c, WHITE)), self.st(b), k);
                    x += pw + gap;
                }
            }
            Some(CallState::InCall { mic_muted, push_to_talk, .. }) => {
                let ph = sc.px(40.0);
                let y = h - pad - ph;
                let ch = overlay::chrome();
                let mut pills: Vec<(Btn, &'static str, &'static str, Option<(u32, u32)>)> = vec![(Btn::MuteMic, if *mic_muted { glyph::MIC_OFF } else { glyph::MIC }, if *mic_muted { "Unmute" } else { "Mute" }, if *mic_muted { Some((ch.accent, ch.on_accent)) } else { None })];
                if *push_to_talk {
                    pills.push((Btn::Talk, glyph::MIC, "Hold to Talk", if self.st(Btn::Talk).on { Some((GREEN, WHITE)) } else { None }));
                }
                pills.push((Btn::HangUp, glyph::HANG_UP, "Hang Up", Some((RED, WHITE))));
                let meter_w = if w > sc.px(380.0) { sc.px(96.0) } else { 0 };
                // what a button shows in each style: (glyph, label)
                let shown = |b: Btn, g: &'static str, label: &'static str, style: PillStyle| match style {
                    PillStyle::Full => (g, label),
                    PillStyle::Text => ("", label),
                    PillStyle::Short if b == Btn::Talk => ("", label),
                    PillStyle::Short => (g, ""),
                };
                let n = pills.len() as i32;
                let (style, k, widths) = fit_pills(w - 2 * pad - meter_w - (n - 1) * gap, sc.px(130.0), sc.px(9.0), |style, k| {
                    pills
                        .iter()
                        .map(|&(b, g, label, _)| {
                            // (room for "Unmute" also while it says "Mute": the row stays put when pressed)
                            let (g, label) = shown(b, g, if b == Btn::MuteMic { "Unmute" } else { label }, style);
                            let (iw, tw) = overlay::pill_content(ph, g, label, k);
                            iw + tw
                        })
                        .collect()
                });
                let total = widths.iter().sum::<i32>() + (n - 1) * gap;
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
                for ((b, g, label, c), pw) in pills.into_iter().zip(widths) {
                    let (g, label) = shown(b, g, label, style);
                    sc.pill_button(b, rect(x, y, x + pw, y + ph), g, label, c, self.st(b), k);
                    x += pw + gap;
                }
            }
            _ if controls && self.clip.is_some() => self.clip_controls(&mut sc, by, bs, pad, gap),
            _ if controls => {
                let keep_btn = if self.permanent { Btn::OnTop } else { Btn::Pin };
                let fs = if self.fullscreen.is_some() { glyph::BACK_TO_WINDOW } else { glyph::FULLSCREEN };
                let q = self.quality.label();
                let qw = overlay::measure(q, Font::text(bs as f32 * 0.44, 700)) + sc.px(18.0);
                let mut btns: Vec<(Btn, &str, u8, i32)> = vec![
                    (Btn::Snapshot, glyph::CAMERA, 4, bs),
                    (Btn::Mute, if self.muted { glyph::MUTE } else { glyph::VOLUME }, 5, bs),
                    (Btn::Hd, q, 3, qw.max(bs)),
                    (keep_btn, glyph::PIN, 6, bs),
                    (Btn::FullScreen, fs, 2, bs),
                    (Btn::Open, glyph::GLOBE, 1, bs),
                ];
                if zoomed {
                    btns.insert(0, (Btn::ZoomReset, "1\u{00D7}", 7, bs));
                }
                if self.floating && self.fullscreen.is_none() {
                    btns.insert(0, (Btn::BackToStack, glyph::BACK_TO_STACK, 4, bs));
                }
                let status_min = sc.px(70.0);
                let keep = fit_by_priority(&btns.iter().map(|b| (b.3, b.2)).collect::<Vec<_>>(), gap, w - 2 * pad - status_min);
                let total: i32 = keep.iter().map(|&i| btns[i].3).sum::<i32>() + (keep.len() as i32 - 1).max(0) * gap;
                let mut x = w - pad - total;
                let first_x = x;
                for i in keep {
                    let (b, g, _, bw) = btns[i];
                    let r = rect(x, by, x + bw, by + bs);
                    if b == Btn::Hd || b == Btn::ZoomReset {
                        sc.label_button(b, r, g, self.st(b));
                    } else {
                        sc.icon_button(b, r, g, self.st(b));
                    }
                    x += bw + gap;
                }
                // status on the left: a temporary window counts down, a permanent one is live
                let status = match &self.life {
                    Some(l) if !self.permanent => l.status_text(now),
                    _ if self.surface.as_ref().map(|s| s.playing).unwrap_or(false) => "Live".into(),
                    _ => String::new(),
                };
                if !status.is_empty() {
                    let f = Font::text(13.0 * s, 600);
                    let mut tx = pad + sc.px(4.0);
                    if status == "Live" {
                        let d = sc.px(8.0);
                        sc.fill(rect(tx, by + bs / 2 - d / 2, tx + d, by + bs / 2 - d / 2 + d), d, overlay::RED, 1.0);
                        tx += sc.px(14.0);
                    }
                    sc.text(rect(tx, by, first_x - gap, by + bs), &status, f, WHITE, 0.95, Align::Left, true);
                }
            }
            _ => {}
        }

        // the alert bar: what was seen, and (temporary windows) how long until it closes
        if alerting {
            let top = h - bar_h;
            sc.fill(rect(0, top, w, h), 0, ALERT_BAR, 1.0);
            if let Some(l) = &self.life {
                if !l.is_active() {
                    let f = l.linger_fraction().clamp(0.0, 1.0);
                    sc.fill(rect(0, top, (w as f32 * f) as i32, top + sc.px(3.0)), 0, ALERT_STRONG, 1.0);
                }
            }
            let what = if self.chips.is_empty() { "Alert".to_string() } else { self.chips.iter().map(|c| c.label()).collect::<Vec<_>>().join(" \u{00B7} ") };
            let f = Font::text(12.5 * s, 700);
            let right = match &self.life {
                Some(l) if l.is_active() => {
                    let since = match l.phase {
                        porchlight::core::lifecycle::Phase::Active { since_ms } => now.saturating_sub(since_ms) / 1000,
                        _ => 0,
                    };
                    format!("{}:{:02}", since / 60, since % 60)
                }
                Some(l) if !self.permanent => l.status_text(now),
                _ => String::new(),
            };
            let rf = Font::text(12.0 * s, 600);
            let rw = if right.is_empty() { 0 } else { overlay::measure(&right, rf) + sc.px(10.0) };
            sc.text(rect(pad, top, w - pad - rw, h), &what, f, ALERT_TEXT, 1.0, Align::Left, false);
            if rw > 0 {
                sc.text(rect(w - pad - rw, top, w - pad, h), &right, rf, ALERT_TEXT, 0.85, Align::Right, false);
            }
        }
        if let Some(n) = self.surface.as_ref().and_then(|s| s.notice.clone()) {
            sc.notice(&n);
        }
        match &self.toast {
            Some((t, until)) if *until > now => {
                let ch = overlay::chrome();
                let f = Font::text(13.5 * s, 600);
                let tw = overlay::measure(t, f) + sc.px(28.0);
                let th = sc.px(32.0);
                let y = if controls { by - gap - th } else { h - bar_h - pad - th };
                sc.fill(rect(w / 2 - tw / 2, y, w / 2 + tw / 2, y + th), th, ch.bg.0, 0.9);
                sc.text(rect(w / 2 - tw / 2, y, w / 2 + tw / 2, y + th), t, f, ch.fg, 1.0, Align::Center, false);
            }
            Some(_) => self.toast = None,
            None => {}
        }

        // window border colour (Windows 11) mirrors the state
        let border = if self.fullscreen.is_some() {
            BORDER_NONE
        } else if call_active {
            GREEN
        } else if alerting {
            ALERT_STRONG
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

    /// The bottom of a recording's window: the time line, play, time, and the buttons.
    fn clip_controls(&self, sc: &mut Scene, by: i32, bs: i32, pad: i32, gap: i32) {
        let (Some(clip), Some(surf)) = (&self.clip, &self.surface) else { return };
        let Some(play) = &surf.clip else { return };
        let (w, s) = (sc.w, sc.s);
        let fs = if self.fullscreen.is_some() { glyph::BACK_TO_WINDOW } else { glyph::FULLSCREEN };
        let live = "Live";
        let lw = overlay::measure(live, Font::text(bs as f32 * 0.44, 700)) + sc.px(18.0);
        let btns: Vec<(Btn, &str, u8, i32)> = vec![
            (Btn::Live, live, 3, lw.max(bs)),
            (Btn::SaveClip, glyph::SAVE, 1, bs),
            (Btn::Snapshot, glyph::CAMERA, 5, bs),
            (Btn::Mute, if self.muted { glyph::MUTE } else { glyph::VOLUME }, 4, bs),
            (Btn::OnTop, glyph::PIN, 6, bs),
            (Btn::FullScreen, fs, 2, bs),
        ];
        let len = if play.duration > 0.0 { play.duration } else { (clip.to - clip.from) as f64 / 1000.0 };
        let time = format!("{} / {}", clock(play.pos), clock(len));
        let tf = Font::text(13.0 * s, 600);
        let time_w = overlay::measure(&time, tf) + sc.px(6.0);
        sc.icon_button(Btn::PlayPause, rect(pad, by, pad + bs, by + bs), if play.paused || play.ended { glyph::PLAY } else { glyph::PAUSE }, self.st(Btn::PlayPause));
        let tx = pad + bs + gap;
        sc.text(rect(tx, by, tx + time_w, by + bs), &time, tf, WHITE, 0.95, Align::Left, true);
        let room = w - pad - (tx + time_w + gap);
        let keep = fit_by_priority(&btns.iter().map(|b| (b.3, b.2)).collect::<Vec<_>>(), gap, room);
        let total: i32 = keep.iter().map(|&i| btns[i].3).sum::<i32>() + (keep.len() as i32 - 1).max(0) * gap;
        let mut x = w - pad - total;
        for i in keep {
            let (b, g, _, bw) = btns[i];
            let r = rect(x, by, x + bw, by + bs);
            if b == Btn::Live {
                sc.label_button(b, r, g, self.st(b));
            } else {
                sc.icon_button(b, r, g, self.st(b));
            }
            x += bw + gap;
        }
        // the time line: what has arrived, and what was played
        let (l, r) = (pad + sc.px(4.0), w - pad - sc.px(4.0));
        let th = sc.px(4.0).max(3);
        let y = by - sc.px(14.0);
        let at = |f: f64| l + ((r - l) as f64 * f.clamp(0.0, 1.0)) as i32;
        let p = clip.data.progress();
        let have = if p.done { 1.0 } else { p.total.filter(|t| *t > 0).map(|t| p.len as f64 / t as f64).unwrap_or(0.0) };
        let done = at(play.pos / len.max(0.1));
        let accent = overlay::chrome().accent;
        sc.fill(rect(l, y, r, y + th), th, WHITE, 0.28);
        sc.fill(rect(l, y, at(have), y + th), th, WHITE, 0.3);
        sc.fill(rect(l, y, done, y + th), th, accent, 1.0);
        let st = self.st(Btn::Seek);
        let d = sc.px(if st.hot || st.pressed { 14.0 } else { 10.0 });
        sc.fill(rect(done - d / 2, y + th / 2 - d / 2, done - d / 2 + d, y + th / 2 - d / 2 + d), d, WHITE, 1.0);
        sc.hits.push((Btn::Seek, rect(l - sc.px(4.0), y - sc.px(8.0), r + sc.px(4.0), y + th + sc.px(6.0))));
    }

    /// The mouse is at `x` on the time line.
    fn seek_to_x(&mut self, x: i32) {
        let Some(r) = self.scene.as_ref().and_then(|s| s.hits.iter().find(|(b, _)| *b == Btn::Seek).map(|(_, r)| *r)) else { return };
        let edge = (4.0 * self.scale()) as i32;
        let f = (x - r.left - edge) as f64 / (r.right - r.left - 2 * edge).max(1) as f64;
        if let Some(s) = &mut self.surface {
            let len = s.clip.as_ref().map(|c| c.duration).unwrap_or(0.0);
            s.seek(f.clamp(0.0, 1.0) * len, false);
        }
        self.render();
    }

    pub fn toggle_pause(&mut self) {
        if let Some(s) = &mut self.surface {
            s.toggle_pause();
        }
        self.render();
    }

    /// The recording's own time of the picture on screen (now, for live video).
    pub fn picture_time(&self) -> chrono::DateTime<chrono::Local> {
        use chrono::TimeZone;
        let t = self.clip.as_ref().map(|c| c.from + self.surface.as_ref().and_then(|s| s.clip.as_ref()).map(|p| (p.pos * 1000.0) as i64).unwrap_or(0));
        t.and_then(|t| chrono::Local.timestamp_millis_opt(t).single()).unwrap_or_else(chrono::Local::now)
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
    /// True while the window shows a picture.
    pub fn playing(&self) -> bool {
        self.surface.as_ref().map(|s| s.playing).unwrap_or(false)
    }

    /// Failed tries in a row to play the video address it has.
    pub fn failed_tries(&self) -> u32 {
        self.surface.as_ref().map(|s| s.failed).unwrap_or(0)
    }

    pub fn tick_retry(&mut self, now: u64) {
        if self.clip.is_some() {
            self.tick_clip(now);
            return;
        }
        if let Some(s) = &mut self.surface {
            s.tick(now);
        }
    }

    fn tick_clip(&mut self, now: u64) {
        let (Some(c), Some(s)) = (&self.clip, &mut self.surface) else { return };
        if s.playing || self.clip_over {
            return;
        }
        let p = c.data.progress();
        s.notice = Some(match p.len {
            0 => "Getting the recording...".to_string(),
            n => format!("Loading the recording: {:.1} MB", n as f64 / 1e6),
        });
        if s.waiting_since.map(|t| p.done && now >= t + crate::app::surface::WATCHDOG_MS).unwrap_or(false) {
            s.waiting_since = None;
            push(Cmd::ClipFailed { view: self.id, error: "the video cannot be played".into(), part: false });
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

    fn topmost(&self) -> bool {
        !self.permanent || self.on_top
    }

    /// Makes an alert's window a permanent one: it stays after the alert and gets a taskbar button.
    pub fn make_permanent(&mut self) {
        if self.permanent {
            return;
        }
        self.permanent = true;
        unsafe {
            let ex = GetWindowLongPtrW(self.hwnd, GWL_EXSTYLE) as u32;
            let ex = (ex & !WS_EX_TOOLWINDOW.0) | WS_EX_APPWINDOW.0;
            SetWindowLongPtrW(self.hwnd, GWL_EXSTYLE, ex as isize);
            add_taskbar_tab(self.hwnd);
        }
        self.render();
    }

    /// Moves the window to `to`: a short slide when it only changes place (unless the user
    /// turned animations off in Windows), at once otherwise.
    pub fn move_to(&mut self, to: Rect, animate: bool) {
        self.placed = to;
        if let Some(r) = self.fullscreen.as_mut() {
            // full screen: where it goes back to
            *r = RECT { left: to.x, top: to.y, right: to.right(), bottom: to.bottom() };
            return;
        }
        let from = self.rect();
        if from == to {
            self.anim = None;
            return;
        }
        let visible = unsafe { IsWindowVisible(self.hwnd).as_bool() };
        if animate && visible && (from.w, from.h) == (to.w, to.h) && animations_on() {
            let start = self.anim.map(|a| if a.to == to { a.start } else { mono_ms() }).unwrap_or_else(mono_ms);
            let from = self.anim.filter(|a| a.to == to).map(|a| a.from).unwrap_or(from);
            self.anim = Some(Anim { from, to, start });
            unsafe {
                SetTimer(self.hwnd, TIMER_ANIM, 10, None);
            }
            return;
        }
        self.anim = None;
        unsafe {
            let _ = KillTimer(self.hwnd, TIMER_ANIM);
            let _ = SetWindowPos(self.hwnd, None, to.x, to.y, to.w, to.h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        if (from.w, from.h) != (to.w, to.h) {
            layout(self);
        }
    }

    /// The mouse has it: a restack must not move it now.
    pub fn is_held(&mut self) -> bool {
        self.hold.keeps(unsafe { GetCapture() } == self.hwnd)
    }

    /// Stops a slide where the window is now. False: there was none.
    fn stop_slide(&mut self) -> bool {
        let slid = self.anim.take().is_some();
        if slid {
            self.placed = self.rect();
        }
        slid
    }

    fn anim_step(&mut self) {
        let Some(a) = self.anim else {
            unsafe {
                let _ = KillTimer(self.hwnd, TIMER_ANIM);
            }
            return;
        };
        let t = (mono_ms().saturating_sub(a.start) as f32 / ANIM_MS as f32).min(1.0);
        let e = 1.0 - (1.0 - t).powi(3);
        let x = a.from.x + ((a.to.x - a.from.x) as f32 * e).round() as i32;
        let y = a.from.y + ((a.to.y - a.from.y) as f32 * e).round() as i32;
        unsafe {
            let _ = SetWindowPos(self.hwnd, None, x, y, 0, 0, SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE);
            if t >= 1.0 {
                self.anim = None;
                let _ = KillTimer(self.hwnd, TIMER_ANIM);
            }
        }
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
                    if let Some(a) = self.anim.take() {
                        // still on its way to its place: it goes back to that one
                        r = RECT { left: a.to.x, top: a.to.y, right: a.to.right(), bottom: a.to.bottom() };
                    }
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
        // (test hook: shows them without the mouse)
        self.controls = want || std::env::var_os("PORCHLIGHT_CONTROLS").is_some();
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
        if self.controls {
            if let Some(s) = &mut self.surface {
                s.poll_clip();
            }
        }
        self.render();
    }

    /// True when this window is what the cursor is over (not covered by another window).
    fn is_top_at(&self, pt: POINT) -> bool {
        crate::app::sys::is_top_window_at(self.hwnd, pt)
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
pub fn create(view: View, r: Rect, topmost: bool) -> ViewRc {
    register();
    let permanent = view.permanent;
    let portrait = view.portrait;
    let muted = view.muted;
    let name = view.camera_name.clone();
    let clip = view.clip.is_some();
    let window_title = match &view.clip {
        Some(c) => format!("{name} {}", c.label),
        None => name.clone(),
    };
    let rc = Rc::new(RefCell::new(view));
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let cls = wide(CLASS);
        let title = wide(&window_title);
        // windows the user opened get a taskbar button; alert windows do not (until kept)
        let mut ex = if permanent { WS_EX_APPWINDOW } else { WS_EX_TOOLWINDOW };
        if topmost {
            ex |= WS_EX_TOPMOST;
        }
        // a sizing frame so Windows resizes it from the edges (WM_NCCALCSIZE keeps it borderless)
        let style = WS_POPUP | WS_CLIPCHILDREN | WS_THICKFRAME | WS_SYSMENU;
        let ptr = Rc::into_raw(rc.clone()) as *const std::ffi::c_void;
        let hwnd = CreateWindowExW(ex, PCWSTR(cls.as_ptr()), PCWSTR(title.as_ptr()), style, r.x, r.y, r.w, r.h, None, None, hinst, Some(ptr)).expect("create camera window");
        set_corners(hwnd, true);
        crate::app::tray::set_window_icon(hwnd);
        let surface = Surface::new(hwnd, hwnd, 0, muted, &name, if portrait { 0.75 } else { 16.0 / 9.0 }, clip);
        {
            let mut v = rc.borrow_mut();
            v.hwnd = hwnd;
            v.on_top = topmost;
            v.placed = r;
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
        let _ = KillTimer(hwnd, TIMER_ANIM);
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
    // no frame: the video reaches the window edge. Answered before borrowing the view, because
    // our own SetWindowPos calls (full screen, slide-in) send it while the view is borrowed.
    if msg == WM_NCCALCSIZE && wp.0 != 0 {
        return LRESULT(0);
    }
    // another app changed the shared stack (also answered while the view is borrowed)
    if msg == crate::app::popupstack::changed_message() {
        crate::app::ui_queue::stack_changed();
        return LRESULT(0);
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
        WM_TIMER if wp.0 == TIMER_ANIM => {
            v.anim_step();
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
            if v.pressed == Some(Btn::Seek) {
                v.seek_to_x(x);
            } else if let Some(mut d) = v.drag {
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
                    v.hold.start();
                    drop(v);
                    let _ = ReleaseCapture();
                    // let Windows move the window (snapping and WM_EXITSIZEMOVE included)
                    SendMessageW(hwnd, WM_SYSCOMMAND, WPARAM(0xF012), LPARAM(0));
                    if rc.try_borrow_mut().map(|mut v| v.hold.asked()).unwrap_or(false) {
                        crate::app::ui_queue::stack_changed();
                    }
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
                    if b == Btn::Seek {
                        v.seek_to_x(x);
                    }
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
                    let slid = v.stop_slide();
                    v.hold.press(slid);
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
            if v.hold.release() {
                crate::app::ui_queue::stack_changed();
            }
            if pressed == Some(Btn::Talk) {
                push(Cmd::Talk { view: id, down: false });
            } else if let (Some(p), Some(u)) = (pressed, up) {
                if p == u && p != Btn::Seek {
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
            if v.hold.release() {
                crate::app::ui_queue::stack_changed();
            }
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
                        // through the app, which also puts the quality back
                        push(Cmd::Button { view: id, btn: Btn::FullScreen });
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
                0x53 if !ctrl => push(Cmd::Button { view: id, btn: Btn::Snapshot }),
                0x43 if ctrl => push(Cmd::Button { view: id, btn: Btn::Snapshot }), // Ctrl+C
                0x20 if v.clip.is_some() => v.toggle_pause(), // space
                0x25 | 0x27 if v.clip.is_some() => {
                    // left, right
                    if let Some(s) = &mut v.surface {
                        s.poll_clip();
                        s.seek(if wp.0 == 0x25 { -5.0 } else { 5.0 }, true);
                    }
                    v.render();
                }
                0x48 => push(Cmd::Button { view: id, btn: Btn::Hd }),                       // H
                0x54 | 0x50 => push(Cmd::Button { view: id, btn: if v.permanent { Btn::OnTop } else { Btn::Pin } }), // T, P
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
            v.resized = true;
            if let Some(edge) = Edge::from_wmsz(wp.0 as u32) {
                let r = &mut *(lp.0 as *mut RECT);
                let min_w = (200.0 * v.scale()) as i32;
                let k = keep_aspect(edge, Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top), v.aspect(), min_w);
                *r = RECT { left: k.x, top: k.y, right: k.right(), bottom: k.bottom() };
            }
            LRESULT(1)
        }
        WM_ENTERSIZEMOVE => {
            v.resized = false;
            v.hold.moving();
            // (caught while sliding: the drag starts here)
            v.stop_slide();
            // the drop outline needs the stack as it is now
            crate::app::ui_queue::stack_changed();
            LRESULT(0)
        }
        WM_EXITSIZEMOVE => {
            crate::app::slotmark::show(None, hwnd);
            push(Cmd::Moved { view: id, resized: v.resized });
            LRESULT(0)
        }
        WM_MOVING => {
            // snap to the screen edges and the other camera windows
                let r = &mut *(lp.0 as *mut RECT);
                let cur = Rect::new(r.left, r.top, r.right - r.left, r.bottom - r.top);
                let snapped = crate::app::ui_queue::snap_window(hwnd, cur);
                // near the stack (and not full screen): show where it would join
                let slot = if v.fullscreen.is_none() { crate::app::ui_queue::stack_slot(hwnd, snapped) } else { None };
                crate::app::slotmark::show(slot.map(|s| s.1), hwnd);
                r.left = snapped.x;
                r.top = snapped.y;
                r.right = snapped.x + snapped.w;
                r.bottom = snapped.y + snapped.h;
            LRESULT(1)
        }
        WM_GETMINMAXINFO => {
            let mm = &mut *(lp.0 as *mut MINMAXINFO);
            let s = v.scale();
            mm.ptMinTrackSize = POINT { x: (200.0 * s) as i32, y: (112.0 * s) as i32 };
            LRESULT(0)
        }
        WM_MPV => {
            let changed = v.surface.as_mut().map(|s| s.on_mpv()).unwrap_or(false);
            if let Some(error) = v.surface.as_mut().and_then(|s| s.clip.as_mut()).and_then(|c| c.error.take()) {
                let small = v.surface.as_ref().and_then(|s| s.clip.as_ref()).map(|c| c.small).unwrap_or(false);
                if small && v.clip.as_ref().map(|c| !c.data.progress().done).unwrap_or(false) {
                    log::info!("the small recording cannot be played ({error}); waiting for the full one");
                } else {
                    push(Cmd::ClipFailed { view: id, error, part: false });
                }
            }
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

/// False when the user turned off animations (Settings > Accessibility > Visual effects).
fn animations_on() -> bool {
    let mut on = windows::Win32::Foundation::BOOL(1);
    unsafe {
        let _ = SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION, 0, Some(&mut on as *mut _ as *mut _), SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0));
    }
    on.as_bool()
}

/// Gives a window that had none a taskbar button.
unsafe fn add_taskbar_tab(hwnd: HWND) {
    use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::{ITaskbarList, TaskbarList};
    if let Ok(tb) = CoCreateInstance::<_, ITaskbarList>(&TaskbarList, None, CLSCTX_INPROC_SERVER) {
        if tb.HrInit().is_ok() {
            let _ = tb.AddTab(hwnd);
        }
    }
}
