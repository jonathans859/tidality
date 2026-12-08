//! The main window.
//!
//! One frame whose panel shows one view at a time: the login, or search and playback.
//! Views are swapped by showing and hiding their controls, so hidden ones drop out of the
//! tab order and the accessibility tree. Everything here runs on the GUI thread; the engine,
//! the system-wide hotkeys and the media keys answer through one channel that a timer
//! drains.

mod add_to_playlist;
mod edit_playlist;
mod items;
pub(crate) use items::Adding;
mod settings;

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};

use live_region::Priority;
use quiet_list::{QuietList, Select};
use souvlaki::{MediaControlEvent, SeekDirection};
use tidality_core::{
    ArtistItem, CantUndo, CollectionKind, Command, Container, Engine, Entry, Event as CoreEvent, EventSink, OutputChange,
    Failure, Favorite, FolderItem, Link, Listing, LyricsHit, NowPlaying, Page, PageLink, Quality, QueueView, Repeat, SearchResults, Settings,
    TrackItem, TrackSource,
};
use ship_shape::UpdaterConfig;
use wx_utils::global_hotkeys::GlobalHotkeys;
#[cfg(target_os = "windows")]
use wxdragon::accessible::{AccObjectType, Accessible};
use wxdragon::prelude::*;

use crate::keymap::{Action, Keymap};
use crate::media::Media;
use crate::strings as s;
use crate::updates;

const ID_LOG_OUT: i32 = ID_HIGHEST + 1;
const ID_EXIT: i32 = ID_HIGHEST + 2;
const ID_SHORTCUTS: i32 = ID_HIGHEST + 3;
const ID_CLEAR_QUEUE: i32 = ID_HIGHEST + 4;
const ID_CHECK_UPDATES: i32 = ID_HIGHEST + 5;
/// wxWidgets' `wxID_PREFERENCES`, which wxDragon doesn't name: on macOS it puts Settings in
/// the application menu, with Cmd+Comma.
const ID_SETTINGS: i32 = 5022;
/// Four ids from here, in `Quality::ALL_BEST_FIRST` order.
const ID_QUALITY: i32 = ID_HIGHEST + 30;
/// One id per action from here, in `Action::ALL` order.
const ID_ACTION: i32 = ID_HIGHEST + 100;

/// Volume steps, in percent.
const VOLUME_STEP: i32 = 5;
const VOLUME_STEP_LITTLE: i32 = 1;
const SEEK_SHORT: f64 = 5.0;
const SEEK_LONG: f64 = 30.0;
/// How long a seek from the position slider stands in for the position, while the audio
/// thread gets there.
const SEEK_SETTLE: Duration = Duration::from_millis(1500);
/// `EVENT_OBJECT_VALUECHANGE`.
#[cfg(target_os = "windows")]
const VALUE_CHANGE: u32 = 0x800E;
const PAD: i32 = 6;
/// How often the channel is drained.
const POLL_MS: i32 = 50;
/// The queue list's row for "empty"; entry ids start at 1.
const NO_ENTRY: u64 = 0;

fn action_id(action: Action) -> i32 {
    ID_ACTION + Action::ALL.iter().position(|a| *a == action).unwrap_or(0) as i32
}

fn action_of(id: i32) -> Option<Action> {
    usize::try_from(id - ID_ACTION).ok().and_then(|i| Action::ALL.get(i).copied())
}

/// Everything the GUI thread is told, from wherever.
enum Incoming {
    Core(Box<CoreEvent>),
    Hotkey(Action),
    Media(MediaControlEvent),
    /// What a copy started later was given (see `main`), or this copy at its start.
    Ring(Vec<String>),
    /// The quiet check at start found this version.
    UpdateFound(String),
}

struct Forward(Sender<Incoming>);

