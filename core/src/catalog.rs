//! What the catalog returns, reduced to the fields Tidality shows.
//!
//! Plain data with owned strings, so it crosses threads (and, later, FFI) freely. No text
//! meant for people is built here: the app turns these into labels.

use serde::{Deserialize, Serialize};

/// TIDAL's tag for a track or album that has a Hi-Res (24-bit) master.
const HIRES_TAG: &str = "HIRES_LOSSLESS";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackItem {
    pub id: u64,
    pub title: String,
    /// "Live", "2011 Remaster" and the like.
    pub version: Option<String>,
    /// Every credited main artist, in TIDAL's order.
    pub artists: Vec<ArtistItem>,
    pub album: Option<String>,
    /// For "Go to album".
    pub album_id: Option<u64>,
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
    pub artists: Vec<ArtistItem>,
    /// Year of release, from the release date.
    pub year: Option<String>,
    pub track_count: Option<u32>,
    pub hires: bool,
    pub explicit: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistItem {
    pub id: u64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistItem {
    pub uuid: String,
    pub title: String,
    pub track_count: Option<u32>,
    /// The logged-in user made it, so tracks can be added and removed.
    pub owned: bool,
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

/// A mix: a radio station from a track or artist, or one of TIDAL's made-for-you lists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MixItem {
    pub id: String,
    pub title: String,
    pub subtitle: Option<String>,
}

/// Something that opens to a list of tracks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Container {
    Album(AlbumItem),
    /// An artist's top tracks.
    Artist(ArtistItem),
    Playlist(PlaylistItem),
    Mix(MixItem),
}

/// A link to another of TIDAL's pages (a genre, "show all" of a section), by its API path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageLink {
    /// Empty when TIDAL gives none, as for most "show all" links.
    pub title: String,
    pub path: String,
}

/// What the user can change of a playlist of their own.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PlaylistDetails {
    pub title: String,
    pub description: String,
    /// Anyone can find it; otherwise only those with its link.
    pub public: bool,
}

/// A folder of the user's playlists.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FolderItem {
    pub id: String,
    pub name: String,
    /// Playlists and folders in it.
    pub count: u32,
}

/// One of the user's playlists, offered to add tracks to, with where the tracks being
/// added are in it already.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaylistChoice {
    pub playlist: PlaylistItem,
    /// (position in the playlist, track id) of each copy found, in playlist order.
    pub found: Vec<(usize, u64)>,
}

/// One row of a section.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Entry {
    Track(TrackItem),
    Album(AlbumItem),
    Artist(ArtistItem),
    Playlist(PlaylistItem),
    Mix(MixItem),
    Page(PageLink),
    Folder(FolderItem),
}

/// One shelf of a page, such as "Custom mixes" or "EP & Singles".
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Section {
    /// May be empty.
    pub title: String,
    pub entries: Vec<Entry>,
    /// The whole list, when the section shows only part of it.
    pub more: Option<PageLink>,
}

/// One of TIDAL's pages: the home feed, Explore, a genre, an artist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Page {
    pub title: String,
    pub sections: Vec<Section>,
    /// An artist's biography as plain text, paragraphs on lines of their own.
    pub bio: Option<String>,
    /// The artist whose page it is, if it's an artist's.
    pub artist: Option<ArtistItem>,
}

/// Which page to open.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageRef {
    /// The personal home feed.
    Home,
    /// By API path, such as `pages/explore` or a [`PageLink`]'s.
    Path(String),
    Artist(ArtistItem),
    /// New releases from the artists the user follows: TIDAL's activity feed. One
    /// section (none when there's nothing new), with no titles: the UI names it.
    Releases,
    /// One of the user's playlist folders: one section of what's in it, none when empty.
    Folder(FolderItem),
}

/// What a radio starts from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RadioSeed {
    Track(TrackItem),
    Artist(ArtistItem),
}

impl TrackItem {
    /// The album it's on, as far as the track knows it, to open.
    pub fn album_item(&self) -> Option<AlbumItem> {
        Some(AlbumItem {
            id: self.album_id?,
            title: self.album.clone()?,
            version: None,
            artists: self.artists.clone(),
            year: None,
            track_count: None,
            hires: self.hires,
            explicit: self.explicit,
        })
    }
}

/// Which part of the collection ("My Collection" in TIDAL's apps).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CollectionKind {
    #[default]
    Tracks,
    Albums,
    Artists,
    Playlists,
}

/// A list of one kind of item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Listing {
    Tracks(Vec<TrackItem>),
    Albums(Vec<AlbumItem>),
    Artists(Vec<ArtistItem>),
    /// The top of the user's playlists: folders first, then playlists.
    Playlists { folders: Vec<FolderItem>, playlists: Vec<PlaylistItem> },
}

impl Listing {
    pub fn len(&self) -> usize {
        match self {
            Listing::Tracks(v) => v.len(),
            Listing::Albums(v) => v.len(),
            Listing::Artists(v) => v.len(),
            Listing::Playlists { folders, playlists } => folders.len() + playlists.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Something that can be in the collection.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Favorite {
    Track(u64),
    Album(u64),
    Artist(u64),
    Playlist(String),
}

impl Favorite {
    pub fn kind(&self) -> CollectionKind {
        match self {
            Favorite::Track(_) => CollectionKind::Tracks,
            Favorite::Album(_) => CollectionKind::Albums,
            Favorite::Artist(_) => CollectionKind::Artists,
            Favorite::Playlist(_) => CollectionKind::Playlists,
        }
    }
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
