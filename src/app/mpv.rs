//! libmpv, loaded at run time from libmpv-2.dll next to the exe (so a missing DLL gives a clear
//! message instead of a failed start). Also exposes the Opus encoder the same DLL exports.

use anyhow::{anyhow, bail, Result};
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use porchlight::core::clip::ClipData;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock};

#[repr(C)]
pub struct MpvEvent {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct MpvEndFile {
    pub reason: c_int,
    pub error: c_int,
}

pub const EV_NONE: c_int = 0;
pub const EV_END_FILE: c_int = 7;
pub const EV_PLAYBACK_RESTART: c_int = 21;
pub const END_REASON_EOF: c_int = 0;
pub const END_REASON_ERROR: c_int = 4;

type Handle = *mut c_void;

/// `mpv_stream_cb_info`: how mpv reads from a stream of ours.
#[repr(C)]
struct StreamInfo {
    cookie: *mut c_void,
    read: Option<unsafe extern "C" fn(*mut c_void, *mut u8, u64) -> i64>,
    seek: Option<unsafe extern "C" fn(*mut c_void, i64) -> i64>,
    size: Option<unsafe extern "C" fn(*mut c_void) -> i64>,
    close: Option<unsafe extern "C" fn(*mut c_void)>,
    cancel: Option<unsafe extern "C" fn(*mut c_void)>,
}
type StreamOpen = unsafe extern "C" fn(*mut c_void, *mut c_char, *mut StreamInfo) -> c_int;
const ERROR_UNSUPPORTED: i64 = -18;

/// One opening of a clip by mpv.
struct ClipReader {
    data: Arc<ClipData>,
    pos: AtomicU64,
    cancelled: AtomicBool,
}

/// Runs a stream callback; a panic must not cross into mpv.
fn guard(f: impl FnOnce() -> i64) -> i64 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or(-1)
}

unsafe extern "C" fn clip_open(user: *mut c_void, _uri: *mut c_char, info: *mut StreamInfo) -> c_int {
    let p = user as *const ClipData;
    Arc::increment_strong_count(p);
    let r = Box::new(ClipReader { data: Arc::from_raw(p), pos: AtomicU64::new(0), cancelled: AtomicBool::new(false) });
    let i = &mut *info;
    i.cookie = Box::into_raw(r) as *mut c_void;
    i.read = Some(clip_read);
    i.seek = Some(clip_seek);
    i.size = Some(clip_size);
    i.close = Some(clip_close);
    i.cancel = Some(clip_cancel);
    0
}

unsafe extern "C" fn clip_read(c: *mut c_void, buf: *mut u8, n: u64) -> i64 {
    let r = &*(c as *const ClipReader);
    guard(|| {
        let out = std::slice::from_raw_parts_mut(buf, n as usize);
        match r.data.read(r.pos.load(Relaxed), out, &|| r.cancelled.load(Relaxed)) {
            Some(got) => {
                r.pos.fetch_add(got as u64, Relaxed);
                got as i64
            }
            None => -1,
        }
    })
}

unsafe extern "C" fn clip_seek(c: *mut c_void, to: i64) -> i64 {
    let r = &*(c as *const ClipReader);
    r.pos.store(to.max(0) as u64, Relaxed);
    to
}

unsafe extern "C" fn clip_size(c: *mut c_void) -> i64 {
    let r = &*(c as *const ClipReader);
    guard(|| r.data.total().map(|t| t as i64).unwrap_or(ERROR_UNSUPPORTED))
}

unsafe extern "C" fn clip_close(c: *mut c_void) {
    drop(Box::from_raw(c as *mut ClipReader));
}

unsafe extern "C" fn clip_cancel(c: *mut c_void) {
    let r = &*(c as *const ClipReader);
    r.cancelled.store(true, Relaxed);
    r.data.wake();
}

