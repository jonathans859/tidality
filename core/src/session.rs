use std::time::{SystemTime, UNIX_EPOCH};

use tidlers::{
    TidalClient, TidalError,
    auth::TidalAuth,
    client::models::{
        playback::AssetPresentation, track::config::TrackPlaybackInfoConfig,
        track::playback::JsonTrackManifest,
    },
};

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
    client: TidalClient,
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

fn json_manifest_string(m: &JsonTrackManifest) -> String {
    serde_json::json!({
        "mimeType": m.mime_type,
        "codecs": m.codecs,
        "encryptionType": m.encryption_type,
        "urls": m.urls,
    })
    .to_string()
}
