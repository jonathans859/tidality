//! The engine: everything that talks to TIDAL or the sound card, off the UI thread.
//!
//! A front end starts one [`Engine`], sends it [`Command`]s and gets [`Event`]s back
//! through an [`EventSink`]. Both are plain data, so any UI toolkit (or an FFI layer) can
//! drive it without knowing about tokio. Inside, one thread runs a tokio runtime for the
//! network and the queue, and one owns the audio output.
//!
//! Playing through the queue: about [`PRELOAD_SECS`] before a track ends, the audio thread
//! asks for the next one. The engine resolves it and hands the opened stream over; the
//! player decodes it straight after the current track, with no gap, when the two share a
//! sample rate and channel count, and opens a new output for it otherwise.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tidality_player::queue::{Queue, Repeat};
use tidality_player::{Inspection, InspectionSlot, Manifest, OutputPrefs, Playback, Source};
use tokio::sync::{RwLock, Semaphore, mpsc};

use crate::vault::Vault;
use undo::{Change, History};

mod undo;

use crate::catalog::{
    CollectionKind, Container, Entry, Favorite, FolderItem, Listing, Page, PageRef, PlaylistChoice, PlaylistDetails, PlaylistItem, RadioSeed,
    SearchResults, Section, TrackItem,
};
use crate::discover::Resolved;
use crate::links::Link;
use crate::lyrics_search::{self, BoxFuture, LyricsHit, LyricsOrigin, LyricsSearchFailure, LyricsSearcher, TrackFinder};
use crate::settings::{Layout, Settings, UpdateChannel};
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
const AUDIO_TICK: Duration = Duration::from_millis(100);
/// How often to look whether the chosen output device is back, while playing elsewhere.
const LOOK_FOR_DEVICE: Duration = Duration::from_secs(3);
/// How long before a track ends the next one is resolved and opened.
pub const PRELOAD_SECS: f64 = 20.0;
/// Previous goes back a track only this close to the start; later it restarts the track.
const RESTART_SECS: f64 = 3.0;
/// `position_ms` when nothing plays.
const NO_POSITION: u64 = u64::MAX;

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
    /// Finds the TIDAL tracks a line of lyrics belongs to. Answered by
    /// [`Event::LyricsSearchDone`]. A new one cancels the one running.
    LyricsSearch { request: u64, query: String },
    /// Lists a container's tracks. Answered by [`Event::Opened`].
    Open { request: u64, container: Container },
    /// Reads one of TIDAL's pages. Answered by [`Event::PageOpened`].
    OpenPage { request: u64, page: PageRef },
    /// Lists the tracks of a track's or artist's radio. Answered by [`Event::Opened`].
    OpenRadio { request: u64, seed: RadioSeed },
    /// Reads a track's lyrics. Answered by [`Event::Lyrics`].
    Lyrics(TrackItem),
    /// Opens what a tidal.com link points to: [`Event::Opened`] for an album, playlist or
    /// mix, [`Event::PageOpened`] for an artist, or for a track (a page holding it).
    OpenLink { request: u64, link: Link },
    /// Makes `tracks` the queue and plays the one at `start`.
    PlayTracks { tracks: Vec<TrackItem>, start: usize },
    /// Adds tracks at the end of the queue, or right after the current track.
    AddToQueue { tracks: Vec<TrackItem>, next: bool },
    /// Fetches a container's tracks and adds them, as [`Command::AddToQueue`].
    AddContainerToQueue { container: Container, next: bool },
    /// Fetches a container's tracks, makes them the queue and plays the first.
    PlayContainer(Container),
    /// Lists part of the collection. Answered by [`Event::CollectionOpened`].
    OpenCollection { request: u64, kind: CollectionKind },
    /// Adds to or removes from the collection. Answered by [`Event::FavoriteSet`]. `name`
    /// is what it's called, for saying what Undo took back.
    SetFavorite { item: Favorite, on: bool, name: String },
    /// Lists the user's own playlists, and with `check`, where those tracks are in them
    /// already. Answered by [`Event::OwnPlaylists`].
    ListOwnPlaylists { check: Option<TrackSource> },
    /// Takes tracks out of one of the user's playlists, by position as
    /// [`PlaylistChoice::found`] has them. Answered by [`Event::RemovedTracks`].
    RemoveTracksFromPlaylist { playlist: PlaylistItem, found: Vec<(usize, u64)> },
    /// Answered by [`Event::FoldersChanged`], like the three below.
    /// Then moves `playlists` into it.
    CreateFolder { name: String, playlists: Vec<PlaylistItem> },
    RenameFolder { folder: FolderItem, name: String },
    /// Its playlists move to the top first.
    DeleteFolder(FolderItem),
    /// Into `to`, or with `None` out of their folder to the top.
    MoveToFolder { playlists: Vec<PlaylistItem>, to: Option<FolderItem> },
    /// Adds tracks to the end of one of the user's playlists. Answered by
    /// [`Event::AddedToPlaylist`].
    AddToPlaylist { playlist: PlaylistItem, tracks: TrackSource },
    /// Makes a private playlist, then adds `tracks` to it if given. Answered by
    /// [`Event::PlaylistCreated`].
    CreatePlaylist { title: String, tracks: Option<TrackSource> },
    /// Removes the track at `index` (as listed) from one of the user's playlists.
    /// Answered by [`Event::RemovedFromPlaylist`].
    RemoveFromPlaylist { playlist: PlaylistItem, index: usize, track: TrackItem },
    /// Plays the queue entry with this id.
    PlayEntry(u64),
    RemoveEntry(u64),
    /// Removes every entry but the current one.
    /// Empties the queue; with `keep_current`, all but the track playing.
    ClearQueue { keep_current: bool },
    /// Takes back the last change to the collection, a playlist, a folder or the queue
    /// that hasn't been taken back yet. Answered by [`Event::Undone`] or
    /// [`Event::CantUndo`].
    Undo,
    /// Makes again the last change Undo took back, as [`Command::Undo`].
    Redo,
    /// Reads what can be edited of one of the user's playlists. Answered by
    /// [`Event::PlaylistDetails`].
    PlaylistDetails(PlaylistItem),
    /// Answered by [`Event::Changed`], like the one below.
    EditPlaylist { playlist: PlaylistItem, to: PlaylistDetails },
    /// Deletes one of the user's playlists. `folder`: the one it's in, for Undo to make it
    /// again there.
    DeletePlaylist { playlist: PlaylistItem, folder: Option<FolderItem> },
    Next,
    /// Back a track, or to the start of this one when it has played a few seconds.
    Previous,
    TogglePause,
    Stop,
    /// Seconds forward (or back, when negative) in the current track.
    SeekBy(f64),
    /// Seconds from the start of the current track.
    SeekTo(f64),
    SetShuffle(bool),
    SetRepeat(Repeat),
    SetQuality(Quality),
    /// Remembers which part of the collection is shown, for the next start.
    SetCollectionKind(CollectionKind),
    /// 0.0 to 1.0.
    SetVolume(f32),
    /// The output device and mode, from the next track on.
    SetOutput(OutputPrefs),
    /// Whether to look for updates at start, and on which channel. Kept in the settings for
    /// the front end, which does the looking.
    SetUpdates { check: bool, channel: UpdateChannel },
    SetLayout(Layout),
    /// Whether searching by lyrics is offered, and whether it may ask Genius.
    SetLyricsSearch { enabled: bool, online: bool },
    /// Whether item shortcuts take the track playing. Kept in the settings for the front end.
    SetShortcutsFollowPlaying(bool),
    /// Answered by [`Event::Position`].
    QueryPosition,
}

/// Tracks to add somewhere: given, or a container's, fetched first.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrackSource {
    Tracks(Vec<TrackItem>),
    Container(Container),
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
    /// Codec name, such as `FLAC` or `AAC`.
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

