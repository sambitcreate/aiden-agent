//! port-of: main/services/config-store-core.test.ts

use std::fs;

use aiden_config::{Migration, PortableConfigStores};
use aiden_json::{Value, json};

use crate::support::Base;

fn harness(legacy: Option<Value>) -> (Base, PortableConfigStores) {
    let base = Base::new("aiden-config-store-");
    if let Some(legacy) = legacy {
        fs::write(base.local_file(), aiden_json::to_string_pretty(&legacy)).unwrap();
    }
    let stores = base.stores();
    if stores.ensure_migrated() == Migration::Complete {
        stores.ensure_default_workspace().unwrap();
    }
    (base, stores)
}

fn ws(id: &str, name: &str, extra: Value) -> Value {
    let mut w = json!({ "permission": "ask", "createdAt": 1, "updatedAt": 1, "id": id, "name": name });
    for (k, v) in extra.as_object().unwrap().iter() {
        w.as_object_mut().unwrap().insert(k.clone(), v.clone());
    }
    w
}

fn has(workspace: &Option<Value>, key: &str) -> bool {
    workspace.as_ref().and_then(Value::as_object).is_some_and(|o| o.contains_key(key))
}

/// ts: a workspace keeps only a literal scratch mark across saves and reloads
#[test]
fn a_workspace_keeps_only_a_literal_scratch_mark_across_saves_and_reloads() {
    let (_base, store) = harness(None);
    store
        .save_workspace(
            &ws("scratch", "calm-moon-run", json!({ "folderPath": "/x/aiden/calm-moon-run", "scratch": true })),
            None,
        )
        .unwrap();
    store.save_workspace(&ws("odd", "Odd", json!({ "scratch": "yes" })), None).unwrap();
    store.save_workspace(&ws("plain", "Plain", json!({})), None).unwrap();
    let get = |id: &str| store.get_workspace(id).unwrap();
    assert_eq!(get("scratch").unwrap().get("scratch"), Some(&json!(true)));
    assert!(!has(&get("odd"), "scratch"));
    assert!(!has(&get("plain"), "scratch"));
    let mut renamed = get("scratch").unwrap();
    renamed.as_object_mut().unwrap().insert("name", "Landing page".into());
    store.save_workspace(&renamed, None).unwrap();
    assert_eq!(get("scratch").unwrap().get("scratch"), Some(&json!(true)));
}

/// ts: workspace skill and connector off-lists survive restarts, and a damaged list never loses the workspace
#[test]
fn workspace_skill_and_connector_off_lists_survive_restarts_and_a_damaged_list_never_loses_the_workspace() {
    let (base, store) = harness(None);
    store
        .save_workspace(
            &ws(
                "client",
                "Client",
                json!({ "disabledSkills": ["Deploy"], "disabledMcpServerIds": [" gmail ", "\tgithub"] }),
            ),
            None,
        )
        .unwrap();
    store.save_workspace(&ws("damaged", "Damaged", json!({})), None).unwrap();
    let mut local: Value = aiden_json::parse(&fs::read_to_string(base.local_file()).unwrap()).unwrap();
    for entry in local.as_object_mut().unwrap().get_mut("workspaces").unwrap().as_array_mut().unwrap() {
        if entry.get("id") == Some(&json!("damaged")) {
            let o = entry.as_object_mut().unwrap();
            o.insert("disabledSkills", "deploy".into());
            o.insert("disabledMcpServerIds", json!([7, "notion"]));
        }
    }
    fs::write(base.local_file(), aiden_json::to_string(&local)).unwrap();

    let next = base.stores();
    assert_eq!(next.ensure_migrated(), Migration::Complete);
    let client = next.get_workspace("client").unwrap().unwrap();
    assert_eq!(client.get("disabledSkills"), Some(&json!(["deploy"])));
    // `withoutWorkspaceDisabledMcpServers` (the connector filter) trims ids when it compares;
    // the stored list keeps the raw entries sorted.
    assert_eq!(client.get("disabledMcpServerIds"), Some(&json!(["\tgithub", " gmail "])));
    let damaged = next.get_workspace("damaged").unwrap();
    assert_eq!(damaged.as_ref().unwrap().get("name"), Some(&json!("Damaged")));
    assert!(!has(&damaged, "disabledSkills"));
    assert_eq!(damaged.unwrap().get("disabledMcpServerIds"), Some(&json!(["notion"])));

    let mut cleared = client;
    cleared.as_object_mut().unwrap().remove("disabledSkills");
    next.save_workspace(&cleared, None).unwrap();
    assert!(!has(&next.get_workspace("client").unwrap(), "disabledSkills"));
}

