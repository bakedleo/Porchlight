//! Sounds (ring, chime) through mpv, audio device lists, and the microphone side of doorbell
//! talkback: WASAPI capture in communications mode (Windows echo cancellation where the driver
//! offers it), Opus encoding, RTP over UDP to the address Protect gives.

use crate::app::mpv::{OpusEncoder, Player};
use crate::app::sys::data_dir;
use crate::app::ui_queue::{post, Cmd};
use anyhow::{anyhow, bail, Result};
use porchlight::core::misc::RtpPacketizer;
use porchlight::core::protect::TalkbackSession;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows::core::{Interface, HSTRING};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PropVariantToStringAlloc;
use windows::Win32::System::Com::*;

// ---------------------------------------------------------------- sounds

fn write_wav(path: &PathBuf, samples: &[i16], rate: u32) -> std::io::Result<()> {
    let mut b = Vec::with_capacity(44 + samples.len() * 2);
    let data_len = (samples.len() * 2) as u32;
    b.extend_from_slice(b"RIFF");
    b.extend_from_slice(&(36 + data_len).to_le_bytes());
    b.extend_from_slice(b"WAVEfmt ");
    b.extend_from_slice(&16u32.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&1u16.to_le_bytes());
    b.extend_from_slice(&rate.to_le_bytes());
    b.extend_from_slice(&(rate * 2).to_le_bytes());
    b.extend_from_slice(&2u16.to_le_bytes());
    b.extend_from_slice(&16u16.to_le_bytes());
    b.extend_from_slice(b"data");
    b.extend_from_slice(&data_len.to_le_bytes());
    for s in samples {
        b.extend_from_slice(&s.to_le_bytes());
    }
    std::fs::write(path, b)
}

fn tone(out: &mut Vec<f32>, rate: u32, at: f32, freq: f32, dur: f32, gain: f32) {
    let start = (at * rate as f32) as usize;
    let n = (dur * rate as f32) as usize;
    if out.len() < start + n {
        out.resize(start + n, 0.0);
    }
    for i in 0..n {
        let t = i as f32 / rate as f32;
        let env = (-t * 3.2).exp() * (1.0 - (-t * 400.0).exp());
        let v = (t * freq * std::f32::consts::TAU).sin() * 0.7 + (t * freq * 2.0 * std::f32::consts::TAU).sin() * 0.2 + (t * freq * 3.0 * std::f32::consts::TAU).sin() * 0.1;
        out[start + i] += v * env * gain;
    }
}

/// Built-in sounds, written once to %LocalAppData%\Porchlight.
pub fn builtin_sound(ring: bool) -> PathBuf {
    let path = data_dir().join(if ring { "ring-v1.wav" } else { "chime-v1.wav" });
    if !path.exists() {
        let rate = 44100;
        let mut s = vec![];
        if ring {
            tone(&mut s, rate, 0.0, 659.25, 1.4, 0.5); // E5 "ding"
            tone(&mut s, rate, 0.55, 523.25, 1.6, 0.5); // C5 "dong"
            s.resize((2.6 * rate as f32) as usize, 0.0);
        } else {
            tone(&mut s, rate, 0.0, 880.0, 0.9, 0.35);
        }
        let pcm: Vec<i16> = s.iter().map(|v| (v.clamp(-1.0, 1.0) * 30000.0) as i16).collect();
        let _ = write_wav(&path, &pcm, rate);
    }
    path
}

/// Plays a sound file; looping for rings. Dropping it stops the sound.
pub struct Sound {
    _p: Player,
}

pub fn play_sound(path: &str, volume: u32, looping: bool, device: &str) -> Result<Sound> {
    let vol = volume.min(100).to_string();
    let mut opts: Vec<(&str, &str)> = vec![
        ("vo", "null"),
        ("video", "no"),
        ("idle", "yes"),
        ("terminal", "no"),
        ("config", "no"),
        ("load-scripts", "no"),
        ("audio-client-name", "Porchlight"),
        ("volume", &vol),
        ("loop-file", if looping { "inf" } else { "no" }),
    ];
    if !device.is_empty() {
        opts.push(("audio-device", device));
    }
    let p = Player::new(0, &opts)?;
    p.load(path);
    Ok(Sound { _p: p })
}

