//! Port of `main/services/image-generation/credential-view.ts`: a namespaced view over the shared
//! encrypted credential store.

use std::sync::Arc;

use aiden_core::utf16_prefix;
use aiden_secrets::pi_store::{
    Credential, CredentialInfo, EncryptedPiCredentialStore, IMAGE_CREDENTIAL_PREFIX, Modifier,
    image_credential_stored_id, is_image_generation_provider_id,
};
use aiden_secrets::{AbortSignal, SecretsError};

/// Pi's `CredentialStore`.
pub trait CredentialStore: Send + Sync {
    /// The credential stored under `id`.
    fn read(&self, id: &str, signal: Option<&AbortSignal>) -> Result<Option<Credential>, SecretsError>;
    /// Every stored id and its credential type.
    fn list(&self, signal: Option<&AbortSignal>) -> Result<Vec<CredentialInfo>, SecretsError>;
    /// A serialized read-modify-write of `id`.
    fn modify(
        &self,
        id: &str,
        modifier: Modifier,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<Credential>, SecretsError>;
    /// Remove `id`.
    fn delete(&self, id: &str, signal: Option<&AbortSignal>) -> Result<(), SecretsError>;
}

impl CredentialStore for EncryptedPiCredentialStore {
    fn read(&self, id: &str, signal: Option<&AbortSignal>) -> Result<Option<Credential>, SecretsError> {
        Self::read(self, id, signal)
    }

    fn list(&self, signal: Option<&AbortSignal>) -> Result<Vec<CredentialInfo>, SecretsError> {
        Self::list(self, signal)
    }

    fn modify(
        &self,
        id: &str,
        modifier: Modifier,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<Credential>, SecretsError> {
        Self::modify(self, id, modifier, signal)
    }

    fn delete(&self, id: &str, signal: Option<&AbortSignal>) -> Result<(), SecretsError> {
        Self::delete(self, id, signal)
    }
}

/// `createImageCredentialView`: provider id `p` maps to `aiden-internal:image-gen:<p>`, only the
/// three image providers have a slot, and every other stored credential is invisible. An image key
/// can never authorize chat, and a chat key such as `openrouter` can never be read here.
#[derive(Clone)]
pub struct ImageCredentials {
    base: Arc<dyn CredentialStore>,
}

fn slot(provider_id: &str) -> Result<String, SecretsError> {
    if is_image_generation_provider_id(provider_id) {
        return Ok(image_credential_stored_id(provider_id));
    }
    let shown = utf16_prefix(provider_id, 64);
    Err(SecretsError::msg(format!("Image generation has no credential slot for \"{shown}\".")))
}

impl ImageCredentials {
    /// The view over the shared store.
    pub fn new(base: Arc<dyn CredentialStore>) -> Self {
        Self { base }
    }
}

impl CredentialStore for ImageCredentials {
    fn read(&self, id: &str, signal: Option<&AbortSignal>) -> Result<Option<Credential>, SecretsError> {
        if !is_image_generation_provider_id(id) {
            return Ok(None);
        }
        self.base.read(&image_credential_stored_id(id), signal)
    }

    fn list(&self, signal: Option<&AbortSignal>) -> Result<Vec<CredentialInfo>, SecretsError> {
        let stored = self.base.list(signal)?;
        Ok(stored
            .into_iter()
            .filter_map(|info| {
                let provider_id = info.provider_id.strip_prefix(IMAGE_CREDENTIAL_PREFIX)?.to_owned();
                is_image_generation_provider_id(&provider_id)
                    .then_some(CredentialInfo { provider_id, credential_type: info.credential_type })
            })
            .collect())
    }

    fn modify(
        &self,
        id: &str,
        modifier: Modifier,
        signal: Option<&AbortSignal>,
    ) -> Result<Option<Credential>, SecretsError> {
        self.base.modify(&slot(id)?, modifier, signal)
    }

    fn delete(&self, id: &str, signal: Option<&AbortSignal>) -> Result<(), SecretsError> {
        self.base.delete(&slot(id)?, signal)
    }
}
