//! Recordings of past alerts. The Integration API has none, so they come from the interface the
//! Protect web app uses, which wants a local account instead of the API key. The clip goes into
//! memory (`ClipData`); nothing is written to disk unless the user saves it.

use crate::app::client::{sign_in_delay, Client, Session, SignIn};
use crate::app::ui_queue::{post, Cmd};
use anyhow::{anyhow, bail, Result};
use futures_util::StreamExt;
use porchlight::core::clip::{looks_like_mp4, ClipData};
use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
use std::sync::{Arc, Weak};
use crate::app::past::{saved_picture, small_pixels, PastPage, Pic, PICTURE_W};
use porchlight::core::{past, protect, rules::Rule, thumbs::shrink};
use std::time::Duration;

/// What became of the small version of a clip: still coming,
const PENDING: u8 = 0;
/// it plays,
const PLAYS: u8 = 1;
/// there is none,
const FAILED: u8 = 2;
/// still coming, and the full one began to arrive,
const FULL_WAITS: u8 = 3;
/// or the full one was here first.
const NOT_NEEDED: u8 = 4;

/// The console account for recordings, signed in when first needed. A clone shares the sign-in.
#[derive(Clone, Default)]
pub struct Recordings {
    username: String,
    password: String,
    /// Counted, to tell a newer sign-in from the one that ran out.
    session: Arc<tokio::sync::Mutex<(u64, Option<Session>)>>,
    turned_down: Arc<std::sync::Mutex<Option<TurnedDown>>>,
}

/// The console refused the account: why, how often in a row, and until when not to ask again.
struct TurnedDown {
    why: SignIn,
    times: u32,
    until: std::time::Instant,
}

impl Recordings {
    pub fn new(username: &str, password: &str) -> Recordings {
        Recordings { username: username.into(), password: password.into(), session: Default::default(), turned_down: Default::default() }
    }

    pub fn is_set(&self) -> bool {
        !self.username.is_empty() && !self.password.is_empty()
    }

    /// A signed-in session on the console Porchlight is connected to, and its number. `stale`: the
    /// number of one that ran out.
    async fn sign_in(&self, main: &Session, stale: Option<u64>) -> Result<(u64, Session)> {
        if !main.is_public() {
            return Ok((0, main.clone()));
        }
        let mut kept = self.session.lock().await;
        let n = kept.0;
        if let Some(s) = kept.1.as_ref().filter(|s| stale != Some(n) && s.host == main.host) {
            return Ok((n, s.clone()));
        }
        if let Some(t) = self.turned_down.lock().unwrap().as_ref().filter(|t| std::time::Instant::now() < t.until) {
            return Err(t.why.clone().into());
        }
        *kept = (n + 1, None);
        let r = main.sign_in(&self.username, &self.password).await;
        {
            let mut down = self.turned_down.lock().unwrap();
            match r.as_ref().map_err(|e| e.downcast_ref::<SignIn>()) {
                Ok(_) => *down = None,
                Err(Some(why)) => {
                    let times = down.as_ref().map(|t| t.times).unwrap_or(0) + 1;
                    *down = Some(TurnedDown { why: why.clone(), times, until: std::time::Instant::now() + sign_in_delay(why, times) });
                }
                Err(None) => {}
            }
        }
        let s = r?;
        kept.1 = Some(s.clone());
        Ok((n + 1, s))
    }

    /// Asks with the kept sign-in, and once more with a new one when it ran out.
    async fn ask<F, Fut>(&self, main: &Session, f: F) -> Result<reqwest::Response>
    where
        F: Fn(Session) -> Fut,
        Fut: std::future::Future<Output = Result<reqwest::Response>>,
    {
        let (n, s) = self.sign_in(main, None).await?;
        let r = f(s).await?;
        if r.status().as_u16() == 401 && main.is_public() {
            return f(self.sign_in(main, Some(n)).await?.1).await;
        }
        Ok(r)
    }

    /// Lists past detections the rules are about, newest first: a hundred or a few more (`all`: as
    /// many as a thousand events hold).
    pub fn past(&self, client: &Client, run: u64, span: (i64, i64), all: bool, kinds: Vec<&'static str>, rules: Vec<Rule>) {
        let me = self.clone();
        client.with_session(
            move |main| async move { me.list(main, span, all, kinds, rules).await },
            move |r| {
                if let Err(e) = &r {
                    log::warn!("past detections: {e:#}");
                }
                post(Cmd::Past { run, result: r.map_err(|e| format!("{e:#}")) });
            },
        );
    }

