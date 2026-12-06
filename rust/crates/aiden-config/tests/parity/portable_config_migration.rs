//! port-of: main/services/portable-config-core.test.ts

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use aiden_config::Migration;
use aiden_config::guards::{Guard, mcp_server_guard};
use aiden_config::portable::is_portable_provider;
use aiden_json::{Object, Value, json};
use aiden_providers::portable_provider::{compose_stored_provider, split_stored_provider};

use crate::support::Base;

fn read_json(path: &Path) -> Value {
    aiden_json::parse(&fs::read_to_string(path).unwrap()).unwrap()
}

fn read_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap()
}

fn missing(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err()
}

fn provider() -> Value {
    json!({
        "id": "custom-lmstudio",
        "kind": "openai",
        "label": "LM Studio",
        "baseUrl": "http://localhost:1234/v1",
        "models": ["qwen3-8b", "llama-3.1-8b"],
        "modelMetadata": { "qwen3-8b": { "source": "lmstudio", "contextLength": 32768 } },
        "needsKey": false,
        "deployment": "local",
        "defaultModel": "qwen3-8b",
    })
}

fn workspace() -> Value {
    json!({
        "id": "default",
        "name": "Workspace",
        "permission": "ask",
        "folderPath": "/Users/someone/projects/thing",
        "createdAt": 1,
        "updatedAt": 2,
    })
}

/// A pre-split `userData/config.json` with something in every field.
fn legacy_config() -> Value {
    json!({
        "providers": [provider()],
        "providerIdAliases": { "old-id": "custom-lmstudio" },
        "settings": { "appearance": "dark", "lastProviderId": "custom-lmstudio" },
        "seeded": true,
        "mcpServers": [{ "id": "fs", "name": "Filesystem", "transport": "stdio", "command": "mcp-fs", "enabled": true }],
        "skills": [{ "id": "s1", "name": "Summarize", "description": "d", "instructions": "i", "enabled": true }],
        "workspaces": [workspace()],
    })
}

fn write_legacy(base: &Base) {
    fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy_config())).unwrap();
}

fn provider_intent() -> Value {
    Value::Object(split_stored_provider(provider().as_object().unwrap()).intent)
}

fn provider_cache() -> Value {
    Value::Object(split_stored_provider(provider().as_object().unwrap()).cache)
}

fn by_provider(store: &aiden_config::PortableConfigStores, id: &str) -> Option<Value> {
    store.model_cache.load().unwrap().get("byProvider").and_then(Value::as_object).and_then(|m| m.get(id)).cloned()
}

// ── Provider intent / cache split ─────────────────────────────────────────────

/// ts: splitStoredProvider separates portable intent from regenerable cache
#[test]
fn split_stored_provider_separates_portable_intent_from_regenerable_cache() {
    let provider = provider();
    let provider = provider.as_object().unwrap();
    let split = split_stored_provider(provider);
    assert!(!split.intent.contains_key("models"));
    assert!(!split.intent.contains_key("modelMetadata"));
    assert_eq!(split.intent.get("baseUrl"), provider.get("baseUrl"));
    assert_eq!(split.cache.get("models"), provider.get("models"));
    assert_eq!(split.cache.get("modelMetadata"), provider.get("modelMetadata"));
}

/// ts: splitStoredProvider carries only the cache keys the caller supplied
#[test]
fn split_stored_provider_carries_only_the_cache_keys_the_caller_supplied() {
    let mut without = provider().as_object().unwrap().clone();
    without.remove("models");
    without.remove("modelMetadata");
    let split = split_stored_provider(&without);
    assert!(!split.cache.contains_key("models"));
    assert!(!split.cache.contains_key("modelMetadata"));
}

/// ts: composeStoredProvider round-trips a provider through the split
#[test]
fn compose_stored_provider_round_trips_a_provider_through_the_split() {
    let provider = provider();
    let split = split_stored_provider(provider.as_object().unwrap());
    let composed = compose_stored_provider(&split.intent, Some(&split.cache));
    assert_eq!(Value::Object(composed), provider);
}

/// ts: composeStoredProvider yields an empty model list when nothing is cached
#[test]
fn compose_stored_provider_yields_an_empty_model_list_when_nothing_is_cached() {
    let split = split_stored_provider(provider().as_object().unwrap());
    let composed = compose_stored_provider(&split.intent, None);
    assert_eq!(composed.get("models"), Some(&json!([])));
    assert!(!composed.contains_key("modelMetadata"));
}

/// ts: composeStoredProvider ignores cache fields smuggled into portable intent
#[test]
fn compose_stored_provider_ignores_cache_fields_smuggled_into_portable_intent() {
    let mut malformed = split_stored_provider(provider().as_object().unwrap()).intent;
    malformed.insert("models", json!(["portable-model"]));
    malformed.insert(
        "modelMetadata",
        json!({ "portable-model": { "source": "provider", "thinkingLevels": { "length": 1 } } }),
    );
    let composed = compose_stored_provider(&malformed, None);
    assert_eq!(composed.get("models"), Some(&json!([])));
    assert_eq!(composed.get("modelMetadata"), None);
}

/// ts: credential-bearing config IDs share the journal length bound
#[test]
fn credential_bearing_config_ids_share_the_journal_length_bound() {
    let intent = split_stored_provider(provider().as_object().unwrap()).intent;
    let mut too_long = intent;
    too_long.insert("id", "p".repeat(257).into());
    assert!(!is_portable_provider(&Value::Object(too_long)));
    let mcp = json!({
        "id": "m".repeat(257),
        "name": "Too long",
        "transport": "http",
        "url": "https://mcp.example",
        "enabled": true,
    });
    assert_eq!(mcp_server_guard(&mcp), Guard::Invalid);
}

// ── Migration ────────────────────────────────────────────────────────────────

