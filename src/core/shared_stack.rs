//! The popup stack shared with other apps: what a stacked window tells the others, and the order
//! of the windows. The rules are in docs/popup-stack.md; the positions come from `stack_rects`.

use super::placement::Corner;

pub const VERSION: u64 = 1;
/// How far apart order numbers normally are, so that others fit in between.
pub const STEP: u64 = 1 << 20;

/// What a stacked window publishes, next to the version. No value is ever 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Values {
    pub order: u64,
    /// See `corner_value`.
    pub corner: u64,
    /// See `monitor_value`.
    pub monitor: u64,
    /// See `size_value`.
    pub size: u64,
}

/// A window in the stack, of this app or another.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub hwnd: u64,
    pub order: u64,
    pub size: (i32, i32),
}

pub fn corner_value(c: Corner) -> u64 {
    match c {
        Corner::TopLeft => 1,
        Corner::TopRight => 2,
        Corner::BottomLeft => 3,
        Corner::BottomRight => 4,
    }
}

/// A monitor by the top left of its full area. The top bits are flipped, so 0,0 is not 0.
pub fn monitor_value(left: i32, top: i32) -> u64 {
    pack(left as u32 ^ 0x8000_0000, top as u32 ^ 0x8000_0000)
}

pub fn size_value((w, h): (i32, i32)) -> u64 {
    pack(w.max(1) as u32, h.max(1) as u32)
}

/// Width and height again. Absurdly big ones become the biggest there is; the layout clamps them.
pub fn size_of(value: u64) -> (i32, i32) {
    let side = |v: u64| (v & 0xffff_ffff).min(i32::MAX as u64) as i32;
    (side(value >> 32), side(value))
}

fn pack(high: u32, low: u32) -> u64 {
    (high as u64) << 32 | low as u64
}

/// The values read from another app's window (0 = missing). None: not a window to count.
/// `monitors`: the `monitor_value` of each one connected now.
pub fn valid(version: u64, v: Values, monitors: &[u64]) -> Option<Values> {
    let (w, h) = size_of(v.size);
    (version != 0 && v.order != 0 && (1..=4).contains(&v.corner) && monitors.contains(&v.monitor) && w > 0 && h > 0).then_some(v)
}

/// Puts the windows in stack order: by order number, then by window handle.
pub fn sort(members: &mut [Member]) {
    members.sort_by_key(|m| (m.order, m.hwnd));
}

/// The gap between windows (and to the screen edges) while other apps are in the stack.
pub fn shared_gap(dpi: u32) -> i32 {
    (12 * dpi / 96) as i32
}

/// How close (px) a dropped window must be to a place in the stack to join.
pub fn drop_reach(dpi: u32) -> i32 {
    (48 * dpi / 96) as i32
}

/// `size` made to fit in `max`, keeping its shape.
pub fn limit_size((w, h): (i32, i32), max: (i32, i32)) -> (i32, i32) {
    let (w, h, mw, mh) = (w.max(1) as i64, h.max(1) as i64, max.0.max(1) as i64, max.1.max(1) as i64);
    let (w, h) = if w <= mw && h <= mh {
        (w, h)
    } else if w * mh >= h * mw {
        (mw, (h * mw / w).max(1))
    } else {
        ((w * mh / h).max(1), mh)
    };
    (w as i32, h as i32)
}

/// The order number of a window that joins at the end. `tick` is GetTickCount64, `orders` those
/// of the windows in the stack (without the joining one).
pub fn join_order(orders: &[u64], tick: u64) -> u64 {
    let after = orders.iter().max().map(|o| o.saturating_add(STEP)).unwrap_or(0);
    tick.saturating_mul(STEP).max(after).max(1)
}

