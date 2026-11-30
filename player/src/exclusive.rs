//! WASAPI exclusive mode (Windows): the device runs at the track's own sample rate, with
//! nothing mixed in and nothing resampled, so it is bit-perfect at full volume.
//!
//! While it plays, every other program on that device goes silent, a screen reader too.
//! So the device is let go whenever playback pauses, and taken again on resuming.
//!
//! The device is opened and fed on a thread of its own: its COM objects stay there.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, mpsc};
use std::thread;
use std::time::Duration;

use wasapi::{
    AudioClient, AudioRenderClient, DeviceEnumerator, Direction, Handle, SampleType, StreamMode, WasapiError,
    WaveFormat,
};
use windows::Win32::Media::Audio::{
    AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED, AUDCLNT_E_DEVICE_IN_USE, AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED,
    AUDCLNT_E_UNSUPPORTED_FORMAT,
};

use crate::playback::Renderer;

/// Why exclusive mode couldn't be had. Playback then goes on in shared mode.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExclusiveFailure {
    /// Another program holds the device in exclusive mode.
    InUse,
    /// The device's properties don't allow exclusive mode.
    NotAllowed,
    /// The device can't run at this rate and channel count.
    Format { rate: u32, channels: u16 },
    Other(String),
}

impl std::fmt::Display for ExclusiveFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InUse => f.write_str("another program is using the device exclusively"),
            Self::NotAllowed => f.write_str("the device doesn't allow exclusive mode"),
            Self::Format { rate, channels } => write!(f, "the device can't play {rate} Hz, {channels} channels"),
            Self::Other(e) => f.write_str(e),
        }
    }
}

impl From<WasapiError> for ExclusiveFailure {
    fn from(e: WasapiError) -> Self {
        match &e {
            WasapiError::Windows(w) if w.code() == AUDCLNT_E_DEVICE_IN_USE => Self::InUse,
            WasapiError::Windows(w) if w.code() == AUDCLNT_E_EXCLUSIVE_MODE_NOT_ALLOWED => Self::NotAllowed,
            _ => Self::Other(e.to_string()),
        }
    }
}

/// How samples are written to the device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sample {
    /// 32-bit integers holding `valid` bits (24 or 32).
    I32 { valid: u16 },
    /// Packed 24-bit integers.
    I24,
    I16,
    F32,
}

impl Sample {
    /// In the order tried: 24 bits keep 16- and 24-bit tracks exact.
    const ALL: [(Sample, usize, usize, SampleType); 5] = [
        (Sample::I32 { valid: 24 }, 32, 24, SampleType::Int),
        (Sample::I24, 24, 24, SampleType::Int),
        (Sample::I32 { valid: 32 }, 32, 32, SampleType::Int),
        (Sample::I16, 16, 16, SampleType::Int),
        (Sample::F32, 32, 32, SampleType::Float),
    ];

    fn bits(self) -> u16 {
        match self {
            Sample::I32 { valid } => valid,
            Sample::I24 => 24,
            Sample::I16 => 16,
            Sample::F32 => 32,
        }
    }

    /// Appends `samples` to `out` in this format.
    fn write(self, samples: &[f32], out: &mut Vec<u8>) {
        out.clear();
        for &x in samples {
            match self {
                Sample::I32 { valid: 24 } => out.extend_from_slice(&(int(x, 24) << 8).to_le_bytes()),
                Sample::I32 { .. } => out.extend_from_slice(&int(x, 32).to_le_bytes()),
                Sample::I24 => out.extend_from_slice(&int(x, 24).to_le_bytes()[..3]),
                Sample::I16 => out.extend_from_slice(&(int(x, 16) as i16).to_le_bytes()),
                Sample::F32 => out.extend_from_slice(&x.to_le_bytes()),
            }
        }
    }
}

