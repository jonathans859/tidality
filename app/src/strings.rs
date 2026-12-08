//! Every piece of text Tidality shows or speaks, in one place.
//!
//! English only for now. Labels use `&` for the Alt-key mnemonic; screen readers drop it
//! from the name.

use tidality_core::{
    AlbumItem, ArtistItem, AudioFormat, CollectionKind, Container, Entry, Failure, FolderChange, FolderItem, LoginKind,
    LyricsHit, LyricsOrigin, LyricsSearchFailure, MixItem, NowPlaying, OutputChange, Page, PlayFailure, PlaylistChoice, PlaylistItem, Quality, Repeat, SearchResults, Section, TrackItem, UpdateChannel,
    Finding, Inspection, Applied, PlaylistDetails,
};

pub const APP_NAME: &str = "Tidality";

// Menus. Shortcuts come from the keymap (`keymap.rs`), which adds them after a tab.
pub const MENU_APP: &str = "&Tidality";
pub const MENU_SHORTCUTS: &str = "&Keyboard shortcuts\u{2026}";
pub const MENU_SHORTCUTS_HELP: &str = "Change the keys for Tidality's commands, here and system-wide";
pub const MENU_LOG_OUT: &str = "Log &out";
pub const MENU_LOG_OUT_HELP: &str = "Forget this TIDAL login and log in again";
pub const MENU_EXIT: &str = "E&xit\tCtrl+Q";
pub const MENU_SETTINGS: &str = "&Settings\u{2026}\tCtrl+,";
pub const MENU_SETTINGS_HELP: &str = "The output device, where the queue shows, lyrics search, and updates";
pub const MENU_CHECK_UPDATES: &str = "Check for &updates\u{2026}";
pub const MENU_CHECK_UPDATES_HELP: &str = "Look for a newer Tidality and offer to install it";
pub const MENU_EXIT_HELP: &str = "Stop playback and close Tidality";
pub const MENU_EDIT: &str = "&Edit";
pub const MENU_PLAYBACK: &str = "&Player";
pub const MENU_QUALITY: &str = "&Quality";
pub const MENU_QUALITY_HELP: &str = "The tier to ask TIDAL for first";
pub const MENU_QUEUE: &str = "&Queue";
pub const MENU_CLEAR_QUEUE: &str = "&Clear the queue";
pub const MENU_CLEAR_QUEUE_HELP: &str = "Remove every track from the queue but the one playing";
pub const MENU_VIEW: &str = "&View";
pub const MENU_KIND_HELP: &str = "Show this kind of item, in your collection or the search results";

// Context menus. Items that are also commands take their labels from the keymap.
pub const CTX_PLAY_FROM_HERE: &str = "&Play from here";
pub const CTX_PLAY: &str = "&Play";
pub const CTX_OPEN: &str = "&Open";
pub const CTX_REMOVE_FROM_QUEUE: &str = "&Remove from the queue";
pub const CTX_REMOVE_FROM_PLAYLIST: &str = "&Remove from this playlist";
pub const CTX_ARTISTS: &str = "Go to art&ist";

/// The Repeat item's text, which says the current setting.
pub fn repeat_menu_label(r: Repeat) -> &'static str {
    match r {
        Repeat::Off => "&Repeat: off",
        Repeat::All => "&Repeat: all",
        Repeat::One => "&Repeat: this track",
    }
}

pub fn repeat_set(r: Repeat) -> &'static str {
    match r {
        Repeat::Off => "Repeat off.",
        Repeat::All => "Repeat all.",
        Repeat::One => "Repeat this track.",
    }
}

pub fn shuffle_set(on: bool) -> &'static str {
    if on { "Shuffle on." } else { "Shuffle off." }
}

// Keyboard shortcuts.
pub const SHORTCUT_TABS: [&str; 2] = ["In Tidality", "Everywhere"];
pub const SHORTCUTS_SAVED: &str = "Shortcuts saved.";

pub fn shortcuts_not_saved(e: &str) -> String {
    format!("The shortcuts couldn't be saved: {e}")
}

pub fn hotkeys_taken(chords: &[String]) -> String {
    format!(
        "These system-wide shortcuts don't work, probably because another program uses them: {}. \
Change them under Tidality, Keyboard shortcuts.",
        chords.join(", ")
    )
}

pub fn shortcuts_unreadable(e: &str) -> String {
    format!("The saved shortcuts couldn't be read, so the defaults are used: {e}")
}

pub fn quality_menu_label(q: Quality) -> &'static str {
    match q {
        Quality::HiResLossless => "&Hi-Res (up to 24-bit / 192 kHz FLAC)",
        Quality::Lossless => "&Lossless (16-bit / 44.1 kHz FLAC)",
        Quality::High => "Hi&gh (320 kbit/s AAC)",
        Quality::Low => "Lo&w (96 kbit/s HE-AAC, can't be played yet)",
    }
}

pub fn quality_name(q: Quality) -> &'static str {
    match q {
        Quality::HiResLossless => "Hi-Res",
        Quality::Lossless => "Lossless",
        Quality::High => "High",
        Quality::Low => "Low",
    }
}

// Login view.
pub const LOGIN_INTRO: &str = "Log in to TIDAL to search and play music.";
pub const LOGIN_BROWSER: &str = "Log in with a &browser (up to Hi-Res)";
pub const LOGIN_DEVICE: &str = "Log in with a &device code (up to 16-bit / 44.1 kHz)";
pub const LOGIN_LINK_LABEL: &str = "Login &address:";
pub const LOGIN_COPY: &str = "&Copy address";
pub const LOGIN_OPEN: &str = "&Open in browser";
pub const LOGIN_BROWSER_STEPS: &str = "Open the address in a browser and log in. The browser then ends on a \
page that says it can't be found. Copy that page's address from the address bar and paste it below, \
within a few minutes.";
pub const LOGIN_REDIRECT_LABEL: &str = "Address the browser &ended on:";
pub const LOGIN_FINISH: &str = "&Finish login";
pub const LOGIN_CANCEL: &str = "Ca&ncel";
pub const LOGIN_BROWSER_STARTED: &str =
    "Open the login address in a browser, log in, then paste the address the browser ends on.";
