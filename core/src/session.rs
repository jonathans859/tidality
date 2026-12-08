use std::time::{SystemTime, UNIX_EPOCH};

use tidlers::{
    TidalClient, TidalError,
    auth::TidalAuth,
    client::models::{
        playback::AssetPresentation, playlist::PlaylistMedia, track::Track,
        track::config::TrackPlaybackInfoConfig, track::playback::JsonTrackManifest,
    },
};

use crate::catalog::{self, AlbumItem, ArtistItem, Container, PlaylistItem, SearchResults, TrackItem};
use crate::{Credentials, Quality};

/// Refresh the access token when less than this many seconds are left.
const REFRESH_MARGIN_SECS: u64 = 300;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoginKind {
    DeviceCode,
    Pkce,
}

/// What the user needs to finish a device-code login.
#[derive(Debug, Clone)]
pub struct DeviceLogin {
    /// Full link with the code filled in, e.g. `https://link.tidal.com/ABCDE`.
    pub url: String,
    pub user_code: String,
    device_code: String,
    expires_in: u64,
    interval: u64,
}

#[derive(Debug, Clone)]
pub struct TrackSummary {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub album: Option<String>,
    pub duration_secs: u64,
    /// Best tier TIDAL lists for the track, e.g. `LOSSLESS`.
    pub audio_quality: String,
    /// Extra tags such as `HIRES_LOSSLESS`.
    pub media_tags: Vec<String>,
}

/// Playback info for one track at one requested tier.
///
/// Manifest interpretation lives in the player crate; this is the raw data.
#[derive(Debug, Clone)]
pub struct PlaybackInfo {
    pub track_id: u64,
    pub requested: Quality,
    /// The tier TIDAL actually granted (it falls back on its own).
    pub granted: Option<Quality>,
    pub granted_raw: String,
    pub manifest_mime_type: String,
    /// Base64-decoded manifest: JSON for direct files, MPD XML for DASH.
    pub manifest: String,
    pub bit_depth: Option<u32>,
    pub sample_rate: Option<u32>,
    pub track_replay_gain: f64,
    pub track_peak_amplitude: f64,
    pub album_replay_gain: f64,
    pub album_peak_amplitude: f64,
}

/// A logged-in (or logging-in) TIDAL session.
pub struct Session {
    pub(crate) client: TidalClient,
}

fn apply_credentials(auth: &mut TidalAuth, creds: &Credentials) {
    auth.client_id = creds.device_code.client_id.clone();
    auth.client_secret = creds.device_code.client_secret.clone();
    auth.pkce_config.client_id = creds.pkce.client_id.clone();
    auth.pkce_config.client_secret = creds.pkce.client_secret.clone();
}

impl Session {
    /// Starts a device-code login. Show `url` (and `user_code`) to the user,
    /// then call [`Session::finish_device_login`].
    pub async fn begin_device_login(creds: &Credentials) -> Result<(Self, DeviceLogin), TidalError> {
        if !creds.device_code.is_set() {
            return Err(TidalError::InvalidArgument(
                "no device-code client id configured".into(),
            ));
        }
        let mut auth = TidalAuth::with_oauth();
        apply_credentials(&mut auth, creds);
        let client = TidalClient::new(&auth);
        let link = client.get_oauth_link().await?;
        let url = if link.verification_uri_complete.starts_with("http") {
            link.verification_uri_complete.clone()
        } else {
            format!("https://{}", link.verification_uri_complete)
        };
        Ok((
            Self { client },
            DeviceLogin {
                url,
                user_code: link.user_code,
                device_code: link.device_code,
                expires_in: link.expires_in,
                interval: link.interval.max(1),
            },
        ))
    }

    /// Polls until the user has approved the device login, or it expires.
    pub async fn finish_device_login(&mut self, login: &DeviceLogin) -> Result<(), TidalError> {
        self.client
            .wait_for_oauth(&login.device_code, login.expires_in, login.interval, None)
            .await?;
        self.client.refresh_user_info().await
    }

    /// Starts a PKCE login. Returns the URL to open in a browser. Persist the
    /// session with [`Session::to_json`] if the redirect is pasted later, as
    /// it holds the code verifier.
    pub fn begin_pkce_login(creds: &Credentials) -> Result<(Self, String), TidalError> {
        if !creds.pkce.is_set() {
            return Err(TidalError::InvalidArgument("no PKCE client id configured".into()));
        }
        let mut auth = TidalAuth::with_pkce();
        apply_credentials(&mut auth, creds);
        let mut client = TidalClient::new(&auth);
        let url = client.initiate_pkce_login()?;
        Ok((Self { client }, url))
    }

