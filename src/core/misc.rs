//! Small pure helpers: hotkey strings, RTP packets for talkback, alert history.

use crate::core::model::AlertType;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};

// ---------------------------------------------------------------- hotkeys

pub const MOD_ALT: u32 = 0x1;
pub const MOD_CONTROL: u32 = 0x2;
pub const MOD_SHIFT: u32 = 0x4;
pub const MOD_WIN: u32 = 0x8;

/// Parses "Ctrl+Alt+V" into (Win32 MOD_* flags, virtual-key code). Empty string = no hotkey.
pub fn parse_hotkey(s: &str) -> Option<(u32, u32)> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    let mut mods = 0;
    let mut key = None;
    for part in s.split('+').map(str::trim) {
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => mods |= MOD_CONTROL,
            "alt" => mods |= MOD_ALT,
            "shift" => mods |= MOD_SHIFT,
            "win" | "windows" | "super" => mods |= MOD_WIN,
            k => {
                if key.is_some() {
                    return None;
                }
                key = Some(vk_for(k)?);
            }
        }
    }
    let key = key?;
    if mods == 0 && !(0x70..=0x87).contains(&key) {
        return None; // a bare letter would eat normal typing; F-keys alone are fine
    }
    Some((mods, key))
}

/// The text for keys the user pressed, as `parse_hotkey` reads it. None for keys that cannot be a
/// hotkey, or that would get in the way of normal typing (a letter, alone or with Shift).
pub fn format_hotkey(mods: u32, vk: u32) -> Option<String> {
    let f_key = (0x70..=0x87).contains(&vk);
    if !f_key && mods & (MOD_CONTROL | MOD_ALT | MOD_WIN) == 0 {
        return None;
    }
    let key = match vk {
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => ["Space", "Enter", "Esc", "Tab", "Home", "End", "PageUp", "PageDown", "Insert", "Delete", "Up", "Down", "Left", "Right"].into_iter().find(|k| vk_for(k) == Some(vk))?.to_string(),
    };
    let names = [(MOD_WIN, "Win+"), (MOD_CONTROL, "Ctrl+"), (MOD_ALT, "Alt+"), (MOD_SHIFT, "Shift+")];
    Some(names.iter().filter(|(m, _)| mods & m != 0).map(|(_, n)| *n).chain([key.as_str()]).collect())
}

fn vk_for(k: &str) -> Option<u32> {
    let up = k.to_ascii_uppercase();
    if up.len() == 1 {
        let c = up.as_bytes()[0];
        if c.is_ascii_alphanumeric() {
            return Some(c as u32);
        }
    }
    if let Some(n) = up.strip_prefix('F').and_then(|n| n.parse::<u32>().ok()) {
        if (1..=24).contains(&n) {
            return Some(0x6F + n);
        }
    }
    Some(match up.as_str() {
        "SPACE" => 0x20,
        "ENTER" | "RETURN" => 0x0D,
        "ESC" | "ESCAPE" => 0x1B,
        "TAB" => 0x09,
        "HOME" => 0x24,
        "END" => 0x23,
        "PAGEUP" | "PGUP" => 0x21,
        "PAGEDOWN" | "PGDN" => 0x22,
        "INSERT" | "INS" => 0x2D,
        "DELETE" | "DEL" => 0x2E,
        "UP" => 0x26,
        "DOWN" => 0x28,
        "LEFT" => 0x25,
        "RIGHT" => 0x27,
        _ => return None,
    })
}

// ---------------------------------------------------------------- RTP

/// RTP packetizer for Opus talkback (RFC 7587: payload type 111, 48 kHz clock).
pub struct RtpPacketizer {
    pub payload_type: u8,
    pub ssrc: u32,
    seq: u16,
    timestamp: u32,
}

impl RtpPacketizer {
    pub fn new(payload_type: u8, ssrc: u32, seq: u16, timestamp: u32) -> Self {
        RtpPacketizer { payload_type, ssrc, seq, timestamp }
    }

