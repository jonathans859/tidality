//! Checks whether a lossless track holds what its format promises.
//!
//! Three things give a file away, all read from the samples as they're decoded:
//!
//! - **Padded bits**: a 24-bit file whose bottom 8 bits are always zero holds 16-bit sound.
//!   Exact: Symphonia hands 24-bit FLAC over as integers, and f32 holds them exactly.
//! - **Upsampling**: a 96 kHz file with nothing above about 22 kHz was made from a 44.1 kHz
//!   recording (24 kHz: from 48 kHz).
//! - **A lossy source**: MP3 and AAC encoders cut everything above 16 to 20 kHz with a steep
//!   edge, which a lossless copy keeps.
//!
//! The spectrum is averaged over [`WINDOWS`] windows of [`WINDOW`] samples, one every half
//! second of audio and skipping quiet ones, so the result is ready about 20 seconds into a
//! track. That's a few milliseconds of work on the decode thread in all. The last two are
//! clues, not proof: some genuine masters were made at 48 kHz, and some old recordings
//! have little above 16 kHz anyway.

use std::sync::{Arc, Mutex};

use rustfft::{Fft, FftDirection, algorithm::Radix4, num_complex::Complex};

use crate::{Error, Source, StreamFormat};

/// Samples in one analysis window: 5.4 Hz per bin at 44.1 kHz, 11.7 Hz at 96 kHz.
const WINDOW: usize = 8192;
/// Windows averaged before the result is given.
const WINDOWS: usize = 40;
/// A track that ends first still gets a result from this many.
const ENOUGH_AT_END: usize = 4;
/// Windows quieter than this (RMS, about -60 dBFS) are skipped: silence has no spectrum.
const QUIET: f64 = 1e-3;
/// The width of the bands the spectrum is judged in.
const BAND_HZ: f64 = 250.0;
/// How far the level has to fall across a cutoff, and stay down above it.
const CLIFF_DB: f64 = 30.0;
const STAYS_DOWN_DB: f64 = 20.0;
/// Below this, a cutoff is a lossy encoder's; CD masters are filtered at 20 to 22 kHz.
const LOSSY_BELOW_HZ: u32 = 19_800;

/// What the samples showed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub sample_rate: u32,
    /// The file's bit depth.
    pub bits: Option<u32>,
    /// The bits the sound actually uses, when that could be told (more than 16-bit files).
    pub used_bits: Option<u32>,
    /// Where a steep cutoff in the spectrum is, if there is one.
    pub cutoff_hz: Option<u32>,
}

/// One thing that isn't what the format says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Finding {
    /// Only `used` of the file's `bits` carry sound.
    PaddedBits { used: u32, bits: u32 },
    /// A Hi-Res file with nothing above `cutoff_hz`: made from a recording at 44.1 or
    /// 48 kHz. Resamplers' slopes differ, so only an edge below 22.6 kHz says which.
    Upsampled { cutoff_hz: u32 },
    /// A steep cutoff at `cutoff_hz`, as lossy encoders leave.
    LossySource { cutoff_hz: u32 },
}

impl Inspection {
    /// What's off, if anything. Empty means nothing was found.
    pub fn findings(&self) -> Vec<Finding> {
        let mut found = Vec::new();
        if let (Some(used), Some(bits)) = (self.used_bits, self.bits)
            && used < bits
        {
            found.push(Finding::PaddedBits { used, bits });
        }
        if let Some(cutoff_hz) = self.cutoff_hz {
            if cutoff_hz < LOSSY_BELOW_HZ {
                found.push(Finding::LossySource { cutoff_hz });
            } else if self.sample_rate > 48_000 && cutoff_hz <= 24_600 {
                found.push(Finding::Upsampled { cutoff_hz });
            }
        }
        found
    }
}

/// Where a track's [`Inspection`] appears once it's ready.
#[derive(Debug, Clone, Default)]
pub struct InspectionSlot(Arc<Mutex<Option<Inspection>>>);

impl InspectionSlot {
    pub fn get(&self) -> Option<Inspection> {
        self.0.lock().unwrap().clone()
    }
}

