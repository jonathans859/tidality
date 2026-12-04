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
  folder-make <name> / folder-remove <id>
                               CHANGES THE ACCOUNT: an empty playlist folder, for probes.
  get <path> [--v2|--open] [k=v ...]  GET an API path (v1 or v2 with the country code, or
                               OpenAPI) and print its JSON.
  search <query> [--session S]  List matching tracks with their tiers.
  lyrics-search <words> [--session S]
                               Find tracks by a line of their lyrics, as the app does:
                               Genius' search, then TIDAL for each song.
  collection [--session S]     Count the collection's tracks, albums, artists, playlists.
  page home|explore|releases|<api path>|artist <id> [--session S]
                               List a page's sections and their first rows.
  radio track|artist <id> [--session S]
                               List the first tracks of a track's or artist's radio.
  link <tidal.com link> [--session S]
                               Show what a link points to.
  write-test [--session S]     CHANGES THE ACCOUNT: favorites a track and takes it out,
                               makes a playlist \"Tidality test\", edits and deletes it.
  resolve <track-id> [--session S] [--dump DIR]
                               Request all four tiers and report what TIDAL returns.
  devices                      List the output devices.
  play <track-id> <tier> [--session S] [--volume V] [--script SCRIPT] [--seconds N]
       [--device NAME]
                               Play LOW|HIGH|LOSSLESS|HI_RES_LOSSLESS.
                               SCRIPT: comma list of at_seconds:action, actions are
                               seek=SECS, fwd=SECS, back=SECS, pause, resume, stop,
                               device=NAME (or device=default).

  bench <track-id> <tier> [--session S]
                               Decode the whole track without output, as fast as possible.
  inspect <tier> <track-id>... [--session S]
                               Check, silently, whether each lossless track is what its
                               format says (padded bits, upsampling, a lossy source).

  --session device|pkce picks a saved login (default: pkce if present, else device).
";

/// TIDAL's track search for `lyrics-search`, on the spike's session.
struct Finder(std::sync::Arc<Session>);

