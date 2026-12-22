//! The tray flyout (a left or right click on the tray icon): every camera with a recent picture. Click
//! cameras to open or close their windows; the flyout stays open, so several open in a row.
//! Rows can be dragged into another order, and hidden with a right-click. Before setup, a button
//! opens Settings. Theme and colours come from the Appearance settings.

use crate::app::overlay::{font_handle, glyph, measure, Font};
use crate::app::paint::G;
use crate::app::sys::{mono_ms, wide};
use crate::app::theme::{self, Palette};
use crate::app::ui_queue::{push, Cmd};
use porchlight::core::layout::flyout_rect;
use porchlight::core::placement::Rect;
use std::cell::RefCell;
use std::rc::Rc;
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, SetFocus, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::WindowsAndMessaging::*;

/// A small camera picture (top-down BGRA).
#[derive(Debug)]
pub struct Thumb {
    pub w: i32,
    pub h: i32,
    pub bgra: Vec<u8>,
}

#[derive(Clone)]
#[allow(dead_code)]
pub struct FlyCam {
    pub id: String,
    pub name: String,
    pub detail: String,
    pub connected: bool,
    pub open: bool,
    pub thumb: Option<Rc<Thumb>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum StatusKind {
    Ok,
    Busy,
    Bad,
}

#[derive(Clone)]
pub struct FlyState {
    pub cams: Vec<FlyCam>,
    pub status: String,
    pub status_kind: StatusKind,
    pub snooze: Option<String>,
    pub any_open: bool,
    /// Cameras left out of the list.
    pub hidden: usize,
    /// Not set up yet: the big button opens Settings.
    pub setup: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hit {
    Cam(usize),
    Setup,
    CloseAll,
    Snooze,
    History,
    Settings,
    Quit,
}

struct Fly {
    hwnd: HWND,
    state: FlyState,
    pal: Palette,
    s: f32,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    focus: Option<usize>,
    scroll: i32,
    hidden_at: u64,
    /// The tray icon it opened next to.
    anchor: Rect,
    drag: Option<Drag>,
}

/// A camera row being dragged to another place.
#[derive(Clone, Copy)]
struct Drag {
    from: usize,
    /// Where the button went down, and where in the row.
    down_y: i32,
    grab: i32,
    y: i32,
    /// Moved far enough to be a drag, not a click.
    active: bool,
}

thread_local! {
    static FLY: RefCell<Option<Fly>> = const { RefCell::new(None) };
}

const CLASS: &str = "PorchlightFlyout";

fn register() {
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
                lpfnWndProc: Some(proc_),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                lpszClassName: PCWSTR(c.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&wc);
        }
        *d.borrow_mut() = true;
    });
}

// layout, in pixels at scale s
struct Lay {
    w: i32,
    h: i32,
    pad: i32,
    header_h: i32,
    all: RECT,
    section_y: i32,
    rows_top: i32,
    rows_bottom: i32,
    row_h: i32,
    footer_top: i32,
    history: RECT,
    settings: RECT,
    snooze: RECT,
    close_all: RECT,
    quit: RECT,
}

fn px(v: f32, s: f32) -> i32 {
    (v * s).round() as i32
}

fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

