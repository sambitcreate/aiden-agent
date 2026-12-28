//! port-of: main/services/config-store-core.test.ts

use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_config::PortableConfigStores;
use aiden_json::{Object, Value, json};
use aiden_settings_service::{ConfigStore, KeyMigration, SecretsPort};

struct Base {
    dir: tempfile::TempDir,
}

impl Base {
    fn new() -> Self {
        let dir = tempfile::Builder::new().prefix("aiden-config-store-").tempdir().unwrap();
        fs::create_dir_all(dir.path().join("userData")).unwrap();
        Self { dir }
    }
    fn portable_root(&self) -> std::path::PathBuf {
        self.dir.path().join("dot-aiden")
    }
    fn user_data(&self) -> std::path::PathBuf {
        self.dir.path().join("userData")
    }
    fn portable_file(&self) -> std::path::PathBuf {
        self.portable_root().join("config.json")
    }
    fn local_file(&self) -> std::path::PathBuf {
        self.user_data().join("config.json")
    }
    fn cache_file(&self) -> std::path::PathBuf {
        self.user_data().join("provider-model-cache.json")
    }
    fn stores(&self) -> PortableConfigStores {
        PortableConfigStores::new(
            aiden_config::ConfigRoots {
                portable: self.portable_root(),
                user_data: self.user_data(),
                home: self.dir.path().to_path_buf(),
            },
            aiden_config::StoreHooks::default(),
        )
    }
}

/// `fakeSecrets`: one raw record map, as the TS fake keeps it, with bindings stored beside
/// each key under `__test_binding__:<id>`.
#[derive(Default)]
struct FakeSecrets {
    keys: Mutex<Object>,
    reads: AtomicUsize,
    migrate_calls: AtomicUsize,
    /// When set, `migrateKeys` throws this error (a keychain failure).
    fail_migrate: Mutex<Option<String>>,
}

fn binding_id(id: &str) -> String {
    format!("__test_binding__:{id}")
}

impl FakeSecrets {
    fn with_keys(initial: Value) -> Self {
        Self { keys: Mutex::new(initial.as_object().cloned().unwrap()), ..Self::default() }
    }
    fn set(&self, id: &str, value: Value) {
        self.keys.lock().unwrap().insert(id, value);
    }
    fn get(&self, id: &str) -> Option<Value> {
        self.keys.lock().unwrap().get(id).cloned()
    }
}

fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => *n != 0.0 && !n.is_nan(),
        Some(Value::String(s)) => !s.as_str().is_empty(),
        Some(_) => true,
    }
}

impl SecretsPort for FakeSecrets {
    fn has_key(&self, provider_id: &str) -> bool {
        truthy(self.keys.lock().unwrap().get(provider_id))
    }
    fn get_provider_key(&self, provider_id: &str, binding: &str) -> Option<String> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        let keys = self.keys.lock().unwrap();
        let key = keys.get(provider_id)?.as_str()?;
        (keys.get(&binding_id(provider_id)).and_then(Value::as_str) == Some(binding)).then(|| key.to_owned())
    }
    fn delete_provider_key_with_quarantine(&self, provider_id: &str) {
        let mut keys = self.keys.lock().unwrap();
        keys.remove(provider_id);
        keys.remove(&binding_id(provider_id));
    }
    fn migrate_keys(&self, migrate: &mut dyn FnMut(&mut Object) -> bool) -> Result<(), String> {
        self.migrate_calls.fetch_add(1, Ordering::SeqCst);
        if let Some(error) = self.fail_migrate.lock().unwrap().clone() {
            return Err(error);
        }
        migrate(&mut self.keys.lock().unwrap());
        Ok(())
    }
    fn migrate_provider_keys_with_bindings(&self, migrations: &[KeyMigration]) -> Result<bool, String> {
        let mut keys = self.keys.lock().unwrap();
        let mut by_target: Vec<(String, String, Vec<String>)> = Vec::new();
        for migration in migrations {
            match by_target.iter_mut().find(|(id, _, _)| *id == migration.provider_id) {
                Some((_, binding, _)) if *binding != migration.binding => return Ok(false),
                Some((_, _, sources)) => sources.push(migration.legacy_provider_id.clone()),
                None => by_target.push((
                    migration.provider_id.clone(),
                    migration.binding.clone(),
                    vec![migration.legacy_provider_id.clone()],
                )),
            }
        }
        let mut pending: Vec<(String, String, String)> = Vec::new();
        for (id, binding, sources) in &by_target {
            let present: Vec<&String> = sources.iter().filter(|source| keys.contains_key(source)).collect();
            if present.len() > 1 {
                return Ok(false);
            }
            if let Some(source) = present.first() {
                if keys.get(source).and_then(Value::as_str).is_none()
                    || keys.contains_key(id)
                    || keys.contains_key(&binding_id(id))
                {
                    return Ok(false);
                }
                pending.push(((*source).clone(), id.clone(), binding.clone()));
                continue;
            }
            let has_key = keys.contains_key(id);
            let has_binding = keys.contains_key(&binding_id(id));
            if !has_key && !has_binding {
                continue;
            }
            if keys.get(id).and_then(Value::as_str).is_none()
                || keys.get(&binding_id(id)).and_then(Value::as_str) != Some(binding.as_str())
            {
                return Ok(false);
            }
        }
        for (source, id, binding) in pending {
            let value = keys.get(&source).cloned().unwrap();
            keys.insert(id.as_str(), value);
            keys.insert(binding_id(&id), Value::from(binding.as_str()));
            keys.remove(&source);
        }
        Ok(true)
    }
}

pub(super) struct Harness {
    base: Base,
    pub(super) store: ConfigStore,
    secrets: Arc<FakeSecrets>,
}

pub(super) fn harness(legacy: Option<Value>) -> Harness {
    let base = Base::new();
    if let Some(legacy) = legacy {
        fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();
    }
    let secrets = Arc::new(FakeSecrets::default());
    let store = ConfigStore::new(base.stores(), secrets.clone());
    Harness { base, store, secrets }
}

pub(super) fn read_json(path: &Path) -> Value {
    aiden_json::parse(&fs::read_to_string(path).unwrap()).unwrap()
}

fn provider() -> Value {
    json!({
        "id": "custom:lmstudio",
        "kind": "openai",
        "label": "LM Studio",
        "baseUrl": "http://localhost:1234/v1",
        "models": ["qwen3-8b"],
        "modelMetadata": { "qwen3-8b": { "source": "lmstudio" } },
        "needsKey": false,
        "deployment": "local",
    })
}

fn only(list: Vec<Value>) -> Value {
    list.into_iter().next().unwrap()
}

/// ts: a saved provider splits across the portable file and the local cache
#[test]
fn a_saved_provider_splits_across_the_portable_file_and_the_local_cache() {
    let h = harness(None);
    let provider = provider();
    let saved = h.store.save_provider(&provider).unwrap();

    assert_eq!(saved.get("id"), provider.get("id"));
    assert_eq!(saved.get("models"), provider.get("models"), "the caller still sees one whole provider");

    let portable = read_json(&h.base.portable_file());
    let first = &portable.get("providers").unwrap().as_array().unwrap()[0];
    assert!(!first.as_object().unwrap().contains_key("models"));
    assert!(!first.as_object().unwrap().contains_key("modelMetadata"));
    assert_eq!(first.get("baseUrl"), provider.get("baseUrl"));

    let cache = read_json(&h.base.cache_file());
    assert_eq!(
        cache.get("byProvider").unwrap().get("custom:lmstudio"),
        Some(&json!({ "models": ["qwen3-8b"], "modelMetadata": { "qwen3-8b": { "source": "lmstudio" } } }))
    );
}

/// ts: listProviders recombines intent with this machine's cache
#[test]
fn list_providers_recombines_intent_with_this_machines_cache() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), provider().get("models"));
    assert_eq!(listed.get("modelMetadata"), provider().get("modelMetadata"));
    assert_eq!(listed.get("hasKey"), Some(&json!(false)));
    assert!(h.store.provider_legacy_credential_migration_ready());
    assert!(h.store.legacy_provider_key_owned_by_builtin("openai"), "no alias claims the legacy id");
    assert_eq!(h.secrets.migrate_calls.load(Ordering::SeqCst), 1);
}

/// ts: getProvider recombines intent with this machine's cache
#[test]
fn get_provider_recombines_intent_with_this_machines_cache() {
    let h = harness(None);
    let provider = provider();
    h.store.save_provider(&provider).unwrap();

    assert_eq!(h.store.get_provider("custom:lmstudio").unwrap(), Some(provider));
    assert_eq!(h.store.get_provider("nope").unwrap(), None);
}

/// ts: listStoredProviders returns composed providers without consulting the keychain
#[test]
fn list_stored_providers_returns_composed_providers_without_consulting_the_keychain() {
    let h = harness(None);
    let provider = provider();
    h.store.save_provider(&provider).unwrap();
    h.secrets.set("custom:lmstudio", json!("ciphertext"));
    h.store.list_providers().unwrap(); // settle seeding and secret migration first
    let before = h.secrets.reads.load(Ordering::SeqCst);

    assert_eq!(h.store.list_stored_providers().unwrap(), vec![provider]);
    assert_eq!(h.secrets.reads.load(Ordering::SeqCst), before);
    h.store.list_providers().unwrap();
    assert!(h.secrets.reads.load(Ordering::SeqCst) > before, "the full listing still reports key presence");
}

/// ts: a provider with no local cache lists with an empty model list
#[test]
fn a_provider_with_no_local_cache_lists_with_an_empty_model_list() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store.stores().model_cache.save(json!({ "byProvider": {} }), &|| true).unwrap();

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), Some(&json!([])));
    assert_eq!(listed.get("baseUrl"), provider().get("baseUrl"));
    assert_eq!(listed.get("hasKey"), Some(&json!(false)));
}

/// ts: an upsert that omits modelMetadata keeps what is already cached
#[test]
fn an_upsert_that_omits_model_metadata_keeps_what_is_already_cached() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    let mut without = provider().as_object().unwrap().clone();
    without.remove("modelMetadata");
    without.insert("label", "Renamed".into());

    let saved = h.store.save_provider(&Value::Object(without)).unwrap();
    assert_eq!(saved.get("label"), Some(&json!("Renamed")));
    assert_eq!(saved.get("modelMetadata"), provider().get("modelMetadata"), "cache is retained, not blanked");
}

/// ts: removing a provider clears its cache entry and its key
#[test]
fn removing_a_provider_clears_its_cache_entry_and_its_key() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.secrets.set("custom:lmstudio", json!("ciphertext"));

    h.store.remove_provider("custom:lmstudio").unwrap();

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    let cache = read_json(&h.base.cache_file());
    assert_eq!(cache.get("byProvider"), Some(&json!({})), "no orphan cache under an ID nothing references");
    assert!(!h.secrets.get("custom:lmstudio").is_some());
}

/// ts: resolveProviderId reads the aliases from the portable file
#[test]
fn resolve_provider_id_reads_the_aliases_from_the_portable_file() {
    let h = harness(Some(json!({
        "providers": [],
        "providerIdAliases": { "ancient": "custom-ancient" },
        "settings": {},
        "seeded": true,
    })));

    assert_eq!(h.store.resolve_provider_id(Some("ancient")).unwrap(), Some("custom-ancient".into()));
    assert_eq!(h.store.resolve_provider_id(None).unwrap(), None);
}

fn restart(h: &Harness) -> ConfigStore {
    ConfigStore::new(h.base.stores(), Arc::new(FakeSecrets::default()))
}

fn workspace(id: &str, name: &str) -> Value {
    json!({ "id": id, "name": name, "permission": "ask", "folderPath": "/Users/someone/projects/thing", "createdAt": 1, "updatedAt": 1 })
}

/// ts: MCP servers and skills are portable; workspaces and settings are not
#[test]
fn mcp_servers_and_skills_are_portable_workspaces_and_settings_are_not() {
    let h = harness(None);
    h.store
        .save_mcp_server(
            &json!({ "id": "fs", "name": "Filesystem", "transport": "stdio", "command": "mcp-fs", "enabled": true }),
        )
        .unwrap();
    h.store
        .save_skill(
            &json!({ "id": "s1", "name": "Summarize", "description": "d", "instructions": "i", "enabled": true }),
        )
        .unwrap();
    h.store.stores().save_workspace(&workspace("w1", "Thing"), None).unwrap();
    h.store.set_settings(&json!({ "exaEnabled": true, "showLocalModelReasoning": false })).unwrap();

    let portable = fs::read_to_string(h.base.portable_file()).unwrap();
    assert!(portable.contains("mcp-fs"));
    assert!(portable.contains("Summarize"));
    assert!(!portable.contains("/Users/someone/projects/thing"));
    assert!(!portable.contains("exaEnabled"));

    let local = read_json(&h.base.local_file());
    assert!(
        local
            .get("workspaces")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|workspace| workspace.get("id") == Some(&json!("w1")))
    );
    let mut expected = aiden_json::Object::new();
    expected.insert("approvalModeOrigin", json!("fresh"));
    expected.insert("exaEnabled", json!(true));
    expected.insert("showLocalModelReasoning", json!(false));
    expected.insert("webSearch", aiden_web::search::registry::fresh_web_search_settings().to_value());
    assert_eq!(read_json(&h.base.user_data().join("settings.json")).get("settings"), Some(&Value::Object(expected)));
}

/// ts: botMessaging validates booleans and persists only off
#[test]
fn bot_messaging_validates_booleans_and_persists_only_off() {
    let h = harness(None);
    let error = h.store.set_settings(&json!({ "botMessaging": "no" })).unwrap_err().to_string();
    assert!(error.to_lowercase().contains("messaging"), "{error}");
    h.store.set_settings(&json!({ "botMessaging": false })).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("botMessaging"), Some(&json!(false)));
    h.store.set_settings(&json!({ "botMessaging": true })).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("botMessaging"), None);
}

/// ts: cache warming is off by default and persists only an explicit boolean opt-in
#[test]
fn cache_warming_is_off_by_default_and_persists_only_an_explicit_boolean_opt_in() {
    let h = harness(None);
    assert!(!h.store.get_settings().unwrap().get("cacheWarmingEnabled").and_then(Value::as_bool).unwrap_or(false));
    h.store.set_settings(&json!({ "cacheWarmingEnabled": true })).unwrap();
    let restarted = restart(&h);
    assert_eq!(restarted.get_settings().unwrap().get("cacheWarmingEnabled"), Some(&json!(true)));
    assert!(restarted.set_settings(&json!({ "cacheWarmingEnabled": "true" })).is_err());
    restarted.set_settings(&json!({ "cacheWarmingEnabled": false })).unwrap();
    assert_eq!(restarted.get_settings().unwrap().get("cacheWarmingEnabled"), Some(&json!(false)));
}

/// ts: hour-long prompt caches are off by default and persist only an explicit boolean opt-in
#[test]
fn hour_long_prompt_caches_are_off_by_default_and_persist_only_an_explicit_boolean_opt_in() {
    let h = harness(None);
    assert!(!h.store.get_settings().unwrap().get("longPromptCacheRetention").and_then(Value::as_bool).unwrap_or(false));
    h.store.set_settings(&json!({ "longPromptCacheRetention": true })).unwrap();
    let restarted = restart(&h);
    assert_eq!(restarted.get_settings().unwrap().get("longPromptCacheRetention"), Some(&json!(true)));
    assert!(
        !restarted.get_settings().unwrap().get("cacheWarmingEnabled").and_then(Value::as_bool).unwrap_or(false),
        "the hour does not turn on warming"
    );
    assert!(restarted.set_settings(&json!({ "longPromptCacheRetention": 1 })).is_err());
    restarted.set_settings(&json!({ "longPromptCacheRetention": false })).unwrap();
    assert_eq!(restarted.get_settings().unwrap().get("longPromptCacheRetention"), Some(&json!(false)));
}

/// ts: local classifier opt-in persists independently of cached models and can be disabled
#[test]
fn local_classifier_opt_in_persists_independently_of_cached_models_and_can_be_disabled() {
    let h = harness(None);
    let mut enabled = provider().as_object().unwrap().clone();
    enabled.insert("llamaCppClassifierEnabled", Value::Bool(true));
    h.store.save_provider(&Value::Object(enabled.clone())).unwrap();
    let restarted = ConfigStore::new_shared(h.store.shared_stores(), Arc::new(FakeSecrets::default()));
    h.store.list_providers().unwrap();
    assert_eq!(
        restarted.get_provider("custom:lmstudio").unwrap().unwrap().get("llamaCppClassifierEnabled"),
        Some(&json!(true))
    );
    let portable = read_json(&h.base.portable_file());
    let first = &portable.get("providers").unwrap().as_array().unwrap()[0];
    assert_eq!(first.get("llamaCppClassifierEnabled"), Some(&json!(true)));
    assert!(!first.as_object().unwrap().contains_key("models"));
    enabled.insert("llamaCppClassifierEnabled", Value::Bool(false));
    restarted.save_provider(&Value::Object(enabled)).unwrap();
    assert_eq!(
        h.store.get_provider("custom:lmstudio").unwrap().unwrap().get("llamaCppClassifierEnabled"),
        Some(&json!(false))
    );
    let mut invalid = provider().as_object().unwrap().clone();
    invalid.insert("deployment", "hosted".into());
    invalid.insert("llamaCppClassifierEnabled", Value::Bool(true));
    let error = restarted.save_provider(&Value::Object(invalid)).unwrap_err().to_string();
    assert!(error.contains("custom local"), "{error}");
    assert_eq!(h.store.get_provider("custom:lmstudio").unwrap().unwrap().get("deployment"), Some(&json!("local")));
}

/// ts: model visibility updates are atomic and provider-scoped
#[test]
fn model_visibility_updates_are_atomic_and_provider_scoped() {
    let h = harness(None);
    h.store.set_model_visibility("google", "gemini-pro", true).unwrap();
    h.store.set_model_visibility("anthropic", "claude-sonnet", true).unwrap();
    h.store.set_model_visibility("google", "gemini-flash", true).unwrap();

    let hidden = h.store.get_settings().unwrap().get("hiddenModelsByProvider").cloned();
    assert_eq!(
        hidden,
        Some(json!({
            "google": { "defaultVisibility": "shown", "exceptions": ["gemini-flash", "gemini-pro"] },
            "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-sonnet"] },
        }))
    );
    h.store.set_model_visibility("google", "gemini-pro", false).unwrap();
    assert_eq!(
        h.store.get_settings().unwrap().get("hiddenModelsByProvider"),
        Some(&json!({
            "google": { "defaultVisibility": "shown", "exceptions": ["gemini-flash"] },
            "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-sonnet"] },
        }))
    );
    h.store.show_all_provider_models("google").unwrap();
    assert_eq!(
        h.store.get_settings().unwrap().get("hiddenModelsByProvider"),
        Some(&json!({ "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-sonnet"] } }))
    );
    h.store.hide_all_provider_models("google", &["gemini-pro".to_owned(), "gemini-flash".to_owned()]).unwrap();
    assert_eq!(
        h.store.get_settings().unwrap().get("hiddenModelsByProvider").unwrap().get("google"),
        Some(&json!({ "defaultVisibility": "shown", "exceptions": ["gemini-flash", "gemini-pro"] }))
    );
    h.store.set_model_visibility("google", "gemini-pro", false).unwrap();
    assert_eq!(
        h.store.get_settings().unwrap().get("hiddenModelsByProvider").unwrap().get("google"),
        Some(&json!({ "defaultVisibility": "shown", "exceptions": ["gemini-flash"] }))
    );
    assert!(!h.store.hides_future_models().unwrap());
}

/// ts: removing a provider clears its model visibility preferences
#[test]
fn removing_a_provider_clears_its_model_visibility_preferences() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store.set_model_visibility("custom:lmstudio", "qwen3-8b", true).unwrap();
    h.store.set_model_visibility("other", "other-model", true).unwrap();

    h.store.remove_provider("custom:lmstudio").unwrap();

    assert_eq!(
        h.store.get_settings().unwrap().get("hiddenModelsByProvider"),
        Some(&json!({ "other": { "defaultVisibility": "shown", "exceptions": ["other-model"] } }))
    );
}

/// ts: removing a provider drops its pins and recent models
#[test]
fn removing_a_provider_drops_its_pins_and_recent_models() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store
        .set_settings(&json!({
            "pinnedModels": ["custom:lmstudio::qwen3-8b", "openai::gpt"],
            "recentModels": ["openai::gpt", "custom:lmstudio::qwen3-8b", "google::gemini"],
        }))
        .unwrap();

    h.store.remove_provider("custom:lmstudio").unwrap();

    let settings = restart(&h).get_settings().unwrap();
    assert_eq!(settings.get("pinnedModels"), Some(&json!(["openai::gpt"])));
    assert_eq!(settings.get("recentModels"), Some(&json!(["openai::gpt", "google::gemini"])));
}

