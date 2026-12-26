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

/// The screen corner camera windows stack from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    #[default]
    BottomRight,
}

impl Corner {
    pub const ALL: [Corner; 4] = [Corner::TopLeft, Corner::TopRight, Corner::BottomLeft, Corner::BottomRight];

    pub fn label(self) -> &'static str {
        match self {
            Corner::TopLeft => "Top Left",
            Corner::TopRight => "Top Right",
            Corner::BottomLeft => "Bottom Left",
            Corner::BottomRight => "Bottom Right",
        }
    }

    fn right(self) -> bool {
        matches!(self, Corner::TopRight | Corner::BottomRight)
    }

    fn bottom(self) -> bool {
        matches!(self, Corner::BottomLeft | Corner::BottomRight)
    }
}

/// Where stacked windows go, in stack order: the first sits in `corner` of `work`, the next
/// ones stack away from it (upward from a bottom corner, downward from a top one), `gap` apart.
/// When the next window does not fit in the column, a new column starts toward the centre,
/// as wide as the widest window of the column before. Closing a window and laying the stack
/// out again closes its gap: positions follow from the order alone.
pub fn stack_rects(work: Rect, corner: Corner, sizes: &[(i32, i32)], gap: i32) -> Vec<Rect> {
    let mut out = Vec::with_capacity(sizes.len());
    let (mut col_off, mut col_w, mut y_off) = (0, 0, 0);
    let avail_h = (work.h - 2 * gap).max(1);
    for &(w, h) in sizes {
        let w = w.clamp(1, (work.w - 2 * gap).max(1));
        let h = h.clamp(1, avail_h);
        if y_off > 0 && y_off + h > avail_h {
            col_off += col_w + gap;
            col_w = 0;
            y_off = 0;
        }
        // past the far edge: start over at the corner (windows overlap rather than leave the screen)
        if col_off + w > work.w - 2 * gap {
            col_off = 0;
        }
        let x = if corner.right() { work.right() - gap - col_off - w } else { work.x + gap + col_off };
        let y = if corner.bottom() { work.bottom() - gap - y_off - h } else { work.y + gap + y_off };
        out.push(Rect::new(x, y, w, h));
        y_off += h + gap;
        col_w = col_w.max(w);
    }
    out
}

/// How a window's move or resize changes its place: a new size keeps it in the stack (laid out
/// again with that size); a move alone takes it out of the stack, where it stays put.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MoveOutcome {
    Unchanged,
    Resized,
    DraggedOut,
}

/// Where a window that was only dragged counts as having started: at the size it has now. Windows
/// gives it another one by itself on a monitor with other scaling, which is not a resize.
pub fn drag_start(before: Rect, after: Rect, resized: bool) -> Rect {
    if resized {
        before
    } else {
        Rect::new(before.x, before.y, after.w, after.h)
    }
}

pub fn classify_move(before: Rect, after: Rect, tolerance: i32) -> MoveOutcome {
    if (before.w - after.w).abs() > tolerance || (before.h - after.h).abs() > tolerance {
        MoveOutcome::Resized
    } else if (before.x - after.x).abs() > tolerance || (before.y - after.y).abs() > tolerance {
        MoveOutcome::DraggedOut
    } else {
        MoveOutcome::Unchanged
    }
}

/// Where a window dragged near the stack would join it: the stack position whose slot (the
/// place the window would get there, at `size`) lies nearest the dragged window, when that
/// slot is within `reach` pixels of it (touching or overlapping counts as 0). `sizes` are the
/// stacked windows in order, without the dragged one. Returns the position and its slot.
pub fn drop_slot(work: Rect, corner: Corner, sizes: &[(i32, i32)], gap: i32, dragged: Rect, size: (i32, i32), reach: i32) -> Option<(usize, Rect)> {
    let centre = |r: &Rect| (r.x as i64 * 2 + r.w as i64, r.y as i64 * 2 + r.h as i64);
    let (dx, dy) = centre(&dragged);
    let mut best: Option<(i64, usize, Rect)> = None;
    for i in 0..=sizes.len() {
        let mut s = sizes.to_vec();
        s.insert(i, size);
        let slot = stack_rects(work, corner, &s, gap)[i];
        let (sx, sy) = centre(&slot);
        let d = (sx - dx).pow(2) + (sy - dy).pow(2);
        if best.map(|b| d < b.0).unwrap_or(true) {
            best = Some((d, i, slot));
        }
    }
    let (_, i, slot) = best?;
    (rect_distance(&slot, &dragged) <= reach).then_some((i, slot))
}