/// ts: a workspace keeps only a literal No workspace mark across saves and reloads
#[test]
fn a_workspace_keeps_only_a_literal_no_workspace_mark_across_saves_and_reloads() {
    let (_base, store) = harness(None);
    store
        .save_workspace(
            &ws("chat", "No workspace", json!({ "folderPath": "/x/chats/kind-fern-hike", "noWorkspace": true, "disabledSkills": ["deploy"], "disabledMcpServerIds": ["gmail"] })),
            None,
        )
        .unwrap();
    store.save_workspace(&ws("odd", "Odd", json!({ "noWorkspace": 1 })), None).unwrap();
    assert_eq!(store.get_workspace("chat").unwrap().unwrap().get("noWorkspace"), Some(&json!(true)));
    assert!(!has(&store.get_workspace("odd").unwrap(), "noWorkspace"));
    let mut full = store.get_workspace("chat").unwrap().unwrap();
    full.as_object_mut().unwrap().insert("permission", "full".into());
    store.save_workspace(&full, None).unwrap();
    let chat = store.get_workspace("chat").unwrap();
    assert_eq!(chat.as_ref().unwrap().get("noWorkspace"), Some(&json!(true)));
    assert!(!has(&chat, "disabledSkills"));
    assert!(!has(&chat, "disabledMcpServerIds"));
}

/// ts: every install ends up with at least one workspace
#[test]
fn every_install_ends_up_with_at_least_one_workspace() {
    let (_base, store) = harness(None);
    let workspaces = store.list_workspaces().unwrap();
    assert_eq!(workspaces.len(), 1);
    store.remove_workspace(workspaces[0].get("id").and_then(Value::as_str).unwrap()).unwrap();
    assert_eq!(store.list_workspaces().unwrap().len(), 1, "the app is never workspace-less");
}

/// ts: unsafe workspace records are hidden without rewriting the local source
#[test]
fn unsafe_workspace_records_are_hidden_without_rewriting_the_local_source() {
    let duplicate = json!([
        { "id": "duplicate", "name": "One", "folderPath": "/first", "permission": "full", "createdAt": 1, "updatedAt": 1 },
        { "id": "duplicate", "name": "Two", "folderPath": "/second", "permission": "none", "createdAt": 2, "updatedAt": 2 }
    ]);
    for workspaces in [json!([{}]), duplicate] {
        let base = Base::new("aiden-config-store-");
        let raw = aiden_json::to_string(
            &json!({ "workspaces": workspaces, "seeded": true, "aidenDirMigratedAt": 1_764_000_000_000i64 }),
        );
        fs::write(base.local_file(), &raw).unwrap();
        let store = base.stores();
        assert_eq!(store.ensure_migrated(), Migration::Deferred);
        assert_eq!(store.list_workspaces().unwrap(), Vec::<Value>::new());
        assert_eq!(store.get_workspace("duplicate").unwrap(), None);
        assert_eq!(fs::read_to_string(base.local_file()).unwrap(), raw);
        let error = store.save_workspace(&ws("blocked", "Blocked", json!({})), None).unwrap_err();
        assert!(error.to_string().contains("Config migration is deferred"), "{error}");
        assert_eq!(fs::read_to_string(base.local_file()).unwrap(), raw);
    }
}

/// ts: relative workspace paths stay hidden and block local writes
#[test]
fn relative_workspace_paths_stay_hidden_and_block_local_writes() {
    let unsafe_local = json!({
        "workspaces": [{
            "id": "relative", "name": "Relative", "permission": "full", "folderPath": ".",
            "managedWorktree": { "repositoryPath": ".", "worktreePath": ".", "branch": "main", "createdFromHead": "abc" },
            "createdAt": 1, "updatedAt": 1
        }],
        "seeded": true,
        "aidenDirMigratedAt": 1_764_000_000_000i64
    });
    let (base, store) = harness(Some(unsafe_local));
    let before = fs::read_to_string(base.local_file()).unwrap();
    assert_eq!(store.list_workspaces().unwrap(), Vec::<Value>::new());
    assert!(store.save_workspace(&ws("safe", "Safe", json!({ "folderPath": "/safe" })), None).is_err());
    assert_eq!(fs::read_to_string(base.local_file()).unwrap(), before);
}

