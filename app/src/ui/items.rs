//! What a selected row stands for, and what can be done with it: the context menus, the
//! collection, playlists, and going to an album or artist.

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::rc::Rc;

use live_region::Priority;
use tidality_core::{
    AlbumItem, ArtistItem, CollectionKind, Command, Container, Entry, Favorite, FolderChange, FolderItem, Link, Listing,
    Applied, MixItem, PageLink, PageRef, PlaylistChoice, PlaylistDetails, PlaylistItem, RadioSeed, TrackItem, TrackSource,
};
use wx_utils::Answer;
use wxdragon::prelude::*;

use super::add_to_playlist::{self, Chosen};
use super::edit_playlist;
use super::{NO_ENTRY, Place, Screen, State, Ui, action_id, action_label, fill_list, say};
use crate::keymap::Action;
use crate::strings as s;

pub(super) const ID_CTX_PLAY: i32 = ID_HIGHEST + 10;
pub(super) const ID_CTX_OPEN: i32 = ID_HIGHEST + 11;
pub(super) const ID_CTX_REMOVE_QUEUED: i32 = ID_HIGHEST + 12;
pub(super) const ID_CTX_REMOVE_LISTED: i32 = ID_HIGHEST + 13;
const ID_CTX_NEW_FOLDER: i32 = ID_HIGHEST + 14;
const ID_CTX_RENAME_FOLDER: i32 = ID_HIGHEST + 15;
const ID_CTX_DELETE_FOLDER: i32 = ID_HIGHEST + 16;
const ID_CTX_MOVE_TO_FOLDER: i32 = ID_HIGHEST + 17;
const ID_CTX_DELETE_PLAYLIST: i32 = ID_HIGHEST + 18;
/// One id per artist from here, for "Go to artist" with several.
pub(super) const ID_CTX_ARTIST: i32 = ID_HIGHEST + 50;
const MAX_ARTISTS: usize = 30;
/// One id per action from here, in `Action::ALL` order: a context menu's item for an action
/// whose shortcut takes the track playing. It takes the selection, and shows no shortcut.
const ID_CTX_ACTION: i32 = ID_HIGHEST + 200;

/// Where an item command came from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Via {
    /// A shortcut or the menu bar.
    Shortcut,
    ContextMenu,
}

/// Popups and dialogs that wait for the handler that asked for them to return.
///
/// wxDragon skips a callback that is called again while it runs. A menu popped up from
/// the frame's menu handler (a shortcut runs there) would send its choice back to that
/// same handler, which is still running, and the choice would be lost. A dialog opened
/// from the engine's event timer would hold that timer up for as long as it is open.
/// So these run from a one-shot timer of their own.
enum Later {
    ArtistMenu { on_queue: bool },
    ChoosePlaylist { choices: Vec<PlaylistChoice>, tracks: Vec<TrackItem> },
    /// Then moves these playlists into it.
    NewFolder(Vec<PlaylistItem>),
    RenameFolder(FolderItem),
    DeleteFolder(FolderItem),
    MoveToFolder(PlaylistItem),
    EditPlaylist { playlist: PlaylistItem, details: PlaylistDetails },
    DeletePlaylist(PlaylistItem),
    /// A window of text to read: lyrics, a biography.
    Text { title: String, text: String },
}

struct Deferred {
    timer: &'static Timer<Frame>,
    jobs: RefCell<VecDeque<Later>>,
}

thread_local! {
    static DEFERRED: RefCell<Option<&'static Deferred>> = const { RefCell::new(None) };
}

fn later(ui: &Ui, state: &Rc<RefCell<State>>, job: Later) {
    let deferred = DEFERRED.with(|d| {
        *d.borrow_mut().get_or_insert_with(|| {
            let deferred: &'static Deferred =
                Box::leak(Box::new(Deferred { timer: Box::leak(Box::new(Timer::new(&ui.frame))), jobs: RefCell::default() }));
            let (ui, state) = (*ui, state.clone());
            deferred.timer.on_tick(move |_| {
                // Taken one at a time: a job's modal loop may let the next one in, so the
                // queue mustn't stay borrowed while a job runs.
                loop {
                    let job = deferred.jobs.borrow_mut().pop_front();
                    let Some(job) = job else { break };
                    run(&ui, &state, job);
                }
            });
            deferred
        })
    });
    deferred.jobs.borrow_mut().push_back(job);
    deferred.timer.start(1, true);
}

fn run(ui: &Ui, state: &Rc<RefCell<State>>, job: Later) {
    match job {
        Later::ArtistMenu { on_queue } => {
            let mut menu = artist_menu(&state.borrow().menu_artists);
            if on_queue {
                ui.queue.popup_menu(&mut menu);
            } else {
                ui.results.popup_menu(&mut menu, None);
            }
        }
        Later::ChoosePlaylist { choices, tracks } => choose_playlist(ui, state, choices, tracks),
        Later::NewFolder(playlists) => new_folder(ui, state, playlists),
        Later::RenameFolder(folder) => rename_folder(ui, state, folder),
        Later::DeleteFolder(folder) => delete_folder(ui, state, folder),
        Later::MoveToFolder(playlist) => move_to_folder(ui, state, playlist),
        Later::EditPlaylist { playlist, details } => edit_playlist(ui, state, playlist, details),
        Later::DeletePlaylist(playlist) => delete_playlist(ui, state, playlist),
        Later::Text { title, text } => wx_utils::show_text(&ui.frame, &title, &text),
    }
}

/// What Add to playlist adds, and how the dialog names it.
#[derive(Clone, Debug)]
pub(super) struct PlaylistAdd {
    source: TrackSource,
    what: Adding,
}

#[derive(Clone, Debug)]
pub(crate) enum Adding {
    Track(TrackItem),
    /// The track playing: no track was selected.
    Playing(TrackItem),
    Album(String),
    Playlist(String),
    Mix(String),
}

impl Adding {
    fn one_track(&self) -> bool {
        matches!(self, Adding::Track(_) | Adding::Playing(_))
    }
}

/// What Add to playlist works on: the track playing when `playing`, otherwise the selected
/// track, album, playlist or mix, and with none, the track playing. Never an artist: its top
/// tracks are a page, not a choice, and an artist's page "stands for" its artist when no row
/// is selected, so the shortcut pressed there while a track played added the artist's top
/// tracks.
fn playlist_add(ui: &Ui, st: &State, playing: bool) -> Option<PlaylistAdd> {
    let selected = if playing {
        None
    } else if ui.queue.has_focus() {
        queued_item(ui, st)
    } else if st.player {
        None
    } else {
        listed_item(ui, st)
    };
    let container = |c: Container, what: Adding| Some(PlaylistAdd { source: TrackSource::Container(c), what });
    match selected {
        Some(Item::Album(a)) => container(Container::Album(a.clone()), Adding::Album(a.title)),
        Some(Item::Playlist(p)) => container(Container::Playlist(p.clone()), Adding::Playlist(p.title)),
        Some(Item::Mix(m)) => container(Container::Mix(m.clone()), Adding::Mix(m.title)),
        Some(item) if item.track().is_some() => {
            let track = item.track()?.clone();
            Some(PlaylistAdd { source: TrackSource::Tracks(vec![track.clone()]), what: Adding::Track(track) })
        }
        _ => {
            let track = playing_item(st)?.track()?.clone();
            Some(PlaylistAdd { source: TrackSource::Tracks(vec![track.clone()]), what: Adding::Playing(track) })
        }
    }
}

