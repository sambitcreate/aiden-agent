//! Pi `auth/resolve.js` and `Models.getAuth` (`@earendil-works/pi-ai` `models.js`): per-request
//! auth resolution for one provider, rotating a stored OAuth credential that expires within five
//! minutes under the credential-store lock.
//!
//! Cancellation follows Pi: the caller's signal only stops the caller waiting. Once a refresh has
//! started the provider may already have rotated the refresh token, so the refresh and its
//! persistence run to completion on their own thread; otherwise a cancelled turn could discard the
//! only valid refresh token (`refreshStoredOAuthCredential`).
//!
//! [`EncryptedPiCredentials`] adapts Aiden's encrypted Pi credential file
//! ([`aiden_secrets::pi_store::EncryptedPiCredentialStore`]) to Pi's [`CredentialStore`], running
//! the modifier while the store holds its per-provider lock, exactly as Pi's `modify(id, fn)`.

use std::sync::{Arc, mpsc};

use aiden_json::Value;
use aiden_secrets::SecretsError;
use aiden_secrets::pi_store::EncryptedPiCredentialStore;

use crate::pi_catalog_refresh::{CredentialStore, PiModelsRegistry, race_with_abort};
use crate::pi_remote_catalog::{
    AuthConfig, AuthContext, CancelToken, CatalogProvider, Credential, OAuthAuth, PiError, credential_expires,
    credential_key, credential_type,
};

/// `DEFAULT_OAUTH_MINIMUM_VALIDITY_MS`: tokens with less than five minutes left are refreshed.
pub const DEFAULT_OAUTH_MINIMUM_VALIDITY_MS: i64 = 5 * 60 * 1000;

/// Pi's `ModelsError` name.
const MODELS_ERROR: &str = "ModelsError";

/// A modifier result that means "leave the credential as it is" (Pi's modifier returning
/// `undefined`): the provider was logged out meanwhile.
const LOGGED_OUT: &str = "AidenPiCredentialLoggedOut";

/// `{ auth, source }`: what `getAuth` resolves for a provider.
#[derive(Debug, Clone, PartialEq)]
pub struct ProviderAuth {
    /// `auth`: `{ apiKey, headers?, ... }` as the provider's `toAuth` / key resolution builds it.
    pub auth: Value,
    /// `source`: `"OAuth"` for a stored OAuth credential, `"ApiKey"` otherwise.
    pub source: &'static str,
}

/// `withCauseDetail`: the message names its cause, unless it already does.
pub(crate) fn with_cause_detail(message: String, cause: &PiError) -> String {
    let detail = match cause.message.trim() {
        "" => cause.name.trim(),
        text => text,
    };
    if detail.is_empty() || message.contains(detail) { message } else { format!("{message}: {detail}") }
}

fn models_error(message: String, cause: Option<PiError>) -> PiError {
    let message = match &cause {
        Some(cause) => with_cause_detail(message, cause),
        None => message,
    };
    PiError { name: MODELS_ERROR.to_owned(), message, cause: cause.map(Box::new) }
}

fn now_ms() -> i64 {
    use aiden_core::Clock;
    aiden_core::SystemClock::new().now_ms()
}

/// `refreshStoredOAuthCredential`: refresh under the credential-store lock and persist before the
/// lock is released. `needs_refresh` is re-checked under the lock, so concurrent callers refresh
/// once. `Ok(None)` when the provider no longer has an OAuth credential (logged out meanwhile).
pub fn refresh_stored_oauth_credential(
    credentials: &dyn CredentialStore,
    provider_id: &str,
    oauth: &OAuthAuth,
    needs_refresh: &(dyn Fn(&Credential) -> bool + Send + Sync),
) -> Result<Option<Credential>, PiError> {
    let result = credentials.modify(provider_id, &|current| {
        let Some(current) = current.filter(|current| credential_type(current) == Some("oauth")) else {
            return Err(PiError::named(LOGGED_OUT, "logged out meanwhile"));
        };
        if !needs_refresh(current) {
            // Another process or request refreshed it: keep it unchanged.
            return Ok(current.clone());
        }
        (oauth.refresh)(current)
            .map_err(|error| models_error(format!("OAuth refresh failed for {provider_id}"), Some(error)))
    });
    match result {
        Ok(post) => Ok((credential_type(&post) == Some("oauth")).then_some(post)),
        Err(error) if error.name == LOGGED_OUT => Ok(None),
        Err(error) if error.name == MODELS_ERROR => Err(error),
        Err(error) => Err(models_error(format!("Credential store modify failed for {provider_id}"), Some(error))),
    }
}

