//! GDI drawing helpers for the popup chrome (header, chips, buttons, footer).

use crate::app::sys::wide;
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, POINT, RECT};
use windows::Win32::Graphics::Gdi::*;

pub const fn rgb(hex: u32) -> COLORREF {
    let r = (hex >> 16) & 0xff;
    let g = (hex >> 8) & 0xff;
    let b = hex & 0xff;
    COLORREF(r | (g << 8) | (b << 16))
}

pub mod color {
    use super::rgb;
    use windows::Win32::Foundation::COLORREF;
    pub const BG: COLORREF = rgb(0x1c2027);
    pub const BG_DARK: COLORREF = rgb(0x141a22);
    pub const TEXT: COLORREF = rgb(0xe8edf3);
    pub const TEXT_DIM: COLORREF = rgb(0xc4ccd6);
    pub const TEXT_FAINT: COLORREF = rgb(0x9aa6b4);
    pub const LINE: COLORREF = rgb(0x2c323b);
    pub const AMBER: COLORREF = rgb(0xf59e0b);
    pub const AMBER_DIM: COLORREF = rgb(0x8a6a2e);
    pub const BLUE: COLORREF = rgb(0x4f8cff);
    pub const BLUE_BG: COLORREF = rgb(0x2f3b52);
    pub const BLUE_TEXT: COLORREF = rgb(0x9cc2ff);
    pub const GREEN: COLORREF = rgb(0x22c55e);
    pub const GREEN_BTN: COLORREF = rgb(0x16a34a);
    pub const GREEN_CHIP_BG: COLORREF = rgb(0x0f3a22);
    pub const GREEN_CHIP_TEXT: COLORREF = rgb(0x86efac);
    pub const RED: COLORREF = rgb(0xdc2626);
    pub const RED_DOT: COLORREF = rgb(0xef4444);
    pub const CHIP_BG: COLORREF = rgb(0x3d2c0b);
    pub const CHIP_TEXT: COLORREF = rgb(0xfcd38a);
    pub const HOVER: COLORREF = rgb(0x2a313b);
    pub const OUTLINE: COLORREF = rgb(0x3a414b);
    pub const ORANGE: COLORREF = rgb(0xf97316);
}

/// Icon glyphs (Segoe MDL2 Assets, present on Windows 10 and 11).
pub mod glyph {
    pub const PIN: &str = "\u{E718}";
    pub const PINNED: &str = "\u{E840}";
    pub const VOLUME: &str = "\u{E767}";
    pub const MUTE: &str = "\u{E74F}";
    pub const OPEN: &str = "\u{E8A7}";
    pub const CLOSE: &str = "\u{E8BB}";
    pub const PHONE: &str = "\u{E717}";
    pub const HANGUP: &str = "\u{E778}";
    pub const MIC: &str = "\u{E720}";
    pub const MIC_OFF: &str = "\u{EC54}";
    pub const FULLSCREEN: &str = "\u{E740}";
}

pub struct Fonts {
    pub scale: f32,
    pub title: HFONT,
    pub text: HFONT,
    pub small: HFONT,
    pub chip: HFONT,
    pub icon: HFONT,
    pub button: HFONT,
}

fn font(face: &str, px: i32, weight: i32) -> HFONT {
    let f = wide(face);
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET.0 as u32,
            OUT_DEFAULT_PRECIS.0 as u32,
            CLIP_DEFAULT_PRECIS.0 as u32,
            CLEARTYPE_QUALITY.0 as u32,
            (DEFAULT_PITCH.0 | FF_DONTCARE.0) as u32,
            PCWSTR(f.as_ptr()),
        )
    }
}

impl Fonts {
    pub fn new(scale: f32) -> Fonts {
        let px = |v: f32| (v * scale).round() as i32;
        Fonts {
            scale,
            title: font("Segoe UI Semibold", px(14.0), 600),
            text: font("Segoe UI", px(12.5), 400),
            small: font("Segoe UI", px(11.5), 400),
            chip: font("Segoe UI Semibold", px(11.0), 600),
            icon: font("Segoe MDL2 Assets", px(14.0), 400),
            button: font("Segoe UI Semibold", px(13.5), 600),
        }
    }
}

impl Drop for Fonts {
    fn drop(&mut self) {
        unsafe {
            for f in [self.title, self.text, self.small, self.chip, self.icon, self.button] {
                let _ = DeleteObject(f);
            }
        }
    }
}

pub fn fill(dc: HDC, r: RECT, c: COLORREF) {
    unsafe {
        let b = CreateSolidBrush(c);
        FillRect(dc, &r, b);
        let _ = DeleteObject(b);
    }
}

pub fn round_rect(dc: HDC, r: RECT, radius: i32, fill_c: Option<COLORREF>, line: Option<(COLORREF, i32)>) {
    unsafe {
        let brush = match fill_c {
            Some(c) => CreateSolidBrush(c),
            None => HBRUSH(GetStockObject(NULL_BRUSH).0),
        };
        let pen = match line {
            Some((c, w)) => CreatePen(PS_SOLID, w, c),
            None => HPEN(GetStockObject(NULL_PEN).0),
        };
        let ob = SelectObject(dc, brush);
        let op = SelectObject(dc, pen);
        let _ = RoundRect(dc, r.left, r.top, r.right + if line.is_none() { 1 } else { 0 }, r.bottom + if line.is_none() { 1 } else { 0 }, radius, radius);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        if fill_c.is_some() {
            let _ = DeleteObject(brush);
        }
        if line.is_some() {
            let _ = DeleteObject(pen);
        }
    }
}