/// What a row stands for.
#[derive(Clone, Debug)]
pub(super) enum Item {
    /// A track in the results, with the list it's in, so Enter plays on from it.
    Track { tracks: Vec<TrackItem>, index: usize },
    Album(AlbumItem),
    Artist(ArtistItem),
    Playlist(PlaylistItem),
    Mix(MixItem),
    /// Another of TIDAL's pages: a genre, or a section's "Show all".
    Link(PageLink),
    /// One of the user's playlist folders.
    Folder(FolderItem),
    /// A queue entry.
    Queued { entry: u64, track: TrackItem },
}

impl Item {
    /// What it's called, to say what Undo took back.
    fn name(&self) -> String {
        match self {
            Item::Album(a) => a.title.clone(),
            Item::Artist(a) => a.name.clone(),
            Item::Playlist(p) => p.title.clone(),
            Item::Mix(m) => m.title.clone(),
            Item::Link(l) => l.title.clone(),
            Item::Folder(f) => f.name.clone(),
            _ => self.track().map(|t| t.title.clone()).unwrap_or_default(),
        }
    }

    fn track(&self) -> Option<&TrackItem> {
        match self {
            Item::Track { tracks, index } => tracks.get(*index),
            Item::Queued { track, .. } => Some(track),
            _ => None,
        }
    }

    /// As the collection knows it. Own playlists are always in it, so they have none.
    pub(super) fn favorite(&self) -> Option<Favorite> {
        match self {
            Item::Album(a) => Some(Favorite::Album(a.id)),
            Item::Artist(a) => Some(Favorite::Artist(a.id)),
            Item::Playlist(p) if !p.owned => Some(Favorite::Playlist(p.uuid.clone())),
            Item::Playlist(_) | Item::Mix(_) | Item::Link(_) | Item::Folder(_) => None,
            _ => self.track().map(|t| Favorite::Track(t.id)),
        }
    }

    pub(super) fn container(&self) -> Option<Container> {
        match self {
            Item::Album(a) => Some(Container::Album(a.clone())),
            Item::Artist(a) => Some(Container::Artist(a.clone())),
            Item::Playlist(p) => Some(Container::Playlist(p.clone())),
            Item::Mix(m) => Some(Container::Mix(m.clone())),
            _ => None,
        }
    }

    /// The tracks it stands for, to add somewhere. None for a page link.
    pub(super) fn source(&self) -> Option<TrackSource> {
        match self.track() {
            Some(t) => Some(TrackSource::Tracks(vec![t.clone()])),
            None => self.container().map(TrackSource::Container),
        }
    }

    fn radio_seed(&self) -> Option<RadioSeed> {
        match self {
            Item::Artist(a) => Some(RadioSeed::Artist(a.clone())),
            _ => self.track().map(|t| RadioSeed::Track(t.clone())),
        }
    }

    /// What its tidal.com address points to. Folders and TIDAL's own pages have none.
    fn link(&self) -> Option<Link> {
        match self {
            Item::Album(a) => Some(Link::Album(a.id)),
            Item::Artist(a) => Some(Link::Artist(a.id)),
            Item::Playlist(p) => Some(Link::Playlist(p.uuid.clone())),
            Item::Mix(m) => Some(Link::Mix(m.id.clone())),
            Item::Link(_) | Item::Folder(_) => None,
            _ => self.track().map(|t| Link::Track(t.id)),
        }
    }

    fn album(&self) -> Option<AlbumItem> {
        self.track().and_then(TrackItem::album_item)
    }

    fn artists(&self) -> Vec<ArtistItem> {
        let all = match self {
            Item::Album(a) => a.artists.clone(),
            _ => self.track().map(|t| t.artists.clone()).unwrap_or_default(),
        };
        all.into_iter().filter(|a| a.id != 0).take(MAX_ARTISTS).collect()
    }
}

/// The selected row of the results list.
pub(super) fn listed_item(ui: &Ui, st: &State) -> Option<Item> {
    let index = ui.results.get_selection()? as usize;
    if !st.rows_are_items {
        return None;
    }
    let track = |tracks: &Vec<TrackItem>| (index < tracks.len()).then(|| Item::Track { tracks: tracks.clone(), index });
    match &st.top().screen {
        Screen::Container { tracks, .. } => track(tracks),
        Screen::Lyrics { hits, .. } => track(&hits.iter().map(|h| h.track.clone()).collect()),
        Screen::Collection => match st.collection.get(&st.collection_kind.collection())? {
            Listing::Tracks(t) => track(t),
            Listing::Albums(a) => a.get(index).cloned().map(Item::Album),
            Listing::Artists(a) => a.get(index).cloned().map(Item::Artist),
            Listing::Playlists { folders, playlists } => match folders.get(index) {
                Some(f) => Some(Item::Folder(f.clone())),
                None => playlists.get(index - folders.len()).cloned().map(Item::Playlist),
            },
        },
        Screen::Page { .. } => None,
        Screen::Section { title, entries, more, .. } => {
            if index == entries.len() {
                // "Show all" goes by the section's name.
                return more.clone().map(|mut link| {
                    if link.title.is_empty() {
                        link.title.clone_from(title);
                    }
                    Item::Link(link)
                });
            }
            Some(match entries.get(index)? {
                Entry::Track(_) => {
                    // Play from here plays on through the section's tracks.
                    let tracks: Vec<TrackItem> =
                        entries.iter().filter_map(|e| if let Entry::Track(t) = e { Some(t.clone()) } else { None }).collect();
                    let at = entries[..index].iter().filter(|e| matches!(e, Entry::Track(_))).count();
                    Item::Track { tracks, index: at }
                }
                Entry::Album(a) => Item::Album(a.clone()),
                Entry::Artist(a) => Item::Artist(a.clone()),
                Entry::Playlist(p) => Item::Playlist(p.clone()),
                Entry::Mix(m) => Item::Mix(m.clone()),
                Entry::Page(l) => Item::Link(l.clone()),
                Entry::Folder(f) => Item::Folder(f.clone()),
            })
        }
        Screen::Search => {
            let r = st.results.as_ref()?;
            match st.kind {
                super::Kind::Tracks => track(&r.tracks),
                super::Kind::Albums => r.albums.get(index).cloned().map(Item::Album),
                super::Kind::Artists => r.artists.get(index).cloned().map(Item::Artist),
                super::Kind::Playlists => r.playlists.get(index).cloned().map(Item::Playlist),
            }
        }
    }
}

fn queued_item(ui: &Ui, st: &State) -> Option<Item> {
    let entry = ui.queue.selected().filter(|id| *id != NO_ENTRY)?;
    let row = st.queue.rows.iter().find(|r| r.id == entry)?;
    Some(Item::Queued { entry, track: row.track.clone() })
}

/// What a command applies to: the track playing in the player view, the queue's selection
/// while the queue has the focus, the results list's otherwise.
pub(super) fn focused_item(ui: &Ui, st: &State) -> Option<Item> {
    if ui.queue.has_focus() {
        return queued_item(ui, st);
    }
    // The player view's other controls stand for the track playing.
    if st.player {
        return playing_item(st);
    }
    // An artist's page lists sections, not items: the page stands for its artist, so
    // following, radio and the link work there.
    listed_item(ui, st).or_else(|| match &st.top().screen {
        Screen::Page { page } => page.artist.clone().map(Item::Artist),
        _ => None,
    })
}

/// The queue entry playing, standing for its track.
fn playing_item(st: &State) -> Option<Item> {
    let entry = st.queue.current?;
    let row = st.queue.rows.iter().find(|r| r.id == entry)?;
    Some(Item::Queued { entry, track: row.track.clone() })
}