pub const LOGIN_COPIED: &str = "Address copied.";
pub const LOGIN_COPY_FAILED: &str = "The address couldn't be copied.";
pub const LOGIN_OPEN_FAILED: &str = "No browser could be opened. Copy the address instead.";
pub const LOGIN_PASTE_FIRST: &str = "Paste the address the browser ended on first.";
pub const LOGIN_WORKING: &str = "Logging in\u{2026}";
pub const LOGIN_WAITING_DEVICE: &str = "Getting a code from TIDAL\u{2026}";
pub const LOGIN_WAITING_BROWSER: &str = "Preparing the login\u{2026}";

pub fn login_device_steps(code: &str) -> String {
    format!(
        "Open the address in a browser and approve the login there. The code is {code}. \
Tidality carries on by itself once you have approved it."
    )
}

pub fn login_device_started(code: &str) -> String {
    format!("Open the login address in a browser and approve the code {}.", spell(code))
}

/// Letters of a code apart, so a screen reader says them one by one.
fn spell(code: &str) -> String {
    code.chars().map(String::from).collect::<Vec<_>>().join(" ")
}

pub fn logged_in(username: Option<&str>, subscription: Option<&str>, kind: LoginKind) -> String {
    let mut s = match username {
        Some(u) => format!("Logged in as {u}"),
        None => "Logged in".to_owned(),
    };
    if let Some(sub) = subscription {
        s.push_str(&format!(" ({})", subscription_name(sub)));
    }
    s.push('.');
    if kind == LoginKind::DeviceCode {
        s.push_str(" A device-code login gets at most 16-bit / 44.1 kHz; log in with a browser for Hi-Res.");
    }
    s
}

fn subscription_name(raw: &str) -> String {
    match raw {
        "HIFI_PLUS" => "HiFi Plus".to_owned(),
        "HIFI" => "HiFi".to_owned(),
        "PREMIUM" => "Premium".to_owned(),
        "FREE" => "Free".to_owned(),
        other => other.to_owned(),
    }
}

pub const LOGGED_OUT: &str = "Logged out.";
pub const CONFIRM_LOG_OUT: &str = "Log out of TIDAL? You'll need to log in again to play anything.";

// Credentials.
pub fn needs_credentials(path: &str) -> String {
    format!(
        "Tidality needs a TIDAL client ID and secret to log in, and has none yet. TIDAL changes them \
from time to time, so none are built in.\n\nUse the ones that come with the tidlers library? They are \
saved to {path}, where you can replace them later.\n\nIf you choose No, put your own in that file and \
start Tidality again."
    )
}

// Main view.
pub const SEARCH_LABEL: &str = "&Search:";
pub const KIND_LABEL: &str = "S&how:";
pub const SEARCH_BY_LABEL: &str = "Search &by:";
/// In this order: the catalog, then lyrics.
pub const SEARCH_BY: [&str; 2] = ["Title, artist or album", "Lyrics"];
pub const KINDS: [&str; 4] = ["Tracks", "Albums", "Artists", "Playlists"];
pub const RESULTS_LABEL: &str = "&Results:";
pub const QUEUE_LABEL: &str = "&Queue:";
pub const QUEUE_NAME: &str = "Queue";
pub const QUEUE_EMPTY: &str = "The queue is empty. Press Enter on a track to play it, or Shift+Enter to add it.";
pub const NOW_PLAYING_LABEL: &str = "&Now playing:";
pub const NOTHING_PLAYING: &str = "Nothing is playing.";

// Player view. No mnemonic may share a letter with a menu (T, P, Q, V): in a panel, a
// control's would win, and the menu could no longer be opened with Alt.
pub const PLAYER_PREVIOUS: &str = "P&revious";
pub const PLAYER_PLAY: &str = "Pl&ay";
pub const PLAYER_PAUSE: &str = "P&ause";
pub const PLAYER_STOP: &str = "&Stop";
pub const PLAYER_NEXT: &str = "Ne&xt";
pub const PLAYER_SHUFFLE: &str = "S&huffle";
pub const PLAYER_REPEAT_LABEL: &str = "R&epeat:";
/// In `Repeat` order: off, all, one.
pub const PLAYER_REPEATS: [&str; 3] = ["Off", "The whole queue", "This track"];
pub const PLAYER_VOLUME_LABEL: &str = "V&olume:";
pub const PLAYER_POSITION_LABEL: &str = "Pos&ition:";
pub const READY: &str = "Ready.";
pub const SEARCHING: &str = "Searching\u{2026}";
pub const SEARCHING_LYRICS: &str = "Searching lyrics\u{2026}";
pub const NO_LYRICS_MATCHES: &str = "No TIDAL tracks match these lyrics.";
pub const LYRICS_SEARCH_OFF: &str = "Searching by lyrics is turned off in Settings.";
pub const NOT_YET_SEARCHED: &str = "Type in the search field and press Enter.";
pub const NO_TRACKS: &str = "No tracks found.";
pub const NO_ALBUMS: &str = "No albums found.";
pub const NO_ARTISTS: &str = "No artists found.";
pub const NO_PLAYLISTS: &str = "No playlists found.";
pub const EMPTY_CONTAINER: &str = "This list has no tracks.";
pub const NOTHING_TO_GO_BACK_TO: &str = "Nothing to go back to.";

pub fn results_label(kind_index: usize) -> String {
    format!("&{}:", KINDS[kind_index])
}

pub fn container_label(c: &Container) -> String {
    match c {
        Container::Album(a) => format!("&Album {}:", literal(&a.title)),
        Container::Artist(a) => format!("&Top tracks by {}:", literal(&a.name)),
        Container::Playlist(p) => format!("&Playlist {}:", literal(&p.title)),
        Container::Mix(m) => format!("&Mix {}:", literal(&m.title)),
    }
}

/// A name in a label, where an `&` would otherwise make the next letter a mnemonic.
fn literal(name: &str) -> String {
    name.replace('&', "&&")
}

pub fn opening(c: &Container) -> String {
    match c {
        Container::Album(a) => format!("Opening {}\u{2026}", a.title),
        Container::Artist(a) => format!("Opening {}\u{2026}", a.name),
        Container::Playlist(p) => format!("Opening {}\u{2026}", p.title),
        Container::Mix(m) => format!("Opening {}\u{2026}", m.title),
    }
}

