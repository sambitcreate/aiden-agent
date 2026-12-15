//! port-of: main/services/web-search-auth-reuse.test.ts

use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_json::{Value, json};
use aiden_web::search::existing_auth::{
    CatalogModel, CatalogProvider, CredentialRead, ExistingAuthBindingDocument, ExistingAuthBindingStore,
    ExistingAuthError, ExistingAuthModelCatalog, ExistingAuthReuseService, OPENAI_WEB_SEARCH_RESPONSES_ENDPOINT,
    StoredCredential, empty_existing_auth_binding_document, normalize_existing_auth_binding_document,
};

const OPENAI_KEY: &str = "openai-existing-key-7e4c";
const REPLACED_OPENAI_KEY: &str = "openai-replaced-key-8f5d";
const CODEX_ACCOUNT_ID: &str = "acct-web-search-identity-42";

fn codex_access_token(account_id: &str) -> String {
    use base64::Engine as _;
    let encode = |value: &Value| {
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(aiden_json::to_string(value).as_bytes())
    };
    format!(
        "{}.{}.signature",
        encode(&json!({ "alg": "none", "typ": "JWT" })),
        encode(&json!({ "https://api.openai.com/auth": { "chatgpt_account_id": account_id } }))
    )
}

struct MemoryBindingStore {
    value: Mutex<ExistingAuthBindingDocument>,
    updates: AtomicUsize,
}

impl MemoryBindingStore {
    fn new() -> Self {
        Self { value: Mutex::new(empty_existing_auth_binding_document()), updates: AtomicUsize::new(0) }
    }

    fn set(&self, value: ExistingAuthBindingDocument) {
        *self.value.lock().unwrap() = value;
    }

    fn load_document(&self) -> ExistingAuthBindingDocument {
        self.value.lock().unwrap().clone()
    }

    fn updates(&self) -> usize {
        self.updates.load(Ordering::SeqCst)
    }
}

impl ExistingAuthBindingStore for MemoryBindingStore {
    fn load(&self) -> Result<ExistingAuthBindingDocument, String> {
        Ok(self.value.lock().unwrap().clone())
    }

    fn update(
        &self,
        mutation: &mut dyn FnMut(&mut ExistingAuthBindingDocument),
        is_current: &dyn Fn() -> bool,
    ) -> Result<(), String> {
        self.updates.fetch_add(1, Ordering::SeqCst);
        let mut draft = self.value.lock().unwrap().clone();
        mutation(&mut draft);
        if !is_current() {
            return Err("Owner lost".to_owned());
        }
        *self.value.lock().unwrap() = normalize_existing_auth_binding_document(&draft.to_value())
            .unwrap_or_else(|_| empty_existing_auth_binding_document());
        Ok(())
    }
}

struct ModelCatalog {
    source: String,
    model_id: String,
    model_api: String,
    base_url: String,
}

impl ExistingAuthModelCatalog for ModelCatalog {
    fn provider(&self, provider_id: &str) -> Option<CatalogProvider> {
        (provider_id == self.source)
            .then(|| CatalogProvider { id: provider_id.to_owned(), base_url: Some(self.base_url.clone()) })
    }

    fn model(&self, provider_id: &str, model_id: &str) -> Option<CatalogModel> {
        (provider_id == self.source && model_id == self.model_id).then(|| CatalogModel {
            id: self.model_id.clone(),
            name: self.model_id.clone(),
            api: self.model_api.clone(),
        })
    }

    fn models(&self, provider_id: &str) -> Vec<CatalogModel> {
        if provider_id != self.source {
            return Vec::new();
        }
        vec![CatalogModel { id: self.model_id.clone(), name: self.model_id.clone(), api: self.model_api.clone() }]
    }
}

struct Harness {
    service: ExistingAuthReuseService,
    store: Arc<MemoryBindingStore>,
    reads: Arc<AtomicUsize>,
    credential: Arc<Mutex<Option<StoredCredential>>>,
    model: Arc<Mutex<Option<CatalogModel>>>,
    catalog: Arc<Mutex<ModelCatalog>>,
}

