//! LOW/HIGH/LOSSLESS: one file over HTTP with range requests, decoded by
//! Symphonia's own demuxer (FLAC, or MP4 for AAC).

use std::io::{Read, Seek, SeekFrom};
use std::sync::Mutex;

use stream_download::{Settings, StreamDownload, http::HttpStream, storage::memory::MemoryStorageProvider};
use symphonia::core::{
    audio::Channels,
    codecs::audio::{AudioDecoder, AudioDecoderOptions},
    codecs::CodecParameters,
    formats::{FormatOptions, FormatReader, SeekMode, SeekTo, TrackType, probe::Hint},
    io::{MediaSource, MediaSourceStream, MediaSourceStreamOptions},
    meta::MetadataOptions,
    units::Time,
};

use crate::{
    Error,
    manifest::DirectManifest,
    source::{Source, StreamFormat, apply_skip},
};

type Download = StreamDownload<MemoryStorageProvider>;

/// Symphonia wants `Sync`; the download reader is only `Send`.
struct HttpMediaSource {
    inner: Mutex<Download>,
    len: Option<u64>,
    /// Set while at or past the end, where reads give nothing. stream-download isn't asked
    /// to go there: it treats the end as a place not yet downloaded and waits until the
    /// download reaches it. Symphonia's FLAC seek starts with a look at the length that
    /// way, so every seek before the download finished took seconds.
    past_end: Option<u64>,
}

impl Read for HttpMediaSource {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if self.past_end.is_some() {
            return Ok(0);
        }
        self.inner.get_mut().unwrap().read(buf)
    }
}

impl Seek for HttpMediaSource {
    fn seek(&mut self, pos: SeekFrom) -> std::io::Result<u64> {
        let inner = self.inner.get_mut().unwrap();
        let Some(len) = self.len else { return inner.seek(pos) };
        let target = match pos {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(delta) => len.checked_add_signed(delta),
            SeekFrom::Current(delta) => match self.past_end {
                Some(at) => at.checked_add_signed(delta),
                None => inner.stream_position()?.checked_add_signed(delta),
            },
        };
        let Some(target) = target else {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "seek before the start"));
        };
        if target >= len {
            self.past_end = Some(target);
            return Ok(target);
        }
        self.past_end = None;
        inner.seek(SeekFrom::Start(target))
    }
}

impl MediaSource for HttpMediaSource {
    fn is_seekable(&self) -> bool {
        self.len.is_some()
    }
    fn byte_len(&self) -> Option<u64> {
        self.len
    }
}

pub struct DirectSource {
    reader: Box<dyn FormatReader>,
    decoder: Box<dyn AudioDecoder>,
    track_id: u32,
    format: StreamFormat,
    duration: Option<f64>,
    skip: u64,
    scratch: Vec<f32>,
}

impl DirectSource {
    /// Starts the download and probes the container. Must run inside tokio.
    pub async fn open(manifest: &DirectManifest, http: reqwest::Client) -> Result<Self, Error> {
        if !manifest.encryption.is_empty() && !manifest.encryption.eq_ignore_ascii_case("NONE") {
            return Err(Error::Unsupported(format!("stream is encrypted ({})", manifest.encryption)));
        }
        let url: reqwest::Url = manifest.urls[0]
            .parse()
            .map_err(|e| Error::Network(format!("bad URL: {e}")))?;
        let stream = HttpStream::new(http, url)
            .await
            .map_err(|e| Error::Network(e.to_string()))?;
        let download = Download::from_stream(stream, MemoryStorageProvider, Settings::default())
            .await
            .map_err(|e| Error::Network(e.to_string()))?;
        let len = download.content_length();

        let mut hint = Hint::new();
        let codecs = manifest.codecs.to_ascii_lowercase();
        let ext = if codecs.contains("flac") || manifest.mime_type.contains("flac") {
            "flac"
        } else {
            "m4a"
        };
        hint.with_extension(ext);

        // Probing reads from the network; keep it off the async workers.
        tokio::task::spawn_blocking(move || {
            let mss = MediaSourceStream::new(
                Box::new(HttpMediaSource { inner: Mutex::new(download), len, past_end: None }),
                MediaSourceStreamOptions::default(),
            );
            Self::from_stream(mss, &hint)
        })
        .await
        .map_err(|e| Error::Network(e.to_string()))?
    }

