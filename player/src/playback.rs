//! One output stream playing: a decode thread feeding a lock-free ring buffer that
//! the cpal output callback drains.
//!
//! Gapless: a source handed over with [`Playback::set_next`] is decoded straight
//! after the current one into the same ring, so there is no gap between them. That
//! needs the same sample rate and channel count; anything else needs a new stream.
//!
//! The output stream opens at the track's own sample rate and channel count,
//! so nothing in Tidality resamples. What the OS does with it is reported in
//! [`OutputInfo`]: macOS (cpal sets the device's nominal rate) plays it as
//! is; Windows shared mode converts to the device's mix format itself.
//!
//! The output can move to another device while a track plays
//! ([`Playback::switch_output`]): the decode thread and the ring go on, and only the
//! stream draining the ring is opened anew, so nothing is fetched or decoded again.

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::{Duration, Instant},
};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};

use crate::{Error, source::{Source, StreamFormat}};

/// Ring buffer length.
const RING_SECS: f64 = 1.5;
/// Audio buffered before sound starts (at the start and after a seek), so a
/// network stream that is still picking up speed doesn't stutter.
const PRIME_SECS: f64 = 0.5;
/// Frames over which volume changes and post-seek starts ramp.
const RAMP_FRAMES: u32 = 256;

#[derive(Debug, Clone)]
pub struct OutputInfo {
    pub device_name: String,
    /// The device's shared-mode / default format.
    pub device_rate: u32,
    pub device_channels: u16,
    pub device_sample_format: String,
    /// What Tidality opened the stream with.
    pub stream_rate: u32,
    pub stream_channels: u16,
}

impl OutputInfo {
    /// Plain-text note on whether the OS resamples, for settings/status.
    pub fn resampling_note(&self) -> String {
        if self.device_rate == self.stream_rate {
            format!("Plays at {} Hz with no resampling.", self.stream_rate)
        } else if cfg!(target_os = "windows") {
            format!(
                "Windows resamples {} Hz to the device's {} Hz (shared mode).",
                self.stream_rate, self.device_rate
            )
        } else {
            format!("Device reported {} Hz; stream opened at {} Hz.", self.device_rate, self.stream_rate)
        }
    }
}

/// Where and how to play.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OutputPrefs {
    /// The device's name, as [`output_devices`] lists it; `None` for the system default.
    /// A device that isn't there falls back to the default.
    pub device: Option<String>,
}

/// The names of the output devices there are now.
pub fn output_devices() -> Vec<String> {
    let Ok(devices) = cpal::default_host().output_devices() else { return Vec::new() };
    devices.filter_map(|d| d.description().ok().map(|d| d.name().to_string())).collect()
}

fn device_name(device: &cpal::Device) -> String {
    device.description().map(|d| d.name().to_string()).unwrap_or_else(|_| "unknown device".into())
}

/// The device `prefs` name, or the default if it isn't there (or none is named).
fn pick_device(prefs: &OutputPrefs) -> Result<cpal::Device, Error> {
    let host = cpal::default_host();
    let chosen = prefs.device.as_deref().and_then(|name| host.output_devices().ok()?.find(|d| device_name(d) == name));
    match chosen {
        Some(d) => Ok(d),
        None => host.default_output_device().ok_or_else(|| Error::Output("no output device".into())),
    }
}

/// Whether the output should move: off a device that's gone or no longer the default,
/// or back to the chosen one when it's there again. `None` when it should stay.
pub fn wanted_device(prefs: &OutputPrefs, playing_on: &str) -> Option<String> {
    let host = cpal::default_host();
    let wanted = prefs
        .device
        .as_deref()
        .and_then(|name| host.output_devices().ok()?.map(|d| device_name(&d)).find(|d| d == name))
        .or_else(|| host.default_output_device().map(|d| device_name(&d)))?;
    (wanted != playing_on).then_some(wanted)
}

/// No track change is waiting to be heard.
const NO_BOUNDARY: u64 = u64::MAX;