/// The sound moved to another device while a track played, or couldn't.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OutputChange {
    /// `gone` names the device it played on, when that one went away (unplugged, or no
    /// longer the default).
    Moved { to: AudioOutput, gone: Option<String> },
    /// The device chosen in the settings couldn't be opened; the sound stays where it was.
    Failed { device: Option<String>, reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NowPlaying {
    pub track: TrackItem,
    /// The queue entry playing.
    pub entry: u64,
    pub requested: Quality,
    /// The tier TIDAL delivered, which can be lower than asked for.
    pub granted: Option<Quality>,
    pub format: AudioFormat,
    pub output: AudioOutput,
    /// It followed the previous track in the same output, with no gap.
    pub gapless: bool,
    /// What the samples showed, once [`Event::Inspected`] has said. Lossless tracks only.
    pub inspection: Option<Inspection>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueRow {
    pub id: u64,
    pub track: TrackItem,
}

/// The whole queue, sent whenever it changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueView {
    pub rows: Vec<QueueRow>,
    pub current: Option<u64>,
    pub shuffle: bool,
    pub repeat: Repeat,
}

/// Why something failed. `detail` strings come from libraries and are for logs and
/// error messages, not for building sentences around.
/// A change to the user's playlist folders, done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FolderChange {
    Created { folder: FolderItem, playlists: Vec<PlaylistItem> },
    Renamed { folder: FolderItem, name: String },
    /// `moved`: its playlists, now at the top.
    Deleted { folder: FolderItem, moved: usize },
    Moved { playlists: Vec<PlaylistItem>, to: Option<FolderItem> },
}

/// A change made by Undo, Redo or [`Command::EditPlaylist`] and the like, as done.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Applied {
    /// `on`: whether it's in the collection now.
    Favorite { item: Favorite, on: bool, name: String },
    /// Tracks put into a playlist at these positions, lowest first.
    TracksIn { playlist: PlaylistItem, tracks: Vec<(usize, TrackItem)> },
    /// Tracks taken out of a playlist. `positions` as they were, highest first, as
    /// [`Event::RemovedTracks`] has them; `tracks` lowest first.
    TracksOut { playlist: PlaylistItem, positions: Vec<usize>, tracks: Vec<TrackItem> },
    /// A folder made again (with a new id) with its playlists, deleted, or renamed.
    Folder(FolderChange),
    /// `playlist` has its new title.
    PlaylistEdited { playlist: PlaylistItem, from: PlaylistDetails, to: PlaylistDetails },
    /// Made again from a copy, in `folder` or at the top; `track_count` says how many
    /// tracks went back in.
    PlaylistMade { playlist: PlaylistItem, folder: Option<FolderItem> },
    PlaylistDeleted { playlist: PlaylistItem },
    /// Entries back in the queue, where they were.
    QueueIn(Vec<TrackItem>),
    QueueOut(Vec<TrackItem>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CantUndo {
    /// Nothing left to undo (or redo).
    Nothing,
    /// A change is still on its way to TIDAL; undoing now would take back the one before.
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Failure {
    /// The credentials file is unreadable or couldn't be written.
    Credentials(String),
    Login(String),
    /// Restoring or refreshing the saved login failed.
    Session(String),
    Search(String),
    LyricsSearch { request: u64, reason: LyricsSearchFailure },
    Open(String),
    Lyrics(String),
    /// A part of the collection couldn't be listed.
    OpenCollection { kind: CollectionKind, reason: String },
    /// Changing the collection or a playlist failed.
    Collection(String),
    /// The playlist changed since it was listed, so nothing was removed.
    PlaylistChanged { playlist: PlaylistItem },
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
    /// Best first; empty when nothing matched well enough.
    LyricsSearchDone { request: u64, query: String, hits: Vec<LyricsHit> },
    /// `positions[i]` is where `tracks[i]` sits in the container, for removing it from a
    /// playlist.
    Opened { request: u64, container: Container, tracks: Vec<TrackItem>, positions: Vec<usize> },
    PageOpened { request: u64, page: Page },
    /// `lyrics` is `None` when TIDAL has none for `track`.
    Lyrics { track: TrackItem, lyrics: Option<String> },
    CollectionOpened { request: u64, kind: CollectionKind, listing: Listing },
    FavoriteSet { item: Favorite, on: bool },
    /// `tracks`: what `check` stood for, resolved (empty without one).
    OwnPlaylists { choices: Vec<PlaylistChoice>, tracks: Vec<TrackItem> },
    /// Tracks left a playlist; `positions` as they were, highest first.
    RemovedTracks { playlist: PlaylistItem, positions: Vec<usize> },
    FoldersChanged(FolderChange),
    /// `count` tracks went to the end of `playlist`, which now has `length`.
    AddedToPlaylist { playlist: PlaylistItem, count: usize, length: u64 },
    PlaylistCreated(PlaylistItem),
    RemovedFromPlaylist { playlist: PlaylistItem, index: usize, track: TrackItem },
    /// Undo (or with `redo`, Redo) did this.
    Undone { redo: bool, what: Applied },
    CantUndo { redo: bool, why: CantUndo },
    /// A change asked for by a command that says it's answered so.
    Changed(Applied),
    PlaylistDetails { playlist: PlaylistItem, details: PlaylistDetails },
    /// A play request was accepted; sound follows with [`Event::Playing`].
    Loading(TrackItem),
    /// A track started to be heard, by request or by the queue moving on.
    Playing(NowPlaying),
    Output(OutputChange),
    Paused(bool),
    /// Playback stopped because the front end asked.
    Stopped,
    /// The last track in the queue played to its end.
    Finished(TrackItem),
    Queue(QueueView),
    /// Tracks went into the queue (`next`: after the current track).
    Added { count: usize, next: bool },
    /// Next at the end of the queue, or Previous at its start, with nothing there.
    QueueEdge { forward: bool },
    /// Nothing is playing when `secs` is `None`.
    Position { secs: Option<f64>, duration: Option<f64> },
    /// The playing lossless track's samples have been checked, about 20 seconds in.
    Inspected { entry: u64, inspection: Inspection },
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
    /// Milliseconds into the track being heard, or `NO_POSITION`.
    position_ms: Arc<AtomicU64>,
}

impl Engine {
    /// Starts the engine with its settings, credentials and login in `config_dir`.
    pub fn start(config_dir: PathBuf, sink: Arc<dyn EventSink>) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::unbounded_channel();
        let loop_tx = tx.clone();
        let position_ms = Arc::new(AtomicU64::new(NO_POSITION));
        let position = position_ms.clone();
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
            let audio = AudioThread::spawn(sink.clone(), loop_tx.clone(), position.clone());
            rt.block_on(run(config_dir, sink, loop_tx, rx, audio.tx.clone(), position));
            // Playback (and with it any DASH download task) goes before the runtime.
            audio.stop();
            rt.shutdown_timeout(Duration::from_secs(1));
        })?;
        Ok(Self { tx, thread: Some(thread), position_ms })
    }

    pub fn send(&self, command: Command) {
        let _ = self.tx.send(Msg::Command(command));
    }

    /// Seconds into the track being heard, as of the audio thread's last tick (a tenth of a
    /// second at most); `None` when nothing plays.
    pub fn position_secs(&self) -> Option<f64> {
        let ms = self.position_ms.load(Ordering::Relaxed);
        (ms != NO_POSITION).then(|| ms as f64 / 1000.0)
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

/// A track resolved and opened, ready for the audio thread.
struct Prepared {
    entry: u64,
    track: TrackItem,
    source: Box<dyn Source>,
    requested: Quality,
    granted: Option<Quality>,
    /// Where the source's inspection appears; lossless sources only.
    inspection: Option<InspectionSlot>,
}

/// What the engine loop receives: commands, and results of its own tasks and the
/// audio thread.
enum Msg {
    Command(Command),
    LoginDone(Box<Session>),
    /// A PKCE finish failed; the pending login comes back so another address can be tried.
    BrowserLoginFailed(Box<Session>, String),
    /// A container's tracks, fetched for adding to the queue (`next: None`: to replace it
    /// and play).
    ContainerTracks { tracks: Vec<TrackItem>, next: Option<bool> },
    /// A track to play now (`preload: None`) or after the current one.
    Loaded { seq: u64, preload: Option<u64>, prepared: Prepared },
    LoadFailed { seq: u64, preload: Option<u64>, entry: u64, track: TrackItem, auto: bool, reason: PlayFailure },
    /// From the audio thread: this entry started to be heard.
    NowAt { seq: u64, entry: u64 },
    /// From the audio thread: the track ends soon and nothing follows it yet.
    WantNext { seq: u64 },
    /// From the audio thread: the track ended and nothing followed it.
    Ended { seq: u64 },
    Shutdown,
}

/// State shared with the engine's tasks.
/// The tracks of the user's playlists as last read, by uuid: the stamp from
/// `own_playlists_stamped`, and (position, track id) of each track.
type PlaylistContents = HashMap<String, (String, Vec<(usize, u64)>)>;

/// Held while a change Undo could take back is on its way to TIDAL.
struct Pending(Arc<Shared>);

impl Pending {
    fn start(shared: &Arc<Shared>) -> Self {
        shared.pending.fetch_add(1, Ordering::SeqCst);
        Self(shared.clone())
    }
}

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.pending.fetch_sub(1, Ordering::SeqCst);
    }
}