impl tidality_core::lyrics_search::TrackFinder for Finder {
    fn find<'a>(
        &'a self,
        query: &'a str,
    ) -> tidality_core::lyrics_search::BoxFuture<'a, std::result::Result<Vec<tidality_core::TrackItem>, String>> {
        Box::pin(async move {
            self.0
                .search_track_items(query, tidality_core::lyrics_search::CANDIDATES_PER_SONG)
                .await
                .map_err(|e| e.to_string())
        })
    }
}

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
        "write-test" => {
            use tidality_core::{CollectionKind, Favorite, Listing};
            let session = open_session(&args).await?;
            let (a, b) = (77610138u64, 77610139u64);
            let fav = Favorite::Track(a);
            session.set_favorite(&fav, true).await?;
            let listed = match session.collection(CollectionKind::Tracks).await? {
                Listing::Tracks(t) => t.iter().any(|t| t.id == a),
                _ => false,
            };
            println!("favorited: listed {listed}");
            session.set_favorite(&fav, false).await?;
            let listed = match session.collection(CollectionKind::Tracks).await? {
                Listing::Tracks(t) => t.iter().any(|t| t.id == a),
                _ => false,
            };
            println!("unfavorited: listed {listed}");

            let made = session.create_playlist("Tidality test").await;
            println!("created: {:?}", made.as_ref().map(|p| (&p.title, p.track_count)));
            let uuid = match made {
                Ok(p) => p.uuid,
                Err(e) => {
                    // It may exist though its reply didn't parse.
                    let own = session.own_playlists().await?;
                    println!("create failed ({e}); own playlists named so: {}", own.iter().filter(|p| p.title == "Tidality test").count());
                    for p in own.iter().filter(|p| p.title == "Tidality test") {
                        session.delete_playlist(&p.uuid).await?;
                        println!("deleted {}", p.uuid);
                    }
                    return Ok(());
                }
            };
            let steps = async {
                let len = session.add_to_playlist(&uuid, &[a]).await?;
                println!("added one: length {len}");
                let len = session.add_to_playlist(&uuid, &[b]).await?;
                println!("added another: length {len}");
                let tracks = session
                    .container_tracks(&tidality_core::Container::Playlist(tidality_core::PlaylistItem {
                        uuid: uuid.clone(),
                        title: String::new(),
                        track_count: None,
                        owned: true,
                    }))
                    .await?;
                println!("order: {:?}", tracks.iter().map(|t| t.id).collect::<Vec<_>>());
                println!("remove index 0 claiming track {b} (wrong): {}", session.remove_from_playlist(&uuid, 0, b).await?.is_some());
                println!("remove index 0 as track {a}: {}", session.remove_from_playlist(&uuid, 0, a).await?.is_some());
                let order = || async {
                    let tracks = session
                        .container_tracks(&tidality_core::Container::Playlist(tidality_core::PlaylistItem {
                            uuid: uuid.clone(),
                            title: String::new(),
                            track_count: None,
                            owned: true,
                        }))
                        .await?;
                    anyhow::Ok(tracks.iter().map(|t| t.id).collect::<Vec<_>>())
                };
                println!("left: {:?}", order().await?);
                // What Undo does: back at index 0, before the other.
                session.insert_into_playlist(&uuid, 0, &[a]).await?;
                println!("put {a} back at 0: {:?}", order().await?);
                // Past the end: at the end.
                session.insert_into_playlist(&uuid, 99, &[a]).await?;
                println!("put {a} at 99: {:?}", order().await?);
                // Editing: name, description (two lines), public, and back.
                let before = session.playlist_details(&uuid).await?;
                println!("details: {before:?}");
                let to = tidality_core::PlaylistDetails {
                    title: "Tidality test renamed".to_owned(),
                    description: "line one\nline two".to_owned(),
                    public: !before.public,
                };
                session.edit_playlist(&uuid, &before, &to).await?;
                println!("edited: {:?}", session.playlist_details(&uuid).await?);
                session.edit_playlist(&uuid, &to, &before).await?;
                println!("edited back: {:?}", session.playlist_details(&uuid).await?);
                // What Undo of a delete does: a copy with the tracks in order.
                let (copy, filled) = session.make_playlist(&to, None, &[b, a, b]).await?;
                println!("copy {}: filled {:?}, {:?}", copy.uuid, filled.map_err(|e| e.to_string()), session.playlist_details(&copy.uuid).await?);
                let copied = session.container_tracks(&tidality_core::Container::Playlist(copy.clone())).await?;
                println!("copy's order: {:?}", copied.iter().map(|t| t.id).collect::<Vec<_>>());
                session.delete_playlist(&copy.uuid).await?;
                println!("copy deleted");
                anyhow::Ok(())
            }
            .await;
            if let Err(e) = steps {
                println!("a step failed: {e}");
            }
            session.delete_playlist(&uuid).await?;
            let still = session.own_playlists().await?.iter().any(|p| p.uuid == uuid);
            println!("deleted; still listed: {still}");
        }
        "page" | "radio" | "link" => {
            use tidality_core::{ArtistItem, Container, Entry, PageRef, RadioSeed, Resolved, TrackItem};
            let session = open_session(&args).await?;
            let rest: Vec<&str> = args.iter().skip(1).filter(|a| !a.starts_with("--")).map(String::as_str).collect();
            let artist = |id: &str| -> Result<ArtistItem> {
                Ok(ArtistItem { id: id.parse()?, name: String::new() })
            };
            let started = std::time::Instant::now();
            let print_tracks = |tracks: &[TrackItem]| {
                for t in tracks.iter().take(5) {
                    println!("  {} - {}", t.title, t.artists.first().map_or("", |a| a.name.as_str()));
                }
                println!("  ({} tracks)", tracks.len());
            };
            match (args[0].as_str(), rest.as_slice()) {
                ("page", [what, more @ ..]) => {
                    let page = match (*what, more) {
                        ("home", _) => PageRef::Home,
                        ("releases", _) => PageRef::Releases,
                        ("explore", _) => PageRef::Path("pages/explore".into()),
                        ("artist", [id, ..]) => PageRef::Artist(artist(id)?),
                        (path, _) => PageRef::Path(path.to_string()),
                    };
                    let page = session.page(&page).await?;
                    println!("{:?} in {:?}", page.title, started.elapsed());
                    if let Some(bio) = &page.bio {
                        println!("bio: {} chars, {} lines: {:?}", bio.len(), bio.lines().count(), bio.chars().take(150).collect::<String>());
                    }
                    for section in &page.sections {
                        println!("{:?}: {} rows, more: {:?}", section.title, section.entries.len(), section.more.as_ref().map(|m| &m.path));
                        for e in section.entries.iter().take(3) {
                            let row = match e {
                                Entry::Track(t) => format!("track {} {}", t.id, t.title),
                                Entry::Album(a) => format!("album {} {}", a.id, a.title),
                                Entry::Artist(a) => format!("artist {} {}", a.id, a.name),
                                Entry::Playlist(p) => format!("playlist {} {} own={}", p.uuid, p.title, p.owned),
                                Entry::Mix(m) => format!("mix {} {} / {:?}", m.id, m.title, m.subtitle),
                                Entry::Page(l) => format!("page {} {}", l.path, l.title),
                                Entry::Folder(f) => format!("folder {} {} ({} items)", f.id, f.name, f.count),
                            };
                            println!("  {row}");
                        }
                    }
                }
                ("radio", [kind, id]) => {
                    let seed = if *kind == "artist" {
                        RadioSeed::Artist(artist(id)?)
                    } else {
                        match session.resolve(&tidality_core::Link::Track(id.parse()?)).await? {
                            Resolved::Track(t) => RadioSeed::Track(t),
                            _ => bail!("not a track"),
                        }
                    };
                    let mix = session.radio(&seed).await?;
                    let (tracks, _) = session.container_tracks_at(&Container::Mix(mix.clone())).await?;
                    println!("mix {} in {:?}", mix.id, started.elapsed());
                    print_tracks(&tracks);
                }
                ("link", [text]) => {
                    let Some(link) = tidality_core::links::parse(text) else {
                        bail!("not a link Tidality can open");
                    };
                    println!("{link:?}");
                    match session.resolve(&link).await? {
                        Resolved::Track(t) => println!("track {} {}", t.id, t.title),
                        Resolved::Artist(a) => println!("artist {} {}", a.id, a.name),
                        Resolved::Container(c) => {
                            let (tracks, _) = session.container_tracks_at(&c).await?;
                            println!("{c:?}");
                            print_tracks(&tracks);
                        }
                    }
                }
                _ => print!("{USAGE}"),
            }
        }
        "collection" => {
            use tidality_core::{CollectionKind, Listing};
            let session = open_session(&args).await?;
            for kind in [CollectionKind::Tracks, CollectionKind::Albums, CollectionKind::Artists, CollectionKind::Playlists] {
                let started = std::time::Instant::now();
                let listing = session.collection(kind).await?;
                let first: Vec<String> = match &listing {
                    Listing::Tracks(v) => v.iter().take(2).map(|t| format!("{} (album {:?})", t.title, t.album_id)).collect(),
                    Listing::Albums(v) => v.iter().take(2).map(|a| format!("{} by {:?}", a.title, a.artists.iter().map(|x| (x.id, &x.name)).collect::<Vec<_>>())).collect(),
                    Listing::Artists(v) => v.iter().take(2).map(|a| format!("{} ({})", a.name, a.id)).collect(),
                    Listing::Playlists { folders, playlists: v } => folders.iter().map(|f| format!("folder {} ({} items)", f.name, f.count)).chain(v.iter().take(3).map(|p| format!("{} ({:?} tracks, owned {})", p.title, p.track_count, p.owned))).collect(),
                };
                println!("{kind:?}: {} in {:?}; {first:?}", listing.len(), started.elapsed());
            }
            let own = session.own_playlists().await?;
            println!("own playlists: {}", own.len());
        }
        "get" => {
            let path = args.get(1).ok_or_else(|| anyhow!("missing path"))?;
            let v2 = args.iter().any(|a| a == "--v2");
            let params: Vec<(&str, String)> = args[2..].iter().filter_map(|a| a.split_once('=')).map(|(k, v)| (k, v.to_owned())).collect();
            let session = open_session(&args).await?;
            let json = if args.iter().any(|a| a == "--open") {
                let params: Vec<(&str, &str)> = params.iter().map(|(k, v)| (*k, v.as_str())).collect();
                session.get_openapi_json(path, &params).await?
            } else {
                session.get_json(path, v2, &params).await?
            };
            println!("{}", serde_json::to_string_pretty(&json)?);
        }
        "lyrics" => {
            let session = open_session(&args).await?;
            let id: u64 = args.get(1).context("lyrics <track id>")?.parse()?;
            match session.lyrics(id).await? {
                Some(text) => println!("{} lines:
{}", text.lines().count(), text.lines().take(6).collect::<Vec<_>>().join("
")),
                None => println!("no lyrics"),
            }
        }
        "folder-make" => {
            // Writes to the account: an empty folder at the top. Remove it with folder-remove.
            let session = open_session(&args).await?;
            let name = args.get(1).context("folder-make <name>")?;
            println!("{}", session.create_folder(name).await?.id);
        }
        "folder-remove" => {
            let session = open_session(&args).await?;
            session.remove_folder(args.get(1).context("folder-remove <id>")?).await?;
            println!("removed");
        }
        "playlist-make" => {
            // Writes to the account: a playlist of its own for a probe. Remove it with playlist-delete.
            let session = open_session(&args).await?;
            let name = args.get(1).context("playlist-make <name> [track ids]")?;
            let ids: Vec<u64> = args[2..].iter().filter_map(|a| a.parse().ok()).collect();
            let made = session.create_playlist(name).await?;
            if !ids.is_empty() {
                session.add_to_playlist(&made.uuid, &ids).await?;
            }
            println!("{}", made.uuid);
        }
        "playlist-delete" => {
            let session = open_session(&args).await?;
            session.delete_playlist(args.get(1).context("playlist-delete <uuid>")?).await?;
            println!("deleted");
        }
        "folder-test" => {
            // Writes to the account, with a playlist and a folder of its own, both removed again:
            // move the playlist in, list, rename, then remove the folder with it inside.
            use tidality_core::{CollectionKind, Entry, Listing, PageRef};
            let session = open_session(&args).await?;
            let playlist = session.create_playlist("Tidality test").await?;
            let folder = session.create_folder("Tidality test").await?;
            println!("made playlist {} and folder {}", playlist.uuid, folder.id);
            async fn top(session: &tidality_core::Session) -> Result<(Vec<tidality_core::FolderItem>, Vec<tidality_core::PlaylistItem>)> {
                match session.collection(CollectionKind::Playlists).await? {
                    Listing::Playlists { folders, playlists } => Ok((folders, playlists)),
                    _ => bail!("not a playlist listing"),
                }
            }
            let run = async {
                session.move_to_folder(std::slice::from_ref(&playlist.uuid), Some(&folder.id)).await?;
                let page = session.page(&PageRef::Folder(folder.clone())).await?;
                let inside: Vec<String> = page.sections.iter().flat_map(|s| &s.entries).map(|e| match e {
                    Entry::Playlist(p) => format!("playlist {} ({:?} tracks, owned {})", p.title, p.track_count, p.owned),
                    other => format!("{other:?}"),
                }).collect();
                println!("inside the folder: {inside:?}");
                let (folders, playlists) = top(&session).await?;
                println!("top: folders {:?}; test playlist at the top: {}", folders.iter().map(|f| (&f.name, f.count)).collect::<Vec<_>>(), playlists.iter().any(|p| p.uuid == playlist.uuid));
                session.rename_folder(&folder.id, "Tidality test 2").await?;
                let (folders, _) = top(&session).await?;
                println!("after renaming: {:?}", folders.iter().map(|f| &f.name).collect::<Vec<_>>());
                session.move_to_folder(std::slice::from_ref(&playlist.uuid), None).await?;
                let (folders, playlists) = top(&session).await?;
                println!("moved back out: folder count {:?}, at the top: {}", folders.iter().map(|f| f.count).collect::<Vec<_>>(), playlists.iter().any(|p| p.uuid == playlist.uuid));
                session.move_to_folder(std::slice::from_ref(&playlist.uuid), Some(&folder.id)).await?;
                session.remove_folder(&folder.id).await?;
                let (folders, playlists) = top(&session).await?;
                let own = session.own_playlists().await?;
                println!(
                    "removed the folder with the playlist inside: folders left {}, playlist at the top {}, playlist still among own playlists {}",
                    folders.len(),
                    playlists.iter().any(|p| p.uuid == playlist.uuid),
                    own.iter().any(|p| p.uuid == playlist.uuid)
                );
                anyhow::Ok(())
            }
            .await;
            // Clean up whatever is left, whatever happened.
            let _ = session.remove_folder(&folder.id).await;
            match session.delete_playlist(&playlist.uuid).await {
                Ok(()) => println!("test playlist deleted"),
                Err(e) => println!("deleting the test playlist: {e}"),
            }
            run?;
        }
        "whoami" => {
            let session = open_session(&args).await?;
            let (kind, best) = session.subscription().await?;
            println!("Subscription: {kind}, highest sound quality: {best}");
        }
        "lyrics-search" => {
            let query = args.get(1).context("lyrics-search <words>")?.clone();
            let session = std::sync::Arc::new(open_session(&args).await?);
            let genius = tidality_core::lyrics_search::genius::Genius::new().map_err(|e| anyhow!("{e:?}"))?;
            let searcher = tidality_core::lyrics_search::LyricsSearcher::new(
                std::sync::Arc::new(genius),
                tidality_core::LyricsOrigin::Genius,
            );
            let started = std::time::Instant::now();
            let hits = searcher
                .search(&query, std::sync::Arc::new(Finder(session)))
                .await
                .map_err(|e| anyhow!("{e:?}"))?;
            println!("{} matches in {:.1} s", hits.len(), started.elapsed().as_secs_f64());
            for h in hits {
                let t = &h.track;
                let artists = t.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
                println!(
                    "{}  {}{} by {} on {} (score {:.2})",
                    t.id,
                    t.title,
                    t.version.as_deref().map(|v| format!(" ({v})")).unwrap_or_default(),
                    artists,
                    t.album.as_deref().unwrap_or("?"),
                    h.score
                );
            }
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
        "inspect" => {
            let tier = args
                .get(1)
                .and_then(|t| Quality::from_api_name(&t.to_ascii_uppercase()))
                .ok_or_else(|| anyhow!("tier must be LOW, HIGH, LOSSLESS or HI_RES_LOSSLESS"))?;
            let session = open_session(&args).await?;
            for id in args[2..].iter().take_while(|a| !a.starts_with("--")) {
                let id = parse_track_id(Some(id))?;
                let info = session.playback_info(id, tier).await?;
                let manifest = tidality_player::Manifest::parse(&info.manifest_mime_type, &info.manifest)?;
                let source = tidality_player::open_source(&manifest, reqwest::Client::new()).await?;
                let format = source.format().describe();
                let (mut source, slot) = tidality_player::inspect(source);
                let Some(slot) = slot else {
                    println!("{id}: {format}: not lossless, not checked");
                    continue;
                };
                let t = std::time::Instant::now();
                let probe = slot.clone();
                let seconds = tokio::task::spawn_blocking(move || -> Result<f64> {
                    let mut out = Vec::new();
                    let mut samples = 0u64;
                    while probe.get().is_none() && source.decode_next(&mut out)? {
                        samples += out.len() as u64;
                        out.clear();
                    }
                    let f = source.format();
                    Ok(samples as f64 / f64::from(f.channels) / f64::from(f.sample_rate))
                })
                .await??;
                match slot.get() {
                    Some(i) => println!(
                        "{id}: {format}: {:?} -> {:?} ({seconds:.0} s of audio, {} ms)",
                        i,
                        i.findings(),
                        t.elapsed().as_millis()
                    ),
                    None => println!("{id}: {format}: no result (too short or too quiet)"),
                }
            }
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
            let prefs = tidality_player::OutputPrefs {
                device: arg_value(&args, "--device"),
            };
            play::run(&session, id, tier, volume, &prefs, &script, seconds.map(Duration::from_secs)).await?;
        }
        "devices" => {
            for name in tidality_player::output_devices() {
                println!("{name}");
            }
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