    /// Finishes a PKCE login with the URL the browser was redirected to.
    pub async fn finish_pkce_login(&mut self, redirect_url: &str) -> Result<(), TidalError> {
        self.client.finish_pkce_login(redirect_url.trim()).await?;
        self.client.refresh_user_info().await
    }

    pub fn from_json(json: &str) -> Result<Self, serde_json::Error> {
        Ok(Self { client: TidalClient::from_json(json)? })
    }

    pub fn to_json(&self) -> String {
        self.client.get_json()
    }

    pub fn kind(&self) -> LoginKind {
        if self.client.session.auth.pkce_login {
            LoginKind::Pkce
        } else {
            LoginKind::DeviceCode
        }
    }

    pub fn is_logged_in(&self) -> bool {
        self.client.session.auth.access_token.is_some()
    }

    pub fn username(&self) -> Option<&str> {
        self.client.user_info.as_ref().map(|u| u.username.as_str())
    }

    /// The logged-in user's id, once the user has been loaded.
    pub(crate) fn user_id(&self) -> Option<u64> {
        self.client.user_info.as_ref().map(|u| u.user_id)
    }

    /// Refreshes the access token if it expires soon, then reloads the user
    /// (country code is needed for most requests). Returns whether the token
    /// changed, so the caller knows to persist the session.
    pub async fn ensure_fresh(&mut self) -> Result<bool, TidalError> {
        let auth = &self.client.session.auth;
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        let expires_at = match (auth.last_refresh_time, auth.refresh_expiry) {
            (Some(t), Some(e)) => t + e,
            _ => 0,
        };
        let refreshed = if now + REFRESH_MARGIN_SECS >= expires_at {
            self.client.refresh_access_token(true).await?
        } else {
            false
        };
        if refreshed || self.client.user_info.is_none() {
            self.client.refresh_user_info().await?;
        }
        Ok(refreshed)
    }

    /// Any GET as JSON, for the spike's look at endpoints before they're used.
    pub async fn get_json(&self, path: &str, v2: bool, params: &[(&str, String)]) -> Result<serde_json::Value, TidalError> {
        self.client.get_any_json(path, v2, params).await
    }

    /// A track's lyrics as plain text; `None` when TIDAL has none.
    pub async fn lyrics(&self, track: u64) -> Result<Option<String>, TidalError> {
        match self.client.get_track_lyrics(track.to_string()).await {
            Ok(found) => Ok(found
                .lyrics
                .filter(|l| !l.trim().is_empty())
                .or_else(|| found.subtitles.as_deref().map(unsynced).filter(|l| !l.trim().is_empty()))
                .map(|l| l.trim().to_owned())),
            Err(TidalError::NotFound) => Ok(None),
            Err(e) => Err(e),
        }
    }

    /// Any OpenAPI v2 GET as JSON, likewise.
    pub async fn get_openapi_json(&self, path: &str, params: &[(&str, &str)]) -> Result<serde_json::Value, TidalError> {
        self.client.openapi_get_path(path, params).await
    }

    /// Subscription type and the highest sound quality it allows.
    pub async fn subscription(&self) -> Result<(String, String), TidalError> {
        let s = self.client.subscription().await?;
        Ok((s.subscription.subscription_type, s.highest_sound_quality))
    }

    pub async fn track(&self, id: u64) -> Result<TrackSummary, TidalError> {
        let t = self.client.get_track(id.to_string()).await?;
        Ok(TrackSummary {
            id: t.id,
            title: t.title,
            artist: t.artist.name,
            album: t.album.map(|a| a.title),
            duration_secs: t.duration,
            audio_quality: t.audio_quality,
            media_tags: t.media_metadata.map(|m| m.tags).unwrap_or_default(),
        })
    }

    pub async fn search_tracks(&self, query: &str, limit: u32) -> Result<Vec<TrackSummary>, TidalError> {
        use tidlers::client::models::search::config::{SearchConfig, SearchType};
        let r = self
            .client
            .search(SearchConfig {
                query: query.to_string(),
                include_contributors: false,
                include_did_you_mean: false,
                include_user_playlists: false,
                supports_user_data: false,
                types: vec![SearchType::Tracks],
                limit,
                offset: 0,
            })
            .await?;
        Ok(r.tracks
            .map(|t| t.items)
            .unwrap_or_default()
            .into_iter()
            .map(|t| TrackSummary {
                id: t.id,
                title: t.title,
                artist: t.artists.first().and_then(|a| a.name.clone()).unwrap_or_default(),
                album: t.album.map(|a| a.title),
                duration_secs: t.duration,
                audio_quality: t.audio_quality.unwrap_or_default(),
                media_tags: t.media_metadata.map(|m| m.tags).unwrap_or_default(),
            })
            .collect())
    }

