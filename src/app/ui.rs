//! Glue between the Slint Settings / History windows and the app.
//! Callbacks only queue a `UiAct`; the handler reads the window's properties.

use crate::app::audio;
use crate::app::client::ConnStatus;
use crate::app::state::{conn_config, App};
use crate::app::sys;
use crate::app::ui_queue::{post, push, Cmd};
use crate::app::{theme, tray};
use crate::{Check, HistoryRow, HistoryWindow, IconTile, Look, RuleRow, SchedRow, SettingsWindow};
use porchlight::core::address::clean_address;
use porchlight::core::misc::format_hotkey;
use porchlight::core::model::AlertType;
use porchlight::core::rules::{format_schedule, parse_schedule, Action, Rule, ScheduleWindow};
use porchlight::core::appearance::{ThemeMode, DEFAULT_SCHEME};
use porchlight::core::icon::{icon_style, render_icon, IconStyle, ICONS};
use porchlight::core::panel::sort_cameras;
use porchlight::core::placement::Corner;
use porchlight::core::settings::{AuthMode, TalkMode, UpdateChannel, UpdateMode};
use slint::{ComponentHandle, Model, ModelRc, SharedString, VecModel};
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use windows::Win32::Foundation::HWND;

#[derive(Debug, Clone)]
pub enum UiAct {
    SaveConnection,
    ForgetPins,
    SelectRule(i32),
    ToggleRuleCamera(i32),
    ToggleRuleType(i32),
    SaveRule,
    TestRule,
    SchedDay(SchedOf, i32, i32),
    SchedTime(SchedOf, i32, i32, String),
    SchedAdd(SchedOf),
    SchedRemove(SchedOf, i32),
    AddRule,
    DeleteRule,
    MoveRule(i32),
    BrowseChime,
    SavePopups,
    BrowseRing,
    PreviewRing,
    TestMic,
    SaveDoorbell,
    HotkeyListening(bool),
    /// Which one, and its new keys ("": off).
    Hotkey(i32, String),
    HotkeyUnusable,
    SaveUpdates,
    CheckUpdates,
    InstallUpdate,
    SetAutostart(bool),
    Export,
    Import,
    OpenLogFolder,
    OpenIssues,
    OpenLink(String),
    OpenLicenses,
    SettingsClosed,
    HistoryOpen(String, i64),
    HistoryClear,
    HistoryFilter,
    HistoryMore,
    BrowseSnapshots,
    OpenSnapshots,
    SaveGeneral,
    SaveAppearance,
    PickIcon(i32),
    ShowCamera(i32),
    /// The user picked a file or folder.
    Picked(PickFor, std::path::PathBuf),
}

/// What a file dialog is for.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PickFor {
    Chime,
    Ring,
    Export,
    Import,
    Snapshots,
}

/// Whose schedule is edited.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SchedOf {
    Rule,
    Quiet,
}

static DIALOG: AtomicBool = AtomicBool::new(false);

/// A file dialog of Settings is open.
pub fn dialog_open() -> bool {
    DIALOG.load(SeqCst)
}

/// Shows a file dialog over Settings, on a thread of its own: alerts and rings go on meanwhile.
fn ask_file(w: &SettingsWindow, what: PickFor) {
    if DIALOG.swap(true, SeqCst) {
        return;
    }
    let owner = hwnd_of(w.window()).map(|h| h.0 as isize).unwrap_or(0);
    let run = move || {
        const SOUNDS: &[(&str, &str)] = &[("Sounds", "*.wav;*.mp3;*.ogg;*.m4a;*.flac")];
        const SETTINGS: &[(&str, &str)] = &[("Settings", "*.json")];
        let p = match what {
            PickFor::Chime => sys::file_dialog(owner, false, "Choose a Sound", SOUNDS, ""),
            PickFor::Ring => sys::file_dialog(owner, false, "Choose a Ring Sound", SOUNDS, ""),
            PickFor::Export => sys::file_dialog(owner, true, "Save to a File", SETTINGS, "porchlight-settings.json"),
            PickFor::Import => sys::file_dialog(owner, false, "Load a File", SETTINGS, ""),
            PickFor::Snapshots => sys::folder_dialog(owner, "Save Snapshots To"),
        };
        DIALOG.store(false, SeqCst);
        if let Some(p) = p {
            post(Cmd::Ui(UiAct::Picked(what, p)));
        }
    };
    if std::thread::Builder::new().name("file dialog".into()).spawn(run).is_err() {
        DIALOG.store(false, SeqCst);
    }
}

/// A schedule as its editor shows it.
fn sched_row(t: &ScheduleWindow, before: Option<&SchedRow>) -> SchedRow {
    let two = |n: u16| format!("{n:02}");
    // (a minute that is no multiple of five, from an older version, stays in the list)
    let minutes = |m: u16, old: Option<ModelRc<SharedString>>| {
        old.filter(|l| l.iter().any(|x| x == two(m).as_str())).unwrap_or_else(|| {
            let mut v: Vec<u16> = (0..60).step_by(5).collect();
            if !v.contains(&m) {
                v.push(m);
                v.sort();
            }
            strings(v.into_iter().map(two).collect())
        })
    };
    let (sm, em) = (t.start_min % 60, t.end_min % 60);
    let (starts, ends) = (minutes(sm, before.map(|b| b.start_minutes.clone())), minutes(em, before.map(|b| b.end_minutes.clone())));
    let at = |l: &ModelRc<SharedString>, m: u16| l.iter().position(|x| x == two(m).as_str()).unwrap_or(0) as i32;
    SchedRow {
        days: ModelRc::new(VecModel::from((0..7).map(|d| t.days & (1 << d) != 0).collect::<Vec<_>>())),
        start_h: (t.start_min / 60) as i32,
        start_m: at(&starts, sm),
        end_h: (t.end_min / 60) as i32,
        end_m: at(&ends, em),
        start_minutes: starts,
        end_minutes: ends,
        note: s(match t.start_min.cmp(&t.end_min) {
            std::cmp::Ordering::Equal => "The whole day",
            std::cmp::Ordering::Greater => "Until the next day",
            std::cmp::Ordering::Less => "",
        }),
    }
}

/// The keys held now, as a hotkey. Ok(None): only Ctrl and the like so far. Err: not usable.
fn held_keys() -> Result<Option<String>, ()> {
    use porchlight::core::misc::{MOD_ALT, MOD_CONTROL, MOD_SHIFT, MOD_WIN};
    use windows::Win32::UI::Input::KeyboardAndMouse::GetKeyState;
    let down = |vk: u32| unsafe { GetKeyState(vk as i32) < 0 };
    let mods = [(0x11, MOD_CONTROL), (0x12, MOD_ALT), (0x10, MOD_SHIFT), (0x5B, MOD_WIN), (0x5C, MOD_WIN)].iter().filter(|(vk, _)| down(*vk)).fold(0, |a, (_, m)| a | m);
    // (not the mouse, nor the keys above and their left and right halves)
    let key = (0x08..=0xFE).find(|vk| !matches!(vk, 0x10..=0x12 | 0x14 | 0x5B | 0x5C | 0x90 | 0x91 | 0xA0..=0xA5) && down(*vk));
    match key {
        None => Ok(None),
        Some(vk) => format_hotkey(mods, vk).map(Some).ok_or(()),
    }
}

fn q(a: UiAct) {
    push(Cmd::Ui(a));
}

fn s(x: &str) -> SharedString {
    x.into()
}

fn strings(v: Vec<String>) -> ModelRc<SharedString> {
    ModelRc::new(VecModel::from(v.into_iter().map(SharedString::from).collect::<Vec<_>>()))
}

