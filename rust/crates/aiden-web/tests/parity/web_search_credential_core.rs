//! port-of: main/services/web-search-credential-core.test.ts
//!
//! Credential access against an in-memory encrypted-store fake (never the real Keychain).

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_web::extract_keys::web_search_index_secret_id;
use aiden_web::search::key_pool::KeyPoolStrategy;
use aiden_web::search::registry::ProviderConfig;
use aiden_web::web_search_credentials::{
    IsCurrent, MAX_WEB_SEARCH_CREDENTIAL_BYTES, MAX_WEB_SEARCH_CREDENTIAL_CHARS, WebSearchCredentialAccess,
    WebSearchSecretPort, normalize_web_search_credential, web_search_credential_reference,
};

#[derive(Default)]
struct FakeSecrets {
    bound: Mutex<HashMap<String, (String, String)>>,
    legacy: Mutex<HashMap<String, String>>,
    calls: Mutex<Vec<(String, String)>>,
    /// The pool fake (`poolSecrets`) neither records calls nor reads legacy slots.
    pool_mode: bool,
}

impl FakeSecrets {
    fn bound_key(&self, id: &str) -> Option<(String, String)> {
        self.bound.lock().unwrap().get(id).cloned()
    }
    fn has(&self, id: &str) -> bool {
        self.bound.lock().unwrap().contains_key(id)
    }
    fn size(&self) -> usize {
        self.bound.lock().unwrap().len()
    }
    fn record(&self, operation: &str, id: &str) {
        if !self.pool_mode {
            self.calls.lock().unwrap().push((operation.to_owned(), id.to_owned()));
        }
    }
}

impl WebSearchSecretPort for FakeSecrets {
    fn get_provider_key(&self, secret_id: &str, binding: &str) -> Option<String> {
        self.bound.lock().unwrap().get(secret_id).filter(|(_, b)| b == binding).map(|(key, _)| key.clone())
    }
    fn get_or_bind_legacy_provider_key(&self, secret_id: &str, binding: &str) -> Option<String> {
        if self.pool_mode {
            return None;
        }
        self.record("legacy-read", secret_id);
        if let Some((key, existing)) = self.bound_key(secret_id) {
            return (existing == binding).then_some(key);
        }
        let key = self.legacy.lock().unwrap().get(secret_id).cloned()?;
        self.bound.lock().unwrap().insert(secret_id.to_owned(), (key.clone(), binding.to_owned()));
        Some(key)
    }
    fn set_provider_key(
        &self,
        secret_id: &str,
        key: &str,
        binding: &str,
        is_current: IsCurrent<'_>,
    ) -> Result<(), String> {
        if !is_current() {
            return Err("stale mutation".to_owned());
        }
        self.record("set", secret_id);
        self.bound.lock().unwrap().insert(secret_id.to_owned(), (key.to_owned(), binding.to_owned()));
        Ok(())
    }
    fn delete_key(&self, secret_id: &str, is_current: IsCurrent<'_>) -> Result<(), String> {
        if !is_current() {
            return Err("stale mutation".to_owned());
        }
        self.record("delete", secret_id);
        self.bound.lock().unwrap().remove(secret_id);
        self.legacy.lock().unwrap().remove(secret_id);
        Ok(())
    }
    fn delete_key_family(&self, secret_id: &str, is_current: IsCurrent<'_>) -> Result<(), String> {
        if !is_current() {
            return Err("stale mutation".to_owned());
        }
        self.record("delete-family", secret_id);
        let prefix = format!("{secret_id}:");
        self.bound.lock().unwrap().retain(|key, _| key != secret_id && !key.starts_with(&prefix));
        Ok(())
    }
}

fn fake_secrets(legacy: &[(&str, &str)]) -> (Arc<FakeSecrets>, WebSearchCredentialAccess) {
    let secrets = Arc::new(FakeSecrets::default());
    for (id, key) in legacy {
        secrets.legacy.lock().unwrap().insert((*id).to_owned(), (*key).to_owned());
    }
    let access = WebSearchCredentialAccess::new(Arc::clone(&secrets) as Arc<dyn WebSearchSecretPort>, Arc::new(|| 0));
    (secrets, access)
}

