//! DASH (every tier under a PKCE login): segments → fMP4 remux → Symphonia's FLAC or
//! AAC decoder.

use std::collections::HashMap;

use bytes::Bytes;
use symphonia::core::{
    audio::Channels,
    codecs::audio::{
        AudioCodecParameters, AudioDecoder, AudioDecoderOptions,
        well_known::{CODEC_ID_AAC, CODEC_ID_FLAC},
    },
    packet::PacketRef,
    units::{Duration, Timestamp},
};
use tokio::{runtime::Handle, task::JoinHandle};

use crate::{
    Error,
    fmp4::{self, Frame, InitCodec, InitInfo},
    manifest::DashManifest,
    source::{Source, StreamFormat, apply_skip},
};

/// Segments fetched ahead of the one playing.
const PREFETCH: usize = 2;

pub struct DashSource {
    manifest: DashManifest,
    init: InitInfo,
    decoder: Box<dyn AudioDecoder>,
    format: StreamFormat,
    rt: Handle,
    http: reqwest::Client,
    inflight: HashMap<usize, JoinHandle<Result<Bytes, Error>>>,
    /// Segment being decoded: index, bytes, frames, next frame.
    current: Option<(usize, Bytes, Vec<Frame>, usize)>,
    next_segment: usize,
    skip: u64,
    /// After a seek: the frame wanted, resolved against the next segment's real start.
    seek_target: Option<u64>,
    scratch: Vec<f32>,
    pub stats: DashStats,
}

#[derive(Debug, Default, Clone)]
pub struct DashStats {
    pub segments_fetched: usize,
    pub bytes_fetched: u64,
    /// Times the decoder had to wait for a segment that wasn't there yet.
    pub waits: usize,
    pub wait_ms_total: u128,
}

async fn fetch(http: reqwest::Client, url: String) -> Result<Bytes, Error> {
    let mut last = None;
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(std::time::Duration::from_millis(500 * attempt)).await;
        }
        match http.get(&url).send().await.and_then(|r| r.error_for_status()) {
            Ok(r) => match r.bytes().await {
                Ok(b) => return Ok(b),
                Err(e) => last = Some(e),
            },
            Err(e) => last = Some(e),
        }
    }
    Err(Error::Network(last.map(|e| e.to_string()).unwrap_or_default()))
}

impl DashSource {
    pub async fn open(manifest: DashManifest, http: reqwest::Client) -> Result<Self, Error> {
        if !manifest.content_protection.is_empty() {
            return Err(Error::Unsupported(format!(
                "DASH stream is encrypted ({})",
                manifest.content_protection.join(", ")
            )));
        }
        let codecs = manifest.codecs.to_ascii_lowercase();
        if codecs != "flac" && !codecs.starts_with("mp4a") {
            return Err(Error::Unsupported(format!("DASH codec {:?}", manifest.codecs)));
        }
        let init_bytes = fetch(http.clone(), manifest.init_url.clone()).await?;
        let init = fmp4::parse_init(&init_bytes)?;

        let mut params = AudioCodecParameters::new();
        let (name, bits) = match &init.codec {
            InitCodec::Flac { streaminfo, bits_per_sample } => {
                params.for_codec(CODEC_ID_FLAC).with_extra_data(streaminfo.clone());
                ("FLAC", Some(u32::from(*bits_per_sample)))
            }
            InitCodec::Aac { config } => {
                params.for_codec(CODEC_ID_AAC).with_extra_data(config.clone());
                ("AAC", None)
            }
        };
        params.with_sample_rate(init.sample_rate);
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(&params, &AudioDecoderOptions::default())
            .map_err(|e| match e {
                // Such as HE-AAC (LOW), which Symphonia's AAC-LC decoder refuses.
                symphonia::core::errors::Error::Unsupported(what) => {
                    Error::Unsupported(format!("{} ({what})", manifest.codecs))
                }
                e => e.into(),
            })?;
        let decoded = decoder.codec_params();
        let format = StreamFormat {
            codec: name.into(),
            sample_rate: decoded.sample_rate.unwrap_or(init.sample_rate),
            channels: decoded.channels.as_ref().map(Channels::count).unwrap_or(init.channels as usize) as u16,
            bits_per_sample: bits,
        };
        let mut s = Self {
            manifest,
            init,
            decoder,
            format,
            rt: Handle::current(),
            http,
            inflight: HashMap::new(),
            current: None,
            next_segment: 0,
            skip: 0,
            seek_target: None,
            scratch: Vec::new(),
            stats: DashStats::default(),
        };
        s.stats.bytes_fetched += init_bytes.len() as u64;
        s.prefetch_from(0);
        Ok(s)
    }

