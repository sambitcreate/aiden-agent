//! port-of: main/services/portable-config-core.test.ts

use std::fs;

use aiden_config::Migration;
use aiden_config::guards::{
    CONFIGURED_SKILL_AGGREGATE_BYTES, CONFIGURED_SKILL_ENTRIES, SKILL_INSTRUCTION_BYTES, is_configured_skill_list,
    is_provider_alias_map,
};
use aiden_json::{Object, Value, json};

use crate::support::Base;

fn read_json(path: &std::path::Path) -> Value {
    aiden_json::parse(&fs::read_to_string(path).unwrap()).unwrap()
}

fn skill(id: &str, instructions: &str) -> Value {
    json!({ "id": id, "name": format!("Skill {id}"), "description": "", "instructions": instructions, "enabled": true })
}

/// ts: configured skill lists enforce per-entry, count, and aggregate bounds
#[test]
fn configured_skill_lists_enforce_per_entry_count_and_aggregate_bounds() {
    let too_many: Vec<Value> = (0..=CONFIGURED_SKILL_ENTRIES).map(|i| skill(&i.to_string(), "i")).collect();
    assert!(!is_configured_skill_list(&Value::Array(too_many)));
    assert!(!is_configured_skill_list(&json!([skill("oversized", &"i".repeat(SKILL_INSTRUCTION_BYTES + 1))])));
    let aggregate = "i".repeat(SKILL_INSTRUCTION_BYTES);
    let count = CONFIGURED_SKILL_AGGREGATE_BYTES / SKILL_INSTRUCTION_BYTES + 1;
    let list: Vec<Value> = (0..count).map(|i| skill(&format!("aggregate-{i}"), &aggregate)).collect();
    assert!(!is_configured_skill_list(&Value::Array(list)));
}

/// ts: portable config ingestion with unsafe skill bounds publishes no skills
#[test]
fn portable_config_ingestion_with_unsafe_skill_bounds_publishes_no_skills() {
    let base = Base::new("aiden-portable-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let doc = json!({
        "providers": [], "providerIdAliases": {}, "mcpServers": [],
        "skills": [{ "id": "oversized", "name": "Oversized", "description": "", "instructions": "i".repeat(SKILL_INSTRUCTION_BYTES + 1), "enabled": true }]
    });
    fs::write(base.portable_file(), aiden_json::to_string(&doc)).unwrap();
    let stores = base.stores();
    assert_eq!(stores.portable.load().unwrap().get("skills"), Some(&json!([])));
    assert!(stores.portable.loaded_from_unsafe_file().unwrap());
}

/// ts: provider alias validation is bounded and resolves accepted chains linearly
#[test]
fn provider_alias_validation_is_bounded_and_resolves_accepted_chains_linearly() {
    let mut accepted = Object::new();
    for i in 0..256 {
        let target = if i == 255 { "custom:terminal".to_owned() } else { format!("legacy-{}", i + 1) };
        accepted.insert(format!("legacy-{i}"), target.into());
    }
    assert!(is_provider_alias_map(&Value::Object(accepted.clone())));
    let mut too_deep = accepted;
    too_deep.insert("legacy-255", "legacy-256".into());
    too_deep.insert("legacy-256", "custom:terminal".into());
    assert!(!is_provider_alias_map(&Value::Object(too_deep)));
    let mut too_many = Object::new();
    for i in 0..4_097 {
        too_many.insert(format!("old-{i}"), format!("custom:provider-{i}").into());
    }
    assert!(!is_provider_alias_map(&Value::Object(too_many)));
}

/// ts: a fresh install with no legacy file still gets a portable config
#[test]
fn a_fresh_install_with_no_legacy_file_still_gets_a_portable_config() {
    let base = Base::new("aiden-portable-");
    assert_eq!(base.stores().ensure_migrated(), Migration::Complete);
    assert_eq!(
        read_json(&base.portable_file()),
        json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] })
    );
    assert!(base.portable_root().join("README.md").exists());
    assert!(!base.user_data().join("config.json.pre-aiden-dir").exists(), "nothing to archive");
    assert_eq!(
        read_json(&base.local_file()).get("seeded"),
        Some(&json!(false)),
        "a fresh install has not seeded providers yet"
    );
}

