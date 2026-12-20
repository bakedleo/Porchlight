//! The life of one alert popup: active while Protect reports the event, then a linger countdown.
//! Hover pauses the countdown, pin stops it, a new event on the same camera resets it.
//! All times are milliseconds from any monotonic clock.

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Phase {
    /// The event is still active; `since_ms` is when this run of activity began.
    Active { since_ms: u64 },
    /// The event ended; `remaining_ms` of linger are left (frozen while hovered).
    Lingering { remaining_ms: u64, total_ms: u64 },
}

#[derive(Debug, Clone)]
pub struct PopupLife {
    pub phase: Phase,
    pub pinned: bool,
    pub linger_ms: u64,
    pub max_ms: u64,
    /// When the popup opened (for the max popup time cap).
    pub opened_ms: u64,
    last_tick_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    Keep,
    Close,
}

impl PopupLife {
    pub fn new(now: u64, linger_ms: u64, max_ms: u64, active: bool) -> PopupLife {
        let phase = if active {
            Phase::Active { since_ms: now }
        } else {
            Phase::Lingering { remaining_ms: linger_ms, total_ms: linger_ms }
        };
        PopupLife { phase, pinned: false, linger_ms, max_ms, opened_ms: now, last_tick_ms: now }
    }

    /// A (new) event on this camera started or is still running: back to Active.
    pub fn event_active(&mut self, now: u64) {
        if !matches!(self.phase, Phase::Active { .. }) {
            self.phase = Phase::Active { since_ms: now };
            self.opened_ms = now; // a fresh event gets a fresh max-time allowance
        }
        self.last_tick_ms = now;
    }

    /// Protect reported the end of the camera's events: start the linger countdown.
    pub fn event_ended(&mut self, now: u64) {
        if let Phase::Active { .. } = self.phase {
            self.phase = Phase::Lingering { remaining_ms: self.linger_ms, total_ms: self.linger_ms };
        }
        self.last_tick_ms = now;
    }

    pub fn set_pinned(&mut self, pinned: bool, now: u64) {
        self.pinned = pinned;
        if !pinned {
            if let Phase::Lingering { total_ms, .. } = self.phase {
                // unpinning restarts the linger in full
                self.phase = Phase::Lingering { remaining_ms: self.linger_ms, total_ms };
            }
        }
        self.last_tick_ms = now;
    }

    /// Advances time. Returns Close when the linger ran out (and the popup is not pinned).
    pub fn tick(&mut self, now: u64, hovered: bool) -> Tick {
        let dt = now.saturating_sub(self.last_tick_ms);
        self.last_tick_ms = now;
        if self.pinned {
            return Tick::Keep;
        }
        match self.phase {
            Phase::Active { .. } => {
                if self.max_ms > 0 && now.saturating_sub(self.opened_ms) >= self.max_ms {
                    // event that never reported an end: treat as ended
                    self.phase = Phase::Lingering { remaining_ms: self.linger_ms, total_ms: self.linger_ms };
                }
                Tick::Keep
            }
            Phase::Lingering { remaining_ms, total_ms } => {
                if hovered {
                    return Tick::Keep;
                }
                let left = remaining_ms.saturating_sub(dt);
                self.phase = Phase::Lingering { remaining_ms: left, total_ms };
                if left == 0 {
                    Tick::Close
                } else {
                    Tick::Keep
                }
            }
        }
    }

    /// Footer text: "Event active 0:14", "Closing in 6 s", "Pinned".
    pub fn status_text(&self, now: u64) -> String {
        if self.pinned {
            return "Pinned".into();
        }
        match self.phase {
            Phase::Active { since_ms } => {
                let s = now.saturating_sub(since_ms) / 1000;
                format!("Event active {}:{:02}", s / 60, s % 60)
            }
            Phase::Lingering { remaining_ms, .. } => format!("Closing in {} s", remaining_ms.div_ceil(1000)),
        }
    }

    /// Fraction of linger left, 1.0 while active or pinned.
    pub fn linger_fraction(&self) -> f32 {
        match self.phase {
            Phase::Lingering { remaining_ms, total_ms } if !self.pinned && total_ms > 0 => {
                remaining_ms as f32 / total_ms as f32
            }
            _ => 1.0,
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(self.phase, Phase::Active { .. })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn active_then_linger_then_close() {
        let mut p = PopupLife::new(0, 10_000, 120_000, true);
        assert_eq!(p.tick(5_000, false), Tick::Keep);
        assert_eq!(p.status_text(14_000), "Event active 0:14");
        p.event_ended(20_000);
        assert_eq!(p.tick(25_000, false), Tick::Keep);
        assert_eq!(p.status_text(25_000), "Closing in 5 s");
        assert_eq!(p.tick(30_000, false), Tick::Close);
    }

    #[test]
    fn hover_pauses_countdown() {
        let mut p = PopupLife::new(0, 10_000, 120_000, true);
        p.event_ended(0);
        p.tick(4_000, false);
        for t in (5_000..60_000).step_by(1000) {
            assert_eq!(p.tick(t, true), Tick::Keep);
        }
        assert_eq!(p.status_text(60_000), "Closing in 6 s");
        assert_eq!(p.tick(64_000, false), Tick::Keep);
        assert_eq!(p.tick(65_000, false), Tick::Close);
    }

    #[test]
    fn new_event_resets_linger() {
        let mut p = PopupLife::new(0, 10_000, 120_000, true);
        p.event_ended(1_000);
        p.tick(9_000, false);
        p.event_active(9_000);
        assert!(p.is_active());
        assert_eq!(p.tick(30_000, false), Tick::Keep);
        p.event_ended(30_000);
        assert_eq!(p.tick(39_000, false), Tick::Keep);
        assert_eq!(p.tick(40_000, false), Tick::Close);
    }

    #[test]
    fn pin_stops_and_unpin_restarts() {
        let mut p = PopupLife::new(0, 10_000, 120_000, false);
        p.tick(5_000, false);
        p.set_pinned(true, 5_000);
        assert_eq!(p.tick(500_000, false), Tick::Keep);
        assert_eq!(p.status_text(0), "Pinned");
        p.set_pinned(false, 500_000);
        assert_eq!(p.tick(509_000, false), Tick::Keep);
        assert_eq!(p.tick(510_000, false), Tick::Close);
    }

    #[test]
    fn max_time_cap_starts_linger() {
        let mut p = PopupLife::new(0, 10_000, 120_000, true);
        assert_eq!(p.tick(119_000, false), Tick::Keep);
        assert_eq!(p.tick(120_000, false), Tick::Keep);
        assert!(!p.is_active());
        assert_eq!(p.tick(130_000, false), Tick::Close);
    }

    #[test]
    fn fraction() {
        let mut p = PopupLife::new(0, 10_000, 0, true);
        assert_eq!(p.linger_fraction(), 1.0);
        p.event_ended(0);
        p.tick(2_500, false);
        assert!((p.linger_fraction() - 0.75).abs() < 1e-6);
    }
}