pub struct Api {
    _lib: Library,
    create: unsafe extern "C" fn() -> Handle,
    initialize: unsafe extern "C" fn(Handle) -> c_int,
    set_option_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    set_property_string: unsafe extern "C" fn(Handle, *const c_char, *const c_char) -> c_int,
    get_property_string: unsafe extern "C" fn(Handle, *const c_char) -> *mut c_char,
    free: unsafe extern "C" fn(*mut c_void),
    command: unsafe extern "C" fn(Handle, *const *const c_char) -> c_int,
    wait_event: unsafe extern "C" fn(Handle, f64) -> *mut MpvEvent,
    set_wakeup_callback: unsafe extern "C" fn(Handle, Option<unsafe extern "C" fn(*mut c_void)>, *mut c_void),
    terminate_destroy: unsafe extern "C" fn(Handle),
    error_string: unsafe extern "C" fn(c_int) -> *const c_char,
    stream_cb_add_ro: Option<unsafe extern "C" fn(Handle, *const c_char, *mut c_void, StreamOpen) -> c_int>,
    // Opus (exported by the same DLL)
    opus_encoder_create: Option<unsafe extern "C" fn(i32, c_int, c_int, *mut c_int) -> *mut c_void>,
    opus_encode: Option<unsafe extern "C" fn(*mut c_void, *const i16, c_int, *mut u8, i32) -> i32>,
    opus_encoder_destroy: Option<unsafe extern "C" fn(*mut c_void)>,
}

unsafe impl Send for Api {}
unsafe impl Sync for Api {}

static API: OnceLock<Result<Api, String>> = OnceLock::new();

pub fn api() -> Result<&'static Api> {
    API.get_or_init(|| load().map_err(|e| format!("{e:#}"))).as_ref().map_err(|e| anyhow!("{e}"))
}

fn load() -> Result<Api> {
    let path = crate::app::sys::exe_dir().join("libmpv-2.dll");
    let lib = unsafe { Library::new(&path) }.map_err(|e| anyhow!("cannot load {}: {e}", path.display()))?;
    unsafe {
        macro_rules! sym {
            ($n:literal) => {
                *lib.get(concat!($n, "\0").as_bytes()).map_err(|e| anyhow!("libmpv-2.dll lacks {}: {e}", $n))?
            };
        }
        macro_rules! opt {
            ($n:literal) => {
                lib.get(concat!($n, "\0").as_bytes()).ok().map(|s| *s)
            };
        }
        Ok(Api {
            create: sym!("mpv_create"),
            initialize: sym!("mpv_initialize"),
            set_option_string: sym!("mpv_set_option_string"),
            set_property_string: sym!("mpv_set_property_string"),
            get_property_string: sym!("mpv_get_property_string"),
            free: sym!("mpv_free"),
            command: sym!("mpv_command"),
            wait_event: sym!("mpv_wait_event"),
            set_wakeup_callback: sym!("mpv_set_wakeup_callback"),
            terminate_destroy: sym!("mpv_terminate_destroy"),
            error_string: sym!("mpv_error_string"),
            stream_cb_add_ro: opt!("mpv_stream_cb_add_ro"),
            opus_encoder_create: opt!("opus_encoder_create"),
            opus_encode: opt!("opus_encode"),
            opus_encoder_destroy: opt!("opus_encoder_destroy"),
            _lib: lib,
        })
    }
}

fn cs(s: &str) -> CString {
    CString::new(s.replace('\0', "")).unwrap()
}

/// One mpv player instance.
pub struct Player {
    h: Handle,
    api: &'static Api,
    /// The clips it reads from: must outlive the player.
    clips: Vec<Arc<ClipData>>,
}

unsafe impl Send for Player {}

impl Player {
    /// Creates a player drawing into `wid` (0 = audio only), with options set before init.
    pub fn new(wid: isize, options: &[(&str, &str)]) -> Result<Player> {
        let api = api()?;
        let h = unsafe { (api.create)() };
        if h.is_null() {
            bail!("mpv_create failed");
        }
        let p = Player { h, api, clips: vec![] };
        if wid != 0 {
            p.set_option("wid", &wid.to_string())?;
        }
        for (k, v) in options {
            if let Err(e) = p.set_option(k, v) {
                log::debug!("mpv option {k}={v}: {e}");
            }
        }
        // Troubleshooting: PORCHLIGHT_MPV_LOG=1 writes mpv-<n>.log next to porchlight.log (stream URLs are in it).
        if std::env::var_os("PORCHLIGHT_MPV_LOG").is_some() {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let path = crate::app::sys::data_dir().join(format!("mpv-{n}.log"));
            let _ = p.set_option("log-file", &path.display().to_string());
            let _ = p.set_option("msg-level", "all=v");
        }
        let r = unsafe { (api.initialize)(h) };
        if r < 0 {
            bail!("mpv_initialize: {}", p.err(r));
        }
        Ok(p)
    }

    fn err(&self, code: c_int) -> String {
        unsafe { CStr::from_ptr((self.api.error_string)(code)).to_string_lossy().into_owned() }
    }

