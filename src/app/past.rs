//! The console's past detections in the alert history: loaded when the history is opened, more on
//! demand, pictures for the lines on screen first. They and small pictures of them are kept in
//! files (past.json, past/), so that the history has them at once, also without the console.

use crate::app::state::App;
use crate::app::sys::{data_dir, mono_ms, now_ms};
use crate::app::ui_queue::{post, Cmd};
use porchlight::core::misc::HistoryEntry;
use porchlight::core::past::{covered, kinds_for, rule_types, PastEvent, Store};
use slint::{ComponentHandle, Model};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;

/// Opening the history again asks the console again after this long.
const FRESH_MS: u64 = 60_000;
/// So many come back with "Show them"; "Load older" brings the rest.
const SHOWN_AGAIN: usize = 100;
/// How far back to ask: longer than any console keeps recordings.
const REACH_MS: i64 = 400 * 86_400_000;
const PICTURES_AT_ONCE: usize = 4;
const PICTURES_KEPT: usize = 400;
pub const PICTURE_W: u32 = 208;

/// Where the picture of a line comes from.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Pic {
    /// A file of Porchlight's own.
    File(String),
    /// The console's event.
    Event(String),
}

/// Width, height, RGBA.
pub type Pixels = (u32, u32, Vec<u8>);

/// Decodes a picture at the size the list needs. Not for the UI thread.
pub fn small_pixels(bytes: &[u8]) -> Option<Pixels> {
    let img = image::load_from_memory(bytes).ok()?;
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return None;
    }
    let img = if w > PICTURE_W { img.thumbnail_exact(PICTURE_W, (PICTURE_W as u64 * h as u64 / w as u64).max(1) as u32) } else { img };
    let px = img.into_rgba8();
    Some((px.width(), px.height(), px.into_raw()))
}

/// The file with the picture of the console's event.
pub fn saved_picture(id: &str) -> Option<PathBuf> {
    let ok = !id.is_empty() && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_');
    ok.then(|| data_dir().join("past").join(format!("{id}.jpg")))
}

/// What one round of asking brought.
#[derive(Debug)]
pub struct PastPage {
    pub events: Vec<PastEvent>,
    /// The console has older ones.
    pub more: bool,
    /// Start of the oldest event looked at.
    pub oldest: Option<i64>,
    /// Since when each camera has recordings.
    pub begins: HashMap<String, i64>,
}

/// What the console was asked for.
#[derive(Clone, Copy, Default)]
enum Asked {
    #[default]
    Nothing,
    /// From a time on (None: anew), up to another one.
    New(Option<i64>, i64),
    Older,
}

#[derive(Default)]
pub struct Past {
    pub store: Store,
    /// The file was read.
    read: bool,
    asked: Asked,
    asked_rules: Vec<porchlight::core::rules::Rule>,
    /// Answers to an earlier start are ignored.
    run: u64,
    pub loading: bool,
    pub error: Option<String>,
    asked_at: Option<u64>,
    pics: HashMap<Pic, slint::Image>,
    pic_order: VecDeque<Pic>,
    /// Asked for already (the answer may have been: none).
    pic_asked: HashSet<Pic>,
    pic_queue: Vec<Pic>,
    pic_running: usize,
}

impl Past {
    pub fn picture(&self, p: &Pic) -> Option<&slint::Image> {
        self.pics.get(p)
    }
}

/// A line of the history: one of Porchlight's own, or a detection from the console.
pub enum Line<'a> {
    Own(&'a HistoryEntry),
    Console(&'a PastEvent),
}

impl Line<'_> {
    pub fn when(&self) -> i64 {
        match self {
            Line::Own(e) => e.when_ms,
            Line::Console(e) => e.start_ms,
        }
    }
    pub fn camera(&self) -> &str {
        match self {
            Line::Own(e) => &e.camera_id,
            Line::Console(e) => &e.camera_id,
        }
    }
    pub fn end(&self) -> Option<i64> {
        match self {
            Line::Own(e) => e.end_ms,
            Line::Console(e) => e.end_ms,
        }
    }
}

fn past_path() -> PathBuf {
    data_dir().join("past.json")
}

