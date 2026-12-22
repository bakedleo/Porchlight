//! Past detections the console still has: which ones to ask for, which ones the user's alert
//! rules are about, and which ones the alert history has already.

use crate::core::misc::HistoryEntry;
use crate::core::model::{AlertType, ProtectEvent};
use crate::core::rules::{match_rule, Action, Rule};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap, HashSet};

/// A detection from the console, with only the types the rules are about.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

/// Asked again on each look: the console may still add to detections as new as this.
const UNSETTLED_MS: i64 = 15 * 60_000;
/// An event without an end is looked at again for this long.
const OPEN_MS: i64 = 86_400_000;

/// The console's detections Porchlight knows, without gaps from `oldest` to `newest`. Kept in a
/// file, so that the history has them at once and only asks for what is new.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Store {
    /// The console and account they came from.
    pub source: String,
    /// The rules they were picked for.
    pub rules: Vec<Rule>,
    /// Newest first.
    pub items: Vec<PastEvent>,
    /// The console was asked up to this time (0: never).
    pub newest: i64,
    /// Start of the oldest event looked at.
    pub oldest: Option<i64>,
    /// The console has older ones.
    pub more: bool,
}

impl Store {
    /// What to ask for to be up to date again: from this time on. None: everything anew.
    pub fn refresh_from(&self, rules: &[Rule]) -> Option<i64> {
        if self.newest == 0 || self.rules != rules {
            return None;
        }
        let from = self.newest - UNSETTLED_MS;
        let open = self.items.iter().filter(|e| e.end_ms.is_none() && e.start_ms > self.newest - OPEN_MS).map(|e| e.start_ms).min();
        Some(open.unwrap_or(from).min(from))
    }

    /// The answer about the time from `from` (None: anew) up to `to`. `all`: it is complete; if
    /// not, there is a gap before it, and what was known before that is let go.
    pub fn add_new(&mut self, from: Option<i64>, to: i64, events: Vec<PastEvent>, oldest: Option<i64>, all: bool) {
        self.newest = to;
        match from.filter(|_| all) {
            Some(from) => {
                self.items.retain(|e| e.start_ms < from);
                self.oldest = self.oldest.or(oldest);
            }
            None => {
                self.items.clear();
                self.oldest = oldest;
                self.more = !all;
            }
        }
        self.add(events);
    }

    pub fn add_older(&mut self, events: Vec<PastEvent>, oldest: Option<i64>, more: bool) {
        self.oldest = [self.oldest, oldest].into_iter().flatten().min();
        self.more = more;
        self.add(events);
    }

    fn add(&mut self, events: Vec<PastEvent>) {
        let ids: HashSet<&str> = events.iter().map(|e| e.id.as_str()).collect();
        self.items.retain(|e| !ids.contains(e.id.as_str()));
        self.items.extend(events);
        self.items.sort_by_key(|e| std::cmp::Reverse(e.start_ms));
    }

    /// Lets go of detections from before the cameras' oldest recordings.
    pub fn trim(&mut self, begins: &HashMap<String, i64>) {
        self.items.retain(|e| begins.get(&e.camera_id).map(|b| e.end_ms.unwrap_or(e.start_ms) >= *b).unwrap_or(true));
        if let (Some(first), Some(oldest)) = (begins.values().min(), self.oldest) {
            if oldest < *first {
                self.more = false;
            }
        }
    }

    /// Lets go of all but the newest `n`; the others can be asked for again.
    pub fn keep_newest(&mut self, n: usize) {
        if self.items.len() > n {
            self.items.truncate(n);
            self.oldest = self.items.last().map(|e| e.start_ms);
            self.more = true;
        }
    }

    /// As it goes to the file: without what the user cleared.
    pub fn to_json(&self, cleared: i64) -> String {
        let mut s = self.clone();
        if cleared > 0 && s.oldest.map(|o| o <= cleared).unwrap_or(false) {
            s.items.retain(|e| e.start_ms > cleared);
            s.oldest = Some(cleared);
            s.more = true;
        }
        serde_json::to_string(&s).unwrap_or_default()
    }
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

