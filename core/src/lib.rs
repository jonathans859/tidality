//! TIDAL API access for Tidality: credentials, login, session, playback info.
//!
//! Built on `tidlers`. This crate never ships client credentials of its own:
//! the caller supplies them (see [`Credentials`]), because TIDAL rotates them.

mod credentials;
mod quality;
mod session;

pub use credentials::{ClientPair, Credentials};
pub use quality::Quality;
pub use session::{DeviceLogin, LoginKind, PlaybackInfo, Session, TrackSummary};

pub use tidlers::TidalError;