pub(crate) struct Shared {
    volume: AtomicU32,
    pub(crate) paused: AtomicBool,
    flush: AtomicBool,
    /// Frame in the track at which `track_start` was heard.
    base_frame: AtomicU64,
    /// `played` when the track now heard started (0 after a flush).
    track_start: AtomicU64,
    /// `played` at which the next track starts, or `NO_BOUNDARY`. Frames since the
    /// last flush, like `played`, and counted by the decode thread as it writes.
    boundary: AtomicU64,
    /// Track changes the output has played through.
    transitions: AtomicU64,
    /// Where the next flush puts `base_frame`; set before raising `flush`.
    seek_frame: AtomicU64,
    played: AtomicU64,
    decoder_done: AtomicBool,
    finished: AtomicBool,
    started: AtomicBool,
    flushes: AtomicU64,
    underruns: AtomicU64,
    error: Mutex<Option<String>>,
    /// The output stream stopped: its device went, or (for the default device) another
    /// became the default. [`Playback::switch_output`] opens a new one.
    output_lost: AtomicBool,
    /// The source to play after the current one, until the decode thread takes it.
    next: Mutex<Option<Box<dyn Source>>>,
    /// What the decode thread switched to, for [`Playback::poll_transition`].
    switched: Mutex<Option<TrackInfo>>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            volume: AtomicU32::default(),
            paused: AtomicBool::default(),
            flush: AtomicBool::default(),
            base_frame: AtomicU64::default(),
            track_start: AtomicU64::default(),
            boundary: AtomicU64::new(NO_BOUNDARY),
            transitions: AtomicU64::default(),
            seek_frame: AtomicU64::default(),
            played: AtomicU64::default(),
            decoder_done: AtomicBool::default(),
            finished: AtomicBool::default(),
            started: AtomicBool::default(),
            flushes: AtomicU64::default(),
            underruns: AtomicU64::default(),
            error: Mutex::default(),
            output_lost: AtomicBool::default(),
            next: Mutex::default(),
            switched: Mutex::default(),
        }
    }
}

/// What the output pulls its samples from: the ring the decode thread fills, with
/// priming, pausing, seeking and volume applied. The output stream's callback calls
/// [`Renderer::render`]; it outlives a stream, to be drained by the next.
pub(crate) struct Renderer {
    consumer: rtrb::Consumer<f32>,
    shared: Arc<Shared>,
    channels: usize,
    prime_samples: usize,
    priming: bool,
    gain: f32,
    ramp_left: u32,
}

impl Renderer {
    /// Starts what comes next from silence, as after a seek: a new stream starts clean.
    fn fade_in(&mut self) {
        self.gain = 0.0;
        self.ramp_left = RAMP_FRAMES;
    }

