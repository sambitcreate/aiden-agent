//! Catalog refresh ownership: `main/services/pi-catalog-refresh.ts` (261 lines).
//!
//! The same provider refresh runs three ways:
//! - **full**: Pi's native auth resolution (OAuth rotation included), then one network refresh
//!   per provider, used at launch and by "Update model catalogs";
//! - **scoped**: `providerIds` given with the network allowed: `checkAuth` (never rotates OAuth)
//!   and a credential-ownership fence around every publication;
//! - **offline**: hydration only; no network, but credentials are still read so an account that
//!   changed during the cache read cannot hydrate someone else's catalog.
//!
//! A per-provider attempt token makes a newer refresh supersede an older one, and every
//! publication is fenced by (a) the attempt still owning the provider and (b) the credential not
//! having changed since it was read.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_pi_ai::types::Model;

use crate::pi_models_store::{ModelsCatalogStore, ProviderStoreFactory};
use crate::pi_remote_catalog::{
    AbortController, AuthContext, CancelToken, CatalogProvider, Credential, ModelsStoreEntry, Persist, PiError,
    Publication, credential_expires, credential_type,
};
use crate::registry::HydrationOutcome;

/// `CredentialStore`: the Aiden-side credential storage seam.
pub trait CredentialStore: Send + Sync {
    /// `read(id)`.
    fn read(&self, provider_id: &str) -> Result<Option<Credential>, PiError>;
    /// `modify(id, fn)`.
    fn modify(
        &self,
        provider_id: &str,
        modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
    ) -> Result<Credential, PiError>;
    /// `list()`.
    fn list(&self) -> Result<Vec<(String, Credential)>, PiError>;
    /// `delete(id)`.
    fn delete(&self, provider_id: &str) -> Result<(), PiError>;
}

/// `InMemoryCredentialStore`: the tests' credential store (never the OS keychain).
#[derive(Debug, Default)]
pub struct InMemoryCredentialStore {
    entries: Mutex<HashMap<String, Credential>>,
}

impl InMemoryCredentialStore {
    /// An empty store.
    pub fn new() -> Self {
        Self::default()
    }
}

impl CredentialStore for InMemoryCredentialStore {
    fn read(&self, provider_id: &str) -> Result<Option<Credential>, PiError> {
        Ok(self.entries.lock().unwrap_or_else(PoisonError::into_inner).get(provider_id).cloned())
    }
    fn modify(
        &self,
        provider_id: &str,
        modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
    ) -> Result<Credential, PiError> {
        let mut entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        let next = modify(entries.get(provider_id))?;
        entries.insert(provider_id.to_owned(), next.clone());
        Ok(next)
    }
    fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
        let entries = self.entries.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(entries.iter().map(|(id, credential)| (id.clone(), credential.clone())).collect())
    }
    fn delete(&self, provider_id: &str) -> Result<(), PiError> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner).remove(provider_id);
        Ok(())
    }
}

/// Observes the credential reads and commits Pi's native refresh performs, so publication
/// ownership can be checked against the exact credential the catalog was fetched with.
pub struct ObservedCredentialStore {
    inner: Arc<dyn CredentialStore>,
    snapshots: Mutex<HashMap<String, Option<Credential>>>,
}

impl ObservedCredentialStore {
    /// Wraps `inner`.
    pub fn new(inner: Arc<dyn CredentialStore>) -> Self {
        Self { inner, snapshots: Mutex::new(HashMap::new()) }
    }
    /// Whether Pi's initial credential read for `provider_id` succeeded.
    pub fn has_snapshot(&self, provider_id: &str) -> bool {
        self.snapshots.lock().unwrap_or_else(PoisonError::into_inner).contains_key(provider_id)
    }
    /// The observed credential (`Some(None)` when the read returned no credential).
    pub fn snapshot(&self, provider_id: &str) -> Option<Option<Credential>> {
        self.snapshots.lock().unwrap_or_else(PoisonError::into_inner).get(provider_id).cloned()
    }
    /// The unobserved store, for ownership revalidation.
    pub fn inner(&self) -> Arc<dyn CredentialStore> {
        Arc::clone(&self.inner)
    }
}

impl CredentialStore for ObservedCredentialStore {
    fn read(&self, provider_id: &str) -> Result<Option<Credential>, PiError> {
        let credential = self.inner.read(provider_id)?;
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(provider_id.to_owned(), credential.clone());
        Ok(credential)
    }
    fn modify(
        &self,
        provider_id: &str,
        modify: &(dyn Fn(Option<&Credential>) -> Result<Credential, PiError> + Send + Sync),
    ) -> Result<Credential, PiError> {
        let credential = self.inner.modify(provider_id, modify)?;
        self.snapshots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(provider_id.to_owned(), Some(credential.clone()));
        Ok(credential)
    }
    fn list(&self) -> Result<Vec<(String, Credential)>, PiError> {
        self.inner.list()
    }
    fn delete(&self, provider_id: &str) -> Result<(), PiError> {
        self.inner.delete(provider_id)
    }
}

