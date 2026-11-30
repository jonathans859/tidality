//! The system's media controls: media keys, and the track shown in the volume flyout
//! (Windows) or Now Playing (macOS). Through souvlaki.
//!
//! Its events arrive on a system thread; they are passed down a channel to the GUI thread
//! like the engine's.

use std::time::Duration;

use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use tidality_core::NowPlaying;

pub struct Media {
    controls: MediaControls,
}

impl Media {
    /// `window` is the main window's native handle, which Windows ties the controls to.
    pub fn attach(
        window: *mut std::ffi::c_void,
        on_event: impl Fn(MediaControlEvent) + Send + 'static,
    ) -> Result<Self, String> {
        let config = PlatformConfig { display_name: crate::strings::APP_NAME, dbus_name: "tidality", hwnd: Some(window) };
        let mut controls = MediaControls::new(config).map_err(|e| format!("{e:?}"))?;
        controls
            .attach(on_event)
            .map_err(|e| format!("{e:?}"))?;
        let _ = controls.set_playback(MediaPlayback::Stopped);
        Ok(Self { controls })
    }

    pub fn playing(&mut self, now: &NowPlaying) {
        let artist = crate::strings::artists(&now.track.artists);
        let _ = self.controls.set_metadata(MediaMetadata {
            title: Some(&now.track.title),
            album: now.track.album.as_deref(),
            artist: Some(&artist),
            cover_url: None,
            duration: Some(Duration::from_secs(now.track.duration_secs)),
        });
        let _ = self.controls.set_playback(MediaPlayback::Playing { progress: None });
    }

    pub fn paused(&mut self, paused: bool, at: Option<f64>) {
        let progress = at.map(|s| MediaPosition(Duration::from_secs_f64(s.max(0.0))));
        let _ = self.controls.set_playback(if paused {
            MediaPlayback::Paused { progress }
        } else {
            MediaPlayback::Playing { progress }
        });
    }

    pub fn stopped(&mut self) {
        let _ = self.controls.set_playback(MediaPlayback::Stopped);
    }
}
