//! Connection to the Protect console (runs on the tokio runtime). Logs in, loads cameras,
//! follows the events websocket, reconnects with backoff, and answers stream-URL, snapshot and
//! talkback requests from the UI.

use crate::app::tls::{pinned_config, PinState};
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{SinkExt, StreamExt};
use porchlight::core::address::clean_address;
use porchlight::core::model::{Camera, ProtectEvent};
use porchlight::core::protect;
use porchlight::core::rules::StreamQuality;
use porchlight::core::settings::AuthMode;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::Connector;

#[derive(Debug, Clone, PartialEq)]
pub enum ConnStatus {
    NotConfigured,
    Connecting { attempt: u32 },
    Connected { address: String, api: &'static str },
    Error(String),
}

#[derive(Debug, Clone)]
pub enum ToUi {
    Status(ConnStatus),
    Cameras(Vec<Camera>),
    Event(ProtectEvent),
    /// The connection was re-established: alerts that were open may have ended meanwhile.
    Resync,
    /// New certificate pins to save (host -> fingerprint).
    Pins(BTreeMap<String, String>),
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ConnConfig {
    pub addresses: Vec<String>,
    pub auth: AuthMode,
    pub api_key: String,
    pub username: String,
    pub password: String,
    pub pinned: BTreeMap<String, String>,
}

impl ConnConfig {
    pub fn is_complete(&self) -> bool {
        !self.addresses.iter().all(|a| a.trim().is_empty())
            && match self.auth {
                AuthMode::ApiKey => !self.api_key.is_empty(),
                AuthMode::Password => !self.username.is_empty() && !self.password.is_empty(),
            }
    }
}

#[derive(Clone)]
enum Auth {
    ApiKey(String),
    Private { csrf: String, cookie: String },
}

/// A live session on one console address.
#[derive(Clone)]
pub struct Session {
    pub host: String,
    http: reqwest::Client,
    auth: Auth,
    rtsps_port: u16,
    cameras: Vec<Camera>,
    last_update_id: String,
    /// Address that reached the video port last time (shared by clones of the session).
    video_host: Arc<Mutex<Option<String>>>,
    /// Pin store and a way to report new pins, for the video port's certificate.
    video_tls: Option<(Arc<Mutex<PinState>>, Arc<dyn Fn(ToUi) + Send + Sync>)>,
}

impl Session {
    /// TLS handshake on the video port with the same pinning as the API (trust on first use).
    /// For a self-signed console certificate the pinned certificate is written out and FFmpeg gets
    /// it as its only trusted CA, with the certificate's own name for the host check, so FFmpeg
    /// keeps checking too. Returns the extra spec appended to the stream URL ("" or "\u{2}ca\u{2}name").
    async fn check_video_cert(&self, tcp: tokio::net::TcpStream, host: &str) -> Result<String> {
        let (pins, report) = match &self.video_tls {
            Some((p, r)) => (p.clone(), Some(r.clone())),
            None => (Arc::new(Mutex::new(PinState::default())), None),
        };
        let before = pins.lock().unwrap().pinned.clone();
        let connector = tokio_rustls::TlsConnector::from(pinned_config(pins.clone()));
        let name = rustls::pki_types::ServerName::try_from(host.to_string()).map_err(|_| anyhow!("bad host name {host}"))?;
        let tls = tokio::time::timeout(std::time::Duration::from_secs(5), connector.connect(name, tcp)).await.map_err(|_| anyhow!("TLS handshake timed out"))??;
        let der = tls.get_ref().1.peer_certificates().and_then(|c| c.first()).map(|c| c.as_ref().to_vec()).ok_or_else(|| anyhow!("no certificate"))?;
        drop(tls);
        let after = pins.lock().unwrap().pinned.clone();
        if after != before {
            if let Some(r) = report {
                r(ToUi::Pins(after.into_iter().collect()));
            }
        }
        let (_, cert) = x509_parser::parse_x509_certificate(&der).map_err(|e| anyhow!("unreadable certificate: {e}"))?;
        if cert.subject() != cert.issuer() {
            return Ok(String::new()); // issued by a real CA: FFmpeg's normal checks apply
        }
        let mut names: Vec<String> = vec![];
        if let Ok(Some(san)) = cert.subject_alternative_name() {
            for n in &san.value.general_names {
                if let x509_parser::extensions::GeneralName::DNSName(d) = n {
                    names.push(d.to_string());
                }
            }
        }
        if let Some(cn) = cert.subject().iter_common_name().next().and_then(|c| c.as_str().ok()) {
            names.push(cn.to_string());
        }
        let vname = names.into_iter().find(|n| !n.contains('[') && !n.contains('*')).ok_or_else(|| anyhow!("the certificate names no host"))?;
        let dir = crate::app::sys::data_dir().join("certs");
        std::fs::create_dir_all(&dir)?;
        let path = dir.join(format!("{}.pem", crate::app::tls::fingerprint(&der)));
        if !path.exists() {
            use base64::Engine;
            let b64 = base64::engine::general_purpose::STANDARD.encode(&der);
            let body: Vec<&str> = b64.as_bytes().chunks(64).map(|c| std::str::from_utf8(c).unwrap()).collect();
            std::fs::write(&path, format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", body.join("\n")))?;
        }
        Ok(format!("\u{2}{}\u{2}{vname}", path.display()))
    }

    /// Protect hands out RTSPS URLs with the console's own LAN address. That is right at home, but
    /// over a VPN, or when the API address is a web proxy (Cloudflare and the like only pass HTTPS),
    /// one of them cannot reach port 7441. Try the address Protect gave, then the one we connected
    /// with, and keep the first that answers.
    async fn reachable_video_url(&self, url: &str) -> Result<String> {
        let (url_host, port) = protect::url_host_port(url).ok_or_else(|| anyhow!("odd stream URL from Protect"))?;
        let api_host = self.host.split(':').next().unwrap_or(&self.host).to_string();
        let mut cands: Vec<String> = vec![];
        if let Some(c) = self.video_host.lock().unwrap().clone() {
            cands.push(c);
        }
        for h in [url_host.clone(), api_host.clone()] {
            if !cands.contains(&h) {
                cands.push(h);
            }
        }
        let mut tls_err = None;
        for h in &cands {
            let tcp = match tokio::time::timeout(std::time::Duration::from_secs(3), tokio::net::TcpStream::connect((h.as_str(), port))).await {
                Ok(Ok(t)) => t,
                _ => {
                    log::info!("video port {port} not reachable at {h}");
                    continue;
                }
            };
            if !url.starts_with("rtsps:") {
                *self.video_host.lock().unwrap() = Some(h.clone());
                return Ok(protect::replace_host(url, h));
            }
            match self.check_video_cert(tcp, h).await {
                Ok(spec) => {
                    *self.video_host.lock().unwrap() = Some(h.clone());
                    return Ok(format!("{}{}", protect::replace_host(url, h), spec));
                }
                Err(e) => {
                    log::warn!("video certificate at {h}:{port}: {e:#}");
                    tls_err = Some(e);
                }
            }
        }
        if let Some(e) = tls_err {
            bail!("The console's video certificate was not accepted: {e:#}");
        }
        bail!("Can't reach the console's video port {port} (tried {}). Video needs the console's LAN or VPN address; a web proxy such as Cloudflare only passes the API.", cands.join(", "))
    }

    fn base(&self) -> String {
        format!("https://{}", self.host)
    }

    fn req(&self, method: reqwest::Method, path: &str) -> reqwest::RequestBuilder {
        let r = self.http.request(method, format!("{}{}", self.base(), path));
        match &self.auth {
            Auth::ApiKey(k) => r.header("X-API-KEY", k),
            Auth::Private { csrf, cookie } => r.header("X-CSRF-Token", csrf).header("Cookie", cookie),
        }
    }

    pub fn is_public(&self) -> bool {
        matches!(self.auth, Auth::ApiKey(_))
    }

    /// RTSPS URL for a camera; `high` picks the main stream, else the low-res substream.
    /// A video URL for `want`, or the nearest quality the camera offers. Returns the quality
    /// used, the URL, and every quality the camera has RTSPS on for (for the quality button).
    pub async fn stream_url(&self, camera: &str, want: StreamQuality) -> Result<StreamPick> {
        match &self.auth {
            Auth::ApiKey(_) => {
                let path = format!("/proxy/protect/integration/v1/cameras/{camera}/rtsps-stream");
                let existing = self.req(reqwest::Method::GET, &path).send().await?;
                if existing.status().is_success() {
                    let text = existing.text().await?;
                    let available = protect::public_qualities(&text);
                    for q in want.preference() {
                        if let Some(u) = protect::public_stream_url(&text, q.key()) {
                            let url = self.reachable_video_url(&u).await?;
                            return Ok(StreamPick { quality: q, url, available, camera: String::new(), asked: want });
                        }
                    }
                }
                // not active yet: ask Protect to create it, falling back through the qualities
                for q in want.preference() {
                    let resp = self.req(reqwest::Method::POST, &path).json(&serde_json::json!({ "qualities": [q.key()] })).send().await?;
                    let status = resp.status();
                    let text = resp.text().await.unwrap_or_default();
                    if status.is_success() {
                        if let Some(u) = protect::public_stream_url(&text, q.key()) {
                            let url = self.reachable_video_url(&u).await?;
                            return Ok(StreamPick { quality: q, url, available: vec![q], camera: String::new(), asked: want });
                        }
                    }
                    log::debug!("rtsps-stream {} for {camera}: {status} {text}", q.key());
                }
                bail!("Protect gave no RTSPS stream for this camera")
            }
            Auth::Private { .. } => {
                let cam = self.cameras.iter().find(|c| c.id == camera).ok_or_else(|| anyhow!("unknown camera"))?;
                let (quality, u) = protect::private_stream_url(cam, &self.host, self.rtsps_port, want).ok_or_else(|| anyhow!("RTSP is off for {}. Turn it on in Protect: camera > Settings > Advanced > RTSP.", cam.name))?;
                let url = self.reachable_video_url(&u).await?;
                Ok(StreamPick { quality, url, available: protect::private_qualities(cam), camera: String::new(), asked: want })
            }
        }
    }

    pub async fn snapshot(&self, camera: &str) -> Result<Vec<u8>> {
        let path = match &self.auth {
            Auth::ApiKey(_) => format!("/proxy/protect/integration/v1/cameras/{camera}/snapshot?highQuality=false"),
            Auth::Private { .. } => format!("/proxy/protect/api/cameras/{camera}/snapshot?ts={}&force=true&w=320", chrono::Utc::now().timestamp_millis()),
        };
        let r = self.req(reqwest::Method::GET, &path).timeout(Duration::from_secs(8)).send().await?;
        if !r.status().is_success() {
            bail!("snapshot: {}", r.status());
        }
        Ok(r.bytes().await?.to_vec())
    }

    /// Opens a talkback session (Integration API): where to send the audio and in which codec.
    pub async fn talkback(&self, camera: &str) -> Result<protect::TalkbackSession> {
        match &self.auth {
            Auth::ApiKey(_) => {
                let r = self.req(reqwest::Method::POST, &format!("/proxy/protect/integration/v1/cameras/{camera}/talkback-session")).send().await?;
                let status = r.status();
                let text = r.text().await?;
                if !status.is_success() {
                    bail!("talkback-session: {status} {text}");
                }
                protect::public_talkback(&text)
            }
            Auth::Private { .. } => {
                // newer firmware: Opus over RTP straight to the camera
                let r = self
                    .req(reqwest::Method::GET, &format!("/proxy/protect/api/tcp/talkback?camera={camera}&source=ucore"))
                    .send()
                    .await?;
                let status = r.status();
                let text = r.text().await?;
                if !status.is_success() {
                    bail!("talkback: {status} {text}");
                }
                let v: serde_json::Value = serde_json::from_str(&text)?;
                let url = v.get("audioRemoteTrackUrl").and_then(|u| u.as_str()).ok_or_else(|| anyhow!("talkback: no audioRemoteTrackUrl"))?;
                Ok(protect::TalkbackSession { url: url.to_string(), codec: "opus".into(), sampling_rate: 24000 })
            }
        }
    }

    /// Signs a console account in at the same address, with the same certificate check.
    pub async fn sign_in(&self, user: &str, pass: &str) -> Result<Session> {
        let pins = self.video_tls.as_ref().map(|t| t.0.clone()).unwrap_or_default();
        login_private(&self.host, http_client(pins)?, user, pass).await
    }

    /// Whether a signed-in account may use Protect.
    pub async fn check_access(&self) -> Result<()> {
        let r = self.req(reqwest::Method::GET, "/proxy/protect/api/bootstrap").send().await?;
        match r.status().as_u16() {
            200 => Ok(()),
            401 | 403 => bail!("the console account has no access to Protect"),
            s => bail!("the console answered HTTP {s}"),
        }
    }

    /// The camera's recording from `from` to `to` (ms) as an MP4, in full quality or the small one.
    /// (Private API; signed-in accounts only.)
    pub async fn recording(&self, camera: &str, from: i64, to: i64, small: bool) -> Result<reqwest::Response> {
        let path = format!("/proxy/protect/api/video/export?camera={camera}&start={from}&end={to}&channel={}", small as u8);
        let send = self.req(reqwest::Method::GET, &path).timeout(Duration::from_secs(600)).send();
        tokio::time::timeout(Duration::from_secs(40), send).await.map_err(|_| anyhow!("the console took too long"))?.map_err(|_| anyhow!("the console did not answer"))
    }

    /// The console's events, newest first. (Private API; signed-in accounts only.)
    pub async fn events(&self, (from, to): (i64, i64), offset: u32, limit: u32, kinds: &[&str]) -> Result<reqwest::Response> {
        let mut path = format!("/proxy/protect/api/events?start={from}&end={to}&limit={limit}&offset={offset}&orderDirection=DESC&withoutDescriptions=true");
        for k in kinds {
            path += &format!("&types={k}");
        }
        self.req(reqwest::Method::GET, &path).timeout(Duration::from_secs(40)).send().await.map_err(|_| anyhow!("the console did not answer"))
    }

    /// The cameras as the private API lists them.
    pub async fn private_cameras(&self) -> Result<reqwest::Response> {
        self.req(reqwest::Method::GET, "/proxy/protect/api/cameras").timeout(Duration::from_secs(20)).send().await.map_err(|_| anyhow!("the console did not answer"))
    }

    pub async fn event_picture(&self, id: &str) -> Result<reqwest::Response> {
        let path = format!("/proxy/protect/api/events/{id}/thumbnail");
        self.req(reqwest::Method::GET, &path).timeout(Duration::from_secs(20)).send().await.map_err(|_| anyhow!("the console did not answer"))
    }

    /// Link to open the camera in the Protect web app.
    pub fn web_url(&self, camera: &str) -> String {
        format!("{}/protect/devices/{}", self.base(), camera)
    }
}

/// Handle the UI keeps: send it a new config; read the current session for requests.
#[derive(Clone)]
pub struct Client {
    pub rt: Arc<tokio::runtime::Runtime>,
    config_tx: watch::Sender<ConnConfig>,
    pub session: Arc<Mutex<Option<Session>>>,
}

impl Client {
    pub fn start(rt: Arc<tokio::runtime::Runtime>, config: ConnConfig, to_ui: Arc<dyn Fn(ToUi) + Send + Sync>) -> Client {
        let (config_tx, config_rx) = watch::channel(config);
        let session = Arc::new(Mutex::new(None));
        let s2 = session.clone();
        rt.spawn(run(config_rx, to_ui, s2));
        Client { rt, config_tx, session }
    }