// ---------------------------------------------------------------- devices

#[derive(Debug, Clone)]
pub struct Device {
    pub id: String,
    pub name: String,
}

fn com_init() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

/// Active capture (`capture` = true) or render endpoints.
pub fn devices(capture: bool) -> Vec<Device> {
    let r = std::thread::spawn(move || -> Result<Vec<Device>> {
        com_init();
        unsafe {
            let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let col = en.EnumAudioEndpoints(if capture { eCapture } else { eRender }, DEVICE_STATE_ACTIVE)?;
            let mut out = vec![];
            for i in 0..col.GetCount()? {
                let d = col.Item(i)?;
                let idp = d.GetId()?;
                let id = idp.to_string().unwrap_or_default();
                CoTaskMemFree(Some(idp.0 as _));
                let store = d.OpenPropertyStore(STGM_READ)?;
                let pv = store.GetValue(&PKEY_Device_FriendlyName)?;
                let name = match PropVariantToStringAlloc(&pv) {
                    Ok(p) => {
                        let s = p.to_string().unwrap_or_default();
                        CoTaskMemFree(Some(p.0 as _));
                        s
                    }
                    Err(_) => id.clone(),
                };
                out.push(Device { id, name });
            }
            Ok(out)
        }
    })
    .join();
    match r {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            log::warn!("audio devices: {e:#}");
            vec![]
        }
        Err(_) => vec![],
    }
}

/// mpv's name for a render endpoint.
pub fn mpv_device_name(endpoint_id: &str) -> String {
    if endpoint_id.is_empty() {
        String::new()
    } else {
        format!("wasapi/{endpoint_id}")
    }
}

// ---------------------------------------------------------------- capture

