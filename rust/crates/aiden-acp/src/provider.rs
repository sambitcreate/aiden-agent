//! Pi provider wrapper backed by an ACP harness (`main/services/acp/provider.ts`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_core::{Clock, SystemClock};
use aiden_pi_ai::{EventStream, Model, SimpleStreamOptions, TranscriptContext};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::errors::AcpHarnessError;
use crate::harness::AcpHarnessDefinition;

pub const ACP_MANAGED_CREDENTIAL: &str = "aiden-acp:managed-by-agent";

/// `Number.MAX_SAFE_INTEGER`: the marker credential never expires.
pub const ACP_MANAGED_CREDENTIAL_EXPIRES: u64 = 9_007_199_254_740_991;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AcpOAuthCredential {
    #[serde(rename = "type")]
    pub kind: String,
    pub refresh: String,
    pub access: String,
    pub expires: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelsStoreEntry {
    pub models: Vec<Model>,
    pub checked_at: i64,
}

#[async_trait]
pub trait AcpProviderSignIn: Send + Sync {
    fn name(&self) -> &str;
    fn login_label(&self) -> &str;
    async fn sign_in(&self, cancel: CancellationToken) -> Result<(), AcpHarnessError>;
}

#[async_trait]
pub trait AcpModelDiscoverer: Send + Sync {
    async fn discover_models(&self, cancel: CancellationToken) -> Result<Vec<Model>, AcpHarnessError>;
}

pub type AcpStreamFn = Arc<dyn Fn(&Model, &TranscriptContext, &SimpleStreamOptions) -> EventStream + Send + Sync>;

pub struct RefreshModelsInput<'a> {
    pub stored: Option<&'a ModelsStoreEntry>,
    pub allow_network: bool,
    pub has_credential: bool,
    pub force: bool,
    pub cancel: CancellationToken,
}

pub struct AcpHarnessProvider {
    definition: Arc<dyn AcpHarnessDefinition>,
    stream_fn: AcpStreamFn,
    sign_in: Arc<dyn AcpProviderSignIn>,
    discoverer: Arc<dyn AcpModelDiscoverer>,
    models: Mutex<Vec<Model>>,
    discovery_due: AtomicBool,
    clock: Arc<dyn Clock>,
}

impl AcpHarnessProvider {
    pub fn new(
        definition: Arc<dyn AcpHarnessDefinition>,
        stream_fn: AcpStreamFn,
        sign_in: Arc<dyn AcpProviderSignIn>,
        discoverer: Arc<dyn AcpModelDiscoverer>,
        clock: Option<Arc<dyn Clock>>,
    ) -> Self {
        let initial = definition.fallback_models();
        Self {
            definition,
            stream_fn,
            sign_in,
            discoverer,
            models: Mutex::new(initial),
            discovery_due: AtomicBool::new(false),
            clock: clock.unwrap_or_else(|| Arc::new(SystemClock::new())),
        }
    }

    pub fn id(&self) -> &str {
        self.definition.id()
    }

    pub fn name(&self) -> &str {
        self.definition.label()
    }

    pub fn auth_methods(&self) -> [&'static str; 1] {
        ["oauth"]
    }

    pub fn oauth_name(&self) -> &str {
        self.sign_in.name()
    }

    pub fn oauth_login_label(&self) -> &str {
        self.sign_in.login_label()
    }

    pub async fn oauth_login(&self, cancel: CancellationToken) -> Result<AcpOAuthCredential, AcpHarnessError> {
        self.sign_in.sign_in(cancel).await?;
        Ok(self.complete_sign_in())
    }

    /// The tail of `login` once the agent holds a working credential: the next refresh runs one
    /// discovery, and Pi's store gets only the marker credential. For callers that drove the
    /// agent's sign-in themselves (the desktop passes its own auth interaction).
    pub fn complete_sign_in(&self) -> AcpOAuthCredential {
        self.discovery_due.store(true, Ordering::SeqCst);
        AcpOAuthCredential {
            kind: "oauth".to_owned(),
            refresh: ACP_MANAGED_CREDENTIAL.to_owned(),
            access: ACP_MANAGED_CREDENTIAL.to_owned(),
            expires: ACP_MANAGED_CREDENTIAL_EXPIRES,
        }
    }

    pub fn oauth_refresh(&self, credential: AcpOAuthCredential) -> AcpOAuthCredential {
        credential
    }