/// `resolveStoredOAuth`: refresh a credential that expires within five minutes, then `toAuth`.
fn resolve_stored_oauth(
    credentials: &dyn CredentialStore,
    provider_id: &str,
    oauth: &OAuthAuth,
    stored: Credential,
) -> Result<Option<ProviderAuth>, PiError> {
    let expires_soon = |credential: &Credential| {
        credential_expires(credential).is_none_or(|expires| now_ms() + DEFAULT_OAUTH_MINIMUM_VALIDITY_MS >= expires)
    };
    let mut credential = stored;
    if expires_soon(&credential) {
        let Some(post) = refresh_stored_oauth_credential(credentials, provider_id, oauth, &expires_soon)? else {
            return Ok(None);
        };
        credential = post;
    }
    let auth = (oauth.to_auth)(&credential)
        .map_err(|error| models_error(format!("OAuth auth derivation failed for {provider_id}"), Some(error)))?;
    Ok(Some(ProviderAuth { auth, source: "OAuth" }))
}

/// An empty key stands for a provider whose own credentials sign each request (AWS, Google Cloud).
fn api_key_auth(key: String) -> ProviderAuth {
    let mut auth = aiden_json::Object::new();
    if !key.is_empty() {
        auth.insert("apiKey", Value::from(key));
    }
    ProviderAuth { auth: Value::Object(auth), source: "ApiKey" }
}

/// `resolveProviderAuth`: a stored credential owns the provider; ambient auth is consulted only
/// when nothing is stored, never after a failed refresh or for a type without a handler.
pub fn resolve_provider_auth(
    auth: Option<&AuthConfig>,
    provider_id: &str,
    auth_context: &AuthContext,
    credentials: &dyn CredentialStore,
) -> Result<Option<ProviderAuth>, PiError> {
    let stored = credentials
        .read(provider_id)
        .map_err(|error| models_error(format!("Credential store read failed for {provider_id}"), Some(error)))?;
    let Some(auth) = auth else { return Ok(None) };
    if let Some(stored) = stored {
        return match credential_type(&stored) {
            Some("oauth") => match &auth.oauth {
                Some(oauth) => resolve_stored_oauth(credentials, provider_id, oauth, stored),
                None => Ok(None),
            },
            // Pi's stored-key resolution hands the stored credential to `apiKey.resolve`; every
            // Aiden built-in resolves a stored key to itself.
            Some("api_key") if auth.api_key.is_some() => {
                Ok(credential_key(&stored).map(|key| api_key_auth(key.to_owned())))
            }
            _ => Ok(None),
        };
    }
    let Some(api_key) = &auth.api_key else { return Ok(None) };
    let resolved = (api_key.resolve)(auth_context)
        .map_err(|error| models_error(format!("API key auth failed for provider {provider_id}"), Some(error)))?;
    Ok(resolved.map(|(key, _credential)| api_key_auth(key)))
}