    /// Fills `data` (interleaved, a whole number of frames) with what's to be heard next.
    pub(crate) fn render(&mut self, data: &mut [f32]) {
        let cb = &self.shared;
        let channels = self.channels;
        let consumer = &mut self.consumer;
        if cb.flush.load(Ordering::Acquire) {
            let n = consumer.slots();
            if let Ok(chunk) = consumer.read_chunk(n) {
                chunk.commit_all();
            }
            cb.base_frame.store(cb.seek_frame.load(Ordering::Relaxed), Ordering::Relaxed);
            cb.track_start.store(0, Ordering::Relaxed);
            cb.played.store(0, Ordering::Relaxed);
            // Waiting for the network after a seek isn't an underrun.
            cb.started.store(false, Ordering::Relaxed);
            // Start the new position from silence, not with a click.
            self.gain = 0.0;
            self.ramp_left = RAMP_FRAMES;
            cb.flushes.fetch_add(1, Ordering::Relaxed);
            cb.flush.store(false, Ordering::Release);
        }
        if self.priming {
            if consumer.slots() >= self.prime_samples || cb.decoder_done.load(Ordering::Acquire) {
                self.priming = false;
            } else {
                data.fill(0.0);
                return;
            }
        }
        if cb.paused.load(Ordering::Relaxed) {
            data.fill(0.0);
            return;
        }
        let target = f32::from_bits(cb.volume.load(Ordering::Relaxed));
        if (target - self.gain).abs() > f32::EPSILON && self.ramp_left == 0 {
            self.ramp_left = RAMP_FRAMES;
        }
        let want = data.len() / channels * channels;
        let avail = consumer.slots() / channels * channels;
        let n = want.min(avail);
        if let Ok(chunk) = consumer.read_chunk(n) {
            let (a, b) = chunk.as_slices();
            let mut i = 0;
            while i < n {
                if self.ramp_left > 0 {
                    self.gain += (target - self.gain) / self.ramp_left as f32;
                    self.ramp_left -= 1;
                } else {
                    self.gain = target;
                }
                for k in i..i + channels {
                    let s = if k < a.len() { a[k] } else { b[k - a.len()] };
                    data[k] = s * self.gain;
                }
                i += channels;
            }
            chunk.commit_all();
        }
        data[n..].fill(0.0);
        if n > 0 {
            cb.started.store(true, Ordering::Relaxed);
        }
        let played = cb.played.fetch_add((n / channels) as u64, Ordering::Relaxed) + (n / channels) as u64;
        let boundary = cb.boundary.load(Ordering::Acquire);
        if played >= boundary
            && cb.boundary.compare_exchange(boundary, NO_BOUNDARY, Ordering::AcqRel, Ordering::Relaxed).is_ok()
        {
            // The next track is now being heard, from its first frame.
            cb.base_frame.store(0, Ordering::Relaxed);
            cb.track_start.store(boundary, Ordering::Relaxed);
            cb.transitions.fetch_add(1, Ordering::Release);
        }
        if n < want {
            if cb.decoder_done.load(Ordering::Acquire) {
                if consumer.is_empty() {
                    cb.finished.store(true, Ordering::Release);
                }
            } else if cb.started.load(Ordering::Relaxed) {
                cb.underruns.fetch_add(1, Ordering::Relaxed);
            }
        }
    }
}

#[derive(Debug, Clone)]
struct TrackInfo {
    format: StreamFormat,
    duration: Option<f64>,
}

enum Command {
    SeekTo(f64),
    Stop,
}

pub struct Playback {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    /// The open output stream. Dropping it stops the sound.
    stream: cpal::Stream,
    renderer: Arc<Mutex<Renderer>>,
    decode_thread: Option<thread::JoinHandle<()>>,
    /// The track being heard.
    track: Mutex<TrackInfo>,
    /// Transitions taken into `track` so far.
    seen_transitions: AtomicU64,
    sample_rate: u32,
    channels: u16,
    output: OutputInfo,
}

impl Playback {
    /// Starts playing `source` where `prefs` say.
    pub fn start(source: Box<dyn Source>, volume: f32, prefs: &OutputPrefs) -> Result<Self, Error> {
        let format = source.format().clone();
        let duration = source.duration_secs();
        let channels = format.channels as usize;

        let device = pick_device(prefs)?;
        let output = output_info(&device, &format)?;

        let capacity = ((format.sample_rate as f64 * RING_SECS) as usize).max(4096) * channels;
        let (mut producer, consumer) = rtrb::RingBuffer::<f32>::new(capacity);

        let shared = Arc::new(Shared::default());
        shared.volume.store(volume.to_bits(), Ordering::Relaxed);

        let renderer = Arc::new(Mutex::new(Renderer {
            consumer,
            shared: shared.clone(),
            channels,
            prime_samples: ((format.sample_rate as f64 * PRIME_SECS) as usize) * channels,
            priming: true,
            gain: volume,
            ramp_left: 0,
        }));
        let stream = open_stream(&device, &format, &renderer, &shared)?;
        stream.play().map_err(|e| Error::Output(e.to_string()))?;

        let (tx, rx) = mpsc::channel();
        let dec = shared.clone();
        let decode_thread = thread::Builder::new()
            .name("tidality-decode".into())
            .spawn(move || {
                if let Err(e) = decode_loop(source, &mut producer, &rx, &dec, channels) {
                    *dec.error.lock().unwrap() = Some(e.to_string());
                    dec.decoder_done.store(true, Ordering::Release);
                }
            })
            .map_err(|e| Error::Output(e.to_string()))?;

        Ok(Self {
            shared,
            commands: tx,
            stream,
            renderer,
            decode_thread: Some(decode_thread),
            sample_rate: format.sample_rate,
            channels: format.channels,
            track: Mutex::new(TrackInfo { format, duration }),
            seen_transitions: AtomicU64::new(0),
            output,
        })
    }

