//! Parsing of what UniFi Protect sends: the Integration API (JSON websocket, REST) and the
//! private API (bootstrap, binary updates websocket).

use crate::core::model::{types_for_event, AlertType, Camera, Channel, ProtectEvent};
use anyhow::{anyhow, bail, Result};
use crate::core::rules::StreamQuality;
use serde_json::Value;
use std::io::Read;

// ---------------------------------------------------------------- Integration API

/// One frame of /proxy/protect/integration/v1/subscribe/events:
/// `{"type":"add"|"update"|"remove","item":{"id","modelKey":"event","type","start","end","device","smartDetectTypes"}}`
pub fn public_event(text: &str) -> Option<ProtectEvent> {
    let v: Value = serde_json::from_str(text).ok()?;
    let item = v.get("item")?;
    if item.get("modelKey").and_then(Value::as_str).unwrap_or("event") != "event" {
        return None;
    }
    let action = v.get("type").and_then(Value::as_str).unwrap_or("");
    let mut ev = event_fields(item, &["device", "camera", "cameraId"])?;
    if action == "remove" && ev.end_ms.is_none() {
        ev.end_ms = Some(now_ms_hint(&ev));
    }
    Some(ev)
}

fn now_ms_hint(ev: &ProtectEvent) -> i64 {
    ev.start_ms.unwrap_or(1)
}

fn event_fields(item: &Value, camera_keys: &[&str]) -> Option<ProtectEvent> {
    let id = item.get("id")?.as_str()?.to_string();
    let kind = item.get("type").and_then(Value::as_str).map(str::to_string);
    let smart: Vec<String> = item
        .get("smartDetectTypes")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default();
    let types = types_for_event(kind.as_deref().unwrap_or(""), &smart);
    let camera_id = camera_keys
        .iter()
        .find_map(|k| item.get(*k).and_then(Value::as_str))
        .map(str::to_string);
    Some(ProtectEvent {
        id,
        camera_id,
        kind,
        types,
        start_ms: item.get("start").and_then(Value::as_i64),
        end_ms: item.get("end").and_then(Value::as_i64),
    })
}

/// The private API's list of events. What cannot be read is left out.
pub fn private_events(json: &[u8]) -> Result<Vec<ProtectEvent>> {
    let v: Value = serde_json::from_slice(json)?;
    let arr = v.as_array().ok_or_else(|| anyhow!("events: not a list"))?;
    Ok(arr.iter().filter_map(|e| event_fields(e, &["camera", "cameraId"])).collect())
}

/// The private API's list of cameras: since when each has recordings (the small ones go back
/// further than the full ones). A camera without any is left out.
pub fn recordings_begin(json: &[u8]) -> Result<std::collections::HashMap<String, i64>> {
    let v: Value = serde_json::from_slice(json)?;
    let arr = v.as_array().ok_or_else(|| anyhow!("cameras: not a list"))?;
    Ok(arr
        .iter()
        .filter_map(|c| {
            let video = c.pointer("/stats/video")?;
            let t = ["recordingStart", "recordingStartLQ"].iter().filter_map(|k| video.get(*k)?.as_i64()).filter(|t| *t > 0).min()?;
            Some((c.get("id")?.as_str()?.to_string(), t))
        })
        .collect())
}

/// `GET /v1/cameras` of the Integration API.
pub fn public_cameras(json: &str) -> Result<Vec<Camera>> {
    let v: Value = serde_json::from_str(json)?;
    let arr = v.as_array().ok_or_else(|| anyhow!("cameras: not a list"))?;
    Ok(arr.iter().filter_map(public_camera).collect())
}

pub fn public_camera(c: &Value) -> Option<Camera> {
    let id = c.get("id")?.as_str()?.to_string();
    let model = c.get("type").or_else(|| c.get("marketName")).and_then(Value::as_str).unwrap_or("").to_string();
    let ff = c.get("featureFlags");
    let flag = |k: &str| ff.and_then(|f| f.get(k)).and_then(Value::as_bool).unwrap_or(false);
    let name = c.get("name").and_then(Value::as_str).filter(|s| !s.is_empty()).unwrap_or(&model).to_string();
    let is_doorbell = flag("isDoorbell") || model.to_ascii_lowercase().contains("doorbell") || name.to_ascii_lowercase().contains("doorbell");
    Some(Camera {
        id,
        name,
        model,
        is_doorbell,
        has_speaker: flag("hasSpeaker") || is_doorbell,
        has_mic: flag("hasMic"),
        connected: c.get("state").and_then(Value::as_str).map(|s| s == "CONNECTED").unwrap_or(true),
        channels: vec![],
    })
}

