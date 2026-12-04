//! Tidality's core: TIDAL API access (credentials, login, session, catalog, playback
//! info) and the [`Engine`] that runs it, with playback, off the UI thread.
//!
//! Built on `tidlers`. This crate never ships client credentials of its own:
//! the caller supplies them (see [`Credentials`]), because TIDAL rotates them.

pub mod catalog;
mod credentials;
pub mod engine;
mod files;
pub mod lyrics_search;
mod quality;
mod collection;
mod discover;
pub mod links;
mod session;
mod settings;
mod vault;

pub use catalog::{
    AlbumItem, ArtistItem, CollectionKind, Container, Entry, Favorite, FolderItem, Listing, MixItem, Page, PageLink,
    PageRef, PlaylistChoice, PlaylistDetails, PlaylistItem, RadioSeed, SearchResults, Section, TrackItem,
};
pub use discover::Resolved;
pub use links::Link;
pub use lyrics_search::{LyricsHit, LyricsOrigin, LyricsSearchFailure};
pub use credentials::{ClientPair, Credentials};
pub use engine::{
    Account, Applied, AudioFormat, AudioOutput, CantUndo, OutputChange, Command, Engine, Event, EventSink, Failure, FolderChange, NowPlaying,
    PlayFailure, QueueRow, QueueView, TrackSource,
};
pub use tidality_player::queue::Repeat;
pub use tidality_player::{Finding, Inspection, OutputPrefs, output_devices};
pub use quality::Quality;
pub use session::{DeviceLogin, LoginKind, PlaybackInfo, Session, TrackSummary};
pub use settings::{Layout, Settings, UpdateChannel};
pub use vault::config_key;

pub use tidlers::TidalError;

/// Installs the TLS crypto provider (ring) for every HTTP client in the
/// process. Call once at startup, before any request.
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
