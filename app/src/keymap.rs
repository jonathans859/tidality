//! Tidality's keyboard shortcuts, and where each kind lives.
//!
//! - **In Tidality** (key-chord + menu accelerators): every command has a menu item, and
//!   its chord goes after a tab in the item's label. wx turns that into an accelerator,
//!   and screen readers read it as the item's shortcut. These work while a Tidality window
//!   is in front. A text field keeps the keys it edits with (Ctrl+Left, Shift+Right,
//!   Home...), so they skip tracks in a list but move the cursor in the search field.
//! - **Everywhere** (wx-utils global hotkeys): a few playback commands are also registered
//!   with the system, so they work from any program. They need Ctrl, Alt or Win.
//!
//! Both are edited in wx-utils' shortcut dialog, one tab each, and stored in
//! `shortcuts.json` as overrides of the defaults below.

use std::collections::BTreeMap;
use std::path::Path;

use key_chord::KeyChord;
use serde::{Deserialize, Serialize};
use wx_utils::shortcuts::{ShortcutModel, TabScope};

pub const SHORTCUTS_FILE: &str = "shortcuts.json";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Action {
    PlayPause,
    Stop,
    Next,
    Previous,
    Forward,
    Back,
    ForwardLong,
    BackLong,
    VolumeUp,
    VolumeDown,
    VolumeUpLittle,
    VolumeDownLittle,
    SayTime,
    Shuffle,
    Repeat,
    AddToQueue,
    PlayNext,
    GoToQueue,
    GoToCollection,
    RefreshCollection,
    ShowTracks,
    ShowAlbums,
    ShowArtists,
    ShowPlaylists,
    GoBack,
    GoToSearch,
    AddToCollection,
    RemoveFromCollection,
    AddToPlaylist,
    GoToAlbum,
    GoToArtist,
    GoToHome,
    GoToExplore,
    GoToReleases,
    Radio,
    PlayerView,
    Lyrics,
    SearchLyrics,
    CopyLink,
    Undo,
    Redo,
    Edit,
}

/// Which tab of the dialog, and which keymap.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scope {
    InApp,
    Global,
}

impl Scope {
    fn of_tab(tab: usize) -> Self {
        if tab == 0 { Self::InApp } else { Self::Global }
    }
}

impl Action {
    pub const ALL: [Action; 42] = [
        Action::PlayPause,
        Action::Stop,
        Action::Next,
        Action::Previous,
        Action::Forward,
        Action::Back,
        Action::ForwardLong,
        Action::BackLong,
        Action::VolumeUp,
        Action::VolumeDown,
        Action::VolumeUpLittle,
        Action::VolumeDownLittle,
        Action::SayTime,
        Action::Shuffle,
        Action::Repeat,
        Action::AddToQueue,
        Action::PlayNext,
        Action::GoToQueue,
        Action::GoToCollection,
        Action::RefreshCollection,
        Action::ShowTracks,
        Action::ShowAlbums,
        Action::ShowArtists,
        Action::ShowPlaylists,
        Action::GoBack,
        Action::GoToSearch,
        Action::AddToCollection,
        Action::RemoveFromCollection,
        Action::AddToPlaylist,
        Action::GoToAlbum,
        Action::GoToArtist,
        Action::GoToHome,
        Action::GoToExplore,
        Action::GoToReleases,
        Action::Radio,
        // Ids follow this order, so new ones go at the end.
        Action::PlayerView,
        Action::Lyrics,
        Action::SearchLyrics,
        Action::CopyLink,
        Action::Undo,
        Action::Redo,
        Action::Edit,
    ];

    /// Those that can work from other programs: playback only.
    pub const GLOBAL: [Action; 12] = [
        Action::PlayPause,
        Action::Stop,
        Action::Next,
        Action::Previous,
        Action::Forward,
        Action::Back,
        Action::ForwardLong,
        Action::BackLong,
        Action::VolumeUp,
        Action::VolumeDown,
        Action::VolumeUpLittle,
        Action::VolumeDownLittle,
    ];