/// ts: migration writes the portable fields to the portable root
#[test]
fn migration_writes_the_portable_fields_to_the_portable_root() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    base.stores().ensure_migrated();

    let portable = read_json(&base.portable_file());
    assert_eq!(portable.get("providerIdAliases"), Some(&json!({ "old-id": "custom-lmstudio" })));
    assert_eq!(portable.get("mcpServers").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(portable.get("skills").unwrap().as_array().unwrap().len(), 1);
    assert_eq!(portable.get("providers"), Some(&json!([provider_intent()])));
}

/// ts: partial portable migration imports legacy providers without replacing portable fields
#[test]
fn partial_portable_migration_imports_legacy_providers_without_replacing_portable_fields() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let hand = json!({
        "mcpServers": [{ "id": "mine", "name": "Mine", "transport": "stdio", "command": "mine", "enabled": true }],
        "skills": [],
    });
    fs::write(base.portable_file(), aiden_json::to_string_pretty(&hand)).unwrap();
    write_legacy(&base);

    let stores = base.stores();
    stores.ensure_migrated();

    let portable = read_json(&base.portable_file());
    assert_eq!(portable.get("providers"), Some(&json!([provider_intent()])));
    assert_eq!(portable.get("mcpServers"), hand.get("mcpServers"));
    assert_eq!(by_provider(&stores, "custom-lmstudio"), Some(provider_cache()));
}

/// ts: partial portable migration repairs each missing field and restores matching cache
#[test]
fn partial_portable_migration_repairs_each_missing_field_and_restores_matching_cache() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let intent = provider_intent();
    fs::write(base.portable_file(), aiden_json::to_string_pretty(&json!({ "providers": [intent] }))).unwrap();
    write_legacy(&base);

    let stores = base.stores();
    stores.ensure_migrated();

    let portable = read_json(&base.portable_file());
    assert_eq!(portable.get("providers"), Some(&json!([provider_intent()])));
    assert_eq!(portable.get("providerIdAliases"), Some(&json!({ "old-id": "custom-lmstudio" })));
    assert_eq!(portable.get("mcpServers"), legacy_config().get("mcpServers"));
    assert_eq!(portable.get("skills"), legacy_config().get("skills"));
    assert_eq!(by_provider(&stores, "custom-lmstudio"), Some(provider_cache()));
}

/// ts: complete portable migration restores a missing matching cache before retiring legacy data
#[test]
fn complete_portable_migration_restores_a_missing_matching_cache_before_retiring_legacy_data() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let full = json!({
        "providers": [provider_intent()],
        "providerIdAliases": {},
        "mcpServers": [],
        "skills": [],
    });
    fs::write(base.portable_file(), aiden_json::to_string_pretty(&full)).unwrap();
    write_legacy(&base);

    let stores = base.stores();
    stores.ensure_migrated();

    assert_eq!(by_provider(&stores, "custom-lmstudio"), Some(provider_cache()));
    assert!(!missing(&base.user_data().join("config.json.pre-aiden-dir")));
}

/// ts: migration never attaches a legacy cache to a same-id provider at another endpoint
#[test]
fn migration_never_attaches_a_legacy_cache_to_a_same_id_provider_at_another_endpoint() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let mut copied = split_stored_provider(provider().as_object().unwrap()).intent;
    copied.insert("baseUrl", "http://different-host:1234/v1".into());
    let full = json!({
        "providers": [copied],
        "providerIdAliases": {},
        "mcpServers": [],
        "skills": [],
    });
    fs::write(base.portable_file(), aiden_json::to_string_pretty(&full)).unwrap();
    write_legacy(&base);
    let stores = base.stores();

    stores.ensure_migrated();

    assert_eq!(stores.model_cache.load().unwrap().get("byProvider"), Some(&json!({})));
}

/// ts: first-upgrade migration regenerates a malformed model-cache root
#[test]
fn first_upgrade_migration_regenerates_a_malformed_model_cache_root() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    fs::write(base.user_data().join("provider-model-cache.json"), "null").unwrap();
    let stores = base.stores();

    stores.ensure_migrated();

    assert_eq!(by_provider(&stores, "custom-lmstudio"), Some(provider_cache()));
}

/// ts: first-upgrade migration replaces an empty normalized cache entry from legacy data
#[test]
fn first_upgrade_migration_replaces_an_empty_normalized_cache_entry_from_legacy_data() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    fs::write(
        base.user_data().join("provider-model-cache.json"),
        aiden_json::to_string(&json!({ "byProvider": { "custom-lmstudio": { "models": "bad" } } })),
    )
    .unwrap();
    let stores = base.stores();

    stores.ensure_migrated();

    assert_eq!(by_provider(&stores, "custom-lmstudio"), Some(provider_cache()));
}

/// ts: malformed portable roots are preserved and defer retiring valid legacy data
#[test]
fn malformed_portable_roots_are_preserved_and_defer_retiring_valid_legacy_data() {
    for malformed in [json!(null), json!([])] {
        let base = Base::new("aiden-portable-");
        fs::create_dir_all(base.portable_root()).unwrap();
        let raw = aiden_json::to_string_pretty(&malformed);
        fs::write(base.portable_file(), &raw).unwrap();
        write_legacy(&base);

        base.stores().ensure_migrated();

        assert_eq!(read_text(&base.portable_file()), raw);
        assert!(missing(&base.user_data().join("config.json.pre-aiden-dir")));
        assert!(!read_json(&base.local_file()).as_object().unwrap().contains_key("aidenDirMigratedAt"));
    }
}

/// ts: malformed portable providers defer migration without retiring legacy data
#[test]
fn malformed_portable_providers_defer_migration_without_retiring_legacy_data() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let malformed = aiden_json::to_string_pretty(
        &json!({ "providers": [null], "providerIdAliases": {}, "mcpServers": [], "skills": [] }),
    );
    fs::write(base.portable_file(), &malformed).unwrap();
    write_legacy(&base);

    base.stores().ensure_migrated();

    assert_eq!(read_text(&base.portable_file()), malformed);
    assert!(missing(&base.user_data().join("config.json.pre-aiden-dir")));
    let local = read_json(&base.local_file());
    assert_eq!(local.get("providers"), Some(&json!([provider()])));
    assert!(!local.as_object().unwrap().contains_key("aidenDirMigratedAt"));
}