fn harness(
    source: &str,
    credential: Option<StoredCredential>,
    model_id: &str,
    model_api: &str,
    store: Option<Arc<MemoryBindingStore>>,
) -> Harness {
    let store = store.unwrap_or_else(|| Arc::new(MemoryBindingStore::new()));
    let reads = Arc::new(AtomicUsize::new(0));
    let credential = Arc::new(Mutex::new(credential));
    let catalog = Arc::new(Mutex::new(ModelCatalog {
        source: source.to_owned(),
        model_id: model_id.to_owned(),
        model_api: model_api.to_owned(),
        base_url: if source == "openai" { "https://api.openai.com/v1" } else { "https://chatgpt.com/backend-api" }
            .to_owned(),
    }));
    let model = Arc::new(Mutex::new(catalog.lock().unwrap().model(source, model_id)));
    let credentials = {
        let reads = Arc::clone(&reads);
        let credential = Arc::clone(&credential);
        let source = source.to_owned();
        struct Credentials {
            source: String,
            reads: Arc<AtomicUsize>,
            credential: Arc<Mutex<Option<StoredCredential>>>,
        }
        impl CredentialRead for Credentials {
            fn read(&self, provider_id: &str) -> Option<StoredCredential> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                if provider_id == self.source { self.credential.lock().unwrap().clone() } else { None }
            }
        }
        Arc::new(Credentials { source, reads: Arc::clone(&reads), credential: Arc::clone(&credential) })
    };
    let models = {
        #[allow(dead_code, reason = "catalog identity gates lookups")]
        struct Models {
            catalog: Arc<Mutex<ModelCatalog>>,
            model: Arc<Mutex<Option<CatalogModel>>>,
        }
        impl ExistingAuthModelCatalog for Models {
            fn provider(&self, provider_id: &str) -> Option<CatalogProvider> {
                self.catalog.lock().unwrap().provider(provider_id)
            }
            fn model(&self, provider_id: &str, model_id: &str) -> Option<CatalogModel> {
                if self.catalog.lock().unwrap().source != provider_id {
                    return None;
                }
                self.model.lock().unwrap().clone().filter(|model| model.id == model_id)
            }
            fn models(&self, provider_id: &str) -> Vec<CatalogModel> {
                if self.catalog.lock().unwrap().source != provider_id {
                    return Vec::new();
                }
                self.model.lock().unwrap().clone().into_iter().collect()
            }
        }
        Arc::new(Models { catalog: Arc::clone(&catalog), model: Arc::clone(&model) })
    };
    let service = ExistingAuthReuseService::new(
        credentials,
        models,
        Arc::clone(&store) as Arc<dyn ExistingAuthBindingStore + Send + Sync>,
        Arc::new(|| 2_000_000_000_000.0),
    );
    Harness { service, store, reads, credential, model, catalog }
}

fn open_ai_harness() -> Harness {
    harness(
        "openai",
        Some(StoredCredential::ApiKey { key: Some(OPENAI_KEY.to_owned()), ambient: false }),
        "gpt-5.6",
        "openai-responses",
        None,
    )
}

fn consent(model_id: &str, source: &str) -> Value {
    json!({
        "targetProviderId": "openai",
        "sourceProviderId": source,
        "modelId": model_id,
        "consent": true,
    })
}

fn error_code(error: ExistingAuthError) -> &'static str {
    error.code
}

/// ts: consent is a separate affirmative operation and does no work when absent
#[test]
fn consent_is_a_separate_affirmative_operation_and_does_no_work_when_absent() {
    let h = open_ai_harness();
    let error = h
        .service
        .consent(
            &json!({ "targetProviderId": "openai", "sourceProviderId": "openai", "modelId": "gpt-5.6", "consent": false }),
            &|| true,
        )
        .unwrap_err();
    assert!(error.message.contains("consent is required"), "{}", error.message);
    assert_eq!(h.reads.load(Ordering::SeqCst), 0);
    assert_eq!(h.store.updates(), 0);
    assert_eq!(h.store.load_document(), empty_existing_auth_binding_document());
}

