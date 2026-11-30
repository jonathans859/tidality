//! The login's tokens in the system's credential store: Windows Credential Manager, or the
//! macOS keychain. `session.json` keeps the rest (which client, the user's id and country),
//! with the two tokens taken out.
//!
//! Each config folder has an entry of its own, so a portable copy, or a test copy with its
//! own folder, never signs the main one out. Where there's no store, or it refuses, the
//! tokens stay in the file as before, and the log says why.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use keyring_core::{CredentialStore, Entry};
use serde_json::{Value, json};

const SERVICE: &str = "Tidality";
/// Where tidlers keeps the tokens in its JSON.
const TOKENS: [&str; 2] = ["/session/auth/access_token", "/session/auth/refresh_token"];

/// A short, stable name for a config folder: an FNV-1a hash of its path, lowercased, as
/// Windows paths ignore case. The store's entry and the single-instance doorbell use it.
pub fn config_key(dir: &Path) -> String {
    let path = dir.to_string_lossy().to_lowercase();
    let hash = path.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("{hash:016x}")
}

fn store() -> Option<&'static Arc<CredentialStore>> {
    static STORE: OnceLock<Option<Arc<CredentialStore>>> = OnceLock::new();
    STORE
        .get_or_init(|| {
            #[cfg(target_os = "windows")]
            let store = windows_native_keyring_store::Store::new().map(|s| s as Arc<CredentialStore>);
            #[cfg(target_os = "macos")]
            let store = apple_native_keyring_store::keychain::Store::new().map(|s| s as Arc<CredentialStore>);
            #[cfg(not(any(target_os = "windows", target_os = "macos")))]
            let store: keyring_core::Result<Arc<CredentialStore>> =
                Err(keyring_core::Error::NotSupportedByStore("no credential store on this system".into()));
            store.inspect_err(|e| tracing::warn!("no credential store, the login stays in session.json: {e}")).ok()
        })
        .as_ref()
}

pub(crate) struct Vault {
    user: String,
}

impl Vault {
    pub fn new(dir: &Path) -> Self {
        Self { user: format!("login-{}", config_key(dir)) }
    }

    fn entry(&self) -> keyring_core::Result<Entry> {
        let store = store().ok_or(keyring_core::Error::NoDefaultStore)?;
        Entry::new_in_store(store, SERVICE, &self.user)
    }

    /// Moves the tokens out of a session's JSON into the store, and returns the JSON to
    /// write to the file. When the store fails, the tokens stay in.
    pub fn seal(&self, json: &str) -> String {
        let Ok(mut v) = serde_json::from_str::<Value>(json) else { return json.to_owned() };
        let tokens: Vec<Value> = TOKENS.iter().map(|p| v.pointer(p).cloned().unwrap_or(Value::Null)).collect();
        if tokens.iter().all(Value::is_null) {
            return json.to_owned();
        }
        let secret = json!({ "access_token": tokens[0], "refresh_token": tokens[1] }).to_string();
        match self.entry().and_then(|e| e.set_secret(secret.as_bytes())) {
            Ok(()) => {
                for p in TOKENS {
                    if let Some(t) = v.pointer_mut(p) {
                        *t = Value::Null;
                    }
                }
                v.to_string()
            }
            Err(e) => {
                tracing::warn!("the credential store refused the login, it stays in session.json: {e}");
                json.to_owned()
            }
        }
    }

    /// Puts the tokens back into a session's JSON read from the file. A file that still
    /// has them (from before the store, or when it failed) is left as it is.
    pub fn open(&self, json: &str) -> String {
        let Ok(mut v) = serde_json::from_str::<Value>(json) else { return json.to_owned() };
        if TOKENS.iter().any(|p| v.pointer(p).is_some_and(|t| !t.is_null())) {
            return json.to_owned();
        }
        let secret = match self.entry().and_then(|e| e.get_secret()) {
            Ok(s) => s,
            Err(keyring_core::Error::NoEntry) => return json.to_owned(),
            Err(e) => {
                tracing::warn!("reading the login from the credential store: {e}");
                return json.to_owned();
            }
        };
        let Ok(saved) = serde_json::from_slice::<Value>(&secret) else {
            tracing::warn!("the credential store's login is unreadable");
            return json.to_owned();
        };
        for (p, key) in TOKENS.iter().zip(["access_token", "refresh_token"]) {
            if let Some(t) = v.pointer_mut(p) {
                *t = saved[key].clone();
            }
        }
        v.to_string()
    }

    /// Deletes the stored tokens: logging out.
    pub fn forget(&self) {
        match self.entry().and_then(|e| e.delete_credential()) {
            Ok(()) | Err(keyring_core::Error::NoEntry | keyring_core::Error::NoDefaultStore) => {}
            Err(e) => tracing::warn!("deleting the login from the credential store: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_keys_ignore_case() {
        assert_eq!(config_key(Path::new(r"C:\Users\A\Tidality")), config_key(Path::new(r"c:\users\a\tidality")));
        assert_ne!(config_key(Path::new("a")), config_key(Path::new("b")));
    }

    /// Against the real store, with a throwaway entry.
    #[test]
    #[cfg(any(target_os = "windows", target_os = "macos"))]
    fn tokens_round_trip_through_the_store() {
        let dir = std::env::temp_dir().join(format!("tidality-vault-test-{}", std::process::id()));
        let vault = Vault::new(&dir);
        let json = json!({"user_info": {"userId": 1}, "session": {"auth": {"access_token": "a.b.c", "refresh_token": "r", "user_id": 1}}})
            .to_string();
        let sealed = vault.seal(&json);
        let v: Value = serde_json::from_str(&sealed).unwrap();
        assert!(v.pointer(TOKENS[0]).unwrap().is_null(), "{sealed}");
        assert!(v.pointer(TOKENS[1]).unwrap().is_null());
        let opened: Value = serde_json::from_str(&vault.open(&sealed)).unwrap();
        assert_eq!(opened, serde_json::from_str::<Value>(&json).unwrap());
        vault.forget();
        let forgotten: Value = serde_json::from_str(&vault.open(&sealed)).unwrap();
        assert!(forgotten.pointer(TOKENS[0]).unwrap().is_null());
    }
}
