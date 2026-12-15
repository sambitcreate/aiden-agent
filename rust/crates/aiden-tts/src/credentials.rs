//! TTS credential resolution (`main/services/tts/credentials.ts`).

use crate::settings::{TtsCredentialSource, TtsSettingsV1};

/// Internal secret identity for the dedicated TTS key. Never a provider id.
pub const TTS_DEDICATED_SECRET_ID: &str = "aiden-internal:tts-api-key";

pub const MAX_TTS_KEY_LENGTH: usize = 512;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredCredential {
    pub kind: String,
    pub key: Option<String>,
}

pub trait ManagedCredentialReader {
    fn read(&self, provider: &str) -> Result<Option<StoredCredential>, String>;
}

/// Built-in Google credentials are owned by the managed credential store, not custom keys.
pub fn read_saved_google_tts_key(store: &dyn ManagedCredentialReader) -> Result<Option<String>, String> {
    let credential = store.read("google")?;
    let Some(cred) = credential else {
        return Ok(None);
    };
    if cred.kind != "api_key" {
        return Ok(None);
    }
    let Some(key) = cred.key else {
        return Ok(None);
    };
    let trimmed = key.trim();
    if trimmed.is_empty() { Ok(None) } else { Ok(Some(trimmed.to_owned())) }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TtsCredentialResolution {
    Ready { api_key: String, source_label: String },
    SetupRequired,
    SecureStorageUnavailable,
}

pub trait TtsCredentialDeps: Send + Sync {
    fn get_google_key(&self) -> Result<Option<String>, String>;
    fn get_dedicated_key(&self) -> Result<Option<String>, String>;
}

pub fn resolve_tts_credential(
    deps: &dyn TtsCredentialDeps,
    settings: &TtsSettingsV1,
) -> Result<TtsCredentialResolution, String> {
    if settings.credential_source == TtsCredentialSource::Dedicated {
        let key = deps.get_dedicated_key()?;
        return match key.filter(|k| !k.is_empty()) {
            Some(api_key) => Ok(TtsCredentialResolution::Ready { api_key, source_label: "Dedicated key".to_owned() }),
            None => Ok(TtsCredentialResolution::SetupRequired),
        };
    }
    let key = deps.get_google_key()?;
    match key.filter(|k| !k.is_empty()) {
        Some(api_key) => Ok(TtsCredentialResolution::Ready { api_key, source_label: "Saved Google key".to_owned() }),
        None => Ok(TtsCredentialResolution::SetupRequired),
    }
}