/// `x` (-1.0 to 1.0) as a `bits`-bit integer. A sample decoded from 16 or 24 bits comes
/// back exactly, since an `f32` holds 24 bits of it.
fn int(x: f32, bits: u32) -> i32 {
    let scale = (1u64 << (bits - 1)) as f64;
    (f64::from(x) * scale).round().clamp(-scale, scale - 1.0) as i32
}

/// The device, opened in exclusive mode.
struct Device {
    client: AudioClient,
    render: AudioRenderClient,
    event: Handle,
    sample: Sample,
    channels: usize,
}

impl Device {
    /// Opens the device named `name`, as cpal names it, or else the default one.
    fn open(name: &str, rate: u32, channels: u16) -> Result<Self, ExclusiveFailure> {
        let enumerator = DeviceEnumerator::new()?;
        let device = match enumerator.get_device_collection(Direction::Render)?.get_device_with_name(name) {
            Ok(d) => d,
            Err(_) => enumerator.get_default_device(Direction::Render)?,
        };
        let mut client = device.get_iaudioclient()?;
        let (sample, format) = Sample::ALL
            .iter()
            .find_map(|&(sample, store, valid, kind)| {
                let wanted = WaveFormat::new(store, valid, kind, rate as usize, channels as usize, None);
                client.is_supported_exclusive_with_quirks(&wanted).ok().map(|f| (sample, f))
            })
            .ok_or(ExclusiveFailure::Format { rate, channels })?;
        let (default_period, _) = client.get_device_period()?;
        // Intel HDA devices want buffers in multiples of 128 bytes.
        let period = client.calculate_aligned_period_near(default_period, Some(128), &format)?;
        match client.initialize_client(&format, Direction::Render, StreamMode::EventsExclusive { period_hns: period }, None)
        {
            Ok(()) => {}
            Err(WasapiError::Windows(e)) if e.code() == AUDCLNT_E_BUFFER_SIZE_NOT_ALIGNED => {
                // What Microsoft's documentation does: ask for the aligned size, start again.
                let frames = client.get_buffer_size()?;
                let aligned = wasapi::calculate_period_100ns(i64::from(frames), i64::from(rate));
                client = device.get_iaudioclient()?;
                client.initialize_client(
                    &format,
                    Direction::Render,
                    StreamMode::EventsExclusive { period_hns: aligned },
                    None,
                )?;
            }
            Err(WasapiError::Windows(e)) if e.code() == AUDCLNT_E_UNSUPPORTED_FORMAT => {
                return Err(ExclusiveFailure::Format { rate, channels });
            }
            Err(e) => return Err(e.into()),
        }
        let event = client.set_get_eventhandle()?;
        let render = client.get_audiorenderclient()?;
        Ok(Self { client, render, event, sample, channels: channels as usize })
    }

    /// Fills what the device has room for from `renderer`.
    fn fill(&self, renderer: &mut Renderer, samples: &mut Vec<f32>, bytes: &mut Vec<u8>) -> Result<(), WasapiError> {
        let frames = self.client.get_available_space_in_frames()? as usize;
        if frames == 0 {
            return Ok(());
        }
        samples.resize(frames * self.channels, 0.0);
        renderer.render(samples);
        self.sample.write(samples, bytes);
        self.render.write_to_device(bytes, None)
    }

    fn start(&self, renderer: &mut Renderer, samples: &mut Vec<f32>, bytes: &mut Vec<u8>) -> Result<(), WasapiError> {
        // Start with sound in the buffer, not an empty one.
        self.fill(renderer, samples, bytes)?;
        self.client.start_stream()
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        let _ = self.client.stop_stream();
    }
}