    /// The format of the track being heard.
    pub fn format(&self) -> StreamFormat {
        self.track.lock().unwrap().format.clone()
    }

    pub fn output(&self) -> &OutputInfo {
        &self.output
    }

    /// Whether the output stream stopped because its device went away or stopped being
    /// the default, since the last call. [`switch_output`](Self::switch_output) mends it.
    pub fn output_lost(&self) -> bool {
        self.shared.output_lost.swap(false, Ordering::Relaxed)
    }

    /// Moves the sound to the device `prefs` name (or the default) at once, carrying on
    /// where it was. On failure the old stream plays on, if it still can.
    pub fn switch_output(&mut self, prefs: &OutputPrefs) -> Result<(), Error> {
        let format = StreamFormat { sample_rate: self.sample_rate, channels: self.channels, ..self.format() };
        let device = pick_device(prefs)?;
        let output = output_info(&device, &format)?;
        let stream = open_stream(&device, &format, &self.renderer, &self.shared)?;
        // The old stream stops before the new one starts: both would drain the ring.
        self.stream = stream;
        self.renderer.lock().unwrap().fade_in();
        self.stream.play().map_err(|e| Error::Output(e.to_string()))?;
        self.output = output;
        Ok(())
    }

    pub fn duration_secs(&self) -> Option<f64> {
        self.track.lock().unwrap().duration
    }

    /// Seconds into the track of what is being heard (to within the device buffer).
    pub fn position_secs(&self) -> f64 {
        let played = self.shared.played.load(Ordering::Relaxed);
        let start = self.shared.track_start.load(Ordering::Relaxed);
        let frames = self.shared.base_frame.load(Ordering::Relaxed) + played.saturating_sub(start);
        frames as f64 / self.sample_rate as f64
    }

    pub fn seek_to(&self, secs: f64) {
        // Holding a seek key at the end plays out the end rather than cutting it.
        let max = self.duration_secs().map(|d| (d - 1.0).max(0.0)).unwrap_or(f64::MAX);
        let _ = self.commands.send(Command::SeekTo(secs.clamp(0.0, max)));
    }

    /// Whether a source in `format` can follow the current one without a gap.
    pub fn can_follow(&self, format: &StreamFormat) -> bool {
        format.sample_rate == self.sample_rate && format.channels == self.channels
    }

    /// Hands over the source to play straight after the current one, replacing any
    /// handed over before. A source this stream can't play comes back.
    pub fn set_next(&self, source: Box<dyn Source>) -> Result<(), Box<dyn Source>> {
        if !self.can_follow(source.format()) {
            return Err(source);
        }
        *self.shared.next.lock().unwrap() = Some(source);
        Ok(())
    }

    /// Takes back the source handed over with [`set_next`](Self::set_next), if the decode
    /// thread hasn't started on it yet.
    pub fn take_next(&self) -> Option<Box<dyn Source>> {
        self.shared.next.lock().unwrap().take()
    }