/// ts: saved legacy SSE MCP servers are dropped on load without discarding the other servers
#[test]
fn saved_legacy_sse_mcp_servers_are_dropped_on_load_without_discarding_the_other_servers() {
    let h = harness(Some(json!({ "workspaces": [], "seeded": true, "aidenDirMigratedAt": 1_764_000_000_000i64 })));
    let kept =
        json!({ "id": "kept", "name": "Kept", "transport": "http", "url": "https://tools.test/mcp", "enabled": true });
    fs::create_dir_all(h.base.portable_root()).unwrap();
    fs::write(
        h.base.portable_file(),
        aiden_json::to_string(&json!({
            "providers": [], "providerIdAliases": {},
            "mcpServers": [
                { "id": "legacy", "name": "Legacy", "transport": "sse", "url": "https://legacy.test/sse", "enabled": true },
                kept,
            ],
            "skills": [],
        })),
    )
    .unwrap();

    assert_eq!(h.store.list_mcp_servers().unwrap(), vec![kept.clone()]);
    assert_eq!(
        h.store.retired_mcp_server_ids().unwrap(),
        vec!["legacy".to_owned()],
        "the dropped server's id is reported for credential cleanup"
    );
    h.store
        .save_mcp_server(
            &json!({ "id": "added", "name": "Added", "transport": "stdio", "command": "mcp-added", "enabled": true }),
        )
        .unwrap();
    let saved = read_json(&h.base.portable_file());
    let ids: Vec<&str> = saved
        .get("mcpServers")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|server| server.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(ids, ["kept", "added"]);
    assert_eq!(
        h.store.retired_mcp_server_ids().unwrap(),
        vec!["legacy".to_owned()],
        "a write that dropped the entry keeps its id until cleanup"
    );
    h.store.forget_retired_mcp_server_ids(&["legacy".to_owned()]);
    assert_eq!(h.store.retired_mcp_server_ids().unwrap(), Vec::<String>::new());
}

/// ts: duplicate portable MCP and skill IDs are rejected as ambiguous identities
#[test]
fn duplicate_portable_mcp_and_skill_ids_are_rejected_as_ambiguous_identities() {
    let valid_mcp =
        json!({ "id": "duplicate", "name": "One", "transport": "stdio", "command": "one", "enabled": true });
    let valid_skill =
        json!({ "id": "duplicate", "name": "One", "description": "", "instructions": "", "enabled": true });
    for field in ["mcpServers", "skills"] {
        let h = harness(Some(json!({ "workspaces": [], "seeded": true, "aidenDirMigratedAt": 1_764_000_000_000i64 })));
        fs::create_dir_all(h.base.portable_root()).unwrap();
        let mut duplicate_mcp = valid_mcp.clone();
        duplicate_mcp.as_object_mut().unwrap().insert("name", "Two".into());
        duplicate_mcp.as_object_mut().unwrap().insert("command", "two".into());
        let mut duplicate_skill = valid_skill.clone();
        duplicate_skill.as_object_mut().unwrap().insert("name", "Two".into());
        duplicate_skill.as_object_mut().unwrap().insert("instructions", "two".into());
        let raw = aiden_json::to_string(&json!({
            "providers": [], "providerIdAliases": {},
            "mcpServers": if field == "mcpServers" { json!([valid_mcp, duplicate_mcp]) } else { json!([]) },
            "skills": if field == "skills" { json!([valid_skill, duplicate_skill]) } else { json!([]) },
        }));
        fs::write(h.base.portable_file(), &raw).unwrap();

        let listed =
            if field == "mcpServers" { h.store.list_mcp_servers().unwrap() } else { h.store.list_skills().unwrap() };
        assert_eq!(listed, Vec::<Value>::new(), "{field}");
        assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), raw, "{field}");
    }
}

/// ts: setSettings remaps a legacy lastProviderId through the portable aliases
#[test]
fn set_settings_remaps_a_legacy_last_provider_id_through_the_portable_aliases() {
    let h = harness(Some(json!({
        "providers": [{
            "id": "openai", "kind": "openai", "label": "OpenAI", "baseUrl": "https://proxy.internal/v1",
            "models": ["gpt-4o"], "defaultModel": "gpt-4o", "needsKey": true, "deployment": "hosted", "isPreset": true,
        }],
        "settings": {},
        "seeded": true,
    })));
    let listed = only(h.store.list_providers().unwrap());

    let settings = h.store.set_settings(&json!({ "lastProviderId": "openai" })).unwrap();
    assert_eq!(settings.get("lastProviderId"), listed.get("id"));
}

/// ts: the new-chat level is cleared when the new-chat model changes without one
#[test]
fn the_new_chat_level_is_cleared_when_the_new_chat_model_changes_without_one() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store
        .set_settings(
            &json!({ "lastProviderId": "custom:lmstudio", "lastModel": "qwen3-8b", "lastThinkingLevel": "high" }),
        )
        .unwrap();
    h.store.set_settings(&json!({ "lastProviderId": "custom:lmstudio", "lastModel": "qwen3-8b" })).unwrap();
    assert_eq!(
        h.store.get_settings().unwrap().get("lastThinkingLevel"),
        Some(&json!("high")),
        "the same model keeps its level"
    );
    h.store.set_settings(&json!({ "lastModel": "other-model" })).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("lastThinkingLevel"), None, "another model starts without one");
    h.store.set_settings(&json!({ "lastModel": "qwen3-8b", "lastThinkingLevel": "low" })).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("lastThinkingLevel"), Some(&json!("low")));
    h.store.set_settings(&json!({ "lastThinkingLevel": null })).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("lastThinkingLevel"), None, "an explicit clear");
    assert!(h.store.set_settings(&json!({ "lastThinkingLevel": "turbo" })).is_err());
}

/// ts: analytics consent stays in machine-local settings.json, apart from app settings
#[test]
fn analytics_consent_stays_in_machine_local_settings_json_apart_from_app_settings() {
    let h = harness(None);
    h.store.set_settings(&json!({ "exaEnabled": true })).unwrap();
    let saved = h
        .store
        .update_analytics_state(|state| aiden_analytics::consent::AnalyticsState {
            install_id: Some("0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b".into()),
            notice_shown_at: Some("2026-10-30T12:00:00.000Z".into()),
            ..state
        })
        .unwrap();
    // An unrelated settings write must not drop the analytics state.
    h.store.set_settings(&json!({ "exaEnabled": false })).unwrap();

    let restarted = restart(&h);
    assert_eq!(restarted.get_analytics_state().unwrap(), saved);
    assert!(saved.enabled);
    assert!(!restarted.get_settings().unwrap().contains_key("analytics"));
    let portable = fs::read_to_string(h.base.portable_file()).unwrap_or_default();
    assert!(!portable.contains("0b6f4a6e"));
    let on_disk = read_json(&h.base.user_data().join("settings.json"));
    assert_eq!(
        on_disk.get("analytics").unwrap().get("installId"),
        Some(&json!("0b6f4a6e-3c1d-4f8e-9a2b-7c5d1e0f9a8b"))
    );
}

/// ts: damaged analytics state reads back as the default instead of failing
#[test]
fn damaged_analytics_state_reads_back_as_the_default_instead_of_failing() {
    let h = harness(None);
    h.store.set_settings(&json!({ "exaEnabled": true })).unwrap();
    let mut file = read_json(&h.base.user_data().join("settings.json"));
    file.as_object_mut().unwrap().insert("analytics", json!({ "enabled": "nope", "installId": 7 }));
    fs::write(h.base.user_data().join("settings.json"), aiden_json::to_string(&file)).unwrap();

    let restarted = restart(&h);
    assert_eq!(restarted.get_analytics_state().unwrap().to_value(), json!({ "enabled": true }));
}

/// ts: cached credential safety checks do not consume an external reload signal
#[test]
fn cached_credential_safety_checks_do_not_consume_an_external_reload_signal() {
    let h = harness(None);
    h.store
        .save_skill(&json!({ "id": "first", "name": "First", "description": "", "instructions": "", "enabled": true }))
        .unwrap();
    let mut external = read_json(&h.base.portable_file());
    let mut skills = external.get("skills").unwrap().as_array().cloned().unwrap_or_default();
    skills
        .push(json!({ "id": "external", "name": "External", "description": "", "instructions": "", "enabled": true }));
    external.as_object_mut().unwrap().insert("skills", Value::Array(skills));
    fs::write(h.base.portable_file(), aiden_json::to_string(&external)).unwrap();

    assert!(h.store.cached_portable_config_safe().unwrap());
    assert!(h.store.stores().portable.reload().unwrap());
    assert!(h.store.cached_portable_config_safe().unwrap());
}

/// ts: credential reconciliation reloads authoritative portable config from disk
#[test]
fn credential_reconciliation_reloads_authoritative_portable_config_from_disk() {
    let h = harness(None);
    assert_eq!(h.store.list_mcp_servers().unwrap(), Vec::<Value>::new());
    let server = json!({ "id": "authoritative-server", "name": "Authoritative", "transport": "stdio", "command": "mcp-authoritative", "enabled": true });
    fs::write(
        h.base.portable_file(),
        aiden_json::to_string_pretty(&json!({
            "providers": [], "providerIdAliases": {}, "mcpServers": [server.clone()], "skills": [],
        })),
    )
    .unwrap();

    assert!(h.store.portable_config_safe().unwrap());
    assert_eq!(h.store.list_mcp_servers().unwrap(), vec![server]);
}

/// ts: portable mutations validate the resulting document before publication
#[test]
fn portable_mutations_validate_the_resulting_document_before_publication() {
    let h = harness(None);
    h.store.list_skills().unwrap();
    let before = fs::read_to_string(h.base.portable_file()).unwrap();

    let error = h
        .store
        .save_skill(&json!({ "id": "   ", "name": "Invalid", "description": "", "instructions": "", "enabled": true }))
        .unwrap_err()
        .to_string();
    assert!(error.contains("invalid portable config"), "{error}");
    let error = h
        .store
        .save_mcp_server(&json!({ "id": "\t", "name": "Invalid", "transport": "stdio", "enabled": true }))
        .unwrap_err()
        .to_string();
    assert!(error.contains("invalid portable config"), "{error}");
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), before);
}

/// ts: a launch that changes nothing leaves the portable file byte-identical
#[test]
fn a_launch_that_changes_nothing_leaves_the_portable_file_byte_identical() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    restart(&h).list_providers().unwrap(); // settles the normalization
    let settled = fs::read_to_string(h.base.portable_file()).unwrap();
    let settled_mtime = fs::metadata(h.base.portable_file()).unwrap().modified().unwrap();

    restart(&h).list_providers().unwrap();
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), settled);
    assert_eq!(fs::metadata(h.base.portable_file()).unwrap().modified().unwrap(), settled_mtime, "not even rewritten");
    restart(&h).list_providers().unwrap();
    assert_eq!(fs::metadata(h.base.portable_file()).unwrap().modified().unwrap(), settled_mtime, "still stable");
}

/// ts: resetUserSetup clears setup and preferences while preserving skills and workspaces
#[test]
fn reset_user_setup_clears_setup_and_preferences_while_preserving_skills_and_workspaces() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store
        .stores()
        .portable
        .mutate(|config| {
            config
                .as_object_mut()
                .unwrap()
                .insert("providerIdAliases", json!({ "legacy-lmstudio": "custom:lmstudio" }));
            Ok(())
        })
        .unwrap();
    h.store
        .save_mcp_server(&json!({ "id": "filesystem", "name": "Filesystem", "transport": "stdio", "command": "mcp-fs", "enabled": true }))
        .unwrap();
    h.store
        .save_skill(&json!({ "id": "summarize", "name": "Summarize", "description": "Summarize a document", "instructions": "Keep it concise.", "enabled": true }))
        .unwrap();
    h.store.stores().save_workspace(&workspace("project", "Project"), None).unwrap();
    h.store
        .set_settings(&json!({ "profileName": "Sambit", "lastProviderId": "custom:lmstudio", "lastModel": "qwen3-8b", "exaEnabled": true }))
        .unwrap();

    h.store.reset_user_setup().unwrap();

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    assert_eq!(h.store.list_mcp_servers().unwrap(), Vec::<Value>::new());
    assert_eq!(h.store.get_settings().unwrap(), {
        let mut expected = aiden_json::Object::new();
        expected.insert("compactionEngine", json!("llm"));
        expected
    });
    assert_eq!(
        h.store.list_skills().unwrap(),
        vec![
            json!({ "id": "summarize", "name": "Summarize", "description": "Summarize a document", "instructions": "Keep it concise.", "enabled": true })
        ]
    );
    assert!(
        h.store
            .stores()
            .list_workspaces()
            .unwrap()
            .iter()
            .any(|workspace| workspace.get("id") == Some(&json!("project")))
    );
    let portable = read_json(&h.base.portable_file());
    assert_eq!(portable.get("providerIdAliases"), Some(&json!({})));
    let skill_ids: Vec<&str> = portable
        .get("skills")
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|skill| skill.get("id").and_then(Value::as_str))
        .collect();
    assert_eq!(skill_ids, ["summarize"]);
    assert_eq!(read_json(&h.base.cache_file()).get("byProvider"), Some(&json!({})));
}

// ── Approval mode migration ────────────────────────────────────────────────

/// ts: approval mode: a fresh install stays unset (Auto once a model exists) across restarts
#[test]
fn approval_mode_a_fresh_install_stays_unset_auto_once_a_model_exists_across_restarts() {
    let h = harness(None);
    let first = h.store.get_settings().unwrap();
    assert_eq!(first.get("approvalMode"), None);
    assert_eq!(first.get("approvalModeOrigin"), Some(&json!("fresh")));
    // Onboarding connects a model; the next start must not treat this install as an upgrade.
    h.store.set_settings(&json!({ "lastProviderId": "openai", "lastModel": "gpt-5" })).unwrap();
    let restarted = restart(&h).get_settings().unwrap();
    assert_eq!(restarted.get("approvalMode"), None);
    assert_eq!(restarted.get("approvalModeOrigin"), Some(&json!("fresh")));
}

/// ts: approval mode: an install already in use starts in Ask, never Auto, and keeps its Full workspace
#[test]
fn approval_mode_an_install_already_in_use_starts_in_ask_never_auto_and_keeps_its_full_workspace() {
    let h = harness(Some(json!({
        "providers": [],
        "settings": { "lastProviderId": "anthropic", "lastModel": "claude" },
        "workspaces": [
            { "id": "proj", "name": "Project", "folderPath": "/work/proj", "permission": "full", "createdAt": 1, "updatedAt": 1 },
            { "id": "docs", "name": "Docs", "folderPath": "/work/docs", "permission": "ask", "createdAt": 1, "updatedAt": 1 },
        ],
        "seeded": true,
    })));
    let settings = h.store.get_settings().unwrap();
    assert_eq!(settings.get("approvalMode"), Some(&json!("ask")));
    assert_eq!(settings.get("approvalModeOrigin"), Some(&json!("upgrade")));
    // The Full workspace is untouched on disk, so the previous release still reads Full.
    let proj = h.store.stores().get_workspace("proj").unwrap().unwrap();
    assert_eq!(proj.get("permission"), Some(&json!("full")));
    assert_eq!(proj.get("approvalMode"), None);
    // A person's later choice is kept on the next start.
    h.store.set_settings(&json!({ "approvalMode": "auto" })).unwrap();
    assert_eq!(restart(&h).get_settings().unwrap().get("approvalMode"), Some(&json!("auto")));
}

/// ts: approval mode: onboarding finished on an earlier release counts as in use
#[test]
fn approval_mode_onboarding_finished_on_an_earlier_release_counts_as_in_use() {
    let h = harness(None);
    fs::remove_file(h.base.user_data().join("settings.json")).ok();
    fs::write(
        h.base.user_data().join("settings.json"),
        aiden_json::to_string(&json!({ "settings": { "onboarding": { "version": 2, "outcome": "completed", "lastSatisfiedStep": "tour" } } })),
    )
    .unwrap();
    let settings = restart(&h).get_settings().unwrap();
    assert_eq!(settings.get("approvalModeOrigin"), Some(&json!("upgrade")));
    assert_eq!(settings.get("approvalMode"), Some(&json!("ask")));
}

/// ts: approval mode: changing the global mode tells workspace observers, so phones see the new access tier
#[test]
fn approval_mode_changing_the_global_mode_tells_workspace_observers() {
    let h = harness(None);
    let notified = Arc::new(AtomicUsize::new(0));
    let counter = notified.clone();
    h.store.on_workspaces_changed(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    }));
    h.store.set_settings(&json!({ "memoryEnabled": false })).unwrap();
    assert_eq!(notified.load(Ordering::SeqCst), 0, "an unrelated setting changes no workspace");
    h.store.set_settings(&json!({ "approvalMode": "never" })).unwrap();
    assert_eq!(notified.load(Ordering::SeqCst), 1);
    h.store.set_settings(&json!({ "approvalMode": "never" })).unwrap();
    assert_eq!(notified.load(Ordering::SeqCst), 1, "saving the same mode again changes nothing");
}

/// ts: approval mode: an install whose settings file is unreadable runs in Ask, never Auto
#[test]
fn approval_mode_an_install_whose_settings_file_is_unreadable_runs_in_ask_never_auto() {
    let h = harness(Some(json!({
        "providers": [],
        "settings": { "lastProviderId": "anthropic", "lastModel": "claude" },
        "workspaces": [{ "id": "proj", "name": "Project", "folderPath": "/work/proj", "permission": "ask", "createdAt": 1, "updatedAt": 1 }],
        "seeded": true,
    })));
    fs::write(h.base.user_data().join("settings.json"), "{ this is not json").unwrap();
    let settings = restart(&h).get_settings().unwrap();
    assert_eq!(
        aiden_approvals::approval_mode::effective_approval_mode(Some(&Value::Object(settings)), true).as_str(),
        "ask"
    );
    // Only the fresh-install seed's own marker lets an unset mode follow a model to Auto.
    let fresh = harness(None).store.get_settings().unwrap();
    assert_eq!(
        aiden_approvals::approval_mode::effective_approval_mode(Some(&Value::Object(fresh)), true).as_str(),
        "auto"
    );
}

// ── Web Search settings ────────────────────────────────────────────────────

fn web_search_enabled(value: &Value) -> bool {
    value.get("enabled").and_then(Value::as_bool).unwrap_or(false)
}

/// ts: fresh config-store startup materializes the enabled anonymous Exa route
#[test]
fn fresh_config_store_startup_materializes_the_enabled_anonymous_exa_route() {
    let h = harness(None);

    let expected = aiden_web::search::registry::fresh_web_search_settings().to_value();
    assert_eq!(h.store.get_web_search_settings().unwrap(), expected);
    let persisted = read_json(&h.base.user_data().join("settings.json"));
    assert_eq!(persisted.get("settings").unwrap().get("webSearch"), Some(&expected));
    assert_eq!(read_json(&h.base.local_file()).get("webSearchProfileKind"), Some(&json!("fresh")));
}

/// ts: config-store migration follows every legacy Exa flag/key combination
#[test]
fn config_store_migration_follows_every_legacy_exa_flag_key_combination() {
    struct Case {
        settings: Value,
        has_key: bool,
        enabled: bool,
        mode: &'static str,
        credential_mode: &'static str,
    }
    let cases = [
        Case {
            settings: json!({ "exaEnabled": false }),
            has_key: true,
            enabled: false,
            mode: "automatic",
            credential_mode: "anonymous",
        },
        Case {
            settings: json!({ "exaEnabled": true }),
            has_key: true,
            enabled: true,
            mode: "fixed",
            credential_mode: "api-key",
        },
        Case {
            settings: json!({ "exaEnabled": true }),
            has_key: false,
            enabled: true,
            mode: "automatic",
            credential_mode: "anonymous",
        },
        Case { settings: json!({}), has_key: true, enabled: false, mode: "automatic", credential_mode: "anonymous" },
    ];
    for (index, case) in cases.iter().enumerate() {
        let h = harness(Some(json!({ "providers": [], "settings": case.settings, "seeded": true })));
        if case.has_key {
            h.secrets.set("exa", json!("legacy-exa-key"));
        }
        let settings = h.store.get_web_search_settings().unwrap();
        assert_eq!(web_search_enabled(&settings), case.enabled, "case {index}");
        let selection = settings.get("selection").unwrap();
        assert_eq!(selection.get("mode").and_then(Value::as_str), Some(case.mode), "case {index}");
        if case.mode == "fixed" {
            assert_eq!(selection.get("providerId"), Some(&json!("exa")), "case {index}");
            assert_eq!(
                selection.get("credentialMode").and_then(Value::as_str),
                Some(case.credential_mode),
                "case {index}"
            );
        } else {
            assert_eq!(
                selection.get("route"),
                Some(&json!([{ "providerId": "exa", "credentialMode": case.credential_mode }])),
                "case {index}"
            );
        }
        assert_eq!(
            h.secrets.get("exa").as_ref().and_then(Value::as_str),
            case.has_key.then_some("legacy-exa-key"),
            "case {index}"
        );
    }
}

