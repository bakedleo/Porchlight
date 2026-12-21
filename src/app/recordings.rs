//! Recordings of past alerts. The Integration API has none, so they come from the interface the
//! Protect web app uses, which wants a local account instead of the API key. The clip goes into
//! memory (`ClipData`); nothing is written to disk unless the user saves it.

use crate::app::client::{Client, Session};
use crate::app::ui_queue::{post, Cmd};
use anyhow::{anyhow, bail, Result};
use futures_util::StreamExt;
use porchlight::core::clip::{looks_like_mp4, ClipData};
use std::sync::{Arc, Weak};
use std::time::Duration;

/// The console account for recordings, signed in when first needed. A clone shares the sign-in.
#[derive(Clone, Default)]
pub struct Recordings {
    username: String,
    password: String,
    session: Arc<tokio::sync::Mutex<Option<Session>>>,
}

impl Recordings {
    pub fn new(username: &str, password: &str) -> Recordings {
        Recordings { username: username.into(), password: password.into(), session: Default::default() }
    }

    pub fn is_set(&self) -> bool {
        !self.username.is_empty() && !self.password.is_empty()
    }

    /// A signed-in session on the console Porchlight is connected to. `fresh`: not the kept one.
    async fn sign_in(&self, main: &Session, fresh: bool) -> Result<Session> {
        if !main.is_public() {
            return Ok(main.clone());
        }
        let mut kept = self.session.lock().await;
        if let Some(s) = kept.as_ref().filter(|s| !fresh && s.host == main.host) {
            return Ok(s.clone());
        }
        *kept = None;
        let s = main.sign_in(&self.username, &self.password).await?;
        *kept = Some(s.clone());
        Ok(s)
    }

    /// Tries the account, for Settings.
    pub fn check(&self, client: &Client) {
        let me = self.clone();
        client.with_session(
            |main| async move { me.sign_in(&main, true).await?.check_access().await },
            |r| post(Cmd::RecordingsChecked(r.map_err(|e| format!("{e:#}")))),
        );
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
        let mut r = self.sign_in(&main, false).await?.recording(camera, from, to).await?;
        if r.status().as_u16() == 401 && main.is_public() {
            // the sign-in ran out
            r = self.sign_in(&main, true).await?.recording(camera, from, to).await?;
        }
        match r.status().as_u16() {
            200 => {}
            401 | 403 => bail!("the console account may not play recordings"),
            s => bail!("the console gave no recording (HTTP {s})"),
        }
        if let Some(d) = data.upgrade() {
            d.set_total(r.content_length());
        }
        let mut body = r.bytes_stream();
        let mut start: Option<Vec<u8>> = Some(vec![]);
        let mut n = 0u64;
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
                post(Cmd::ClipReady { view });
            } else if !d.push(&chunk) {
                bail!("the recording is too long");
            }
        }
        if start.is_some() {
            bail!("there is no recording of that time");
        }
        log::info!("recording: {} KB in {:.1} s", n / 1024, started.elapsed().as_secs_f32());
        Ok(())
    }
}