/// Runs `task` on a worker and returns once it finishes or `signal` aborts. Used only for calls
/// that may hang (a provider that ignores cancellation, a stalled credential read).
pub fn race_with_abort<T: Send + 'static>(
    signal: &CancelToken,
    task: impl FnOnce() -> Result<T, PiError> + Send + 'static,
) -> Result<T, PiError> {
    signal.check()?;
    let (sender, receiver) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        drop(sender.send(task()));
    });
    loop {
        match receiver.recv_timeout(Duration::from_millis(1)) {
            Ok(result) => return result,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                if signal.is_aborted() {
                    return Err(PiError::abort());
                }
            }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                return Err(PiError::new("Model catalog refresh task ended unexpectedly."));
            }
        }
    }
}

/// A [`ModelsCatalogStore`] that resolves one provider store per id (the TS
/// `modelsStore: { read: (id) => providerModelsStore(id).read() }` adapter).
pub struct FactoryModelsStore {
    factory: ProviderStoreFactory,
}

impl FactoryModelsStore {
    /// Reads and writes through `factory`.
    pub fn new(factory: ProviderStoreFactory) -> Self {
        Self { factory }
    }
}

impl ModelsCatalogStore for FactoryModelsStore {
    fn read(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<Option<ModelsStoreEntry>, PiError> {
        if let Some(signal) = signal {
            signal.check()?;
        }
        (self.factory)(provider_id).read()
    }
    fn write(&self, provider_id: &str, entry: ModelsStoreEntry, signal: Option<&CancelToken>) -> Result<(), PiError> {
        if let Some(signal) = signal {
            signal.check()?;
        }
        (self.factory)(provider_id).write(entry)
    }
    fn delete(&self, provider_id: &str, signal: Option<&CancelToken>) -> Result<(), PiError> {
        if let Some(signal) = signal {
            signal.check()?;
        }
        (self.factory)(provider_id).delete()
    }
}

/// `RefreshPiCatalogsResult`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct RefreshPiCatalogsResult {
    /// `aborted`.
    pub aborted: bool,
    /// `errors`, provider id to failure.
    pub errors: Vec<(String, PiError)>,
}

impl RefreshPiCatalogsResult {
    /// `errors.get(id)`.
    pub fn error(&self, provider_id: &str) -> Option<&PiError> {
        self.errors.iter().find(|(id, _)| id == provider_id).map(|(_, error)| error)
    }
}

fn deep_equal(left: &Option<Credential>, right: &Option<Credential>) -> bool {
    left == right
}

/// Pi's `ModelsError("auth", "Credential store read failed for <id>", { cause })`.
fn credential_read_error(provider_id: &str, cause: PiError) -> PiError {
    let message = format!("Credential store read failed for {provider_id}");
    PiError::with_cause(crate::pi_auth::with_cause_detail(message, &cause), cause)
}

/// One in-flight refresh per provider: beginning a new one aborts the previous one.
#[derive(Default)]
struct Attempts {
    controllers: Mutex<HashMap<String, Arc<CancelToken>>>,
}

impl Attempts {
    fn begin(&self, provider_id: &str) -> Arc<CancelToken> {
        let mut controllers = self.controllers.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(previous) = controllers.get(provider_id) {
            previous.abort();
        }
        let token = Arc::new(CancelToken::new());
        controllers.insert(provider_id.to_owned(), Arc::clone(&token));
        token
    }
    fn supersede(&self, provider_id: &str) {
        let previous = self.controllers.lock().unwrap_or_else(PoisonError::into_inner).remove(provider_id);
        if let Some(previous) = previous {
            previous.abort();
        }
    }
    fn is_current(&self, provider_id: &str, token: &Arc<CancelToken>) -> bool {
        let controllers = self.controllers.lock().unwrap_or_else(PoisonError::into_inner);
        controllers.get(provider_id).is_some_and(|current| Arc::ptr_eq(current, token))
    }
    fn finish(&self, provider_id: &str, token: &Arc<CancelToken>) {
        let mut controllers = self.controllers.lock().unwrap_or_else(PoisonError::into_inner);
        if controllers.get(provider_id).is_some_and(|current| Arc::ptr_eq(current, token)) {
            controllers.remove(provider_id);
        }
    }
}

#[derive(Default)]
struct RegistryInner {
    providers: Mutex<indexmap::IndexMap<String, Arc<dyn CatalogProvider>>>,
    /// Pi's own `refreshControllers` (superseded by `setProvider`/`deleteProvider`).
    native_attempts: Attempts,
    /// Aiden's `refreshAttempts` for this collection: a newer [`refresh_pi_catalogs`] call for a
    /// provider (from any caller) supersedes the older one.
    catalog_attempts: Attempts,
    /// Pi's `publicationChains`: native publications are serialized per collection.
    publication: Mutex<()>,
}