/// ts: Web Search config updates are durable and do not touch provider transport
#[test]
fn web_search_config_updates_are_durable_and_do_not_touch_provider_transport() {
    let h = harness(None);
    let selected = h
        .store
        .update_web_search_settings(|current| {
            let mut next = current.as_object().cloned().unwrap_or_default();
            next.insert("selection", json!({ "mode": "fixed", "providerId": "exa", "credentialMode": "anonymous" }));
            Value::Object(next)
        })
        .unwrap();
    assert_eq!(
        selected.get("webSearch").unwrap().get("selection"),
        Some(&json!({ "mode": "fixed", "providerId": "exa", "credentialMode": "anonymous" }))
    );
    let restarted = restart(&h);
    assert_eq!(
        restarted.get_web_search_settings().unwrap().get("selection"),
        selected.get("webSearch").unwrap().get("selection")
    );
    assert!(!h.secrets.get("exa").is_some(), "settings persistence must not create a credential");
}

fn upgraded_approval_settings() -> aiden_json::Object {
    let mut expected = aiden_json::Object::new();
    expected.insert("approvalMode", json!("ask"));
    expected.insert("approvalModeOrigin", json!("upgrade"));
    expected.insert("compactionEngine", json!("llm"));
    expected
}

fn write_portable(h: &Harness, value: &Value) {
    fs::create_dir_all(h.base.portable_root()).unwrap();
    fs::write(h.base.portable_file(), aiden_json::to_string_pretty(value)).unwrap();
}

fn migrated_local() -> Value {
    json!({ "workspaces": [], "seeded": true, "aidenDirMigratedAt": 1_764_000_000_000i64 })
}

/// ts: Aiden Live switches default on and persist an explicit off
#[test]
fn aiden_live_switches_default_on_and_persist_an_explicit_off() {
    let h = harness(None);
    let initial = h.store.get_settings().unwrap();
    assert_eq!(initial.get("aidenLiveEnabled"), None);
    assert_eq!(initial.get("aidenLiveButtonVisible"), None);
    h.store.set_settings(&json!({ "aidenLiveEnabled": false, "aidenLiveButtonVisible": false })).unwrap();

    let restarted = restart(&h).get_settings().unwrap();
    assert_eq!(restarted.get("aidenLiveEnabled"), Some(&json!(false)));
    assert_eq!(restarted.get("aidenLiveButtonVisible"), Some(&json!(false)));
}

/// ts: alias lookup never reads inherited object properties
#[test]
fn alias_lookup_never_reads_inherited_object_properties() {
    let h = harness(Some(
        json!({ "providers": [], "providerIdAliases": {}, "settings": {}, "workspaces": [], "seeded": true }),
    ));
    assert_eq!(h.store.resolve_provider_id(Some("toString")).unwrap(), Some("toString".into()));
    assert_eq!(
        h.store.set_settings(&json!({ "lastProviderId": "toString" })).unwrap().get("lastProviderId"),
        Some(&json!("toString"))
    );
}

/// ts: already-migrated malformed portable state blocks every config write
#[test]
fn already_migrated_malformed_portable_state_blocks_every_config_write() {
    let local = migrated_local();
    let h = harness(Some(local.clone()));
    write_portable(&h, &json!({ "providers": [null], "providerIdAliases": {}, "mcpServers": [], "skills": [] }));
    let malformed = fs::read_to_string(h.base.portable_file()).unwrap();

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    for error in [
        h.store.set_settings(&json!({ "exaEnabled": true })).unwrap_err().to_string(),
        h.store
            .save_workspace(&json!({ "id": "blocked", "name": "Blocked", "permission": "ask", "folderPath": "/blocked", "createdAt": 1, "updatedAt": 1 }))
            .unwrap_err()
            .to_string(),
        h.store
            .save_skill(&json!({ "id": "blocked", "name": "Blocked", "description": "", "instructions": "", "enabled": true }))
            .unwrap_err()
            .to_string(),
    ] {
        assert!(error.to_lowercase().contains("migration is deferred"), "{error}");
    }
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), malformed);
    assert_eq!(read_json(&h.base.local_file()), local);
    assert!(!h.base.user_data().join("settings.json").exists());
}

/// ts: an active provider ID is never redirected through an alias
#[test]
fn an_active_provider_id_is_never_redirected_through_an_alias() {
    let h = harness(Some(migrated_local()));
    let intent = aiden_providers::portable_provider::split_stored_provider(provider().as_object().unwrap()).intent;
    let mut aliases = aiden_json::Object::new();
    aliases.insert("custom:lmstudio", "custom:replacement".into());
    write_portable(
        &h,
        &json!({ "providers": [Value::Object(intent.clone())], "providerIdAliases": Value::Object(aliases), "mcpServers": [], "skills": [] }),
    );
    let malformed = fs::read_to_string(h.base.portable_file()).unwrap();

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("id"), Some(&json!("custom:lmstudio")));
    assert_eq!(h.store.resolve_provider_id(Some("custom:lmstudio")).unwrap(), Some("custom:lmstudio".into()));
    let error = h.store.set_settings(&json!({ "exaEnabled": true })).unwrap_err().to_string();
    assert!(error.to_lowercase().contains("migration is deferred"), "{error}");
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), malformed);
}

/// ts: duplicate provider IDs are rejected before one endpoint can borrow another cache
#[test]
fn duplicate_provider_ids_are_rejected_before_one_endpoint_can_borrow_another_cache() {
    let h = harness(Some(migrated_local()));
    let intent = aiden_providers::portable_provider::split_stored_provider(provider().as_object().unwrap()).intent;
    let mut second = intent.clone();
    second.insert("baseUrl", "http://different-host:1234/v1".into());
    write_portable(
        &h,
        &json!({ "providers": [Value::Object(intent), Value::Object(second)], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );
    let raw = fs::read_to_string(h.base.portable_file()).unwrap();
    fs::write(
        h.base.cache_file(),
        aiden_json::to_string(&json!({ "byProvider": { "custom:lmstudio": { "models": ["qwen3-8b"] } } })),
    )
    .unwrap();

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), raw);
}

/// ts: blank and duplicate cached model IDs are removed before renderer consumers see them
#[test]
fn blank_and_duplicate_cached_model_ids_are_removed_before_renderer_consumers_see_them() {
    let h = harness(Some(migrated_local()));
    let intent = aiden_providers::portable_provider::split_stored_provider(provider().as_object().unwrap()).intent;
    write_portable(
        &h,
        &json!({ "providers": [Value::Object(intent)], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );
    fs::write(
        h.base.cache_file(),
        aiden_json::to_string(
            &json!({ "byProvider": { "custom:lmstudio": { "models": ["", "qwen3-8b", "qwen3-8b", 7] } } }),
        ),
    )
    .unwrap();

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), Some(&json!(["qwen3-8b"])));
}

/// ts: malformed nested model metadata is dropped before renderer consumers see it
#[test]
fn malformed_nested_model_metadata_is_dropped_before_renderer_consumers_see_it() {
    let h = harness(Some(migrated_local()));
    let intent = aiden_providers::portable_provider::split_stored_provider(provider().as_object().unwrap()).intent;
    write_portable(
        &h,
        &json!({ "providers": [Value::Object(intent)], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );
    fs::write(
        h.base.cache_file(),
        aiden_json::to_string(&json!({ "byProvider": { "custom:lmstudio": {
            "models": ["qwen3-8b"],
            "modelMetadata": { "qwen3-8b": { "source": "provider", "thinkingLevels": { "length": 1 } } },
        } } })),
    )
    .unwrap();

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), Some(&json!(["qwen3-8b"])));
    assert_eq!(listed.get("modelMetadata"), None);
}

/// ts: malformed metadata embedded directly in portable intent cannot reach consumers
#[test]
fn malformed_metadata_embedded_directly_in_portable_intent_cannot_reach_consumers() {
    let h = harness(Some(migrated_local()));
    let mut intent = aiden_providers::portable_provider::split_stored_provider(provider().as_object().unwrap()).intent;
    intent.insert("modelMetadata", json!({ "bad": { "source": "provider", "thinkingLevels": { "length": 1 } } }));
    write_portable(
        &h,
        &json!({ "providers": [Value::Object(intent)], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), Some(&json!([])));
    assert_eq!(listed.get("modelMetadata"), None);
}

/// ts: compaction preference defaults to LLM and survives a restart independently of memory
#[test]
fn compaction_preference_defaults_to_llm_and_survives_a_restart_independently_of_memory() {
    let h = harness(None);
    assert_eq!(h.store.get_settings().unwrap().get("compactionEngine"), Some(&json!("llm")));
    h.store.set_settings(&json!({ "compactionEngine": "vcc", "memoryEnabled": false })).unwrap();
    let restarted = restart(&h);
    assert_eq!(restarted.get_settings().unwrap().get("compactionEngine"), Some(&json!("vcc")));
    assert_eq!(restarted.get_settings().unwrap().get("memoryEnabled"), Some(&json!(false)));
    restarted.set_settings(&json!({ "compactionEngine": "llm" })).unwrap();
    assert_eq!(restarted.get_settings().unwrap().get("compactionEngine"), Some(&json!("llm")));
}

/// ts: global skills preference persists independently of individual skill choices
#[test]
fn global_skills_preference_persists_independently_of_individual_skill_choices() {
    let h = harness(None);
    assert_ne!(h.store.get_settings().unwrap().get("skillsEnabled"), Some(&json!(false)));
    let skill = json!({ "id": "saved-skill", "name": "Review", "description": "Review code", "instructions": "Review carefully", "enabled": true });
    h.store.save_skill(&skill).unwrap();
    h.store.set_settings(&json!({ "skillsEnabled": false })).unwrap();
    h.store.set_settings(&json!({ "profileName": "Unrelated preference" })).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("skillsEnabled"), Some(&json!(false)));
    assert_eq!(
        read_json(&h.base.user_data().join("settings.json")).get("settings").unwrap().get("skillsEnabled"),
        Some(&json!(false))
    );
    assert_eq!(h.store.list_skills().unwrap(), vec![skill.clone()]);
    h.store.set_settings(&json!({ "skillsEnabled": true })).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("skillsEnabled"), Some(&json!(true)));
    assert_eq!(h.store.list_skills().unwrap(), vec![skill]);
}

/// ts: local reasoning visibility is a durable boolean presentation preference
#[test]
fn local_reasoning_visibility_is_a_durable_boolean_presentation_preference() {
    let h = harness(None);
    assert_eq!(h.store.get_settings().unwrap().get("showLocalModelReasoning"), None);
    assert_eq!(
        h.store.set_settings(&json!({ "showLocalModelReasoning": false })).unwrap().get("showLocalModelReasoning"),
        Some(&json!(false))
    );
    assert_eq!(restart(&h).get_settings().unwrap().get("showLocalModelReasoning"), Some(&json!(false)));
}

/// ts: malformed known settings fields are dropped before type-assuming consumers
#[test]
fn malformed_known_settings_fields_are_dropped_before_type_assuming_consumers() {
    let h = harness(Some(migrated_local()));
    fs::write(
        h.base.user_data().join("settings.json"),
        aiden_json::to_string(&json!({ "settings": {
            "profileName": { "bad": true },
            "exaEnabled": "yes",
            "showLocalModelReasoning": "yes",
            "aidenLiveEnabled": "off",
            "aidenLiveButtonVisible": 0,
            "lastProviderId": 7,
            "futureSetting": { "retained": true },
        } })),
    )
    .unwrap();

    let mut expected = upgraded_approval_settings();
    expected.insert("futureSetting", json!({ "retained": true }));
    let mut disabled_web_search = aiden_web::search::registry::fresh_web_search_settings();
    disabled_web_search.enabled = false;
    expected.insert("webSearch", disabled_web_search.to_value());
    assert_eq!(h.store.get_settings().unwrap(), expected);
}

/// ts: valid-JSON malformed local roots are normalized before startup reads
#[test]
fn valid_json_malformed_local_roots_are_normalized_before_startup_reads() {
    for malformed in [json!(null), json!([])] {
        let h = harness(Some(malformed));

        assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
        assert_eq!(h.store.list_workspaces().unwrap().len(), 1);
        let mut expected = upgraded_approval_settings();
        let mut disabled_web_search = aiden_web::search::registry::fresh_web_search_settings();
        disabled_web_search.enabled = false;
        expected.insert("webSearch", disabled_web_search.to_value());
        assert_eq!(h.store.get_settings().unwrap(), expected);
    }
}

/// ts: custom model overrides survive restart and reset through the config store
#[test]
fn custom_model_overrides_survive_restart_and_reset_through_the_config_store() {
    let h = harness(None);
    let mut configured = provider().as_object().unwrap().clone();
    configured.insert(
        "modelMetadata",
        json!({ "qwen3-8b": { "source": "lmstudio", "overrides": { "vision": true, "maxImages": 2 } } }),
    );
    h.store.save_provider(&Value::Object(configured)).unwrap();
    let loaded = h.store.get_provider("custom:lmstudio").unwrap().unwrap();
    assert_eq!(
        loaded.get("modelMetadata").unwrap().get("qwen3-8b").unwrap().get("overrides"),
        Some(&json!({ "vision": true, "maxImages": 2 }))
    );
    let mut reset_provider = loaded.as_object().unwrap().clone();
    reset_provider.insert("modelMetadata", json!({ "qwen3-8b": { "source": "lmstudio" } }));
    h.store.save_provider(&Value::Object(reset_provider)).unwrap();
    let reset = h.store.get_provider("custom:lmstudio").unwrap().unwrap();
    assert_eq!(reset.get("modelMetadata").unwrap().get("qwen3-8b").unwrap().get("overrides"), None);
    assert_eq!(reset.get("customModelOptions"), None);
}

// ── Agent Slider ──────────────────────────────────────────────────────────

fn slider_stops(provider_id: &str) -> Value {
    json!([
        { "id": "stop_fast", "label": "Fast" },
        { "id": "stop_mid", "label": "Balanced", "providerId": provider_id, "model": "qwen3-8b", "thinkingLevel": "medium" },
        { "id": "stop_smart", "label": "Smart", "providerId": "openai", "model": "gpt", "thinkingLevel": "high" },
    ])
}

fn slider_for(provider_id: &str) -> Value {
    json!({ "version": 1, "stops": slider_stops(provider_id), "homeStopId": "stop_mid" })
}

/// ts: the Agent Slider lives only in the portable config and reads back through settings
#[test]
fn the_agent_slider_lives_only_in_the_portable_config_and_reads_back_through_settings() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store
        .set_settings(
            &json!({ "lastProviderId": "custom:lmstudio", "lastModel": "qwen3-8b", "lastThinkingLevel": "high" }),
        )
        .unwrap();

    let returned = h.store.set_agent_slider(&slider_for("custom:lmstudio")).unwrap();
    assert_eq!(returned.get("agentSlider"), Some(&slider_for("custom:lmstudio")));
    assert_eq!(
        returned.get("lastThinkingLevel"),
        Some(&json!("high")),
        "the slider write keeps machine-local settings"
    );
    assert_eq!(read_json(&h.base.portable_file()).get("agentSlider"), Some(&slider_for("custom:lmstudio")));
    let local = read_json(&h.base.user_data().join("settings.json"));
    assert!(
        !local.get("settings").unwrap().as_object().unwrap().contains_key("agentSlider"),
        "settings.json never holds the slider"
    );
    assert_eq!(local.get("settings").unwrap().get("lastThinkingLevel"), Some(&json!("high")));
    assert!(!fs::read_to_string(h.base.portable_file()).unwrap().contains("lastThinkingLevel"));

    // Copying ~/.aiden to a new machine: a fresh store over a fresh local root reads it.
    let other_root = h.base.dir.path().join("other-machine");
    fs::create_dir_all(other_root.join("userData")).unwrap();
    let elsewhere = ConfigStore::new(
        PortableConfigStores::new(
            aiden_config::ConfigRoots {
                portable: h.base.portable_root(),
                user_data: other_root.join("userData"),
                home: h.base.dir.path().to_path_buf(),
            },
            aiden_config::StoreHooks::default(),
        ),
        Arc::new(FakeSecrets::default()),
    );
    assert_eq!(elsewhere.get_settings().unwrap().get("agentSlider"), Some(&slider_for("custom:lmstudio")));
    assert_eq!(elsewhere.get_settings().unwrap().get("lastThinkingLevel"), None);

    h.store.set_agent_slider(&Value::Null).unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("agentSlider"), None);
    assert!(!read_json(&h.base.portable_file()).as_object().unwrap().contains_key("agentSlider"));
}

/// ts: the Agent Slider never goes through the settings patch, and bad sliders are refused
#[test]
fn the_agent_slider_never_goes_through_the_settings_patch_and_bad_sliders_are_refused() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    let error = h.store.set_settings(&json!({ "agentSlider": slider_for("custom:lmstudio") })).unwrap_err().to_string();
    assert!(error.contains("its own settings call"), "{error}");
    let mut bad = slider_for("custom:lmstudio").as_object().unwrap().clone();
    let stops = bad.get("stops").unwrap().as_array().unwrap()[..2].to_vec();
    bad.insert("stops", Value::Array(stops));
    let error = h.store.set_agent_slider(&Value::Object(bad)).unwrap_err().to_string();
    assert!(error.contains("3 to 7 stops"), "{error}");
    assert_eq!(h.store.get_settings().unwrap().get("agentSlider"), None);
    assert!(!read_json(&h.base.portable_file()).as_object().unwrap().contains_key("agentSlider"));
}

/// ts: an external edit of config.json changes the slider and a stray settings.json copy never shadows it
#[test]
fn an_external_edit_of_config_json_changes_the_slider_and_a_stray_settings_json_copy_never_shadows_it() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store.set_settings(&json!({ "lastProviderId": "custom:lmstudio", "lastModel": "qwen3-8b" })).unwrap();
    h.store.set_agent_slider(&slider_for("custom:lmstudio")).unwrap();

    // A stray slider hand-written into the machine-local file.
    let mut local = read_json(&h.base.user_data().join("settings.json"));
    local
        .as_object_mut()
        .unwrap()
        .get_mut("settings")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("agentSlider", slider_for("stray"));
    fs::write(h.base.user_data().join("settings.json"), aiden_json::to_string(&local)).unwrap();
    h.store.stores().settings.reload().unwrap();
    // The person edits the portable file by hand: a new home stop and label.
    let mut portable = read_json(&h.base.portable_file());
    let mut edited = slider_for("custom:lmstudio");
    edited.as_object_mut().unwrap().insert("homeStopId", "stop_smart".into());
    edited.as_object_mut().unwrap().get_mut("stops").unwrap().as_array_mut().unwrap()[0]
        .as_object_mut()
        .unwrap()
        .insert("label", "Quick".into());
    portable.as_object_mut().unwrap().insert("agentSlider", edited.clone());
    fs::write(h.base.portable_file(), aiden_json::to_string_pretty(&portable)).unwrap();
    assert!(h.store.stores().portable.reload().unwrap());

    let settings = h.store.get_settings().unwrap();
    assert_eq!(settings.get("agentSlider"), Some(&edited));
    assert_eq!(settings.get("lastModel"), Some(&json!("qwen3-8b")));
}

/// ts: a malformed hand-edited slider reads as absent and is never rewritten
#[test]
fn a_malformed_hand_edited_slider_reads_as_absent_and_is_never_rewritten() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    let mut portable = read_json(&h.base.portable_file());
    let broken = json!({ "version": 1, "stops": [{ "id": "only", "label": "One" }], "homeStopId": "only" });
    portable.as_object_mut().unwrap().insert("agentSlider", broken.clone());
    fs::write(h.base.portable_file(), aiden_json::to_string_pretty(&portable)).unwrap();
    h.store.stores().portable.reload().unwrap();
    let before = fs::read_to_string(h.base.portable_file()).unwrap();

    let read = h.store.get_settings().unwrap();
    assert_eq!(read.get("agentSlider"), None);
    assert_eq!(
        read.get("agentSliderUnreadable"),
        Some(&json!(true)),
        "the editor can tell a bad hand edit from no slider"
    );
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), before, "reading does not rewrite the file");
    let mut relabeled = provider().as_object().unwrap().clone();
    relabeled.insert("label", "LM Studio 2".into());
    h.store.save_provider(&Value::Object(relabeled)).unwrap();
    assert_eq!(
        read_json(&h.base.portable_file()).get("agentSlider"),
        Some(&broken),
        "an unrelated write keeps the hand edit for the person to fix"
    );
}