    pub fn reconfigure(&self, cfg: ConnConfig) {
        let _ = self.config_tx.send(cfg);
    }

    pub fn current(&self) -> Option<Session> {
        self.session.lock().unwrap().clone()
    }

    /// Runs `f` with the current session on the runtime; `done` gets the result on the runtime thread.
    pub fn with_session<F, Fut, T>(&self, f: F, done: impl FnOnce(Result<T>) + Send + 'static)
    where
        F: FnOnce(Session) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = Result<T>> + Send,
        T: Send + 'static,
    {
        let sess = self.current();
        self.rt.spawn(async move {
            let r = match sess {
                Some(s) => f(s).await,
                None => Err(anyhow!("not connected to the console")),
            };
            done(r);
        });
    }
}

/// A connection that lasted this long counts as good.
const HELD: Duration = Duration::from_secs(10);
/// How often the events connection is checked, and how long it may stay silent. (The console
/// answers every check, so silence means the connection is dead.)
const PING_EVERY: Duration = Duration::from_secs(15);
const SILENT_MAX: Duration = Duration::from_secs(45);

/// The console turned a sign-in down. Asking again at once is of no use, and too many tries lock
/// the account out for a while.
#[derive(Debug, Clone, PartialEq)]
pub enum SignIn {
    Refused,
    TooMany,
    TwoStep,
}

impl std::fmt::Display for SignIn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            SignIn::Refused => "the console refused the username or password",
            SignIn::TooMany => "too many sign-ins; the console wants a few minutes' rest",
            SignIn::TwoStep => "this account needs two-step verification; use a local account without it",
        })
    }
}