/// Every alert type a rule can pick, in menu order.
pub const RULE_TYPES: &[AlertType] = &[
    AlertType::Person,
    AlertType::Vehicle,
    AlertType::Animal,
    AlertType::Package,
    AlertType::Face,
    AlertType::LicensePlate,
    AlertType::Motion,
    AlertType::DoorbellRing,
    AlertType::LineCrossing,
    AlertType::Smoke,
    AlertType::CoAlarm,
    AlertType::Siren,
    AlertType::BabyCry,
    AlertType::Speech,
    AlertType::Bark,
    AlertType::CarHorn,
    AlertType::GlassBreak,
];

fn rule_summary(r: &Rule, cams: &dyn Fn(&str) -> String) -> String {
    let what = if r.types.is_empty() { "No alert types".to_string() } else { r.types.iter().map(|t| t.label()).collect::<Vec<_>>().join(", ") };
    let on = if r.cameras.is_empty() { "all cameras".to_string() } else { r.cameras.iter().map(|c| cams(c)).collect::<Vec<_>>().join(", ") };
    let act = match r.action {
        Action::Popup => "window",
        Action::Call => "doorbell call",
        Action::Toast => "notification",
        Action::Ignore => "ignore",
    };
    let mut s = format!("{what} on {on} \u{2192} {act}");
    if !r.schedule.is_empty() {
        s.push_str(&format!(" ({})", format_schedule(&r.schedule)));
    }
    s
}

impl App {
    /// `page` None: the one it is on, or the first. What is being edited in an open window stays.
    pub fn open_settings(&mut self, page: Option<i32>) {
        log::info!("open settings page {page:?}");
        if let Some(w) = self.settings_win.as_ref().filter(|w| w.window().is_visible()) {
            if let Some(p) = page {
                w.set_page(p);
            }
            bring_to_front(w.window());
            return;
        }
        if self.settings_win.is_none() {
            let w = match SettingsWindow::new() {
                Ok(w) => w,
                Err(e) => {
                    log::error!("settings window: {e}");
                    return;
                }
            };
            w.global::<Look>().set_icon_font(s(crate::app::overlay::icon_face()));
            wire_settings(&w);
            w.set_icons(ModelRc::new(VecModel::from(ICONS.iter().map(|i| IconTile { name: s(i.name), image: icon_image(i, 96) }).collect::<Vec<_>>())));
            w.set_scheme_names(strings(std::iter::once("Windows Accent").chain(ICONS.iter().map(|i| i.name)).map(String::from).collect()));
            self.settings_win = Some(w);
            self.fill_settings();
        } else {
            self.fill_settings();
        }
        self.restyle_windows();
        let w = self.settings_win.as_ref().unwrap();
        w.set_page(page.unwrap_or(0));
        if let Err(e) = w.show() {
            log::error!("cannot show window: {e}");
        }
        self.restyle_windows();
        let w = self.settings_win.as_ref().unwrap();
        bring_to_front(w.window());
    }

    /// The list of monitors, after they changed.
    pub fn fill_monitors(&mut self) {
        if let Some(w) = &self.settings_win {
            self.monitor_rows = show_monitors(w, &self.settings.windows);
        }
    }

    fn fill_settings(&mut self) {
        self.quiet_times = parse_schedule(&self.settings.quiet.schedule).ok().filter(|t| !t.is_empty()).unwrap_or_else(|| vec![NIGHT]);
        let Some(w) = &self.settings_win else { return };
        let st = &self.settings;
        let c = &st.connection;
        w.set_address1(s(c.addresses.first().map(|x| x.as_str()).unwrap_or("")));
        w.set_address2(s(c.addresses.get(1).map(|x| x.as_str()).unwrap_or("")));
        w.set_auth_mode(if c.auth == AuthMode::Password { 1 } else { 0 });
        w.set_api_key(s(""));
        w.set_api_key_saved(!c.api_key_enc.is_empty());
        w.set_username(s(&c.username));
        w.set_password(s(""));
        w.set_password_saved(!c.password_enc.is_empty());
        // camera windows
        w.set_corner_index(Corner::ALL.iter().position(|c| *c == st.windows.corner).unwrap_or(3) as i32);
        w.set_popup_width(st.windows.default_width);
        w.set_popup_chime(st.windows.chime);
        // doorbell
        let db = &st.doorbell;
        w.set_ring_sound(s(&db.ring_sound));
        w.set_ring_volume(db.ring_volume as i32);
        w.set_ring_repeat(db.repeat_until_answered);
        w.set_ring_timeout(db.ring_timeout_s as i32);
        w.set_talk_mode(if db.talk_mode == TalkMode::PushToTalk { 1 } else { 0 });
        w.set_close_on_hangup(db.close_on_hang_up);
        w.set_bring_to_front(db.bring_to_front);
        // updates
        w.set_update_mode(match st.updates.mode {
            UpdateMode::Automatic => 0,
            UpdateMode::Notify => 1,
            UpdateMode::Off => 2,
        });
        self.monitor_rows = show_monitors(w, &st.windows);
        w.set_update_betas(st.updates.channel == UpdateChannel::PreRelease);
        w.set_version(s(porchlight::VERSION));
        w.set_autostart(sys::autostart_enabled());
        w.set_snapshot_dir(s(&st.snapshot_dir));
        w.set_snapshot_default(s(&sys::snapshots_dir().display().to_string()));
        w.set_snapshot_shown(s(&wrappable_path(if st.snapshot_dir.is_empty() { sys::snapshots_dir().display().to_string() } else { st.snapshot_dir.clone() })));
        w.set_quiet_on(st.quiet.enabled);
        w.set_quiet_times(sched_rows(&self.quiet_times));
        w.set_quiet_doorbell(st.quiet.doorbell_rings);
        w.set_general_status(s(""));
        self.fill_appearance();
        self.fill_hidden_cameras();
        self.fill_devices();
        self.fill_rules(-1);
        self.refresh_settings_status();
        self.refresh_update_ui();
    }

    fn fill_appearance(&self) {
        let Some(w) = &self.settings_win else { return };
        let a = &self.settings.appearance;
        w.set_theme_index(match a.theme {
            ThemeMode::Windows => 0,
            ThemeMode::Light => 1,
            ThemeMode::Dark => 2,
        });
        w.set_match_icon(a.match_icon);
        w.set_scheme_index(ICONS.iter().position(|i| i.id == a.scheme).map(|i| i as i32 + 1).unwrap_or(0));
        let icon = icon_style(&a.icon);
        w.set_icon_index(ICONS.iter().position(|i| i.id == icon.id).unwrap_or(0) as i32);
        w.set_tray_preview(icon_image(icon, (16.0 * w.window().scale_factor()).round() as u32));
    }

    /// Cameras left out of the tray panel, in the user's order (also ones that are away).
    fn hidden_cameras(&self) -> Vec<(String, String)> {
        let mut v: Vec<(String, String)> = self.settings.hidden_cameras.iter().map(|id| (id.clone(), self.camera(id).map(|c| c.name.clone()).unwrap_or_else(|| "(camera not connected)".into()))).collect();
        sort_cameras(&mut v, &self.settings.camera_order, |c| &c.0, |c| &c.1);
        v
    }

    pub fn fill_hidden_cameras(&self) {
        if let Some(w) = &self.settings_win {
            w.set_hidden_cameras(strings(self.hidden_cameras().into_iter().map(|c| c.1).collect()));
        }
    }