fn pool_secrets() -> (Arc<FakeSecrets>, WebSearchCredentialAccess) {
    let secrets = Arc::new(FakeSecrets { pool_mode: true, ..FakeSecrets::default() });
    let next_id = Arc::new(Mutex::new(0));
    let clock = Arc::new(Mutex::new(100_i64));
    let now = Arc::new(move || {
        let mut now = clock.lock().unwrap();
        *now += 1;
        *now
    });
    let access = WebSearchCredentialAccess::new(Arc::clone(&secrets) as Arc<dyn WebSearchSecretPort>, now)
        .with_entry_ids(Arc::new(move || {
            let mut id = next_id.lock().unwrap();
            *id += 1;
            format!("entry{id}")
        }));
    (secrets, access)
}

fn s(value: &str) -> Value {
    Value::from(value)
}

fn endpoint(url: &str) -> ProviderConfig {
    ProviderConfig { endpoint: Some(url.to_owned()), zone: None }
}

/// ts: credential references use stable provider IDs and reviewed endpoint bindings
#[test]
fn credential_references_use_stable_provider_ids_and_reviewed_endpoint_bindings() {
    let exa = web_search_credential_reference("exa", None).unwrap();
    assert_eq!(exa.secret_id, "web-search:exa:api-key");
    assert_eq!(exa.legacy_secret_id, Some("exa"));
    assert_eq!(
        exa.binding,
        r#"{"version":1,"providerId":"exa","credentialSlot":"api-key","endpoint":"https://api.exa.ai"}"#
    );

    let self_hosted =
        web_search_credential_reference("firecrawl", Some(&endpoint("https://search.example.test/api/"))).unwrap();
    assert_eq!(self_hosted.secret_id, "web-search:firecrawl:api-key");
    let binding = aiden_json::parse(&self_hosted.binding).unwrap();
    assert_eq!(binding.get("endpoint").and_then(Value::as_str), Some("https://search.example.test/api"));
    assert!(web_search_credential_reference("firecrawl", None).unwrap_err().contains("requires an explicit endpoint"));
    assert!(
        web_search_credential_reference("firecrawl", Some(&endpoint("https://user:password@search.example.test/api")))
            .unwrap_err()
            .contains("invalid")
    );
    assert!(web_search_credential_reference("serpbase", None).unwrap_err().contains("does not accept"));
}

/// ts: namespaced credentials resolve before the legacy Exa key and remove both slots
#[test]
fn namespaced_credentials_resolve_before_the_legacy_exa_key_and_remove_both_slots() {
    let (h, access) = fake_secrets(&[("exa", "legacy-exa-key")]);
    let exa = access.reference("exa", None).unwrap();

    assert_eq!(access.read(&exa).as_deref(), Some("legacy-exa-key"));
    assert!(access.has(&exa));
    assert_eq!(h.bound_key("exa"), Some(("legacy-exa-key".to_owned(), exa.binding.clone())));

    access.set(&exa, &s("  replacement-key  ")).unwrap();
    assert_eq!(h.bound_key(&exa.secret_id), Some(("replacement-key".to_owned(), exa.binding.clone())));
    // A rollback build can still read the old slot until the credential is explicitly removed;
    // the namespaced slot always wins first.
    assert_eq!(h.legacy.lock().unwrap().get("exa").map(String::as_str), Some("legacy-exa-key"));
    assert_eq!(access.read(&exa).as_deref(), Some("replacement-key"));

    let brave = access.reference("brave", None).unwrap();
    access.set(&brave, &s("brave-key")).unwrap();
    assert!(h.has(&brave.secret_id));
    assert!(!h.legacy.lock().unwrap().contains_key("brave"));
    access.remove(&exa).unwrap();
    assert!(!access.has(&exa));
    assert!(!h.has(&exa.secret_id));
    assert!(!h.has("exa"));
    assert!(!h.legacy.lock().unwrap().contains_key("exa"));
    assert_eq!(access.read(&brave).as_deref(), Some("brave-key"));
}