impl std::error::Error for SignIn {}

/// Wait after the `n`th sign-in in a row that was turned down: 1, 5, then 15 minutes. (The first
/// ones are short, as a console that just started may refuse a good password.)
pub fn sign_in_delay(why: &SignIn, n: u32) -> Duration {
    let min = match (why, n) {
        (SignIn::TooMany, 0 | 1) => 5,
        (_, 0 | 1) => 1,
        (_, 2) => 5,
        _ => 15,
    };
    Duration::from_secs(min * 60)
}

/// Wait before the next try: 1 s after a good connection, then 2, 4, 8, 16, at most 30 s.
fn retry_delay(attempt: u32) -> Duration {
    Duration::from_secs((1u64 << attempt.min(5)).min(30))
}

async fn run(mut cfg_rx: watch::Receiver<ConnConfig>, to_ui: Arc<dyn Fn(ToUi) + Send + Sync>, session: Arc<Mutex<Option<Session>>>) {
    let pins = Arc::new(Mutex::new(PinState::default()));
    loop {
        let cfg = cfg_rx.borrow_and_update().clone();
        *session.lock().unwrap() = None;
        if !cfg.is_complete() {
            to_ui(ToUi::Status(ConnStatus::NotConfigured));
            if cfg_rx.changed().await.is_err() {
                return;
            }
            continue;
        }
        {
            let mut p = pins.lock().unwrap();
            p.pinned = cfg.pinned.clone().into_iter().map(|(k, v)| (k.split(':').next().unwrap_or(&k).to_string(), v)).collect();
        }
        let mut attempt = 0u32;
        let mut refused = 0u32;
        let mut had_session = false;
        let mut opened: Option<tokio::time::Instant> = None;
        'conn: loop {
            attempt += 1;
            to_ui(ToUi::Status(ConnStatus::Connecting { attempt }));
            let mut last_err = anyhow!("no address");
            for addr in cfg.addresses.iter().map(|a| a.trim()).filter(|a| !a.is_empty()) {
                let addr = clean_address(addr);
                let before: HashMap<String, String> = pins.lock().unwrap().pinned.clone();
                let r = tokio::select! {
                    r = connect_once(&addr, &cfg, pins.clone(), &to_ui, &session, &mut had_session, &mut opened) => r,
                    _ = cfg_rx.changed() => { break 'conn; }
                };
                let after = pins.lock().unwrap().pinned.clone();
                if after != before {
                    to_ui(ToUi::Pins(after.into_iter().collect()));
                }
                *session.lock().unwrap() = None;
                // a connection that held: the next tries start quickly again
                if opened.take().map(|t| t.elapsed() >= HELD).unwrap_or(false) {
                    attempt = 0;
                    refused = 0;
                }
                match r {
                    Ok(()) => {
                        last_err = anyhow!("connection closed");
                    }
                    Err(e) => {
                        log::warn!("{addr}: {e:#}");
                        last_err = e;
                        if last_err.is::<SignIn>() {
                            break; // the other address is the same console
                        }
                    }
                }
            }
            let mut delay = retry_delay(attempt);
            let mut text = format!("{last_err:#}");
            if let Some(why) = last_err.downcast_ref::<SignIn>() {
                refused += 1;
                delay = sign_in_delay(why, refused);
                text += &format!(". Next try in {} min", delay.as_secs() / 60);
            }
            to_ui(ToUi::Status(ConnStatus::Error(text)));
            tokio::select! {
                _ = tokio::time::sleep(delay) => {}
                _ = cfg_rx.changed() => { break 'conn; }
            }
        }
    }
}

fn http_client(pins: Arc<Mutex<PinState>>) -> Result<reqwest::Client> {
    let tls = pinned_config(pins);
    Ok(reqwest::Client::builder()
        .use_preconfigured_tls((*tls).clone())
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(20))
        .build()?)
}