impl EventSink for Forward {
    fn send(&self, event: CoreEvent) {
        let _ = self.0.send(Incoming::Core(Box::new(event)));
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Kind {
    Tracks,
    Albums,
    Artists,
    Playlists,
}

impl Kind {
    const ALL: [Kind; 4] = [Kind::Tracks, Kind::Albums, Kind::Artists, Kind::Playlists];

    fn index(self) -> usize {
        self as usize
    }

    fn collection(self) -> CollectionKind {
        match self {
            Kind::Tracks => CollectionKind::Tracks,
            Kind::Albums => CollectionKind::Albums,
            Kind::Artists => CollectionKind::Artists,
            Kind::Playlists => CollectionKind::Playlists,
        }
    }

    fn of(kind: CollectionKind) -> Kind {
        match kind {
            CollectionKind::Tracks => Kind::Tracks,
            CollectionKind::Albums => Kind::Albums,
            CollectionKind::Artists => Kind::Artists,
            CollectionKind::Playlists => Kind::Playlists,
        }
    }

    fn action(self) -> Action {
        match self {
            Kind::Tracks => Action::ShowTracks,
            Kind::Albums => Action::ShowAlbums,
            Kind::Artists => Action::ShowArtists,
            Kind::Playlists => Action::ShowPlaylists,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum View {
    /// Waiting for the engine to say whether anyone is logged in.
    Starting,
    Login,
    Main,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Login {
    /// The two login buttons.
    Idle,
    /// A login is being prepared.
    Waiting,
    /// The browser login's address is showing, waiting for the pasted redirect.
    Browser,
    /// The redirect went to TIDAL.
    Finishing,
    /// A device code is showing; TIDAL is polled until it's approved.
    Device,
}

/// What the results list shows.
enum Screen {
    /// The user's collection, of the kind in `State::collection_kind`. Always at the
    /// bottom of the stack.
    Collection,
    /// The search results, of the kind in `State::kind`.
    Search,
    /// Tracks found by a line of their lyrics, best first.
    Lyrics { query: String, hits: Vec<LyricsHit> },
    /// `positions[i]`: where `tracks[i]` is in the container.
    Container { container: Container, tracks: Vec<TrackItem>, positions: Vec<usize> },
    /// One of TIDAL's pages, listing its sections.
    Page { page: Page },
    /// A section of a page; `more` is listed last, as "Show all".
    /// `folder`: the playlist folder it lists, if it does.
    Section { title: String, entries: Vec<Entry>, more: Option<PageLink>, folder: Option<FolderItem> },
}

struct Place {
    screen: Screen,
    /// Row to select when coming back here.
    selection: u32,
}

/// Every widget. All are handles, so this is `Copy`; the queue list lives as long as
/// the app, so it's leaked to be one too.
#[derive(Clone, Copy)]
struct Ui {
    frame: Frame,
    panel: Panel,
    status: StaticText,

    intro: StaticText,
    login_browser: Button,
    login_device: Button,
    steps: StaticText,
    link_label: StaticText,
    link: TextCtrl,
    copy: Button,
    open: Button,
    redirect_label: StaticText,
    redirect: TextCtrl,
    finish: Button,
    cancel: Button,

    search_label: StaticText,
    search: TextCtrl,
    /// Title, artist or album (TIDAL's search), or lyrics. Shown while lyrics search is on.
    search_by_label: StaticText,
    search_by: Choice,
    kind_label: StaticText,
    kind: Choice,
    results_label: StaticText,
    results: ListBox,
    queue_label: StaticText,
    queue: &'static QuietList<u64>,
    now_label: StaticText,
    now: TextCtrl,

    previous: Button,
    play: Button,
    stop: Button,
    next: Button,
    position_label: StaticText,
    position: Slider,
    shuffle: CheckBox,
    repeat_label: StaticText,
    repeat: Choice,
    volume_label: StaticText,
    volume: Slider,
}

/// Where the focus was in the main view, to go back to from the player view.
#[derive(Clone, Copy)]
enum MainFocus {
    Search,
    SearchBy,
    Kind,
    Results,
    Queue,
    Now,
}

impl MainFocus {
    fn of(ui: &Ui) -> Self {
        if ui.search.has_focus() {
            Self::Search
        } else if ui.search_by.has_focus() {
            Self::SearchBy
        } else if ui.kind.has_focus() {
            Self::Kind
        } else if ui.queue.has_focus() {
            Self::Queue
        } else if ui.now.has_focus() {
            Self::Now
        } else {
            Self::Results
        }
    }

    fn widget(self, ui: &Ui) -> &dyn WxWidget {
        match self {
            Self::Search => &ui.search,
            Self::SearchBy => &ui.search_by,
            Self::Kind => &ui.kind,
            Self::Results => &ui.results,
            Self::Queue => ui.queue,
            Self::Now => &ui.now,
        }
    }
}

struct State {
    engine: Option<Engine>,
    config_dir: PathBuf,
    incoming: Sender<Incoming>,
    keymap: Keymap,
    hotkeys: Option<GlobalHotkeys>,
    media: Option<Media>,
    view: View,
    /// The main view shows the player's controls instead of the lists.
    player: bool,
    /// Where the focus goes back to when the lists come back.
    player_return: MainFocus,
    /// Where the position slider last sent the track, and when.
    seek_target: Option<(f64, Instant)>,
    /// What the position slider reads out.
    position_text: String,
    login: Login,
    results: Option<SearchResults>,
    /// Which kind of search result is shown.
    kind: Kind,
    /// Which part of the collection is shown.
    collection_kind: Kind,
    /// The parts of the collection listed so far, kept until they change.
    collection: HashMap<CollectionKind, Listing>,
    collection_loading: HashSet<CollectionKind>,
    /// Never empty: the collection is at the bottom, the search results (if any) above it.
    stack: Vec<Place>,
    /// The list's rows stand for items (not a "nothing found" line).
    rows_are_items: bool,
    next_request: u64,
    search_request: Option<u64>,
    lyrics_request: Option<u64>,
    open_request: Option<u64>,
    /// What `open_request` brings replaces everything above the collection (Home, Explore).
    open_at_root: bool,
    /// For a page TIDAL gives no names: its title, and what to say when it's empty.
    open_names: Option<(&'static str, &'static str)>,
    /// A link given before the main view was up, to open once it is.
    pending_link: Option<Link>,
    now: Option<NowPlaying>,
    queue: QueueView,
    /// A play request is on its way.
    loading: bool,
    paused: bool,
    volume: f32,
    quality: Quality,
    /// The login address, for Copy and Open.
    login_url: String,
    /// What's known to be in the collection: what its lists showed, and changes since.
    favorites: HashSet<Favorite>,
    /// The artists offered by the last "Go to artist" menu.
    menu_artists: Vec<ArtistItem>,
    /// Waiting for the user's playlists, to ask which one these go into.
    pending_playlist_add: Option<items::PlaylistAdd>,
    /// The user's playlist folders, as the playlists were last listed.
    folders: Vec<FolderItem>,
    /// The folder being opened, for the screen that shows it.
    open_folder: Option<FolderItem>,
    /// The playlists are being read again after a change of ours: no summary when they
    /// come, and with a folder id, that folder is selected.
    quiet_playlists: Option<Option<String>>,
    /// Rows taken out of the collection lists, with where they were, to put back if the
    /// item comes back (by Undo): one item per listing.
    unlisted: Vec<(Favorite, usize, Listing)>,
    /// The playlist whose details were asked for, to edit.
    pending_edit: Option<String>,
    /// As the engine last reported them, for the Settings dialog.
    settings: Settings,
    updater: Arc<UpdaterConfig>,
    /// A version found at start, to offer once the window isn't busy.
    update_found: Option<String>,
    /// Set by the updater when its installer is ready and Tidality should close.
    update_quit: Arc<AtomicBool>,
}

impl State {
    fn send(&self, command: Command) {
        if let Some(engine) = &self.engine {
            engine.send(command);
        }
    }

    fn request_id(&mut self) -> u64 {
        self.next_request += 1;
        self.next_request
    }

    fn top(&self) -> &Place {
        self.stack.last().expect("the stack is never empty")
    }
}

/// `install`: how this copy was installed, for the updater. `door`: where copies started
/// later ring (see `main`). `args`: what this copy was given.
pub fn run(config_dir: PathBuf, install: homeport::InstallKind, door: Option<doorbell::Door>, args: Vec<String>) {
    let door = RefCell::new(door);
    let _ = wxdragon::main(move |app| build(app, config_dir.clone(), install, door.borrow_mut().take(), args.clone()));
}

fn build(
    app: wxdragon::app::App,
    config_dir: PathBuf,
    install: homeport::InstallKind,
    door: Option<doorbell::Door>,
    args: Vec<String>,
) {
    let (keymap, keymap_problem) = Keymap::load(&config_dir);
    let frame = Frame::builder().with_title(s::APP_NAME).with_size(Size::new(720, 600)).build();
    frame.set_menu_bar(menu_bar(&keymap));
    frame.create_status_bar(1, 0, -1, "status");
    let ui = build_controls(frame);

    let (tx, rx) = mpsc::channel::<Incoming>();
    if !args.is_empty() {
        let _ = tx.send(Incoming::Ring(args));
    }
    if let Some(door) = door {
        let tx = tx.clone();
        door.listen(move |message| {
            let _ = tx.send(Incoming::Ring(message));
        });
    }
    // macOS hands a tidal:// link to the running app, not as an argument.
    {
        let tx = tx.clone();
        app.on_open_url(move |url| {
            let _ = tx.send(Incoming::Ring(vec![url]));
        });
    }
    let engine = match Engine::start(config_dir.clone(), Arc::new(Forward(tx.clone()))) {
        Ok(e) => Some(e),
        Err(e) => {
            frame.show(true);
            message(&frame, &s::engine_failed(&e.to_string()));
            frame.close(true);
            return;
        }
    };
    let media = {
        let tx = tx.clone();
        match Media::attach(frame.get_handle(), move |e| {
            let _ = tx.send(Incoming::Media(e));
        }) {
            Ok(m) => Some(m),
            Err(e) => {
                tracing::warn!("media controls: {e}");
                None
            }
        }
    };
    let state = Rc::new(RefCell::new(State {
        engine,
        config_dir,
        incoming: tx,
        keymap,
        hotkeys: None,
        media,
        view: View::Starting,
        player: false,
        player_return: MainFocus::Results,
        seek_target: None,
        position_text: String::new(),
        login: Login::Idle,
        results: None,
        kind: Kind::Tracks,
        collection_kind: Kind::Tracks,
        collection: HashMap::new(),
        collection_loading: HashSet::new(),
        stack: vec![Place { screen: Screen::Collection, selection: 0 }],
        rows_are_items: false,
        next_request: 0,
        search_request: None,
        lyrics_request: None,
        open_request: None,
        open_at_root: false,
        open_names: None,
        pending_link: None,
        now: None,
        queue: QueueView { rows: Vec::new(), current: None, shuffle: false, repeat: Repeat::Off },
        loading: false,
        paused: false,
        volume: 0.5,
        quality: Quality::HiResLossless,
        login_url: String::new(),
        favorites: HashSet::new(),
        menu_artists: Vec::new(),
        pending_playlist_add: None,
        folders: Vec::new(),
        open_folder: None,
        quiet_playlists: None,
        unlisted: Vec::new(),
        pending_edit: None,
        settings: Settings::default(),
        updater: updates::config(install),
        update_found: None,
        update_quit: Arc::new(AtomicBool::new(false)),
    }));

    bind(ui, &state);
    let timer = poll(ui, &state, rx);
    {
        let state = state.clone();
        ui.frame.on_close(move |event| {
            // A leaked timer firing during teardown would touch destroyed widgets.
            timer.stop();
            let mut st = state.borrow_mut();
            st.hotkeys = None;
            st.media = None;
            // Dropping the engine stops playback and waits for its threads.
            let engine = st.engine.take();
            drop(st);
            drop(engine);
            if let WindowEventData::General(event) = event {
                event.skip(true);
            }
        });
    }

    apply_view(&ui, &state.borrow());
    fill_queue(&ui, &state.borrow(), &HashSet::new());
    let taken = register_hotkeys(&mut state.borrow_mut());
    say(&ui, s::READY, None);
    frame.centre();
    frame.show(true);
    // After the window is up: Narrator's backend speaks from a window of ours.
    crate::speech::init();
    if ship_shape::relaunched_after_update() {
        // Windows doesn't let a relaunched app come to the front by itself.
        ship_shape::ui::bring_to_front_after_update(&frame);
        say(&ui, &s::updated_to(&version_name()), Some(Priority::Medium));
    }
    if let Some(problem) = keymap_problem {
        say(&ui, &s::shortcuts_unreadable(&problem), Some(Priority::High));
    }
    if !taken.is_empty() {
        say(&ui, &s::hotkeys_taken(&taken), Some(Priority::High));
    }
}

/// This build's version as spoken: a development build also says its commit.
fn version_name() -> String {
    if option_env!("TIDALITY_IS_DEV") == Some("1") {
        format!("{} ({})", env!("CARGO_PKG_VERSION"), updates::SHORT_COMMIT)
    } else {
        env!("CARGO_PKG_VERSION").to_owned()
    }
}

/// The text of an action's menu item, shortcut included.
fn action_label(keymap: &Keymap, action: Action, repeat: Repeat) -> String {
    let base = if action == Action::Repeat { s::repeat_menu_label(repeat) } else { action.menu_label() };
    wx_utils::menu_label(base, &keymap.menu_shortcut(action))
}

fn menu_bar(keymap: &Keymap) -> MenuBar {
    // Items go into menus after they're built: `MenuBuilder` isn't exported by name.
    let add = |menu: &Menu, a: Action, kind: ItemKind| {
        menu.append(action_id(a), &action_label(keymap, a, Repeat::Off), a.help(), kind);
    };
    let app = Menu::builder()
        .append_item(ID_SETTINGS, s::MENU_SETTINGS, s::MENU_SETTINGS_HELP)
        .append_item(ID_SHORTCUTS, s::MENU_SHORTCUTS, s::MENU_SHORTCUTS_HELP)
        .append_separator()
        .append_item(ID_CHECK_UPDATES, s::MENU_CHECK_UPDATES, s::MENU_CHECK_UPDATES_HELP)
        .append_separator()
        .append_item(ID_LOG_OUT, s::MENU_LOG_OUT, s::MENU_LOG_OUT_HELP)
        .append_separator()
        .append_item(ID_EXIT, s::MENU_EXIT, s::MENU_EXIT_HELP)
        .build();

    let edit = Menu::builder().build();
    add(&edit, Action::Undo, ItemKind::Normal);
    add(&edit, Action::Redo, ItemKind::Normal);
    edit.append_separator();
    add(&edit, Action::Edit, ItemKind::Normal);

    let playback = Menu::builder().build();
    for group in [
        &[Action::PlayPause, Action::Stop][..],
        &[Action::Next, Action::Previous],
        &[Action::Forward, Action::Back, Action::ForwardLong, Action::BackLong],
        &[Action::VolumeUp, Action::VolumeDown, Action::VolumeUpLittle, Action::VolumeDownLittle, Action::SayTime],
    ] {
        for a in group {
            add(&playback, *a, ItemKind::Normal);
        }
        playback.append_separator();
    }
    add(&playback, Action::Shuffle, ItemKind::Check);
    add(&playback, Action::Repeat, ItemKind::Normal);
    playback.append_separator();
    let mut quality = Menu::builder();
    for (i, q) in Quality::ALL_BEST_FIRST.into_iter().enumerate() {
        quality = quality.append_radio_item(ID_QUALITY + i as i32, s::quality_menu_label(q), s::MENU_QUALITY_HELP);
    }
    playback.append_submenu(quality.build(), s::MENU_QUALITY, s::MENU_QUALITY_HELP);
    playback.append_separator();
    for a in [Action::AddToCollection, Action::RemoveFromCollection, Action::AddToPlaylist] {
        add(&playback, a, ItemKind::Normal);
    }

    let queue = Menu::builder().build();
    add(&queue, Action::AddToQueue, ItemKind::Normal);
    add(&queue, Action::PlayNext, ItemKind::Normal);
    queue.append_separator();
    add(&queue, Action::GoToQueue, ItemKind::Normal);
    queue.append(ID_CLEAR_QUEUE, s::MENU_CLEAR_QUEUE, s::MENU_CLEAR_QUEUE_HELP, ItemKind::Normal);

    let view = Menu::builder().build();
    add(&view, Action::PlayerView, ItemKind::Normal);
    view.append_separator();
    add(&view, Action::GoToCollection, ItemKind::Normal);
    add(&view, Action::RefreshCollection, ItemKind::Normal);
    add(&view, Action::GoToHome, ItemKind::Normal);
    add(&view, Action::GoToExplore, ItemKind::Normal);
    add(&view, Action::GoToReleases, ItemKind::Normal);
    view.append_separator();
    // Check items, ticked by `fill_list`, not radio items: wx sends no command for a radio
    // item that's already checked, so its key couldn't go back to that kind's list from an
    // album opened from it, or from lyrics matches.
    for kind in Kind::ALL {
        add(&view, kind.action(), ItemKind::Check);
    }
    view.append_separator();
    add(&view, Action::GoBack, ItemKind::Normal);
    add(&view, Action::GoToSearch, ItemKind::Normal);
    view.append_separator();
    add(&view, Action::GoToAlbum, ItemKind::Normal);
    add(&view, Action::GoToArtist, ItemKind::Normal);
    add(&view, Action::Radio, ItemKind::Normal);
    add(&view, Action::Lyrics, ItemKind::Normal);
    add(&view, Action::CopyLink, ItemKind::Normal);


    MenuBar::builder()
        .append(app, s::MENU_APP)
        .append(edit, s::MENU_EDIT)
        .append(playback, s::MENU_PLAYBACK)
        .append(queue, s::MENU_QUEUE)
        .append(view, s::MENU_VIEW)
        .build()
}

/// Puts the keymap's shortcuts (and the Repeat setting) into the menu items, and the queue's
/// settings into the player view.
fn relabel_menus(ui: &Ui, st: &State) {
    sync_player(ui, st);
    let Some(bar) = ui.frame.get_menu_bar() else { return };
    for a in Action::ALL {
        let base = if a == Action::Repeat { s::repeat_menu_label(st.queue.repeat) } else { a.menu_label() };
        wx_utils::set_menu_item_label(&bar, action_id(a), base, &st.keymap.menu_shortcut(a));
        if a.follows_playing()
            && let Some((_, menu)) = bar.find_item_and_menu(action_id(a))
        {
            menu.set_help_string(action_id(a), a.help_for(st.settings.shortcuts_follow_playing));
        }
    }
    bar.check_item(action_id(Action::Shuffle), st.queue.shuffle);
}

/// Brings the player view's controls in line with the state. Setting a control's value
/// sends no event, so this can't loop.
fn sync_player(ui: &Ui, st: &State) {
    let playing = st.now.is_some() && !st.paused;
    let label = if playing { s::PLAYER_PAUSE } else { s::PLAYER_PLAY };
    if ui.play.get_label() != label {
        ui.play.set_label(label);
    }
    if ui.shuffle.get_value() != st.queue.shuffle {
        ui.shuffle.set_value(st.queue.shuffle);
    }
    let repeat = match st.queue.repeat {
        Repeat::Off => 0,
        Repeat::All => 1,
        Repeat::One => 2,
    };
    if ui.repeat.get_selection() != Some(repeat) {
        ui.repeat.set_selection(repeat);
    }
    let volume = (st.volume * 100.0).round() as i32;
    if ui.volume.value() != volume {
        ui.volume.set_value(volume);
    }
}

/// Where the track is: seconds in, and its length.
fn track_position(st: &State) -> Option<(f64, f64)> {
    let total = st.now.as_ref()?.track.duration_secs as f64;
    let secs = st.engine.as_ref()?.position_secs()?;
    Some((secs, total))
}

/// Brings the position slider up to where the track is, unless a seek from it is still on
/// its way. While it has the focus, only what it reads out changes: moving it raises a
/// value change, and the screen reader would read the time every second.
fn sync_position(ui: &Ui, st: &mut State) {
    if st.seek_target.is_some_and(|(_, at)| at.elapsed() < SEEK_SETTLE) {
        return;
    }
    let at = track_position(st);
    show_position(ui, st, at, !ui.position.has_focus());
}

/// Puts `at` (seconds in, length) into the position slider's read-out, and with `moved` its
/// thumb too.
fn show_position(ui: &Ui, st: &mut State, at: Option<(f64, f64)>, moved: bool) {
    let (text, value, max) = match at {
        Some((secs, total)) => (s::slider_position(secs, total), secs as i32, (total as i32).max(1)),
        None => (s::NOTHING_PLAYING_SPOKEN.to_owned(), 0, 1),
    };
    if text != st.position_text {
        ui.position.set_accessibility_value(&text);
        st.position_text = text;
    }
    if ui.position.max() != max {
        ui.position.set_range(0, max);
    }
    if moved && ui.position.value() != value {
        ui.position.set_value(value);
    }
}

/// Seeks by `step` seconds from the position slider, and says where to through its value
/// change. Quick presses add up from the last target, not from where the track has got to.
fn seek_from_slider(ui: &Ui, state: &Rc<RefCell<State>>, step: f64) {
    let mut st = state.borrow_mut();
    let Some((secs, total)) = track_position(&st) else {
        drop(st);
        say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
        return;
    };
    let base = match st.seek_target {
        Some((target, at)) if at.elapsed() < SEEK_SETTLE => target,
        _ => secs,
    };
    // A second short of the end, so holding the key plays the end out rather than skipping.
    let last = if total > 1.0 { total - 1.0 } else { f64::MAX };
    let target = (base + step).clamp(0.0, last.max(0.0));
    st.seek_target = Some((target, Instant::now()));
    st.send(Command::SeekTo(target));
    let before = ui.position.value();
    show_position(ui, &mut st, Some((target, total)), true);
    // Moving the thumb raises the value change; at the same second it doesn't move. (wxDragon
    // has no such call on macOS.)
    #[cfg(target_os = "windows")]
    if ui.position.value() == before {
        Accessible::notify_event(VALUE_CHANGE, &ui.position, AccObjectType::Client, 0);
    }
    #[cfg(not(target_os = "windows"))]
    let _ = before;
}

/// Whether the queue shows in the current view.
fn queue_shown(st: &State) -> bool {
    let layout = st.settings.layout;
    if st.player { layout.queue_in_player } else { layout.queue_in_main }
}

/// Shows the player view, with the focus on Play/Pause.
fn enter_player(ui: &Ui, st: &mut State) {
    enter_player_focusing(ui, st, &ui.play);
}

fn enter_player_focusing(ui: &Ui, st: &mut State, focus: &dyn WxWidget) {
    st.player_return = MainFocus::of(ui);
    st.player = true;
    sync_position(ui, st);
    apply_view_focusing(ui, st, Some(focus));
}

/// Moves the focus to the queue, on the track playing, switching views when only the other
/// one shows it. False when neither does.
fn go_to_queue(ui: &Ui, st: &mut State) -> bool {
    let layout = st.settings.layout;
    if !layout.queue_in_main && !layout.queue_in_player {
        return false;
    }
    // Chosen before the focus arrives, so the row is read once.
    if let Some(id) = st.queue.current {
        ui.queue.select(Some(&id));
    }
    if queue_shown(st) {
        ui.queue.set_focus();
    } else if st.player {
        leave_player(ui, st, Some(ui.queue));
    } else {
        enter_player_focusing(ui, st, ui.queue);
    }
    true
}

/// Shows the lists again, if the player view is up, with the focus on `focus`, or where it
/// was before.
fn leave_player(ui: &Ui, st: &mut State, focus: Option<&dyn WxWidget>) {
    if !st.player {
        return;
    }
    st.player = false;
    let focus = focus.unwrap_or_else(|| match st.player_return {
        MainFocus::Queue if !st.settings.layout.queue_in_main => &ui.results as &dyn WxWidget,
        back => back.widget(ui),
    });
    apply_view_focusing(ui, st, Some(focus));
}

/// Builds every control. Each label comes right before its control, so screen readers
/// name the control after it.
fn build_controls(frame: Frame) -> Ui {
    let panel = Panel::builder(&frame).with_style(PanelStyle::TabTraversal).build();
    let sizer = BoxSizer::builder(Orientation::Vertical).build();
    let label = |text: &str| {
        let l = StaticText::builder(&panel).with_label(text).build();
        sizer.add(&l, 0, SizerFlag::Left | SizerFlag::Right | SizerFlag::Top, PAD);
        l
    };
    let button = |text: &str| {
        let b = Button::builder(&panel).with_label(text).build();
        sizer.add(&b, 0, SizerFlag::All, PAD);
        b
    };

    // Login view.
    let intro = label(s::LOGIN_INTRO);
    let login_browser = button(s::LOGIN_BROWSER);
    let login_device = button(s::LOGIN_DEVICE);
    let steps = label("");
    let link_label = label(s::LOGIN_LINK_LABEL);
    let link = TextCtrl::builder(&panel).with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly).build();
    link.set_min_size(Size::new(-1, 60));
    sizer.add(&link, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let copy = button(s::LOGIN_COPY);
    let open = button(s::LOGIN_OPEN);
    let redirect_label = label(s::LOGIN_REDIRECT_LABEL);
    // ProcessEnter, so Enter finishes the login here rather than going anywhere else.
    let redirect = TextCtrl::builder(&panel).with_style(TextCtrlStyle::ProcessEnter).build();
    sizer.add(&redirect, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let finish = button(s::LOGIN_FINISH);
    let cancel = button(s::LOGIN_CANCEL);

    // Main view.
    let search_label = label(s::SEARCH_LABEL);
    let search = TextCtrl::builder(&panel).with_style(TextCtrlStyle::ProcessEnter).build();
    sizer.add(&search, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let search_by_label = label(s::SEARCH_BY_LABEL);
    let search_by = Choice::builder(&panel).with_choices(s::SEARCH_BY.iter().map(|k| (*k).to_owned()).collect()).build();
    search_by.set_selection(0);
    sizer.add(&search_by, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let kind_label = label(s::KIND_LABEL);
    let kind = Choice::builder(&panel).with_choices(s::KINDS.iter().map(|k| (*k).to_owned()).collect()).build();
    kind.set_selection(0);
    sizer.add(&kind, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let results_label = label(s::RESULTS_LABEL);
    let results = ListBox::builder(&panel).build();
    sizer.add(&results, 1, SizerFlag::All | SizerFlag::Expand, PAD);
    let queue_label = label(s::QUEUE_LABEL);
    let queue: &'static QuietList<u64> = Box::leak(Box::new(QuietList::new(&panel, s::QUEUE_NAME)));
    queue.set_min_size(Size::new(-1, 120));
    sizer.add(queue, 1, SizerFlag::All | SizerFlag::Expand, PAD);
    let now_label = label(s::NOW_PLAYING_LABEL);
    // Multi-line, so Tab reaches it although it's read-only; no wrapping, so each fact
    // stays on one line for the arrow keys.
    let now = TextCtrl::builder(&panel)
        .with_style(TextCtrlStyle::MultiLine | TextCtrlStyle::ReadOnly | TextCtrlStyle::DontWrap)
        .build();
    now.set_min_size(Size::new(-1, 90));
    now.change_value(s::NOTHING_PLAYING);
    sizer.add(&now, 0, SizerFlag::All | SizerFlag::Expand, PAD);

    // Player view, below Now playing, which it shares with the main view.
    let buttons = BoxSizer::builder(Orientation::Horizontal).build();
    let transport = |text: &str| {
        let b = Button::builder(&panel).with_label(text).build();
        buttons.add(&b, 0, SizerFlag::All, PAD);
        b
    };
    let previous = transport(s::PLAYER_PREVIOUS);
    let play = transport(s::PLAYER_PLAY);
    let stop = transport(s::PLAYER_STOP);
    let next = transport(s::PLAYER_NEXT);
    sizer.add_sizer(&buttons, 0, SizerFlag::Left | SizerFlag::Right, PAD);
    let position_label = label(s::PLAYER_POSITION_LABEL);
    // In seconds. It reads out "1:23 of 4:05" (show_position), and its keys seek as the
    // player's do (on_key_down below).
    let position = Slider::builder(&panel).with_value(0).with_min_value(0).with_max_value(1).build();
    sizer.add(&position, 0, SizerFlag::All | SizerFlag::Expand, PAD);
    let shuffle = CheckBox::builder(&panel).with_label(s::PLAYER_SHUFFLE).build();
    sizer.add(&shuffle, 0, SizerFlag::All, PAD);
    let repeat_label = label(s::PLAYER_REPEAT_LABEL);
    let repeat = Choice::builder(&panel).with_choices(s::PLAYER_REPEATS.iter().map(|r| (*r).to_owned()).collect()).build();
    repeat.set_selection(0);
    sizer.add(&repeat, 0, SizerFlag::All, PAD);
    let volume_label = label(s::PLAYER_VOLUME_LABEL);
    // Natural keys: Up and Right louder, as everywhere else; a trackbar does the opposite.
    let volume = Slider::builder(&panel).with_value(50).with_min_value(0).with_max_value(100).with_natural_keys(true).build();
    sizer.add(&volume, 0, SizerFlag::All | SizerFlag::Expand, PAD);

    // Shown in both views. Announcements go through it.
    let status = label("");
    live_region::set_live_region(&status);

    panel.set_sizer(sizer, true);
    let outer = BoxSizer::builder(Orientation::Vertical).build();
    outer.add(&panel, 1, SizerFlag::Expand, 0);
    frame.set_sizer(outer, true);

    Ui {
        frame,
        panel,
        status,
        intro,
        login_browser,
        login_device,
        steps,
        link_label,
        link,
        copy,
        open,
        redirect_label,
        redirect,
        finish,
        cancel,
        search_label,
        search,
        search_by_label,
        search_by,
        kind_label,
        kind,
        results_label,
        results,
        queue_label,
        queue,
        now_label,
        now,
        previous,
        play,
        stop,
        next,
        position_label,
        position,
        shuffle,
        repeat_label,
        repeat,
        volume_label,
        volume,
    }
}

/// Shows the controls of the current view (and login step).
fn apply_view(ui: &Ui, st: &State) {
    apply_view_focusing(ui, st, None);
}

/// Shows the controls of the current view, giving `focus` the focus between showing the
/// new controls and hiding the old, so it never sits on a hidden one.
fn apply_view_focusing(ui: &Ui, st: &State, focus: Option<&dyn WxWidget>) {
    let login = st.view == View::Login;
    let main = st.view == View::Main;
    let lists = main && !st.player;
    let queue = main && queue_shown(st);
    let player = main && st.player;
    let idle = login && st.login == Login::Idle;
    let link = login && matches!(st.login, Login::Browser | Login::Finishing | Login::Device);
    let paste = login && matches!(st.login, Login::Browser | Login::Finishing);
    let by = lists && st.settings.lyrics_search;
    let kind = lists && kind_shown(st);
    let pairs: [(&dyn WxWidget, bool); 36] = [
        (&ui.intro, idle),
        (&ui.login_browser, idle),
        (&ui.login_device, idle),
        (&ui.steps, link),
        (&ui.link_label, link),
        (&ui.link, link),
        (&ui.copy, link),
        (&ui.open, link),
        (&ui.redirect_label, paste),
        (&ui.redirect, paste),
        (&ui.finish, paste),
        (&ui.cancel, link || (login && st.login == Login::Waiting)),
        (&ui.search_label, lists),
        (&ui.search, lists),
        (&ui.search_by_label, by),
        (&ui.search_by, by),
        (&ui.kind_label, kind),
        (&ui.kind, kind),
        (&ui.results_label, lists),
        (&ui.results, lists),
        (&ui.queue_label, queue),
        (ui.queue, queue),
        (&ui.now_label, main),
        (&ui.now, main),
        (&ui.previous, player),
        (&ui.play, player),
        (&ui.stop, player),
        (&ui.next, player),
        (&ui.position_label, player),
        (&ui.position, player),
        (&ui.shuffle, player),
        (&ui.repeat_label, player),
        (&ui.repeat, player),
        (&ui.volume_label, player),
        (&ui.volume, player),
        (&ui.status, true),
    ];
    for (w, shown) in pairs {
        if shown {
            w.show(true);
        }
    }
    if let Some(w) = focus {
        w.set_focus();
    }
    for (w, shown) in pairs {
        if !shown {
            w.show(false);
        }
    }
    ui.finish.enable(st.login != Login::Finishing);
    if let Some(bar) = ui.frame.get_menu_bar() {
        for a in Action::ALL {
            bar.enable_item(action_id(a), main);
        }
        for id in [ID_LOG_OUT, ID_CLEAR_QUEUE] {
            bar.enable_item(id, main);
        }
    }
    ui.panel.layout();
}

/// Shows `text` on the status line and in the status bar, and speaks it when `priority`
/// is given.
fn say(ui: &Ui, text: &str, priority: Option<Priority>) {
    ui.status.set_label(text);
    ui.status.wrap(ui.panel.get_size().width.max(200) - 2 * PAD);
    ui.frame.set_status_text(text, 0);
    ui.panel.layout();
    if let Some(p) = priority {
        announce(ui.status, text, p);
    }
    tracing::info!("status: {text}");
}

/// Has the screen reader speak `text`, whichever window is in front: a system-wide shortcut
/// answers while another program has the focus. `High` cuts off what it was saying, `Medium`
/// and `Low` queue. With no screen reader running, `label` (a control of the window) raises
/// it as a UIA notification instead.
fn announce(label: StaticText, text: &str, p: Priority) {
    if !crate::speech::output(text, p == Priority::High) {
        live_region::announce_with_priority(label, text, p);
    }
}

fn message(parent: &dyn WxWidget, text: &str) {
    MessageDialog::builder(parent, text, s::ERROR_TITLE)
        .with_style(MessageDialogStyle::OK | MessageDialogStyle::IconError)
        .build()
        .show_modal();
}

/// Registers the keymap's system-wide shortcuts, replacing any registered before.
/// Returns the ones that couldn't be, as the user reads them.
fn register_hotkeys(st: &mut State) -> Vec<String> {
    st.hotkeys = None;
    if !cfg!(windows) {
        // wx-utils has no implementation elsewhere yet.
        return Vec::new();
    }
    let bindings = st.keymap.global_bindings();
    if bindings.is_empty() {
        return Vec::new();
    }
    let tx = st.incoming.clone();
    let (hotkeys, failed) = GlobalHotkeys::register(bindings, move |action| {
        let _ = tx.send(Incoming::Hotkey(action));
    });
    st.hotkeys = hotkeys;
    for chord in &failed {
        tracing::warn!("system-wide shortcut {} couldn't be registered", chord.to_shortcut_string());
    }
    failed.iter().map(key_chord::KeyChord::to_display_string).collect()
}

fn edit_shortcuts(ui: &Ui, state: &Rc<RefCell<State>>) {
    let current = {
        let mut st = state.borrow_mut();
        // Let the dialog capture chords that are registered system-wide.
        st.hotkeys = None;
        st.keymap.clone()
    };
    let edited = wx_utils::shortcuts::prompt_for_shortcuts(&ui.frame, &current);
    let mut st = state.borrow_mut();
    let mut spoken = None;
    if let Some(keymap) = edited
        && keymap != current
    {
        st.keymap = keymap;
        relabel_menus(ui, &st);
        spoken = Some(match st.keymap.save(&st.config_dir) {
            Ok(()) => s::SHORTCUTS_SAVED.to_owned(),
            Err(e) => s::shortcuts_not_saved(&e.to_string()),
        });
    }
    let taken = register_hotkeys(&mut st);
    drop(st);
    if let Some(text) = spoken {
        say(ui, &text, Some(Priority::Medium));
    }
    if !taken.is_empty() {
        say(ui, &s::hotkeys_taken(&taken), Some(Priority::High));
    }
}

fn edit_settings(ui: &Ui, state: &Rc<RefCell<State>>) {
    let current = state.borrow().settings.clone();
    let Some(chosen) = settings::show(&ui.frame, &current) else { return };
    let mut st = state.borrow_mut();
    st.settings.output_device = chosen.output.device.clone();
    st.settings.check_for_updates = chosen.check_for_updates;
    st.settings.update_channel = chosen.update_channel;
    st.send(Command::SetOutput(chosen.output));
    st.send(Command::SetUpdates { check: chosen.check_for_updates, channel: chosen.update_channel });
    if (chosen.lyrics_search, chosen.lyrics_online) != (st.settings.lyrics_search, st.settings.lyrics_online) {
        st.settings.lyrics_search = chosen.lyrics_search;
        st.settings.lyrics_online = chosen.lyrics_online;
        st.send(Command::SetLyricsSearch { enabled: chosen.lyrics_search, online: chosen.lyrics_online });
        if !chosen.lyrics_search {
            ui.search_by.set_selection(0);
        }
        // "Search by" comes and goes with the setting.
        let focus: Option<&dyn WxWidget> = (ui.search_by.has_focus() && !chosen.lyrics_search).then_some(&ui.search);
        apply_view_focusing(ui, &st, focus);
    }
    if chosen.shortcuts_follow_playing != st.settings.shortcuts_follow_playing {
        st.settings.shortcuts_follow_playing = chosen.shortcuts_follow_playing;
        st.send(Command::SetShortcutsFollowPlaying(chosen.shortcuts_follow_playing));
        relabel_menus(ui, &st);
    }
    if chosen.layout != st.settings.layout {
        st.settings.layout = chosen.layout;
        st.send(Command::SetLayout(chosen.layout));
        // The focus may be on the queue as it goes; it goes where the view starts.
        let focus: Option<&dyn WxWidget> = if ui.queue.has_focus() && !queue_shown(&st) {
            if st.player { Some(&ui.play as &dyn WxWidget) } else { Some(&ui.results) }
        } else {
            None
        };
        apply_view_focusing(ui, &st, focus);
    }
}

/// Starts ship-shape's check, which offers the update in a dialog. `Manual` also says when
/// there's nothing new, or the check failed.
fn check_for_updates(ui: &Ui, state: &Rc<RefCell<State>>, trigger: ship_shape::ui::CheckTrigger) {
    let st = state.borrow();
    let quit = st.update_quit.clone();
    let config = st.updater.clone();
    let channel = updates::channel(st.settings.update_channel);
    drop(st);
    ship_shape::ui::run_update_check_with_exit_handler(config, &ui.frame, channel, trigger, move || {
        quit.store(true, Ordering::Relaxed);
    });
}

/// Whether a dialog can open now without getting in the way: no modal is up (it disables
/// the frame) and no menu is open (timer ticks run inside menus too).
fn window_is_free(ui: &Ui) -> bool {
    ui.frame.is_enabled() && !in_menu()
}

#[cfg(target_os = "windows")]
fn in_menu() -> bool {
    use windows::Win32::UI::WindowsAndMessaging::{GUI_INMENUMODE, GUITHREADINFO, GetGUIThreadInfo};
    let mut info = GUITHREADINFO { cbSize: size_of::<GUITHREADINFO>() as u32, ..Default::default() };
    // SAFETY: `info` is a valid GUITHREADINFO with cbSize set, as the call requires.
    unsafe { GetGUIThreadInfo(0, &mut info) }.is_ok() && info.flags.contains(GUI_INMENUMODE)
}

#[cfg(not(target_os = "windows"))]
fn in_menu() -> bool {
    false
}

fn bind(ui: Ui, state: &Rc<RefCell<State>>) {
    {
        let state = state.clone();
        ui.frame.on_menu(move |event: Event| {
            let id = event.get_id();
            match id {
                ID_SHORTCUTS => edit_shortcuts(&ui, &state),
                ID_SETTINGS => edit_settings(&ui, &state),
                ID_CHECK_UPDATES => check_for_updates(&ui, &state, ship_shape::ui::CheckTrigger::Manual),
                ID_LOG_OUT => log_out(&ui, &state),
                ID_EXIT => {
                    ui.frame.close(true);
                }
                ID_CLEAR_QUEUE => {
                    let st = state.borrow();
                    st.send(Command::ClearQueue { keep_current: st.now.is_some() || st.loading });
                    drop(st);
                    say(&ui, s::QUEUE_CLEARED, Some(Priority::Medium));
                }
                _ if (ID_QUALITY..ID_QUALITY + 4).contains(&id) => {
                    let q = Quality::ALL_BEST_FIRST[(id - ID_QUALITY) as usize];
                    let mut st = state.borrow_mut();
                    st.quality = q;
                    st.send(Command::SetQuality(q));
                    drop(st);
                    say(&ui, &s::quality_set(q), Some(Priority::Medium));
                }
                _ if items::menu_command(&ui, &state, id) => {}
                _ => match action_of(id) {
                    Some(action) => act(&ui, &state, action),
                    None => event.skip(true),
                },
            }
        });
    }

    // Login view.
    {
        let state = state.clone();
        ui.login_browser.on_click(move |_| {
            let mut st = state.borrow_mut();
            st.login = Login::Waiting;
            st.send(Command::LoginWithBrowser);
            ui.cancel.set_focus();
            apply_view(&ui, &st);
            drop(st);
            say(&ui, s::LOGIN_WAITING_BROWSER, None);
        });
    }
    {
        let state = state.clone();
        ui.login_device.on_click(move |_| {
            let mut st = state.borrow_mut();
            st.login = Login::Waiting;
            st.send(Command::LoginWithDeviceCode);
            ui.cancel.set_focus();
            apply_view(&ui, &st);
            drop(st);
            say(&ui, s::LOGIN_WAITING_DEVICE, None);
        });
    }
    {
        let state = state.clone();
        ui.copy.on_click(move |_| {
            let url = state.borrow().login_url.clone();
            let copied = copy_text(&url);
            say(&ui, if copied { s::LOGIN_COPIED } else { s::LOGIN_COPY_FAILED }, Some(Priority::High));
        });
    }
    {
        let state = state.clone();
        ui.open.on_click(move |_| {
            let url = state.borrow().login_url.clone();
            if !wxdragon::utils::launch_default_browser(&url, wxdragon::utils::BrowserLaunchFlags::Default) {
                say(&ui, s::LOGIN_OPEN_FAILED, Some(Priority::High));
            }
        });
    }
    {
        let state = state.clone();
        ui.finish.on_click(move |_| finish_login(&ui, &state));
    }
    {
        let state = state.clone();
        ui.redirect.on_key_down(move |event| {
            if let WindowEventData::Keyboard(key) = &event
                && matches!(key.get_key_code(), Some(WXK_RETURN | WXK_NUMPAD_ENTER))
            {
                key.event.skip(false);
                finish_login(&ui, &state);
                return;
            }
            event.skip(true);
        });
    }
    {
        let state = state.clone();
        ui.cancel.on_click(move |_| {
            let mut st = state.borrow_mut();
            st.send(Command::CancelLogin);
            st.login = Login::Idle;
            ui.login_browser.set_focus();
            apply_view(&ui, &st);
            drop(st);
            say(&ui, "", None);
        });
    }

    // Main view.
    {
        let state = state.clone();
        ui.search.on_key_down(move |event| {
            if let WindowEventData::Keyboard(key) = &event {
                match key.get_key_code() {
                    Some(WXK_RETURN | WXK_NUMPAD_ENTER) => {
                        key.event.skip(false);
                        submit_search(&ui, &state);
                        return;
                    }
                    Some(WXK_DOWN) => {
                        key.event.skip(false);
                        ui.results.set_focus();
                        return;
                    }
                    _ => {}
                }
            }
            event.skip(true);
        });
    }
    {
        let state = state.clone();
        ui.kind.on_selection_changed(move |_| {
            if let Some(i) = ui.kind.get_selection() {
                set_kind(&ui, &state, Kind::ALL[i as usize]);
            }
        });
    }
    {
        let state = state.clone();
        ui.results.on_item_double_clicked(move |_| activate(&ui, &state));
    }
    {
        let state = state.clone();
        ui.results.on_selection_changed(move |_| {
            if let Some(i) = ui.results.get_selection()
                && let Ok(mut st) = state.try_borrow_mut()
                && let Some(top) = st.stack.last_mut()
            {
                top.selection = i;
            }
        });
    }
    {
        // Enter never reaches a list box's own key handler (the dialog navigation takes
        // it), but CHAR_HOOK sees real key presses first. Shift+Enter and Ctrl+Enter are
        // menu shortcuts and are left to the menu.
        let state = state.clone();
        ui.frame.on_char_hook(move |event| {
            // Backspace leaves the player view, as it leaves a list. No control there edits.
            if let WindowEventData::Keyboard(key) = &event
                && key.get_key_code() == Some(WXK_BACK)
                && !key.control_down()
                && !key.alt_down()
                && !key.shift_down()
                && let Ok(mut st) = state.try_borrow_mut()
                && st.player
            {
                key.event.skip(false);
                leave_player(&ui, &mut st, None);
                return;
            }
            if let WindowEventData::Keyboard(key) = &event
                && ui.results.has_focus()
                && !key.control_down()
                && !key.alt_down()
                && !key.shift_down()
            {
                match key.get_key_code() {
                    Some(WXK_RETURN | WXK_NUMPAD_ENTER) => {
                        key.event.skip(false);
                        activate(&ui, &state);
                        return;
                    }
                    Some(WXK_BACK) => {
                        key.event.skip(false);
                        go_back(&ui, &state);
                        return;
                    }
                    Some(WXK_DELETE | WXK_NUMPAD_DELETE) => {
                        key.event.skip(false);
                        items::remove_listed(&ui, &state);
                        return;
                    }
                    _ => {}
                }
            }
            event.skip(true);
        });
    }

    // The queue. The list takes Tab and Enter itself, and shows its hook every key.
    {
        let state = state.clone();
        ui.queue.on_key_down(move |event| {
            let WindowEventData::Keyboard(key) = event else { return false };
            if key.control_down() || key.alt_down() || key.shift_down() {
                return false;
            }
            match key.get_key_code() {
                Some(WXK_RETURN | WXK_NUMPAD_ENTER) => {
                    play_selected_entry(&ui, &state);
                    true
                }
                Some(WXK_DELETE | WXK_NUMPAD_DELETE) => {
                    if let Some(id) = ui.queue.selected().filter(|id| *id != NO_ENTRY) {
                        state.borrow().send(Command::RemoveEntry(id));
                    }
                    true
                }
                _ => false,
            }
        });
    }
    {
        let state = state.clone();
        ui.queue.on_activate(move || play_selected_entry(&ui, &state));
    }
    {
        let state = state.clone();
        ui.queue.on_context_menu(move || items::show_menu(&ui, &state, true));
    }
    {
        // A list box takes no context menu event of its own; it reaches the panel. The
        // queue's does too (Windows sends one as the Menu key comes up), but the queue
        // opens its own menu.
        let state = state.clone();
        ui.panel.on_context_menu(move |_| {
            if ui.results.has_focus() {
                items::show_menu(&ui, &state, false);
            }
        });
    }
    {
        let state = state.clone();
        ui.queue.on_space(move || toggle_pause(&ui, &state));
    }

    // Player view. Each control says its own new state, so nothing is announced.
    for (button, action) in [
        (ui.previous, Action::Previous),
        (ui.play, Action::PlayPause),
        (ui.stop, Action::Stop),
        (ui.next, Action::Next),
    ] {
        let state = state.clone();
        button.on_click(move |_| act(&ui, &state, action));
    }
    {
        let state = state.clone();
        ui.shuffle.on_toggled(move |event| {
            let on = event.is_checked();
            let mut st = state.borrow_mut();
            st.queue.shuffle = on;
            st.send(Command::SetShuffle(on));
            relabel_menus(&ui, &st);
        });
    }
    {
        let state = state.clone();
        ui.repeat.on_selection_changed(move |_| {
            let repeat = match ui.repeat.get_selection() {
                Some(1) => Repeat::All,
                Some(2) => Repeat::One,
                _ => Repeat::Off,
            };
            let mut st = state.borrow_mut();
            st.queue.repeat = repeat;
            st.send(Command::SetRepeat(repeat));
            relabel_menus(&ui, &st);
        });
    }
    {
        // The position slider's keys seek as Shift+arrows do, and say where to.
        let state = state.clone();
        ui.position.on_key_down(move |event| {
            if let WindowEventData::Keyboard(key) = &event
                && !key.control_down()
                && !key.alt_down()
                && !key.shift_down()
            {
                let step = match key.get_key_code() {
                    Some(WXK_RIGHT | WXK_UP | WXK_NUMPAD_RIGHT | WXK_NUMPAD_UP) => Some(SEEK_SHORT),
                    Some(WXK_LEFT | WXK_DOWN | WXK_NUMPAD_LEFT | WXK_NUMPAD_DOWN) => Some(-SEEK_SHORT),
                    Some(WXK_PAGEUP | WXK_NUMPAD_PAGEUP) => Some(SEEK_LONG),
                    Some(WXK_PAGEDOWN | WXK_NUMPAD_PAGEDOWN) => Some(-SEEK_LONG),
                    Some(WXK_HOME | WXK_NUMPAD_HOME) => Some(f64::NEG_INFINITY),
                    // The end would skip the track; Next does that.
                    Some(WXK_END | WXK_NUMPAD_END) => Some(0.0),
                    _ => None,
                };
                if let Some(step) = step {
                    key.event.skip(false);
                    if step != 0.0 {
                        seek_from_slider(&ui, &state, step);
                    }
                    return;
                }
            }
            event.skip(true);
        });
    }
    {
        // Dragging with the mouse; the keys don't get here.
        let state = state.clone();
        ui.position.on_slider(move |event| {
            let target = f64::from(event.get_value().max(0));
            let mut st = state.borrow_mut();
            if st.now.is_some() {
                st.seek_target = Some((target, Instant::now()));
                st.send(Command::SeekTo(target));
            }
        });
    }
    {
        let state = state.clone();
        ui.volume.on_slider(move |event| {
            let v = event.get_value().clamp(0, 100) as f32 / 100.0;
            let mut st = state.borrow_mut();
            if (v - st.volume).abs() > 0.001 {
                st.volume = v;
                st.send(Command::SetVolume(v));
            }
        });
    }
}

/// Undo and Redo in the search field go to the field, as they would without the
/// shortcuts: its one undo takes itself back, so it redoes too. Anywhere else they take
/// back the last change, or make again the last one taken back.
fn undo(ui: &Ui, state: &Rc<RefCell<State>>, redo: bool) {
    if ui.search.has_focus() {
        undo_typing(&ui.search);
    } else {
        state.borrow().send(if redo { Command::Redo } else { Command::Undo });
    }
}

#[cfg(target_os = "windows")]
fn undo_typing(field: &TextCtrl) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_UNDO};
    // SAFETY: the handle is the edit control's own window, alive while the field is.
    unsafe { SendMessageW(HWND(field.get_handle()), WM_UNDO, Some(WPARAM(0)), Some(LPARAM(0))) };
}

#[cfg(not(target_os = "windows"))]
fn undo_typing(_field: &TextCtrl) {}

fn play_selected_entry(ui: &Ui, state: &Rc<RefCell<State>>) {
    if let Some(id) = ui.queue.selected().filter(|id| *id != NO_ENTRY) {
        state.borrow().send(Command::PlayEntry(id));
    }
}

/// Carries out a command from the menu, a system-wide hotkey or a media key.
fn act(ui: &Ui, state: &Rc<RefCell<State>>, action: Action) {
    if state.borrow().view != View::Main || player_view_action(ui, state, action) || items::act(ui, state, action) {
        return;
    }
    match action {
        Action::Undo => undo(ui, state, false),
        Action::Redo => undo(ui, state, true),
        Action::PlayPause => toggle_pause(ui, state),
        Action::Stop => stop(ui, state),
        Action::Next => state.borrow().send(Command::Next),
        Action::Previous => state.borrow().send(Command::Previous),
        Action::Forward => seek(ui, state, SEEK_SHORT),
        Action::Back => seek(ui, state, -SEEK_SHORT),
        Action::ForwardLong => seek(ui, state, SEEK_LONG),
        Action::BackLong => seek(ui, state, -SEEK_LONG),
        Action::VolumeUp => change_volume(ui, state, VOLUME_STEP, true),
        Action::VolumeDown => change_volume(ui, state, VOLUME_STEP, false),
        Action::VolumeUpLittle => change_volume(ui, state, VOLUME_STEP_LITTLE, true),
        Action::VolumeDownLittle => change_volume(ui, state, VOLUME_STEP_LITTLE, false),
        Action::SayTime => {
            let st = state.borrow();
            if st.now.is_some() {
                st.send(Command::QueryPosition);
            } else {
                drop(st);
                say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
            }
        }
        Action::Shuffle => {
            let mut st = state.borrow_mut();
            let on = !st.queue.shuffle;
            st.queue.shuffle = on;
            st.send(Command::SetShuffle(on));
            relabel_menus(ui, &st);
            drop(st);
            say(ui, s::shuffle_set(on), Some(Priority::Medium));
        }
        Action::Repeat => {
            let mut st = state.borrow_mut();
            let repeat = match st.queue.repeat {
                Repeat::Off => Repeat::All,
                Repeat::All => Repeat::One,
                Repeat::One => Repeat::Off,
            };
            st.queue.repeat = repeat;
            st.send(Command::SetRepeat(repeat));
            relabel_menus(ui, &st);
            drop(st);
            say(ui, s::repeat_set(repeat), Some(Priority::Medium));
        }
        Action::AddToQueue => add_selected(ui, state, false),
        Action::PlayNext => add_selected(ui, state, true),
        Action::GoToQueue => {
            let shown = go_to_queue(ui, &mut state.borrow_mut());
            if !shown {
                say(ui, s::QUEUE_HIDDEN, Some(Priority::High));
            }
        }
        Action::ShowTracks | Action::ShowAlbums | Action::ShowArtists | Action::ShowPlaylists => {
            if let Some(kind) = Kind::ALL.into_iter().find(|k| k.action() == action) {
                set_kind(ui, state, kind);
            }
        }
        Action::GoBack => go_back(ui, state),
        Action::GoToSearch => {
            ui.search.set_focus();
            ui.search.select_all();
        }
        Action::SearchLyrics => {
            if !state.borrow().settings.lyrics_search {
                say(ui, s::LYRICS_SEARCH_OFF, Some(Priority::Medium));
                return;
            }
            // Choosing from code sends no event, and the field says what it's for when
            // focused: "Search, edit", with "Search by: Lyrics" after it.
            ui.search_by.set_selection(1);
            ui.search.set_focus();
            ui.search.select_all();
        }
        // Handled in `items`.
        Action::AddToCollection
        | Action::RemoveFromCollection
        | Action::AddToPlaylist
        | Action::GoToAlbum
        | Action::GoToArtist
        | Action::GoToCollection
        | Action::GoToHome
        | Action::GoToExplore
        | Action::GoToReleases
        | Action::Radio
        | Action::Lyrics
        | Action::CopyLink
        | Action::Edit
        | Action::RefreshCollection => {}
        // Handled in `player_view_action`.
        Action::PlayerView => {}
    }
}

/// The player view's part in an action: the toggle itself, Back, and the actions that go to
/// a list, which show the lists first. True when that's all there was to do.
fn player_view_action(ui: &Ui, state: &Rc<RefCell<State>>, action: Action) -> bool {
    let mut st = state.borrow_mut();
    match action {
        Action::PlayerView => {
            if st.player {
                leave_player(ui, &mut st, None);
            } else {
                enter_player(ui, &mut st);
            }
            true
        }
        _ if !st.player => false,
        Action::GoBack => {
            leave_player(ui, &mut st, None);
            true
        }
        // The main view's handling serves both views.
        Action::GoToQueue => false,
        Action::GoToSearch | Action::SearchLyrics => {
            leave_player(ui, &mut st, Some(&ui.search));
            false
        }
        Action::ShowTracks | Action::ShowAlbums | Action::ShowArtists | Action::ShowPlaylists => {
            leave_player(ui, &mut st, Some(&ui.results));
            false
        }
        _ => false,
    }
}

fn media_key(ui: &Ui, state: &Rc<RefCell<State>>, event: MediaControlEvent) {
    tracing::debug!("media key {event:?}");
    let (playing, paused) = {
        let st = state.borrow();
        (st.now.is_some(), st.paused)
    };
    match event {
        MediaControlEvent::Play if playing && !paused => {}
        MediaControlEvent::Pause if !playing || paused => {}
        MediaControlEvent::Play | MediaControlEvent::Pause | MediaControlEvent::Toggle => {
            act(ui, state, Action::PlayPause);
        }
        MediaControlEvent::Next => act(ui, state, Action::Next),
        MediaControlEvent::Previous => act(ui, state, Action::Previous),
        MediaControlEvent::Stop => act(ui, state, Action::Stop),
        MediaControlEvent::Seek(SeekDirection::Forward) => act(ui, state, Action::Forward),
        MediaControlEvent::Seek(SeekDirection::Backward) => act(ui, state, Action::Back),
        MediaControlEvent::SeekBy(direction, by) => {
            let secs = by.as_secs_f64();
            seek(ui, state, if direction == SeekDirection::Forward { secs } else { -secs });
        }
        MediaControlEvent::SetPosition(at) if playing => {
            state.borrow().send(Command::SeekTo(at.0.as_secs_f64()));
        }
        _ => {}
    }
}

/// Drains the channel on the GUI thread, where widgets may be touched.
fn poll(ui: Ui, state: &Rc<RefCell<State>>, rx: Receiver<Incoming>) -> &'static Timer<Frame> {
    let timer: &'static Timer<Frame> = Box::leak(Box::new(Timer::new(&ui.frame)));
    let state = state.clone();
    // A modal opened while handling an event runs its own loop, in which this timer still
    // ticks. Events wait until it closes.
    let busy = Rc::new(Cell::new(false));
    timer.on_tick(move |_| {
        if busy.replace(true) {
            return;
        }
        while let Ok(incoming) = rx.try_recv() {
            match incoming {
                Incoming::Core(event) => handle(&ui, &state, *event),
                Incoming::Hotkey(action) => act(&ui, &state, action),
                Incoming::Media(event) => media_key(&ui, &state, event),
                Incoming::Ring(message) => ring(&ui, &state, message),
                Incoming::UpdateFound(version) => {
                    tracing::info!("offering version {version}");
                    state.borrow_mut().update_found = Some(version);
                }
            }
        }
        if let Ok(mut st) = state.try_borrow_mut()
            && st.player
        {
            sync_position(&ui, &mut st);
        }
        if state.borrow().update_quit.load(Ordering::Relaxed) {
            // The updater's installer waits for Tidality to close.
            ui.frame.close(true);
        } else if state.borrow().update_found.is_some() && window_is_free(&ui) {
            state.borrow_mut().update_found = None;
            check_for_updates(&ui, &state, ship_shape::ui::CheckTrigger::Automatic);
        }
        busy.set(false);
    });
    timer.start(POLL_MS, false);
    timer
}

fn handle(ui: &Ui, state: &Rc<RefCell<State>>, event: CoreEvent) {
    tracing::debug!("event {event:?}");
    match event {
        CoreEvent::NeedsCredentials { path } => {
            let answer = MessageDialog::builder(&ui.frame, &s::needs_credentials(&path.display().to_string()), s::APP_NAME)
                .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::IconQuestion)
                .build()
                .show_modal();
            if answer == ID_YES {
                state.borrow().send(Command::UseTidlersCredentials);
            } else {
                ui.frame.close(true);
            }
        }
        CoreEvent::Ready { settings, account } => {
            if settings.check_for_updates {
                let st = state.borrow();
                updates::check_quietly(st.updater.clone(), settings.update_channel, st.incoming.clone(), Incoming::UpdateFound);
            }
            let mut st = state.borrow_mut();
            st.settings = settings.clone();
            st.collection_kind = Kind::of(settings.collection_kind);
            st.volume = settings.volume;
            st.quality = settings.quality;
            st.queue.shuffle = settings.shuffle;
            st.queue.repeat = settings.repeat;
            if let Some(bar) = ui.frame.get_menu_bar() {
                let i = Quality::ALL_BEST_FIRST.iter().position(|q| *q == settings.quality).unwrap_or(0);
                bar.check_item(ID_QUALITY + i as i32, true);
            }
            relabel_menus(ui, &st);
            match account {
                Some(a) => {
                    st.view = View::Main;
                    apply_view(ui, &st);
                    let kind = st.collection_kind.collection();
                    items::load_collection(&mut st, kind);
                    fill_list(ui, &mut st);
                    ui.results.set_focus();
                    let link = st.pending_link.take();
                    drop(st);
                    say(ui, &s::logged_in(a.username.as_deref(), a.subscription.as_deref(), a.kind), None);
                    if let Some(link) = link {
                        open_link(ui, state, link);
                    }
                }
                None => {
                    st.view = View::Login;
                    st.login = Login::Idle;
                    apply_view(ui, &st);
                    ui.login_browser.set_focus();
                    drop(st);
                    say(ui, s::LOGIN_INTRO, None);
                }
            }
        }
        CoreEvent::BrowserLogin { url } => {
            let mut st = state.borrow_mut();
            if st.login != Login::Waiting {
                return;
            }
            st.login = Login::Browser;
            st.login_url = url.clone();
            ui.link.change_value(&url);
            ui.steps.set_label(s::LOGIN_BROWSER_STEPS);
            ui.redirect.change_value("");
            apply_view(ui, &st);
            ui.steps.wrap(ui.panel.get_size().width.max(200) - 2 * PAD);
            ui.open.set_focus();
            ui.panel.layout();
            drop(st);
            say(ui, s::LOGIN_BROWSER_STARTED, Some(Priority::Low));
        }
        CoreEvent::DeviceLogin { url, code } => {
            let mut st = state.borrow_mut();
            if st.login != Login::Waiting {
                return;
            }
            st.login = Login::Device;
            st.login_url = url.clone();
            ui.link.change_value(&url);
            ui.steps.set_label(&s::login_device_steps(&code));
            apply_view(ui, &st);
            ui.steps.wrap(ui.panel.get_size().width.max(200) - 2 * PAD);
            ui.open.set_focus();
            ui.panel.layout();
            drop(st);
            say(ui, &s::login_device_started(&code), Some(Priority::Low));
        }
        CoreEvent::LoggedIn(a) => {
            let mut st = state.borrow_mut();
            st.view = View::Main;
            st.login = Login::Idle;
            st.login_url.clear();
            apply_view(ui, &st);
            let kind = st.collection_kind.collection();
            items::load_collection(&mut st, kind);
            fill_list(ui, &mut st);
            ui.results.set_focus();
            let link = st.pending_link.take();
            drop(st);
            say(ui, &s::logged_in(a.username.as_deref(), a.subscription.as_deref(), a.kind), Some(Priority::Medium));
            if let Some(link) = link {
                open_link(ui, state, link);
            }
        }
        CoreEvent::LoggedOut => {
            let mut st = state.borrow_mut();
            st.view = View::Login;
            st.player = false;
            st.login = Login::Idle;
            st.results = None;
            st.stack.truncate(1);
            st.collection.clear();
            st.collection_loading.clear();
            st.favorites.clear();
            st.pending_playlist_add = None;
            st.folders.clear();
            st.quiet_playlists = None;
            st.now = None;
            st.loading = false;
            if let Some(m) = st.media.as_mut() {
                m.stopped();
            }
            ui.now.change_value(s::NOTHING_PLAYING);
            ui.frame.set_title(&s::window_title(None));
            ui.login_browser.set_focus();
            apply_view(ui, &st);
            drop(st);
            say(ui, s::LOGGED_OUT, Some(Priority::Medium));
        }
        CoreEvent::SearchDone { request, results } => {
            let mut st = state.borrow_mut();
            if st.search_request != Some(request) {
                return;
            }
            st.search_request = None;
            let summary = s::search_done(&results);
            st.results = Some(results);
            st.stack.truncate(1);
            st.stack.push(Place { screen: Screen::Search, selection: 0 });
            fill_list(ui, &mut st);
            drop(st);
            say(ui, &summary, Some(Priority::Medium));
        }
        CoreEvent::LyricsSearchDone { request, query, hits } => {
            let mut st = state.borrow_mut();
            if st.lyrics_request != Some(request) {
                return;
            }
            st.lyrics_request = None;
            let summary = s::lyrics_done(hits.len());
            st.stack.truncate(1);
            st.stack.push(Place { screen: Screen::Lyrics { query, hits }, selection: 0 });
            fill_list(ui, &mut st);
            drop(st);
            // The focus stays where it is; the list says what it holds when it's reached.
            say(ui, &summary, Some(Priority::Medium));
        }
        CoreEvent::Opened { request, container, tracks, positions } => {
            let mut st = state.borrow_mut();
            if st.open_request != Some(request) {
                return;
            }
            st.open_request = None;
            if st.open_at_root {
                st.stack.truncate(1);
            }
            let summary = s::opened(&container, tracks.len());
            st.stack.push(Place { screen: Screen::Container { container, tracks, positions }, selection: 0 });
            fill_list(ui, &mut st);
            leave_player(ui, &mut st, Some(&ui.results));
            drop(st);
            ui.results.set_focus();
            say(ui, &summary, Some(Priority::Low));
        }
        CoreEvent::PageOpened { request, mut page } => {
            let mut st = state.borrow_mut();
            if st.open_request != Some(request) {
                return;
            }
            st.open_request = None;
            let names = st.open_names.take();
            if page.sections.is_empty() {
                drop(st);
                say(ui, names.map_or(s::EMPTY_PAGE, |n| n.1), Some(Priority::Medium));
                return;
            }
            if page.title.is_empty()
                && let Some((title, _)) = names
            {
                page.title = title.to_owned();
            }
            if st.open_at_root {
                st.stack.truncate(1);
            }
            let (screen, summary) = if page.sections.len() == 1 && page.bio.is_none() {
                // One section: straight to its rows, under the page's name.
                let section = page.sections.remove(0);
                let title = if page.title.is_empty() { s::section_title(&section).to_owned() } else { page.title };
                let summary = s::section_opened(&title, section.entries.len());
                let folder = st.open_folder.take();
                (Screen::Section { title, entries: section.entries, more: section.more, folder }, summary)
            } else {
                let summary = s::page_opened(&page);
                (Screen::Page { page }, summary)
            };
            st.stack.push(Place { screen, selection: 0 });
            fill_list(ui, &mut st);
            leave_player(ui, &mut st, Some(&ui.results));
            drop(st);
            ui.results.set_focus();
            say(ui, &summary, Some(Priority::Low));
        }
        CoreEvent::Lyrics { track, lyrics } => match lyrics {
            Some(text) => items::show_text(ui, state, s::lyrics_title(&track), text),
            None => say(ui, s::NO_LYRICS, Some(Priority::Medium)),
        },
        CoreEvent::CollectionOpened { kind, listing, .. } => items::collection_opened(ui, state, kind, listing),
        CoreEvent::FavoriteSet { item, on } => items::favorite_set(ui, state, item, on),
        CoreEvent::Undone { redo, what } => {
            let said = s::undone(redo, &what);
            items::applied(ui, state, what);
            say(ui, &said, Some(Priority::Medium));
        }
        CoreEvent::Changed(what) => {
            let said = s::changed(&what);
            items::applied(ui, state, what);
            say(ui, &said, Some(Priority::Medium));
        }
        CoreEvent::CantUndo { redo, why } => {
            let said = if why == CantUndo::Busy { s::undo_busy(redo) } else { s::nothing_to_undo(redo) };
            say(ui, said, Some(Priority::High));
        }
        CoreEvent::PlaylistDetails { playlist, details } => items::playlist_details(ui, state, playlist, details),
        CoreEvent::OwnPlaylists { choices, tracks } => items::own_playlists(ui, state, choices, tracks),
        CoreEvent::RemovedTracks { playlist, positions } => {
            // The dialog it was done from has said so.
            items::removed_from_playlist(ui, state, &playlist, &positions, None);
        }
        CoreEvent::FoldersChanged(change) => items::folders_changed(ui, state, change),
        CoreEvent::AddedToPlaylist { playlist, count, .. } => {
            items::playlists_changed(state);
            say(ui, &s::added_to_playlist(&playlist, count), Some(Priority::Medium));
        }
        CoreEvent::PlaylistCreated(playlist) => {
            items::playlists_changed(state);
            say(ui, &s::playlist_created(&playlist), Some(Priority::Low));
        }
        CoreEvent::RemovedFromPlaylist { playlist, index, .. } => {
            items::removed_from_playlist(ui, state, &playlist, &[index], Some(Priority::Medium));
        }
        CoreEvent::Loading(track) => {
            state.borrow_mut().loading = true;
            say(ui, &s::loading(&track), None);
        }
        CoreEvent::Playing(now) => {
            let mut st = state.borrow_mut();
            st.loading = false;
            st.paused = false;
            ui.now.change_value(&s::now_playing_text(&now, false));
            ui.frame.set_title(&s::window_title(Some(&now)));
            if let Some(m) = st.media.as_mut() {
                m.playing(&now);
            }
            let spoken = s::now_playing_spoken(&now);
            st.now = Some(now);
            refresh_queue(ui, &st);
            sync_player(ui, &st);
            drop(st);
            say(ui, &spoken, Some(Priority::Medium));
        }
        CoreEvent::Output(change) => {
            let mut st = state.borrow_mut();
            let paused = st.paused;
            if let OutputChange::Moved { to, .. } = &change
                && let Some(now) = st.now.as_mut()
            {
                now.output = to.clone();
                ui.now.change_value(&s::now_playing_text(now, paused));
            }
            drop(st);
            say(ui, &s::output_change(&change), Some(Priority::Medium));
        }
        CoreEvent::Inspected { entry, inspection } => {
            let mut st = state.borrow_mut();
            let paused = st.paused;
            if let Some(now) = st.now.as_mut().filter(|n| n.entry == entry) {
                now.inspection = Some(inspection);
                ui.now.change_value(&s::now_playing_text(now, paused));
            }
        }
        CoreEvent::Paused(paused) => {
            let mut st = state.borrow_mut();
            st.paused = paused;
            if let Some(now) = &st.now {
                ui.now.change_value(&s::now_playing_text(now, paused));
            }
            if let Some(m) = st.media.as_mut() {
                m.paused(paused, None);
            }
            refresh_queue(ui, &st);
            sync_player(ui, &st);
            drop(st);
            say(ui, if paused { s::PAUSED } else { s::RESUMED }, Some(Priority::High));
        }
        CoreEvent::Stopped => {
            end_track(ui, state);
            say(ui, s::STOPPED, Some(Priority::High));
        }
        CoreEvent::Finished(track) => {
            end_track(ui, state);
            say(ui, &s::finished(&track), Some(Priority::Low));
        }
        CoreEvent::Queue(view) => {
            let mut st = state.borrow_mut();
            let before: HashSet<u64> = st.queue.rows.iter().map(|r| r.id).collect();
            st.queue = view;
            relabel_menus(ui, &st);
            fill_queue(ui, &st, &before);
        }
        CoreEvent::Added { count, next } => say(ui, &s::added(count, next), Some(Priority::Medium)),
        CoreEvent::QueueEdge { forward } => {
            say(ui, if forward { s::END_OF_QUEUE } else { s::START_OF_QUEUE }, Some(Priority::High));
        }
        CoreEvent::Position { secs, duration } => match secs {
            Some(secs) => say(ui, &s::position(secs, duration), Some(Priority::High)),
            None => say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High)),
        },
        CoreEvent::Failed(failure) => failed(ui, state, &failure),
    }
}

/// Fills the queue list. `before` holds the entries it showed: when none of them is left,
/// it's a new queue, and the selection goes to the track playing.
fn fill_queue(ui: &Ui, st: &State, before: &HashSet<u64>) {
    let q = &st.queue;
    if q.rows.is_empty() {
        ui.queue.update_labelled(vec![(NO_ENTRY, s::QUEUE_EMPTY.to_owned())], Select::Start);
        return;
    }
    let current = match &st.now {
        Some(now) if q.current == Some(now.entry) => {
            if st.paused { s::RowState::Paused } else { s::RowState::Playing }
        }
        _ => s::RowState::Stopped,
    };
    let rows = q
        .rows
        .iter()
        .map(|r| (r.id, s::queue_row(&r.track, (Some(r.id) == q.current).then_some(current))))
        .collect();
    let replaced = !q.rows.iter().any(|r| before.contains(&r.id));
    let select = match q.current {
        Some(id) if replaced => Select::Key(id),
        _ => Select::Keep,
    };
    ui.queue.update_labelled(rows, select);
}

fn end_track(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    st.now = None;
    st.paused = false;
    if let Some(m) = st.media.as_mut() {
        m.stopped();
    }
    ui.now.change_value(s::NOTHING_PLAYING);
    ui.frame.set_title(&s::window_title(None));
    refresh_queue(ui, &st);
    sync_player(ui, &st);
}

/// Redraws the queue's rows in place, for a change of playing state.
fn refresh_queue(ui: &Ui, st: &State) {
    let shown: HashSet<u64> = st.queue.rows.iter().map(|r| r.id).collect();
    fill_queue(ui, st, &shown);
}

fn failed(ui: &Ui, state: &Rc<RefCell<State>>, failure: &Failure) {
    let mut st = state.borrow_mut();
    match failure {
        Failure::Login(_) => match st.login {
            Login::Finishing => {
                st.login = Login::Browser;
                apply_view(ui, &st);
                ui.redirect.set_focus();
                ui.redirect.select_all();
            }
            Login::Device | Login::Waiting => {
                st.login = Login::Idle;
                ui.login_browser.set_focus();
                apply_view(ui, &st);
            }
            _ => {}
        },
        Failure::Search(_) => st.search_request = None,
        Failure::LyricsSearch { request, .. } => {
            // A search typed over since: nobody's waiting for it.
            if st.lyrics_request != Some(*request) {
                return;
            }
            st.lyrics_request = None;
        }
        Failure::Open(_) => {
            st.open_request = None;
            st.pending_playlist_add = None;
        }
        Failure::OpenCollection { kind, .. } => {
            st.collection_loading.remove(kind);
            if *kind == CollectionKind::Playlists {
                st.quiet_playlists = None;
            }
            if matches!(st.top().screen, Screen::Collection) {
                fill_list(ui, &mut st);
            }
        }
        Failure::Play { .. } => st.loading = false,
        Failure::Audio(_) => {
            drop(st);
            end_track(ui, state);
            st = state.borrow_mut();
        }
        _ => {}
    }
    drop(st);
    say(ui, &s::failure(failure), Some(Priority::High));
}

fn finish_login(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    if st.login != Login::Browser {
        return;
    }
    let address = ui.redirect.get_value().trim().to_owned();
    if address.is_empty() {
        drop(st);
        ui.redirect.set_focus();
        say(ui, s::LOGIN_PASTE_FIRST, Some(Priority::High));
        return;
    }
    st.login = Login::Finishing;
    st.send(Command::FinishBrowserLogin(address));
    apply_view(ui, &st);
    drop(st);
    say(ui, s::LOGIN_WORKING, Some(Priority::Low));
}

fn log_out(ui: &Ui, state: &Rc<RefCell<State>>) {
    let answer = MessageDialog::builder(&ui.frame, s::CONFIRM_LOG_OUT, s::APP_NAME)
        .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::NoDefault | MessageDialogStyle::IconQuestion)
        .build()
        .show_modal();
    if answer == ID_YES {
        state.borrow().send(Command::LogOut);
    }
}

fn submit_search(ui: &Ui, state: &Rc<RefCell<State>>) {
    let query = ui.search.get_value().trim().to_owned();
    if query.is_empty() {
        return;
    }
    let by_lyrics = state.borrow().settings.lyrics_search && ui.search_by.get_selection() == Some(1);
    if let Some(link) = tidality_core::links::parse(&query) {
        open_link(ui, state, link);
        return;
    }
    if tidality_core::links::is_tidal_address(&query) {
        say(ui, s::NOT_A_LINK, Some(Priority::High));
        return;
    }
    let mut st = state.borrow_mut();
    let request = st.request_id();
    // One search at a time: the other kind's answer, if late, is dropped.
    if by_lyrics {
        st.search_request = None;
        st.lyrics_request = Some(request);
        st.send(Command::LyricsSearch { request, query });
        drop(st);
        // It takes a second or two (Genius, then TIDAL for each song): say it's on its way.
        say(ui, s::SEARCHING_LYRICS, Some(Priority::Low));
    } else {
        st.lyrics_request = None;
        st.search_request = Some(request);
        st.send(Command::Search { request, query });
        drop(st);
        say(ui, s::SEARCHING, None);
    }
}

/// The Show box applies to the collection and TIDAL's search results, not to tracks found by
/// lyrics, nor to what was opened from them.
fn kind_shown(st: &State) -> bool {
    !matches!(
        st.stack.iter().rev().find(|p| matches!(p.screen, Screen::Search | Screen::Collection | Screen::Lyrics { .. })),
        Some(Place { screen: Screen::Lyrics { .. }, .. })
    )
}

fn set_kind(ui: &Ui, state: &Rc<RefCell<State>>, kind: Kind) {
    let mut st = state.borrow_mut();
    if st.view != View::Main {
        return;
    }
    // From an album or playlist, back to the list of four kinds it was opened from.
    let base = st.stack.iter().rposition(|p| matches!(p.screen, Screen::Search | Screen::Collection)).unwrap_or(0);
    st.stack.truncate(base + 1);
    st.stack[base].selection = 0;
    st.open_request = None;
    let mut loading = None;
    if matches!(st.stack[base].screen, Screen::Collection) {
        st.collection_kind = kind;
        st.send(Command::SetCollectionKind(kind.collection()));
        if items::load_collection(&mut st, kind.collection()) {
            loading = Some(kind.collection());
        }
    } else {
        st.kind = kind;
    }
    fill_list(ui, &mut st);
    drop(st);
    if let Some(kind) = loading {
        say(ui, s::collection_opening(kind), None);
    }
}

/// The kind the Show box and the View menu say: of the collection or the search results
/// at or below the list shown.
fn shown_kind(st: &State) -> Kind {
    match st.stack.iter().rev().find(|p| matches!(p.screen, Screen::Search | Screen::Collection)) {
        Some(Place { screen: Screen::Search, .. }) => st.kind,
        _ => st.collection_kind,
    }
}

fn go_back(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    st.open_request = None;
    if st.stack.len() > 1 {
        st.stack.pop();
        if matches!(st.top().screen, Screen::Collection) {
            // Dropped as out of date while it wasn't shown: it's read again.
            let kind = st.collection_kind.collection();
            items::load_collection(&mut st, kind);
        }
        fill_list(ui, &mut st);
    } else {
        drop(st);
        say(ui, s::NOTHING_TO_GO_BACK_TO, Some(Priority::Medium));
    }
}

/// Opens what a tidal.com link points to, on top of what's shown.
fn open_link(ui: &Ui, state: &Rc<RefCell<State>>, link: Link) {
    let mut st = state.borrow_mut();
    let request = st.request_id();
    st.open_request = Some(request);
    st.open_at_root = false;
    st.send(Command::OpenLink { request, link });
    drop(st);
    say(ui, s::OPENING_LINK, None);
}

/// Another copy was started (`message` holds its arguments), or this one with arguments:
/// come to the front, and open the link if there is one.
fn ring(ui: &Ui, state: &Rc<RefCell<State>>, message: Vec<String>) {
    if ui.frame.is_shown() {
        if ui.frame.is_iconized() {
            ui.frame.iconize(false);
        }
        ui.frame.raise();
    }
    let Some(text) = message.iter().find(|a| !a.trim().is_empty()) else { return };
    let Some(link) = tidality_core::links::parse(text) else {
        say(ui, s::NOT_A_LINK, Some(Priority::High));
        return;
    };
    let mut st = state.borrow_mut();
    if st.view == View::Main {
        drop(st);
        open_link(ui, state, link);
    } else {
        st.pending_link = Some(link);
    }
}

/// Fills the results list from the screen on top of the stack.
fn fill_list(ui: &Ui, st: &mut State) {
    let kind = shown_kind(st);
    ui.kind.set_selection(kind.index() as u32);
    if let Some(bar) = ui.frame.get_menu_bar() {
        // None while lyrics matches are shown: no kind applies to them.
        let applies = kind_shown(st);
        for k in Kind::ALL {
            bar.check_item(action_id(k.action()), applies && k == kind);
        }
    }
    let (label, rows, items): (String, Vec<String>, bool) = match &st.top().screen {
        Screen::Search => {
            let label = s::results_label(st.kind.index());
            match &st.results {
                None => (label, vec![s::NOT_YET_SEARCHED.to_owned()], false),
                Some(r) => {
                    let (rows, empty): (Vec<String>, &str) = match st.kind {
                        Kind::Tracks => (r.tracks.iter().map(|t| s::track_row(t, false)).collect(), s::NO_TRACKS),
                        Kind::Albums => (r.albums.iter().map(s::album_row).collect(), s::NO_ALBUMS),
                        Kind::Artists => (r.artists.iter().map(s::artist_row).collect(), s::NO_ARTISTS),
                        Kind::Playlists => (r.playlists.iter().map(s::playlist_row).collect(), s::NO_PLAYLISTS),
                    };
                    if rows.is_empty() { (label, vec![empty.to_owned()], false) } else { (label, rows, true) }
                }
            }
        }
        Screen::Lyrics { query, hits } => {
            let label = s::lyrics_results_label(query);
            if hits.is_empty() {
                (label, vec![s::NO_LYRICS_MATCHES.to_owned()], false)
            } else {
                (label, hits.iter().map(s::lyrics_row).collect(), true)
            }
        }
        Screen::Page { page } => {
            let bio = page.bio.as_ref().map(|_| s::BIOGRAPHY_ROW.to_owned());
            let rows = bio.into_iter().chain(page.sections.iter().map(s::section_row)).collect();
            (s::page_label(s::page_title(page)), rows, true)
        }
        Screen::Section { title, folder: Some(_), entries, .. } if entries.is_empty() => {
            // Its last playlist moved out.
            (s::page_label(title), vec![s::FOLDER_EMPTY.to_owned()], false)
        }
        Screen::Section { title, entries, more, .. } => {
            let mixed = entries.windows(2).any(|w| std::mem::discriminant(&w[0]) != std::mem::discriminant(&w[1]));
            let mut rows: Vec<String> = entries.iter().map(|e| s::entry_row(e, mixed)).collect();
            if more.is_some() {
                rows.push(s::SHOW_ALL.to_owned());
            }
            (s::page_label(title), rows, true)
        }
        Screen::Container { container, tracks, .. } => {
            let numbered = matches!(container, Container::Album(_));
            let rows: Vec<String> = tracks.iter().map(|t| s::track_row(t, numbered)).collect();
            let label = s::container_label(container);
            if rows.is_empty() { (label, vec![s::EMPTY_CONTAINER.to_owned()], false) } else { (label, rows, true) }
        }
        Screen::Collection => {
            let kind = st.collection_kind.collection();
            let label = s::collection_label(kind).to_owned();
            match st.collection.get(&kind) {
                Some(listing) => {
                    let rows: Vec<String> = match listing {
                        Listing::Tracks(v) => v.iter().map(|t| s::track_row(t, false)).collect(),
                        Listing::Albums(v) => v.iter().map(s::album_row).collect(),
                        Listing::Artists(v) => v.iter().map(s::artist_row).collect(),
                        Listing::Playlists { folders, playlists } => {
                            folders.iter().map(s::folder_row).chain(playlists.iter().map(s::playlist_row)).collect()
                        }
                    };
                    if rows.is_empty() {
                        (label, vec![s::collection_empty(kind).to_owned()], false)
                    } else {
                        (label, rows, true)
                    }
                }
                None if st.collection_loading.contains(&kind) => {
                    (label, vec![s::collection_opening(kind).to_owned()], false)
                }
                None => (label, vec![s::COLLECTION_NOT_LOADED.to_owned()], false),
            }
        }
    };
    st.rows_are_items = items;
    ui.results_label.set_label(&label);
    let refs: Vec<&str> = rows.iter().map(String::as_str).collect();
    ui.results.set_items(&refs);
    let selection = st.top().selection.min(rows.len().saturating_sub(1) as u32);
    ui.results.set_selection(selection, true);
    let kind = st.view == View::Main && !st.player && kind_shown(st);
    if ui.kind.is_shown() != kind {
        if !kind && ui.kind.has_focus() {
            ui.results.set_focus();
        }
        ui.kind_label.show(kind);
        ui.kind.show(kind);
    }
    ui.panel.layout();
}

/// Enter on a row: play from this track on, open an album, artist, playlist or mix, or a
/// page's section.
fn activate(ui: &Ui, state: &Rc<RefCell<State>>) {
    if open_section(ui, state) {
        return;
    }
    let item = items::listed_item(ui, &state.borrow());
    match item {
        Some(items::Item::Track { tracks, index }) => state.borrow().send(Command::PlayTracks { tracks, start: index }),
        Some(item) => items::open_item(ui, state, &item),
        None => {}
    }
}

/// On a page, opens the selected section. Returns whether a page was shown.
fn open_section(ui: &Ui, state: &Rc<RefCell<State>>) -> bool {
    let mut st = state.borrow_mut();
    let Screen::Page { page } = &st.top().screen else { return false };
    let Some(mut row) = ui.results.get_selection().map(|i| i as usize) else { return true };
    if let Some(bio) = &page.bio {
        if row == 0 {
            let (title, text) = (s::biography_title(s::page_title(page)), bio.clone());
            drop(st);
            items::show_text(ui, state, title, text);
            return true;
        }
        row -= 1;
    }
    let Some(section) = page.sections.get(row) else { return true };
    let title = s::section_title(section).to_owned();
    let summary = s::section_opened(&title, section.entries.len());
    let screen = Screen::Section { title, entries: section.entries.clone(), more: section.more.clone(), folder: None };
    st.open_request = None;
    st.stack.push(Place { screen, selection: 0 });
    fill_list(ui, &mut st);
    drop(st);
    say(ui, &summary, Some(Priority::Low));
    true
}

/// Adds the selected item to the queue: a track, or a container's tracks.
fn add_selected(ui: &Ui, state: &Rc<RefCell<State>>, next: bool) {
    let st = state.borrow();
    let item = items::focused_item(ui, &st);
    match item.as_ref().map(items::Item::source) {
        Some(Some(TrackSource::Tracks(tracks))) => st.send(Command::AddToQueue { tracks, next }),
        Some(Some(TrackSource::Container(container))) => st.send(Command::AddContainerToQueue { container, next }),
        Some(None) => {
            drop(st);
            say(ui, s::CANT_QUEUE_PAGE, Some(Priority::High));
        }
        None => {
            drop(st);
            say(ui, s::SELECT_A_RESULT, Some(Priority::High));
        }
    }
}

/// Pauses or resumes; with nothing playing, starts the queue where it stands.
fn toggle_pause(ui: &Ui, state: &Rc<RefCell<State>>) {
    let st = state.borrow();
    if st.now.is_some() {
        st.send(Command::TogglePause);
        return;
    }
    let q = &st.queue;
    let resume = q.current.or_else(|| q.rows.first().map(|r| r.id));
    match resume {
        Some(id) if !st.loading => st.send(Command::PlayEntry(id)),
        Some(_) => {}
        None => {
            drop(st);
            say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
        }
    }
}

fn stop(ui: &Ui, state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    if st.now.is_some() || st.loading {
        st.loading = false;
        st.send(Command::Stop);
    } else {
        drop(st);
        say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
    }
}

fn seek(ui: &Ui, state: &Rc<RefCell<State>>, secs: f64) {
    let st = state.borrow();
    if st.now.is_some() {
        st.send(Command::SeekBy(secs));
    } else {
        drop(st);
        say(ui, s::NOTHING_PLAYING_SPOKEN, Some(Priority::High));
    }
}

fn change_volume(ui: &Ui, state: &Rc<RefCell<State>>, step: i32, up: bool) {
    let mut st = state.borrow_mut();
    let v = next_volume(st.volume, step, up);
    st.volume = v;
    st.send(Command::SetVolume(v));
    sync_player(ui, &st);
    drop(st);
    // On the slider, the screen reader says its new value itself.
    say(ui, &s::volume(v), (!ui.volume.has_focus()).then_some(Priority::Medium));
}

/// The next whole step up or down: from 37% by 5, that's 40% or 35%. Whole percents,
/// so repeated changes don't drift.
fn next_volume(volume: f32, step: i32, up: bool) -> f32 {
    let now = (volume * 100.0).round() as i32;
    let next = if up { (now / step + 1) * step } else { ((now + step - 1) / step - 1) * step };
    next.clamp(0, 100) as f32 / 100.0
}

fn copy_text(text: &str) -> bool {
    let clipboard = Clipboard::get();
    if !clipboard.open() {
        return false;
    }
    let mut data = TextDataObject::new(text);
    let ok = clipboard.set_data(&mut data);
    clipboard.close();
    ok
}

#[cfg(test)]
mod tests {
    use super::next_volume;

    #[test]
    fn volume_steps_land_on_whole_steps() {
        assert_eq!(next_volume(0.37, 5, true), 0.40);
        assert_eq!(next_volume(0.37, 5, false), 0.35);
        assert_eq!(next_volume(0.40, 5, true), 0.45);
        assert_eq!(next_volume(0.40, 5, false), 0.35);
        assert_eq!(next_volume(0.37, 1, true), 0.38);
        assert_eq!(next_volume(0.0, 1, false), 0.0);
        assert_eq!(next_volume(1.0, 5, true), 1.0);
    }
}
