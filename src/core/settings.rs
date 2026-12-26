//! The settings file (%AppData%\Porchlight\settings.json). Secrets are stored DPAPI-encrypted
//! (base64) by the app; this module only holds the shape, defaults and export/import.

use crate::core::appearance::{Appearance, DEFAULT_SCHEME};
use crate::core::placement::Corner;
use crate::core::rules::{default_rules, Rule};
use crate::core::snooze::Snoozes;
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

/// Camera windows: where they stack and how big they open. (Read from the old "popups" group.)
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Windows {
    /// Monitor device name (\\.\DISPLAY2); empty = primary. Windows gives these out anew at times,
    /// so `monitor_id` decides when there is one (see core::monitor).
    pub monitor: String,
    pub monitor_id: String,
    pub corner: Corner,
    /// Width of a landscape camera window, in 96-dpi pixels (doorbells open narrower).
    pub default_width: i32,
    pub gap: i32,
    /// Play a short chime when an alert opens a window (rules can override).
    pub chime: bool,
}

impl Default for Windows {
    fn default() -> Self {
        Windows { monitor: String::new(), monitor_id: String::new(), corner: Corner::BottomRight, default_width: 480, gap: 12, chime: false }
    }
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
            ring_timeout_s: 10,
            mic_device: String::new(),
            speaker_device: String::new(),
            talk_mode: TalkMode::OpenMic,
            close_on_hang_up: false,
            bring_to_front: true,
        }
    }
}

/// Global hotkeys, as text ("Ctrl+Alt+D"); empty = not set, which is the default. Up to 1.7.0-m1
/// the defaults were Ctrl+Alt+D, S and A, and every save wrote them out; `from_json` clears those
/// once in an older file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Hotkeys {
    pub dismiss: String,
    pub snooze: String,
    pub answer: String,
}

impl Hotkeys {
    /// The ones that are set: which (0 to 2, in the order above) and the keys.
    pub fn assigned(&self) -> Vec<(usize, &str)> {
        [&self.dismiss, &self.snooze, &self.answer].into_iter().map(|k| k.trim()).enumerate().filter(|(_, k)| !k.is_empty()).collect()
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
    #[serde(alias = "popups")]
    pub windows: Windows,
    pub doorbell: Doorbell,
    pub hotkeys: Hotkeys,
    pub updates: Updates,
    pub quiet: Quiet,
    /// Folder for snapshots; empty = Pictures\Porchlight.
    pub snapshot_dir: String,
    /// Sound volume per camera id, 0..=100 (missing = 100).
    pub volumes: BTreeMap<String, u32>,
    pub appearance: Appearance,
    /// Camera ids in the order the user gave them in the tray panel; others follow by name.
    pub camera_order: Vec<String>,
    /// Camera ids left out of the tray panel. Their alerts still work.
    pub hidden_cameras: Vec<String>,
    /// The alert history was cleared then (ms): older detections from the console are left out.
    pub history_cleared_ms: i64,
    pub snooze: Snoozes,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            version: SETTINGS_VERSION,
            connection: Connection::default(),
            rules: default_rules(),
            windows: Windows::default(),
            doorbell: Doorbell::default(),
            hotkeys: Hotkeys::default(),
            updates: Updates::default(),
            quiet: Quiet::default(),
            snapshot_dir: String::new(),
            volumes: BTreeMap::new(),
            appearance: Appearance::default(),
            camera_order: vec![],
            hidden_cameras: vec![],
            history_cleared_ms: 0,
            snooze: Snoozes::default(),
        }
    }
}

/// Format of settings.json: 2 since 1.1.1 (ring time default 10 s), 3 since
/// 1.2.0-m2 (colour scheme no longer follows the icon by default), 4 since 1.7.0 (no hotkeys by
/// default).
pub const SETTINGS_VERSION: u32 = 5;

