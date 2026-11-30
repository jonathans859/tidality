//! Interpreting TIDAL playback manifests.
//!
//! LOW/HIGH/LOSSLESS usually come as a small JSON document with a direct
//! file URL (`application/vnd.tidal.bts`). HI_RES_LOSSLESS comes as a DASH
//! MPD (`application/dash+xml`) with one representation, a `SegmentTemplate`
//! and usually a `SegmentTimeline`. tidlers parses the template but not the
//! timeline, so the timeline is expanded here.

use quick_xml::{Reader, events::Event};

use crate::Error;

#[derive(Debug, Clone)]
pub enum Manifest {
    Direct(DirectManifest),
    Dash(DashManifest),
}

#[derive(Debug, Clone)]
pub struct DirectManifest {
    pub mime_type: String,
    pub codecs: String,
    pub encryption: String,
    pub urls: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DashManifest {
    pub mime_type: String,
    pub codecs: String,
    pub bandwidth: Option<u64>,
    pub audio_sampling_rate: Option<u32>,
    /// `ContentProtection` elements found (empty: not encrypted).
    pub content_protection: Vec<String>,
    pub init_url: String,
    pub media_template: String,
    pub timescale: u64,
    pub segments: Vec<Segment>,
}

/// One media segment, times in `timescale` units.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    pub number: u64,
    pub start: u64,
    pub duration: u64,
}

impl Manifest {
    pub fn parse(mime_type: &str, text: &str) -> Result<Self, Error> {
        let trimmed = text.trim_start();
        if mime_type.contains("dash") || trimmed.starts_with('<') {
            parse_mpd(text).map(Manifest::Dash)
        } else {
            parse_json(text).map(Manifest::Direct)
        }
    }

    pub fn codecs(&self) -> &str {
        match self {
            Manifest::Direct(m) => &m.codecs,
            Manifest::Dash(m) => &m.codecs,
        }
    }

    pub fn kind_name(&self) -> &'static str {
        match self {
            Manifest::Direct(_) => "JSON (direct file)",
            Manifest::Dash(_) => "DASH (segmented fMP4)",
        }
    }

    pub fn encryption(&self) -> String {
        match self {
            Manifest::Direct(m) => {
                if m.encryption.is_empty() { "NONE".into() } else { m.encryption.clone() }
            }
            Manifest::Dash(m) => {
                if m.content_protection.is_empty() {
                    "NONE".into()
                } else {
                    m.content_protection.join(", ")
                }
            }
        }
    }
}

fn parse_json(text: &str) -> Result<DirectManifest, Error> {
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct Raw {
        #[serde(default)]
        mime_type: String,
        #[serde(default)]
        codecs: String,
        #[serde(default)]
        encryption_type: String,
        #[serde(default)]
        urls: Vec<String>,
    }
    let raw: Raw = serde_json::from_str(text).map_err(|e| Error::Manifest(e.to_string()))?;
    if raw.urls.is_empty() {
        return Err(Error::Manifest("JSON manifest has no URLs".into()));
    }
    Ok(DirectManifest {
        mime_type: raw.mime_type,
        codecs: raw.codecs,
        encryption: raw.encryption_type,
        urls: raw.urls,
    })
}

