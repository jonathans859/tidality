//! Just enough ISO-BMFF to pull FLAC or AAC out of fragmented MP4 (CMAF) segments.
//!
//! The init segment gives the decoder configuration (FLAC STREAMINFO from `dfLa`, or
//! the AAC AudioSpecificConfig from `esds`) and the media timescale; each media segment
//! is one or more `moof` + `mdat` pairs, and every sample in them is one complete FLAC
//! frame or AAC access unit. Those go straight to Symphonia's decoders, so this is a
//! remux, not a decoder.

use crate::Error;

fn err(msg: impl Into<String>) -> Error {
    Error::Container(msg.into())
}

struct BoxRef<'a> {
    kind: [u8; 4],
    /// Payload, after the size/type header.
    body: &'a [u8],
    /// Offset of the box start within the buffer it was read from.
    start: usize,
}

/// Iterates the boxes in `data`, reporting each box's offset from `base`.
fn boxes(data: &[u8], base: usize) -> impl Iterator<Item = Result<BoxRef<'_>, Error>> {
    let mut pos = 0usize;
    std::iter::from_fn(move || {
        if pos + 8 > data.len() {
            return None;
        }
        let size32 = u32::from_be_bytes(data[pos..pos + 4].try_into().unwrap()) as u64;
        let kind: [u8; 4] = data[pos + 4..pos + 8].try_into().unwrap();
        let (header, size) = match size32 {
            0 => (8, (data.len() - pos) as u64),
            1 => {
                if pos + 16 > data.len() {
                    return Some(Err(err("truncated large box header")));
                }
                (16, u64::from_be_bytes(data[pos + 8..pos + 16].try_into().unwrap()))
            }
            n => (8, n),
        };
        let end = pos as u64 + size;
        if size < header as u64 || end > data.len() as u64 {
            pos = data.len();
            return Some(Err(err(format!(
                "box {} overruns its buffer",
                String::from_utf8_lossy(&kind)
            ))));
        }
        let b = BoxRef { kind, body: &data[pos + header..end as usize], start: base + pos };
        pos = end as usize;
        Some(Ok(b))
    })
}

fn find<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<Option<BoxRef<'a>>, Error> {
    for b in boxes(data, 0) {
        let b = b?;
        if &b.kind == kind {
            return Ok(Some(b));
        }
    }
    Ok(None)
}

fn need<'a>(data: &'a [u8], kind: &[u8; 4]) -> Result<BoxRef<'a>, Error> {
    find(data, kind)?.ok_or_else(|| err(format!("missing {} box", String::from_utf8_lossy(kind))))
}

fn be_u32(d: &[u8], at: usize) -> Result<u32, Error> {
    d.get(at..at + 4)
        .map(|b| u32::from_be_bytes(b.try_into().unwrap()))
        .ok_or_else(|| err("truncated box"))
}

fn be_u64(d: &[u8], at: usize) -> Result<u64, Error> {
    d.get(at..at + 8)
        .map(|b| u64::from_be_bytes(b.try_into().unwrap()))
        .ok_or_else(|| err("truncated box"))
}

/// The codec in the init segment, with what its decoder needs.
#[derive(Debug, Clone)]
pub enum InitCodec {
    Flac {
        /// The 34-byte STREAMINFO block body (Symphonia's `extra_data`).
        streaminfo: Box<[u8]>,
        bits_per_sample: u8,
    },
    Aac {
        /// The AudioSpecificConfig (Symphonia's `extra_data`).
        config: Box<[u8]>,
    },
}

/// What the init segment tells us.
#[derive(Debug, Clone)]
pub struct InitInfo {
    pub track_id: u32,
    pub timescale: u32,
    pub codec: InitCodec,
    pub sample_rate: u32,
    pub channels: u8,
    /// 0 when the init segment doesn't say (AAC); the manifest has the duration then.
    pub total_samples: u64,
    pub default_sample_duration: u32,
    pub default_sample_size: u32,
}