    /// Theme, colours and icon of the Settings and history windows.
    pub fn restyle_windows(&self) {
        let p = theme::palette();
        let icon = icon_image(theme::icon(), 128);
        let look = |l: Look| {
            l.set_app_icon(icon.clone());
            l.set_dark(p.dark);
            l.set_page(rgb(p.bg));
            l.set_card(rgb(p.card));
            l.set_card_hover(rgb(p.card_hover));
            l.set_card_border(rgb(p.border));
            l.set_nav_hover(rgb(p.hover));
            l.set_line(rgb(p.line));
            l.set_text(rgb(p.text));
            l.set_text_dim(rgb(p.text_dim));
            l.set_text_faint(rgb(p.text_faint));
            l.set_accent(rgb(p.accent));
            l.set_ok(rgb(p.ok));
            l.set_warn(rgb(p.warn));
            l.set_bad(rgb(p.err));
        };
        if let Some(w) = &self.settings_win {
            look(w.global::<Look>());
            w.invoke_set_scheme(p.dark);
        }
        if let Some(w) = &self.history_win {
            look(w.global::<Look>());
            w.invoke_set_scheme(p.dark);
        }
        self.style_frames();
    }

    /// Title bars and icons. Slint makes a window a moment after `show`: tries again until then.
    /// (Cheap on purpose: work here keeps the event loop from getting to that window.)
    fn style_frames(&self) {
        let p = theme::palette();
        let windows = [self.settings_win.as_ref().map(|w| w.window()), self.history_win.as_ref().map(|w| w.window())];
        let done = windows.into_iter().flatten().filter(|w| w.is_visible()).fold(true, |ok, w| style_window(w, &p) && ok);
        self.styled.set(done);
        if !done {
            slint::Timer::single_shot(std::time::Duration::from_millis(60), || push(Cmd::Tick));
        }
    }

    /// Slint takes the Windows accent colour whenever a window opens or the Windows theme
    /// changes; this puts the scheme's one back. Cheap when nothing changed.
    pub fn keep_accent(&self) {
        if !self.styled.get() {
            self.style_frames();
        }
        let c = rgb(theme::palette().accent);
        for w in [self.settings_win.as_ref().map(|w| w.window()), self.history_win.as_ref().map(|w| w.window())].into_iter().flatten() {
            set_widget_accent(w, c);
        }
    }

    fn fill_devices(&mut self) {
        let Some(w) = &self.settings_win else { return };
        self.mic_devices = audio::devices(true);
        self.speaker_devices = audio::devices(false);
        let db = &self.settings.doorbell;
        let pick = |list: &[audio::Device], id: &str| list.iter().position(|d| d.id == id).map(|i| i as i32 + 1).unwrap_or(0);
        let mut mics = vec!["Default Microphone".to_string()];
        mics.extend(self.mic_devices.iter().map(|d| d.name.clone()));
        let mut spk = vec!["Default Speakers".to_string()];
        spk.extend(self.speaker_devices.iter().map(|d| d.name.clone()));
        w.set_mic_devices(strings(mics));
        w.set_speaker_devices(strings(spk));
        w.set_mic_index(pick(&self.mic_devices, &db.mic_device));
        w.set_speaker_index(pick(&self.speaker_devices, &db.speaker_device));
    }

    fn fill_rules(&mut self, select: i32) {
        let names: std::collections::HashMap<String, String> = self.cameras.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
        let cam_name = |id: &str| names.get(id).cloned().unwrap_or_else(|| "(removed camera)".into());
        let Some(w) = &self.settings_win else { return };
        let rows: Vec<RuleRow> = self.settings.rules.iter().map(|r| RuleRow { name: s(&r.name), enabled: r.enabled, summary: s(&rule_summary(r, &cam_name)) }).collect();
        w.set_rules(ModelRc::new(VecModel::from(rows)));
        let i = if select >= 0 && (select as usize) < self.settings.rules.len() { select } else if self.settings.rules.is_empty() { -1 } else { 0 };
        w.set_rule_index(i);
        if i < 0 {
            return;
        }
        let r = self.settings.rules[i as usize].clone();
        w.set_r_name(s(&r.name));
        w.set_r_enabled(r.enabled);
        w.set_r_all_cameras(r.cameras.is_empty());
        let mut cams: Vec<(String, String, bool)> = self.cameras.iter().map(|c| (c.id.clone(), c.name.clone(), r.cameras.contains(&c.id))).collect();
        for id in &r.cameras {
            if !cams.iter().any(|c| &c.0 == id) {
                cams.push((id.clone(), "(removed camera)".into(), true));
            }
        }
        sort_cameras(&mut cams, &self.settings.camera_order, |c| &c.0, |c| &c.1);
        self.rule_cams = cams;
        self.rule_times = r.schedule.clone();
        self.rule_types = RULE_TYPES.iter().map(|t| (*t, r.types.contains(t))).collect();
        self.push_rule_checks();
        let w = self.settings_win.as_ref().unwrap();
        w.set_r_action(match r.action {
            Action::Popup => 0,
            Action::Call => 1,
            Action::Toast => 2,
            Action::Ignore => 3,
        });
        w.set_r_linger(r.linger_s as i32);
        w.set_r_max(r.max_s as i32);
        w.set_r_cooldown(r.cooldown_s as i32);
        w.set_r_unmuted(r.start_unmuted);
        w.set_r_chime(s(r.chime.as_deref().unwrap_or("")));
        w.set_r_times(sched_rows(&r.schedule));
        w.set_r_status(s(""));
    }

    /// Takes over what the rule editor has, unless something is missing in it.
    fn save_rule(&mut self) {
        let Some(i) = self.settings_win.as_ref().map(|w| w.get_rule_index()) else { return };
        if i < 0 || i as usize >= self.settings.rules.len() {
            return;
        }
        let r = self.read_rule();
        let status = match &r {
            Ok(_) => String::new(),
            Err(e) => format!("Not saved yet: {e}"),
        };
        if let Ok(r) = r {
            let cam_name = |id: &str| self.camera(id).map(|c| c.name.clone()).unwrap_or_else(|| "(removed camera)".into());
            let row = RuleRow { name: s(&r.name), enabled: r.enabled, summary: s(&rule_summary(&r, &cam_name)) };
            if let Some(w) = &self.settings_win {
                w.get_rules().set_row_data(i as usize, row);
            }
            self.settings.rules[i as usize] = r;
            self.save_soon();
        }
        self.rule_status(&status, true);
    }

    pub fn rule_status(&self, text: &str, bad: bool) {
        if let Some(w) = &self.settings_win {
            w.set_r_bad(bad);
            w.set_r_status(s(text));
        }
    }

    /// Changes a schedule and what its editor shows; `f` gets the times and says whether rows came
    /// or went. Then it is saved like the rest of its page.
    fn edit_times(&mut self, of: SchedOf, f: impl FnOnce(&mut Vec<ScheduleWindow>) -> bool) {
        let times = if of == SchedOf::Rule { &mut self.rule_times } else { &mut self.quiet_times };
        let rows_changed = f(times);
        let Some(w) = &self.settings_win else { return };
        let model = if of == SchedOf::Rule { w.get_r_times() } else { w.get_quiet_times() };
        if rows_changed {
            let rows = sched_rows(times);
            if of == SchedOf::Rule {
                w.set_r_times(rows);
            } else {
                w.set_quiet_times(rows);
            }
        } else {
            for (i, t) in times.iter().enumerate() {
                let old = model.row_data(i);
                model.set_row_data(i, sched_row(t, old.as_ref()));
            }
        }
        match of {
            SchedOf::Rule => self.save_rule(),
            SchedOf::Quiet => self.save_quiet(),
        }
    }

