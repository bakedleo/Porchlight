//! Alert rules: "these cameras + these alert types + this schedule = this action".
//! Rules are checked in order; the first enabled rule that matches wins.

use crate::core::model::AlertType;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Action {
    Popup,
    /// Doorbell call popup with Answer / Ignore.
    Call,
    Toast,
    Ignore,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum StreamQuality {
    Low,
    #[default]
    Medium,
    High,
}

impl StreamQuality {
    pub const ALL: [StreamQuality; 3] = [StreamQuality::Low, StreamQuality::Medium, StreamQuality::High];

    /// Protect's name for it ("low", "medium", "high").
    pub fn key(self) -> &'static str {
        match self {
            StreamQuality::Low => "low",
            StreamQuality::Medium => "medium",
            StreamQuality::High => "high",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            StreamQuality::Low => "Low",
            StreamQuality::Medium => "Medium",
            StreamQuality::High => "High",
        }
    }

    /// The order to try: this quality, then the nearest others (lower first).
    pub fn preference(self) -> [StreamQuality; 3] {
        match self {
            StreamQuality::Low => [StreamQuality::Low, StreamQuality::Medium, StreamQuality::High],
            StreamQuality::Medium => [StreamQuality::Medium, StreamQuality::Low, StreamQuality::High],
            StreamQuality::High => [StreamQuality::High, StreamQuality::Medium, StreamQuality::Low],
        }
    }

    /// The next quality in `available` after this one (Low -> Medium -> High -> Low).
    pub fn next_in(self, available: &[StreamQuality]) -> StreamQuality {
        let i = StreamQuality::ALL.iter().position(|q| *q == self).unwrap_or(0);
        (1..=3).map(|k| StreamQuality::ALL[(i + k) % 3]).find(|q| available.contains(q)).unwrap_or(self)
    }
}

/// A time window on some weekdays. `days` bit 0 = Monday ... bit 6 = Sunday.
/// `end_min` before `start_min` means the window runs past midnight (into the next day).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleWindow {
    pub days: u8,
    pub start_min: u16,
    pub end_min: u16,
}