/// Whether `action`, come by `via`, works on the track playing rather than the selection.
fn takes_playing(st: &State, action: Action, via: Via) -> bool {
    via == Via::Shortcut && action.follows_playing() && st.settings.shortcuts_follow_playing
}

/// What an item command works on, or what to say when there's nothing.
fn command_item(ui: &Ui, st: &State, action: Action, via: Via) -> Result<Item, &'static str> {
    if takes_playing(st, action, via) {
        playing_item(st).ok_or(s::NOTHING_PLAYING_FOR_SHORTCUT)
    } else {
        focused_item(ui, st).ok_or(s::SELECT_A_RESULT)
    }
}

/// A context menu's item for `action`. One whose shortcut takes the track playing gets an id
/// of its own, so it takes the selection, and no shortcut, which would do something else.
fn append_action(menu: &Menu, st: &State, action: Action) {
    if takes_playing(st, action, Via::Shortcut) {
        let id = ID_CTX_ACTION + Action::ALL.iter().position(|a| *a == action).unwrap_or(0) as i32;
        menu.append(id, action.menu_label(), action.help(), ItemKind::Normal);
    } else {
        menu.append(action_id(action), &action_label(&st.keymap, action, st.queue.repeat), action.help(), ItemKind::Normal);
    }
}

/// The playlist the results list shows, if it's one of the user's.
fn own_playlist_shown(st: &State) -> Option<PlaylistItem> {
    match &st.top().screen {
        Screen::Container { container: Container::Playlist(p), .. } if p.owned => Some(p.clone()),
        _ => None,
    }
}

enum MenuEntry {
    Action(Action),
    Plain(i32, String),
    Artists(Vec<ArtistItem>),
}

/// Opens the context menu of the results list (`on_queue: false`) or the queue.
pub(super) fn show_menu(ui: &Ui, state: &Rc<RefCell<State>>, on_queue: bool) {
    let mut st = state.borrow_mut();
    if st.view != super::View::Main {
        return;
    }
    let enter = |label: &str| wx_utils::menu_label(label, "Enter");
    if !on_queue && matches!(st.top().screen, Screen::Page { .. }) {
        // A page's rows are its sections, which only open.
        let mut menu = Menu::builder().build();
        menu.append(ID_CTX_OPEN, &enter(s::CTX_OPEN), "", ItemKind::Normal);
        // An artist's page: following the artist.
        if let Screen::Page { page } = &st.top().screen
            && let Some(artist) = &page.artist
        {
            let a = if st.favorites.contains(&Favorite::Artist(artist.id)) {
                Action::RemoveFromCollection
            } else {
                Action::AddToCollection
            };
            menu.append_separator();
            append_action(&menu, &st, a);
            // The page stands for its artist here, as the shortcuts no longer may.
            append_action(&menu, &st, Action::Radio);
            append_action(&menu, &st, Action::CopyLink);
        }
        drop(st);
        ui.results.popup_menu(&mut menu, None);
        return;
    }
    let item = if on_queue { queued_item(ui, &st) } else { listed_item(ui, &st) };
    let Some(item) = item else { return };
    let mut first = Vec::new();
    match &item {
        Item::Track { .. } => first.push(MenuEntry::Plain(ID_CTX_PLAY, enter(s::CTX_PLAY_FROM_HERE))),
        Item::Album(_) | Item::Playlist(_) | Item::Mix(_) | Item::Artist(_) => {
            first.push(MenuEntry::Plain(ID_CTX_OPEN, enter(s::CTX_OPEN)));
            first.push(MenuEntry::Plain(ID_CTX_PLAY, s::CTX_PLAY.to_owned()));
        }
        Item::Link(_) | Item::Folder(_) => first.push(MenuEntry::Plain(ID_CTX_OPEN, enter(s::CTX_OPEN))),
        Item::Queued { .. } => {
            first.push(MenuEntry::Plain(ID_CTX_PLAY, enter(s::CTX_PLAY)));
            first.push(MenuEntry::Plain(ID_CTX_REMOVE_QUEUED, wx_utils::menu_label(s::CTX_REMOVE_FROM_QUEUE, "Delete")));
        }
    }
    if !matches!(item, Item::Queued { .. } | Item::Link(_) | Item::Folder(_)) {
        first.push(MenuEntry::Action(Action::PlayNext));
        first.push(MenuEntry::Action(Action::AddToQueue));
    }

    let mut second = Vec::new();
    if let Some(fav) = item.favorite() {
        second.push(MenuEntry::Action(if st.favorites.contains(&fav) {
            Action::RemoveFromCollection
        } else {
            Action::AddToCollection
        }));
    }
    if item.source().is_some() && !matches!(item, Item::Artist(_)) {
        second.push(MenuEntry::Action(Action::AddToPlaylist));
    }
    if !on_queue && own_playlist_shown(&st).is_some() && item.track().is_some() {
        second.push(MenuEntry::Plain(ID_CTX_REMOVE_LISTED, wx_utils::menu_label(s::CTX_REMOVE_FROM_PLAYLIST, "Delete")));
    }
    let in_playlists = !on_queue && shows_collection(&st, CollectionKind::Playlists);
    match &item {
        Item::Folder(_) if in_playlists => {
            second.push(MenuEntry::Plain(ID_CTX_RENAME_FOLDER, s::CTX_RENAME_FOLDER.to_owned()));
            second.push(MenuEntry::Plain(ID_CTX_DELETE_FOLDER, wx_utils::menu_label(s::CTX_DELETE_FOLDER, "Delete")));
        }
        Item::Playlist(_) if in_playlists || (!on_queue && shown_folder(&st).is_some()) => {
            second.push(MenuEntry::Plain(ID_CTX_MOVE_TO_FOLDER, s::CTX_MOVE_TO_FOLDER.to_owned()));
        }
        _ => {}
    }
    if let Item::Playlist(p) = &item
        && p.owned
        && !on_queue
    {
        second.push(MenuEntry::Action(Action::Edit));
        second.push(MenuEntry::Plain(ID_CTX_DELETE_PLAYLIST, wx_utils::menu_label(s::CTX_DELETE_PLAYLIST, "Delete")));
    }
    if in_playlists {
        second.push(MenuEntry::Plain(ID_CTX_NEW_FOLDER, s::CTX_NEW_FOLDER.to_owned()));
    }

    let mut third = Vec::new();
    if item.album().is_some() {
        third.push(MenuEntry::Action(Action::GoToAlbum));
    }
    let artists = item.artists();
    match artists.len() {
        0 => {}
        1 => third.push(MenuEntry::Action(Action::GoToArtist)),
        _ => third.push(MenuEntry::Artists(artists.clone())),
    }
    if item.radio_seed().is_some() {
        third.push(MenuEntry::Action(Action::Radio));
    }
    if item.track().is_some() {
        third.push(MenuEntry::Action(Action::Lyrics));
    }
    st.menu_artists = artists;

    let mut fourth = Vec::new();
    if item.link().is_some() {
        fourth.push(MenuEntry::Action(Action::CopyLink));
    }

    let mut menu = Menu::builder().build();
    let mut separate = false;
    for group in [first, second, third, fourth] {
        if group.is_empty() {
            continue;
        }
        if separate {
            menu.append_separator();
        }
        separate = true;
        for entry in group {
            match entry {
                MenuEntry::Action(a) => append_action(&menu, &st, a),
                MenuEntry::Plain(id, label) => {
                    menu.append(id, &label, "", ItemKind::Normal);
                }
                MenuEntry::Artists(list) => {
                    menu.append_submenu(artist_menu(&list), s::CTX_ARTISTS, Action::GoToArtist.help());
                }
            }
        }
    }
    // The menu's commands run inside the popup, and borrow the state themselves.
    drop(st);
    if on_queue {
        ui.queue.popup_menu(&mut menu);
    } else {
        ui.results.popup_menu(&mut menu, None);
    }
}