fn unescape(s: &str) -> String {
    s.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

/// `PT3M25.512S` → seconds.
fn parse_iso_duration(s: &str) -> Option<f64> {
    let s = s.strip_prefix("PT")?;
    let mut total = 0.0;
    let mut num = String::new();
    for c in s.chars() {
        match c {
            'H' => { total += num.parse::<f64>().ok()? * 3600.0; num.clear(); }
            'M' => { total += num.parse::<f64>().ok()? * 60.0; num.clear(); }
            'S' => { total += num.parse::<f64>().ok()?; num.clear(); }
            _ => num.push(c),
        }
    }
    Some(total)
}

fn parse_mpd(xml: &str) -> Result<DashManifest, Error> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);

    let mut mime_type = String::new();
    let mut codecs = String::new();
    let mut bandwidth = None;
    let mut audio_sampling_rate = None;
    let mut content_protection = Vec::new();
    let mut init_url = None;
    let mut media_template = None;
    let mut timescale = 1u64;
    let mut template_duration = None;
    let mut start_number = 1u64;
    let mut presentation_duration = None;
    let mut timeline: Vec<(Option<u64>, u64, i64)> = Vec::new();

    let mut buf = Vec::new();
    loop {
        let ev = reader
            .read_event_into(&mut buf)
            .map_err(|e| Error::Manifest(format!("MPD XML: {e}")))?;
        match ev {
            Event::Start(e) | Event::Empty(e) => {
                let name = e.local_name();
                let attrs: Vec<(Vec<u8>, String)> = e
                    .attributes()
                    .flatten()
                    .map(|a| {
                        (
                            a.key.local_name().as_ref().to_vec(),
                            unescape(&String::from_utf8_lossy(&a.value)),
                        )
                    })
                    .collect();
                let get = |k: &[u8]| attrs.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
                match name.as_ref() {
                    b"MPD" => {
                        presentation_duration =
                            get(b"mediaPresentationDuration").and_then(|d| parse_iso_duration(&d));
                    }
                    b"AdaptationSet" => {
                        if let Some(v) = get(b"mimeType") { mime_type = v; }
                        if let Some(v) = get(b"codecs") { codecs = v; }
                    }
                    b"Representation" => {
                        if let Some(v) = get(b"mimeType") { mime_type = v; }
                        if let Some(v) = get(b"codecs") { codecs = v; }
                        bandwidth = get(b"bandwidth").and_then(|v| v.parse().ok());
                        audio_sampling_rate =
                            get(b"audioSamplingRate").and_then(|v| v.parse().ok());
                    }
                    b"ContentProtection" => {
                        content_protection.push(
                            get(b"schemeIdUri").unwrap_or_else(|| "unknown scheme".into()),
                        );
                    }
                    b"SegmentTemplate" => {
                        init_url = get(b"initialization");
                        media_template = get(b"media");
                        if let Some(v) = get(b"timescale").and_then(|v| v.parse().ok()) {
                            timescale = v;
                        }
                        template_duration = get(b"duration").and_then(|v| v.parse::<u64>().ok());
                        if let Some(v) = get(b"startNumber").and_then(|v| v.parse().ok()) {
                            start_number = v;
                        }
                    }
                    b"S" => {
                        let t = get(b"t").and_then(|v| v.parse().ok());
                        let d = get(b"d").and_then(|v| v.parse().ok()).ok_or_else(|| {
                            Error::Manifest("SegmentTimeline S without d".into())
                        })?;
                        let r = get(b"r").and_then(|v| v.parse().ok()).unwrap_or(0);
                        timeline.push((t, d, r));
                    }
                    _ => {}
                }
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }

    let init_url = init_url.ok_or_else(|| Error::Manifest("MPD has no initialization URL".into()))?;
    let media_template =
        media_template.ok_or_else(|| Error::Manifest("MPD has no media template".into()))?;

    let mut segments = Vec::new();
    let mut number = start_number;
    if !timeline.is_empty() {
        let mut time = 0u64;
        for (t, d, r) in timeline {
            if let Some(t) = t {
                time = t;
            }
            // r = -1 means "repeat until the end of the period".
            let repeats = if r < 0 {
                let total = presentation_duration
                    .map(|s| (s * timescale as f64) as u64)
                    .ok_or_else(|| Error::Manifest("open-ended S without duration".into()))?;
                total.saturating_sub(time).div_ceil(d.max(1)) as i64 - 1
            } else {
                r
            };
            for _ in 0..=repeats {
                segments.push(Segment { number, start: time, duration: d });
                number += 1;
                time += d;
            }
        }
    } else if let (Some(d), Some(total)) = (template_duration, presentation_duration) {
        let total_units = (total * timescale as f64).round() as u64;
        let mut time = 0;
        while time < total_units {
            let dur = d.min(total_units - time);
            segments.push(Segment { number, start: time, duration: dur });
            number += 1;
            time += d;
        }
    } else {
        return Err(Error::Manifest("MPD has neither a SegmentTimeline nor a duration".into()));
    }

    Ok(DashManifest {
        mime_type,
        codecs,
        bandwidth,
        audio_sampling_rate,
        content_protection,
        init_url,
        media_template,
        timescale,
        segments,
    })
}

impl DashManifest {
    pub fn segment_url(&self, seg: &Segment) -> String {
        self.media_template
            .replace("$Number$", &seg.number.to_string())
            .replace("$Time$", &seg.start.to_string())
    }

    pub fn duration_secs(&self) -> f64 {
        self.segments
            .last()
            .map(|s| (s.start + s.duration) as f64 / self.timescale as f64)
            .unwrap_or(0.0)
    }

    /// Index of the segment containing `secs`.
    pub fn segment_index_at(&self, secs: f64) -> usize {
        let t = (secs.max(0.0) * self.timescale as f64) as u64;
        match self.segments.binary_search_by(|s| {
            if t < s.start {
                std::cmp::Ordering::Greater
            } else if t >= s.start + s.duration {
                std::cmp::Ordering::Less
            } else {
                std::cmp::Ordering::Equal
            }
        }) {
            Ok(i) => i,
            Err(i) => i.min(self.segments.len().saturating_sub(1)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MPD: &str = r#"<?xml version='1.0' encoding='UTF-8'?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" profiles="urn:mpeg:dash:profile:isoff-main:2011" type="static" minBufferTime="PT3.993S" mediaPresentationDuration="PT0H3M30.123S">
 <Period id="0">
  <AdaptationSet id="0" contentType="audio" mimeType="audio/mp4" segmentAlignment="true">
   <Representation id="FLAC,96000,24" codecs="flac" bandwidth="3000000" audioSamplingRate="96000">
    <SegmentTemplate timescale="96000" initialization="https://x/init.mp4?a=1&amp;b=2" media="https://x/$Number$.mp4?a=1&amp;b=2" startNumber="1">
     <SegmentTimeline>
      <S d="383232" r="2"/>
      <S d="100000"/>
     </SegmentTimeline>
    </SegmentTemplate>
   </Representation>
  </AdaptationSet>
 </Period>
</MPD>"#;

    #[test]
    fn expands_timeline() {
        let Manifest::Dash(m) = Manifest::parse("application/dash+xml", MPD).unwrap() else {
            panic!("expected DASH");
        };
        assert_eq!(m.codecs, "flac");
        assert_eq!(m.timescale, 96000);
        assert_eq!(m.segments.len(), 4);
        assert_eq!(m.segments[3], Segment { number: 4, start: 3 * 383232, duration: 100000 });
        assert_eq!(m.init_url, "https://x/init.mp4?a=1&b=2");
        assert_eq!(m.segment_url(&m.segments[1]), "https://x/2.mp4?a=1&b=2");
        assert_eq!(m.segment_index_at(0.0), 0);
        assert_eq!(m.segment_index_at(4.0), 1);
        assert_eq!(m.segment_index_at(1000.0), 3);
        assert!(m.content_protection.is_empty());
    }

    #[test]
    fn iso_duration() {
        assert_eq!(parse_iso_duration("PT0H3M30.5S"), Some(210.5));
        assert_eq!(parse_iso_duration("PT45S"), Some(45.0));
    }
}