pub fn opened(c: &Container, count: usize) -> String {
    let name = match c {
        Container::Album(a) => &a.title,
        Container::Artist(a) => return format!("Top tracks by {}: {}.", a.name, count_of(count, "track", "tracks")),
        Container::Playlist(p) => &p.title,
        Container::Mix(m) => &m.title,
    };
    format!("{name}: {}.", count_of(count, "track", "tracks"))
}

pub fn search_done(r: &SearchResults) -> String {
    format!(
        "{}, {}, {}, {}.",
        count_of(r.tracks.len(), "track", "tracks"),
        count_of(r.albums.len(), "album", "albums"),
        count_of(r.artists.len(), "artist", "artists"),
        count_of(r.playlists.len(), "playlist", "playlists"),
    )
}

/// The results list's label (its accessible name) for a lyrics search.
pub fn lyrics_results_label(query: &str) -> String {
    const MAX: usize = 40;
    let mut q: String = query.chars().take(MAX).collect();
    if query.chars().count() > MAX {
        q.push('\u{2026}');
    }
    // An `&` in the query would become a mnemonic.
    format!("&Lyrics matches for \u{201c}{}\u{201d}:", q.replace('&', "&&"))
}

pub fn lyrics_done(count: usize) -> String {
    match count {
        0 => "No matches.".to_owned(),
        n => format!("{}.", count_of(n, "match", "matches")),
    }
}

/// "Title \u{2013} Artist \u{2013} Album, from Genius": the title first, where it's heard
/// first, and where the match came from last.
pub fn lyrics_row(hit: &LyricsHit) -> String {
    let t = &hit.track;
    let mut s = title_with_version(&t.title, t.version.as_deref());
    if !t.artists.is_empty() {
        s.push_str(" \u{2013} ");
        s.push_str(&artists(&t.artists));
    }
    if let Some(album) = &t.album {
        s.push_str(" \u{2013} ");
        s.push_str(album);
    }
    if !t.streamable {
        s.push_str(" \u{2013} not available");
    }
    s.push_str(match hit.origin {
        LyricsOrigin::Genius => ", from Genius",
    });
    s
}

fn lyrics_failure(reason: &LyricsSearchFailure) -> String {
    match reason {
        LyricsSearchFailure::OnlineOff => {
            "Searching by lyrics needs the online lookup at Genius, which is turned off in Settings.".to_owned()
        }
        LyricsSearchFailure::SourceUnreachable(d) => format!("Genius is unreachable: {d}"),
        LyricsSearchFailure::SourceRateLimited => "Genius asks for fewer searches. Wait a moment and try again.".to_owned(),
        LyricsSearchFailure::SourceBadResponse(d) => format!("Genius answered with something unexpected: {d}"),
        LyricsSearchFailure::Tidal(d) => format!("Genius found songs, but searching TIDAL for them failed: {d}"),
    }
}

fn count_of(n: usize, one: &str, many: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {many}") }
}

pub fn artists(list: &[ArtistItem]) -> String {
    list.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ")
}

/// TIDAL often has the version in the title already ("Northern Lights (Remixes)").
fn title_with_version(title: &str, version: Option<&str>) -> String {
    match version {
        Some(v) if !title.to_lowercase().contains(&v.to_lowercase()) => format!("{title} ({v})"),
        _ => title.to_owned(),
    }
}

pub fn duration(secs: u64) -> String {
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    if h > 0 { format!("{h}:{m:02}:{s:02}") } else { format!("{m}:{s:02}") }
}

/// A track row. `numbered` for an album, where the position matters.
pub fn track_row(t: &TrackItem, numbered: bool) -> String {
    let mut s = String::new();
    if numbered && let Some(n) = t.track_number {
        s.push_str(&format!("{n}. "));
    }
    s.push_str(&title_with_version(&t.title, t.version.as_deref()));
    if !t.artists.is_empty() {
        s.push_str(" \u{2013} ");
        s.push_str(&artists(&t.artists));
    }
    s.push_str(" \u{2013} ");
    s.push_str(&duration(t.duration_secs));
    if t.hires {
        s.push_str(" \u{2013} Hi-Res");
    }
    if t.explicit {
        s.push_str(" \u{2013} explicit");
    }
    if !t.streamable {
        s.push_str(" \u{2013} not available");
    }
    s
}

pub fn album_row(a: &AlbumItem) -> String {
    let mut s = title_with_version(&a.title, a.version.as_deref());
    if !a.artists.is_empty() {
        s.push_str(" \u{2013} ");
        s.push_str(&artists(&a.artists));
    }
    if let Some(y) = &a.year {
        s.push_str(&format!(" \u{2013} {y}"));
    }
    if let Some(n) = a.track_count {
        s.push_str(&format!(" \u{2013} {}", count_of(n as usize, "track", "tracks")));
    }
    if a.hires {
        s.push_str(" \u{2013} Hi-Res");
    }
    if a.explicit {
        s.push_str(" \u{2013} explicit");
    }
    s
}

pub fn artist_row(a: &ArtistItem) -> String {
    a.name.clone()
}

/// A playlist folder's row: said as a folder, whatever the list holds.
pub fn folder_row(f: &FolderItem) -> String {
    format!("Folder: {} \u{2013} {}", f.name, count_of(f.count as usize, "item", "items"))
}

pub const FOLDER_EMPTY: &str = "This folder is empty.";

pub fn playlist_row(p: &PlaylistItem) -> String {
    match p.track_count {
        Some(n) => format!("{} \u{2013} {}", p.title, count_of(n as usize, "track", "tracks")),
        None => p.title.clone(),
    }
}

/// A queue row; the one playing says so first.
/// How the queue's current track stands, for the start of its row.
#[derive(Clone, Copy)]
pub enum RowState {
    Playing,
    Paused,
    /// Stopped, or not started: Play starts here.
    Stopped,
}

pub fn queue_row(t: &TrackItem, current: Option<RowState>) -> String {
    let row = format!("{} \u{2013} {}", track_by(t), duration(t.duration_secs));
    match current {
        Some(RowState::Playing) => format!("Playing: {row}"),
        Some(RowState::Paused) => format!("Paused: {row}"),
        Some(RowState::Stopped) => format!("Stopped: {row}"),
        None => row,
    }
}