fn artist_menu(list: &[ArtistItem]) -> Menu {
    let menu = Menu::builder().build();
    for (i, a) in list.iter().enumerate() {
        // An `&` in a name would become a mnemonic.
        menu.append(ID_CTX_ARTIST + i as i32, &a.name.replace('&', "&&"), "", ItemKind::Normal);
    }
    menu
}

/// The context menu's own commands. Returns whether `id` was one.
pub(super) fn menu_command(ui: &Ui, state: &Rc<RefCell<State>>, id: i32) -> bool {
    match id {
        ID_CTX_PLAY => {
            let st = state.borrow();
            match focused_item(ui, &st) {
                Some(Item::Track { tracks, index }) => st.send(Command::PlayTracks { tracks, start: index }),
                Some(Item::Queued { entry, .. }) => st.send(Command::PlayEntry(entry)),
                Some(item) => {
                    if let Some(c) = item.container() {
                        st.send(Command::PlayContainer(c));
                    }
                }
                None => {}
            }
        }
        ID_CTX_OPEN if super::open_section(ui, state) => {}
        ID_CTX_OPEN => {
            let item = focused_item(ui, &state.borrow());
            if let Some(item) = item {
                open_item(ui, state, &item);
            }
        }
        ID_CTX_REMOVE_QUEUED => {
            if let Some(id) = ui.queue.selected().filter(|id| *id != NO_ENTRY) {
                state.borrow().send(Command::RemoveEntry(id));
            }
        }
        ID_CTX_REMOVE_LISTED => remove_listed(ui, state),
        ID_CTX_NEW_FOLDER => later(ui, state, Later::NewFolder(Vec::new())),
        ID_CTX_RENAME_FOLDER | ID_CTX_DELETE_FOLDER => {
            let item = listed_item(ui, &state.borrow());
            if let Some(Item::Folder(f)) = item {
                later(ui, state, if id == ID_CTX_RENAME_FOLDER { Later::RenameFolder(f) } else { Later::DeleteFolder(f) });
            }
        }
        ID_CTX_DELETE_PLAYLIST => {
            let item = listed_item(ui, &state.borrow());
            if let Some(Item::Playlist(p)) = item.filter(|i| matches!(i, Item::Playlist(p) if p.owned)) {
                later(ui, state, Later::DeletePlaylist(p));
            }
        }
        ID_CTX_MOVE_TO_FOLDER => {
            let item = listed_item(ui, &state.borrow());
            if let Some(Item::Playlist(p)) = item {
                later(ui, state, Later::MoveToFolder(p));
            }
        }
        _ if (ID_CTX_ACTION..ID_CTX_ACTION + Action::ALL.len() as i32).contains(&id) => {
            act_via(ui, state, Action::ALL[(id - ID_CTX_ACTION) as usize], Via::ContextMenu);
        }
        _ if (ID_CTX_ARTIST..ID_CTX_ARTIST + MAX_ARTISTS as i32).contains(&id) => {
            let artist = state.borrow().menu_artists.get((id - ID_CTX_ARTIST) as usize).cloned();
            if let Some(a) = artist {
                open_container(ui, state, Container::Artist(a));
            }
        }
        _ => return false,
    }
    true
}

/// Enter on an item that opens: a container, or a page link.
pub(super) fn open_item(ui: &Ui, state: &Rc<RefCell<State>>, item: &Item) {
    match item {
        Item::Link(link) => {
            open_page(ui, state, PageRef::Path(link.path.clone()), &s::opening_page(&link.title), false);
        }
        Item::Folder(folder) => {
            open_page(ui, state, PageRef::Folder(folder.clone()), &s::opening_page(&folder.name), false);
            let mut st = state.borrow_mut();
            // Said when it turns out empty; the title comes with the page.
            st.open_names = Some(("", s::FOLDER_EMPTY));
            st.open_folder = Some(folder.clone());
        }
        _ => {
            if let Some(c) = item.container() {
                open_container(ui, state, c);
            }
        }
    }
}

/// Opens one of TIDAL's pages. `at_root`: in place of whatever is shown, over the
/// collection, as Home and Explore do; otherwise on top, to come back to.
pub(super) fn open_page(ui: &Ui, state: &Rc<RefCell<State>>, page: PageRef, opening: &str, at_root: bool) {
    let mut st = state.borrow_mut();
    let request = st.request_id();
    st.open_request = Some(request);
    st.open_at_root = at_root;
    st.open_names = None;
    st.open_folder = None;
    st.send(Command::OpenPage { request, page });
    drop(st);
    say(ui, opening, None);
}

/// Opens an album, playlist or mix into the results list, or an artist's page.
pub(super) fn open_container(ui: &Ui, state: &Rc<RefCell<State>>, container: Container) {
    if let Container::Artist(artist) = container {
        let opening = s::opening_page(&artist.name);
        open_page(ui, state, PageRef::Artist(artist), &opening, false);
        return;
    }
    let mut st = state.borrow_mut();
    let request = st.request_id();
    st.open_request = Some(request);
    st.open_at_root = false;
    let text = s::opening(&container);
    st.send(Command::Open { request, container });
    drop(st);
    say(ui, &text, None);
}

/// Asks for a part of the collection, unless it's listed or on its way. Returns whether
/// it was asked for.
pub(super) fn load_collection(st: &mut State, kind: CollectionKind) -> bool {
    if st.collection.contains_key(&kind) || !st.collection_loading.insert(kind) {
        return false;
    }
    let request = st.request_id();
    st.send(Command::OpenCollection { request, kind });
    true
}

/// "My collection": back to the bottom of the stack, onto the list.
fn go_to_collection(ui: &Ui, state: &Rc<RefCell<State>>, reload: bool) {
    let mut st = state.borrow_mut();
    st.stack.truncate(1);
    st.open_request = None;
    let kind = st.collection_kind.collection();
    if reload {
        // What's shown stays until the new list is in.
        st.collection_loading.remove(&kind);
        let listed = st.collection.remove(&kind);
        load_collection(&mut st, kind);
        if let Some(listed) = listed {
            st.collection.insert(kind, listed);
        }
    } else {
        load_collection(&mut st, kind);
    }
    let loading = st.collection_loading.contains(&kind);
    fill_list(ui, &mut st);
    super::leave_player(ui, &mut st, Some(&ui.results));
    drop(st);
    ui.results.set_focus();
    if loading {
        say(ui, s::collection_opening(kind), None);
    }
}

/// A playlist's tracks changed, or there's a new one: the playlists listed are out of
/// date. Unless they're showing, they're asked for again when next shown.
pub(super) fn playlists_changed(state: &Rc<RefCell<State>>) {
    let mut st = state.borrow_mut();
    if !shows_collection(&st, CollectionKind::Playlists) {
        st.collection.remove(&CollectionKind::Playlists);
    }
}

fn shows_collection(st: &State, kind: CollectionKind) -> bool {
    matches!(st.top().screen, Screen::Collection) && st.collection_kind.collection() == kind
}

/// The playlist folder shown, if one is.
fn shown_folder(st: &State) -> Option<&FolderItem> {
    match &st.top().screen {
        Screen::Section { folder, .. } => folder.as_ref(),
        _ => None,
    }
}