impl ScheduleWindow {
    /// `weekday` 0 = Monday.
    pub fn contains(&self, weekday: u8, minute: u16) -> bool {
        let day_on = |d: u8| self.days & (1 << (d % 7)) != 0;
        if self.start_min == self.end_min {
            return day_on(weekday); // whole day
        }
        if self.start_min < self.end_min {
            day_on(weekday) && minute >= self.start_min && minute < self.end_min
        } else {
            // overnight: today from start, or yesterday's window running into today
            (day_on(weekday) && minute >= self.start_min) || (day_on((weekday + 6) % 7) && minute < self.end_min)
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_linger() -> u32 {
    10
}
fn default_max() -> u32 {
    120
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Rule {
    pub name: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Camera ids; empty = all cameras.
    #[serde(default)]
    pub cameras: Vec<String>,
    pub types: Vec<AlertType>,
    pub action: Action,
    #[serde(default = "default_linger")]
    pub linger_s: u32,
    #[serde(default = "default_max")]
    pub max_s: u32,
    /// Empty = always.
    #[serde(default)]
    pub schedule: Vec<ScheduleWindow>,
    #[serde(default)]
    pub cooldown_s: u32,
    #[serde(default)]
    pub start_unmuted: bool,
    /// Optional sound played when the popup opens (path to .wav/.mp3).
    #[serde(default)]
    pub chime: Option<String>,
}

impl Rule {
    pub fn new(name: &str, types: &[AlertType], action: Action) -> Rule {
        Rule {
            name: name.into(),
            enabled: true,
            cameras: vec![],
            types: types.to_vec(),
            action,
            linger_s: 10,
            max_s: 120,
            schedule: vec![],
            cooldown_s: 0,
            start_unmuted: false,
            chime: None,
        }
    }

    pub fn covers_camera(&self, camera: &str) -> bool {
        self.cameras.is_empty() || self.cameras.iter().any(|c| c == camera)
    }

    pub fn in_schedule(&self, weekday: u8, minute: u16) -> bool {
        self.schedule.is_empty() || self.schedule.iter().any(|w| w.contains(weekday, minute))
    }

    /// Types of `types` that this rule cares about.
    pub fn matched_types(&self, types: &BTreeSet<AlertType>) -> BTreeSet<AlertType> {
        types.iter().copied().filter(|t| self.types.contains(t)).collect()
    }
}

/// The default rules: doorbell rings make a call popup; Person, Vehicle, Animal make a popup.
pub fn default_rules() -> Vec<Rule> {
    vec![
        Rule::new("Doorbell", &[AlertType::DoorbellRing], Action::Call),
        Rule::new(
            "People, vehicles and animals",
            &[AlertType::Person, AlertType::Vehicle, AlertType::Animal],
            Action::Popup,
        ),
    ]
}

/// First enabled rule matching camera, any of the types and the schedule.
/// `weekday` 0 = Monday, `minute` = minutes since local midnight.
pub fn match_rule<'a>(
    rules: &'a [Rule],
    camera: &str,
    types: &BTreeSet<AlertType>,
    weekday: u8,
    minute: u16,
) -> Option<(usize, &'a Rule)> {
    rules.iter().enumerate().find(|(_, r)| {
        r.enabled
            && r.covers_camera(camera)
            && types.iter().any(|t| r.types.contains(t))
            && r.in_schedule(weekday, minute)
    })
}

impl Rule {
    /// Why this rule would never do anything, for the user. None: it is fine.
    pub fn problem(&self) -> Option<&'static str> {
        if self.types.is_empty() {
            Some("Pick at least one alert type.")
        } else if self.schedule.iter().any(|w| w.days & 0x7f == 0) {
            Some("Pick at least one day for each time in the schedule.")
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use AlertType::*;

    #[test]
    fn rules_that_never_match_are_told() {
        let mut r = Rule::new("x", &[Person], Action::Popup);
        assert_eq!(r.problem(), None);
        r.schedule = vec![ScheduleWindow { days: 0, start_min: 0, end_min: 60 }];
        assert!(r.problem().unwrap().contains("day"));
        r.types.clear();
        assert!(r.problem().unwrap().contains("type"));
    }

    fn set(t: &[AlertType]) -> BTreeSet<AlertType> {
        t.iter().copied().collect()
    }

    #[test]
    fn quality_cycle_and_preference() {
        use StreamQuality as Q;
        let all = Q::ALL;
        assert_eq!(Q::Low.next_in(&all), Q::Medium);
        assert_eq!(Q::High.next_in(&all), Q::Low);
        // medium not offered by this camera: skip it
        assert_eq!(Q::Low.next_in(&[Q::Low, Q::High]), Q::High);
        assert_eq!(Q::Medium.next_in(&[Q::Medium]), Q::Medium);
        assert_eq!(Q::Medium.preference()[1], Q::Low);
        // old rule files with a "stream" field still load
        let r: Rule = serde_json::from_str(r#"{"name":"x","types":["person"],"action":"popup","stream":"high"}"#).unwrap();
        assert_eq!(r.name, "x");
    }

    #[test]
    fn defaults_match_people_and_rings() {
        let r = default_rules();
        assert_eq!(match_rule(&r, "cam", &set(&[Person]), 0, 600).unwrap().1.action, Action::Popup);
        assert_eq!(match_rule(&r, "door", &set(&[DoorbellRing]), 0, 600).unwrap().1.action, Action::Call);
        assert!(match_rule(&r, "cam", &set(&[Motion]), 0, 600).is_none());
    }

    #[test]
    fn first_match_wins_and_exceptions() {
        let mut ignore = Rule::new("Driveway vehicles at night only", &[Vehicle], Action::Ignore);
        ignore.cameras = vec!["drive".into()];
        ignore.schedule = vec![ScheduleWindow { days: 0x7f, start_min: 6 * 60, end_min: 22 * 60 }];
        let mut rules = vec![ignore];
        rules.extend(default_rules());
        // daytime vehicle on driveway: ignored by first rule
        let (i, r) = match_rule(&rules, "drive", &set(&[Vehicle]), 2, 12 * 60).unwrap();
        assert_eq!((i, r.action), (0, Action::Ignore));
        // night: falls through to popup
        let (i, r) = match_rule(&rules, "drive", &set(&[Vehicle]), 2, 23 * 60).unwrap();
        assert_eq!((i, r.action), (2, Action::Popup));
        // other camera: popup
        assert_eq!(match_rule(&rules, "garden", &set(&[Vehicle]), 2, 12 * 60).unwrap().0, 2);
    }

    #[test]
    fn disabled_rules_are_skipped() {
        let mut rules = default_rules();
        rules[0].enabled = false;
        assert!(match_rule(&rules, "door", &set(&[DoorbellRing]), 0, 0).is_none());
    }

    #[test]
    fn overnight_window() {
        // Mon 22:00 -> Tue 06:00, only Mondays
        let w = ScheduleWindow { days: 1, start_min: 22 * 60, end_min: 6 * 60 };
        assert!(w.contains(0, 23 * 60));
        assert!(w.contains(1, 5 * 60)); // Tuesday early morning belongs to Monday's window
        assert!(!w.contains(1, 23 * 60));
        assert!(!w.contains(0, 5 * 60)); // Monday early morning would be Sunday's window
        // Sunday night into Monday
        let w = ScheduleWindow { days: 1 << 6, start_min: 22 * 60, end_min: 6 * 60 };
        assert!(w.contains(0, 60));
    }

    #[test]
    fn matched_types_filters() {
        let r = Rule::new("x", &[Person, Animal], Action::Popup);
        assert_eq!(r.matched_types(&set(&[Person, Vehicle, Motion])), set(&[Person]));
    }

    #[test]
    fn rule_json_roundtrip_with_defaults() {
        let r: Rule = serde_json::from_str(r#"{"name":"x","types":["person"],"action":"toast"}"#).unwrap();
        assert!(r.enabled);
        assert_eq!(r.linger_s, 10);
        assert_eq!(r.max_s, 120);
        assert_eq!(r.action, Action::Toast);
        let s = serde_json::to_string(&r).unwrap();
        let back: Rule = serde_json::from_str(&s).unwrap();
        assert_eq!(back, r);
    }
}

// ---------------------------------------------------------------- schedule text

const DAY_NAMES: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

fn day_index(s: &str) -> Option<u8> {
    let s = s.trim().to_ascii_lowercase();
    DAY_NAMES.iter().position(|d| s.starts_with(&d.to_ascii_lowercase())).map(|i| i as u8)
}

fn parse_days(s: &str) -> Option<u8> {
    let s = s.trim().to_ascii_lowercase();
    match s.as_str() {
        "daily" | "every day" | "all" | "*" => return Some(0x7f),
        "weekdays" => return Some(0x1f),
        "weekends" | "weekend" => return Some(0x60),
        _ => {}
    }
    let mut mask = 0u8;
    for part in s.split(',') {
        let part = part.trim();
        if let Some((a, b)) = part.split_once('-') {
            let (a, b) = (day_index(a)?, day_index(b)?);
            let mut d = a;
            loop {
                mask |= 1 << d;
                if d == b {
                    break;
                }
                d = (d + 1) % 7;
            }
        } else {
            mask |= 1 << day_index(part)?;
        }
    }
    Some(mask)
}

fn parse_time(s: &str) -> Option<u16> {
    let (h, m) = s.trim().split_once(':')?;
    let (h, m): (u16, u16) = (h.trim().parse().ok()?, m.trim().parse().ok()?);
    if h > 24 || m > 59 || (h == 24 && m != 0) {
        return None;
    }
    Some((h * 60 + m) % 1440)
}

/// Parses schedule text: empty or "always" = always; else windows separated by ';', each
/// "<days> <HH:MM>-<HH:MM>" where days are "Mon-Fri", "Sat,Sun", "daily", "weekdays", "weekends".
/// "daily 22:00-06:00" runs overnight. Times alone ("22:00-06:00") mean every day.
pub fn parse_schedule(text: &str) -> Result<Vec<ScheduleWindow>, String> {
    let t = text.trim();
    if t.is_empty() || t.eq_ignore_ascii_case("always") {
        return Ok(vec![]);
    }
    let mut out = vec![];
    for w in t.split(';').map(str::trim).filter(|w| !w.is_empty()) {
        let (days, times) = match w.rsplit_once(' ') {
            Some((d, tm)) if tm.contains(':') => (d, tm),
            _ if w.contains(':') => ("daily", w),
            _ => (w, "00:00-00:00"),
        };
        let days = if days.contains(':') { return Err(format!("cannot read \"{w}\"")) } else { days };
        let mask = parse_days(days).ok_or_else(|| format!("unknown days in \"{w}\""))?;
        let (a, b) = times.split_once('-').ok_or_else(|| format!("use HH:MM-HH:MM in \"{w}\""))?;
        let start = parse_time(a).ok_or_else(|| format!("bad time in \"{w}\""))?;
        let end = parse_time(b).ok_or_else(|| format!("bad time in \"{w}\""))?;
        out.push(ScheduleWindow { days: mask, start_min: start, end_min: end });
    }
    Ok(out)
}

pub fn format_schedule(ws: &[ScheduleWindow]) -> String {
    if ws.is_empty() {
        return "always".into();
    }
    ws.iter()
        .map(|w| {
            let days = match w.days & 0x7f {
                0x7f => "daily".to_string(),
                0x1f => "Mon-Fri".to_string(),
                0x60 => "Sat,Sun".to_string(),
                m => (0..7).filter(|d| m & (1 << d) != 0).map(|d| DAY_NAMES[d]).collect::<Vec<_>>().join(","),
            };
            let t = |m: u16| format!("{:02}:{:02}", m / 60, m % 60);
            format!("{days} {}-{}", t(w.start_min), t(w.end_min))
        })
        .collect::<Vec<_>>()
        .join("; ")
}

#[cfg(test)]
mod schedule_tests {
    use super::*;

    #[test]
    fn parse_and_format() {
        assert!(parse_schedule("").unwrap().is_empty());
        assert!(parse_schedule("Always").unwrap().is_empty());
        let w = parse_schedule("Mon-Fri 22:00-06:00; Sat,Sun 08:30-12:00").unwrap();
        assert_eq!(w[0], ScheduleWindow { days: 0x1f, start_min: 1320, end_min: 360 });
        assert_eq!(w[1], ScheduleWindow { days: 0x60, start_min: 510, end_min: 720 });
        assert_eq!(format_schedule(&w), "Mon-Fri 22:00-06:00; Sat,Sun 08:30-12:00");
        let w = parse_schedule("22:00-06:00").unwrap();
        assert_eq!(w[0].days, 0x7f);
        let w = parse_schedule("Fri-Mon 00:00-24:00").unwrap();
        assert_eq!(w[0].days, 0b1110001);
        assert!(parse_schedule("Funday 10:00-11:00").is_err());
        assert!(parse_schedule("Mon 25:00-26:00").is_err());
        let round = format_schedule(&parse_schedule("Tue,Thu 07:00-09:15").unwrap());
        assert_eq!(round, "Tue,Thu 07:00-09:15");
    }
}
