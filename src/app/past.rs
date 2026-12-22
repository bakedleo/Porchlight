//! The console's past detections in the alert history: loaded when the history is opened, more on
//! demand, pictures only for the lines on screen. All of it stays in memory.

use crate::app::state::App;
use crate::app::sys::{mono_ms, now_ms};
use crate::app::ui_queue::{post, Cmd};
use porchlight::core::misc::HistoryEntry;
use porchlight::core::past::{covered, kinds_for, rule_types, PastEvent};
use porchlight::core::rules::Rule;
use slint::{ComponentHandle, Model};
use std::collections::{HashMap, HashSet, VecDeque};

/// Opening the history again asks the console again after this long.
const FRESH_MS: u64 = 60_000;
/// How far back to ask: longer than any console keeps recordings.
const REACH_MS: i64 = 400 * 86_400_000;
const PICTURES_AT_ONCE: usize = 4;
const PICTURES_KEPT: usize = 400;
const PICTURE_W: u32 = 208;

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

/// What one round of asking brought.
#[derive(Debug)]
pub struct PastPage {
    pub events: Vec<PastEvent>,
    /// Where the next round starts.
    pub offset: u32,
    /// The console has older ones.
    pub more: bool,
    /// Start of the oldest event looked at.
    pub oldest: Option<i64>,
}

#[derive(Default)]
pub struct Past {
    /// Newest first.
    pub items: Vec<PastEvent>,
    /// Answers to an earlier start are ignored.
    run: u64,
    /// Pages count back from this time.
    end: i64,
    offset: u32,
    pub more: bool,
    pub loading: bool,
    pub error: Option<String>,
    pub oldest: Option<i64>,
    loaded_at: Option<u64>,
    rules: Vec<Rule>,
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

impl App {
    /// Porchlight's own lines and the console's, newest first, none twice.
    pub fn history_lines(&self) -> Vec<Line<'_>> {
        let mut v: Vec<Line> = self.history.iter().map(Line::Own).collect();
        if self.can_play_recordings() {
            let cleared = self.settings.history_cleared_ms;
            v.extend(self.past.items.iter().filter(|e| e.start_ms > cleared && !self.history.iter().any(|h| covered(e, h))).map(Line::Console));
        }
        v.sort_by_key(|l| std::cmp::Reverse(l.when()));
        v
    }

    fn history_visible(&self) -> bool {
        self.history_win.as_ref().map(|w| w.window().is_visible()).unwrap_or(false)
    }

    /// Forgets what the console sent (another console or account).
    pub fn reset_past(&mut self) {
        self.past = Past { run: self.past.run + 1, ..Default::default() };
    }

    /// The history is on screen: gets the newest detections unless they are fresh.
    pub fn freshen_past(&mut self) {
        if self.demo.is_some() || !self.can_play_recordings() || !self.history_visible() {
            return;
        }
        let p = &self.past;
        let fresh = p.loaded_at.map(|t| mono_ms() < t + FRESH_MS).unwrap_or(false) && p.error.is_none();
        if p.rules == self.settings.rules && (p.loading || fresh) {
            return;
        }
        // the lines there stay until the new ones arrive
        self.past.run += 1;
        self.past.rules = self.settings.rules.clone();
        self.past.end = now_ms();
        self.past.offset = 0;
        // pictures that failed get another chance
        self.past.pic_asked = self.past.pics.keys().cloned().collect();
        self.ask_past();
    }

    /// "Load older", "Try again" and "Show them".
    pub fn more_past(&mut self) {
        if self.past.loading {
            return;
        }
        if self.past.error.is_none() && self.cleared_reached() {
            self.settings.history_cleared_ms = 0;
            self.save();
            self.refresh_history();
            return;
        }
        if self.past.loaded_at.is_none() {
            self.freshen_past();
        } else {
            self.ask_past();
        }
    }

    fn ask_past(&mut self) {
        let kinds = kinds_for(&rule_types(&self.past.rules));
        self.past.error = None;
        if kinds.is_empty() {
            self.past.items.clear();
            self.past.more = false;
            self.past.loaded_at = Some(mono_ms());
        } else {
            self.past.loading = true;
            let p = &self.past;
            self.recordings.past(&self.client, p.run, (p.end - REACH_MS, p.end), p.offset, kinds, p.rules.clone());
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
                if p.offset == 0 {
                    p.items.clear();
                }
                let known: HashSet<String> = p.items.iter().map(|e| e.id.clone()).collect();
                p.items.extend(page.events.into_iter().filter(|e| !known.contains(&e.id)));
                p.items.sort_by_key(|e| std::cmp::Reverse(e.start_ms));
                p.offset = page.offset;
                p.more = page.more;
                p.oldest = page.oldest.or(p.oldest);
                p.loaded_at = Some(mono_ms());
            }
        }
        self.refresh_history();
    }

    /// Older detections than this are left out because the user cleared the history.
    fn cleared_reached(&self) -> bool {
        let c = self.settings.history_cleared_ms;
        c > 0 && self.past.loaded_at.is_some() && (!self.past.more || self.past.oldest.map(|o| o <= c).unwrap_or(false))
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
        if let Some(e) = &p.error {
            return (format!("No detections from the console: {e}."), "Try again");
        }
        if p.loaded_at.is_none() {
            return Default::default();
        }
        if self.cleared_reached() {
            return ("The console still has detections from before you cleared this list.".into(), "Show them");
        }
        match p.oldest.filter(|_| p.more).and_then(|o| chrono::Local.timestamp_millis_opt(o).single()) {
            Some(t) => (format!("Detections from the console back to {}.", t.format("%a %e %b, %H:%M").to_string().replace("  ", " ")), "Load older"),
            None => ("These are all the detections the console has for your alert rules.".into(), ""),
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
