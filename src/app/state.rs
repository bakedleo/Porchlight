//! The app: owns settings, the Protect client, the popups, wall, viewer, doorbell call and
//! updates, and handles every queued command on the UI thread.

use crate::app::audio::{self, Mic, Sound};
use crate::app::camview::{self, Btn, CallState, Kind, View, ViewRc};
use crate::app::client::{Client, ConnConfig, ConnStatus, ToUi};
use crate::app::sys::{self, mono_ms, now_ms};
use crate::app::tray::{self, MenuItem, Status};
use crate::app::ui_queue::{post, Cmd, WALL_RECTS, WORK_AREAS};
use crate::app::updater::{self, UpdateMsg};
use crate::app::viewer::{Viewer, ViewerCmd};
use porchlight::core::events::{AlertChange, EventEngine};
use porchlight::core::lifecycle::{PopupLife, Tick};
use porchlight::core::misc::{parse_hotkey, History, HistoryEntry};
use porchlight::core::model::{AlertType, Camera, ProtectEvent};
use porchlight::core::placement::{self, place, PopupSlot, Rect};
use porchlight::core::rules::{match_rule, Action, Rule, StreamQuality};
use porchlight::core::settings::{Settings, UpdateChannel, UpdateMode, WallWindow};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;

pub const VIEWER_BASE: u64 = 1 << 40;

const M_ALL: u32 = 1;
const M_WALL: u32 = 2;
const M_SNOOZE_15: u32 = 10;
const M_SNOOZE_60: u32 = 11;
const M_SNOOZE_FOREVER: u32 = 12;
const M_RESUME: u32 = 13;
const M_HISTORY: u32 = 20;
const M_DISMISS: u32 = 21;
const M_SETTINGS: u32 = 22;
const M_SAVE_LAYOUT: u32 = 23;
const M_RECONNECT: u32 = 24;
const M_UPDATE_NOW: u32 = 30;
const M_CHECK_UPDATES: u32 = 31;
const M_QUIT: u32 = 99;
const M_WALL_CAM: u32 = 1000;
const M_LAYOUT: u32 = 2000;
const M_LIVE_CAM: u32 = 3000;

pub const HK_ALL: i32 = 1;
pub const HK_WALL: i32 = 2;
pub const HK_DISMISS: i32 = 3;
pub const HK_SNOOZE: i32 = 4;
pub const HK_ANSWER: i32 = 5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Snooze {
    Off,
    Until(u64),
    Forever,
}

pub struct Ring {
    pub view: u64,
    pub camera: String,
    pub sound: Option<Sound>,
    pub until: u64,
}

#[derive(Default)]
pub struct UpdateState {
    pub status: String,
    pub available: Option<String>,
    pub ready: Option<(String, String)>,
    pub install_when_ready: bool,
    pub next_check: u64,
    pub checking: bool,
}

pub struct Args {
    pub demo: bool,
    pub after_update: Option<u32>,
    pub reopen_wall: bool,
    pub reopen_viewer: bool,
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
    /// camera -> alert or call popup
    pub alert_views: HashMap<String, u64>,
    pub wall_views: HashMap<String, u64>,
    cooldown: HashMap<String, u64>,
    pub snooze: Snooze,
    pub history: History,
    pub viewer: Option<Viewer>,
    pub ring: Option<Ring>,
    pub talk: Option<(u64, Mic)>,
    pub mic_test: Option<Mic>,
    pub sound: Option<Sound>,
    url_cache: HashMap<(String, bool), String>,
    pub settings_win: Option<crate::SettingsWindow>,
    pub history_win: Option<crate::HistoryWindow>,
    pub update: UpdateState,
    last_toast_camera: Option<String>,
    pub hotkey_status: String,
    last_ring: HashMap<String, u64>,
    pub args: Args,
    started: u64,
    after_update_signalled: bool,
    pub rule_cams: Vec<(String, String, bool)>,
    pub rule_types: Vec<(AlertType, bool)>,
    pub demo: Option<crate::app::demo::Demo>,
    pub mic_devices: Vec<audio::Device>,
    pub speaker_devices: Vec<audio::Device>,
}

fn local_week_minute() -> (u8, u16) {
    use chrono::{Datelike, Timelike};
    let now = chrono::Local::now();
    (now.weekday().num_days_from_monday() as u8, (now.hour() * 60 + now.minute()) as u16)
}

impl App {
    pub fn new(rt: Arc<tokio::runtime::Runtime>, args: Args) -> App {
        let settings_path = sys::config_dir().join(if args.demo { "settings-demo.json" } else { "settings.json" });
        let settings = match std::fs::read_to_string(&settings_path) {
            Ok(s) => Settings::from_json(&s).unwrap_or_else(|e| {
                log::warn!("settings.json unreadable ({e}); keeping a copy and starting fresh");
                let _ = std::fs::copy(&settings_path, settings_path.with_extension("broken.json"));
                Settings::default()
            }),
            Err(_) => Settings::default(),
        };
        let to_ui: Arc<dyn Fn(ToUi) + Send + Sync> = Arc::new(|m| post(Cmd::Client(m)));
        let demo = args.demo;
        let cfg = if demo { ConnConfig::default() } else { conn_config(&settings) };
        let client = Client::start(rt.clone(), cfg, to_ui);
        let mut app = App {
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
            alert_views: HashMap::new(),
            wall_views: HashMap::new(),
            cooldown: HashMap::new(),
            snooze: Snooze::Off,
            history: History::new(200),
            viewer: None,
            ring: None,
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
            demo: None,
            mic_devices: vec![],
            speaker_devices: vec![],
        };
        if demo {
            app.demo = Some(crate::app::demo::Demo::new());
            let cams = app.demo.as_ref().unwrap().cameras();
            app.on_client(ToUi::Cameras(cams));
            app.on_client(ToUi::Status(ConnStatus::Connected { address: "demo".into(), api: "demo" }));
        }
        app.apply_hotkeys();
        app.refresh_work_areas();
        app
    }