/// ts: deleting the portable file after migration yields defaults, not the old snapshot
#[test]
fn deleting_the_portable_file_after_migration_yields_defaults_not_the_old_snapshot() {
    let base = Base::new("aiden-portable-");
    let legacy = json!({
        "providers": [{ "id": "custom-lmstudio", "kind": "openai", "label": "LM Studio", "baseUrl": "http://localhost:1234/v1", "needsKey": false }],
        "seeded": true,
        "workspaces": [],
    });
    fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();
    let first = base.stores();
    assert_eq!(first.ensure_migrated(), Migration::Complete);

    // The user removes a provider, then later deletes ~/.aiden/config.json to start over.
    first
        .portable
        .mutate(|config| {
            config.as_object_mut().unwrap().insert("providers", json!([]));
            Ok(())
        })
        .unwrap();
    fs::remove_file(base.portable_file()).unwrap();

    let next = base.stores();
    assert_eq!(next.ensure_migrated(), Migration::Complete);
    assert_eq!(
        next.portable.load().unwrap(),
        json!({ "providers": [], "providerIdAliases": {}, "mcpServers": [], "skills": [] })
    );
}

/// ts: settings persistence preserves future assistant fields and values
#[test]
fn settings_persistence_preserves_future_assistant_fields_and_values() {
    let base = Base::new("aiden-portable-");
    let future = json!({
        "settings": {
            "assistant": {
                "version": 99,
                "model": { "providerId": "future-provider", "modelId": "future-model" },
                "permission": "future-permission",
                "futureToggle": "keep-me"
            },
            "profileName": "Before"
        }
    });
    fs::write(base.user_data().join("settings.json"), aiden_json::to_string(&future)).unwrap();
    let stores = base.stores();
    stores
        .settings
        .mutate(|doc| {
            doc.as_object_mut()
                .unwrap()
                .get_mut("settings")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("profileName", "After".into());
            Ok(())
        })
        .unwrap();
    let saved = read_json(&base.user_data().join("settings.json"));
    assert_eq!(saved.get("settings").unwrap().get("assistant"), future.get("settings").unwrap().get("assistant"));
    assert_eq!(saved.get("settings").unwrap().get("profileName"), Some(&json!("After")));
}

/// ts: pins and recent models survive a settings.json load and reload into a fresh store with invalid entries dropped
#[test]
fn pins_and_recent_models_survive_a_settings_json_load_and_reload_into_a_fresh_store_with_invalid_entries_dropped() {
    let base = Base::new("aiden-portable-");
    let raw = json!({ "settings": {
        "pinnedModels": ["openai::gpt", "openai::gpt", 42, "bare-model", "google::gemini"],
        "recentModels": ["google::gemini", "bare-model", "google::gemini", "p::1", "p::2", "p::3", "p::4"]
    }});
    fs::write(base.user_data().join("settings.json"), aiden_json::to_string(&raw)).unwrap();
    let loaded = base.stores().settings.load().unwrap();
    assert_eq!(loaded.get("settings").unwrap().get("pinnedModels"), Some(&json!(["openai::gpt", "google::gemini"])));
    assert_eq!(
        loaded.get("settings").unwrap().get("recentModels"),
        Some(&json!(["google::gemini", "p::1", "p::2", "p::3", "p::4"]))
    );
    let target = Base::new("aiden-portable-");
    fs::write(target.user_data().join("settings.json"), aiden_json::to_string(&loaded)).unwrap();
    let reloaded = target.stores().settings.load().unwrap();
    assert_eq!(reloaded.get("settings").unwrap().get("pinnedModels"), Some(&json!(["openai::gpt", "google::gemini"])));
    assert_eq!(
        reloaded.get("settings").unwrap().get("recentModels"),
        Some(&json!(["google::gemini", "p::1", "p::2", "p::3", "p::4"]))
    );
    // The `runtimeSettingsFrom` half of this case belongs to aiden-settings-core's projection;
    // the persistence normalizer applies the same rule to wrong shapes.
    let wrong = aiden_config::normalize::normalize_settings_shape(
        &json!({ "settings": { "pinnedModels": { "openai::gpt": true }, "recentModels": "openai::gpt" } }),
    );
    assert_eq!(wrong.get("settings").unwrap().get("pinnedModels"), None);
    assert_eq!(wrong.get("settings").unwrap().get("recentModels"), None);
}

