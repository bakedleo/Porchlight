//! `--demo`: fake cameras with generated test video and a scripted run of alerts,
//! so camera windows, alerts and the doorbell call can be tried without a console.

use porchlight::core::model::{AlertType, Camera, Channel, ProtectEvent};
use porchlight::core::rules::StreamQuality;

pub struct Demo {
    script: &'static [Step],
    start: u64,
    step: usize,
    round: u32,
}

struct Step {
    at_ms: u64,
    camera: &'static str,
    kind: &'static str,
    types: &'static [AlertType],
    /// true = end of the event started by the step with the same camera
    end: bool,
}

const SCRIPT: &[Step] = &[
    Step { at_ms: 4_000, camera: "drive", kind: "smartDetectZone", types: &[AlertType::Person], end: false },
    Step { at_ms: 7_000, camera: "drive", kind: "smartDetectZone", types: &[AlertType::Person, AlertType::Vehicle], end: false },
    Step { at_ms: 9_000, camera: "yard", kind: "smartDetectZone", types: &[AlertType::Animal], end: false },
    Step { at_ms: 14_000, camera: "drive", kind: "smartDetectZone", types: &[], end: true },
    Step { at_ms: 16_000, camera: "yard", kind: "smartDetectZone", types: &[], end: true },
    Step { at_ms: 22_000, camera: "door", kind: "ring", types: &[AlertType::DoorbellRing], end: false },
    Step { at_ms: 40_000, camera: "garage", kind: "smartDetectZone", types: &[AlertType::Vehicle], end: false },
    Step { at_ms: 50_000, camera: "garage", kind: "smartDetectZone", types: &[], end: true },
];
const BUSY: &[Step] = &[
    Step { at_ms: 2_000, camera: "drive", kind: "smartDetectZone", types: &[AlertType::Person], end: false },
    Step { at_ms: 3_000, camera: "yard", kind: "smartDetectZone", types: &[AlertType::Animal], end: false },
    Step { at_ms: 4_000, camera: "garage", kind: "smartDetectZone", types: &[AlertType::Vehicle], end: false },
    Step { at_ms: 5_000, camera: "side", kind: "smartDetectZone", types: &[AlertType::Person], end: false },
    Step { at_ms: 6_000, camera: "porch", kind: "smartDetectZone", types: &[AlertType::Person, AlertType::Animal], end: false },
    Step { at_ms: 7_000, camera: "shed", kind: "smartDetectZone", types: &[AlertType::Person], end: false },
    Step { at_ms: 30_000, camera: "drive", kind: "smartDetectZone", types: &[], end: true },
    Step { at_ms: 30_000, camera: "yard", kind: "smartDetectZone", types: &[], end: true },
    Step { at_ms: 30_000, camera: "garage", kind: "smartDetectZone", types: &[], end: true },
    Step { at_ms: 30_000, camera: "side", kind: "smartDetectZone", types: &[], end: true },
    Step { at_ms: 30_000, camera: "porch", kind: "smartDetectZone", types: &[], end: true },
    Step { at_ms: 30_000, camera: "shed", kind: "smartDetectZone", types: &[], end: true },
];
const ROUND_MS: u64 = 90_000;

const CAMS: &[(&str, &str, bool)] = &[
    ("drive", "Driveway", false),
    ("yard", "Back Yard", false),
    ("garage", "Garage", false),
    ("side", "Side Gate", false),
    ("porch", "Porch", false),
    ("shed", "Shed", false),
    ("door", "Front Door", true),
];

impl Demo {
    pub fn new() -> Demo {
        let script = match std::env::var("PORCHLIGHT_DEMO").as_deref() {
            Ok("busy") => BUSY,
            Ok("quiet") => &[], // no alerts (for testing window moves)
            _ => SCRIPT,
        };
        Demo { script, start: crate::app::sys::mono_ms(), step: 0, round: 0 }
    }

    pub fn cameras(&self) -> Vec<Camera> {
        CAMS.iter()
            .map(|(id, name, door)| Camera {
                id: id.to_string(),
                name: name.to_string(),
                model: if *door { "UVC G4 Doorbell Lite".into() } else { "UVC G5 Bullet".into() },
                is_doorbell: *door,
                has_speaker: *door,
                has_mic: true,
                connected: true,
                channels: vec![Channel { id: 0, name: "High".into(), rtsp_alias: None, rtsp_enabled: true, width: if *door { 1600 } else { 1920 }, height: if *door { 1200 * 4 / 3 } else { 1080 } }],
            })
            .map(|mut c| {
                if c.is_doorbell {
                    c.channels[0].width = 1200;
                    c.channels[0].height = 1600;
                }
                c
            })
            .collect()
    }

    pub fn stream_url(&self, camera: &str, q: StreamQuality) -> String {
        let portrait = CAMS.iter().any(|c| c.0 == camera && c.2);
        let (w, h) = match (portrait, q) {
            (true, StreamQuality::High) => (960, 1280),
            (true, StreamQuality::Medium) => (720, 960),
            (true, StreamQuality::Low) => (480, 640),
            (false, StreamQuality::High) => (1920, 1080),
            (false, StreamQuality::Medium) => (1280, 720),
            (false, StreamQuality::Low) => (640, 360),
        };
        let src = match camera {
            "yard" => "smptehdbars",
            "garage" => "rgbtestsrc",
            "door" => "testsrc",
            _ => "testsrc2",
        };
        format!("av://lavfi:{src}=size={w}x{h}:rate=25")
    }

    pub fn tick(&mut self, now: u64) -> Vec<ProtectEvent> {
        let mut out = vec![];
        let t = now.saturating_sub(self.start);
        if t >= ROUND_MS {
            self.start += ROUND_MS;
            self.step = 0;
            self.round += 1;
            return out;
        }
        while let Some(s) = self.script.get(self.step) {
            if s.at_ms > t {
                break;
            }
            self.step += 1;
            let id = format!("demo-{}-{}-{}", self.round, s.camera, if s.kind == "ring" { self.step.to_string() } else { "a".into() });
            let wall = crate::app::sys::now_ms();
            out.push(ProtectEvent {
                id,
                camera_id: Some(s.camera.to_string()),
                kind: Some(s.kind.to_string()),
                types: s.types.to_vec(),
                start_ms: Some(wall),
                end_ms: if s.end || s.kind == "ring" { Some(wall) } else { None },
            });
        }
        out
    }
}