/// The collection, playlist and item commands of the keymap, from a shortcut or the menu
/// bar. Returns whether `action` was one.
pub(super) fn act(ui: &Ui, state: &Rc<RefCell<State>>, action: Action) -> bool {
    act_via(ui, state, action, Via::Shortcut)
}

fn act_via(ui: &Ui, state: &Rc<RefCell<State>>, action: Action, via: Via) -> bool {
    match action {
        Action::GoToCollection => go_to_collection(ui, state, false),
        Action::GoToHome => open_page(ui, state, PageRef::Home, s::OPENING_HOME, true),
        Action::GoToExplore => open_page(ui, state, PageRef::Path("pages/explore".into()), s::OPENING_EXPLORE, true),
        Action::GoToReleases => {
            open_page(ui, state, PageRef::Releases, s::OPENING_RELEASES, true);
            state.borrow_mut().open_names = Some((s::RELEASES_TITLE, s::NO_RELEASES));
        }
        Action::Radio => {
            let mut st = state.borrow_mut();
            let item = match command_item(ui, &st, action, via) {
                Ok(item) => item,
                Err(said) => {
                    drop(st);
                    return nothing(ui, said);
                }
            };
            let Some(seed) = item.radio_seed() else {
                drop(st);
                say(ui, s::NO_RADIO, Some(Priority::High));
                return true;
            };
            let name = match &seed {
                RadioSeed::Track(t) => t.title.clone(),
                RadioSeed::Artist(a) => a.name.clone(),
            };
            let request = st.request_id();
            st.open_request = Some(request);
            st.open_at_root = false;
            st.send(Command::OpenRadio { request, seed });
            drop(st);
            say(ui, &s::opening_radio(&name), None);
        }
        Action::Lyrics => {
            let st = state.borrow();
            let said = match command_item(ui, &st, action, via) {
                Ok(item) => match item.track() {
                    Some(track) => {
                        st.send(Command::Lyrics(track.clone()));
                        return true;
                    }
                    None => s::LYRICS_NEED_A_TRACK,
                },
                Err(said) if takes_playing(&st, action, via) => said,
                Err(_) => s::LYRICS_NEED_A_TRACK,
            };
            drop(st);
            nothing(ui, said);
        }
        Action::CopyLink => {
            let item = command_item(ui, &state.borrow(), action, via);
            let item = match item {
                Ok(item) => item,
                Err(said) => return nothing(ui, said),
            };
            let said = match item.link() {
                Some(link) if super::copy_text(&link.url()) => s::LINK_COPIED,
                Some(_) => s::LINK_COPY_FAILED,
                None => s::NO_LINK,
            };
            say(ui, said, Some(Priority::High));
        }
        Action::RefreshCollection => go_to_collection(ui, state, true),
        Action::Edit => {
            let mut st = state.borrow_mut();
            let item = if ui.queue.has_focus() { None } else { focused_item(ui, &st) };
            match item {
                Some(Item::Folder(folder)) => {
                    drop(st);
                    later(ui, state, Later::RenameFolder(folder));
                }
                Some(Item::Playlist(p)) if !p.owned => {
                    drop(st);
                    say(ui, s::EDIT_NOT_YOURS, Some(Priority::High));
                }
                item => {
                    let playlist = match item {
                        Some(Item::Playlist(p)) => Some(p),
                        _ => own_playlist_shown(&st),
                    };
                    let Some(playlist) = playlist else {
                        drop(st);
                        say(ui, s::EDIT_NEEDS_PLAYLIST, Some(Priority::High));
                        return true;
                    };
                    st.pending_edit = Some(playlist.uuid.clone());
                    st.send(Command::PlaylistDetails(playlist));
                    drop(st);
                    say(ui, s::PLAYLIST_DETAILS_LOADING, None);
                }
            }
        }
        Action::AddToCollection | Action::RemoveFromCollection => {
            let st = state.borrow();
            let item = match command_item(ui, &st, action, via) {
                Ok(item) => item,
                Err(said) => {
                    drop(st);
                    return nothing(ui, said);
                }
            };
            match item.favorite() {
                Some(fav) => {
                    st.send(Command::SetFavorite { item: fav, on: action == Action::AddToCollection, name: item.name() })
                }
                None => {
                    let owned = matches!(item, Item::Playlist(_));
                    drop(st);
                    say(ui, if owned { s::OWN_PLAYLIST_IN_COLLECTION } else { s::NOT_COLLECTABLE }, Some(Priority::High));
                }
            }
        }
        Action::AddToPlaylist => {
            let mut st = state.borrow_mut();
            let playing = takes_playing(&st, action, via);
            let Some(add) = playlist_add(ui, &st, playing) else {
                drop(st);
                return nothing(ui, if playing { s::NOTHING_PLAYING_FOR_SHORTCUT } else { s::NOTHING_TO_ADD });
            };
            // The list is asked for each time, so a playlist made elsewhere is in it.
            st.send(Command::ListOwnPlaylists { check: Some(add.source.clone()) });
            st.pending_playlist_add = Some(add);
            drop(st);
            say(ui, s::PLAYLIST_LOADING, None);
        }
        Action::GoToAlbum => {
            let item = command_item(ui, &state.borrow(), action, via);
            match item {
                Ok(item) => match item.album() {
                    Some(album) => open_container(ui, state, Container::Album(album)),
                    None => say(ui, s::NO_ALBUM, Some(Priority::High)),
                },
                Err(said) => {
                    nothing(ui, said);
                }
            }
        }
        Action::GoToArtist => {
            let mut st = state.borrow_mut();
            let item = match command_item(ui, &st, action, via) {
                Ok(item) => item,
                Err(said) => {
                    drop(st);
                    return nothing(ui, said);
                }
            };
            let artists = item.artists();
            match artists.len() {
                0 => {
                    drop(st);
                    say(ui, s::NO_ARTIST, Some(Priority::High));
                }
                1 => {
                    drop(st);
                    open_container(ui, state, Container::Artist(artists[0].clone()));
                }
                _ => {
                    // Several: choose from a menu at the list.
                    st.menu_artists = artists;
                    drop(st);
                    later(ui, state, Later::ArtistMenu { on_queue: ui.queue.has_focus() });
                }
            }
        }
        _ => return false,
    }
    true
}

/// Says there's nothing for a command to work on. True, as the command was handled.
fn nothing(ui: &Ui, said: &str) -> bool {
    say(ui, said, Some(Priority::High));
    true
}

/// Delete on a results row: out of the collection list or own playlist it's in.
pub(super) fn remove_listed(ui: &Ui, state: &Rc<RefCell<State>>) {
    let st = state.borrow();
    let Some(item) = listed_item(ui, &st) else { return };
    if let Item::Folder(folder) = item {
        drop(st);
        later(ui, state, Later::DeleteFolder(folder));
        return;
    }
    if let Item::Playlist(p) = &item
        && p.owned
    {
        let p = p.clone();
        drop(st);
        later(ui, state, Later::DeletePlaylist(p));
        return;
    }
    match &st.top().screen {
        Screen::Collection => {
            if let Some(fav) = item.favorite() {
                st.send(Command::SetFavorite { item: fav, on: false, name: item.name() });
            }
        }
        Screen::Container { container: Container::Playlist(p), positions, .. } => {
            if !p.owned {
                drop(st);
                say(ui, s::PLAYLIST_NOT_YOURS, Some(Priority::High));
                return;
            }
            if let Item::Track { tracks, index } = &item
                && let Some(position) = positions.get(*index)
            {
                st.send(Command::RemoveFromPlaylist {
                    playlist: p.clone(),
                    index: *position,
                    track: tracks[*index].clone(),
                });
            }
        }
        _ => {}
    }
}