/// ts: the first-run seed writes only when config.json holds no slider at all
#[test]
fn the_first_run_seed_writes_only_when_config_json_holds_no_slider_at_all() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    let seed = json!({
        "version": 1,
        "stops": [
            { "id": "stop_seed_a", "label": "Fast" },
            { "id": "stop_seed_b", "label": "Balanced", "providerId": "custom:lmstudio", "model": "qwen3-8b" },
            { "id": "stop_seed_c", "label": "Smart" },
        ],
        "homeStopId": "stop_seed_b",
    });

    assert_eq!(h.store.get_settings().unwrap().get("agentSliderUnreadable"), None);
    let seeded = h.store.seed_agent_slider(&seed).unwrap();
    assert_eq!(seeded.get("agentSlider"), Some(&seed));
    assert_eq!(read_json(&h.base.portable_file()).get("agentSlider"), Some(&seed));

    // A valid slider is already there: a second seed (another window) changes nothing.
    h.store.set_agent_slider(&slider_for("custom:lmstudio")).unwrap();
    let again = h.store.seed_agent_slider(&seed).unwrap();
    assert_eq!(
        again.get("agentSlider"),
        Some(&slider_for("custom:lmstudio")),
        "the call still returns the current settings"
    );
    assert_eq!(read_json(&h.base.portable_file()).get("agentSlider"), Some(&slider_for("custom:lmstudio")));

    // A malformed hand edit reads as no slider, but the seed never overwrites it.
    let mut portable = read_json(&h.base.portable_file());
    let broken = json!({ "version": 1, "stops": [{ "id": "only", "label": "One" }], "homeStopId": "only" });
    portable.as_object_mut().unwrap().insert("agentSlider", broken.clone());
    fs::write(h.base.portable_file(), aiden_json::to_string_pretty(&portable)).unwrap();
    h.store.stores().portable.reload().unwrap();
    assert_eq!(h.store.get_settings().unwrap().get("agentSlider"), None);
    let after_broken = h.store.seed_agent_slider(&seed).unwrap();
    assert_eq!(after_broken.get("agentSlider"), None);
    assert_eq!(read_json(&h.base.portable_file()).get("agentSlider"), Some(&broken));

    // A malformed seed is refused before anything is written.
    let mut short = seed.as_object().unwrap().clone();
    short.insert("stops", Value::Array(seed.get("stops").unwrap().as_array().unwrap()[..2].to_vec()));
    let error = h.store.seed_agent_slider(&Value::Object(short)).unwrap_err().to_string();
    assert!(error.contains("3 to 7 stops"), "{error}");

    // Replacing it on purpose goes through setAgentSlider, and the flag clears.
    let replaced = h.store.set_agent_slider(&seed).unwrap();
    assert_eq!(replaced.get("agentSlider"), Some(&seed));
    assert_eq!(replaced.get("agentSliderUnreadable"), None);
    assert_eq!(read_json(&h.base.portable_file()).get("agentSlider"), Some(&seed));
}

/// ts: removing a provider keeps the slider stops that use it
#[test]
fn removing_a_provider_keeps_the_slider_stops_that_use_it() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store.set_agent_slider(&slider_for("custom:lmstudio")).unwrap();

    h.store.remove_provider("custom:lmstudio").unwrap();

    assert_eq!(h.store.get_settings().unwrap().get("agentSlider"), Some(&slider_for("custom:lmstudio")));
}

/// ts: per-model compaction budgets persist, reset and reject invalid patches atomically
#[test]
fn per_model_compaction_budgets_persist_reset_and_reject_invalid_patches_atomically() {
    let h = harness(None);
    h.store
        .set_settings(&json!({ "compactionModelOverrides": { "openai/model": { "reserveTokens": 8000, "keepRecentTokens": 0 } } }))
        .unwrap();
    let restarted = restart(&h);
    assert_eq!(
        restarted
            .get_settings()
            .unwrap()
            .get("compactionModelOverrides")
            .unwrap()
            .get("openai/model")
            .unwrap()
            .get("keepRecentTokens"),
        Some(&json!(0))
    );
    assert!(
        restarted
            .set_settings(&json!({ "compactionModelOverrides": { "openai/model": { "reserveTokens": -1 } }, "memoryEnabled": false }))
            .is_err()
    );
    assert_eq!(
        restarted
            .get_settings()
            .unwrap()
            .get("compactionModelOverrides")
            .unwrap()
            .get("openai/model")
            .unwrap()
            .get("reserveTokens"),
        Some(&json!(8000))
    );
    assert_ne!(restarted.get_settings().unwrap().get("memoryEnabled"), Some(&json!(false)));
    restarted.set_settings(&json!({ "compactionModelOverrides": {} })).unwrap();
    assert_eq!(restarted.get_settings().unwrap().get("compactionModelOverrides"), Some(&json!({})));
}

/// ts: per-model compaction budgets merge atomically and clear without disturbing other models
#[test]
fn per_model_compaction_budgets_merge_atomically_and_clear_without_disturbing_other_models() {
    let h = harness(None);
    h.store
        .set_settings(
            &json!({ "compactionModelOverrides": { "anthropic/claude-sonnet": { "keepRecentTokens": 4000 } } }),
        )
        .unwrap();
    h.store
        .set_compaction_model_budget("openai/gpt-5", Some(json!({ "reserveTokens": 8000 }).as_object().unwrap()))
        .unwrap();
    h.store
        .set_compaction_model_budget(
            "google/gemini-pro",
            Some(json!({ "reserveTokens": 6000, "keepRecentTokens": 0 }).as_object().unwrap()),
        )
        .unwrap();
    assert_eq!(
        h.store.get_settings().unwrap().get("compactionModelOverrides"),
        Some(&json!({
            "anthropic/claude-sonnet": { "keepRecentTokens": 4000 },
            "openai/gpt-5": { "reserveTokens": 8000 },
            "google/gemini-pro": { "reserveTokens": 6000, "keepRecentTokens": 0 },
        }))
    );

    assert!(
        h.store
            .set_compaction_model_budget("no-slash", Some(json!({ "reserveTokens": 8000 }).as_object().unwrap()))
            .is_err()
    );
    assert!(
        h.store
            .set_compaction_model_budget("openai/gpt-5", Some(json!({ "reserveTokens": 1 }).as_object().unwrap()))
            .is_err()
    );
    h.store.set_compaction_model_budget("openai/gpt-5", None).unwrap();
    h.store.set_compaction_model_budget("google/gemini-pro", Some(json!({}).as_object().unwrap())).unwrap();
    assert_eq!(
        h.store.get_settings().unwrap().get("compactionModelOverrides"),
        Some(&json!({ "anthropic/claude-sonnet": { "keepRecentTokens": 4000 } }))
    );
    h.store.set_compaction_model_budget("anthropic/claude-sonnet", None).unwrap();
    assert!(
        !read_json(&h.base.user_data().join("settings.json"))
            .get("settings")
            .unwrap()
            .as_object()
            .unwrap()
            .contains_key("compactionModelOverrides")
    );

    // A hand-edited invalid document is not silently replaced by a one-model write.
    let mut on_disk = read_json(&h.base.user_data().join("settings.json"));
    on_disk
        .as_object_mut()
        .unwrap()
        .get_mut("settings")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .insert("compactionModelOverrides", json!({ "openai/gpt-5": { "reserveTokens": -1 } }));
    fs::write(h.base.user_data().join("settings.json"), aiden_json::to_string(&on_disk)).unwrap();
    let error = h
        .store
        .set_compaction_model_budget("google/gemini-pro", Some(json!({ "reserveTokens": 6000 }).as_object().unwrap()))
        .unwrap_err()
        .to_string();
    assert!(error.contains("repair settings.json"), "{error}");
    assert_eq!(
        read_json(&h.base.user_data().join("settings.json")).get("settings").unwrap().get("compactionModelOverrides"),
        Some(&json!({ "openai/gpt-5": { "reserveTokens": -1 } }))
    );
}

// ── Wave B review: seeding migration, cache repair, renamed slider stops ──────────────────

fn assistant_config() -> Value {
    json!({
        "enabled": false,
        "hotkeyEnabled": true,
        "hotkeyAccelerator": "Command+Shift+J",
        "watchUncommitted": true,
        "watchUntouchedProjects": true,
        "watchConfigChanges": true,
        "pollIntervalMinutes": 30,
        "untouchedThresholdDays": 14,
        "quietHoursEnabled": false,
        "quietHoursStart": "22:00",
        "quietHoursEnd": "08:00",
        "maxNudgesPerDay": 5,
        "urgencyThreshold": 7,
        "settingsPermission": "ask",
    })
}

/// A legacy seeded preset, byte-for-byte as the Pi migration expects to find it.
fn untouched_preset() -> Value {
    json!({
        "id": "openai",
        "kind": "openai",
        "label": "OpenAI",
        "baseUrl": "https://api.openai.com/v1",
        "models": ["gpt-4o", "gpt-4o-mini", "gpt-4.1", "o3-mini"],
        "defaultModel": "gpt-4o",
        "needsKey": true,
        "deployment": "hosted",
        "isPreset": true,
    })
}

fn with(base: &Value, patch: Value) -> Value {
    let mut record = base.as_object().cloned().unwrap();
    for (key, value) in patch.as_object().unwrap() {
        record.insert(key.clone(), value.clone());
    }
    Value::Object(record)
}

fn intent(provider: &Value) -> Value {
    Value::Object(aiden_providers::portable_provider::split_stored_provider(provider.as_object().unwrap()).intent)
}

fn harness_with_keys(legacy: Option<Value>, keys: Value) -> Harness {
    let base = Base::new();
    if let Some(legacy) = legacy {
        fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();
    }
    let secrets = Arc::new(FakeSecrets::with_keys(keys));
    let store = ConfigStore::new(base.stores(), secrets.clone());
    Harness { base, store, secrets }
}

pub(super) fn settings_file(h: &Harness) -> std::path::PathBuf {
    h.base.user_data().join("settings.json")
}

pub(super) fn write_file(path: &Path, value: &Value) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, aiden_json::to_string(value)).unwrap();
}

pub(super) fn field<'a>(value: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(value, |value, key| value.get(key))
}

fn settings_of(h: &Harness) -> Value {
    Value::Object(h.store.get_settings().unwrap())
}

/// ts: reads and writes survive a restart of the whole store
#[test]
fn reads_and_writes_survive_a_restart_of_the_whole_store() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store.set_settings(&json!({ "exaEnabled": true, "assistant": assistant_config() })).unwrap();

    // A second bundle over the same directories stands in for the next launch.
    let next = restart(&h);

    // Seeding stamps isPreset/isBuiltin false on every retained provider.
    assert_eq!(
        next.get_provider("custom:lmstudio").unwrap(),
        Some(with(&provider(), json!({ "isPreset": false, "isBuiltin": false })))
    );
    let mut fresh = aiden_web::search::registry::fresh_web_search_settings();
    fresh.enabled = true;
    assert_eq!(
        Value::Object(next.get_settings().unwrap()),
        json!({
            "approvalModeOrigin": "fresh",
            "compactionEngine": "llm",
            "exaEnabled": true,
            "assistant": assistant_config(),
            "webSearch": fresh.to_value(),
        })
    );
}

/// ts: an untouched legacy preset is still retired when seeding follows the split
#[test]
fn an_untouched_legacy_preset_is_still_retired_when_seeding_follows_the_split() {
    let h = harness(Some(
        json!({ "providers": [untouched_preset()], "settings": { "lastProviderId": "openai" }, "seeded": true }),
    ));
    let listed = h.store.list_providers().unwrap();
    assert!(listed.is_empty(), "the preset is Pi-owned now and must not be retained");
}

/// ts: released onboarding local identity migration re-homes cache and remembered provider
#[test]
fn released_onboarding_local_identity_migration_re_homes_cache_and_remembered_provider() {
    let released = "custom:onboarding-lmstudio";
    let h = harness(Some(json!({
        "providers": [with(&provider(), json!({ "id": released, "defaultModel": "qwen3-8b" }))],
        "settings": { "lastProviderId": released, "hiddenModelsByProvider": { released: ["qwen3-8b"] } },
        "seeded": true,
    })));

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("id"), Some(&json!("custom:lmstudio")));
    assert_eq!(listed.get("legacyIds"), Some(&json!([released])));
    assert_eq!(listed.get("models"), provider().get("models"));
    assert_eq!(listed.get("modelMetadata"), provider().get("modelMetadata"));
    let settings = settings_of(&h);
    assert_eq!(settings.get("lastProviderId"), Some(&json!("custom:lmstudio")));
    assert_eq!(
        settings.get("hiddenModelsByProvider"),
        Some(&json!({ "custom:lmstudio": { "defaultVisibility": "shown", "exceptions": ["qwen3-8b"] } }))
    );
    let cache = read_json(&h.base.cache_file());
    assert_eq!(field(&cache, &["byProvider", released]), None);
    assert_eq!(
        field(&cache, &["byProvider", "custom:lmstudio"]),
        Some(&json!({ "models": provider().get("models"), "modelMetadata": provider().get("modelMetadata") }))
    );
}

/// ts: provider identity migration re-homes pins and recent models with canonical precedence
#[test]
fn provider_identity_migration_re_homes_pins_and_recent_models_with_canonical_precedence() {
    let released = "custom:onboarding-lmstudio";
    let canonical = "custom:lmstudio";
    let h = harness(Some(json!({
        "providers": [with(&provider(), json!({ "id": released, "defaultModel": "qwen3-8b" }))],
        "settings": {
            "pinnedModels": [format!("{released}::other"), "openai::gpt", format!("{canonical}::other"), format!("{released}::qwen3-8b")],
            "recentModels": [format!("{released}::qwen3-8b"), format!("{canonical}::other"), format!("{released}::other")],
        },
        "seeded": true,
    })));

    h.store.list_providers().unwrap();

    let settings = settings_of(&h);
    assert_eq!(
        settings.get("pinnedModels"),
        Some(&json!(["openai::gpt", format!("{canonical}::other"), format!("{canonical}::qwen3-8b")]))
    );
    let persisted = read_json(&settings_file(&h));
    assert_eq!(field(&persisted, &["settings", "pinnedModels"]), settings.get("pinnedModels"));
    assert_eq!(
        settings.get("recentModels"),
        Some(&json!([format!("{canonical}::qwen3-8b"), format!("{canonical}::other")]))
    );
    assert_eq!(field(&persisted, &["settings", "recentModels"]), settings.get("recentModels"));
}

/// ts: an edited legacy preset is retained under a reserved ID with its cache re-homed
#[test]
fn an_edited_legacy_preset_is_retained_under_a_reserved_id_with_its_cache_re_homed() {
    let h = harness(Some(json!({
        "providers": [with(&untouched_preset(), json!({ "baseUrl": "https://proxy.internal/v1" }))],
        "settings": { "lastProviderId": "openai" },
        "seeded": true,
    })));

    let listed = only(h.store.list_providers().unwrap());
    assert_ne!(listed.get("id"), Some(&json!("openai")), "it gets an Aiden-reserved ID");
    assert_eq!(listed.get("models"), untouched_preset().get("models"), "its cache follows the new ID");
    assert_eq!(listed.get("legacyIds"), Some(&json!(["openai"])));
    assert_eq!(
        settings_of(&h).get("lastProviderId"),
        listed.get("id"),
        "the remembered provider is remapped even though settings moved stores"
    );
}

fn legacy_target_portable(aliases: Value) -> Value {
    json!({
        "providers": [intent(&with(&untouched_preset(), json!({ "id": "custom:openai-legacy", "isPreset": false, "isBuiltin": false })))],
        "providerIdAliases": aliases,
        "mcpServers": [],
        "skills": [],
    })
}