fn inside(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

fn lay(n: usize, s: f32, max_h: i32, setup: bool) -> Lay {
    let w = px(360.0, s);
    let pad = px(14.0, s);
    let header_h = px(60.0, s);
    let all_top = header_h;
    // the accent button only before setup ("Set up Porchlight"); after that the cameras follow the header
    let all = if setup { rect(pad, all_top, w - pad, all_top + px(42.0, s)) } else { rect(pad, all_top, w - pad, all_top) };
    let section_y = all.bottom + px(if setup { 14.0 } else { 2.0 }, s);
    let rows_top = section_y + px(26.0, s);
    let row_h = px(62.0, s);
    let footer_h = px(56.0, s);
    let want = rows_top + row_h * n.max(1) as i32 + px(6.0, s) + footer_h;
    let h = want.min(max_h);
    let footer_top = h - footer_h;
    let rows_bottom = footer_top - px(6.0, s);
    let bs = px(34.0, s);
    let hy = (header_h - bs) / 2 + px(2.0, s);
    let settings = rect(w - pad - bs, hy, w - pad, hy + bs);
    let history = rect(settings.left - px(4.0, s) - bs, hy, settings.left - px(4.0, s), hy + bs);
    let fb_h = px(36.0, s);
    let fy = footer_top + (footer_h - fb_h) / 2;
    let gap = px(4.0, s);
    let qw = px(66.0, s);
    let edge = px(8.0, s);
    let half = (w - 2 * edge - 2 * gap - qw) / 2;
    let snooze = rect(edge, fy, edge + half, fy + fb_h);
    let close_all = rect(snooze.right + gap, fy, snooze.right + gap + half, fy + fb_h);
    let quit = rect(w - edge - qw, fy, w - edge, fy + fb_h);
    Lay { w, h, pad, header_h, all, section_y, rows_top, rows_bottom, row_h, footer_top, history, settings, snooze, close_all, quit }
}

impl Fly {
    fn lay(&self) -> Lay {
        let mut wr = RECT::default();
        unsafe {
            let _ = GetClientRect(self.hwnd, &mut wr);
        }
        let l = lay(self.state.cams.len(), self.s, i32::MAX, self.state.setup);
        if wr.bottom > 0 && wr.bottom < l.h {
            lay(self.state.cams.len(), self.s, wr.bottom, self.state.setup)
        } else {
            l
        }
    }

    fn row_rect(&self, l: &Lay, i: usize) -> RECT {
        let top = l.rows_top + i as i32 * l.row_h - self.scroll;
        rect(px(6.0, self.s), top, l.w - px(6.0, self.s), top + l.row_h)
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        let l = self.lay();
        if self.state.setup && inside(&l.all, x, y) {
            return Some(Hit::Setup);
        }
        if inside(&l.history, x, y) {
            return Some(Hit::History);
        }
        if inside(&l.settings, x, y) {
            return Some(Hit::Settings);
        }
        if inside(&l.snooze, x, y) {
            return Some(Hit::Snooze);
        }
        if inside(&l.close_all, x, y) && self.state.any_open {
            return Some(Hit::CloseAll);
        }
        if inside(&l.quit, x, y) {
            return Some(Hit::Quit);
        }
        if y >= l.rows_top && y < l.rows_bottom {
            for i in 0..self.state.cams.len() {
                if inside(&self.row_rect(&l, i), x, y) {
                    return Some(Hit::Cam(i));
                }
            }
        }
        None
    }

    /// The place the dragged row would take if dropped now.
    fn drop_at(&self, d: &Drag) -> usize {
        let l = self.lay();
        let mid = d.y - d.grab + l.row_h / 2 - l.rows_top + self.scroll;
        (mid / l.row_h.max(1)).clamp(0, self.state.cams.len().max(1) as i32 - 1) as usize
    }

    fn max_scroll(&self) -> i32 {
        let l = self.lay();
        (l.row_h * self.state.cams.len() as i32 - (l.rows_bottom - l.rows_top)).max(0)
    }

    fn paint(&self, dc: HDC) {
        let l = self.lay();
        let p = &self.pal;
        let s = self.s;
        crate::app::gdi::fill(dc, rect(0, 0, l.w, l.h), crate::app::overlay::colorref(p.bg));
        let g = G::new(dc);
        let txt = |r: RECT, t: &str, f: Font, c: u32, flags: DRAW_TEXT_FORMAT| unsafe {
            let of = SelectObject(dc, font_handle(f));
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, crate::app::overlay::colorref(c));
            let mut w: Vec<u16> = t.encode_utf16().collect();
            let mut rr = r;
            DrawTextW(dc, &mut w, &mut rr, flags | DT_SINGLELINE | DT_NOPREFIX | DT_VCENTER);
            SelectObject(dc, of);
        };
        let em = |v: f32, wgt: u16| Font::text(v * 1.33 * s, wgt);
        let icon = |v: f32| Font::icon(v * s);
        let left = DT_LEFT | DT_END_ELLIPSIS;

        // header: icon, name, status, history + settings
        unsafe {
            let isz = px(28.0, s);
            let ic = crate::app::tray::app_icon(isz as u32);
            let _ = DrawIconEx(dc, l.pad, (l.header_h - isz) / 2 + px(2.0, s), ic, isz, isz, 0, None, DI_NORMAL);
        }
        let tx = l.pad + px(40.0, s);
        txt(rect(tx, px(12.0, s), l.history.left - px(4.0, s), px(34.0, s)), "Porchlight", em(15.0, 600), p.text, left);
        let dot_c = match self.state.status_kind {
            StatusKind::Ok => p.ok,
            StatusKind::Busy => p.warn,
            StatusKind::Bad => p.err,
        };
        g.circle((tx + px(4.0, s)) as f32, px(43.0, s) as f32, 3.5 * s, dot_c);
        txt(rect(tx + px(13.0, s), px(34.0, s), l.history.left - px(4.0, s), px(52.0, s)), &self.state.status, em(12.0, 400), p.text_dim, left);
        for (hit, r, gl) in [(Hit::History, l.history, glyph::HISTORY), (Hit::Settings, l.settings, glyph::SETTINGS)] {
            if self.hover == Some(hit) {
                g.round_rect(r.left, r.top, r.right - r.left, r.bottom - r.top, 5.0 * s, if self.pressed == Some(hit) { p.pressed } else { p.hover }, 255);
            }
            txt(r, gl, icon(16.0), p.text, DT_CENTER);
        }

        // before setup: the way to Settings
        if self.state.setup {
            let a = l.all;
            let ac = if self.hover == Some(Hit::Setup) { crate::app::overlay::shade(p.accent, if p.dark { -0.08 } else { 0.1 }) } else { p.accent };
            g.round_rect(a.left, a.top, a.right - a.left, a.bottom - a.top, 6.0 * s, ac, 255);
            let label = "Set up Porchlight";
            let lf = em(14.0, 600);
            let lw = measure(label, lf) + px(26.0, s);
            let lx = (a.left + a.right) / 2 - lw / 2;
            txt(rect(lx, a.top, lx + px(20.0, s), a.bottom), glyph::SETTINGS, icon(16.0), p.on_accent, DT_LEFT);
            txt(rect(lx + px(26.0, s), a.top, a.right, a.bottom), label, lf, p.on_accent, DT_LEFT);
        }

        // section label
        txt(rect(l.pad + px(2.0, s), l.section_y, l.w / 2, l.rows_top), "Cameras", em(12.0, 600), p.text_dim, left);
        if !self.state.cams.is_empty() {
            let hint = match self.state.hidden {
                0 => "Click to open or close".to_string(),
                n => format!("Click to open or close · {n} hidden"),
            };
            txt(rect(l.w / 3, l.section_y, l.w - l.pad - px(2.0, s), l.rows_top), &hint, em(11.0, 400), p.text_faint, DT_RIGHT | DT_END_ELLIPSIS);
        }

        // rows (clipped to the list area)
        unsafe {
            let rgn = CreateRectRgn(0, l.rows_top, l.w, l.rows_bottom);
            SelectClipRgn(dc, rgn);
            let _ = DeleteObject(rgn);
        }
        let g2 = G::new(dc);
        if self.state.cams.is_empty() {
            txt(rect(l.pad, l.rows_top, l.w - l.pad, l.rows_top + l.row_h), if self.state.setup { "Connect to your console to see cameras" } else if self.state.hidden > 0 { "All cameras are hidden. Show them in Settings" } else { "No cameras yet" }, em(13.0, 400), p.text_faint, DT_CENTER);
        }
        // while a row is dragged the others make room, and it is painted last, on top
        let drag = self.drag.filter(|d| d.active);
        let to = drag.map(|d| self.drop_at(&d));
        let mut rows: Vec<usize> = (0..self.state.cams.len()).filter(|i| drag.map(|d| d.from != *i).unwrap_or(true)).collect();
        rows.extend(drag.map(|d| d.from));
        for i in rows {
            let c = &self.state.cams[i];
            let mut r = self.row_rect(&l, i);
            let dragged = drag.map(|d| d.from == i).unwrap_or(false);
            if let (Some(d), Some(to)) = (drag, to) {
                if dragged {
                    r.top = (d.y - d.grab).clamp(l.rows_top - l.row_h / 2, l.rows_bottom - l.row_h / 2);
                } else if i > d.from && i <= to {
                    r.top -= l.row_h;
                } else if i < d.from && i >= to {
                    r.top += l.row_h;
                }
                r.bottom = r.top + l.row_h;
            }
            if r.bottom < l.rows_top || r.top > l.rows_bottom {
                continue;
            }
            let hot = self.hover == Some(Hit::Cam(i)) && drag.is_none();
            if dragged {
                let (x, y, w, h) = (r.left, r.top + px(2.0, s), r.right - r.left, r.bottom - r.top - px(4.0, s));
                let b = px(1.0, s).max(1);
                g2.round_rect(x, y, w, h, 6.0 * s, p.accent, 255);
                g2.round_rect(x + b, y + b, w - 2 * b, h - 2 * b, 5.0 * s, p.card, 255);
            } else if hot || self.focus == Some(i) {
                g2.round_rect(r.left, r.top + px(2.0, s), r.right - r.left, r.bottom - r.top - px(4.0, s), 6.0 * s, if hot && self.pressed == Some(Hit::Cam(i)) { p.pressed } else { p.hover }, 255);
            }
            if c.open {
                // accent bar on the left, like a selected list item
                let bh = px(18.0, s);
                let cy = (r.top + r.bottom) / 2;
                g2.round_rect(r.left + px(2.0, s), cy - bh / 2, px(3.0, s), bh, 1.5 * s, p.accent, 255);
            }
            let tw = px(80.0, s);
            let th = px(45.0, s);
            let tx = r.left + px(10.0, s);
            let ty = (r.top + r.bottom) / 2 - th / 2;
            match &c.thumb {
                Some(t) => {
                    g2.image_round(&t.bgra, t.w, t.h, tx, ty, tw, th, 5.0 * s);
                    if !c.connected {
                        g2.round_rect(tx, ty, tw, th, 5.0 * s, p.bg, 150);
                    }
                }
                None => {
                    g2.round_rect(tx, ty, tw, th, 5.0 * s, p.line, 255);
                    txt(rect(tx, ty, tx + tw, ty + th), glyph::CAMERA, icon(16.0), p.text_faint, DT_CENTER);
                }
            }
            let nx = tx + tw + px(12.0, s);
            let check_r = px(10.0, s);
            let cx = r.right - px(14.0, s) - check_r;
            let cy = (r.top + r.bottom) / 2;
            let name_c = if c.connected { p.text } else { p.text_faint };
            txt(rect(nx, cy - px(20.0, s), cx - check_r - px(8.0, s), cy + px(1.0, s)), &c.name, em(14.0, 600), name_c, left);
            let (sub, sub_c) = if !c.connected {
                ("Offline".to_string(), p.err)
            } else if c.open {
                ("Open".to_string(), p.accent)
            } else {
                (c.detail.clone(), p.text_faint)
            };
            txt(rect(nx, cy + px(1.0, s), cx - check_r - px(8.0, s), cy + px(20.0, s)), &sub, em(12.0, 400), sub_c, left);
            if c.open {
                g2.circle(cx as f32, cy as f32, check_r as f32, p.accent);
                txt(rect(cx - check_r, cy - check_r, cx + check_r, cy + check_r), glyph::CHECK, icon(11.0), p.on_accent, DT_CENTER);
            } else if c.connected {
                g2.ring(cx as f32, cy as f32, check_r as f32 - 0.75 * s, if hot { p.text_dim } else { p.text_faint }, 1.5 * s);
            }
        }
        drop(g2);
        unsafe {
            SelectClipRgn(dc, None);
        }

        // footer
        crate::app::gdi::fill(dc, rect(0, l.footer_top, l.w, l.footer_top + px(1.0, s).max(1)), crate::app::overlay::colorref(p.line));
        let snooze_label = self.state.snooze.clone().unwrap_or_else(|| "Snooze alerts".into());
        for (hit, r, gl, label, enabled) in [(Hit::Snooze, l.snooze, glyph::QUIET, snooze_label.as_str(), true), (Hit::CloseAll, l.close_all, glyph::CLOSE_ALL, "Close windows", self.state.any_open), (Hit::Quit, l.quit, glyph::POWER, "Quit", true)] {
            if enabled && self.hover == Some(hit) {
                g.round_rect(r.left, r.top, r.right - r.left, r.bottom - r.top, 5.0 * s, if self.pressed == Some(hit) { p.pressed } else { p.hover }, 255);
            }
            let c = if !enabled {
                p.text_faint
            } else if hit == Hit::Snooze && self.state.snooze.is_some() {
                p.accent
            } else {
                p.text
            };
            let f = em(13.0, 400);
            let w = measure(label, f) + px(22.0, s);
            let x = (r.left + r.right) / 2 - w / 2;
            txt(rect(x, r.top, x + px(18.0, s), r.bottom), gl, icon(14.0), c, DT_LEFT);
            txt(rect(x + px(22.0, s), r.top, r.right, r.bottom), label, f, c, left);
        }
    }
}

