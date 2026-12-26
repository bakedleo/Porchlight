//! Controls drawn over live video. A `Scene` is a list of shapes and text in window pixels. mpv
//! draws it on top of the video with its OSD (we hand it ASS subtitle events); without mpv
//! (no libmpv-2.dll) the same scene is painted with GDI.

use crate::app::sys::wide;
use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt::Write as _;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, RECT, SIZE};
use windows::Win32::Graphics::Gdi::*;

/// Every overlay button. Owners map clicks on them to actions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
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
    Snapshot,
    FullScreen,
    OnTop,
    ZoomReset,
    BackToStack,
    PlayPause,
    /// The time line of a recording.
    Seek,
    SaveClip,
    /// From a recording to the live picture.
    Live,
}

pub mod glyph {
    pub const CLOSE: &str = "\u{E8BB}";
    pub const PIN: &str = "\u{E718}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUTE: &str = "\u{E74F}";
    pub const CAMERA: &str = "\u{E722}";
    pub const FULLSCREEN: &str = "\u{E740}";
    pub const BACK_TO_WINDOW: &str = "\u{E73F}";
    pub const GLOBE: &str = "\u{E774}";
    pub const PHONE: &str = "\u{E717}";
    pub const HANG_UP: &str = "\u{E778}";
    pub const MIC: &str = "\u{E720}";
    pub const MIC_OFF: &str = "\u{EC54}";
    pub const SETTINGS: &str = "\u{E713}";
    pub const BACK_TO_STACK: &str = "\u{E90E}";
    pub const HISTORY: &str = "\u{E81C}";
    pub const POWER: &str = "\u{E7E8}";
    pub const QUIET: &str = "\u{E708}";
    pub const CHECK: &str = "\u{E73E}";
    pub const PLAY: &str = "\u{E768}";
    pub const PAUSE: &str = "\u{E769}";
    pub const SAVE: &str = "\u{E74E}";
    pub const CLOSE_ALL: &str = "\u{E894}";
}

pub const WHITE: u32 = 0xffffff;
pub const BLACK: u32 = 0x000000;
pub const GREEN: u32 = 0x16a34a;
pub const GREEN_LIGHT: u32 = 0x4ade80;
pub const RED: u32 = 0xdc2626;

/// How controls over video look in this theme: dark translucent, or light with dark symbols.
#[derive(Clone, Copy)]
pub struct Chrome {
    pub bg: (u32, f32),
    pub hot: (u32, f32),
    pub pressed: (u32, f32),
    pub fg: u32,
    pub accent: u32,
    pub on_accent: u32,
}

