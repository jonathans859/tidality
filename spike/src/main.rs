//! Phase 0 spike: login, resolve, and play from the command line.
//!
//! Not part of the app. Every command prints plain lines, so it reads well
//! with a screen reader in a terminal.

use std::{
    io::Write,
    path::{Path, PathBuf},
    time::Duration,
};

use anyhow::{Context, Result, anyhow, bail};
use tidality_core::{Credentials, LoginKind, Quality, Session};

mod play;
mod resolve;

const USAGE: &str = "\
tidality-spike <command>

  paths                        Show where config and session files live.
  credentials-from-tidlers     Write tidlers' built-in client ids to credentials.json
                               (explicit opt-in; edit the file when TIDAL rotates them).
  login-device                 Device-code login. Prints a link, waits for approval.
  login-pkce-start             PKCE login, step 1: prints the login URL.
  login-pkce-finish <url>      PKCE login, step 2: paste the URL the browser ended on.
  whoami [--session S]         Refresh the token, show user and subscription.
  search <query> [--session S]  List matching tracks with their tiers.
  resolve <track-id> [--session S] [--dump DIR]
                               Request all four tiers and report what TIDAL returns.
  play <track-id> <tier> [--session S] [--volume V] [--script SCRIPT] [--seconds N]
                               Play LOW|HIGH|LOSSLESS|HI_RES_LOSSLESS.
                               SCRIPT: comma list of at_seconds:action, actions are
                               seek=SECS, fwd=SECS, back=SECS, pause, resume, stop.

  bench <track-id> <tier> [--session S]
                               Decode the whole track without output, as fast as possible.

  --session device|pkce picks a saved login (default: pkce if present, else device).
";

fn home() -> homeport::Homeport {
    homeport::Homeport::new("Tidality").with_config_override("TIDALITY_CONFIG_DIR")
}

/// The spike runs from `target/`, which homeport rightly sees as a portable
/// copy; keep its files where `cargo clean` can't reach them instead.
fn config_dir() -> Result<PathBuf> {
    if std::env::var_os("TIDALITY_CONFIG_DIR").is_none() {
        let base = if cfg!(windows) {
            std::env::var_os("APPDATA").map(PathBuf::from)
        } else {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Library/Application Support"))
        };
        if let Some(base) = base {
            let dir = base.join("Tidality");
            std::fs::create_dir_all(&dir)?;
            return Ok(dir);
        }
    }
    home().create_config_dir().context("creating config folder")
}

fn credentials_path() -> Result<PathBuf> {
    Ok(config_dir()?.join("credentials.json"))
}

fn session_path(kind: LoginKind) -> Result<PathBuf> {
    let name = match kind {
        LoginKind::DeviceCode => "session-device.json",
        LoginKind::Pkce => "session-pkce.json",
    };
    Ok(config_dir()?.join(name))
}

fn load_credentials() -> Result<Credentials> {
    let path = credentials_path()?;
    let text = std::fs::read_to_string(&path).with_context(|| {
        format!(
            "no credentials file at {}. Create it, or run credentials-from-tidlers.",
            path.display()
        )
    })?;
    serde_json::from_str(&text).with_context(|| format!("reading {}", path.display()))
}

fn save_private(path: &Path, text: &str) -> Result<()> {
    // Spike only: plain file in the config folder. The app will keep the
    // refresh token in the OS credential store instead.
    std::fs::write(path, text).with_context(|| format!("writing {}", path.display()))
}

fn arg_value(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1).cloned())
}

fn pick_session_kind(args: &[String]) -> Result<LoginKind> {
    match arg_value(args, "--session").as_deref() {
        Some("device") => Ok(LoginKind::DeviceCode),
        Some("pkce") => Ok(LoginKind::Pkce),
        Some(other) => bail!("unknown session {other:?}, use device or pkce"),
        None => {
            if session_path(LoginKind::Pkce)?.exists() {
                Ok(LoginKind::Pkce)
            } else {
                Ok(LoginKind::DeviceCode)
            }
        }
    }
}

/// Loads a saved session, refreshing and re-saving it when the token changed.
pub async fn open_session(args: &[String]) -> Result<Session> {
    let kind = pick_session_kind(args)?;
    let path = session_path(kind)?;
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("not logged in: no {}", path.display()))?;
    let mut session = Session::from_json(&text)?;
    if session.ensure_fresh().await? {
        save_private(&path, &session.to_json())?;
        println!("Access token refreshed.");
    }
    println!(
        "Session: {} login, user {}",
        if kind == LoginKind::Pkce { "PKCE" } else { "device-code" },
        session.username().unwrap_or("?")
    );
    Ok(session)
}