/// ts: an interrupted provider-ID migration re-homes legacy cache on the next launch
#[test]
fn an_interrupted_provider_id_migration_re_homes_legacy_cache_on_the_next_launch() {
    let h = harness(Some(migrated_local()));
    let target = "custom:openai-legacy";
    write_portable(&h, &legacy_target_portable(json!({ "openai": target })));
    write_file(&settings_file(&h), &json!({ "settings": { "lastProviderId": "openai" } }));
    write_file(
        &h.base.cache_file(),
        &json!({ "byProvider": { "openai": { "models": untouched_preset().get("models") } } }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("id"), Some(&json!(target)));
    assert_eq!(listed.get("models"), untouched_preset().get("models"));
    assert_eq!(settings_of(&h).get("lastProviderId"), Some(&json!(target)));
    let cache = read_json(&h.base.cache_file());
    assert_eq!(field(&cache, &["byProvider", target, "models"]), untouched_preset().get("models"));
    assert_eq!(field(&cache, &["byProvider", "openai"]), None);
}

/// ts: retry-safe cache repair never overwrites a newer destination cache
#[test]
fn retry_safe_cache_repair_never_overwrites_a_newer_destination_cache() {
    let h = harness(Some(migrated_local()));
    let target = "custom:openai-legacy";
    write_portable(&h, &legacy_target_portable(json!({ "openai": target })));
    write_file(
        &h.base.cache_file(),
        &json!({ "byProvider": {
            "openai": { "models": untouched_preset().get("models"), "modelMetadata": { "legacy-metadata": { "source": "provider", "reasoning": true } } },
            target: { "models": ["fresh-model"] },
        } }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), Some(&json!(["fresh-model"])));
    let cache = read_json(&h.base.cache_file());
    assert_eq!(field(&cache, &["byProvider", target, "models"]), Some(&json!(["fresh-model"])));
    assert_eq!(
        field(&cache, &["byProvider", target, "modelMetadata"]),
        Some(&json!({ "legacy-metadata": { "source": "provider", "reasoning": true } }))
    );
    assert_eq!(field(&cache, &["byProvider", "openai"]), None);
}

/// ts: retry-safe cache repair keeps destination metadata while restoring legacy models
#[test]
fn retry_safe_cache_repair_keeps_destination_metadata_while_restoring_legacy_models() {
    let h = harness(Some(migrated_local()));
    let target = "custom:openai-legacy";
    let fresh_metadata = json!({ "fresh-model": { "source": "provider", "vision": true } });
    write_portable(&h, &legacy_target_portable(json!({ "openai": target })));
    write_file(
        &h.base.cache_file(),
        &json!({ "byProvider": {
            "openai": { "models": untouched_preset().get("models") },
            target: { "modelMetadata": fresh_metadata.clone() },
        } }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), untouched_preset().get("models"));
    assert_eq!(listed.get("modelMetadata"), Some(&fresh_metadata));
    let cache = read_json(&h.base.cache_file());
    assert_eq!(field(&cache, &["byProvider", target, "models"]), untouched_preset().get("models"));
    assert_eq!(field(&cache, &["byProvider", target, "modelMetadata"]), Some(&fresh_metadata));
    assert_eq!(field(&cache, &["byProvider", "openai"]), None);
}

/// ts: provider migration folds complementary caches from every historical alias
#[test]
fn provider_migration_folds_complementary_caches_from_every_historical_alias() {
    let h = harness(Some(migrated_local()));
    let target = "custom:openai-legacy";
    write_portable(&h, &legacy_target_portable(json!({ "old-models": target, "old-metadata": target })));
    write_file(&settings_file(&h), &json!({ "settings": { "lastProviderId": "old-models" } }));
    write_file(
        &h.base.cache_file(),
        &json!({ "byProvider": {
            "old-models": { "models": untouched_preset().get("models") },
            "old-metadata": { "modelMetadata": { "gpt-4o": { "source": "provider", "reasoning": true } } },
        } }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("models"), untouched_preset().get("models"));
    assert_eq!(listed.get("modelMetadata"), Some(&json!({ "gpt-4o": { "source": "provider", "reasoning": true } })));
    let cache = read_json(&h.base.cache_file());
    assert_eq!(
        field(&cache, &["byProvider", target]),
        Some(
            &json!({ "models": untouched_preset().get("models"), "modelMetadata": { "gpt-4o": { "source": "provider", "reasoning": true } } })
        )
    );
    assert_eq!(field(&cache, &["byProvider", "old-models"]), None);
    assert_eq!(field(&cache, &["byProvider", "old-metadata"]), None);
}

/// ts: provider keys are re-homed onto the reserved ID during seeding
#[test]
fn provider_keys_are_re_homed_onto_the_reserved_id_during_seeding() {
    let future_secret = json!({ "version": 2, "ciphertext": "future" });
    let h = harness_with_keys(
        Some(json!({
            "providers": [with(&untouched_preset(), json!({ "baseUrl": "https://proxy.internal/v1" }))],
            "settings": {},
            "seeded": true,
        })),
        json!({ "openai": "ciphertext", "future-provider": future_secret.clone() }),
    );

    let listed = only(h.store.list_providers().unwrap());
    let id = listed.get("id").and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(h.secrets.get("openai"), None, "the key does not stay under the retired ID");
    assert_eq!(h.secrets.get(&id), Some(json!("ciphertext")));
    assert_eq!(h.secrets.get("future-provider"), Some(future_secret));
    assert_eq!(listed.get("hasKey"), Some(&json!(true)));
}

fn slider_with_released(released: &str) -> Value {
    let mut stops = slider_stops(released).as_array().cloned().unwrap();
    stops.push(
        json!({ "id": "stop_azure", "label": "Azure", "providerId": "azure-openai-responses", "model": "gpt-5" }),
    );
    json!({ "version": 1, "stops": stops, "homeStopId": "stop_mid" })
}

/// ts: slider stops follow a renamed provider in the same portable write, and a new slider resolves aliases
#[test]
fn slider_stops_follow_a_renamed_provider_in_the_same_portable_write_and_a_new_slider_resolves_aliases() {
    let released = "custom:onboarding-lmstudio";
    let h = harness(Some(migrated_local()));
    write_portable(
        &h,
        &json!({
            "providers": [intent(&with(&provider(), json!({ "id": released, "defaultModel": "qwen3-8b" })))],
            "providerIdAliases": {},
            "mcpServers": [],
            "skills": [],
            "agentSlider": slider_with_released(released),
        }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("id"), Some(&json!("custom:lmstudio")));
    let on_disk = read_json(&h.base.portable_file());
    let ids: Vec<Value> =
        on_disk.get("providers").unwrap().as_array().unwrap().iter().map(|p| p.get("id").cloned().unwrap()).collect();
    assert_eq!(ids, vec![json!("custom:lmstudio")]);
    let stop_providers: Vec<Option<Value>> = field(&on_disk, &["agentSlider", "stops"])
        .unwrap()
        .as_array()
        .unwrap()
        .iter()
        .map(|stop| stop.get("providerId").cloned())
        .collect();
    assert_eq!(stop_providers, vec![None, Some(json!("custom:lmstudio")), Some(json!("openai")), Some(json!("azure"))]);
    assert_eq!(settings_of(&h).get("agentSlider"), on_disk.get("agentSlider"));

    h.store.set_agent_slider(&slider_for(released)).unwrap();
    assert_eq!(
        field(&settings_of(&h), &["agentSlider", "stops"])
            .and_then(Value::as_array)
            .and_then(|s| s.get(1))
            .and_then(|s| s.get("providerId")),
        Some(&json!("custom:lmstudio"))
    );
}

/// ts: a provider rename moves only the provider IDs of a slider this build cannot read
#[test]
fn a_provider_rename_moves_only_the_provider_ids_of_a_slider_this_build_cannot_read() {
    let released = "custom:onboarding-lmstudio";
    let h = harness(Some(migrated_local()));
    let eight: Vec<Value> =
        (0..8).map(|index| json!({ "id": format!("stop_{index}"), "label": format!(" Stop {index} ") })).collect();
    let mut stops = eight.clone();
    stops.push(json!({ "id": "stop_lm", "label": "LM", "providerId": released, "model": "qwen3-8b", "pinned": true }));
    let hand_edited = json!({ "version": 1, "stops": stops, "homeStopId": "stop_0", "note": "kept for later" });
    write_portable(
        &h,
        &json!({
            "providers": [intent(&with(&provider(), json!({ "id": released, "defaultModel": "qwen3-8b" })))],
            "providerIdAliases": {},
            "mcpServers": [],
            "skills": [],
            "agentSlider": hand_edited.clone(),
        }),
    );

    h.store.list_providers().unwrap();
    let mut expected_stops = eight;
    expected_stops.push(
        json!({ "id": "stop_lm", "label": "LM", "providerId": "custom:lmstudio", "model": "qwen3-8b", "pinned": true }),
    );
    assert_eq!(
        read_json(&h.base.portable_file()).get("agentSlider"),
        Some(&with(&hand_edited, json!({ "stops": expected_stops })))
    );
}

/// ts: recent models are machine-local history and never reach the portable config
#[test]
fn recent_models_are_machine_local_history_and_never_reach_the_portable_config() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store.set_settings(&json!({ "recentModels": ["custom:lmstudio::qwen3-8b", "openai::gpt"] })).unwrap();

    let portable_raw = fs::read_to_string(h.base.portable_file()).unwrap();
    assert!(!portable_raw.contains("recentModels"));
    assert!(!portable_raw.contains("openai::gpt"));
    let local = read_json(&settings_file(&h));
    assert_eq!(
        field(&local, &["settings", "recentModels"]),
        Some(&json!(["custom:lmstudio::qwen3-8b", "openai::gpt"]))
    );
}

/// ts: admitted provider removal finishes cache and visibility cleanup after renderer navigation
#[test]
fn admitted_provider_removal_finishes_cache_and_visibility_cleanup_after_renderer_navigation() {
    let h = harness(None);
    h.store.save_provider(&provider()).unwrap();
    h.store.set_model_visibility("custom:lmstudio", "qwen3-8b", true).unwrap();
    h.secrets.set("custom:lmstudio", json!("ciphertext"));
    let validity_checks = AtomicUsize::new(0);

    h.store.remove_provider_guarded("custom:lmstudio", &|| validity_checks.fetch_add(1, Ordering::SeqCst) < 5).unwrap();

    assert_eq!(validity_checks.load(Ordering::SeqCst), 5);
    assert!(h.store.list_providers().unwrap().is_empty());
    assert_eq!(field(&settings_of(&h), &["hiddenModelsByProvider", "custom:lmstudio"]), None);
    assert_eq!(h.secrets.get("custom:lmstudio"), None);
    assert_eq!(field(&read_json(&h.base.cache_file()), &["byProvider", "custom:lmstudio"]), None);
}

/// ts: Azure preferences migrate durably with current-model precedence and custom alias priority
#[test]
fn azure_preferences_migrate_durably_with_current_model_precedence_and_custom_alias_priority() {
    for custom in [false, true] {
        let providers = if custom {
            json!([{ "id": "azure-openai-responses", "label": "My Azure", "kind": "openai", "baseUrl": "https://private.example/v1", "models": ["deployment"], "needsKey": true }])
        } else {
            json!([])
        };
        let h = harness(Some(json!({ "providers": providers, "settings": {
            "lastProviderId": "azure-openai-responses",
            "hiddenModelsByProvider": { "azure-openai-responses": ["hidden"] },
            "providerThinkingByModel": { "azure-openai-responses": { "deployment": "high", "other": "low" }, "azure": { "deployment": "medium" } },
            "compactionModelOverrides": { "azure-openai-responses/deployment": { "reserveTokens": 1234 }, "azure/deployment": { "reserveTokens": 5678 } },
        } })));
        let settings = settings_of(&h);
        let target = if custom { "custom:azure-openai-responses" } else { "azure" };
        assert_eq!(settings.get("lastProviderId"), Some(&json!(target)));
        assert_eq!(
            field(&settings, &["hiddenModelsByProvider", target]),
            Some(&json!({ "defaultVisibility": "shown", "exceptions": ["hidden"] }))
        );
        assert_eq!(
            field(&settings, &["providerThinkingByModel", target, "deployment"]),
            Some(&json!(if custom { "high" } else { "medium" }))
        );
        assert_eq!(field(&settings, &["providerThinkingByModel", target, "other"]), Some(&json!("low")));
        assert_eq!(
            field(&settings, &["compactionModelOverrides", &format!("{target}/deployment"), "reserveTokens"]),
            Some(&json!(if custom { 1234 } else { 5678 }))
        );
        assert_eq!(h.store.resolve_provider_id(Some("azure-openai-responses")).unwrap().as_deref(), Some(target));
        let persisted = read_json(&settings_file(&h));
        assert_eq!(field(&persisted, &["settings", "providerThinkingByModel", "azure-openai-responses"]), None);
        assert_eq!(
            field(&persisted, &["settings", "compactionModelOverrides", "azure-openai-responses/deployment"]),
            None
        );
        assert_eq!(
            Value::Object(ConfigStore::new(h.base.stores(), h.secrets.clone()).get_settings().unwrap()),
            settings
        );
    }
}

fn edited_openai_legacy() -> Value {
    json!({
        "providers": [with(&untouched_preset(), json!({ "baseUrl": "https://proxy.internal/v1" }))],
        "settings": {},
        "seeded": true,
    })
}

/// ts: secret migration preserves unknown future-shaped source and destination records
#[test]
fn secret_migration_preserves_unknown_future_shaped_source_and_destination_records() {
    let future_source = json!({ "version": 2, "ciphertext": "future-source" });
    let future_target = json!({ "version": 2, "ciphertext": "future-target" });
    let h = harness_with_keys(
        Some(edited_openai_legacy()),
        json!({ "openai": future_source.clone(), "custom:openai": future_target.clone(), "gemini": "legacy-google-ciphertext", "google": future_target.clone() }),
    );

    h.store.list_providers().unwrap();
    assert_eq!(h.secrets.get("openai"), Some(future_source));
    assert_eq!(h.secrets.get("custom:openai"), Some(future_target.clone()));
    assert_eq!(h.secrets.get("gemini"), Some(json!("legacy-google-ciphertext")));
    assert_eq!(h.secrets.get("google"), Some(future_target));
    assert!(!h.store.provider_legacy_credential_migration_ready(), "future destinations keep Pi import deferred");
}

/// ts: a string legacy key cannot bypass a future-shaped custom destination
#[test]
fn a_string_legacy_key_cannot_bypass_a_future_shaped_custom_destination() {
    let future_target = json!({ "version": 2, "ciphertext": "future-target" });
    let h = harness_with_keys(
        Some(edited_openai_legacy()),
        json!({ "openai": "legacy-ciphertext", "custom:openai-legacy": future_target.clone() }),
    );

    h.store.list_providers().unwrap();
    assert_eq!(h.secrets.get("openai"), Some(json!("legacy-ciphertext")));
    assert_eq!(h.secrets.get("custom:openai-legacy"), Some(future_target));
    assert!(!h.store.provider_legacy_credential_migration_ready());
    assert!(
        !h.store.legacy_provider_key_owned_by_builtin("openai"),
        "a deferred custom alias may own the legacy openai key, so logout must keep it"
    );
}

/// ts: a future-shaped custom alias source stays unresolved when its destination is absent
#[test]
fn a_future_shaped_custom_alias_source_stays_unresolved_when_its_destination_is_absent() {
    let future_source = json!({ "version": 2, "ciphertext": "future-source" });
    let h = harness_with_keys(Some(edited_openai_legacy()), json!({ "openai": future_source.clone() }));

    let listed = only(h.store.list_providers().unwrap());
    let id = listed.get("id").and_then(Value::as_str).unwrap().to_owned();
    assert_eq!(h.secrets.get("openai"), Some(future_source));
    assert_eq!(h.secrets.get(&id), None);
    assert_eq!(listed.get("hasKey"), Some(&json!(false)));
    assert!(!h.store.provider_legacy_credential_migration_ready());
}

/// ts: conflicting custom alias ciphertexts stay preserved and unbound
#[test]
fn conflicting_custom_alias_ciphertexts_stay_preserved_and_unbound() {
    let target = "custom:openai-legacy";
    let h = harness_with_keys(
        Some(edited_openai_legacy()),
        json!({ "openai": "source-ciphertext", target: "destination-ciphertext" }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("id"), Some(&json!(target)));
    assert_eq!(h.secrets.get("openai"), Some(json!("source-ciphertext")));
    assert_eq!(h.secrets.get(target), Some(json!("destination-ciphertext")));
    assert_eq!(h.secrets.get(&binding_id(target)), None);
    assert_eq!(listed.get("hasKey"), Some(&json!(false)), "an unproven destination cannot reach the custom endpoint");
    assert!(!h.store.provider_legacy_credential_migration_ready());
}

fn proxy_portable(target: &str, label: &str, aliases: Value) -> Value {
    json!({
        "providers": [with(&intent(&provider()), json!({ "id": target, "label": label, "baseUrl": "https://proxy.internal/v1" }))],
        "providerIdAliases": aliases,
        "mcpServers": [],
        "skills": [],
    })
}

fn store_over(h: &Harness, keys: Value) -> (ConfigStore, Arc<FakeSecrets>) {
    let secrets = Arc::new(FakeSecrets::with_keys(keys));
    (ConfigStore::new(h.base.stores(), secrets.clone()), secrets)
}

/// ts: converging custom alias sources migrate all-or-none
#[test]
fn converging_custom_alias_sources_migrate_all_or_none() {
    for (name, source_keys) in [
        ("two-string-sources", json!({ "ancient": "ancient-ciphertext", "legacy": "legacy-ciphertext" })),
        (
            "future-and-string-sources",
            json!({ "ancient": { "version": 2, "ciphertext": "future-ciphertext" }, "legacy": "legacy-ciphertext" }),
        ),
    ] {
        let h = harness(Some(migrated_local()));
        let target = "custom:converged";
        write_portable(
            &h,
            &proxy_portable(target, "Converged proxy", json!({ "ancient": "legacy", "legacy": target })),
        );
        let (store, secrets) = store_over(&h, source_keys.clone());

        let listed = only(store.list_providers().unwrap());
        assert_eq!(secrets.get("ancient").as_ref(), source_keys.get("ancient"), "{name}");
        assert_eq!(secrets.get("legacy").as_ref(), source_keys.get("legacy"), "{name}");
        assert_eq!(secrets.get(target), None, "{name}");
        assert_eq!(secrets.get(&binding_id(target)), None, "{name}");
        assert_eq!(listed.get("hasKey"), Some(&json!(false)), "{name}");
        assert!(!store.provider_legacy_credential_migration_ready(), "{name}");
    }
}

/// ts: a custom Gemini alias cannot fall through to built-in Google key migration
#[test]
fn a_custom_gemini_alias_cannot_fall_through_to_built_in_google_key_migration() {
    let h = harness(Some(migrated_local()));
    let target = "custom:gemini-legacy";
    write_portable(&h, &proxy_portable(target, "Gemini proxy", json!({ "gemini": target })));
    let future_target = json!({ "version": 2, "ciphertext": "future-target" });
    let (store, secrets) =
        store_over(&h, json!({ "gemini": "legacy-gemini-ciphertext", target: future_target.clone() }));

    store.list_providers().unwrap();
    assert_eq!(secrets.get("gemini"), Some(json!("legacy-gemini-ciphertext")));
    assert_eq!(secrets.get("google"), None);
    assert_eq!(secrets.get(target), Some(future_target));
    assert!(!store.provider_legacy_credential_migration_ready());
}

/// ts: conflicting custom Gemini ciphertexts stay unbound and never reach Google
#[test]
fn conflicting_custom_gemini_ciphertexts_stay_unbound_and_never_reach_google() {
    let h = harness(Some(migrated_local()));
    let target = "custom:gemini-legacy";
    write_portable(&h, &proxy_portable(target, "Gemini proxy", json!({ "gemini": target })));
    let (store, secrets) = store_over(&h, json!({ "gemini": "source-ciphertext", target: "destination-ciphertext" }));

    let listed = only(store.list_providers().unwrap());
    assert_eq!(secrets.get("gemini"), Some(json!("source-ciphertext")));
    assert_eq!(secrets.get(target), Some(json!("destination-ciphertext")));
    assert_eq!(secrets.get(&binding_id(target)), None);
    assert_eq!(secrets.get("google"), None);
    assert_eq!(listed.get("hasKey"), Some(&json!(false)));
    assert!(!store.provider_legacy_credential_migration_ready());
}

/// ts: corrupt portable roots cannot move or bind legacy provider secrets
#[test]
fn corrupt_portable_roots_cannot_move_or_bind_legacy_provider_secrets() {
    for kind in ["invalid-json", "invalid-utf8", "fifo", "directory"] {
        let h = harness(Some(migrated_local()));
        fs::create_dir_all(h.base.portable_root()).unwrap();
        let file = h.base.portable_file();
        match kind {
            "invalid-json" => fs::write(&file, "{").unwrap(),
            "invalid-utf8" => fs::write(&file, [0xc3, 0x28]).unwrap(),
            "fifo" => assert!(std::process::Command::new("/usr/bin/mkfifo").arg(&file).status().unwrap().success()),
            _ => fs::create_dir(&file).unwrap(),
        }
        let (store, secrets) = store_over(&h, json!({ "gemini": "custom-gemini-ciphertext" }));

        let special = kind == "fifo" || kind == "directory";
        match store.list_providers() {
            Err(error) if special => {
                assert!(error.to_string().contains("storage must be a private"), "{kind}: {error}");
            }
            Ok(listed) if !special => assert!(listed.is_empty(), "{kind}"),
            other => panic!("{kind}: unexpected {other:?}"),
        }
        assert_eq!(secrets.get("gemini"), Some(json!("custom-gemini-ciphertext")), "{kind}");
        assert_eq!(secrets.get("google"), None, "{kind}");
        assert_eq!(secrets.migrate_calls.load(Ordering::SeqCst), 0, "{kind}");
        if special {
            let error = store.try_provider_legacy_credential_migration_ready().unwrap_err();
            assert!(error.to_string().contains("storage must be a private"), "{kind}: {error}");
        } else {
            assert!(!store.provider_legacy_credential_migration_ready(), "{kind}");
        }
    }
}

/// ts: unsafe or active-source aliases never move or delete provider keys
#[test]
fn unsafe_or_active_source_aliases_never_move_or_delete_provider_keys() {
    let second =
        with(&provider(), json!({ "id": "custom:other", "label": "Other", "baseUrl": "http://localhost:2345/v1" }));
    for aliases in [
        json!({ "custom:lmstudio": "custom:other" }),
        json!({ "custom:lmstudio": "custom:other", "custom:other": "custom:lmstudio" }),
        json!({ "custom:lmstudio": "" }),
    ] {
        let h = harness(Some(migrated_local()));
        write_portable(
            &h,
            &json!({ "providers": [intent(&provider()), intent(&second)], "providerIdAliases": aliases, "mcpServers": [], "skills": [] }),
        );
        let (store, secrets) = store_over(&h, json!({ "custom:lmstudio": "first-key", "custom:other": "second-key" }));

        store.list_providers().unwrap();

        assert_eq!(secrets.get("custom:lmstudio"), Some(json!("first-key")));
        assert_eq!(secrets.get("custom:other"), Some(json!("second-key")));
        assert_eq!(secrets.get(""), None);
    }
}

/// ts: seeding runs once even under concurrent first reads
#[test]
fn seeding_runs_once_even_under_concurrent_first_reads() {
    let h = harness(Some(json!({ "providers": [], "settings": {}, "seeded": true })));
    let (providers, skills, servers, settings) = std::thread::scope(|scope| {
        let providers = scope.spawn(|| h.store.list_providers().unwrap());
        let skills = scope.spawn(|| h.store.list_skills().unwrap());
        let servers = scope.spawn(|| h.store.list_mcp_servers().unwrap());
        let settings = scope.spawn(|| h.store.get_settings().unwrap());
        (providers.join().unwrap(), skills.join().unwrap(), servers.join().unwrap(), settings.join().unwrap())
    });

    assert!(providers.is_empty());
    assert!(skills.is_empty());
    assert!(servers.is_empty());
    let mut fresh = aiden_web::search::registry::fresh_web_search_settings();
    fresh.enabled = false;
    assert_eq!(
        Value::Object(settings),
        json!({ "approvalMode": "ask", "approvalModeOrigin": "upgrade", "compactionEngine": "llm", "webSearch": fresh.to_value() })
    );
    assert!(read_json(&h.base.local_file()).get("aidenDirMigratedAt").and_then(Value::as_f64).is_some());
    assert_eq!(h.secrets.migrate_calls.load(Ordering::SeqCst), 1, "the keychain migration also ran once");
}

/// ts: a first-ever launch has no providers and records that it seeded
#[test]
fn a_first_ever_launch_has_no_providers_and_records_that_it_seeded() {
    let h = harness(None);
    assert!(h.store.list_providers().unwrap().is_empty());
    assert_eq!(read_json(&h.base.local_file()).get("seeded"), Some(&json!(true)));
}

// ── Wave B review: web fetch/search seams, providers-field repair, malformed portable data ──

fn skill(id: &str) -> Value {
    json!({ "id": id, "name": "S", "description": "d", "instructions": "i", "enabled": true })
}

fn portable_without_providers() -> Value {
    json!({ "providerIdAliases": {}, "mcpServers": [], "skills": [] })
}

fn portable_provider_ids(h: &Harness) -> Value {
    let portable = read_json(&h.base.portable_file());
    Value::Array(
        portable
            .get("providers")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|p| p.get("id").cloned().unwrap())
            .collect(),
    )
}

/// ts: web page settings persist through their own seam and never through a broad settings patch
#[test]
fn web_page_settings_persist_through_their_own_seam_and_never_through_a_broad_settings_patch() {
    let h = harness(None);
    assert_eq!(
        h.store.get_web_fetch_settings().unwrap(),
        aiden_settings_service::runtime_settings::default_web_fetch_settings()
    );
    let account_id = "0123456789abcdef0123456789abcdef";
    let saved = h
        .store
        .update_web_fetch_settings(|current| {
            let mut extract = current.get("extract").and_then(Value::as_object).cloned().unwrap();
            extract.insert("accountId", Value::from(account_id));
            with(&current, json!({ "extract": Value::Object(extract) }))
        })
        .unwrap();
    assert_eq!(field(&saved, &["extract", "accountId"]).and_then(Value::as_str), Some(account_id));
    let restarted = restart(&h);
    assert_eq!(restarted.get_web_fetch_settings().unwrap(), saved);
    // Machine-local: the account ID never reaches the portable config.
    let portable = fs::read_to_string(h.base.portable_file()).unwrap_or_default();
    assert!(!portable.contains(account_id));
    let error = h.store.set_settings(&json!({ "webFetch": with(&saved, json!({ "enabled": false })) })).unwrap_err();
    assert!(error.to_string().contains("own settings call"), "{error}");
    let error = h
        .store
        .update_web_fetch_settings(|current| {
            let mut extract = current.get("extract").and_then(Value::as_object).cloned().unwrap();
            extract.insert("accountId", Value::from("nope"));
            with(&current, json!({ "extract": Value::Object(extract) }))
        })
        .unwrap_err();
    assert!(error.to_string().contains("supported version 1"), "{error}");
    assert_eq!(restarted.get_web_fetch_settings().unwrap(), saved);
}

/// ts: a future web page settings document survives and reads as off
#[test]
fn a_future_web_page_settings_document_survives_and_reads_as_off() {
    let h = harness(None);
    let future = json!({ "version": 2, "enabled": true, "extract": { "enabled": true, "model": "future-model" } });
    write_file(&settings_file(&h), &json!({ "settings": { "webFetch": future.clone(), "profileName": "Before" } }));
    assert_eq!(h.store.get_settings().unwrap().get("webFetch"), None);
    assert_eq!(h.store.get_web_fetch_settings().unwrap().get("enabled"), Some(&json!(false)));
    h.store.set_settings(&json!({ "profileName": "After" })).unwrap();
    assert_eq!(field(&read_json(&settings_file(&h)), &["settings", "webFetch"]), Some(&future));
    let error = h.store.update_web_fetch_settings(|current| current).unwrap_err();
    assert!(error.to_string().contains("newer version"), "{error}");
}

/// ts: future Web Search settings survive unrelated writes and project closed across restart
#[test]
fn future_web_search_settings_survive_unrelated_writes_and_project_closed_across_restart() {
    let h = harness(None);
    let future_web_search = json!({
        "version": 99,
        "enabled": true,
        "selection": {
            "mode": "automatic",
            "route": [{ "providerId": "future-search", "credentialMode": "anonymous" }],
            "fallbackOn": ["timeout"],
        },
        "providerConfig": { "future-search": { "endpoint": "https://search.future.example/v2" } },
    });
    write_file(
        &settings_file(&h),
        &json!({ "settings": { "webSearch": future_web_search.clone(), "profileName": "Before" } }),
    );
    let mut closed = aiden_web::search::registry::fresh_web_search_settings();
    closed.enabled = false;
    let closed = closed.to_value();

    let first_read = h.store.get_settings().unwrap();
    assert_eq!(first_read.get("webSearch"), None, "unsupported Web Search state is hidden from runtime");
    assert_eq!(first_read.get("profileName"), Some(&json!("Before")));
    assert_eq!(h.store.get_web_search_settings().unwrap(), closed);

    let mut mutation_called = false;
    let error = h
        .store
        .update_web_search_settings(|current| {
            mutation_called = true;
            current
        })
        .unwrap_err();
    assert!(error.to_string().contains("invalid or from a newer version"), "{error}");
    assert!(!mutation_called, "unsupported state is not handed to a mutator");
    let fresh = aiden_web::search::registry::fresh_web_search_settings().to_value();
    let error = h.store.set_settings(&json!({ "webSearch": fresh })).unwrap_err();
    assert!(error.to_string().contains("invalid or from a newer version"), "{error}");

    // A normal settings write remains allowed, but it must carry the unknown provider/version
    // document through as a value.
    h.store.set_settings(&json!({ "profileName": "After" })).unwrap();
    let saved = read_json(&settings_file(&h));
    assert_eq!(field(&saved, &["settings", "webSearch"]), Some(&future_web_search));
    assert_eq!(field(&saved, &["settings", "profileName"]), Some(&json!("After")));

    let restarted = restart(&h);
    assert_eq!(restarted.get_settings().unwrap().get("webSearch"), None);
    assert_eq!(restarted.get_web_search_settings().unwrap(), closed);
    assert_eq!(field(&read_json(&settings_file(&h)), &["settings", "webSearch"]), Some(&future_web_search));
}

/// ts: a copied portable provider survives first launch on a fresh local root
#[test]
fn a_copied_portable_provider_survives_first_launch_on_a_fresh_local_root() {
    let h = harness(None);
    write_portable(
        &h,
        &json!({ "providers": [intent(&provider())], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("id"), provider().get("id"));
    assert_eq!(listed.get("models"), Some(&json!([])), "the copied intent has no local model cache yet");
    assert_eq!(listed.get("hasKey"), Some(&json!(false)), "the copied intent has no local secret yet");
    assert_eq!(portable_provider_ids(&h), json!([provider().get("id").cloned().unwrap()]));
    assert_eq!(read_json(&h.base.local_file()).get("seeded"), Some(&json!(true)));
}

/// ts: a previously split config without providers is repaired before startup migration
#[test]
fn a_previously_split_config_without_providers_is_repaired_before_startup_migration() {
    let h = harness(Some(migrated_local()));
    write_portable(&h, &portable_without_providers());

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    assert_eq!(read_json(&h.base.portable_file()).get("providers"), Some(&json!([])));
}

/// ts: a post-startup edit missing providers is normalized inside the next write
#[test]
fn a_post_startup_edit_missing_providers_is_normalized_inside_the_next_write() {
    let h = harness(Some(migrated_local()));
    h.store.list_providers().unwrap();
    write_portable(&h, &portable_without_providers());
    h.store.stores().portable.reload().unwrap();

    let saved = h.store.save_provider(&provider()).unwrap();

    assert_eq!(saved.get("id"), provider().get("id"));
    assert_eq!(portable_provider_ids(&h), json!([provider().get("id").cloned().unwrap()]));
}

/// ts: a first upgrade with an existing portable file repairs its missing providers field
#[test]
fn a_first_upgrade_with_an_existing_portable_file_repairs_its_missing_providers_field() {
    let h = harness(Some(json!({ "workspaces": [], "seeded": true })));
    write_portable(&h, &portable_without_providers());

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    assert!(read_json(&h.base.local_file()).get("aidenDirMigratedAt").and_then(Value::as_f64).is_some());
    assert_eq!(read_json(&h.base.portable_file()).get("providers"), Some(&json!([])));
}

/// ts: malformed provider data does not crash startup or overwrite the portable file
#[test]
fn malformed_provider_data_does_not_crash_startup_or_overwrite_the_portable_file() {
    let h = harness(None);
    let malformed = aiden_json::to_string_pretty(
        &json!({ "providers": [null], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );
    fs::create_dir_all(h.base.portable_root()).unwrap();
    fs::write(h.base.portable_file(), &malformed).unwrap();

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    assert!(!h.store.portable_config_safe_for_credential_reconciliation(false).unwrap());
    assert!(!h.store.provider_legacy_credential_migration_ready());
    assert_eq!(
        h.secrets.migrate_calls.load(Ordering::SeqCst),
        0,
        "unsafe aliases cannot authorize legacy key migration"
    );
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), malformed);
    h.store.stores().portable.reload().unwrap();
    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    let error = h.store.save_skill(&skill("s1")).unwrap_err();
    assert!(error.to_string().contains("Config migration is deferred"), "{error}");
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), malformed);
}

/// ts: malformed portable MCP and skill entries stay byte-identical and read as empty
#[test]
fn malformed_portable_mcp_and_skill_entries_stay_byte_identical_and_read_as_empty() {
    for list in ["mcpServers", "skills"] {
        let h = harness(Some(migrated_local()));
        let raw = aiden_json::to_string(&json!({
            "providers": [],
            "providerIdAliases": {},
            "mcpServers": if list == "mcpServers" { json!([null]) } else { json!([]) },
            "skills": if list == "skills" { json!([null]) } else { json!([]) },
        }));
        fs::create_dir_all(h.base.portable_root()).unwrap();
        fs::write(h.base.portable_file(), &raw).unwrap();

        let listed = if list == "mcpServers" { h.store.list_mcp_servers() } else { h.store.list_skills() };
        assert_eq!(listed.unwrap(), Vec::<Value>::new());
        assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), raw);
        let error = h
            .store
            .save_skill(
                &json!({ "id": "safe", "name": "Safe", "description": "", "instructions": "", "enabled": true }),
            )
            .unwrap_err()
            .to_string();
        assert!(
            ["Portable config is malformed", "Config migration is deferred", "schema is not safe"]
                .iter()
                .any(|needle| error.contains(needle)),
            "{error}"
        );
        assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), raw);
    }
}