    pub fn save(&self) {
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
        let hk = &self.settings.hotkeys;
        let mut keys = vec![];
        let mut bad = vec![];
        for (id, text, label) in [
            (HK_ALL, &hk.all_cameras, "All cameras"),
            (HK_WALL, &hk.wall, "Wall"),
            (HK_DISMISS, &hk.dismiss, "Dismiss"),
            (HK_SNOOZE, &hk.snooze, "Snooze"),
            (HK_ANSWER, &hk.answer, "Answer"),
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
                bad.push(format!("{label}: already used by another app"));
            }
        }
        self.hotkey_status = if bad.is_empty() { "Hotkeys are active.".into() } else { bad.join("\n") };
    }

    // ---------------------------------------------------------------- command dispatch

    pub fn handle(&mut self, cmd: Cmd) {
        match cmd {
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
            Cmd::DoubleClick { view } => self.toggle_hd(view),
            Cmd::Moved { view } => self.on_moved(view),
            Cmd::TrayMenu => self.show_tray_menu(),
            Cmd::TrayClick => self.show_camera_menu(),
            Cmd::BalloonClick => {
                if let Some(c) = self.last_toast_camera.clone() {
                    self.open_live(&c);
                }
            }
            Cmd::Menu(id) => self.on_menu(id),
            Cmd::Hotkey(id) => self.on_hotkey(id),
            Cmd::Resumed => {
                log::info!("resumed from sleep: reconnecting");
                self.client.reconfigure(conn_config(&self.settings));
            }
            Cmd::Thumbnail { camera, when_ms, path } => {
                let _ = (camera, when_ms, path.clone());
                self.set_thumbnail(when_ms, path);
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
            Cmd::Viewer(v) => self.on_viewer(v),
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
                    ConnStatus::NotConfigured => (Status::Error, "Porchlight - not set up yet (right-click > Settings)".to_string()),
                };
                if s == ConnStatus::NotConfigured && self.status != ConnStatus::NotConfigured && !self.args.demo {
                    // first start: show settings
                }
                let tip = match self.snooze {
                    Snooze::Off => tip,
                    _ => format!("{tip} - alerts snoozed"),
                };
                tray::set_status(st, &tip);
                self.status = s;
                self.refresh_settings_status();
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
                if self.args.reopen_wall || (self.settings.wall.open_at_start && self.wall_views.is_empty() && mono_ms() - self.started < 60_000) {
                    self.args.reopen_wall = false;
                    if self.wall_views.is_empty() {
                        self.show_wall();
                    }
                }
                if self.args.reopen_viewer {
                    self.args.reopen_viewer = false;
                    if self.viewer.is_none() {
                        self.toggle_viewer();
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
            AlertChange::Started { camera, types } => self.on_alert(&camera, &types, true),
            AlertChange::Updated { camera, types } => self.on_alert(&camera, &types, false),
            AlertChange::Ended { camera } => {
                if let Some(&id) = self.alert_views.get(&camera) {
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
                if let Some(vw) = &mut self.viewer {
                    vw.set_alerting(&camera, false);
                }
            }
            AlertChange::Ring { camera } => self.on_ring(&camera),
        }
    }

    fn snoozed(&self) -> bool {
        match self.snooze {
            Snooze::Off => false,
            Snooze::Forever => true,
            Snooze::Until(t) => mono_ms() < t,
        }
    }

    fn on_alert(&mut self, camera: &str, types: &BTreeSet<AlertType>, started: bool) {
        let (wd, min) = local_week_minute();
        let Some((_, rule)) = match_rule(&self.settings.rules, camera, types, wd, min) else { return };
        let rule = rule.clone();
        let shown: Vec<AlertType> = rule.matched_types(types).into_iter().collect();
        if rule.action == Action::Ignore {
            return;
        }
        let now = mono_ms();
        // an open popup for this camera: refresh it
        if let Some(&id) = self.alert_views.get(camera) {
            self.with_view(id, |v| {
                for t in &shown {
                    if !v.chips.contains(t) {
                        v.chips.push(*t);
                    }
                }
                if v.call.is_none() {
                    if let Some(l) = &mut v.life {
                        l.event_active(now);
                    }
                }
                v.invalidate();
            });
            self.history.add_types(camera, &shown);
            self.refresh_history();
            return;
        }
        let name = self.camera_name(camera);
        if self.snoozed() {
            if started {
                self.add_history(camera, &shown, "Snoozed");
            }
            return;
        }
        if self.cooldown.get(camera).map(|&t| now < t).unwrap_or(false) {
            return;
        }
        if self.settings.popups.flash_wall_instead {
            let on_wall = self.wall_views.get(camera).copied();
            let in_viewer = self.viewer.as_ref().map(|v| v.has_camera(camera)).unwrap_or(false);
            if on_wall.is_some() || in_viewer {
                if let Some(id) = on_wall {
                    self.with_view(id, |v| v.flash_until = now + 10_000);
                }
                if let Some(vw) = &mut self.viewer {
                    vw.set_alerting(camera, true);
                }
                if started {
                    self.add_history(camera, &shown, "Shown on wall");
                }
                return;
            }
        }
        match rule.action {
            Action::Toast => {
                let what = shown.iter().map(|t| t.label()).collect::<Vec<_>>().join(", ");
                tray::notify(&name, &what);
                self.last_toast_camera = Some(camera.to_string());
                if started {
                    self.add_history(camera, &shown, "Notification");
                }
            }
            Action::Popup | Action::Call => {
                if self.open_alert(camera, &rule, &shown).is_some() {
                    self.add_history(camera, &shown, "Popup");
                    self.play_chime(&rule);
                } else {
                    self.add_history(camera, &shown, "Not shown (5 pinned popups)");
                }
            }
            Action::Ignore => {}
        }
    }

    fn play_chime(&mut self, rule: &Rule) {
        let path = match &rule.chime {
            Some(p) if !p.is_empty() => p.clone(),
            _ if self.settings.popups.chime => audio::builtin_sound(false).display().to_string(),
            _ => return,
        };
        let dev = self.settings.doorbell.speaker_device.clone();
        self.sound = audio::play_sound(&path, 70, false, &audio::mpv_device_name(&dev)).ok();
    }

    // ---------------------------------------------------------------- popups

    fn popup_slots(&self) -> Vec<PopupSlot> {
        self.alert_views
            .values()
            .filter_map(|id| {
                let v = self.views.get(id)?.try_borrow().ok()?;
                Some(PopupSlot {
                    id: *id,
                    opened_seq: v.opened_seq,
                    pinned: v.life.as_ref().map(|l| l.pinned).unwrap_or(false),
                    busy: matches!(v.call, Some(CallState::Ringing { .. }) | Some(CallState::InCall { .. })),
                })
            })
            .collect()
    }

    /// Size for a new popup of `camera`, in physical pixels at `scale`.
    fn popup_size(&self, camera: &str, kind: Kind, scale: f32) -> (i32, i32) {
        if let Some(&(w, h)) = self.settings.popups.sizes.get(camera) {
            return (w, h);
        }
        let probe = View::new(0, kind, "", "");
        let chrome_h = (probe_chrome(&probe, kind) * scale) as i32;
        let portrait = self.camera(camera).map(|c| c.is_portrait()).unwrap_or(false);
        let w = (self.settings.popups.default_width as f32 * scale) as i32;
        if portrait {
            let w = (w as f32 * 0.62) as i32;
            (w, w * 4 / 3 + chrome_h)
        } else {
            (w, w * 9 / 16 + chrome_h)
        }
    }

    fn new_view(&mut self, kind: Kind, camera: &str, r: Rect, topmost: bool) -> (u64, ViewRc) {
        let id = self.next_id;
        self.next_id += 1;
        self.seq += 1;
        let mut v = View::new(id, kind, camera, &self.camera_name(camera));
        v.opened_seq = self.seq;
        let rc = camview::create(v, r, topmost, kind == Kind::Wall);
        self.views.insert(id, rc.clone());
        (id, rc)
    }

    /// Opens an alert (or call) popup. None if 5 pinned/busy popups leave no room.
    fn open_alert(&mut self, camera: &str, rule: &Rule, types: &[AlertType]) -> Option<u64> {
        self.open_popup(camera, Kind::Alert, rule.stream == StreamQuality::High, !rule.start_unmuted, rule.linger_s, rule.max_s, true, types)
    }

    #[allow(clippy::too_many_arguments)]
    fn open_popup(&mut self, camera: &str, kind: Kind, hd: bool, muted: bool, linger_s: u32, max_s: u32, active: bool, types: &[AlertType]) -> Option<u64> {
        match placement::evict_for_new(&self.popup_slots()) {
            Ok(Some(old)) => self.close_view(old),
            Ok(None) => {}
            Err(()) => return None,
        }
        let mon = sys::monitor_for(&self.settings.popups.monitor);
        let scale = sys::scale_at(mon.work);
        let (w, h) = self.popup_size(camera, kind, scale);
        let existing: Vec<Rect> = self.alert_views.values().filter_map(|id| self.views.get(id)).filter_map(|v| v.try_borrow().ok().map(|v| v.rect())).collect();
        let gap = (self.settings.popups.gap as f32 * scale) as i32;
        let r = place(mon.work, &existing, w, h, gap);
        let (id, rc) = self.new_view(kind, camera, r, true);
        let now = mono_ms();
        {
            let mut v = rc.borrow_mut();
            v.chips = types.to_vec();
            v.life = Some(PopupLife::new(now, linger_s as u64 * 1000, max_s as u64 * 1000, active));
            v.muted = muted;
            v.hd = hd;
            v.user_sized = self.settings.popups.sizes.contains_key(camera);
        }
        camview::show(&rc.borrow(), false);
        self.alert_views.insert(camera.to_string(), id);
        self.request_stream(id, camera, hd);
        Some(id)
    }

    /// Opens a camera live on request (history click, notification click): pinned popup.
    pub fn open_live(&mut self, camera: &str) {
        if let Some(&id) = self.alert_views.get(camera) {
            self.with_view(id, |v| unsafe {
                let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
                    v.hwnd,
                    windows::Win32::UI::WindowsAndMessaging::HWND_TOPMOST,
                    0,
                    0,
                    0,
                    0,
                    windows::Win32::UI::WindowsAndMessaging::SWP_NOMOVE | windows::Win32::UI::WindowsAndMessaging::SWP_NOSIZE,
                );
            });
            return;
        }
        if let Some(id) = self.open_popup(camera, Kind::Alert, false, true, 10, 0, false, &[]) {
            let now = mono_ms();
            self.with_view(id, |v| {
                if let Some(l) = &mut v.life {
                    l.set_pinned(true, now);
                }
            });
        }
    }

    pub fn request_stream(&mut self, view: u64, camera: &str, hd: bool) {
        if let Some(d) = &self.demo {
            let url = d.stream_url(camera, hd);
            self.on_stream_url(view, Ok(url));
            return;
        }
        if let Some(u) = self.url_cache.get(&(camera.to_string(), hd)) {
            let u = u.clone();
            self.on_stream_url(view, Ok(u));
            return;
        }
        let cam = camera.to_string();
        let cam2 = cam.clone();
        self.client.with_session(
            move |s| async move { s.stream_url(&cam, hd).await },
            move |r| {
                let r = r.map_err(|e| format!("{e:#}"));
                if let Ok(u) = &r {
                    log::debug!("stream for {cam2} ({}): {}", if hd { "high" } else { "low" }, u.split('/').take(3).collect::<Vec<_>>().join("/"));
                }
                post(Cmd::StreamUrl { view, url: r.map(|u| format!("{u}\u{1}{cam2}\u{1}{hd}")) })
            },
        );
    }

    fn on_stream_url(&mut self, view: u64, url: Result<String, String>) {
        if let Err(e) = &url {
            log::warn!("stream for view {view}: {e}");
        }
        // URLs from the network carry camera and quality for the cache
        let url = url.map(|u| {
            let mut parts = u.split('\u{1}');
            let url = parts.next().unwrap_or("").to_string();
            if let (Some(cam), Some(hd)) = (parts.next(), parts.next()) {
                self.url_cache.insert((cam.to_string(), hd == "true"), url.clone());
            }
            url
        });
        if view >= VIEWER_BASE {
            let i = (view - VIEWER_BASE) as usize;
            if let Some(vw) = &mut self.viewer {
                match url {
                    Ok(u) => vw.play(i, &u),
                    Err(e) => vw.set_notice(i, Some(e)),
                }
            }
            return;
        }
        self.with_view(view, |v| match url {
            Ok(u) => {
                v.play(&u);
            }
            Err(e) => v.set_notice(Some(e)),
        });
    }

    pub fn close_view(&mut self, id: u64) {
        let Some(rc) = self.views.remove(&id) else { return };
        let (camera, kind) = {
            let v = rc.borrow();
            (v.camera_id.clone(), v.kind)
        };
        if self.alert_views.get(&camera) == Some(&id) {
            self.alert_views.remove(&camera);
        }
        if self.wall_views.get(&camera) == Some(&id) {
            self.wall_views.remove(&camera);
        }
        if self.ring.as_ref().map(|r| r.view == id).unwrap_or(false) {
            self.ring = None;
        }
        if self.talk.as_ref().map(|t| t.0 == id).unwrap_or(false) {
            self.talk = None;
        }
        if kind != Kind::Wall {
            let cd = self
                .settings
                .rules
                .iter()
                .find(|r| r.enabled && r.covers_camera(&camera))
                .map(|r| r.cooldown_s)
                .unwrap_or(0);
            if cd > 0 {
                self.cooldown.insert(camera, mono_ms() + cd as u64 * 1000);
            }
        }
        camview::destroy(&rc);
        self.sync_wall_rects();
    }

    pub fn dismiss_all(&mut self) {
        let ids: Vec<u64> = self.alert_views.values().copied().collect();
        for id in ids {
            let busy = self.with_view(id, |v| matches!(v.call, Some(CallState::InCall { .. }))).unwrap_or(false);
            if !busy {
                self.close_view(id);
            }
        }
    }

    fn toggle_hd(&mut self, id: u64) {
        let Some((camera, hd)) = self.with_view(id, |v| {
            v.hd = !v.hd;
            v.set_notice(Some("Switching stream...".into()));
            v.invalidate();
            (v.camera_id.clone(), v.hd)
        }) else {
            return;
        };
        self.request_stream(id, &camera, hd);
        if let Some(c) = self.settings.wall.current.iter_mut().find(|w| w.camera == camera) {
            if self.wall_views.get(&camera) == Some(&id) {
                c.hd = hd;
                self.save();
            }
        }
    }

    fn on_button(&mut self, id: u64, btn: Btn) {
        let now = mono_ms();
        match btn {
            Btn::Pin => {
                self.with_view(id, |v| {
                    if let Some(l) = &mut v.life {
                        let p = !l.pinned;
                        l.set_pinned(p, now);
                    }
                    v.invalidate();
                });
            }
            Btn::Mute => {
                self.with_view(id, |v| {
                    let m = !v.muted;
                    v.set_muted(m);
                });
            }
            Btn::Hd => self.toggle_hd(id),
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
                        self.hang_up(id, true);
                    }
                    Some(CallState::Ringing { .. }) => self.ignore_ring(id),
                    _ => {
                        let wall = self.with_view(id, |v| v.kind == Kind::Wall).unwrap_or(false);
                        if wall {
                            let cam = self.with_view(id, |v| v.camera_id.clone()).unwrap_or_default();
                            self.settings.wall.current.retain(|w| w.camera != cam);
                            self.save();
                        }
                        self.close_view(id)
                    }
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
            Btn::Talk => {}
            Btn::HangUp => self.hang_up(id, self.settings.doorbell.close_on_hang_up),
        }
    }

    fn on_moved(&mut self, id: u64) {
        let Some((kind, camera, r)) = self.with_view(id, |v| (v.kind, v.camera_id.clone(), v.rect())) else { return };
        match kind {
            Kind::Alert | Kind::Call => {
                let default = self.popup_size(&camera, kind, sys::scale_at(r));
                if (r.w, r.h) != default || self.settings.popups.sizes.contains_key(&camera) {
                    if (r.w, r.h) != default {
                        self.settings.popups.sizes.insert(camera, (r.w, r.h));
                        self.save();
                    }
                }
            }
            Kind::Wall => {
                let hd = self.with_view(id, |v| v.hd).unwrap_or(false);
                match self.settings.wall.current.iter_mut().find(|w| w.camera == camera) {
                    Some(w) => {
                        w.x = r.x;
                        w.y = r.y;
                        w.w = r.w;
                        w.h = r.h;
                    }
                    None => self.settings.wall.current.push(WallWindow { camera, x: r.x, y: r.y, w: r.w, h: r.h, hd }),
                }
                self.save();
                self.sync_wall_rects();
            }
        }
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
                if let Some(&id) = self.alert_views.get(camera) {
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
        if self.snoozed() {
            self.add_history(camera, &[AlertType::DoorbellRing], "Missed (snoozed)");
            return;
        }
        if let Some(&id) = self.alert_views.get(camera) {
            let busy = self.with_view(id, |v| v.call.is_some()).unwrap_or(false);
            if busy {
                return;
            }
            self.close_view(id);
        }
        let Some(id) = self.open_popup(camera, Kind::Call, rule.stream == StreamQuality::High, true, rule.linger_s, 0, false, &[AlertType::DoorbellRing]) else {
            self.add_history(camera, &[AlertType::DoorbellRing], "Missed (no room)");
            return;
        };
        self.with_view(id, |v| {
            v.call = Some(CallState::Ringing { since: now });
            if let Some(l) = &mut v.life {
                l.set_pinned(true, now);
            }
            v.invalidate();
        });
        let db = &self.settings.doorbell;
        let path = if db.ring_sound.is_empty() { audio::builtin_sound(true).display().to_string() } else { db.ring_sound.clone() };
        let sound = audio::play_sound(&path, db.ring_volume, db.repeat_until_answered, &audio::mpv_device_name(&db.speaker_device))
            .map_err(|e| log::warn!("ring sound: {e:#}"))
            .ok();
        self.ring = Some(Ring { view: id, camera: camera.to_string(), sound, until: now + db.ring_timeout_s.max(5) as u64 * 1000 });
        self.add_history(camera, &[AlertType::DoorbellRing], "Ringing");
        if self.settings.doorbell.bring_to_front {
            self.with_view(id, |v| unsafe {
                use windows::Win32::UI::WindowsAndMessaging::*;
                let _ = SetWindowPos(v.hwnd, HWND_TOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_SHOWWINDOW);
            });
        }
    }

    fn end_ring(&mut self, id: u64) -> Option<String> {
        if self.ring.as_ref().map(|r| r.view == id).unwrap_or(false) {
            let r = self.ring.take().unwrap();
            return Some(r.camera);
        }
        None
    }

    fn answer(&mut self, id: u64) {
        let now = mono_ms();
        let camera = self.end_ring(id).or_else(|| self.with_view(id, |v| v.camera_id.clone())).unwrap_or_default();
        let ptt = self.settings.doorbell.talk_mode == porchlight::core::settings::TalkMode::PushToTalk;
        self.with_view(id, |v| {
            v.call = Some(CallState::InCall { since: now, mic_muted: false, push_to_talk: ptt, talking: false });
            v.set_muted(false);
            v.invalidate();
        });
        self.history.set_latest_outcome(&camera, "Answered");
        self.refresh_history();
        if self.demo.is_some() {
            // demo: only the microphone level, nothing is sent
            match audio::start_mic_test(&self.settings.doorbell.mic_device) {
                Ok(m) => self.talk = Some((id, m)),
                Err(e) => tray::notify("Microphone", &format!("{e:#}")),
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
            Err(e) => {
                log::warn!("talkback failed: {e}");
                tray::notify("Two-way talk did not start", &e);
                let cam = self.with_view(id, |v| v.camera_id.clone()).unwrap_or_default();
                self.history.set_latest_outcome(&cam, "Answered (talk failed)");
                self.refresh_history();
            }
        }
    }

    fn ignore_ring(&mut self, id: u64) {
        if let Some(cam) = self.end_ring(id) {
            self.history.set_latest_outcome(&cam, "Ignored");
            self.refresh_history();
        }
        self.close_view(id);
    }

    fn hang_up(&mut self, id: u64, close: bool) {
        if self.talk.as_ref().map(|t| t.0 == id).unwrap_or(false) {
            self.talk = None;
        }
        let now = mono_ms();
        self.with_view(id, |v| {
            v.call = Some(CallState::Ended);
            v.set_muted(true);
            if let Some(l) = &mut v.life {
                l.set_pinned(false, now);
                l.event_ended(now);
            }
            v.invalidate();
        });
        if close {
            self.close_view(id);
        }
    }

    // ---------------------------------------------------------------- wall

    fn sync_wall_rects(&self) {
        let rects: Vec<(isize, Rect)> = self
            .wall_views
            .values()
            .filter_map(|id| self.views.get(id))
            .filter_map(|v| v.try_borrow().ok().map(|v| (v.hwnd.0 as isize, v.rect())))
            .collect();
        WALL_RECTS.with(|w| *w.borrow_mut() = rects);
    }

    fn open_wall_tile(&mut self, w: &WallWindow) {
        if self.wall_views.contains_key(&w.camera) || self.camera(&w.camera).is_none() {
            return;
        }
        let mon = sys::monitor_for(&self.settings.popups.monitor);
        let r = if w.w > 100 && w.h > 80 {
            let all = sys::monitors();
            let r = Rect::new(w.x, w.y, w.w, w.h);
            match all.iter().find(|m| m.work.intersects(&r)) {
                Some(m) => placement::clamp_into(r, m.work),
                None => placement::clamp_into(r, mon.work),
            }
        } else {
            let scale = sys::scale_at(mon.work);
            let tw = (400.0 * scale) as i32;
            let probe = View::new(0, Kind::Wall, "", "");
            let th = tw * 9 / 16 + (probe_chrome(&probe, Kind::Wall) * scale) as i32;
            let existing: Vec<Rect> = self.wall_views.values().filter_map(|id| self.views.get(id)).filter_map(|v| v.try_borrow().ok().map(|v| v.rect())).collect();
            // fill from the top-left so the wall does not sit where popups open
            let flipped = Rect::new(mon.work.x, mon.work.y, mon.work.w, mon.work.h);
            let p = place(flipped, &existing, tw, th, 6);
            Rect::new(mon.work.x + (mon.work.right() - p.right()), mon.work.y + (mon.work.bottom() - p.bottom()), p.w, p.h)
        };
        let (id, rc) = self.new_view(Kind::Wall, &w.camera, r, true);
        {
            let mut v = rc.borrow_mut();
            v.hd = w.hd;
            v.muted = true;
        }
        camview::show(&rc.borrow(), false);
        self.wall_views.insert(w.camera.clone(), id);
        self.request_stream(id, &w.camera, w.hd);
        if !self.settings.wall.current.iter().any(|c| c.camera == w.camera) {
            let rr = rc.borrow().rect();
            self.settings.wall.current.push(WallWindow { camera: w.camera.clone(), x: rr.x, y: rr.y, w: rr.w, h: rr.h, hd: w.hd });
            self.save();
        }
        self.sync_wall_rects();
    }

    pub fn toggle_wall_camera(&mut self, camera: &str) {
        if let Some(&id) = self.wall_views.get(camera) {
            self.settings.wall.current.retain(|w| w.camera != camera);
            self.save();
            self.close_view(id);
        } else {
            let w = self.settings.wall.current.iter().find(|w| w.camera == camera).cloned().unwrap_or(WallWindow { camera: camera.into(), ..Default::default() });
            self.open_wall_tile(&w);
        }
    }

    pub fn show_wall(&mut self) {
        let list = self.settings.wall.current.clone();
        if list.is_empty() {
            if let Some(l) = self.settings.wall.layouts.first() {
                self.settings.wall.current = l.windows.clone();
                return self.show_wall_list(l.windows.clone());
            }
            tray::notify("Camera wall is empty", "Pick cameras under Camera wall in the tray menu.");
            return;
        }
        self.show_wall_list(list);
    }

    fn show_wall_list(&mut self, list: Vec<WallWindow>) {
        for w in list {
            self.open_wall_tile(&w);
        }
    }

    pub fn hide_wall(&mut self) {
        let ids: Vec<u64> = self.wall_views.values().copied().collect();
        for id in ids {
            self.close_view(id);
        }
    }

    pub fn restore_layout(&mut self, i: usize) {
        let Some(l) = self.settings.wall.layouts.get(i).cloned() else { return };
        self.hide_wall();
        self.settings.wall.current = l.windows.clone();
        self.save();
        self.show_wall_list(l.windows);
    }

    // ---------------------------------------------------------------- all-camera viewer

    pub fn toggle_viewer(&mut self) {
        if let Some(v) = self.viewer.take() {
            self.settings.wall.viewer_rect = {
                let r = v.window_rect();
                (r.x, r.y, r.w, r.h)
            };
            self.save();
            v.close();
            return;
        }
        if self.cameras.is_empty() {
            tray::notify("No cameras yet", "Porchlight is not connected to the console.");
            return;
        }
        let mut cams: Vec<&Camera> = self.cameras.iter().filter(|c| c.connected).collect();
        let order = &self.settings.wall.viewer_order;
        cams.sort_by_key(|c| (order.iter().position(|o| o == &c.id).unwrap_or(usize::MAX), c.name.to_lowercase()));
        let list: Vec<(String, String, bool)> = cams.iter().map(|c| (c.id.clone(), c.name.clone(), c.is_portrait())).collect();
        let (x, y, w, h) = self.settings.wall.viewer_rect;
        let r = if w > 0 { Some(Rect::new(x, y, w, h)) } else { None };
        let viewer = Viewer::open(&list, r);
        self.viewer = Some(viewer);
        for (i, (id, _, _)) in list.iter().enumerate() {
            self.request_stream(VIEWER_BASE + i as u64, id, false);
        }
        // mark cameras that are alerting right now
        let active: Vec<String> = list.iter().filter(|(id, _, _)| self.engine.is_active(id)).map(|(id, _, _)| id.clone()).collect();
        if let Some(v) = &mut self.viewer {
            for a in active {
                v.set_alerting(&a, true);
            }
        }
    }

    fn on_viewer(&mut self, c: ViewerCmd) {
        let now = mono_ms();
        match c {
            ViewerCmd::Closed => {
                self.toggle_viewer();
            }
            ViewerCmd::Click(i) => {
                if let Some(v) = &mut self.viewer {
                    v.click(i)
                }
            }
            ViewerCmd::DoubleClick(i) => {
                if let Some(v) = &mut self.viewer {
                    if v.enlarged != Some(i) {
                        v.click(i);
                    }
                    if v.fullscreen.is_none() {
                        v.toggle_fullscreen();
                    }
                }
            }
            ViewerCmd::FullScreen => {
                if let Some(v) = &mut self.viewer {
                    v.toggle_fullscreen()
                }
            }
            ViewerCmd::Escape => {
                if let Some(v) = &mut self.viewer {
                    if v.fullscreen.is_some() {
                        v.toggle_fullscreen();
                    } else if v.enlarged.is_some() {
                        v.enlarged = None;
                        v.layout();
                    }
                }
            }
            ViewerCmd::Mpv(i) => {
                if let Some(v) = &mut self.viewer {
                    if i == usize::MAX {
                        v.layout();
                    } else {
                        v.mpv_events(i, now);
                    }
                }
            }
        }
    }

    // ---------------------------------------------------------------- history

    fn add_history(&mut self, camera: &str, types: &[AlertType], outcome: &str) {
        let when_ms = now_ms();
        self.history.push(HistoryEntry {
            when: chrono::Local::now().format("%a %H:%M:%S").to_string(),
            when_ms,
            camera_id: camera.to_string(),
            camera_name: self.camera_name(camera),
            types: types.to_vec(),
            outcome: outcome.to_string(),
            thumbnail: None,
        });
        self.refresh_history();
        if self.demo.is_some() {
            return;
        }
        let cam = camera.to_string();
        let dir = sys::data_dir().join("thumbs");
        self.client.with_session(
            move |s| async move { s.snapshot(&cam).await.map(|b| (b, cam)) },
            move |r| {
                if let Ok((bytes, cam)) = r {
                    let _ = std::fs::create_dir_all(&dir);
                    let path = dir.join(format!("{when_ms}-{}.jpg", &cam[..cam.len().min(12)]));
                    if std::fs::write(&path, bytes).is_ok() {
                        prune_thumbs(&dir);
                        post(Cmd::Thumbnail { camera: cam, when_ms, path: path.display().to_string() });
                    }
                }
            },
        );
    }

    fn set_thumbnail(&mut self, when_ms: i64, path: String) {
        let mut found = false;
        let mut items: Vec<HistoryEntry> = self.history.iter().cloned().collect();
        for e in items.iter_mut() {
            if e.when_ms == when_ms {
                e.thumbnail = Some(path.clone());
                found = true;
            }
        }
        if found {
            let mut h = History::new(200);
            for e in items.into_iter().rev() {
                h.push(e);
            }
            self.history = h;
            self.refresh_history();
        }
    }

    // ---------------------------------------------------------------- tray and hotkeys

    fn show_tray_menu(&mut self) {
        let status = match &self.status {
            ConnStatus::Connected { address, .. } => format!("Connected to {address}"),
            ConnStatus::Connecting { .. } => "Connecting...".into(),
            ConnStatus::Error(e) => format!("Not connected: {}", e.chars().take(60).collect::<String>()),
            ConnStatus::NotConfigured => "Not set up - open Settings".into(),
        };
        let hk = &self.settings.hotkeys;
        let tab = |label: &str, key: &str| if key.is_empty() { label.to_string() } else { format!("{label}\t{key}") };
        let mut wall_items = vec![MenuItem::Item { id: M_WALL, text: tab(if self.wall_views.is_empty() { "Show wall" } else { "Hide wall" }, &hk.wall), enabled: true, checked: false, bold: false }, MenuItem::Sep];
        let mut cams: Vec<&Camera> = self.cameras.iter().collect();
        cams.sort_by_key(|c| c.name.to_lowercase());
        for (i, c) in cams.iter().enumerate() {
            wall_items.push(MenuItem::Item { id: M_WALL_CAM + i as u32, text: c.name.clone(), enabled: true, checked: self.wall_views.contains_key(&c.id), bold: false });
        }
        if cams.is_empty() {
            wall_items.push(MenuItem::Item { id: 0, text: "(no cameras)".into(), enabled: false, checked: false, bold: false });
        }
        wall_items.push(MenuItem::Sep);
        wall_items.push(MenuItem::Item { id: M_SAVE_LAYOUT, text: "Save as layout...".into(), enabled: !self.settings.wall.current.is_empty(), checked: false, bold: false });
        let mut layouts: Vec<MenuItem> = self.settings.wall.layouts.iter().enumerate().map(|(i, l)| MenuItem::Item { id: M_LAYOUT + i as u32, text: l.name.clone(), enabled: true, checked: false, bold: false }).collect();
        if layouts.is_empty() {
            layouts.push(MenuItem::Item { id: 0, text: "(none saved)".into(), enabled: false, checked: false, bold: false });
        }
        let snooze_label = match self.snooze {
            Snooze::Off => "Snooze alerts".to_string(),
            Snooze::Forever => "Snoozed (until resumed)".to_string(),
            Snooze::Until(t) => {
                let mins = t.saturating_sub(mono_ms()).div_ceil(60_000);
                format!("Snoozed ({mins} min left)")
            }
        };
        let mut snooze = vec![
            MenuItem::Item { id: M_SNOOZE_15, text: "15 minutes".into(), enabled: true, checked: false, bold: false },
            MenuItem::Item { id: M_SNOOZE_60, text: "1 hour".into(), enabled: true, checked: false, bold: false },
            MenuItem::Item { id: M_SNOOZE_FOREVER, text: "Until I resume".into(), enabled: true, checked: false, bold: false },
        ];
        if self.snooze != Snooze::Off {
            snooze.insert(0, MenuItem::Item { id: M_RESUME, text: "Resume alerts".into(), enabled: true, checked: false, bold: true });
            snooze.insert(1, MenuItem::Sep);
        }
        let version_line = match (&self.update.ready, &self.update.available) {
            (Some((v, _)), _) => MenuItem::Item { id: M_UPDATE_NOW, text: format!("Update now to {v}"), enabled: true, checked: false, bold: false },
            (None, Some(v)) => MenuItem::Item { id: M_UPDATE_NOW, text: format!("Update now to {v}"), enabled: true, checked: false, bold: false },
            _ => MenuItem::Item { id: M_CHECK_UPDATES, text: format!("Porchlight {} - check for updates", porchlight::VERSION), enabled: true, checked: false, bold: false },
        };
        let items = vec![
            MenuItem::Item { id: M_RECONNECT, text: format!("\u{25CF} {status}"), enabled: true, checked: false, bold: false },
            MenuItem::Sep,
            MenuItem::Item { id: M_ALL, text: tab("All cameras", &hk.all_cameras), enabled: true, checked: self.viewer.is_some(), bold: true },
            MenuItem::Sub { text: "Camera wall".into(), items: wall_items },
            MenuItem::Sub { text: "Layouts".into(), items: layouts },
            MenuItem::Sub { text: snooze_label, items: snooze },
            MenuItem::Item { id: M_HISTORY, text: "Alert history".into(), enabled: true, checked: false, bold: false },
            MenuItem::Item { id: M_DISMISS, text: tab("Dismiss all popups", &hk.dismiss), enabled: !self.alert_views.is_empty(), checked: false, bold: false },
            MenuItem::Item { id: M_SETTINGS, text: "Settings".into(), enabled: true, checked: false, bold: false },
            MenuItem::Sep,
            version_line,
            MenuItem::Item { id: M_QUIT, text: "Quit".into(), enabled: true, checked: false, bold: false },
        ];
        tray::show_menu(items);
    }

    /// Left-click menu: All cameras, then each camera to open it live in its own window.
    fn show_camera_menu(&mut self) {
        let mut items = vec![
            MenuItem::Item { id: M_ALL, text: "All cameras".into(), enabled: !self.cameras.is_empty(), checked: self.viewer.is_some(), bold: true },
            MenuItem::Sep,
        ];
        for (i, c) in self.sorted_cameras().iter().enumerate() {
            items.push(MenuItem::Item { id: M_LIVE_CAM + i as u32, text: c.name.clone(), enabled: c.connected, checked: self.alert_views.contains_key(&c.id), bold: false });
        }
        if self.cameras.is_empty() {
            let why = if matches!(self.status, ConnStatus::Connected { .. }) { "(no cameras)" } else { "(not connected)" };
            items.push(MenuItem::Item { id: 0, text: why.into(), enabled: false, checked: false, bold: false });
        }
        tray::show_menu(items);
    }

    fn sorted_cameras(&self) -> Vec<Camera> {
        let mut cams = self.cameras.clone();
        cams.sort_by_key(|c| c.name.to_lowercase());
        cams
    }

    fn set_snooze(&mut self, s: Snooze) {
        self.snooze = s;
        let label = match s {
            Snooze::Off => "Alerts resumed".to_string(),
            Snooze::Forever => "Alerts snoozed until you resume them".to_string(),
            Snooze::Until(t) => format!("Alerts snoozed for {} minutes", t.saturating_sub(mono_ms()).div_ceil(60_000)),
        };
        tray::notify("Porchlight", &label);
        let s = self.status.clone();
        self.on_client(ToUi::Status(s));
    }

    fn on_menu(&mut self, id: u32) {
        let now = mono_ms();
        match id {
            M_ALL => self.toggle_viewer(),
            M_WALL => {
                if self.wall_views.is_empty() {
                    self.show_wall()
                } else {
                    self.hide_wall()
                }
            }
            M_SNOOZE_15 => self.set_snooze(Snooze::Until(now + 15 * 60_000)),
            M_SNOOZE_60 => self.set_snooze(Snooze::Until(now + 60 * 60_000)),
            M_SNOOZE_FOREVER => self.set_snooze(Snooze::Forever),
            M_RESUME => self.set_snooze(Snooze::Off),
            M_HISTORY => self.open_history(),
            M_DISMISS => self.dismiss_all(),
            M_SETTINGS => self.open_settings(0),
            M_SAVE_LAYOUT => self.open_settings(3),
            M_RECONNECT => {
                if matches!(self.status, ConnStatus::NotConfigured) {
                    self.open_settings(0)
                } else if !matches!(self.status, ConnStatus::Connected { .. }) {
                    self.client.reconfigure(conn_config(&self.settings));
                }
            }
            M_UPDATE_NOW => self.update_now(),
            M_CHECK_UPDATES => {
                self.update.status = "Checking...".into();
                self.start_update_check(true);
            }
            M_QUIT => self.quit(),
            id if (500..508).contains(&id) => self.open_settings((id - 500) as i32),
            id if (M_LIVE_CAM..M_LIVE_CAM + 500).contains(&id) => {
                if let Some(c) = self.sorted_cameras().get((id - M_LIVE_CAM) as usize) {
                    let cid = c.id.clone();
                    self.open_live(&cid);
                }
            }
            id if (M_WALL_CAM..M_LAYOUT).contains(&id) => {
                let mut cams: Vec<&Camera> = self.cameras.iter().collect();
                cams.sort_by_key(|c| c.name.to_lowercase());
                if let Some(c) = cams.get((id - M_WALL_CAM) as usize) {
                    let cid = c.id.clone();
                    self.toggle_wall_camera(&cid);
                }
            }
            id if (M_LAYOUT..M_LIVE_CAM).contains(&id) => self.restore_layout((id - M_LAYOUT) as usize),
            _ => {}
        }
    }

    fn on_hotkey(&mut self, id: i32) {
        match id {
            HK_ALL => {
                if let Some(v) = &self.viewer {
                    v.focus();
                    let fg = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
                    if fg == v.hwnd {
                        self.toggle_viewer();
                    }
                } else {
                    self.toggle_viewer();
                }
            }
            HK_WALL => {
                if self.wall_views.is_empty() {
                    self.show_wall()
                } else {
                    self.hide_wall()
                }
            }
            HK_DISMISS => self.dismiss_all(),
            HK_SNOOZE => {
                if self.snooze == Snooze::Off {
                    self.set_snooze(Snooze::Until(mono_ms() + 60 * 60_000))
                } else {
                    self.set_snooze(Snooze::Off)
                }
            }
            HK_ANSWER => {
                if let Some(r) = &self.ring {
                    let v = r.view;
                    self.answer(v);
                } else if let Some((v, _)) = &self.talk {
                    let v = *v;
                    self.hang_up(v, self.settings.doorbell.close_on_hang_up);
                } else {
                    let call = self.alert_views.values().copied().find(|id| self.with_view(*id, |v| matches!(v.call, Some(CallState::InCall { .. }))).unwrap_or(false));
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
            }
            UpdateMsg::Available { version, .. } => {
                self.update.status = format!("Porchlight {version} is available.");
                if self.update.available.as_deref() != Some(&version) {
                    tray::notify("Porchlight update", &format!("Version {version} is available. Right-click the tray icon > Update now."));
                }
                self.update.available = Some(version);
            }
            UpdateMsg::Ready { version, notes } => {
                self.update.status = format!("Porchlight {version} is downloaded and verified.");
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
            self.update.status = "Downloading the update...".into();
            self.start_update_check(true);
            self.refresh_update_ui();
        }
    }

    fn idle(&self) -> bool {
        self.alert_views.is_empty() && self.talk.is_none() && self.ring.is_none()
    }

    fn install_update(&mut self, version: &str) {
        log::info!("installing update {version}");
        let mut extra = vec![];
        if !self.wall_views.is_empty() {
            extra.push("--reopen-wall".to_string());
        }
        if self.viewer.is_some() {
            extra.push("--reopen-viewer".to_string());
        }
        self.save();
        // hand over tray and hotkeys to the new process
        tray::set_hotkeys(&[]);
        tray::remove();
        match updater::install(version, &extra) {
            Ok(true) => {
                log::info!("new version started; exiting");
                self.shutdown();
                std::process::exit(0);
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
                if let Some(l) = &mut v.life {
                    if l.tick(now, hovered) == Tick::Close {
                        to_close.push(id);
                    }
                }
            }
            if v.kind != Kind::Wall || v.flash_until + 500 > now {
                v.invalidate();
            }
        }
        for id in to_close {
            self.close_view(id);
        }
        // ring timeout -> missed
        if let Some(r) = &self.ring {
            if now >= r.until {
                let r = self.ring.take().unwrap();
                self.history.set_latest_outcome(&r.camera, "Missed");
                self.refresh_history();
                self.with_view(r.view, |v| {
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
        if let Snooze::Until(t) = self.snooze {
            if now >= t {
                self.set_snooze(Snooze::Off);
            }
        }
        if let Some(v) = &mut self.viewer {
            v.tick(now);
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
        if let Some((v, _)) = self.update.ready.clone() {
            let auto = self.settings.updates.mode == UpdateMode::Automatic || self.update.install_when_ready;
            if auto && (self.idle() || self.update.install_when_ready) && now - self.started > 30_000 {
                self.update.install_when_ready = false;
                self.install_update(&v);
            }
        }
    }

    pub fn shutdown(&mut self) {
        self.ring = None;
        self.talk = None;
        self.mic_test = None;
        let ids: Vec<u64> = self.views.keys().copied().collect();
        for id in ids {
            if let Some(rc) = self.views.remove(&id) {
                camview::destroy(&rc);
            }
        }
        if let Some(v) = self.viewer.take() {
            v.close();
        }
        tray::remove();
    }

    pub fn quit(&mut self) {
        self.save();
        self.shutdown();
        let _ = slint::quit_event_loop();
    }
}

fn probe_chrome(v: &View, _kind: Kind) -> f32 {
    v.chrome_h(1.0) as f32
}

fn prune_thumbs(dir: &std::path::Path) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        let mut files: Vec<_> = rd.flatten().map(|e| e.path()).collect();
        if files.len() > 220 {
            files.sort();
            for f in &files[..files.len() - 220] {
                let _ = std::fs::remove_file(f);
            }
        }
    }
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