    async fn list(&self, main: Session, span: (i64, i64), all: bool, kinds: Vec<&'static str>, rules: Vec<Rule>) -> Result<PastPage> {
        use chrono::{Datelike, TimeZone, Timelike};
        const PAGE: u32 = 100;
        let mut page = PastPage { events: vec![], more: true, oldest: None, begins: Default::default() };
        let mut offset = 0;
        let mut seen = std::collections::HashSet::new();
        let mut looked_at = 0;
        for _ in 0..10 {
            let kinds = &kinds;
            let r = self.ask(&main, |s| async move { s.events(span, offset, PAGE, kinds).await }).await?;
            match r.status().as_u16() {
                200 => {}
                401 | 403 => bail!("the console account may not see them"),
                s => bail!("the console answered HTTP {s}"),
            }
            let body = r.bytes().await.map_err(|_| anyhow!("the connection broke off"))?;
            let got = protect::private_events(&body).map_err(|_| anyhow!("the console's answer was not understood"))?;
            let n = got.len();
            looked_at += n;
            offset += n as u32;
            let mut news = false;
            for e in got {
                if !seen.insert(e.id.clone()) {
                    continue;
                }
                news = true;
                let Some(t) = e.start_ms.and_then(|t| chrono::Local.timestamp_millis_opt(t).single()) else { continue };
                page.oldest = Some(page.oldest.unwrap_or(i64::MAX).min(t.timestamp_millis()));
                page.events.extend(past::wanted(&rules, e, t.weekday().num_days_from_monday() as u8, (t.hour() * 60 + t.minute()) as u16));
            }
            // (no news: it sent the same page again)
            page.more = n >= PAGE as usize && news;
            if !page.more || (!all && page.events.len() >= PAGE as usize) {
                break;
            }
        }
        // (without it, none are let go)
        match self.ask(&main, |s| async move { s.private_cameras().await }).await {
            Ok(r) if r.status().is_success() => page.begins = protect::recordings_begin(&r.bytes().await.unwrap_or_default()).unwrap_or_default(),
            _ => {}
        }
        log::info!("past detections: {} of {looked_at}, older ones: {}", page.events.len(), page.more);
        Ok(page)
    }

    /// The console's picture of a detection, made small. There may be none. Kept in a file.
    pub fn picture(&self, client: &Client, id: String) {
        let (me, id2) = (self.clone(), id.clone());
        let Some(path) = saved_picture(&id) else { return post(Cmd::PastPicture { pic: Pic::Event(id), pixels: None }) };
        // the file does not need the console
        if let Ok(b) = std::fs::read(&path) {
            client.rt.spawn_blocking(move || post(Cmd::PastPicture { pic: Pic::Event(id), pixels: small_pixels(&b) }));
            return;
        }
        client.with_session(
            move |main| async move {
                let bytes = me.get_picture(&main, &id2, &path).await?;
                small_pixels(&bytes).ok_or_else(|| anyhow!("not a picture"))
            },
            move |r| post(Cmd::PastPicture { pic: Pic::Event(id), pixels: r.ok() }),
        );
    }

