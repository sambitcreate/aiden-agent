//! port-of: main/services/acp/provider.test.ts

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_acp::errors::AcpHarnessError;
use aiden_acp::host::AcpHostRegistry;
use aiden_acp::provider::{
    ACP_MANAGED_CREDENTIAL, AcpCatalogProvider, AcpHarnessProvider, AcpModelDiscoverer, AcpProviderSignIn,
};
use aiden_acp::runtime::{AcpHarnessRuntime, AcpRuntimeOptions};
use aiden_acp::session_store::AcpSessionStore;
use aiden_pi_ai::Model;
use aiden_providers::pi_catalog_refresh::{CredentialStore, InMemoryCredentialStore, NativeRefresh, PiModelsRegistry};
use aiden_providers::pi_models_store::ModelsCatalogStore;
use aiden_providers::pi_remote_catalog::{
    AuthContext, CancelToken, CatalogProvider, Credential, ModelsStoreEntry, PiError, credential_access,
    credential_type, oauth_credential,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::support::{FakeAgentShared, FakeDefinition, FakeLauncher, fake_flash, fake_pro};

struct FakeSignIn(Arc<AtomicUsize>);

#[async_trait]
impl AcpProviderSignIn for FakeSignIn {
    fn name(&self) -> &str {
        "Fake sign-in"
    }
    fn login_label(&self) -> &str {
        "Sign in with Fake"
    }
    async fn sign_in(&self, _cancel: CancellationToken) -> Result<(), AcpHarnessError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
}

struct FakeDiscoverer {
    count: Arc<AtomicUsize>,
    discovered: Vec<Model>,
}

#[async_trait]
impl AcpModelDiscoverer for FakeDiscoverer {
    async fn discover_models(&self, _cancel: CancellationToken) -> Result<Vec<Model>, AcpHarnessError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        Ok(self.discovered.clone())
    }
}

/// Pi's `InMemoryModelsStore`.
#[derive(Default)]
struct InMemoryModelsStore(Mutex<HashMap<String, ModelsStoreEntry>>);

impl ModelsCatalogStore for InMemoryModelsStore {
    fn read(&self, provider_id: &str, _signal: Option<&CancelToken>) -> Result<Option<ModelsStoreEntry>, PiError> {
        Ok(self.0.lock().unwrap().get(provider_id).cloned())
    }
    fn write(&self, provider_id: &str, entry: ModelsStoreEntry, _signal: Option<&CancelToken>) -> Result<(), PiError> {
        self.0.lock().unwrap().insert(provider_id.to_owned(), entry);
        Ok(())
    }
    fn delete(&self, provider_id: &str, _signal: Option<&CancelToken>) -> Result<(), PiError> {
        self.0.lock().unwrap().remove(provider_id);
        Ok(())
    }
}

struct Setup {
    provider: Arc<AcpHarnessProvider>,
    catalog: Arc<AcpCatalogProvider>,
    models: PiModelsRegistry,
    credentials: Arc<InMemoryCredentialStore>,
    store: Arc<InMemoryModelsStore>,
    discoveries: Arc<AtomicUsize>,
    sign_ins: Arc<AtomicUsize>,
    _dir: tempfile::TempDir,
}

impl Setup {
    fn id(&self) -> String {
        self.provider.id().to_owned()
    }

    /// `models.checkAuth(provider.id)`.
    fn check_auth(&self) -> bool {
        self.models
            .check_auth(&self.id(), &AuthContext::default(), self.credentials.as_ref(), &CancelToken::new())
            .unwrap()
    }

    /// `models.getAvailable(provider.id)`: the provider's models once it is configured.
    fn get_available(&self) -> Vec<Model> {
        if self.check_auth() { self.models.get_models(&self.id()) } else { Vec::new() }
    }

    /// `models.refresh({ allowNetwork, providers: [provider.id], force })`.
    fn refresh(&self, allow_network: bool, force: bool) {
        let auth_context = AuthContext::default();
        let result = self.models.refresh(&NativeRefresh {
            provider_ids: Some(vec![self.id()]),
            force,
            allow_network,
            auth_context: &auth_context,
            credentials: self.credentials.as_ref(),
            store: self.store.as_ref(),
            signal: CancelToken::new(),
        });
        assert!(result.errors.is_empty(), "{:?}", result.errors);
    }

    /// `provider.auth.oauth.login(...)`.
    fn login(&self) -> Credential {
        let oauth = self.catalog.auth().and_then(|auth| auth.oauth).expect("oauth auth");
        (oauth.login)().unwrap()
    }

    /// `credentials.modify(provider.id, async () => credential)`.
    fn store_credential(&self, credential: Credential) {
        self.credentials.modify(&self.id(), &move |_| Ok(credential.clone())).unwrap();
    }