/// ts: active provider IDs cannot also redirect through the alias map
#[test]
fn active_provider_ids_cannot_also_redirect_through_the_alias_map() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let intent = provider_intent();
    let mut aliases = Object::new();
    aliases.insert("custom-lmstudio", "custom:replacement".into());
    let raw = aiden_json::to_string_pretty(&json!({
        "providers": [intent],
        "providerIdAliases": Value::Object(aliases),
        "mcpServers": [],
        "skills": [],
    }));
    fs::write(base.portable_file(), &raw).unwrap();
    write_legacy(&base);

    assert_eq!(base.stores().ensure_migrated(), Migration::Deferred);
    assert_eq!(read_text(&base.portable_file()), raw);
    assert!(missing(&base.user_data().join("config.json.pre-aiden-dir")));
    assert!(!read_json(&base.local_file()).as_object().unwrap().contains_key("aidenDirMigratedAt"));
}

/// ts: migration keeps model caches out of the hand-editable file
#[test]
fn migration_keeps_model_caches_out_of_the_hand_editable_file() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    let stores = base.stores();
    stores.ensure_migrated();

    let raw = read_text(&base.portable_file());
    assert!(!raw.contains("modelMetadata"));
    assert!(raw.contains("qwen3-8b"), "defaultModel is intent and stays portable");
    assert!(!raw.contains("llama-3.1-8b"), "discovered models are not intent");

    assert_eq!(by_provider(&stores, "custom-lmstudio"), Some(provider_cache()));
}

/// ts: migration extracts UI settings into settings.json
#[test]
fn migration_extracts_ui_settings_into_settings_json() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    base.stores().ensure_migrated();

    assert_eq!(
        read_json(&base.user_data().join("settings.json")),
        json!({ "settings": { "appearance": "dark", "lastProviderId": "custom-lmstudio" } })
    );
}

/// ts: workspaces stay machine-local because their paths only resolve here
#[test]
fn workspaces_stay_machine_local_because_their_paths_only_resolve_here() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    base.stores().ensure_migrated();

    let local = read_json(&base.local_file());
    assert_eq!(local.get("workspaces"), Some(&json!([workspace()])));
    let portable = read_text(&base.portable_file());
    assert!(!portable.contains("workspaces"));
    assert!(!portable.contains("/Users/someone/projects/thing"));
}

/// ts: the migration marker is separate from the pre-existing seeded flag
#[test]
fn the_migration_marker_is_separate_from_the_pre_existing_seeded_flag() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    base.stores().ensure_migrated();

    let local = read_json(&base.local_file());
    assert_eq!(local.get("seeded"), Some(&json!(true)), "seeded still means what it meant before");
    assert!(local.get("aidenDirMigratedAt").and_then(Value::as_f64).is_some());
}

/// ts: migration seeds a README describing the folder
#[test]
fn migration_seeds_a_readme_describing_the_folder() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    base.stores().ensure_migrated();

    let readme = read_text(&base.portable_root().join("README.md"));
    assert!(readme.contains("# ~/.aiden"));
    assert!(readme.contains("API keys and OAuth tokens"), "explains why hasKey is false elsewhere");
    assert!(readme.contains("separate from the `skills` array"), "disambiguates the two skill systems");
}

/// ts: migration never overwrites a README the user has edited
#[test]
fn migration_never_overwrites_a_readme_the_user_has_edited() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    fs::write(base.portable_root().join("README.md"), "mine").unwrap();
    write_legacy(&base);
    base.stores().ensure_migrated();

    assert_eq!(read_text(&base.portable_root().join("README.md")), "mine");
}

/// ts: migration never follows or overwrites an existing README symlink
#[test]
fn migration_never_follows_or_overwrites_an_existing_readme_symlink() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let target = base.user_data().join("readme-target.md");
    fs::write(&target, "external").unwrap();
    symlink(&target, base.portable_root().join("README.md")).unwrap();
    write_legacy(&base);

    base.stores().ensure_migrated();

    assert_eq!(read_text(&target), "external");
    assert!(fs::symlink_metadata(base.portable_root().join("README.md")).unwrap().file_type().is_symlink());
}

/// ts: migration archives the pre-split config instead of leaving it readable
#[test]
fn migration_archives_the_pre_split_config_instead_of_leaving_it_readable() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    base.stores().ensure_migrated();

    let archived = read_json(&base.user_data().join("config.json.pre-aiden-dir"));
    assert_eq!(archived.get("providers").unwrap().as_array().unwrap().len(), 1, "the original is kept for safety");
    let local = read_json(&base.local_file());
    assert!(!local.as_object().unwrap().contains_key("providers"), "but config.json no longer holds portable fields");
    assert!(!local.as_object().unwrap().contains_key("settings"));
    assert!(!local.as_object().unwrap().contains_key("skills"));
    let staged = fs::read_dir(base.user_data()).unwrap().flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        name.starts_with(".config.json.pre-aiden-dir.") && name.ends_with(".tmp")
    });
    assert!(!staged, "atomic archive publication leaves no staging file");
}

/// ts: migration preserves unknown top-level local state in the active local file
#[test]
fn migration_preserves_unknown_top_level_local_state_in_the_active_local_file() {
    let base = Base::new("aiden-portable-");
    let mut legacy = legacy_config();
    legacy.as_object_mut().unwrap().insert("futureLocalState", json!({ "version": 9, "machineLease": "keep-active" }));
    fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);

    let local = read_json(&base.local_file());
    assert_eq!(local.get("futureLocalState"), legacy.get("futureLocalState"));
    for key in ["providers", "settings", "mcpServers", "skills"] {
        assert!(!local.as_object().unwrap().contains_key(key), "{key} is consumed");
    }
    assert!(local.get("aidenDirMigratedAt").and_then(Value::as_f64).is_some());
}

