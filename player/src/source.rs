use crate::Error;

/// What a source decodes to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamFormat {
    pub codec: String,
    pub sample_rate: u32,
    pub channels: u16,
    pub bits_per_sample: Option<u32>,
}

impl StreamFormat {
    /// "24-bit / 96 kHz FLAC", readable as text.
    pub fn describe(&self) -> String {
        let khz = self.sample_rate as f64 / 1000.0;
        let rate = if khz.fract() == 0.0 { format!("{khz:.0}") } else { format!("{khz:.1}") };
        match self.bits_per_sample {
            Some(b) => format!("{b}-bit / {rate} kHz {}", self.codec),
            None => format!("{rate} kHz {}", self.codec),
        }
    }
}

/// A decodable, seekable track. Runs on the decode thread, so it may block
/// on the network.
pub trait Source: Send {
    fn format(&self) -> &StreamFormat;

    fn duration_secs(&self) -> Option<f64>;

    /// Decodes the next chunk and appends interleaved `f32` samples to `out`.
    /// Returns `false` at the end of the track.
    fn decode_next(&mut self, out: &mut Vec<f32>) -> Result<bool, Error>;

    /// Moves to `secs`. Returns the frame playback resumes at (sample-exact).
    fn seek(&mut self, secs: f64) -> Result<u64, Error>;
}

/// Drops the first `skip` frames of `samples` after a seek lands early.
pub(crate) fn apply_skip(samples: &[f32], channels: usize, skip: &mut u64, out: &mut Vec<f32>) {
    let frames = (samples.len() / channels) as u64;
    if *skip >= frames {
        *skip -= frames;
        return;
    }
    let from = (*skip as usize) * channels;
    *skip = 0;
    out.extend_from_slice(&samples[from..]);
}