struct Shared {
    dir: PathBuf,
    sink: Arc<dyn EventSink>,
    http: reqwest::Client,
    throttle: Semaphore,
    /// Bumped by every play and stop. A load that finds it changed gives up.
    play_seq: AtomicU64,
    audio: std_mpsc::Sender<AudioCmd>,
    tx: mpsc::UnboundedSender<Msg>,
    contents: std::sync::Mutex<PlaylistContents>,
    /// `None` when its HTTP client couldn't be made.
    lyrics: Option<LyricsSearcher>,
    /// What Undo and Redo can do, the latest last.
    history: std::sync::Mutex<History>,
    /// Changes Undo could take back still on their way.
    pending: AtomicUsize,
}

impl Shared {
    fn emit(&self, event: Event) {
        self.sink.send(event);
    }

    fn fail(&self, failure: Failure) {
        tracing::warn!("{failure:?}");
        self.emit(Event::Failed(failure));
    }

    fn seq(&self) -> u64 {
        self.play_seq.load(Ordering::SeqCst)
    }
}

struct Core {
    shared: Arc<Shared>,
    credentials: Option<Credentials>,
    session: Option<Arc<RwLock<Session>>>,
    settings: Settings,
    /// A PKCE login waiting for the address the browser ends on.
    pending_browser: Option<Session>,
    /// A device-code login polling TIDAL.
    login_task: Option<tokio::task::JoinHandle<()>>,
    /// The lyrics search running, cancelled by the next.
    lyrics_task: Option<tokio::task::JoinHandle<()>>,
    queue: Queue<TrackItem>,
    /// The entry being resolved, or handed to the audio thread, to follow the current
    /// one; with the number that tells its result from older ones.
    preload: Option<(u64, u64)>,
    preload_gen: u64,
    /// Tracks skipped in a row because they couldn't be played.
    skipped: usize,
    /// Milliseconds into the track being heard, kept by the audio thread.
    position_ms: Arc<AtomicU64>,
    /// Where to start the entry that was playing when Tidality last closed, in seconds.
    resume: Option<(u64, f64)>,
    /// The queue entry being heard, even after it left the queue.
    heard: Option<u64>,
    /// The last undo sent to TIDAL. The next waits for it, so they happen in order.
    undo_task: Option<tokio::task::JoinHandle<()>>,
}

/// The queue as it was when Tidality last closed.
const QUEUE_FILE: &str = "queue.json";
/// A place closer than this to either end of a track isn't kept: it starts over.
const RESUME_MARGIN_SECS: f64 = 5.0;

#[derive(Serialize, Deserialize)]
struct SavedQueue {
    queue: tidality_player::queue::Saved<TrackItem>,
    /// Into the current track, when it was playing.
    #[serde(default)]
    position_secs: Option<f64>,
}

fn load_queue(dir: &Path) -> Option<SavedQueue> {
    let text = std::fs::read_to_string(dir.join(QUEUE_FILE)).ok()?;
    serde_json::from_str(&text).inspect_err(|e| tracing::warn!("{QUEUE_FILE} is unreadable: {e}")).ok()
}