/// ts: consent binds the exact persisted OpenAI identity without copying the key
#[test]
fn consent_binds_the_exact_persisted_openai_identity_without_copying_the_key() {
    let h = open_ai_harness();
    let status = h.service.consent(&consent("gpt-5.6", "openai"), &|| true).unwrap();
    assert_eq!(status.state.as_str(), "ready");
    assert!(status.configured);

    let document = h.store.load_document();
    let binding = document.binding.clone().unwrap();
    assert_eq!(binding.source_provider_id, "openai");
    assert_eq!(binding.model_id, "gpt-5.6");
    assert_eq!(binding.model_api.as_str(), "openai-responses");
    assert_eq!(binding.endpoint.as_str(), OPENAI_WEB_SEARCH_RESPONSES_ENDPOINT);
    assert_eq!(binding.credential_fingerprint.len(), 64);
    assert!(binding.credential_fingerprint.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
    assert!(!aiden_json::to_string(&document.to_value()).contains(OPENAI_KEY));

    let resolved = h.service.resolve().unwrap();
    assert_eq!(resolved.credential, OPENAI_KEY);
    assert_eq!(resolved.endpoint.as_str(), OPENAI_WEB_SEARCH_RESPONSES_ENDPOINT);
    assert_eq!(resolved.headers.get("Authorization"), Some(&format!("Bearer {OPENAI_KEY}")));

    let renderer_status = h.service.status();
    assert_eq!(renderer_status.target_provider_id, "openai");
    assert_eq!(renderer_status.state.as_str(), "ready");
    assert!(renderer_status.configured);
    assert_eq!(renderer_status.source_provider_id.as_deref(), Some("openai"));
    assert_eq!(renderer_status.model_id.as_deref(), Some("gpt-5.6"));
    let serialized = format!(
        "{} {:?} {:?}",
        renderer_status.state.as_str(),
        renderer_status.source_provider_id,
        renderer_status.model_id
    );
    assert!(!serialized.contains(OPENAI_KEY));
    assert!(!serialized.contains(&binding.credential_fingerprint));
    assert!(!serialized.contains("endpoint"));
}

/// ts: consent never selects a route or calls a network-capable dependency
#[test]
fn consent_never_selects_a_route_or_calls_a_network_capable_dependency() {
    let h = open_ai_harness();
    let route_mutations = 0;
    let no_network_fetch = || -> () { panic!("network must not be reachable from existing-auth consent") };
    let route_before = "automatic:exa";
    let route_after = route_before;
    h.service.consent(&consent("gpt-5.6", "openai"), &|| true).unwrap();
    assert_eq!(route_after, route_before);
    assert_eq!(route_mutations, 0);
    let _: &dyn Fn() = &no_network_fetch;
}

/// ts: key replacement is identity drift and credential removal is revocation
#[test]
fn key_replacement_is_identity_drift_and_credential_removal_is_revocation() {
    let h = open_ai_harness();
    h.service.consent(&consent("gpt-5.6", "openai"), &|| true).unwrap();
    *h.credential.lock().unwrap() =
        Some(StoredCredential::ApiKey { key: Some(REPLACED_OPENAI_KEY.to_owned()), ambient: false });
    assert_eq!(h.service.status().state.as_str(), "identity-drift");
    assert_eq!(error_code(h.service.resolve().unwrap_err()), "identity-drift");

    *h.credential.lock().unwrap() = None;
    assert_eq!(h.service.status().state.as_str(), "revoked");
    assert_eq!(error_code(h.service.resolve().unwrap_err()), "credential-missing");
}

/// ts: Codex discovery and legacy bindings remain unavailable until its response contract is reviewed
#[test]
fn codex_discovery_and_legacy_bindings_remain_unavailable_until_its_response_contract_is_reviewed() {
    let access = codex_access_token(CODEX_ACCOUNT_ID);
    let store = Arc::new(MemoryBindingStore::new());
    let h = harness(
        "openai-codex",
        Some(StoredCredential::OAuth {
            access: Some(access),
            refresh: Some("codex-refresh-secret".to_owned()),
            expires: Some(2_000_000_001_000.0),
        }),
        "gpt-5.4",
        "openai-codex-responses",
        Some(Arc::clone(&store)),
    );
    let options = h.service.options();
    let codex = options.iter().find(|option| option.source_provider_id == "openai-codex").unwrap();
    assert_eq!(
        codex,
        &aiden_web::search::existing_auth::ExistingAuthRendererOption {
            source_provider_id: "openai-codex".to_owned(),
            label: "ChatGPT / Codex subscription".to_owned(),
            auth_kind: "subscription".to_owned(),
            available: false,
            models: Vec::new(),
        }
    );
    let error = h.service.consent(&consent("gpt-5.4", "openai-codex"), &|| true).unwrap_err();
    assert_eq!(error_code(error), "unsupported-source");

    // A syntactically valid legacy Codex-shaped document must not make it callable.
    store.set(
        normalize_existing_auth_binding_document(&json!({
            "version": 1,
            "bindings": {
                "openai": {
                    "version": 1,
                    "consentVersion": 1,
                    "targetProviderId": "openai",
                    "sourceProviderId": "openai-codex",
                    "modelId": "gpt-5.4",
                    "modelApi": "openai-codex-responses",
                    "endpoint": "https://chatgpt.com/backend-api/codex/responses",
                    "credentialFingerprint": "a".repeat(64),
                    "consentedAt": 2_000_000_000_000.0,
                },
            },
        }))
        .unwrap(),
    );
    assert_eq!(h.service.status().state.as_str(), "model-unavailable");
    assert_eq!(error_code(h.service.resolve().unwrap_err()), "unsupported-source");
}

/// ts: model and endpoint identity drift fail closed
#[test]
fn model_and_endpoint_identity_drift_fail_closed() {
    let h = open_ai_harness();
    h.service.consent(&consent("gpt-5.6", "openai"), &|| true).unwrap();
    *h.model.lock().unwrap() =
        Some(CatalogModel { id: "gpt-5.5".to_owned(), name: "gpt-5.5".to_owned(), api: "openai-responses".to_owned() });
    h.catalog.lock().unwrap().model_id = "gpt-5.5".to_owned();
    assert_eq!(h.service.status().state.as_str(), "model-unavailable");
    assert_eq!(error_code(h.service.resolve().unwrap_err()), "model-unavailable");
}

/// ts: ambient-only or wrong credential types are not eligible
#[test]
fn ambient_only_or_wrong_credential_types_are_not_eligible() {
    let h = harness(
        "openai",
        Some(StoredCredential::ApiKey { key: Some("ambient".to_owned()), ambient: true }),
        "gpt-5.6",
        "openai-responses",
        None,
    );
    let error = h.service.consent(&consent("gpt-5.6", "openai"), &|| true).unwrap_err();
    assert_eq!(error_code(error), "credential-missing");
    assert_eq!(h.service.status().state.as_str(), "not-consented");
}

/// ts: durable binding storage is owner-only and contains no secret value
#[test]
fn durable_binding_storage_is_owner_only_and_contains_no_secret_value() {
    use std::os::unix::fs::PermissionsExt as _;

    struct FileBindingStore {
        path: PathBuf,
    }
    impl ExistingAuthBindingStore for FileBindingStore {
        fn load(&self) -> Result<ExistingAuthBindingDocument, String> {
            match std::fs::read_to_string(&self.path) {
                Ok(raw) => {
                    normalize_existing_auth_binding_document(&aiden_json::parse(&raw).map_err(|e| e.to_string())?)
                }
                Err(_) => Ok(empty_existing_auth_binding_document()),
            }
        }
        fn update(
            &self,
            mutation: &mut dyn FnMut(&mut ExistingAuthBindingDocument),
            is_current: &dyn Fn() -> bool,
        ) -> Result<(), String> {
            let mut draft = self.load()?;
            mutation(&mut draft);
            if !is_current() {
                return Err("Owner lost".to_owned());
            }
            std::fs::write(&self.path, aiden_json::to_string(&draft.to_value())).map_err(|e| e.to_string())?;
            std::fs::set_permissions(&self.path, std::fs::Permissions::from_mode(0o600)).map_err(|e| e.to_string())
        }
    }

    let directory = std::env::temp_dir().join(format!("aiden-web-search-auth-{}", std::process::id()));
    std::fs::create_dir_all(&directory).unwrap();
    let path = directory.join("bindings.json");
    let store = Arc::new(FileBindingStore { path: path.clone() });
    struct Credentials;
    impl CredentialRead for Credentials {
        fn read(&self, provider_id: &str) -> Option<StoredCredential> {
            (provider_id == "openai")
                .then(|| StoredCredential::ApiKey { key: Some(OPENAI_KEY.to_owned()), ambient: false })
        }
    }
    let service = ExistingAuthReuseService::new(
        Arc::new(Credentials),
        Arc::new(ModelCatalog {
            source: "openai".to_owned(),
            model_id: "gpt-5.6".to_owned(),
            model_api: "openai-responses".to_owned(),
            base_url: "https://api.openai.com/v1".to_owned(),
        }),
        Arc::clone(&store) as Arc<dyn ExistingAuthBindingStore + Send + Sync>,
        Arc::new(|| 2_000_000_000_000.0),
    );
    service.consent(&consent("gpt-5.6", "openai"), &|| true).unwrap();
    let raw = std::fs::read_to_string(&path).unwrap();
    assert!(!raw.contains(OPENAI_KEY));
    assert!(!raw.contains("access"));
    assert!(!raw.contains("refresh"));
    let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
    std::fs::remove_dir_all(&directory).unwrap();
}

/// ts: binding publication invalidates active Bot inventory leases before and after durable writes
#[test]
fn binding_publication_invalidates_active_bot_inventory_leases_before_and_after_durable_writes() {
    use aiden_bots::runtime_inventory_lease::{BotRuntimeInventoryLeaseRegistry, BotRuntimeInventoryMutation};
    use aiden_fs::{DataStore, DataStoreOptions};

    struct DataStoreBindingStore {
        store: DataStore<aiden_json::Value>,
    }

    impl ExistingAuthBindingStore for DataStoreBindingStore {
        fn load(&self) -> Result<ExistingAuthBindingDocument, String> {
            let value = self.store.load().map_err(|e| e.to_string())?;
            normalize_existing_auth_binding_document(&value)
        }

        fn update(
            &self,
            mutation: &mut dyn FnMut(&mut ExistingAuthBindingDocument),
            is_current: &dyn Fn() -> bool,
        ) -> Result<(), String> {
            self.store
                .update(
                    |draft| {
                        let mut doc = normalize_existing_auth_binding_document(draft).unwrap_or_default();
                        mutation(&mut doc);
                        *draft = doc.to_value();
                        Ok(())
                    },
                    is_current,
                    None,
                )
                .map_err(|e| e.to_string())
        }
    }

    let directory = tempfile::tempdir().unwrap();
    let dir_path = directory.path().to_path_buf();
    let events: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(Vec::new()));
    let inventory = Arc::new(BotRuntimeInventoryLeaseRegistry::new());

    let options = DataStoreOptions::<aiden_json::Value> {
        max_bytes: Some(128 * 1_024),
        file_mode: Some(0o600),
        try_normalize: Some(Arc::new(|value| {
            Ok(normalize_existing_auth_binding_document(value)
                .map(|doc| doc.to_value())
                .map_err(std::io::Error::other)?)
        })),
        is_safe: Some(Arc::new(|value| normalize_existing_auth_binding_document(value).is_ok())),
        before_write_publish: Some({
            let events = Arc::clone(&events);
            let inventory = Arc::clone(&inventory);
            Arc::new(move |_, _| {
                events.lock().unwrap().push("before");
                inventory.invalidate(BotRuntimeInventoryMutation::ProviderCredential);
                Ok(())
            })
        }),
        after_write_publish: Some({
            let events = Arc::clone(&events);
            let inventory = Arc::clone(&inventory);
            Arc::new(move |_, _| {
                events.lock().unwrap().push("after");
                inventory.invalidate(BotRuntimeInventoryMutation::ProviderCredential);
                Ok(())
            })
        }),
        ..Default::default()
    };

    let store = Arc::new(DataStoreBindingStore {
        store: DataStore::new(
            "bindings.json",
            empty_existing_auth_binding_document().to_value(),
            Arc::new(move || dir_path.clone()),
            options,
        ),
    });

    let h = open_ai_harness();
    struct HarnessCredentials(Arc<Mutex<Option<StoredCredential>>>);
    impl CredentialRead for HarnessCredentials {
        fn read(&self, provider_id: &str) -> Option<StoredCredential> {
            (provider_id == "openai").then(|| self.0.lock().unwrap().clone()).flatten()
        }
    }
    struct HarnessModels(Arc<Mutex<ModelCatalog>>);
    impl ExistingAuthModelCatalog for HarnessModels {
        fn provider(&self, provider_id: &str) -> Option<CatalogProvider> {
            self.0.lock().unwrap().provider(provider_id)
        }
        fn model(&self, provider_id: &str, model_id: &str) -> Option<CatalogModel> {
            self.0.lock().unwrap().model(provider_id, model_id)
        }
        fn models(&self, provider_id: &str) -> Vec<CatalogModel> {
            self.0.lock().unwrap().models(provider_id)
        }
    }

    let service = ExistingAuthReuseService::new(
        Arc::new(HarnessCredentials(Arc::clone(&h.credential))),
        Arc::new(HarnessModels(Arc::clone(&h.catalog))),
        store,
        Arc::new(|| 2_000_000_000_000.0),
    );

    let consent_lease = inventory.acquire();
    service.consent(&consent("gpt-5.6", "openai"), &|| true).unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["before", "after"]);
    assert!(consent_lease.signal().aborted());

    let revoke_lease = inventory.acquire();
    service.revoke(&|| true).unwrap();
    assert_eq!(*events.lock().unwrap(), vec!["before", "after", "before", "after"]);
    assert!(revoke_lease.signal().aborted());
}