/// Opens the flyout next to the tray icon `anchor` (screen rect).
pub fn show(state: FlyState, anchor: Option<Rect>) {
    register();
    let pal = theme::palette();
    let anchor = anchor.unwrap_or_else(|| {
        let m = crate::app::sys::monitor_for("").work;
        Rect::new(m.right() - 40, m.bottom() + 4, 24, 24)
    });
    let mon = crate::app::sys::monitors().into_iter().find(|m| m.full.intersects(&anchor)).unwrap_or_else(|| crate::app::sys::monitor_for(""));
    let s = crate::app::sys::scale_at(mon.work);
    let l = lay(state.cams.len(), s, mon.work.h - px(24.0, s), state.setup);
    let r = flyout_rect(anchor, mon.work, l.w, l.h, px(12.0, s));
    let hwnd = FLY.with(|f| f.borrow().as_ref().map(|f| f.hwnd)).unwrap_or_else(|| unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let c = wide(CLASS);
        let t = wide("Porchlight");
        let h = CreateWindowExW(WS_EX_TOOLWINDOW | WS_EX_TOPMOST, PCWSTR(c.as_ptr()), PCWSTR(t.as_ptr()), WS_POPUP, 0, 0, 10, 10, None, None, hinst, None).expect("flyout");
        let pref = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(h, DWMWA_WINDOW_CORNER_PREFERENCE, &pref as *const _ as *const _, 4);
        h
    });
    theme_frame(hwnd, &pal);
    FLY.with(|f| {
        *f.borrow_mut() = Some(Fly { hwnd, state, pal, s, hover: None, pressed: None, focus: None, scroll: 0, hidden_at: 0, anchor, drag: None });
    });
    unsafe {
        let _ = SetWindowPos(hwnd, HWND_TOPMOST, r.x, r.y, r.w, r.h, SWP_SHOWWINDOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(hwnd);
        let _ = InvalidateRect(hwnd, None, false);
    }
}