    fn save_quiet(&mut self) {
        let Some(w) = &self.settings_win else { return };
        if self.quiet_times.iter().any(|t| t.days & 0x7f == 0) {
            w.set_general_status(s("Not saved yet: Pick at least one day for each time."));
            return;
        }
        w.set_general_status(s(""));
        self.settings.quiet.enabled = w.get_quiet_on();
        self.settings.quiet.schedule = format_schedule(&self.quiet_times);
        self.settings.quiet.doorbell_rings = w.get_quiet_doorbell();
        self.save_soon();
    }

    fn push_rule_checks(&self) {
        let Some(w) = &self.settings_win else { return };
        let cams: Vec<Check> = self.rule_cams.iter().map(|(_, n, c)| Check { label: s(n), checked: *c }).collect();
        let types: Vec<Check> = self.rule_types.iter().map(|(t, c)| Check { label: s(t.label()), checked: *c }).collect();
        w.set_r_cameras(ModelRc::new(VecModel::from(cams)));
        w.set_r_types(ModelRc::new(VecModel::from(types)));
    }

    /// Reads the rule editor into a Rule. Err = message for the user.
    fn read_rule(&self) -> Result<Rule, String> {
        let w = self.settings_win.as_ref().ok_or("no window")?;
        let name = w.get_r_name().trim().to_string();
        let schedule = self.rule_times.clone();
        let types: Vec<AlertType> = self.rule_types.iter().filter(|(_, c)| *c).map(|(t, _)| *t).collect();
        let cameras: Vec<String> = if w.get_r_all_cameras() { vec![] } else { self.rule_cams.iter().filter(|c| c.2).map(|c| c.0.clone()).collect() };
        if !w.get_r_all_cameras() && cameras.is_empty() {
            return Err("Pick at least one camera, or tick All Cameras.".into());
        }
        let action = match w.get_r_action() {
            1 => Action::Call,
            2 => Action::Toast,
            3 => Action::Ignore,
            _ => Action::Popup,
        };
        let chime = w.get_r_chime().trim().to_string();
        let rule = Rule {
            name: if name.is_empty() { "Rule".into() } else { name },
            enabled: w.get_r_enabled(),
            cameras,
            types,
            action,
            linger_s: w.get_r_linger().clamp(1, 600) as u32,
            max_s: w.get_r_max().clamp(0, 3600) as u32,
            schedule,
            cooldown_s: w.get_r_cooldown().clamp(0, 3600) as u32,
            start_unmuted: w.get_r_unmuted(),
            chime: if chime.is_empty() { None } else { Some(chime) },
        };
        match rule.problem() {
            Some(p) => Err(p.into()),
            None => Ok(rule),
        }
    }

    pub fn refresh_settings_status(&self) {
        let Some(w) = &self.settings_win else { return };
        let text = match &self.status {
            ConnStatus::NotConfigured => "Not set up yet.".to_string(),
            ConnStatus::Connecting { attempt } => {
                if *attempt <= 1 {
                    "Connecting…".to_string()
                } else {
                    format!("Reconnecting (attempt {attempt})…")
                }
            }
            ConnStatus::Connected { address, api } => format!("Connected to {address} using the {api}. {} cameras.", self.cameras.len()),
            ConnStatus::Error(e) => format!("Not connected: {e}"),
        };
        w.set_conn_status(s(&text));
        w.set_welcome(matches!(self.status, ConnStatus::NotConfigured));
        w.set_conn_state(match &self.status {
            ConnStatus::Connected { .. } => 0,
            ConnStatus::Connecting { .. } => 1,
            _ => 2,
        });
        let fps: Vec<String> = self.settings.connection.pinned.iter().map(|(h, f)| format!("{h}: {}", crate::app::tls::pretty_fp(f))).collect();
        w.set_fingerprints(s(&if fps.is_empty() { "No certificate pinned yet. The first one seen is trusted and remembered.".to_string() } else { fps.join("\n") }));
        w.set_hk_dismiss(s(&self.settings.hotkeys.dismiss));
        w.set_hk_snooze(s(&self.settings.hotkeys.snooze));
        w.set_hk_answer(s(&self.settings.hotkeys.answer));
        w.set_hk_status(s(&self.hotkey_status));
        w.set_rec_status(s(&self.rec_status));
    }

    /// The user is on the hotkeys page of Settings.
    pub fn hotkey_page_active(&self) -> bool {
        let front = unsafe { windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow() };
        self.settings_open() && self.settings_win.as_ref().map(|w| w.get_page() == 5 && hwnd_of(w.window()) == Some(front)).unwrap_or(false)
    }

    pub fn settings_open(&self) -> bool {
        self.settings_win.as_ref().map(|w| w.window().is_visible()).unwrap_or(false)
    }

    pub fn refresh_update_ui(&self) {
        let Some(w) = &self.settings_win else { return };
        let mut st = self.update.status.clone();
        if st.is_empty() {
            st = "Not checked yet.".into();
        }
        if self.update.checking {
            st = if self.update.install_when_ready { "Downloading the update. Porchlight restarts when it is done." } else { "Checking…" }.into();
        }
        w.set_update_busy(self.update.checking);
        w.set_update_status(s(&st));
        w.set_update_ready(self.update.ready.is_some() || self.update.available.is_some());
        let notes: String = if self.update.available.is_some() {
            self.update.notes.replace(['*', '`'], "").lines().map(|l| l.trim_start_matches('#').trim_start()).map(|l| l.strip_prefix("- ").map(|t| format!("\u{2022} {t}")).unwrap_or(l.to_string())).collect::<Vec<_>>().join("\n").trim().chars().take(2500).collect()
        } else {
            String::new()
        };
        w.set_update_notes(s(&notes));
    }

    pub fn open_history(&mut self) {
        if self.history_win.is_none() {
            match HistoryWindow::new() {
                Ok(w) => {
                    w.global::<Look>().set_icon_font(s(crate::app::overlay::icon_face()));
                    w.on_open_entry(|id, when| q(UiAct::HistoryOpen(id.to_string(), when.parse().unwrap_or(0))));
                    w.on_filter_changed(|| q(UiAct::HistoryFilter));
                    w.on_clear(|| q(UiAct::HistoryClear));
                    w.on_more(|| q(UiAct::HistoryMore));
                    self.history_win = Some(w);
                }
                Err(e) => {
                    log::error!("history window: {e}");
                    return;
                }
            }
        }
        self.refresh_history();
        self.restyle_windows();
        let w = self.history_win.as_ref().unwrap();
        if let Err(e) = w.show() {
            log::error!("cannot show window: {e}");
        }
        self.restyle_windows();
        let w = self.history_win.as_ref().unwrap();
        bring_to_front(w.window());
        self.freshen_past();
    }