/// The provider collection (`Models`): providers, their catalogs and refresh ownership.
/// Catalog state lives on the providers themselves (Pi's model): hydration is a provider
/// `publish({ update })`, so [`Self::get_models`] is always `provider.models()`. Cloning is cheap
/// and shares the same state, so a refresh may own a handle on a worker thread.
#[derive(Clone, Default)]
pub struct PiModelsRegistry {
    inner: Arc<RegistryInner>,
}

impl std::fmt::Debug for PiModelsRegistry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PiModelsRegistry")
    }
}

impl PiModelsRegistry {
    /// An empty collection.
    pub fn new() -> Self {
        Self::default()
    }

    /// `models.setProvider(provider)`: supersedes the provider's in-flight native refresh.
    pub fn set_provider(&self, provider: Arc<dyn CatalogProvider>) {
        self.inner.native_attempts.supersede(provider.id());
        self.inner.providers.lock().unwrap_or_else(PoisonError::into_inner).insert(provider.id().to_owned(), provider);
    }

    /// `models.deleteProvider(id)`.
    pub fn delete_provider(&self, provider_id: &str) {
        self.inner.native_attempts.supersede(provider_id);
        self.inner.providers.lock().unwrap_or_else(PoisonError::into_inner).shift_remove(provider_id);
    }

    /// `models.getProvider(id)`.
    pub fn get_provider(&self, provider_id: &str) -> Option<Arc<dyn CatalogProvider>> {
        self.inner.providers.lock().unwrap_or_else(PoisonError::into_inner).get(provider_id).cloned()
    }

    /// `models.getProviders()`.
    pub fn providers(&self) -> Vec<Arc<dyn CatalogProvider>> {
        self.inner.providers.lock().unwrap_or_else(PoisonError::into_inner).values().cloned().collect()
    }

    /// `models.getModels(providerId)`.
    pub fn get_models(&self, provider_id: &str) -> Vec<Model> {
        self.get_provider(provider_id).map(|provider| provider.models()).unwrap_or_default()
    }

    /// `models.getModel(providerId, modelId)`.
    pub fn get_model(&self, provider_id: &str, model_id: &str) -> Option<Model> {
        self.get_models(provider_id).into_iter().find(|model| model.id == model_id)
    }

    /// `models.checkAuth(providerId)`: resolves ambient API keys but never rotates OAuth.
    pub fn check_auth(
        &self,
        provider_id: &str,
        auth_context: &AuthContext,
        credentials: &dyn CredentialStore,
        signal: &CancelToken,
    ) -> Result<bool, PiError> {
        let Some(provider) = self.get_provider(provider_id) else { return Ok(false) };
        check_auth_for(provider.as_ref(), provider_id, auth_context, credentials, signal)
    }

    /// Pi's own `models.refresh(...)` (no Aiden credential fence): per provider, restore the
    /// cached catalog offline, rethrow a failed credential read, then resolve auth (OAuth rotation
    /// included) and run the network phase. Publications are fenced by Pi's refresh generation.
    pub fn refresh(&self, request: &NativeRefresh<'_>) -> RefreshPiCatalogsResult {
        if request.signal.is_aborted() {
            return RefreshPiCatalogsResult { aborted: true, errors: Vec::new() };
        }
        let selected: Vec<Arc<dyn CatalogProvider>> = self
            .providers()
            .into_iter()
            .filter(|provider| provider.has_refresh())
            .filter(|provider| request.provider_ids.as_ref().is_none_or(|ids| ids.iter().any(|id| id == provider.id())))
            .collect();
        let errors = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for (index, provider) in selected.iter().enumerate() {
                let errors = &errors;
                scope.spawn(move || {
                    let provider_id = provider.id().to_owned();
                    let attempt = self.inner.native_attempts.begin(&provider_id);
                    let signal = request.signal.with_link((*attempt).clone());
                    let result = self.native_operation(request, provider.as_ref(), &attempt, &signal);
                    self.inner.native_attempts.finish(&provider_id, &attempt);
                    if let Err(error) = result
                        && !signal.is_aborted()
                    {
                        errors.lock().unwrap_or_else(PoisonError::into_inner).push((index, provider_id, error));
                    }
                });
            }
        });
        let mut errors = errors.into_inner().unwrap_or_else(PoisonError::into_inner);
        errors.sort_by_key(|(index, _, _)| *index);
        RefreshPiCatalogsResult {
            aborted: request.signal.is_aborted(),
            errors: errors.into_iter().map(|(_, id, error)| (id, error)).collect(),
        }
    }

    fn native_operation(
        &self,
        request: &NativeRefresh<'_>,
        provider: &dyn CatalogProvider,
        attempt: &Arc<CancelToken>,
        signal: &CancelToken,
    ) -> Result<(), PiError> {
        let provider_id = provider.id();
        let credential =
            request.credentials.read(provider_id).map_err(|error| credential_read_error(provider_id, error));
        let stored_credential = credential.as_ref().ok().cloned().flatten();
        self.native_phase(request, provider, attempt, signal, stored_credential.clone(), false, false)?;
        credential?;
        if !request.allow_network || signal.is_aborted() {
            return Ok(());
        }
        let Some(network) =
            resolve_network_credential(provider, stored_credential, request.auth_context, request.credentials, signal)?
        else {
            return Ok(());
        };
        self.native_phase(request, provider, attempt, signal, Some(network), true, request.force)
    }

    #[allow(clippy::too_many_arguments)]
    fn native_phase(
        &self,
        request: &NativeRefresh<'_>,
        provider: &dyn CatalogProvider,
        attempt: &Arc<CancelToken>,
        signal: &CancelToken,
        credential: Option<Credential>,
        allow_network: bool,
        force: bool,
    ) -> Result<(), PiError> {
        let provider_id = provider.id();
        let stored = request.store.read(provider_id, Some(signal))?;
        let is_current = || !signal.is_aborted() && self.inner.native_attempts.is_current(provider_id, attempt);
        provider.refresh_models(crate::pi_remote_catalog::RefreshModelsContext {
            credential,
            stored,
            publish: &|publication: Publication| {
                let _chain = self.inner.publication.lock().unwrap_or_else(PoisonError::into_inner);
                if !is_current() {
                    return Ok(false);
                }
                match &publication.persist {
                    Persist::Delete => request.store.delete(provider_id, Some(signal))?,
                    Persist::Entry(entry) => request.store.write(provider_id, entry.clone(), Some(signal))?,
                    Persist::Unchanged => {}
                }
                if !is_current() {
                    return Ok(false);
                }
                if let Some(update) = publication.update {
                    update();
                }
                Ok(true)
            },
            allow_network,
            force,
            signal: signal.clone(),
        })
    }
}

