//! What the catalog returns, reduced to the fields Tidality shows.
//!
//! Plain data with owned strings, so it crosses threads (and, later, FFI) freely. No text
//! meant for people is built here: the app turns these into labels.

/// TIDAL's tag for a track or album that has a Hi-Res (24-bit) master.
const HIRES_TAG: &str = "HIRES_LOSSLESS";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrackItem {
    pub id: u64,
    pub title: String,
    /// "Live", "2011 Remaster" and the like.
    pub version: Option<String>,
    /// Every credited main artist, in TIDAL's order.
    pub artists: Vec<String>,
    pub album: Option<String>,
    pub duration_secs: u64,
    /// Position on its album, when listed from one.
    pub track_number: Option<u32>,
    pub hires: bool,
    /// Best tier TIDAL lists for it, such as `LOSSLESS`.
    pub audio_quality: String,
    pub explicit: bool,
    /// TIDAL says it can be streamed. A track that can't is still listed.
    pub streamable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumItem {
    pub id: u64,
    pub title: String,
    pub version: Option<String>,
    pub artists: Vec<String>,
    /// Year of release, from the release date.
    pub year: Option<String>,
    pub track_count: Option<u32>,
    pub hires: bool,
    pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArtistItem {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistItem {
    pub uuid: String,
    pub title: String,
    pub track_count: Option<u32>,
}

/// One search, every kind at once, so switching between them needs no new request.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchResults {
    pub query: String,
    pub tracks: Vec<TrackItem>,
    pub albums: Vec<AlbumItem>,
    pub artists: Vec<ArtistItem>,
    pub playlists: Vec<PlaylistItem>,
}

/// Something that opens to a list of tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Container {
    Album(AlbumItem),
    /// An artist's top tracks.
    Artist(ArtistItem),
    Playlist(PlaylistItem),
}

pub(crate) fn has_hires(tags: Option<&[String]>) -> bool {
    tags.is_some_and(|t| t.iter().any(|t| t == HIRES_TAG))
}

pub(crate) fn year(date: Option<&str>) -> Option<String> {
    let year = date?.get(..4)?;
    year.bytes().all(|b| b.is_ascii_digit()).then(|| year.to_owned())
}

/// Treats an empty version as none, which TIDAL sends as often as null.
pub(crate) fn version(v: Option<String>) -> Option<String> {
    v.filter(|v| !v.trim().is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn year_from_release_date() {
        assert_eq!(year(Some("2019-03-01")).as_deref(), Some("2019"));
        assert_eq!(year(Some("")), None);
        assert_eq!(year(None), None);
        assert_eq!(year(Some("n/a")), None);
    }

    #[test]
    fn hires_tag() {
        let tags = vec!["LOSSLESS".to_owned(), "HIRES_LOSSLESS".to_owned()];
        assert!(has_hires(Some(&tags)));
        assert!(!has_hires(Some(&tags[..1])));
        assert!(!has_hires(None));
    }
}