pub fn chrome() -> Chrome {
    let p = crate::app::theme::palette();
    if p.dark {
        Chrome { bg: (p.bg, 0.55), hot: (p.hover, 0.9), pressed: (p.line, 1.0), fg: WHITE, accent: p.accent, on_accent: p.on_accent }
    } else {
        Chrome { bg: (p.card, 0.88), hot: (p.hover, 1.0), pressed: (p.pressed, 1.0), fg: p.text, accent: p.accent, on_accent: p.on_accent }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Align {
    Left,
    Center,
    #[allow(dead_code)]
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Font {
    /// Cell height in pixels (what ASS calls the font size).
    pub px: i32,
    pub weight: u16,
    pub icon: bool,
}

impl Font {
    pub fn text(px: f32, weight: u16) -> Font {
        Font { px: px.round().max(6.0) as i32, weight, icon: false }
    }
    pub fn icon(px: f32) -> Font {
        Font { px: px.round().max(6.0) as i32, weight: 400, icon: true }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Rect { r: RECT, radius: i32, color: u32, opacity: f32 },
    /// Vertical gradient of one colour, opacity `top` at the top to `bottom` at the bottom.
    Grad { r: RECT, color: u32, top: f32, bottom: f32 },
    Text { r: RECT, text: String, font: Font, color: u32, opacity: f32, align: Align, shadow: bool },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub w: i32,
    pub h: i32,
    pub s: f32,
    pub items: Vec<Item>,
    pub hits: Vec<(Btn, RECT)>,
}

pub fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

pub fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// How a button looks right now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BtnState {
    pub hot: bool,
    pub pressed: bool,
    pub on: bool,
}

impl Scene {
    pub fn new(w: i32, h: i32, s: f32) -> Scene {
        Scene { w, h, s, items: vec![], hits: vec![] }
    }

    pub fn px(&self, v: f32) -> i32 {
        (v * self.s).round() as i32
    }

    pub fn fill(&mut self, r: RECT, radius: i32, color: u32, opacity: f32) {
        if opacity > 0.003 && r.right > r.left && r.bottom > r.top {
            self.items.push(Item::Rect { r, radius, color, opacity: opacity.min(1.0) });
        }
    }

    pub fn grad(&mut self, r: RECT, color: u32, top: f32, bottom: f32) {
        self.items.push(Item::Grad { r, color, top, bottom });
    }

    pub fn text(&mut self, r: RECT, text: &str, font: Font, color: u32, opacity: f32, align: Align, shadow: bool) {
        if !text.is_empty() {
            self.items.push(Item::Text { r, text: text.to_string(), font, color, opacity, align, shadow });
        }
    }

    pub fn hit(&self, x: i32, y: i32) -> Option<Btn> {
        self.hits.iter().rev().find(|(_, r)| contains(r, x, y)).map(|(b, _)| *b)
    }

    /// The round face of a button; returns the colour for its symbol.
    fn button_face(&mut self, r: RECT, st: BtnState) -> u32 {
        let radius = (r.bottom - r.top).min(r.right - r.left);
        let c = chrome();
        if st.on {
            self.fill(r, radius, c.accent, if st.hot { 1.0 } else { 0.92 });
            return c.on_accent;
        }
        let (color, opacity) = if st.pressed { c.pressed } else if st.hot { c.hot } else { c.bg };
        self.fill(r, radius, color, opacity);
        c.fg
    }

    /// A round icon button over video.
    pub fn icon_button(&mut self, btn: Btn, r: RECT, glyph: &str, st: BtnState) {
        let fg = self.button_face(r, st);
        let size = (r.bottom - r.top) as f32 * 0.5;
        self.text(r, glyph, Font::icon(size), fg, 1.0, Align::Center, false);
        self.hits.push((btn, r));
    }

    /// A small text button over video (HD, 1x).
    pub fn label_button(&mut self, btn: Btn, r: RECT, label: &str, st: BtnState) {
        let fg = self.button_face(r, st);
        let size = (r.bottom - r.top) as f32 * 0.44;
        self.text(r, label, Font::text(size, 700), fg, 1.0, Align::Center, false);
        self.hits.push((btn, r));
    }

    /// A filled pill with an icon and a label (Answer, Hang up). `color`: None for a neutral one,
    /// else its colour and the text colour on it.
    /// `k` shrinks what is on it (1: full size); glyph or label may be empty.
    #[allow(clippy::too_many_arguments)]
    pub fn pill_button(&mut self, btn: Btn, r: RECT, glyph: &str, label: &str, color: Option<(u32, u32)>, st: BtnState, k: f32) {
        let h = r.bottom - r.top;
        let ch = chrome();
        let (face, opacity, fg) = match color {
            Some((c, fg)) => (if st.pressed { shade(c, -0.15) } else if st.hot { shade(c, 0.12) } else { c }, 1.0, fg),
            None => {
                let (c, o) = if st.pressed { ch.pressed } else if st.hot { ch.hot } else { ch.bg };
                (c, o.max(0.75), ch.fg)
            }
        };
        self.fill(r, h, face, opacity);
        let (font, icon) = pill_fonts(h, k);
        let (iw, tw) = pill_content(h, glyph, label, k);
        let x = (r.left + r.right) / 2 - (tw + iw) / 2;
        if !glyph.is_empty() {
            self.text(rect(x, r.top, x + iw, r.bottom), glyph, icon, fg, 1.0, Align::Left, false);
        }
        if !label.is_empty() {
            self.text(rect(x + iw, r.top, x + iw + tw + 2, r.bottom), label, font, fg, 1.0, Align::Left, false);
        }
        self.hits.push((btn, r));
    }

    /// A rounded chip with text; returns its width.
    pub fn chip(&mut self, x: i32, cy: i32, text: &str, bg: u32, bg_opacity: f32, fg: u32, px: f32) -> i32 {
        let font = Font::text(px, 600);
        let h = (px * 1.55).round() as i32;
        let w = measure(text, font) + (px * 1.3) as i32;
        let r = rect(x, cy - h / 2, x + w, cy - h / 2 + h);
        self.fill(r, h, bg, bg_opacity);
        self.text(r, text, font, fg, 1.0, Align::Center, false);
        w
    }

    /// A message in the middle of the picture (connecting, errors), wrapped to fit.
    pub fn notice(&mut self, text: &str) {
        let s = self.s;
        let font = Font::text((15.0 * s).max(11.0), 400);
        let max_w = (self.w - self.px(48.0)).max(self.px(80.0));
        let lines = porchlight::core::layout::wrap(text, max_w, |t| measure(t, font));
        let line_h = (font.px as f32 * 1.15) as i32;
        let tw = lines.iter().map(|l| measure(l, font)).max().unwrap_or(0);
        let th = line_h * lines.len() as i32;
        let pad = self.px(14.0);
        let (cx, cy) = (self.w / 2, self.h / 2);
        let box_r = rect(cx - tw / 2 - pad, cy - th / 2 - pad * 2 / 3, cx + tw / 2 + pad, cy + th / 2 + pad * 2 / 3);
        let c = chrome();
        self.fill(box_r, self.px(10.0), c.bg.0, 0.85);
        for (i, l) in lines.iter().enumerate() {
            let top = cy - th / 2 + i as i32 * line_h;
            self.text(rect(box_r.left, top, box_r.right, top + line_h), l, font, c.fg, 1.0, Align::Center, false);
        }
    }

    /// The scene as ASS events for mpv's `osd-overlay` (one line per item).
    pub fn to_ass(&self) -> String {
        let mut out = String::new();
        for it in &self.items {
            match it {
                Item::Rect { r, radius, color, opacity } => {
                    let _ = writeln!(out, "{{\\an7\\pos({},{})\\bord0\\shad0\\blur0\\1c&H{}&\\1a&H{:02X}&\\p1}}{}{{\\p0}}", r.left, r.top, bgr(*color), alpha(*opacity), round_rect_path(r.right - r.left, r.bottom - r.top, *radius));
                }
                Item::Grad { r, color, top, bottom } => {
                    let h = r.bottom - r.top;
                    let n = (h / 4).clamp(2, 24);
                    for i in 0..n {
                        let t0 = r.top + h * i / n;
                        let t1 = r.top + h * (i + 1) / n;
                        let f = (i as f32 + 0.5) / n as f32;
                        let o = top + (bottom - top) * f;
                        if o < 0.004 {
                            continue;
                        }
                        let _ = writeln!(out, "{{\\an7\\pos({},{})\\bord0\\shad0\\blur0\\1c&H{}&\\1a&H{:02X}&\\p1}}{}{{\\p0}}", r.left, t0, bgr(*color), alpha(o), round_rect_path(r.right - r.left, t1 - t0, 0));
                    }
                }
                Item::Text { r, text, font, color, opacity, align, shadow } => {
                    let (an, x) = match align {
                        Align::Left => (4, r.left),
                        Align::Center => (5, (r.left + r.right) / 2),
                        Align::Right => (6, r.right),
                    };
                    let y = (r.top + r.bottom) / 2;
                    let face = if font.icon { icon_face() } else { "Segoe UI" };
                    let (bord, blur, sa) = if *shadow { (((font.px as f32) / 12.0).max(1.0), 2.0, 0x70) } else { (0.0, 0.0, 0xFF) };
                    let _ = writeln!(
                        out,
                        "{{\\an{an}\\pos({x},{y})\\clip({},{},{},{})\\q2\\fn{face}\\fs{}\\b{}\\i0\\bord{bord:.1}\\shad0\\blur{blur:.1}\\1c&H{}&\\1a&H{:02X}&\\3c&H000000&\\3a&H{sa:02X}&}}{}",
                        r.left,
                        r.top,
                        r.right,
                        r.bottom,
                        font.px,
                        if font.weight == 400 { 0 } else { font.weight as u32 },
                        bgr(*color),
                        alpha(*opacity),
                        ass_escape(text)
                    );
                }
            }
        }
        out
    }

    /// Paints the scene with GDI over black (used when mpv is not available).
    pub fn paint_gdi(&self, dc: HDC) {
        unsafe {
            let black = CreateSolidBrush(COLORREF(0));
            FillRect(dc, &rect(0, 0, self.w, self.h), black);
            let _ = DeleteObject(black);
            for it in &self.items {
                match it {
                    Item::Rect { r, color, opacity, .. } => blend_rect(dc, *r, *color, *opacity),
                    Item::Grad { r, color, top, bottom } => {
                        let h = r.bottom - r.top;
                        let n = (h / 4).clamp(2, 24);
                        for i in 0..n {
                            let f = (i as f32 + 0.5) / n as f32;
                            blend_rect(dc, rect(r.left, r.top + h * i / n, r.right, r.top + h * (i + 1) / n), *color, top + (bottom - top) * f);
                        }
                    }
                    Item::Text { r, text, font, color, opacity, align, .. } => {
                        let f = font_handle(*font);
                        let of = SelectObject(dc, f);
                        SetBkMode(dc, TRANSPARENT);
                        SetTextColor(dc, colorref(mix(*color, 0, *opacity)));
                        let mut w: Vec<u16> = text.encode_utf16().collect();
                        let mut rr = *r;
                        let a = match align {
                            Align::Left => DT_LEFT,
                            Align::Center => DT_CENTER,
                            Align::Right => DT_RIGHT,
                        };
                        DrawTextW(dc, &mut w, &mut rr, a | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS);
                        SelectObject(dc, of);
                    }
                }
            }
        }
    }
}

/// ASS drawing commands for a w x h rectangle with rounded corners.
fn round_rect_path(w: i32, h: i32, radius: i32) -> String {
    let r = radius.min(w / 2).min(h / 2).max(0);
    if r == 0 {
        return format!("m 0 0 l {w} 0 {w} {h} 0 {h}");
    }
    let c = (r as f32 * 0.4477).round() as i32; // 1 - 0.5523: control points of a quarter circle
    format!(
        "m {r} 0 l {a} 0 b {b} 0 {w} {c} {w} {r} l {w} {d} b {w} {e} {b} {h} {a} {h} l {r} {h} b {c} {h} 0 {e} 0 {d} l 0 {r} b 0 {c} {c} 0 {r} 0",
        a = w - r,
        b = w - c,
        d = h - r,
        e = h - c,
    )
}

fn bgr(c: u32) -> String {
    format!("{:02X}{:02X}{:02X}", c & 0xff, (c >> 8) & 0xff, (c >> 16) & 0xff)
}

fn alpha(opacity: f32) -> u8 {
    ((1.0 - opacity.clamp(0.0, 1.0)) * 255.0).round() as u8
}

fn ass_escape(s: &str) -> String {
    s.chars()
        .map(|c| match c {
            '{' => '(',
            '}' => ')',
            '\\' => '\u{2216}',
            '\n' | '\r' => ' ',
            c => c,
        })
        .collect()
}

pub fn mix(c: u32, bg: u32, opacity: f32) -> u32 {
    let o = opacity.clamp(0.0, 1.0);
    let ch = |sh: u32| -> u32 {
        let a = ((c >> sh) & 0xff) as f32;
        let b = ((bg >> sh) & 0xff) as f32;
        ((a * o + b * (1.0 - o)).round() as u32) << sh
    };
    ch(16) | ch(8) | ch(0)
}

/// Lighter (amount > 0) or darker (< 0) version of a colour.
pub fn shade(c: u32, amount: f32) -> u32 {
    if amount >= 0.0 {
        mix(WHITE, c, amount)
    } else {
        mix(BLACK, c, -amount)
    }
}

pub fn colorref(c: u32) -> COLORREF {
    COLORREF(((c >> 16) & 0xff) | (c & 0xff00) | ((c & 0xff) << 16))
}

fn blend_rect(dc: HDC, r: RECT, color: u32, opacity: f32) {
    unsafe {
        let mem = CreateCompatibleDC(dc);
        let bmp = CreateCompatibleBitmap(dc, 1, 1);
        let old = SelectObject(mem, bmp);
        SetPixel(mem, 0, 0, colorref(color));
        let bf = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: (opacity.clamp(0.0, 1.0) * 255.0) as u8, AlphaFormat: 0 };
        let _ = AlphaBlend(dc, r.left, r.top, r.right - r.left, r.bottom - r.top, mem, 0, 0, 1, 1, bf);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp);
        let _ = DeleteDC(mem);
    }
}

thread_local! {
    static FONTS: RefCell<HashMap<Font, HFONT>> = RefCell::new(HashMap::new());
    static ICON_FACE: RefCell<Option<&'static str>> = const { RefCell::new(None) };
}

/// "Segoe Fluent Icons" on Windows 11, "Segoe MDL2 Assets" on Windows 10.
pub fn icon_face() -> &'static str {
    ICON_FACE.with(|f| {
        *f.borrow_mut().get_or_insert_with(|| {
            let fluent = crate::app::sys::reg_string(windows::Win32::System::Registry::HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts", "Segoe Fluent Icons (TrueType)").is_some();
            if fluent {
                "Segoe Fluent Icons"
            } else {
                "Segoe MDL2 Assets"
            }
        })
    })
}

/// A GDI font matching the ASS font (cell height = px), cached.
pub fn font_handle(f: Font) -> HFONT {
    FONTS.with(|m| {
        *m.borrow_mut().entry(f).or_insert_with(|| {
            let face = wide(if f.icon { icon_face() } else { "Segoe UI" });
            unsafe {
                CreateFontW(
                    f.px,
                    0,
                    0,
                    0,
                    f.weight as i32,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET.0 as u32,
                    OUT_DEFAULT_PRECIS.0 as u32,
                    CLIP_DEFAULT_PRECIS.0 as u32,
                    CLEARTYPE_QUALITY.0 as u32,
                    (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
                    PCWSTR(face.as_ptr()),
                )
            }
        })
    })
}

/// Width of `text` in `font`, in pixels (cached).
fn pill_fonts(h: i32, k: f32) -> (Font, Font) {
    let px = h as f32 * 0.38 * k;
    (Font::text(px, 600), Font::icon(px))
}

/// The widths of the glyph (with the space after it) and the label of a pill button `h` high.
pub fn pill_content(h: i32, glyph: &str, label: &str, k: f32) -> (i32, i32) {
    let (font, icon) = pill_fonts(h, k);
    let space = if label.is_empty() { 0 } else { (h as f32 * 0.22 * k) as i32 };
    // GDI rounds small letters up, by a quarter at worst; the video overlay draws them unrounded.
    // Measured large and scaled down, the text sits in the middle.
    let drawn = |t: &str, f: Font| if t.is_empty() { 0 } else { (measure(t, Font { px: f.px * 16, ..f }) as f32 / 16.0).ceil() as i32 };
    (if glyph.is_empty() { 0 } else { drawn(glyph, icon) + space }, drawn(label, font))
}

pub fn measure(text: &str, font: Font) -> i32 {
    thread_local!(static CACHE: RefCell<HashMap<(String, Font), i32>> = RefCell::new(HashMap::new()));
    if let Some(w) = CACHE.with(|c| c.borrow().get(&(text.to_string(), font)).copied()) {
        return w;
    }
    let w = measure_gdi(text, font);
    CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() > 4000 {
            c.clear();
        }
        c.insert((text.to_string(), font), w);
    });
    w
}