async fn connect_once(
    addr: &str,
    cfg: &ConnConfig,
    pins: Arc<Mutex<PinState>>,
    to_ui: &Arc<dyn Fn(ToUi) + Send + Sync>,
    session: &Arc<Mutex<Option<Session>>>,
    had_session: &mut bool,
    opened: &mut Option<tokio::time::Instant>,
) -> Result<()> {
    let http = http_client(pins.clone())?;
    let mut sess = match cfg.auth {
        AuthMode::ApiKey => {
            let s = Session { host: addr.into(), http, auth: Auth::ApiKey(cfg.api_key.clone()), rtsps_port: 7441, cameras: vec![], last_update_id: String::new(), video_host: Default::default(), video_tls: None };
            let info = s.req(reqwest::Method::GET, "/proxy/protect/integration/v1/meta/info").send().await.context("cannot reach the console")?;
            match info.status().as_u16() {
                200 => {}
                401 | 403 => bail!("the API key was refused ({}). Create one in Protect: Settings > Control Plane > Integrations.", info.status()),
                404 => bail!("this console has no Protect Integration API (404). Update Protect, or use a username and password."),
                s => bail!("meta/info: HTTP {s}"),
            }
            let v: serde_json::Value = info.json().await.unwrap_or_default();
            log::info!("{addr}: Protect {}", v.get("applicationVersion").and_then(|x| x.as_str()).unwrap_or("?"));
            s
        }
        AuthMode::Password => login_private(addr, http, &cfg.username, &cfg.password).await?,
    };
    sess.video_tls = Some((pins.clone(), to_ui.clone()));
    load_cameras(&mut sess).await?;
    // first the session: the UI asks for video as soon as it has the cameras
    *session.lock().unwrap() = Some(sess.clone());
    to_ui(ToUi::Cameras(sess.cameras.clone()));
    if *had_session {
        to_ui(ToUi::Resync);
    }
    *had_session = true;
    to_ui(ToUi::Status(ConnStatus::Connected { address: addr.to_string(), api: if sess.is_public() { "Integration API" } else { "private API" } }));
    let pins_now: BTreeMap<String, String> = pins.lock().unwrap().pinned.clone().into_iter().collect();
    to_ui(ToUi::Pins(pins_now));
    follow_events(&mut sess, pins, to_ui, session, opened).await
}