    pub fn set_option(&self, k: &str, v: &str) -> Result<()> {
        let r = unsafe { (self.api.set_option_string)(self.h, cs(k).as_ptr(), cs(v).as_ptr()) };
        if r < 0 {
            bail!("{}", self.err(r));
        }
        Ok(())
    }

    pub fn set(&self, k: &str, v: &str) {
        let r = unsafe { (self.api.set_property_string)(self.h, cs(k).as_ptr(), cs(v).as_ptr()) };
        if r < 0 {
            log::debug!("mpv set {k}={v}: {}", self.err(r));
        }
    }

    pub fn get(&self, k: &str) -> Option<String> {
        unsafe {
            let p = (self.api.get_property_string)(self.h, cs(k).as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p as *mut c_void);
            Some(s)
        }
    }

    pub fn command(&self, args: &[&str]) {
        let owned: Vec<CString> = args.iter().map(|a| cs(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let r = unsafe { (self.api.command)(self.h, ptrs.as_ptr()) };
        if r < 0 {
            log::debug!("mpv command {args:?}: {}", self.err(r));
        }
    }

    /// Runs a command and reports mpv's error, if any.
    pub fn command_ok(&self, args: &[&str]) -> Result<()> {
        let owned: Vec<CString> = args.iter().map(|a| cs(a)).collect();
        let mut ptrs: Vec<*const c_char> = owned.iter().map(|c| c.as_ptr()).collect();
        ptrs.push(std::ptr::null());
        let r = unsafe { (self.api.command)(self.h, ptrs.as_ptr()) };
        if r < 0 {
            bail!("{}", self.err(r));
        }
        Ok(())
    }

    /// Plays a clip from memory, from the start or with `left` seconds to go.
    pub fn play_clip(&mut self, data: Arc<ClipData>, left: Option<f64>) -> Result<()> {
        let add = self.api.stream_cb_add_ro.ok_or_else(|| anyhow!("this libmpv-2.dll cannot play from memory"))?;
        let name = format!("porchclip{}", self.clips.len());
        let r = unsafe { add(self.h, cs(&name).as_ptr(), Arc::as_ptr(&data) as *mut c_void, clip_open) };
        if r < 0 {
            bail!("{}", self.err(r));
        }
        self.clips.push(data);
        self.set("start", &left.map(|l| format!("-{:.3}", l.max(0.05))).unwrap_or("none".into()));
        self.command_ok(&["loadfile", &format!("{name}://clip"), "replace"])
    }

    pub fn load(&self, url: &str) {
        self.command(&["loadfile", url, "replace"]);
    }

    /// Calls `cb(data)` from an mpv thread whenever events are waiting.
    pub fn set_wakeup(&self, cb: unsafe extern "C" fn(*mut c_void), data: *mut c_void) {
        unsafe { (self.api.set_wakeup_callback)(self.h, Some(cb), data) }
    }

    /// Next waiting event (non-blocking): (event id, end-file reason/error if END_FILE).
    pub fn next_event(&self) -> Option<(c_int, Option<(c_int, c_int)>)> {
        unsafe {
            let e = (self.api.wait_event)(self.h, 0.0);
            if e.is_null() || (*e).event_id == EV_NONE {
                return None;
            }
            let id = (*e).event_id;
            let extra = if id == EV_END_FILE && !(*e).data.is_null() {
                let ef = &*((*e).data as *const MpvEndFile);
                Some((ef.reason, ef.error))
            } else {
                None
            };
            Some((id, extra))
        }
    }

    pub fn error_text(&self, code: c_int) -> String {
        self.err(code)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe {
            (self.api.set_wakeup_callback)(self.h, None, std::ptr::null_mut());
        }
        // Not on this thread. mpv ends its sound output on the thread that calls this, and that
        // includes a CoUninitialize for a CoInitializeEx it made on a thread of its own. On the UI
        // thread each closed window took one of ours; once none was left, Windows unloaded the
        // taskbar object winit keeps, and opening Settings or the history crashed.
        let (h, destroy) = (self.h as usize, self.api.terminate_destroy);
        let end = move || unsafe {
            use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED); // the one mpv gives back
            destroy(h as *mut _);
        };
        match std::thread::Builder::new().name("mpv-end".into()).spawn(end) {
            Ok(t) => {
                let _ = t.join();
            }
            Err(e) => {
                // left running: better than a crash later
                log::error!("cannot end a player: {e}");
                std::mem::forget(std::mem::take(&mut self.clips));
            }
        }
    }
}

/// mpv options for a low-latency live camera tile.
pub fn live_options(muted: bool) -> Vec<(&'static str, &'static str)> {
    vec![
        ("vo", "gpu"),
        ("gpu-api", "d3d11"),
        ("hwdec", "d3d11va,auto-safe"),
        ("profile", "low-latency"),
        ("cache", "no"),
        ("demuxer-lavf-o", lavf_opts()),
        ("demuxer-lavf-probe-info", "nostreams"),
        ("demuxer-lavf-analyzeduration", "0.4"),
        ("video-latency-hacks", "yes"),
        ("interpolation", "no"),
        ("network-timeout", "10"),
        ("keep-open", "no"),
        ("idle", "yes"),
        ("force-window", "yes"),
        ("osc", "no"),
        ("osd-level", "0"),
        ("input-default-bindings", "no"),
        ("input-vo-keyboard", "no"),
        ("input-cursor", "no"),
        ("input-cursor-passthrough", "yes"),
        ("cursor-autohide", "no"),
        ("keepaspect", "yes"),
        ("background-color", "#000000"),
        ("background", "color"),
        ("mute", if muted { "yes" } else { "no" }),
        ("audio-client-name", "Porchlight"),
        ("terminal", "no"),
        ("ytdl", "no"),
        ("load-scripts", "no"),
        ("config", "no"),
    ]
}

/// mpv options for a recording: no low-latency shortcuts, and it stays on its last picture.
pub fn clip_options(muted: bool) -> Vec<(&'static str, &'static str)> {
    let live_only = ["profile", "demuxer-lavf-o", "demuxer-lavf-probe-info", "demuxer-lavf-analyzeduration", "video-latency-hacks", "keep-open", "cache"];
    let mut v: Vec<_> = live_options(muted).into_iter().filter(|(k, _)| !live_only.contains(k)).collect();
    // it is in memory already: mpv need not keep a copy
    v.extend([("keep-open", "yes"), ("cache", "no"), ("demuxer", "lavf"), ("hr-seek", "yes")]);
    v
}

/// Opus encoder from libmpv-2.dll (mono, 16-bit).
pub struct OpusEncoder {
    enc: *mut c_void,
    api: &'static Api,
    #[allow(dead_code)]
    pub rate: i32,
}

unsafe impl Send for OpusEncoder {}

impl OpusEncoder {
    pub fn new(rate: i32) -> Result<OpusEncoder> {
        let api = api()?;
        let create = api.opus_encoder_create.ok_or_else(|| anyhow!("this libmpv-2.dll has no Opus encoder"))?;
        let mut err: c_int = 0;
        let enc = unsafe { create(rate, 1, 2048 /* OPUS_APPLICATION_VOIP */, &mut err) };
        if enc.is_null() || err != 0 {
            bail!("opus_encoder_create failed ({err})");
        }
        Ok(OpusEncoder { enc, api, rate })
    }