    fn model_ids(&self) -> Vec<String> {
        self.provider.get_models().into_iter().map(|m| m.id).collect()
    }
}

fn setup(discovered: Vec<Model>) -> Setup {
    let dir = tempfile::tempdir().unwrap();
    let runtime = AcpHarnessRuntime::new(
        Arc::new(FakeDefinition::default()),
        Arc::new(FakeLauncher::new(FakeAgentShared::new())),
        AcpHostRegistry::new(),
        Arc::new(AcpSessionStore::new(dir.path().join("sessions.json"), None)),
        AcpRuntimeOptions::default(),
    );
    let discoveries = Arc::new(AtomicUsize::new(0));
    let sign_ins = Arc::new(AtomicUsize::new(0));
    let rt = Arc::clone(&runtime);
    let provider = Arc::new(AcpHarnessProvider::new(
        Arc::new(FakeDefinition::default()),
        Arc::new(move |model, ctx, opts| rt.stream(model, ctx.clone(), opts.clone(), None)),
        Arc::new(FakeSignIn(Arc::clone(&sign_ins))),
        Arc::new(FakeDiscoverer { count: Arc::clone(&discoveries), discovered }),
        None,
    ));
    let catalog = Arc::new(AcpCatalogProvider::new(Arc::clone(&provider)));
    let models = PiModelsRegistry::new();
    models.set_provider(Arc::clone(&catalog) as Arc<dyn CatalogProvider>);
    Setup {
        provider,
        catalog,
        models,
        credentials: Arc::new(InMemoryCredentialStore::new()),
        store: Arc::new(InMemoryModelsStore::default()),
        discoveries,
        sign_ins,
        _dir: dir,
    }
}

fn managed_credential() -> Credential {
    oauth_credential(ACP_MANAGED_CREDENTIAL, ACP_MANAGED_CREDENTIAL, 9_007_199_254_740_991)
}

/// ts: before sign-in the provider is listed but unconfigured, with its fallback catalog
#[tokio::test]
async fn before_sign_in_the_provider_is_listed_but_unconfigured_with_its_fallback_catalog() {
    let s = setup(vec![fake_pro()]);
    assert!(!s.check_auth());
    assert_eq!(s.model_ids(), vec![fake_flash().id, fake_pro().id]);
    let auth = s.catalog.auth().expect("auth");
    let methods: Vec<&str> =
        [auth.api_key.as_ref().map(|_| "apiKey"), auth.oauth.as_ref().map(|_| "oauth")].into_iter().flatten().collect();
    assert_eq!(methods, ["oauth"]);
}

/// ts: sign-in stores only a marker credential and makes the provider available
#[tokio::test]
async fn sign_in_stores_only_a_marker_credential_and_makes_the_provider_available() {
    let s = setup(vec![fake_pro()]);
    let credential = s.login();
    assert_eq!(s.sign_ins.load(Ordering::SeqCst), 1);
    assert_eq!(credential_type(&credential), Some("oauth"));
    assert_eq!(credential_access(&credential), Some(ACP_MANAGED_CREDENTIAL));
    s.store_credential(credential);
    assert!(s.check_auth());
    assert!(!s.get_available().is_empty());
}

/// ts: background catalog refreshes never start the agent; sign-in or a forced refresh does
#[tokio::test]
async fn background_catalog_refreshes_never_start_the_agent_sign_in_or_a_forced_refresh_does() {
    let s = setup(vec![fake_pro()]);
    s.store_credential(managed_credential());
    s.refresh(true, false);
    assert_eq!(s.discoveries.load(Ordering::SeqCst), 0);

    s.refresh(true, true);
    assert_eq!(s.discoveries.load(Ordering::SeqCst), 1);
    assert_eq!(s.model_ids(), vec![fake_pro().id]);

    s.login();
    s.refresh(true, false);
    assert_eq!(s.discoveries.load(Ordering::SeqCst), 2);
}

/// ts: a discovered catalog survives a restart without starting the agent
#[tokio::test]
async fn a_discovered_catalog_survives_a_restart_without_starting_the_agent() {
    let first = setup(vec![fake_pro()]);
    first.store_credential(managed_credential());
    first.refresh(true, true);
    let persisted = first.store.read(&first.id(), None).unwrap();
    assert_eq!(
        persisted.as_ref().map(|entry| entry.models.iter().map(|m| m.id.clone()).collect::<Vec<_>>()),
        Some(vec![fake_pro().id])
    );

    let second = setup(vec![fake_pro()]);
    second.store.write(&second.id(), persisted.unwrap(), None).unwrap();
    second.refresh(false, false);
    assert_eq!(second.model_ids(), vec![fake_pro().id]);
    assert_eq!(second.discoveries.load(Ordering::SeqCst), 0);
}