pub fn parse_init(data: &[u8]) -> Result<InitInfo, Error> {
    let moov = need(data, b"moov")?;
    let trak = need(moov.body, b"trak")?;
    let tkhd = need(trak.body, b"tkhd")?;
    let version = tkhd.body.first().copied().unwrap_or(0);
    let track_id = be_u32(tkhd.body, if version == 1 { 20 } else { 12 })?;

    let mdia = need(trak.body, b"mdia")?;
    let mdhd = need(mdia.body, b"mdhd")?;
    let version = mdhd.body.first().copied().unwrap_or(0);
    let timescale = be_u32(mdhd.body, if version == 1 { 20 } else { 12 })?;

    let stbl = need(need(need(mdia.body, b"minf")?.body, b"stbl")?.body, b"stsd")?;
    // stsd: full box header (4) + entry count (4), then the sample entries.
    let entries = stbl.body.get(8..).ok_or_else(|| err("truncated stsd"))?;
    let (codec, sample_rate, channels, total_samples) = if let Some(flac) = find(entries, b"fLaC")? {
        flac_entry(&flac)?
    } else if let Some(mp4a) = find(entries, b"mp4a")? {
        aac_entry(&mp4a)?
    } else {
        let kinds: Vec<String> = boxes(entries, 0)
            .flatten()
            .map(|b| String::from_utf8_lossy(&b.kind).into_owned())
            .collect();
        return Err(Error::Unsupported(format!("sample entry is neither FLAC nor AAC (found {kinds:?})")));
    };

    let (mut default_sample_duration, mut default_sample_size) = (0, 0);
    if let Some(mvex) = find(moov.body, b"mvex")?
        && let Some(trex) = find(mvex.body, b"trex")?
    {
        // version/flags, track_id, sample_description_index, duration, size, flags
        default_sample_duration = be_u32(trex.body, 12)?;
        default_sample_size = be_u32(trex.body, 16)?;
    }

    Ok(InitInfo {
        track_id,
        timescale,
        codec,
        sample_rate,
        channels,
        total_samples,
        default_sample_duration,
        default_sample_size,
    })
}

/// AudioSampleEntry fields take 28 bytes before its child boxes.
const AUDIO_SAMPLE_ENTRY: usize = 28;

fn flac_entry(flac: &BoxRef<'_>) -> Result<(InitCodec, u32, u8, u64), Error> {
    let children = flac.body.get(AUDIO_SAMPLE_ENTRY..).ok_or_else(|| err("truncated fLaC entry"))?;
    let dfla = need(children, b"dfLa")?;
    // dfLa: full box header (4), then FLAC metadata blocks; STREAMINFO first.
    let blocks = dfla.body.get(4..).ok_or_else(|| err("truncated dfLa"))?;
    let header = blocks.get(..4).ok_or_else(|| err("truncated dfLa block"))?;
    if header[0] & 0x7f != 0 {
        return Err(err("first dfLa block is not STREAMINFO"));
    }
    let len = u32::from_be_bytes([0, header[1], header[2], header[3]]) as usize;
    let si = blocks.get(4..4 + len).ok_or_else(|| err("truncated STREAMINFO"))?;
    if len < 34 {
        return Err(err("STREAMINFO too short"));
    }
    // STREAMINFO: rate (20 bits), channels-1 (3), bps-1 (5), total samples (36).
    let packed = u64::from_be_bytes(si[10..18].try_into().unwrap());
    let sample_rate = (packed >> 44) as u32;
    let channels = ((packed >> 41) & 0x7) as u8 + 1;
    let bits_per_sample = ((packed >> 36) & 0x1f) as u8 + 1;
    let total_samples = packed & 0xf_ffff_ffff;
    Ok((InitCodec::Flac { streaminfo: si[..34].into(), bits_per_sample }, sample_rate, channels, total_samples))
}