/// The user's playlists arrived: if they were asked for to add to one, ask which.
pub(super) fn own_playlists(ui: &Ui, state: &Rc<RefCell<State>>, choices: Vec<PlaylistChoice>, tracks: Vec<TrackItem>) {
    if state.borrow().pending_playlist_add.is_some() {
        later(ui, state, Later::ChoosePlaylist { choices, tracks });
    }
}

fn choose_playlist(ui: &Ui, state: &Rc<RefCell<State>>, choices: Vec<PlaylistChoice>, tracks: Vec<TrackItem>) {
    let Some(PlaylistAdd { source, what }) = state.borrow_mut().pending_playlist_add.take() else { return };
    // The tracks came resolved with the playlists: they needn't be fetched again.
    let to_add = if tracks.is_empty() { source } else { TrackSource::Tracks(tracks.clone()) };
    let sender = state.clone();
    let label = s::adding(&what, tracks.len());
    // Enter on one track adds it to the playlist changed last; many start on "New playlist…".
    let start_on_new = !what.one_track();
    let (chosen, choices) = add_to_playlist::show(&ui.frame, choices, &tracks, &label, start_on_new, move |c| {
        sender.borrow().send(Command::RemoveTracksFromPlaylist { playlist: c.playlist.clone(), found: c.found.clone() });
    });
    match chosen {
        None => {}
        Some(Chosen::New) => {
            let Some(title) = wx_utils::prompt_text(&ui.frame, s::PLAYLIST_NEW_NAME, s::PLAYLIST_NEW_TITLE) else { return };
            state.borrow().send(Command::CreatePlaylist { title, tracks: Some(to_add) });
        }
        Some(Chosen::Playlist(i)) => {
            let Some(choice) = choices.get(i) else { return };
            if let Some(tracks) = without_duplicates(ui, choice, &tracks, to_add) {
                state.borrow().send(Command::AddToPlaylist { playlist: choice.playlist.clone(), tracks });
            }
        }
    }
}

/// What to add to the chosen playlist, asking first when some of it is there already.
/// `None`: nothing.
fn without_duplicates(ui: &Ui, choice: &PlaylistChoice, tracks: &[TrackItem], all: TrackSource) -> Option<TrackSource> {
    if choice.found.is_empty() || tracks.is_empty() {
        return Some(all);
    }
    let there: HashSet<u64> = choice.found.iter().map(|(_, id)| *id).collect();
    let new: Vec<TrackItem> = tracks.iter().filter(|t| !there.contains(&t.id)).cloned().collect();
    let p = &choice.playlist;
    let again = |question: String| {
        (add_to_playlist::ask(&ui.frame, &question, s::PLAYLIST_TITLE, s::PLAYLIST_ADD_AGAIN, s::PLAYLIST_DONT_ADD) == Answer::Yes)
            .then_some(())
    };
    match (tracks, new.is_empty()) {
        ([one], _) => again(s::already_in(&one.title, p)).map(|()| all),
        (_, true) => again(s::all_already_in(tracks.len(), p)).map(|()| all),
        _ => {
            let question = s::some_already_in(tracks.len() - new.len(), tracks.len(), p);
            match add_to_playlist::ask(&ui.frame, &question, s::PLAYLIST_TITLE, &s::add_only_new(new.len()), &s::add_all(tracks.len())) {
                Answer::Yes => Some(TrackSource::Tracks(new)),
                Answer::No => Some(all),
                Answer::Cancel => None,
            }
        }
    }
}

/// Opens a window of text, once the handler asking for it has returned.
pub(super) fn show_text(ui: &Ui, state: &Rc<RefCell<State>>, title: String, text: String) {
    later(ui, state, Later::Text { title, text });
}

fn new_folder(ui: &Ui, state: &Rc<RefCell<State>>, playlists: Vec<PlaylistItem>) {
    if let Some(name) = wx_utils::prompt_text(&ui.frame, s::FOLDER_NEW_NAME, s::FOLDER_NEW_TITLE) {
        state.borrow().send(Command::CreateFolder { name, playlists });
    }
}

fn rename_folder(ui: &Ui, state: &Rc<RefCell<State>>, folder: FolderItem) {
    let dialog = TextEntryDialog::builder(&ui.frame, s::FOLDER_RENAME_NAME, s::FOLDER_RENAME_TITLE)
        .with_style(TextEntryDialogStyle::Default | TextEntryDialogStyle::ProcessEnter)
        .with_default_value(&folder.name)
        .build();
    let name = (dialog.show_modal() == ID_OK).then(|| dialog.get_value().unwrap_or_default().trim().to_owned());
    dialog.destroy();
    if let Some(name) = name.filter(|n| !n.is_empty() && *n != folder.name) {
        state.borrow().send(Command::RenameFolder { folder, name });
    }
}

fn delete_folder(ui: &Ui, state: &Rc<RefCell<State>>, folder: FolderItem) {
    let answer = MessageDialog::builder(&ui.frame, &s::confirm_delete_folder(&folder), s::FOLDER_DELETE_TITLE)
        .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::NoDefault | MessageDialogStyle::IconQuestion)
        .build()
        .show_modal();
    if answer == ID_YES {
        state.borrow().send(Command::DeleteFolder(folder));
    }
}

/// A playlist's details came, to edit if they were asked for that.
pub(super) fn playlist_details(ui: &Ui, state: &Rc<RefCell<State>>, playlist: PlaylistItem, details: PlaylistDetails) {
    let mut st = state.borrow_mut();
    if st.pending_edit.as_deref() == Some(playlist.uuid.as_str()) {
        st.pending_edit = None;
        drop(st);
        later(ui, state, Later::EditPlaylist { playlist, details });
    }
}

fn edit_playlist(ui: &Ui, state: &Rc<RefCell<State>>, playlist: PlaylistItem, details: PlaylistDetails) {
    if let Some(to) = edit_playlist::show(&ui.frame, &details) {
        state.borrow().send(Command::EditPlaylist { playlist, to });
    }
}

fn delete_playlist(ui: &Ui, state: &Rc<RefCell<State>>, playlist: PlaylistItem) {
    let answer = MessageDialog::builder(&ui.frame, &s::confirm_delete_playlist(&playlist), s::DELETE_PLAYLIST_TITLE)
        .with_style(MessageDialogStyle::YesNo | MessageDialogStyle::NoDefault | MessageDialogStyle::IconQuestion)
        .build()
        .show_modal();
    if answer == ID_YES {
        let st = state.borrow();
        let folder = shown_folder(&st).cloned();
        st.send(Command::DeletePlaylist { playlist, folder });
    }
}

/// Where to move a playlist: the top level unless it's there, the other folders, or a
/// new one.
fn move_to_folder(ui: &Ui, state: &Rc<RefCell<State>>, playlist: PlaylistItem) {
    let st = state.borrow();
    let current = shown_folder(&st).map(|f| f.id.clone());
    let mut targets: Vec<Option<FolderItem>> = Vec::new();
    if current.is_some() {
        targets.push(None);
    }
    targets.extend(st.folders.iter().filter(|f| Some(&f.id) != current.as_ref()).cloned().map(Some));
    drop(st);
    let mut names: Vec<String> = targets.iter().map(|t| t.as_ref().map_or_else(|| s::MOVE_TOP.to_owned(), |f| f.name.clone())).collect();
    names.push(s::MOVE_NEW.to_owned());
    let refs: Vec<&str> = names.iter().map(String::as_str).collect();
    let dialog = SingleChoiceDialog::builder(&ui.frame, &s::move_prompt(&playlist), s::MOVE_TITLE, &refs).build();
    if dialog.show_modal() != ID_OK {
        return;
    }
    let Ok(i) = usize::try_from(dialog.get_selection()) else { return };
    match targets.get(i) {
        Some(to) => state.borrow().send(Command::MoveToFolder { playlists: vec![playlist], to: to.clone() }),
        None => new_folder(ui, state, vec![playlist]),
    }
}