    pub fn refresh_history(&self) {
        use chrono::TimeZone;
        let Some(w) = &self.history_win else { return };
        // camera filter: "All Cameras" + every camera seen in the history or connected now
        let mut cams: Vec<(String, String)> = self.cameras.iter().map(|c| (c.id.clone(), c.name.clone())).collect();
        for e in self.history.iter() {
            if !cams.iter().any(|c| c.0 == e.camera_id) {
                cams.push((e.camera_id.clone(), e.camera_name.clone()));
            }
        }
        sort_cameras(&mut cams, &self.settings.camera_order, |c| &c.0, |c| &c.1);
        let mut names = vec!["All Cameras".to_string()];
        names.extend(cams.iter().map(|c| c.1.clone()));
        // the camera chosen stays chosen when the list changes (cameras moved, renamed, added)
        let mut shown = self.filter_cams.borrow_mut();
        let chosen = (w.get_camera_filter().max(0) as usize).checked_sub(1).and_then(|i| shown.get(i).cloned());
        let ci = chosen.and_then(|id| cams.iter().position(|c| c.0 == id)).map(|i| i + 1).unwrap_or(0);
        if !w.get_camera_filters().iter().eq(names.iter().map(|n| s(n))) {
            w.set_camera_filters(strings(names));
        }
        if w.get_camera_filter() != ci as i32 {
            w.set_camera_filter(ci as i32);
        }
        *shown = cams.iter().map(|c| c.0.clone()).collect();
        drop(shown);
        let cam_id = if ci == 0 { None } else { cams.get(ci - 1).map(|c| c.0.clone()) };
        let kind = w.get_kind_filter();
        let kind_ok = |types: &[AlertType]| -> bool {
            use AlertType::*;
            let any = |set: &[AlertType]| types.iter().any(|t| set.contains(t));
            match kind {
                1 => any(&[Person, Face]),
                2 => any(&[Vehicle, LicensePlate]),
                3 => any(&[Animal]),
                4 => any(&[Package]),
                5 => any(&[DoorbellRing]),
                6 => types.is_empty() || any(&[Motion, LineCrossing]),
                7 => any(&[Smoke, CoAlarm, Siren, BabyCry, Speech, Bark, CarHorn, GlassBreak]),
                _ => true,
            }
        };
        let today = chrono::Local::now().date_naive();
        let mut last_day = None;
        let mut rows: Vec<HistoryRow> = vec![];
        let mut ids = vec![];
        let lines = self.history_lines();
        for line in &lines {
            use crate::app::past::{Line, Pic};
            let (types, name, outcome) = match line {
                Line::Own(e) => (&e.types, e.camera_name.clone(), e.outcome.as_str()),
                Line::Console(e) => (&e.types, self.camera_name(&e.camera_id), "From the console"),
            };
            if cam_id.as_ref().map(|c| c != line.camera()).unwrap_or(false) || !kind_ok(types) {
                continue;
            }
            let when = chrono::Local.timestamp_millis_opt(line.when()).single();
            let (day, time) = match when {
                Some(t) => {
                    let d = t.date_naive();
                    let day = if d == today {
                        "Today".to_string()
                    } else if Some(d) == today.pred_opt() {
                        "Yesterday".to_string()
                    } else {
                        t.format("%A %e %B").to_string().replace("  ", " ")
                    };
                    (day, t.format("%H:%M:%S").to_string())
                }
                None => (String::new(), String::new()),
            };
            let first = last_day.as_ref() != Some(&day);
            last_day = Some(day.clone());
            let pic = match line {
                Line::Own(e) => e.thumbnail.clone().map(Pic::File),
                Line::Console(e) => Some(Pic::Event(e.id.clone())),
            };
            let img = pic.as_ref().and_then(|p| self.past.picture(p)).cloned();
            ids.push(pic);
            rows.push(HistoryRow {
                time: s(&time),
                day: s(&day),
                first_of_day: first,
                camera: s(&name),
                camera_id: s(line.camera()),
                when: s(&line.when().to_string()),
                types: s(&if types.is_empty() { "Motion".to_string() } else { types.iter().map(|t| t.label()).collect::<Vec<_>>().join(", ") }),
                outcome: s(outcome),
                has_thumb: img.is_some(),
                thumb: img.unwrap_or_default(),
            });
        }
        w.set_recordings(self.can_play_recordings());
        w.set_total(lines.len() as i32);
        *self.row_pics.borrow_mut() = ids;
        let (text, button) = self.past_footer();
        w.set_footer(s(&text));
        w.set_footer_button(s(button));
        let model = w.get_rows();
        match model.as_any().downcast_ref::<VecModel<HistoryRow>>() {
            Some(m) => update_rows(m, rows),
            None => w.set_rows(ModelRc::new(VecModel::from(rows))),
        }
    }