/// Gap between two rectangles (0 when they touch or overlap).
pub fn rect_distance(a: &Rect, b: &Rect) -> i32 {
    let dx = (b.x - a.right()).max(a.x - b.right()).max(0);
    let dy = (b.y - a.bottom()).max(a.y - b.bottom()).max(0);
    ((dx as f64).hypot(dy as f64)).round() as i32
}

#[cfg(test)]
mod stack_tests {
    use super::*;

    const WORK: Rect = Rect { x: 0, y: 0, w: 1920, h: 1040 };
    const S: (i32, i32) = (480, 270);

    fn no_overlaps(rs: &[Rect]) -> bool {
        (0..rs.len()).all(|i| (i + 1..rs.len()).all(|j| !rs[i].intersects(&rs[j])))
    }

    #[test]
    fn each_corner_stacks_away_from_it() {
        let g = 12;
        let br = stack_rects(WORK, Corner::BottomRight, &[S, S], g);
        assert_eq!(br[0], Rect::new(1920 - 12 - 480, 1040 - 12 - 270, 480, 270));
        assert_eq!(br[1].y, br[0].y - 270 - 12);
        assert_eq!(br[1].x, br[0].x);
        let bl = stack_rects(WORK, Corner::BottomLeft, &[S, S], g);
        assert_eq!((bl[0].x, bl[0].bottom()), (12, 1028));
        assert!(bl[1].y < bl[0].y);
        let tr = stack_rects(WORK, Corner::TopRight, &[S, S], g);
        assert_eq!((tr[0].right(), tr[0].y), (1908, 12));
        assert_eq!(tr[1].y, 12 + 270 + 12);
        let tl = stack_rects(WORK, Corner::TopLeft, &[S, S], g);
        assert_eq!((tl[0].x, tl[0].y), (12, 12));
        assert!(tl[1].y > tl[0].y);
        for v in [&br, &bl, &tr, &tl] {
            assert!(no_overlaps(v));
            assert!(v.iter().all(|r| WORK.contains_rect(r)));
        }
    }

    #[test]
    fn full_column_starts_a_new_one_toward_the_centre() {
        // 1040 high: three 270-high windows fit (3 * 282 = 846), the fourth starts column two
        let r = stack_rects(WORK, Corner::BottomRight, &[S, S, S, S], 12);
        assert_eq!(r[2].x, r[0].x);
        assert_eq!(r[3].x, r[0].x - 480 - 12);
        assert_eq!(r[3].bottom(), 1028);
        let l = stack_rects(WORK, Corner::TopLeft, &[S, S, S, S], 12);
        assert_eq!(l[3].x, 12 + 480 + 12);
        assert_eq!(l[3].y, 12);
        // a wide window widens its column, so the next column clears it
        let m = stack_rects(WORK, Corner::BottomRight, &[(640, 360), S, S, S], 12);
        assert!(no_overlaps(&m), "{m:?}");
    }

    #[test]
    fn closing_a_window_closes_its_gap_and_keeps_the_order() {
        let sizes = [S, (320, 427), S];
        let before = stack_rects(WORK, Corner::BottomRight, &sizes, 12);
        // the middle one (a doorbell) closes: the third slides down into its place
        let after = stack_rects(WORK, Corner::BottomRight, &[sizes[0], sizes[2]], 12);
        assert_eq!(after[0], before[0]);
        assert_eq!(after[1].bottom(), before[1].bottom());
        assert!(after[1].y > before[2].y);
        // reopening appends it at the end of the stack, at its normal size
        let reopened = stack_rects(WORK, Corner::BottomRight, &[sizes[0], sizes[2], (320, 427)], 12);
        assert_eq!(reopened[1], after[1]);
        assert_eq!(reopened[2].bottom(), after[1].y - 12);
    }