async fn run(
    dir: PathBuf,
    sink: Arc<dyn EventSink>,
    tx: mpsc::UnboundedSender<Msg>,
    mut rx: mpsc::UnboundedReceiver<Msg>,
    audio: std_mpsc::Sender<AudioCmd>,
    position_ms: Arc<AtomicU64>,
) {
    let settings = Settings::load(&dir);
    let _ = audio.send(AudioCmd::Volume(settings.volume));
    let _ = audio.send(AudioCmd::Output(output_prefs(&settings)));
    let seed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(1);
    let mut queue = Queue::new(seed);
    queue.set_shuffle(settings.shuffle);
    queue.set_repeat(settings.repeat);
    let mut resume = None;
    if let Some(saved) = load_queue(&dir) {
        let current = queue.restore(saved.queue);
        resume = current.zip(saved.position_secs);
    }
    let shared = Arc::new(Shared {
        dir,
        sink,
        http: reqwest::Client::new(),
        throttle: Semaphore::new(MAX_REQUESTS),
        play_seq: AtomicU64::new(0),
        audio,
        tx,
        contents: std::sync::Mutex::new(HashMap::new()),
        lyrics: match lyrics_search::genius::Genius::new() {
            Ok(genius) => Some(LyricsSearcher::new(Arc::new(genius), LyricsOrigin::Genius)),
            Err(e) => {
                tracing::warn!("lyrics search unavailable: {e:?}");
                None
            }
        },
        history: std::sync::Mutex::new(History::default()),
        pending: AtomicUsize::new(0),
    });
    let mut core = Core {
        shared,
        credentials: None,
        session: None,
        settings,
        pending_browser: None,
        login_task: None,
        lyrics_task: None,
        queue,
        preload: None,
        preload_gen: 0,
        skipped: 0,
        position_ms,
        resume,
        heard: None,
        undo_task: None,
    };
    core.start_up().await;
    if !core.queue.is_empty() {
        core.emit_queue();
    }
    while let Some(msg) = rx.recv().await {
        match msg {
            Msg::Command(c) => core.handle(c).await,
            Msg::LoginDone(session) => core.logged_in(*session).await,
            Msg::BrowserLoginFailed(session, e) => {
                core.pending_browser = Some(*session);
                core.shared.fail(Failure::Login(e));
            }
            Msg::ContainerTracks { tracks, next: Some(next) } => core.add(tracks, next),
            Msg::ContainerTracks { tracks, next: None } => {
                if let Some(id) = core.replace_queue(tracks, 0) {
                    core.skipped = 0;
                    core.play_entry(id, false);
                } else {
                    core.emit_queue();
                }
            }
            Msg::Loaded { seq, preload, prepared } => core.loaded(seq, preload, prepared),
            Msg::LoadFailed { seq, preload, entry, track, auto, reason } => {
                core.load_failed(seq, preload, entry, track, auto, reason);
            }
            Msg::NowAt { seq, entry } => core.now_at(seq, entry),
            Msg::WantNext { seq } => core.want_next(seq),
            Msg::Ended { seq } => core.ended(seq),
            Msg::Shutdown => break,
        }
    }
    core.save_queue(true);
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
        self.emit_queue();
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
                let tx = self.shared.tx.clone();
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
                let shared = self.shared.clone();
                self.login_task = Some(tokio::spawn(async move {
                    let (mut session, login) = match Session::begin_device_login(&creds).await {
                        Ok(x) => x,
                        Err(e) => return shared.fail(Failure::Login(e.to_string())),
                    };
                    shared.emit(Event::DeviceLogin { url: login.url.clone(), code: login.user_code.clone() });
                    match session.finish_device_login(&login).await {
                        Ok(()) => {
                            let _ = shared.tx.send(Msg::LoginDone(Box::new(session)));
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
                self.shared.history.lock().unwrap().clear();
                self.queue.replace(Vec::new(), 0);
                self.emit_queue();
                for name in std::iter::once(SESSION_FILE).chain(OLD_SESSION_FILES) {
                    let _ = std::fs::remove_file(self.shared.dir.join(name));
                }
                Vault::new(&self.shared.dir).forget();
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
            Command::LyricsSearch { request, query } => {
                if let Some(task) = self.lyrics_task.take() {
                    task.abort();
                }
                let Some(session) = self.session.clone() else { return };
                if !self.settings.lyrics_online {
                    return self.shared.fail(Failure::LyricsSearch { request, reason: LyricsSearchFailure::OnlineOff });
                }
                let shared = self.shared.clone();
                self.lyrics_task = Some(tokio::spawn(async move {
                    let Some(searcher) = shared.lyrics.as_ref() else {
                        let reason = LyricsSearchFailure::SourceUnreachable("no HTTP client".to_owned());
                        return shared.fail(Failure::LyricsSearch { request, reason });
                    };
                    let finder = Arc::new(TidalFinder { shared: shared.clone(), session });
                    match searcher.search(&query, finder).await {
                        Ok(hits) => shared.emit(Event::LyricsSearchDone { request, query, hits }),
                        Err(reason) => shared.fail(Failure::LyricsSearch { request, reason }),
                    }
                }));
            }
            Command::Open { request, container } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.container_tracks_at(&container).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok((tracks, positions)) => shared.emit(Event::Opened { request, container, tracks, positions }),
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::OpenPage { request, page } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.page(&page).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(page) => shared.emit(Event::PageOpened { request, page }),
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::Lyrics(track) => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.lyrics(track.id).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(lyrics) => shared.emit(Event::Lyrics { track, lyrics }),
                        Err(e) => shared.fail(Failure::Lyrics(e)),
                    }
                });
            }
            Command::OpenRadio { request, seed } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        let mix = s.radio(&seed).await.map_err(|e| e.to_string())?;
                        let container = Container::Mix(mix);
                        let (tracks, positions) = s.container_tracks_at(&container).await.map_err(|e| e.to_string())?;
                        Ok::<_, String>(Event::Opened { request, container, tracks, positions })
                    }
                    .await;
                    match result {
                        Ok(event) => shared.emit(event),
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::OpenLink { request, link } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        Ok::<_, String>(match s.resolve(&link).await.map_err(|e| e.to_string())? {
                            Resolved::Container(container) => {
                                let (tracks, positions) =
                                    s.container_tracks_at(&container).await.map_err(|e| e.to_string())?;
                                Event::Opened { request, container, tracks, positions }
                            }
                            Resolved::Artist(artist) => {
                                let page = s.page(&PageRef::Artist(artist)).await.map_err(|e| e.to_string())?;
                                Event::PageOpened { request, page }
                            }
                            Resolved::Track(track) => Event::PageOpened {
                                request,
                                page: Page {
                                    title: track.title.clone(),
                                    sections: vec![Section { title: String::new(), entries: vec![Entry::Track(track)], more: None }],
                                    bio: None,
                                    artist: None,
                                },
                            },
                        })
                    }
                    .await;
                    match result {
                        Ok(event) => shared.emit(event),
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::PlayTracks { tracks, start } => {
                if let Some(id) = self.replace_queue(tracks, start) {
                    self.skipped = 0;
                    self.play_entry(id, false);
                } else {
                    self.emit_queue();
                }
            }
            Command::AddToQueue { tracks, next } => self.add(tracks, next),
            Command::AddContainerToQueue { container, next } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    match container_tracks(&shared, &session, &container).await {
                        Ok(tracks) => {
                            let _ = shared.tx.send(Msg::ContainerTracks { tracks, next: Some(next) });
                        }
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::PlayContainer(container) => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    match container_tracks(&shared, &session, &container).await {
                        Ok(tracks) => {
                            let _ = shared.tx.send(Msg::ContainerTracks { tracks, next: None });
                        }
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::OpenCollection { request, kind } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.collection(kind).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(listing) => shared.emit(Event::CollectionOpened { request, kind, listing }),
                        Err(reason) => shared.fail(Failure::OpenCollection { kind, reason }),
                    }
                });
            }
            Command::SetFavorite { item, on, name } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                let pending = Pending::start(&shared);
                tokio::spawn(async move {
                    let _pending = pending;
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.set_favorite(&item, on).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(()) => {
                            shared.record(Change::SetFavorite { item: item.clone(), on: !on, name });
                            shared.emit(Event::FavoriteSet { item, on });
                        }
                        Err(e) => shared.fail(Failure::Collection(e)),
                    }
                });
            }
            Command::ListOwnPlaylists { check } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    match own_playlists_with(&shared, &session, check).await {
                        Ok((choices, tracks)) => shared.emit(Event::OwnPlaylists { choices, tracks }),
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::RemoveTracksFromPlaylist { playlist, mut found } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                let pending = Pending::start(&shared);
                tokio::spawn(async move {
                    let _pending = pending;
                    // Highest first, so the positions still to go don't shift.
                    found.sort_unstable_by_key(|f| std::cmp::Reverse(f.0));
                    let mut positions = Vec::new();
                    let mut removed = Vec::new();
                    let mut failure = None;
                    for (index, track) in found {
                        let result = async {
                            let s = fresh(&shared, &session).await?;
                            let _permit = shared.throttle.acquire().await;
                            s.remove_from_playlist(&playlist.uuid, index as u64, track).await.map_err(|e| e.to_string())
                        }
                        .await;
                        match result {
                            Ok(Some(track)) => {
                                positions.push(index);
                                removed.push((index, track));
                            }
                            Ok(None) => {
                                failure = Some(Failure::PlaylistChanged { playlist: playlist.clone() });
                                break;
                            }
                            Err(e) => {
                                failure = Some(Failure::Collection(e));
                                break;
                            }
                        }
                    }
                    if !positions.is_empty() {
                        removed.reverse();
                        shared.record(Change::InsertTracks { playlist: playlist.clone(), tracks: removed });
                        shared.emit(Event::RemovedTracks { playlist, positions });
                    }
                    if let Some(f) = failure {
                        shared.fail(f);
                    }
                });
            }
            Command::CreateFolder { name, playlists } => self.folder_write(move |s| {
                Box::pin(async move {
                    let folder = s.create_folder(&name).await?;
                    if !playlists.is_empty() {
                        let uuids: Vec<String> = playlists.iter().map(|p| p.uuid.clone()).collect();
                        s.move_to_folder(&uuids, Some(&folder.id)).await?;
                    }
                    Ok((FolderChange::Created { folder, playlists }, None))
                })
            }),
            Command::RenameFolder { folder, name } => self.folder_write(move |s| {
                Box::pin(async move {
                    s.rename_folder(&folder.id, &name).await?;
                    let back = Change::RenameFolder { folder: FolderItem { name: name.clone(), ..folder.clone() }, name: folder.name.clone() };
                    Ok((FolderChange::Renamed { folder, name }, Some(back)))
                })
            }),
            Command::DeleteFolder(folder) => self.folder_write(move |s| {
                Box::pin(async move {
                    let playlists = s.delete_folder(&folder.id).await?;
                    let change = FolderChange::Deleted { folder: folder.clone(), moved: playlists.len() };
                    Ok((change, Some(Change::MakeFolder { name: folder.name, playlists, was: Some(folder.id) })))
                })
            }),
            Command::MoveToFolder { playlists, to } => self.folder_write(move |s| {
                Box::pin(async move {
                    let uuids: Vec<String> = playlists.iter().map(|p| p.uuid.clone()).collect();
                    s.move_to_folder(&uuids, to.as_ref().map(|f| f.id.as_str())).await?;
                    Ok((FolderChange::Moved { playlists, to }, None))
                })
            }),
            Command::AddToPlaylist { playlist, tracks } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                let pending = Pending::start(&shared);
                tokio::spawn(async move {
                    let _pending = pending;
                    add_to_playlist(&shared, &session, playlist, tracks).await;
                });
            }
            Command::CreatePlaylist { title, tracks } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                let pending = Pending::start(&shared);
                tokio::spawn(async move {
                    let _pending = pending;
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.create_playlist(&title).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(playlist) => {
                            shared.record(Change::DeletePlaylist { playlist: playlist.clone(), folder: None });
                            shared.emit(Event::PlaylistCreated(playlist.clone()));
                            if let Some(tracks) = tracks {
                                add_to_playlist(&shared, &session, playlist, tracks).await;
                            }
                        }
                        Err(e) => shared.fail(Failure::Collection(e)),
                    }
                });
            }
            Command::RemoveFromPlaylist { playlist, index, track } => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                let pending = Pending::start(&shared);
                tokio::spawn(async move {
                    let _pending = pending;
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.remove_from_playlist(&playlist.uuid, index as u64, track.id).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(Some(_)) => {
                            shared.record(Change::InsertTracks { playlist: playlist.clone(), tracks: vec![(index, track.clone())] });
                            shared.emit(Event::RemovedFromPlaylist { playlist, index, track });
                        }
                        Ok(None) => shared.fail(Failure::PlaylistChanged { playlist }),
                        Err(e) => shared.fail(Failure::Collection(e)),
                    }
                });
            }
            Command::PlayEntry(id) => {
                if self.queue.get(id).is_some() {
                    self.skipped = 0;
                    self.play_entry(id, false);
                }
            }
            Command::RemoveEntry(id) => {
                // The track playing plays on; the queue just no longer holds it.
                self.take_from_queue(&[id]);
            }
            Command::ClearQueue { keep_current } => {
                let ids = if keep_current {
                    self.queue.others()
                } else {
                    self.queue.entries().iter().map(|e| e.id).collect()
                };
                self.take_from_queue(&ids);
            }
            Command::Undo => self.step(false),
            Command::Redo => self.step(true),
            Command::PlaylistDetails(playlist) => {
                let Some(session) = self.session.clone() else { return };
                let shared = self.shared.clone();
                tokio::spawn(async move {
                    let result = async {
                        let s = fresh(&shared, &session).await?;
                        let _permit = shared.throttle.acquire().await;
                        s.playlist_details(&playlist.uuid).await.map_err(|e| e.to_string())
                    }
                    .await;
                    match result {
                        Ok(details) => shared.emit(Event::PlaylistDetails { playlist, details }),
                        Err(e) => shared.fail(Failure::Open(e)),
                    }
                });
            }
            Command::EditPlaylist { playlist, to } => self.change(Change::EditPlaylist { playlist, to }),
            Command::DeletePlaylist { playlist, folder } => self.change(Change::DeletePlaylist { playlist, folder }),
            Command::Next => match self.queue.after_current() {
                Some(id) => {
                    self.skipped = 0;
                    self.play_entry(id, false);
                }
                None => self.shared.emit(Event::QueueEdge { forward: true }),
            },
            Command::Previous => {
                let position = self.position_ms.load(Ordering::Relaxed);
                let playing = position != NO_POSITION;
                if playing && position as f64 / 1000.0 > RESTART_SECS {
                    let _ = self.shared.audio.send(AudioCmd::SeekTo(0.0));
                } else if let Some(id) = self.queue.before_current() {
                    self.skipped = 0;
                    self.play_entry(id, false);
                } else if playing {
                    let _ = self.shared.audio.send(AudioCmd::SeekTo(0.0));
                } else {
                    self.shared.emit(Event::QueueEdge { forward: false });
                }
            }
            Command::TogglePause => {
                let _ = self.shared.audio.send(AudioCmd::TogglePause);
            }
            Command::Stop => self.stop(),
            Command::SeekBy(secs) => {
                let _ = self.shared.audio.send(AudioCmd::SeekBy(secs));
            }
            Command::SeekTo(secs) => {
                let _ = self.shared.audio.send(AudioCmd::SeekTo(secs));
            }
            Command::SetShuffle(on) => {
                self.queue.set_shuffle(on);
                self.settings.shuffle = on;
                self.save_settings();
                self.queue_changed();
            }
            Command::SetRepeat(repeat) => {
                self.queue.set_repeat(repeat);
                self.settings.repeat = repeat;
                self.save_settings();
                self.queue_changed();
            }
            Command::SetQuality(q) => {
                self.settings.quality = q;
                self.save_settings();
                // A track preloaded at the old tier would play at it.
                self.drop_preload();
            }
            Command::SetCollectionKind(kind) => {
                self.settings.collection_kind = kind;
                self.save_settings();
            }
            Command::SetVolume(v) => {
                let v = v.clamp(0.0, 1.0);
                self.settings.volume = v;
                let _ = self.shared.audio.send(AudioCmd::Volume(v));
                self.save_settings();
            }
            Command::SetOutput(prefs) => {
                self.settings.output_device = prefs.device.clone();
                let _ = self.shared.audio.send(AudioCmd::Output(prefs));
                self.save_settings();
            }
            Command::SetUpdates { check, channel } => {
                self.settings.check_for_updates = check;
                self.settings.update_channel = channel;
                self.save_settings();
            }
            Command::SetLayout(layout) => {
                self.settings.layout = layout;
                self.save_settings();
            }
            Command::SetLyricsSearch { enabled, online } => {
                self.settings.lyrics_search = enabled;
                self.settings.lyrics_online = online;
                self.save_settings();
            }
            Command::SetShortcutsFollowPlaying(on) => {
                self.settings.shortcuts_follow_playing = on;
                self.save_settings();
            }
            Command::QueryPosition => {
                let _ = self.shared.audio.send(AudioCmd::Position);
            }
        }
    }

    fn add(&mut self, tracks: Vec<TrackItem>, next: bool) {
        let count = tracks.len();
        if count == 0 {
            return;
        }
        if next {
            self.queue.insert_next(tracks);
        } else {
            self.queue.append(tracks);
        }
        self.queue_changed();
        self.shared.emit(Event::Added { count, next });
    }

    /// Starts resolving `entry` to play it now. `auto` when the queue moved on by itself,
    /// so a track that can't be played is skipped rather than ending playback.
    fn play_entry(&mut self, entry: u64, auto: bool) {
        let Some(session) = self.session.clone() else { return };
        let Some(track) = self.queue.get(entry).map(|e| e.item.clone()) else { return };
        let shared = self.shared.clone();
        let seq = shared.play_seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.preload = None;
        self.queue.set_current(entry);
        self.emit_queue();
        let quality = self.settings.quality;
        shared.emit(Event::Loading(track.clone()));
        tokio::spawn(async move {
            let msg = match load(&shared, &session, seq, quality, entry, &track).await {
                Ok(Some(prepared)) => Msg::Loaded { seq, preload: None, prepared },
                Ok(None) => return,
                Err(reason) => Msg::LoadFailed { seq, preload: None, entry, track, auto, reason },
            };
            let _ = shared.tx.send(msg);
        });
    }

    fn loaded(&mut self, seq: u64, preload: Option<u64>, prepared: Prepared) {
        if seq != self.shared.seq() {
            return;
        }
        match preload {
            None => {
                let resume = self.resume.take().filter(|(entry, _)| *entry == prepared.entry).map(|(_, secs)| secs);
                let _ = self.shared.audio.send(AudioCmd::Start { seq, prepared });
                if let Some(secs) = resume {
                    let _ = self.shared.audio.send(AudioCmd::SeekTo(secs));
                }
            }
            Some(generation) => {
                let wanted = self.preload == Some((generation, prepared.entry))
                    && self.queue.upcoming() == Some(prepared.entry);
                if wanted {
                    let _ = self.shared.audio.send(AudioCmd::SetNext { seq, prepared });
                }
            }
        }
    }

    fn load_failed(&mut self, seq: u64, preload: Option<u64>, entry: u64, track: TrackItem, auto: bool, reason: PlayFailure) {
        if seq != self.shared.seq() {
            return;
        }
        if preload.is_some() {
            // It's tried again, and reported, when the current track ends.
            tracing::info!("preloading track {}: {reason:?}", track.id);
            if self.preload.is_some_and(|(_, e)| e == entry) {
                self.preload = None;
            }
            return;
        }
        // A format nothing here can play fails for every track alike: skipping on would
        // only ask TIDAL for each of them in turn.
        let skip = auto && !matches!(reason, PlayFailure::Unsupported(_));
        self.shared.fail(Failure::Play { track, reason });
        if skip && self.skipped < self.queue.len() {
            self.skipped += 1;
            if let Some(next) = self.queue.after_current() {
                self.play_entry(next, true);
                return;
            }
        }
        self.queue.leave_current();
        self.emit_queue();
        // A track still playing (one left for this) becomes the current one again.
        let _ = self.shared.audio.send(AudioCmd::Adopt { seq });
    }

    fn now_at(&mut self, seq: u64, entry: u64) {
        if seq != self.shared.seq() {
            return;
        }
        self.skipped = 0;
        self.heard = Some(entry);
        if self.preload.is_some_and(|(_, e)| e == entry) {
            self.preload = None;
        }
        if self.queue.current_id() != Some(entry) {
            if !self.queue.set_current(entry) {
                // Removed while it was being preloaded; it plays anyway.
                self.queue.leave_current();
            }
            self.emit_queue();
        }
    }

    fn want_next(&mut self, seq: u64) {
        if seq != self.shared.seq() || self.preload.is_some() {
            return;
        }
        let Some(entry) = self.queue.upcoming() else { return };
        let Some(session) = self.session.clone() else { return };
        let Some(track) = self.queue.get(entry).map(|e| e.item.clone()) else { return };
        self.preload_gen += 1;
        let generation = self.preload_gen;
        self.preload = Some((generation, entry));
        let shared = self.shared.clone();
        let quality = self.settings.quality;
        tracing::info!("preloading track {}", track.id);
        tokio::spawn(async move {
            let msg = match load(&shared, &session, seq, quality, entry, &track).await {
                Ok(Some(prepared)) => Msg::Loaded { seq, preload: Some(generation), prepared },
                Ok(None) => return,
                Err(reason) => Msg::LoadFailed { seq, preload: Some(generation), entry, track, auto: true, reason },
            };
            let _ = shared.tx.send(msg);
        });
    }

    fn ended(&mut self, seq: u64) {
        if seq != self.shared.seq() {
            return;
        }
        match self.queue.upcoming() {
            Some(next) => self.play_entry(next, true),
            None => {
                if let Some(entry) = self.queue.current() {
                    self.shared.emit(Event::Finished(entry.item.clone()));
                }
                self.heard = None;
                self.queue.leave_current();
                self.emit_queue();
            }
        }
    }

    /// After the queue changed: tells the front end, and forgets a preloaded track that
    /// is no longer the one to follow.
    fn queue_changed(&mut self) {
        if self.preload.is_some_and(|(_, entry)| self.queue.upcoming() != Some(entry)) {
            self.drop_preload();
        }
        self.emit_queue();
    }

    fn drop_preload(&mut self) {
        self.preload = None;
        let _ = self.shared.audio.send(AudioCmd::ClearNext);
    }

    /// Writes the queue down for the next run; `closing` adds the place in the current track.
    fn save_queue(&self, closing: bool) {
        let ms = self.position_ms.load(Ordering::Relaxed);
        let position_secs = (closing && ms != NO_POSITION && self.queue.current().is_some())
            .then(|| ms as f64 / 1000.0)
            .filter(|secs| {
                let length = self.queue.current().map_or(0.0, |e| e.item.duration_secs as f64);
                *secs > RESUME_MARGIN_SECS && *secs < length - RESUME_MARGIN_SECS
            });
        let saved = SavedQueue { queue: self.queue.save(), position_secs };
        let written = serde_json::to_vec(&saved)
            .map_err(std::io::Error::other)
            .and_then(|bytes| crate::files::write_atomically(&self.shared.dir.join(QUEUE_FILE), &bytes));
        if let Err(e) = written {
            tracing::warn!("saving the queue: {e}");
        }
    }

    fn emit_queue(&self) {
        self.save_queue(false);
        self.shared.emit(Event::Queue(QueueView {
            rows: self.queue.entries().iter().map(|e| QueueRow { id: e.id, track: e.item.clone() }).collect(),
            current: self.queue.current_id(),
            shuffle: self.queue.shuffle(),
            repeat: self.queue.repeat(),
        }));
    }

    fn stop(&mut self) {
        self.shared.play_seq.fetch_add(1, Ordering::SeqCst);
        self.heard = None;
        self.preload = None;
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

    /// Runs one change to the playlist folders and reports it.
    /// Runs one change to the playlist folders and reports it, and keeps it for Undo if
    /// the work says how to take it back.
    fn folder_write<F>(&self, work: F)
    where
        F: for<'a> FnOnce(
                &'a Session,
            ) -> std::pin::Pin<
                Box<dyn std::future::Future<Output = Result<(FolderChange, Option<Change>), crate::TidalError>> + Send + 'a>,
            > + Send
            + 'static,
    {
        let Some(session) = self.session.clone() else { return };
        let shared = self.shared.clone();
        let pending = Pending::start(&shared);
        tokio::spawn(async move {
            let _pending = pending;
            let result = async {
                let s = fresh(&shared, &session).await?;
                let _permit = shared.throttle.acquire().await;
                work(&s).await.map_err(|e| e.to_string())
            }
            .await;
            match result {
                Ok((change, back)) => {
                    if let Some(back) = back {
                        shared.record(back);
                    }
                    shared.emit(Event::FoldersChanged(change));
                }
                Err(e) => shared.fail(Failure::Collection(e)),
            }
        });
    }

    fn save_settings(&self) {
        if let Err(e) = self.settings.save(&self.shared.dir) {
            self.shared.fail(Failure::Settings(e.to_string()));
        }
    }
}

