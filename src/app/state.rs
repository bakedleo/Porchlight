//! The app: owns settings, the Protect client, the camera windows, doorbell call and
//! updates, and handles every queued command on the UI thread.

use crate::app::flyout::{self, FlyCam, FlyState, StatusKind};
use crate::app::audio::{self, Mic, Sound};
use crate::app::camview::{self, Btn, CallState, View, ViewRc};
use crate::app::client::StreamPick;
use crate::app::client::{Client, ConnConfig, ConnStatus, ToUi};
use crate::app::recordings::Recordings;
use crate::app::sys::{self, mono_ms, now_ms};
use crate::app::theme;
use crate::app::tray::{self, MenuItem, Status};
use crate::app::popupstack;
use crate::app::ui_queue::{post, stack_seen, Cmd, StackInfo, STACK, WIN_RECTS, WORK_AREAS};
use crate::app::updater::{self, UpdateMsg};
use porchlight::core::clip::{clip_range, ClipData};
use porchlight::core::events::{AlertChange, AlertRuns, EventEngine, Left};
use porchlight::core::lifecycle::{PopupLife, Tick};
use porchlight::core::misc::{parse_hotkey, History, HistoryEntry, MISSED, RINGING};
use porchlight::core::model::{AlertType, Camera, ProtectEvent};
use porchlight::core::placement::{self, MoveOutcome, PopupSlot, Rect};
use porchlight::core::rules::{match_rule, Action, Rule, ScheduleWindow, StreamQuality};
use porchlight::core::settings::{Settings, UpdateChannel, UpdateMode};
use porchlight::core::shared_stack::{self, Member, Values};
use porchlight::core::snooze::{self, FOREVER};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

const HISTORY_MAX: usize = 200;

const M_CLOSE_WINDOWS: u32 = 2;
const M_SNOOZE_15: u32 = 10;
const M_SNOOZE_60: u32 = 11;
const M_SNOOZE_FOREVER: u32 = 12;
const M_RESUME: u32 = 13;
const M_HISTORY: u32 = 20;
const M_SETTINGS: u32 = 22;
const M_UPDATE_NOW: u32 = 30;
const M_QUIT: u32 = 99;
const M_CAM: u32 = 1000;
const M_LIVE_CAM: u32 = 3000;
const M_VIEW: u32 = 4000;

pub const HK_DISMISS: i32 = 3;
pub const HK_SNOOZE: i32 = 4;
pub const HK_ANSWER: i32 = 5;

pub struct Ring {
    pub view: u64,
    pub camera: String,
    pub until: u64,
    /// Its line in the history (its time).
    pub line: i64,
}

#[derive(Default)]
pub struct UpdateState {
    pub status: String,
    pub available: Option<String>,
    pub ready: Option<(String, String)>,
    pub install_when_ready: bool,
    /// "Check now" was used: nothing installs by itself until Settings is closed.
    pub asked: bool,
    /// Release notes of the available version (markdown, shown as plain text).
    pub notes: String,
    pub next_check: u64,
    pub checking: bool,
}

pub struct Args {
    pub demo: bool,
    pub after_update: Option<u32>,
    /// Cameras whose windows were open before an update.
    pub reopen: Vec<String>,
}

pub struct App {
    pub settings: Settings,
    pub settings_path: PathBuf,
    pub rt: Arc<tokio::runtime::Runtime>,
    pub client: Client,
    pub status: ConnStatus,
    pub cameras: Vec<Camera>,
    pub engine: EventEngine,
    pub views: BTreeMap<u64, ViewRc>,
    next_id: u64,
    seq: u64,
    /// camera -> its window (one per camera)
    pub cam_views: HashMap<String, u64>,
    /// Windows stacked from the corner (windows dragged out are not in it). Their place is their
    /// `order`, as windows of other apps may be between them.
    pub stack: Vec<u64>,
    next_stack_check: u64,
    /// What the running alert of each camera is for.
    alerts: AlertRuns,
    /// Cameras whose window was closed during the alert that still runs: it does not open again.
    closed: HashSet<String>,
    /// (camera, rule name) -> when the rule may alert for it again.
    cooldown: HashMap<(String, String), u64>,
    pub history: History,
    next_history_save: u64,
    /// Doorbells ringing now, and the sound of the latest.
    pub rings: Vec<Ring>,
    ring_sound: Option<Sound>,
    pub talk: Option<(u64, Mic)>,
    pub mic_test: Option<Mic>,
    pub sound: Option<Sound>,
    url_cache: HashMap<(String, StreamQuality), StreamPick>,
    pub settings_win: Option<crate::SettingsWindow>,
    pub history_win: Option<crate::HistoryWindow>,
    pub update: UpdateState,
    last_toast_camera: Option<String>,
    pub hotkey_status: String,
    last_ring: HashMap<String, u64>,
    pub recordings: Recordings,
    /// How the account for recordings did when last tried, for Settings.
    pub rec_status: String,
    /// Settings were saved: try that account once connected.
    pub check_recordings: bool,
    /// The hint about recordings was shown.
    clip_hinted: bool,
    /// Past detections from the console, for the history.
    pub past: crate::app::past::Past,
    /// The picture of each line of the history window.
    pub row_pics: std::cell::RefCell<Vec<Option<crate::app::past::Pic>>>,
    pub args: Args,
    started: u64,
    after_update_signalled: bool,
    pub rule_cams: Vec<(String, String, bool)>,
    pub rule_types: Vec<(AlertType, bool)>,
    /// The schedules in the editors: of the rule, and of the quiet hours.
    pub rule_times: Vec<ScheduleWindow>,
    pub quiet_times: Vec<ScheduleWindow>,
    /// The hotkeys are off while a new one is pressed in Settings.
    pub hotkeys_off: bool,
    /// The cameras in the history's filter list, after "All cameras".
    pub filter_cams: std::cell::RefCell<Vec<String>>,
    pub demo: Option<crate::app::demo::Demo>,
    pub mic_devices: Vec<audio::Device>,
    pub speaker_devices: Vec<audio::Device>,
    /// The monitors changed; look at them then.
    displays_at: Option<u64>,
    /// The rows of the monitor list in Settings: device name and id.
    pub monitor_rows: Vec<(String, String)>,
    /// Settings changed and are written then (typing and sliders change them many times a second).
    save_at: Option<u64>,
    fly_thumbs: HashMap<String, (std::rc::Rc<flyout::Thumb>, u64)>,
    /// The Settings and history windows have the current theme on their title bars.
    pub styled: std::cell::Cell<bool>,
    fly_fetching: std::collections::HashSet<String>,
}

fn local_week_minute() -> (u8, u16) {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    (now.weekday().num_days_from_monday() as u8, (now.hour() * 60 + now.minute()) as u16)
}

