//! One track playing: a decode thread feeding a lock-free ring buffer that
//! the cpal output callback drains.
//!
//! The output stream opens at the track's own sample rate and channel count,
//! so nothing in Tidality resamples. What the OS does with it is reported in
//! [`OutputInfo`]: macOS (cpal sets the device's nominal rate) plays it as
//! is; Windows shared mode converts to the device's mix format itself.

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

#[derive(Default)]
struct Shared {
    volume: AtomicU32,
    paused: AtomicBool,
    flush: AtomicBool,
    base_frame: AtomicU64,
    /// Where the next flush puts `base_frame`; set before raising `flush`.
    seek_frame: AtomicU64,
    played: AtomicU64,
    decoder_done: AtomicBool,
    finished: AtomicBool,
    started: AtomicBool,
    flushes: AtomicU64,
    underruns: AtomicU64,
    error: Mutex<Option<String>>,
}

enum Command {
    SeekTo(f64),
    Stop,
}

pub struct Playback {
    shared: Arc<Shared>,
    commands: mpsc::Sender<Command>,
    _stream: cpal::Stream,
    decode_thread: Option<thread::JoinHandle<()>>,
    format: StreamFormat,
    duration: Option<f64>,
    output: OutputInfo,
}

impl Playback {
    pub fn start(source: Box<dyn Source>, volume: f32) -> Result<Self, Error> {
        let format = source.format().clone();
        let duration = source.duration_secs();
        let channels = format.channels as usize;

        let host = cpal::default_host();
        let device = host
            .default_output_device()
            .ok_or_else(|| Error::Output("no output device".into()))?;
        let device_name = device
            .description()
            .map(|d| d.name().to_string())
            .unwrap_or_else(|_| "unknown device".into());
        let default = device.default_output_config().map_err(|e| Error::Output(e.to_string()))?;
        let output = OutputInfo {
            device_name,
            device_rate: default.sample_rate(),
            device_channels: default.channels(),
            device_sample_format: format!("{:?}", default.sample_format()),
            stream_rate: format.sample_rate,
            stream_channels: format.channels,
        };

        let capacity = ((format.sample_rate as f64 * RING_SECS) as usize).max(4096) * channels;
        let (mut producer, mut consumer) = rtrb::RingBuffer::<f32>::new(capacity);

        let shared = Arc::new(Shared::default());
        shared.volume.store(volume.to_bits(), Ordering::Relaxed);

        let cb = shared.clone();
        let prime_samples = ((format.sample_rate as f64 * PRIME_SECS) as usize) * channels;
        let mut priming = true;
        let mut gain = volume;
        let mut ramp_left = 0u32;
        let stream = device
            .build_output_stream(
                cpal::StreamConfig {
                    channels: format.channels,
                    sample_rate: format.sample_rate,
                    buffer_size: cpal::BufferSize::Default,
                },
                move |data: &mut [f32], _| {
                    if cb.flush.load(Ordering::Acquire) {
                        let n = consumer.slots();
                        if let Ok(chunk) = consumer.read_chunk(n) {
                            chunk.commit_all();
                        }
                        cb.base_frame.store(cb.seek_frame.load(Ordering::Relaxed), Ordering::Relaxed);
                        cb.played.store(0, Ordering::Relaxed);
                        // Waiting for the network after a seek isn't an underrun.
                        cb.started.store(false, Ordering::Relaxed);
                        // Start the new position from silence, not with a click.
                        gain = 0.0;
                        ramp_left = RAMP_FRAMES;
                        cb.flushes.fetch_add(1, Ordering::Relaxed);
                        cb.flush.store(false, Ordering::Release);
                    }
                    if priming {
                        if consumer.slots() >= prime_samples || cb.decoder_done.load(Ordering::Acquire) {
                            priming = false;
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
                    if (target - gain).abs() > f32::EPSILON && ramp_left == 0 {
                        ramp_left = RAMP_FRAMES;
                    }
                    let want = data.len() / channels * channels;
                    let avail = consumer.slots() / channels * channels;
                    let n = want.min(avail);
                    if let Ok(chunk) = consumer.read_chunk(n) {
                        let (a, b) = chunk.as_slices();
                        let mut i = 0;
                        while i < n {
                            if ramp_left > 0 {
                                gain += (target - gain) / ramp_left as f32;
                                ramp_left -= 1;
                            } else {
                                gain = target;
                            }
                            for k in i..i + channels {
                                let s = if k < a.len() { a[k] } else { b[k - a.len()] };
                                data[k] = s * gain;
                            }
                            i += channels;
                        }
                        chunk.commit_all();
                    }
                    data[n..].fill(0.0);
                    if n > 0 {
                        cb.started.store(true, Ordering::Relaxed);
                    }
                    cb.played.fetch_add((n / channels) as u64, Ordering::Relaxed);
                    if n < want {
                        if cb.decoder_done.load(Ordering::Acquire) {
                            if consumer.is_empty() {
                                cb.finished.store(true, Ordering::Release);
                            }
                        } else if cb.started.load(Ordering::Relaxed) {
                            cb.underruns.fetch_add(1, Ordering::Relaxed);
                        }
                    }
                },
                |e| eprintln!("output error: {e}"),
                None,
            )
            .map_err(|e| Error::Output(e.to_string()))?;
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
            _stream: stream,
            decode_thread: Some(decode_thread),
            format,
            duration,
            output,
        })
    }

    pub fn format(&self) -> &StreamFormat {
        &self.format
    }

    pub fn output(&self) -> &OutputInfo {
        &self.output
    }

    pub fn duration_secs(&self) -> Option<f64> {
        self.duration
    }

    /// Seconds into the track of what is being heard (to within the device buffer).
    pub fn position_secs(&self) -> f64 {
        let frames = self.shared.base_frame.load(Ordering::Relaxed)
            + self.shared.played.load(Ordering::Relaxed);
        frames as f64 / self.format.sample_rate as f64
    }

    pub fn seek_to(&self, secs: f64) {
        // Holding a seek key at the end plays out the end rather than cutting it.
        let max = self.duration.map(|d| (d - 1.0).max(0.0)).unwrap_or(f64::MAX);
        let _ = self.commands.send(Command::SeekTo(secs.clamp(0.0, max)));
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
            seek_and_flush(source.as_mut(), t, shared)?;
            pending.clear();
            offset = 0;
        }

        if offset >= pending.len() {
            pending.clear();
            offset = 0;
            if shared.decoder_done.load(Ordering::Acquire) {
                // Track ended; stay alive so a seek back can restart it.
                match rx.recv_timeout(Duration::from_millis(50)) {
                    Ok(Command::Stop) | Err(mpsc::RecvTimeoutError::Disconnected) => return Ok(()),
                    Ok(Command::SeekTo(t)) => seek_and_flush(source.as_mut(), t, shared)?,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
                continue;
            }
            if !source.decode_next(&mut pending)? {
                shared.decoder_done.store(true, Ordering::Release);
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
        }
    }
}

/// Seeks the source, then waits for the callback to empty the ring so old
/// audio can't play after new. The callback runs every few milliseconds.
fn seek_and_flush(source: &mut dyn Source, secs: f64, shared: &Shared) -> Result<(), Error> {
    let frame = source.seek(secs)?;
    shared.decoder_done.store(false, Ordering::Release);
    shared.finished.store(false, Ordering::Release);
    shared.seek_frame.store(frame, Ordering::Relaxed);
    shared.flush.store(true, Ordering::Release);
    let deadline = Instant::now() + Duration::from_secs(1);
    while shared.flush.load(Ordering::Acquire) && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(1));
    }
    Ok(())
}
