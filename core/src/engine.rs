//! The engine: everything that talks to TIDAL or the sound card, off the UI thread.
//!
//! A front end starts one [`Engine`], sends it [`Command`]s and gets [`Event`]s back
//! through an [`EventSink`]. Both are plain data, so any UI toolkit (or an FFI layer) can
//! drive it without knowing about tokio. Inside, one thread runs a tokio runtime for the
//! network, and one owns the audio output.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::Duration;

use tidality_player::{Manifest, Playback, Source};
use tokio::sync::{RwLock, Semaphore, mpsc};

use crate::catalog::{Container, SearchResults, TrackItem};
use crate::settings::Settings;
use crate::{Credentials, LoginKind, Quality, Session};

const CREDENTIALS_FILE: &str = "credentials.json";
const SESSION_FILE: &str = "session.json";
/// Session files the Phase 0 spike wrote, read once if there is no `session.json`.
const OLD_SESSION_FILES: [&str; 2] = ["session-pkce.json", "session-device.json"];
/// Results per kind in one search.
const SEARCH_LIMIT: u32 = 50;
/// Requests to TIDAL in flight at once. Anything more waits its turn.
const MAX_REQUESTS: usize = 2;
/// How often the audio thread looks at a playing track when nothing else happens.
const AUDIO_TICK: Duration = Duration::from_millis(250);

/// Something the front end asks for.
#[derive(Debug, Clone)]
pub enum Command {
    /// Writes the client credentials that the tidlers library carries to the config
    /// folder, after the user agreed to. Answers [`Event::NeedsCredentials`].
    UseTidlersCredentials,
    /// Starts a PKCE login (needed for Hi-Res). Answered by [`Event::BrowserLogin`].
    LoginWithBrowser,
    /// Finishes a PKCE login with the address the browser ended on.
    FinishBrowserLogin(String),
    /// Starts a device-code login. Answered by [`Event::DeviceLogin`], then
    /// [`Event::LoggedIn`] once the user approves it.
    LoginWithDeviceCode,
    /// Abandons a login that's waiting for the user.
    CancelLogin,
    LogOut,
    Search { request: u64, query: String },
    /// Lists a container's tracks. Answered by [`Event::Opened`].
    Open { request: u64, container: Container },
    Play(TrackItem),
    TogglePause,
    Stop,
    SetQuality(Quality),
    /// 0.0 to 1.0.
    SetVolume(f32),
    /// Answered by [`Event::Position`].
    QueryPosition,
}

/// The logged-in account.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Account {
    pub username: Option<String>,
    pub kind: LoginKind,
    /// Such as `HIFI_PLUS`, if TIDAL said.
    pub subscription: Option<String>,
    /// The best tier the subscription allows, if TIDAL said.
    pub highest_quality: Option<Quality>,
}

/// The decoded stream, as it leaves the decoder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioFormat {
    /// Lower-case codec name, such as `flac` or `aac`.
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: Option<u32>,
}

/// Where the sound goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioOutput {
    pub device: String,
    /// The rate the device itself runs at. When it differs from the stream's, the system
    /// resamples (Windows in shared mode).
    pub device_rate: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub track: TrackItem,
    pub requested: Quality,
    /// The tier TIDAL delivered, which can be lower than asked for.
    pub granted: Option<Quality>,
    pub format: AudioFormat,
    pub output: AudioOutput,
}

/// Why something failed. `detail` strings come from libraries and are for logs and
/// error messages, not for building sentences around.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The credentials file is unreadable or couldn't be written.
    Credentials(String),
    Login(String),
    /// Restoring or refreshing the saved login failed.
    Session(String),
    Search(String),
    Open(String),
    Play { track: TrackItem, reason: PlayFailure },
    /// The sound card or the stream failed while playing.
    Audio(String),
    Settings(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlayFailure {
    /// Every tier came in a format Tidality can't play yet.
    Unsupported(String),
    Other(String),
}

/// Something the front end should know.
#[derive(Debug, Clone)]
pub enum Event {
    /// The config folder has no client credentials. Answer with
    /// [`Command::UseTidlersCredentials`], or let the user write `path` themselves.
    NeedsCredentials { path: PathBuf },
    /// Start-up is done. `account` is `None` when nobody is logged in.
    Ready { settings: Settings, account: Option<Account> },
    /// Open `url` in a browser; the user pastes the address it ends on.
    BrowserLogin { url: String },
    /// Open `url` (it carries `code`) and approve the login there.
    DeviceLogin { url: String, code: String },
    LoggedIn(Account),
    LoggedOut,
    SearchDone { request: u64, results: SearchResults },
    Opened { request: u64, container: Container, tracks: Vec<TrackItem> },
    /// A play request was accepted; sound follows with [`Event::Playing`].
    Loading(TrackItem),
    Playing(NowPlaying),
    Paused(bool),
    /// Playback stopped because the front end asked.
    Stopped,
    /// The track played to its end.
    Finished(TrackItem),
    /// Nothing is playing when `secs` is `None`.
    Position { secs: Option<f64>, duration: Option<f64> },
    Failed(Failure),
}

/// Where events go. Called from the engine's threads.
pub trait EventSink: Send + Sync + 'static {
    fn send(&self, event: Event);
}