/// Wraps `source` so its samples are inspected as they're decoded. Only lossless sources
/// are worth it: a lossy one is cut off by design.
pub fn inspect(source: Box<dyn Source>) -> (Box<dyn Source>, Option<InspectionSlot>) {
    let format = source.format();
    if !matches!(format.codec.as_str(), "FLAC" | "ALAC") {
        return (source, None);
    }
    let slot = InspectionSlot::default();
    let inspector = Inspector::new(format, slot.clone(), half_second(format.sample_rate));
    (Box::new(Inspected { inner: source, inspector }), Some(slot))
}

fn half_second(rate: u32) -> usize {
    (rate as usize / 2).saturating_sub(WINDOW)
}

struct Inspected {
    inner: Box<dyn Source>,
    inspector: Inspector,
}

impl Source for Inspected {
    fn format(&self) -> &StreamFormat {
        self.inner.format()
    }

    fn duration_secs(&self) -> Option<f64> {
        self.inner.duration_secs()
    }

    fn decode_next(&mut self, out: &mut Vec<f32>) -> Result<bool, Error> {
        let from = out.len();
        let more = self.inner.decode_next(out)?;
        self.inspector.feed(&out[from..]);
        if !more {
            self.inspector.end();
        }
        Ok(more)
    }

    fn seek(&mut self, secs: f64) -> Result<u64, Error> {
        self.inner.seek(secs)
    }
}

struct Inspector {
    slot: InspectionSlot,
    done: bool,
    channels: usize,
    sample_rate: u32,
    bits: Option<u32>,
    /// 2^(bits - 1) when the bits are checked, which turns a sample back into its integer.
    scale: Option<f32>,
    /// Every sample's integer ORed together: its trailing zeros are the unused bits.
    used: i32,
    /// A sample wasn't a whole integer at `scale`, so the bit check means nothing.
    inexact: bool,
    /// Frames to skip before the next window, and the skip between windows.
    skip: usize,
    gap: usize,
    window: Vec<f32>,
    hann: Vec<f32>,
    /// Radix-4 alone, not rustfft's planner: the window is a power of two, and the planner
    /// would bring every other algorithm into the exe.
    fft: Radix4<f32>,
    spectrum: Vec<Complex<f32>>,
    scratch: Vec<Complex<f32>>,
    /// Summed power per bin over the windows taken.
    power: Vec<f64>,
    windows: usize,
}

impl Inspector {
    fn new(format: &StreamFormat, slot: InspectionSlot, gap: usize) -> Self {
        let fft = Radix4::new(WINDOW, FftDirection::Forward);
        let hann = (0..WINDOW)
            .map(|i| (0.5 - 0.5 * (std::f64::consts::TAU * i as f64 / WINDOW as f64).cos()) as f32)
            .collect();
        let bits = format.bits_per_sample;
        Self {
            slot,
            done: false,
            channels: usize::from(format.channels.max(1)),
            sample_rate: format.sample_rate,
            bits,
            scale: bits.filter(|b| (17..=24).contains(b)).map(|b| (1u32 << (b - 1)) as f32),
            used: 0,
            inexact: false,
            skip: 0,
            gap,
            window: Vec::with_capacity(WINDOW),
            hann,
            spectrum: vec![Complex::default(); WINDOW],
            scratch: vec![Complex::default(); fft.get_inplace_scratch_len()],
            power: vec![0.0; WINDOW / 2 + 1],
            windows: 0,
            fft,
        }
    }

    fn feed(&mut self, samples: &[f32]) {
        if self.done {
            return;
        }
        if let Some(scale) = self.scale {
            for &x in samples {
                let v = x * scale;
                let i = v as i32;
                self.inexact |= i as f32 != v;
                self.used |= i;
            }
        }
        for frame in samples.chunks_exact(self.channels) {
            if self.skip > 0 {
                self.skip -= 1;
                continue;
            }
            self.window.push(frame.iter().sum::<f32>() / self.channels as f32);
            if self.window.len() == WINDOW {
                self.take_window();
                self.window.clear();
                self.skip = self.gap;
                if self.windows == WINDOWS {
                    self.finish();
                    return;
                }
            }
        }
    }