impl Settings {
    pub fn from_json(s: &str) -> anyhow::Result<Settings> {
        // groups of older versions (camera wall, all-camera viewer) are ignored, and dropped on save
        let mut s: Settings = serde_json::from_str(s)?;
        if s.version < 2 {
            // 1.1.1: the ring time default went from 30 s to 10 s; a file still on the old
            // default moves with it, any other choice stays
            if s.doorbell.ring_timeout_s == 30 {
                s.doorbell.ring_timeout_s = 10;
            }
        }
        if s.version < 3 {
            // 1.2.0-m1 matched the colours to the icon by default. A scheme other than "default" means
            // the user has used the switch, so that choice stays; the icon and theme always do.
            let a = &mut s.appearance;
            if a.match_icon && a.scheme == DEFAULT_SCHEME {
                a.match_icon = false;
            }
        }
        if s.version < 4 {
            // 1.7.0: no hotkeys by default; those still on their old default go, any other choice stays
            let h = &mut s.hotkeys;
            for (key, old) in [(&mut h.dismiss, "Ctrl+Alt+D"), (&mut h.snooze, "Ctrl+Alt+S"), (&mut h.answer, "Ctrl+Alt+A")] {
                if key == old {
                    key.clear();
                }
            }
        }
        if s.version < 5 {
            // 1.7.2: the default rule's name is in title case; a name the user gave stays
            for r in s.rules.iter_mut().filter(|r| r.name == "People, vehicles and animals") {
                r.name = "People, Vehicles and Animals".into();
            }
        }
        s.version = SETTINGS_VERSION;
        Ok(s)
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
        s.history_cleared_ms = 0;
        s.snooze = Snoozes::default();
        s.to_json()
    }

    /// Imports an exported file, keeping what is this PC's own: secrets, pins, its history and
    /// snoozes. (The password goes when the file names another user: it is not theirs.)
    pub fn import_json(&self, json: &str) -> anyhow::Result<Settings> {
        let mut s = Settings::from_json(json)?;
        s.connection.api_key_enc = self.connection.api_key_enc.clone();
        if s.connection.username == self.connection.username {
            s.connection.password_enc = self.connection.password_enc.clone();
        } else {
            s.connection.password_enc.clear();
        }
        s.connection.pinned = self.connection.pinned.clone();
        s.updates.bad_versions = self.updates.bad_versions.clone();
        s.history_cleared_ms = self.history_cleared_ms;
        s.snooze = self.snooze.clone();
        Ok(s)
    }
}

#[cfg(test)]
mod tests {
    use crate::core::appearance::ThemeMode;
    use super::*;

    #[test]
    fn empty_file_gives_defaults() {
        let s = Settings::from_json("{}").unwrap();
        assert_eq!(s.rules.len(), 2);
        assert_eq!(s.windows.default_width, 480);
        assert_eq!(s.windows.corner, Corner::BottomRight);
        assert_eq!(s.doorbell.ring_timeout_s, 10);
        assert!(s.hotkeys.assigned().is_empty());
    }

