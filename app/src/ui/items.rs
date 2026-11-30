//! What a selected row stands for, and what can be done with it: the context menus, the
//! collection, playlists, and going to an album or artist.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::rc::Rc;

use live_region::Priority;
use tidality_core::{
    AlbumItem, ArtistItem, CollectionKind, Command, Container, Favorite, Listing, PlaylistItem, TrackItem,
    TrackSource,
};
use wxdragon::prelude::*;

use super::{NO_ENTRY, Place, Screen, State, Ui, action_id, action_label, fill_list, say};
use crate::keymap::Action;
use crate::strings as s;

pub(super) const ID_CTX_PLAY: i32 = ID_HIGHEST + 10;
pub(super) const ID_CTX_OPEN: i32 = ID_HIGHEST + 11;
pub(super) const ID_CTX_REMOVE_QUEUED: i32 = ID_HIGHEST + 12;
pub(super) const ID_CTX_REMOVE_LISTED: i32 = ID_HIGHEST + 13;
/// One id per artist from here, for "Go to artist" with several.
pub(super) const ID_CTX_ARTIST: i32 = ID_HIGHEST + 50;
const MAX_ARTISTS: usize = 30;

/// Popups and dialogs that wait for the handler that asked for them to return.
///
/// wxDragon skips a callback that is called again while it runs. A menu popped up from
/// the frame's menu handler (a shortcut runs there) would send its choice back to that
/// same handler, which is still running, and the choice would be lost. A dialog opened
/// from the engine's event timer would hold that timer up for as long as it is open.
/// So these run from a one-shot timer of their own.
enum Later {
    ArtistMenu { on_queue: bool },
    ChoosePlaylist(Vec<PlaylistItem>),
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
                // Taken one at a time: a job's modal loop may let the next one in.
                while let Some(job) = deferred.jobs.borrow_mut().pop_front() {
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
        Later::ChoosePlaylist(playlists) => choose_playlist(ui, state, playlists),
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
    /// A queue entry.
    Queued { entry: u64, track: TrackItem },
}

impl Item {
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
            Item::Playlist(_) => None,
            _ => self.track().map(|t| Favorite::Track(t.id)),
        }
    }

    pub(super) fn container(&self) -> Option<Container> {
        match self {
            Item::Album(a) => Some(Container::Album(a.clone())),
            Item::Artist(a) => Some(Container::Artist(a.clone())),
            Item::Playlist(p) => Some(Container::Playlist(p.clone())),
            _ => None,
        }
    }

    /// The tracks it stands for, to add somewhere.
    pub(super) fn source(&self) -> TrackSource {
        match self.track() {
            Some(t) => TrackSource::Tracks(vec![t.clone()]),
            None => TrackSource::Container(self.container().expect("an item is a track or a container")),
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
        Screen::Collection => match st.collection.get(&st.collection_kind.collection())? {
            Listing::Tracks(t) => track(t),
            Listing::Albums(a) => a.get(index).cloned().map(Item::Album),
            Listing::Artists(a) => a.get(index).cloned().map(Item::Artist),
            Listing::Playlists(p) => p.get(index).cloned().map(Item::Playlist),
        },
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

/// What a command applies to: the queue's selection while the queue has the focus, the
/// results list's otherwise.
pub(super) fn focused_item(ui: &Ui, st: &State) -> Option<Item> {
    if ui.queue.has_focus() { queued_item(ui, st) } else { listed_item(ui, st) }
}

/// The playlist the results list shows, if it's one of the user's.
fn own_playlist_shown(st: &State) -> Option<PlaylistItem> {
    match &st.top().screen {
        Screen::Container { container: Container::Playlist(p), .. } if p.owned => Some(p.clone()),
        _ => None,
    }
}

enum Entry {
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
    let item = if on_queue { queued_item(ui, &st) } else { listed_item(ui, &st) };
    let Some(item) = item else { return };
    let enter = |label: &str| wx_utils::menu_label(label, "Enter");
    let mut first = Vec::new();
    match &item {
        Item::Track { .. } => first.push(Entry::Plain(ID_CTX_PLAY, enter(s::CTX_PLAY_FROM_HERE))),
        Item::Album(_) | Item::Playlist(_) => {
            first.push(Entry::Plain(ID_CTX_OPEN, enter(s::CTX_OPEN)));
            first.push(Entry::Plain(ID_CTX_PLAY, s::CTX_PLAY.to_owned()));
        }
        Item::Artist(_) => {
            first.push(Entry::Plain(ID_CTX_OPEN, enter(s::CTX_OPEN_ARTIST)));
            first.push(Entry::Plain(ID_CTX_PLAY, s::CTX_PLAY.to_owned()));
        }
        Item::Queued { .. } => {
            first.push(Entry::Plain(ID_CTX_PLAY, enter(s::CTX_PLAY)));
            first.push(Entry::Plain(ID_CTX_REMOVE_QUEUED, wx_utils::menu_label(s::CTX_REMOVE_FROM_QUEUE, "Delete")));
        }
    }
    if !matches!(item, Item::Queued { .. }) {
        first.push(Entry::Action(Action::PlayNext));
        first.push(Entry::Action(Action::AddToQueue));
    }

    let mut second = Vec::new();
    if let Some(fav) = item.favorite() {
        second.push(Entry::Action(if st.favorites.contains(&fav) {
            Action::RemoveFromCollection
        } else {
            Action::AddToCollection
        }));
    }
    second.push(Entry::Action(Action::AddToPlaylist));
    if !on_queue && own_playlist_shown(&st).is_some() && item.track().is_some() {
        second.push(Entry::Plain(ID_CTX_REMOVE_LISTED, wx_utils::menu_label(s::CTX_REMOVE_FROM_PLAYLIST, "Delete")));
    }

    let mut third = Vec::new();
    if item.album().is_some() {
        third.push(Entry::Action(Action::GoToAlbum));
    }
    let artists = item.artists();
    match artists.len() {
        0 => {}
        1 => third.push(Entry::Action(Action::GoToArtist)),
        _ => third.push(Entry::Artists(artists.clone())),
    }
    st.menu_artists = artists;

    let mut menu = Menu::builder().build();
    let mut separate = false;
    for group in [first, second, third] {
        if group.is_empty() {
            continue;
        }
        if separate {
            menu.append_separator();
        }
        separate = true;
        for entry in group {
            match entry {
                Entry::Action(a) => {
                    menu.append(action_id(a), &action_label(&st.keymap, a, st.queue.repeat), a.help(), ItemKind::Normal);
                }
                Entry::Plain(id, label) => {
                    menu.append(id, &label, "", ItemKind::Normal);
                }
                Entry::Artists(list) => {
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
        ID_CTX_OPEN => {
            let item = focused_item(ui, &state.borrow());
            if let Some(c) = item.and_then(|i| i.container()) {
                open_container(ui, state, c);
            }
        }
        ID_CTX_REMOVE_QUEUED => {
            if let Some(id) = ui.queue.selected().filter(|id| *id != NO_ENTRY) {
                state.borrow().send(Command::RemoveEntry(id));
            }
        }
        ID_CTX_REMOVE_LISTED => remove_listed(ui, state),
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

/// Opens an album, artist or playlist into the results list.
pub(super) fn open_container(ui: &Ui, state: &Rc<RefCell<State>>, container: Container) {
    let mut st = state.borrow_mut();
    let request = st.request_id();
    st.open_request = Some(request);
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

/// The collection and playlist commands of the keymap. Returns whether `action` was one.
pub(super) fn act(ui: &Ui, state: &Rc<RefCell<State>>, action: Action) -> bool {
    match action {
        Action::GoToCollection => go_to_collection(ui, state, false),
        Action::RefreshCollection => go_to_collection(ui, state, true),
        Action::AddToCollection | Action::RemoveFromCollection => {
            let st = state.borrow();
            let Some(item) = focused_item(ui, &st) else {
                drop(st);
                return nothing_selected(ui);
            };
            match item.favorite() {
                Some(fav) => st.send(Command::SetFavorite { item: fav, on: action == Action::AddToCollection }),
                None => {
                    drop(st);
                    say(ui, s::OWN_PLAYLIST_IN_COLLECTION, Some(Priority::High));
                }
            }
        }
        Action::AddToPlaylist => {
            let mut st = state.borrow_mut();
            let Some(item) = focused_item(ui, &st) else {
                drop(st);
                return nothing_selected(ui);
            };
            // The list is asked for each time, so a playlist made elsewhere is in it.
            st.pending_playlist_add = Some(item.source());
            st.send(Command::ListOwnPlaylists);
            drop(st);
            say(ui, s::PLAYLIST_LOADING, None);
        }
        Action::GoToAlbum => {
            let item = focused_item(ui, &state.borrow());
            match item {
                Some(item) => match item.album() {
                    Some(album) => open_container(ui, state, Container::Album(album)),
                    None => say(ui, s::NO_ALBUM, Some(Priority::High)),
                },
                None => {
                    nothing_selected(ui);
                }
            }
        }
        Action::GoToArtist => {
            let mut st = state.borrow_mut();
            let Some(item) = focused_item(ui, &st) else {
                drop(st);
                return nothing_selected(ui);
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

fn nothing_selected(ui: &Ui) -> bool {
    say(ui, s::SELECT_A_RESULT, Some(Priority::High));
    true
}

/// Delete on a results row: out of the collection list or own playlist it's in.
pub(super) fn remove_listed(ui: &Ui, state: &Rc<RefCell<State>>) {
    let st = state.borrow();
    let Some(item) = listed_item(ui, &st) else { return };
    match &st.top().screen {
        Screen::Collection => {
            if let Some(fav) = item.favorite() {
                st.send(Command::SetFavorite { item: fav, on: false });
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
pub(super) fn own_playlists(ui: &Ui, state: &Rc<RefCell<State>>, playlists: Vec<PlaylistItem>) {
    if state.borrow().pending_playlist_add.is_some() {
        later(ui, state, Later::ChoosePlaylist(playlists));
    }
}

fn choose_playlist(ui: &Ui, state: &Rc<RefCell<State>>, playlists: Vec<PlaylistItem>) {
    let Some(source) = state.borrow_mut().pending_playlist_add.take() else { return };
    let choices: Vec<String> =
        std::iter::once(s::PLAYLIST_NEW.to_owned()).chain(playlists.iter().map(s::playlist_choice)).collect();
    let refs: Vec<&str> = choices.iter().map(String::as_str).collect();
    let dialog = SingleChoiceDialog::builder(&ui.frame, s::PLAYLIST_CHOOSE, s::PLAYLIST_TITLE, &refs).build();
    // Start on the first playlist rather than "New playlist…" when there is one.
    if !playlists.is_empty() {
        dialog.set_selection(1);
    }
    if dialog.show_modal() != ID_OK {
        return;
    }
    let chosen = dialog.get_selection();
    match usize::try_from(chosen) {
        Ok(0) => {
            let name = TextEntryDialog::builder(&ui.frame, s::PLAYLIST_NEW_NAME, s::PLAYLIST_NEW_TITLE).build();
            if name.show_modal() != ID_OK {
                return;
            }
            let title = name.get_value().unwrap_or_default().trim().to_owned();
            if !title.is_empty() {
                state.borrow().send(Command::CreatePlaylist { title, tracks: Some(source) });
            }
        }
        Ok(i) => {
            if let Some(p) = playlists.get(i - 1) {
                state.borrow().send(Command::AddToPlaylist { playlist: p.clone(), tracks: source });
            }
        }
        Err(_) => {}
    }
}

/// The collection changed: the known favorites follow, and so does its list. A removed
/// item loses its row; an added one is listed when that list is next asked for.
pub(super) fn favorite_set(ui: &Ui, state: &Rc<RefCell<State>>, item: Favorite, on: bool) {
    let mut st = state.borrow_mut();
    let kind = item.kind();
    let shown = shows_collection(&st, kind);
    if on {
        st.favorites.insert(item);
        if !shown {
            st.collection.remove(&kind);
        }
    } else {
        st.favorites.remove(&item);
        if let Some(listing) = st.collection.get_mut(&kind) {
            match (listing, &item) {
                (Listing::Tracks(v), Favorite::Track(id)) => v.retain(|t| t.id != *id),
                (Listing::Albums(v), Favorite::Album(id)) => v.retain(|a| a.id != *id),
                (Listing::Artists(v), Favorite::Artist(id)) => v.retain(|a| a.id != *id),
                (Listing::Playlists(v), Favorite::Playlist(id)) => v.retain(|p| p.uuid != *id),
                _ => {}
            }
        }
        if shown {
            fill_list(ui, &mut st);
        }
    }
    drop(st);
    say(ui, s::favorite_set(on), Some(Priority::Medium));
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
        Listing::Playlists(v) => v.iter().filter(|p| !p.owned).map(|p| Favorite::Playlist(p.uuid.clone())).collect(),
    };
    st.favorites.extend(known);
    let summary = s::collection_opened(kind, listing.len());
    st.collection.insert(kind, listing);
    if !shows_collection(&st, kind) {
        return;
    }
    fill_list(ui, &mut st);
    drop(st);
    say(ui, &summary, Some(Priority::Low));
}

/// A track left one of the user's playlists: the playlist, if shown, loses the row.
pub(super) fn removed_from_playlist(ui: &Ui, state: &Rc<RefCell<State>>, playlist: &PlaylistItem, index: usize) {
    let mut st = state.borrow_mut();
    if let Some(Place { screen: Screen::Container { container: Container::Playlist(p), tracks, positions }, .. }) =
        st.stack.last_mut()
        && p.uuid == playlist.uuid
        && let Some(row) = positions.iter().position(|at| *at == index)
    {
        tracks.remove(row);
        positions.remove(row);
        for at in positions.iter_mut().filter(|at| **at > index) {
            *at -= 1;
        }
        fill_list(ui, &mut st);
    }
    drop(st);
    playlists_changed(state);
    say(ui, &s::removed_from_playlist(playlist), Some(Priority::Medium));
}