    /// The name in `shortcuts.json`. Never change one: saved overrides would be lost.
    pub fn key(self) -> &'static str {
        match self {
            Action::PlayPause => "play_pause",
            Action::Stop => "stop",
            Action::Next => "next",
            Action::Previous => "previous",
            Action::Forward => "forward",
            Action::Back => "back",
            Action::ForwardLong => "forward_long",
            Action::BackLong => "back_long",
            Action::VolumeUp => "volume_up",
            Action::VolumeDown => "volume_down",
            Action::VolumeUpLittle => "volume_up_little",
            Action::VolumeDownLittle => "volume_down_little",
            Action::SayTime => "say_time",
            Action::Shuffle => "shuffle",
            Action::Repeat => "repeat",
            Action::AddToQueue => "add_to_queue",
            Action::PlayNext => "play_next",
            Action::GoToQueue => "go_to_queue",
            Action::GoToCollection => "go_to_collection",
            Action::RefreshCollection => "refresh_collection",
            Action::ShowTracks => "show_tracks",
            Action::ShowAlbums => "show_albums",
            Action::ShowArtists => "show_artists",
            Action::ShowPlaylists => "show_playlists",
            Action::GoBack => "go_back",
            Action::GoToSearch => "go_to_search",
            Action::AddToCollection => "add_to_collection",
            Action::RemoveFromCollection => "remove_from_collection",
            Action::AddToPlaylist => "add_to_playlist",
            Action::GoToAlbum => "go_to_album",
            Action::GoToArtist => "go_to_artist",
            Action::GoToHome => "go_to_home",
            Action::GoToExplore => "go_to_explore",
            Action::GoToReleases => "go_to_releases",
            Action::Radio => "radio",
            Action::PlayerView => "player_view",
            Action::Lyrics => "lyrics",
            Action::SearchLyrics => "search_lyrics",
            Action::CopyLink => "copy_link",
            Action::Undo => "undo",
            Action::Redo => "redo",
            Action::Edit => "edit",
        }
    }

    fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|a| a.key() == key)
    }

    /// The menu item's text, with its `&` mnemonic.
    pub fn menu_label(self) -> &'static str {
        match self {
            Action::PlayPause => "&Pause or resume",
            Action::Stop => "&Stop",
            Action::Next => "&Next track",
            Action::Previous => "Pre&vious track",
            Action::Forward => "&Forward 5 seconds",
            Action::Back => "&Back 5 seconds",
            Action::ForwardLong => "Forward 3&0 seconds",
            Action::BackLong => "Back 30 s&econds",
            Action::VolumeUp => "Volume &up",
            Action::VolumeDown => "Volume &down",
            Action::VolumeUpLittle => "Volume up a l&ittle",
            Action::VolumeDownLittle => "Volume do&wn a little",
            Action::SayTime => "Say &time",
            Action::Shuffle => "S&huffle",
            // Shows the setting; the UI relabels it.
            Action::Repeat => "&Repeat",
            Action::AddToQueue => "&Add to the queue",
            Action::PlayNext => "&Play next",
            Action::GoToQueue => "&Go to the queue",
            Action::GoToCollection => "&My collection",
            Action::RefreshCollection => "R&efresh my collection",
            Action::ShowTracks => "&Tracks",
            Action::ShowAlbums => "&Albums",
            Action::ShowArtists => "A&rtists",
            Action::ShowPlaylists => "&Playlists",
            Action::GoBack => "&Back",
            Action::GoToSearch => "&Search",
            Action::AddToCollection => "Add to my &collection",
            Action::RemoveFromCollection => "Re&move from my collection",
            Action::AddToPlaylist => "Add to p&laylist\u{2026}",
            Action::GoToAlbum => "Go to a&lbum",
            Action::GoToArtist => "Go to art&ist",
            Action::GoToHome => "&Home",
            Action::GoToExplore => "E&xplore",
            Action::GoToReleases => "New &releases",
            Action::Radio => "Ra&dio",
            Action::PlayerView => "Pla&yer view",
            Action::Lyrics => "&Lyrics",
            Action::SearchLyrics => "Search by lyri&cs",
            Action::CopyLink => "Copy lin&k",
            Action::Undo => "&Undo",
            Action::Redo => "&Redo",
            Action::Edit => "Rename or &edit\u{2026}",
        }
    }

    /// Those that act on one item, and whose shortcut takes the track playing while
    /// `shortcuts_follow_playing` is on. Their context menu items take the selection.
    pub fn follows_playing(self) -> bool {
        matches!(
            self,
            Action::AddToCollection
                | Action::RemoveFromCollection
                | Action::AddToPlaylist
                | Action::GoToAlbum
                | Action::GoToArtist
                | Action::Radio
                | Action::Lyrics
                | Action::CopyLink
        )
    }

    /// The help text, for the track playing (`playing`) or the selection.
    pub fn help_for(self, playing: bool) -> &'static str {
        if !(playing && self.follows_playing()) {
            return self.help();
        }
        match self {
            Action::AddToCollection => "Add the track playing to your TIDAL collection",
            Action::RemoveFromCollection => "Take the track playing out of your TIDAL collection",
            Action::AddToPlaylist => "Add the track playing to one of your playlists",
            Action::GoToAlbum => "Open the album the track playing is on",
            Action::GoToArtist => "Open the page of the track playing's artist",
            Action::Radio => "A mix of tracks like the track playing",
            Action::Lyrics => "The words of the track playing",
            Action::CopyLink => "Copy the tidal.com address of the track playing",
            a => a.help(),
        }
    }

    /// The help text for the selection.
    pub fn help(self) -> &'static str {
        match self {
            Action::PlayPause => "Pause the track, or carry on playing it",
            Action::Stop => "Stop the track",
            Action::Next => "Play the next track in the queue",
            Action::Previous => "Go back a track, or to the start of this one",
            Action::Forward => "Skip 5 seconds ahead",
            Action::Back => "Go 5 seconds back",
            Action::ForwardLong => "Skip 30 seconds ahead",
            Action::BackLong => "Go 30 seconds back",
            Action::VolumeUp => "Make playback louder",
            Action::VolumeUpLittle => "Make playback a little louder",
            Action::VolumeDownLittle => "Make playback a little quieter",
            Action::VolumeDown => "Make playback quieter",
            Action::SayTime => "Say how far into the track playback is",
            Action::Shuffle => "Play the rest of the queue in a random order",
            Action::Repeat => "Switch between repeating nothing, the whole queue, and this track",
            Action::AddToQueue => "Add the selected result to the end of the queue",
            Action::PlayNext => "Play the selected result after the current track",
            Action::GoToQueue => "Go to the queue",
            Action::GoToCollection => "Show your TIDAL collection, and go to the list",
            Action::RefreshCollection => "Load the part of your collection shown again from TIDAL",
            Action::ShowTracks | Action::ShowAlbums | Action::ShowArtists | Action::ShowPlaylists => {
                crate::strings::MENU_KIND_HELP
            }
            Action::GoBack => "Go back to the previous list",
            Action::GoToSearch => "Go to the search field",
            Action::AddToCollection => "Add the selected item to your TIDAL collection",
            Action::RemoveFromCollection => "Take the selected item out of your TIDAL collection",
            Action::AddToPlaylist => {
                "Add the selected track, album or playlist to one of your playlists; with none selected, the track playing"
            }
            Action::GoToAlbum => "Open the album the selected track is on",
            Action::GoToArtist => "Open the page of the selected item's artist",
            Action::GoToHome => "TIDAL's home page for you: mixes, recommendations, recently played",
            Action::GoToExplore => "TIDAL's Explore page: genres, moods, decades, new music",
            Action::GoToReleases => "New albums and singles from the artists you follow",
            Action::Radio => "A mix of tracks like the selected track or artist",
            Action::PlayerView => "Show the player's buttons instead of the lists, or the lists again",
            Action::Lyrics => "The words of the selected track, or of the playing one in the player view",
            Action::SearchLyrics => "Go to the search field, set to find tracks from a line of their lyrics",
            Action::CopyLink => "Copy the tidal.com address of the selected track, album, artist, playlist or mix",
            Action::Undo => "Take back the last change to your collection, a playlist, a folder or the queue",
            Action::Redo => "Make again the last change Undo took back",
            Action::Edit => "Rename the selected folder, or edit the selected playlist of yours or the one open: name, description, public or private",
        }
    }

    /// What the shortcut dialog lists.
    pub fn name(self) -> String {
        match self {
            Action::Repeat => "Repeat: switch setting".to_owned(),
            Action::GoBack => "Back to the previous list".to_owned(),
            Action::ShowTracks => "Show tracks".to_owned(),
            Action::ShowAlbums => "Show albums".to_owned(),
            Action::ShowArtists => "Show artists".to_owned(),
            Action::ShowPlaylists => "Show playlists".to_owned(),
            a => a.menu_label().replace('&', ""),
        }
    }

    pub fn default_chord(self, scope: Scope) -> Option<KeyChord> {
        let text = match scope {
            Scope::InApp => match self {
                Action::PlayPause => "Ctrl+P",
                Action::Stop => "Ctrl+Shift+S",
                Action::Next => "Ctrl+Right",
                Action::Previous => "Ctrl+Left",
                Action::Forward => "Shift+Right",
                Action::Back => "Shift+Left",
                // Not Ctrl+Shift: the search field would lose selecting by word.
                Action::ForwardLong => "Alt+Shift+Right",
                Action::BackLong => "Alt+Shift+Left",
                Action::VolumeUp => "Ctrl+Up",
                Action::VolumeDown => "Ctrl+Down",
                // Not Ctrl+Shift, as for seeking; Alt+Shift+Left and Right seek further.
                Action::VolumeUpLittle => "Alt+Shift+Up",
                Action::VolumeDownLittle => "Alt+Shift+Down",
                Action::SayTime => "Ctrl+T",
                Action::Shuffle => "Ctrl+S",
                Action::Repeat => "Ctrl+R",
                Action::AddToQueue => "Shift+Enter",
                Action::PlayNext => "Ctrl+Enter",
                Action::GoToQueue => "Ctrl+U",
                // As Home in a browser.
                Action::GoToCollection => "Alt+Home",
                Action::RefreshCollection => "F5",
                Action::ShowTracks => "Ctrl+1",
                Action::ShowAlbums => "Ctrl+2",
                Action::ShowArtists => "Ctrl+3",
                Action::ShowPlaylists => "Ctrl+4",
                Action::GoBack => "Alt+Left",
                Action::GoToSearch => "Ctrl+F",
                Action::AddToCollection => "Ctrl+L",
                Action::RemoveFromCollection => "Ctrl+Shift+L",
                Action::AddToPlaylist => "Ctrl+Shift+P",
                Action::GoToAlbum => "Ctrl+Shift+A",
                Action::GoToArtist => "Ctrl+Shift+R",
                Action::GoToHome => "Ctrl+H",
                Action::GoToExplore => "Ctrl+E",
                Action::GoToReleases => "Ctrl+N",
                Action::Radio => "Ctrl+Shift+M",
                Action::PlayerView => "Ctrl+B",
                Action::Lyrics => "Ctrl+Y",
                Action::SearchLyrics => "Ctrl+Shift+F",
                Action::CopyLink => "Ctrl+Shift+C",
                // In the search field it undoes typing, as it would without this.
                Action::Undo => "Ctrl+Z",
                // Ctrl+Y is Lyrics.
                Action::Redo => "Ctrl+Shift+Z",
                // As renaming in Explorer.
                Action::Edit => "F2",
            },
            // Ctrl+Alt+Shift: NVDA and JAWS use Ctrl+Alt+arrows for tables.
            Scope::Global => match self {
                Action::PlayPause => "Ctrl+Alt+Shift+Space",
                Action::Next => "Ctrl+Alt+Shift+Right",
                Action::Previous => "Ctrl+Alt+Shift+Left",
                Action::VolumeUp => "Ctrl+Alt+Shift+Up",
                Action::VolumeDown => "Ctrl+Alt+Shift+Down",
                _ => return None,
            },
        };
        KeyChord::parse(text)
    }
}

