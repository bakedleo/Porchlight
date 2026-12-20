//! Where new popups go: bottom-right of the work area, stacking upward, new columns to the left,
//! never overlapping another popup. Also picks which popup to close when the limit is reached.

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

impl Rect {
    pub fn new(x: i32, y: i32, w: i32, h: i32) -> Rect {
        Rect { x, y, w, h }
    }
    pub fn right(&self) -> i32 {
        self.x + self.w
    }
    pub fn bottom(&self) -> i32 {
        self.y + self.h
    }
    pub fn intersects(&self, o: &Rect) -> bool {
        self.x < o.right() && o.x < self.right() && self.y < o.bottom() && o.y < self.bottom()
    }
    pub fn inflate(&self, d: i32) -> Rect {
        Rect::new(self.x - d, self.y - d, self.w + 2 * d, self.h + 2 * d)
    }
    pub fn contains_rect(&self, o: &Rect) -> bool {
        o.x >= self.x && o.y >= self.y && o.right() <= self.right() && o.bottom() <= self.bottom()
    }
    pub fn overlap_area(&self, o: &Rect) -> i64 {
        let w = (self.right().min(o.right()) - self.x.max(o.x)).max(0) as i64;
        let h = (self.bottom().min(o.bottom()) - self.y.max(o.y)).max(0) as i64;
        w * h
    }
}

pub const MAX_POPUPS: usize = 5;

/// Finds a spot for a `w` x `h` popup inside `work` that overlaps none of `existing`
/// (kept `gap` apart). Columns start at the right edge, each column fills bottom-up.
/// If nothing fits, the popup is shrunk step by step; as a last resort the spot with the
/// least overlap is returned.
pub fn place(work: Rect, existing: &[Rect], w: i32, h: i32, gap: i32) -> Rect {
    let (mut w, mut h) = (w.min(work.w - 2 * gap).max(80), h.min(work.h - 2 * gap).max(60));
    for _ in 0..4 {
        if let Some(r) = try_place(work, existing, w, h, gap) {
            return r;
        }
        w = w * 3 / 4;
        h = h * 3 / 4;
    }
    least_overlap(work, existing, w, h, gap)
}

fn try_place(work: Rect, existing: &[Rect], w: i32, h: i32, gap: i32) -> Option<Rect> {
    let blocked: Vec<Rect> = existing.iter().map(|r| r.inflate(gap)).collect();
    let mut x = work.right() - gap - w;
    while x >= work.x + gap {
        let mut y = work.bottom() - gap - h;
        while y >= work.y + gap {
            let cand = Rect::new(x, y, w, h);
            let hits: Vec<&Rect> = blocked.iter().filter(|b| b.intersects(&cand)).collect();
            if hits.is_empty() {
                return Some(cand);
            }
            // jump above the lowest-top blocker we hit
            let top = hits.iter().map(|b| b.y).min().unwrap();
            y = top - h;
        }
        // next column: left of the popups that blocked this column, else one width left
        let col = Rect::new(x, work.y, w, work.h);
        let left = blocked.iter().filter(|b| b.intersects(&col)).map(|b| b.x).min();
        x = match left {
            Some(l) if l - w < x => l - w,
            _ => x - w - gap,
        };
    }
    None
}

fn least_overlap(work: Rect, existing: &[Rect], w: i32, h: i32, gap: i32) -> Rect {
    let mut best = Rect::new(work.right() - gap - w, work.bottom() - gap - h, w, h);
    let mut best_cost = i64::MAX;
    let step = 20;
    let mut x = work.right() - gap - w;
    while x >= work.x {
        let mut y = work.bottom() - gap - h;
        while y >= work.y {
            let c = Rect::new(x, y, w, h);
            let cost: i64 = existing.iter().map(|e| e.overlap_area(&c)).sum();
            if cost < best_cost {
                best_cost = cost;
                best = c;
            }
            y -= step;
        }
        x -= step;
    }
    best
}

/// One open popup, as far as eviction cares.
#[derive(Debug, Clone, Copy)]
pub struct PopupSlot {
    pub id: u64,
    pub opened_seq: u64,
    pub pinned: bool,
    /// Ringing or on a call: never closed to make room.
    pub busy: bool,
}

/// When `open` already holds `MAX_POPUPS` (or more), returns the popup to close for a new one:
/// the oldest that is not pinned or busy. `None` with a full list means there is no room.
pub fn evict_for_new(open: &[PopupSlot]) -> Result<Option<u64>, ()> {
    if open.len() < MAX_POPUPS {
        return Ok(None);
    }
    open.iter()
        .filter(|p| !p.pinned && !p.busy)
        .min_by_key(|p| p.opened_seq)
        .map(|p| Some(p.id))
        .ok_or(())
}