/// ts: a workspace keeps only a valid approval mode and Mac grants across saves and reloads
#[test]
fn a_workspace_keeps_only_a_valid_approval_mode_and_mac_grants_across_saves_and_reloads() {
    let (base, store) = harness(None);
    store
        .save_workspace(
            &ws("custom", "Custom", json!({ "approvalMode": "never", "macGrants": { "shell": true } })),
            None,
        )
        .unwrap();
    store
        .save_workspace(
            &ws("odd", "Odd", json!({ "approvalMode": "full", "macGrants": { "shell": "yes", "root": true } })),
            None,
        )
        .unwrap();
    let restart = || {
        let s = base.stores();
        s.ensure_migrated();
        s
    };
    let reloaded = restart();
    let custom = reloaded.get_workspace("custom").unwrap().unwrap();
    assert_eq!(custom.get("approvalMode"), Some(&json!("never")));
    assert_eq!(custom.get("macGrants"), Some(&json!({ "shell": true })));
    let odd = reloaded.get_workspace("odd").unwrap();
    assert!(!has(&odd, "approvalMode"));
    assert!(!has(&odd, "macGrants"));
    let mut plain = custom;
    plain.as_object_mut().unwrap().remove("approvalMode");
    plain.as_object_mut().unwrap().remove("macGrants");
    reloaded.save_workspace(&plain, None).unwrap();
    let cleared = restart().get_workspace("custom").unwrap();
    assert!(!has(&cleared, "approvalMode"));
    assert!(!has(&cleared, "macGrants"));
}

/// ts: invalid settings JSON boots with defaults but remains read-only
#[test]
fn invalid_settings_json_boots_with_defaults_but_remains_read_only() {
    let (base, store) =
        harness(Some(json!({ "workspaces": [], "seeded": true, "aidenDirMigratedAt": 1_795_132_800_000_i64 })));
    let settings_file = base.user_data().join("settings.json");
    let broken = r#"{ "settings": { "keybindings": [broken] } }"#;
    fs::write(&settings_file, broken).unwrap();

    // `getSettings` layers its defaults over this document: the typo reads as no settings.
    assert_eq!(store.settings.load().unwrap(), json!({ "settings": {} }));
    let mut patch = aiden_json::Object::new();
    patch.insert("exaEnabled", true.into());
    let error = store.patch_settings(patch).unwrap_err();
    assert!(error.to_string().contains("does not parse"), "{error}");
    assert_eq!(fs::read_to_string(&settings_file).unwrap(), broken);
}

/// ts: launching the app does not destroy a portable file with a JSON typo
#[test]
fn launching_the_app_does_not_destroy_a_portable_file_with_a_json_typo() {
    let base = crate::support::Base::new("aiden-config-store-");
    fs::create_dir_all(base.portable_root()).unwrap();
    let hand_written = "{\n  \"providers\": [{ \"id\": \"custom:mine\" }],  <-- typo\n}";
    fs::write(base.portable_file(), hand_written).unwrap();

    let store = base.stores();
    assert_eq!(store.ensure_migrated(), Migration::Deferred);

    assert_eq!(fs::read_to_string(base.portable_file()).unwrap(), hand_written);
    // `portableConfigSafeForCredentialReconciliation()` is false: the stores stay read-only.
    assert!(!store.writable());
}

/// rust-only: managedWorktree preserves sourceWorkspaceId and parses legacy records without it
#[test]
fn a_managed_worktree_keeps_its_source_workspace_id_and_legacy_records_read_without_one() {
    let (base, store) = harness(None);
    for (id, source) in [("linked", Some("ws-source")), ("legacy", None), ("blank", Some("   "))] {
        let mut managed = json!({
            "repositoryPath": "/repos/project", "worktreePath": "/worktrees/x", "branch": "feat/x",
            "createdFromHead": "a".repeat(40),
        });
        if let (Some(source), Some(fields)) = (source, managed.as_object_mut()) {
            fields.insert("sourceWorkspaceId", source.into());
        }
        store
            .save_workspace(&ws(id, id, json!({ "folderPath": "/worktrees/x", "managedWorktree": managed })), None)
            .unwrap();
    }
    let reloaded = base.stores();
    let source = |id: &str| {
        let workspace = reloaded.get_workspace(id).unwrap().unwrap();
        let managed = workspace.get("managedWorktree").unwrap();
        assert_eq!(managed.get("repositoryPath").and_then(Value::as_str), Some("/repos/project"), "{id}");
        managed.get("sourceWorkspaceId").cloned()
    };
    assert_eq!(source("linked"), Some("ws-source".into()));
    assert_eq!(source("legacy"), None);
    assert_eq!(source("blank"), None);
}