    pub fn init_info(&self) -> &InitInfo {
        &self.init
    }

    pub fn manifest(&self) -> &DashManifest {
        &self.manifest
    }

    fn prefetch_from(&mut self, first: usize) {
        let last = (first + PREFETCH).min(self.manifest.segments.len().saturating_sub(1));
        // Drop downloads that a seek made useless.
        self.inflight.retain(|i, h| {
            let keep = *i >= first && *i <= last;
            if !keep {
                h.abort();
            }
            keep
        });
        for i in first..=last {
            if i < self.manifest.segments.len() && !self.inflight.contains_key(&i) {
                let url = self.manifest.segment_url(&self.manifest.segments[i]);
                let task = self.rt.spawn(fetch(self.http.clone(), url));
                self.inflight.insert(i, task);
            }
        }
    }

    fn take_segment(&mut self, index: usize) -> Result<Bytes, Error> {
        if !self.inflight.contains_key(&index) {
            self.prefetch_from(index);
        }
        let task = self.inflight.remove(&index).expect("prefetch_from spawns it");
        let started = std::time::Instant::now();
        let was_ready = task.is_finished();
        let bytes = self
            .rt
            .block_on(task)
            .map_err(|e| Error::Network(format!("segment task: {e}")))??;
        if !was_ready {
            self.stats.waits += 1;
            self.stats.wait_ms_total += started.elapsed().as_millis();
        }
        self.stats.segments_fetched += 1;
        self.stats.bytes_fetched += bytes.len() as u64;
        self.prefetch_from(index + 1);
        Ok(bytes)
    }
}

impl Source for DashSource {
    fn format(&self) -> &StreamFormat {
        &self.format
    }

    fn duration_secs(&self) -> Option<f64> {
        if self.init.total_samples > 0 && self.init.sample_rate > 0 {
            Some(self.init.total_samples as f64 / self.init.sample_rate as f64)
        } else {
            Some(self.manifest.duration_secs())
        }
    }

    fn decode_next(&mut self, out: &mut Vec<f32>) -> Result<bool, Error> {
        loop {
            if let Some((_, bytes, frames, next)) = &mut self.current {
                if let Some(f) = frames.get(*next).copied() {
                    *next += 1;
                    let packet = PacketRef::new(
                        self.init.track_id,
                        Timestamp::new(f.time as i64),
                        Duration::new(f.duration as u64),
                        &bytes[f.offset..f.offset + f.size],
                    );
                    let decoded = match self.decoder.decode_ref(&packet) {
                        Ok(d) => d,
                        // A damaged frame costs one frame of silence, not the track.
                        Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
                        Err(e) => return Err(e.into()),
                    };
                    self.scratch.clear();
                    decoded.copy_to_vec_interleaved::<f32>(&mut self.scratch);
                    apply_skip(&self.scratch, self.format.channels as usize, &mut self.skip, out);
                    return Ok(true);
                }
                self.current = None;
            }
            if self.next_segment >= self.manifest.segments.len() {
                return Ok(false);
            }
            let index = self.next_segment;
            self.next_segment += 1;
            let bytes = self.take_segment(index)?;
            let frames = fmp4::parse_segment(&bytes, &self.init)?;
            if let Some(target) = self.seek_target.take() {
                let start = frames[0].time * self.format.sample_rate as u64 / self.init.timescale as u64;
                self.skip = target.saturating_sub(start);
            }
            self.current = Some((index, bytes, frames, 0));
        }
    }

    fn seek(&mut self, secs: f64) -> Result<u64, Error> {
        let secs = secs.clamp(0.0, self.duration_secs().unwrap_or(f64::MAX));
        let index = self.manifest.segment_index_at(secs);
        let target = (secs * self.format.sample_rate as f64) as u64;
        self.current = None;
        self.next_segment = index;
        self.skip = 0;
        self.seek_target = Some(target);
        self.decoder.reset();
        self.prefetch_from(index);
        Ok(target)
    }
}

impl Drop for DashSource {
    fn drop(&mut self) {
        for (_, h) in self.inflight.drain() {
            h.abort();
        }
    }
}