/// ts: migration is idempotent across processes
#[test]
fn migration_is_idempotent_across_processes() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    base.stores().ensure_migrated();
    let first = read_text(&base.portable_file());
    let first_local = read_json(&base.local_file()).get("aidenDirMigratedAt").cloned();

    // A second store bundle stands in for the next app launch.
    base.stores().ensure_migrated();

    assert_eq!(read_text(&base.portable_file()), first);
    assert_eq!(
        read_json(&base.local_file()).get("aidenDirMigratedAt").cloned(),
        first_local,
        "the marker is not rewritten, so migration truly did not re-run"
    );
}

/// ts: migration leaves a hand-edited portable config alone
#[test]
fn migration_leaves_a_hand_edited_portable_config_alone() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let hand = json!({
        "providers": [],
        "providerIdAliases": {},
        "mcpServers": [{ "id": "mine", "name": "Mine", "transport": "stdio", "command": "x", "enabled": true }],
        "skills": [],
    });
    fs::write(base.portable_file(), aiden_json::to_string_pretty(&hand)).unwrap();
    write_legacy(&base);

    base.stores().ensure_migrated();

    assert_eq!(read_json(&base.portable_file()), hand);
}

/// ts: portable provider URLs reject embedded credentials and URL-only state
#[test]
fn portable_provider_urls_reject_embedded_credentials_and_url_only_state() {
    let base = split_stored_provider(provider().as_object().unwrap()).intent;
    for base_url in [
        "https://user:pass@example.com/v1",
        "https://example.com/v1?x=1",
        "https://example.com/v1#frag",
        "ftp://example.com/v1",
        "not a url",
        "   ",
    ] {
        let mut candidate = base.clone();
        candidate.insert("baseUrl", base_url.into());
        assert!(!is_portable_provider(&Value::Object(candidate)), "{base_url}");
    }
    let mut ok = base;
    ok.insert("baseUrl", "https://example.com/v1".into());
    assert!(is_portable_provider(&Value::Object(ok)));
}

/// ts: legacy provider URLs with embedded credentials defer without retiring the source
#[test]
fn legacy_provider_urls_with_embedded_credentials_defer_without_retiring_the_source() {
    let base = Base::new("aiden-portable-");
    let mut legacy = legacy_config();
    legacy.as_object_mut().unwrap().insert(
        "providers",
        json!([{ "id": "custom-bad", "kind": "openai", "label": "Bad", "baseUrl": "https://user:pass@example.com/v1", "needsKey": true }]),
    );
    fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Deferred);
    assert!(missing(&base.user_data().join("config.json.pre-aiden-dir")));
    assert_eq!(read_json(&base.local_file()).get("providers"), legacy.get("providers"));
}

/// ts: duplicate portable provider IDs defer migration instead of sharing one cache identity
#[test]
fn duplicate_portable_provider_ids_defer_migration_instead_of_sharing_one_cache_identity() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let intent = provider_intent();
    let raw = aiden_json::to_string_pretty(&json!({
        "providers": [intent.clone(), intent],
        "providerIdAliases": {},
        "mcpServers": [],
        "skills": [],
    }));
    fs::write(base.portable_file(), &raw).unwrap();
    write_legacy(&base);

    assert_eq!(base.stores().ensure_migrated(), Migration::Deferred);
    assert_eq!(read_text(&base.portable_file()), raw);
    assert!(missing(&base.user_data().join("config.json.pre-aiden-dir")));
}

/// ts: legacy providers salvage valid intent while dropping malformed optional metadata
#[test]
fn legacy_providers_salvage_valid_intent_while_dropping_malformed_optional_metadata() {
    let base = Base::new("aiden-portable-");
    let mut malformed = provider();
    malformed.as_object_mut().unwrap().insert("id", "custom-malformed-metadata".into());
    malformed
        .as_object_mut()
        .unwrap()
        .insert("modelMetadata", json!({ "broken": { "source": "provider", "thinkingLevels": { "length": 1 } } }));
    fs::write(
        base.local_file(),
        aiden_json::to_string_pretty(&json!({ "providers": [null, malformed], "seeded": true, "workspaces": [] })),
    )
    .unwrap();

    base.stores().ensure_migrated();

    let mut expected = provider();
    expected.as_object_mut().unwrap().insert("id", "custom-malformed-metadata".into());
    expected.as_object_mut().unwrap().remove("modelMetadata");
    let expected = Value::Object(split_stored_provider(expected.as_object().unwrap()).intent);
    assert_eq!(read_json(&base.portable_file()).get("providers"), Some(&json!([expected])));
    assert_eq!(
        read_json(&base.user_data().join("config.json.pre-aiden-dir")).get("providers"),
        Some(&json!([null, malformed]))
    );
}