    /// Whether the next track has started to be heard since the last call. The format,
    /// duration and position then describe it.
    pub fn poll_transition(&self) -> bool {
        let done = self.shared.transitions.load(Ordering::Acquire);
        if self.seen_transitions.load(Ordering::Relaxed) >= done {
            return false;
        }
        self.seen_transitions.fetch_add(1, Ordering::Relaxed);
        if let Some(info) = self.shared.switched.lock().unwrap().take() {
            *self.track.lock().unwrap() = info;
        }
        true
    }

    pub fn seek_by(&self, delta: f64) {
        self.seek_to(self.position_secs() + delta);
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Relaxed);
    }

    pub fn set_volume(&self, volume: f32) {
        self.shared.volume.store(volume.clamp(0.0, 1.0).to_bits(), Ordering::Relaxed);
    }

    pub fn is_finished(&self) -> bool {
        self.shared.finished.load(Ordering::Acquire)
    }

    /// Seeks the output has carried out so far.
    pub fn seeks_done(&self) -> u64 {
        self.shared.flushes.load(Ordering::Relaxed)
    }

    /// Frames played since the last seek landed.
    pub fn frames_since_seek(&self) -> u64 {
        self.shared.played.load(Ordering::Relaxed)
    }

    pub fn underruns(&self) -> u64 {
        self.shared.underruns.load(Ordering::Relaxed)
    }

    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }
}

fn output_info(device: &cpal::Device, format: &StreamFormat) -> Result<OutputInfo, Error> {
    let default = device.default_output_config().map_err(|e| Error::Output(e.to_string()))?;
    Ok(OutputInfo {
        device_name: device_name(device),
        device_rate: default.sample_rate(),
        device_channels: default.channels(),
        device_sample_format: format!("{:?}", default.sample_format()),
        stream_rate: format.sample_rate,
        stream_channels: format.channels,
    })
}

/// A stream on `device` draining `renderer`, not yet started. Windows converts the
/// track's format to the device's mix format itself (shared mode).
fn open_stream(
    device: &cpal::Device,
    format: &StreamFormat,
    renderer: &Arc<Mutex<Renderer>>,
    shared: &Arc<Shared>,
) -> Result<cpal::Stream, Error> {
    let renderer = renderer.clone();
    let lost = shared.clone();
    device
        .build_output_stream(
            cpal::StreamConfig {
                channels: format.channels,
                sample_rate: format.sample_rate,
                buffer_size: cpal::BufferSize::Default,
            },
            // Only `switch_output` takes the lock otherwise, between two streams: never
            // wait for it here, on the device's thread.
            move |data: &mut [f32], _| match renderer.try_lock() {
                Ok(mut r) => r.render(data),
                Err(_) => data.fill(0.0),
            },
            move |e| {
                tracing::warn!("output stream: {e}");
                if matches!(e.kind(), cpal::ErrorKind::DeviceNotAvailable | cpal::ErrorKind::StreamInvalidated) {
                    lost.output_lost.store(true, Ordering::Relaxed);
                }
            },
            None,
        )
        .map_err(|e| Error::Output(e.to_string()))
}

impl Drop for Playback {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Stop);
        if let Some(t) = self.decode_thread.take() {
            let _ = t.join();
        }
    }
}