impl PiModelsRegistry {
    /// `models.getAuth(providerId, { signal })`. An abort rejects the caller at once
    /// (`AbortError`) while a refresh already under way finishes and persists on its own thread.
    pub fn get_auth(
        &self,
        provider_id: &str,
        auth_context: &AuthContext,
        credentials: Arc<dyn CredentialStore>,
        signal: &CancelToken,
    ) -> Result<Option<ProviderAuth>, PiError> {
        signal.check()?;
        let Some(provider) = self.get_provider(provider_id) else { return Ok(None) };
        let context = auth_context.clone();
        let id = provider_id.to_owned();
        race_with_abort(signal, move || {
            let auth = provider_auth(provider.as_ref());
            resolve_provider_auth(auth.as_ref(), &id, &context, credentials.as_ref())
        })
    }
}

fn provider_auth(provider: &dyn CatalogProvider) -> Option<AuthConfig> {
    provider.auth()
}

/// Pi's [`CredentialStore`] over Aiden's encrypted `pi-provider-credentials.json`. `modify` runs
/// its modifier under the store's per-provider lock (a refresh and its write are one critical
/// section, as in Pi), and a modifier that returns the credential unchanged writes nothing.
#[derive(Clone)]
pub struct EncryptedPiCredentials(pub EncryptedPiCredentialStore);

fn secrets_error(error: SecretsError) -> PiError {
    match error {
        SecretsError::Aborted => PiError::named("AbortError", error.to_string()),
        error => PiError::new(error.to_string()),
    }
}

impl CredentialStore for EncryptedPiCredentials {
    fn read(&self, provider_id: &str) -> Result<Option<Credential>, PiError> {
        Ok(self.0.read(provider_id, None).map_err(secrets_error)?.map(Value::Object))
    }

    fn modify(
        &self,
        provider_id: &str,
        modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
    ) -> Result<Credential, PiError> {
        // The store's modifier must own its state, so it hands the locked credential to this
        // thread, which runs `modify` and sends the decision back while the lock is held.
        let (current_tx, current_rx) = mpsc::channel::<Option<aiden_json::Object>>();
        let (decision_tx, decision_rx) = mpsc::channel::<Result<Option<aiden_json::Object>, SecretsError>>();
        let store = self.0.clone();
        let id = provider_id.to_owned();
        std::thread::scope(|scope| {
            let writer = scope.spawn(move || {
                store.modify(
                    &id,
                    Box::new(move |current| {
                        if current_tx.send(current).is_err() {
                            return Err(SecretsError::Aborted);
                        }
                        decision_rx.recv().unwrap_or(Err(SecretsError::Aborted))
                    }),
                    None,
                )
            });
            let outcome = match current_rx.recv() {
                Ok(current) => {
                    let current_value = current.clone().map(Value::Object);
                    match modify(current_value.as_ref()) {
                        Ok(Value::Object(next)) => {
                            let write = (current.as_ref() != Some(&next)).then_some(next);
                            drop(decision_tx.send(Ok(write)));
                            Ok(())
                        }
                        Ok(_) => {
                            drop(decision_tx.send(Err(SecretsError::msg("A provider credential must be an object."))));
                            Err(PiError::new("A provider credential must be an object."))
                        }
                        Err(error) => {
                            drop(decision_tx.send(Err(SecretsError::msg(error.message.clone()))));
                            Err(error)
                        }
                    }
                }
                // The store failed before reaching the modifier; its own error is reported below.
                Err(_) => Ok(()),
            };
            let stored = writer.join().unwrap_or_else(|_| Err(SecretsError::msg("Pi credential write panicked.")));
            outcome?;
            match stored.map_err(secrets_error)? {
                Some(stored) => Ok(Value::Object(stored)),
                None => Err(PiError::named(LOGGED_OUT, "logged out meanwhile")),
            }
        })
    }

    fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
        let mut out = Vec::new();
        for info in self.0.list(None).map_err(secrets_error)? {
            if let Some(credential) = self.0.read(&info.provider_id, None).map_err(secrets_error)? {
                out.push((info.provider_id, Value::Object(credential)));
            }
        }
        Ok(out)
    }

    fn delete(&self, provider_id: &str) -> Result<(), PiError> {
        self.0.delete(provider_id, None).map_err(secrets_error)
    }
}