/// Response of POST/GET `/v1/cameras/{id}/rtsps-stream`: `{"high":"rtsps://..","medium":..,"low":..}`.
pub fn public_stream_url(json: &str, quality: &str) -> Option<String> {
    let v: Value = serde_json::from_str(json).ok()?;
    v.get(quality).and_then(Value::as_str).map(str::to_string)
}

/// Response of POST `/v1/cameras/{id}/talkback-session`.
#[derive(Debug, Clone, PartialEq)]
pub struct TalkbackSession {
    pub url: String,
    pub codec: String,
    pub sampling_rate: u32,
}

pub fn public_talkback(json: &str) -> Result<TalkbackSession> {
    let v: Value = serde_json::from_str(json)?;
    Ok(TalkbackSession {
        url: v.get("url").and_then(Value::as_str).ok_or_else(|| anyhow!("talkback: no url"))?.to_string(),
        codec: v.get("codec").and_then(Value::as_str).unwrap_or("opus").to_string(),
        sampling_rate: v.get("samplingRate").and_then(Value::as_u64).unwrap_or(24000) as u32,
    })
}

/// Swaps the host of a URL Protect gave us for the address we actually reached the console on
/// (Protect names its LAN address, which does not work over a VPN with a different address).
pub fn replace_host(url: &str, host: &str) -> String {
    let Some((scheme, rest)) = url.split_once("://") else { return url.to_string() };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let port = authority.rsplit_once(':').map(|(_, p)| p).filter(|p| p.chars().all(|c| c.is_ascii_digit()));
    let bare_host = host.split(':').next().unwrap_or(host);
    match port {
        Some(p) => format!("{scheme}://{bare_host}:{p}{path}"),
        None => format!("{scheme}://{bare_host}{path}"),
    }
}

/// Host and port of a URL (`rtsps://10.0.0.1:7441/x` -> ("10.0.0.1", 7441)); rtsps defaults to 7441.
pub fn url_host_port(url: &str) -> Option<(String, u16)> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split('/').next()?;
    let authority = authority.rsplit_once('@').map(|(_, a)| a).unwrap_or(authority);
    match authority.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() => Some((h.to_string(), p.parse().ok()?)),
        _ if !authority.is_empty() => Some((authority.to_string(), if scheme == "rtsps" { 7441 } else if scheme == "rtsp" { 554 } else { 443 })),
        _ => None,
    }
}

// ---------------------------------------------------------------- private API

pub struct Bootstrap {
    pub cameras: Vec<Camera>,
    pub rtsps_port: u16,
    pub last_update_id: String,
    pub nvr_name: String,
}

pub fn private_bootstrap(json: &str) -> Result<Bootstrap> {
    let v: Value = serde_json::from_str(json)?;
    let cams = v.get("cameras").and_then(Value::as_array).ok_or_else(|| anyhow!("bootstrap: no cameras"))?;
    let nvr = v.get("nvr");
    Ok(Bootstrap {
        cameras: cams.iter().filter_map(private_camera).collect(),
        rtsps_port: nvr
            .and_then(|n| n.get("ports"))
            .and_then(|p| p.get("rtsps"))
            .and_then(Value::as_u64)
            .unwrap_or(7441) as u16,
        last_update_id: v.get("lastUpdateId").and_then(Value::as_str).unwrap_or("").to_string(),
        nvr_name: nvr.and_then(|n| n.get("name")).and_then(Value::as_str).unwrap_or("").to_string(),
    })
}

pub fn private_camera(c: &Value) -> Option<Camera> {
    let id = c.get("id")?.as_str()?.to_string();
    let ff = c.get("featureFlags");
    let flag = |k: &str| ff.and_then(|f| f.get(k)).and_then(Value::as_bool).unwrap_or(false);
    let model = c.get("marketName").or_else(|| c.get("type")).and_then(Value::as_str).unwrap_or("").to_string();
    let channels = c
        .get("channels")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .map(|ch| Channel {
                    id: ch.get("id").and_then(Value::as_u64).unwrap_or(0) as u32,
                    name: ch.get("name").and_then(Value::as_str).unwrap_or("").to_string(),
                    rtsp_alias: ch.get("rtspAlias").and_then(Value::as_str).map(str::to_string),
                    rtsp_enabled: ch.get("isRtspEnabled").and_then(Value::as_bool).unwrap_or(false),
                    width: ch.get("width").and_then(Value::as_u64).unwrap_or(0) as u32,
                    height: ch.get("height").and_then(Value::as_u64).unwrap_or(0) as u32,
                })
                .collect()
        })
        .unwrap_or_default();
    Some(Camera {
        id,
        name: c.get("name").and_then(Value::as_str).unwrap_or(&model).to_string(),
        is_doorbell: flag("isDoorbell") || flag("hasChime"),
        has_speaker: flag("hasSpeaker"),
        has_mic: flag("hasMic"),
        connected: c.get("state").and_then(Value::as_str).map(|s| s == "CONNECTED").unwrap_or(true),
        model,
        channels,
    })
}

