//! Anti-aliased shapes and images (GDI+) for the tray flyout. Text stays with GDI (ClearType).

use windows::Win32::Graphics::Gdi::HDC;
use windows::Win32::Graphics::GdiPlus::*;

pub fn startup() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| unsafe {
        let mut token = 0usize;
        let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
        let mut out = GdiplusStartupOutput::default();
        let _ = GdiplusStartup(&mut token, &input, &mut out);
    });
}

fn argb(c: u32, alpha: u8) -> u32 {
    ((alpha as u32) << 24) | (c & 0xffffff)
}

pub struct G {
    g: *mut GpGraphics,
}

impl G {
    pub fn new(dc: HDC) -> G {
        startup();
        let mut g = std::ptr::null_mut();
        unsafe {
            let _ = GdipCreateFromHDC(dc, &mut g);
            let _ = GdipSetSmoothingMode(g, SmoothingModeAntiAlias);
            let _ = GdipSetPixelOffsetMode(g, PixelOffsetModeHalf);
            let _ = GdipSetInterpolationMode(g, InterpolationModeHighQualityBicubic);
        }
        G { g }
    }

    unsafe fn path(x: f32, y: f32, w: f32, h: f32, r: f32) -> *mut GpPath {
        let mut p = std::ptr::null_mut();
        let _ = GdipCreatePath(FillModeAlternate, &mut p);
        let r = r.min(w / 2.0).min(h / 2.0);
        if r <= 0.5 {
            let _ = GdipAddPathRectangle(p, x, y, w, h);
        } else {
            let d = r * 2.0;
            let _ = GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
            let _ = GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
            let _ = GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
            let _ = GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
            let _ = GdipClosePathFigure(p);
        }
        p
    }

    pub fn round_rect(&self, x: i32, y: i32, w: i32, h: i32, r: f32, color: u32, alpha: u8) {
        unsafe {
            let p = Self::path(x as f32, y as f32, w as f32, h as f32, r);
            let mut b = std::ptr::null_mut();
            let _ = GdipCreateSolidFill(argb(color, alpha), &mut b);
            let _ = GdipFillPath(self.g, b as *mut GpBrush, p);
            let _ = GdipDeleteBrush(b as *mut GpBrush);
            let _ = GdipDeletePath(p);
        }
    }

    #[allow(dead_code)]
    pub fn round_outline(&self, x: i32, y: i32, w: i32, h: i32, r: f32, color: u32, width: f32) {
        unsafe {
            let p = Self::path(x as f32 + width / 2.0, y as f32 + width / 2.0, w as f32 - width, h as f32 - width, r);
            let mut pen = std::ptr::null_mut();
            let _ = GdipCreatePen1(argb(color, 255), width, UnitPixel, &mut pen);
            let _ = GdipDrawPath(self.g, pen, p);
            let _ = GdipDeletePen(pen);
            let _ = GdipDeletePath(p);
        }
    }

    pub fn circle(&self, cx: f32, cy: f32, r: f32, color: u32) {
        unsafe {
            let mut b = std::ptr::null_mut();
            let _ = GdipCreateSolidFill(argb(color, 255), &mut b);
            let _ = GdipFillEllipse(self.g, b as *mut GpBrush, cx - r, cy - r, 2.0 * r, 2.0 * r);
            let _ = GdipDeleteBrush(b as *mut GpBrush);
        }
    }

    pub fn ring(&self, cx: f32, cy: f32, r: f32, color: u32, width: f32) {
        unsafe {
            let mut pen = std::ptr::null_mut();
            let _ = GdipCreatePen1(argb(color, 255), width, UnitPixel, &mut pen);
            let _ = GdipDrawEllipse(self.g, pen, cx - r, cy - r, 2.0 * r, 2.0 * r);
            let _ = GdipDeletePen(pen);
        }
    }

    /// Draws a top-down BGRA picture into a rounded rectangle, cropped to fill it.
    pub fn image_round(&self, bgra: &[u8], iw: i32, ih: i32, x: i32, y: i32, w: i32, h: i32, r: f32) {
        if iw <= 0 || ih <= 0 || bgra.len() < (iw * ih * 4) as usize {
            return;
        }
        unsafe {
            let mut bmp = std::ptr::null_mut();
            let _ = GdipCreateBitmapFromScan0(iw, ih, iw * 4, 0x0002_2009 /* PixelFormat32bppRGB */, Some(bgra.as_ptr()), &mut bmp);
            if bmp.is_null() {
                return;
            }
            let mut tex = std::ptr::null_mut();
            let _ = GdipCreateTexture(bmp as *mut GpImage, WrapModeClamp, &mut tex);
            // cover: scale so the picture fills the box, centred
            let s = (w as f32 / iw as f32).max(h as f32 / ih as f32);
            let ox = x as f32 + (w as f32 - iw as f32 * s) / 2.0;
            let oy = y as f32 + (h as f32 - ih as f32 * s) / 2.0;
            let _ = GdipScaleTextureTransform(tex, s, s, MatrixOrderAppend);
            let _ = GdipTranslateTextureTransform(tex, ox, oy, MatrixOrderAppend);
            let p = Self::path(x as f32, y as f32, w as f32, h as f32, r);
            let _ = GdipFillPath(self.g, tex as *mut GpBrush, p);
            let _ = GdipDeletePath(p);
            let _ = GdipDeleteBrush(tex as *mut GpBrush);
            let _ = GdipDisposeImage(bmp as *mut GpImage);
        }
    }
}

impl Drop for G {
    fn drop(&mut self) {
        unsafe {
            let _ = GdipDeleteGraphics(self.g);
        }
    }
}