fn aac_entry(mp4a: &BoxRef<'_>) -> Result<(InitCodec, u32, u8, u64), Error> {
    let body = mp4a.body;
    // AudioSampleEntry: reserved (6), data reference index (2), reserved (8),
    // channel count (2), sample size (2), pre-defined and reserved (4), rate (16.16).
    let channels = body
        .get(16..18)
        .map(|b| u16::from_be_bytes([b[0], b[1]]))
        .ok_or_else(|| err("truncated mp4a"))?;
    let rate = be_u32(body, 24)? >> 16;
    let children = body.get(AUDIO_SAMPLE_ENTRY..).ok_or_else(|| err("truncated mp4a entry"))?;
    let esds = need(children, b"esds")?;
    // esds: full box header (4), then the ES descriptor.
    let descriptors = esds.body.get(4..).ok_or_else(|| err("truncated esds"))?;
    let config = decoder_specific_info(descriptors)?.ok_or_else(|| err("esds has no AudioSpecificConfig"))?;
    Ok((InitCodec::Aac { config: config.into() }, rate, channels.min(255) as u8, 0))
}

/// One MPEG-4 descriptor, and what follows it.
struct Descriptor<'a> {
    tag: u8,
    body: &'a [u8],
    rest: &'a [u8],
}

/// Reads a descriptor. The length comes in 7-bit groups, at most four.
fn descriptor(data: &[u8]) -> Result<Option<Descriptor<'_>>, Error> {
    let Some(&tag) = data.first() else { return Ok(None) };
    let mut len = 0usize;
    let mut at = 1;
    loop {
        let b = *data.get(at).ok_or_else(|| err("truncated descriptor"))?;
        at += 1;
        len = (len << 7) | (b & 0x7f) as usize;
        if b & 0x80 == 0 || at > 4 {
            break;
        }
    }
    let body = data.get(at..at + len).ok_or_else(|| err("descriptor overruns esds"))?;
    Ok(Some(Descriptor { tag, body, rest: &data[at + len..] }))
}