/// Refreshes the access token if it's about to run out, and saves the session if it did.
/// Fetches the tracks if they're a container's, then adds them to the playlist's end.
async fn add_to_playlist(shared: &Shared, session: &RwLock<Session>, playlist: PlaylistItem, tracks: TrackSource) {
    let tracks = match tracks {
        TrackSource::Tracks(t) => t,
        TrackSource::Container(c) => match container_tracks(shared, session, &c).await {
            Ok(t) => t,
            Err(e) => return shared.fail(Failure::Open(e)),
        },
    };
    let ids: Vec<u64> = tracks.iter().map(|t| t.id).collect();
    if ids.is_empty() {
        return;
    }
    let result = async {
        let s = fresh(shared, session).await?;
        let _permit = shared.throttle.acquire().await;
        s.add_to_playlist(&playlist.uuid, &ids).await.map_err(|e| e.to_string())
    }
    .await;
    match result {
        Ok(length) => {
            let at = (length as usize).saturating_sub(tracks.len());
            let tracks = tracks.into_iter().enumerate().map(|(i, t)| (at + i, t)).collect();
            shared.record(Change::RemoveTracks { playlist: playlist.clone(), tracks });
            shared.emit(Event::AddedToPlaylist { playlist, count: ids.len(), length });
        }
        Err(e) => shared.fail(Failure::Collection(e)),
    }
}

