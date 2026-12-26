//! Shared data types: alert types, cameras and the normalized Protect event.

use serde::{Deserialize, Serialize};

/// Every alert type Porchlight can react to. Names are what the settings file stores.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AlertType {
    Motion,
    Person,
    Vehicle,
    Animal,
    Package,
    LicensePlate,
    Face,
    LineCrossing,
    DoorbellRing,
    Smoke,
    CoAlarm,
    Siren,
    GlassBreak,
    BabyCry,
    Bark,
    CarHorn,
    Speech,
}

impl AlertType {
    pub const ALL: [AlertType; 17] = [
        AlertType::Motion,
        AlertType::Person,
        AlertType::Vehicle,
        AlertType::Animal,
        AlertType::Package,
        AlertType::LicensePlate,
        AlertType::Face,
        AlertType::LineCrossing,
        AlertType::DoorbellRing,
        AlertType::Smoke,
        AlertType::CoAlarm,
        AlertType::Siren,
        AlertType::GlassBreak,
        AlertType::BabyCry,
        AlertType::Bark,
        AlertType::CarHorn,
        AlertType::Speech,
    ];

    pub fn label(self) -> &'static str {
        match self {
            AlertType::Motion => "Motion",
            AlertType::Person => "Person",
            AlertType::Vehicle => "Vehicle",
            AlertType::Animal => "Animal",
            AlertType::Package => "Package",
            AlertType::LicensePlate => "License Plate",
            AlertType::Face => "Face",
            AlertType::LineCrossing => "Line Crossing",
            AlertType::DoorbellRing => "Doorbell Ring",
            AlertType::Smoke => "Smoke Alarm",
            AlertType::CoAlarm => "CO Alarm",
            AlertType::Siren => "Siren",
            AlertType::GlassBreak => "Glass Break",
            AlertType::BabyCry => "Baby Crying",
            AlertType::Bark => "Dog Barking",
            AlertType::CarHorn => "Car Horn",
            AlertType::Speech => "Speech",
        }
    }

    /// Short chip text for popups.
    pub fn chip(self) -> &'static str {
        match self {
            AlertType::LicensePlate => "Plate",
            AlertType::LineCrossing => "Line",
            AlertType::DoorbellRing => "Ring",
            AlertType::Smoke => "Smoke",
            AlertType::CoAlarm => "CO",
            AlertType::GlassBreak => "Glass",
            AlertType::BabyCry => "Baby",
            AlertType::Bark => "Bark",
            AlertType::CarHorn => "Horn",
            other => other.label(),
        }
    }

    /// Maps a Protect smart-detect name (video or audio) to an alert type.
    /// Accepts both forms seen in Protect: `person`, `licensePlate`, `alrmSmoke`, `smoke_cmonx`...
    pub fn from_protect(name: &str) -> Option<AlertType> {
        let n = name.trim().to_ascii_lowercase().replace(['_', '-', ' '], "");
        let n = n.strip_prefix("alrm").unwrap_or(&n).to_string();
        Some(match n.as_str() {
            "motion" => AlertType::Motion,
            "person" => AlertType::Person,
            "vehicle" | "car" => AlertType::Vehicle,
            "animal" | "pet" => AlertType::Animal,
            "package" => AlertType::Package,
            "licenseplate" | "lpr" | "plate" => AlertType::LicensePlate,
            "face" => AlertType::Face,
            "ring" | "doorbell" => AlertType::DoorbellRing,
            "smoke" | "smokecmonx" => AlertType::Smoke,
            "cmonx" | "co" | "carbonmonoxide" => AlertType::CoAlarm,
            "siren" | "burglar" => AlertType::Siren,
            "glassbreak" | "glass" => AlertType::GlassBreak,
            "babycry" | "baby" => AlertType::BabyCry,
            "bark" | "dogbark" => AlertType::Bark,
            "carhorn" | "horn" => AlertType::CarHorn,
            "speak" | "speech" => AlertType::Speech,
            _ => return None,
        })
    }
}

/// One video channel (stream) of a camera.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Channel {
    pub id: u32,
    pub name: String,
    pub rtsp_alias: Option<String>,
    pub rtsp_enabled: bool,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct Camera {
    pub id: String,
    pub name: String,
    pub model: String,
    pub is_doorbell: bool,
    pub has_speaker: bool,
    pub has_mic: bool,
    pub connected: bool,
    /// Private API only: high, medium, low in that order.
    pub channels: Vec<Channel>,
}

impl Camera {
    /// True when the camera's video is taller than wide (doorbells such as the Doorbell Lite).
    pub fn is_portrait(&self) -> bool {
        self.channels
            .first()
            .map(|c| c.height > c.width && c.width > 0)
            .unwrap_or(self.is_doorbell)
    }
}

/// A Protect event after parsing, from either API. Fields are optional because updates are partial.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ProtectEvent {
    pub id: String,
    pub camera_id: Option<String>,
    /// Raw event type as Protect sent it (`motion`, `smartDetectZone`, `ring`...).
    pub kind: Option<String>,
    pub types: Vec<AlertType>,
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
}

impl ProtectEvent {
    pub fn is_ring(&self) -> bool {
        self.types.contains(&AlertType::DoorbellRing)
    }
}

/// Maps the raw event type plus smart detect names to alert types.
pub fn types_for_event(kind: &str, smart: &[String]) -> Vec<AlertType> {
    let mut out: Vec<AlertType> = Vec::new();
    let k = kind.to_ascii_lowercase();
    match k.as_str() {
        "motion" => out.push(AlertType::Motion),
        "ring" => out.push(AlertType::DoorbellRing),
        "smartdetectline" => out.push(AlertType::LineCrossing),
        _ => {}
    }
    for s in smart {
        if let Some(t) = AlertType::from_protect(s) {
            if !out.contains(&t) {
                out.push(t);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn protect_names_map() {
        assert_eq!(AlertType::from_protect("person"), Some(AlertType::Person));
        assert_eq!(AlertType::from_protect("licensePlate"), Some(AlertType::LicensePlate));
        assert_eq!(AlertType::from_protect("alrmSmoke"), Some(AlertType::Smoke));
        assert_eq!(AlertType::from_protect("alrmCmonx"), Some(AlertType::CoAlarm));
        assert_eq!(AlertType::from_protect("alrmGlassBreak"), Some(AlertType::GlassBreak));
        assert_eq!(AlertType::from_protect("alrmBabyCry"), Some(AlertType::BabyCry));
        assert_eq!(AlertType::from_protect("something"), None);
    }

    #[test]
    fn event_types() {
        let t = types_for_event("smartDetectLine", &["vehicle".into()]);
        assert_eq!(t, vec![AlertType::LineCrossing, AlertType::Vehicle]);
        assert_eq!(types_for_event("ring", &[]), vec![AlertType::DoorbellRing]);
        assert_eq!(types_for_event("motion", &[]), vec![AlertType::Motion]);
        let t = types_for_event("smartAudioDetect", &["alrmSmoke".into(), "alrmSmoke".into()]);
        assert_eq!(t, vec![AlertType::Smoke]);
    }

    #[test]
    fn serde_names() {
        assert_eq!(serde_json::to_string(&AlertType::LicensePlate).unwrap(), "\"licensePlate\"");
        let t: AlertType = serde_json::from_str("\"doorbellRing\"").unwrap();
        assert_eq!(t, AlertType::DoorbellRing);
    }
}