/// The saved form: per scope, action key to chord string, `"none"` for no shortcut.
#[derive(Default, Serialize, Deserialize)]
struct Saved {
    #[serde(default)]
    in_app: BTreeMap<String, String>,
    #[serde(default)]
    global: BTreeMap<String, String>,
}

/// The keymap: the defaults and the user's overrides of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Keymap {
    in_app: BTreeMap<Action, Option<KeyChord>>,
    global: BTreeMap<Action, Option<KeyChord>>,
}

impl Keymap {
    fn overrides(&self, scope: Scope) -> &BTreeMap<Action, Option<KeyChord>> {
        match scope {
            Scope::InApp => &self.in_app,
            Scope::Global => &self.global,
        }
    }

    fn overrides_mut(&mut self, scope: Scope) -> &mut BTreeMap<Action, Option<KeyChord>> {
        match scope {
            Scope::InApp => &mut self.in_app,
            Scope::Global => &mut self.global,
        }
    }

    pub fn chord(&self, scope: Scope, action: Action) -> Option<KeyChord> {
        match self.overrides(scope).get(&action) {
            Some(chord) => chord.clone(),
            None => action.default_chord(scope),
        }
    }

    /// The menu accelerator text, empty for none.
    pub fn menu_shortcut(&self, action: Action) -> String {
        self.chord(Scope::InApp, action).map(|c| c.to_shortcut_string()).unwrap_or_default()
    }

