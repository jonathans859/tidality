//! Updates, through ship-shape, from the GitHub releases of jonathans859/tidality.
//!
//! A release carries `tidality.zip` (portable), `tidality_setup.exe` and `tidality.dmg`,
//! each with a minisign signature that must check out against [`PUBLIC_KEY`] before
//! anything is installed. `cargo xtask package` makes and signs them.
//!
//! At start, a check runs quietly on a thread; an update found is offered in a dialog once
//! the window isn't busy (see `ui`). "Check for updates" asks out loud, and also says when
//! there's nothing new or the check failed.

use std::sync::Arc;
use std::sync::mpsc::Sender;
use std::thread;
use std::time::Duration;

use ship_shape::{UpdateCheckOutcome, UpdateError, UpdaterConfig};
use tidality_core::UpdateChannel;

use crate::strings as s;

const REPO: &str = "jonathans859/tidality";
/// Release asset names start with this.
const ASSET_NAME: &str = "tidality";
/// The public half of the key releases are signed with (`cargo xtask keygen`).
const PUBLIC_KEY: &str = "RWTotYT6gePiMO+rIsR9Lb2tOXmQdUYtdVgmk1WDxLAojSjjsaOk4nNr";
/// Waits before checking again when the network isn't up yet, as at sign-in.
const RETRIES: [u64; 4] = [5, 10, 15, 30];

/// The commit this build is from, as the development channel knows it.
pub const COMMIT: &str = env!("TIDALITY_COMMIT_HASH");
pub const SHORT_COMMIT: &str = env!("TIDALITY_SHORT_HASH");

pub fn config(kind: homeport::InstallKind) -> Arc<UpdaterConfig> {
    Arc::new(
        UpdaterConfig::new(REPO, ASSET_NAME, s::APP_NAME, PUBLIC_KEY, env!("CARGO_PKG_VERSION"))
            .with_commit(COMMIT)
            .with_install_kind(kind.into()),
    )
}

pub fn channel(channel: UpdateChannel) -> ship_shape::UpdateChannel {
    match channel {
        UpdateChannel::Stable => ship_shape::UpdateChannel::Stable,
        UpdateChannel::Development => ship_shape::UpdateChannel::Dev,
    }
}

/// Looks for an update on a thread, and sends `found` the new version if there is one.
/// Says nothing otherwise: it's only in the log.
pub fn check_quietly<T: Send + 'static>(
    config: Arc<UpdaterConfig>,
    channel: UpdateChannel,
    tx: Sender<T>,
    found: impl Fn(String) -> T + Send + 'static,
) {
    let channel = self::channel(channel);
    let spawned = thread::Builder::new().name("tidality-update-check".into()).spawn(move || {
        let mut waits = RETRIES.iter();
        loop {
            match ship_shape::check_for_updates(&config, channel) {
                Ok(UpdateCheckOutcome::UpdateAvailable(update)) => {
                    tracing::info!("update available: {}", update.latest_version);
                    let _ = tx.send(found(version_name(&update.latest_version)));
                    return;
                }
                Ok(UpdateCheckOutcome::UpToDate(latest)) => {
                    tracing::info!("up to date (latest {latest})");
                    return;
                }
                Err(UpdateError::Network(e)) => match waits.next() {
                    Some(secs) => {
                        tracing::info!("update check: no network ({e}), trying again in {secs} s");
                        thread::sleep(Duration::from_secs(*secs));
                    }
                    None => {
                        tracing::warn!("update check: no network ({e})");
                        return;
                    }
                },
                Err(e) => {
                    tracing::warn!("update check: {e}");
                    return;
                }
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!("update check: {e}");
    }
}

/// A release tag (`v1.2.0`) or development build (`dev-abc1234`) as it's spoken.
fn version_name(tag: &str) -> String {
    tag.strip_prefix('v').unwrap_or(tag).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tags_lose_their_v() {
        assert_eq!(version_name("v1.2.0"), "1.2.0");
        assert_eq!(version_name("dev-abc1234"), "dev-abc1234");
    }

    #[test]
    fn the_public_key_decodes() {
        // ship-shape reads it with minisign-verify; a typo would fail every update.
        minisign_verify::PublicKey::from_base64(PUBLIC_KEY).unwrap();
    }

    /// Checks a packaged file's signature against the app's key, as the updater will:
    /// `RELEASE_FILE=target/dist/tidality.zip cargo test --release -p tidality release_signature -- --ignored`
    #[test]
    #[ignore = "needs RELEASE_FILE, a signed package"]
    fn release_signature() {
        let file = std::env::var("RELEASE_FILE").expect("RELEASE_FILE");
        let key = minisign_verify::PublicKey::from_base64(PUBLIC_KEY).unwrap();
        let signature = std::fs::read_to_string(format!("{file}.minisig")).expect("the .minisig beside it");
        let signature = minisign_verify::Signature::decode(&signature).unwrap();
        key.verify(&std::fs::read(&file).unwrap(), &signature, false).expect("signed with the app's key");
    }
}