/// An exclusive-mode output stream. Dropping it stops it and lets the device go.
pub(crate) struct Stream {
    quit: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

type Opened = Result<u16, (ExclusiveFailure, Renderer)>;

impl Stream {
    /// Opens the device named `name` in exclusive mode at `rate` and `channels`, fed by
    /// `renderer`. Returns the bits per sample it runs at. When it can't, the renderer comes
    /// back with the reason, for shared mode to use.
    pub fn open(
        name: &str,
        rate: u32,
        channels: u16,
        renderer: Renderer,
    ) -> Result<(Self, u16), (ExclusiveFailure, Option<Renderer>)> {
        let name = name.to_owned();
        let quit = Arc::new(AtomicBool::new(false));
        let (tx, rx) = mpsc::sync_channel::<Opened>(1);
        let q = quit.clone();
        let thread = thread::Builder::new()
            .name("tidality-exclusive".into())
            .spawn(move || run(&name, rate, channels, renderer, &q, &tx))
            .map_err(|e| (ExclusiveFailure::Other(e.to_string()), None))?;
        match rx.recv() {
            Ok(Ok(bits)) => Ok((Self { quit, thread: Some(thread) }, bits)),
            Ok(Err((failure, renderer))) => {
                let _ = thread.join();
                Err((failure, Some(renderer)))
            }
            Err(_) => {
                let _ = thread.join();
                Err((ExclusiveFailure::Other("the output thread ended".into()), None))
            }
        }
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        self.quit.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn run(name: &str, rate: u32, channels: u16, mut renderer: Renderer, quit: &AtomicBool, ready: &mpsc::SyncSender<Opened>) {
    let _ = wasapi::initialize_mta();
    let (mut samples, mut bytes) = (Vec::new(), Vec::new());
    let opened = Device::open(name, rate, channels).and_then(|d| {
        d.start(&mut renderer, &mut samples, &mut bytes)?;
        Ok(d)
    });
    let mut device = match opened {
        Ok(d) => {
            let _ = ready.send(Ok(d.sample.bits()));
            Some(d)
        }
        Err(e) => {
            let _ = ready.send(Err((e, renderer)));
            return;
        }
    };
    let shared = renderer.shared();
    while !quit.load(Ordering::Relaxed) {
        if shared.paused.load(Ordering::Relaxed) {
            // Let other programs, the screen reader among them, have the device back.
            device = None;
            thread::sleep(Duration::from_millis(10));
            continue;
        }
        let d = match &device {
            Some(d) => d,
            None => match Device::open(name, rate, channels).and_then(|d| {
                d.start(&mut renderer, &mut samples, &mut bytes)?;
                Ok(d)
            }) {
                Ok(d) => device.insert(d),
                Err(e) => {
                    shared.fail(format!("exclusive mode: {e}"));
                    return;
                }
            },
        };
        let step = d.event.wait_for_event(1000).and_then(|()| d.fill(&mut renderer, &mut samples, &mut bytes));
        if let Err(e) = step {
            // Unplugged, or taken over.
            shared.fail(format!("exclusive mode: {e}"));
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sixteen_and_twenty_four_bit_samples_come_back_exactly() {
        for k in [-32768i32, -1, 0, 1, 12345, 32767] {
            let x = k as f32 / 32768.0;
            assert_eq!(int(x, 16), k);
            assert_eq!(int(x, 24), k << 8);
        }
        for k in [-8_388_608i32, -1, 0, 1, 4_000_000, 8_388_607] {
            assert_eq!(int(k as f32 / 8_388_608.0, 24), k);
        }
        assert_eq!(int(1.0, 16), 32767, "full scale clips, not wraps");
    }

    #[test]
    fn formats_lay_out_little_endian() {
        let mut out = Vec::new();
        Sample::I32 { valid: 24 }.write(&[1.0 / 8_388_608.0], &mut out);
        assert_eq!(out, [0, 1, 0, 0]);
        Sample::I24.write(&[-1.0 / 8_388_608.0], &mut out);
        assert_eq!(out, [0xff, 0xff, 0xff]);
        Sample::I16.write(&[0.5], &mut out);
        assert_eq!(out, 16384i16.to_le_bytes());
    }
}