pub fn added(count: usize, next: bool) -> String {
    match (count, next) {
        (1, false) => "Added to the queue.".to_owned(),
        (1, true) => "Plays next.".to_owned(),
        (n, false) => format!("{n} tracks added to the queue."),
        (n, true) => format!("{n} tracks play next."),
    }
}

// The collection and playlists.
pub fn collection_label(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Tracks => "&My tracks:",
        CollectionKind::Albums => "&My albums:",
        CollectionKind::Artists => "&My artists:",
        CollectionKind::Playlists => "&My playlists:",
    }
}

pub fn collection_opening(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Tracks => "Opening your tracks\u{2026}",
        CollectionKind::Albums => "Opening your albums\u{2026}",
        CollectionKind::Artists => "Opening your artists\u{2026}",
        CollectionKind::Playlists => "Opening your playlists\u{2026}",
    }
}

pub fn playlists_opened(folders: usize, playlists: usize) -> String {
    if folders == 0 {
        return collection_opened(CollectionKind::Playlists, playlists);
    }
    format!("Your playlists: {}, {}.", count_of(folders, "folder", "folders"), count_of(playlists, "playlist", "playlists"))
}

pub fn collection_opened(kind: CollectionKind, n: usize) -> String {
    match kind {
        CollectionKind::Tracks => format!("Your tracks: {}.", count_of(n, "track", "tracks")),
        CollectionKind::Albums => format!("Your albums: {}.", count_of(n, "album", "albums")),
        CollectionKind::Artists => format!("Your artists: {}.", count_of(n, "artist", "artists")),
        CollectionKind::Playlists => format!("Your playlists: {}.", count_of(n, "playlist", "playlists")),
    }
}

pub fn collection_empty(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Tracks => "No tracks in your collection yet. Add them from a track's context menu.",
        CollectionKind::Albums => "No albums in your collection yet. Add them from an album's context menu.",
        CollectionKind::Artists => "No artists in your collection yet. Add them from an artist's context menu.",
        CollectionKind::Playlists => "No playlists in your collection yet.",
    }
}

pub const COLLECTION_NOT_LOADED: &str =
    "This part of your collection couldn't be loaded. View, Refresh my collection tries again.";

fn collection_name(kind: CollectionKind) -> &'static str {
    match kind {
        CollectionKind::Tracks => "Your tracks",
        CollectionKind::Albums => "Your albums",
        CollectionKind::Artists => "Your artists",
        CollectionKind::Playlists => "Your playlists",
    }
}

pub fn favorite_set(on: bool) -> &'static str {
    if on { "Added to your collection." } else { "Removed from your collection." }
}

pub const OWN_PLAYLIST_IN_COLLECTION: &str = "Your own playlists are always in your collection.";
pub const NOT_COLLECTABLE: &str = "Mixes and pages can't be added to your collection.";
pub const PLAYLIST_TITLE: &str = "Add to playlist";
pub const NOTHING_TO_ADD: &str = "Nothing to add: select a track, album or playlist, or play a track.";

/// The playlist list's label in Add to playlist: what's being added. `count`: how many
/// tracks, 0 when not known.
pub fn adding(what: &crate::ui::Adding, count: usize) -> String {
    use crate::ui::Adding;
    let track = |t: &tidality_core::TrackItem| {
        let title = match &t.version {
            Some(v) if !v.is_empty() => format!("{} ({v})", t.title),
            _ => t.title.clone(),
        };
        let artists: Vec<&str> = t.artists.iter().map(|a| a.name.as_str()).collect();
        let quoted = format!("\u{201c}{title}\u{201d}");
        if artists.is_empty() { quoted } else { format!("{quoted} by {}", artists.join(", ")) }
    };
    let tracks = |n: usize| match n {
        0 => "the tracks".to_owned(),
        1 => "1 track".to_owned(),
        n => format!("{n} tracks"),
    };
    match what {
        Adding::Track(t) => format!("Add {} to:", track(t)),
        Adding::Playing(t) => format!("Add the track playing, {}, to:", track(t)),
        Adding::Album(name) => format!("Add {} of the album {name} to:", tracks(count)),
        Adding::Playlist(name) => format!("Add {} of the playlist {name} to:", tracks(count)),
        Adding::Mix(name) => format!("Add {} of the mix {name} to:", tracks(count)),
    }
}
pub const PLAYLIST_NEW: &str = "New playlist\u{2026}";
pub const PLAYLIST_NEW_TITLE: &str = "New playlist";
pub const PLAYLIST_NEW_NAME: &str = "Name of the new playlist:";
pub const PLAYLIST_LOADING: &str = "Getting your playlists\u{2026}";
pub const PLAYLIST_NOT_YOURS: &str = "This playlist isn't yours, so tracks can't be removed from it.";

pub const PLAYLIST_ADD: &str = "&Add";
pub const PLAYLIST_REMOVE_TRACK: &str = "&Remove it from this playlist";
pub const PLAYLIST_REMOVE_TRACKS: &str = "&Remove them from this playlist";
pub const PLAYLIST_ADD_AGAIN: &str = "Add &again";
pub const PLAYLIST_DONT_ADD: &str = "&Don't add";

/// A playlist offered to add `adding` tracks to, with how many of them it has already.
pub fn playlist_choice(c: &PlaylistChoice, adding: usize) -> String {
    let row = playlist_row(&c.playlist);
    let copies = c.found.len();
    let distinct = c.found.iter().map(|(_, id)| id).collect::<std::collections::HashSet<_>>().len();
    match (copies, adding) {
        (0, _) => row,
        (1, 1) => format!("{row} \u{2013} has this track"),
        (n, 1) => format!("{row} \u{2013} has this track {n} times"),
        _ if distinct >= adding => format!("{row} \u{2013} has all of these tracks"),
        _ => format!("{row} \u{2013} has {distinct} of these tracks"),
    }
}

pub fn already_in(track: &str, p: &PlaylistItem) -> String {
    format!("\u{201c}{track}\u{201d} is already in {}. Add it again?", p.title)
}

pub fn all_already_in(n: usize, p: &PlaylistItem) -> String {
    format!("All {n} tracks are already in {}. Add them again?", p.title)
}

pub fn some_already_in(there: usize, n: usize, p: &PlaylistItem) -> String {
    let verb = if there == 1 { "is" } else { "are" };
    format!("{there} of these {n} tracks {verb} already in {}.", p.title)
}