    /// Encodes one frame (`pcm.len()` must be 2.5/5/10/20/40/60 ms worth of samples).
    pub fn encode(&mut self, pcm: &[i16]) -> Result<Vec<u8>> {
        let enc = self.api.opus_encode.ok_or_else(|| anyhow!("no opus_encode"))?;
        let mut out = vec![0u8; 1500];
        let n = unsafe { enc(self.enc, pcm.as_ptr(), pcm.len() as c_int, out.as_mut_ptr(), out.len() as i32) };
        if n < 0 {
            bail!("opus_encode failed ({n})");
        }
        out.truncate(n as usize);
        Ok(out)
    }
}

impl Drop for OpusEncoder {
    fn drop(&mut self) {
        if let Some(d) = self.api.opus_encoder_destroy {
            unsafe { d(self.enc) }
        }
    }
}

const LAVF_BASE: &str = "rtsp_transport=tcp,fflags=+nobuffer";

fn lavf_opts() -> &'static str {
    LAVF_BASE
}

/// Loads a stream spec from the client: "url" or "url\u{2}ca-file\u{2}cert-name". With a CA file,
/// FFmpeg's TLS trusts only the pinned console certificate and checks it carries that name
/// (the RTSP layer passes these options on to its TLS connection).
pub fn load_stream(p: &Player, spec: &str) {
    let mut parts = spec.split('\u{2}');
    let url = parts.next().unwrap_or("");
    let opts = match (parts.next(), parts.next()) {
        (Some(ca), Some(name)) => format!("{LAVF_BASE},ca_file=[{}],verifyhost=[{name}]", ca.replace('\\', "/")),
        _ => LAVF_BASE.to_string(),
    };
    p.set("demuxer-lavf-o", &opts);
    p.load(url);
}