/// `models.checkAuth`'s provider check: never rotates OAuth. A provider without an auth config
/// is configured only by a stored credential (credential-store-only providers).
fn check_auth_for(
    provider: &dyn CatalogProvider,
    provider_id: &str,
    auth_context: &AuthContext,
    credentials: &dyn CredentialStore,
    signal: &CancelToken,
) -> Result<bool, PiError> {
    signal.check()?;
    let credential = credentials.read(provider_id).map_err(|error| credential_read_error(provider_id, error))?;
    let Some(auth) = provider.auth() else { return Ok(credential.is_some()) };
    if credential.as_ref().is_some_and(|credential| credential_type(credential) == Some("oauth")) {
        return Ok(auth.oauth.is_some());
    }
    let Some(api_key) = auth.api_key else { return Ok(false) };
    if credential.as_ref().is_some_and(|credential| credential_type(credential) == Some("api_key")) {
        return Ok(true);
    }
    Ok((api_key.resolve)(auth_context)?.is_some())
}

/// Pi's `resolveRefreshCredential`: the credential for the network phase, or `None` when the
/// provider is not configured. An expired OAuth credential is rotated (and persisted) here; a
/// valid one is used as is. A provider without an auth config uses its stored credential.
fn resolve_network_credential(
    provider: &dyn CatalogProvider,
    stored: Option<Credential>,
    auth_context: &AuthContext,
    credentials: &dyn CredentialStore,
    signal: &CancelToken,
) -> Result<Option<Credential>, PiError> {
    let Some(auth) = provider.auth() else { return Ok(stored) };
    if let Some(credential) = stored.as_ref().filter(|credential| credential_type(credential) == Some("oauth")) {
        let Some(oauth) = auth.oauth else { return Ok(None) };
        if credential_expires(credential).is_some_and(|expires| now_ms() < expires) {
            return Ok(stored);
        }
        if signal.is_aborted() {
            return Ok(None);
        }
        // Pi's `resolveRefreshCredential`: the expiry is re-checked under the store lock, and a
        // provider logged out meanwhile has no network credential.
        let needs_refresh =
            |current: &Credential| credential_expires(current).is_none_or(|expires| now_ms() >= expires);
        return crate::pi_auth::refresh_stored_oauth_credential(credentials, provider.id(), &oauth, &needs_refresh);
    }
    let Some(api_key) = auth.api_key else { return Ok(None) };
    Ok((api_key.resolve)(auth_context)?.map(|(_key, credential)| credential))
}

fn now_ms() -> i64 {
    use aiden_core::Clock;
    aiden_core::SystemClock::new().now_ms()
}

/// `models.refresh(...)`.
pub struct NativeRefresh<'a> {
    /// `providers`; `None` means every provider.
    pub provider_ids: Option<Vec<String>>,
    /// `force`.
    pub force: bool,
    /// `allowNetwork`.
    pub allow_network: bool,
    /// The ambient auth context.
    pub auth_context: &'a AuthContext,
    /// Credential reads (an [`ObservedCredentialStore`] in the guarded path).
    pub credentials: &'a dyn CredentialStore,
    /// Hydration reads.
    pub store: &'a dyn ModelsCatalogStore,
    /// `signal`.
    pub signal: CancelToken,
}

