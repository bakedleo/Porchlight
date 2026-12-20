//! The settings file (%AppData%\Porchlight\settings.json). Secrets are stored DPAPI-encrypted
//! (base64) by the app; this module only holds the shape, defaults and export/import.

use crate::core::rules::{default_rules, Rule};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum AuthMode {
    /// Official Integration API with an API key (preferred).
    #[default]
    ApiKey,
    /// Private API with a local username and password.
    Password,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Connection {
    /// Up to two console addresses, tried in order (e.g. LAN, then VPN). Host or host:port.
    pub addresses: Vec<String>,
    pub auth: AuthMode,
    /// DPAPI-encrypted, base64.
    pub api_key_enc: String,
    pub username: String,
    /// DPAPI-encrypted, base64.
    pub password_enc: String,
    /// Pinned certificate SHA-256 fingerprints (hex) per address.
    pub pinned: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Popups {
    /// Monitor device name (\\.\DISPLAY2); empty = primary.
    pub monitor: String,
    pub default_width: i32,
    pub gap: i32,
    /// Remembered popup size per camera id (w, h) in physical pixels.
    pub sizes: BTreeMap<String, (i32, i32)>,
    /// If the camera is already on the wall / viewer, flash its tile instead of opening a popup.
    pub flash_wall_instead: bool,
    /// Play a short chime when a popup opens (rules can override).
    pub chime: bool,
}

impl Default for Popups {
    fn default() -> Self {
        Popups { monitor: String::new(), default_width: 480, gap: 12, sizes: BTreeMap::new(), flash_wall_instead: true, chime: false }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WallWindow {
    pub camera: String,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub hd: bool,
    /// Stays above other windows.
    pub on_top: bool,
}

impl Default for WallWindow {
    fn default() -> Self {
        WallWindow { camera: String::new(), x: 0, y: 0, w: 0, h: 0, hd: false, on_top: true }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Layout {
    pub name: String,
    pub windows: Vec<WallWindow>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Wall {
    pub layouts: Vec<Layout>,
    /// The windows open right now (restored at start if `open_at_start`).
    pub current: Vec<WallWindow>,
    pub open_at_start: bool,
    /// All-camera viewer window rect (x, y, w, h), 0 = centred default.
    pub viewer_rect: (i32, i32, i32, i32),
    /// Camera order in the all-camera viewer; empty = Protect's order.
    pub viewer_order: Vec<String>,
    /// The viewer stays above other windows.
    pub viewer_on_top: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum TalkMode {
    #[default]
    OpenMic,
    PushToTalk,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Doorbell {
    /// Empty = built-in chime.
    pub ring_sound: String,
    /// 0..100
    pub ring_volume: u32,
    pub repeat_until_answered: bool,
    pub ring_timeout_s: u32,
    /// Endpoint id of the microphone; empty = default communications device.
    pub mic_device: String,
    /// mpv audio-device name for popup / ring audio; empty = default.
    pub speaker_device: String,
    pub talk_mode: TalkMode,
    pub close_on_hang_up: bool,
    pub bring_to_front: bool,
}

impl Default for Doorbell {
    fn default() -> Self {
        Doorbell {
            ring_sound: String::new(),
            ring_volume: 80,
            repeat_until_answered: true,
            ring_timeout_s: 30,
            mic_device: String::new(),
            speaker_device: String::new(),
            talk_mode: TalkMode::OpenMic,
            close_on_hang_up: false,
            bring_to_front: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Hotkeys {
    pub all_cameras: String,
    pub wall: String,
    pub dismiss: String,
    pub snooze: String,
    pub answer: String,
}

impl Default for Hotkeys {
    fn default() -> Self {
        Hotkeys {
            all_cameras: "Ctrl+Alt+V".into(),
            wall: "Ctrl+Alt+W".into(),
            dismiss: "Ctrl+Alt+D".into(),
            snooze: "Ctrl+Alt+S".into(),
            answer: "Ctrl+Alt+A".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum UpdateMode {
    #[default]
    Automatic,
    Notify,
    Off,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum UpdateChannel {
    #[default]
    Stable,
    PreRelease,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Updates {
    pub mode: UpdateMode,
    pub channel: UpdateChannel,
    /// Versions that failed to start once; never installed again automatically.
    pub bad_versions: Vec<String>,
}

/// Quiet hours: alerts are only written to the history, without popups or sounds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Quiet {
    pub enabled: bool,
    /// Schedule text, as in rules (e.g. "daily 23:00-07:00").
    pub schedule: String,
    /// Doorbell rings still ring during quiet hours.
    pub doorbell_rings: bool,
}

impl Default for Quiet {
    fn default() -> Self {
        Quiet { enabled: false, schedule: "daily 23:00-07:00".into(), doorbell_rings: true }
    }
}

impl Quiet {
    /// True when quiet hours are on and `weekday` (0 = Monday) / `minute` falls inside them.
    pub fn active(&self, weekday: u8, minute: u16) -> bool {
        if !self.enabled {
            return false;
        }
        match crate::core::rules::parse_schedule(&self.schedule) {
            Ok(w) if !w.is_empty() => w.iter().any(|w| w.contains(weekday, minute)),
            _ => false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub version: u32,
    pub connection: Connection,
    pub rules: Vec<Rule>,
    pub popups: Popups,
    pub wall: Wall,
    pub doorbell: Doorbell,
    pub hotkeys: Hotkeys,
    pub updates: Updates,
    pub quiet: Quiet,
    /// Folder for snapshots; empty = Pictures\Porchlight.
    pub snapshot_dir: String,
    /// Sound volume per camera id, 0..=100 (missing = 100).
    pub volumes: BTreeMap<String, u32>,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: 1,
            connection: Connection::default(),
            rules: default_rules(),
            popups: Popups::default(),
            wall: Wall::default(),
            doorbell: Doorbell::default(),
            hotkeys: Hotkeys::default(),
            updates: Updates::default(),
            quiet: Quiet::default(),
            snapshot_dir: String::new(),
            volumes: BTreeMap::new(),
        }
    }
}

impl Settings {
    pub fn from_json(s: &str) -> anyhow::Result<Settings> {
        Ok(serde_json::from_str(s)?)
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string_pretty(self).expect("settings serialize")
    }

    /// For moving settings to another PC: secrets (API key, password) and certificate pins
    /// are left out, as DPAPI secrets only open on this PC for this Windows user anyway.
    pub fn export_json(&self) -> String {
        let mut s = self.clone();
        s.connection.api_key_enc.clear();
        s.connection.password_enc.clear();
        s.connection.pinned.clear();
        s.updates.bad_versions.clear();
        s.to_json()
    }

    /// Imports an exported file, keeping this PC's secrets and pins.
    pub fn import_json(&self, json: &str) -> anyhow::Result<Settings> {
        let mut s = Settings::from_json(json)?;
        s.connection.api_key_enc = self.connection.api_key_enc.clone();
        s.connection.password_enc = self.connection.password_enc.clone();
        s.connection.pinned = self.connection.pinned.clone();
        s.updates.bad_versions = self.updates.bad_versions.clone();
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let s = Settings::from_json("{}").unwrap();
        assert_eq!(s.rules.len(), 2);
        assert_eq!(s.popups.default_width, 480);
        assert_eq!(s.doorbell.ring_timeout_s, 30);
        assert_eq!(s.hotkeys.all_cameras, "Ctrl+Alt+V");
    }

    #[test]
    fn export_drops_secrets_and_import_keeps_local_ones() {
        let mut s = Settings::default();
        s.connection.addresses = vec!["192.168.1.1".into()];
        s.connection.api_key_enc = "SECRET".into();
        s.connection.pinned.insert("192.168.1.1".into(), "ab".into());
        let out = s.export_json();
        assert!(!out.contains("SECRET"));
        let mut other = Settings::default();
        other.connection.api_key_enc = "LOCAL".into();
        let imported = other.import_json(&out).unwrap();
        assert_eq!(imported.connection.addresses, vec!["192.168.1.1".to_string()]);
        assert_eq!(imported.connection.api_key_enc, "LOCAL");
    }

    #[test]
    fn roundtrip() {
        let mut s = Settings::default();
        s.popups.sizes.insert("cam".into(), (500, 320));
        s.wall.layouts.push(Layout { name: "Night".into(), windows: vec![WallWindow { camera: "cam".into(), x: 1, y: 2, w: 3, h: 4, hd: true, on_top: false }] });
        let back = Settings::from_json(&s.to_json()).unwrap();
        assert_eq!(back, s);
    }
}

#[cfg(test)]
mod quiet_tests {
    use super::*;

    #[test]
    fn quiet_hours_overnight() {
        let mut q = Quiet { enabled: true, schedule: "daily 23:00-07:00".into(), doorbell_rings: true };
        assert!(q.active(0, 23 * 60 + 30));
        assert!(q.active(1, 6 * 60));
        assert!(!q.active(1, 12 * 60));
        q.enabled = false;
        assert!(!q.active(0, 23 * 60 + 30));
        q.enabled = true;
        q.schedule = "nonsense".into();
        assert!(!q.active(0, 0));
        // old settings files without the field get the default (off)
        let s = Settings::from_json("{\"version\":1}").unwrap();
        assert!(!s.quiet.enabled);
    }
}