    #[test]
    fn no_hotkeys_by_default() {
        let s = Settings::default();
        assert_eq!((s.hotkeys.dismiss.as_str(), s.hotkeys.snooze.as_str(), s.hotkeys.answer.as_str()), ("", "", ""));
        assert!(s.hotkeys.assigned().is_empty());
        // none is written out, and read back as none
        let json = s.to_json();
        assert!(json.contains(r#""dismiss": """#) && !json.contains("Ctrl+"));
        assert_eq!(Settings::from_json(&json).unwrap(), s);
        // the same through export and import, also over hotkeys set here
        let mut here = Settings::default();
        here.hotkeys.answer = "F9".into();
        assert!(here.import_json(&s.export_json()).unwrap().hotkeys.assigned().is_empty());
    }

    #[test]
    fn saved_hotkeys_survive_the_new_default() {
        for v in 1..=SETTINGS_VERSION {
            let load = |h: &str| Settings::from_json(&format!(r#"{{"version":{v},"hotkeys":{h}}}"#)).unwrap();
            let own = load(r#"{"dismiss":"Ctrl+Shift+F5","snooze":"","answer":"F9"}"#);
            assert_eq!(own.hotkeys.assigned(), [(0, "Ctrl+Shift+F5"), (2, "F9")]);
            assert_eq!(Settings::from_json(&own.to_json()).unwrap().hotkeys, own.hotkeys);
            assert_eq!(Settings::default().import_json(&own.export_json()).unwrap().hotkeys, own.hotkeys);
        }
    }

    #[test]
    fn old_default_hotkeys_go_once() {
        let file = |v: u32, h: &str| format!(r#"{{"version":{v},"hotkeys":{h}}}"#);
        let defaults = r#"{"dismiss":"Ctrl+Alt+D","snooze":"Ctrl+Alt+S","answer":"Ctrl+Alt+A"}"#;
        let all = [(0, "Ctrl+Alt+D"), (1, "Ctrl+Alt+S"), (2, "Ctrl+Alt+A")];
        for v in 1..=3 {
            let s = Settings::from_json(&file(v, defaults)).unwrap();
            assert!(s.hotkeys.assigned().is_empty());
            assert_eq!(s.version, SETTINGS_VERSION);
            // each by itself: one of the user's own stays beside them
            let mixed = Settings::from_json(&file(v, r#"{"dismiss":"Ctrl+Alt+D","snooze":"F9","answer":"Ctrl+Alt+A"}"#)).unwrap();
            assert_eq!(mixed.hotkeys.assigned(), [(1, "F9")]);
            // an old default on another action was set by the user
            let moved = Settings::from_json(&file(v, r#"{"dismiss":"Ctrl+Alt+S","snooze":"Ctrl+Alt+A","answer":"Ctrl+Alt+D"}"#)).unwrap();
            assert_eq!(moved.hotkeys.assigned(), [(0, "Ctrl+Alt+S"), (1, "Ctrl+Alt+A"), (2, "Ctrl+Alt+D")]);
            // the same for an older export
            let here = Settings::default();
            assert!(here.import_json(&file(v, defaults)).unwrap().hotkeys.assigned().is_empty());
            assert_eq!(here.import_json(&file(v, r#"{"snooze":"F9"}"#)).unwrap().hotkeys.assigned(), [(1, "F9")]);
        }
        // set again after the update: a choice, stays through saves and a new export
        let mut s = Settings::from_json(&file(3, defaults)).unwrap();
        s.hotkeys = Hotkeys { dismiss: "Ctrl+Alt+D".into(), snooze: "Ctrl+Alt+S".into(), answer: "Ctrl+Alt+A".into() };
        let again = Settings::from_json(&s.to_json()).unwrap();
        assert_eq!(again.hotkeys.assigned(), all);
        assert_eq!(Settings::from_json(&again.to_json()).unwrap(), s);
        assert_eq!(Settings::default().import_json(&s.export_json()).unwrap().hotkeys.assigned(), all);
    }

    #[test]
    fn default_rule_name_moves_to_title_case_once() {
        let mut s = Settings::default();
        s.rules[0].name = "my own rule".into();
        s.rules[1].name = "People, vehicles and animals".into();
        let same = Settings::from_json(&s.to_json()).unwrap();
        assert_eq!(same.rules, s.rules); // written by this version: a choice, stays
        s.version = 4;
        let moved = Settings::from_json(&s.to_json()).unwrap();
        assert_eq!(moved.rules[0].name, "my own rule");
        assert_eq!(moved.rules[1].name, "People, Vehicles and Animals");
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
    fn import_keeps_what_is_this_pcs_own() {
        let mut from = Settings::default();
        from.connection.username = "viewer".into();
        from.history_cleared_ms = 5;
        from.snooze.all = Some(9);
        let mut to = Settings { history_cleared_ms: 7, ..Default::default() };
        to.connection.password_enc = "PW".into();
        to.connection.username = "viewer".into();
        to.snooze.set_camera("a", Some(8));
        let got = to.import_json(&from.export_json()).unwrap();
        assert_eq!((got.history_cleared_ms, &got.snooze, got.connection.password_enc.as_str()), (7, &to.snooze, "PW"));
        // another user: not with this one's password
        from.connection.username = "other".into();
        let got = to.import_json(&from.to_json()).unwrap();
        assert_eq!((got.connection.username.as_str(), got.connection.password_enc.as_str()), ("other", ""));
    }

    #[test]
    fn settings_from_1_1_get_the_new_defaults() {
        // a 1.1.1 file: no appearance, camera order or hidden cameras; the rest stays
        let old = r#"{"version":2,"windows":{"defaultWidth":560},"doorbell":{"ringTimeoutS":30},"volumes":{"a":40}}"#;
        let s = Settings::from_json(old).unwrap();
        assert_eq!(s.appearance, Appearance::default());
        assert_eq!(s.appearance.theme, ThemeMode::Windows);
        assert_eq!((s.appearance.icon.as_str(), s.appearance.match_icon), ("original", false));
        assert_eq!(s.appearance.seed(), None);
        assert!(s.camera_order.is_empty() && s.hidden_cameras.is_empty());
        assert_eq!((s.windows.default_width, s.doorbell.ring_timeout_s, s.volumes["a"]), (560, 30, 40));
    }

    #[test]
    fn m1_default_of_matching_the_icon_goes_away() {
        let load = |a: &str, v: u32| Settings::from_json(&format!(r#"{{"version":{v},"appearance":{a}}}"#)).unwrap().appearance;
        let untouched = load(r#"{"theme":"windows","icon":"original","scheme":"default","matchIcon":true}"#, 2);
        assert_eq!(untouched, Appearance::default());
        // a picked icon and theme stay
        let picked = load(r#"{"theme":"dark","icon":"neon","scheme":"default","matchIcon":true}"#, 2);
        assert_eq!((picked.theme, picked.icon.as_str(), picked.match_icon), (ThemeMode::Dark, "neon", false));
        // turned off and on again, or turned on in this version: a choice, stays
        assert!(load(r#"{"icon":"neon","scheme":"honey","matchIcon":true}"#, 2).match_icon);
        assert!(load(r#"{"icon":"neon","scheme":"default","matchIcon":true}"#, 3).match_icon);
        // matching off with a scheme of its own stays
        assert_eq!(load(r#"{"scheme":"honey","matchIcon":false}"#, 2).scheme, "honey");
    }

    #[test]
    fn appearance_is_saved_and_survives_unknown_values() {
        let mut s = Settings::default();
        s.appearance = Appearance { theme: ThemeMode::Dark, icon: "neon".into(), scheme: "honey".into(), match_icon: false };
        s.camera_order = vec!["b".into(), "a".into()];
        s.hidden_cameras = vec!["c".into()];
        assert_eq!(Settings::from_json(&s.to_json()).unwrap(), s);
        let odd = Settings::from_json(r#"{"version":2,"appearance":{"theme":"sepia","icon":"disco"}}"#).unwrap();
        assert_eq!(odd.appearance.theme, ThemeMode::Windows);
        assert_eq!(crate::core::icon::icon_style(&odd.appearance.icon).id, "original");
    }

    #[test]
    fn ring_time_old_default_moves_to_10_once() {
        let old = Settings::from_json(r#"{"version":1,"doorbell":{"ringTimeoutS":30}}"#).unwrap();
        assert_eq!(old.doorbell.ring_timeout_s, 10);
        assert_eq!(old.version, SETTINGS_VERSION);
        let chosen = Settings::from_json(r#"{"version":1,"doorbell":{"ringTimeoutS":45}}"#).unwrap();
        assert_eq!(chosen.doorbell.ring_timeout_s, 45);
        // after the move, 30 is a choice of the user's and stays
        let mut s = Settings::default();
        s.doorbell.ring_timeout_s = 30;
        assert_eq!(Settings::from_json(&s.to_json()).unwrap().doorbell.ring_timeout_s, 30);
    }

    #[test]
    fn settings_from_1_0_move_over() {
        let old = r#"{"version":1,"popups":{"monitor":"\\\\.\\DISPLAY2","defaultWidth":560,"gap":8,"sizes":{"cam":[500,320]},"flashWallInstead":true,"chime":true},
            "wall":{"layouts":[{"name":"Night","windows":[]}],"current":[{"camera":"cam","x":1,"y":2,"w":3,"h":4}],"openAtStart":true,"viewerRect":[10,20,800,450],"viewerOrder":["b","a"],"viewerOnTop":true},
            "viewer":{"rect":[1,2,3,4]},
            "hotkeys":{"allCameras":"Ctrl+Alt+V","wall":"Ctrl+Alt+W"},
            "rules":[{"name":"r","types":["person"],"action":"popup","stream":"low"}]}"#;
        let s = Settings::from_json(old).unwrap();
        assert_eq!(s.windows.default_width, 560);
        assert_eq!(s.windows.gap, 8);
        assert!(s.windows.chime);
        assert_eq!(s.windows.monitor, r"\\.\DISPLAY2");
        assert_eq!(s.windows.corner, Corner::BottomRight);
        assert!(s.hotkeys.assigned().is_empty()); // (its two hotkeys were for things that are gone)
        assert_eq!(s.rules.len(), 1);
        // written back without the old groups
        let json = s.to_json();
        assert!(!json.contains("\"wall\"") && !json.contains("popups") && !json.contains("layouts") && !json.contains("viewer") && !json.contains("allCameras"));
        assert_eq!(Settings::from_json(&json).unwrap(), s);
    }

    #[test]
    fn roundtrip() {
        let mut s = Settings::default();
        s.windows.corner = Corner::TopLeft;
        s.volumes.insert("cam".into(), 40);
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