fn decode_loop(
    mut source: Box<dyn Source>,
    producer: &mut rtrb::Producer<f32>,
    rx: &mpsc::Receiver<Command>,
    shared: &Shared,
    channels: usize,
) -> Result<(), Error> {
    let mut pending: Vec<f32> = Vec::with_capacity(16 * 1024);
    let mut offset = 0usize;
    // Frames written since the last flush, in the callback's `played` terms.
    let mut written = 0u64;
    // The track still being heard after switching to the next, kept until the output
    // reaches the boundary, so a seek in its last moments can go back to it.
    let mut previous: Option<Box<dyn Source>> = None;
    loop {
        // Collapse a burst of seeks into the last one.
        let mut seek = None;
        for cmd in rx.try_iter() {
            match cmd {
                Command::Stop => return Ok(()),
                Command::SeekTo(t) => seek = Some(t),
            }
        }
        if let Some(t) = seek {
            if let Some(prev) = previous.take() {
                let boundary = shared.boundary.load(Ordering::Acquire);
                if boundary != NO_BOUNDARY
                    && shared
                        .boundary
                        .compare_exchange(boundary, NO_BOUNDARY, Ordering::AcqRel, Ordering::Relaxed)
                        .is_ok()
                {
                    // The seek is in the track still being heard: undo the switch.
                    let mut next = std::mem::replace(&mut source, prev);
                    *shared.switched.lock().unwrap() = None;
                    if next.seek(0.0).is_ok() {
                        let mut slot = shared.next.lock().unwrap();
                        if slot.is_none() {
                            *slot = Some(next);
                        }
                    }
                }
            }
            seek_and_flush(source.as_mut(), t, shared)?;
            pending.clear();
            offset = 0;
            written = 0;
        }
        if previous.is_some() && shared.boundary.load(Ordering::Acquire) == NO_BOUNDARY {
            previous = None;
        }

        if offset >= pending.len() {
            pending.clear();
            offset = 0;
            if shared.decoder_done.load(Ordering::Acquire) {
                // A next track handed over late, while the end still plays.
                if !shared.finished.load(Ordering::Acquire)
                    && let Some(next) = shared.next.lock().unwrap().take()
                {
                    shared.decoder_done.store(false, Ordering::Release);
                    switch_to(next, &mut source, &mut previous, written, shared);
                    continue;
                }
                // Track ended; stay alive so a seek back can restart it.
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Ok(Command::SeekTo(t)) => {
                        seek_and_flush(source.as_mut(), t, shared)?;
                        written = 0;
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                continue;
            }
            if !source.decode_next(&mut pending)? {
                if shared.boundary.load(Ordering::Acquire) != NO_BOUNDARY {
                    // A very short track: the last change hasn't been heard yet.
                    thread::sleep(Duration::from_millis(5));
                    continue;
                }
                match shared.next.lock().unwrap().take() {
                    Some(next) => switch_to(next, &mut source, &mut previous, written, shared),
                    None => shared.decoder_done.store(true, Ordering::Release),
                }
            }
            continue;
        }

        let free = producer.slots() / channels * channels;
        let n = free.min(pending.len() - offset);
        if n == 0 {
            // Ring full: the device is ahead of us. Wait a little, but stay
            // responsive to seeks.
            thread::sleep(Duration::from_millis(5));
            continue;
        }
        if let Ok(mut chunk) = producer.write_chunk(n) {
            let (a, b) = chunk.as_mut_slices();
            let src = &pending[offset..offset + n];
            a.copy_from_slice(&src[..a.len()]);
            b.copy_from_slice(&src[a.len()..]);
            chunk.commit_all();
            offset += n;
            written += (n / channels) as u64;
        }
    }
}

/// Starts decoding `next` where the current source ended, `written` frames in.
fn switch_to(
    next: Box<dyn Source>,
    source: &mut Box<dyn Source>,
    previous: &mut Option<Box<dyn Source>>,
    written: u64,
    shared: &Shared,
) {
    *shared.switched.lock().unwrap() =
        Some(TrackInfo { format: next.format().clone(), duration: next.duration_secs() });
    *previous = Some(std::mem::replace(source, next));
    shared.boundary.store(written, Ordering::Release);
}

/// Seeks the source, then waits for the callback to empty the ring so old
/// audio can't play after new. The callback runs every few milliseconds.
fn seek_and_flush(source: &mut dyn Source, secs: f64, shared: &Shared) -> Result<(), Error> {
    let frame = source.seek(secs)?;
    shared.decoder_done.store(false, Ordering::Release);
    shared.finished.store(false, Ordering::Release);
    shared.boundary.store(NO_BOUNDARY, Ordering::Release);
    shared.seek_frame.store(frame, Ordering::Relaxed);
    shared.flush.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(1);
    while shared.flush.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