/// A running microphone: talkback (sending) or a level test.
pub struct Mic {
    stop: Arc<AtomicBool>,
    pub muted: Arc<AtomicBool>,
    /// For push-to-talk: audio goes out only while this is set.
    pub transmit: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn parse_rtp_target(url: &str) -> Result<String> {
    let rest = url.strip_prefix("rtp://").or_else(|| url.strip_prefix("udp://")).ok_or_else(|| anyhow!("unexpected talkback URL {url}"))?;
    Ok(rest.split(['/', '?']).next().unwrap_or(rest).to_string())
}

/// Starts talkback: mic -> Opus -> RTP to `session.url`. `push_to_talk`: send silence until
/// `transmit` is set.
pub fn start_talk(session: &TalkbackSession, mic_id: &str, push_to_talk: bool) -> Result<Mic> {
    if !session.codec.eq_ignore_ascii_case("opus") {
        bail!("the doorbell asks for {} audio; Porchlight sends Opus only", session.codec);
    }
    let target = parse_rtp_target(&session.url)?;
    let rate = match session.sampling_rate {
        8000 | 12000 | 16000 | 24000 | 48000 => session.sampling_rate,
        _ => 48000,
    };
    start(mic_id.to_string(), rate, Some(target), push_to_talk)
}

pub fn start_mic_test(mic_id: &str) -> Result<Mic> {
    start(mic_id.to_string(), 48000, None, false)
}

fn start(mic_id: String, rate: u32, target: Option<String>, push_to_talk: bool) -> Result<Mic> {
    let stop = Arc::new(AtomicBool::new(false));
    let muted = Arc::new(AtomicBool::new(false));
    let transmit = Arc::new(AtomicBool::new(!push_to_talk));
    let (s2, m2, t2) = (stop.clone(), muted.clone(), transmit.clone());
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<()>>();
    let thread = std::thread::Builder::new()
        .name("porchlight-mic".into())
        .spawn(move || {
            if let Err(e) = capture_loop(&mic_id, rate, target, s2, m2, t2, &ready_tx) {
                log::warn!("microphone: {e:#}");
                let _ = ready_tx.send(Err(e));
            }
            post(Cmd::MicLevel { level: 0.0 });
        })?;
    match ready_rx.recv_timeout(Duration::from_secs(5)) {
        Ok(Ok(())) => Ok(Mic { stop, muted, transmit, thread: Some(thread) }),
        Ok(Err(e)) => Err(e),
        Err(_) => {
            stop.store(true, Ordering::SeqCst);
            bail!("the microphone did not start")
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn capture_loop(
    mic_id: &str,
    rate: u32,
    target: Option<String>,
    stop: Arc<AtomicBool>,
    muted: Arc<AtomicBool>,
    transmit: Arc<AtomicBool>,
    ready: &std::sync::mpsc::Sender<Result<()>>,
) -> Result<()> {
    com_init();
    let sock = match &target {
        Some(t) => {
            let s = std::net::UdpSocket::bind("0.0.0.0:0")?;
            s.connect(t)?;
            Some(s)
        }
        None => None,
    };
    let mut enc = if target.is_some() { Some(OpusEncoder::new(rate as i32)?) } else { None };
    let seed = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos() & 0xffff_ffff) as u32;
    let mut rtp = RtpPacketizer::new(111, seed ^ 0x5a5a_1234, (seed >> 16) as u16, seed.rotate_left(7));
    unsafe {
        let en: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let dev = if mic_id.is_empty() { en.GetDefaultAudioEndpoint(eCapture, eCommunications)? } else { en.GetDevice(&HSTRING::from(mic_id))? };
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        if let Ok(c2) = client.cast::<IAudioClient2>() {
            let props = AudioClientProperties {
                cbSize: std::mem::size_of::<AudioClientProperties>() as u32,
                bIsOffload: false.into(),
                eCategory: AudioCategory_Communications,
                Options: AUDCLNT_STREAMOPTIONS_NONE,
            };
            if let Err(e) = c2.SetClientProperties(&props) {
                log::debug!("communications category: {e}");
            }
        }
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: 1,
            nSamplesPerSec: rate,
            nAvgBytesPerSec: rate * 2,
            nBlockAlign: 2,
            wBitsPerSample: 16,
            cbSize: 0,
        };
        client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY,
            400_000,
            0,
            &fmt,
            None,
        )?;
        let cap: IAudioCaptureClient = client.GetService()?;
        client.Start()?;
        let _ = ready.send(Ok(()));
        let frame = (rate / 50) as usize; // 20 ms
        let mut pending: Vec<i16> = Vec::with_capacity(frame * 4);
        let mut last_level = Instant::now();
        let mut peak = 0f32;
        let mut first = true;
        while !stop.load(Ordering::SeqCst) {
            std::thread::sleep(Duration::from_millis(10));
            let mut n = cap.GetNextPacketSize()?;
            while n > 0 {
                let mut data: *mut u8 = std::ptr::null_mut();
                let mut frames = 0u32;
                let mut flags = 0u32;
                cap.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
                let silent = flags & (AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0;
                if silent || data.is_null() {
                    pending.extend(std::iter::repeat(0i16).take(frames as usize));
                } else {
                    pending.extend_from_slice(std::slice::from_raw_parts(data as *const i16, frames as usize));
                }
                cap.ReleaseBuffer(frames)?;
                n = cap.GetNextPacketSize()?;
            }
            while pending.len() >= frame {
                let mut chunk: Vec<i16> = pending.drain(..frame).collect();
                let quiet = muted.load(Ordering::SeqCst) || !transmit.load(Ordering::SeqCst);
                if quiet {
                    chunk.iter_mut().for_each(|s| *s = 0);
                }
                let rms = (chunk.iter().map(|&s| (s as f32 / 32768.0).powi(2)).sum::<f32>() / chunk.len() as f32).sqrt();
                peak = peak.max((rms * 4.0).min(1.0));
                if let (Some(enc), Some(sock)) = (enc.as_mut(), sock.as_ref()) {
                    let pkt = enc.encode(&chunk)?;
                    let _ = sock.send(&rtp.packet(&pkt, 960, first));
                    first = false;
                }
            }
            if last_level.elapsed() >= Duration::from_millis(100) {
                post(Cmd::MicLevel { level: peak });
                peak = 0.0;
                last_level = Instant::now();
            }
        }
        let _ = client.Stop();
    }
    Ok(())
}