impl App {
    pub fn new(rt: Arc<tokio::runtime::Runtime>, args: Args) -> App {
        let settings_path = sys::config_dir().join(if args.demo { "settings-demo.json" } else { "settings.json" });
        let mut settings = match std::fs::read_to_string(&settings_path) {
            Ok(s) => Settings::from_json(&s).unwrap_or_else(|e| {
                log::warn!("settings.json unreadable ({e}); keeping a copy and starting fresh");
                let _ = std::fs::copy(&settings_path, settings_path.with_extension("broken.json"));
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        settings.snooze.expire(now_ms()); // ran out while Porchlight was closed
        let to_ui: Arc<dyn Fn(ToUi) + Send + Sync> = Arc::new(|m| post(Cmd::Client(m)));
        theme::set_appearance(&settings.appearance);
        tray::icon_changed();
        let demo = args.demo;
        if !demo {
            crate::app::shortcuts::sync(theme::icon());
            updater::tidy(settings.updates.bad_versions.clone(), None);
        }
        let cfg = if demo { ConnConfig::default() } else { conn_config(&settings) };
        let client = Client::start(rt.clone(), cfg, to_ui);
        let recordings = make_recordings(&settings);
        let mut app = App {
            recordings,
            rec_status: String::new(),
            check_recordings: false,
            clip_hinted: false,
            past: Default::default(),
            row_pics: Default::default(),
            settings,
            settings_path,
            rt,
            client,
            status: ConnStatus::NotConfigured,
            cameras: vec![],
            engine: EventEngine::new(),
            views: BTreeMap::new(),
            next_id: 1,
            seq: 0,
            cam_views: HashMap::new(),
            stack: vec![],
            next_stack_check: 0,
            alerts: AlertRuns::default(),
            closed: HashSet::new(),
            cooldown: HashMap::new(),
            history: if demo { History::new(HISTORY_MAX) } else { load_history() },
            next_history_save: 0,
            rings: vec![],
            ring_sound: None,
            talk: None,
            mic_test: None,
            sound: None,
            url_cache: HashMap::new(),
            settings_win: None,
            history_win: None,
            update: UpdateState { next_check: mono_ms() + 20_000, ..Default::default() },
            last_toast_camera: None,
            hotkey_status: String::new(),
            last_ring: HashMap::new(),
            args,
            started: mono_ms(),
            after_update_signalled: false,
            rule_cams: vec![],
            rule_types: vec![],
            rule_times: vec![],
            quiet_times: vec![],
            hotkeys_off: false,
            filter_cams: Default::default(),
            demo: None,
            mic_devices: vec![],
            speaker_devices: vec![],
            displays_at: Some(0),
            monitor_rows: vec![],
            save_at: None,
            fly_thumbs: HashMap::new(),
            styled: std::cell::Cell::new(true),
            fly_fetching: Default::default(),
        };
        if demo {
            app.demo = Some(crate::app::demo::Demo::new());
            let cams = app.demo.as_ref().unwrap().cameras();
            app.on_client(ToUi::Cameras(cams));
            app.on_client(ToUi::Status(ConnStatus::Connected { address: "demo".into(), api: "demo API" }));
        }
        app.apply_hotkeys();
        app.refresh_work_areas();
        app
    }

    /// Writes the settings a moment from now.
    pub fn save_soon(&mut self) {
        self.save_at.get_or_insert(mono_ms() + 500);
    }

    pub fn save(&mut self) {
        self.save_at = None;
        let tmp = self.settings_path.with_extension("json.tmp");
        if std::fs::write(&tmp, self.settings.to_json()).is_ok() {
            let _ = std::fs::rename(&tmp, &self.settings_path);
        }
    }

    pub fn camera(&self, id: &str) -> Option<&Camera> {
        self.cameras.iter().find(|c| c.id == id)
    }

    pub fn camera_name(&self, id: &str) -> String {
        self.camera(id).map(|c| c.name.clone()).unwrap_or_else(|| "Camera".into())
    }

    fn refresh_work_areas(&self) {
        let areas: Vec<Rect> = sys::monitors().into_iter().map(|m| m.work).collect();
        WORK_AREAS.with(|w| *w.borrow_mut() = areas);
    }

    pub fn apply_hotkeys(&mut self) {
        self.hotkeys_off = false;
        let hk = &self.settings.hotkeys;
        let mut keys = vec![];
        let mut bad = vec![];
        for (id, text, label) in [
            (HK_DISMISS, &hk.dismiss, "Close alert windows"),
            (HK_SNOOZE, &hk.snooze, "Snooze or resume"),
            (HK_ANSWER, &hk.answer, "Answer or hang up"),
        ] {
            if text.trim().is_empty() {
                continue;
            }
            match parse_hotkey(text) {
                Some((m, vk)) => keys.push((id, m, vk, label)),
                None => bad.push(format!("{label}: cannot read \"{text}\"")),
            }
        }
        let failed = tray::set_hotkeys(&keys.iter().map(|(i, m, v, _)| (*i, *m, *v)).collect::<Vec<_>>());
        for (id, _, _, label) in &keys {
            if failed.contains(id) {
                let twin = keys.iter().find(|k| k.0 != *id && !failed.contains(&k.0) && keys.iter().any(|me| me.0 == *id && (me.1, me.2) == (k.1, k.2)));
                bad.push(match twin {
                    Some(k) => format!("{label}: the same keys as {}", k.3),
                    None => format!("{label}: already used by another app"),
                });
            }
        }
        self.hotkey_status = if bad.is_empty() { "Hotkeys are active.".into() } else { bad.join("\n") };
    }

    // ---------------------------------------------------------------- command dispatch

    pub fn handle(&mut self, cmd: Cmd) {
        let refresh = !matches!(cmd, Cmd::MicLevel { .. } | Cmd::Moved { .. } | Cmd::StackChanged | Cmd::TrayClick | Cmd::TrayMenu);
        self.handle_inner(cmd);
        if refresh && flyout::is_open() {
            flyout::update(self.fly_state());
        }
    }

    fn handle_inner(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Flyout(hit) => self.on_flyout(hit),
            Cmd::FlyThumb { camera, thumb } => {
                self.fly_fetching.remove(&camera);
                // none: the last one stays, and the next time the panel opens asks again
                if let Some(thumb) = thumb {
                    self.fly_thumbs.insert(camera, (std::rc::Rc::new(thumb), mono_ms()));
                }
            }
            Cmd::Client(m) => self.on_client(m),
            Cmd::Button { view, btn } => self.on_button(view, btn),
            Cmd::Talk { view, down } => {
                if let Some((v, mic)) = &self.talk {
                    if *v == view {
                        mic.transmit.store(down, std::sync::atomic::Ordering::SeqCst);
                    }
                }
                self.with_view(view, |v| {
                    if let Some(CallState::InCall { talking, .. }) = &mut v.call {
                        *talking = down;
                    }
                    v.invalidate();
                });
            }
            Cmd::ViewMenu { view } => self.show_view_menu(view),
            Cmd::Volume { view, up } => self.change_volume(view, up),
            Cmd::OpenLive(c) => self.open_live(&c),
            Cmd::ToastReady { camera, title, body, path } => {
                let r = crate::app::toast::show(&title, &body, path.as_deref().map(std::path::Path::new), &camera);
                log::debug!("toast for {camera}: picture={} result={:?}", path.is_some(), r.as_ref().map(|_| ()));
                if let Err(e) = r {
                    log::info!("toast unavailable ({e}); using the tray balloon");
                    tray::notify(&title, &body);
                }
            }
            Cmd::Clipboard { dib, png } => {
                if let Err(e) = crate::app::surface::set_clipboard_picture(tray::hwnd(), &dib, &png) {
                    log::warn!("clipboard: {e:#}");
                }
            }
            Cmd::Moved { view, resized } => self.on_moved(view, resized),
            Cmd::StackChanged => {
                stack_seen();
                self.relayout_stack(true);
            }
            Cmd::Corner(n) => {
                self.settings.windows.corner = placement::Corner::ALL[n.min(3)];
                self.restack_all();
            }
            Cmd::TrayMenu | Cmd::TrayClick => self.toggle_flyout(),
            Cmd::ThemeChanged => {
                if theme::refresh() {
                    self.restyle();
                }
            }
            Cmd::FlyMove { from, to } => self.move_camera(from, to),
            Cmd::FlyCamMenu(i) => self.show_fly_cam_menu(i),
            Cmd::BalloonClick => {
                if let Some(c) = self.last_toast_camera.clone() {
                    self.open_live(&c);
                }
            }
            Cmd::Menu(id) => self.on_menu(id),
            Cmd::ViewPick { view, id } => self.on_view_menu(view, id),
            Cmd::CamPick { camera, id } => self.on_cam_menu(&camera, id),
            Cmd::MenuClosed => flyout::menu_closed(),
            Cmd::Hotkey(id) => self.on_hotkey(id),
            Cmd::Resumed => {
                log::info!("resumed from sleep: reconnecting");
                self.client.reconfigure(conn_config(&self.settings));
            }
            // (they often come back one by one: wait until it is quiet)
            Cmd::DisplaysChanged => self.displays_at = Some(mono_ms() + 1500),
            Cmd::FillHistory(n) => self.fill_history(n),
            Cmd::Thumbnail { camera, when_ms, path } => {
                if self.history.set_thumbnail(&camera, when_ms, &path) {
                    self.refresh_history();
                }
            }
            Cmd::ClipReady { view, small } => self.on_clip_ready(view, small),
            Cmd::ClipFailed { view, error, part } => self.on_clip_failed(view, &error, part),
            Cmd::ClipSaved { view, result } => self.on_clip_saved(view, result),
            Cmd::RecordingsChecked(r) => {
                self.rec_status = match r {
                    Ok(()) => "Signed in. Click an alert in the history to play its recording.".into(),
                    Err(e) => format!("Not signed in: {e}"),
                };
                self.refresh_settings_status();
            }
            Cmd::Past { run, result } => self.on_past(run, result),
            Cmd::PastPicture { pic, pixels } => self.on_past_picture(pic, pixels),
            Cmd::Clip(n) => {
                let e = self.history_lines().get(n).map(|e| (e.camera().to_string(), e.when()));
                if let Some((c, w)) = e {
                    self.open_entry(&c, w);
                }
            }
            Cmd::StreamUrl { view, url } => self.on_stream_url(view, url),
            Cmd::Talkback { view, result } => self.on_talkback(view, result),
            Cmd::MicLevel { level } => {
                if let Some((v, _)) = &self.talk {
                    let v = *v;
                    self.with_view(v, |x| {
                        x.mic_level = level;
                        x.invalidate();
                    });
                }
                if let Some(w) = &self.settings_win {
                    w.set_mic_test_level(level);
                }
            }
            Cmd::Update(m) => self.on_update(m),
            Cmd::Ui(a) => self.on_ui(a),
            Cmd::Tick => self.tick(),
        }
    }

    fn with_view<R>(&self, id: u64, f: impl FnOnce(&mut View) -> R) -> Option<R> {
        let rc = self.views.get(&id)?.clone();
        let mut v = rc.try_borrow_mut().ok()?;
        Some(f(&mut v))
    }

    // ---------------------------------------------------------------- Protect messages

    pub fn on_client(&mut self, m: ToUi) {
        match m {
            ToUi::Status(s) => {
                let (st, tip) = match &s {
                    ConnStatus::Connected { address, api } => (Status::Connected, format!("Porchlight - connected to {address} ({api})")),
                    ConnStatus::Connecting { attempt } if *attempt <= 1 => (Status::Connecting, "Porchlight - connecting...".to_string()),
                    ConnStatus::Connecting { .. } => (Status::Connecting, "Porchlight - reconnecting...".to_string()),
                    ConnStatus::Error(e) => (Status::Error, format!("Porchlight - {e}")),
                    ConnStatus::NotConfigured => (Status::Error, "Porchlight - not set up yet (click to set up)".to_string()),
                };
                if s == ConnStatus::NotConfigured && self.status != ConnStatus::NotConfigured && !self.args.demo {
                    // first start: show settings
                }
                let tip = if self.settings.snooze.all.is_some() { format!("{tip} - alerts snoozed") } else { tip };
                tray::set_status(st, &tip);
                let connected = matches!(s, ConnStatus::Connected { .. });
                self.status = s;
                self.refresh_settings_status();
                if connected {
                    if std::mem::take(&mut self.check_recordings) && self.recordings.is_set() {
                        self.recordings.check(&self.client);
                    }
                    self.freshen_past();
                    self.ask_missing_video();
                    if flyout::is_open() {
                        self.fetch_fly_thumbs();
                    }
                }
            }
            ToUi::Cameras(c) => {
                self.cameras = c;
                for v in self.views.values() {
                    if let Ok(mut v) = v.try_borrow_mut() {
                        if let Some(cam) = self.cameras.iter().find(|c| c.id == v.camera_id) {
                            if v.camera_name != cam.name {
                                v.camera_name = cam.name.clone();
                                v.invalidate();
                            }
                        }
                    }
                }
                self.url_cache.clear();
                for cam in std::mem::take(&mut self.args.reopen) {
                    if !self.cam_views.contains_key(&cam) {
                        self.open_live(&cam);
                    }
                }
            }
            ToUi::Event(ev) => self.on_event(ev),
            ToUi::Resync => {
                for ch in self.engine.reset() {
                    self.on_change(ch);
                }
            }
            ToUi::Pins(p) => {
                let mut changed = false;
                for (h, fp) in p {
                    let host_key = self.settings.connection.addresses.iter().find(|a| a.split(':').next() == Some(h.as_str())).cloned().unwrap_or(h);
                    if self.settings.connection.pinned.get(&host_key) != Some(&fp) {
                        self.settings.connection.pinned.insert(host_key, fp);
                        changed = true;
                    }
                }
                if changed {
                    self.save();
                    self.refresh_settings_status();
                }
            }
        }
    }

    pub fn on_event(&mut self, ev: ProtectEvent) {
        log::debug!("event {} {:?} cam={:?} types={:?} end={:?}", ev.id, ev.kind, ev.camera_id, ev.types, ev.end_ms);
        for ch in self.engine.apply(&ev, now_ms()) {
            self.on_change(ch);
        }
    }

    fn on_change(&mut self, ch: AlertChange) {
        match ch {
            AlertChange::Started { camera, types } | AlertChange::Updated { camera, types } => self.on_alert(&camera, &types, false),
            AlertChange::Narrowed { camera, types } => {
                if self.alerts.narrow(&camera, &types) == Left::Over {
                    self.alert_over(&camera);
                    // what is still there may be an alert of another rule, hidden until now by this one
                    self.on_alert(&camera, &types, false);
                }
            }
            AlertChange::Ended { camera } => {
                self.alerts.narrow(&camera, &BTreeSet::new());
                self.alert_over(&camera);
            }
            AlertChange::Ring { camera } => self.on_ring(&camera),
        }
    }

    /// What the camera's alert was for is gone: its window starts the countdown.
    fn alert_over(&mut self, camera: &str) {
        self.history.set_end(camera, now_ms());
        self.closed.remove(camera);
        let Some(&id) = self.cam_views.get(camera) else { return };
        let now = mono_ms();
        self.with_view(id, |v| {
            if v.call.is_none() {
                if let Some(l) = &mut v.life {
                    l.event_ended(now);
                }
            }
            v.invalidate();
        });
    }

    /// Up/Down in a camera window: 10% steps, remembered per camera. Turning it up unmutes.
    /// A Windows notification for a camera, with a fresh picture when one can be had.
    fn notify_camera(&mut self, camera: &str, title: &str, body: &str) {
        self.last_toast_camera = Some(camera.to_string());
        let (cam, title, body) = (camera.to_string(), title.to_string(), body.to_string());
        let dir = thumbs_dir();
        let _ = std::fs::create_dir_all(&dir);
        if self.demo.is_some() {
            let i = self.sorted_cameras().iter().position(|c| c.id == cam).unwrap_or(0);
            let t = demo_thumb(i);
            let mut rgba = t.bgra.clone();
            for p in rgba.chunks_exact_mut(4) {
                p.swap(0, 2);
            }
            let path = dir.join(format!("toast-demo-{i}.png"));
            let ok = image::RgbaImage::from_raw(t.w as u32, t.h as u32, rgba).map(|img| img.save(&path).is_ok()).unwrap_or(false);
            post(Cmd::ToastReady { camera: cam, title, body, path: ok.then(|| path.display().to_string()) });
            return;
        }
        let cam2 = cam.clone();
        self.client.with_session(
            move |s| async move { s.snapshot(&cam2).await },
            move |r| {
                let path = r.ok().and_then(|bytes| {
                    let p = dir.join(format!("toast-{}.jpg", &cam[..cam.len().min(12)]));
                    std::fs::write(&p, bytes).ok().map(|_| p.display().to_string())
                });
                post(Cmd::ToastReady { camera: cam, title, body, path });
            },
        );
    }

    fn change_volume(&mut self, view: u64, up: bool) {
        let Some(cam) = self.with_view(view, |v| v.camera_id.clone()) else { return };
        let cur = self.settings.volumes.get(&cam).copied().unwrap_or(100);
        let new = if up { (cur + 10).min(100) } else { cur.saturating_sub(10) };
        if new == 100 {
            self.settings.volumes.remove(&cam);
        } else {
            self.settings.volumes.insert(cam.clone(), new);
        }
        self.save();
        let unmute = up && self.with_view(view, |v| v.muted).unwrap_or(false);
        if unmute {
            self.on_button(view, Btn::Mute);
        }
        self.with_view(view, |v| {
            if let Some(s) = v.surface.as_mut() {
                s.set_volume(new);
            }
            v.show_toast(&format!("Volume {new}%"), 1200);
        });
    }

    pub fn snapshot_folder(&self) -> std::path::PathBuf {
        self.snap_dir()
    }

    fn snap_dir(&self) -> std::path::PathBuf {
        if self.settings.snapshot_dir.trim().is_empty() {
            sys::snapshots_dir()
        } else {
            std::path::PathBuf::from(self.settings.snapshot_dir.trim())
        }
    }

    /// Its folder in few words, for messages.
    fn snap_dir_name(&self) -> String {
        let d = self.snap_dir();
        if self.settings.snapshot_dir.trim().is_empty() {
            return "Pictures\\Porchlight".into();
        }
        d.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| d.display().to_string())
    }

    fn snoozed(&self, camera: &str) -> bool {
        self.settings.snooze.active(camera, now_ms())
    }

    /// `types` are there on `camera` now. A ring is an alert of its own (`ring`), beside a running one.
    fn on_alert(&mut self, camera: &str, types: &BTreeSet<AlertType>, ring: bool) {
        let (wd, min) = local_week_minute();
        let Some((_, rule)) = match_rule(&self.settings.rules, camera, types, wd, min) else { return };
        let rule = rule.clone();
        let shown: Vec<AlertType> = rule.matched_types(types).into_iter().collect();
        if rule.action == Action::Ignore {
            return;
        }
        let now = mono_ms();
        // the camera's window is open (permanent or from an earlier alert): mark it, no new window
        if let Some(&id) = self.cam_views.get(camera) {
            self.mark_alert(id, &rule, &shown, now);
            self.log_alert(camera, &shown, ring, "Shown in its window");
            return;
        }
        if !ring && self.closed.contains(camera) {
            self.log_alert(camera, &shown, ring, "Window");
            return;
        }
        let name = self.camera_name(camera);
        if self.snoozed(camera) {
            self.log_alert(camera, &shown, ring, "Snoozed");
            return;
        }
        if self.settings.quiet.active(local_week_minute().0, local_week_minute().1) {
            self.log_alert(camera, &shown, ring, "Quiet hours");
            return;
        }
        let key = (camera.to_string(), rule.name.clone());
        if self.cooldown.get(&key).map(|&t| now < t).unwrap_or(false) {
            return;
        }
        match rule.action {
            Action::Toast => {
                let what = shown.iter().map(|t| t.label()).collect::<Vec<_>>().join(", ");
                self.notify_camera(camera, &name, &what);
                self.log_alert(camera, &shown, ring, "Notification");
                if rule.cooldown_s > 0 {
                    self.cooldown.insert(key, now + rule.cooldown_s as u64 * 1000);
                }
            }
            Action::Popup | Action::Call => {
                if !ring {
                    self.alerts.raise(camera, &shown);
                }
                if self.open_alert(camera, &rule, &shown).is_some() {
                    self.add_history(camera, &shown, "Window");
                    self.play_chime(&rule);
                } else {
                    self.add_history(camera, &shown, "Not shown (5 busy alert windows)");
                }
            }
            Action::Ignore => {}
        }
    }

    /// A new alert gets a line in the history; what joins a running one is added to its line.
    fn log_alert(&mut self, camera: &str, shown: &[AlertType], ring: bool, outcome: &str) {
        if ring || self.alerts.raise(camera, shown) {
            self.add_history(camera, shown, outcome);
        } else {
            self.history.add_types(camera, shown);
            self.refresh_history();
        }
    }

    /// An alert on a camera whose window is open: the light red bar, for the alert and its linger.
    fn mark_alert(&mut self, id: u64, rule: &Rule, shown: &[AlertType], now: u64) {
        self.with_view(id, |v| {
            match &mut v.life {
                Some(l) => {
                    l.linger_ms = rule.linger_s as u64 * 1000;
                    l.event_active(now);
                }
                None => {
                    v.chips.clear();
                    v.life = Some(PopupLife::new(now, rule.linger_s as u64 * 1000, rule.max_s as u64 * 1000, true));
                }
            }
            for t in shown {
                if !v.chips.contains(t) {
                    v.chips.push(*t);
                }
            }
            v.invalidate();
        });
    }

    fn play_chime(&mut self, rule: &Rule) {
        let path = match &rule.chime {
            Some(p) if !p.is_empty() => p.clone(),
            _ if self.settings.windows.chime => audio::builtin_sound(false).display().to_string(),
            _ => return,
        };
        let dev = self.settings.doorbell.speaker_device.clone();
        self.sound = audio::play_sound(&path, 70, false, &audio::mpv_device_name(&dev)).ok();
    }

    // ---------------------------------------------------------------- camera windows

    /// Alert-opened windows, for the limit of five (windows the user opened do not count).
    fn temp_slots(&self) -> Vec<PopupSlot> {
        self.views
            .iter()
            .filter_map(|(id, rc)| {
                let v = rc.try_borrow().ok()?;
                if v.permanent {
                    return None;
                }
                Some(PopupSlot { id: *id, opened_seq: v.opened_seq, pinned: false, busy: matches!(v.call, Some(CallState::Ringing { .. }) | Some(CallState::InCall { .. })) })
            })
            .collect()
    }

    /// Where the windows stack now.
    fn stack_place(&self) -> StackPlace {
        let w = &self.settings.windows;
        let mon = sys::chosen_monitor(&w.monitor, &w.monitor_id).unwrap_or_else(|| sys::monitor_for(""));
        let dpi = sys::dpi_at(mon.work);
        StackPlace { work: mon.work, corner: w.corner, monitor: shared_stack::monitor_value(mon.full.x, mon.full.y), dpi, scale: dpi as f32 / 96.0 }
    }

    /// The windows stacked at `p` in order, those of other apps included, without `skip`.
    fn read_stack(&self, p: &StackPlace, skip: Option<u64>) -> StackNow {
        let monitors: Vec<u64> = sys::monitors().iter().map(|m| shared_stack::monitor_value(m.full.x, m.full.y)).collect();
        let mut members: Vec<Member> = popupstack::others(&monitors)
            .into_iter()
            .filter(|(_, v)| v.monitor == p.monitor && v.corner == shared_stack::corner_value(p.corner))
            .map(|(hwnd, v)| Member { hwnd, order: v.order, size: shared_stack::size_of(v.size) })
            .collect();
        let shared = !members.is_empty();
        let gap = if shared { shared_stack::shared_gap(p.dpi) } else { (self.settings.windows.gap as f32 * p.scale) as i32 };
        let mut own = HashMap::new();
        for id in self.stack.iter().filter(|&&id| Some(id) != skip) {
            let Some(v) = self.views.get(id) else { continue };
            let v = v.borrow();
            let hwnd = v.hwnd.0 as usize as u64;
            let size = v.size.unwrap_or_else(|| self.default_size(&v.camera_id, p.scale));
            own.insert(hwnd, *id);
            members.push(Member { hwnd, order: v.order, size: if shared { p.limit(size) } else { size } });
        }
        shared_stack::sort(&mut members);
        StackNow { members, own, shared, gap }
    }

    /// Tells other apps about the stacked windows, where something changed.
    fn publish_stack(&self, p: &StackPlace) {
        let mut changed = false;
        for id in &self.stack {
            changed |= self
                .with_view(*id, |v| {
                    let size = v.size.unwrap_or_else(|| self.default_size(&v.camera_id, p.scale));
                    let now = Values { order: v.order, corner: shared_stack::corner_value(p.corner), monitor: p.monitor, size: shared_stack::size_value(p.limit(size)) };
                    if v.published == Some(now) {
                        return false;
                    }
                    popupstack::publish(v.hwnd, &now);
                    v.published = Some(now);
                    true
                })
                .unwrap_or(false);
        }
        if changed {
            popupstack::tell_all();
        }
    }

    /// Takes a window out of the stack, for other apps too. The rest is laid out by the caller.
    fn leave_stack(&mut self, id: u64, v: &ViewRc) {
        self.stack.retain(|&i| i != id);
        let Ok(mut v) = v.try_borrow_mut() else { return };
        if v.published.take().is_some() {
            popupstack::unpublish(v.hwnd);
            popupstack::tell_all();
        }
    }

    /// Default size of `camera`'s window at `scale`: the set width (doorbells narrower, taller).
    fn default_size(&self, camera: &str, scale: f32) -> (i32, i32) {
        let portrait = self.camera(camera).map(|c| c.is_portrait()).unwrap_or(false);
        let w = (self.settings.windows.default_width as f32 * scale) as i32;
        if portrait {
            let w = (w as f32 * 0.62) as i32;
            (w, w * 4 / 3)
        } else {
            (w, w * 9 / 16)
        }
    }

    /// Lays the stacked windows out from the corner, in stack order. Windows that moved
    /// slide to their new place (closing the gap a closed window left).
    /// Other apps' windows keep their places in between; those apps move them.
    fn relayout_stack(&mut self, animate: bool) {
        self.stack.retain(|id| self.views.contains_key(id));
        let p = self.stack_place();
        self.publish_stack(&p);
        let now = self.read_stack(&p, None);
        let rects = placement::stack_rects(p.work, p.corner, &now.sizes(), now.gap);
        for (m, r) in now.members.iter().zip(rects) {
            let Some(&id) = now.own.get(&m.hwnd) else { continue };
            self.with_view(id, |v| {
                // (one that is pressed or dragged stays with the mouse; `placed` stays where the drag began)
                if !v.is_held() {
                    v.move_to(r, animate);
                }
            });
        }
        // for drags: where the stack is and what size each window takes in it
        let members: Vec<(isize, (i32, i32))> = now.members.iter().map(|m| (m.hwnd as isize, m.size)).collect();
        let all: Vec<(isize, (i32, i32))> = self
            .views
            .iter()
            .filter_map(|(id, v)| {
                let v = v.try_borrow().ok()?;
                let in_stack = self.stack.contains(id);
                let z = if in_stack { v.size } else { None }.unwrap_or_else(|| self.default_size(&v.camera_id, p.scale));
                Some((v.hwnd.0 as isize, if now.shared { p.limit(z) } else { z }))
            })
            .collect();
        let reach = shared_stack::drop_reach(p.dpi);
        STACK.with(|s| *s.borrow_mut() = Some(StackInfo { work: p.work, corner: p.corner, gap: now.gap, reach, members, sizes: all }));
        self.sync_win_rects();
    }

    /// The monitors are what they are now: the stack goes to (or back to) the chosen one.
    fn displays_changed(&mut self) {
        self.displays_at = None;
        let mons = sys::monitors();
        let w = &self.settings.windows;
        let found = sys::chosen_monitor(&w.monitor, &w.monitor_id);
        log::info!("{} monitors; the chosen one is {}", mons.len(), if found.is_some() { "connected" } else if w.monitor.is_empty() { "the primary" } else { "not connected" });
        self.learn_monitor_id();
        self.restack_all();
        self.fill_monitors();
    }

    /// Settings from before 1.6 have only the monitor's short name: adds its lasting id.
    fn learn_monitor_id(&mut self) {
        let w = &mut self.settings.windows;
        if w.monitor.is_empty() || !w.monitor_id.is_empty() {
            return;
        }
        // (not of the primary one: a short name that now means that one was probably given out anew)
        let Some(m) = sys::monitor_ids(&sys::monitors()).into_iter().find(|m| m.device == w.monitor && !m.primary && !m.id.is_empty()) else { return };
        w.monitor_id = m.id;
        self.save();
    }

    /// After the corner, monitor or width changed in Settings.
    pub fn restack_all(&mut self) {
        self.relayout_stack(false);
    }

    fn sync_win_rects(&self) {
        let rects: Vec<(isize, Rect)> = self.views.values().filter_map(|v| v.try_borrow().ok().map(|v| (v.hwnd.0 as isize, v.placed))).collect();
        WIN_RECTS.with(|w| *w.borrow_mut() = rects);
    }

    fn is_clip(&self, id: u64) -> bool {
        self.with_view(id, |v| v.clip.is_some()).unwrap_or(false)
    }

    // ---------------------------------------------------------------- recordings

    /// A line of the alert history was clicked: plays its recording, or shows the camera live
    /// when there is no account for recordings.
    pub fn open_entry(&mut self, camera: &str, when_ms: i64) {
        let Some(end_ms) = self.history_lines().iter().find(|e| e.camera() == camera && e.when() == when_ms).map(|e| e.end()) else { return };
        if self.demo.is_some() || !self.can_play_recordings() {
            self.open_live(camera);
            if self.demo.is_none() && !std::mem::replace(&mut self.clip_hinted, true) {
                self.toast_on(camera, "Live. For recordings, see Settings > Connection", 5000);
            }
            return;
        }
        let Some((from, to)) = clip_range(when_ms, end_ms, now_ms()) else {
            // it only just began
            self.open_live(camera);
            return;
        };
        // one recording at a time, in the same place
        let old = self.views.iter().find(|(_, v)| v.try_borrow().map(|v| v.clip.is_some()).unwrap_or(false)).map(|(id, _)| *id);
        let place = old.and_then(|id| self.with_view(id, |v| (v.floating && v.fullscreen.is_none()).then(|| (v.rect(), v.portrait))).flatten());
        let portrait = self.camera(camera).map(|c| c.is_portrait()).unwrap_or(false);
        let place = place.filter(|p| p.1 == portrait).map(|p| p.0);
        if let Some(id) = old {
            self.close_view(id);
        }
        let data = std::sync::Arc::new(ClipData::default());
        let clip = camview::Clip { data: data.clone(), small: None, from, to, label: clip_label(when_ms) };
        let (id, _) = self.open_window_for(camera, true, true, StreamQuality::Medium, Some(clip), place);
        self.with_view(id, |v| v.set_notice(Some("Getting the recording...".into())));
        self.recordings.fetch(&self.client, id, camera, from, to, &data);
    }

    pub fn can_play_recordings(&self) -> bool {
        self.recordings.is_set() || self.settings.connection.auth == porchlight::core::settings::AuthMode::Password
    }

    fn toast_on(&mut self, camera: &str, text: &str, ms: u64) {
        if let Some(&id) = self.cam_views.get(camera) {
            self.with_view(id, |v| v.show_toast(text, ms));
        }
    }

    fn on_clip_ready(&mut self, id: u64, small: Option<std::sync::Arc<ClipData>>) {
        let r = self.with_view(id, |v| {
            let is_small = small.is_some();
            if is_small {
                v.clip.as_mut()?.small = small.clone();
            }
            let data = small.or_else(|| Some(v.clip.as_ref()?.data.clone()))?;
            v.surface.as_mut()?.play_clip(data, is_small).err()
        });
        if let Some(Some(e)) = r {
            self.on_clip_failed(id, &format!("{e:#}"), false);
        }
    }

    /// Before the first picture: the camera's live picture instead. Later: only a word about it.
    fn on_clip_failed(&mut self, id: u64, error: &str, part: bool) {
        log::info!("recording for window {id}: {error}");
        let Some((camera, playing)) = self.with_view(id, |v| (v.camera_id.clone(), v.playing())) else { return };
        if playing || part {
            // (consoles keep the small version for longer: it is also the one to save then)
            let small = self.with_view(id, |v| v.clip.as_mut().and_then(|c| c.small.clone().map(|s| c.data = s)).is_some()).unwrap_or(false);
            let text = if small { "The console has only a small version of this one" } else { "The rest of the recording did not arrive" };
            self.with_view(id, |v| v.show_toast(text, 4000));
            return;
        }
        if !self.camera(&camera).map(|c| c.connected).unwrap_or(false) {
            self.with_view(id, |v| {
                v.clip_over = true;
                v.set_notice(Some(format!("No recording: {error}.")));
            });
            return;
        }
        self.close_view(id);
        self.open_live(&camera);
        self.toast_on(&camera, &format!("Live. No recording: {error}"), 7000);
    }

    /// Asks where, then writes the clip there once all of it has arrived. On a thread of its own.
    fn save_clip(&mut self, id: u64) {
        let what = self.with_view(id, |v| {
            let c = v.clip.as_ref()?;
            let r = (c.data.clone(), c.from, v.camera_name.clone(), v.hwnd.0 as isize);
            (!std::mem::replace(&mut v.saving, true)).then_some(r)
        });
        let Some(Some((data, from, name, owner))) = what else { return };
        std::thread::spawn(move || {
            use chrono::TimeZone;
            let safe: String = name.chars().map(|c| if c.is_alphanumeric() || c == ' ' || c == '-' { c } else { '_' }).collect();
            let at = chrono::Local.timestamp_millis_opt(from).single().unwrap_or_else(chrono::Local::now);
            let file = format!("{} {}.mp4", safe.trim(), at.format("%Y-%m-%d %H.%M.%S"));
            let result = match sys::save_dialog(owner, "Save clip", &file, "MP4 video", "mp4") {
                Ok(None) => None,
                Err(e) => Some(Err(format!("{e:#}"))),
                Ok(Some(path)) => Some(write_clip(&data, &path).map(|_| path.file_name().unwrap_or_default().to_string_lossy().into_owned()).map_err(|e| e.to_string())),
            };
            post(Cmd::ClipSaved { view: id, result });
        });
    }

    fn on_clip_saved(&mut self, id: u64, result: Option<Result<String, String>>) {
        let text = match &result {
            None => String::new(),
            Some(Ok(f)) => {
                log::info!("clip saved");
                format!("Saved {f}")
            }
            Some(Err(e)) => {
                log::warn!("clip not saved: {e}");
                format!("Not saved: {e}")
            }
        };
        let open = self.with_view(id, |v| {
            v.saving = false;
            if !text.is_empty() {
                v.show_toast(&text, 4000);
            }
        });
        if open.is_none() && !text.is_empty() {
            tray::notify("Porchlight", &text); // its window was closed meanwhile
        }
    }

    /// Opens `camera`'s window at the end of the stack (it must not be open yet).
    fn open_window(&mut self, camera: &str, permanent: bool, muted: bool, quality: StreamQuality) -> (u64, ViewRc) {
        self.open_window_for(camera, permanent, muted, quality, None, None)
    }

    /// `outside`: it opens there instead, out of the stack.
    fn open_window_for(&mut self, camera: &str, permanent: bool, muted: bool, quality: StreamQuality, clip: Option<camview::Clip>, outside: Option<Rect>) -> (u64, ViewRc) {
        let live = clip.is_none();
        let id = self.next_id;
        self.next_id += 1;
        self.seq += 1;
        let mut v = View::new(id, permanent, camera, &self.camera_name(camera));
        v.opened_seq = self.seq;
        v.clip = clip;
        v.portrait = self.camera(camera).map(|c| c.is_portrait()).unwrap_or(false);
        v.muted = muted;
        v.quality = quality;
        // created at its place in the stack (computed with it included), so it does not slide in
        let r = match outside {
            Some(r) => {
                v.floating = true;
                v.size = Some((r.w, r.h));
                r
            }
            None => {
                let p = self.stack_place();
                let now = self.read_stack(&p, None);
                let (w, h) = self.default_size(camera, p.scale);
                v.order = shared_stack::join_order(&now.orders(), popupstack::tick());
                self.stack.push(id);
                let mut sizes = now.sizes();
                sizes.push(if now.shared { p.limit((w, h)) } else { (w, h) });
                *placement::stack_rects(p.work, p.corner, &sizes, now.gap).last().unwrap_or(&Rect::new(p.work.x, p.work.y, w, h))
            }
        };
        let rc = camview::create(v, r, true);
        let vol = self.settings.volumes.get(camera).copied().unwrap_or(100);
        if let Some(s) = rc.borrow_mut().surface.as_mut() {
            s.set_volume(vol);
        }
        self.views.insert(id, rc.clone());
        if live {
            self.cam_views.insert(camera.to_string(), id);
        }
        // never activated: the tray panel stays open while cameras are opened from it, and the
        // user keeps the keyboard; a click on the window activates it
        camview::show(&rc.borrow(), false);
        // other apps hear of it now that it shows, and the windows that may have moved (a closed
        // window's gap not closed yet) settle
        self.relayout_stack(true);
        if live {
            self.request_stream(id, camera, quality);
        }
        (id, rc)
    }

    /// Opens an alert (or call) window. None if five busy alert windows leave no room.
    fn open_alert(&mut self, camera: &str, rule: &Rule, types: &[AlertType]) -> Option<u64> {
        let id = self.open_temp(camera, !rule.start_unmuted, rule.linger_s, rule.max_s, true, types)?;
        self.with_view(id, |v| v.cooldown = Some((rule.name.clone(), rule.cooldown_s)));
        Some(id)
    }

    fn open_temp(&mut self, camera: &str, muted: bool, linger_s: u32, max_s: u32, active: bool, types: &[AlertType]) -> Option<u64> {
        match placement::evict_for_new(&self.temp_slots()) {
            Ok(Some(old)) => self.close_view(old),
            Ok(None) => {}
            Err(()) => return None,
        }
        let (id, rc) = self.open_window(camera, false, muted, StreamQuality::Medium);
        let now = mono_ms();
        {
            let mut v = rc.borrow_mut();
            v.chips = types.to_vec();
            v.life = Some(PopupLife::new(now, linger_s as u64 * 1000, max_s as u64 * 1000, active));
            v.invalidate();
        }
        Some(id)
    }

    /// Opens a camera on request (tray panel, menus, history, notification click): a permanent
    /// window, or the camera's open window brought to the front (and kept, if an alert opened it).
    pub fn open_live(&mut self, camera: &str) {
        if self.camera(camera).is_none() {
            return;
        }
        if let Some(&id) = self.cam_views.get(camera) {
            self.with_view(id, |v| {
                v.make_permanent();
                unsafe {
                    use windows::Win32::UI::WindowsAndMessaging::*;
                    let _ = SetWindowPos(v.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    if !v.on_top {
                        let _ = SetWindowPos(v.hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                    }
                }
            });
            return;
        }
        self.open_window(camera, true, true, StreamQuality::Medium);
    }

    /// Opens the camera's window, or closes it when it is open.
    pub fn toggle_camera(&mut self, camera: &str) {
        match self.cam_views.get(camera).copied() {
            Some(id) => self.close_view(id),
            None => self.open_live(camera),
        }
    }

    /// After connecting: asks again for the video of windows without a picture. They were opened
    /// while the console was away, or their address is from before it went.
    fn ask_missing_video(&mut self) {
        let ids: Vec<u64> = self.views.keys().copied().collect();
        for id in ids {
            if self.with_view(id, |v| v.clip.is_none() && !v.playing()) == Some(true) {
                self.ask_video_again(id);
            }
        }
    }

    /// Asks the console for a fresh video address for a window.
    fn ask_video_again(&mut self, id: u64) {
        let Some((camera, q)) = self.with_view(id, |v| (v.camera_id.clone(), v.quality)) else { return };
        self.url_cache.retain(|(c, _), _| c != &camera);
        self.request_stream(id, &camera, q);
    }

    pub fn request_stream(&mut self, view: u64, camera: &str, quality: StreamQuality) {
        self.with_view(view, |v| v.asked_at = mono_ms());
        if let Some(d) = &self.demo {
            let url = d.stream_url(camera, quality);
            let pick = StreamPick { quality, url, available: StreamQuality::ALL.to_vec(), camera: String::new(), asked: quality };
            self.on_stream_url(view, Ok(pick));
            return;
        }
        if let Some(p) = self.url_cache.get(&(camera.to_string(), quality)) {
            let p = p.clone();
            self.on_stream_url(view, Ok(p));
            return;
        }
        let cam = camera.to_string();
        let cam2 = cam.clone();
        self.client.with_session(
            move |s| async move { s.stream_url(&cam, quality).await },
            move |r| {
                let r = r.map_err(|e| format!("{e:#}"));
                if let Ok(p) = &r {
                    log::debug!("stream for {cam2} ({} asked, {} given): {}", quality.key(), p.quality.key(), p.url.split('/').take(3).collect::<Vec<_>>().join("/"));
                }
                post(Cmd::StreamUrl { view, url: r.map(|mut p| {
                    p.camera = cam2;
                    p.asked = quality;
                    p
                }) })
            },
        );
    }

    fn on_stream_url(&mut self, view: u64, url: Result<StreamPick, String>) {
        if let Err(e) = &url {
            log::warn!("stream for view {view}: {e}");
        }
        if let Ok(p) = &url {
            if !p.camera.is_empty() {
                self.url_cache.insert((p.camera.clone(), p.asked), p.clone());
            }
        }
        let connected = self.demo.is_some() || self.client.current().is_some();
        self.with_view(view, |v| match url {
            Ok(p) => {
                v.ask_again = None;
                v.quality = p.quality;
                v.qualities = p.available.clone();
                v.play(&p.url);
            }
            // asked again when the console is back
            Err(_) if !connected => v.set_notice(Some("Waiting for the console...".into())),
            Err(e) => {
                let n = v.ask_again.map(|(_, n)| n).unwrap_or(0);
                v.ask_again = Some((mono_ms() + (5000u64 << n.min(4)).min(60_000), n + 1));
                v.set_notice(Some(e));
            }
        });
    }

    pub fn close_view(&mut self, id: u64) {
        let Some(rc) = self.views.remove(&id) else { return };
        let (camera, permanent, cooldown) = {
            let v = rc.borrow();
            (v.camera_id.clone(), v.permanent, v.cooldown.clone())
        };
        if self.cam_views.get(&camera) == Some(&id) {
            self.cam_views.remove(&camera);
            if self.alerts.is_running(&camera) {
                self.closed.insert(camera.clone());
            }
        }
        if let Some(r) = self.end_ring(id) {
            self.history.set_outcome(&r.camera, r.line, "Ignored");
            self.refresh_history();
        }
        if self.talk.as_ref().map(|t| t.0 == id).unwrap_or(false) {
            self.talk = None;
        }
        if !permanent {
            if let Some((rule, s)) = cooldown.filter(|c| c.1 > 0) {
                self.cooldown.insert((camera, rule), mono_ms() + s as u64 * 1000);
            }
        }
        let stacked = self.stack.contains(&id);
        self.leave_stack(id, &rc);
        camview::destroy(&rc);
        if stacked {
            // the windows above (or below) slide in to close the gap
            self.relayout_stack(true);
        } else {
            self.sync_win_rects();
        }
    }

    /// Closes the windows alerts opened (not calls in progress, not windows the user kept).
    pub fn dismiss_all(&mut self) {
        let ids: Vec<u64> = self.views.keys().copied().collect();
        for id in ids {
            let temp = self.with_view(id, |v| !v.permanent && !matches!(v.call, Some(CallState::InCall { .. }))).unwrap_or(false);
            if temp {
                self.close_view(id);
            }
        }
    }

    pub fn close_all_windows(&mut self) {
        let ids: Vec<u64> = self.views.keys().copied().collect();
        for id in ids {
            let in_call = self.with_view(id, |v| matches!(v.call, Some(CallState::InCall { .. }))).unwrap_or(false);
            if !in_call {
                self.close_view(id);
            }
        }
    }

    /// The quality button: Low, Medium, High in turn (only those the camera offers).
    fn cycle_quality(&mut self, id: u64) {
        if self.is_clip(id) {
            return;
        }
        let Some((camera, q)) = self.with_view(id, |v| {
            let avail = if v.qualities.is_empty() { StreamQuality::ALL.to_vec() } else { v.qualities.clone() };
            let q = v.quality.next_in(&avail);
            (v.camera_id.clone(), q)
        }) else {
            return;
        };
        self.set_quality(id, &camera, q);
    }

    fn set_quality(&mut self, id: u64, camera: &str, q: StreamQuality) {
        let changed = self
            .with_view(id, |v| {
                if v.quality == q {
                    return false;
                }
                v.quality = q;
                v.show_toast(&format!("{} quality", q.label()), 1500);
                v.set_notice(Some("Switching stream...".into()));
                true
            })
            .unwrap_or(false);
        if changed {
            self.request_stream(id, camera, q);
        }
    }

    /// Full screen plays High (when the camera offers it); leaving it goes back.
    fn toggle_fullscreen(&mut self, id: u64) {
        let Some((camera, entering, q, back)) = self.with_view(id, |v| {
            let entering = v.fullscreen.is_none();
            v.toggle_fullscreen();
            let back = if entering {
                v.fs_quality = Some(v.quality);
                None
            } else {
                v.fs_quality.take()
            };
            (v.camera_id.clone(), entering, v.quality, back)
        }) else {
            return;
        };
        if entering {
            let high_ok = !self.is_clip(id) && self.with_view(id, |v| v.qualities.is_empty() || v.qualities.contains(&StreamQuality::High)).unwrap_or(false);
            if q != StreamQuality::High && high_ok {
                self.set_quality(id, &camera, StreamQuality::High);
            }
        } else {
            if let Some(b) = back.filter(|_| !self.is_clip(id)) {
                self.set_quality(id, &camera, b);
            }
            if self.stack.contains(&id) {
                self.relayout_stack(false);
            }
        }
    }

    /// "Back to stack": a dragged-out window rejoins the stack at its end, at the default size.
    fn back_to_stack(&mut self, id: u64) {
        let Some(floating) = self.with_view(id, |v| v.floating && v.fullscreen.is_none()) else { return };
        if !floating {
            return;
        }
        self.with_view(id, |v| {
            v.floating = false;
            v.size = None;
            v.invalidate();
        });
        let orders = self.read_stack(&self.stack_place(), Some(id)).orders();
        self.join_stack(id, shared_stack::join_order(&orders, popupstack::tick()));
    }

    fn join_stack(&mut self, id: u64, order: u64) {
        self.with_view(id, |v| v.order = order);
        if !self.stack.contains(&id) {
            self.stack.push(id);
        }
        self.relayout_stack(true);
    }

    fn on_button(&mut self, id: u64, btn: Btn) {
        match btn {
            Btn::BackToStack => self.back_to_stack(id),
            Btn::Pin => {
                // keep an alert's window: it stays after the alert
                self.with_view(id, |v| {
                    v.make_permanent();
                    v.show_toast("Kept open", 1500);
                });
            }
            Btn::Mute => {
                self.with_view(id, |v| {
                    let m = !v.muted;
                    v.set_muted(m);
                });
            }
            Btn::Hd => self.cycle_quality(id),
            Btn::Open => {
                let cam = self.with_view(id, |v| v.camera_id.clone()).unwrap_or_default();
                if let Some(s) = self.client.current() {
                    sys::open_url(&s.web_url(&cam));
                } else if let Some(a) = self.settings.connection.addresses.first() {
                    sys::open_url(&format!("https://{a}/protect/devices/{cam}"));
                }
            }
            Btn::Close => {
                let in_call = self.with_view(id, |v| v.call.clone()).flatten();
                match in_call {
                    Some(CallState::InCall { .. }) => {
                        self.hang_up(id, false);
                        self.close_view(id);
                    }
                    Some(CallState::Ringing { .. }) => {
                        self.ignore_ring(id);
                        self.close_view(id);
                    }
                    _ => self.close_view(id),
                }
            }
            Btn::Answer => self.answer(id),
            Btn::Ignore => self.ignore_ring(id),
            Btn::MuteMic => {
                let mut muted = false;
                self.with_view(id, |v| {
                    if let Some(CallState::InCall { mic_muted, .. }) = &mut v.call {
                        *mic_muted = !*mic_muted;
                        muted = *mic_muted;
                    }
                    v.invalidate();
                });
                if let Some((_, mic)) = &self.talk {
                    mic.muted.store(muted, std::sync::atomic::Ordering::SeqCst);
                }
            }
            Btn::PlayPause => {
                self.with_view(id, |v| v.toggle_pause());
            }
            Btn::SaveClip => self.save_clip(id),
            Btn::Live => {
                if let Some(cam) = self.with_view(id, |v| v.camera_id.clone()) {
                    self.close_view(id);
                    self.open_live(&cam);
                }
            }
            Btn::Seek | Btn::Talk => {}
            Btn::HangUp => self.hang_up(id, self.settings.doorbell.close_on_hang_up),
            Btn::Snapshot => self.snapshot_view(id),
            Btn::FullScreen => self.toggle_fullscreen(id),
            Btn::OnTop => {
                self.with_view(id, |v| {
                    let on = !v.on_top;
                    v.set_on_top(on);
                });
            }
            Btn::ZoomReset => {
                self.with_view(id, |v| {
                    if let Some(s) = &mut v.surface {
                        s.reset_zoom();
                    }
                    v.invalidate();
                });
            }
        }
    }

    /// Saves the camera window's picture to the snapshots folder and copies it.
    fn snapshot_view(&mut self, id: u64) {
        let dir = self.snap_dir();
        let r = self.with_view(id, |v| {
            let t = v.picture_time();
            v.surface.as_ref().map(|s| s.snapshot(&dir, t))
        }).flatten();
        match r {
            Some(Ok(path)) => {
                log::info!("snapshot saved: {}", path.display());
                crate::app::surface::copy_picture_async(path);
                let text = format!("Snapshot saved to {} and copied", self.snap_dir_name());
                self.with_view(id, |v| v.show_toast(&text, 2500));
            }
            Some(Err(e)) => {
                self.with_view(id, |v| v.show_toast(&format!("No snapshot: {e}"), 2500));
            }
            None => {}
        }
    }

    /// Right-click menu of a camera window.
    fn show_view_menu(&mut self, id: u64) {
        let Some((permanent, muted, quality, qualities, on_top, fs, zoomed, floating)) = self.with_view(id, |v| {
            (v.permanent, v.muted, v.quality, v.qualities.clone(), v.on_top, v.fullscreen.is_some(), v.surface.as_ref().map(|s| s.zoom.is_zoomed()).unwrap_or(false), v.floating)
        }) else {
            return;
        };
        let it = |id: u32, text: &str, checked: bool| MenuItem::Item { id, text: text.into(), enabled: true, checked, bold: false };
        let q_items: Vec<MenuItem> = StreamQuality::ALL
            .iter()
            .rev()
            .enumerate()
            .map(|(k, q)| MenuItem::Item { id: M_VIEW + 20 + k as u32, text: q.label().into(), enabled: qualities.is_empty() || qualities.contains(q), checked: *q == quality, bold: false })
            .collect();
        if self.is_clip(id) {
            let paused = self.with_view(id, |v| v.surface.as_ref().and_then(|s| s.clip.as_ref()).map(|c| c.paused || c.ended)).flatten().unwrap_or(false);
            let items = vec![
                it(M_VIEW + 11, if paused { "Play\tSpace" } else { "Pause\tSpace" }, false),
                it(M_VIEW + 12, "Save clip...", false),
                it(M_VIEW, "Take snapshot\tS", false),
                it(M_VIEW + 1, "Full screen\tF", fs),
                it(M_VIEW + 2, "Sound\tM", !muted),
                it(M_VIEW + 4, "Always on top\tT", on_top),
                MenuItem::Item { id: M_VIEW + 6, text: "Reset zoom\t0".into(), enabled: zoomed, checked: false, bold: false },
                MenuItem::Item { id: M_VIEW + 10, text: "Back to stack".into(), enabled: floating && !fs, checked: false, bold: false },
                MenuItem::Sep,
                it(M_VIEW + 13, "Watch live", false),
                MenuItem::Sep,
                it(M_VIEW + 9, "Close\tCtrl+W", false),
            ];
            tray::show_menu(items, move |n| Cmd::ViewPick { view: id, id: n - M_VIEW });
            return;
        }
        let camera = self.with_view(id, |v| v.camera_id.clone()).unwrap_or_default();
        let items = vec![
            it(M_VIEW, "Take snapshot\tS", false),
            it(M_VIEW + 1, "Full screen\tF", fs),
            it(M_VIEW + 2, "Sound\tM", !muted),
            MenuItem::Sub { text: format!("Quality: {}\tH", quality.label()), items: q_items },
            if permanent { it(M_VIEW + 4, "Always on top\tT", on_top) } else { it(M_VIEW + 5, "Keep open\tP", false) },
            MenuItem::Item { id: M_VIEW + 6, text: "Reset zoom\t0".into(), enabled: zoomed, checked: false, bold: false },
            MenuItem::Item { id: M_VIEW + 10, text: "Back to stack".into(), enabled: floating && !fs, checked: false, bold: false },
            MenuItem::Sep,
            it(M_VIEW + 7, "Open in UniFi Protect", false),
            it(M_VIEW + 8, "Open snapshots folder", false),
            MenuItem::Sep,
            self.snooze_items(&camera, M_VIEW + 30),
            MenuItem::Sep,
            it(M_VIEW + 9, "Close\tCtrl+W", false),
        ];
        tray::show_menu(items, move |n| Cmd::ViewPick { view: id, id: n - M_VIEW });
    }

    /// The snooze choices of one camera's menu; ids from `base`: 0 to 2 snooze, 3 resumes.
    fn snooze_items(&self, camera: &str, base: u32) -> MenuItem {
        let item = |id: u32, text: &str| MenuItem::Item { id: base + id, text: text.into(), enabled: true, checked: false, bold: false };
        match self.settings.snooze.camera(camera, now_ms()) {
            Some(_) => item(3, "Resume its alerts"),
            None => MenuItem::Sub { text: "Snooze its alerts".into(), items: vec![item(0, "15 minutes"), item(1, "1 hour"), item(2, "Until I resume")] },
        }
    }

    /// Snoozes (or resumes) the alerts of one camera, as chosen in its menu.
    fn snooze_camera(&mut self, camera: &str, choice: u32) {
        let (until, text) = match choice {
            0 => (Some(now_ms() + 15 * 60_000), "Its alerts are snoozed for 15 minutes"),
            1 => (Some(now_ms() + 60 * 60_000), "Its alerts are snoozed for 1 hour"),
            2 => (Some(FOREVER), "Its alerts are snoozed until you resume them"),
            3 => (None, "Its alerts are back"),
            _ => return,
        };
        self.settings.snooze.set_camera(camera, until);
        self.save();
        self.toast_on(camera, text, 2500);
    }

    fn on_view_menu(&mut self, id: u64, n: u32) {
        let btn = match n {
            0 => Btn::Snapshot,
            1 => Btn::FullScreen,
            2 => Btn::Mute,
            4 => Btn::OnTop,
            5 => Btn::Pin,
            6 => Btn::ZoomReset,
            7 => Btn::Open,
            8 => {
                sys::open_url(&self.snap_dir().display().to_string());
                return;
            }
            9 => Btn::Close,
            10 => Btn::BackToStack,
            11 => Btn::PlayPause,
            12 => Btn::SaveClip,
            13 => Btn::Live,
            20..=22 => {
                let q = StreamQuality::ALL[2 - (n - 20) as usize];
                if let Some(cam) = self.with_view(id, |v| v.camera_id.clone()) {
                    self.set_quality(id, &cam, q);
                }
                return;
            }
            30..=33 => {
                if let Some(cam) = self.with_view(id, |v| v.camera_id.clone()) {
                    self.snooze_camera(&cam, n - 30);
                }
                return;
            }
            _ => return,
        };
        self.on_button(id, btn);
    }

    /// The user moved or resized a window. Moving takes it out of the stack (it stays where it
    /// was put); resizing keeps that size until it closes. Either way it is kept open.
    fn on_moved(&mut self, id: u64, resized: bool) {
        let Some((before, after, fs, floating)) = self.with_view(id, |v| {
            v.hold.end();
            (v.placed, v.rect(), v.fullscreen.is_some(), v.floating)
        }) else {
            return;
        };
        if fs {
            return;
        }
        let tol = (6.0 * sys::scale_at(after)) as i32;
        let outcome = placement::classify_move(placement::drag_start(before, after, resized), after, tol);
        if outcome == MoveOutcome::Unchanged {
            // the stack may have changed meanwhile
            self.relayout_stack(true);
            return;
        }
        let order = if outcome == MoveOutcome::DraggedOut { self.drop_order(id, after, floating) } else { None };
        if let Some(order) = order {
            // dropped near the stack: it joins there (a window from the stack keeps its size,
            // one coming back from outside takes the default size, like a reopened one)
            self.with_view(id, |v| {
                v.make_permanent();
                if v.floating {
                    v.size = None;
                }
                v.floating = false;
            });
            self.join_stack(id, order);
            return;
        }
        self.with_view(id, |v| {
            v.placed = after;
            v.make_permanent();
            if outcome == MoveOutcome::Resized {
                v.size = Some((after.w, after.h));
            } else {
                v.floating = true;
            }
        });
        if outcome == MoveOutcome::DraggedOut && !floating {
            if let Some(rc) = self.views.get(&id).cloned() {
                self.leave_stack(id, &rc);
            }
        }
        // a resize keeps its place in the stack; a drag out leaves a gap to close
        self.relayout_stack(true);
    }

    /// The place in the stack a window dropped at `at` joins, as an order number. None: too far.
    fn drop_order(&self, id: u64, at: Rect, floating: bool) -> Option<u64> {
        let p = self.stack_place();
        let now = self.read_stack(&p, Some(id));
        let v = self.views.get(&id)?.borrow();
        let size = if floating { None } else { v.size }.unwrap_or_else(|| self.default_size(&v.camera_id, p.scale));
        let size = if now.shared { p.limit(size) } else { size };
        let (pos, _) = placement::drop_slot(p.work, p.corner, &now.sizes(), now.gap, at, size, shared_stack::drop_reach(p.dpi))?;
        Some(shared_stack::drop_order(&now.orders(), pos, popupstack::tick()))
    }

    // ---------------------------------------------------------------- doorbell

    fn on_ring(&mut self, camera: &str) {
        let now = mono_ms();
        if self.last_ring.get(camera).map(|&t| now - t < 8000).unwrap_or(false) {
            return;
        }
        self.last_ring.insert(camera.to_string(), now);
        let types: BTreeSet<AlertType> = [AlertType::DoorbellRing].into_iter().collect();
        let (wd, min) = local_week_minute();
        let Some((_, rule)) = match_rule(&self.settings.rules, camera, &types, wd, min) else {
            self.add_history(camera, &[AlertType::DoorbellRing], "Ring (no rule)");
            return;
        };
        let rule = rule.clone();
        match rule.action {
            Action::Ignore => return,
            Action::Popup | Action::Toast => {
                // ring handled like any other alert: a short event
                self.on_alert(camera, &types, true);
                if let Some(&id) = self.cam_views.get(camera) {
                    self.with_view(id, |v| {
                        if let Some(l) = &mut v.life {
                            l.event_ended(now);
                        }
                    });
                }
                return;
            }
            Action::Call => {}
        }
        if self.snoozed(camera) {
            self.add_history(camera, &[AlertType::DoorbellRing], "Missed (snoozed)");
            return;
        }
        if !self.settings.quiet.doorbell_rings && self.settings.quiet.active(wd, min) {
            self.add_history(camera, &[AlertType::DoorbellRing], "Missed (quiet hours)");
            return;
        }
        if self.in_call(camera) {
            return;
        }
        if self.ring_window(camera, &rule).is_none() {
            self.add_history(camera, &[AlertType::DoorbellRing], "Missed (no room)");
            return;
        }
        let line = self.add_history(camera, &[AlertType::DoorbellRing], RINGING);
        self.start_ring(camera, &rule, line);
    }

    /// The camera's window rings, or is on a call.
    fn in_call(&self, camera: &str) -> bool {
        self.cam_views.get(camera).and_then(|&id| self.with_view(id, |v| v.call.is_some())).unwrap_or(false)
    }

    /// The window for a call: the camera's when it is open, else a new one, if there is room.
    fn ring_window(&mut self, camera: &str, rule: &Rule) -> Option<u64> {
        if let Some(&id) = self.cam_views.get(camera) {
            return Some(id);
        }
        let id = self.open_temp(camera, true, rule.linger_s, 0, false, &[AlertType::DoorbellRing])?;
        self.with_view(id, |v| v.ring_opened = true);
        Some(id)
    }

    /// Makes the camera's window a ringing call. `line`: its line in the history.
    fn start_ring(&mut self, camera: &str, rule: &Rule, line: i64) {
        let now = mono_ms();
        let Some(&id) = self.cam_views.get(camera) else { return };
        self.with_view(id, |v| {
            v.call = Some(CallState::Ringing { since: now });
            v.chips = vec![AlertType::DoorbellRing];
            v.life = Some(PopupLife::new(now, rule.linger_s as u64 * 1000, 0, false));
            v.invalidate();
        });
        let db = &self.settings.doorbell;
        let path = if db.ring_sound.is_empty() { audio::builtin_sound(true).display().to_string() } else { db.ring_sound.clone() };
        self.ring_sound = audio::play_sound(&path, db.ring_volume, db.repeat_until_answered, &audio::mpv_device_name(&db.speaker_device))
            .map_err(|e| log::warn!("ring sound: {e:#}"))
            .ok();
        self.rings.push(Ring { view: id, camera: camera.to_string(), until: now + db.ring_timeout_s.max(5) as u64 * 1000, line });
        if self.settings.doorbell.bring_to_front {
            self.with_view(id, |v| unsafe {
                use windows::Win32::UI::WindowsAndMessaging::*;
                let _ = SetWindowPos(v.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            });
        }
    }

    /// This window rings no more. The sound goes with the last one.
    fn end_ring(&mut self, id: u64) -> Option<Ring> {
        let r = self.rings.remove(self.rings.iter().position(|r| r.view == id)?);
        if self.rings.is_empty() {
            self.ring_sound = None;
        }
        Some(r)
    }

    fn answer(&mut self, id: u64) {
        let now = mono_ms();
        let Some(ring) = self.end_ring(id) else { return };
        // another doorbell may still ring; one that is on a call gives way
        self.ring_sound = None;
        for other in self.views.keys().copied().collect::<Vec<_>>() {
            if other != id && self.with_view(other, |v| matches!(v.call, Some(CallState::InCall { .. }))) == Some(true) {
                self.hang_up(other, self.settings.doorbell.close_on_hang_up);
            }
        }
        let camera = ring.camera;
        let ptt = self.settings.doorbell.talk_mode == porchlight::core::settings::TalkMode::PushToTalk;
        self.with_view(id, |v| {
            v.call = Some(CallState::InCall { since: now, mic_muted: false, push_to_talk: ptt, talking: false });
            v.call_line = ring.line;
            v.muted_before = Some(v.muted);
            v.set_muted(false);
            v.invalidate();
        });
        self.history.set_outcome(&camera, ring.line, "Answered");
        self.refresh_history();
        if self.demo.is_some() {
            // demo: only the microphone level, nothing is sent
            match audio::start_mic_test(&self.settings.doorbell.mic_device) {
                Ok(m) => self.talk = Some((id, m)),
                Err(e) => self.talk_failed(id, &format!("{e:#}")),
            }
            return;
        }
        let cam = camera.clone();
        self.client.with_session(
            move |s| async move { s.talkback(&cam).await },
            move |r| post(Cmd::Talkback { view: id, result: r.map_err(|e| format!("{e:#}")) }),
        );
    }

    fn on_talkback(&mut self, id: u64, result: Result<porchlight::core::protect::TalkbackSession, String>) {
        let in_call = self.with_view(id, |v| matches!(v.call, Some(CallState::InCall { .. }))).unwrap_or(false);
        if !in_call {
            return;
        }
        let ptt = self.settings.doorbell.talk_mode == porchlight::core::settings::TalkMode::PushToTalk;
        let r = result.and_then(|s| {
            log::info!("talkback session: {} {} Hz -> {}", s.codec, s.sampling_rate, s.url);
            audio::start_talk(&s, &self.settings.doorbell.mic_device, ptt).map_err(|e| format!("{e:#}"))
        });
        match r {
            Ok(mic) => self.talk = Some((id, mic)),
            Err(e) => self.talk_failed(id, &e),
        }
    }

    /// Answered, but the talking did not start: no call any more. The window stays, with sound,
    /// to see and hear who is there.
    fn talk_failed(&mut self, id: u64, error: &str) {
        log::warn!("talkback failed: {error}");
        tray::notify("Two-way talk did not start", error);
        let Some((cam, line)) = self.with_view(id, |v| (v.camera_id.clone(), v.call_line)) else { return };
        self.with_view(id, |v| {
            v.muted_before = None;
            v.make_permanent();
        });
        self.end_call(id);
        self.with_view(id, |v| v.show_toast("Talk did not start. You can still see and hear.", 8000));
        self.history.set_outcome(&cam, line, "Answered (talk failed)");
        self.refresh_history();
    }

    /// Declined: a window the ring opened closes; a window that was already open goes back to
    /// the live picture (its alert bar lingers).
    fn ignore_ring(&mut self, id: u64) {
        if let Some(r) = self.end_ring(id) {
            self.history.set_outcome(&r.camera, r.line, "Ignored");
            self.refresh_history();
        }
        let close = self.with_view(id, |v| v.ring_opened && !v.permanent).unwrap_or(false);
        if close {
            self.close_view(id);
        } else {
            self.end_call(id);
        }
    }

    fn end_call(&mut self, id: u64) {
        let now = mono_ms();
        self.with_view(id, |v| {
            v.call = None;
            v.ring_opened = false;
            if let Some(m) = v.muted_before.take() {
                v.set_muted(m);
            }
            if let Some(l) = &mut v.life {
                l.event_ended(now);
            }
            v.invalidate();
        });
    }

    fn hang_up(&mut self, id: u64, close: bool) {
        if self.talk.as_ref().map(|t| t.0 == id).unwrap_or(false) {
            self.talk = None;
        }
        let close = close && self.with_view(id, |v| !v.permanent).unwrap_or(false);
        if close {
            self.close_view(id);
        } else {
            self.end_call(id);
        }
    }

    /// Does what a rule does, with its first camera, whatever the schedule, snoozes and quiet
    /// hours say. Nothing goes into the history. What to tell the user, and whether it was shown.
    pub fn test_rule(&mut self, rule: &Rule) -> (String, bool) {
        if rule.action == Action::Ignore {
            return ("This rule keeps alerts away, so there is nothing to show.".into(), true);
        }
        let cams = self.sorted_cameras();
        // (a doorbell for a call, when the rule has one)
        let mut fit: Vec<&Camera> = cams.iter().filter(|c| c.connected && rule.covers_camera(&c.id)).collect();
        fit.sort_by_key(|c| rule.action == Action::Call && !c.is_doorbell);
        let Some(cam) = fit.first().map(|c| (*c).clone()) else { return ("None of its cameras is connected.".into(), false) };
        let shown = &rule.types[..rule.types.len().min(1)];
        if rule.action == Action::Toast {
            self.notify_camera(&cam.id, &cam.name, &format!("Test: {}", shown.iter().map(|t| t.label()).collect::<String>()));
            return (format!("Sent a notification for {}.", cam.name), true);
        }
        if self.in_call(&cam.id) {
            return (format!("{} is on a call.", cam.name), false);
        }
        if rule.action == Action::Call {
            if self.ring_window(&cam.id, rule).is_none() {
                return ("There is no room: five alert windows are busy.".into(), false);
            }
            self.start_ring(&cam.id, rule, 0);
            return (format!("Rings for {}. Answer starts a real call: people at the door can hear you.", cam.name), true);
        }
        let now = mono_ms();
        let id = match self.cam_views.get(&cam.id).copied() {
            Some(id) => {
                self.mark_alert(id, rule, shown, now);
                id
            }
            None => match self.open_temp(&cam.id, !rule.start_unmuted, rule.linger_s, rule.max_s, true, shown) {
                Some(id) => id,
                None => return ("There is no room: five alert windows are busy.".into(), false),
            },
        };
        self.play_chime(rule);
        // over at once, unless a real alert is on
        if !self.alerts.is_running(&cam.id) {
            self.with_view(id, |v| {
                if let Some(l) = &mut v.life {
                    l.event_ended(now);
                }
                v.invalidate();
            });
        }
        (format!("Shows {} for {} s, as after an alert.", cam.name, rule.linger_s), true)
    }

    // ---------------------------------------------------------------- history

    /// Adds a line to the history. Its time, which tells it from the camera's other lines.
    fn add_history(&mut self, camera: &str, types: &[AlertType], outcome: &str) -> i64 {
        let when_ms = self.history.free_time(camera, now_ms());
        self.history.push(HistoryEntry {
            when_ms,
            camera_id: camera.to_string(),
            camera_name: self.camera_name(camera),
            types: types.to_vec(),
            outcome: outcome.to_string(),
            end_ms: None,
            thumbnail: None,
        });
        self.refresh_history();
        if self.demo.is_some() {
            return when_ms;
        }
        let cam = camera.to_string();
        let dir = thumbs_dir();
        self.client.with_session(
            move |s| async move { s.snapshot(&cam).await.map(|b| (b, cam)) },
            move |r| {
                if let Ok((bytes, cam)) = r {
                    let _ = std::fs::create_dir_all(&dir);
                    let path = dir.join(format!("{when_ms}-{}.jpg", &cam[..cam.len().min(12)]));
                    // some cameras send 4K snapshots: keep a small copy only
                    let Some(small) = porchlight::core::thumbs::shrink(&bytes, porchlight::core::thumbs::THUMB_W) else { return };
                    if std::fs::write(&path, small).is_ok() {
                        prune_thumbs(&dir);
                        post(Cmd::Thumbnail { camera: cam, when_ms, path: path.display().to_string() });
                    }
                }
            },
        );
        when_ms
    }

    fn fill_history(&mut self, n: usize) {
        if self.demo.is_none() {
            // a real console: entries as alerts make them, each with a fresh snapshot (read-only)
            for c in self.sorted_cameras() {
                self.add_history(&c.id, &[AlertType::Motion], "Test entry");
            }
            return;
        }
        let pics: Vec<String> = std::fs::read_dir(sys::data_dir().join("thumbs")).map(|d| d.flatten().map(|e| e.path().display().to_string()).collect()).unwrap_or_default();
        let cams = self.sorted_cameras();
        for i in 0..n {
            let Some(c) = cams.get(i % cams.len().max(1)) else { return };
            let when_ms = now_ms() - (n - i) as i64 * 11 * 60_000;
            self.history.push(HistoryEntry {
                when_ms,
                camera_id: c.id.clone(),
                camera_name: c.name.clone(),
                types: vec![[AlertType::Person, AlertType::Vehicle, AlertType::Motion][i % 3]],
                outcome: "Window".into(),
                end_ms: None,
                thumbnail: if pics.is_empty() { None } else { Some(pics[i % pics.len()].clone()) },
            });
        }
        self.refresh_history();
    }

    /// Empties the history and deletes its pictures.
    pub fn clear_history(&mut self) {
        let dir = thumbs_dir();
        let pics = self.history.clear();
        self.settings.history_cleared_ms = now_ms();
        self.save();
        self.save_past();
        if self.demo.is_none() {
            for p in pics.iter().map(std::path::Path::new).filter(|p| p.parent() == Some(dir.as_path())) {
                let _ = std::fs::remove_file(p);
            }
        }
        self.save_history();
        self.refresh_history();
    }

    /// Writes the history to its file if it changed. (The demo keeps none.)
    fn save_history(&mut self) {
        if self.demo.is_some() || !self.history.take_changed() {
            return;
        }
        let path = history_path();
        let tmp = path.with_extension("json.tmp");
        if let Err(e) = std::fs::write(&tmp, self.history.to_json()).and_then(|_| std::fs::rename(&tmp, &path)) {
            log::warn!("cannot save the alert history: {e}");
        }
    }

    // ---------------------------------------------------------------- tray and hotkeys

    // ---------------------------------------------------------------- tray flyout

    fn toggle_flyout(&mut self) {
        if flyout::is_open() {
            flyout::hide();
            return;
        }
        if flyout::just_hidden() {
            // this click is the one that closed it
            return;
        }
        flyout::show(self.fly_state(), tray::icon_rect());
        self.fetch_fly_thumbs();
    }

    /// Puts the camera in row `from` of the panel at row `to`, and remembers the order.
    fn move_camera(&mut self, from: usize, to: usize) {
        let ids = |v: Vec<Camera>| v.into_iter().map(|c| c.id).collect::<Vec<_>>();
        let (all, visible) = (ids(self.sorted_cameras()), ids(self.panel_cameras()));
        self.settings.camera_order = porchlight::core::panel::moved(&all, &visible, &self.settings.camera_order, from, to);
        self.save();
        self.refresh_history();
    }

    /// The menu of a camera row in the panel. The panel stays open behind it.
    fn show_fly_cam_menu(&mut self, i: usize) {
        let cams = self.panel_cameras();
        let Some(c) = cams.get(i) else { return };
        let item = |id: u32, text: &str, enabled: bool| MenuItem::Item { id, text: text.into(), enabled, checked: false, bold: false };
        let open = self.cam_views.contains_key(&c.id);
        let items = vec![
            item(1, if open { "Close window" } else { "Open window" }, c.connected),
            MenuItem::Sep,
            item(2, "Move up", i > 0),
            item(3, "Move down", i + 1 < cams.len()),
            item(4, "Hide", true),
            MenuItem::Sep,
            self.snooze_items(&c.id, 10),
        ];
        let camera = c.id.clone();
        tray::show_menu(items, move |id| Cmd::CamPick { camera, id });
    }

    fn on_cam_menu(&mut self, camera: &str, pick: u32) {
        // (its place, which may have changed while the menu was open)
        let cams = self.panel_cameras();
        let Some(i) = cams.iter().position(|c| c.id == camera) else { return };
        match pick {
            1 => self.toggle_camera(camera),
            2 if i > 0 => self.move_camera(i, i - 1),
            3 if i + 1 < cams.len() => self.move_camera(i, i + 1),
            4 => {
                self.settings.hidden_cameras.push(camera.to_string());
                self.save();
                self.fill_hidden_cameras();
            }
            10..=13 => self.snooze_camera(camera, pick - 10),
            _ => {}
        }
    }

    /// Shows the current theme, colours and icon everywhere.
    pub fn restyle(&mut self) {
        crate::app::shortcuts::sync(theme::icon());
        tray::icon_changed();
        flyout::retheme();
        for rc in self.views.values() {
            if let Ok(mut v) = rc.try_borrow_mut() {
                tray::set_window_icon(v.hwnd);
                v.invalidate();
            }
        }
        self.restyle_windows();
    }

    fn fly_state(&self) -> FlyState {
        let now = now_ms();
        let cams = self
            .panel_cameras()
            .iter()
            .map(|c| {
                let last = self.history.iter().find(|e| e.camera_id == c.id);
                let snoozed = self.settings.snooze.camera(&c.id, now);
                let detail = match last {
                    _ if snoozed.is_some() => snooze::left(snoozed.unwrap_or_default(), now),
                    Some(e) if now - e.when_ms < 24 * 3600_000 => {
                        let what = e.types.first().map(|t| t.label().to_string()).unwrap_or_else(|| "Motion".into());
                        format!("{what} {}", ago(now - e.when_ms))
                    }
                    _ => {
                        let m = c.model.trim_start_matches("UVC ").trim();
                        if m.is_empty() {
                            "Camera".to_string()
                        } else {
                            m.to_string()
                        }
                    }
                };
                FlyCam {
                    id: c.id.clone(),
                    name: c.name.clone(),
                    detail,
                    connected: c.connected,
                    open: self.cam_views.contains_key(&c.id),
                    thumb: self.fly_thumbs.get(&c.id).map(|(t, _)| t.clone()),
                }
            })
            .collect();
        let (status, status_kind) = match &self.status {
            ConnStatus::Connected { address, .. } => {
                let host = address.trim_start_matches("https://").trim_start_matches("http://").trim_end_matches('/').to_string();
                let n = self.cameras.iter().filter(|c| c.connected).count();
                (format!("{n} of {} cameras online · {host}", self.cameras.len()), StatusKind::Ok)
            }
            ConnStatus::Connecting { .. } => ("Connecting…".to_string(), StatusKind::Busy),
            ConnStatus::Error(e) => (format!("Not connected: {}", e.chars().take(48).collect::<String>()), StatusKind::Bad),
            ConnStatus::NotConfigured => ("Not set up. Open Settings to connect.".to_string(), StatusKind::Bad),
        };
        let snooze = self.settings.snooze.all.map(|t| if t == FOREVER { "Resume alerts".to_string() } else { snooze::left(t, now) });
        FlyState {
            cams,
            status,
            status_kind,
            snooze,
            any_open: !self.views.is_empty(),
            hidden: self.cameras.len() - self.panel_cameras().len(),
            setup: matches!(self.status, ConnStatus::NotConfigured),
        }
    }

    /// Fetches a fresh picture of each camera for the flyout (at most once a minute each).
    fn fetch_fly_thumbs(&mut self) {
        let now = mono_ms();
        for (i, c) in self.panel_cameras().into_iter().enumerate() {
            if !c.connected || self.fly_fetching.contains(&c.id) {
                continue;
            }
            if let Some((_, at)) = self.fly_thumbs.get(&c.id) {
                if now.saturating_sub(*at) < 60_000 {
                    continue;
                }
            }
            if self.demo.is_some() {
                let thumb = demo_thumb(i);
                self.fly_thumbs.insert(c.id.clone(), (std::rc::Rc::new(thumb), now));
                continue;
            }
            self.fly_fetching.insert(c.id.clone());
            let cam = c.id.clone();
            let failed = c.id.clone();
            self.client.with_session(
                move |s| async move { s.snapshot(&cam).await.map(|b| (b, cam)) },
                move |r| match r {
                    Ok((bytes, cam)) => {
                        std::thread::spawn(move || post(Cmd::FlyThumb { thumb: decode_thumb(&bytes, 320), camera: cam }));
                    }
                    Err(e) => {
                        log::debug!("flyout picture: {e:#}");
                        post(Cmd::FlyThumb { camera: failed, thumb: None });
                    }
                },
            );
        }
        if self.demo.is_some() && flyout::is_open() {
            flyout::update(self.fly_state());
        }
    }

    fn on_flyout(&mut self, hit: flyout::Hit) {
        use flyout::Hit;
        match hit {
            Hit::Cam(i) => {
                let cams = self.panel_cameras();
                let Some(c) = cams.get(i) else { return };
                if !c.connected {
                    return;
                }
                let id = c.id.clone();
                self.toggle_camera(&id);
            }
            Hit::Setup => {
                flyout::hide();
                self.open_settings(Some(0));
            }
            Hit::CloseAll => {
                self.close_all_windows();
            }
            Hit::Snooze => {
                if self.settings.snooze.all.is_some() {
                    self.set_snooze(None);
                } else {
                    flyout::hide();
                    self.show_snooze_menu();
                }
            }
            Hit::History => {
                flyout::hide();
                self.open_history();
            }
            Hit::Quit => {
                flyout::hide();
                self.quit();
            }
            Hit::Settings => {
                flyout::hide();
                self.open_settings(None);
            }
        }
    }

    fn show_snooze_menu(&mut self) {
        let items = vec![
            MenuItem::Item { id: 0, text: "Snooze alerts for".into(), enabled: false, checked: false, bold: false },
            MenuItem::Item { id: M_SNOOZE_15, text: "15 minutes".into(), enabled: true, checked: false, bold: false },
            MenuItem::Item { id: M_SNOOZE_60, text: "1 hour".into(), enabled: true, checked: false, bold: false },
            MenuItem::Item { id: M_SNOOZE_FOREVER, text: "Until I resume".into(), enabled: true, checked: false, bold: false },
        ];
        tray::show_menu(items, Cmd::Menu);
    }

    fn sorted_cameras(&self) -> Vec<Camera> {
        let mut cams = self.cameras.clone();
        porchlight::core::panel::sort_cameras(&mut cams, &self.settings.camera_order, |c| &c.id, |c| &c.name);
        cams
    }

    /// The cameras the tray panel shows.
    fn panel_cameras(&self) -> Vec<Camera> {
        let mut cams = self.sorted_cameras();
        cams.retain(|c| !self.settings.hidden_cameras.contains(&c.id));
        cams
    }

    /// Snoozes all alerts for so many minutes (0: until the user resumes them), or resumes them.
    fn set_snooze(&mut self, minutes: Option<i64>) {
        self.settings.snooze.all = minutes.map(|m| if m == 0 { FOREVER } else { now_ms() + m * 60_000 });
        self.save();
        let label = match minutes {
            None => "Alerts resumed".to_string(),
            Some(0) => "Alerts snoozed until you resume them".to_string(),
            Some(m) => format!("Alerts snoozed for {m} minutes"),
        };
        tray::notify("Porchlight", &label);
        let s = self.status.clone();
        self.on_client(ToUi::Status(s));
    }

    fn on_menu(&mut self, id: u32) {
        match id {
            M_CLOSE_WINDOWS => self.close_all_windows(),
            M_SNOOZE_15 => self.set_snooze(Some(15)),
            M_SNOOZE_60 => self.set_snooze(Some(60)),
            M_SNOOZE_FOREVER => self.set_snooze(Some(0)),
            M_RESUME => self.set_snooze(None),
            M_HISTORY => self.open_history(),
            M_SETTINGS => self.open_settings(None),
            M_UPDATE_NOW => self.update_now(),
            M_QUIT => self.quit(),
            id if (500..509).contains(&id) => self.open_settings(Some((id - 500) as i32)),
            id if (M_LIVE_CAM..M_LIVE_CAM + 500).contains(&id) => {
                if let Some(c) = self.sorted_cameras().get((id - M_LIVE_CAM) as usize) {
                    let cid = c.id.clone();
                    self.open_live(&cid);
                }
            }
            id if (M_CAM..M_CAM + 500).contains(&id) => {
                if let Some(c) = self.sorted_cameras().get((id - M_CAM) as usize) {
                    let cid = c.id.clone();
                    self.toggle_camera(&cid);
                }
            }
            _ => {}
        }
    }

    fn on_hotkey(&mut self, id: i32) {
        match id {
            HK_DISMISS => self.dismiss_all(),
            HK_SNOOZE => {
                let on = self.settings.snooze.all.is_none();
                self.set_snooze(on.then_some(60));
            }
            HK_ANSWER => {
                if let Some(r) = self.rings.last() {
                    let v = r.view;
                    self.answer(v);
                } else if let Some((v, _)) = &self.talk {
                    let v = *v;
                    self.hang_up(v, self.settings.doorbell.close_on_hang_up);
                } else {
                    let call = self.views.keys().copied().find(|id| self.with_view(*id, |v| matches!(v.call, Some(CallState::InCall { .. }))).unwrap_or(false));
                    if let Some(v) = call {
                        self.hang_up(v, self.settings.doorbell.close_on_hang_up);
                    }
                }
            }
            _ => {}
        }
    }

    // ---------------------------------------------------------------- updates

    pub fn start_update_check(&mut self, download: bool) {
        if self.update.checking {
            return;
        }
        self.update.checking = true;
        let pre = self.settings.updates.channel == UpdateChannel::PreRelease;
        updater::check(&self.rt, pre, self.settings.updates.bad_versions.clone(), download);
        self.refresh_update_ui();
    }

    fn on_update(&mut self, m: UpdateMsg) {
        self.update.checking = false;
        match m {
            UpdateMsg::UpToDate => {
                self.update.status = format!("Up to date (checked {}).", chrono::Local::now().format("%H:%M"));
                self.update.available = None;
                self.update.ready = None;
                self.update.install_when_ready = false;
            }
            UpdateMsg::Available { version, notes } => {
                self.update.status = format!("Version {version} is available. You have {}.", porchlight::VERSION);
                self.update.notes = notes;
                if self.update.ready.as_ref().map(|r| r.0 != version).unwrap_or(false) {
                    self.update.ready = None; // an older one was downloaded earlier
                }
                if !self.update.asked && self.update.available.as_deref() != Some(&version) {
                    tray::notify("Porchlight update", &format!("Version {version} is available. Open Settings > Updates to install it."));
                }
                self.update.available = Some(version);
                if self.update.install_when_ready {
                    // "Update now" was clicked while this check ran
                    self.start_update_check(true);
                }
            }
            UpdateMsg::Ready { version, notes } => {
                self.update.notes = notes.clone();
                self.update.status = format!("Version {version} is downloaded and checked. You have {}.", porchlight::VERSION);
                self.update.available = Some(version.clone());
                self.update.ready = Some((version, notes));
            }
            UpdateMsg::Failed(e) => {
                log::warn!("update check: {e}");
                self.update.status = format!("Update check failed: {e}");
                self.update.install_when_ready = false;
            }
        }
        self.refresh_update_ui();
    }

    fn update_now(&mut self) {
        if let Some((v, _)) = self.update.ready.clone() {
            self.install_update(&v);
        } else {
            self.update.install_when_ready = true;
            self.start_update_check(true);
            self.refresh_update_ui();
        }
    }

    fn idle(&self) -> bool {
        !self.views.values().any(|v| v.try_borrow().map(|v| v.clip.is_some() || v.call.is_some()).unwrap_or(true))
            && self.temp_slots().is_empty()
            && self.talk.is_none()
            && self.rings.is_empty()
            && !self.settings_open()
            && !self.history_visible()
            && !tray::menu_open()
            && !crate::app::ui::dialog_open()
    }

    fn install_update(&mut self, version: &str) {
        log::info!("installing update {version}");
        let mut extra = vec![];
        // windows the user opened come back after the update
        let keep: Vec<String> = self.views.values().filter_map(|v| v.try_borrow().ok().filter(|v| v.permanent && v.clip.is_none()).map(|v| v.camera_id.clone())).collect();
        if !keep.is_empty() {
            extra.push("--reopen".to_string());
            extra.push(keep.join(","));
        }
        self.save();
        // the new version reads it when it starts, and writes it from then on: not saved after this
        self.save_history();
        // hand over tray and hotkeys to the new process
        tray::set_hotkeys(&[]);
        tray::remove();
        match updater::install(version, &extra) {
            Ok(true) => {
                log::info!("new version started; exiting");
                sys::end_soon();
                self.shutdown();
                sys::end_process();
            }
            Ok(false) => {
                self.settings.updates.bad_versions.push(version.to_string());
                self.save();
                self.update.ready = None;
                self.update.available = None;
                tray::create();
                self.apply_hotkeys();
                let s = self.status.clone();
                self.on_client(ToUi::Status(s));
                self.update.status = format!("Version {version} did not start, so Porchlight kept {}.", porchlight::VERSION);
                tray::notify("Update rolled back", &self.update.status.clone());
            }
            Err(e) => {
                tray::create();
                self.apply_hotkeys();
                let s = self.status.clone();
                self.on_client(ToUi::Status(s));
                self.update.status = format!("Update failed: {e:#}");
                tray::notify("Update failed", &self.update.status.clone());
            }
        }
        self.refresh_update_ui();
    }

    // ---------------------------------------------------------------- tick

    fn tick(&mut self) {
        self.load_shown_pictures();
        self.keep_accent();
        let now = mono_ms();
        let mut cursor = windows::Win32::Foundation::POINT::default();
        unsafe {
            let _ = windows::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut cursor);
        }
        let mut to_close = vec![];
        for (&id, rc) in &self.views {
            let Ok(mut v) = rc.try_borrow_mut() else { continue };
            v.tick_retry(now);
            let r = v.rect();
            let hovered = cursor.x >= r.x && cursor.x < r.right() && cursor.y >= r.y && cursor.y < r.bottom();
            v.hovered = hovered;
            let busy = matches!(v.call, Some(CallState::Ringing { .. }) | Some(CallState::InCall { .. }));
            if !busy {
                let permanent = v.permanent;
                let ended = v.life.as_mut().map(|l| l.tick(now, hovered && !permanent) == Tick::Close).unwrap_or(false);
                if ended && permanent {
                    // the alert bar goes; the window stays
                    v.life = None;
                    v.chips.clear();
                } else if ended {
                    to_close.push(id);
                }
            }
            if v.life.is_some() || !v.permanent {
                v.invalidate();
            }
        }
        for id in to_close {
            self.close_view(id);
        }
        // windows without video: ask the console again where to get it
        if matches!(self.status, ConnStatus::Connected { .. }) {
            let ids: Vec<u64> = self.views.keys().copied().collect();
            for id in ids {
                let due = self.with_view(id, |v| match &mut v.ask_again {
                    _ if v.clip.is_some() => false,
                    Some((at, _)) if now >= *at => {
                        *at = u64::MAX; // until the answer
                        true
                    }
                    Some(_) => false,
                    // the address it has stopped working (they change when the console restarts)
                    None => v.failed_tries() >= 3 && now >= v.asked_at + 30_000,
                });
                if due == Some(true) {
                    self.ask_video_again(id);
                }
            }
        }
        if now >= self.next_history_save {
            self.next_history_save = now + 2000;
            self.save_history();
        }
        // ring timeout -> missed
        let over: Vec<u64> = self.rings.iter().filter(|r| now >= r.until).map(|r| r.view).collect();
        for id in over {
            if let Some(r) = self.end_ring(id) {
                self.history.set_outcome(&r.camera, r.line, MISSED);
                self.refresh_history();
                self.with_view(id, |v| {
                    v.call = None;
                    if let Some(l) = &mut v.life {
                        l.set_pinned(false, now);
                        l.event_ended(now);
                    }
                    v.invalidate();
                });
            }
        }
        // events that never ended
        let max_ms = self.settings.rules.iter().map(|r| r.max_s).max().unwrap_or(120).max(30) as i64 * 1000;
        for ch in self.engine.expire(now_ms(), max_ms) {
            self.on_change(ch);
        }
        if self.hotkeys_off && !self.hotkey_page_active() {
            self.apply_hotkeys(); // the box they were off for is gone
        }
        let (all, cams) = self.settings.snooze.expire(now_ms());
        if all {
            self.set_snooze(None);
        } else if !cams.is_empty() {
            self.save();
        }
        if self.displays_at.map(|t| now >= t).unwrap_or(false) {
            self.displays_changed();
        }
        // another app may have ended without a word, or the taskbar changed size
        // (not while monitors come and go: `displays_at`)
        if now >= self.next_stack_check && self.displays_at.is_none() {
            self.next_stack_check = now + 2000;
            let dragging = self.views.values().any(|v| v.try_borrow().map(|v| v.hold.is_moving()).unwrap_or(false));
            if !self.stack.is_empty() || dragging {
                self.relayout_stack(true);
            }
        }
        if self.save_at.map(|t| now >= t).unwrap_or(false) {
            self.save();
        }
        if let Some(d) = &mut self.demo {
            for ev in d.tick(now) {
                self.on_event(ev);
            }
        }
        // after an update: tell the old process we are up
        if let Some(pid) = self.args.after_update {
            if !self.after_update_signalled && now - self.started > 3000 {
                self.after_update_signalled = true;
                updater::signal_started(pid);
                tray::notify("Porchlight updated", &format!("Now running version {}.", porchlight::VERSION));
            }
        }
        // updates
        if self.settings.updates.mode != UpdateMode::Off && !self.args.demo && now >= self.update.next_check {
            self.update.next_check = now + 6 * 3600 * 1000;
            self.start_update_check(self.settings.updates.mode == UpdateMode::Automatic);
        }
        if self.update.asked && !self.settings_open() {
            self.update.asked = false;
        }
        if let Some((v, _)) = self.update.ready.clone() {
            let by_itself = self.settings.updates.mode == UpdateMode::Automatic && !self.update.asked && self.idle() && now - self.started > 30_000;
            // (a few seconds after the start: an update that just ran must finish first)
            if by_itself || (self.update.install_when_ready && now - self.started > 5_000) {
                self.update.install_when_ready = false;
                self.install_update(&v);
            }
        }
    }

    pub fn shutdown(&mut self) {
        use slint::ComponentHandle;
        let _ = self.settings_win.as_ref().map(|w| w.hide());
        let _ = self.history_win.as_ref().map(|w| w.hide());
        sys::closing("sound");
        self.rings.clear();
        self.ring_sound = None;
        self.sound = None;
        self.talk = None;
        self.mic_test = None;
        sys::closing("camera windows");
        let views = std::mem::take(&mut self.views);
        for (id, rc) in &views {
            self.leave_stack(*id, rc);
        }
        for rc in views.values() {
            camview::destroy(rc);
        }
        sys::closing("tray icon");
        tray::remove();
    }

    pub fn quit(&mut self) {
        log::info!("quitting");
        self.save();
        self.save_history();
        sys::end_soon();
        self.shutdown();
        sys::closing("event loop");
        let _ = slint::quit_event_loop();
    }
}

/// The corner of the monitor the windows stack in.
struct StackPlace {
    work: Rect,
    corner: placement::Corner,
    monitor: u64,
    dpi: u32,
    scale: f32,
}

impl StackPlace {
    /// The size a window takes in a stack it shares with other apps.
    fn limit(&self, size: (i32, i32)) -> (i32, i32) {
        let gap = shared_stack::shared_gap(self.dpi);
        shared_stack::limit_size(size, (self.work.w - 2 * gap, self.work.h - 2 * gap))
    }
}

/// The stack as it is now, in order.
struct StackNow {
    members: Vec<Member>,
    /// This app's windows in it: handle -> view.
    own: HashMap<u64, u64>,
    /// Another app has windows in it: everyone uses the same gap and sizes.
    shared: bool,
    gap: i32,
}

impl StackNow {
    fn sizes(&self) -> Vec<(i32, i32)> {
        self.members.iter().map(|m| m.size).collect()
    }
    fn orders(&self) -> Vec<u64> {
        self.members.iter().map(|m| m.order).collect()
    }
}

fn thumbs_dir() -> PathBuf {
    sys::data_dir().join("thumbs")
}

fn history_path() -> PathBuf {
    sys::data_dir().join("history.json")
}

fn load_history() -> History {
    let path = history_path();
    let Ok(s) = std::fs::read_to_string(&path) else { return History::new(HISTORY_MAX) };
    History::from_json(HISTORY_MAX, &s).unwrap_or_else(|e| {
        log::warn!("history.json unreadable ({e}); starting an empty history");
        History::new(HISTORY_MAX)
    })
}

fn prune_thumbs(dir: &std::path::Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        // history pictures start with their time; the last ones for notifications are here too
        let mut files: Vec<_> = rd.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(|c: char| c.is_ascii_digit())).map(|e| e.path()).collect();
        if files.len() > 220 {
            files.sort();
            for f in &files[..files.len() - 220] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
}

pub fn make_recordings(s: &Settings) -> Recordings {
    let c = &s.connection;
    Recordings::new(&c.username, &sys::unprotect(&c.password_enc).unwrap_or_default())
}

/// "16:48:05", with the day when it was not today.
fn clip_label(when_ms: i64) -> String {
    use chrono::TimeZone;
    let Some(t) = chrono::Local.timestamp_millis_opt(when_ms).single() else { return String::new() };
    let today = t.date_naive() == chrono::Local::now().date_naive();
    t.format(if today { "%H:%M:%S" } else { "%a %e %b, %H:%M:%S" }).to_string().replace("  ", " ")
}

/// Under another name until all of it is there, so that a broken clip is never left behind.
fn write_clip(data: &ClipData, path: &std::path::Path) -> std::io::Result<()> {
    let part = path.with_extension("mp4.part");
    let r = std::fs::File::create(&part).and_then(|mut f| data.write_to(&mut f)).and_then(|_| std::fs::rename(&part, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

pub fn conn_config(s: &Settings) -> ConnConfig {
    let c = &s.connection;
    ConnConfig {
        addresses: c.addresses.clone(),
        auth: c.auth,
        api_key: sys::unprotect(&c.api_key_enc).unwrap_or_else(|e| {
            log::warn!("API key: {e:#}");
            String::new()
        }),
        username: c.username.clone(),
        password: sys::unprotect(&c.password_enc).unwrap_or_default(),
        pinned: c.pinned.clone(),
    }
}

fn ago(ms: i64) -> String {
    let m = ms / 60_000;
    if m < 1 {
        "just now".into()
    } else if m < 60 {
        format!("{m} min ago")
    } else if m < 24 * 60 {
        format!("{} h ago", m / 60)
    } else {
        format!("{} d ago", m / 1440)
    }
}

/// Decodes a JPEG and shrinks it to `max_w` wide, as top-down BGRA for the flyout.
fn decode_thumb(bytes: &[u8], max_w: u32) -> Option<flyout::Thumb> {
    let img = image::load_from_memory(bytes).ok()?;
    let img = if img.width() > max_w { img.resize(max_w, max_w * img.height() / img.width().max(1), image::imageops::FilterType::Triangle) } else { img };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut bgra = rgba.into_raw();
    for p in bgra.chunks_exact_mut(4) {
        p.swap(0, 2);
    }
    Some(flyout::Thumb { w: w as i32, h: h as i32, bgra })
}

/// A made-up picture for the demo cameras.
fn demo_thumb(i: usize) -> flyout::Thumb {
    let (w, h) = (160i32, 90i32);
    let palette = [(0x2d6a4f, 0x95d5b2), (0x1d3557, 0x89c2d9), (0x6a4c93, 0xf2c4ce), (0x8d5524, 0xf4d58d), (0x264653, 0xe9c46a), (0x3d405b, 0xe07a5f), (0x355070, 0xeaac8b)];
    let (a, b) = palette[i % palette.len()];
    let mut bgra = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            let t = (y as f32 / h as f32) * 0.8 + (x as f32 / w as f32) * 0.2;
            let ch = |s: u32| -> u8 {
                let ca = ((a >> s) & 0xff) as f32;
                let cb = ((b >> s) & 0xff) as f32;
                (cb + (ca - cb) * t) as u8
            };
            bgra.extend_from_slice(&[ch(0), ch(8), ch(16), 255]);
        }
    }
    flyout::Thumb { w, h, bgra }
}
