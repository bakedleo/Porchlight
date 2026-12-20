//! Digital zoom for a live view: zoom factor plus the video point shown at the window centre.
//! Zooming keeps the point under the cursor where it is; panning never shows past the edges.

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Zoom {
    /// 1 = whole picture, up to MAX.
    pub z: f64,
    /// Video point (0..1) shown at the window centre.
    pub cx: f64,
    pub cy: f64,
}

pub const MAX: f64 = 8.0;

impl Default for Zoom {
    fn default() -> Self {
        Zoom { z: 1.0, cx: 0.5, cy: 0.5 }
    }
}

/// Size of the picture fitted into a w x h window at zoom 1 (keeping the aspect).
pub fn fit(w: f64, h: f64, aspect: f64) -> (f64, f64) {
    let aspect = if aspect > 0.05 { aspect } else { 16.0 / 9.0 };
    if w / h.max(1.0) > aspect {
        (h * aspect, h)
    } else {
        (w, w / aspect)
    }
}

impl Zoom {
    pub fn is_zoomed(&self) -> bool {
        self.z > 1.001
    }

    /// Zooms by `factor` keeping the video point under window pixel (px, py) in place.
    pub fn zoom_at(&mut self, factor: f64, px: f64, py: f64, w: f64, h: f64, aspect: f64) {
        let (fw, fh) = fit(w, h, aspect);
        let (dx, dy) = (px - w / 2.0, py - h / 2.0);
        let (vx, vy) = (self.cx + dx / (fw * self.z), self.cy + dy / (fh * self.z));
        let nz = (self.z * factor).clamp(1.0, MAX);
        self.cx = vx - dx / (fw * nz);
        self.cy = vy - dy / (fh * nz);
        self.z = nz;
        self.clamp(w, h, aspect);
    }

    /// Moves the picture with the mouse: (dx, dy) window pixels.
    pub fn pan(&mut self, dx: f64, dy: f64, w: f64, h: f64, aspect: f64) {
        let (fw, fh) = fit(w, h, aspect);
        self.cx -= dx / (fw * self.z);
        self.cy -= dy / (fh * self.z);
        self.clamp(w, h, aspect);
    }

    fn clamp(&mut self, w: f64, h: f64, aspect: f64) {
        if !self.is_zoomed() {
            *self = Zoom::default();
            return;
        }
        let (fw, fh) = fit(w, h, aspect);
        let hx = (w / 2.0) / (fw * self.z);
        let hy = (h / 2.0) / (fh * self.z);
        self.cx = if hx >= 0.5 { 0.5 } else { self.cx.clamp(hx, 1.0 - hx) };
        self.cy = if hy >= 0.5 { 0.5 } else { self.cy.clamp(hy, 1.0 - hy) };
    }

    /// mpv's video-zoom (log2), video-pan-x and video-pan-y for this zoom.
    pub fn mpv(&self) -> (f64, f64, f64) {
        (self.z.log2(), 0.5 - self.cx, 0.5 - self.cy)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_keeps_point_under_cursor() {
        let mut z = Zoom::default();
        // 1600x900 window, 16:9 video: cursor at the right quarter
        z.zoom_at(2.0, 1200.0, 450.0, 1600.0, 900.0, 16.0 / 9.0);
        assert!((z.z - 2.0).abs() < 1e-9);
        // the point under the cursor was x = 0.75; it is now 400 px right of centre at zoom 2
        let shown = z.cx + 400.0 / (1600.0 * 2.0);
        assert!((shown - 0.75).abs() < 1e-9, "{shown}");
        assert!((z.cy - 0.5).abs() < 1e-9);
    }

    #[test]
    fn pan_stops_at_the_edges() {
        let mut z = Zoom::default();
        z.zoom_at(4.0, 800.0, 450.0, 1600.0, 900.0, 16.0 / 9.0);
        z.pan(-100_000.0, 0.0, 1600.0, 900.0, 16.0 / 9.0);
        // at zoom 4 a quarter of the width is visible: centre at most 1 - 0.125
        assert!((z.cx - 0.875).abs() < 1e-9, "{}", z.cx);
        z.pan(100_000.0, 100_000.0, 1600.0, 900.0, 16.0 / 9.0);
        assert!((z.cx - 0.125).abs() < 1e-9);
        assert!((z.cy - 0.125).abs() < 1e-9);
    }

    #[test]
    fn zoom_out_resets_and_bars_stay_centred() {
        let mut z = Zoom::default();
        z.zoom_at(3.0, 10.0, 10.0, 1600.0, 900.0, 16.0 / 9.0);
        z.zoom_at(0.1, 10.0, 10.0, 1600.0, 900.0, 16.0 / 9.0);
        assert_eq!(z, Zoom::default());
        // portrait video in a wide window: at zoom 1.5 the width still fits, so x stays centred
        let mut p = Zoom::default();
        p.zoom_at(1.5, 100.0, 450.0, 1600.0, 900.0, 0.75);
        assert!((p.cx - 0.5).abs() < 1e-9);
        let (zoom, px, _) = p.mpv();
        assert!((zoom - 1.5f64.log2()).abs() < 1e-9 && px.abs() < 1e-9);
    }
}