/// ts: leftover Model Pad keys in settings.json load cleanly and are gone after the next save
#[test]
fn leftover_model_pad_keys_in_settings_json_load_cleanly_and_are_gone_after_the_next_save() {
    let base = Base::new("aiden-portable-");
    let raw = json!({ "settings": {
        "profileName": "Before",
        "pinnedModels": ["openai::gpt"],
        "modelPadPlacements": { "openai::gpt": { "x": 0.25, "y": 0.75, "xSource": "user", "ySource": "benchmark", "yMetric": "coding" }, "not-a-model-key": "anything" },
        "modelPadMetric": "agentic"
    }});
    let file = base.user_data().join("settings.json");
    fs::write(&file, aiden_json::to_string(&raw)).unwrap();
    let stores = base.stores();
    let loaded = stores.settings.load().unwrap();
    let settings = loaded.get("settings").unwrap().as_object().unwrap();
    assert!(!settings.contains_key("modelPadPlacements"));
    assert!(!settings.contains_key("modelPadMetric"));
    assert_eq!(settings.get("pinnedModels"), Some(&json!(["openai::gpt"])));
    assert_eq!(settings.get("profileName"), Some(&json!("Before")));
    stores
        .settings
        .mutate(|doc| {
            doc.as_object_mut()
                .unwrap()
                .get_mut("settings")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("profileName", "After".into());
            Ok(())
        })
        .unwrap();
    let saved = read_json(&file);
    let saved = saved.get("settings").unwrap().as_object().unwrap();
    assert!(!saved.contains_key("modelPadPlacements"));
    assert!(!saved.contains_key("modelPadMetric"));
    assert_eq!(saved.get("profileName"), Some(&json!("After")));
    assert_eq!(saved.get("pinnedModels"), Some(&json!(["openai::gpt"])));
}

/// ts: settings.json keeps a known new-chat level and drops an unknown one and any stray Agent Slider
#[test]
fn settings_json_keeps_a_known_new_chat_level_and_drops_an_unknown_one_and_any_stray_agent_slider() {
    let base = Base::new("aiden-portable-");
    let slider = json!({ "version": 1, "stops": [{ "id": "a", "label": "A" }, { "id": "b", "label": "B" }, { "id": "c", "label": "C" }], "homeStopId": "b" });
    fs::write(
        base.user_data().join("settings.json"),
        aiden_json::to_string(
            &json!({ "settings": { "lastModel": "gpt", "lastThinkingLevel": "xhigh", "agentSlider": slider } }),
        ),
    )
    .unwrap();
    let loaded = base.stores().settings.load().unwrap();
    assert_eq!(loaded.get("settings").unwrap().get("lastThinkingLevel"), Some(&json!("xhigh")));
    assert!(
        loaded.get("settings").unwrap().get("agentSlider").is_none(),
        "the slider's only home is the portable config"
    );
    let target = Base::new("aiden-portable-");
    fs::write(
        target.user_data().join("settings.json"),
        aiden_json::to_string(&json!({ "settings": { "lastModel": "gpt", "lastThinkingLevel": "turbo" } })),
    )
    .unwrap();
    let unknown = target.stores().settings.load().unwrap();
    assert_eq!(unknown.get("settings").unwrap().get("lastThinkingLevel"), None);
    assert_eq!(unknown.get("settings").unwrap().get("lastModel"), Some(&json!("gpt")));
}

// ── R-B-config: private-storage link and permission cases ───────────────────────────────────

#[cfg(unix)]
mod private_storage {
    use std::fs;
    use std::os::unix::fs::{MetadataExt, PermissionsExt, symlink};
    use std::path::Path;

    use aiden_fs::{Existing, StoreError, ensure_private_directory, harden_private_file};
    use aiden_json::Value;

    use crate::support::Base;

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    fn ensure(target: &Path, existing: Existing, home: &Path) -> Result<(), StoreError> {
        ensure_private_directory(target, existing, home, Path::new("/")).map(|_| ())
    }

    fn assert_unsafe(result: Result<(), StoreError>, why: &str) {
        match result {
            Err(error @ StoreError::UnsafeStorage(_)) => {
                assert!(error.to_string().contains("storage must be a private"), "{why}: {error}");
            }
            other => panic!("{why}: expected unsafe storage, got {other:?}"),
        }
    }

