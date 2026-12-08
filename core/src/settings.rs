//! What Tidality remembers between runs, other than the login.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::{CollectionKind, Quality, Repeat};

pub const SETTINGS_FILE: &str = "settings.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// The tier asked for first. Lower ones are tried when TIDAL or Tidality can't
    /// deliver it.
    pub quality: Quality,
    /// 0.0 to 1.0.
    pub volume: f32,
    pub shuffle: bool,
    pub repeat: Repeat,
    /// The part of the collection shown last, which the window opens on.
    pub collection_kind: CollectionKind,
    /// The output device's name; `None` for the system default.
    pub output_device: Option<String>,
    /// Look for a new version at each start.
    pub check_for_updates: bool,
    pub update_channel: UpdateChannel,
    /// Which lists each view shows.
    pub layout: Layout,
    /// Searching by a line of a song's lyrics is offered.
    pub lyrics_search: bool,
    /// Lyrics searches go to Genius. What's typed is sent there.
    pub lyrics_online: bool,
    /// Shortcuts that act on an item (Add to playlist, Lyrics, Copy link...) take the track
    /// playing, leaving the selection to the context menu. Off: they take the selection.
    pub shortcuts_follow_playing: bool,
}

/// Where the queue shows. The main view always has the search and its results, and the
/// player view its controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Layout {
    pub queue_in_main: bool,
    pub queue_in_player: bool,
}

impl Default for Layout {
    fn default() -> Self {
        Self { queue_in_main: true, queue_in_player: true }
    }
}

/// Which releases to update to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateChannel {
    /// Numbered releases.
    #[default]
    Stable,
    /// A build of every change, as it's made.
    Development,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quality: Quality::HiResLossless,
            volume: 0.5,
            shuffle: false,
            repeat: Repeat::Off,
            collection_kind: CollectionKind::Tracks,
            output_device: None,
            // On by default, also for settings files from before it existed.
            check_for_updates: true,
            update_channel: UpdateChannel::Stable,
            layout: Layout::default(),
            // On, also for settings files from before they existed.
            lyrics_search: true,
            lyrics_online: true,
            // On, also for settings files from before it existed.
            shortcuts_follow_playing: true,
        }
    }
}

impl Settings {
    /// Reads the settings, falling back to the defaults for a missing or unreadable file.
    pub fn load(dir: &Path) -> Self {
        let path = dir.join(SETTINGS_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("{} is unreadable, using defaults: {e}", path.display());
                Self::default()
            }),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let text = serde_json::to_string_pretty(self).map_err(std::io::Error::other)?;
        crate::files::write_atomically(&dir.join(SETTINGS_FILE), text.as_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fields_no_longer_used_are_ignored() {
        // Exclusive mode was a setting until it was taken out.
        let s: Settings = serde_json::from_str(r#"{"volume":0.2,"exclusive":true}"#).unwrap();
        assert!((s.volume - 0.2).abs() < f32::EPSILON);
    }

    #[test]
    fn missing_fields_take_defaults() {
        let s: Settings = serde_json::from_str(r#"{"volume":0.2}"#).unwrap();
        assert_eq!(s.quality, Quality::HiResLossless);
        assert!((s.volume - 0.2).abs() < f32::EPSILON);
        assert!(s.check_for_updates, "an older file leaves update checks on");
        assert_eq!(s.update_channel, UpdateChannel::Stable);
        assert_eq!(s.layout, Layout::default());
        assert!(s.lyrics_search && s.lyrics_online, "an older file gets lyrics search");
        assert!(s.shortcuts_follow_playing, "an older file has shortcuts follow the track playing");
        let s: Settings = serde_json::from_str(r#"{"layout":{"queue_in_main":false}}"#).unwrap();
        assert!(!s.layout.queue_in_main && s.layout.queue_in_player);
    }
}