/// The quality a private-API channel carries: channel 0 = high, 1 = medium, 2 = low.
pub fn channel_quality(ch: &Channel) -> StreamQuality {
    match ch.id {
        0 => StreamQuality::High,
        1 => StreamQuality::Medium,
        _ => StreamQuality::Low,
    }
}

/// The qualities a private-API camera has RTSP turned on for.
pub fn private_qualities(cam: &Camera) -> Vec<StreamQuality> {
    StreamQuality::ALL.into_iter().filter(|q| cam.channels.iter().any(|c| c.rtsp_enabled && c.rtsp_alias.is_some() && channel_quality(c) == *q)).collect()
}

/// RTSPS URL for a private-API camera: `want` if its RTSP is on, else the nearest quality that is.
pub fn private_stream_url(cam: &Camera, host: &str, port: u16, want: StreamQuality) -> Option<(StreamQuality, String)> {
    let bare = host.split(':').next().unwrap_or(host);
    want.preference().into_iter().find_map(|q| {
        let ch = cam.channels.iter().find(|c| c.rtsp_enabled && channel_quality(c) == q)?;
        Some((q, format!("rtsps://{bare}:{port}/{}?enableSrtp", ch.rtsp_alias.as_ref()?)))
    })
}

/// Qualities with a URL in a `rtsps-stream` response.
pub fn public_qualities(json: &str) -> Vec<StreamQuality> {
    StreamQuality::ALL.into_iter().filter(|q| public_stream_url(json, q.key()).is_some()).collect()
}

#[derive(Debug, Clone, PartialEq)]
pub struct ActionFrame {
    pub action: String,
    pub model_key: String,
    pub id: String,
    pub new_update_id: Option<String>,
}

fn frame(buf: &[u8], at: usize) -> Result<(u8, Vec<u8>, usize)> {
    if buf.len() < at + 8 {
        bail!("packet too short");
    }
    let h = &buf[at..at + 8];
    let (kind, format, deflated) = (h[0], h[1], h[2]);
    let size = u32::from_be_bytes([h[4], h[5], h[6], h[7]]) as usize;
    let end = at + 8 + size;
    if buf.len() < end {
        bail!("frame size past end");
    }
    let raw = &buf[at + 8..end];
    let payload = if deflated == 1 {
        let mut out = Vec::new();
        flate2::read::ZlibDecoder::new(raw).read_to_end(&mut out)?;
        out
    } else {
        raw.to_vec()
    };
    let _ = kind;
    Ok((format, payload, end))
}

/// Splits a binary message of /proxy/protect/ws/updates into its action frame and data (JSON).
pub fn private_packet(buf: &[u8]) -> Result<(ActionFrame, Value)> {
    let (fmt1, p1, next) = frame(buf, 0)?;
    let (fmt2, p2, _) = frame(buf, next)?;
    if fmt1 != 1 {
        bail!("action frame not JSON");
    }
    let a: Value = serde_json::from_slice(&p1)?;
    let action = ActionFrame {
        action: a.get("action").and_then(Value::as_str).unwrap_or("").to_string(),
        model_key: a.get("modelKey").and_then(Value::as_str).unwrap_or("").to_string(),
        id: a.get("id").and_then(Value::as_str).unwrap_or("").to_string(),
        new_update_id: a.get("newUpdateId").and_then(Value::as_str).map(str::to_string),
    };
    let data = if fmt2 == 1 { serde_json::from_slice(&p2).unwrap_or(Value::Null) } else { Value::Null };
    Ok((action, data))
}

/// Turns an update packet into a ProtectEvent when it is about events or a doorbell ring.
pub fn private_event(a: &ActionFrame, data: &Value) -> Option<ProtectEvent> {
    match a.model_key.as_str() {
        "event" => {
            let mut item = data.clone();
            if let Some(o) = item.as_object_mut() {
                o.entry("id").or_insert(Value::String(a.id.clone()));
            }
            let mut ev = event_fields(&item, &["camera", "cameraId"])?;
            if a.action == "remove" && ev.end_ms.is_none() {
                ev.end_ms = Some(1);
            }
            Some(ev)
        }
        // Some firmware only patches camera.lastRing on a ring.
        "camera" if a.action == "update" => {
            let ts = data.get("lastRing").and_then(Value::as_i64)?;
            Some(ProtectEvent {
                id: format!("lastRing-{}-{}", a.id, ts),
                camera_id: Some(a.id.clone()),
                kind: Some("ring".into()),
                types: vec![AlertType::DoorbellRing],
                start_ms: Some(ts),
                end_ms: None,
            })
        }
        _ => None,
    }
}