    /// Wraps one encoded frame; `samples_48k` is the frame length in 48 kHz samples
    /// (960 for 20 ms), by which the timestamp advances afterwards.
    pub fn packet(&mut self, payload: &[u8], samples_48k: u32, marker: bool) -> Vec<u8> {
        let mut p = Vec::with_capacity(12 + payload.len());
        p.push(0x80); // V=2
        p.push((if marker { 0x80 } else { 0 }) | (self.payload_type & 0x7f));
        p.extend_from_slice(&self.seq.to_be_bytes());
        p.extend_from_slice(&self.timestamp.to_be_bytes());
        p.extend_from_slice(&self.ssrc.to_be_bytes());
        p.extend_from_slice(payload);
        self.seq = self.seq.wrapping_add(1);
        self.timestamp = self.timestamp.wrapping_add(samples_48k);
        p
    }
}

// ---------------------------------------------------------------- history

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HistoryEntry {
    pub when_ms: i64,
    pub camera_id: String,
    pub camera_name: String,
    pub types: Vec<AlertType>,
    /// What happened: "Popup", "Toast", "Missed ring", "Answered", "Snoozed"...
    pub outcome: String,
    /// When it ended, once known.
    #[serde(default)]
    pub end_ms: Option<i64>,
    /// Path of its picture.
    #[serde(default)]
    pub thumbnail: Option<String>,
}

/// The outcome of a ring nobody has reacted to yet.
pub const RINGING: &str = "Ringing";
pub const MISSED: &str = "Missed";

/// The last `cap` alerts, newest first.
pub struct History {
    cap: usize,
    dirty: bool,
    items: VecDeque<HistoryEntry>,
    /// The line (its time) of each camera's running alert. Not saved: after a restart nothing runs,
    /// and what a line from before missed is not known.
    running: HashMap<String, i64>,
}

impl History {
    /// The camera's running alert is over.
    pub fn set_end(&mut self, camera: &str, end_ms: i64) {
        let Some(when) = self.running.remove(camera) else { return };
        if let Some(e) = self.line(camera, when) {
            e.end_ms = Some(end_ms.max(when));
            self.dirty = true;
        }
    }

    pub fn new(cap: usize) -> Self {
        History { cap, dirty: false, items: VecDeque::new(), running: HashMap::new() }
    }

    /// `when_ms`, or the next time this camera has no line of yet: lines are told apart by it.
    pub fn free_time(&self, camera: &str, when_ms: i64) -> i64 {
        (when_ms..).find(|t| !self.items.iter().any(|e| e.when_ms == *t && e.camera_id == camera)).unwrap_or(when_ms)
    }

    fn line(&mut self, camera: &str, when_ms: i64) -> Option<&mut HistoryEntry> {
        self.items.iter_mut().find(|e| e.when_ms == when_ms && e.camera_id == camera)
    }

    /// Reads a saved history. Entries it cannot read (from a newer version) are left out.
    pub fn from_json(cap: usize, json: &str) -> serde_json::Result<Self> {
        let all: Vec<serde_json::Value> = serde_json::from_str(json)?;
        let mut h = History::new(cap);
        h.items = all.into_iter().filter_map(|v| serde_json::from_value(v).ok()).take(cap).collect();
        for e in h.items.iter_mut().filter(|e: &&mut HistoryEntry| e.outcome == RINGING) {
            e.outcome = MISSED.into(); // Porchlight ended while it rang
        }
        Ok(h)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(&self.items).unwrap_or_else(|_| "[]".into())
    }

    /// True when something changed since the last call.
    pub fn take_changed(&mut self) -> bool {
        std::mem::take(&mut self.dirty)
    }

    /// Empties it; returns the pictures of the entries.
    pub fn clear(&mut self) -> Vec<String> {
        self.dirty = true;
        self.running.clear();
        self.items.drain(..).filter_map(|e| e.thumbnail).collect()
    }

