use std::path::Path;

use anyhow::Result;
use tidality_core::{Quality, Session};
use tidality_player::{Manifest, fmp4};

/// Requests every tier and reports what TIDAL hands back. For DASH, also
/// fetches the init segment to read the real FLAC parameters from `dfLa`.
pub async fn run(session: &Session, id: u64, dump: Option<&Path>) -> Result<()> {
    let track = session.track(id).await?;
    println!(
        "Track {}: {} by {}{}, {}:{:02}",
        track.id,
        track.title,
        track.artist,
        track.album.as_deref().map(|a| format!(", album {a}")).unwrap_or_default(),
        track.duration_secs / 60,
        track.duration_secs % 60
    );
    println!("Listed quality: {}, tags: {}", track.audio_quality, track.media_tags.join(", "));
    let http = reqwest::Client::new();
    for q in Quality::ALL_BEST_FIRST {
        println!();
        println!("Requested {q}:");
        let info = match session.playback_info(id, q).await {
            Ok(i) => i,
            Err(e) => {
                println!("  failed: {e}");
                continue;
            }
        };
        if let Some(dir) = dump {
            std::fs::create_dir_all(dir)?;
            let ext = if info.manifest.trim_start().starts_with('<') { "mpd" } else { "json" };
            std::fs::write(dir.join(format!("{id}-{q}.{ext}")), &info.manifest)?;
        }
        println!("  Granted: {}", info.granted_raw);
        println!("  Manifest MIME type: {}", info.manifest_mime_type);
        println!(
            "  API bit depth / sample rate: {} / {}",
            info.bit_depth.map(|b| format!("{b}-bit")).unwrap_or("not given".into()),
            info.sample_rate.map(|r| format!("{r} Hz")).unwrap_or("not given".into())
        );
        let manifest = match Manifest::parse(&info.manifest_mime_type, &info.manifest) {
            Ok(m) => m,
            Err(e) => {
                println!("  manifest not understood: {e}");
                continue;
            }
        };
        println!("  Manifest type: {}", manifest.kind_name());
        println!("  Codec: {}", manifest.codecs());
        println!("  Encryption: {}", manifest.encryption());
        match &manifest {
            Manifest::Direct(m) => {
                println!("  Container MIME: {}, {} URL(s)", m.mime_type, m.urls.len());
                if let Ok(r) = http.head(&m.urls[0]).send().await {
                    let h = r.headers();
                    println!(
                        "  File: {} bytes, ranges: {}",
                        h.get("content-length").and_then(|v| v.to_str().ok()).unwrap_or("?"),
                        h.get("accept-ranges").and_then(|v| v.to_str().ok()).unwrap_or("not advertised")
                    );
                }
            }
            Manifest::Dash(m) => {
                let seg_secs = m.segments.first().map(|s| s.duration as f64 / m.timescale as f64);
                println!(
                    "  DASH: {} segments of about {:.2} s, {:.1} s total, bandwidth {} bit/s",
                    m.segments.len(),
                    seg_secs.unwrap_or(0.0),
                    m.duration_secs(),
                    m.bandwidth.map(|b| b.to_string()).unwrap_or("?".into())
                );
                match http.get(&m.init_url).send().await {
                    Ok(r) => {
                        let bytes = r.bytes().await?;
                        match fmp4::parse_init(&bytes) {
                            Ok(i) => println!(
                                "  Init segment (dfLa): {}-bit / {} Hz, {} channel(s), {} samples, timescale {}",
                                i.bits_per_sample, i.sample_rate, i.channels, i.total_samples, i.timescale
                            ),
                            Err(e) => println!("  Init segment not understood: {e}"),
                        }
                    }
                    Err(e) => println!("  Init segment fetch failed: {e}"),
                }
            }
        }
    }
    Ok(())
}