pub fn add_only_new(n: usize) -> String {
    if n == 1 { "Add only the &new one".to_owned() } else { format!("Add only the &{n} new ones") }
}

pub fn add_all(n: usize) -> String {
    format!("Add &all {n}")
}

pub const CTX_NEW_FOLDER: &str = "New &folder\u{2026}";
pub const CTX_RENAME_FOLDER: &str = "Re&name folder\u{2026}";
pub const CTX_DELETE_FOLDER: &str = "Delete folder\u{2026}";
pub const CTX_MOVE_TO_FOLDER: &str = "&Move to folder\u{2026}";
pub const FOLDER_NEW_TITLE: &str = "New folder";
pub const FOLDER_NEW_NAME: &str = "Name of the new folder:";
pub const FOLDER_RENAME_TITLE: &str = "Rename folder";
pub const FOLDER_RENAME_NAME: &str = "New name of the folder:";
pub const FOLDER_DELETE_TITLE: &str = "Delete folder";
pub const MOVE_TITLE: &str = "Move to folder";
pub const MOVE_TOP: &str = "Top level, out of any folder";
pub const MOVE_NEW: &str = "New folder\u{2026}";

pub fn move_prompt(p: &PlaylistItem) -> String {
    format!("Move {} to:", p.title)
}

pub fn confirm_delete_folder(f: &FolderItem) -> String {
    if f.count == 0 {
        format!("Delete the empty folder {}?", f.name)
    } else {
        format!(
            "Delete the folder {}? What's in it ({}) moves to the top level; no playlist is deleted.",
            f.name,
            count_of(f.count as usize, "item", "items")
        )
    }
}

pub fn folder_changed(change: &FolderChange) -> String {
    let titles = |ps: &[PlaylistItem]| ps.iter().map(|p| p.title.as_str()).collect::<Vec<_>>().join(", ");
    match change {
        FolderChange::Created { folder, playlists } if playlists.is_empty() => format!("Folder {} made.", folder.name),
        FolderChange::Created { folder, playlists } => format!("Folder {} made, with {} in it.", folder.name, titles(playlists)),
        FolderChange::Renamed { name, .. } => format!("Folder renamed to {name}."),
        FolderChange::Deleted { folder, moved: 0 } => format!("Folder {} deleted.", folder.name),
        FolderChange::Deleted { folder, moved } => format!(
            "Folder {} deleted. {} now at the top level.",
            folder.name,
            if *moved == 1 { "Its playlist is".to_owned() } else { format!("Its {moved} playlists are") }
        ),
        FolderChange::Moved { playlists, to: Some(f) } => format!("Moved {} to {}.", titles(playlists), f.name),
        FolderChange::Moved { playlists, to: None } => format!("Moved {} to the top level.", titles(playlists)),
    }
}

pub fn added_to_playlist(p: &PlaylistItem, count: usize) -> String {
    if count == 1 { format!("Added to {}.", p.title) } else { format!("{count} tracks added to {}.", p.title) }
}

pub fn playlist_created(p: &PlaylistItem) -> String {
    format!("Playlist {} made.", p.title)
}

pub fn removed_from_playlist(p: &PlaylistItem) -> String {
    format!("Removed from {}.", p.title)
}

// Undo and Redo.
pub fn nothing_to_undo(redo: bool) -> &'static str {
    if redo { "Nothing to redo." } else { "Nothing to undo." }
}

pub fn undo_busy(redo: bool) -> &'static str {
    if redo {
        "The last change is still on its way to TIDAL. Redo in a moment."
    } else {
        "The last change is still on its way to TIDAL. Undo in a moment."
    }
}

/// What Undo or Redo did. Said the same either way: each puts back a state there was.
pub fn undone(redo: bool, what: &Applied) -> String {
    format!("{}: {}", if redo { "Redone" } else { "Undone" }, applied_again(what))
}

/// A change made from the Edit playlist dialog or by deleting a playlist.
pub fn changed(what: &Applied) -> String {
    match what {
        Applied::PlaylistEdited { playlist, .. } => format!("Changes to {} saved.", playlist.title),
        Applied::PlaylistDeleted { playlist } => format!("Playlist {} deleted.", playlist.title),
        other => applied_again(other),
    }
}

fn applied_again(what: &Applied) -> String {
    let quoted = |t: &str| format!("\u{201c}{t}\u{201d}");
    // "“Song” is" or "3 tracks are".
    let tracks_are = |titles: Vec<&str>| match titles.as_slice() {
        [one] => format!("{} is", quoted(one)),
        many => format!("{} tracks are", many.len()),
    };
    match what {
        Applied::Favorite { name, on: true, .. } => format!("{} is in your collection again.", quoted(name)),
        Applied::Favorite { name, on: false, .. } => format!("{} is out of your collection again.", quoted(name)),
        Applied::TracksIn { playlist, tracks } => {
            format!("{} in {} again.", tracks_are(tracks.iter().map(|(_, t)| t.title.as_str()).collect()), playlist.title)
        }
        Applied::TracksOut { playlist, tracks, .. } => {
            format!("{} out of {} again.", tracks_are(tracks.iter().map(|t| t.title.as_str()).collect()), playlist.title)
        }
        Applied::Folder(FolderChange::Created { folder, playlists }) if playlists.is_empty() => {
            format!("Folder {} is back.", folder.name)
        }
        Applied::Folder(FolderChange::Created { folder, playlists }) => format!(
            "Folder {} is back, with {} in it.",
            folder.name,
            count_of(playlists.len(), "playlist", "playlists")
        ),
        Applied::Folder(FolderChange::Deleted { folder, moved: 0 }) => format!("Folder {} is deleted again.", folder.name),
        Applied::Folder(FolderChange::Deleted { folder, .. }) => {
            format!("Folder {} is deleted again; its playlists are at the top level.", folder.name)
        }
        Applied::Folder(FolderChange::Renamed { name, .. }) => format!("The folder is called {name} again."),
        Applied::Folder(other) => folder_changed(other),
        Applied::PlaylistEdited { playlist, from, to } => playlist_edited_again(&playlist.title, from, to),
        Applied::PlaylistMade { playlist, .. } => format!(
            "Playlist {} is back, with {}. Its link is new.",
            playlist.title,
            count_of(playlist.track_count.unwrap_or(0) as usize, "track", "tracks")
        ),
        Applied::PlaylistDeleted { playlist } => format!("Playlist {} is deleted again.", playlist.title),
        Applied::QueueIn(tracks) => {
            format!("{} in the queue again.", tracks_are(tracks.iter().map(|t| t.title.as_str()).collect()))
        }
        Applied::QueueOut(tracks) => {
            format!("{} out of the queue again.", tracks_are(tracks.iter().map(|t| t.title.as_str()).collect()))
        }
    }
}