    pub fn oauth_to_api_key(&self) -> &'static str {
        ACP_MANAGED_CREDENTIAL
    }

    /// Equivalent to `models.checkAuth(provider.id)`: returns the marker key when a valid OAuth
    /// credential is stored for this provider, or `None` before sign-in.
    pub fn check_auth<'a>(&self, stored: Option<&'a AcpOAuthCredential>) -> Option<&'a str> {
        stored.filter(|c| c.kind == "oauth" && !c.access.is_empty()).map(|c| c.access.as_str())
    }

    /// Equivalent to `models.getAvailable(provider.id)`: returns the provider's models only when
    /// authenticated.
    pub fn get_available(&self, stored: Option<&AcpOAuthCredential>) -> Vec<Model> {
        if self.check_auth(stored).is_some() { self.get_models() } else { Vec::new() }
    }

    pub fn get_models(&self) -> Vec<Model> {
        self.models.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// TS `isModel(value, providerId)` over a stored catalog: only well-formed models of this
    /// provider.
    pub fn valid_stored_models(&self, stored: &[Model]) -> Vec<Model> {
        let provider_id = self.definition.id();
        stored
            .iter()
            .filter(|m| !m.id.is_empty() && !m.name.is_empty() && m.provider == provider_id && !m.api.is_empty())
            .cloned()
            .collect()
    }

    /// `update: () => (models = next)`.
    pub fn set_models(&self, models: Vec<Model>) {
        *self.models.lock().unwrap_or_else(|e| e.into_inner()) = models;
    }

    /// `if (!discoveryDue && !context.force) return; discoveryDue = false;`: one discovery per
    /// sign-in, or a forced refresh.
    pub fn claim_discovery(&self, force: bool) -> bool {
        let due = self.discovery_due.swap(false, Ordering::SeqCst);
        due || force
    }

    /// `options.discoverModels(signal)` (starts the agent).
    pub async fn discover(&self, cancel: CancellationToken) -> Result<Vec<Model>, AcpHarnessError> {
        self.discoverer.discover_models(cancel).await
    }

    /// Restores the catalog the last discovery persisted (TS `refreshModels` first step): only
    /// well-formed models of this provider; an empty or invalid store keeps the current catalog.
    pub fn restore_stored(&self, stored: &[Model]) {
        let valid = self.valid_stored_models(stored);
        if !valid.is_empty() {
            self.set_models(valid);
        }
    }

    /// Refresh catalog: restores stored models, and only runs live discovery after sign-in or `force`.
    /// Returns `Some(ModelsStoreEntry)` when a new catalog should be persisted.
    pub async fn refresh_models(&self, input: RefreshModelsInput<'_>) -> Option<ModelsStoreEntry> {
        if let Some(stored) = input.stored {
            self.restore_stored(&stored.models);
        }
        if !input.allow_network || !input.has_credential {
            return None;
        }
        if !self.claim_discovery(input.force) {
            return None;
        }
        let discovered = match self.discover(input.cancel).await {
            Ok(list) if !list.is_empty() => list,
            _ => return None,
        };
        self.set_models(discovered.clone());
        Some(ModelsStoreEntry { models: discovered, checked_at: self.clock.now_ms() })
    }

    /// The display name of the sign-in method and its button label.
    pub fn sign_in_labels(&self) -> (String, String) {
        (self.sign_in.name().to_owned(), self.sign_in.login_label().to_owned())
    }

    fn now_ms(&self) -> i64 {
        self.clock.now_ms()
    }

    pub fn stream(&self, model: &Model, context: &TranscriptContext, options: &SimpleStreamOptions) -> EventStream {
        (self.stream_fn)(model, context, options)
    }
}

/// Registers an [`AcpHarnessProvider`] in Pi's model registry (TS `models.setProvider(
/// createAcpHarnessProvider(...))`): the catalog half of the provider, with its OAuth marker
/// auth and `refreshModels`, so checkAuth, hydration, the scoped post-sign-in refresh and the
/// forced "Update model catalogs" refresh all reach the harness the way they reach every other
/// built-in.
///
/// The registry calls refresh and login on its own worker threads, synchronously; the async
/// agent work runs on a dedicated current-thread runtime there (the desktop's sign-in does the
/// same), and the registry's abort signal cancels it.
pub struct AcpCatalogProvider {
    provider: Arc<AcpHarnessProvider>,
}

impl AcpCatalogProvider {
    pub fn new(provider: Arc<AcpHarnessProvider>) -> Self {
        Self { provider }
    }

    /// The wrapped harness provider.
    pub fn harness(&self) -> &Arc<AcpHarnessProvider> {
        &self.provider
    }
}