async fn login_private(addr: &str, http: reqwest::Client, user: &str, pass: &str) -> Result<Session> {
    let base = format!("https://{addr}");
    let first = http.get(&base).send().await.context("cannot reach the console")?;
    let mut csrf = first.headers().get("x-csrf-token").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
    let mut req = http.post(format!("{base}/api/auth/login")).json(&serde_json::json!({"username": user, "password": pass, "rememberMe": true, "token": ""}));
    if !csrf.is_empty() {
        req = req.header("X-CSRF-Token", &csrf);
    }
    let r = req.send().await?;
    if r.status().as_u16() == 401 || r.status().as_u16() == 403 {
        return Err(SignIn::Refused.into());
    }
    match r.status().as_u16() {
        429 => return Err(SignIn::TooMany.into()),
        499 => return Err(SignIn::TwoStep.into()),
        _ => {}
    }
    if !r.status().is_success() {
        bail!("login: HTTP {}", r.status());
    }
    if let Some(t) = r.headers().get("x-updated-csrf-token").or_else(|| r.headers().get("x-csrf-token")).and_then(|v| v.to_str().ok()) {
        csrf = t.to_string();
    }
    let cookie = r
        .headers()
        .get_all("set-cookie")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .find(|c| c.starts_with("TOKEN=") || c.starts_with("UOS_TOKEN="))
        .map(|c| c.split(';').next().unwrap_or("").to_string())
        .ok_or_else(|| anyhow!("login gave no session cookie"))?;
    Ok(Session { host: addr.into(), http, auth: Auth::Private { csrf, cookie }, rtsps_port: 7441, cameras: vec![], last_update_id: String::new(), video_host: Default::default(), video_tls: None })
}