    pub fn on_ui(&mut self, a: UiAct) {
        match a {
            UiAct::SaveConnection => {
                let Some(w) = &self.settings_win else { return };
                let mut addrs = vec![];
                for a in [w.get_address1(), w.get_address2()] {
                    let a = clean_address(&a);
                    if !a.is_empty() && !addrs.contains(&a) {
                        addrs.push(a);
                    }
                }
                w.set_address1(s(addrs.first().map(|x| x.as_str()).unwrap_or("")));
                w.set_address2(s(addrs.get(1).map(|x| x.as_str()).unwrap_or("")));
                let c = &mut self.settings.connection;
                c.addresses = addrs;
                c.auth = if w.get_auth_mode() == 1 { AuthMode::Password } else { AuthMode::ApiKey };
                let key = w.get_api_key().trim().to_string();
                if !key.is_empty() {
                    c.api_key_enc = sys::protect(&key).unwrap_or_default();
                }
                c.username = w.get_username().trim().to_string();
                let pw = w.get_password().to_string();
                if c.username.is_empty() {
                    c.password_enc.clear();
                } else if !pw.is_empty() {
                    c.password_enc = sys::protect(&pw).unwrap_or_default();
                }
                w.set_api_key(s(""));
                w.set_password(s(""));
                w.set_api_key_saved(!c.api_key_enc.is_empty());
                w.set_password_saved(!c.password_enc.is_empty());
                self.save();
                self.connection_changed();
            }
            UiAct::ForgetPins => {
                self.settings.connection.pinned.clear();
                self.save();
                if !self.args.demo {
                    self.client.reconfigure(conn_config(&self.settings));
                }
                self.refresh_settings_status();
            }
            UiAct::SelectRule(i) => self.fill_rules(i),
            UiAct::ToggleRuleCamera(i) => {
                if let Some(c) = self.rule_cams.get_mut(i as usize) {
                    c.2 = !c.2;
                }
                if let Some(w) = &self.settings_win {
                    w.set_r_all_cameras(false);
                }
                self.push_rule_checks();
                self.save_rule();
            }
            UiAct::ToggleRuleType(i) => {
                if let Some(c) = self.rule_types.get_mut(i as usize) {
                    c.1 = !c.1;
                }
                self.push_rule_checks();
                self.save_rule();
            }
            UiAct::SaveRule => self.save_rule(),
            UiAct::TestRule => {
                let i = self.settings_win.as_ref().map(|w| w.get_rule_index()).unwrap_or(-1);
                match self.read_rule() {
                    Err(e) => self.rule_status(&format!("Not saved yet: {e}"), true),
                    Ok(_) if i < 0 => {}
                    Ok(r) => {
                        let (text, ok) = self.test_rule(&r);
                        self.rule_status(&text, !ok);
                    }
                }
            }
            UiAct::SchedDay(of, i, d) => self.edit_times(of, |t| {
                if let Some(t) = t.get_mut(i as usize) {
                    t.days ^= 1 << d;
                }
                false
            }),
            UiAct::SchedTime(of, i, part, v) => self.edit_times(of, |t| {
                if let (Some(t), Ok(v)) = (t.get_mut(i as usize), v.parse::<u16>()) {
                    let at = if part < 2 { &mut t.start_min } else { &mut t.end_min };
                    *at = if part % 2 == 0 { v * 60 + *at % 60 } else { *at / 60 * 60 + v };
                }
                false
            }),
            UiAct::SchedAdd(of) => self.edit_times(of, |t| {
                t.push(NIGHT);
                true
            }),
            UiAct::SchedRemove(of, i) => self.edit_times(of, |t| {
                if (i as usize) < t.len() {
                    t.remove(i as usize);
                }
                true
            }),
            UiAct::AddRule => {
                self.settings.rules.insert(0, Rule::new("New Rule", &[AlertType::Person], Action::Popup));
                self.save();
                self.fill_rules(0);
            }
            UiAct::DeleteRule => {
                let Some(i) = self.settings_win.as_ref().map(|w| w.get_rule_index()) else { return };
                if i >= 0 && (i as usize) < self.settings.rules.len() {
                    self.settings.rules.remove(i as usize);
                    self.save();
                    self.fill_rules(i.min(self.settings.rules.len() as i32 - 1));
                }
            }
            UiAct::MoveRule(d) => {
                let Some(i) = self.settings_win.as_ref().map(|w| w.get_rule_index()) else { return };
                let j = i + d;
                if i >= 0 && j >= 0 && (j as usize) < self.settings.rules.len() && (i as usize) < self.settings.rules.len() {
                    self.settings.rules.swap(i as usize, j as usize);
                    self.save();
                    self.fill_rules(j);
                }
            }
            UiAct::BrowseChime => {
                if let Some(w) = &self.settings_win {
                    ask_file(w, PickFor::Chime);
                }
            }
            UiAct::SavePopups => {
                let Some(w) = &self.settings_win else { return };
                let before = self.settings.windows.clone();
                if let Some((device, id)) = usize::try_from(w.get_monitor_index()).ok().and_then(|i| self.monitor_rows.get(i)) {
                    self.settings.windows.monitor = device.clone();
                    self.settings.windows.monitor_id = id.clone();
                }
                self.settings.windows.corner = Corner::ALL.get(w.get_corner_index().max(0) as usize).copied().unwrap_or_default();
                self.settings.windows.default_width = w.get_popup_width().clamp(240, 1600);
                self.settings.windows.chime = w.get_popup_chime();
                self.save_soon();
                if self.settings.windows != before {
                    // open windows move to the new corner / monitor / width right away
                    self.restack_all();
                }
            }
            UiAct::BrowseRing => {
                if let Some(w) = &self.settings_win {
                    ask_file(w, PickFor::Ring);
                }
            }
            UiAct::PreviewRing => {
                if self.sound.take().is_some() {
                    return;
                }
                let Some(w) = &self.settings_win else { return };
                let path = w.get_ring_sound().to_string();
                let path = if path.trim().is_empty() { audio::builtin_sound(true).display().to_string() } else { path };
                let si = w.get_speaker_index();
                let dev = if si <= 0 { String::new() } else { self.speaker_devices.get(si as usize - 1).map(|d| d.id.clone()).unwrap_or_default() };
                match audio::play_sound(&path, w.get_ring_volume().clamp(0, 100) as u32, false, &audio::mpv_device_name(&dev)) {
                    Ok(snd) => self.sound = Some(snd),
                    Err(e) => sys::message_box(&format!("Cannot play the sound: {e:#}")),
                }
            }
            UiAct::TestMic => {
                let Some(w) = &self.settings_win else { return };
                if self.mic_test.take().is_some() {
                    w.set_mic_testing(false);
                    w.set_mic_test_level(0.0);
                    return;
                }
                let mi = w.get_mic_index();
                let dev = if mi <= 0 { String::new() } else { self.mic_devices.get(mi as usize - 1).map(|d| d.id.clone()).unwrap_or_default() };
                match audio::start_mic_test(&dev) {
                    Ok(m) => {
                        self.mic_test = Some(m);
                        w.set_mic_testing(true);
                    }
                    Err(e) => sys::message_box(&format!("Cannot open the microphone: {e:#}")),
                }
            }
            UiAct::SaveDoorbell => {
                let Some(w) = &self.settings_win else { return };
                let db = &mut self.settings.doorbell;
                db.ring_sound = w.get_ring_sound().trim().to_string();
                db.ring_volume = w.get_ring_volume().clamp(0, 100) as u32;
                db.repeat_until_answered = w.get_ring_repeat();
                db.ring_timeout_s = w.get_ring_timeout().clamp(5, 300) as u32;
                let mi = w.get_mic_index();
                db.mic_device = if mi <= 0 { String::new() } else { self.mic_devices.get(mi as usize - 1).map(|d| d.id.clone()).unwrap_or_default() };
                let si = w.get_speaker_index();
                db.speaker_device = if si <= 0 { String::new() } else { self.speaker_devices.get(si as usize - 1).map(|d| d.id.clone()).unwrap_or_default() };
                db.talk_mode = if w.get_talk_mode() == 1 { TalkMode::PushToTalk } else { TalkMode::OpenMic };
                db.close_on_hang_up = w.get_close_on_hangup();
                db.bring_to_front = w.get_bring_to_front();
                self.save_soon();
            }
            UiAct::HotkeyListening(on) => {
                if on {
                    // off meanwhile: pressing one is to end up in the box
                    self.hotkeys_off = true;
                    tray::set_hotkeys(&[]);
                } else {
                    self.apply_hotkeys();
                    self.refresh_settings_status();
                }
            }
            UiAct::Hotkey(i, keys) => {
                let hk = &mut self.settings.hotkeys;
                *match i {
                    0 => &mut hk.dismiss,
                    1 => &mut hk.snooze,
                    _ => &mut hk.answer,
                } = keys;
                self.save();
                self.apply_hotkeys();
                self.refresh_settings_status();
            }
            UiAct::HotkeyUnusable => {
                if let Some(w) = &self.settings_win {
                    w.set_hk_status(s("Hold Ctrl, Alt or the Windows key with it. F1 to F24 also work alone."));
                }
            }
            UiAct::SaveUpdates => {
                let Some(w) = &self.settings_win else { return };
                self.settings.updates.mode = match w.get_update_mode() {
                    1 => UpdateMode::Notify,
                    2 => UpdateMode::Off,
                    _ => UpdateMode::Automatic,
                };
                self.settings.updates.channel = if w.get_update_betas() { UpdateChannel::PreRelease } else { UpdateChannel::Stable };
                self.save();
            }
            UiAct::CheckUpdates => {
                // only looks: installing is for "Update now", or for later when updates are automatic
                self.update.asked = true;
                self.start_update_check(false);
            }
            UiAct::InstallUpdate => self.handle(Cmd::Menu(30)),
            UiAct::SetAutostart(on) => {
                let r = sys::set_autostart(on);
                if let Some(w) = &self.settings_win {
                    w.set_autostart(sys::autostart_enabled());
                    w.set_autostart_problem(s(&r.err().map(|e| format!("Could not change it: {e:#}")).unwrap_or_default()));
                }
            }
            UiAct::Export => {
                if let Some(w) = &self.settings_win {
                    ask_file(w, PickFor::Export);
                }
            }
            UiAct::Picked(what, p) => self.on_picked(what, p),
            UiAct::Import => {
                if let Some(w) = &self.settings_win {
                    ask_file(w, PickFor::Import);
                }
            }
            UiAct::OpenLogFolder => sys::open_url(&sys::data_dir().display().to_string()),
            UiAct::OpenLink(to) => sys::open_url(&to),
            UiAct::OpenIssues => sys::open_url(porchlight::core::update::ISSUES_URL),
            UiAct::OpenLicenses => sys::open_in_notepad(&sys::exe_dir().join("LICENSE")),
            UiAct::SettingsClosed => {
                self.mic_test = None;
                self.sound = None;
                self.apply_hotkeys();
                self.save();
                if let Some(w) = &self.settings_win {
                    w.set_mic_testing(false);
                }
            }
            UiAct::HistoryOpen(id, when) => self.open_entry(&id, when),
            UiAct::HistoryFilter => self.refresh_history(),
            UiAct::HistoryMore => self.more_past(),
            UiAct::BrowseSnapshots => {
                if let Some(w) = &self.settings_win {
                    ask_file(w, PickFor::Snapshots);
                }
            }
            UiAct::OpenSnapshots => {
                let d = self.snapshot_folder();
                let _ = std::fs::create_dir_all(&d);
                sys::open_url(&d.display().to_string());
            }
            UiAct::SaveGeneral => self.save_quiet(),
            UiAct::SaveAppearance => {
                let Some(w) = &self.settings_win else { return };
                let a = &mut self.settings.appearance;
                a.theme = match w.get_theme_index() {
                    1 => ThemeMode::Light,
                    2 => ThemeMode::Dark,
                    _ => ThemeMode::Windows,
                };
                let matched = w.get_match_icon();
                if a.match_icon && !matched {
                    // start from the colours on screen
                    a.scheme = a.icon.clone();
                } else {
                    a.scheme = usize::try_from(w.get_scheme_index() - 1).ok().and_then(|i| ICONS.get(i)).map(|i| i.id).unwrap_or(DEFAULT_SCHEME).into();
                }
                a.match_icon = matched;
                self.appearance_changed();
            }
            UiAct::PickIcon(i) => {
                if let Some(i) = ICONS.get(i.max(0) as usize) {
                    self.settings.appearance.icon = i.id.into();
                    self.appearance_changed();
                }
            }
            UiAct::ShowCamera(i) => {
                if let Some((id, _)) = self.hidden_cameras().get(i.max(0) as usize) {
                    self.settings.hidden_cameras.retain(|h| h != id);
                    self.save();
                    self.fill_hidden_cameras();
                }
            }
            UiAct::HistoryClear => {
                self.clear_history();
            }
        }
    }
}