fn measure_gdi(text: &str, font: Font) -> i32 {
    unsafe {
        let dc = GetDC(None);
        let of = SelectObject(dc, font_handle(font));
        let w: Vec<u16> = text.encode_utf16().collect();
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &w, &mut sz);
        SelectObject(dc, of);
        ReleaseDC(None, dc);
        sz.cx
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ass_lines() {
        let mut s = Scene::new(400, 300, 1.0);
        s.fill(rect(10, 20, 110, 52), 8, 0x112233, 0.5);
        s.items.push(Item::Text { r: rect(0, 0, 100, 20), text: "Front {door}\\x".into(), font: Font::text(16.0, 600), color: 0xff8800, opacity: 1.0, align: Align::Right, shadow: false });
        let a = s.to_ass();
        let lines: Vec<&str> = a.lines().collect();
        assert_eq!(lines.len(), 2);
        assert!(lines[0].starts_with("{\\an7\\pos(10,20)"), "{}", lines[0]);
        assert!(lines[0].contains("\\1c&H332211&\\1a&H80&"));
        assert!(lines[0].contains("m 8 0 l 92 0 b"));
        assert!(lines[1].contains("\\an6\\pos(100,10)"));
        assert!(lines[1].contains("\\fs16\\b600"));
        assert!(lines[1].ends_with("Front (door)\u{2216}x"));
    }

    #[test]
    fn colours() {
        assert_eq!(mix(0xffffff, 0x000000, 0.5), 0x808080);
        assert_eq!(colorref(0x112233).0, 0x332211);
        assert_eq!(shade(0x000000, 1.0), 0xffffff);
    }
}