impl EventSink for std_mpsc::Sender<Event> {
    fn send(&self, event: Event) {
        let _ = std_mpsc::Sender::send(self, event);
    }
}

/// Handle to the running engine. Dropping it stops playback and shuts the engine down.
pub struct Engine {
    tx: mpsc::UnboundedSender<Msg>,
    thread: Option<JoinHandle<()>>,
}

impl Engine {
    /// Starts the engine with its settings, credentials and login in `config_dir`.
    pub fn start(config_dir: PathBuf, sink: Arc<dyn EventSink>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        let loop_tx = tx.clone();
        let thread = std::thread::Builder::new().name("engine".into()).spawn(move || {
            let rt = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .thread_name("engine-io")
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(e) => {
                    sink.send(Event::Failed(Failure::Session(format!("starting the network runtime: {e}"))));
                    return;
                }
            };
            let audio = AudioThread::spawn(sink.clone());
            rt.block_on(run(config_dir, sink, loop_tx, rx, audio.tx.clone()));
            // Playback (and with it any DASH download task) goes before the runtime.
            audio.stop();
            rt.shutdown_timeout(Duration::from_secs(1));
        })?;
        Ok(Self { tx, thread: Some(thread) })
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Command(command));
    }
}

impl Drop for Engine {
    fn drop(&mut self) {
        let _ = self.tx.send(Msg::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// What the engine loop receives: commands, and results of its own tasks.
enum Msg {
    Command(Command),
    LoginDone(Box<Session>),
    /// A PKCE finish failed; the pending login comes back so another address can be tried.
    BrowserLoginFailed(Box<Session>, String),
    Shutdown,
}

/// State shared with the engine's tasks.
struct Shared {
    dir: PathBuf,
    sink: Arc<dyn EventSink>,
    http: reqwest::Client,
    throttle: Semaphore,
    /// Bumped by every play and stop. A load that finds it changed gives up.
    play_seq: AtomicU64,
    audio: std_mpsc::Sender<AudioCmd>,
}

impl Shared {
    fn emit(&self, event: Event) {
        self.sink.send(event);
    }

    fn fail(&self, failure: Failure) {
        tracing::warn!("{failure:?}");
        self.emit(Event::Failed(failure));
    }
}

struct Core {
    shared: Arc<Shared>,
    tx: mpsc::UnboundedSender<Msg>,
    credentials: Option<Credentials>,
    session: Option<Arc<RwLock<Session>>>,
    settings: Settings,
    /// A PKCE login waiting for the address the browser ends on.
    pending_browser: Option<Session>,
    /// A device-code login polling TIDAL.
    login_task: Option<tokio::task::JoinHandle<()>>,
}

async fn run(
    dir: PathBuf,
    sink: Arc<dyn EventSink>,
    tx: mpsc::UnboundedSender<Msg>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    audio: std_mpsc::Sender<AudioCmd>,
) {
    let settings = Settings::load(&dir);
    let _ = audio.send(AudioCmd::Volume(settings.volume));
    let shared = Arc::new(Shared {
        dir,
        sink,
        http: reqwest::Client::new(),
        throttle: Semaphore::new(MAX_REQUESTS),
        play_seq: AtomicU64::new(0),
        audio,
    });
    let mut core = Core {
        shared,
        tx,
        credentials: None,
        session: None,
        settings,
        pending_browser: None,
        login_task: None,
    };
    core.start_up().await;
    while let Some(msg) = rx.recv().await {
        match msg {
            Msg::Command(c) => core.handle(c).await,
            Msg::LoginDone(session) => core.logged_in(*session).await,
            Msg::BrowserLoginFailed(session, e) => {
                core.pending_browser = Some(*session);
                core.shared.fail(Failure::Login(e));
            }
            Msg::Shutdown => break,
        }
    }
    if let Some(task) = core.login_task.take() {
        task.abort();
    }
}

impl Core {
    async fn start_up(&mut self) {
        match load_credentials(&self.shared.dir) {
            Ok(Some(c)) => self.credentials = Some(c),
            Ok(None) => {
                self.shared.emit(Event::NeedsCredentials { path: self.shared.dir.join(CREDENTIALS_FILE) });
                return;
            }
            Err(e) => {
                self.shared.fail(Failure::Credentials(e));
                return;
            }
        }
        self.restore_session().await;
    }

    async fn restore_session(&mut self) {
        let account = match load_session(&self.shared.dir) {
            Some(mut session) => {
                if let Err(e) = session.ensure_fresh().await {
                    // Offline, or the login was revoked. Keep it: requests will say which.
                    self.shared.fail(Failure::Session(e.to_string()));
                }
                save_session(&self.shared.dir, &session);
                let account = account(&session).await;
                self.session = Some(Arc::new(RwLock::new(session)));
                Some(account)
            }
            None => None,
        };
        self.shared.emit(Event::Ready { settings: self.settings.clone(), account });
    }

    async fn handle(&mut self, command: Command) {
        tracing::debug!("command {command:?}");
        match command {
            Command::UseTidlersCredentials => {
                let creds = Credentials::tidlers_defaults();
                match save_credentials(&self.shared.dir, &creds) {
                    Ok(()) => {
                        self.credentials = Some(creds);
                        self.restore_session().await;
                    }
                    Err(e) => self.shared.fail(Failure::Credentials(e.to_string())),
                }
            }
            Command::LoginWithBrowser => {
                let Some(creds) = self.credentials.clone() else { return };
                self.cancel_login();
                match Session::begin_pkce_login(&creds) {
                    Ok((session, url)) => {
                        self.pending_browser = Some(session);
                        self.shared.emit(Event::BrowserLogin { url });
                    }
                    Err(e) => self.shared.fail(Failure::Login(e.to_string())),
                }
            }
            Command::FinishBrowserLogin(address) => {
                let Some(mut session) = self.pending_browser.take() else { return };
                let tx = self.tx.clone();
                tokio::spawn(async move {
                    let msg = match session.finish_pkce_login(&address).await {
                        Ok(()) => Msg::LoginDone(Box::new(session)),
                        Err(e) => Msg::BrowserLoginFailed(Box::new(session), e.to_string()),
                    };
                    let _ = tx.send(msg);
                });
            }
            Command::LoginWithDeviceCode => {
                let Some(creds) = self.credentials.clone() else { return };
                self.cancel_login();
                let tx = self.tx.clone();
                let shared = self.shared.clone();
                self.login_task = Some(tokio::spawn(async move {
                    let (mut session, login) = match Session::begin_device_login(&creds).await {
                        Ok(x) => x,
                        Err(e) => return shared.fail(Failure::Login(e.to_string())),
                    };
                    shared.emit(Event::DeviceLogin { url: login.url.clone(), code: login.user_code.clone() });
                    match session.finish_device_login(&login).await {
                        Ok(()) => {
                            let _ = tx.send(Msg::LoginDone(Box::new(session)));
                        }
                        Err(e) => shared.fail(Failure::Login(e.to_string())),
                    }
                }));
            }
            Command::CancelLogin => self.cancel_login(),
            Command::LogOut => {
                self.cancel_login();
                self.stop();
                self.session = None;
                for name in std::iter::once(SESSION_FILE).chain(OLD_SESSION_FILES) {
                    let _ = std::fs::remove_file(self.shared.dir.join(name));
                }
                self.shared.emit(Event::LoggedOut);
            }
            Command::Search { request, query } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.search(&query, SEARCH_LIMIT).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(results) => shared.emit(Event::SearchDone { request, results }),
                        Err(e) => shared.fail(Failure::Search(e)),
                    }
                });
            }
            Command::Open { request, container } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.container_tracks(&container).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(tracks) => shared.emit(Event::Opened { request, container, tracks }),
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::Play(track) => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                let seq = shared.play_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let quality = self.settings.quality;
                shared.emit(Event::Loading(track.clone()));
                tokio::spawn(async move {
                    if let Err(reason) = load(&shared, &session, seq, quality, &track).await
                        && shared.play_seq.load(Ordering::SeqCst) == seq
                    {
                        shared.fail(Failure::Play { track, reason });
                    }
                });
            }
            Command::TogglePause => {
                let _ = self.shared.audio.send(AudioCmd::TogglePause);
            }
            Command::Stop => self.stop(),
            Command::SetQuality(q) => {
                self.settings.quality = q;
                self.save_settings();
            }
            Command::SetVolume(v) => {
                let v = v.clamp(0.0, 1.0);
                self.settings.volume = v;
                let _ = self.shared.audio.send(AudioCmd::Volume(v));
                self.save_settings();
            }
            Command::QueryPosition => {
                let _ = self.shared.audio.send(AudioCmd::Position);
            }
        }
    }

    fn stop(&self) {
        self.shared.play_seq.fetch_add(1, Ordering::SeqCst);
        let _ = self.shared.audio.send(AudioCmd::Stop);
    }

    fn cancel_login(&mut self) {
        self.pending_browser = None;
        if let Some(task) = self.login_task.take() {
            task.abort();
        }
    }

    async fn logged_in(&mut self, session: Session) {
        self.login_task = None;
        save_session(&self.shared.dir, &session);
        let account = account(&session).await;
        self.session = Some(Arc::new(RwLock::new(session)));
        self.shared.emit(Event::LoggedIn(account));
    }

    fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.shared.dir) {
            self.shared.fail(Failure::Settings(e.to_string()));
        }
    }
}