    /// Every bound global chord with its action.
    pub fn global_bindings(&self) -> Vec<(KeyChord, Action)> {
        Action::GLOBAL.into_iter().filter_map(|a| self.chord(Scope::Global, a).map(|c| (c, a))).collect()
    }

    /// Reads `shortcuts.json`; a missing file means the defaults. An unreadable one gives
    /// the defaults and says why.
    pub fn load(dir: &Path) -> (Self, Option<String>) {
        let path = dir.join(SHORTCUTS_FILE);
        let text = match std::fs::read_to_string(&path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return (Self::default(), None),
            Err(e) => return (Self::default(), Some(e.to_string())),
        };
        match serde_json::from_str::<Saved>(&text) {
            Ok(saved) => {
                let mut map = Self::default();
                for (scope, entries) in [(Scope::InApp, saved.in_app), (Scope::Global, saved.global)] {
                    for (key, chord) in entries {
                        let Some(action) = Action::from_key(&key) else {
                            tracing::warn!("{SHORTCUTS_FILE}: no command called {key:?}");
                            continue;
                        };
                        if scope == Scope::Global && !Action::GLOBAL.contains(&action) {
                            continue;
                        }
                        let parsed = KeyChord::parse(&chord);
                        if parsed.is_none() && !chord.eq_ignore_ascii_case("none") {
                            tracing::warn!("{SHORTCUTS_FILE}: {chord:?} for {key} isn't a shortcut");
                            continue;
                        }
                        map.overrides_mut(scope).insert(action, parsed);
                    }
                }
                (map, None)
            }
            Err(e) => (Self::default(), Some(format!("{}: {e}", path.display()))),
        }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let to_strings = |m: &BTreeMap<Action, Option<KeyChord>>| {
            m.iter()
                .map(|(a, c)| (a.key().to_owned(), c.as_ref().map_or_else(|| "none".to_owned(), KeyChord::to_shortcut_string)))
                .collect()
        };
        let saved = Saved { in_app: to_strings(&self.in_app), global: to_strings(&self.global) };
        let text = serde_json::to_string_pretty(&saved).map_err(std::io::Error::other)?;
        let path = dir.join(SHORTCUTS_FILE);
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(tmp, path)
    }
}