/// The window frame in the theme's colours.
fn theme_frame(hwnd: HWND, pal: &Palette) {
    unsafe {
        let dark: i32 = pal.dark as i32;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let border = crate::app::overlay::colorref(porchlight::core::appearance::mix(pal.line, pal.text, 0.06)).0;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_BORDER_COLOR, &border as *const _ as *const _, 4);
    }
}

/// Uses the colours of the current theme from now on.
pub fn retheme() {
    FLY.with(|f| {
        if let Some(fly) = f.borrow_mut().as_mut() {
            fly.pal = theme::palette();
            theme_frame(fly.hwnd, &fly.pal);
            unsafe {
                let _ = InvalidateRect(fly.hwnd, None, false);
            }
        }
    });
}

pub fn hwnd() -> Option<HWND> {
    FLY.with(|f| f.borrow().as_ref().map(|f| f.hwnd))
}

/// Refreshes what an open flyout shows (camera windows opened, pictures arrived, rows hidden).
pub fn update(state: FlyState) {
    let place = FLY.with(|f| {
        let mut f = f.borrow_mut();
        let fly = f.as_mut()?;
        if !unsafe { IsWindowVisible(fly.hwnd) }.as_bool() {
            return None;
        }
        let same = fly.state.cams.len() == state.cams.len() && fly.state.cams.iter().zip(&state.cams).all(|(a, b)| a.id == b.id);
        let resize = fly.state.cams.len() != state.cams.len() || fly.state.setup != state.setup;
        fly.state = state;
        if !same {
            // the rows are not what they were: a drag would drop the wrong camera
            fly.drag = None;
            fly.pressed = None;
            fly.focus = None;
        }
        let r = resize.then(|| {
            let mon = crate::app::sys::monitors().into_iter().find(|m| m.full.intersects(&fly.anchor)).unwrap_or_else(|| crate::app::sys::monitor_for(""));
            let l = lay(fly.state.cams.len(), fly.s, mon.work.h - px(24.0, fly.s), fly.state.setup);
            flyout_rect(fly.anchor, mon.work, l.w, l.h, px(12.0, fly.s))
        });
        Some((fly.hwnd, r))
    });
    if let Some((h, r)) = place {
        unsafe {
            let _ = match r {
                Some(r) => SetWindowPos(h, HWND_TOPMOST, r.x, r.y, r.w, r.h, SWP_NOACTIVATE),
                // (not over a menu that is open on it)
                None if crate::app::tray::menu_open() => Ok(()),
                None => SetWindowPos(h, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE),
            };
        }
        FLY.with(|f| {
            if let Some(fly) = f.borrow_mut().as_mut() {
                fly.scroll = fly.scroll.clamp(0, fly.max_scroll());
            }
        });
        unsafe {
            let _ = InvalidateRect(h, None, false);
        }
    }
}

