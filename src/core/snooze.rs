//! Snoozed alerts: all of them, or those of one camera. Kept in the settings by the clock's time,
//! so that a restart (after an update, say) does not end a snooze early.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// Until the user resumes the alerts.
pub const FOREVER: i64 = i64::MAX;

/// Times are ms of the wall clock.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Snoozes {
    /// All alerts, until then. None: not snoozed.
    pub all: Option<i64>,
    pub cameras: BTreeMap<String, i64>,
}

impl Snoozes {
    pub fn all_active(&self, now: i64) -> bool {
        self.all.map(|t| now < t).unwrap_or(false)
    }

    /// Until when this camera's own snooze lasts.
    pub fn camera(&self, camera: &str, now: i64) -> Option<i64> {
        self.cameras.get(camera).copied().filter(|t| now < *t)
    }

    /// Whether alerts of this camera are held back, by either.
    pub fn active(&self, camera: &str, now: i64) -> bool {
        self.all_active(now) || self.camera(camera, now).is_some()
    }

    pub fn set_camera(&mut self, camera: &str, until: Option<i64>) {
        match until {
            Some(t) => self.cameras.insert(camera.to_string(), t),
            None => self.cameras.remove(camera),
        };
    }

    /// Removes the ones that ran out: whether all alerts are back, and the cameras that are.
    pub fn expire(&mut self, now: i64) -> (bool, Vec<String>) {
        let all = self.all.is_some() && !self.all_active(now);
        if all {
            self.all = None;
        }
        let back: Vec<String> = self.cameras.iter().filter(|(_, t)| now >= **t).map(|(c, _)| c.clone()).collect();
        self.cameras.retain(|_, t| now < *t);
        (all, back)
    }
}

/// "Snoozed 12 min" or "Snoozed".
pub fn left(until: i64, now: i64) -> String {
    if until == FOREVER {
        "Snoozed".into()
    } else {
        format!("Snoozed {} min", (until - now).max(0).div_euclid(60_000) + ((until - now).max(0) % 60_000 > 0) as i64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_camera_or_all() {
        let mut s = Snoozes::default();
        assert!(!s.active("a", 100));
        s.set_camera("a", Some(200));
        s.set_camera("b", Some(FOREVER));
        assert!(s.active("a", 199) && !s.active("a", 200) && s.active("b", 1 << 50) && !s.active("c", 100));
        s.all = Some(300);
        assert!(s.active("c", 299) && !s.active("c", 300));
        // kept over a restart
        let mut s: Snoozes = serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(s.expire(199), (false, vec![]));
        assert_eq!(s.expire(200), (false, vec!["a".to_string()]));
        assert_eq!(s.expire(300), (true, vec![]));
        assert_eq!(s.expire(300), (false, vec![]));
        assert_eq!(s.camera("b", 300), Some(FOREVER));
        s.set_camera("b", None);
        assert_eq!(s, Snoozes::default());
    }

    #[test]
    fn time_left() {
        assert_eq!(left(FOREVER, 0), "Snoozed");
        assert_eq!(left(60_001, 0), "Snoozed 2 min");
        assert_eq!(left(60_000, 0), "Snoozed 1 min");
        assert_eq!(left(0, 5), "Snoozed 0 min");
    }
}