pub(super) fn folders_changed(ui: &Ui, state: &Rc<RefCell<State>>, change: FolderChange) {
    folders_follow(ui, state, &change);
    say(ui, &s::folder_changed(&change), Some(Priority::Medium));
}

/// A folder was made, renamed, deleted or filled: the playlists are read again, and a
/// folder shown loses what moved out of it.
fn folders_follow(ui: &Ui, state: &Rc<RefCell<State>>, change: &FolderChange) {
    let mut st = state.borrow_mut();
    let mut select = None;
    match change {
        FolderChange::Created { folder, .. } => {
            st.folders.push(folder.clone());
            select = Some(folder.id.clone());
        }
        FolderChange::Renamed { folder, name } => {
            if let Some(f) = st.folders.iter_mut().find(|f| f.id == folder.id) {
                f.name.clone_from(name);
            }
        }
        FolderChange::Deleted { folder, .. } => st.folders.retain(|f| f.id != folder.id),
        FolderChange::Moved { playlists, to } => {
            if let Some(Place { screen: Screen::Section { entries, folder: Some(shown), .. }, .. }) = st.stack.last_mut()
                && to.as_ref().is_none_or(|t| t.id != shown.id)
            {
                entries.retain(|e| !matches!(e, Entry::Playlist(p) if playlists.iter().any(|m| m.uuid == p.uuid)));
                fill_list(ui, &mut st);
            }
        }
    }
    let kind = CollectionKind::Playlists;
    if shows_collection(&st, kind) {
        // What's shown stays until the new list is in, and the selection with it.
        if let Some(row) = ui.results.get_selection() {
            st.stack[0].selection = row;
        }
        st.collection_loading.remove(&kind);
        let listed = st.collection.remove(&kind);
        if load_collection(&mut st, kind) {
            st.quiet_playlists = Some(select);
        }
        if let Some(listed) = listed {
            st.collection.insert(kind, listed);
        }
    } else {
        st.collection.remove(&kind);
    }
}

pub(super) fn favorite_set(ui: &Ui, state: &Rc<RefCell<State>>, item: Favorite, on: bool) {
    collection_follows(ui, state, item, on);
    say(ui, s::favorite_set(on), Some(Priority::Medium));
}

/// Rows kept to put back, at most.
const MAX_UNLISTED: usize = 100;

/// The collection changed: the known favorites follow, and so does its list. A removed
/// item loses its row, kept in case it comes back; one that comes back gets it again,
/// selected, and any other added one is listed when that list is next asked for.
fn collection_follows(ui: &Ui, state: &Rc<RefCell<State>>, item: Favorite, on: bool) {
    let mut st = state.borrow_mut();
    let st = &mut *st;
    let kind = item.kind();
    let shown = shows_collection(st, kind);
    if on {
        st.favorites.insert(item.clone());
        let kept = st.unlisted.iter().rposition(|(f, ..)| *f == item).map(|i| st.unlisted.remove(i));
        let row = match (kept, st.collection.get_mut(&kind)) {
            (Some((_, at, row)), Some(listing)) => put_row_back(listing, at, row),
            _ => None,
        };
        match row {
            Some(row) if shown => {
                st.stack[0].selection = row as u32;
                fill_list(ui, st);
            }
            Some(_) => {}
            None if !shown => {
                st.collection.remove(&kind);
            }
            None => {}
        }
    } else {
        st.favorites.remove(&item);
        if let Some(listing) = st.collection.get_mut(&kind)
            && let Some((at, row)) = take_row(listing, &item)
        {
            if st.unlisted.len() >= MAX_UNLISTED {
                st.unlisted.remove(0);
            }
            st.unlisted.push((item, at, row));
        }
        if shown {
            fill_list(ui, st);
        }
    }
}

/// Takes an item's row out of a collection list: where it was, and it alone in a listing.
fn take_row(listing: &mut Listing, item: &Favorite) -> Option<(usize, Listing)> {
    match (listing, item) {
        (Listing::Tracks(v), Favorite::Track(id)) => {
            let at = v.iter().position(|t| t.id == *id)?;
            Some((at, Listing::Tracks(vec![v.remove(at)])))
        }
        (Listing::Albums(v), Favorite::Album(id)) => {
            let at = v.iter().position(|a| a.id == *id)?;
            Some((at, Listing::Albums(vec![v.remove(at)])))
        }
        (Listing::Artists(v), Favorite::Artist(id)) => {
            let at = v.iter().position(|a| a.id == *id)?;
            Some((at, Listing::Artists(vec![v.remove(at)])))
        }
        (Listing::Playlists { playlists, .. }, Favorite::Playlist(id)) => {
            let at = playlists.iter().position(|p| p.uuid == *id)?;
            Some((at, Listing::Playlists { folders: Vec::new(), playlists: vec![playlists.remove(at)] }))
        }
        _ => None,
    }
}

/// Puts a row from [`take_row`] back where it was. Returns its row in the list as shown
/// (playlists come after the folders).
fn put_row_back(listing: &mut Listing, at: usize, row: Listing) -> Option<usize> {
    fn insert<T>(v: &mut Vec<T>, at: usize, row: Vec<T>) -> usize {
        let at = at.min(v.len());
        v.splice(at..at, row);
        at
    }
    match (listing, row) {
        (Listing::Tracks(v), Listing::Tracks(r)) => Some(insert(v, at, r)),
        (Listing::Albums(v), Listing::Albums(r)) => Some(insert(v, at, r)),
        (Listing::Artists(v), Listing::Artists(r)) => Some(insert(v, at, r)),
        (Listing::Playlists { folders, playlists }, Listing::Playlists { playlists: r, .. }) => {
            Some(folders.len() + insert(playlists, at, r))
        }
        _ => None,
    }
}

/// Undo, Redo or an edit changed something: the lists follow, as for the change itself.
/// The caller says what happened.
pub(super) fn applied(ui: &Ui, state: &Rc<RefCell<State>>, what: Applied) {
    match what {
        Applied::Favorite { item, on, .. } => collection_follows(ui, state, item, on),
        Applied::TracksIn { playlist, tracks } => playlist_rows_back(ui, state, &playlist, &tracks),
        Applied::TracksOut { playlist, positions, .. } => playlist_rows_gone(ui, state, &playlist, &positions),
        Applied::Folder(change) => folders_follow(ui, state, &change),
        Applied::PlaylistEdited { playlist, .. } => playlist_retitled(ui, state, &playlist),
        Applied::PlaylistMade { playlist, folder } => playlist_back(ui, state, playlist, folder),
        Applied::PlaylistDeleted { playlist } => playlist_gone(ui, state, &playlist),
        // The queue's own event shows it.
        Applied::QueueIn(_) | Applied::QueueOut(_) => {}
    }
}