type OwnershipCheck = Arc<dyn Fn() -> Result<bool, PiError> + Send + Sync>;
type CurrentCheck = Arc<dyn Fn() -> bool + Send + Sync>;

/// `publicationOwnership`: a publication is owned only while the attempt is current and the
/// provider's credential still equals `snapshot`. A hung credential read is raced with `signal`;
/// an aborted check is "not owned", never an error.
fn publication_ownership(
    credentials: Arc<dyn CredentialStore>,
    provider_id: String,
    snapshot: Option<Credential>,
    signal: CancelToken,
    is_current: CurrentCheck,
) -> OwnershipCheck {
    Arc::new(move || {
        if signal.is_aborted() || !is_current() {
            return Ok(false);
        }
        let read = {
            let credentials = Arc::clone(&credentials);
            let provider_id = provider_id.clone();
            race_with_abort(&signal, move || credentials.read(&provider_id))
        };
        match read {
            Ok(current) => Ok(!signal.is_aborted() && is_current() && deep_equal(&snapshot, &current)),
            Err(_) if signal.is_aborted() => Ok(false),
            Err(error) => Err(error),
        }
    })
}

/// `RefreshPiCatalogsOptions`.
pub struct RefreshPiCatalogsOptions<'a> {
    /// The provider collection.
    pub models: &'a PiModelsRegistry,
    /// The auth context the collection was created with; `None` is Pi's default.
    pub auth_context: Option<&'a AuthContext>,
    /// Credential storage.
    pub credentials: Arc<dyn CredentialStore>,
    /// One store per provider.
    pub provider_models_store: ProviderStoreFactory,
    /// `providerIds`: scoped when set and the network is allowed.
    pub provider_ids: Option<Vec<String>>,
    /// `force`.
    pub force: bool,
    /// `allowNetwork`.
    pub allow_network: bool,
    /// `signal`.
    pub signal: CancelToken,
}

impl<'a> RefreshPiCatalogsOptions<'a> {
    /// The defaults the desktop passes: full, forced, online, not cancelled.
    pub fn new(
        models: &'a PiModelsRegistry,
        credentials: Arc<dyn CredentialStore>,
        provider_models_store: ProviderStoreFactory,
    ) -> Self {
        Self {
            models,
            auth_context: None,
            credentials,
            provider_models_store,
            provider_ids: None,
            force: true,
            allow_network: true,
            signal: CancelToken::new(),
        }
    }
}

/// `refreshPiCatalogs`: scoped setup checks auth without rotation; full/manual refresh retains
/// Pi's OAuth resolution; offline (`allow_network: false`) only hydrates.
pub fn refresh_pi_catalogs(options: RefreshPiCatalogsOptions<'_>) -> RefreshPiCatalogsResult {
    if options.signal.is_aborted() {
        return RefreshPiCatalogsResult { aborted: true, errors: Vec::new() };
    }
    if options.provider_ids.is_none() || !options.allow_network {
        return refresh_native_catalogs(options);
    }
    refresh_scoped_catalogs(options)
}

/// One provider's refresh: everything a worker thread needs, owned.
struct ProviderJob {
    registry: PiModelsRegistry,
    provider: Arc<dyn CatalogProvider>,
    provider_id: String,
    attempt: Arc<CancelToken>,
    effective: CancelToken,
    credentials: Arc<dyn CredentialStore>,
    factory: ProviderStoreFactory,
    auth_context: AuthContext,
    allow_network: bool,
    force: bool,
}

impl ProviderJob {
    fn begin(options: &RefreshPiCatalogsOptions<'_>, provider: Arc<dyn CatalogProvider>) -> Arc<Self> {
        let registry = options.models.clone();
        let provider_id = provider.id().to_owned();
        let attempt = registry.inner.catalog_attempts.begin(&provider_id);
        let effective = options.signal.with_link((*attempt).clone());
        Arc::new(Self {
            registry,
            provider,
            provider_id,
            attempt,
            effective,
            credentials: Arc::clone(&options.credentials),
            factory: Arc::clone(&options.provider_models_store),
            auth_context: options.auth_context.cloned().unwrap_or_default(),
            allow_network: options.allow_network,
            force: options.force,
        })
    }

    fn finish(&self) {
        self.registry.inner.catalog_attempts.finish(&self.provider_id, &self.attempt);
    }

    /// `isCurrent`: not aborted, still the newest attempt, and the provider was not replaced.
    fn is_current(self: &Arc<Self>) -> CurrentCheck {
        let job = Arc::clone(self);
        Arc::new(move || {
            !job.effective.is_aborted()
                && job.registry.inner.catalog_attempts.is_current(&job.provider_id, &job.attempt)
                && job
                    .registry
                    .get_provider(&job.provider_id)
                    .is_some_and(|registered| Arc::ptr_eq(&registered, &job.provider))
        })
    }

