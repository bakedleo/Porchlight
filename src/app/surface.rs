//! A live video area: a child window mpv draws into, the mpv player, the overlay drawn on top,
//! digital zoom, and the reconnect / no-picture watchdog. Camera windows
//! each own one.
//!
//! The video window is disabled, so mouse input goes to its parent (the camera window or tile),
//! which owns the overlay's buttons.

use porchlight::core::clip::ClipData;
use crate::app::mpv::Player;
use crate::app::overlay::Scene;
use crate::app::sys::{mono_ms, wide};
use anyhow::{bail, Result};
use porchlight::core::zoom::Zoom;
use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

pub const WM_MPV: u32 = WM_APP + 1;
/// How long a stream may load before the watchdog says so and reloads it.
pub const WATCHDOG_MS: u64 = 15_000;
pub const NO_PICTURE: &str = "No picture after 15 s, retrying. Check that RTSP is on for this camera in Protect.";

const VIDEO_CLASS: &str = "PorchlightVideo";

thread_local! {
    /// Scenes painted with GDI when there is no mpv (keyed by video window).
    static FALLBACK: RefCell<HashMap<isize, Scene>> = RefCell::new(HashMap::new());
}

/// Where a recording's playback is.
#[derive(Default)]
pub struct ClipPlay {
    /// It plays the small version; the full one is still to come (or, if it ended before, is `better`).
    pub small: bool,
    pub better: Option<std::sync::Arc<ClipData>>,
    pub pos: f64,
    pub duration: f64,
    pub paused: bool,
    pub ended: bool,
    /// Why it cannot be played (taken by the window).
    pub error: Option<String>,
}

struct Wake {
    hwnd: isize,
    tag: usize,
}

pub struct Surface {
    pub name: String,
    pub video: HWND,
    pub player: Option<Player>,
    /// Player creation error (no libmpv).
    pub broken: Option<String>,
    pub notice: Option<String>,
    pub url: Option<String>,
    pub retry_at: Option<u64>,
    pub waiting_since: Option<u64>,
    pub playing: bool,
    /// Failed tries in a row to play `url`.
    pub failed: u32,
    pub muted: bool,
    pub zoom: Zoom,
    /// Width / height of the picture (a guess until the stream says).
    pub aspect: f64,
    pub w: i32,
    pub h: i32,
    /// Plays a recording instead of live video.
    pub clip: Option<ClipPlay>,
    last_ass: String,
    wake: Box<Wake>,
}

pub fn register() {
    thread_local!(static DONE: RefCell<bool> = const { RefCell::new(false) });
    DONE.with(|d| {
        if *d.borrow() {
            return;
        }
        unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let vcls = wide(VIDEO_CLASS);
            let vc = WNDCLASSEXW {
                cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(video_proc),
                hInstance: hinst.into(),
                hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                lpszClassName: PCWSTR(vcls.as_ptr()),
                ..Default::default()
            };
            RegisterClassExW(&vc);
        }
        *d.borrow_mut() = true;
    });
}

impl Surface {
    /// Creates the video window inside `parent` and an idle player. mpv wakes `notify` with
    /// WM_MPV (wparam = `tag`) when it has events.
    pub fn new(parent: HWND, notify: HWND, tag: usize, muted: bool, name: &str, aspect: f64, clip: bool) -> Surface {
        register();
        let video = unsafe {
            let hinst = GetModuleHandleW(None).unwrap();
            let vcls = wide(VIDEO_CLASS);
            CreateWindowExW(WINDOW_EX_STYLE::default(), PCWSTR(vcls.as_ptr()), PCWSTR::null(), WS_CHILD | WS_VISIBLE | WS_DISABLED | WS_CLIPSIBLINGS, 0, 0, 10, 10, parent, None, hinst, None).unwrap_or_default()
        };
        let wake = Box::new(Wake { hwnd: notify.0 as isize, tag });
        let mut s = Surface {
            name: name.to_string(),
            video,
            player: None,
            broken: None,
            notice: Some("Connecting...".into()),
            url: None,
            retry_at: None,
            waiting_since: None,
            playing: false,
            failed: 0,
            muted,
            zoom: Zoom::default(),
            aspect,
            w: 10,
            h: 10,
            clip: clip.then(ClipPlay::default),
            last_ass: String::new(),
            wake,
        };
        let options = if clip { crate::app::mpv::clip_options(muted) } else { crate::app::mpv::live_options(muted) };
        match Player::new(video.0 as isize, &options) {
            Ok(p) => {
                p.set_wakeup(wakeup, &*s.wake as *const Wake as *mut std::ffi::c_void);
                s.player = Some(p);
            }
            Err(e) => {
                log::warn!("video unavailable: {e:#}");
                s.broken = Some(format!("Video unavailable: {e:#}"));
                s.notice = s.broken.clone();
            }
        }
        s
    }