impl ShortcutModel for Keymap {
    type Action = Action;

    fn tabs(&self) -> Vec<String> {
        crate::strings::SHORTCUT_TABS.iter().map(|t| (*t).to_owned()).collect()
    }

    fn tab_scope(&self, tab: usize) -> TabScope {
        match Scope::of_tab(tab) {
            Scope::InApp => TabScope::Mode(0),
            Scope::Global => TabScope::Global,
        }
    }

    fn actions(&self, tab: usize) -> Vec<Action> {
        match Scope::of_tab(tab) {
            Scope::InApp => Action::ALL.to_vec(),
            Scope::Global => Action::GLOBAL.to_vec(),
        }
    }

    fn action_name(&self, action: Action) -> String {
        action.name()
    }

    fn chord(&self, tab: usize, action: Action) -> Option<KeyChord> {
        Keymap::chord(self, Scope::of_tab(tab), action)
    }

    fn set_chord(&mut self, tab: usize, action: Action, chord: Option<KeyChord>) {
        let scope = Scope::of_tab(tab);
        if chord == action.default_chord(scope) {
            self.overrides_mut(scope).remove(&action);
        } else {
            self.overrides_mut(scope).insert(action, chord);
        }
    }

    fn reset_action(&mut self, tab: usize, action: Action) {
        self.overrides_mut(Scope::of_tab(tab)).remove(&action);
    }

