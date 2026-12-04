use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use tidality_core::{Quality, Session};
use tidality_player::{Manifest, Playback};

enum Action {
    SeekTo(f64),
    Forward(f64),
    Back(f64),
    Pause,
    Resume,
    Stop,
    /// Moves the sound to the device of that name, or to the default for "default".
    Device(String),
}

fn parse_script(script: &str) -> Result<Vec<(f64, Action)>> {
    let mut steps = Vec::new();
    for part in script.split(',').map(str::trim).filter(|p| !p.is_empty()) {
        let (at, action) = part.split_once(':').ok_or_else(|| anyhow!("bad step {part:?}"))?;
        let at: f64 = at.parse()?;
        let num = |s: &str| -> Result<f64> { Ok(s.parse()?) };
        let action = match action.split_once('=') {
            Some(("seek", v)) => Action::SeekTo(num(v)?),
            Some(("fwd", v)) => Action::Forward(num(v)?),
            Some(("back", v)) => Action::Back(num(v)?),
            Some(("device", v)) => Action::Device(v.to_owned()),
            None if action == "pause" => Action::Pause,
            None if action == "resume" => Action::Resume,
            None if action == "stop" => Action::Stop,
            _ => bail!("unknown action {action:?}"),
        };
        steps.push((at, action));
    }
    steps.sort_by(|a, b| a.0.total_cmp(&b.0));
    Ok(steps)
}

fn fmt_time(s: f64) -> String {
    format!("{}:{:06.3}", (s / 60.0) as u64, s % 60.0)
}

pub async fn run(
    session: &Session,
    id: u64,
    tier: Quality,
    volume: f32,
    prefs: &tidality_player::OutputPrefs,
    script: &str,
    limit: Option<Duration>,
) -> Result<()> {
    let steps = parse_script(script)?;
    let t0 = Instant::now();
    let info = session.playback_info(id, tier).await?;
    let t_info = t0.elapsed();
    let manifest = Manifest::parse(&info.manifest_mime_type, &info.manifest)?;
    println!("Requested {tier}, granted {}; {}", info.granted_raw, manifest.kind_name());

    let source = tidality_player::open_source(&manifest, reqwest::Client::new()).await?;
    let t_open = t0.elapsed();
    let mut playback = Playback::start(source, volume, prefs)?;
    let out = playback.output();
    println!("Format: {}", playback.format().describe());
    println!(
        "Output: {} (device default {} Hz, {} ch, {}), stream {} Hz, {} ch",
        out.device_name, out.device_rate, out.device_channels, out.device_sample_format,
        out.stream_rate, out.stream_channels
    );
    println!("{}", out.resampling_note());
    println!(
        "Duration: {}",
        playback.duration_secs().map(fmt_time).unwrap_or_else(|| "unknown".into())
    );
    println!(
        "Startup: playback info {} ms, source open {} ms",
        t_info.as_millis(),
        t_open.as_millis()
    );

    // Time to first audible sample.
    let start = Instant::now();
    while playback.position_secs() == 0.0 && start.elapsed() < Duration::from_secs(20) {
        if let Some(e) = playback.error() {
            bail!("playback failed: {e}");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    println!("First audio after {} ms from request", t0.elapsed().as_millis());

    let play_start = Instant::now();
    let mut steps = steps.into_iter().peekable();
    let mut last_report = Instant::now();
    let mut seeks_expected = 0u64;
    let mut last_underruns = 0u64;
    loop {
        let elapsed = play_start.elapsed().as_secs_f64();
        while let Some((at, _)) = steps.peek() {
            if *at > elapsed {
                break;
            }
            let (_, action) = steps.next().unwrap();
            let before = playback.position_secs();
            let label = match action {
                Action::SeekTo(s) => { playback.seek_to(s); format!("seek to {}", fmt_time(s)) }
                Action::Forward(s) => { playback.seek_by(s); format!("forward {s} s") }
                Action::Back(s) => { playback.seek_by(-s); format!("back {s} s") }
                Action::Pause => { playback.set_paused(true); "pause".into() }
                Action::Resume => { playback.set_paused(false); "resume".into() }
                Action::Device(name) => {
                    let to = tidality_player::OutputPrefs { device: (name != "default").then_some(name) };
                    let t = Instant::now();
                    match playback.switch_output(&to) {
                        Ok(()) => format!(
                            "moved to {} in {} ms, position {}",
                            playback.output().device_name,
                            t.elapsed().as_millis(),
                            fmt_time(playback.position_secs())
                        ),
                        Err(e) => format!("couldn't move: {e}"),
                    }
                }
                Action::Stop => {
                    println!("[{:6.2}] stop at {}", elapsed, fmt_time(before));
                    return report_end(&playback);
                }
            };
            if matches!(label.split(' ').next(), Some("seek" | "forward" | "back")) {
                // Landed: the callback has flushed. Audible: frames flow again.
                let t = Instant::now();
                while playback.seeks_done() < seeks_expected + 1 && t.elapsed() < Duration::from_secs(10) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                seeks_expected += 1;
                let landed_ms = t.elapsed().as_millis();
                let landed = playback.position_secs();
                while playback.frames_since_seek() == 0 && t.elapsed() < Duration::from_secs(10) {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                println!(
                    "[{:6.2}] {label}: {} -> {}, landed after {landed_ms} ms, audible after {} ms",
                    elapsed, fmt_time(before), fmt_time(landed), t.elapsed().as_millis()
                );
            } else {
                println!("[{:6.2}] {label} at {}", elapsed, fmt_time(playback.position_secs()));
            }
        }
        if let Some(e) = playback.error() {
            bail!("playback failed: {e}");
        }
        if playback.is_finished() {
            println!("Finished at {}", fmt_time(playback.position_secs()));
            return report_end(&playback);
        }
        if limit.is_some_and(|l| play_start.elapsed() >= l) {
            println!("Time limit reached at {}", fmt_time(playback.position_secs()));
            return report_end(&playback);
        }
        if last_report.elapsed() >= Duration::from_secs(1) {
            last_report = Instant::now();
            let u = playback.underruns();
            if u != last_underruns || play_start.elapsed().as_secs().is_multiple_of(10) {
                println!(
                    "[{:6.2}] position {}, underruns {}",
                    play_start.elapsed().as_secs_f64(), fmt_time(playback.position_secs()), u
                );
                last_underruns = u;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn report_end(playback: &Playback) -> Result<()> {
    println!("Underruns (callbacks short of audio): {}", playback.underruns());
    Ok(())
}