/// ts: legacy migration salvages valid siblings from mixed malformed lists
#[test]
fn legacy_migration_salvages_valid_siblings_from_mixed_malformed_lists() {
    let base = Base::new("aiden-portable-");
    let legacy = legacy_config();
    let mut malformed = legacy.clone();
    malformed.as_object_mut().unwrap().insert("providers", json!([provider(), null]));
    let mut mcp = legacy.get("mcpServers").unwrap().as_array().unwrap().clone();
    mcp.push(Value::Null);
    malformed.as_object_mut().unwrap().insert("mcpServers", Value::Array(mcp));
    let mut skills = legacy.get("skills").unwrap().as_array().unwrap().clone();
    skills.push(Value::Null);
    malformed.as_object_mut().unwrap().insert("skills", Value::Array(skills));
    fs::write(base.local_file(), aiden_json::to_string_pretty(&malformed)).unwrap();

    base.stores().ensure_migrated();

    let portable = read_json(&base.portable_file());
    assert_eq!(portable.get("providers"), Some(&json!([provider_intent()])));
    assert_eq!(portable.get("mcpServers"), legacy.get("mcpServers"));
    assert_eq!(portable.get("skills"), legacy.get("skills"));
    let archived = read_json(&base.user_data().join("config.json.pre-aiden-dir"));
    assert_eq!(archived.get("providers").unwrap().as_array().unwrap().last(), Some(&Value::Null));
    assert_eq!(archived.get("mcpServers").unwrap().as_array().unwrap().last(), Some(&Value::Null));
    assert_eq!(archived.get("skills").unwrap().as_array().unwrap().last(), Some(&Value::Null));
}

/// ts: legacy migration removes blank and duplicate model IDs without dropping the provider
#[test]
fn legacy_migration_removes_blank_and_duplicate_model_ids_without_dropping_the_provider() {
    let base = Base::new("aiden-portable-");
    let mut legacy = legacy_config();
    let mut entry = provider();
    entry.as_object_mut().unwrap().insert("models", json!(["", "qwen3-8b", "qwen3-8b", 7]));
    legacy.as_object_mut().unwrap().insert("providers", json!([entry]));
    fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();

    let stores = base.stores();
    stores.ensure_migrated();

    assert_eq!(
        by_provider(&stores, "custom-lmstudio").and_then(|entry| entry.get("models").cloned()),
        Some(json!(["qwen3-8b"]))
    );
}

/// ts: legacy providers survive absent or malformed model lists
#[test]
fn legacy_providers_survive_absent_or_malformed_model_lists() {
    for variant in ["absent", "malformed"] {
        let base = Base::new("aiden-portable-");
        let mut candidate = provider();
        candidate.as_object_mut().unwrap().remove("modelMetadata");
        if variant == "absent" {
            candidate.as_object_mut().unwrap().remove("models");
        } else {
            candidate.as_object_mut().unwrap().insert("models", "not-an-array".into());
        }
        let mut legacy = legacy_config();
        legacy.as_object_mut().unwrap().insert("providers", json!([candidate]));
        fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();

        let stores = base.stores();
        assert_eq!(stores.ensure_migrated(), Migration::Complete);
        assert_eq!(read_json(&base.portable_file()).get("providers"), Some(&json!([provider_intent()])));
        assert_eq!(
            by_provider(&stores, "custom-lmstudio").and_then(|entry| entry.get("models").cloned()),
            Some(json!([]))
        );
    }
}

/// ts: legacy migration defers instead of consuming over-bound skill lists
#[test]
fn legacy_migration_defers_instead_of_consuming_over_bound_skill_lists() {
    for scenario in ["count", "aggregate"] {
        let base = Base::new("aiden-portable-");
        let skills: Vec<Value> = if scenario == "count" {
            (0..=500)
                .map(|index| json!({ "id": format!("skill-{index}"), "name": format!("Skill {index}"), "description": "", "instructions": "i", "enabled": true }))
                .collect()
        } else {
            let instructions = "i".repeat(256 * 1024);
            (0..65)
                .map(|index| json!({ "id": format!("skill-{index}"), "name": format!("Skill {index}"), "description": "", "instructions": instructions, "enabled": true }))
                .collect()
        };
        let mut legacy = legacy_config();
        legacy.as_object_mut().unwrap().insert("skills", Value::Array(skills.clone()));
        fs::write(base.local_file(), aiden_json::to_string(&legacy)).unwrap();

        assert_eq!(base.stores().ensure_migrated(), Migration::Deferred, "{scenario}");
        assert!(missing(&base.portable_file()), "{scenario}");
        assert!(missing(&base.user_data().join("config.json.pre-aiden-dir")), "{scenario}");
        assert_eq!(
            read_json(&base.local_file()).get("skills").unwrap().as_array().unwrap().len(),
            skills.len(),
            "{scenario}"
        );
    }
}

// ── Crash recovery and archives ──────────────────────────────────────────────

fn archive_path(base: &Base) -> std::path::PathBuf {
    base.user_data().join("config.json.pre-aiden-dir")
}

fn recovery_names(base: &Base) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(base.user_data())
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with("config.json.pre-aiden-dir.recovery-"))
        .collect();
    names.sort();
    names
}

/// ts: a crash between archiving and slimming still converges on the next launch
#[test]
fn a_crash_between_archiving_and_slimming_still_converges_on_the_next_launch() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);

    // Simulate the interrupted state: the archive exists, the legacy file has not been slimmed,
    // and no marker was written.
    fs::copy(base.local_file(), archive_path(&base)).unwrap();

    base.stores().ensure_migrated();

    let local = read_json(&base.local_file());
    assert_eq!(local.get("workspaces"), Some(&json!([workspace()])), "the user's workspaces are not lost");
    assert!(local.get("aidenDirMigratedAt").and_then(Value::as_f64).is_some());
    let archived = read_json(&archive_path(&base));
    assert_eq!(archived.get("providers").unwrap().as_array().unwrap().len(), 1, "the archive still holds the original");
}

