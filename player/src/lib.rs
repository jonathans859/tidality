//! Tidality playback: manifests, DASH/fMP4 remux, decoding, output.
//!
//! Independent of the TIDAL API crate: it takes a manifest's MIME type and
//! text, so it can be driven from any front end.

mod dash;
mod direct;
#[cfg(target_os = "windows")]
mod exclusive;
pub mod fmp4;
mod inspect;
pub mod manifest;
mod playback;
pub mod queue;
mod source;

pub use dash::{DashSource, DashStats};
pub use direct::DirectSource;
pub use inspect::{Finding, Inspection, InspectionSlot, inspect};
pub use manifest::Manifest;
pub use playback::{ExclusiveFailure, OutputInfo, OutputPrefs, Playback, output_devices};
pub use source::{Source, StreamFormat};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("manifest: {0}")]
    Manifest(String),
    #[error("container: {0}")]
    Container(String),
    #[error("network: {0}")]
    Network(String),
    #[error("unsupported: {0}")]
    Unsupported(String),
    #[error("decoder: {0}")]
    Decode(#[from] symphonia::core::errors::Error),
    #[error("audio output: {0}")]
    Output(String),
}

/// Opens a source for a manifest. Must be called inside a tokio runtime;
/// the returned source then runs on any thread.
pub async fn open_source(manifest: &Manifest, http: reqwest::Client) -> Result<Box<dyn Source>, Error> {
    Ok(match manifest {
        Manifest::Direct(m) => Box::new(DirectSource::open(m, http).await?),
        Manifest::Dash(m) => Box::new(DashSource::open(m.clone(), http).await?),
    })
}