    #[test]
    fn resized_windows_restack_and_monitors_offset() {
        let r = stack_rects(WORK, Corner::BottomRight, &[(800, 450), S], 12);
        assert_eq!(r[1].bottom(), r[0].y - 12);
        assert_eq!(r[1].right(), r[0].right());
        let left = Rect::new(-1920, 0, 1920, 1040);
        let r = stack_rects(left, Corner::BottomRight, &[S], 12);
        assert_eq!(r[0].right(), -12);
        // a window too big for the screen is clamped
        let r = stack_rects(Rect::new(0, 0, 800, 600), Corner::TopLeft, &[(3000, 2000)], 10);
        assert!(Rect::new(0, 0, 800, 600).contains_rect(&r[0]));
    }

    #[test]
    fn moves_and_resizes_are_told_apart() {
        let a = Rect::new(100, 100, 480, 270);
        assert_eq!(classify_move(a, a, 2), MoveOutcome::Unchanged);
        assert_eq!(classify_move(a, Rect::new(300, 50, 480, 270), 2), MoveOutcome::DraggedOut);
        assert_eq!(classify_move(a, Rect::new(60, 80, 520, 292), 2), MoveOutcome::Resized);
        // dragged to a monitor with other scaling: Windows made it larger, not the user
        let b = Rect::new(2000, 80, 720, 405);
        assert_eq!(classify_move(drag_start(a, b, false), b, 2), MoveOutcome::DraggedOut);
        assert_eq!(classify_move(drag_start(a, b, true), b, 2), MoveOutcome::Resized);
    }

    #[test]
    fn alert_limit_counts_only_temporary_windows() {
        // the app passes only alert-opened windows: windows the user opened never count
        let slot = |id, seq| PopupSlot { id, opened_seq: seq, pinned: false, busy: false };
        let temps: Vec<_> = (1..=4).map(|i| slot(i, i)).collect();
        assert_eq!(evict_for_new(&temps), Ok(None));
        let five: Vec<_> = (1..=5).map(|i| slot(i, i)).collect();
        assert_eq!(evict_for_new(&five), Ok(Some(1)));
    }

    #[test]
    fn drop_slot_near_the_stack() {
        let c = Corner::BottomRight;
        let sizes = [S, S];
        let stack = stack_rects(WORK, c, &sizes, 8);
        // the next free slot is above the second window
        let next = stack_rects(WORK, c, &[S, S, S], 8)[2];
        // dropped 30 px left of the next slot: joins at the end
        let near = Rect::new(next.x - 30 - S.0 / 2, next.y, S.0, S.1);
        let (i, slot) = drop_slot(WORK, c, &sizes, 8, near, S, 48).unwrap();
        assert_eq!((i, slot), (2, next));
        // far away: stays where it was dropped
        assert_eq!(drop_slot(WORK, c, &sizes, 8, Rect::new(100, 100, S.0, S.1), S, 48), None);
        // over the first window: takes its place, the others move up
        let over = Rect::new(stack[0].x + 20, stack[0].y + 10, S.0, S.1);
        assert_eq!(drop_slot(WORK, c, &sizes, 8, over, S, 48).map(|s| s.0), Some(0));
        // 60 px left of the next slot: too far
        let far = drop_slot(WORK, c, &sizes, 8, Rect::new(next.x - S.0 - 60, next.y, S.0, S.1), S, 48);
        assert_eq!(far, None);
    }

    #[test]
    fn drop_slot_into_an_empty_stack_is_the_corner() {
        let c = Corner::TopLeft;
        let corner = stack_rects(WORK, c, &[S], 8)[0];
        let near = Rect::new(corner.x + 40, corner.y + 40, S.0, S.1);
        assert_eq!(drop_slot(WORK, c, &[], 8, near, S, 48), Some((0, corner)));
    }

    #[test]
    fn rect_distance_counts_the_gap() {
        let a = Rect::new(0, 0, 100, 100);
        assert_eq!(rect_distance(&a, &Rect::new(50, 50, 10, 10)), 0);
        assert_eq!(rect_distance(&a, &Rect::new(130, 0, 10, 10)), 30);
        assert_eq!(rect_distance(&a, &Rect::new(130, 140, 10, 10)), 50);
    }
}