    /// ts: a portable root linked to a folder this user owns is protected and used through the link
    #[test]
    fn a_portable_root_linked_to_a_folder_this_user_owns_is_protected_and_used_through_the_link() {
        let base = Base::new("aiden-portable-");
        let dotfiles = base.user_data().join("dotfiles").join("aiden");
        fs::create_dir_all(&dotfiles).unwrap();
        // Fix every folder's mode so the umask can't make them group-writable.
        for folder in [base.user_data(), dotfiles.parent().unwrap().to_path_buf(), dotfiles.clone()] {
            chmod(&folder, 0o755);
        }
        let config = dotfiles.join("config.json");
        fs::write(
            &config,
            r#"{"skills":[{"id":"s1","name":"kept","description":"d","instructions":"i","enabled":true}]}"#,
        )
        .unwrap();
        chmod(&config, 0o644);
        symlink(&dotfiles, base.portable_root()).unwrap();
        let bundle = base.stores();
        let loaded = bundle.portable.load().unwrap();
        assert_eq!(
            loaded.get("skills").and_then(Value::as_array).and_then(|s| s.first()).and_then(|s| s.get("name")),
            Some(&Value::from("kept"))
        );
        bundle
            .portable
            .mutate(|draft| {
                draft.as_object_mut().unwrap().insert("skills", Value::Array(Vec::new()));
                Ok(())
            })
            .unwrap();
        assert!(fs::symlink_metadata(base.portable_root()).unwrap().file_type().is_symlink(), "the link stays a link");
        assert_eq!(mode(&dotfiles), 0o700);
        assert_eq!(mode(&config), 0o600);
        let saved: Value = aiden_json::parse(&fs::read_to_string(&config).unwrap()).unwrap();
        assert_eq!(saved.get("skills"), Some(&Value::Array(Vec::new())));
    }

    /// ts: a portable root link is refused when another user could replace it
    #[test]
    fn a_portable_root_link_is_refused_when_another_user_could_replace_it() {
        let base = Base::new("aiden-portable-");
        let shared = base.user_data().join("shared");
        fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o777);
        let target = base.user_data().join("target");
        fs::create_dir(&target).unwrap();
        chmod(&target, 0o755);
        let link_in_shared = shared.join("aiden");
        symlink(&target, &link_in_shared).unwrap();
        assert_unsafe(ensure(&link_in_shared, Existing::Harden, base.path()), "another user could swap the link");
        assert_eq!(mode(&target), 0o755);
    }

    /// ts: a link partway along the path is refused when another user could replace it
    #[test]
    fn a_link_partway_along_the_path_is_refused_when_another_user_could_replace_it() {
        let base = Base::new("aiden-portable-");
        let local = base.user_data();
        chmod(&local, 0o755);
        let shared = local.join("shared");
        fs::create_dir(&shared).unwrap();
        chmod(&shared, 0o777);
        let owned = local.join("owned");
        fs::create_dir(&owned).unwrap();
        chmod(&owned, 0o755);
        let state = owned.join("state");
        fs::create_dir(&state).unwrap();
        chmod(&state, 0o700);
        symlink(&owned, shared.join("alias")).unwrap();
        assert_unsafe(
            ensure(&shared.join("alias").join("state"), Existing::Reject, base.path()),
            "another user could swap the alias",
        );
        // A safe link whose target runs through the replaceable one is refused too.
        symlink(shared.join("alias").join("state"), local.join("config-link")).unwrap();
        assert_unsafe(
            ensure(&local.join("config-link"), Existing::Reject, base.path()),
            "the hop inside the link's target could be swapped",
        );
        // The same path through a link in a folder only this user can change is fine.
        symlink(&owned, local.join("safe-alias")).unwrap();
        ensure(&local.join("safe-alias").join("state"), Existing::Reject, base.path()).unwrap();
    }

    /// ts: private storage rejects canonical home aliases and replaceable ancestors without changing permissions
    #[test]
    fn private_storage_rejects_canonical_home_aliases_and_replaceable_ancestors_without_changing_permissions() {
        let base = Base::new("aiden-portable-");
        // The injected home folder stands in for `os.homedir()`.
        let home = base.path().join("home").join("me");
        fs::create_dir_all(&home).unwrap();
        let parent_alias = base.user_data().join("parent-alias");
        symlink(home.parent().unwrap(), &parent_alias).unwrap();
        let home_alias = parent_alias.join("me");
        let before_home = fs::metadata(&home).unwrap().mode();
        assert_unsafe(ensure(&home_alias, Existing::Harden, &home), "a canonical home alias");
        assert_eq!(fs::metadata(&home).unwrap().mode(), before_home);
        let shared_parent = base.user_data().join("shared-parent");
        fs::create_dir(&shared_parent).unwrap();
        chmod(&shared_parent, 0o777);
        let child = shared_parent.join("private-child");
        fs::create_dir(&child).unwrap();
        chmod(&child, 0o700);
        assert_unsafe(ensure(&child, Existing::Reject, &home), "a replaceable ancestor");
        assert_eq!(mode(&shared_parent), 0o777);
    }

    /// ts: private-storage helpers preserve ctimeNs when modes already equal 0o700 and 0o600
    #[test]
    fn private_storage_helpers_preserve_ctime_ns_when_modes_already_equal_0o700_and_0o600() {
        let base = Base::new("aiden-portable-");
        chmod(&base.user_data(), 0o755);
        let root = base.portable_root();
        fs::create_dir(&root).unwrap();
        chmod(&root, 0o755);
        let file = base.portable_file();
        fs::write(&file, r#"{"skills":[]}"#).unwrap();
        chmod(&file, 0o644);

        ensure(&root, Existing::Harden, base.path()).unwrap();
        harden_private_file(&file, &[]).unwrap();
        assert_eq!(fs::metadata(&root).unwrap().permissions().mode() & 0o7777, 0o700);
        assert_eq!(fs::metadata(&file).unwrap().permissions().mode() & 0o7777, 0o600);

        let ctime = |path: &Path| {
            let meta = fs::symlink_metadata(path).unwrap();
            (meta.ctime(), meta.ctime_nsec())
        };
        let dir_before = ctime(&root);
        let file_before = ctime(&file);
        // Let the file-system clock move 15 ms past both stamps (TS sleeps; tests here never read
        // a wall clock), so an accidental chmod would show as a new ctime.
        let probe = base.path().join("ctime-probe");
        let later = |a: (i64, i64), b: (i64, i64)| a.0 * 1_000_000_000 + a.1 >= b.0 * 1_000_000_000 + b.1 + 15_000_000;
        let newest = dir_before.max(file_before);
        while !later(
            {
                fs::write(&probe, b"tick").unwrap();
                ctime(&probe)
            },
            newest,
        ) {}

        // The Rust helpers are synchronous only; each runs twice where TS runs its sync and
        // async variants.
        for _ in 0..2 {
            ensure(&root, Existing::Harden, base.path()).unwrap();
            harden_private_file(&file, &[]).unwrap();
        }

        assert_eq!(ctime(&root), dir_before);
        assert_eq!(ctime(&file), file_before);
    }
}