/// ts: credentials are bound to the exact provider endpoint and never fall through
#[test]
fn credentials_are_bound_to_the_exact_provider_endpoint_and_never_fall_through() {
    let (_h, access) = fake_secrets(&[]);
    let first = access.reference("firecrawl", Some(&endpoint("https://one.example.test/api"))).unwrap();
    let second = access.reference("firecrawl", Some(&endpoint("https://two.example.test/api"))).unwrap();
    access.set(&first, &s("firecrawl-key")).unwrap();
    assert_eq!(access.read(&first).as_deref(), Some("firecrawl-key"));
    assert_eq!(access.read(&second), None);
    assert!(!access.has(&second));
}

/// ts: credential writes reject bounded/control-character input without echoing secrets
#[test]
fn credential_writes_reject_bounded_control_character_input_without_echoing_secrets() {
    let (h, access) = fake_secrets(&[]);
    let reference = access.reference("exa", None).unwrap();
    let private_value = "PRIVATE_WEB_SEARCH_KEY_5f9a";
    assert_eq!(normalize_web_search_credential(&s("  key  ")).unwrap(), "key");
    assert!(normalize_web_search_credential(&s(&"x".repeat(MAX_WEB_SEARCH_CREDENTIAL_CHARS))).is_ok());
    assert!(normalize_web_search_credential(&s(&"😀".repeat(MAX_WEB_SEARCH_CREDENTIAL_BYTES / 4))).is_ok());

    let invalid = [
        Value::Null,
        Value::Number(42.0),
        s(""),
        s(" \t "),
        s(&format!("{private_value}\nnext")),
        s(&format!("{private_value}\u{0085}next")),
        s(&"x".repeat(MAX_WEB_SEARCH_CREDENTIAL_CHARS + 1)),
        s(&"😀".repeat(MAX_WEB_SEARCH_CREDENTIAL_BYTES / 4 + 1)),
    ];
    for value in &invalid {
        let error = normalize_web_search_credential(value).unwrap_err();
        assert!(!error.contains(private_value));
        let error = access.set(&reference, value).unwrap_err();
        assert!(!error.contains(private_value));
    }
    assert_eq!(h.size(), 0);
    assert!(!h.calls.lock().unwrap().iter().any(|(operation, _)| operation == "set"));
}

/// ts: credential mutation guards are forwarded before publication
#[test]
fn credential_mutation_guards_are_forwarded_before_publication() {
    let (h, access) = fake_secrets(&[]);
    let reference = access.reference("exa", None).unwrap();
    let stale = || false;
    assert!(access.set_guarded(&reference, &s("key"), &stale).unwrap_err().contains("stale mutation"));
    assert!(access.remove_guarded(&reference, &stale).unwrap_err().contains("stale mutation"));
    assert_eq!(h.size(), 0);
    assert!(h.calls.lock().unwrap().is_empty());
}

/// ts: a key saved before pools existed becomes the first pool entry
#[test]
fn a_key_saved_before_pools_existed_becomes_the_first_pool_entry() {
    let (_h, access) = pool_secrets();
    let tavily = access.reference("tavily", None).unwrap();
    access.set(&tavily, &s("tvly-legacy")).unwrap();

    let listed = access.list_pool(&tavily).unwrap();
    assert_eq!(listed.entries.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), ["primary"]);
    let pool = access.read_pool(&tavily);
    assert_eq!(pool.strategy, KeyPoolStrategy::Ordered);
    assert_eq!(
        pool.keys.iter().map(|key| (key.id.as_str(), key.key.as_str())).collect::<Vec<_>>(),
        [("primary", "tvly-legacy")]
    );
    assert_eq!(access.read(&tavily).as_deref(), Some("tvly-legacy"));
}

