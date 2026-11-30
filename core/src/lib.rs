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

/// Installs the TLS crypto provider (ring) for every HTTP client in the
/// process. Call once at startup, before any request.
pub fn install_tls_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