/// Builds a packet like Protect sends (used by tests and the demo mode).
pub fn build_private_packet(action: &Value, data: &Value, deflate: bool) -> Vec<u8> {
    fn part(kind: u8, v: &Value, deflate: bool) -> Vec<u8> {
        let json = serde_json::to_vec(v).unwrap();
        let body = if deflate {
            use std::io::Write;
            let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
            e.write_all(&json).unwrap();
            e.finish().unwrap()
        } else {
            json
        };
        let mut out = vec![kind, 1, deflate as u8, 0];
        out.extend_from_slice(&(body.len() as u32).to_be_bytes());
        out.extend_from_slice(&body);
        out
    }
    let mut out = part(1, action, false);
    out.extend(part(2, data, deflate));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn events_list() {
        let j = br#"[{"id":"a","type":"smartDetectZone","start":5,"end":9,"camera":"c1","smartDetectTypes":["person"]},{"no":"id"},{"id":"b","type":"ring","start":7,"end":null,"camera":"c2","smartDetectTypes":[]}]"#;
        let e = private_events(j).unwrap();
        assert_eq!(e.len(), 2);
        assert_eq!((e[0].camera_id.as_deref(), e[0].end_ms, &e[0].types[..]), (Some("c1"), Some(9), &[AlertType::Person][..]));
        assert!(e[1].is_ring() && e[1].end_ms.is_none());
        assert!(private_events(br#"{"error":"no"}"#).is_err());
    }

    #[test]
    fn public_event_lifecycle() {
        let add = r#"{"type":"add","item":{"id":"e1","modelKey":"event","type":"smartDetectZone","start":1735690000000,"device":"cam1","smartDetectTypes":["person"]}}"#;
        let ev = public_event(add).unwrap();
        assert_eq!(ev.id, "e1");
        assert_eq!(ev.camera_id.as_deref(), Some("cam1"));
        assert_eq!(ev.types, vec![AlertType::Person]);
        assert_eq!(ev.start_ms, Some(1735690000000));
        let upd = r#"{"type":"update","item":{"id":"e1","modelKey":"event","smartDetectTypes":["person","vehicle"]}}"#;
        let ev = public_event(upd).unwrap();
        assert_eq!(ev.types, vec![AlertType::Person, AlertType::Vehicle]);
        assert_eq!(ev.camera_id, None);
        let end = r#"{"type":"update","item":{"id":"e1","modelKey":"event","end":1735690010000}}"#;
        assert_eq!(public_event(end).unwrap().end_ms, Some(1735690010000));
        let ring = r#"{"type":"add","item":{"id":"r","modelKey":"event","type":"ring","start":1,"device":"door"}}"#;
        assert!(public_event(ring).unwrap().is_ring());
        assert!(public_event(r#"{"type":"update","item":{"id":"c","modelKey":"camera"}}"#).is_none());
        assert!(public_event("not json").is_none());
    }

    #[test]
    fn public_camera_list() {
        let j = r#"[{"id":"c1","modelKey":"camera","state":"CONNECTED","name":"Side Gate","featureFlags":{"hasMic":true,"hasSpeaker":false}},
                    {"id":"d1","modelKey":"camera","state":"CONNECTED","name":"Front","type":"G4 Doorbell Lite","featureFlags":{"hasMic":true,"hasSpeaker":true}},
                    {"id":"c2","modelKey":"camera","state":"DISCONNECTED","name":null,"type":"G5 Bullet"}]"#;
        let cams = public_cameras(j).unwrap();
        assert_eq!(cams.len(), 3);
        assert!(!cams[0].is_doorbell && cams[0].connected);
        assert!(cams[1].is_doorbell && cams[1].has_speaker);
        assert_eq!(cams[2].name, "G5 Bullet");
        assert!(!cams[2].connected);
    }

    #[test]
    fn stream_and_talkback() {
        let j = r#"{"high":"rtsps://192.168.1.1:7441/abc?enableSrtp","medium":null,"low":"rtsps://192.168.1.1:7441/xyz?enableSrtp"}"#;
        assert_eq!(public_stream_url(j, "low").unwrap(), "rtsps://192.168.1.1:7441/xyz?enableSrtp");
        assert!(public_stream_url(j, "medium").is_none());
        assert_eq!(public_qualities(j), vec![StreamQuality::Low, StreamQuality::High]);
        let t = public_talkback(r#"{"url":"rtp://192.168.1.100:7004","codec":"opus","samplingRate":24000,"bitsPerSample":16}"#).unwrap();
        assert_eq!(t, TalkbackSession { url: "rtp://192.168.1.100:7004".into(), codec: "opus".into(), sampling_rate: 24000 });
    }

    #[test]
    fn host_replacement() {
        assert_eq!(replace_host("rtsps://192.168.1.1:7441/abc?enableSrtp", "10.8.0.1"), "rtsps://10.8.0.1:7441/abc?enableSrtp");
        assert_eq!(replace_host("rtsps://192.168.1.1:7441/abc", "10.8.0.1:443"), "rtsps://10.8.0.1:7441/abc");
        assert_eq!(replace_host("https://a/b", "c"), "https://c/b");
        assert_eq!(url_host_port("rtsps://10.0.0.5:7441/abc?enableSrtp"), Some(("10.0.0.5".into(), 7441)));
        assert_eq!(url_host_port("rtsps://cam.example/abc"), Some(("cam.example".into(), 7441)));
        assert_eq!(url_host_port("nonsense"), None);
    }

    #[test]
    fn private_packets() {
        for deflate in [false, true] {
            let pkt = build_private_packet(
                &json!({"action":"add","newUpdateId":"u1","modelKey":"event","id":"e9"}),
                &json!({"type":"smartDetectZone","start":5,"camera":"cam","smartDetectTypes":["animal"]}),
                deflate,
            );
            let (a, d) = private_packet(&pkt).unwrap();
            assert_eq!(a.action, "add");
            assert_eq!(a.new_update_id.as_deref(), Some("u1"));
            let ev = private_event(&a, &d).unwrap();
            assert_eq!(ev.id, "e9");
            assert_eq!(ev.camera_id.as_deref(), Some("cam"));
            assert_eq!(ev.types, vec![AlertType::Animal]);
        }
        let pkt = build_private_packet(&json!({"action":"update","modelKey":"event","id":"e9"}), &json!({"end":9}), false);
        let (a, d) = private_packet(&pkt).unwrap();
        assert_eq!(private_event(&a, &d).unwrap().end_ms, Some(9));
        let pkt = build_private_packet(&json!({"action":"update","modelKey":"camera","id":"door"}), &json!({"lastRing":77}), false);
        let (a, d) = private_packet(&pkt).unwrap();
        assert!(private_event(&a, &d).unwrap().is_ring());
        let pkt = build_private_packet(&json!({"action":"update","modelKey":"camera","id":"c"}), &json!({"isMotionDetected":true}), false);
        let (a, d) = private_packet(&pkt).unwrap();
        assert!(private_event(&a, &d).is_none());
        assert!(private_packet(&[1, 2, 3]).is_err());
    }

    #[test]
    fn bootstrap_parse() {
        let j = json!({"lastUpdateId":"u0","nvr":{"name":"UDM","ports":{"rtsps":7441}},
            "cameras":[{"id":"c1","name":"Gate","marketName":"G4 Bullet","state":"CONNECTED",
              "featureFlags":{"isDoorbell":false,"hasSpeaker":false,"hasMic":true},
              "channels":[{"id":0,"name":"High","rtspAlias":"HI","isRtspEnabled":true,"width":2688,"height":1512},
                          {"id":1,"name":"Medium","rtspAlias":null,"isRtspEnabled":false,"width":1280,"height":720},
                          {"id":2,"name":"Low","rtspAlias":"LO","isRtspEnabled":true,"width":640,"height":360}]}]});
        let b = private_bootstrap(&j.to_string()).unwrap();
        assert_eq!(b.last_update_id, "u0");
        let c = &b.cameras[0];
        assert_eq!(private_stream_url(c, "192.168.1.1", b.rtsps_port, StreamQuality::Low).unwrap(), (StreamQuality::Low, "rtsps://192.168.1.1:7441/LO?enableSrtp".to_string()));
        assert_eq!(private_stream_url(c, "192.168.1.1:443", 7441, StreamQuality::High).unwrap().1, "rtsps://192.168.1.1:7441/HI?enableSrtp");
        // medium is off on this camera: the nearest one that is on is used, and cycling skips it
        assert_eq!(private_stream_url(c, "h", 7441, StreamQuality::Medium).unwrap().0, StreamQuality::Low);
        assert_eq!(private_qualities(c), vec![StreamQuality::Low, StreamQuality::High]);
        assert!(!c.is_portrait());
    }
}