/// Refreshes the access token if it's about to run out, and saves the session if it did.
async fn fresh<'a>(
    shared: &Shared,
    session: &'a RwLock<Session>,
) -> Result<tokio::sync::RwLockReadGuard<'a, Session>, String> {
    {
        let mut s = session.write().await;
        if s.ensure_fresh().await.map_err(|e| e.to_string())? {
            save_session(&shared.dir, &s);
        }
    }
    Ok(session.read().await)
}

/// Resolves a track at the best tier that works, and hands the stream to the audio thread.
async fn load(
    shared: &Shared,
    session: &RwLock<Session>,
    seq: u64,
    requested: Quality,
    track: &TrackItem,
) -> Result<(), PlayFailure> {
    let superseded = || shared.play_seq.load(Ordering::SeqCst) != seq;
    let s = fresh(shared, session).await.map_err(PlayFailure::Other)?;
    let mut tier = Some(requested);
    let mut unsupported = None;
    while let Some(q) = tier {
        if superseded() {
            return Ok(());
        }
        let info = {
            let _permit = shared.throttle.acquire().await;
            s.playback_info(track.id, q).await.map_err(|e| PlayFailure::Other(e.to_string()))?
        };
        let granted = info.granted;
        tracing::info!(
            "track {} asked {q}, granted {} ({}, {:?} bit, {:?} Hz)",
            track.id, info.granted_raw, info.manifest_mime_type, info.bit_depth, info.sample_rate
        );
        let opened = match Manifest::parse(&info.manifest_mime_type, &info.manifest) {
            Ok(manifest) => tidality_player::open_source(&manifest, shared.http.clone()).await,
            Err(e) => Err(e),
        };
        match opened {
            Ok(source) => {
                if superseded() {
                    return Ok(());
                }
                let _ = shared.audio.send(AudioCmd::Start {
                    seq,
                    source,
                    track: track.clone(),
                    requested,
                    granted,
                });
                return Ok(());
            }
            Err(tidality_player::Error::Unsupported(what)) => {
                tracing::info!("track {} at {q}: {what}; trying a lower tier", track.id);
                unsupported = Some(what);
                // Below what TIDAL granted, so the same stream doesn't come back.
                let from = granted.unwrap_or(q).min(q);
                tier = from.and_lower().find(|t| *t < from);
            }
            Err(e) => return Err(PlayFailure::Other(e.to_string())),
        }
    }
    Err(PlayFailure::Unsupported(unsupported.unwrap_or_default()))
}