pub fn ellipse(dc: HDC, cx: i32, cy: i32, r: i32, c: COLORREF) {
    unsafe {
        let b = CreateSolidBrush(c);
        let ob = SelectObject(dc, b);
        let op = SelectObject(dc, GetStockObject(NULL_PEN));
        let _ = Ellipse(dc, cx - r, cy - r, cx + r + 1, cy + r + 1);
        SelectObject(dc, ob);
        SelectObject(dc, op);
        let _ = DeleteObject(b);
    }
}

/// Draws a ring arc (0..1 of a full turn, clockwise from 12 o'clock).
pub fn ring(dc: HDC, cx: i32, cy: i32, r: i32, frac: f32, width: i32, track: COLORREF, c: COLORREF) {
    unsafe {
        let pen = CreatePen(PS_SOLID, width, track);
        let op = SelectObject(dc, pen);
        let ob = SelectObject(dc, GetStockObject(NULL_BRUSH));
        let _ = Ellipse(dc, cx - r, cy - r, cx + r, cy + r);
        SelectObject(dc, op);
        let _ = DeleteObject(pen);
        if frac > 0.001 {
            let pen = CreatePen(PS_SOLID, width, c);
            let op = SelectObject(dc, pen);
            let a0 = -std::f32::consts::FRAC_PI_2;
            let a1 = a0 + frac.min(0.9999) * std::f32::consts::TAU;
            let p = |a: f32| (cx + (a.cos() * r as f32 * 2.0) as i32, cy + (a.sin() * r as f32 * 2.0) as i32);
            let (sx, sy) = p(a1);
            let (ex, ey) = p(a0);
            // Arc draws counter-clockwise from start to end: from the end angle back to 12 o'clock
            let _ = SetArcDirection(dc, AD_COUNTERCLOCKWISE);
            let _ = Arc(dc, cx - r, cy - r, cx + r, cy + r, sx, sy, ex, ey);
            SelectObject(dc, op);
            let _ = DeleteObject(pen);
        }
        SelectObject(dc, ob);
    }
}

pub fn text_width(dc: HDC, f: HFONT, s: &str) -> i32 {
    unsafe {
        let of = SelectObject(dc, f);
        let w: Vec<u16> = s.encode_utf16().collect();
        let mut sz = windows::Win32::Foundation::SIZE::default();
        let _ = GetTextExtentPoint32W(dc, &w, &mut sz);
        SelectObject(dc, of);
        sz.cx
    }
}

pub fn text(dc: HDC, f: HFONT, s: &str, r: RECT, c: COLORREF, flags: DRAW_TEXT_FORMAT) {
    unsafe {
        let of = SelectObject(dc, f);
        SetBkMode(dc, TRANSPARENT);
        SetTextColor(dc, c);
        let mut w: Vec<u16> = s.encode_utf16().collect();
        let mut rr = r;
        DrawTextW(dc, &mut w, &mut rr, flags | DT_SINGLELINE | DT_NOPREFIX);
        SelectObject(dc, of);
    }
}

pub const LEFT_MID: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_LEFT.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0);
pub const CENTER: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_CENTER.0 | DT_VCENTER.0);
pub const RIGHT_MID: DRAW_TEXT_FORMAT = DRAW_TEXT_FORMAT(DT_RIGHT.0 | DT_VCENTER.0 | DT_END_ELLIPSIS.0);

pub fn line(dc: HDC, x0: i32, y0: i32, x1: i32, y1: i32, c: COLORREF, w: i32) {
    unsafe {
        let pen = CreatePen(PS_SOLID, w, c);
        let op = SelectObject(dc, pen);
        let _ = MoveToEx(dc, x0, y0, Some(std::ptr::null_mut::<POINT>()));
        let _ = LineTo(dc, x1, y1);
        SelectObject(dc, op);
        let _ = DeleteObject(pen);
    }
}

pub fn rect(l: i32, t: i32, r: i32, b: i32) -> RECT {
    RECT { left: l, top: t, right: r, bottom: b }
}

pub fn contains(r: &RECT, x: i32, y: i32) -> bool {
    x >= r.left && x < r.right && y >= r.top && y < r.bottom
}

/// Off-screen buffer for flicker-free painting.
pub struct Buffer {
    pub dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
}

impl Buffer {
    pub fn new(target: HDC, w: i32, h: i32) -> Buffer {
        unsafe {
            let dc = CreateCompatibleDC(target);
            let bmp = CreateCompatibleBitmap(target, w.max(1), h.max(1));
            let old = SelectObject(dc, bmp);
            Buffer { dc, bmp, old }
        }
    }
    pub fn blit(&self, target: HDC, w: i32, h: i32) {
        unsafe {
            let _ = BitBlt(target, 0, 0, w, h, self.dc, 0, 0, SRCCOPY);
        }
    }
}

impl Drop for Buffer {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp);
            let _ = DeleteDC(self.dc);
        }
    }
}