/// ts: a legacy edit after archive publication stays live and is recovered on retry
#[test]
fn a_legacy_edit_after_archive_publication_stays_live_and_is_recovered_on_retry() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    let mut edited = legacy_config();
    edited.as_object_mut().unwrap().insert(
        "settings",
        json!({
            "appearance": "dark",
            "lastProviderId": "custom-lmstudio",
            "profileName": "Late settings edit",
            "scheduledTasksEnabled": true,
            "assistant": { "appearance": "dark", "lateLegacyField": "recover me" },
        }),
    );
    let mut skills = edited.get("skills").unwrap().as_array().unwrap().clone();
    skills.push(json!({ "id": "late-edit", "name": "Late edit", "description": "", "instructions": "preserve me", "enabled": true }));
    edited.as_object_mut().unwrap().insert("skills", Value::Array(skills));
    let edited_bytes = aiden_json::to_string_pretty(&edited);

    let path = base.local_file();
    let bytes = edited_bytes.clone();
    let hook_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = hook_runs.clone();
    let interrupted = base.stores_with(aiden_config::StoreHooks {
        before_local_protected_publish: Some(std::sync::Arc::new(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            fs::write(&path, &bytes).map_err(|e| aiden_fs::StoreError::io(&e, "write", &path))
        })),
        ..Default::default()
    });

    assert_eq!(interrupted.ensure_migrated(), Migration::Deferred);
    assert_eq!(hook_runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(read_text(&base.local_file()), edited_bytes);

    let settings_file = base.user_data().join("settings.json");
    let mut settings = read_json(&settings_file);
    let object = settings.as_object_mut().unwrap().get_mut("settings").unwrap().as_object_mut().unwrap();
    object.insert("profileName", "Newer split edit".into());
    object.insert("assistant", json!({ "appearance": "light", "futureField": { "version": 9 } }));
    fs::write(&settings_file, aiden_json::to_string_pretty(&settings)).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);
    let names = recovery_names(&base);
    assert_eq!(names.len(), 1);
    assert_eq!(read_text(&base.user_data().join(&names[0])), edited_bytes);
    assert!(
        read_json(&base.portable_file())
            .get("skills")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|skill| skill.get("id") == Some(&json!("late-edit"))),
        "the retry surfaces a non-conflicting edit made after the first portable publication"
    );
    let recovered = read_json(&settings_file).get("settings").cloned().unwrap();
    assert_eq!(
        recovered.get("profileName"),
        Some(&json!("Newer split edit")),
        "a newer split setting wins a conflicting late legacy edit"
    );
    assert_eq!(
        recovered.get("scheduledTasksEnabled"),
        Some(&json!(true)),
        "a non-conflicting late legacy setting is still recovered"
    );
    assert_eq!(
        recovered.get("assistant"),
        Some(&json!({ "appearance": "light", "futureField": { "version": 9 }, "lateLegacyField": "recover me" }))
    );
}

/// ts: a legacy edit between split publication and archive creation is recovered on retry
#[test]
fn a_legacy_edit_between_split_publication_and_archive_creation_is_recovered_on_retry() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    let original_bytes = read_text(&base.local_file());
    let mut edited = legacy_config();
    let mut skills = edited.get("skills").unwrap().as_array().unwrap().clone();
    skills.push(json!({ "id": "between-split-and-archive", "name": "Late archive edit", "description": "", "instructions": "recover this edit", "enabled": true }));
    edited.as_object_mut().unwrap().insert("skills", Value::Array(skills));
    let edited_bytes = aiden_json::to_string_pretty(&edited);

    let path = base.local_file();
    let bytes = edited_bytes.clone();
    let hook_runs = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let counter = hook_runs.clone();
    let interrupted = base.stores_with(aiden_config::StoreHooks {
        before_legacy_archive: Some(std::sync::Arc::new(move || {
            counter.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            fs::write(&path, &bytes).map_err(|e| aiden_fs::StoreError::io(&e, "write", &path))
        })),
        ..Default::default()
    });

    assert_eq!(interrupted.ensure_migrated(), Migration::Deferred);
    assert_eq!(hook_runs.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(read_text(&archive_path(&base)), original_bytes);
    assert_eq!(read_text(&base.local_file()), edited_bytes);

    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);
    assert!(
        read_json(&base.portable_file())
            .get("skills")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .any(|skill| skill.get("id") == Some(&json!("between-split-and-archive")))
    );
}

/// ts: an existing archive is never overwritten
#[test]
fn an_existing_archive_is_never_overwritten() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    fs::write(archive_path(&base), aiden_json::to_string(&json!({ "providers": ["precious"] }))).unwrap();

    base.stores().ensure_migrated();

    assert_eq!(read_json(&archive_path(&base)), json!({ "providers": ["precious"] }));
}

/// ts: an unusable older archive gets a second complete recovery copy before slimming
#[test]
fn an_unusable_older_archive_gets_a_second_complete_recovery_copy_before_slimming() {
    for variant in ["truncated", "empty", "directory"] {
        let base = Base::new("aiden-portable-");
        write_legacy(&base);
        let complete_legacy = fs::read(base.local_file()).unwrap();
        if variant == "directory" {
            fs::create_dir_all(archive_path(&base)).unwrap();
        } else {
            fs::write(archive_path(&base), if variant == "truncated" { "{partial" } else { "" }).unwrap();
        }

        assert_eq!(base.stores().ensure_migrated(), Migration::Complete, "{variant}");

        let names = recovery_names(&base);
        assert_eq!(names.len(), 1, "{variant}");
        assert_eq!(
            fs::read(base.user_data().join(&names[0])).unwrap(),
            complete_legacy,
            "{variant} archive still gets a complete recovery copy"
        );
        assert!(read_json(&base.local_file()).get("aidenDirMigratedAt").and_then(Value::as_f64).is_some());
        if variant == "directory" {
            assert!(fs::symlink_metadata(archive_path(&base)).unwrap().is_dir());
        } else {
            assert_eq!(
                read_text(&archive_path(&base)),
                if variant == "truncated" { "{partial" } else { "" },
                "{variant}"
            );
        }
    }
}

/// ts: a complete recovery archive prevents resurrection through an unusable canonical archive
#[test]
fn a_complete_recovery_archive_prevents_resurrection_through_an_unusable_canonical_archive() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    fs::create_dir_all(base.portable_root()).unwrap();
    let portable = json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] });
    fs::write(base.portable_file(), aiden_json::to_string(&portable)).unwrap();
    fs::write(archive_path(&base), "{truncated").unwrap();
    fs::copy(base.local_file(), base.user_data().join("config.json.pre-aiden-dir.recovery-complete")).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);
    assert_eq!(read_json(&base.portable_file()), portable);
}