    async fn get_picture(&self, main: &Session, id: &str, path: &std::path::Path) -> Result<Vec<u8>> {
        let r = self.ask(main, |s| async move { s.event_picture(id).await }).await?;
        if !r.status().is_success() {
            bail!("HTTP {}", r.status());
        }
        let small = shrink(&r.bytes().await?, PICTURE_W).ok_or_else(|| anyhow!("not a picture"))?;
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, &small);
        Ok(small)
    }

    /// Gets the pictures that have no file yet, one after the other, for when they are looked at.
    pub fn keep_pictures(&self, client: &Client, ids: Vec<String>) {
        let me = self.clone();
        client.with_session(
            move |main| async move {
                let mut failed = 0;
                for id in ids {
                    let Some(path) = saved_picture(&id).filter(|p| !p.exists()) else { continue };
                    // (some have none; many in a row: the console has other worries)
                    failed = if me.get_picture(&main, &id, &path).await.is_ok() { 0 } else { failed + 1 };
                    if failed > 10 {
                        break;
                    }
                }
                Ok(())
            },
            |_: Result<()>| {},
        );
    }

    /// Tries the account, for Settings.
    pub fn check(&self, client: &Client) {
        let me = self.clone();
        client.with_session(
            |main| async move { me.check_now(&main).await },
            |r| post(Cmd::RecordingsChecked(r.map_err(|e| format!("{e:#}")))),
        );
    }

    async fn check_now(&self, main: &Session) -> Result<()> {
        self.sign_in(main, None).await?.1.check_access().await
    }

    /// Fetches a clip into `data`. ClipReady when it can start playing, ClipFailed when it (or the
    /// rest of it) cannot be had. Stops when nobody holds `data` any more.
    ///
    /// Consoles put the index of the video last, so nothing plays before all of it is here. They
    /// also have a small version of a thirtieth of the size: that one plays until then.
    pub fn fetch(&self, client: &Client, view: u64, camera: &str, from: i64, to: i64, data: &Arc<ClipData>) {
        let (me, camera, data) = (self.clone(), camera.to_string(), Arc::downgrade(data));
        let d2 = data.clone();
        let small = Arc::new(AtomicU8::new(PENDING));
        let s2 = small.clone();
        client.with_session(
            move |main| async move {
                let started = tokio::sync::Notify::new();
                let quick = async {
                    let r = tokio::time::timeout(Duration::from_secs(60), me.small(&main, &camera, from, to, &data)).await;
                    let got = match r {
                        Ok(Ok(Some(d))) => Some(d),
                        Ok(Ok(None)) => None,
                        Ok(Err(e)) => {
                            log::info!("small recording: {e:#}");
                            None
                        }
                        Err(_) => None,
                    };
                    let late = small.load(SeqCst) == NOT_NEEDED;
                    match got {
                        Some(d) if !late => {
                            small.store(PLAYS, SeqCst);
                            post(Cmd::ClipReady { view, small: Some(Arc::new(d)) });
                        }
                        Some(_) => {}
                        None if small.swap(FAILED, SeqCst) == FULL_WAITS => post(Cmd::ClipReady { view, small: None }),
                        None => {}
                    }
                    started.notify_one();
                };
                let full = async {
                    // the small one first, unless it is slow to come
                    let _ = tokio::time::timeout(Duration::from_secs(1), started.notified()).await;
                    let r = me.run(&main, view, &camera, from, to, &data, &small).await;
                    if let Some(d) = data.upgrade() {
                        d.finish(r.as_ref().err().map(|e| format!("{e:#}")));
                    }
                    if r.is_ok() && matches!(small.load(SeqCst), PLAYS | FULL_WAITS) {
                        small.store(if small.load(SeqCst) == PLAYS { PLAYS } else { NOT_NEEDED }, SeqCst);
                        post(Cmd::ClipReady { view, small: None });
                    }
                    r
                };
                tokio::join!(quick, full).1
            },
            move |r| {
                let error = r.err().map(|e| format!("{e:#}"));
                if let Some(d) = d2.upgrade() {
                    d.finish(error.clone());
                }
                if let Some(error) = error {
                    log::warn!("recording: {error}");
                    let small = s2.load(SeqCst);
                    let part = small == PLAYS || (small != FULL_WAITS && d2.upgrade().map(|d| d.progress().len > 0).unwrap_or(false));
                    post(Cmd::ClipFailed { view, error, part });
                }
            },
        );
    }

    /// The whole small version, or None when the window closed meanwhile.
    async fn small(&self, main: &Session, camera: &str, from: i64, to: i64, full: &Weak<ClipData>) -> Result<Option<ClipData>> {
        let started = std::time::Instant::now();
        let r = self.ask(main, |s| async move { s.recording(camera, from, to, true).await }).await?;
        if r.status().as_u16() != 200 {
            bail!("HTTP {}", r.status().as_u16());
        }
        let d = ClipData::default();
        let mut body = r.bytes_stream();
        let mut n = 0;
        while let Some(chunk) = body.next().await {
            let chunk = chunk.map_err(|_| anyhow!("the connection broke off"))?;
            if full.upgrade().is_none() {
                return Ok(None);
            }
            n += chunk.len();
            d.push(&chunk);
        }
        let mut start = [0u8; 8];
        if n < 8 || d.read(0, &mut start, &|| false) != Some(8) || !looks_like_mp4(&start) {
            bail!("no video");
        }
        d.finish(None);
        log::info!("small recording: {} KB in {:.1} s", n / 1024, started.elapsed().as_secs_f32());
        Ok(Some(d))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(&self, main: &Session, view: u64, camera: &str, from: i64, to: i64, data: &Weak<ClipData>, small: &AtomicU8) -> Result<()> {
        let started = std::time::Instant::now();
        let r = self.ask(main, |s| async move { s.recording(camera, from, to, false).await }).await?;
        match r.status().as_u16() {
            200 => {}
            401 | 403 => bail!("the console account may not play recordings"),
            s => bail!("the console gave no recording (HTTP {s})"),
        }
        let r_len = r.content_length();
        if let Some(d) = data.upgrade() {
            d.set_total(r_len);
        }
        let mut body = r.bytes_stream();
        let mut start: Option<Vec<u8>> = Some(vec![]);
        let mut n = 0u64;
        let (mut first, mut layout) = (0.0, "");
        let sized = r_len.is_some();
        loop {
            let chunk = tokio::time::timeout(Duration::from_secs(30), body.next()).await.map_err(|_| anyhow!("the console stopped sending the recording"))?;
            let Some(chunk) = chunk else { break };
            let chunk = chunk.map_err(|_| anyhow!("the connection broke off"))?;
            let Some(d) = data.upgrade() else { return Ok(()) };
            n += chunk.len() as u64;
            if let Some(s) = &mut start {
                s.extend_from_slice(&chunk);
                if s.len() < 8 {
                    continue;
                }
                if !looks_like_mp4(s) {
                    bail!("the console sent no video");
                }
                d.push(s);
                start = None;
                first = started.elapsed().as_secs_f32();
                // no small one: play it as it comes
                if small.compare_exchange(PENDING, FULL_WAITS, SeqCst, SeqCst) == Err(FAILED) {
                    post(Cmd::ClipReady { view, small: None });
                }
            } else if !d.push(&chunk) {
                bail!("the recording is too long");
            }
            layout = d.layout();
        }
        if start.is_some() {
            bail!("there is no recording of that time");
        }
        log::info!("recording: {} KB in {:.1} s for {} s of video; began after {first:.1} s, {layout}, length {}", n / 1024, started.elapsed().as_secs_f32(), (to - from) / 1000, if sized { "known" } else { "not known" });
        Ok(())
    }
}