/// ts: provider removal deletes orphaned pool secrets without trusting the index
#[test]
fn provider_removal_deletes_orphaned_pool_secrets_without_trusting_the_index() {
    let (h, access) = pool_secrets();
    let tavily = access.reference("tavily", None).unwrap();
    let index_id = web_search_index_secret_id(&tavily.secret_id);
    let orphaned_id = format!("{}:pool:orphaned-entry", tavily.secret_id);
    {
        let mut bound = h.bound.lock().unwrap();
        bound.insert(tavily.secret_id.clone(), ("primary-key".to_owned(), tavily.binding.clone()));
        bound.insert(index_id.clone(), ("{corrupt".to_owned(), tavily.binding.clone()));
        bound.insert(orphaned_id.clone(), ("unindexed-secondary-key".to_owned(), tavily.binding.clone()));
    }

    access.remove(&tavily).unwrap();

    assert!(!h.has(&tavily.secret_id));
    assert!(!h.has(&index_id));
    assert!(!h.has(&orphaned_id));
}

/// ts: provider pool removal leaves secrets intact when its mutation owner is stale
#[test]
fn provider_pool_removal_leaves_secrets_intact_when_its_mutation_owner_is_stale() {
    let (h, access) = pool_secrets();
    let tavily = access.reference("tavily", None).unwrap();
    let orphaned_id = format!("{}:pool:orphaned-entry", tavily.secret_id);
    {
        let mut bound = h.bound.lock().unwrap();
        bound.insert(tavily.secret_id.clone(), ("primary-key".to_owned(), tavily.binding.clone()));
        bound.insert(orphaned_id.clone(), ("secondary-key".to_owned(), tavily.binding.clone()));
    }

    assert!(access.remove_guarded(&tavily, &|| false).unwrap_err().contains("stale mutation"));

    assert!(h.has(&tavily.secret_id));
    assert!(h.has(&orphaned_id));
}

/// ts: pool keys can be added, reordered, re-strategized, and removed without exposing keys
#[test]
fn pool_keys_can_be_added_reordered_re_strategized_and_removed_without_exposing_keys() {
    let (h, access) = pool_secrets();
    let tavily = access.reference("tavily", None).unwrap();

    access.add_pool_key(&tavily, &s("tvly-one"), None).unwrap();
    access.add_pool_key(&tavily, &s("tvly-two"), Some("Team")).unwrap();
    let added = access.add_pool_key(&tavily, &s("tvly-three"), None).unwrap();
    assert_eq!(
        added.entries.iter().map(|entry| (entry.id.as_str(), entry.label.as_str())).collect::<Vec<_>>(),
        [("primary", "Key 1"), ("entry1", "Team"), ("entry2", "Key 3")]
    );
    assert!(!aiden_web::search::key_pool::serialize_key_pool_document(&added).contains("tvly-"));
    assert!(!format!("{added:?}").contains("tvly-"));
    // The first pooled key lives in the pre-pool slot for single-key readers.
    assert_eq!(access.read(&tavily).as_deref(), Some("tvly-one"));

    assert!(access.add_pool_key(&tavily, &s(" tvly-two "), None).unwrap_err().contains("already in the pool"));

    let order = |ids: &[&str]| ids.iter().map(|id| (*id).to_owned()).collect::<Vec<_>>();
    access.reorder_pool(&tavily, &order(&["entry2", "primary", "entry1"])).unwrap();
    assert_eq!(
        access.read_pool(&tavily).keys.iter().map(|key| key.key.as_str()).collect::<Vec<_>>(),
        ["tvly-three", "tvly-one", "tvly-two"]
    );
    assert_eq!(access.read(&tavily).as_deref(), Some("tvly-three"));
    assert!(access.reorder_pool(&tavily, &order(&["entry2", "primary"])).unwrap_err().contains("no longer matches"));

    let strategy = access.set_pool_strategy(&tavily, "round-robin").unwrap();
    assert_eq!(strategy.strategy, KeyPoolStrategy::RoundRobin);
    assert!(access.set_pool_strategy(&tavily, "random").is_err());

    let removed = access.remove_pool_key(&tavily, "entry2").unwrap();
    assert_eq!(removed.entries.iter().map(|entry| entry.id.as_str()).collect::<Vec<_>>(), ["primary", "entry1"]);
    assert_eq!(access.read(&tavily).as_deref(), Some("tvly-one"));
    assert!(!h.bound.lock().unwrap().values().any(|(key, _)| key == "tvly-three"));
    assert!(access.remove_pool_key(&tavily, "entry2").unwrap_err().contains("no longer in the pool"));

    // Removing the provider credential clears every pooled slot and the index.
    access.remove(&tavily).unwrap();
    assert!(!access.has(&tavily));
    let pool = access.read_pool(&tavily);
    assert_eq!(pool.strategy, KeyPoolStrategy::Ordered);
    assert!(pool.keys.is_empty());
    assert_eq!(h.size(), 0);
}