/// ts: an invalid UTF-8 archive cannot authorize stale legacy resurrection
#[test]
fn an_invalid_utf8_archive_cannot_authorize_stale_legacy_resurrection() {
    let base = Base::new("aiden-portable-");
    let mut legacy = legacy_config();
    legacy.as_object_mut().unwrap().insert(
        "skills",
        json!([{ "id": "stale-skill", "name": "Stale", "description": "", "instructions": "must not return", "enabled": true }]),
    );
    fs::write(base.local_file(), aiden_json::to_string(&legacy)).unwrap();
    fs::create_dir_all(base.portable_root()).unwrap();
    fs::write(
        base.portable_file(),
        aiden_json::to_string(&json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] })),
    )
    .unwrap();
    let mut bytes = b"{\"apparentlyUsable\":\"".to_vec();
    bytes.push(0x80);
    bytes.extend_from_slice(b"\"}");
    fs::write(archive_path(&base), bytes).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);
    assert_eq!(read_json(&base.portable_file()).get("skills"), Some(&json!([])));
}

/// ts: retry reuses an existing complete recovery archive
#[test]
fn retry_reuses_an_existing_complete_recovery_archive() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    let complete_legacy = fs::read(base.local_file()).unwrap();
    fs::write(archive_path(&base), "{partial").unwrap();
    let recovery = base.user_data().join("config.json.pre-aiden-dir.recovery-existing");
    fs::write(&recovery, &complete_legacy).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);

    assert_eq!(recovery_names(&base), vec!["config.json.pre-aiden-dir.recovery-existing"]);
    assert_eq!(fs::read(&recovery).unwrap(), complete_legacy);
}

/// ts: an archive symlink blocks migration without changing the linked legacy bytes
#[test]
fn an_archive_symlink_blocks_migration_without_changing_the_linked_legacy_bytes() {
    let base = Base::new("aiden-portable-");
    write_legacy(&base);
    let complete_legacy = fs::read(base.local_file()).unwrap();
    symlink(base.local_file(), archive_path(&base)).unwrap();
    let stores = base.stores();

    assert_eq!(stores.ensure_migrated(), Migration::Deferred);
    let error = stores.local.load().unwrap_err().to_string();
    assert!(error.contains("must be a private"), "{error}");
    assert_eq!(fs::read(base.local_file()).unwrap(), complete_legacy);
    assert!(fs::symlink_metadata(archive_path(&base)).unwrap().file_type().is_symlink());
}

/// ts: a corrupt portable file is treated as present, so migration cannot clobber it
#[test]
fn a_corrupt_portable_file_is_treated_as_present_so_migration_cannot_clobber_it() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    fs::write(base.portable_file(), "{ definitely not json").unwrap();
    write_legacy(&base);

    base.stores().ensure_migrated();

    assert_eq!(
        read_text(&base.portable_file()),
        "{ definitely not json",
        "the user gets a chance to fix their typo rather than losing the file"
    );
    assert!(missing(&archive_path(&base)));
    assert!(!read_json(&base.local_file()).as_object().unwrap().contains_key("aidenDirMigratedAt"));
}

/// ts: a dangling portable config symlink defers migration without blocking startup
#[test]
fn a_dangling_portable_config_symlink_defers_migration_without_blocking_startup() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    symlink(base.portable_root().join("missing-target.json"), base.portable_file()).unwrap();
    write_legacy(&base);

    assert_eq!(base.stores().ensure_migrated(), Migration::Deferred);
    assert!(fs::symlink_metadata(base.portable_file()).unwrap().file_type().is_symlink());
    assert!(missing(&archive_path(&base)));
    assert!(!read_json(&base.local_file()).as_object().unwrap().contains_key("aidenDirMigratedAt"));
}

/// ts: an unusable portable root defers migration while local settings remain readable
#[test]
fn an_unusable_portable_root_defers_migration_while_local_settings_remain_readable() {
    let base = Base::new("aiden-portable-");
    symlink(base.path().join("missing-root"), base.portable_root()).unwrap();
    let stores = base.stores();

    assert_eq!(stores.ensure_migrated(), Migration::Deferred);
    assert_eq!(stores.settings.load().unwrap(), json!({ "settings": {} }));
    assert_eq!(stores.local.load().unwrap(), json!({ "workspaces": [], "seeded": false }));
    assert!(fs::symlink_metadata(base.portable_root()).unwrap().file_type().is_symlink());
}

/// ts: pre-marker unsafe workspaces defer migration without consuming the local source
#[test]
fn pre_marker_unsafe_workspaces_defer_migration_without_consuming_the_local_source() {
    let base = Base::new("aiden-portable-");
    let duplicate = {
        let mut w = workspace();
        w.as_object_mut().unwrap().insert("id", "duplicate".into());
        w
    };
    let mut second = duplicate.clone();
    second.as_object_mut().unwrap().insert("folderPath", "/different".into());
    let mut legacy = legacy_config();
    legacy.as_object_mut().unwrap().insert("workspaces", json!([duplicate, second]));
    let raw = aiden_json::to_string_pretty(&legacy);
    fs::write(base.local_file(), &raw).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Deferred);
    assert_eq!(read_text(&base.local_file()), raw);
    assert!(missing(&archive_path(&base)));
    assert!(missing(&base.portable_file()));
}