    /// A local file, for tests that need real recordings.
    #[cfg(test)]
    pub(crate) fn open_file(path: &std::path::Path) -> Result<Self, Error> {
        let file = std::fs::File::open(path).map_err(|e| Error::Network(e.to_string()))?;
        let mss = MediaSourceStream::new(Box::new(file), MediaSourceStreamOptions::default());
        let mut hint = Hint::new();
        if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(ext);
        }
        Self::from_stream(mss, &hint)
    }

    fn from_stream(mss: MediaSourceStream<'static>, hint: &Hint) -> Result<Self, Error> {
        let reader = symphonia::default::get_probe().probe(
            hint,
            mss,
            FormatOptions::default(),
            MetadataOptions::default(),
        )?;
        let track = reader
            .default_track(TrackType::Audio)
            .ok_or_else(|| Error::Unsupported("no audio track".into()))?;
        let Some(CodecParameters::Audio(params)) = &track.codec_params else {
            return Err(Error::Unsupported("audio track has no codec parameters".into()));
        };
        let decoder = symphonia::default::get_codecs()
            .make_audio_decoder(params, &AudioDecoderOptions::default())?;
        let params = decoder.codec_params().clone();
        let codec = symphonia::default::get_codecs()
            .get_audio_decoder(params.codec)
            .map(|d| d.codec.info.short_name.to_ascii_uppercase())
            .unwrap_or_else(|| "?".into());
        let format = StreamFormat {
            codec,
            sample_rate: params.sample_rate.unwrap_or(44_100),
            channels: params.channels.as_ref().map(Channels::count).unwrap_or(2) as u16,
            bits_per_sample: params.bits_per_sample,
        };
        let duration = match (track.time_base, track.duration) {
            (Some(tb), Some(d)) => tb.calc_duration(d).map(|t| t.as_secs_f64()),
            _ => None,
        }
        .or_else(|| track.num_frames.map(|n| n as f64 / format.sample_rate as f64));
        let track_id = track.id;
        Ok(Self { reader, decoder, track_id, format, duration, skip: 0, scratch: Vec::new() })
    }
}

impl Source for DirectSource {
    fn format(&self) -> &StreamFormat {
        &self.format
    }

    fn duration_secs(&self) -> Option<f64> {
        self.duration
    }

    fn decode_next(&mut self, out: &mut Vec<f32>) -> Result<bool, Error> {
        loop {
            let Some(packet) = self.reader.next_packet()? else {
                return Ok(false);
            };
            if packet.track_id != self.track_id {
                continue;
            }
            let decoded = match self.decoder.decode(&packet) {
                Ok(d) => d,
                Err(symphonia::core::errors::Error::DecodeError(_)) => continue,
                Err(e) => return Err(e.into()),
            };
            self.scratch.clear();
            decoded.copy_to_vec_interleaved::<f32>(&mut self.scratch);
            apply_skip(&self.scratch, self.format.channels as usize, &mut self.skip, out);
            return Ok(true);
        }
    }

    fn seek(&mut self, secs: f64) -> Result<u64, Error> {
        let secs = secs.clamp(0.0, self.duration.unwrap_or(f64::MAX));
        let time = Time::try_from_secs_f64(secs).unwrap_or_default();
        let seeked = self.reader.seek(
            SeekMode::Accurate,
            SeekTo::Time { time, track_id: Some(self.track_id) },
        )?;
        self.decoder.reset();
        let required = seeked.required_ts.get().max(0) as u64;
        let actual = seeked.actual_ts.get().max(0) as u64;
        self.skip = required.saturating_sub(actual);
        Ok(required)
    }
}