/// A playlist of the user's has a new name: every list that shows it follows.
fn playlist_retitled(ui: &Ui, state: &Rc<RefCell<State>>, playlist: &PlaylistItem) {
    let mut st = state.borrow_mut();
    let retitle = |p: &mut PlaylistItem| {
        if p.uuid == playlist.uuid {
            p.title.clone_from(&playlist.title);
        }
    };
    for place in &mut st.stack {
        match &mut place.screen {
            Screen::Section { entries, .. } => {
                for e in entries {
                    if let Entry::Playlist(p) = e {
                        retitle(p);
                    }
                }
            }
            Screen::Container { container: Container::Playlist(p), .. } => retitle(p),
            _ => {}
        }
    }
    if let Some(Listing::Playlists { playlists, .. }) = st.collection.get_mut(&CollectionKind::Playlists) {
        playlists.iter_mut().for_each(retitle);
    }
    if let Some(r) = st.results.as_mut() {
        r.playlists.iter_mut().for_each(retitle);
    }
    fill_list(ui, &mut st);
}

/// A playlist of the user's is gone: so are its rows, and the playlist itself if it's open.
fn playlist_gone(ui: &Ui, state: &Rc<RefCell<State>>, playlist: &PlaylistItem) {
    let mut st = state.borrow_mut();
    let st = &mut *st;
    for place in &mut st.stack {
        if let Screen::Section { entries, .. } = &mut place.screen {
            entries.retain(|e| !matches!(e, Entry::Playlist(p) if p.uuid == playlist.uuid));
        }
    }
    if let Some(Listing::Playlists { playlists, .. }) = st.collection.get_mut(&CollectionKind::Playlists) {
        playlists.retain(|p| p.uuid != playlist.uuid);
    }
    if let Some(r) = st.results.as_mut() {
        r.playlists.retain(|p| p.uuid != playlist.uuid);
    }
    if st.stack.len() > 1
        && matches!(&st.top().screen, Screen::Container { container: Container::Playlist(p), .. } if p.uuid == playlist.uuid)
    {
        st.stack.pop();
    }
    fill_list(ui, st);
}

/// A playlist of the user's was made again (by Undo): it's listed at the top of its folder,
/// or of the playlists, newest first as TIDAL lists them, and selected if that's shown.
fn playlist_back(ui: &Ui, state: &Rc<RefCell<State>>, playlist: PlaylistItem, folder: Option<FolderItem>) {
    let mut st = state.borrow_mut();
    let st = &mut *st;
    match &folder {
        None => {
            if let Some(Listing::Playlists { folders, playlists }) = st.collection.get_mut(&CollectionKind::Playlists) {
                let row = folders.len();
                playlists.insert(0, playlist);
                if shows_collection(st, CollectionKind::Playlists) {
                    st.stack[0].selection = row as u32;
                    fill_list(ui, st);
                }
            }
        }
        Some(f) => {
            let count = |folders: &mut Vec<FolderItem>| {
                folders.iter_mut().filter(|x| x.id == f.id).for_each(|x| x.count += 1);
            };
            count(&mut st.folders);
            if let Some(Listing::Playlists { folders, .. }) = st.collection.get_mut(&CollectionKind::Playlists) {
                count(folders);
            }
            if let Some(Place { screen: Screen::Section { entries, folder: Some(shown), .. }, selection }) = st.stack.last_mut()
                && shown.id == f.id
            {
                entries.insert(0, Entry::Playlist(playlist));
                *selection = 0;
            }
            fill_list(ui, st);
        }
    }
}

/// Tracks went back into one of the user's playlists: the playlist, if shown, gets their
/// rows back, the first of them selected.
fn playlist_rows_back(ui: &Ui, state: &Rc<RefCell<State>>, playlist: &PlaylistItem, back: &[(usize, TrackItem)]) {
    let mut st = state.borrow_mut();
    if let Some(Place { screen: Screen::Container { container: Container::Playlist(p), tracks, positions }, selection }) =
        st.stack.last_mut()
        && p.uuid == playlist.uuid
    {
        // Lowest first, as they went back in.
        let mut first = None;
        for (index, track) in back {
            for at in positions.iter_mut().filter(|at| **at >= *index) {
                *at += 1;
            }
            let row = positions.iter().position(|at| *at > *index).unwrap_or(positions.len());
            positions.insert(row, *index);
            tracks.insert(row, track.clone());
            first.get_or_insert(row);
        }
        if let Some(row) = first {
            *selection = row as u32;
        }
        fill_list(ui, &mut st);
    }
    drop(st);
    playlists_changed(state);
}

/// A part of the collection arrived: it's kept, shown if it's the part showing, and what
/// it holds is known to be in the collection.
pub(super) fn collection_opened(ui: &Ui, state: &Rc<RefCell<State>>, kind: CollectionKind, listing: Listing) {
    let mut st = state.borrow_mut();
    if !st.collection_loading.remove(&kind) {
        // Logged out meanwhile, or superseded.
        return;
    }
    st.favorites.retain(|f| f.kind() != kind);
    let known: Vec<Favorite> = match &listing {
        Listing::Tracks(v) => v.iter().map(|t| Favorite::Track(t.id)).collect(),
        Listing::Albums(v) => v.iter().map(|a| Favorite::Album(a.id)).collect(),
        Listing::Artists(v) => v.iter().map(|a| Favorite::Artist(a.id)).collect(),
        Listing::Playlists { playlists, .. } => {
            playlists.iter().filter(|p| !p.owned).map(|p| Favorite::Playlist(p.uuid.clone())).collect()
        }
    };
    st.favorites.extend(known);
    let mut quiet = None;
    if let Listing::Playlists { folders, .. } = &listing {
        st.folders.clone_from(folders);
        quiet = st.quiet_playlists.take();
        if let Some(Some(id)) = &quiet
            && let Some(row) = folders.iter().position(|f| f.id == *id)
        {
            st.stack[0].selection = row as u32;
        }
    }
    let summary = match &listing {
        Listing::Playlists { folders, playlists } => s::playlists_opened(folders.len(), playlists.len()),
        _ => s::collection_opened(kind, listing.len()),
    };
    st.collection.insert(kind, listing);
    if !shows_collection(&st, kind) {
        return;
    }
    fill_list(ui, &mut st);
    drop(st);
    if quiet.is_none() {
        say(ui, &summary, Some(Priority::Low));
    }
}

pub(super) fn removed_from_playlist(
    ui: &Ui,
    state: &Rc<RefCell<State>>,
    playlist: &PlaylistItem,
    removed: &[usize],
    priority: Option<Priority>,
) {
    playlist_rows_gone(ui, state, playlist, removed);
    say(ui, &s::removed_from_playlist(playlist), priority);
}

/// Tracks left one of the user's playlists: the playlist, if shown, loses their rows.
fn playlist_rows_gone(ui: &Ui, state: &Rc<RefCell<State>>, playlist: &PlaylistItem, removed: &[usize]) {
    let mut st = state.borrow_mut();
    if let Some(Place { screen: Screen::Container { container: Container::Playlist(p), tracks, positions }, .. }) =
        st.stack.last_mut()
        && p.uuid == playlist.uuid
    {
        let mut changed = false;
        // Highest first, as they were taken out.
        let mut removed = removed.to_vec();
        removed.sort_unstable_by(|a, b| b.cmp(a));
        for index in removed {
            if let Some(row) = positions.iter().position(|at| *at == index) {
                tracks.remove(row);
                positions.remove(row);
                changed = true;
            }
            for at in positions.iter_mut().filter(|at| **at > index) {
                *at -= 1;
            }
        }
        if changed {
            fill_list(ui, &mut st);
        }
    }
    drop(st);
    playlists_changed(state);
}