impl App {
    /// Porchlight's own lines and the console's, newest first, none twice.
    pub fn history_lines(&self) -> Vec<Line<'_>> {
        let mut v: Vec<Line> = self.history.iter().map(Line::Own).collect();
        if self.can_play_recordings() {
            let cleared = self.settings.history_cleared_ms;
            v.extend(self.past.store.items.iter().filter(|e| e.start_ms > cleared && !self.history.iter().any(|h| covered(e, h))).map(Line::Console));
        }
        v.sort_by_key(|l| std::cmp::Reverse(l.when()));
        v
    }

    pub fn history_visible(&self) -> bool {
        self.history_win.as_ref().map(|w| w.window().is_visible()).unwrap_or(false)
    }

    /// Forgets what the console sent (another console or account).
    pub fn reset_past(&mut self) {
        self.past = Past { run: self.past.run + 1, ..Default::default() };
        if self.demo.is_none() && !self.can_play_recordings() {
            // no account any more: nor what it brought
            let _ = std::fs::remove_file(past_path());
            let _ = std::fs::remove_dir_all(data_dir().join("past"));
        }
    }

    /// The console and account the detections come from.
    fn past_source(&self) -> String {
        let c = &self.settings.connection;
        format!("{} {}", c.addresses.join(","), c.username)
    }

    fn read_past(&mut self) {
        if std::mem::replace(&mut self.past.read, true) {
            return;
        }
        let source = self.past_source();
        match std::fs::read_to_string(past_path()).map(|s| serde_json::from_str::<Store>(&s)) {
            Ok(Ok(s)) if s.source == source => self.past.store = s,
            Ok(Err(e)) => log::warn!("past.json unreadable ({e}); asking the console again"),
            _ => {}
        }
        self.past.store.source = source;
    }

    /// Writes the detections to their file, and drops the pictures of those that are gone.
    pub fn save_past(&mut self) {
        if self.demo.is_some() || !self.past.read {
            return;
        }
        let cleared = self.settings.history_cleared_ms;
        let json = self.past.store.to_json(cleared);
        let keep: HashSet<String> = self.past.store.items.iter().filter(|e| e.start_ms > cleared).map(|e| format!("{}.jpg", e.id)).collect();
        static LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
        static NEWEST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        use std::sync::atomic::Ordering::SeqCst;
        let turn = NEWEST.fetch_add(1, SeqCst) + 1;
        self.client.rt.spawn_blocking(move || {
            let _one = LOCK.lock();
            if turn != NEWEST.load(SeqCst) {
                return; // a newer one waits
            }
            let path = past_path();
            let tmp = path.with_extension("json.tmp");
            if let Err(e) = std::fs::write(&tmp, json).and_then(|_| std::fs::rename(&tmp, &path)) {
                log::warn!("cannot save the console's detections: {e}");
            }
            for f in std::fs::read_dir(data_dir().join("past")).into_iter().flatten().flatten() {
                if !keep.contains(f.file_name().to_string_lossy().as_ref()) {
                    let _ = std::fs::remove_file(f.path());
                }
            }
        });
    }

    /// The history is on screen: gets the newest detections unless they are fresh.
    pub fn freshen_past(&mut self) {
        if self.demo.is_some() || !self.can_play_recordings() || !self.history_visible() {
            return;
        }
        self.read_past();
        let p = &self.past;
        let fresh = p.asked_at.map(|t| mono_ms() < t + FRESH_MS).unwrap_or(false) && p.error.is_none();
        let from = p.store.refresh_from(&self.settings.rules);
        if from.is_some() && (p.loading || fresh) || (from.is_none() && p.loading && p.asked_rules == self.settings.rules) {
            return;
        }
        // the lines there stay until the new ones arrive; pictures that failed get another chance
        self.past.pic_asked = self.past.pics.keys().cloned().collect();
        self.ask_past(Asked::New(from, now_ms()));
    }

    /// "Load older", "Try again" and "Show them".
    pub fn more_past(&mut self) {
        if self.past.loading {
            return;
        }
        if self.past.error.is_none() && self.cleared_reached() {
            let c = std::mem::take(&mut self.settings.history_cleared_ms);
            self.save();
            // not all that was loaded before, which can be a lot
            self.past.store.keep_newest(SHOWN_AGAIN);
            self.save_past();
            if self.past.store.items.iter().any(|e| e.start_ms <= c) {
                self.refresh_history();
                return;
            }
        }
        match self.past.asked {
            Asked::Older => self.ask_past(Asked::Older),
            _ if self.past.error.is_some() || self.past.store.newest == 0 => self.freshen_past(),
            _ => self.ask_past(Asked::Older),
        }
    }

    fn ask_past(&mut self, what: Asked) {
        let rules = self.settings.rules.clone();
        let kinds = kinds_for(&rule_types(&rules));
        self.past.error = None;
        self.past.run += 1;
        self.past.asked = what;
        self.past.asked_rules = rules.clone();
        let (span, all) = match what {
            Asked::New(from, to) => ((from.unwrap_or(to - REACH_MS), to), from.is_some()),
            _ => {
                let to = self.past.store.oldest.unwrap_or_else(now_ms);
                ((to - REACH_MS, to), false)
            }
        };
        if kinds.is_empty() {
            self.past.loading = false;
            self.past.asked_at = Some(mono_ms());
            self.past.store = Store { source: self.past_source(), rules, newest: span.1, ..Default::default() };
            self.save_past();
        } else {
            self.past.loading = true;
            self.recordings.past(&self.client, self.past.run, span, all, kinds, rules);
        }
        self.refresh_history();
    }

    pub fn on_past(&mut self, run: u64, r: Result<PastPage, String>) {
        if run != self.past.run {
            return;
        }
        let p = &mut self.past;
        p.loading = false;
        match r {
            Err(e) => p.error = Some(e),
            Ok(page) => {
                let cleared = self.settings.history_cleared_ms;
                let ids: Vec<String> = page.events.iter().filter(|e| e.start_ms > cleared).map(|e| e.id.clone()).collect();
                match p.asked {
                    Asked::New(from, to) => {
                        p.store.rules = p.asked_rules.clone();
                        p.store.add_new(from, to, page.events, page.oldest, !page.more);
                        p.asked_at = Some(mono_ms());
                    }
                    _ => p.store.add_older(page.events, page.oldest, page.more),
                }
                p.store.trim(&page.begins);
                self.save_past();
                self.recordings.keep_pictures(&self.client, ids);
            }
        }
        self.refresh_history();
    }

    /// Older detections than this are left out because the user cleared the history.
    fn cleared_reached(&self) -> bool {
        let c = self.settings.history_cleared_ms;
        c > 0 && self.past.store.newest > 0 && (!self.past.store.more || self.past.store.oldest.map(|o| o <= c).unwrap_or(false))
    }

    /// The words and the button under the list.
    pub fn past_footer(&self) -> (String, &'static str) {
        use chrono::TimeZone;
        let p = &self.past;
        if self.demo.is_some() || !self.can_play_recordings() {
            return Default::default();
        }
        if p.loading {
            return ("Getting detections from the console...".into(), "");
        }
        if let Some(e) = p.error.as_ref().filter(|_| !p.store.items.is_empty()) {
            return (format!("Nothing new from the console: {e}. These are the saved ones."), "Try again");
        }
        if let Some(e) = &p.error {
            return (format!("No detections from the console: {e}."), "Try again");
        }
        if p.store.newest == 0 {
            return Default::default();
        }
        if self.cleared_reached() {
            return ("The console still has detections from before you cleared this list.".into(), "Show them");
        }
        match p.store.oldest.filter(|_| p.store.more).and_then(|o| chrono::Local.timestamp_millis_opt(o).single()) {
            Some(t) => (format!("Detections from the console back to {}.", t.format("%a %e %b, %H:%M").to_string().replace("  ", " ")), "Load older"),
            None => ("These are all the detections the console has recordings of, for your alert rules.".into(), ""),
        }
    }

    /// Gets the pictures of the lines on screen. (Asked a few times a second.)
    pub fn load_shown_pictures(&mut self) {
        if !self.history_visible() {
            return;
        }
        let Some(w) = &self.history_win else { return };
        let (from, to) = (w.invoke_shown_from(), w.invoke_shown_to());
        let rows = self.row_pics.borrow();
        let n = rows.len() as f32;
        // (the list only estimates its height: some lines more on both sides)
        let a = ((from * n).max(0.0) as usize).saturating_sub(6).min(rows.len());
        let b = ((to * n).max(0.0) as usize + 7).min(rows.len()).max(a);
        self.past.pic_queue = rows[a..b].iter().flatten().filter(|p| !self.past.pic_asked.contains(*p)).cloned().collect();
        drop(rows);
        self.pump_pictures();
    }

    fn pump_pictures(&mut self) {
        while self.past.pic_running < PICTURES_AT_ONCE && !self.past.pic_queue.is_empty() {
            let pic = self.past.pic_queue.remove(0);
            if !self.past.pic_asked.insert(pic.clone()) {
                continue;
            }
            self.past.pic_running += 1;
            match pic {
                Pic::Event(id) => self.recordings.picture(&self.client, id),
                Pic::File(path) => {
                    self.client.rt.spawn_blocking(move || {
                        let pixels = std::fs::read(&path).ok().and_then(|b| small_pixels(&b));
                        post(Cmd::PastPicture { pic: Pic::File(path), pixels });
                    });
                }
            }
        }
    }

    pub fn on_past_picture(&mut self, pic: Pic, pixels: Option<Pixels>) {
        self.past.pic_running = self.past.pic_running.saturating_sub(1);
        if let Some((w, h, px)) = pixels {
            let img = slint::Image::from_rgba8(slint::SharedPixelBuffer::clone_from_slice(&px, w, h));
            let row = self.row_pics.borrow().iter().position(|r| r.as_ref() == Some(&pic));
            if let (Some(i), Some(w)) = (row, &self.history_win) {
                let rows = w.get_rows();
                if let Some(mut r) = rows.row_data(i) {
                    r.has_thumb = true;
                    r.thumb = img.clone();
                    rows.set_row_data(i, r);
                }
            }
            self.past.pics.insert(pic.clone(), img);
            self.past.pic_order.push_back(pic);
            if self.past.pic_order.len() > PICTURES_KEPT {
                if let Some(old) = self.past.pic_order.pop_front() {
                    self.past.pics.remove(&old);
                    self.past.pic_asked.remove(&old);
                }
            }
        }
        self.pump_pictures();
    }
}