    pub async fn playback_info(&self, id: u64, quality: Quality) -> Result<PlaybackInfo, TidalError> {
        let config = TrackPlaybackInfoConfig {
            audio_quality: Some(quality.to_tidlers()),
            playback_mode: None,
            asset_presentation: Some(AssetPresentation::Full),
            // The player has no E-AC-3 decoder, and the device-code login otherwise gets a
            // Dolby Atmos track's Atmos mix at every quality.
            immersive_audio: Some(false),
        };
        let r = self
            .client
            .get_track_postpaywall_playback_info(id.to_string(), Some(config))
            .await?;
        let manifest = match (r.manifest_raw, r.manifest) {
            (Some(raw), _) => raw,
            (None, Some(json)) => json_manifest_string(&json),
            (None, None) => String::new(),
        };
        Ok(PlaybackInfo {
            track_id: r.track_id,
            requested: quality,
            granted: Quality::from_api_name(&r.audio_quality),
            granted_raw: r.audio_quality,
            manifest_mime_type: r.manifest_mime_type,
            manifest,
            bit_depth: r.bit_depth,
            sample_rate: r.sample_rate,
            track_replay_gain: r.track_replay_gain,
            track_peak_amplitude: r.track_peak_amplitude,
            album_replay_gain: r.album_replay_gain,
            album_peak_amplitude: r.album_peak_amplitude,
        })
    }
}

/// Most tracks one listing loads. Beyond it the list is cut off, not paged.
const MAX_LISTING: u32 = 500;
/// The API's largest page.
const PAGE: u32 = 100;

impl Session {
    /// Searches tracks, albums, artists and playlists in one request.
    pub async fn search(&self, query: &str, limit: u32) -> Result<SearchResults, TidalError> {
        use tidlers::client::models::search::config::{SearchConfig, SearchType};
        let r = self
            .client
            .search(SearchConfig {
                query: query.to_string(),
                include_contributors: false,
                include_did_you_mean: false,
                include_user_playlists: false,
                supports_user_data: false,
                types: vec![SearchType::Tracks, SearchType::Albums, SearchType::Artists, SearchType::Playlists],
                limit,
                offset: 0,
            })
            .await?;
        let names = search_artists;
        let me = self.user_id();
        Ok(SearchResults {
            query: query.to_string(),
            tracks: r.tracks.map(|s| s.items).unwrap_or_default().into_iter().map(search_track).collect(),
            albums: r
                .albums
                .map(|s| s.items)
                .unwrap_or_default()
                .into_iter()
                .map(|a| AlbumItem {
                    id: a.id,
                    artists: names(&a.artists),
                    year: catalog::year(a.release_date.as_deref()),
                    hires: catalog::has_hires(a.media_metadata.as_ref().map(|m| m.tags.as_slice())),
                    title: a.title,
                    version: catalog::version(a.version),
                    track_count: a.number_of_tracks,
                    explicit: a.explicit.unwrap_or(false),
                })
                .collect(),
            artists: r
                .artists
                .map(|s| s.items)
                .unwrap_or_default()
                .into_iter()
                .map(|a| ArtistItem { id: a.id, name: a.name })
                .collect(),
            playlists: r
                .playlists
                .map(|s| s.items)
                .unwrap_or_default()
                .into_iter()
                .map(|p| PlaylistItem {
                    owned: me.is_some() && p.user_id == me,
                    uuid: p.uuid,
                    title: p.title,
                    track_count: p.number_of_tracks,
                })
                .collect(),
        })
    }

    /// Searches tracks only, for finding one song.
    pub async fn search_track_items(&self, query: &str, limit: u32) -> Result<Vec<TrackItem>, TidalError> {
        use tidlers::client::models::search::config::{SearchConfig, SearchType};
        let r = self
            .client
            .search(SearchConfig {
                query: query.to_string(),
                include_contributors: false,
                include_did_you_mean: false,
                include_user_playlists: false,
                supports_user_data: false,
                types: vec![SearchType::Tracks],
                limit,
                offset: 0,
            })
            .await?;
        Ok(r.tracks.map(|s| s.items).unwrap_or_default().into_iter().map(search_track).collect())
    }

    /// The tracks a container opens to: an album's, a playlist's (videos left out), or an
    /// artist's top tracks.
    pub async fn container_tracks(&self, container: &Container) -> Result<Vec<TrackItem>, TidalError> {
        Ok(self.container_tracks_at(container).await?.0)
    }