fn playlist_edited_again(title: &str, from: &PlaylistDetails, to: &PlaylistDetails) -> String {
    let mut said = Vec::new();
    if from.title != to.title {
        said.push(format!("The playlist is called {} again.", to.title));
    }
    if from.description != to.description {
        said.push(if to.description.is_empty() {
            format!("{title} has no description again.")
        } else {
            format!("{title} has its description back.")
        });
    }
    if from.public != to.public {
        said.push(format!("{title} is {} again.", if to.public { "public" } else { "private" }));
    }
    if said.is_empty() {
        said.push(format!("{title} is as it was."));
    }
    said.join(" ")
}

pub const EDIT_NEEDS_PLAYLIST: &str = "Select one of your playlists or folders, or open a playlist of yours.";
pub const EDIT_NOT_YOURS: &str = "This playlist isn't yours, so it can't be edited.";
pub const PLAYLIST_DETAILS_LOADING: &str = "Getting the playlist\u{2026}";
pub const EDIT_PLAYLIST_TITLE: &str = "Edit playlist";
pub const EDIT_PLAYLIST_NAME: &str = "&Name:";
pub const EDIT_PLAYLIST_DESCRIPTION: &str = "&Description:";
pub const EDIT_PLAYLIST_PUBLIC: &str = "&Public: anyone can find it on TIDAL";
pub const CTX_DELETE_PLAYLIST: &str = "Delete playlist\u{2026}";
pub const DELETE_PLAYLIST_TITLE: &str = "Delete playlist";

pub fn confirm_delete_playlist(p: &PlaylistItem) -> String {
    format!(
        "Delete the playlist {}? Undo (Ctrl+Z) can make it again with its tracks, but as a new playlist: links to this one stop working, and anyone following it loses it.",
        p.title
    )
}

// Discovery: pages, sections, mixes, links.
pub const HOME_TITLE: &str = "Home";
pub const OPENING_HOME: &str = "Opening Home\u{2026}";
pub const OPENING_EXPLORE: &str = "Opening Explore\u{2026}";
pub const RELEASES_TITLE: &str = "New releases";
pub const OPENING_RELEASES: &str = "Opening new releases\u{2026}";
pub const NO_RELEASES: &str = "Nothing new from the artists you follow.";
/// A section TIDAL gives no title.
pub const UNTITLED_SECTION: &str = "More";
pub const SHOW_ALL: &str = "Show all\u{2026}";
pub const EMPTY_PAGE: &str = "This page has nothing Tidality can show.";
pub const OPENING_LINK: &str = "Opening the link\u{2026}";
pub const NOT_A_LINK: &str =
    "Tidality can open tidal.com links to tracks, albums, artists, playlists and mixes, but not this.";
pub const NO_RADIO: &str = "Radio starts from a track or an artist.";
pub const CANT_QUEUE_PAGE: &str = "This opens a page; it has no tracks of its own.";
pub const LINK_COPIED: &str = "Link copied.";
pub const LINK_COPY_FAILED: &str = "The link couldn't be copied.";
pub const NO_LINK: &str = "Folders and pages have no link to copy.";

pub fn page_label(title: &str) -> String {
    format!("&{}:", literal(title))
}

pub fn opening_page(title: &str) -> String {
    format!("Opening {title}\u{2026}")
}

pub fn opening_radio(name: &str) -> String {
    format!("Starting radio from {name}\u{2026}")
}

/// A page with several sections: how many.
pub fn page_opened(p: &Page) -> String {
    format!("{}: {}.", page_title(p), count_of(p.sections.len(), "section", "sections"))
}

/// The row on an artist's page that opens the biography.
pub const BIOGRAPHY_ROW: &str = "Biography";

pub fn biography_title(artist: &str) -> String {
    format!("{artist} \u{2013} Biography")
}

pub fn lyrics_title(track: &TrackItem) -> String {
    format!("{} \u{2013} Lyrics", track.title)
}

pub const NO_LYRICS: &str = "TIDAL has no lyrics for this track.";
pub const LYRICS_NEED_A_TRACK: &str = "Lyrics are for a track. Select one, or play one.";

pub fn page_title(p: &Page) -> &str {
    if p.title.is_empty() { HOME_TITLE } else { &p.title }
}

pub fn section_title(s: &Section) -> &str {
    if s.title.trim().is_empty() { UNTITLED_SECTION } else { &s.title }
}

pub fn section_row(s: &Section) -> String {
    let n = s.entries.len();
    let count = if s.entries.iter().all(|e| matches!(e, Entry::Track(_))) {
        count_of(n, "track", "tracks")
    } else {
        count_of(n, "item", "items")
    };
    format!("{} \u{2013} {count}", section_title(s))
}

pub fn section_opened(title: &str, n: usize) -> String {
    format!("{title}: {}.", count_of(n, "item", "items"))
}

pub fn mix_row(m: &MixItem) -> String {
    match &m.subtitle {
        Some(sub) => format!("{} \u{2013} {sub}", m.title),
        None => m.title.clone(),
    }
}

/// A row of a section. `mixed`: the section holds several kinds, so each row says which.
pub fn entry_row(e: &Entry, mixed: bool) -> String {
    let (kind, row) = match e {
        Entry::Track(t) => ("Track", track_row(t, false)),
        Entry::Album(a) => ("Album", album_row(a)),
        Entry::Artist(a) => ("Artist", artist_row(a)),
        Entry::Playlist(p) => ("Playlist", playlist_row(p)),
        Entry::Mix(m) => ("Mix", mix_row(m)),
        Entry::Page(l) => return l.title.clone(),
        Entry::Folder(f) => return folder_row(f),
    };
    if mixed { format!("{kind}: {row}") } else { row }
}