/// ts: oversized portable and legacy config files fail before JSON ingestion
#[test]
fn oversized_portable_and_legacy_config_files_fail_before_json_ingestion() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let oversized = aiden_json::to_string(&json!({
        "providers": [], "providerIdAliases": {}, "mcpServers": [],
        "skills": [{ "id": "oversized", "name": "Oversized", "description": "", "instructions": "i".repeat(32 * 1024 * 1024), "enabled": true }]
    }));
    fs::write(base.portable_file(), &oversized).unwrap();

    assert_eq!(base.stores().ensure_migrated(), Migration::Deferred);
    assert_eq!(
        base.stores().portable.load().unwrap(),
        json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] })
    );

    let legacy = Base::new("aiden-portable-");
    fs::write(legacy.local_file(), &oversized).unwrap();
    assert_eq!(legacy.stores().ensure_migrated(), Migration::Deferred);
}

/// ts: portable classifier capability accepts explicit local custom intent only
#[test]
fn portable_classifier_capability_accepts_explicit_local_custom_intent_only() {
    let provider = json!({ "id": "custom:llama", "kind": "openai", "label": "llama", "baseUrl": "http://localhost:8080/v1", "needsKey": false });
    assert!(is_portable_provider(&provider));
    let with = |change: Value| {
        let mut candidate = provider.as_object().unwrap().clone();
        for (key, value) in change.as_object().unwrap() {
            candidate.insert(key.clone(), value.clone());
        }
        Value::Object(candidate)
    };
    assert!(is_portable_provider(&with(json!({ "llamaCppClassifierEnabled": true }))));
    assert!(is_portable_provider(&with(json!({ "deployment": "hosted", "llamaCppClassifierEnabled": false }))));
    for change in [
        json!({ "llamaCppClassifierEnabled": "yes" }),
        json!({ "llamaCppClassifierEnabled": true, "deployment": "hosted" }),
        json!({ "llamaCppClassifierEnabled": true, "kind": "anthropic" }),
        json!({ "llamaCppClassifierEnabled": true, "id": "openai" }),
        json!({ "llamaCppClassifierEnabled": true, "isBuiltin": true }),
    ] {
        assert!(!is_portable_provider(&with(change.clone())), "{change:?}");
    }
}

/// ts: a post-startup unsafe local edit cannot be erased by a workspace write
#[test]
fn a_post_startup_unsafe_local_edit_cannot_be_erased_by_a_workspace_write() {
    let base = Base::new("aiden-portable-");
    fs::write(
        base.local_file(),
        aiden_json::to_string(&json!({ "workspaces": [], "seeded": true, "aidenDirMigratedAt": 1_764_000_000_000i64 })),
    )
    .unwrap();
    let stores = base.stores();
    assert_eq!(stores.ensure_migrated(), Migration::Complete);
    stores.local.load().unwrap();
    let duplicate = {
        let mut w = workspace();
        w.as_object_mut().unwrap().insert("id", "duplicate".into());
        w
    };
    let mut second = duplicate.clone();
    second.as_object_mut().unwrap().insert("folderPath", "/different".into());
    let unsafe_raw = aiden_json::to_string(&json!({
        "workspaces": [duplicate, second],
        "seeded": true,
        "aidenDirMigratedAt": 1_764_000_000_000i64,
    }));
    fs::write(base.local_file(), &unsafe_raw).unwrap();

    let error = stores
        .local
        .update(
            |document| {
                document.as_object_mut().unwrap().insert("seeded", false.into());
                Ok(())
            },
            &|| true,
            None,
        )
        .unwrap_err()
        .to_string();
    assert!(error.contains("schema is not safe"), "{error}");
    assert_eq!(read_text(&base.local_file()), unsafe_raw);
}

/// ts: portable MCP OAuth metadata validates authority without requiring new fields on old configs
#[test]
fn portable_mcp_oauth_metadata_validates_authority_without_requiring_new_fields_on_old_configs() {
    let server = json!({ "id": "custom", "name": "Custom", "transport": "http", "enabled": true, "oauth": true, "url": "https://service.test/mcp" });
    assert_eq!(mcp_server_guard(&server), Guard::Valid);
    let with = |change: Value| {
        let mut candidate = server.as_object().unwrap().clone();
        for (key, value) in change.as_object().unwrap() {
            candidate.insert(key.clone(), value.clone());
        }
        Value::Object(candidate)
    };
    assert_eq!(
        mcp_server_guard(&with(json!({ "authServerMetadataUrl": "https://identity.test/metadata" }))),
        Guard::Valid
    );
    assert_eq!(
        mcp_server_guard(&with(json!({ "authServerMetadataUrl": "http://identity.test/metadata" }))),
        Guard::Invalid
    );
    assert_eq!(
        mcp_server_guard(&with(json!({ "oauth": false, "authServerMetadataUrl": "https://identity.test/metadata" }))),
        Guard::Invalid
    );
}

/// ts: portable file aliases fail visibly without chmod or replacing their targets
#[test]
fn portable_file_aliases_fail_visibly_without_chmod_or_replacing_their_targets() {
    for variant in ["file-symlink", "file-hardlink"] {
        let base = Base::new("aiden-portable-");
        let outside = base.user_data().join("outside");
        fs::create_dir_all(&outside).unwrap();
        let victim = outside.join("important.json");
        fs::write(&victim, "keep these bytes").unwrap();
        let before = fs::metadata(&victim).unwrap().permissions();
        fs::create_dir_all(base.portable_root()).unwrap();
        if variant == "file-symlink" {
            symlink(&victim, base.portable_file()).unwrap();
        } else {
            fs::hard_link(&victim, base.portable_file()).unwrap();
        }
        let stores = base.stores();
        let error = stores.portable.load().unwrap_err().to_string();
        assert!(error.contains("must be a private"), "{variant}: {error}");
        let update_error = stores.portable.update(|_| Ok(()), &|| true, None).unwrap_err().to_string();
        assert!(update_error.contains("must be a private"), "{variant}: {update_error}");
        assert_eq!(read_text(&victim), "keep these bytes");
        let after = fs::metadata(&victim).unwrap().permissions();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(before.mode() & 0o777, after.mode() & 0o777, "{variant}");
    }
}