/// Finds the DecoderSpecificInfo (tag 5) inside the ES_Descriptor (3) and its
/// DecoderConfigDescriptor (4).
fn decoder_specific_info(mut data: &[u8]) -> Result<Option<&[u8]>, Error> {
    while let Some(Descriptor { tag, body, rest }) = descriptor(data)? {
        let inner = match tag {
            0x03 => {
                // ES_ID (2), flags (1), then the optional fields the flags announce.
                let flags = *body.get(2).ok_or_else(|| err("truncated ES descriptor"))?;
                let mut at = 3;
                if flags & 0x80 != 0 {
                    at += 2;
                }
                if flags & 0x40 != 0 {
                    at += 1 + *body.get(at).ok_or_else(|| err("truncated ES descriptor"))? as usize;
                }
                if flags & 0x20 != 0 {
                    at += 2;
                }
                body.get(at..)
            }
            // Object type (1), stream type (1), buffer size (3), max and average bitrate (8).
            0x04 => body.get(13..),
            0x05 => return Ok(Some(body)),
            _ => None,
        };
        if let Some(found) = decoder_specific_info(inner.unwrap_or_default())? {
            return Ok(Some(found));
        }
        data = rest;
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An esds body as ffmpeg writes it for AAC-LC 44.1 kHz stereo.
    #[test]
    fn finds_the_audio_specific_config() {
        let esds: &[u8] = &[
            0x03, 0x19, 0x00, 0x01, 0x00, // ES_Descriptor, ES_ID 1, no flags
            0x04, 0x11, 0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x04, 0xe2, 0x00, 0x00, 0x04, 0xe2, 0x00,
            0x05, 0x02, 0x12, 0x10, // DecoderSpecificInfo: AAC-LC, 44.1 kHz, 2 channels
            0x06, 0x01, 0x02, // SLConfigDescriptor
        ];
        assert_eq!(decoder_specific_info(esds).unwrap(), Some(&[0x12u8, 0x10][..]));
    }

    #[test]
    fn reads_long_descriptor_lengths() {
        // The same, with lengths in the padded four-byte form some muxers use.
        let esds: &[u8] = &[
            0x03, 0x80, 0x80, 0x80, 0x22, 0x00, 0x01, 0x00, //
            0x04, 0x80, 0x80, 0x80, 0x14, 0x40, 0x15, 0x00, 0x00, 0x00, 0x00, 0x04, 0xe2, 0x00, 0x00, 0x04,
            0xe2, 0x00, //
            0x05, 0x80, 0x80, 0x80, 0x02, 0x12, 0x10, //
            0x06, 0x80, 0x80, 0x80, 0x01, 0x02,
        ];
        assert_eq!(decoder_specific_info(esds).unwrap(), Some(&[0x12u8, 0x10][..]));
    }
}

/// One FLAC frame inside a media segment.
#[derive(Debug, Clone, Copy)]
pub struct Frame {
    /// Byte range inside the segment buffer.
    pub offset: usize,
    pub size: usize,
    /// Decode time in media timescale units.
    pub time: u64,
    pub duration: u32,
}

/// Lists the frames in one media segment (any number of moof+mdat pairs).
pub fn parse_segment(data: &[u8], init: &InitInfo) -> Result<Vec<Frame>, Error> {
    let mut frames = Vec::new();
    for b in boxes(data, 0) {
        let b = b?;
        if &b.kind != b"moof" {
            continue;
        }
        let moof_start = b.start;
        for t in boxes(b.body, 0) {
            let t = t?;
            if &t.kind != b"traf" {
                continue;
            }
            let tfhd = need(t.body, b"tfhd")?;
            let flags = be_u32(tfhd.body, 0)? & 0xff_ffff;
            let mut at = 8; // after version/flags + track_id
            let mut base = moof_start as u64;
            if flags & 0x01 != 0 {
                base = be_u64(tfhd.body, at)?;
                at += 8;
            }
            if flags & 0x02 != 0 {
                at += 4;
            }
            let mut def_dur = init.default_sample_duration;
            let mut def_size = init.default_sample_size;
            if flags & 0x08 != 0 {
                def_dur = be_u32(tfhd.body, at)?;
                at += 4;
            }
            if flags & 0x10 != 0 {
                def_size = be_u32(tfhd.body, at)?;
            }

            let mut time = match find(t.body, b"tfdt")? {
                Some(tfdt) if tfdt.body.first() == Some(&1) => be_u64(tfdt.body, 4)?,
                Some(tfdt) => be_u32(tfdt.body, 4)? as u64,
                None => frames.last().map(|f: &Frame| f.time + f.duration as u64).unwrap_or(0),
            };

            for r in boxes(t.body, 0) {
                let r = r?;
                if &r.kind != b"trun" {
                    continue;
                }
                let tr_flags = be_u32(r.body, 0)? & 0xff_ffff;
                let count = be_u32(r.body, 4)? as usize;
                let mut at = 8;
                let mut offset = base;
                if tr_flags & 0x01 != 0 {
                    offset = (base as i64 + be_u32(r.body, at)? as i32 as i64) as u64;
                    at += 4;
                }
                if tr_flags & 0x04 != 0 {
                    at += 4;
                }
                for _ in 0..count {
                    let mut dur = def_dur;
                    let mut size = def_size;
                    if tr_flags & 0x100 != 0 {
                        dur = be_u32(r.body, at)?;
                        at += 4;
                    }
                    if tr_flags & 0x200 != 0 {
                        size = be_u32(r.body, at)?;
                        at += 4;
                    }
                    if tr_flags & 0x400 != 0 {
                        at += 4;
                    }
                    if tr_flags & 0x800 != 0 {
                        at += 4;
                    }
                    let start = offset as usize;
                    if start + size as usize > data.len() {
                        return Err(err("trun points past the end of the segment"));
                    }
                    frames.push(Frame { offset: start, size: size as usize, time, duration: dur });
                    offset += size as u64;
                    time += dur as u64;
                }
            }
        }
    }
    if frames.is_empty() {
        return Err(err("segment has no samples"));
    }
    Ok(frames)
}