    /// As [`Session::container_tracks`], with each track's position in the container:
    /// a playlist's videos count in it, though they aren't listed.
    pub async fn container_tracks_at(&self, container: &Container) -> Result<(Vec<TrackItem>, Vec<usize>), TidalError> {
        let mut out = Vec::new();
        let mut positions = Vec::new();
        match container {
            Container::Album(album) => {
                let mut offset = 0;
                loop {
                    let page = self.client.get_album_items(album.id.to_string(), Some(PAGE), Some(offset)).await?;
                    let got = page.items.len() as u32;
                    out.extend(page.items.into_iter().map(|e| track_item(e.item)));
                    offset += got;
                    if got == 0 || offset >= page.total_number_of_items.max(0) as u32 || offset >= MAX_LISTING {
                        break;
                    }
                }
            }
            Container::Playlist(playlist) => {
                let mut offset = 0;
                loop {
                    let page = self
                        .client
                        .get_playlist_items(playlist.uuid.as_str(), Some(PAGE), Some(offset), None, None)
                        .await?;
                    let got = page.items.len() as u32;
                    for (i, item) in page.items.into_iter().enumerate() {
                        if let PlaylistMedia::Track(t) = item.item {
                            positions.push(offset as usize + i);
                            out.push(track_item(t));
                        }
                    }
                    offset += got;
                    if got == 0 || u64::from(offset) >= page.total_number_of_items || offset >= MAX_LISTING {
                        break;
                    }
                }
            }
            Container::Mix(mix) => {
                let mut offset = 0;
                loop {
                    let page = self.client.get_mix_tracks(mix.id.clone(), Some(PAGE), Some(offset)).await?;
                    let got = page.items.len() as u32;
                    out.extend(page.items.into_iter().map(track_item));
                    offset += got;
                    if got == 0 || offset >= page.total_number_of_items || offset >= MAX_LISTING {
                        break;
                    }
                }
            }
            Container::Artist(artist) => {
                let page = self.client.get_artist_tracks(artist.id.to_string(), Some(PAGE), Some(0)).await?;
                out.extend(page.items.into_iter().map(track_item));
            }
        }
        if positions.len() != out.len() {
            positions = (0..out.len()).collect();
        }
        Ok((out, positions))
    }
}

pub(crate) fn track_item(t: Track) -> TrackItem {
    let mut artists: Vec<ArtistItem> = t.artists.iter().map(|a| ArtistItem { id: a.id, name: a.name.clone() }).collect();
    if artists.is_empty() {
        artists.push(ArtistItem { id: t.artist.id, name: t.artist.name.clone() });
    }
    TrackItem {
        id: t.id,
        artists,
        album_id: t.album.as_ref().and_then(|a| u64::try_from(a.id).ok()),
        album: t.album.map(|a| a.title),
        hires: catalog::has_hires(t.media_metadata.as_ref().map(|m| m.tags.as_slice())),
        title: t.title,
        version: catalog::version(t.version),
        duration_secs: t.duration,
        track_number: Some(t.track_number).filter(|n| *n > 0),
        audio_quality: t.audio_quality,
        explicit: t.explicit,
        streamable: t.allow_streaming && t.stream_ready,
    }
}

fn json_manifest_string(m: &JsonTrackManifest) -> String {
    serde_json::json!({
        "mimeType": m.mime_type,
        "codecs": m.codecs,
        "encryptionType": m.encryption_type,
        "urls": m.urls,
    })
    .to_string()
}

fn search_artists(a: &[tidlers::client::models::search::SearchArtistSummary]) -> Vec<ArtistItem> {
    a.iter().filter_map(|a| Some(ArtistItem { id: a.id.unwrap_or(0), name: a.name.clone()? })).collect()
}

fn search_track(t: tidlers::client::models::search::SearchTrackHit) -> TrackItem {
    TrackItem {
        id: t.id,
        artists: search_artists(&t.artists),
        album_id: t.album.as_ref().map(|a| a.id),
        album: t.album.map(|a| a.title),
        hires: catalog::has_hires(t.media_metadata.as_ref().map(|m| m.tags.as_slice())),
        title: t.title,
        version: catalog::version(t.version),
        duration_secs: t.duration,
        track_number: t.track_number,
        audio_quality: t.audio_quality.unwrap_or_default(),
        explicit: t.explicit,
        streamable: t.allow_streaming.unwrap_or(true) && t.stream_ready.unwrap_or(true),
    }
}

/// Synced lyrics (`[00:04.09] line`) without their times.
fn unsynced(lrc: &str) -> String {
    lrc.lines()
        .map(|line| match line.strip_prefix('[').and_then(|l| l.split_once(']')) {
            Some((time, text)) if time.contains(':') => text.trim_start(),
            _ => line,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[cfg(test)]
mod lyrics_tests {
    #[test]
    fn unsynced_drops_times() {
        assert_eq!(super::unsynced("[00:04.09] First\n[00:06.10] \n[01:02.00] Second"), "First\n\nSecond");
    }
}
