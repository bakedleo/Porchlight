//! Recordings of past alerts. The Integration API has none, so they come from the interface the
//! Protect web app uses, which wants a local account instead of the API key. The clip goes into
//! memory (`ClipData`); nothing is written to disk unless the user saves it.

use crate::app::client::{Client, Session};
use crate::app::ui_queue::{post, Cmd};
use anyhow::{anyhow, bail, Result};
use futures_util::StreamExt;
use porchlight::core::clip::{looks_like_mp4, ClipData};
use std::sync::{Arc, Weak};
use crate::app::past::{small_pixels, PastPage, Pic};
use porchlight::core::{past, protect, rules::Rule};
use std::time::Duration;

/// The console account for recordings, signed in when first needed. A clone shares the sign-in.
#[derive(Clone, Default)]
pub struct Recordings {
    username: String,
    password: String,
    /// Counted, to tell a newer sign-in from the one that ran out.
    session: Arc<tokio::sync::Mutex<(u64, Option<Session>)>>,
}

impl Recordings {
    pub fn new(username: &str, password: &str) -> Recordings {
        Recordings { username: username.into(), password: password.into(), session: Default::default() }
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
        *kept = (n + 1, None);
        let s = main.sign_in(&self.username, &self.password).await?;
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

    /// Lists past detections the rules are about, from `offset` on: about a hundred at a time.
    pub fn past(&self, client: &Client, run: u64, span: (i64, i64), offset: u32, kinds: Vec<&'static str>, rules: Vec<Rule>) {
        let me = self.clone();
        client.with_session(
            move |main| async move { me.list(main, span, offset, kinds, rules).await },
            move |r| {
                if let Err(e) = &r {
                    log::warn!("past detections: {e:#}");
                }
                post(Cmd::Past { run, result: r.map_err(|e| format!("{e:#}")) });
            },
        );
    }

    async fn list(&self, main: Session, span: (i64, i64), mut offset: u32, kinds: Vec<&'static str>, rules: Vec<Rule>) -> Result<PastPage> {
        use chrono::{Datelike, TimeZone, Timelike};
        const PAGE: u32 = 100;
        let mut page = PastPage { events: vec![], offset, more: true, oldest: None };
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
            if !page.more || page.events.len() >= PAGE as usize {
                break;
            }
        }
        page.offset = offset;
        log::info!("past detections: {} of {looked_at}, older ones: {}", page.events.len(), page.more);
        Ok(page)
    }

    /// The console's picture of a detection, made small. There may be none.
    pub fn picture(&self, client: &Client, id: String) {
        let (me, id2) = (self.clone(), id.clone());
        client.with_session(
            move |main| async move {
                if !id2.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
                    bail!("odd id");
                }
                let id = &id2;
                let r = me.ask(&main, |s| async move { s.event_picture(id).await }).await?;
                if !r.status().is_success() {
                    bail!("HTTP {}", r.status());
                }
                let bytes = r.bytes().await?;
                small_pixels(&bytes).ok_or_else(|| anyhow!("not a picture"))
            },
            move |r| post(Cmd::PastPicture { pic: Pic::Event(id), pixels: r.ok() }),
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
    pub fn fetch(&self, client: &Client, view: u64, camera: &str, from: i64, to: i64, data: &Arc<ClipData>) {
        let (me, camera, data) = (self.clone(), camera.to_string(), Arc::downgrade(data));
        let d2 = data.clone();
        client.with_session(
            move |main| async move { me.run(main, view, &camera, from, to, data).await },
            move |r| {
                let error = r.err().map(|e| format!("{e:#}"));
                if let Some(d) = d2.upgrade() {
                    d.finish(error.clone());
                }
                if let Some(error) = error {
                    log::warn!("recording: {error}");
                    let part = d2.upgrade().map(|d| d.progress().len > 0).unwrap_or(false);
                    post(Cmd::ClipFailed { view, error, part });
                }
            },
        );
    }

    async fn run(&self, main: Session, view: u64, camera: &str, from: i64, to: i64, data: Weak<ClipData>) -> Result<()> {
        let started = std::time::Instant::now();
        let r = self.ask(&main, |s| async move { s.recording(camera, from, to).await }).await?;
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
                post(Cmd::ClipReady { view });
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