impl App {
    /// The console, or how to sign in to it, is another one now.
    fn connection_changed(&mut self) {
        self.recordings = crate::app::state::make_recordings(&self.settings);
        self.check_recordings = self.settings.connection.auth == AuthMode::ApiKey;
        self.rec_status.clear();
        self.reset_past();
        self.refresh_history();
        if !self.args.demo {
            self.client.reconfigure(conn_config(&self.settings));
        }
        self.refresh_settings_status();
    }

    /// The user picked a file or folder in a dialog of Settings.
    fn on_picked(&mut self, what: PickFor, p: std::path::PathBuf) {
        let Some(w) = &self.settings_win else { return };
        let path = p.display().to_string();
        match what {
            PickFor::Chime => {
                w.set_r_chime(s(&path));
                self.save_rule();
            }
            PickFor::Ring => {
                w.set_ring_sound(s(&path));
                self.on_ui(UiAct::SaveDoorbell);
            }
            PickFor::Snapshots => {
                w.set_snapshot_dir(s(&path));
                w.set_snapshot_shown(s(&wrappable_path(path.clone())));
                self.settings.snapshot_dir = path;
                self.save();
            }
            PickFor::Export => {
                let done = std::fs::write(&p, self.settings.export_json());
                w.set_file_bad(done.is_err());
                w.set_file_status(s(&match done {
                    Ok(()) => format!("Saved to {path}."),
                    Err(e) => format!("The file cannot be written: {e}"),
                }));
            }
            PickFor::Import => {
                let r = std::fs::read_to_string(&p).map_err(anyhow::Error::from).and_then(|t| self.settings.import_json(&t));
                let bad = r.is_err();
                let msg = match r {
                    Ok(new) => self.import(new),
                    Err(e) => format!("The file cannot be loaded: {e:#}"),
                };
                if let Some(w) = &self.settings_win {
                    w.set_file_bad(bad);
                    w.set_file_status(s(&msg));
                }
            }
        }
    }

    /// Everything goes by the imported settings at once. What to tell the user.
    fn import(&mut self, new: porchlight::core::settings::Settings) -> String {
        let old = std::mem::replace(&mut self.settings, new);
        self.save();
        self.apply_hotkeys();
        if conn_config(&old) != conn_config(&self.settings) {
            self.connection_changed();
        }
        self.restack_all();
        theme::set_appearance(&self.settings.appearance);
        self.restyle();
        self.fill_settings();
        self.refresh_history();
        let c = &self.settings.connection;
        if !c.username.is_empty() && c.password_enc.is_empty() {
            format!("Loaded. The password of {} is still needed: enter it under Connection.", c.username)
        } else {
            "Loaded. Your saved API key and password were kept.".to_string()
        }
    }

    fn appearance_changed(&mut self) {
        self.save();
        theme::set_appearance(&self.settings.appearance);
        self.fill_appearance();
        self.restyle();
    }
}

fn rgb(c: u32) -> slint::Color {
    slint::Color::from_rgb_u8((c >> 16) as u8, (c >> 8) as u8, c as u8)
}

fn icon_image(i: &IconStyle, size: u32) -> slint::Image {
    let px: Vec<u8> = render_icon(i, size, None).iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8, (p >> 24) as u8]).collect();
    slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&px, size, size))
}

/// Buttons, switches and lists take their accent from here (hue and strength; Slint keeps the
/// lightness Windows uses). Not public API in Slint, so its version is pinned in Cargo.toml.
fn set_widget_accent(w: &slint::Window, c: slint::Color) {
    slint::private_unstable_api::re_exports::WindowInner::from_pub(w).context().set_accent_color(c);
}

/// Icon, title bar theme and accent of a Slint window. False while its native window does not
/// exist yet (Slint makes it a moment after `show`).
fn style_window(w: &slint::Window, p: &theme::Palette) -> bool {
    set_widget_accent(w, rgb(p.accent));
    let Some(hwnd) = hwnd_of(w) else { return false };
    tray::set_window_icon(hwnd);
    sys::set_title_bar(hwnd, p.dark, p.bg, p.text);
    true
}

/// The native window, once there is one.
fn hwnd_of(w: &slint::Window) -> Option<HWND> {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    let handle = w.window_handle();
    let h = handle.window_handle().ok()?;
    match h.as_raw() {
        RawWindowHandle::Win32(h) => Some(HWND(h.hwnd.get() as *mut _)),
        _ => None,
    }
}

/// Hands a mouse drag that began inside the window over to Windows, as if it had begun on the
/// title bar. The posted button-up comes first: Windows keeps the real one to itself while it
/// moves the window, and Slint would think the button is still down.
fn drag_by_title_bar(w: &slint::Window) {
    use windows::Win32::Foundation::{LPARAM, POINT, WPARAM};
    use windows::Win32::Graphics::Gdi::ScreenToClient;
    use windows::Win32::UI::WindowsAndMessaging::*;
    let Some(hwnd) = hwnd_of(w) else { return };
    let at = |p: POINT| LPARAM((((p.y as u16 as u32) << 16) | p.x as u16 as u32) as isize);
    unsafe {
        let mut p = POINT::default();
        if GetCursorPos(&mut p).is_err() {
            return;
        }
        let mut inside = p;
        let _ = ScreenToClient(hwnd, &mut inside);
        let _ = PostMessageW(hwnd, WM_LBUTTONUP, WPARAM(0), at(inside));
        let _ = PostMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), at(p));
    }
}