// ── Wave B review: workspace records ───────────────────────────────────────────────────────

fn workspace_record(id: &str, name: &str, extra: Value) -> Value {
    with(&json!({ "permission": "ask", "createdAt": 1, "updatedAt": 1, "id": id, "name": name }), extra)
}

fn by_id(list: Vec<Value>, id: &str) -> Value {
    list.into_iter().find(|w| w.get("id").and_then(Value::as_str) == Some(id)).unwrap()
}

fn without(value: &Value, keys: &[&str]) -> Value {
    let mut record = value.as_object().cloned().unwrap();
    for key in keys {
        record.remove(key);
    }
    Value::Object(record)
}

/// ts: a workspace keeps only a literal scratch mark across saves and reloads
#[test]
fn a_workspace_keeps_only_a_literal_scratch_mark_across_saves_and_reloads() {
    let h = harness(None);
    h.store
        .save_workspace(&workspace_record(
            "scratch",
            "calm-moon-run",
            json!({ "folderPath": "/x/aiden/calm-moon-run", "scratch": true }),
        ))
        .unwrap();
    h.store.save_workspace(&workspace_record("odd", "Odd", json!({ "scratch": "yes" }))).unwrap();
    h.store.save_workspace(&workspace_record("plain", "Plain", json!({}))).unwrap();
    let listed = h.store.list_workspaces().unwrap();
    assert_eq!(by_id(listed.clone(), "scratch").get("scratch"), Some(&json!(true)));
    assert_eq!(by_id(listed.clone(), "odd").get("scratch"), None);
    assert_eq!(by_id(listed.clone(), "plain").get("scratch"), None);
    // Renaming keeps the mark.
    h.store.save_workspace(&with(&by_id(listed, "scratch"), json!({ "name": "Landing page" }))).unwrap();
    assert_eq!(h.store.get_workspace("scratch").unwrap().unwrap().get("scratch"), Some(&json!(true)));
}

/// ts: workspace skill and connector off-lists survive restarts, and a damaged list never loses the workspace
#[test]
fn workspace_skill_and_connector_off_lists_survive_restarts_and_a_damaged_list_never_loses_the_workspace() {
    let h = harness(None);
    h.store
        .save_workspace(&workspace_record(
            "client",
            "Client",
            json!({ "disabledSkills": ["Deploy"], "disabledMcpServerIds": [" gmail ", "\tgithub"] }),
        ))
        .unwrap();
    h.store.save_workspace(&workspace_record("damaged", "Damaged", json!({}))).unwrap();
    let mut local = read_json(&h.base.local_file());
    for entry in local.as_object_mut().unwrap().get_mut("workspaces").and_then(Value::as_array_mut).unwrap() {
        if entry.get("id").and_then(Value::as_str) == Some("damaged") {
            let record = entry.as_object_mut().unwrap();
            record.insert("disabledSkills", json!("deploy"));
            record.insert("disabledMcpServerIds", json!([7, "notion"]));
        }
    }
    write_file(&h.base.local_file(), &local);

    let next = restart(&h);
    let client = next.get_workspace("client").unwrap().unwrap();
    assert_eq!(client.get("disabledSkills"), Some(&json!(["deploy"])));
    // `withoutWorkspaceDisabledMcpServers`: connectors whose ID is on the off-list are dropped.
    let off: Vec<&str> = client
        .get("disabledMcpServerIds")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let remaining: Vec<&str> =
        [" gmail ", "gmail", "\tgithub", "github"].into_iter().filter(|id| !off.contains(id)).collect();
    assert_eq!(remaining, ["gmail", "github"]);
    let damaged = next.get_workspace("damaged").unwrap().unwrap();
    assert_eq!(damaged.get("name"), Some(&json!("Damaged")));
    assert_eq!(damaged.get("disabledSkills"), None);
    assert_eq!(damaged.get("disabledMcpServerIds"), Some(&json!(["notion"])));

    // Turning everything back on removes the stored list.
    next.save_workspace(&without(&client, &["disabledSkills"])).unwrap();
    assert_eq!(next.get_workspace("client").unwrap().unwrap().get("disabledSkills"), None);
}

/// ts: a workspace keeps only a literal No workspace mark across saves and reloads
#[test]
fn a_workspace_keeps_only_a_literal_no_workspace_mark_across_saves_and_reloads() {
    let h = harness(None);
    // No workspace chats use the global skills and connectors, so an off-list is never kept.
    h.store
        .save_workspace(&workspace_record(
            "chat",
            "No workspace",
            json!({
                "folderPath": "/x/chats/kind-fern-hike",
                "noWorkspace": true,
                "disabledSkills": ["deploy"],
                "disabledMcpServerIds": ["gmail"],
            }),
        ))
        .unwrap();
    h.store.save_workspace(&workspace_record("odd", "Odd", json!({ "noWorkspace": 1 }))).unwrap();
    let listed = h.store.list_workspaces().unwrap();
    assert_eq!(by_id(listed.clone(), "chat").get("noWorkspace"), Some(&json!(true)));
    assert_eq!(by_id(listed.clone(), "odd").get("noWorkspace"), None);
    h.store.save_workspace(&with(&by_id(listed, "chat"), json!({ "permission": "full" }))).unwrap();
    let chat = h.store.get_workspace("chat").unwrap().unwrap();
    assert_eq!(chat.get("noWorkspace"), Some(&json!(true)));
    assert_eq!(chat.get("disabledSkills"), None);
    assert_eq!(chat.get("disabledMcpServerIds"), None);
}

/// ts: every install ends up with at least one workspace
#[test]
fn every_install_ends_up_with_at_least_one_workspace() {
    let h = harness(None);
    let workspaces = h.store.list_workspaces().unwrap();
    assert_eq!(workspaces.len(), 1);

    h.store.remove_workspace(workspaces[0].get("id").and_then(Value::as_str).unwrap()).unwrap();
    assert_eq!(h.store.list_workspaces().unwrap().len(), 1, "the app is never workspace-less");
}

/// ts: unsafe workspace records are hidden without rewriting the local source
#[test]
fn unsafe_workspace_records_are_hidden_without_rewriting_the_local_source() {
    let duplicate = json!([
        { "id": "duplicate", "name": "One", "folderPath": "/first", "permission": "full", "createdAt": 1, "updatedAt": 1 },
        { "id": "duplicate", "name": "Two", "folderPath": "/second", "permission": "none", "createdAt": 2, "updatedAt": 2 },
    ]);
    for workspaces in [json!([{}]), duplicate] {
        let raw = aiden_json::to_string(
            &json!({ "workspaces": workspaces, "seeded": true, "aidenDirMigratedAt": 1_764_000_000_000i64 }),
        );
        let h = harness(None);
        fs::write(h.base.local_file(), &raw).unwrap();

        assert_eq!(h.store.list_workspaces().unwrap(), Vec::<Value>::new());
        assert_eq!(h.store.get_workspace("duplicate").unwrap(), None);
        assert_eq!(fs::read_to_string(h.base.local_file()).unwrap(), raw);
        let error = h.store.save_workspace(&workspace_record("blocked", "Blocked", json!({}))).unwrap_err();
        assert!(error.to_string().contains("Config migration is deferred"), "{error}");
        assert_eq!(fs::read_to_string(h.base.local_file()).unwrap(), raw);
    }
}

/// ts: duplicate workspace IDs never route one record's path through another
#[test]
fn duplicate_workspace_ids_never_route_one_records_path_through_another() {
    let legacy = json!({
        "workspaces": [
            { "id": "duplicate", "name": "One", "folderPath": "/first", "permission": "full", "createdAt": 1, "updatedAt": 1 },
            { "id": "duplicate", "name": "Two", "folderPath": "/second", "permission": "none", "createdAt": 2, "updatedAt": 2 },
        ],
        "seeded": true,
        "aidenDirMigratedAt": 1_764_000_000_000i64,
    });
    let h = harness(Some(legacy.clone()));

    assert_eq!(h.store.list_workspaces().unwrap(), Vec::<Value>::new());
    assert_eq!(h.store.get_workspace("duplicate").unwrap(), None);
    assert_eq!(read_json(&h.base.local_file()), legacy);
}

/// ts: relative workspace paths stay hidden and block local writes
#[test]
fn relative_workspace_paths_stay_hidden_and_block_local_writes() {
    let unsafe_local = json!({
        "workspaces": [{
            "id": "relative",
            "name": "Relative",
            "permission": "full",
            "folderPath": ".",
            "managedWorktree": { "repositoryPath": ".", "worktreePath": ".", "branch": "main", "createdFromHead": "abc" },
            "createdAt": 1,
            "updatedAt": 1,
        }],
        "seeded": true,
        "aidenDirMigratedAt": 1_764_000_000_000i64,
    });
    let h = harness(Some(unsafe_local.clone()));

    assert_eq!(h.store.list_workspaces().unwrap(), Vec::<Value>::new());
    let error =
        h.store.save_workspace(&workspace_record("safe", "Safe", json!({ "folderPath": "/safe" }))).unwrap_err();
    assert!(error.to_string().contains("Config migration is deferred"), "{error}");
    assert_eq!(read_json(&h.base.local_file()), unsafe_local);
}

/// ts: a workspace keeps only a valid approval mode and Mac grants across saves and reloads
#[test]
fn a_workspace_keeps_only_a_valid_approval_mode_and_mac_grants_across_saves_and_reloads() {
    let h = harness(None);
    h.store
        .save_workspace(&workspace_record(
            "custom",
            "Custom",
            json!({ "approvalMode": "never", "macGrants": { "shell": true } }),
        ))
        .unwrap();
    h.store
        .save_workspace(&workspace_record(
            "odd",
            "Odd",
            json!({ "approvalMode": "full", "macGrants": { "shell": "yes", "root": true } }),
        ))
        .unwrap();
    let reloaded = restart(&h);
    let custom = reloaded.get_workspace("custom").unwrap().unwrap();
    assert_eq!(custom.get("approvalMode"), Some(&json!("never")));
    assert_eq!(custom.get("macGrants"), Some(&json!({ "shell": true })));
    let odd = reloaded.get_workspace("odd").unwrap().unwrap();
    assert_eq!(odd.get("approvalMode"), None);
    assert_eq!(odd.get("macGrants"), None);
    // Back to the global mode: the fields go, not just their values.
    reloaded.save_workspace(&without(&custom, &["approvalMode", "macGrants"])).unwrap();
    let cleared = restart(&h).get_workspace("custom").unwrap().unwrap();
    assert_eq!(cleared.get("approvalMode"), None);
    assert_eq!(cleared.get("macGrants"), None);
}

// ── Wave B review: malformed roots and deferred legacy sources ─────────────────────────────

fn upgraded_with_web_search(enabled: bool) -> Value {
    let mut web_search = aiden_web::search::registry::fresh_web_search_settings();
    web_search.enabled = enabled;
    let mut expected = upgraded_approval_settings();
    expected.insert("webSearch", web_search.to_value());
    Value::Object(expected)
}

/// ts: deferred migration leaves an unarchived corrupt legacy source read-only
#[test]
fn deferred_migration_leaves_an_unarchived_corrupt_legacy_source_read_only() {
    let h = harness(None);
    let broken_legacy = r#"{ "providers": [broken legacy] }"#;
    fs::write(h.base.local_file(), broken_legacy).unwrap();
    fs::create_dir_all(h.base.portable_root()).unwrap();
    fs::write(h.base.portable_file(), "null").unwrap();

    assert_eq!(h.store.list_providers().unwrap(), Vec::<Value>::new());
    assert_eq!(h.store.list_workspaces().unwrap(), Vec::<Value>::new());
    assert_eq!(fs::read_to_string(h.base.local_file()).unwrap(), broken_legacy);
    let error = h.store.save_workspace(&workspace_record("blocked", "Blocked", json!({}))).unwrap_err();
    assert!(error.to_string().contains("Config migration is deferred"), "{error}");
    assert_eq!(fs::read_to_string(h.base.local_file()).unwrap(), broken_legacy);
    let archive = format!("{}{}", h.base.local_file().display(), aiden_config::stores::LEGACY_CONFIG_ARCHIVE_SUFFIX);
    assert_eq!(fs::metadata(archive).map_err(|error| error.kind()).unwrap_err(), std::io::ErrorKind::NotFound);
}