/// The user's own playlists, and with `check`, where its tracks are in each. A playlist's
/// tracks are read once and kept until its stamp changes, one request per page at a time.
async fn own_playlists_with(
    shared: &Shared,
    session: &RwLock<Session>,
    check: Option<TrackSource>,
) -> Result<(Vec<PlaylistChoice>, Vec<TrackItem>), String> {
    let tracks = match check {
        None => Vec::new(),
        Some(TrackSource::Tracks(t)) => t,
        Some(TrackSource::Container(c)) => container_tracks(shared, session, &c).await?,
    };
    let wanted: HashSet<u64> = tracks.iter().map(|t| t.id).collect();
    let s = fresh(shared, session).await?;
    let stamped = {
        let _permit = shared.throttle.acquire().await;
        s.own_playlists_stamped().await.map_err(|e| e.to_string())?
    };
    let mut choices = Vec::with_capacity(stamped.len());
    for (playlist, stamp) in stamped {
        let found = if wanted.is_empty() {
            Vec::new()
        } else {
            let known = shared.contents.lock().unwrap().get(&playlist.uuid).filter(|(st, _)| *st == stamp).map(|(_, c)| c.clone());
            let contents = match known {
                Some(c) => c,
                None => {
                    let _permit = shared.throttle.acquire().await;
                    let (in_it, positions) =
                        s.container_tracks_at(&Container::Playlist(playlist.clone())).await.map_err(|e| e.to_string())?;
                    let contents: Vec<(usize, u64)> = positions.into_iter().zip(in_it.iter().map(|t| t.id)).collect();
                    shared.contents.lock().unwrap().insert(playlist.uuid.clone(), (stamp, contents.clone()));
                    contents
                }
            };
            contents.into_iter().filter(|(_, id)| wanted.contains(id)).collect()
        };
        choices.push(PlaylistChoice { playlist, found });
    }
    Ok((choices, tracks))
}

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