/// ts: the pool refuses a ninth key and non-pool providers keep single-key behavior
#[test]
fn the_pool_refuses_a_ninth_key_and_non_pool_providers_keep_single_key_behavior() {
    let (_h, access) = pool_secrets();
    let tavily = access.reference("tavily", None).unwrap();
    for index in 0..8 {
        access.add_pool_key(&tavily, &s(&format!("tvly-{index}")), None).unwrap();
    }
    assert!(access.add_pool_key(&tavily, &s("tvly-9"), None).unwrap_err().contains("at most 8 keys"));

    let brave = access.reference("brave", None).unwrap();
    assert!(access.list_pool(&brave).unwrap_err().contains("does not support multiple API keys"));
    access.set(&brave, &s("brave-key")).unwrap();
    let pool = access.read_pool(&brave);
    assert_eq!(pool.strategy, KeyPoolStrategy::Ordered);
    assert_eq!(
        pool.keys.iter().map(|key| (key.id.as_str(), key.key.as_str())).collect::<Vec<_>>(),
        [("primary", "brave-key")]
    );
}

/// ts: concurrent pool edits are serialized so neither is lost
#[test]
fn concurrent_pool_edits_are_serialized_so_neither_is_lost() {
    let (_h, access) = pool_secrets();
    let access = Arc::new(access);
    let tavily = access.reference("tavily", None).unwrap();
    let handles: Vec<_> = ["tvly-a", "tvly-b", "tvly-c"]
        .into_iter()
        .map(|key| {
            let access = Arc::clone(&access);
            let tavily = tavily.clone();
            std::thread::spawn(move || access.add_pool_key(&tavily, &s(key), None).unwrap())
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    let mut keys: Vec<String> = access.read_pool(&tavily).keys.into_iter().map(|key| key.key).collect();
    keys.sort();
    assert_eq!(keys, ["tvly-a", "tvly-b", "tvly-c"]);
}

/// ts: a corrupt pool index falls back to the saved primary key
#[test]
fn a_corrupt_pool_index_falls_back_to_the_saved_primary_key() {
    let (h, access) = pool_secrets();
    let tavily = access.reference("tavily", None).unwrap();
    access.add_pool_key(&tavily, &s("tvly-a"), None).unwrap();
    access.add_pool_key(&tavily, &s("tvly-b"), None).unwrap();
    let index_slot = h.bound.lock().unwrap().keys().find(|id| id.ends_with(":pool-index")).cloned().unwrap();
    h.bound.lock().unwrap().insert(index_slot, ("{not json".to_owned(), tavily.binding.clone()));
    assert_eq!(
        access.read_pool(&tavily).keys.iter().map(|key| (key.id.as_str(), key.key.as_str())).collect::<Vec<_>>(),
        [("primary", "tvly-a")]
    );
}