    fn take_window(&mut self) {
        let rms = (self.window.iter().map(|&x| f64::from(x) * f64::from(x)).sum::<f64>() / WINDOW as f64).sqrt();
        if rms < QUIET {
            return;
        }
        // A complex transform of real samples: twice the work of a real one, a few
        // milliseconds per track all told.
        for ((c, x), w) in self.spectrum.iter_mut().zip(&self.window).zip(&self.hann) {
            *c = Complex::new(x * w, 0.0);
        }
        self.fft.process_with_scratch(&mut self.spectrum, &mut self.scratch);
        // The bins up to Nyquist; the rest mirror them.
        for (p, c) in self.power.iter_mut().zip(&self.spectrum) {
            *p += f64::from(c.norm_sqr());
        }
        self.windows += 1;
    }

    fn end(&mut self) {
        if !self.done && self.windows >= ENOUGH_AT_END {
            self.finish();
        }
    }

    fn finish(&mut self) {
        self.done = true;
        let used_bits = match (self.scale, self.bits) {
            (Some(_), Some(bits)) if !self.inexact && self.used != 0 => {
                Some(bits - self.used.trailing_zeros().min(bits))
            }
            _ => None,
        };
        let inspection = Inspection {
            sample_rate: self.sample_rate,
            bits: self.bits,
            used_bits,
            cutoff_hz: find_cutoff(&self.power, self.sample_rate),
        };
        *self.slot.0.lock().unwrap() = Some(inspection);
    }
}

