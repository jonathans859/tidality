//! Checks the DASH remux against a plain FLAC decode of the same audio.
//!
//! Needs a fixture served over HTTP (see README, "Testing the DASH remux"):
//! `ref.flac`, plus `out.mpd` / `init.mp4` / `seg_N.mp4` made from it by
//! ffmpeg's DASH muxer. Run with
//! `TIDALITY_DASH_FIXTURE=http://127.0.0.1:8765/ cargo test -p tidality-player -- --ignored`.

use tidality_player::{
    DashSource, DirectSource, Manifest, Source,
    manifest::DirectManifest,
};

fn fixture() -> Option<String> {
    std::env::var("TIDALITY_DASH_FIXTURE").ok()
}

/// Decodes `frames` frames (all if `None`), after an optional seek.
fn decode(mut source: Box<dyn Source>, seek: Option<f64>, frames: Option<usize>) -> (u64, Vec<f32>) {
    let ch = source.format().channels as usize;
    let start = seek.map(|s| source.seek(s).unwrap()).unwrap_or(0);
    let mut out = Vec::new();
    while frames.is_none_or(|f| out.len() < f * ch) {
        if !source.decode_next(&mut out).unwrap() {
            break;
        }
    }
    if let Some(f) = frames {
        out.truncate(f * ch);
    }
    (start, out)
}

async fn open_both(base: &str) -> (Box<dyn Source>, Box<dyn Source>) {
    let _ = rustls::crypto::ring::default_provider().install_default();
    let http = reqwest::Client::new();
    let mpd = http.get(format!("{base}out.mpd")).send().await.unwrap().text().await.unwrap();
    // ffmpeg writes relative URLs; TIDAL's are absolute.
    let mpd = mpd
        .replace("initialization=\"", &format!("initialization=\"{base}"))
        .replace("media=\"", &format!("media=\"{base}"));
    let Manifest::Dash(dash) = Manifest::parse("application/dash+xml", &mpd).unwrap() else {
        panic!("not DASH");
    };
    let direct = DirectManifest {
        mime_type: "audio/flac".into(),
        codecs: "flac".into(),
        encryption: "NONE".into(),
        urls: vec![format!("{base}ref.flac")],
    };
    let d = DashSource::open(dash, http.clone()).await.unwrap();
    let r = DirectSource::open(&direct, http).await.unwrap();
    (Box::new(d), Box::new(r))
}

fn assert_same(a: &[f32], b: &[f32], what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: lengths differ");
    let first_diff = a.iter().zip(b).position(|(x, y)| x != y);
    assert!(first_diff.is_none(), "{what}: first difference at sample {first_diff:?}");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a local DASH fixture server"]
async fn remux_matches_plain_flac() {
    let Some(base) = fixture() else { return };
    let (dash, direct) = open_both(&base).await;
    assert_eq!(dash.format(), direct.format());
    println!("format: {}", dash.format().describe());
    // Decoding blocks on the network; run it off the runtime, as the player does.
    let (a, b) = std::thread::spawn(move || (decode(dash, None, None), decode(direct, None, None)))
        .join()
        .unwrap();
    println!("decoded {} samples", a.1.len());
    assert_same(&a.1, &b.1, "full decode");
}

#[tokio::test(flavor = "multi_thread")]
#[ignore = "needs a local DASH fixture server"]
async fn seek_lands_on_the_same_sample() {
    let Some(base) = fixture() else { return };
    // Mid-segment, segment boundary, last segment.
    for at in [7.3, 4.010_666_667, 20.5] {
        let (dash, direct) = open_both(&base).await;
        let (a, b) = std::thread::spawn(move || {
            (decode(dash, Some(at), Some(48_000)), decode(direct, Some(at), Some(48_000)))
        })
        .join()
        .unwrap();
        assert_eq!(a.0, b.0, "seek to {at}: start frames differ");
        assert_same(&a.1, &b.1, &format!("seek to {at}"));
        println!("seek to {at}: frame {}, {} samples identical", a.0, a.1.len());
    }
}