async fn account(session: &Session) -> Account {
    let (subscription, highest_quality) = match session.subscription().await {
        Ok((kind, best)) => (Some(kind), Quality::from_api_name(&best)),
        Err(e) => {
            tracing::warn!("subscription: {e}");
            (None, None)
        }
    };
    Account {
        username: session.username().map(str::to_owned),
        kind: session.kind(),
        subscription,
        highest_quality,
    }
}

fn load_credentials(dir: &Path) -> Result<Option<Credentials>, String> {
    let path = dir.join(CREDENTIALS_FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let creds: Credentials = serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))?;
    Ok((creds.device_code.is_set() || creds.pkce.is_set()).then_some(creds))
}

fn save_credentials(dir: &Path, creds: &Credentials) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(creds).map_err(std::io::Error::other)?;
    crate::files::write_atomically(&dir.join(CREDENTIALS_FILE), text.as_bytes())
}

fn load_session(dir: &Path) -> Option<Session> {
    for name in std::iter::once(SESSION_FILE).chain(OLD_SESSION_FILES) {
        let path = dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        match Session::from_json(&text) {
            Ok(s) if s.is_logged_in() => {
                tracing::info!("login restored from {}", path.display());
                return Some(s);
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("{}: {e}", path.display()),
        }
    }
    None
}

fn save_session(dir: &Path, session: &Session) {
    if let Err(e) = crate::files::write_atomically(&dir.join(SESSION_FILE), session.to_json().as_bytes()) {
        tracing::warn!("saving the login: {e}");
    }
}

enum AudioCmd {
    Start {
        seq: u64,
        source: Box<dyn Source>,
        track: TrackItem,
        requested: Quality,
        granted: Option<Quality>,
    },
    TogglePause,
    Stop,
    Volume(f32),
    Position,
    Quit,
}

/// Owns the output stream. cpal's stream isn't `Send` on every platform, so it lives on
/// one thread from start to end.
struct AudioThread {
    tx: std_mpsc::Sender<AudioCmd>,
    thread: JoinHandle<()>,
}

impl AudioThread {
    fn spawn(sink: Arc<dyn EventSink>) -> Self {
        let (tx, rx) = std_mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || audio_loop(&rx, sink.as_ref()))
            .expect("spawning the audio thread");
        Self { tx, thread }
    }

    fn stop(self) {
        let _ = self.tx.send(AudioCmd::Quit);
        let _ = self.thread.join();
    }
}

