//! Event engine: turns Protect event adds/updates into per-camera alert start / update / end.
//!
//! Protect sends one event per detection (a Person and a Vehicle on the same camera are two
//! events). The engine keeps the open events per camera and raises one alert per camera while
//! any of its events is open. Which types make an alert is up to the rules: `AlertRuns` keeps,
//! per camera, the types an alert was raised for, so that plain motion does not hold it open.

use crate::core::model::{AlertType, ProtectEvent};
use std::collections::{BTreeSet, HashMap, HashSet};

#[derive(Debug, Clone, PartialEq)]
pub enum AlertChange {
    /// First open event on a quiet camera.
    Started { camera: String, types: BTreeSet<AlertType> },
    /// More types seen, or another event opened, while the camera is active. `types` are those
    /// of the open events.
    Updated { camera: String, types: BTreeSet<AlertType> },
    /// An event ended and took the last of a type with it; other events (`types`) are still open.
    Narrowed { camera: String, types: BTreeSet<AlertType> },
    /// The last open event on the camera ended.
    Ended { camera: String },
    /// A doorbell ring. Rings are instant: they are not tracked as open events.
    Ring { camera: String },
}

#[derive(Debug)]
struct Tracked {
    camera: Option<String>,
    types: BTreeSet<AlertType>,
    opened_ms: i64,
    ended: bool,
}

#[derive(Debug, Default)]
struct CamState {
    open: HashSet<String>,
    types: BTreeSet<AlertType>,
}

#[derive(Debug, Default)]
pub struct EventEngine {
    events: HashMap<String, Tracked>,
    cams: HashMap<String, CamState>,
    rings_seen: HashSet<String>,
}

impl EventEngine {
    pub fn new() -> Self {
        Self::default()
    }

    /// True while the camera has at least one open event.
    pub fn is_active(&self, camera: &str) -> bool {
        self.cams.get(camera).map(|c| !c.open.is_empty()).unwrap_or(false)
    }

    pub fn active_types(&self, camera: &str) -> BTreeSet<AlertType> {
        self.cams.get(camera).map(|c| c.types.clone()).unwrap_or_default()
    }

    /// Feeds one add or update. `now_ms` is wall-clock time in ms (used for the safety cap).
    pub fn apply(&mut self, ev: &ProtectEvent, now_ms: i64) -> Vec<AlertChange> {
        let mut out = Vec::new();
        if ev.id.is_empty() {
            return out;
        }

        // Rings: one Ring change per event id, never tracked as open.
        let known_types = self.events.get(&ev.id).map(|t| t.types.contains(&AlertType::DoorbellRing));
        if ev.is_ring() || known_types == Some(true) {
            if let Some(cam) = ev.camera_id.clone().or_else(|| self.events.get(&ev.id).and_then(|t| t.camera.clone())) {
                if self.rings_seen.insert(ev.id.clone()) {
                    out.push(AlertChange::Ring { camera: cam });
                }
            }
            if self.rings_seen.len() > 500 {
                self.rings_seen.clear();
                self.rings_seen.insert(ev.id.clone());
            }
            return out;
        }

        let is_new = !self.events.contains_key(&ev.id);
        if is_new {
            // An update for an event we never saw: only usable if it names camera and types.
            if ev.camera_id.is_none() || (ev.types.is_empty() && ev.kind.is_none()) {
                return out;
            }
            if ev.end_ms.is_some() && ev.start_ms.is_none() {
                return out; // end of an event from before we connected
            }
        }
        let t = self.events.entry(ev.id.clone()).or_insert_with(|| Tracked {
            camera: None,
            types: BTreeSet::new(),
            opened_ms: now_ms,
            ended: false,
        });
        if t.ended {
            // Late updates (thumbnails, scores) after the end: ignore.
            return out;
        }
        if t.camera.is_none() {
            t.camera = ev.camera_id.clone();
        }
        let mut grew = false;
        for ty in &ev.types {
            grew |= t.types.insert(*ty);
        }
        let Some(cam) = t.camera.clone() else { return out };
        let ends = ev.end_ms.is_some();
        let event_types = t.types.clone();
        if ends {
            t.ended = true;
        }

        let cs = self.cams.entry(cam.clone()).or_default();
        let was_active = !cs.open.is_empty();
        let mut cam_grew = false;
        for ty in &event_types {
            cam_grew |= cs.types.insert(*ty);
        }
        if is_new {
            cs.open.insert(ev.id.clone());
        }
        if !was_active && is_new {
            out.push(AlertChange::Started { camera: cam.clone(), types: cs.types.clone() });
        } else if was_active && (cam_grew || (grew && is_new)) {
            out.push(AlertChange::Updated { camera: cam.clone(), types: cs.types.clone() });
        }
        if ends {
            cs.open.remove(&ev.id);
            if cs.open.is_empty() {
                cs.types.clear();
                out.push(AlertChange::Ended { camera: cam });
            } else {
                let left: BTreeSet<AlertType> = cs.open.iter().filter_map(|id| self.events.get(id)).flat_map(|t| t.types.iter().copied()).collect();
                if left != cs.types {
                    cs.types = left.clone();
                    out.push(AlertChange::Narrowed { camera: cam, types: left });
                }
            }
        }
        self.gc();
        out
    }

