use std::fmt;

use tidlers::client::models::playback::AudioQuality;

/// The audio tiers Tidality offers, best first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Quality {
    Low,
    High,
    Lossless,
    HiResLossless,
}

impl Quality {
    pub const ALL_BEST_FIRST: [Quality; 4] =
        [Quality::HiResLossless, Quality::Lossless, Quality::High, Quality::Low];

    /// The value the TIDAL API uses, e.g. `HI_RES_LOSSLESS`.
    pub fn api_name(self) -> &'static str {
        match self {
            Quality::Low => "LOW",
            Quality::High => "HIGH",
            Quality::Lossless => "LOSSLESS",
            Quality::HiResLossless => "HI_RES_LOSSLESS",
        }
    }

    pub fn from_api_name(name: &str) -> Option<Self> {
        Some(match name {
            "LOW" => Quality::Low,
            "HIGH" => Quality::High,
            "LOSSLESS" => Quality::Lossless,
            "HI_RES_LOSSLESS" | "HI_RES" => Quality::HiResLossless,
            _ => return None,
        })
    }

    pub(crate) fn to_tidlers(self) -> AudioQuality {
        match self {
            Quality::Low => AudioQuality::Low,
            Quality::High => AudioQuality::High,
            Quality::Lossless => AudioQuality::Lossless,
            Quality::HiResLossless => AudioQuality::HiResLossless,
        }
    }
}

impl fmt::Display for Quality {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.api_name())
    }
}