/// Moves a rect fully inside `work` (for restoring saved positions after a monitor change).
pub fn clamp_into(r: Rect, work: Rect) -> Rect {
    let w = r.w.min(work.w);
    let h = r.h.min(work.h);
    let x = r.x.clamp(work.x, work.right() - w);
    let y = r.y.clamp(work.y, work.bottom() - h);
    Rect::new(x, y, w, h)
}

/// Snaps a window edge to nearby edges (screen edges or other windows) within `dist` pixels.
pub fn snap(r: Rect, others: &[Rect], work: Rect, dist: i32) -> Rect {
    let mut out = r;
    let mut xs = vec![work.x, work.right()];
    let mut ys = vec![work.y, work.bottom()];
    for o in others {
        xs.extend([o.x, o.right()]);
        ys.extend([o.y, o.bottom()]);
    }
    if let Some(&x) = xs.iter().filter(|&&x| (x - r.x).abs() <= dist).min_by_key(|&&x| (x - r.x).abs()) {
        out.x = x;
    } else if let Some(&x) = xs.iter().filter(|&&x| (x - r.right()).abs() <= dist).min_by_key(|&&x| (x - r.right()).abs()) {
        out.x = x - r.w;
    }
    if let Some(&y) = ys.iter().filter(|&&y| (y - r.y).abs() <= dist).min_by_key(|&&y| (y - r.y).abs()) {
        out.y = y;
    } else if let Some(&y) = ys.iter().filter(|&&y| (y - r.bottom()).abs() <= dist).min_by_key(|&&y| (y - r.bottom()).abs()) {
        out.y = y - r.h;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    const WORK: Rect = Rect { x: 0, y: 0, w: 1920, h: 1040 };

    fn no_overlaps(rs: &[Rect]) -> bool {
        for i in 0..rs.len() {
            for j in i + 1..rs.len() {
                if rs[i].intersects(&rs[j]) {
                    return false;
                }
            }
        }
        true
    }

    #[test]
    fn first_popup_bottom_right() {
        let r = place(WORK, &[], 480, 340, 12);
        assert_eq!(r, Rect::new(1920 - 12 - 480, 1040 - 12 - 340, 480, 340));
    }

    #[test]
    fn stacks_upward_then_new_column_left() {
        let mut open = vec![];
        for _ in 0..5 {
            let r = place(WORK, &open, 480, 340, 12);
            assert!(WORK.contains_rect(&r));
            open.push(r);
        }
        assert!(no_overlaps(&open));
        // first column: 3 popups of 340 fit in 1040 high (3*340 + gaps = 1068 > 1040 -> only 2)
        assert_eq!(open[0].x, open[1].x);
        assert!(open[1].y < open[0].y);
        // a later one starts a column to the left
        assert!(open[2].x < open[0].x);
        assert!(open.iter().all(|r| r.right() <= 1920 - 12));
    }

    #[test]
    fn respects_moved_popups_and_mixed_sizes() {
        let moved = Rect::new(1500, 700, 400, 300); // user dragged one into the corner area
        let open = vec![moved, Rect::new(100, 100, 640, 400)];
        let mut all = open.clone();
        for (w, h) in [(480, 340), (320, 220), (640, 400), (480, 270)] {
            let r = place(WORK, &all, w, h, 12);
            assert!(WORK.contains_rect(&r), "{r:?}");
            all.push(r);
        }
        assert!(no_overlaps(&all), "{all:?}");
    }

    #[test]
    fn five_popups_never_overlap_on_small_screen() {
        let work = Rect::new(0, 0, 1366, 728);
        let mut all = vec![];
        for _ in 0..5 {
            let r = place(work, &all, 480, 340, 10);
            all.push(r);
        }
        assert!(no_overlaps(&all), "{all:?}");
        assert!(all.iter().all(|r| work.contains_rect(r)));
    }

    #[test]
    fn work_area_with_offset_monitor() {
        let work = Rect::new(-1920, 0, 1920, 1040); // monitor left of primary
        let r = place(work, &[], 480, 340, 12);
        assert_eq!(r.right(), -12);
        assert!(work.contains_rect(&r));
    }

    #[test]
    fn eviction_oldest_unpinned() {
        let slot = |id, seq, pinned, busy| PopupSlot { id, opened_seq: seq, pinned, busy };
        let open = vec![slot(1, 1, true, false), slot(2, 2, false, true), slot(3, 3, false, false), slot(4, 4, false, false), slot(5, 5, false, false)];
        assert_eq!(evict_for_new(&open), Ok(Some(3)));
        assert_eq!(evict_for_new(&open[..4]), Ok(None));
        let all_pinned: Vec<_> = (0..5).map(|i| slot(i, i, true, false)).collect();
        assert_eq!(evict_for_new(&all_pinned), Err(()));
    }

    #[test]
    fn snapping_and_clamp() {
        let r = snap(Rect::new(7, 300, 200, 100), &[], WORK, 10);
        assert_eq!(r.x, 0);
        let o = Rect::new(500, 500, 200, 100);
        let r = snap(Rect::new(706, 505, 200, 100), &[o], WORK, 10);
        assert_eq!((r.x, r.y), (700, 500));
        let c = clamp_into(Rect::new(1900, 1000, 300, 200), WORK);
        assert!(WORK.contains_rect(&c));
    }
}

/// Tiles for the all-camera viewer: landscape cameras in a grid on the left, portrait cameras
/// (doorbells) in a column on the right. Returns (landscape rects, portrait rects).
pub fn viewer_grid(area: Rect, landscape: usize, portrait: usize, gap: i32) -> (Vec<Rect>, Vec<Rect>) {
    let mut land = vec![];
    let mut port = vec![];
    if landscape + portrait == 0 || area.w <= 0 || area.h <= 0 {
        return (land, port);
    }
    // portrait column: each tile 3:4, stacked; width so they fill the height
    let mut col_w = 0;
    if portrait > 0 {
        let tile_h = (area.h - gap * (portrait as i32 - 1)) / portrait as i32;
        col_w = (tile_h * 3 / 4).min(if landscape > 0 { area.w / 3 } else { area.w });
        let tile_h = if landscape > 0 { tile_h } else { (area.h - gap * (portrait as i32 - 1)) / portrait as i32 };
        let x = area.right() - col_w;
        for i in 0..portrait {
            port.push(Rect::new(x, area.y + i as i32 * (tile_h + gap), col_w, tile_h));
        }
    }
    if landscape > 0 {
        let w = area.w - if portrait > 0 { col_w + gap } else { 0 };
        // the column count that shows the most picture (16:9 video letterboxed in each tile)
        let shown = |cols: usize| -> i64 {
            let rows = landscape.div_ceil(cols);
            let tw = ((w - gap * (cols as i32 - 1)) / cols as i32).max(1) as f64;
            let th = ((area.h - gap * (rows as i32 - 1)) / rows as i32).max(1) as f64;
            let (vw, vh) = if tw / th > 16.0 / 9.0 { (th * 16.0 / 9.0, th) } else { (tw, tw * 9.0 / 16.0) };
            (vw * vh) as i64 * landscape as i64
        };
        let cols = (1..=landscape).max_by_key(|&c| (shown(c), usize::MAX - c)).unwrap_or(1);
        let rows = landscape.div_ceil(cols);
        let tw = (w - gap * (cols as i32 - 1)) / cols as i32;
        let th = (area.h - gap * (rows as i32 - 1)) / rows as i32;
        for i in 0..landscape {
            let (r, c) = (i / cols, i % cols);
            land.push(Rect::new(area.x + c as i32 * (tw + gap), area.y + r as i32 * (th + gap), tw, th));
        }
    }
    (land, port)
}

#[cfg(test)]
mod grid_tests {
    use super::*;

    #[test]
    fn six_plus_doorbell() {
        let area = Rect::new(0, 0, 1600, 700);
        let (l, p) = viewer_grid(area, 6, 1, 4);
        assert_eq!(l.len(), 6);
        assert_eq!(p.len(), 1);
        // 2 x 3 shows more of 16:9 pictures here than 3 x 2
        assert_eq!(l[0].y, l[1].y);
        assert!(l[2].y > l[0].y);
        assert_eq!(l[2].x, l[0].x);
        // a wide area with 6: 3 x 2
        let (w, _) = viewer_grid(Rect::new(0, 0, 1920, 720), 6, 0, 0);
        assert_eq!(w[0].y, w[2].y);
        let mut all = l.clone();
        all.extend(p.clone());
        for i in 0..all.len() {
            assert!(area.contains_rect(&all[i]), "{:?}", all[i]);
            for j in i + 1..all.len() {
                assert!(!all[i].intersects(&all[j]));
            }
        }
        assert!(p[0].h > p[0].w);
    }

    #[test]
    fn only_landscape_or_only_portrait() {
        let area = Rect::new(0, 0, 1920, 1080);
        let (l, p) = viewer_grid(area, 4, 0, 0);
        assert_eq!((l.len(), p.len()), (4, 0));
        assert_eq!(l[0].w, 960);
        let (l, p) = viewer_grid(area, 0, 2, 0);
        assert_eq!((l.len(), p.len()), (0, 2));
        assert!(viewer_grid(area, 0, 0, 0).0.is_empty());
    }
}
