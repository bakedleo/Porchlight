//! Small pure helpers: hotkey strings, RTP packets for talkback, alert history.

use crate::core::model::AlertType;
use std::collections::VecDeque;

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

#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    /// Local time text, e.g. "14:03:22".
    pub when: String,
    pub when_ms: i64,
    pub camera_id: String,
    pub camera_name: String,
    pub types: Vec<AlertType>,
    /// What happened: "Popup", "Toast", "Missed ring", "Answered", "Snoozed"...
    pub outcome: String,
    pub thumbnail: Option<String>,
}

/// The last `cap` alerts, newest first.
pub struct History {
    cap: usize,
    items: VecDeque<HistoryEntry>,
}

impl History {
    pub fn new(cap: usize) -> Self {
        History { cap, items: VecDeque::new() }
    }
    pub fn push(&mut self, e: HistoryEntry) {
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
    /// Updates the outcome of the newest entry for a camera (e.g. ringing -> answered).
    pub fn set_latest_outcome(&mut self, camera_id: &str, outcome: &str) {
        if let Some(e) = self.items.iter_mut().find(|e| e.camera_id == camera_id) {
            e.outcome = outcome.to_string();
        }
    }
    pub fn add_types(&mut self, camera_id: &str, types: &[AlertType]) {
        if let Some(e) = self.items.iter_mut().find(|e| e.camera_id == camera_id) {
            for t in types {
                if !e.types.contains(t) {
                    e.types.push(*t);
                }
            }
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
                when: String::new(),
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
        h.set_latest_outcome("c0", "Answered");
        assert_eq!(h.iter().find(|e| e.camera_id == "c0").unwrap().outcome, "Answered");
        assert_eq!(h.iter().filter(|e| e.outcome == "Answered").count(), 1);
    }
}