pub fn is_open() -> bool {
    FLY.with(|f| f.borrow().as_ref().map(|f| unsafe { IsWindowVisible(f.hwnd) }.as_bool()).unwrap_or(false))
}

/// A menu closed: the panel goes too if the user is elsewhere now.
pub fn menu_closed() {
    if is_open() && !crate::app::tray::menu_open() && hwnd() != Some(unsafe { GetForegroundWindow() }) {
        hide();
    }
}

pub fn hide() {
    let h = FLY.with(|f| {
        let mut f = f.borrow_mut();
        let fly = f.as_mut()?;
        fly.hidden_at = mono_ms();
        fly.drag = None;
        fly.hover = None;
        fly.pressed = None;
        Some(fly.hwnd)
    });
    if let Some(h) = h {
        unsafe {
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

/// True right after the flyout closed itself (a click on the tray icon closes it: don't reopen).
pub fn just_hidden() -> bool {
    FLY.with(|f| f.borrow().as_ref().map(|f| mono_ms().saturating_sub(f.hidden_at) < 350).unwrap_or(false))
}

fn lparam_xy(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xffff) as i16 as i32, ((l.0 >> 16) & 0xffff) as i16 as i32)
}

unsafe extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let buf = crate::app::gdi::Buffer::new(dc, cr.right, cr.bottom);
            FLY.with(|f| {
                if let Some(fly) = f.borrow().as_ref() {
                    fly.paint(buf.dc);
                }
            });
            buf.blit(dc, cr.right, cr.bottom);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MOUSEMOVE => {
            let (x, y) = lparam_xy(lp);
            let changed = FLY.with(|f| {
                let mut f = f.borrow_mut();
                let Some(fly) = f.as_mut() else { return false };
                if let Some(mut d) = fly.drag {
                    d.y = y;
                    d.active |= (y - d.down_y).abs() > px(6.0, fly.s);
                    if d.active {
                        // near the ends of a long list: scroll
                        let l = fly.lay();
                        let step = if y < l.rows_top + l.row_h / 3 { -1 } else if y > l.rows_bottom - l.row_h / 3 { 1 } else { 0 };
                        fly.scroll = (fly.scroll + step * px(8.0, fly.s)).clamp(0, fly.max_scroll());
                    }
                    fly.drag = Some(d);
                    return d.active;
                }
                let h = fly.hit(x, y);
                let c = h != fly.hover;
                fly.hover = h;
                c
            });
            let mut tme = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut tme);
            if changed {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        0x02A3 /* WM_MOUSELEAVE */ => {
            FLY.with(|f| {
                if let Some(fly) = f.borrow_mut().as_mut() {
                    fly.hover = None;
                    fly.pressed = None;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = lparam_xy(lp);
            FLY.with(|f| {
                if let Some(fly) = f.borrow_mut().as_mut() {
                    fly.pressed = fly.hit(x, y);
                    if let Some(Hit::Cam(i)) = fly.pressed {
                        let top = fly.row_rect(&fly.lay(), i).top;
                        fly.drag = Some(Drag { from: i, down_y: y, grab: y - top, y, active: false });
                    }
                }
            });
            if FLY.with(|f| f.borrow().as_ref().map(|f| f.drag.is_some()).unwrap_or(false)) {
                SetCapture(hwnd);
            }
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = lparam_xy(lp);
            let dropped = FLY.with(|f| {
                let mut f = f.borrow_mut();
                let fly = f.as_mut()?;
                let d = fly.drag.take().filter(|d| d.active)?;
                fly.pressed = None;
                let to = fly.drop_at(&Drag { y, ..d });
                if d.from != to && d.from < fly.state.cams.len() {
                    // shown at once; the app saves it and sends the new list
                    let c = fly.state.cams.remove(d.from);
                    fly.state.cams.insert(to, c);
                }
                Some((d.from, to))
            });
            let _ = ReleaseCapture();
            if let Some((from, to)) = dropped {
                let _ = InvalidateRect(hwnd, None, false);
                if from != to {
                    push(Cmd::FlyMove { from, to });
                }
                return LRESULT(0);
            }
            let hit = FLY.with(|f| {
                let mut f = f.borrow_mut();
                let fly = f.as_mut()?;
                let p = fly.pressed.take();
                let h = fly.hit(x, y);
                if p == h {
                    h
                } else {
                    None
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            if let Some(h) = hit {
                push(Cmd::Flyout(h));
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            FLY.with(|f| {
                if let Some(fly) = f.borrow_mut().as_mut() {
                    fly.drag = None;
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = lparam_xy(lp);
            let cam = FLY.with(|f| f.borrow().as_ref().filter(|f| f.drag.is_none()).and_then(|f| f.hit(x, y)));
            if let Some(Hit::Cam(i)) = cam {
                push(Cmd::FlyCamMenu(i));
            }
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wp.0 >> 16) & 0xffff) as i16 as i32;
            FLY.with(|f| {
                if let Some(fly) = f.borrow_mut().as_mut() {
                    let step = px(62.0, fly.s);
                    fly.scroll = (fly.scroll - delta * step / 120).clamp(0, fly.max_scroll());
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let key = wp.0 as u32;
            let act = FLY.with(|f| {
                let mut f = f.borrow_mut();
                let fly = f.as_mut()?;
                let n = fly.state.cams.len();
                match key {
                    0x1B if fly.drag.is_some() => fly.drag = None,
                    0x1B => return Some(None),
                    0x28 if n > 0 => fly.focus = Some(fly.focus.map(|i| (i + 1).min(n - 1)).unwrap_or(0)),
                    0x26 if n > 0 => fly.focus = Some(fly.focus.map(|i| i.saturating_sub(1)).unwrap_or(0)),
                    0x0D | 0x20 => return fly.focus.map(|i| Some(Hit::Cam(i))).or(fly.state.setup.then_some(Some(Hit::Setup))),
                    _ => {}
                }
                // keep the focused row in view
                if let Some(i) = fly.focus {
                    let l = fly.lay();
                    let top = i as i32 * l.row_h;
                    let view = l.rows_bottom - l.rows_top;
                    if top < fly.scroll {
                        fly.scroll = top;
                    } else if top + l.row_h > fly.scroll + view {
                        fly.scroll = top + l.row_h - view;
                    }
                }
                None
            });
            match act {
                Some(None) => hide(),
                Some(Some(h)) => push(Cmd::Flyout(h)),
                None => {
                    let _ = InvalidateRect(hwnd, None, false);
                }
            }
            LRESULT(0)
        }
        WM_ACTIVATE => {
            // (it stays behind a menu of its own; when that closes, `menu_closed` looks again)
            if (wp.0 & 0xffff) as u32 == WA_INACTIVE && !crate::app::tray::menu_open() {
                hide();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            hide();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