#[cfg(unix)]
mod private_archives {
    use std::fs;
    use std::os::unix::fs::PermissionsExt;
    use std::path::{Path, PathBuf};

    use aiden_json::Value;

    use crate::support::Base;

    fn chmod(path: &Path, mode: u32) {
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    }

    fn mode(path: &Path) -> u32 {
        fs::metadata(path).unwrap().permissions().mode() & 0o777
    }

    /// ts: portable files and owned recovery archives are private without changing their bytes
    #[test]
    fn portable_files_and_owned_recovery_archives_are_private_without_changing_their_bytes() {
        let base = Base::new("aiden-portable-");
        let root = base.portable_root();
        fs::create_dir(&root).unwrap();
        chmod(&root, 0o755);
        let payload = r#"{"providers":[],"mcpServers":[],"skills":[]}"#;
        let archive = PathBuf::from(format!("{}.pre-aiden-dir", base.local_file().display()));
        let copies = [
            base.portable_file(),
            root.join(".config.json.12345678-1234-4234-8234-123456789abc.tmp"),
            root.join("config.json.invalid-2026-10-27T01-02-03-000Z-deadbeef"),
            root.join(format!(".config.json.{}.12345678-1234-4234-8234-123456789abc.previous", "a".repeat(64))),
            archive.clone(),
            PathBuf::from(format!(
                "{}.recovery-2026-10-27T01-02-03-000Z-12345678-1234-4234-8234-123456789abc",
                archive.display()
            )),
        ];
        for file in &copies {
            fs::write(file, payload).unwrap();
            chmod(file, 0o666);
        }
        let unrelated = root.join("someone-elses-config.json");
        fs::write(&unrelated, "ordinary").unwrap();
        chmod(&unrelated, 0o644);
        let bundle = base.stores();
        bundle.portable.load().unwrap();
        bundle.local.load().unwrap();
        assert_eq!(mode(&root), 0o700);
        let recovered = fs::read_dir(&root)
            .unwrap()
            .filter_map(|entry| entry.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .find(|name| name.starts_with("config.json.conflict-"))
            .expect("changed recovery bytes remain available as a conflict");
        for file in &copies {
            let retained =
                if file.to_string_lossy().ends_with(".previous") { root.join(&recovered) } else { file.clone() };
            assert_eq!(mode(&retained), 0o600, "{}", retained.display());
            assert_eq!(fs::read_to_string(&retained).unwrap(), payload);
        }
        assert_eq!(mode(&unrelated), 0o644);
        // TS also clears the umask for this write; the umask is process-wide and these tests run
        // in parallel, so the publication runs under the inherited umask and must still be 0600.
        bundle
            .portable
            .mutate(|draft| {
                draft.as_object_mut().unwrap().insert("skills", Value::Array(Vec::new()));
                Ok(())
            })
            .unwrap();
        assert_eq!(mode(&base.portable_file()), 0o600);
    }
}