async fn load_cameras(sess: &mut Session) -> Result<()> {
    match sess.auth {
        Auth::ApiKey(_) => {
            let r = sess.req(reqwest::Method::GET, "/proxy/protect/integration/v1/cameras").send().await?;
            if !r.status().is_success() {
                bail!("cameras: HTTP {}", r.status());
            }
            sess.cameras = protect::public_cameras(&r.text().await?)?;
        }
        Auth::Private { .. } => {
            let r = sess.req(reqwest::Method::GET, "/proxy/protect/api/bootstrap").send().await?;
            if !r.status().is_success() {
                bail!("bootstrap: HTTP {}", r.status());
            }
            let b = protect::private_bootstrap(&r.text().await?)?;
            sess.cameras = b.cameras;
            sess.rtsps_port = b.rtsps_port;
            sess.last_update_id = b.last_update_id;
        }
    }
    log::info!("{} cameras", sess.cameras.len());
    Ok(())
}

async fn follow_events(
    sess: &mut Session,
    pins: Arc<Mutex<PinState>>,
    to_ui: &Arc<dyn Fn(ToUi) + Send + Sync>,
    session: &Arc<Mutex<Option<Session>>>,
    opened: &mut Option<tokio::time::Instant>,
) -> Result<()> {
    let (url, public) = match &sess.auth {
        Auth::ApiKey(_) => (format!("wss://{}/proxy/protect/integration/v1/subscribe/events", sess.host), true),
        Auth::Private { .. } => (format!("wss://{}/proxy/protect/ws/updates?lastUpdateId={}", sess.host, sess.last_update_id), false),
    };
    let mut req = url.into_client_request()?;
    match &sess.auth {
        Auth::ApiKey(k) => {
            req.headers_mut().insert("X-API-KEY", HeaderValue::from_str(k)?);
        }
        Auth::Private { csrf, cookie } => {
            req.headers_mut().insert("Cookie", HeaderValue::from_str(cookie)?);
            req.headers_mut().insert("X-CSRF-Token", HeaderValue::from_str(csrf)?);
        }
    }
    let connector = Connector::Rustls(pinned_config(pins));
    let (ws, _) = tokio::time::timeout(Duration::from_secs(10), tokio_tungstenite::connect_async_tls_with_config(req, None, false, Some(connector)))
        .await
        .context("events websocket timed out")??;
    log::info!("events websocket open ({})", if public { "integration" } else { "private" });
    *opened = Some(tokio::time::Instant::now());
    let (mut tx, mut rx) = ws.split();
    let mut ping = tokio::time::interval(PING_EVERY);
    ping.tick().await;
    let mut cams_refresh = tokio::time::interval(Duration::from_secs(300));
    cams_refresh.tick().await;
    let mut last_rx = tokio::time::Instant::now();
    loop {
        tokio::select! {
            msg = rx.next() => {
                let Some(msg) = msg else { return Ok(()) };
                let msg = msg?;
                last_rx = tokio::time::Instant::now();
                match msg {
                    Message::Text(t) if public => {
                        if let Some(ev) = protect::public_event(&t) { to_ui(ToUi::Event(ev)); }
                    }
                    Message::Binary(b) if !public => {
                        match protect::private_packet(&b) {
                            Ok((a, d)) => {
                                if let Some(id) = &a.new_update_id { sess.last_update_id = id.clone(); }
                                if let Some(ev) = protect::private_event(&a, &d) { to_ui(ToUi::Event(ev)); }
                            }
                            Err(e) => log::debug!("bad packet: {e}"),
                        }
                    }
                    Message::Close(f) => { log::info!("websocket closed: {f:?}"); return Ok(()); }
                    _ => {}
                }
            }
            _ = ping.tick() => {
                if last_rx.elapsed() > SILENT_MAX {
                    bail!("the console stopped answering");
                }
                tx.send(Message::Ping(Vec::new().into())).await?;
            }
            _ = cams_refresh.tick() => {
                let mut s2 = sess.clone();
                if load_cameras(&mut s2).await.is_ok() {
                    sess.cameras = s2.cameras;
                    *session.lock().unwrap() = Some(sess.clone());
                    to_ui(ToUi::Cameras(sess.cameras.clone()));
                }
            }
        }
    }
}


/// What `stream_url` picked.
#[derive(Debug, Clone)]
pub struct StreamPick {
    pub quality: StreamQuality,
    pub url: String,
    pub available: Vec<StreamQuality>,
    /// Filled in by the app (for its URL cache): the camera and the quality asked for.
    pub camera: String,
    pub asked: StreamQuality,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn retry_delays() {
        assert_eq!([0, 1, 2, 3, 4, 5, 9].map(|a| retry_delay(a).as_secs()), [1, 2, 4, 8, 16, 30, 30]);
        let min = |why, n| sign_in_delay(&why, n).as_secs() / 60;
        assert_eq!([1, 2, 3, 9].map(|n| min(SignIn::Refused, n)), [1, 5, 15, 15]);
        assert_eq!([1, 2, 3].map(|n| min(SignIn::TooMany, n)), [5, 5, 15]);
    }
}