/// The marker credential as Pi stores it (`{ type: "oauth", refresh, access, expires }`).
pub fn acp_marker_credential(credential: &AcpOAuthCredential) -> aiden_providers::pi_remote_catalog::Credential {
    aiden_providers::pi_remote_catalog::oauth_credential(
        &credential.access,
        &credential.refresh,
        credential.expires as i64,
    )
}

/// Runs `future` to completion on a fresh current-thread runtime on its own thread, cancelling
/// `cancel` as soon as `signal` aborts.
fn run_blocking<T: Send + 'static>(
    signal: Option<aiden_providers::pi_remote_catalog::CancelToken>,
    cancel: CancellationToken,
    future: impl std::future::Future<Output = T> + Send + 'static,
) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("aiden-acp-catalog".to_owned())
        .spawn(move || {
            let result = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map(|runtime| runtime.block_on(future))
                .map_err(|error| error.to_string());
            drop(tx.send(result));
        })
        .map_err(|error| error.to_string())?;
    loop {
        match rx.recv_timeout(std::time::Duration::from_millis(25)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if signal.as_ref().is_some_and(aiden_providers::pi_remote_catalog::CancelToken::is_aborted) {
                    cancel.cancel();
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err("The agent catalog worker stopped.".to_owned());
            }
        }
    }
}

impl aiden_providers::pi_remote_catalog::CatalogProvider for AcpCatalogProvider {
    fn id(&self) -> &str {
        self.provider.id()
    }

    fn base_url(&self) -> &str {
        ""
    }

    fn models(&self) -> Vec<Model> {
        self.provider.get_models()
    }

    fn auth(&self) -> Option<aiden_providers::pi_remote_catalog::AuthConfig> {
        use aiden_providers::pi_remote_catalog::{AuthConfig, OAuthAuth, PiError};
        let (name, _) = self.provider.sign_in_labels();
        let provider = Arc::clone(&self.provider);
        Some(AuthConfig {
            api_key: None,
            oauth: Some(OAuthAuth {
                name,
                login: Arc::new(move || {
                    let provider = Arc::clone(&provider);
                    let cancel = CancellationToken::new();
                    let credential =
                        run_blocking(None, cancel.clone(), async move { provider.oauth_login(cancel).await })
                            .map_err(PiError::new)?
                            .map_err(|error| PiError::new(error.message))?;
                    Ok(acp_marker_credential(&credential))
                }),
                refresh: Arc::new(|credential| Ok(credential.clone())),
                to_auth: Arc::new(|_| {
                    let mut auth = aiden_json::Object::new();
                    auth.insert("apiKey", aiden_json::Value::from(ACP_MANAGED_CREDENTIAL));
                    Ok(aiden_json::Value::Object(auth))
                }),
            }),
        })
    }

    fn has_refresh(&self) -> bool {
        true
    }

    fn refresh_models(
        &self,
        context: aiden_providers::pi_remote_catalog::RefreshModelsContext<'_>,
    ) -> Result<(), aiden_providers::pi_remote_catalog::PiError> {
        use aiden_providers::pi_remote_catalog::{ModelsStoreEntry as PiEntry, Persist, Publication};
        let stored = self.provider.valid_stored_models(context.stored.as_ref().map_or(&[][..], |entry| &entry.models));
        // Restore the catalog the last discovery persisted.
        if !stored.is_empty() {
            let provider = Arc::clone(&self.provider);
            (context.publish)(Publication::with_update(Persist::Unchanged, move || provider.set_models(stored)))?;
        }
        if !context.allow_network || context.credential.is_none() {
            return Ok(());
        }
        // One attempt per sign-in: a failure must not relaunch the agent on every later
        // background refresh.
        if !self.provider.claim_discovery(context.force) {
            return Ok(());
        }
        let provider = Arc::clone(&self.provider);
        let cancel = CancellationToken::new();
        let discovered =
            match run_blocking(
                Some(context.signal.clone()),
                cancel.clone(),
                async move { provider.discover(cancel).await },
            ) {
                Ok(Ok(models)) => models,
                // Keep the previous catalog: a failed discovery must not hide models.
                Ok(Err(_)) | Err(_) => return Ok(()),
            };
        if discovered.is_empty() {
            return Ok(());
        }
        let entry =
            PiEntry { models: discovered.clone(), checked_at: Some(self.provider.now_ms()), ..PiEntry::default() };
        let provider = Arc::clone(&self.provider);
        (context.publish)(Publication::with_update(Persist::Entry(entry), move || provider.set_models(discovered)))?;
        Ok(())
    }
}