/// The order number of a window dropped at `pos` among windows with `orders` (sorted): between
/// its neighbours, or at the next place where a number is free.
pub fn drop_order(orders: &[u64], pos: usize, tick: u64) -> u64 {
    (pos..orders.len())
        .find_map(|i| match i {
            0 => orders[0].checked_sub(STEP).filter(|&o| o > 0),
            _ => {
                let room = orders[i].saturating_sub(orders[i - 1]);
                (room >= 2).then(|| orders[i - 1] + room / 2)
            }
        })
        .unwrap_or_else(|| join_order(orders, tick))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::placement::{drop_slot, stack_rects, Rect};

    #[test]
    fn monitors_as_in_the_spec() {
        assert_eq!(monitor_value(0, 0), 0x8000_0000_8000_0000);
        assert_eq!(monitor_value(-2560, 0), 0x7FFF_F600_8000_0000);
        assert_ne!(monitor_value(0, -1080), monitor_value(-1080, 0));
    }

    #[test]
    fn sizes_and_corners() {
        assert_eq!(size_value((480, 270)), 480 << 32 | 270);
        assert_eq!(size_of(size_value((480, 270))), (480, 270));
        assert_ne!(size_value((0, 0)), 0);
        assert_eq!(size_of(u64::MAX), (i32::MAX, i32::MAX));
        assert_eq!(Corner::ALL.map(corner_value), [1, 2, 3, 4]);
    }

    #[test]
    fn what_counts_as_a_stacked_window() {
        let here = monitor_value(0, 0);
        let ok = Values { order: 5, corner: 4, monitor: here, size: size_value((480, 270)) };
        let mons = [monitor_value(-1920, 0), here];
        assert_eq!(valid(1, ok, &mons), Some(ok));
        assert_eq!(valid(7, ok, &mons), Some(ok)); // later versions only add
        assert_eq!(valid(0, ok, &mons), None);
        assert_eq!(valid(1, Values { order: 0, ..ok }, &mons), None);
        assert_eq!(valid(1, Values { corner: 0, ..ok }, &mons), None);
        assert_eq!(valid(1, Values { corner: 5, ..ok }, &mons), None);
        assert_eq!(valid(1, Values { monitor: 0, ..ok }, &mons), None);
        assert_eq!(valid(1, Values { monitor: monitor_value(1920, 0), ..ok }, &mons), None);
        assert_eq!(valid(1, Values { size: 480 << 32, ..ok }, &mons), None);
        assert_eq!(valid(1, Values { size: 270, ..ok }, &mons), None);
        assert!(valid(1, Values { size: u64::MAX, ..ok }, &mons).is_some()); // clamped later
    }

    #[test]
    fn sorted_by_order_then_handle() {
        let m = |hwnd, order| Member { hwnd, order, size: (1, 1) };
        let mut v = [m(0xffff_ffff_0000_0001, 7), m(9, 8), m(3, 7), m(5, 2)];
        sort(&mut v);
        assert_eq!(v.map(|m| m.hwnd), [5, 3, 0xffff_ffff_0000_0001, 9]);
    }

    #[test]
    fn joining_goes_to_the_end() {
        assert_eq!(join_order(&[], 1000), 1000 * STEP);
        assert_eq!(join_order(&[400 * STEP, 900 * STEP], 1000), 1000 * STEP);
        // opened in the same millisecond, or the other one is ahead
        assert_eq!(join_order(&[1000 * STEP], 1000), 1001 * STEP);
        assert_eq!(join_order(&[2000 * STEP + 5, 3], 1000), 2001 * STEP + 5);
        assert_ne!(join_order(&[], 0), 0);
        assert_eq!(join_order(&[u64::MAX], 1), u64::MAX);
    }

    #[test]
    fn dropped_between_the_others() {
        let o = [10 * STEP, 20 * STEP, 20 * STEP + 1, 20 * STEP + 4];
        assert_eq!(drop_order(&o, 0, 1000), 9 * STEP);
        assert_eq!(drop_order(&o, 1, 1000), 15 * STEP);
        assert_eq!(drop_order(&o, 3, 1000), 20 * STEP + 2);
        assert_eq!(drop_order(&o, 4, 1000), 1000 * STEP);
        assert_eq!(drop_order(&[], 0, 1000), 1000 * STEP);
        // no number free: the next place that has one
        assert_eq!(drop_order(&o, 2, 1000), 20 * STEP + 2);
        assert_eq!(drop_order(&[5, 5, 6], 1, 1000), 1000 * STEP);
        assert_eq!(drop_order(&[STEP, 3 * STEP], 0, 1000), 2 * STEP);
    }

    #[test]
    fn sizes_are_limited_in_shape() {
        assert_eq!(limit_size((480, 270), (1896, 1008)), (480, 270));
        assert_eq!(limit_size((3792, 1000), (1896, 1008)), (1896, 500));
        assert_eq!(limit_size((1500, 2016), (1896, 1008)), (750, 1008));
        assert_eq!(limit_size((5000, 1), (100, 100)), (100, 1));
    }

    #[test]
    fn gap_and_reach_follow_the_dpi() {
        assert_eq!([96, 110, 120, 144, 168].map(shared_gap), [12, 13, 15, 18, 21]);
        assert_eq!([96, 120, 144].map(drop_reach), [48, 60, 72]);
    }

    /// Two apps, each knowing its own windows and reading the other's, get the same stack.
    #[test]
    fn a_drop_lands_where_the_outline_was() {
        let (work, c, s) = (Rect::new(0, 0, 1920, 1032), Corner::BottomRight, (480, 270));
        let mut all = vec![Member { hwnd: 7, order: 30 * STEP, size: s }, Member { hwnd: 2, order: 10 * STEP, size: s }];
        sort(&mut all);
        let sizes: Vec<_> = all.iter().map(|m| m.size).collect();
        let near = Rect::new(1400, 470, 480, 270);
        let (pos, slot) = drop_slot(work, c, &sizes, 12, near, s, 48).unwrap();
        assert_eq!(pos, 1);
        let order = drop_order(&all.iter().map(|m| m.order).collect::<Vec<_>>(), pos, 99);
        all.push(Member { hwnd: 1, order, size: s });
        sort(&mut all);
        assert_eq!(all.iter().map(|m| m.hwnd).collect::<Vec<_>>(), [2, 1, 7]);
        assert_eq!(stack_rects(work, c, &all.iter().map(|m| m.size).collect::<Vec<_>>(), 12)[1], slot);
    }

    /// The six cases every app checks its copy of `stack_rects` with.
    #[test]
    fn stack_rects_cases_of_the_spec() {
        const S: (i32, i32) = (480, 270);
        let check = |work: (i32, i32, i32, i32), corner, gap, sizes: &[(i32, i32)], want: &[(i32, i32, i32, i32)]| {
            let got: Vec<_> = stack_rects(Rect::new(work.0, work.1, work.2, work.3), corner, sizes, gap).iter().map(|r| (r.x, r.y, r.w, r.h)).collect();
            assert_eq!(got, want);
        };
        let full = (0, 0, 1920, 1032);
        check(full, Corner::BottomRight, 12, &[S, (640, 360)], &[(1428, 750, 480, 270), (1268, 378, 640, 360)]);
        check(full, Corner::TopLeft, 12, &[(640, 360), S, S], &[(12, 12, 640, 360), (12, 384, 480, 270), (12, 666, 480, 270)]);
        check(full, Corner::BottomRight, 12, &[(640, 360), S, S, S], &[(1268, 660, 640, 360), (1428, 378, 480, 270), (1428, 96, 480, 270), (776, 750, 480, 270)]);
        check(full, Corner::TopRight, 12, &[(293, 640), S, S], &[(1615, 12, 293, 640), (1428, 664, 480, 270), (936, 12, 480, 270)]);
        check(
            (-2560, 0, 2560, 1392),
            Corner::BottomLeft,
            18,
            &[(720, 405), (960, 540), (720, 405)],
            &[(-2542, 969, 720, 405), (-2542, 411, 960, 540), (-1564, 969, 720, 405)],
        );
        check(
            (0, 0, 1000, 600),
            Corner::BottomRight,
            12,
            &[S; 5],
            &[(508, 318, 480, 270), (508, 36, 480, 270), (16, 318, 480, 270), (16, 36, 480, 270), (508, 318, 480, 270)],
        );
    }
}