fn wire_settings(w: &SettingsWindow) {
    let me = w.as_weak();
    w.on_drag_window(move || {
        if let Some(w) = me.upgrade() {
            drag_by_title_bar(w.window());
        }
    });
    w.on_save_connection(|| q(UiAct::SaveConnection));
    w.on_forget_pins(|| q(UiAct::ForgetPins));
    w.on_select_rule(|i| q(UiAct::SelectRule(i)));
    w.on_toggle_rule_camera(|i| q(UiAct::ToggleRuleCamera(i)));
    w.on_toggle_rule_type(|i| q(UiAct::ToggleRuleType(i)));
    w.on_save_rule(|| q(UiAct::SaveRule));
    w.on_test_rule(|| q(UiAct::TestRule));
    let of = |n: i32| if n == 0 { SchedOf::Rule } else { SchedOf::Quiet };
    w.on_sched_day(move |n, i, d| q(UiAct::SchedDay(of(n), i, d)));
    w.on_sched_time(move |n, i, part, v| q(UiAct::SchedTime(of(n), i, part, v.to_string())));
    w.on_sched_add(move |n| q(UiAct::SchedAdd(of(n))));
    w.on_sched_remove(move |n, i| q(UiAct::SchedRemove(of(n), i)));
    w.on_add_rule(|| q(UiAct::AddRule));
    w.on_delete_rule(|| q(UiAct::DeleteRule));
    w.on_move_rule(|d| q(UiAct::MoveRule(d)));
    w.on_browse_chime(|| q(UiAct::BrowseChime));
    w.on_save_popups(|| q(UiAct::SavePopups));
    w.on_browse_ring(|| q(UiAct::BrowseRing));
    w.on_preview_ring(|| q(UiAct::PreviewRing));
    w.on_test_mic(|| q(UiAct::TestMic));
    w.on_save_doorbell(|| q(UiAct::SaveDoorbell));
    w.on_hotkey_listening(|on| q(UiAct::HotkeyListening(on)));
    w.on_hotkey_off(|i| q(UiAct::Hotkey(i, String::new())));
    w.on_hotkey_pressed(|i| match held_keys() {
        Ok(Some(keys)) => {
            q(UiAct::Hotkey(i, keys));
            true
        }
        Ok(None) => false,
        Err(()) => {
            q(UiAct::HotkeyUnusable);
            false
        }
    });
    w.on_save_updates(|| q(UiAct::SaveUpdates));
    w.on_check_updates(|| q(UiAct::CheckUpdates));
    w.on_install_update(|| q(UiAct::InstallUpdate));
    w.on_set_autostart(|on| q(UiAct::SetAutostart(on)));
    w.on_export_settings(|| q(UiAct::Export));
    w.on_import_settings(|| q(UiAct::Import));
    w.on_open_log_folder(|| q(UiAct::OpenLogFolder));
    w.on_open_issues(|| q(UiAct::OpenIssues));
    w.on_open_link(|to| q(UiAct::OpenLink(to.to_string())));
    w.on_open_licenses(|| q(UiAct::OpenLicenses));
    w.on_browse_snapshots(|| q(UiAct::BrowseSnapshots));
    w.on_open_snapshots(|| q(UiAct::OpenSnapshots));
    w.on_save_appearance(|| q(UiAct::SaveAppearance));
    w.on_pick_icon(|i| q(UiAct::PickIcon(i)));
    w.on_show_camera(|i| q(UiAct::ShowCamera(i)));
    w.on_save_general(|| q(UiAct::SaveGeneral));
    w.window().on_close_requested(|| {
        q(UiAct::SettingsClosed);
        slint::CloseRequestResponse::HideWindow
    });
}

/// (A window shown for the first time has no native window yet, and comes to the front by itself.)
fn bring_to_front(w: &slint::Window) {
    use windows::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
    w.set_minimized(false);
    if let Some(h) = hwnd_of(w) {
        unsafe {
            if IsIconic(h).as_bool() {
                let _ = ShowWindow(h, SW_RESTORE);
            }
            let _ = SetForegroundWindow(h);
        }
    }
}

/// Fills the list of monitors and selects the chosen one. What each row stands for. A chosen
/// monitor that is off or unplugged has a row too: it stays chosen until the user picks another.
fn show_monitors(w: &SettingsWindow, st: &porchlight::core::settings::Windows) -> Vec<(String, String)> {
    let mons = sys::monitors();
    let ids = sys::monitor_ids(&mons);
    let mut names = vec!["Primary Monitor".to_string()];
    let mut rows = vec![(String::new(), String::new())];
    for (i, (m, id)) in mons.iter().zip(&ids).enumerate() {
        names.push(format!("{} - {}x{}{}", i + 1, m.full.w, m.full.h, if m.primary { " (primary)" } else { "" }));
        rows.push((id.device.clone(), id.id.clone()));
    }
    let mut at = 0;
    if !st.monitor.is_empty() || !st.monitor_id.is_empty() {
        at = porchlight::core::monitor::find(&ids, &st.monitor, &st.monitor_id).map(|i| i + 1).unwrap_or(rows.len());
        if at == rows.len() {
            names.push("Your Monitor (not connected)".into());
            rows.push(Default::default());
        }
        rows[at] = (st.monitor.clone(), st.monitor_id.clone());
    }
    w.set_monitors(strings(names));
    w.set_monitor_index(at as i32);
    rows
}

/// A new time in a schedule starts as this: every day, 23:00 to 07:00.
const NIGHT: ScheduleWindow = ScheduleWindow { days: 0x7f, start_min: 23 * 60, end_min: 7 * 60 };

fn sched_rows(times: &[ScheduleWindow]) -> ModelRc<SchedRow> {
    ModelRc::new(VecModel::from(times.iter().map(|t| sched_row(t, None)).collect::<Vec<_>>()))
}


/// A folder path for display, with a zero-width break point after each backslash so it wraps.
fn wrappable_path(p: String) -> String {
    p.replace('\\', "\\\u{200B}")
}

/// Changes only the lines that differ, so that the list stays where the user scrolled it.
fn update_rows(m: &VecModel<HistoryRow>, new: Vec<HistoryRow>) {
    let same = |a: &HistoryRow, b: &HistoryRow| a.when == b.when && a.camera_id == b.camera_id;
    let old: Vec<HistoryRow> = m.iter().collect();
    let head = old.iter().zip(&new).take_while(|(a, b)| same(a, b)).count();
    let room = old.len().min(new.len()) - head;
    let tail = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| same(a, b)).count();
    for _ in head..old.len() - tail {
        m.remove(head);
    }
    let (n, added) = (new.len(), new.len() - tail);
    for (i, row) in new.into_iter().enumerate() {
        if i < head || i >= added {
            if m.row_data(i).as_ref() != Some(&row) {
                m.set_row_data(i, row);
            }
        } else if i == m.row_count() {
            m.push(row);
        } else {
            m.insert(i, row);
        }
    }
    debug_assert_eq!(m.row_count(), n);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_change_in_place() {
        let row = |w: i32, t: &str| HistoryRow { when: s(&w.to_string()), types: s(t), ..Default::default() };
        let rows = |v: &[i32]| v.iter().map(|w| row(*w, "x")).collect::<Vec<_>>();
        let m = VecModel::from(rows(&[]));
        for new in [&[5, 4, 3][..], &[5, 4, 3, 2, 1], &[6, 5, 4, 3, 2, 1], &[6, 5, 3, 1], &[], &[9], &[9, 8], &[7, 6], &[7, 7, 6], &[7, 6]] {
            update_rows(&m, rows(new));
            assert_eq!(m.iter().collect::<Vec<_>>(), rows(new));
        }
        update_rows(&m, vec![row(7, "new"), row(6, "x")]);
        assert_eq!(m.row_data(0).unwrap().types, "new");
    }
}