#[tokio::main]
async fn main() -> Result<()> {
    tidality_core::install_tls_provider();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(cmd) = args.first().map(String::as_str) else {
        print!("{USAGE}");
        return Ok(());
    };
    match cmd {
        "paths" => {
            println!("Config folder: {}", config_dir()?.display());
            println!("Credentials:   {}", credentials_path()?.display());
        }
        "credentials-from-tidlers" => {
            let path = credentials_path()?;
            if path.exists() {
                bail!("{} already exists; not overwriting it", path.display());
            }
            let creds = Credentials::tidlers_defaults();
            save_private(&path, &serde_json::to_string_pretty(&serde_json::json!({
                "device_code": {"client_id": creds.device_code.client_id, "client_secret": creds.device_code.client_secret},
                "pkce": {"client_id": creds.pkce.client_id, "client_secret": creds.pkce.client_secret},
            }))?)?;
            println!("Wrote {}", path.display());
        }
        "login-device" => {
            let creds = load_credentials()?;
            let (mut session, login) = Session::begin_device_login(&creds).await?;
            println!("Open this link and approve the login:");
            println!("{}", login.url);
            println!("Code: {}", login.user_code);
            std::io::stdout().flush()?;
            session.finish_device_login(&login).await?;
            save_private(&session_path(LoginKind::DeviceCode)?, &session.to_json())?;
            println!("Logged in as {}.", session.username().unwrap_or("?"));
        }
        "login-pkce-start" => {
            let creds = load_credentials()?;
            let (session, url) = Session::begin_pkce_login(&creds)?;
            save_private(&config_dir()?.join("pkce-pending.json"), &session.to_json())?;
            println!("Open this URL, log in, then copy the address the browser ends on");
            println!("(it starts with https://tidal.com/android/login/auth) and run");
            println!("login-pkce-finish with it.");
            println!();
            println!("{url}");
        }
        "login-pkce-finish" => {
            let redirect = args.get(1).ok_or_else(|| anyhow!("missing redirect URL"))?;
            let pending = config_dir()?.join("pkce-pending.json");
            let text = std::fs::read_to_string(&pending)
                .context("no pending PKCE login; run login-pkce-start first")?;
            let mut session = Session::from_json(&text)?;
            session.finish_pkce_login(redirect).await?;
            save_private(&session_path(LoginKind::Pkce)?, &session.to_json())?;
            let _ = std::fs::remove_file(&pending);
            println!("Logged in as {}.", session.username().unwrap_or("?"));
        }
        "whoami" => {
            let session = open_session(&args).await?;
            let (kind, best) = session.subscription().await?;
            println!("Subscription: {kind}, highest sound quality: {best}");
        }
        "search" => {
            let query = args.get(1).ok_or_else(|| anyhow!("missing query"))?;
            let session = open_session(&args).await?;
            for t in session.search_tracks(query, 15).await? {
                println!(
                    "{}  {} by {} ({}:{:02}), {} [{}]",
                    t.id, t.title, t.artist, t.duration_secs / 60, t.duration_secs % 60,
                    t.audio_quality, t.media_tags.join(", ")
                );
            }
        }
        "resolve" => {
            let id = parse_track_id(args.get(1))?;
            let session = open_session(&args).await?;
            let dump = arg_value(&args, "--dump").map(PathBuf::from);
            resolve::run(&session, id, dump.as_deref()).await?;
        }
        "bench" => {
            let id = parse_track_id(args.get(1))?;
            let tier = args
                .get(2)
                .and_then(|t| Quality::from_api_name(&t.to_ascii_uppercase()))
                .ok_or_else(|| anyhow!("tier must be LOW, HIGH, LOSSLESS or HI_RES_LOSSLESS"))?;
            let session = open_session(&args).await?;
            let info = session.playback_info(id, tier).await?;
            let manifest = tidality_player::Manifest::parse(&info.manifest_mime_type, &info.manifest)?;
            let mut source = tidality_player::open_source(&manifest, reqwest::Client::new()).await?;
            println!("Format: {}", source.format().describe());
            let t = std::time::Instant::now();
            let samples = tokio::task::spawn_blocking(move || -> Result<u64> {
                let mut out = Vec::new();
                let mut total = 0u64;
                while source.decode_next(&mut out)? {
                    total += out.len() as u64;
                    out.clear();
                }
                Ok(total)
            })
            .await??;
            println!("Decoded {samples} samples in {} ms", t.elapsed().as_millis());
        }
        "play" => {
            let id = parse_track_id(args.get(1))?;
            let tier = args
                .get(2)
                .and_then(|t| Quality::from_api_name(&t.to_ascii_uppercase()))
                .ok_or_else(|| anyhow!("tier must be LOW, HIGH, LOSSLESS or HI_RES_LOSSLESS"))?;
            let session = open_session(&args).await?;
            let volume: f32 = arg_value(&args, "--volume").map(|v| v.parse()).transpose()?.unwrap_or(0.3);
            let script = arg_value(&args, "--script").unwrap_or_default();
            let seconds: Option<u64> = arg_value(&args, "--seconds").map(|v| v.parse()).transpose()?;
            play::run(&session, id, tier, volume, &script, seconds.map(Duration::from_secs)).await?;
        }
        _ => {
            print!("{USAGE}");
            bail!("unknown command {cmd:?}");
        }
    }
    Ok(())
}

fn parse_track_id(arg: Option<&String>) -> Result<u64> {
    let raw = arg.ok_or_else(|| anyhow!("missing track id"))?;
    // Accept a bare id or a tidal.com/track/<id> link.
    let id = raw
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .and_then(|s| s.split('?').next())
        .unwrap_or(raw);
    id.parse().with_context(|| format!("not a track id: {raw}"))
}