    pub fn layout(&mut self, x: i32, y: i32, w: i32, h: i32) {
        self.w = w.max(1);
        self.h = h.max(1);
        unsafe {
            let _ = SetWindowPos(self.video, None, x, y, self.w, self.h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        self.apply_zoom();
    }

    /// Plays a recording. When its small version plays already, the full one takes over at the
    /// same moment. (Both end at the same time, but may start some seconds apart.)
    pub fn play_clip(&mut self, data: std::sync::Arc<ClipData>, small: bool) -> Result<()> {
        self.poll_clip();
        let (pos, duration, ended) = self.clip.as_ref().map(|c| (c.pos, c.duration, c.ended)).unwrap_or_default();
        if self.playing && ended {
            // over already: for when it is played again
            if let Some(c) = &mut self.clip {
                c.better = Some(data);
            }
            return Ok(());
        }
        if !self.playing {
            self.waiting_since = Some(mono_ms());
        }
        let left = self.playing.then_some(duration - pos);
        self.player.as_mut().ok_or_else(|| anyhow::anyhow!("no video player"))?.play_clip(data, left)?;
        if let Some(c) = &mut self.clip {
            c.small = small;
        }
        if left.is_some() {
            log::info!("{}: full quality from {pos:.1} s", self.name);
        }
        Ok(())
    }

    /// The full version that arrived after the small one had ended. True when it plays now.
    fn play_better(&mut self, left: Option<f64>) -> bool {
        let Some(c) = &mut self.clip else { return false };
        let Some(data) = c.better.take() else { return false };
        c.small = false;
        c.ended = false;
        let Some(p) = &mut self.player else { return false };
        let ok = p.play_clip(data, left).is_ok();
        // (not before: mpv would pause again at the end of the one that is over)
        p.set("pause", "no");
        ok
    }

    /// Reads where the recording is. (Asked a few times a second while its window is open.)
    pub fn poll_clip(&mut self) {
        let (Some(c), Some(p)) = (&mut self.clip, &self.player) else { return };
        if !self.playing {
            return;
        }
        let num = |k: &str| p.get(k).and_then(|v| v.parse::<f64>().ok());
        c.pos = num("time-pos").unwrap_or(c.pos);
        c.duration = num("duration").unwrap_or(c.duration);
        c.paused = p.get("pause").as_deref() == Some("yes");
        c.ended = p.get("eof-reached").as_deref() == Some("yes");
    }

    pub fn toggle_pause(&mut self) {
        self.poll_clip();
        if self.play_better(None) {
            return;
        }
        let (Some(c), Some(p)) = (&self.clip, &self.player) else { return };
        if c.ended {
            p.command(&["seek", "0", "absolute"]);
            p.set("pause", "no");
        } else {
            p.set("pause", if c.paused { "no" } else { "yes" });
        }
        self.poll_clip();
    }

    /// To `seconds` of the recording, or that far from here.
    pub fn seek(&mut self, seconds: f64, relative: bool) {
        let (Some(c), Some(p)) = (&mut self.clip, &self.player) else { return };
        if !self.playing {
            return;
        }
        let to = (if relative { c.pos + seconds } else { seconds }).clamp(0.0, c.duration.max(0.0));
        let was_ended = c.ended;
        c.pos = to;
        if was_ended && c.better.is_some() {
            let left = c.duration - to;
            self.play_better(Some(left));
            return;
        }
        p.command(&["seek", &format!("{to:.2}"), "absolute"]);
        if was_ended && to < c.duration - 0.5 {
            c.ended = false;
            p.set("pause", "no"); // mpv pauses at the end
        }
    }

    /// Starts (or restarts) playback of a stream spec from the client.
    pub fn play(&mut self, spec: &str) {
        self.url = Some(spec.to_string());
        self.retry_at = None;
        if let Some(p) = &self.player {
            crate::app::mpv::load_stream(p, spec);
            self.waiting_since = Some(mono_ms());
        }
    }

    pub fn set_notice(&mut self, n: Option<String>) {
        self.notice = n.or_else(|| self.broken.clone());
    }

    /// 0..=100 (mpv volume).
    pub fn set_volume(&mut self, v: u32) {
        if let Some(p) = &self.player {
            p.set("volume", &v.min(100).to_string());
        }
    }

    pub fn set_muted(&mut self, m: bool) {
        self.muted = m;
        if let Some(p) = &self.player {
            p.set("mute", if m { "yes" } else { "no" });
        }
    }

    /// Drains mpv's events. True when what the overlay shows may have changed.
    pub fn on_mpv(&mut self) -> bool {
        let mut events = vec![];
        if let Some(p) = &self.player {
            while let Some(e) = p.next_event() {
                events.push(e);
            }
        }
        let mut changed = false;
        for (id, extra) in events {
            match id {
                crate::app::mpv::EV_PLAYBACK_RESTART => {
                    self.waiting_since = None;
                    if !self.playing {
                        log::info!("{}: picture", self.name);
                    }
                    self.playing = true;
                    self.failed = 0;
                    self.notice = None;
                    if let Some(a) = self.player.as_ref().and_then(|p| p.get("video-params/aspect")).and_then(|a| a.parse::<f64>().ok()) {
                        if a > 0.1 && (a - self.aspect).abs() > 0.001 {
                            self.aspect = a;
                            self.apply_zoom();
                        }
                    }
                    changed = true;
                }
                crate::app::mpv::EV_END_FILE => {
                    if let Some((reason, err)) = extra {
                        if reason == crate::app::mpv::END_REASON_ERROR || reason == crate::app::mpv::END_REASON_EOF {
                            let why = if reason == crate::app::mpv::END_REASON_ERROR { self.player.as_ref().map(|p| p.error_text(err)).unwrap_or_default() } else { "stream ended".into() };
                            if let Some(c) = &mut self.clip {
                                c.error = Some(why);
                                self.waiting_since = None;
                                continue;
                            }
                            log::info!("{}: video stopped ({why}), retrying", self.name);
                            self.notice = Some(format!("Video lost ({why}). Retrying..."));
                            self.playing = false;
                            self.failed += 1;
                            self.retry_at = Some(mono_ms() + 3000);
                            self.waiting_since = None;
                            changed = true;
                        }
                    }
                }
                _ => {}
            }
        }
        changed
    }

    /// Retries playback when due; reloads when no picture comes. True when the notice changed.
    pub fn tick(&mut self, now: u64) -> bool {
        let mut changed = false;
        if let (Some(at), Some(url)) = (self.retry_at, self.url.clone()) {
            if now >= at {
                self.retry_at = None;
                if let Some(p) = &self.player {
                    crate::app::mpv::load_stream(p, &url);
                    self.waiting_since = Some(now);
                }
            }
        }
        if let (Some(since), Some(url)) = (self.waiting_since, self.url.clone()) {
            if now >= since + WATCHDOG_MS {
                log::info!("{}: no picture after {} s, reloading", self.name, WATCHDOG_MS / 1000);
                self.notice = Some(NO_PICTURE.into());
                self.failed += 1;
                changed = true;
                if let Some(p) = &self.player {
                    crate::app::mpv::load_stream(p, &url);
                }
                self.waiting_since = Some(now);
            }
        }
        changed
    }

    /// Shows `scene` over the video (mpv's OSD, or GDI without mpv).
    pub fn show(&mut self, scene: &Scene) {
        match &self.player {
            Some(p) => {
                let ass = scene.to_ass();
                let key = format!("{}x{}\n{ass}", scene.w, scene.h);
                if key != self.last_ass {
                    let (w, h) = (scene.w.max(1).to_string(), scene.h.max(1).to_string());
                    p.command(&["osd-overlay", "1", "ass-events", &ass, &w, &h, "0", "no", "no"]);
                    self.last_ass = key;
                }
            }
            None => {
                FALLBACK.with(|f| f.borrow_mut().insert(self.video.0 as isize, scene.clone()));
                unsafe {
                    let _ = InvalidateRect(self.video, None, false);
                }
            }
        }
    }

    pub fn apply_zoom(&self) {
        if let Some(p) = &self.player {
            let (z, x, y) = self.zoom.mpv();
            p.set("video-zoom", &format!("{z:.4}"));
            p.set("video-pan-x", &format!("{x:.5}"));
            p.set("video-pan-y", &format!("{y:.5}"));
        }
    }

    /// Zooms by `factor` around window pixel (x, y) of the video area.
    pub fn zoom_at(&mut self, factor: f64, x: i32, y: i32) {
        self.zoom.zoom_at(factor, x as f64, y as f64, self.w as f64, self.h as f64, self.aspect);
        self.apply_zoom();
    }

    pub fn pan(&mut self, dx: i32, dy: i32) {
        self.zoom.pan(dx as f64, dy as f64, self.w as f64, self.h as f64, self.aspect);
        self.apply_zoom();
    }

    pub fn reset_zoom(&mut self) {
        self.zoom = Zoom::default();
        self.apply_zoom();
    }

    /// Saves the current picture (full stream resolution) as a JPEG in `dir`.
    pub fn snapshot(&self, dir: &Path, taken: chrono::DateTime<chrono::Local>) -> Result<PathBuf> {
        let Some(p) = &self.player else { bail!("no video") };
        if !self.playing {
            bail!("there is no picture yet");
        }
        let safe: String = self.name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).collect();
        let path = dir.join(format!("{} {}.jpg", safe.trim(), taken.format("%Y-%m-%d %H.%M.%S")));
        p.command_ok(&["screenshot-to-file", &path.display().to_string(), "video"])?;
        if !path.exists() {
            bail!("mpv did not write the picture");
        }
        Ok(path)
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        self.player = None; // stops mpv (and its wakeups) before the window and Wake go
        FALLBACK.with(|f| f.borrow_mut().remove(&(self.video.0 as isize)));
        unsafe {
            if IsWindow(self.video).as_bool() {
                let _ = DestroyWindow(self.video);
            }
        }
    }
}

unsafe extern "C" fn wakeup(data: *mut std::ffi::c_void) {
    let w = &*(data as *const Wake);
    let _ = PostMessageW(HWND(w.hwnd as *mut _), WM_MPV, WPARAM(w.tag), LPARAM(0));
}

unsafe extern "system" fn video_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let dc = BeginPaint(hwnd, &mut ps);
            let mut cr = RECT::default();
            let _ = GetClientRect(hwnd, &mut cr);
            let buf = crate::app::gdi::Buffer::new(dc, cr.right, cr.bottom);
            let painted = FALLBACK.with(|f| {
                if let Some(s) = f.borrow().get(&(hwnd.0 as isize)) {
                    s.paint_gdi(buf.dc);
                    true
                } else {
                    false
                }
            });
            if !painted {
                crate::app::gdi::fill(buf.dc, cr, COLORREF(0));
            }
            buf.blit(dc, cr.right, cr.bottom);
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

/// Copies a picture file to the clipboard (as a bitmap and as PNG), from a background thread.
pub fn copy_picture_async(path: PathBuf) {
    std::thread::spawn(move || {
        let r = (|| -> Result<(Vec<u8>, Vec<u8>)> {
            let img = image::open(&path)?.to_rgba8();
            let (w, h) = img.dimensions();
            // CF_DIB: BITMAPINFOHEADER + bottom-up BGRA rows
            let mut dib = Vec::with_capacity(40 + (w * h * 4) as usize);
            dib.extend_from_slice(&40u32.to_le_bytes());
            dib.extend_from_slice(&(w as i32).to_le_bytes());
            dib.extend_from_slice(&(h as i32).to_le_bytes());
            dib.extend_from_slice(&1u16.to_le_bytes());
            dib.extend_from_slice(&32u16.to_le_bytes());
            dib.extend_from_slice(&0u32.to_le_bytes()); // BI_RGB
            dib.extend_from_slice(&(w * h * 4).to_le_bytes());
            dib.extend_from_slice(&[0u8; 16]);
            for y in (0..h).rev() {
                for x in 0..w {
                    let p = img.get_pixel(x, y).0;
                    dib.extend_from_slice(&[p[2], p[1], p[0], 255]);
                }
            }
            let mut png = Vec::new();
            img.write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png)?;
            Ok((dib, png))
        })();
        match r {
            Ok((dib, png)) => crate::app::ui_queue::post(crate::app::ui_queue::Cmd::Clipboard { dib, png }),
            Err(e) => log::warn!("snapshot to clipboard: {e:#}"),
        }
    });
}

/// Puts a DIB (and PNG bytes) on the clipboard. UI thread.
pub fn set_clipboard_picture(owner: HWND, dib: &[u8], png: &[u8]) -> Result<()> {
    use windows::Win32::System::DataExchange::*;
    use windows::Win32::System::Memory::*;
    unsafe {
        OpenClipboard(owner)?;
        let _ = EmptyClipboard();
        let put = |fmt: u32, data: &[u8]| -> Result<()> {
            let h = GlobalAlloc(GMEM_MOVEABLE, data.len())?;
            let p = GlobalLock(h) as *mut u8;
            std::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len());
            let _ = GlobalUnlock(h);
            SetClipboardData(fmt, HANDLE(h.0))?;
            Ok(())
        };
        let r1 = put(8 /* CF_DIB */, dib);
        let png_fmt = RegisterClipboardFormatW(PCWSTR(wide("PNG").as_ptr()));
        if png_fmt != 0 {
            let _ = put(png_fmt, png);
        }
        let _ = CloseClipboard();
        r1
    }
}