    fn pe(id: &str, start: i64, end: Option<i64>) -> PastEvent {
        PastEvent { id: id.into(), camera_id: "cam".into(), types: vec![Person], start_ms: start, end_ms: end }
    }
    fn ids(s: &Store) -> String {
        s.items.iter().map(|e| e.id.as_str()).collect::<Vec<_>>().join(" ")
    }

    #[test]
    fn store_grows_without_gaps() {
        const M: i64 = 60_000;
        let rules = default_rules();
        let mut s = Store { rules: rules.clone(), ..Default::default() };
        assert_eq!(s.refresh_from(&rules), None);
        s.add_new(None, 1000 * M, vec![pe("c", 995 * M, None), pe("b", 900 * M, Some(901 * M))], Some(890 * M), false);
        assert_eq!((ids(&s).as_str(), s.more, s.oldest), ("c b", true, Some(890 * M)));
        // "c" had not ended: it is asked about again
        assert_eq!(s.refresh_from(&rules), Some(985 * M));
        s.add_new(Some(985 * M), 1100 * M, vec![pe("d", 1050 * M, Some(1051 * M)), pe("c", 995 * M, Some(996 * M))], Some(995 * M), true);
        assert_eq!((ids(&s).as_str(), s.more, s.oldest), ("d c b", true, Some(890 * M)));
        assert_eq!(s.items[1].end_ms, Some(996 * M));
        assert_eq!(s.refresh_from(&rules), Some(1085 * M));
        s.add_new(Some(1085 * M), 1200 * M, vec![], None, true);
        assert_eq!((ids(&s).as_str(), s.oldest), ("d c b", Some(890 * M)));
        // the last page before the ones there comes again at its edge
        s.add_older(vec![pe("b", 900 * M, Some(901 * M)), pe("a", 800 * M, None)], Some(790 * M), false);
        assert_eq!((ids(&s).as_str(), s.more, s.oldest), ("d c b a", false, Some(790 * M)));
        // other rules: anew
        assert_eq!(s.refresh_from(&rules[..1]), None);
        // away for so long that not all of the time since could be had
        s.add_new(Some(1185 * M), 9000 * M, vec![pe("z", 8000 * M, None)], Some(7000 * M), false);
        assert_eq!((ids(&s).as_str(), s.more, s.oldest), ("z", true, Some(7000 * M)));
    }

    #[test]
    fn store_keeps_the_newest() {
        let mut s = Store::default();
        s.add_new(None, 500, vec![pe("c", 300, None), pe("b", 200, None), pe("a", 100, None)], Some(90), true);
        s.keep_newest(3);
        assert_eq!((ids(&s).as_str(), s.oldest, s.more), ("c b a", Some(90), false));
        s.keep_newest(2);
        assert_eq!((ids(&s).as_str(), s.oldest, s.more), ("c b", Some(200), true));
    }

    #[test]
    fn store_lets_go() {
        let mut s = Store::default();
        s.add_new(None, 500, vec![pe("c", 300, Some(310)), pe("b", 200, Some(260)), pe("a", 100, Some(110))], Some(90), false);
        let back: Store = serde_json::from_str(&s.to_json(0)).unwrap();
        assert_eq!(back, s);
        let back: Store = serde_json::from_str(&s.to_json(250)).unwrap();
        assert_eq!((ids(&back).as_str(), back.oldest, back.more), ("c", Some(250), true));
        s.trim(&[("cam".to_string(), 80)].into());
        assert_eq!((ids(&s).as_str(), s.more), ("c b a", true));
        s.trim(&[("cam".to_string(), 250)].into());
        assert_eq!((ids(&s).as_str(), s.more), ("c b", false));
        s.trim(&[("other".to_string(), 9999)].into());
        assert_eq!(ids(&s), "c b");
    }
}