pub const NO_ALBUM: &str = "TIDAL doesn't say which album this is on.";
pub const NO_ARTIST: &str = "TIDAL doesn't say who this is by.";
pub const SELECT_A_RESULT: &str = "Select a result first.";
pub const NOTHING_PLAYING_FOR_SHORTCUT: &str = "Nothing is playing. The context menu works on the selected item.";
pub const END_OF_QUEUE: &str = "End of the queue.";
pub const START_OF_QUEUE: &str = "Start of the queue.";
pub const QUEUE_CLEARED: &str = "Queue cleared.";

// Playback.
pub fn loading(t: &TrackItem) -> String {
    format!("Loading {}\u{2026}", t.title)
}

pub fn track_by(t: &TrackItem) -> String {
    let title = title_with_version(&t.title, t.version.as_deref());
    if t.artists.is_empty() { title } else { format!("{title} by {}", artists(&t.artists)) }
}

/// "24-bit / 96 kHz FLAC", the format as text.
pub fn format(f: &AudioFormat) -> String {
    let khz = f64::from(f.sample_rate) / 1000.0;
    let rate = if khz.fract() == 0.0 { format!("{khz:.0}") } else { format!("{khz:.1}") };
    let codec = match f.codec.as_str() {
        "flac" => "FLAC",
        "aac" => "AAC",
        other => other,
    };
    match f.bits_per_sample {
        Some(bits) => format!("{bits}-bit / {rate} kHz {codec}"),
        None => format!("{rate} kHz {codec}"),
    }
}

// Settings.
pub const SETTINGS_TITLE: &str = "Settings";
pub const SETTINGS_DEVICE: &str = "&Output device:";
pub const DEFAULT_DEVICE: &str = "System default";
pub const SETTINGS_QUEUE_IN_MAIN: &str = "Show the &queue with the search and results";
pub const SETTINGS_QUEUE_IN_PLAYER: &str = "Show the queue in the &player view";
pub const SETTINGS_CHECK_UPDATES: &str = "Check for &updates at startup";
pub const SETTINGS_LYRICS: &str = "Offer searching by &lyrics";
pub const SETTINGS_LYRICS_ONLINE: &str = "Look lyrics up o&nline at Genius (what you type in a lyrics search is sent there)";
pub const SETTINGS_FOLLOW_PLAYING: &str =
    "&Shortcuts such as Add to playlist, Lyrics and Copy link work on the track playing (the context menu works on the selection)";
pub const SETTINGS_CHANNEL: &str = "Update &channel:";
pub const OK: &str = "OK";
pub const CANCEL: &str = "Cancel";

pub fn device_not_connected(name: &str) -> String {
    format!("{name} (not connected)")
}

pub fn channel_name(channel: UpdateChannel) -> &'static str {
    match channel {
        UpdateChannel::Stable => "Releases",
        UpdateChannel::Development => "Development builds, one for every change",
    }
}

pub fn updated_to(version: &str) -> String {
    format!("Updated to {APP_NAME} {version}.")
}

/// The sound moved to another device while playing, or couldn't.
pub fn output_change(change: &OutputChange) -> String {
    match change {
        OutputChange::Moved { to, gone: Some(gone) } => format!("{gone} is gone. Playing on {}.", to.device),
        OutputChange::Moved { to, gone: None } => format!("Playing on {}.", to.device),
        OutputChange::Failed { device, reason } => format!(
            "Couldn't switch to {}: {reason}",
            device.as_deref().unwrap_or("the system default")
        ),
    }
}

fn khz(rate: u32) -> String {
    let khz = f64::from(rate) / 1000.0;
    if khz.fract() == 0.0 { format!("{khz:.0} kHz") } else { format!("{khz:.1} kHz") }
}

/// What gets spoken when a track starts: who, what, and how it's coming in.
pub fn now_playing_spoken(n: &NowPlaying) -> String {
    format!("{}, {}", track_by(&n.track), format(&n.format))
}

/// The "Now playing" field, one fact per line.
pub fn now_playing_text(n: &NowPlaying, paused: bool) -> String {
    let mut lines = Vec::new();
    let who = track_by(&n.track);
    lines.push(if paused { format!("Paused: {who}") } else { who });
    if let Some(album) = &n.track.album {
        lines.push(format!("Album: {album}"));
    }
    let channels = match n.format.channels {
        1 => "mono".to_owned(),
        2 => "stereo".to_owned(),
        c => format!("{c} channels"),
    };
    lines.push(format!("Quality: {}, {channels}", format(&n.format)));
    // Only worth saying when the track has better than what came: a track without a
    // Hi-Res master always arrives as Lossless.
    let best = if n.track.hires { Some(Quality::HiResLossless) } else { Quality::from_api_name(&n.track.audio_quality) };
    let expected = best.map_or(n.requested, |b| b.min(n.requested));
    if let Some(granted) = n.granted
        && granted < expected
    {
        lines.push(format!(
            "TIDAL delivered {} instead of {}.",
            quality_name(granted),
            quality_name(n.requested)
        ));
    }
    let mut output = format!("Output: {}", n.output.device);
    if n.output.device_rate != n.format.sample_rate && n.output.device_rate != 0 {
        output.push_str(&format!(
            ", running at {}. The system converts {} to {}, so this isn't bit-perfect.",
            khz(n.output.device_rate),
            khz(n.format.sample_rate),
            khz(n.output.device_rate)
        ));
    } else {
        output.push_str(&format!(" at {}.", khz(n.output.device_rate)));
    }
    lines.push(output);
    if let Some(i) = &n.inspection {
        lines.push(inspection_line(i));
    }
    lines.join("\n")
}

/// The quality check's result, one line. Shown, never spoken.
pub fn inspection_line(i: &Inspection) -> String {
    let found = i.findings();
    if found.is_empty() {
        return "Quality check: nothing suspicious.".to_owned();
    }
    let parts: Vec<String> = found
        .iter()
        .map(|f| match f {
            Finding::PaddedBits { used, bits } => format!("only {used} of its {bits} bits carry sound"),
            Finding::Upsampled { cutoff_hz } => format!(
                "nothing above {}, likely upsampled from {}",
                khz_rounded(*cutoff_hz),
                if *cutoff_hz <= 22_600 { "44.1 kHz" } else { "44.1 or 48 kHz" }
            ),
            Finding::LossySource { cutoff_hz } => {
                format!("cut off at {}, likely made from a lossy file such as MP3", khz_rounded(*cutoff_hz))
            }
        })
        .collect();
    format!("Quality check: {}.", parts.join("; "))
}

