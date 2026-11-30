use serde::{Deserialize, Serialize};

/// One OAuth client: id plus secret.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClientPair {
    pub client_id: String,
    #[serde(default)]
    pub client_secret: String,
}

impl ClientPair {
    pub fn is_set(&self) -> bool {
        !self.client_id.trim().is_empty()
    }
}

/// The client credentials Tidality logs in with.
///
/// TIDAL uses different clients for the two login flows: the device-code
/// client (a TV/limited-input client) and the PKCE client (the Android app's
/// client, needed for Hi-Res). Both are user-configurable and stored in the
/// config folder, never compiled in.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Credentials {
    #[serde(default)]
    pub device_code: ClientPair,
    #[serde(default)]
    pub pkce: ClientPair,
}

impl Credentials {
    /// The credentials that the `tidlers` library itself falls back to.
    ///
    /// Tidality doesn't use these silently. This exists so the user can
    /// explicitly copy them into the config file as a starting point, and
    /// replace them when TIDAL rotates them.
    pub fn tidlers_defaults() -> Self {
        let auth = tidlers::auth::TidalAuth::new();
        Self {
            device_code: ClientPair {
                client_id: auth.client_id.clone(),
                client_secret: auth.client_secret.clone(),
            },
            pkce: ClientPair {
                client_id: auth.pkce_config.client_id.clone(),
                client_secret: auth.pkce_config.client_secret.clone(),
            },
        }
    }
}