    /// The guarded native path: Pi's two-phase refresh with every phase behind Aiden's
    /// credential-ownership fence (`refreshNativeCatalogs`).
    fn native(self: &Arc<Self>, observed: &Arc<ObservedCredentialStore>) -> Result<(), PiError> {
        let credential =
            observed.read(&self.provider_id).map_err(|error| credential_read_error(&self.provider_id, error));
        let stored_credential = credential.as_ref().ok().cloned().flatten();
        self.native_phase(observed, stored_credential.clone(), false, false)?;
        credential?;
        if !self.allow_network || self.effective.is_aborted() {
            return Ok(());
        }
        let Some(network) = resolve_network_credential(
            self.provider.as_ref(),
            stored_credential,
            &self.auth_context,
            observed.as_ref(),
            &self.effective,
        )?
        else {
            return Ok(());
        };
        self.native_phase(observed, Some(network), true, self.force)
    }

    fn native_phase(
        self: &Arc<Self>,
        observed: &Arc<ObservedCredentialStore>,
        credential: Option<Credential>,
        allow_network: bool,
        force: bool,
    ) -> Result<(), PiError> {
        let store = (self.factory)(&self.provider_id);
        self.effective.check()?;
        let stored = store.read()?;
        // A missing snapshot means Pi's initial credential read failed; Pi rethrows that error
        // after the offline phase. Unknown ownership cannot hydrate.
        if !observed.has_snapshot(&self.provider_id) {
            return Ok(());
        }
        let is_current = self.is_current();
        let can_publish = publication_ownership(
            observed.inner(),
            self.provider_id.clone(),
            observed.snapshot(&self.provider_id).flatten(),
            self.effective.clone(),
            Arc::clone(&is_current),
        );
        if !can_publish()? || !is_current() {
            self.attempt.abort();
            return Ok(());
        }
        self.provider.refresh_models(crate::pi_remote_catalog::RefreshModelsContext {
            credential,
            stored,
            publish: &|publication| store.publish(publication, &*can_publish, &*is_current),
            allow_network,
            force,
            signal: self.effective.clone(),
        })
    }

    /// The scoped setup path: `checkAuth` (never rotates OAuth), then one refresh behind the
    /// credential fence.
    fn scoped(self: &Arc<Self>) -> Result<(), PiError> {
        let store = (self.factory)(&self.provider_id);
        if !self.force && self.provider.remote_catalog() {
            let entry = race_with_abort(&self.effective, {
                let store = Arc::clone(&store);
                move || store.read()
            })?;
            if self.provider.cache_is_fresh(entry.as_ref()) {
                return Ok(());
            }
        }
        let auth = race_with_abort(&self.effective, {
            let job = Arc::clone(self);
            move || {
                check_auth_for(
                    job.provider.as_ref(),
                    &job.provider_id,
                    &job.auth_context,
                    job.credentials.as_ref(),
                    &job.effective,
                )
            }
        })?;
        if !auth || self.effective.is_aborted() {
            return Ok(());
        }
        let credential = race_with_abort(&self.effective, {
            let job = Arc::clone(self);
            move || job.credentials.read(&job.provider_id)
        })?;
        let stored = race_with_abort(&self.effective, {
            let store = Arc::clone(&store);
            move || store.read()
        })?;
        let is_current = self.is_current();
        let can_publish = publication_ownership(
            Arc::clone(&self.credentials),
            self.provider_id.clone(),
            credential.clone(),
            self.effective.clone(),
            Arc::clone(&is_current),
        );
        if !can_publish()? || !is_current() {
            return Ok(());
        }
        let job = Arc::clone(self);
        race_with_abort(&self.effective, move || {
            job.provider.refresh_models(crate::pi_remote_catalog::RefreshModelsContext {
                credential,
                stored,
                publish: &|publication| store.publish(publication, &*can_publish, &*is_current),
                allow_network: true,
                force: job.force,
                signal: job.effective.clone(),
            })
        })
    }
}

