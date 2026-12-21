//! Past detections the console still has: which ones to ask for, which ones the user's alert
//! rules are about, and which ones the alert history has already.

use crate::core::misc::HistoryEntry;
use crate::core::model::{AlertType, ProtectEvent};
use crate::core::rules::{match_rule, Action, Rule};
use std::collections::BTreeSet;

/// A detection from the console, with only the types the rules are about.
#[derive(Debug, Clone, PartialEq)]
pub struct PastEvent {
    pub id: String,
    pub camera_id: String,
    pub types: Vec<AlertType>,
    pub start_ms: i64,
    pub end_ms: Option<i64>,
}

/// The alert types any rule alerts for.
pub fn rule_types(rules: &[Rule]) -> BTreeSet<AlertType> {
    rules.iter().filter(|r| r.enabled && r.action != Action::Ignore).flat_map(|r| r.types.iter().copied()).collect()
}

/// Protect's event kinds that can carry these types. (Protect must always be told the kinds:
/// without them its paging goes wrong.)
pub fn kinds_for(types: &BTreeSet<AlertType>) -> Vec<&'static str> {
    use AlertType::*;
    let any = |set: &[AlertType]| set.iter().any(|t| types.contains(t));
    let mut out = vec![];
    if any(&[Motion]) {
        out.push("motion");
    }
    if any(&[DoorbellRing]) {
        out.push("ring");
    }
    let things = any(&[Person, Vehicle, Animal, Package, LicensePlate, Face]);
    if things {
        out.push("smartDetectZone");
    }
    if things || any(&[LineCrossing]) {
        out.push("smartDetectLine");
    }
    if any(&[Smoke, CoAlarm, Siren, GlassBreak, BabyCry, Bark, CarHorn, Speech]) {
        out.push("smartAudioDetect");
    }
    out
}

/// The event as the history shows it, or None when the rules are not about it. Schedules do not
/// count (the history is for looking back), except that an "ignore" rule in force then does.
/// `weekday` 0 = Monday and `minute` of the day are the event's.
pub fn wanted(rules: &[Rule], e: ProtectEvent, weekday: u8, minute: u16) -> Option<PastEvent> {
    let (camera_id, start_ms) = (e.camera_id?, e.start_ms?);
    let types: Vec<AlertType> = e
        .types
        .iter()
        .copied()
        .filter(|t| rules.iter().any(|r| r.enabled && r.action != Action::Ignore && r.covers_camera(&camera_id) && r.types.contains(t)))
        .collect();
    if types.is_empty() {
        return None;
    }
    let all = e.types.iter().copied().collect();
    if match_rule(rules, &camera_id, &all, weekday, minute).map(|(_, r)| r.action == Action::Ignore).unwrap_or(false) {
        return None;
    }
    Some(PastEvent { id: e.id, camera_id, types, start_ms, end_ms: e.end_ms.filter(|x| *x >= start_ms) })
}

/// Porchlight's own line may be a little off the console's times (the clocks differ, and the
/// news takes a moment).
const SLACK_MS: i64 = 10_000;

/// Whether the history has a line of its own for this detection.
pub fn covered(e: &PastEvent, own: &HistoryEntry) -> bool {
    let ring = |t: &[AlertType]| t == [AlertType::DoorbellRing];
    e.camera_id == own.camera_id
        && ring(&e.types) == ring(&own.types)
        && e.start_ms <= own.end_ms.unwrap_or(own.when_ms) + SLACK_MS
        && e.end_ms.unwrap_or(e.start_ms) >= own.when_ms - SLACK_MS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::rules::default_rules;
    use AlertType::*;

    fn ev(kind: &str, types: &[AlertType], start: i64, end: Option<i64>) -> ProtectEvent {
        ProtectEvent { id: "e".into(), camera_id: Some("cam".into()), kind: Some(kind.into()), types: types.to_vec(), start_ms: Some(start), end_ms: end }
    }

    #[test]
    fn kinds() {
        assert_eq!(kinds_for(&rule_types(&default_rules())), ["ring", "smartDetectZone", "smartDetectLine"]);
        assert_eq!(kinds_for(&[Bark].into()), ["smartAudioDetect"]);
        assert_eq!(kinds_for(&[LineCrossing, Motion].into()), ["motion", "smartDetectLine"]);
        assert!(kinds_for(&BTreeSet::new()).is_empty());
        let mut off = default_rules();
        off[0].enabled = false;
        off[1].action = Action::Ignore;
        assert!(rule_types(&off).is_empty());
    }

    #[test]
    fn only_what_the_rules_are_about() {
        let mut rules = default_rules();
        let w = |rules: &[Rule], e| wanted(rules, e, 0, 600).map(|p| p.types);
        assert_eq!(w(&rules, ev("smartDetectZone", &[Person, Package], 5, Some(9))), Some(vec![Person]));
        assert_eq!(w(&rules, ev("smartDetectZone", &[Package], 5, None)), None);
        assert_eq!(w(&rules, ProtectEvent { camera_id: None, ..ev("ring", &[DoorbellRing], 5, None) }), None);
        // another camera's rule
        rules[1].cameras = vec!["other".into()];
        assert_eq!(w(&rules, ev("smartDetectZone", &[Person], 5, None)), None);
        // out of its schedule still counts
        rules = default_rules();
        rules[1].schedule = vec![crate::core::rules::ScheduleWindow { days: 0b10, start_min: 0, end_min: 60 }];
        assert_eq!(w(&rules, ev("smartDetectZone", &[Person], 5, None)), Some(vec![Person]));
        // an ignore rule before it, for ten to eleven
        let mut ignore = Rule::new("quiet cat", &[Animal], Action::Ignore);
        ignore.schedule = vec![crate::core::rules::ScheduleWindow { days: 0x7f, start_min: 600, end_min: 660 }];
        rules.insert(0, ignore);
        let cat = || ev("smartDetectZone", &[Animal], 5, None);
        assert_eq!(wanted(&rules, cat(), 0, 610), None);
        assert!(wanted(&rules, cat(), 0, 700).is_some());
    }

    #[test]
    fn no_line_twice() {
        let own = |types: &[AlertType], when, end| HistoryEntry { when_ms: when, camera_id: "cam".into(), camera_name: String::new(), types: types.to_vec(), outcome: "Window".into(), end_ms: end, thumbnail: None };
        let past = |types: &[AlertType], start, end| PastEvent { id: "e".into(), camera_id: "cam".into(), types: types.to_vec(), start_ms: start, end_ms: end };
        let alert = own(&[Person], 100_000, Some(130_000));
        assert!(covered(&past(&[Person], 98_000, Some(120_000)), &alert));
        assert!(covered(&past(&[Vehicle], 125_000, Some(128_000)), &alert), "joined the running alert");
        assert!(covered(&past(&[Person], 40_000, Some(140_000)), &alert), "Porchlight started during it");
        assert!(!covered(&past(&[Person], 150_000, Some(160_000)), &alert));
        assert!(!covered(&past(&[Person], 60_000, Some(80_000)), &alert));
        assert!(!covered(&past(&[DoorbellRing], 110_000, None), &alert), "a ring has its own line");
        assert!(covered(&past(&[DoorbellRing], 101_000, None), &own(&[DoorbellRing], 100_000, None)));
        assert!(!covered(&PastEvent { camera_id: "b".into(), ..past(&[Person], 100_000, None) }, &alert));
    }
}