struct Current {
    playback: Playback,
    track: TrackItem,
    paused: bool,
}

fn audio_loop(rx: &std_mpsc::Receiver<AudioCmd>, sink: &dyn EventSink) {
    let mut current: Option<Current> = None;
    let mut volume = 0.5;
    let mut latest_seq = 0;
    loop {
        match rx.recv_timeout(AUDIO_TICK) {
            Ok(AudioCmd::Start { seq, source, track, requested, granted }) => {
                if seq < latest_seq {
                    continue;
                }
                latest_seq = seq;
                // Stop the old track before the new one opens the device.
                drop(current.take());
                match Playback::start(source, volume) {
                    Ok(playback) => {
                        let f = playback.format();
                        let o = playback.output();
                        sink.send(Event::Playing(NowPlaying {
                            track: track.clone(),
                            requested,
                            granted,
                            format: AudioFormat {
                                codec: f.codec.clone(),
                                sample_rate: f.sample_rate,
                                channels: f.channels,
                                bits_per_sample: f.bits_per_sample,
                            },
                            output: AudioOutput { device: o.device_name.clone(), device_rate: o.device_rate },
                        }));
                        current = Some(Current { playback, track, paused: false });
                    }
                    Err(e) => sink.send(Event::Failed(Failure::Play {
                        track,
                        reason: PlayFailure::Other(e.to_string()),
                    })),
                }
            }
            Ok(AudioCmd::TogglePause) => {
                if let Some(c) = current.as_mut() {
                    c.paused = !c.paused;
                    c.playback.set_paused(c.paused);
                    sink.send(Event::Paused(c.paused));
                }
            }
            Ok(AudioCmd::Stop) => {
                if current.take().is_some() {
                    sink.send(Event::Stopped);
                }
            }
            Ok(AudioCmd::Volume(v)) => {
                volume = v;
                if let Some(c) = &current {
                    c.playback.set_volume(v);
                }
            }
            Ok(AudioCmd::Position) => sink.send(match &current {
                Some(c) => Event::Position {
                    secs: Some(c.playback.position_secs()),
                    duration: c.playback.duration_secs(),
                },
                None => Event::Position { secs: None, duration: None },
            }),
            Ok(AudioCmd::Quit) | Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
            Err(std_mpsc::RecvTimeoutError::Timeout) => {}
        }
        if let Some(c) = &current {
            if let Some(e) = c.playback.error() {
                sink.send(Event::Failed(Failure::Audio(e)));
                current = None;
            } else if c.playback.is_finished() {
                let c = current.take().expect("checked above");
                sink.send(Event::Finished(c.track));
            }
        }
    }
}