/// ts: valid-JSON malformed settings roots are normalized before reads and writes
#[test]
fn valid_json_malformed_settings_roots_are_normalized_before_reads_and_writes() {
    for malformed in [json!(null), json!([]), json!({ "settings": null })] {
        let h = harness(Some(migrated_local()));
        write_file(&settings_file(&h), &malformed);

        assert_eq!(settings_of(&h), upgraded_with_web_search(false));
        assert_eq!(
            h.store.set_settings(&json!({ "lastProviderId": "custom:test" })).unwrap().get("lastProviderId"),
            Some(&json!("custom:test"))
        );
    }
}

/// ts: invalid settings JSON boots with defaults but remains read-only
#[test]
fn invalid_settings_json_boots_with_defaults_but_remains_read_only() {
    let h = harness(Some(migrated_local()));
    let broken = r#"{ "settings": { "keybindings": [broken] } }"#;
    fs::write(settings_file(&h), broken).unwrap();

    assert_eq!(settings_of(&h), json!({ "compactionEngine": "llm" }));
    let error = h.store.set_settings(&json!({ "exaEnabled": true })).unwrap_err();
    assert!(error.to_string().contains("does not parse"), "{error}");
    assert_eq!(fs::read_to_string(settings_file(&h)).unwrap(), broken);
}

/// ts: malformed legacy settings are normalized before same-process consumers run
#[test]
fn malformed_legacy_settings_are_normalized_before_same_process_consumers_run() {
    let h = harness(Some(json!({ "providers": [], "settings": "bad", "workspaces": [], "seeded": true })));

    assert_eq!(settings_of(&h), upgraded_with_web_search(false));
    let expected =
        with(&upgraded_with_web_search(false), json!({ "googleThinkingByModel": { "gemini-test": "high" } }));
    assert_eq!(Value::Object(h.store.set_google_thinking_level("gemini-test", "high").unwrap()), expected);
}

/// ts: valid-JSON malformed model-cache roots cannot block migrated startup
#[test]
fn valid_json_malformed_model_cache_roots_cannot_block_migrated_startup() {
    for malformed in [json!(null), json!({ "byProvider": null })] {
        let h = harness(Some(migrated_local()));
        write_portable(
            &h,
            &json!({ "providers": [intent(&provider())], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
        );
        write_file(&h.base.cache_file(), &malformed);

        let listed = only(h.store.list_providers().unwrap());
        assert_eq!(listed.get("id"), provider().get("id"));
        assert_eq!(listed.get("models"), Some(&json!([])));
    }
}

// ── Wave B review: alias graphs and prototype-sensitive IDs ────────────────────────────────

fn cache_entry(h: &Harness, id: &str) -> Option<Value> {
    read_json(&h.base.cache_file()).get("byProvider").and_then(|by| by.get(id)).cloned()
}

/// ts: provider migration compresses a maximum-depth alias graph before publication
#[test]
fn provider_migration_compresses_a_maximum_depth_alias_graph_before_publication() {
    let h = harness(Some(migrated_local()));
    let source_id = "legacy-provider";
    let mut aliases = Object::new();
    for index in 0..256 {
        let target = if index == 255 { source_id.to_owned() } else { format!("old-{}", index + 1) };
        aliases.insert(format!("old-{index}"), Value::from(target.as_str()));
    }
    write_file(
        &h.base.portable_file(),
        &json!({
            "providers": [intent(&with(&provider(), json!({ "id": source_id })))],
            "providerIdAliases": Value::Object(aliases),
            "mcpServers": [],
            "skills": [],
        }),
    );

    let listed = only(h.store.list_providers().unwrap());
    let saved = read_json(&h.base.portable_file());
    let saved_aliases = saved.get("providerIdAliases").unwrap();
    assert_eq!(listed.get("id"), Some(&json!(format!("custom:{source_id}"))));
    assert!(aiden_config::guards::is_provider_alias_map(saved_aliases));
    assert_eq!(saved_aliases.get("old-0"), listed.get("id"));
    assert_eq!(saved_aliases.get(source_id), listed.get("id"));
}

/// ts: provider migration never publishes beyond the maximum alias count
#[test]
fn provider_migration_never_publishes_beyond_the_maximum_alias_count() {
    let h = harness(Some(migrated_local()));
    let source_id = "legacy-at-capacity";
    let mut aliases = Object::new();
    for index in 0..4_096 {
        aliases.insert(format!("old-{index}"), Value::from(format!("custom:historical-{index}").as_str()));
    }
    let raw = aiden_json::to_string(&json!({
        "providers": [intent(&with(&provider(), json!({ "id": source_id })))],
        "providerIdAliases": Value::Object(aliases),
        "mcpServers": [],
        "skills": [],
    }));
    fs::create_dir_all(h.base.portable_root()).unwrap();
    fs::write(h.base.portable_file(), &raw).unwrap();

    let listed = only(h.store.list_providers().unwrap());
    assert_eq!(listed.get("id"), Some(&json!(source_id)));
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), raw);
}

/// ts: alias chains resolve fully and re-home oldest cache and secret data
#[test]
fn alias_chains_resolve_fully_and_re_home_oldest_cache_and_secret_data() {
    let h = harness(Some(migrated_local()));
    let target = with(&provider(), json!({ "id": "custom:target" }));
    write_file(
        &h.base.portable_file(),
        &json!({
            "providers": [intent(&target)],
            "providerIdAliases": { "ancient": "legacy", "legacy": "custom:target" },
            "mcpServers": [],
            "skills": [],
        }),
    );
    write_file(
        &h.base.cache_file(),
        &json!({ "byProvider": { "ancient": {
            "models": ["oldest-model"],
            "modelMetadata": { "oldest-model": { "source": "provider" } },
        } } }),
    );
    let secrets = Arc::new(FakeSecrets::with_keys(json!({ "ancient": "oldest-key" })));
    let store = ConfigStore::new(h.base.stores(), secrets.clone());

    let listed = only(store.list_providers().unwrap());

    assert_eq!(store.resolve_provider_id(Some("ancient")).unwrap().as_deref(), Some("custom:target"));
    assert_eq!(listed.get("legacyIds"), Some(&json!(["ancient", "legacy"])));
    assert_eq!(listed.get("models"), Some(&json!(["oldest-model"])));
    assert_eq!(listed.get("hasKey"), Some(&json!(true)));
    assert_eq!(secrets.get("ancient"), None);
    assert_eq!(secrets.get("custom:target"), Some(json!("oldest-key")));
    assert_eq!(cache_entry(&h, "ancient"), None);
    assert_eq!(
        cache_entry(&h, "custom:target"),
        Some(json!({ "models": ["oldest-model"], "modelMetadata": { "oldest-model": { "source": "provider" } } }))
    );
}

/// ts: provider normalization keeps the nearest alias cache and resolves remembered chains
#[test]
fn provider_normalization_keeps_the_nearest_alias_cache_and_resolves_remembered_chains() {
    let near_provider = with(&provider(), json!({ "id": "near", "models": ["embedded"] }));
    let h = harness(Some(json!({
        "providers": [near_provider],
        "providerIdAliases": { "ancient": "near" },
        "settings": { "lastProviderId": "ancient" },
        "workspaces": [],
        "seeded": true,
    })));
    write_file(
        &h.base.cache_file(),
        &json!({ "byProvider": {
            "near": { "models": ["fresh-near"] },
            "ancient": { "models": ["stale-ancestor"] },
        } }),
    );

    let listed = only(h.store.list_providers().unwrap());
    let id = listed.get("id").and_then(Value::as_str).unwrap().to_owned();

    assert_eq!(id, "custom:near");
    assert_eq!(listed.get("models"), Some(&json!(["fresh-near"])));
    assert_eq!(h.store.get_settings().unwrap().get("lastProviderId"), Some(&json!("custom:near")));
    assert_eq!(
        cache_entry(&h, &id),
        Some(json!({ "models": ["fresh-near"], "modelMetadata": provider().get("modelMetadata").cloned().unwrap() }))
    );
    assert_eq!(cache_entry(&h, "near"), None);
    assert_eq!(cache_entry(&h, "ancient"), None);
}

/// ts: prototype-sensitive provider IDs retain their local model cache
#[test]
fn prototype_sensitive_provider_ids_retain_their_local_model_cache() {
    let h = harness(Some(migrated_local()));
    write_file(
        &h.base.portable_file(),
        &json!({
            "providers": [intent(&with(&provider(), json!({ "id": "__proto__" })))],
            "providerIdAliases": {},
            "mcpServers": [],
            "skills": [],
        }),
    );
    write_file(&h.base.cache_file(), &json!({ "byProvider": { "__proto__": { "models": ["prototype-model"] } } }));

    let listed = only(h.store.list_providers().unwrap());

    assert_eq!(listed.get("id"), Some(&json!("custom:__proto__")));
    assert_eq!(listed.get("legacyIds"), Some(&json!(["__proto__"])));
    assert_eq!(listed.get("models"), Some(&json!(["prototype-model"])));
    assert_eq!(listed.get("hasKey"), Some(&json!(false)));
    assert_eq!(h.secrets.get("custom:__proto__"), None);
    assert_eq!(cache_entry(&h, "custom:__proto__"), Some(json!({ "models": ["prototype-model"] })));
}

// ── Wave B review: future fields and hand-edited file safety ───────────────────────────────

fn expect_error(result: Result<Value, aiden_settings_service::ConfigStoreError>, needle: &str) {
    let error = result.unwrap_err().to_string();
    assert!(error.contains(needle), "expected {needle:?} in {error:?}");
}

fn invalid_copies(h: &Harness) -> Vec<String> {
    fs::read_dir(h.base.portable_root())
        .unwrap()
        .filter_map(|entry| entry.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .filter(|name| name.contains(".invalid-"))
        .collect()
}

/// ts: future nested settings versions survive unrelated writes
#[test]
fn future_nested_settings_versions_survive_unrelated_writes() {
    let h = harness(Some(migrated_local()));
    let appearance = json!({ "version": 2, "mode": "future", "futurePalette": { "accent": "#abcdef" } });
    let keybindings = json!({ "version": 2, "commands": { "future.command": { "binding": "Command+Shift+Y" } } });
    let assistant = json!({ "enabled": true, "futureMode": "ambient" });
    let google = json!({ "future-google": "ultra" });
    let codex = json!({ "future-codex": "ultra" });
    let anthropic = json!({ "future-anthropic": "ultra" });
    let provider_thinking = json!({ "future-provider": { "future-model": "ultra" } });
    write_file(
        &settings_file(&h),
        &json!({ "settings": {
            "appearance": appearance.clone(),
            "keybindings": keybindings.clone(),
            "assistant": assistant,
            "voiceProvider": "future-voice",
            "chatTitleProviderId": "future-title-policy",
            "scheduledDefaultMode": "future-mode",
            "scheduledDefaultPermission": "future-permission",
            "googleThinkingByModel": google.clone(),
            "codexThinkingByModel": codex.clone(),
            "anthropicThinkingByModel": anthropic.clone(),
            "providerThinkingByModel": provider_thinking.clone(),
        } }),
    );

    h.store.set_settings(&json!({ "exaEnabled": true })).unwrap();

    let saved = read_json(&settings_file(&h)).get("settings").cloned().unwrap();
    assert_eq!(saved.get("appearance"), Some(&appearance));
    assert_eq!(saved.get("keybindings"), Some(&keybindings));
    assert_eq!(field(&saved, &["assistant", "futureMode"]), Some(&json!("ambient")));
    assert_eq!(saved.get("googleThinkingByModel"), Some(&google));
    assert_eq!(saved.get("codexThinkingByModel"), Some(&codex));
    assert_eq!(saved.get("anthropicThinkingByModel"), Some(&anthropic));
    assert_eq!(saved.get("providerThinkingByModel"), Some(&provider_thinking));
    assert_eq!(saved.get("voiceProvider"), Some(&json!("future-voice")));
    assert_eq!(saved.get("chatTitleProviderId"), Some(&json!("future-title-policy")));
    assert_eq!(saved.get("scheduledDefaultMode"), Some(&json!("future-mode")));
    assert_eq!(saved.get("scheduledDefaultPermission"), Some(&json!("future-permission")));
    assert_eq!(saved.get("exaEnabled"), Some(&json!(true)));

    let runtime = settings_of(&h);
    assert_eq!(field(&runtime, &["assistant", "futureMode"]), None);
    for key in [
        "googleThinkingByModel",
        "codexThinkingByModel",
        "anthropicThinkingByModel",
        "providerThinkingByModel",
        "voiceProvider",
        "chatTitleProviderId",
        "scheduledDefaultMode",
        "scheduledDefaultPermission",
    ] {
        assert_eq!(runtime.get(key), None, "{key}");
    }

    h.store.set_settings(&json!({ "assistant": assistant_config() })).unwrap();
    h.store.set_google_thinking_level("known-google", "high").unwrap();
    h.store.set_codex_thinking_level("known-codex", "xhigh").unwrap();
    h.store.set_anthropic_thinking_level("known-anthropic", "max").unwrap();
    h.store.set_provider_thinking_level("opencode-go", "ox-alpha-free", "high").unwrap();

    let edited = read_json(&settings_file(&h)).get("settings").cloned().unwrap();
    assert_eq!(field(&edited, &["assistant", "futureMode"]), Some(&json!("ambient")));
    assert_eq!(field(&edited, &["googleThinkingByModel", "future-google"]), Some(&json!("ultra")));
    assert_eq!(field(&edited, &["codexThinkingByModel", "future-codex"]), Some(&json!("ultra")));
    assert_eq!(field(&edited, &["anthropicThinkingByModel", "future-anthropic"]), Some(&json!("ultra")));
    assert_eq!(
        field(&edited, &["providerThinkingByModel", "future-provider"]),
        Some(&json!({ "future-model": "ultra" }))
    );
    let edited_runtime = settings_of(&h);
    assert_eq!(field(&edited_runtime, &["googleThinkingByModel", "known-google"]), Some(&json!("high")));
    assert_eq!(field(&edited_runtime, &["codexThinkingByModel", "known-codex"]), Some(&json!("xhigh")));
    assert_eq!(field(&edited_runtime, &["anthropicThinkingByModel", "known-anthropic"]), Some(&json!("max")));
    assert_eq!(
        field(&edited_runtime, &["providerThinkingByModel", "opencode-go", "ox-alpha-free"]),
        Some(&json!("high"))
    );
}

/// ts: editing MCP servers and skills preserves unknown future fields
#[test]
fn editing_mcp_servers_and_skills_preserves_unknown_future_fields() {
    let h = harness(Some(migrated_local()));
    write_file(
        &h.base.portable_file(),
        &json!({
            "providers": [],
            "providerIdAliases": {},
            "mcpServers": [{
                "id": "future-server", "name": "Old", "transport": "stdio", "command": "old", "enabled": true,
                "futurePolicy": { "mode": "strict" },
            }],
            "skills": [{
                "id": "future-skill", "name": "Old", "description": "", "instructions": "", "enabled": true,
                "futureMetadata": { "owner": "newer-aiden" },
            }],
        }),
    );

    h.store
        .save_mcp_server(
            &json!({ "id": "future-server", "name": "New", "transport": "stdio", "command": "new", "enabled": true }),
        )
        .unwrap();
    h.store
        .save_skill(&json!({ "id": "future-skill", "name": "New", "description": "", "instructions": "updated", "enabled": true }))
        .unwrap();

    let portable = read_json(&h.base.portable_file());
    assert_eq!(
        field(&portable, &["mcpServers"])
            .and_then(Value::as_array)
            .and_then(|l| l.first())
            .and_then(|s| s.get("futurePolicy")),
        Some(&json!({ "mode": "strict" }))
    );
    assert_eq!(
        field(&portable, &["skills"])
            .and_then(Value::as_array)
            .and_then(|l| l.first())
            .and_then(|s| s.get("futureMetadata")),
        Some(&json!({ "owner": "newer-aiden" }))
    );
}

/// ts: prototype-sensitive model IDs survive all thinking-preference reads and writes
#[test]
fn prototype_sensitive_model_ids_survive_all_thinking_preference_reads_and_writes() {
    let h = harness(Some(migrated_local()));
    write_file(
        &settings_file(&h),
        &json!({ "settings": {
            "googleThinkingByModel": { "__proto__": "high" },
            "codexThinkingByModel": { "__proto__": "xhigh" },
            "anthropicThinkingByModel": { "__proto__": "max" },
        } }),
    );

    let loaded = settings_of(&h);
    assert_eq!(field(&loaded, &["googleThinkingByModel", "__proto__"]), Some(&json!("high")));
    assert_eq!(field(&loaded, &["codexThinkingByModel", "__proto__"]), Some(&json!("xhigh")));
    assert_eq!(field(&loaded, &["anthropicThinkingByModel", "__proto__"]), Some(&json!("max")));

    h.store.set_google_thinking_level("__proto__", "low").unwrap();
    h.store.set_codex_thinking_level("__proto__", "medium").unwrap();
    h.store.set_anthropic_thinking_level("__proto__", "off").unwrap();

    let saved = settings_of(&h);
    assert_eq!(field(&saved, &["googleThinkingByModel", "__proto__"]), Some(&json!("low")));
    assert_eq!(field(&saved, &["codexThinkingByModel", "__proto__"]), Some(&json!("medium")));
    assert_eq!(field(&saved, &["anthropicThinkingByModel", "__proto__"]), Some(&json!("off")));
}

/// ts: launching the app does not destroy a portable file with a JSON typo
#[test]
fn launching_the_app_does_not_destroy_a_portable_file_with_a_json_typo() {
    let h = harness(None);
    fs::create_dir_all(h.base.portable_root()).unwrap();
    let hand_written = "{\n  \"providers\": [{ \"id\": \"custom:mine\" }],  <-- typo\n}";
    fs::write(h.base.portable_file(), hand_written).unwrap();

    h.store.list_skills().unwrap();

    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), hand_written);
    assert!(!h.store.portable_config_safe_for_credential_reconciliation(false).unwrap());
}

/// ts: an already-migrated corrupt portable file cannot be overwritten by a UI write
#[test]
fn an_already_migrated_corrupt_portable_file_cannot_be_overwritten_by_a_ui_write() {
    let h = harness(Some(migrated_local()));
    fs::create_dir_all(h.base.portable_root()).unwrap();
    let broken = r#"{ "providers": [broken] }"#;
    fs::write(h.base.portable_file(), broken).unwrap();

    assert_eq!(h.store.list_skills().unwrap(), Vec::<Value>::new());
    expect_error(h.store.save_skill(&skill("blocked")), "Config migration is deferred");
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), broken);
}

/// ts: a JSON typo introduced after startup stays write-protected after reload
#[test]
fn a_json_typo_introduced_after_startup_stays_write_protected_after_reload() {
    let h = harness(None);
    h.store.list_skills().unwrap();
    let broken = r#"{ "providers": [broken after startup] }"#;
    fs::write(h.base.portable_file(), broken).unwrap();
    h.store.stores().portable.reload().unwrap();

    assert_eq!(h.store.list_skills().unwrap(), Vec::<Value>::new());
    expect_error(h.store.save_skill(&skill("blocked")), "Portable config contains invalid JSON");
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), broken);
}

/// ts: a JSON typo introduced after startup is blocked without an explicit reload
#[test]
fn a_json_typo_introduced_after_startup_is_blocked_without_an_explicit_reload() {
    let h = harness(None);
    h.store.list_skills().unwrap();
    let broken = r#"{ "providers": [broken while focused] }"#;
    fs::write(h.base.portable_file(), broken).unwrap();

    expect_error(h.store.save_skill(&skill("blocked")), "does not parse");
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), broken);
}

/// ts: a write after a JSON typo is blocked without touching the source
#[test]
fn a_write_after_a_json_typo_is_blocked_without_touching_the_source() {
    let h = harness(None);
    fs::create_dir_all(h.base.portable_root()).unwrap();
    let hand_written = r#"{ "providers": [broken] }"#;
    fs::write(h.base.portable_file(), hand_written).unwrap();

    expect_error(h.store.save_skill(&skill("s1")), "Config migration is deferred");

    assert_eq!(invalid_copies(&h), Vec::<String>::new(), "no replacement means no rescue copy is needed");
    assert_eq!(fs::read_to_string(h.base.portable_file()).unwrap(), hand_written);
}

/// ts: a healthy file is never shadowed by a rescue copy
#[test]
fn a_healthy_file_is_never_shadowed_by_a_rescue_copy() {
    let h = harness(None);
    h.store.save_skill(&skill("s1")).unwrap();
    h.store
        .save_skill(&json!({ "id": "s2", "name": "T", "description": "d", "instructions": "i", "enabled": true }))
        .unwrap();

    assert_eq!(invalid_copies(&h), Vec::<String>::new());
}