    fn reset_all(&mut self, tab: usize) {
        self.overrides_mut(Scope::of_tab(tab)).clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_default_parses() {
        for a in Action::ALL {
            assert!(a.default_chord(Scope::InApp).is_some(), "{a:?}");
        }
        assert_eq!(Keymap::default().global_bindings().len(), 5);
    }

    #[test]
    fn defaults_do_not_collide() {
        let map = Keymap::default();
        let mut chords: Vec<(Scope, Action, KeyChord)> = Vec::new();
        for scope in [Scope::InApp, Scope::Global] {
            for a in Action::ALL {
                if let Some(c) = map.chord(scope, a) {
                    chords.push((scope, a, c));
                }
            }
        }
        for (i, (_, a, x)) in chords.iter().enumerate() {
            for (_, b, y) in &chords[i + 1..] {
                assert!(!x.conflicts_with(y), "{a:?} and {b:?} share {}", x.to_shortcut_string());
            }
        }
    }

    #[test]
    fn global_defaults_have_a_modifier() {
        for (c, a) in Keymap::default().global_bindings() {
            assert!(c.ctrl || c.alt || c.win, "{a:?}");
        }
    }

    #[test]
    fn keys_are_unique() {
        let mut keys: Vec<&str> = Action::ALL.iter().map(|a| a.key()).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), Action::ALL.len());
    }

    #[test]
    fn overrides_round_trip() {
        let dir = std::env::temp_dir().join(format!("tidality-keymap-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut map = Keymap::default();
        map.set_chord(0, Action::Next, KeyChord::parse("Ctrl+J"));
        map.set_chord(0, Action::Stop, None);
        map.set_chord(1, Action::Stop, KeyChord::parse("Ctrl+Alt+Shift+S"));
        map.save(&dir).unwrap();
        let (loaded, problem) = Keymap::load(&dir);
        assert_eq!(problem, None);
        assert_eq!(loaded, map);
        assert_eq!(loaded.menu_shortcut(Action::Stop), "");
        assert_eq!(loaded.menu_shortcut(Action::Next), "Ctrl+J");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn setting_the_default_drops_the_override() {
        let mut map = Keymap::default();
        map.set_chord(0, Action::Next, KeyChord::parse("Ctrl+J"));
        map.set_chord(0, Action::Next, Action::Next.default_chord(Scope::InApp));
        assert_eq!(map, Keymap::default());
    }
}