    /// Ends events open for longer than `max_ms` (Protect never sent their end).
    pub fn expire(&mut self, now_ms: i64, max_ms: i64) -> Vec<AlertChange> {
        let stale: Vec<String> = self
            .events
            .iter()
            .filter(|(_, t)| !t.ended && now_ms - t.opened_ms > max_ms)
            .map(|(id, _)| id.clone())
            .collect();
        let mut out = Vec::new();
        for id in stale {
            let ev = ProtectEvent { id, end_ms: Some(now_ms), ..Default::default() };
            out.extend(self.apply(&ev, now_ms));
        }
        out
    }

    /// Ends every open alert (used when the connection drops and is re-established).
    pub fn reset(&mut self) -> Vec<AlertChange> {
        let mut out = Vec::new();
        for (cam, cs) in self.cams.iter_mut() {
            if !cs.open.is_empty() {
                cs.open.clear();
                cs.types.clear();
                out.push(AlertChange::Ended { camera: cam.clone() });
            }
        }
        self.events.clear();
        out
    }

    fn gc(&mut self) {
        if self.events.len() > 2000 {
            self.events.retain(|_, t| !t.ended);
        }
    }
}

/// What is left of a camera's alert after some of its events ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Left {
    /// No alert was raised in this run: nothing to do.
    Nothing,
    /// Something the alert was raised for is still there.
    Going,
    /// What the alert was raised for is gone (other events may still be open).
    Over,
}

/// Per camera, the types an alert was raised for since the alert began.
#[derive(Debug, Default)]
pub struct AlertRuns {
    runs: HashMap<String, BTreeSet<AlertType>>,
}

impl AlertRuns {
    /// An alert was raised (shown or only written to the history) for `types`.
    /// True when it is a new alert, false when it adds to a running one.
    pub fn raise(&mut self, camera: &str, types: &[AlertType]) -> bool {
        let first = !self.runs.contains_key(camera);
        self.runs.entry(camera.to_string()).or_default().extend(types);
        first
    }

    /// An alert of this camera is running.
    pub fn is_running(&self, camera: &str) -> bool {
        self.runs.contains_key(camera)
    }