/// A cutoff to the nearest half kilohertz: the analysis isn't finer than that.
fn khz_rounded(hz: u32) -> String {
    khz((hz + 250) / 500 * 500)
}

pub fn window_title(n: Option<&NowPlaying>) -> String {
    match n {
        Some(n) => format!("{} \u{2013} {APP_NAME}", track_by(&n.track)),
        None => APP_NAME.to_owned(),
    }
}

pub const PAUSED: &str = "Paused.";
pub const RESUMED: &str = "Playing.";
pub const STOPPED: &str = "Stopped.";
pub const NOTHING_PLAYING_SPOKEN: &str = "Nothing is playing.";
pub const QUEUE_HIDDEN: &str = "The queue is hidden in both views. Settings can show it.";

pub fn finished(t: &TrackItem) -> String {
    format!("Finished {}. That was the end of the queue.", t.title)
}

pub fn volume(v: f32) -> String {
    format!("Volume {}%.", (v * 100.0).round() as i32)
}

pub fn position(secs: f64, total: Option<f64>) -> String {
    let at = duration(secs.max(0.0) as u64);
    match total {
        Some(t) => format!("{at} of {}.", duration(t.max(0.0) as u64)),
        None => format!("{at}."),
    }
}

/// What the position slider reads out: "1:23 of 4:05".
pub fn slider_position(secs: f64, total: f64) -> String {
    format!("{} of {}", duration(secs.max(0.0) as u64), duration(total.max(0.0) as u64))
}

pub fn quality_set(q: Quality) -> String {
    if q == Quality::Low {
        // Symphonia decodes AAC-LC only; TIDAL's Low tier is HE-AAC.
        return format!("Quality {}. Tidality can't play this format yet, so tracks won't play until you choose a higher one.", quality_name(q));
    }
    format!("Quality {}. It applies from the next track.", quality_name(q))
}

// Errors.
pub const ERROR_TITLE: &str = "Tidality \u{2013} problem";

pub fn failure(f: &Failure) -> String {
    match f {
        Failure::Credentials(d) => format!("The client credentials can't be read or saved: {d}"),
        Failure::Login(d) => format!("Logging in failed: {d}"),
        Failure::Session(d) => format!("The saved login couldn't be refreshed: {d}"),
        Failure::Search(d) => format!("Searching failed: {d}"),
        Failure::LyricsSearch { reason, .. } => lyrics_failure(reason),
        Failure::Open(d) => format!("The list couldn't be loaded: {d}"),
        Failure::Lyrics(d) => format!("The lyrics couldn't be loaded: {d}"),
        Failure::OpenCollection { kind, reason } => {
            format!("{} couldn't be loaded: {reason}", collection_name(*kind))
        }
        Failure::Collection(d) => format!("TIDAL didn't take the change: {d}"),
        Failure::PlaylistChanged { playlist } => format!(
            "{} has changed since it was listed, so nothing was removed. Open it again and retry.",
            playlist.title
        ),
        Failure::Play { track, reason } => match reason {
            PlayFailure::Unsupported(what) => format!(
                "{} can't be played yet: TIDAL only offers it in a format Tidality doesn't support ({what}).",
                track.title
            ),
            PlayFailure::Other(d) => format!("{} couldn't be played: {d}", track.title),
        },
        Failure::Audio(d) => format!("Playback stopped because of a sound problem: {d}"),
        Failure::Settings(d) => format!("Settings couldn't be saved: {d}"),
    }
}

pub fn config_dir_failed(e: &str) -> String {
    format!("Tidality's settings folder can't be created: {e}")
}

pub fn engine_failed(e: &str) -> String {
    format!("Tidality couldn't start its background work: {e}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_read_as_text() {
        let f = |bits, rate| AudioFormat { codec: "flac".into(), sample_rate: rate, channels: 2, bits_per_sample: bits };
        assert_eq!(format(&f(Some(24), 96_000)), "24-bit / 96 kHz FLAC");
        assert_eq!(format(&f(Some(16), 44_100)), "16-bit / 44.1 kHz FLAC");
        assert_eq!(format(&f(Some(24), 88_200)), "24-bit / 88.2 kHz FLAC");
        assert_eq!(format(&f(None, 44_100)), "44.1 kHz FLAC");
    }

    #[test]
    fn durations() {
        assert_eq!(duration(0), "0:00");
        assert_eq!(duration(225), "3:45");
        assert_eq!(duration(3725), "1:02:05");
    }

    #[test]
    fn version_once() {
        assert_eq!(title_with_version("Northern Lights (Remixes)", Some("Remixes")), "Northern Lights (Remixes)");
        assert_eq!(title_with_version("Hotel California", Some("Live")), "Hotel California (Live)");
    }

    #[test]
    fn codes_are_spelled() {
        assert_eq!(spell("AB1C"), "A B 1 C");
    }

    #[test]
    fn add_to_playlist_names_what_it_adds() {
        use crate::ui::Adding;
        let t = tidality_core::TrackItem {
            id: 1,
            title: "Weihnachtsmann & Co. KG".into(),
            version: Some("Luca Version".into()),
            artists: vec![ArtistItem { id: 2, name: "Luca-Dante Spadafora".into() }],
            album: None,
            album_id: None,
            duration_secs: 180,
            track_number: None,
            hires: false,
            audio_quality: "LOSSLESS".into(),
            explicit: false,
            streamable: true,
        };
        assert_eq!(
            adding(&Adding::Playing(t.clone()), 1),
            "Add the track playing, \u{201c}Weihnachtsmann & Co. KG (Luca Version)\u{201d} by Luca-Dante Spadafora, to:"
        );
        assert!(adding(&Adding::Track(t), 1).starts_with("Add \u{201c}Weihnachtsmann"));
        assert_eq!(adding(&Adding::Album("Final Fantasy".into()), 5), "Add 5 tracks of the album Final Fantasy to:");
        assert_eq!(adding(&Adding::Mix("My Mix".into()), 0), "Add the tracks of the mix My Mix to:");
    }
}
