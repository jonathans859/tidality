//! Just enough ISO-BMFF to pull FLAC out of fragmented MP4 (CMAF) segments.
//!
//! The init segment gives the FLAC STREAMINFO (from `dfLa`) and the media
//! timescale; each media segment is one or more `moof` + `mdat` pairs, and
//! every sample in them is one complete FLAC frame. Those frames go straight
//! to Symphonia's FLAC decoder, so this is a remux, not a decoder.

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

/// What the init segment tells us.
#[derive(Debug, Clone)]
pub struct InitInfo {
    pub track_id: u32,
    pub timescale: u32,
    /// The 34-byte FLAC STREAMINFO block body (Symphonia's `extra_data`).
    pub streaminfo: Box<[u8]>,
    pub sample_rate: u32,
    pub channels: u8,
    pub bits_per_sample: u8,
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
    let flac = need(entries, b"fLaC").map_err(|_| {
        let kinds: Vec<String> = boxes(entries, 0)
            .flatten()
            .map(|b| String::from_utf8_lossy(&b.kind).into_owned())
            .collect();
        err(format!("sample entry is not FLAC (found {kinds:?})"))
    })?;
    // AudioSampleEntry fields take 28 bytes before its child boxes.
    let children = flac.body.get(28..).ok_or_else(|| err("truncated fLaC entry"))?;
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

    let (mut default_sample_duration, mut default_sample_size) = (0, 0);
    if let Some(mvex) = find(moov.body, b"mvex")? {
        if let Some(trex) = find(mvex.body, b"trex")? {
            // version/flags, track_id, sample_description_index, duration, size, flags
            default_sample_duration = be_u32(trex.body, 12)?;
            default_sample_size = be_u32(trex.body, 16)?;
        }
    }

    Ok(InitInfo {
        track_id,
        timescale,
        streaminfo: si[..34].into(),
        sample_rate,
        channels,
        bits_per_sample,
        total_samples,
        default_sample_duration,
        default_sample_size,
    })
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