    /// Gives the entry of `when_ms` on this camera its picture. False when it is gone.
    pub fn set_thumbnail(&mut self, camera_id: &str, when_ms: i64, path: &str) -> bool {
        let Some(e) = self.line(camera_id, when_ms) else { return false };
        e.thumbnail = Some(path.to_string());
        self.dirty = true;
        true
    }
    pub fn push(&mut self, e: HistoryEntry) {
        self.dirty = true;
        // (a ring is a moment, and may come during an alert)
        if e.types != [AlertType::DoorbellRing] {
            self.set_end(&e.camera_id, e.when_ms);
            self.running.insert(e.camera_id.clone(), e.when_ms);
        }
        self.items.push_front(e);
        while self.items.len() > self.cap {
            self.items.pop_back();
        }
    }
    pub fn iter(&self) -> impl Iterator<Item = &HistoryEntry> {
        self.items.iter()
    }
    pub fn len(&self) -> usize {
        self.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
    /// What became of the line of `when_ms` (e.g. ringing -> answered).
    pub fn set_outcome(&mut self, camera_id: &str, when_ms: i64, outcome: &str) {
        if let Some(e) = self.line(camera_id, when_ms) {
            e.outcome = outcome.to_string();
            self.dirty = true;
        }
    }
    /// The camera's running alert is about these too.
    pub fn add_types(&mut self, camera_id: &str, types: &[AlertType]) {
        let Some(when) = self.running.get(camera_id).copied() else { return };
        let Some(e) = self.line(camera_id, when) else { return };
        let new: Vec<AlertType> = types.iter().copied().filter(|t| !e.types.contains(t)).collect();
        if !new.is_empty() {
            e.types.extend(new);
            self.dirty = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hotkeys() {
        assert_eq!(parse_hotkey("Ctrl+Alt+V"), Some((MOD_CONTROL | MOD_ALT, 'V' as u32)));
        assert_eq!(parse_hotkey("ctrl + shift + f5"), Some((MOD_CONTROL | MOD_SHIFT, 0x74)));
        assert_eq!(parse_hotkey("F9"), Some((0, 0x78)));
        assert_eq!(parse_hotkey("V"), None);
        assert_eq!(parse_hotkey("Ctrl+V+X"), None);
        assert_eq!(parse_hotkey(""), None);
        assert_eq!(parse_hotkey("Win+Space"), Some((MOD_WIN, 0x20)));
    }

    #[test]
    fn rtp() {
        let mut r = RtpPacketizer::new(111, 0x01020304, 65535, 1000);
        let p = r.packet(&[9, 9], 960, true);
        assert_eq!(&p[..12], &[0x80, 0x80 | 111, 0xff, 0xff, 0, 0, 0x03, 0xe8, 1, 2, 3, 4]);
        assert_eq!(&p[12..], &[9, 9]);
        let p = r.packet(&[1], 960, false);
        assert_eq!(&p[1..8], &[111, 0, 0, 0, 0, 0x07, 0xa8]);
    }

    #[test]
    fn history_cap() {
        let mut h = History::new(200);
        for i in 0..250 {
            h.push(HistoryEntry {
                end_ms: None,
                when_ms: i,
                camera_id: format!("c{}", i % 3),
                camera_name: String::new(),
                types: vec![],
                outcome: "Popup".into(),
                thumbnail: None,
            });
        }
        assert_eq!(h.len(), 200);
        assert_eq!(h.iter().next().unwrap().when_ms, 249);
        h.set_outcome("c0", 246, "Answered");
        h.set_outcome("c0", 1, "gone");
        assert_eq!(h.iter().filter(|e| e.outcome == "Answered").map(|e| e.when_ms).collect::<Vec<_>>(), [246]);
    }

    fn entry(when_ms: i64, camera: &str, types: &[AlertType], outcome: &str) -> HistoryEntry {
        HistoryEntry { when_ms, camera_id: camera.into(), camera_name: String::new(), types: types.to_vec(), outcome: outcome.into(), end_ms: None, thumbnail: None }
    }

    #[test]
    fn a_ring_and_an_alert_on_one_camera_keep_apart() {
        use AlertType::*;
        let mut h = History::new(9);
        h.push(entry(10, "door", &[DoorbellRing], RINGING));
        h.push(entry(20, "door", &[Person], "Shown in its window"));
        h.set_outcome("door", 10, "Answered");
        h.push(entry(30, "door", &[DoorbellRing], RINGING));
        h.add_types("door", &[Person, Package]);
        h.set_end("door", 40);
        // the alert is over: what comes now is not part of it
        assert_eq!((h.free_time("door", 30), h.free_time("door", 25), h.free_time("yard", 30)), (31, 25, 30));
        h.add_types("door", &[Vehicle]);
        h.set_end("door", 99);
        let got: Vec<_> = h.iter().map(|e| (e.when_ms, e.types.clone(), e.outcome.as_str(), e.end_ms)).collect();
        assert_eq!(got, [(30, vec![DoorbellRing], RINGING, None), (20, vec![Person, Package], "Shown in its window", Some(40)), (10, vec![DoorbellRing], "Answered", None)]);
    }

    #[test]
    fn an_alert_cut_off_by_a_restart_stays_as_it_is() {
        let mut h = History::new(9);
        h.push(entry(10, "a", &[AlertType::Person], "Window"));
        let mut h = History::from_json(9, &h.to_json()).unwrap();
        // the same camera's next alert ends, one that got no line
        h.set_end("a", 5_000_000);
        assert_eq!(h.iter().next().unwrap().end_ms, None);
        // a new one while one runs: that one is over
        h.push(entry(20, "a", &[AlertType::Person], "Window"));
        h.push(entry(30, "a", &[AlertType::Person], "Window"));
        assert_eq!(h.iter().map(|e| e.end_ms).collect::<Vec<_>>(), [None, Some(30), None]);
    }

    #[test]
    fn pressed_keys_become_hotkeys() {
        for t in ["Ctrl+Alt+D", "F9", "Shift+F5", "Win+Ctrl+Space", "Alt+PageDown", "Ctrl+Shift+7"] {
            let (m, vk) = parse_hotkey(t).unwrap();
            assert_eq!(format_hotkey(m, vk).as_deref(), Some(t));
        }
        assert_eq!(format_hotkey(0, 'D' as u32), None);
        assert_eq!(format_hotkey(MOD_SHIFT, 'D' as u32), None);
        assert_eq!(format_hotkey(MOD_CONTROL, 0xAD), None); // a key without a name here
    }

    #[test]
    fn history_survives_a_restart() {
        let e = |ms, cam: &str, outcome: &str| HistoryEntry { end_ms: None, when_ms: ms, camera_id: cam.into(), camera_name: "Cam \"é\"".into(), types: vec![AlertType::Person], outcome: outcome.into(), thumbnail: None };
        let mut h = History::new(3);
        assert!(!h.take_changed());
        for i in 0..4 {
            h.push(e(i, "a", "Window"));
        }
        assert!(h.set_thumbnail("a", 3, r"C:\x\3.jpg") && !h.set_thumbnail("a", 0, "gone") && !h.set_thumbnail("b", 3, "other camera"));
        assert!(h.take_changed() && !h.take_changed());
        let back = History::from_json(3, &h.to_json()).unwrap();
        assert_eq!(back.iter().collect::<Vec<_>>(), h.iter().collect::<Vec<_>>());
        // a ring that was cut off, and an entry from a newer version
        h.push(e(9, "door", RINGING));
        let json = h.to_json().replacen('[', r#"[{"whenMs":10,"types":["somethingNew"]},"#, 1);
        let mut back = History::from_json(3, &json).unwrap();
        assert_eq!(back.len(), 3);
        assert_eq!(back.iter().next().unwrap().outcome, MISSED);
        assert_eq!(back.clear(), vec![r"C:\x\3.jpg".to_string()]);
        assert!(back.is_empty() && back.take_changed());
        assert!(History::from_json(3, "{broken").is_err());
    }
}
