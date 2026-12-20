//! Small layout rules for the overlay controls and windows (pure, so they are unit-tested).

use crate::core::placement::Rect;

/// Which of `items` (width, priority; higher = more important) fit in `avail` pixels with
/// `gap` between them. Drops the least important first. Returns kept indices in order.
pub fn fit_by_priority(items: &[(i32, u8)], gap: i32, avail: i32) -> Vec<usize> {
    let mut keep: Vec<usize> = (0..items.len()).collect();
    let total = |k: &[usize]| -> i32 { k.iter().map(|&i| items[i].0).sum::<i32>() + gap * (k.len() as i32 - 1).max(0) };
    while !keep.is_empty() && total(&keep) > avail {
        // drop the lowest priority (the right-most among equals)
        let (pos, _) = keep.iter().enumerate().min_by_key(|(p, &i)| (items[i].1, usize::MAX - *p)).unwrap();
        keep.remove(pos);
    }
    keep
}

/// Word-wraps `text` into lines no wider than `max_w` (a single over-long word gets its own line).
pub fn wrap(text: &str, max_w: i32, measure: impl Fn(&str) -> i32) -> Vec<String> {
    let mut lines = vec![];
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let candidate = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if measure(&candidate) <= max_w || cur.is_empty() {
            cur = candidate;
        } else {
            lines.push(std::mem::take(&mut cur));
            cur = word.to_string();
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

/// Resizing edge, as Windows numbers them in WM_SIZING.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Edge {
    Left = 1,
    Right = 2,
    Top = 3,
    TopLeft = 4,
    TopRight = 5,
    Bottom = 6,
    BottomLeft = 7,
    BottomRight = 8,
}

impl Edge {
    pub fn from_wmsz(v: u32) -> Option<Edge> {
        Some(match v {
            1 => Edge::Left,
            2 => Edge::Right,
            3 => Edge::Top,
            4 => Edge::TopLeft,
            5 => Edge::TopRight,
            6 => Edge::Bottom,
            7 => Edge::BottomLeft,
            8 => Edge::BottomRight,
            _ => return None,
        })
    }
}

/// Keeps w / h = `aspect` while the user drags `edge`; the opposite edge or corner stays put.
pub fn keep_aspect(edge: Edge, r: Rect, aspect: f64, min_w: i32) -> Rect {
    let aspect = if aspect > 0.05 { aspect } else { 16.0 / 9.0 };
    let (right, bottom) = (r.right(), r.bottom());
    let mut w = r.w.max(min_w);
    let mut h = (w as f64 / aspect).round() as i32;
    if matches!(edge, Edge::Top | Edge::Bottom) {
        h = r.h.max((min_w as f64 / aspect) as i32);
        w = (h as f64 * aspect).round() as i32;
    }
    let x = match edge {
        Edge::Left | Edge::TopLeft | Edge::BottomLeft => right - w,
        _ => r.x,
    };
    let y = match edge {
        Edge::Top | Edge::TopLeft | Edge::TopRight => bottom - h,
        _ => r.y,
    };
    Rect::new(x, y, w, h)
}

/// Where a tray flyout of w x h goes, next to the tray icon `icon`, inside `work` (the work
/// area of the icon's monitor), `margin` from the taskbar and screen edges.
pub fn flyout_rect(icon: Rect, work: Rect, w: i32, h: i32, margin: i32) -> Rect {
    let w = w.min(work.w - 2 * margin);
    let h = h.min(work.h - 2 * margin);
    let cx = icon.x + icon.w / 2;
    let cy = icon.y + icon.h / 2;
    let clamp_x = |x: i32| x.clamp(work.x + margin, work.right() - margin - w);
    let clamp_y = |y: i32| y.clamp(work.y + margin, work.bottom() - margin - h);
    if icon.y >= work.bottom() - 2 || cy > work.bottom() {
        // taskbar at the bottom
        Rect::new(clamp_x(work.right() - margin - w).min(clamp_x(cx - w / 2).max(clamp_x(cx - w + 40))), work.bottom() - margin - h, w, h)
    } else if icon.bottom() <= work.y + 2 || cy < work.y {
        Rect::new(clamp_x(cx - w / 2), work.y + margin, w, h)
    } else if icon.x >= work.right() - 2 || cx > work.right() {
        Rect::new(work.right() - margin - w, clamp_y(cy - h / 2), w, h)
    } else if icon.right() <= work.x + 2 || cx < work.x {
        Rect::new(work.x + margin, clamp_y(cy - h / 2), w, h)
    } else {
        // icon in the overflow area or unknown: bottom right
        Rect::new(work.right() - margin - w, work.bottom() - margin - h, w, h)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_drops_least_important_first() {
        let items = [(32, 3), (32, 1), (32, 5), (32, 2)];
        assert_eq!(fit_by_priority(&items, 4, 200), vec![0, 1, 2, 3]);
        assert_eq!(fit_by_priority(&items, 4, 104), vec![0, 2, 3]);
        assert_eq!(fit_by_priority(&items, 4, 70), vec![0, 2]);
        assert_eq!(fit_by_priority(&items, 4, 10), Vec::<usize>::new());
    }

    #[test]
    fn wrap_by_width() {
        let m = |s: &str| s.len() as i32 * 10;
        assert_eq!(wrap("one two three four", 90, m), vec!["one two", "three", "four"]);
        assert_eq!(wrap("averyveryverylongword x", 50, m), vec!["averyveryverylongword", "x"]);
        assert!(wrap("   ", 50, m).is_empty());
    }

    #[test]
    fn aspect_follows_the_dragged_edge() {
        let r = Rect::new(100, 100, 640, 400);
        let a = keep_aspect(Edge::Right, r, 16.0 / 9.0, 200);
        assert_eq!(a, Rect::new(100, 100, 640, 360));
        let b = keep_aspect(Edge::Bottom, Rect::new(100, 100, 300, 450), 16.0 / 9.0, 200);
        assert_eq!(b, Rect::new(100, 100, 800, 450));
        // top-left corner: bottom-right stays where it was
        let c = keep_aspect(Edge::TopLeft, Rect::new(50, 50, 800, 500), 16.0 / 9.0, 200);
        assert_eq!((c.right(), c.bottom(), c.w, c.h), (850, 550, 800, 450));
        let d = keep_aspect(Edge::Right, Rect::new(0, 0, 50, 50), 0.75, 200);
        assert_eq!((d.w, d.h), (200, 267));
    }

    #[test]
    fn flyout_sits_above_a_bottom_taskbar() {
        let work = Rect::new(0, 0, 1920, 1032);
        let icon = Rect::new(1700, 1040, 24, 24);
        let r = flyout_rect(icon, work, 360, 500, 12);
        assert_eq!(r.bottom(), 1020);
        assert!(r.right() <= 1908 && r.x <= 1712 && r.right() >= 1712, "{r:?}");
        // top taskbar
        let r = flyout_rect(Rect::new(1700, 4, 24, 24), Rect::new(0, 40, 1920, 1040), 360, 500, 12);
        assert_eq!(r.y, 52);
        // too tall for the screen: shrinks
        let r = flyout_rect(icon, work, 360, 5000, 12);
        assert_eq!((r.y, r.h), (12, 1008));
    }
}