/// Runs one job per provider concurrently (`Promise.all`) and keeps provider order in `errors`.
fn run_jobs(
    jobs: Vec<Arc<ProviderJob>>,
    run: impl Fn(&Arc<ProviderJob>) -> Option<PiError> + Sync,
) -> Vec<(String, PiError)> {
    let results = Mutex::new(Vec::new());
    std::thread::scope(|scope| {
        for (index, job) in jobs.iter().enumerate() {
            let results = &results;
            let run = &run;
            scope.spawn(move || {
                let error = run(job);
                job.finish();
                if let Some(error) = error {
                    results.lock().unwrap_or_else(PoisonError::into_inner).push((
                        index,
                        job.provider_id.clone(),
                        error,
                    ));
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap_or_else(PoisonError::into_inner);
    results.sort_by_key(|(index, _, _)| *index);
    results.into_iter().map(|(_, id, error)| (id, error)).collect()
}

/// `refreshNativeCatalogs`: Pi's exact full-refresh OAuth/ambient-auth behaviour, with its
/// credential reads observed and every publication routed through the shared ownership queue.
fn refresh_native_catalogs(options: RefreshPiCatalogsOptions<'_>) -> RefreshPiCatalogsResult {
    let observed = Arc::new(ObservedCredentialStore::new(Arc::clone(&options.credentials)));
    let jobs: Vec<Arc<ProviderJob>> = options
        .models
        .providers()
        .into_iter()
        .filter(|provider| provider.has_refresh())
        .filter(|provider| options.provider_ids.as_ref().is_none_or(|ids| ids.iter().any(|id| id == provider.id())))
        .map(|provider| ProviderJob::begin(&options, provider))
        .collect();
    let errors = run_jobs(jobs, |job| {
        let result = race_with_abort(&job.effective, {
            let job = Arc::clone(job);
            let observed = Arc::clone(&observed);
            move || job.native(&observed)
        });
        // Pi records a provider failure only while its refresh still owns the provider.
        result.err().filter(|_| !job.effective.is_aborted())
    });
    RefreshPiCatalogsResult { aborted: options.signal.is_aborted(), errors }
}

/// The guarded scoped path: `checkAuth`, then a credential fence around one refresh.
fn refresh_scoped_catalogs(options: RefreshPiCatalogsOptions<'_>) -> RefreshPiCatalogsResult {
    let mut seen = HashSet::new();
    let jobs: Vec<Arc<ProviderJob>> = options
        .provider_ids
        .clone()
        .unwrap_or_default()
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .filter_map(|id| options.models.get_provider(&id))
        .filter(|provider| provider.has_refresh())
        .map(|provider| ProviderJob::begin(&options, provider))
        .collect();
    let errors = run_jobs(jobs, |job| job.scoped().err());
    RefreshPiCatalogsResult { aborted: options.signal.is_aborted(), errors }
}

/// Offline startup hydration (`ensureBuiltinCatalogs`): restore every durable catalog with the
/// same credential-ownership fences as a full refresh, and never touch the network.
pub fn hydrate_pi_catalogs(
    models: &PiModelsRegistry,
    credentials: Arc<dyn CredentialStore>,
    provider_models_store: ProviderStoreFactory,
    auth_context: Option<&AuthContext>,
) -> RefreshPiCatalogsResult {
    let mut options = RefreshPiCatalogsOptions::new(models, credentials, provider_models_store);
    options.auth_context = auth_context;
    options.allow_network = false;
    options.provider_ids = None;
    refresh_pi_catalogs(options)
}

/// A Pi account-catalog provider (`radiusProvider`'s catalog half): the shipped baseline until an
/// account catalog is known, which then REPLACES the baseline. Hydration is a fenced
/// `publish({ update })`; network discovery is the injected `discover` step (none: offline only).
pub struct AccountCatalogProvider {
    id: String,
    base_url: String,
    baseline: Vec<Model>,
    auth: Option<crate::pi_remote_catalog::AuthConfig>,
    discover: Option<AccountDiscovery>,
    dynamic: Arc<Mutex<Option<Vec<Model>>>>,
}

/// The account catalog discovery step (Radius' gateway config fetch).
pub type AccountDiscovery =
    Arc<dyn Fn(&crate::pi_remote_catalog::RefreshModelsContext<'_>) -> Result<Vec<Model>, PiError> + Send + Sync>;

impl AccountCatalogProvider {
    /// A provider over `baseline` (Pi's pinned catalog for `id`).
    pub fn new(id: impl Into<String>, base_url: impl Into<String>, baseline: Vec<Model>) -> Self {
        Self {
            id: id.into(),
            base_url: base_url.into(),
            baseline,
            auth: None,
            discover: None,
            dynamic: Arc::new(Mutex::new(None)),
        }
    }
    /// The pinned provider for `id`.
    pub fn pinned(id: &str) -> Self {
        let base_url = aiden_pi_ai::catalog::provider(id).map(|p| p.base_url.to_owned()).unwrap_or_default();
        Self::new(id, base_url, aiden_pi_ai::catalog::pinned_models(id))
    }
    /// Adds `auth`.
    pub fn with_auth(mut self, auth: crate::pi_remote_catalog::AuthConfig) -> Self {
        self.auth = Some(auth);
        self
    }
    /// Adds network discovery.
    pub fn with_discovery(
        mut self,
        discover: impl Fn(&crate::pi_remote_catalog::RefreshModelsContext<'_>) -> Result<Vec<Model>, PiError>
        + Send
        + Sync
        + 'static,
    ) -> Self {
        self.discover = Some(Arc::new(discover));
        self
    }
}

impl CatalogProvider for AccountCatalogProvider {
    fn id(&self) -> &str {
        &self.id
    }
    fn base_url(&self) -> &str {
        &self.base_url
    }
    fn models(&self) -> Vec<Model> {
        self.dynamic.lock().unwrap_or_else(PoisonError::into_inner).clone().unwrap_or_else(|| self.baseline.clone())
    }
    fn refresh_models(&self, context: crate::pi_remote_catalog::RefreshModelsContext<'_>) -> Result<(), PiError> {
        if let Some(stored) = &context.stored {
            let restored: Vec<Model> =
                stored.models.iter().filter(|model| model.provider == self.id).cloned().collect();
            let dynamic = Arc::clone(&self.dynamic);
            let accepted = (context.publish)(Publication::with_update(Persist::Unchanged, move || {
                *dynamic.lock().unwrap_or_else(PoisonError::into_inner) = Some(restored);
            }))?;
            if !accepted {
                return Ok(());
            }
        }
        if !context.allow_network || context.signal.is_aborted() {
            return Ok(());
        }
        let Some(discover) = &self.discover else { return Ok(()) };
        let refreshed = discover(&context)?;
        if context.signal.is_aborted() {
            return Ok(());
        }
        let dynamic = Arc::clone(&self.dynamic);
        let persisted = refreshed.clone();
        (context.publish)(Publication::with_update(
            Persist::Entry(ModelsStoreEntry { models: persisted, checked_at: Some(now_ms()), ..Default::default() }),
            move || {
                *dynamic.lock().unwrap_or_else(PoisonError::into_inner) = Some(refreshed);
            },
        ))?;
        Ok(())
    }
    fn auth(&self) -> Option<crate::pi_remote_catalog::AuthConfig> {
        self.auth.clone()
    }
    fn has_refresh(&self) -> bool {
        true
    }
}

/// `staleCatalogProviderIds`: only stale Aiden pi.dev overlays; provider-owned catalogs keep
/// their own refresh policy.
pub fn stale_catalog_provider_ids(
    providers: &[Arc<dyn CatalogProvider>],
    provider_models_store: &ProviderStoreFactory,
) -> Vec<String> {
    let mut ids = Vec::new();
    for provider in providers {
        if !provider.has_refresh() || !provider.remote_catalog() {
            continue;
        }
        let stale = match provider_models_store(provider.id()).read() {
            Ok(entry) => !provider.cache_is_fresh(entry.as_ref()),
            Err(_) => true,
        };
        if stale {
            ids.push(provider.id().to_owned());
        }
    }
    ids
}

/// `ProjectedPiCatalogRefreshError`: the bounded copy the renderer may see.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectedPiCatalogRefreshError {
    /// Sanitized provider id.
    pub provider_id: String,
    /// Fixed copy; never an upstream body.
    pub message: String,
}

/// `projectPiCatalogRefreshErrors`.
pub fn project_pi_catalog_refresh_errors(errors: &[(String, PiError)]) -> Vec<ProjectedPiCatalogRefreshError> {
    errors
        .iter()
        .take(32)
        .map(|(provider_id, _error)| {
            let sanitized: String = provider_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
                .collect();
            let sanitized: String = sanitized.chars().take(128).collect();
            ProjectedPiCatalogRefreshError {
                provider_id: if sanitized.is_empty() { "provider".to_owned() } else { sanitized },
                message: "Catalog refresh failed. Cached models were kept.".to_owned(),
            }
        })
        .collect()
}

/// The result `ensureBuiltinCatalogs` reports.
pub fn hydration_outcome(result: &RefreshPiCatalogsResult) -> HydrationOutcome {
    HydrationOutcome {
        aborted: result.aborted,
        errors: result.errors.iter().map(|(id, error)| (id.clone(), error.message.clone())).collect(),
    }
}

/// `catalogRefreshWarning`: the bounded copy a saved credential shows when its follow-up catalog
/// refresh failed. Upstream response text never reaches the renderer.
pub fn catalog_refresh_warning(errors: &[(String, PiError)]) -> Option<String> {
    if errors.is_empty() {
        return None;
    }
    let affected: Vec<String> = errors
        .iter()
        .take(3)
        .map(|(provider_id, _)| {
            provider_id
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
                .take(64)
                .collect::<String>()
        })
        .filter(|id| !id.is_empty())
        .collect();
    let affected_copy =
        if affected.is_empty() { String::new() } else { format!(" Affected: {}.", affected.join(", ")) };
    Some(format!(
        "Credentials were saved, but the model catalog could not refresh. Cached models are still available. Retry in Provider Settings.{affected_copy}"
    ))
}

/// An abort controller pair (`new AbortController()`).
pub fn abort_controller() -> (Arc<AbortController>, CancelToken) {
    let controller = Arc::new(AbortController::new());
    let signal = controller.signal();
    (controller, signal)
}
