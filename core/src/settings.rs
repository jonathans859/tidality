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
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            quality: Quality::HiResLossless,
            volume: 0.5,
            shuffle: false,
            repeat: Repeat::Off,
            collection_kind: CollectionKind::Tracks,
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
    fn missing_fields_take_defaults() {
        let s: Settings = serde_json::from_str(r#"{"volume":0.2}"#).unwrap();
        assert_eq!(s.quality, Quality::HiResLossless);
        assert!((s.volume - 0.2).abs() < f32::EPSILON);
    }
}