/// TIDAL's track search for the lyrics search, through the same login and throttle as
/// everything else.
struct TidalFinder {
    shared: Arc<Shared>,
    session: Arc<RwLock<Session>>,
}

impl TrackFinder for TidalFinder {
    fn find<'a>(&'a self, query: &'a str) -> BoxFuture<'a, Result<Vec<TrackItem>, String>> {
        Box::pin(async move {
            let s = fresh(&self.shared, &self.session).await?;
            let _permit = self.shared.throttle.acquire().await;
            s.search_track_items(query, lyrics_search::CANDIDATES_PER_SONG).await.map_err(|e| e.to_string())
        })
    }
}

async fn container_tracks(
    shared: &Shared,
    session: &RwLock<Session>,
    container: &Container,
) -> Result<Vec<TrackItem>, String> {
    let s = fresh(shared, session).await?;
    let _permit = shared.throttle.acquire().await;
    s.container_tracks(container).await.map_err(|e| e.to_string())
}

/// Resolves a track at the best tier that works and opens its stream. `None` when a newer
/// play or a stop made it pointless.
async fn load(
    shared: &Shared,
    session: &RwLock<Session>,
    seq: u64,
    requested: Quality,
    entry: u64,
    track: &TrackItem,
) -> Result<Option<Prepared>, PlayFailure> {
    let superseded = || shared.seq() != seq;
    let s = fresh(shared, session).await.map_err(PlayFailure::Other)?;
    let mut tier = Some(requested);
    let mut unsupported = None;
    while let Some(q) = tier {
        if superseded() {
            return Ok(None);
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
                    return Ok(None);
                }
                let (source, inspection) = tidality_player::inspect(source);
                return Ok(Some(Prepared { entry, track: track.clone(), source, requested, granted, inspection }));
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

fn output_prefs(settings: &Settings) -> OutputPrefs {
    OutputPrefs { device: settings.output_device.clone() }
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
    let vault = Vault::new(dir);
    for name in std::iter::once(SESSION_FILE).chain(OLD_SESSION_FILES) {
        let path = dir.join(name);
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        match Session::from_json(&vault.open(&text)) {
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

/// Writes the login, its tokens going to the system's credential store.
fn save_session(dir: &Path, session: &Session) {
    let json = Vault::new(dir).seal(&session.to_json());
    if let Err(e) = crate::files::write_atomically(&dir.join(SESSION_FILE), json.as_bytes()) {
        tracing::warn!("saving the login: {e}");
    }
}

enum AudioCmd {
    Start { seq: u64, prepared: Prepared },
    /// The track to follow the current one.
    SetNext { seq: u64, prepared: Prepared },
    /// Forget the track handed over to follow, if it hasn't started.
    ClearNext,
    /// A track asked for couldn't be loaded, and whatever still plays is now the current
    /// one again: it carries on under `seq`, and says which entry it is.
    Adopt { seq: u64 },
    TogglePause,
    Stop,
    Volume(f32),
    /// Where the next output stream opens.
    Output(OutputPrefs),
    Position,
    SeekBy(f64),
    SeekTo(f64),
    Quit,
}

/// Owns the output stream. cpal's stream isn't `Send` on every platform, so it lives on
/// one thread from start to end.
struct AudioThread {
    tx: std_mpsc::Sender<AudioCmd>,
    thread: JoinHandle<()>,
}

impl AudioThread {
    fn spawn(sink: Arc<dyn EventSink>, core: mpsc::UnboundedSender<Msg>, position: Arc<AtomicU64>) -> Self {
        let (tx, rx) = std_mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("audio".into())
            .spawn(move || Audio { sink, core, position, ..Audio::default() }.run(&rx))
            .expect("spawning the audio thread");
        Self { tx, thread }
    }

    fn stop(self) {
        let _ = self.tx.send(AudioCmd::Quit);
        let _ = self.thread.join();
    }
}

/// A track's details, kept beside the playback that plays it.
struct Meta {
    entry: u64,
    track: TrackItem,
    requested: Quality,
    granted: Option<Quality>,
    inspection: Option<InspectionSlot>,
    /// The inspection was sent on.
    inspected: bool,
}

impl Meta {
    fn of(p: &Prepared) -> Self {
        Self {
            entry: p.entry,
            track: p.track.clone(),
            requested: p.requested,
            granted: p.granted,
            inspection: p.inspection.clone(),
            inspected: false,
        }
    }
}

struct Audio {
    sink: Arc<dyn EventSink>,
    core: mpsc::UnboundedSender<Msg>,
    position: Arc<AtomicU64>,
    playback: Option<Playback>,
    current: Option<Meta>,
    /// Handed to the playback, to follow without a gap.
    queued: Option<Meta>,
    /// To follow in a new output stream: its format differs.
    fallback: Option<Prepared>,
    /// The engine was asked for the next track.
    asked: bool,
    paused: bool,
    volume: f32,
    prefs: OutputPrefs,
    /// When it last looked whether the chosen device is back, while playing elsewhere.
    looked_for_device: Instant,
    seq: u64,
}

impl Default for Audio {
    fn default() -> Self {
        Self {
            sink: Arc::new(NoSink),
            core: mpsc::unbounded_channel().0,
            position: Arc::default(),
            playback: None,
            current: None,
            queued: None,
            fallback: None,
            asked: false,
            paused: false,
            volume: 0.5,
            prefs: OutputPrefs::default(),
            looked_for_device: Instant::now(),
            seq: 0,
        }
    }
}

struct NoSink;

impl EventSink for NoSink {
    fn send(&self, _: Event) {}
}

impl Audio {
    fn run(mut self, rx: &std_mpsc::Receiver<AudioCmd>) {
        loop {
            match rx.recv_timeout(AUDIO_TICK) {
                Ok(AudioCmd::Start { seq, prepared }) => {
                    if seq < self.seq {
                        continue;
                    }
                    self.seq = seq;
                    self.start(prepared);
                }
                Ok(AudioCmd::SetNext { seq, prepared }) => {
                    if seq != self.seq {
                        continue;
                    }
                    self.set_next(prepared);
                }
                Ok(AudioCmd::ClearNext) => {
                    if let Some(p) = &self.playback
                        && p.take_next().is_some()
                    {
                        self.queued = None;
                    }
                    self.fallback = None;
                    self.asked = false;
                }
                Ok(AudioCmd::Adopt { seq }) => {
                    if seq > self.seq
                        && let Some(entry) = self.current.as_ref().map(|m| m.entry)
                    {
                        self.seq = seq;
                        // What was lined up to follow belonged to the old order of things.
                        if let Some(p) = &self.playback {
                            p.take_next();
                        }
                        self.queued = None;
                        self.fallback = None;
                        self.asked = false;
                        let _ = self.core.send(Msg::NowAt { seq, entry });
                    }
                }
                Ok(AudioCmd::TogglePause) => {
                    if let Some(p) = &self.playback {
                        self.paused = !self.paused;
                        p.set_paused(self.paused);
                        self.sink.send(Event::Paused(self.paused));
                    }
                }
                Ok(AudioCmd::Stop) => {
                    // Loads still on their way are dropped by the engine, which bumped
                    // its sequence number for the stop.
                    if self.end().is_some() {
                        self.sink.send(Event::Stopped);
                    }
                }
                Ok(AudioCmd::Output(prefs)) => {
                    self.prefs = prefs;
                    // At once, not with the next track: a gapless album never opens another.
                    if let Some(p) = &self.playback
                        && tidality_player::wanted_device(&self.prefs, &p.output().device_name).is_some()
                    {
                        self.move_output(false);
                    }
                }
                Ok(AudioCmd::Volume(v)) => {
                    self.volume = v;
                    if let Some(p) = &self.playback {
                        p.set_volume(v);
                    }
                }
                Ok(AudioCmd::Position) => self.sink.send(match &self.playback {
                    Some(p) => Event::Position { secs: Some(p.position_secs()), duration: p.duration_secs() },
                    None => Event::Position { secs: None, duration: None },
                }),
                Ok(AudioCmd::SeekBy(secs)) => {
                    if let Some(p) = &self.playback {
                        p.seek_by(secs);
                    }
                }
                Ok(AudioCmd::SeekTo(secs)) => {
                    if let Some(p) = &self.playback {
                        p.seek_to(secs);
                    }
                }
                Ok(AudioCmd::Quit) | Err(std_mpsc::RecvTimeoutError::Disconnected) => break,
                Err(std_mpsc::RecvTimeoutError::Timeout) => {}
            }
            self.tick();
        }
    }

    /// A new output stream for `prepared`, replacing whatever played.
    fn start(&mut self, prepared: Prepared) {
        // Stop the old track before the new one opens the device.
        self.end();
        let meta = Meta::of(&prepared);
        match Playback::start(prepared.source, self.volume, &self.prefs) {
            Ok(playback) => {
                self.announce(&playback, &meta, false);
                self.playback = Some(playback);
                self.current = Some(meta);
            }
            Err(e) => self.sink.send(Event::Failed(Failure::Play {
                track: meta.track,
                reason: PlayFailure::Other(e.to_string()),
            })),
        }
    }

    fn set_next(&mut self, prepared: Prepared) {
        let Some(playback) = &self.playback else {
            return self.start(prepared);
        };
        let meta = Meta::of(&prepared);
        match playback.set_next(prepared.source) {
            Ok(()) => {
                tracing::info!("track {} handed over to follow without a gap", meta.track.id);
                self.queued = Some(meta);
                self.fallback = None;
            }
            Err(source) => {
                tracing::info!("track {} needs a new output stream (other format)", meta.track.id);
                self.queued = None;
                self.fallback = Some(Prepared { source, ..prepared });
            }
        }
    }

    /// Drops the playback and everything waiting to follow it. Returns what played.
    fn end(&mut self) -> Option<Meta> {
        self.playback = None;
        self.queued = None;
        self.fallback = None;
        self.asked = false;
        self.paused = false;
        self.position.store(NO_POSITION, Ordering::Relaxed);
        self.current.take()
    }

    fn announce(&self, playback: &Playback, meta: &Meta, gapless: bool) {
        let f = playback.format();
        let o = playback.output();
        self.sink.send(Event::Playing(NowPlaying {
            track: meta.track.clone(),
            entry: meta.entry,
            requested: meta.requested,
            granted: meta.granted,
            format: AudioFormat {
                codec: f.codec,
                sample_rate: f.sample_rate,
                channels: f.channels,
                bits_per_sample: f.bits_per_sample,
            },
            output: AudioOutput { device: o.device_name.clone(), device_rate: o.device_rate },
            gapless,
            inspection: None,
        }));
        let _ = self.core.send(Msg::NowAt { seq: self.seq, entry: meta.entry });
    }

    /// Reopens the output where the settings say (or on the default), carrying on.
    /// `lost`: the old stream stopped by itself.
    fn move_output(&mut self, lost: bool) {
        let Some(playback) = self.playback.as_mut() else { return };
        let from = playback.output().device_name.clone();
        match playback.switch_output(&self.prefs) {
            Ok(()) => {
                let o = playback.output();
                tracing::info!("output moved from {from} to {}", o.device_name);
                let gone = (lost && o.device_name != from).then_some(from);
                self.sink.send(Event::Output(OutputChange::Moved {
                    to: AudioOutput { device: o.device_name.clone(), device_rate: o.device_rate },
                    gone,
                }));
            }
            Err(e) if lost => {
                self.sink.send(Event::Failed(Failure::Audio(e.to_string())));
                self.end();
            }
            Err(e) => self.sink.send(Event::Output(OutputChange::Failed {
                device: self.prefs.device.clone(),
                reason: e.to_string(),
            })),
        }
    }

    fn tick(&mut self) {
        let Some(playback) = &self.playback else { return };
        if playback.output_lost() {
            self.move_output(true);
            return;
        }
        // Playing elsewhere since the chosen device went: back to it when it's there.
        if self.prefs.device.as_ref().is_some_and(|d| *d != playback.output().device_name)
            && self.looked_for_device.elapsed() >= LOOK_FOR_DEVICE
        {
            self.looked_for_device = Instant::now();
            if tidality_player::wanted_device(&self.prefs, &playback.output().device_name).is_some() {
                self.move_output(false);
                return;
            }
        }
        let Some(playback) = &self.playback else { return };
        if let Some(e) = playback.error() {
            self.sink.send(Event::Failed(Failure::Audio(e)));
            self.end();
            return;
        }
        if playback.poll_transition()
            && let Some(meta) = self.queued.take()
        {
            tracing::info!(
                "track {} follows without a gap ({} underruns in this output so far)",
                meta.track.id,
                playback.underruns()
            );
            self.announce(playback, &meta, true);
            self.current = Some(meta);
            self.asked = false;
        }
        if let Some(meta) = self.current.as_mut()
            && !meta.inspected
            && let Some(inspection) = meta.inspection.as_ref().and_then(InspectionSlot::get)
        {
            meta.inspected = true;
            tracing::info!("track {} inspected: {inspection:?}", meta.track.id);
            self.sink.send(Event::Inspected { entry: meta.entry, inspection });
        }
        if playback.is_finished() {
            match self.fallback.take() {
                Some(next) => self.start(next),
                None => {
                    self.end();
                    let _ = self.core.send(Msg::Ended { seq: self.seq });
                }
            }
            return;
        }
        let position = playback.position_secs();
        self.position.store((position * 1000.0) as u64, Ordering::Relaxed);
        let near_end = playback.duration_secs().is_some_and(|d| d - position < PRELOAD_SECS);
        if near_end && !self.asked && self.queued.is_none() && self.fallback.is_none() {
            self.asked = true;
            let _ = self.core.send(Msg::WantNext { seq: self.seq });
        }
    }
}