    /// Events ended; `open` are the types still there.
    pub fn narrow(&mut self, camera: &str, open: &BTreeSet<AlertType>) -> Left {
        let Some(run) = self.runs.get(camera) else { return Left::Nothing };
        if run.is_disjoint(open) {
            self.runs.remove(camera);
            Left::Over
        } else {
            Left::Going
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AlertType::*;

    fn add(id: &str, cam: &str, types: &[AlertType], start: i64) -> ProtectEvent {
        ProtectEvent {
            id: id.into(),
            camera_id: Some(cam.into()),
            kind: Some("smartDetectZone".into()),
            types: types.to_vec(),
            start_ms: Some(start),
            end_ms: None,
        }
    }
    fn end(id: &str, at: i64) -> ProtectEvent {
        ProtectEvent { id: id.into(), end_ms: Some(at), ..Default::default() }
    }
    fn set(t: &[AlertType]) -> BTreeSet<AlertType> {
        t.iter().copied().collect()
    }

    #[test]
    fn start_and_end() {
        let mut e = EventEngine::new();
        let c = e.apply(&add("e1", "cam", &[Person], 1), 1);
        assert_eq!(c, vec![AlertChange::Started { camera: "cam".into(), types: set(&[Person]) }]);
        assert!(e.is_active("cam"));
        let c = e.apply(&end("e1", 5), 5);
        assert_eq!(c, vec![AlertChange::Ended { camera: "cam".into() }]);
        assert!(!e.is_active("cam"));
    }

    #[test]
    fn overlapping_types_merge_into_one_alert() {
        let mut e = EventEngine::new();
        e.apply(&add("e1", "cam", &[Person], 1), 1);
        let c = e.apply(&add("e2", "cam", &[Vehicle], 2), 2);
        assert_eq!(c, vec![AlertChange::Updated { camera: "cam".into(), types: set(&[Person, Vehicle]) }]);
        // first ends: camera still active, no Ended
        assert_eq!(e.apply(&end("e1", 3), 3), vec![AlertChange::Narrowed { camera: "cam".into(), types: set(&[Vehicle]) }]);
        assert_eq!(e.apply(&end("e2", 4), 4), vec![AlertChange::Ended { camera: "cam".into() }]);
    }

    #[test]
    fn update_adds_types_to_running_event() {
        let mut e = EventEngine::new();
        e.apply(&add("e1", "cam", &[Motion], 1), 1);
        let upd = ProtectEvent { id: "e1".into(), types: vec![Person], ..Default::default() };
        assert_eq!(
            e.apply(&upd, 2),
            vec![AlertChange::Updated { camera: "cam".into(), types: set(&[Motion, Person]) }]
        );
        // same update again: no change
        assert!(e.apply(&upd, 3).is_empty());
    }

    #[test]
    fn short_event_with_end_in_add() {
        let mut e = EventEngine::new();
        let mut ev = add("e1", "cam", &[Animal], 1);
        ev.end_ms = Some(2);
        let c = e.apply(&ev, 2);
        assert_eq!(
            c,
            vec![
                AlertChange::Started { camera: "cam".into(), types: set(&[Animal]) },
                AlertChange::Ended { camera: "cam".into() }
            ]
        );
    }

    #[test]
    fn unknown_end_is_ignored_and_late_updates_ignored() {
        let mut e = EventEngine::new();
        assert!(e.apply(&end("old", 1), 1).is_empty());
        e.apply(&add("e1", "cam", &[Person], 1), 1);
        e.apply(&end("e1", 2), 2);
        let late = ProtectEvent { id: "e1".into(), types: vec![Vehicle], ..Default::default() };
        assert!(e.apply(&late, 3).is_empty());
    }

    #[test]
    fn rings_fire_once_per_event() {
        let mut e = EventEngine::new();
        let ring = ProtectEvent {
            id: "r1".into(),
            camera_id: Some("door".into()),
            kind: Some("ring".into()),
            types: vec![DoorbellRing],
            start_ms: Some(1),
            end_ms: None,
        };
        assert_eq!(e.apply(&ring, 1), vec![AlertChange::Ring { camera: "door".into() }]);
        assert!(e.apply(&ring, 2).is_empty());
        let mut ended = ring.clone();
        ended.end_ms = Some(3);
        assert!(e.apply(&ended, 3).is_empty());
        assert!(!e.is_active("door"));
    }

    #[test]
    fn plain_motion_does_not_hold_a_person_alert() {
        let mut e = EventEngine::new();
        let mut runs = AlertRuns::default();
        let motion = |id: &str, at| ProtectEvent { kind: Some("motion".into()), ..add(id, "cam", &[Motion], at) };
        // motion alone matches no rule; then a person comes: a new alert, though the camera was active
        e.apply(&motion("m1", 1), 1);
        assert_eq!(e.apply(&add("p1", "cam", &[Person], 2), 2), vec![AlertChange::Updated { camera: "cam".into(), types: set(&[Motion, Person]) }]);
        assert!(runs.raise("cam", &[Person]));
        // a second person event adds to it, and one of the two ending changes nothing
        e.apply(&add("p2", "cam", &[Person], 3), 3);
        assert!(!runs.raise("cam", &[Person]));
        assert!(e.apply(&end("p1", 4), 4).is_empty());
        // the last person leaves while motion goes on: the alert is over
        assert_eq!(e.apply(&end("p2", 5), 5), vec![AlertChange::Narrowed { camera: "cam".into(), types: set(&[Motion]) }]);
        assert_eq!(runs.narrow("cam", &set(&[Motion])), Left::Over);
        // more motion does not bring the person back
        assert_eq!(e.apply(&motion("m2", 6), 6), vec![AlertChange::Updated { camera: "cam".into(), types: set(&[Motion]) }]);
        // the next person is a new alert
        e.apply(&add("p3", "cam", &[Person], 7), 7);
        assert!(runs.raise("cam", &[Person]));
    }

    #[test]
    fn runs_end_when_their_types_are_gone() {
        let mut runs = AlertRuns::default();
        assert_eq!(runs.narrow("cam", &set(&[Motion])), Left::Nothing);
        runs.raise("cam", &[Person]);
        runs.raise("cam", &[Person, Vehicle]);
        assert_eq!(runs.narrow("cam", &set(&[Vehicle, Motion])), Left::Going);
        assert_eq!(runs.narrow("cam", &set(&[])), Left::Over);
        assert_eq!(runs.narrow("cam", &set(&[])), Left::Nothing);
    }

    #[test]
    fn expire_and_reset() {
        let mut e = EventEngine::new();
        e.apply(&add("e1", "a", &[Person], 0), 0);
        e.apply(&add("e2", "b", &[Person], 100_000), 100_000);
        let c = e.expire(130_000, 120_000);
        assert_eq!(c, vec![AlertChange::Ended { camera: "a".into() }]);
        let c = e.reset();
        assert_eq!(c, vec![AlertChange::Ended { camera: "b".into() }]);
        assert!(!e.is_active("b"));
    }

    #[test]
    fn new_alert_after_quiet_starts_fresh_types() {
        let mut e = EventEngine::new();
        e.apply(&add("e1", "cam", &[Person], 1), 1);
        e.apply(&end("e1", 2), 2);
        let c = e.apply(&add("e2", "cam", &[Animal], 3), 3);
        assert_eq!(c, vec![AlertChange::Started { camera: "cam".into(), types: set(&[Animal]) }]);
    }
}