// ── Wave B review: deferred secret migration, app controls, compaction snapshot ────────────

type Reports = Arc<Mutex<Vec<(String, String)>>>;

fn reporting_store(h: &Harness, secrets: Arc<dyn SecretsPort>) -> (ConfigStore, Reports) {
    let reports: Reports = Arc::default();
    let sink = reports.clone();
    let store = ConfigStore::new(h.base.stores(), secrets).with_deferred_error_reporter(Arc::new(
        move |area: &str, error: &str| sink.lock().unwrap().push((area.to_owned(), error.to_owned())),
    ));
    (store, reports)
}

fn areas(reports: &Reports) -> Vec<String> {
    reports.lock().unwrap().iter().map(|(area, _)| area.clone()).collect()
}

/// A key store whose first `migrateKeys` throws, as a locked keychain does.
#[derive(Default)]
struct FlakySecrets {
    calls: AtomicUsize,
}

impl SecretsPort for FlakySecrets {
    fn has_key(&self, _provider_id: &str) -> bool {
        false
    }
    fn get_provider_key(&self, _provider_id: &str, _binding: &str) -> Option<String> {
        None
    }
    fn delete_provider_key_with_quarantine(&self, _provider_id: &str) {}
    fn migrate_keys(&self, _migrate: &mut dyn FnMut(&mut Object) -> bool) -> Result<(), String> {
        if self.calls.fetch_add(1, Ordering::SeqCst) == 0 {
            return Err("keychain locked".into());
        }
        Ok(())
    }
    fn migrate_provider_keys_with_bindings(&self, _migrations: &[KeyMigration]) -> Result<bool, String> {
        Ok(true)
    }
}

/// ts: a failed secret migration never blocks startup reads and retries later
#[test]
fn a_failed_secret_migration_never_blocks_startup_reads_and_retries_later() {
    let h = harness(None);
    let flaky = Arc::new(FlakySecrets::default());
    let (store, reports) = reporting_store(&h, flaky.clone());

    assert_eq!(store.list_skills().unwrap(), Vec::<Value>::new(), "malformed secrets cannot abort config startup");
    assert_eq!(flaky.calls.load(Ordering::SeqCst), 1);
    let first = reports.lock().unwrap().first().cloned().unwrap();
    assert_eq!(first.0, "provider-secret-migration");
    assert!(first.1.contains("keychain locked"), "{}", first.1);
    assert_eq!(store.list_skills().unwrap(), Vec::<Value>::new(), "a retry gets through");
    assert_eq!(flaky.calls.load(Ordering::SeqCst), 2);
}

/// ts: a legacy gemini key beside a current google key converges instead of re-running per read
#[test]
fn a_legacy_gemini_key_beside_a_current_google_key_converges_instead_of_re_running_per_read() {
    let h = harness(None);
    let secrets =
        Arc::new(FakeSecrets::with_keys(json!({ "gemini": "legacy-ciphertext", "google": "current-ciphertext" })));
    let (store, reports) = reporting_store(&h, secrets.clone());

    store.get_settings().unwrap();
    for _ in 0..5 {
        store.get_compaction_settings().unwrap();
    }
    for _ in 0..5 {
        store.list_providers().unwrap();
    }

    assert_eq!(secrets.get("google"), Some(json!("current-ciphertext")), "the current google key wins");
    assert_eq!(secrets.get("gemini"), None);
    assert_eq!(
        secrets.get("__aiden_internal_provider_legacy_quarantine_key_v1__:gemini"),
        Some(json!("legacy-ciphertext")),
        "the superseded key stays recoverable"
    );
    assert_eq!(secrets.migrate_calls.load(Ordering::SeqCst), 1);
    assert_eq!(areas(&reports), Vec::<String>::new());
    assert!(store.provider_legacy_credential_migration_ready());
}

/// ts: an unresolvable legacy secret is migrated and reported once per process
#[test]
fn an_unresolvable_legacy_secret_is_migrated_and_reported_once_per_process() {
    let h = harness(None);
    let future_google = json!({ "version": 2, "ciphertext": "future" });
    let secrets =
        Arc::new(FakeSecrets::with_keys(json!({ "gemini": "legacy-ciphertext", "google": future_google.clone() })));
    let (store, reports) = reporting_store(&h, secrets.clone());

    store.get_settings().unwrap();
    for _ in 0..5 {
        store.get_compaction_settings().unwrap();
    }
    for _ in 0..5 {
        store.list_providers().unwrap();
    }

    assert_eq!(secrets.get("gemini"), Some(json!("legacy-ciphertext")));
    assert_eq!(secrets.get("google"), Some(future_google));
    assert_eq!(secrets.migrate_calls.load(Ordering::SeqCst), 1);
    assert_eq!(areas(&reports), ["provider-secret-migration"]);
    assert!(!store.provider_legacy_credential_migration_ready());
}

pub(super) fn revision(settings: &Object, control: &str) -> String {
    aiden_settings_service::app_controls::app_control_revision(settings, None, control)
}

fn normalized_appearance_with(settings: &Object, patch: Value) -> Value {
    with(&aiden_theme::normalize(settings.get("appearance").unwrap_or(&Value::Null)).to_value(), patch)
}

/// ts: chat appearance mutations merge inside the settings lease and reject stale controls
#[test]
fn chat_appearance_mutations_merge_inside_the_settings_lease_and_reject_stale_controls() {
    let h = harness(None);
    h.store.set_settings(&json!({ "appControlPolicy": "safe" })).unwrap();
    let state = h.store.get_settings().unwrap();
    let operation = json!({
        "control": "appearance.mode",
        "value": "dark",
        "expectedRevision": revision(&state, "appearance.mode"),
        "operationId": "first",
    });
    h.store
        .set_settings(&json!({ "appearance": normalized_appearance_with(&state, json!({ "chatWidth": "wide" })) }))
        .unwrap();
    h.store.update_app_control(&operation, &|| true, false, None).unwrap();
    let saved = settings_of(&h);
    assert_eq!(field(&saved, &["appearance", "mode"]), Some(&json!("dark")));
    assert_eq!(field(&saved, &["appearance", "chatWidth"]), Some(&json!("wide")));
    let error =
        h.store.update_app_control(&with(&operation, json!({ "value": "light" })), &|| true, false, None).unwrap_err();
    assert!(error.to_string().contains("Settings changed"), "{error}");
}

/// ts: chat color theme and new-chat model controls save what Settings would save
#[test]
fn chat_color_theme_and_new_chat_model_controls_save_what_settings_would_save() {
    let h = harness(None);
    h.store
        .set_settings(&json!({ "appControlPolicy": "safe", "lastProviderId": "lmstudio", "lastModel": "qwen3-8b" }))
        .unwrap();
    let state = h.store.get_settings().unwrap();
    h.store
        .set_settings(&json!({ "appearance": normalized_appearance_with(&state, json!({ "mode": "dark", "chatWidth": "wide" })) }))
        .unwrap();
    let state = h.store.get_settings().unwrap();
    let theme = json!({
        "control": "appearance.theme",
        "value": "moss",
        "expectedRevision": revision(&state, "appearance.theme"),
        "operationId": "theme",
    });
    h.store.update_app_control(&theme, &|| true, false, None).unwrap();
    let saved = h.store.get_settings().unwrap();
    let moss = aiden_theme::PresetId::parse("moss").unwrap();
    let appearance = saved.get("appearance").cloned().unwrap();
    assert_eq!(
        appearance.get("light"),
        Some(&aiden_theme::preset_variant(moss, aiden_theme::Scheme::Light).to_value())
    );
    assert_eq!(appearance.get("dark"), Some(&aiden_theme::preset_variant(moss, aiden_theme::Scheme::Dark).to_value()));
    assert_eq!(
        aiden_settings_service::app_controls::app_control_value(&saved, None, "appearance.theme"),
        json!("moss")
    );
    // Other appearance choices are kept.
    assert_eq!(appearance.get("mode"), Some(&json!("dark")));
    assert_eq!(appearance.get("chatWidth"), Some(&json!("wide")));

    let state = saved;
    let model = json!({
        "control": "models.newChat",
        "value": "openai::gpt-5.5",
        "expectedRevision": revision(&state, "models.newChat"),
        "operationId": "model",
    });
    h.store.update_app_control(&model, &|| true, false, None).unwrap();
    let saved = h.store.get_settings().unwrap();
    assert_eq!(saved.get("lastProviderId"), Some(&json!("openai")));
    assert_eq!(saved.get("lastModel"), Some(&json!("gpt-5.5")));
    // The model control leaves the switches alone.
    assert_eq!(saved.get("skillsEnabled"), state.get("skillsEnabled"));
}

/// ts: chat controls cannot widen a disabled or revoked paired-host policy
#[test]
fn chat_controls_cannot_widen_a_disabled_or_revoked_paired_host_policy() {
    let h = harness(None);
    h.store.set_settings(&json!({ "appControlPolicy": "safe", "memoryEnabled": true })).unwrap();
    let operation = json!({
        "control": "memory.enabled",
        "value": false,
        "expectedRevision": revision(&h.store.get_settings().unwrap(), "memory.enabled"),
        "operationId": "first",
    });
    let error = h.store.update_app_control(&operation, &|| true, true, None).unwrap_err().to_string();
    assert!(error.contains("paired devices were disabled"), "{error}");
    let error = h.store.update_app_control(&operation, &|| false, false, None).unwrap_err().to_string().to_lowercase();
    assert!(
        ["cancel", "current", "authority", "no longer active"].iter().any(|needle| error.contains(needle)),
        "{error}"
    );
    let revoked = || -> Result<(), String> { Err("Chat access revoked".into()) };
    let error = h.store.update_app_control(&operation, &|| true, false, Some(&revoked)).unwrap_err().to_string();
    assert!(error.contains("Chat access revoked"), "{error}");
    assert_eq!(h.store.get_settings().unwrap().get("memoryEnabled"), Some(&json!(true)));
}

/// ts: compaction settings track writes and hand-edits while reusing the parsed snapshot between them
#[test]
fn compaction_settings_track_writes_and_hand_edits_while_reusing_the_parsed_snapshot_between_them() {
    use aiden_generation_core::compaction::CompactionEngine;
    let h = harness(None);
    let initial = h.store.get_compaction_settings().unwrap();
    assert_eq!(initial.compaction_engine, CompactionEngine::Llm);
    assert_eq!(initial.compaction_model_overrides, None);

    h.store
        .set_settings(&json!({ "compactionEngine": "vcc", "compactionModelOverrides": { "openai/gpt-5": { "reserveTokens": 8_000 } } }))
        .unwrap();
    let first = h.store.get_compaction_settings().unwrap();
    assert_eq!(first.compaction_engine, CompactionEngine::Vcc);
    assert_eq!(first.compaction_model_overrides, Some(json!({ "openai/gpt-5": { "reserveTokens": 8_000 } })));
    assert!(Arc::ptr_eq(&h.store.get_compaction_settings().unwrap(), &first), "unchanged settings are not re-parsed");

    // An external edit that stores an invalid override reads as absent, exactly as getSettings
    // projects it.
    let mut on_disk = read_json(&settings_file(&h));
    on_disk
        .as_object_mut()
        .and_then(|root| root.get_mut("settings"))
        .and_then(Value::as_object_mut)
        .unwrap()
        .insert("compactionModelOverrides", json!({ "openai/gpt-5": { "reserveTokens": -1 } }));
    write_file(&settings_file(&h), &on_disk);
    assert!(h.store.stores().settings.reload().unwrap());
    let edited = h.store.get_compaction_settings().unwrap();
    assert_eq!(edited.compaction_engine, CompactionEngine::Vcc);
    assert_eq!(edited.compaction_model_overrides, None);
    assert_eq!(h.store.get_settings().unwrap().get("compactionModelOverrides"), None);
}

/// ts: Gemini usage scope repairs divergent imported Google policy state
#[test]
fn gemini_usage_scope_repairs_divergent_imported_google_policy_state() {
    let full = harness(None);
    write_file(
        &settings_file(&full),
        &json!({ "settings": {
            "geminiUsageScope": "models_and_transcription",
            "hiddenModelsByProvider": { "google": ["*", "gemini-private"] },
        } }),
    );

    assert_eq!(
        field(&settings_of(&full), &["hiddenModelsByProvider", "google"]),
        Some(&json!({ "defaultVisibility": "shown", "exceptions": ["gemini-private"] }))
    );
    full.store.set_settings(&json!({ "profileName": "Repaired" })).unwrap();
    assert_eq!(
        field(&read_json(&settings_file(&full)), &["settings", "hiddenModelsByProvider"]),
        Some(&json!({ "google": { "defaultVisibility": "shown", "exceptions": ["gemini-private"] } }))
    );

    let transcription_only = harness(None);
    write_file(
        &settings_file(&transcription_only),
        &json!({ "settings": {
            "geminiUsageScope": "transcription_only",
            "hiddenModelsByProvider": { "google": { "defaultVisibility": "shown", "exceptions": ["gemini-private"] } },
        } }),
    );
    assert_eq!(
        field(&settings_of(&transcription_only), &["hiddenModelsByProvider", "google"]),
        Some(&json!({ "defaultVisibility": "shown", "exceptions": ["gemini-private"], "policyHidden": true }))
    );
}

/// ts: Gemini voice setup atomically selects voice and gates every Google chat model
#[test]
fn gemini_voice_setup_atomically_selects_voice_and_gates_every_google_chat_model() {
    let h = harness(None);
    h.store.set_model_visibility("google", "gemini-private", true).unwrap();
    h.store.set_model_visibility("anthropic", "claude-private", true).unwrap();

    let voice_only = h.store.set_gemini_voice_setup("transcription_only", "gemini-3.5-transcribe-live").unwrap();
    assert_eq!(voice_only.get("voiceProvider"), Some(&json!("gemini")));
    assert_eq!(voice_only.get("voiceModel"), Some(&json!("gemini-3.5-transcribe-live")));
    assert_eq!(voice_only.get("geminiUsageScope"), Some(&json!("transcription_only")));
    assert_eq!(
        voice_only.get("hiddenModelsByProvider"),
        Some(&json!({
            "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-private"] },
            "google": {
                "defaultVisibility": "shown",
                "exceptions": ["gemini-private"],
                "policyHidden": true,
            },
        }))
    );

    h.store.set_model_visibility("google", "future-gemini", false).unwrap();
    h.store.show_all_provider_models("google").unwrap();
    assert_eq!(
        field(&settings_of(&h), &["hiddenModelsByProvider", "google"]),
        Some(&json!({
            "defaultVisibility": "shown",
            "exceptions": ["gemini-private"],
            "policyHidden": true,
        }))
    );

    let full = h.store.set_gemini_voice_setup("models_and_transcription", "gemini-3.5-transcribe").unwrap();
    assert_eq!(full.get("geminiUsageScope"), Some(&json!("models_and_transcription")));
    assert_eq!(
        full.get("hiddenModelsByProvider"),
        Some(&json!({
            "anthropic": { "defaultVisibility": "shown", "exceptions": ["claude-private"] },
            "google": { "defaultVisibility": "shown", "exceptions": ["gemini-private"] },
        }))
    );
}

/// ts: Gemini usage scope gates Google models without changing local or OpenAI voice
#[test]
fn gemini_usage_scope_gates_google_models_without_changing_local_or_openai_voice() {
    let h = harness(None);

    h.store
        .set_settings(&json!({
            "voiceProvider": "local",
            "voiceModel": "local-voice-selection",
        }))
        .unwrap();
    let local = h.store.set_gemini_usage_scope("transcription_only").unwrap();
    assert_eq!(local.get("voiceProvider"), Some(&json!("local")));
    assert_eq!(local.get("voiceModel"), Some(&json!("local-voice-selection")));
    assert_eq!(local.get("geminiUsageScope"), Some(&json!("transcription_only")));
    assert_eq!(
        field(&Value::Object(local), &["hiddenModelsByProvider", "google"]),
        Some(&json!({
            "defaultVisibility": "shown",
            "exceptions": [],
            "policyHidden": true,
        }))
    );

    h.store
        .set_settings(&json!({
            "voiceProvider": "openai",
            "voiceModel": "gpt-4o-mini-transcribe",
        }))
        .unwrap();
    let openai = h.store.set_gemini_usage_scope("models_and_transcription").unwrap();
    assert_eq!(openai.get("voiceProvider"), Some(&json!("openai")));
    assert_eq!(openai.get("voiceModel"), Some(&json!("gpt-4o-mini-transcribe")));
    assert_eq!(openai.get("geminiUsageScope"), Some(&json!("models_and_transcription")));
    assert_eq!(field(&Value::Object(openai), &["hiddenModelsByProvider", "google"]), None);
}

/// ts: hand-edited dictation preferences reach consumers only in supported shapes
#[test]
fn hand_edited_dictation_preferences_reach_consumers_only_in_supported_shapes() {
    let h = harness(None);
    h.store.set_settings(&json!({ "exaEnabled": true })).unwrap();
    let mut file = read_json(&settings_file(&h));
    let settings =
        file.as_object_mut().and_then(|root| root.get_mut("settings")).and_then(Value::as_object_mut).unwrap();
    for (k, v) in [
        ("dictationActivationMode", json!("double-tap")),
        ("dictationLinuxPasteMethod", json!("middle-click")),
        ("dictationHistoryRetention", json!("forever")),
        ("dictationHistoryAudio", json!(7)),
        ("localVoiceIdleUnloadMinutes", json!(-5)),
        ("voiceLanguage", json!("klingon!")),
        ("voiceTranslateToEnglish", json!("yes")),
        ("voiceTrimSilence", json!(0)),
        ("localVoicePreload", json!("yes")),
        (
            "dictationDictionary",
            json!([
                { "from": "  aiden  ", "to": "Aiden" },
                { "from": 42, "to": "nope" },
                { "from": "AIDEN", "to": "duplicate" },
                { "from": "pie", "to": "Pi" },
            ]),
        ),
        ("dictationVocabulary", json!(["  Kubernetes ", 7, "kubernetes", "x".repeat(49), "Aiden"])),
    ] {
        settings.insert(k, v);
    }
    write_file(&settings_file(&h), &file);

    let restarted = ConfigStore::new(h.base.stores(), Arc::new(FakeSecrets::default()));
    let runtime = restarted.get_settings().unwrap();
    assert_eq!(runtime.get("dictationActivationMode"), None);
    assert_eq!(runtime.get("dictationLinuxPasteMethod"), None);
    assert_eq!(runtime.get("dictationHistoryRetention"), None);
    assert_eq!(runtime.get("dictationHistoryAudio"), None);
    assert_eq!(runtime.get("localVoiceIdleUnloadMinutes"), None);
    assert_eq!(runtime.get("voiceLanguage"), None);
    assert_eq!(runtime.get("voiceTranslateToEnglish"), None);
    assert_eq!(runtime.get("voiceTrimSilence"), None);
    assert_eq!(runtime.get("localVoicePreload"), None);
    assert_eq!(
        runtime.get("dictationDictionary"),
        Some(&json!([
            { "from": "aiden", "to": "Aiden" },
            { "from": "pie", "to": "Pi" },
        ]))
    );
    assert_eq!(runtime.get("dictationVocabulary"), Some(&json!(["Kubernetes", "Aiden"])));
}

/// ts: saved voice language and decode preferences survive a restart
#[test]
fn saved_voice_language_and_decode_preferences_survive_a_restart() {
    let h = harness(None);
    h.store
        .set_settings(&json!({
            "voiceLanguage": "de",
            "voiceTranslateToEnglish": true,
            "voiceTrimSilence": false,
            "localVoicePreload": false,
            "dictationLinuxPasteMethod": "type",
        }))
        .unwrap();
    let restarted = ConfigStore::new(h.base.stores(), Arc::new(FakeSecrets::default()));
    let runtime = restarted.get_settings().unwrap();
    assert_eq!(runtime.get("voiceLanguage"), Some(&json!("de")));
    assert_eq!(runtime.get("voiceTranslateToEnglish"), Some(&json!(true)));
    assert_eq!(runtime.get("voiceTrimSilence"), Some(&json!(false)));
    assert_eq!(runtime.get("localVoicePreload"), Some(&json!(false)));
    assert_eq!(runtime.get("dictationLinuxPasteMethod"), Some(&json!("type")));
}

/// ts: clearing the voice provider returns to Automatic after a restart
#[test]
fn clearing_the_voice_provider_returns_to_automatic_after_a_restart() {
    let h = harness(None);
    h.store.set_settings(&json!({ "voiceProvider": "openai" })).unwrap();
    h.store.set_settings(&json!({ "voiceProvider": null })).unwrap();
    let restarted = ConfigStore::new(h.base.stores(), Arc::new(FakeSecrets::default()));
    assert_eq!(restarted.get_settings().unwrap().get("voiceProvider"), None);
}