/// The frequency where the averaged spectrum drops by [`CLIFF_DB`] within a few hundred
/// hertz and stays down up to the top: a filter's edge, not music fading out.
fn find_cutoff(power: &[f64], sample_rate: u32) -> Option<u32> {
    let bin_hz = f64::from(sample_rate) / WINDOW as f64;
    let per_band = (BAND_HZ / bin_hz).round().max(1.0) as usize;
    let band_hz = per_band as f64 * bin_hz;
    // Skip the DC bin; dB per band.
    let levels: Vec<f64> = power[1..]
        .chunks(per_band)
        .map(|c| 10.0 * (c.iter().sum::<f64>() / c.len() as f64 + 1e-30).log10())
        .collect();
    let mean = |r: std::ops::Range<usize>| levels[r.clone()].iter().sum::<f64>() / r.len() as f64;
    let nyquist = f64::from(sample_rate) / 2.0;
    let first = (12_000.0 / band_hz) as usize;
    // The topmost band holds the anti-alias filter's own edge; leave it out.
    let top = levels.len().saturating_sub(1);
    let last = ((nyquist - 1_000.0) / band_hz) as usize;
    let mut best: Option<(f64, usize)> = None;
    for k in first.max(8)..last.min(top.saturating_sub(2)) {
        // A band either side of `k` is the slope itself.
        let below = mean(k - 8..k - 1);
        let above = mean(k + 1..(k + 8).min(top));
        let rest = levels[k + 1..top].iter().copied().fold(f64::MIN, f64::max);
        let drop = below - above;
        if drop >= CLIFF_DB && rest < below - STAYS_DOWN_DB && best.is_none_or(|(d, _)| drop > d) {
            best = Some((drop, k));
        }
    }
    best.map(|(_, k)| ((k as f64 + 0.5) * band_hz) as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A noise-like signal: `n` sines at random frequencies below `top_hz`, with random
    /// phases, made by rotating phasors so it's quick even unoptimized.
    fn signal(rate: u32, top_hz: f64, frames: usize, seed: u64) -> Vec<f32> {
        let mut state = seed;
        let mut rand = move || {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (state >> 11) as f64 / (1u64 << 53) as f64
        };
        let n = 60;
        let mut osc: Vec<(f64, f64, f64, f64)> = (0..n)
            .map(|_| {
                let f = 50.0 + rand() * (top_hz - 50.0);
                let w = std::f64::consts::TAU * f / f64::from(rate);
                let p = rand() * std::f64::consts::TAU;
                (p.cos(), p.sin(), w.cos(), w.sin())
            })
            .collect();
        (0..frames)
            .map(|_| {
                let mut s = 0.0;
                for (re, im, c, si) in &mut osc {
                    s += *re;
                    let r = *re * *c - *im * *si;
                    *im = *re * *si + *im * *c;
                    *re = r;
                }
                (s / n as f64 * 0.5) as f32
            })
            .collect()
    }

    fn run(rate: u32, bits: Option<u32>, samples: &[f32]) -> Inspection {
        let format = StreamFormat { codec: "FLAC".into(), sample_rate: rate, channels: 1, bits_per_sample: bits };
        let slot = InspectionSlot::default();
        // No gap, so the test needs only the windows themselves.
        let mut inspector = Inspector::new(&format, slot.clone(), 0);
        inspector.feed(samples);
        inspector.end();
        slot.get().expect("a result")
    }

    const FRAMES: usize = WINDOW * WINDOWS;

    #[test]
    fn full_band_cd_audio_is_fine() {
        let i = run(44_100, Some(16), &signal(44_100, 21_000.0, FRAMES, 1));
        assert_eq!(i.findings(), vec![], "{i:?}");
    }

    #[test]
    fn a_cutoff_at_16_khz_is_a_lossy_source() {
        let i = run(44_100, Some(16), &signal(44_100, 16_000.0, FRAMES, 2));
        match i.findings().as_slice() {
            [Finding::LossySource { cutoff_hz }] => assert!((15_700..=16_500).contains(cutoff_hz), "{i:?}"),
            other => panic!("{other:?} from {i:?}"),
        }
    }

    #[test]
    fn hi_res_with_nothing_above_21_khz_is_upsampled() {
        let i = run(96_000, Some(24), &signal(96_000, 21_000.0, FRAMES, 3));
        match i.findings().as_slice() {
            [Finding::Upsampled { cutoff_hz }] => assert!((20_800..=22_600).contains(cutoff_hz), "{i:?}"),
            other => panic!("{other:?} from {i:?}"),
        }
    }

    #[test]
    fn real_hi_res_is_fine() {
        let i = run(96_000, Some(24), &signal(96_000, 40_000.0, FRAMES, 4));
        assert!(!i.findings().iter().any(|f| matches!(f, Finding::Upsampled { .. } | Finding::LossySource { .. })), "{i:?}");
    }

    /// 24-bit samples as Symphonia hands them over: integers divided by 2^23.
    fn as_24_bit(samples: &[f32], keep_bits: u32) -> Vec<f32> {
        let drop = 24 - keep_bits;
        samples
            .iter()
            .map(|&x| {
                let v = ((f64::from(x) * 8_388_607.0) as i32 >> drop) << drop;
                v as f32 / 8_388_608.0
            })
            .collect()
    }

    #[test]
    fn padded_24_bit_is_found() {
        let s = as_24_bit(&signal(96_000, 40_000.0, FRAMES, 5), 16);
        let i = run(96_000, Some(24), &s);
        assert_eq!(i.used_bits, Some(16));
        assert!(i.findings().contains(&Finding::PaddedBits { used: 16, bits: 24 }), "{i:?}");
    }

    #[test]
    fn real_24_bit_uses_all_its_bits() {
        let s = as_24_bit(&signal(96_000, 40_000.0, FRAMES, 6), 24);
        assert_eq!(run(96_000, Some(24), &s).used_bits, Some(24));
    }

    /// Inspects every FLAC file in a folder, as the app would while playing it:
    /// `INSPECT_DIR=folder cargo test --release -p tidality-player inspect_files -- --ignored --nocapture`
    #[test]
    #[ignore = "needs INSPECT_DIR, a folder of FLAC files"]
    fn inspect_files() {
        let dir = std::env::var("INSPECT_DIR").expect("INSPECT_DIR");
        let mut paths: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        paths.sort();
        for path in paths.into_iter().filter(|p| p.extension().is_some_and(|e| e == "flac")) {
            let source = crate::DirectSource::open_file(&path).unwrap();
            let format = source.format().describe();
            let (mut source, slot) = inspect(Box::new(source));
            let slot = slot.expect("lossless");
            let mut out = Vec::new();
            while slot.get().is_none() && source.decode_next(&mut out).unwrap() {
                out.clear();
            }
            let name = path.file_name().unwrap().to_string_lossy();
            match slot.get() {
                Some(i) => println!("{name}: {format}: {:?} -> {:?}", i, i.findings()),
                None => println!("{name}: {format}: no result"),
            }
        }
    }

    #[test]
    fn silence_gives_no_result() {
        let format = StreamFormat { codec: "FLAC".into(), sample_rate: 44_100, channels: 2, bits_per_sample: Some(16) };
        let slot = InspectionSlot::default();
        let mut inspector = Inspector::new(&format, slot.clone(), 0);
        inspector.feed(&vec![0.0; FRAMES * 2]);
        inspector.end();
        assert_eq!(slot.get(), None);
    }
}
