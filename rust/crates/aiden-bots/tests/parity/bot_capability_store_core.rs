//! port-of: main/services/bot-capability-store-core.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};

use serde_json::{Value, json};

use aiden_bots::capability::bindings::{
    BindBotCustomSelectionInput, BindBotProviderModelInput, bind_bot_custom_selection, bind_bot_provider_model,
    create_bot_capability_opaque_id_mint,
};
use aiden_bots::capability::catalog_core::{
    BotCapabilityCatalogSnapshot, build_bot_capability_catalog_snapshot_from_value,
};
use aiden_bots::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotCustomSelection, BotFileScopeKind, BotNoticeStatus, base64url_no_pad,
    parse_bot_custom_selection,
};
use aiden_bots::capability::store_core::{
    AssertAuthorityBindingsCurrentInput, BotCapabilityCoreDependencies, BotCapabilityRevisionKind,
    BotCapabilityStateEditor, BotNoticeRevokePolicy, CreateBotPolicyInput, CreateChatPolicyInput,
    MigrateLegacyBotsInput, UpdateBotPolicyInput, UpdateChatPolicyInput, bot_capability_state_to_value,
    empty_bot_capability_state, parse_bot_capability_state, project_bot_access_view, project_bot_chat_access_view,
    project_bot_notice_status, revoke_bot_notice_audience,
};

use crate::capability_support::digest;

fn inventory() -> Value {
    let connections: Vec<Value> = ["Mail", "Calendar"]
        .into_iter()
        .map(|label| {
            json!({
                "sourceId": format!("private-{}", label.to_lowercase()),
                "label": label,
                "available": true,
                "connectionFingerprint": digest(&format!("connection-{label}")),
                "tools": [{
                    "name": format!("{}_tool", label.to_lowercase()),
                    "inputSchemaFingerprint": digest(&format!("input-{label}")),
                    "outputSchemaFingerprint": digest(&format!("output-{label}")),
                    "effect": "mutating",
                    "effectFingerprint": digest(&format!("effect-{label}"))
                }]
            })
        })
        .collect();
    let skills: Vec<Value> = ["Writing", "Review"]
        .into_iter()
        .map(|label| {
            json!({
                "sourceId": format!("private-{}", label.to_lowercase()),
                "label": label,
                "available": true,
                "identityFingerprint": digest(&format!("identity-{label}")),
                "contentFingerprint": digest(&format!("content-{label}"))
            })
        })
        .collect();
    let other_capabilities: Vec<Value> = ["web", "schedules"]
        .into_iter()
        .map(|kind| {
            json!({
                "kind": kind,
                "label": if kind == "web" { "Web" } else { "Schedules" },
                "available": true,
                "capabilityFingerprint": digest(&format!("capability-{kind}"))
            })
        })
        .collect();
    json!({
        "providers": [{
            "sourceId": "private-provider",
            "label": "Provider",
            "available": true,
            "connectionFingerprint": digest("provider"),
            "models": [
                { "sourceId": "private-model", "label": "Model", "available": true, "modelFingerprint": digest("model") },
                { "sourceId": "private-model-next", "label": "Model Next", "available": true, "supportsImages": true, "modelFingerprint": digest("model-next") }
            ]
        }],
        "fileScopes": [
            { "sourceId": "private-full", "label": "Full Mac", "available": true, "kind": "full_mac", "scopeFingerprint": digest("full") },
            { "sourceId": "private-home", "label": "Bot folder", "available": true, "kind": "bot_home", "scopeFingerprint": digest("home") },
            { "sourceId": "private-chosen", "label": "Chosen folder", "available": true, "kind": "approved_location", "scopeFingerprint": digest("chosen") }
        ],
        "shell": { "available": true, "shellFingerprint": digest("shell") },
        "connections": connections,
        "skills": skills,
        "otherCapabilities": other_capabilities
    })
}

fn snapshot_for(value: &Value) -> BotCapabilityCatalogSnapshot {
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    build_bot_capability_catalog_snapshot_from_value(value, BotNoticeStatus::Pending, &mint).unwrap()
}

fn snapshot() -> BotCapabilityCatalogSnapshot {
    snapshot_for(&inventory())
}

fn catalog_copy(
    current: &BotCapabilityCatalogSnapshot,
    revision: Option<&str>,
) -> aiden_bots::capability::shared::BotCapabilityCatalog {
    let mut catalog = current.catalog.clone();
    if let Some(revision) = revision {
        catalog.revision = revision.to_owned();
    }
    catalog
}

fn selection(current: &BotCapabilityCatalogSnapshot) -> BotCustomSelection {
    let home = current.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap();
    let chosen =
        current.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::ApprovedLocation).unwrap();
    BotCustomSelection {
        provider_id: current.catalog.providers[0].id.clone(),
        model_id: current.catalog.providers[0].models[0].id.clone(),
        file_scope_ids: vec![home.id.clone(), chosen.id.clone()],
        shell_enabled: true,
        connection_ids: current.catalog.connections.iter().map(|c| c.id.clone()).collect(),
        skill_ids: current.catalog.skills.iter().map(|s| s.id.clone()).collect(),
        other_capability_ids: current.catalog.other_capabilities.iter().map(|o| o.id.clone()).collect(),
    }
}

fn selection_for_model(current: &BotCapabilityCatalogSnapshot, index: usize) -> BotCustomSelection {
    let mut custom = selection(current);
    custom.model_id = current.catalog.providers[0].models[index].id.clone();
    custom
}

fn bind(
    current: &BotCapabilityCatalogSnapshot,
    custom: &BotCustomSelection,
) -> aiden_bots::capability::bindings::BoundBotCustomSelection {
    let value = serde_json::to_value(custom).unwrap();
    bind_bot_custom_selection(&BindBotCustomSelectionInput {
        selection: &value,
        catalog_revision: &current.catalog.revision,
        snapshot: current,
        retained_binding: None,
    })
    .unwrap()
}

fn model_binding(
    current: &BotCapabilityCatalogSnapshot,
    index: usize,
) -> aiden_bots::capability::bindings::BoundBotProviderModel {
    bind(current, &selection_for_model(current, index)).provider
}

fn access_full(catalog_revision: &str) -> Value {
    json!({ "accessMode": "full", "catalogRevision": catalog_revision, "confirmedForeground": true })
}

fn access_custom(catalog_revision: &str, custom: &BotCustomSelection) -> Value {
    json!({ "accessMode": "custom", "catalogRevision": catalog_revision, "custom": custom })
}

fn acknowledgement(decision: &str) -> Value {
    json!({ "version": BOT_FULL_ACCESS_NOTICE_VERSION, "decision": decision, "confirmedForeground": true })
}

struct Fixture {
    editor: BotCapabilityStateEditor,
}

fn fixture() -> Fixture {
    let timestamp = Arc::new(AtomicI64::new(1_000));
    let incarnation = Arc::new(AtomicU64::new(0));
    let deps = BotCapabilityCoreDependencies::new(
        move || timestamp.fetch_add(1, Ordering::SeqCst) + 1,
        |kind: BotCapabilityRevisionKind, sequence| format!("revision:{}:{sequence}", kind.as_str()),
        move || {
            let value = incarnation.fetch_add(1, Ordering::SeqCst) + 1;
            base64url_no_pad(&[value as u8; 32])
        },
    );
    Fixture { editor: BotCapabilityStateEditor::new(empty_bot_capability_state(), deps) }
}

fn create_full(
    editor: &mut BotCapabilityStateEditor,
    current: &BotCapabilityCatalogSnapshot,
    bot_id: &str,
) -> aiden_bots::capability::shared::BotAccessView {
    editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id,
            catalog: &current.catalog,
            access: &access_full(&current.catalog.revision),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap()
}

/// ts: strict Custom parsing rejects smuggled bindings, paths, duplicates, and malformed Unicode
#[test]
fn strict_custom_parsing_rejects_smuggled_bindings_paths_duplicates_and_malformed_unicode() {
    let current = snapshot();
    let base = selection(&current);
    let mut smuggled = serde_json::to_value(&base).unwrap();
    smuggled["fingerprint"] = json!("secret");
    assert!(parse_bot_custom_selection(&smuggled).is_err());
    let mut pathy = serde_json::to_value(&base).unwrap();
    pathy["connectionIds"] = json!(["../../secret"]);
    assert!(parse_bot_custom_selection(&pathy).is_err());
    let mut duplicate = serde_json::to_value(&base).unwrap();
    duplicate["skillIds"] = json!(["skill:write", "skill:write"]);
    assert!(parse_bot_custom_selection(&duplicate).is_err());
    // Rust strings are always well-formed Unicode; the nearest rejected malformed identity is empty.
    let mut malformed = serde_json::to_value(&base).unwrap();
    malformed["providerId"] = json!("");
    assert!(parse_bot_custom_selection(&malformed).is_err());
}

/// ts: Bot delete removes its policy and chat reductions, leaves other Bots, and is idempotent
#[test]
fn bot_delete_removes_its_policy_and_chat_reductions_leaves_other_bots_and_is_idempotent() {
    let mut fixture = fixture();
    let current = snapshot();
    let doomed = create_full(&mut fixture.editor, &current, "bot:doomed");
    fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:doomed",
            bot_id: &doomed.bot_id,
            expected_bot_policy_revision: &doomed.revision,
            catalog: &current.catalog,
            custom: None,
        })
        .unwrap();
    let kept = create_full(&mut fixture.editor, &current, "bot:kept");
    fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:kept",
            bot_id: &kept.bot_id,
            expected_bot_policy_revision: &kept.revision,
            catalog: &current.catalog,
            custom: None,
        })
        .unwrap();
    assert_eq!(fixture.editor.delete_bot_authority("bot:doomed").unwrap(), true);
    assert!(project_bot_access_view(&fixture.editor.state, "bot:doomed").is_err());
    assert!(project_bot_chat_access_view(&fixture.editor.state, "chat:doomed").is_err());
    assert_eq!(project_bot_access_view(&fixture.editor.state, "bot:kept").unwrap().bot_id, "bot:kept");
    assert_eq!(project_bot_chat_access_view(&fixture.editor.state, "chat:kept").unwrap().bot_id, "bot:kept");
    assert_eq!(
        fixture.editor.audit_bot_inventory(&["bot:kept".to_owned()]).unwrap().orphaned_bot_ids,
        Vec::<String>::new()
    );
    assert_eq!(fixture.editor.delete_bot_authority("bot:doomed").unwrap(), false);
}

/// ts: Custom policy bindings are mandatory, private in projections, strict on disk, and drift-aware
#[test]
fn custom_policy_bindings_are_mandatory_private_in_projections_strict_on_disk_and_drift_aware() {
    let mut fixture = fixture();
    let current = snapshot();
    let custom = selection(&current);
    let error = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:unbound",
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &custom),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap_err();
    assert!(error.to_string().contains("exact main-owned binding"), "{error}");
    assert_eq!(fixture.editor.state.sequence, 0);
    let bound = bind(&current, &custom);
    let view = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:one",
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &custom),
            binding: Some(&bound),
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap();
    let public_json = serde_json::to_string(&view).unwrap().to_lowercase();
    for forbidden in ["binding", "sourceid", "fingerprint", "private-"] {
        assert!(!public_json.contains(forbidden), "{forbidden}");
    }
    fixture
        .editor
        .assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
            bot_id: "bot:one",
            chat_id: None,
            snapshot: &current,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let mut changed_inventory = inventory();
    changed_inventory["skills"][0]["contentFingerprint"] = json!(digest("changed-skill-content"));
    let drifted = snapshot_for(&changed_inventory);
    assert!(
        fixture
            .editor
            .assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
                bot_id: "bot:one",
                chat_id: None,
                snapshot: &drifted,
                skills_enabled: None,
                routine_model_grant: None,
            })
            .is_err()
    );
    fixture
        .editor
        .assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
            bot_id: "bot:one",
            chat_id: None,
            snapshot: &drifted,
            skills_enabled: Some(false),
            routine_model_grant: None,
        })
        .unwrap();
    let mut future = bot_capability_state_to_value(&fixture.editor.state);
    future["policies"][0]["binding"]["version"] = json!(99);
    assert!(parse_bot_capability_state(&future).is_err());
    let mut corrupt = bot_capability_state_to_value(&fixture.editor.state);
    corrupt["policies"][0]["binding"]["provider"]["connectionFingerprint"] = json!("0".repeat(64));
    let error = parse_bot_capability_state(&corrupt).unwrap_err();
    assert!(error.to_string().contains("private facts"), "{error}");
}

/// ts: legacy migration writes explicit Full records once and never repairs a later missing record as Full
#[test]
fn legacy_migration_writes_explicit_full_records_once_and_never_repairs_a_later_missing_record_as_full() {
    let mut fixture = fixture();
    let current = snapshot();
    let revision = current.catalog.revision.clone();
    let bots = vec!["bot:legacy-a".to_owned(), "bot:legacy-b".to_owned()];
    let migrated = fixture
        .editor
        .migrate_legacy_bots_to_full(&MigrateLegacyBotsInput {
            bot_ids: &bots,
            archived_bot_ids: None,
            chats: None,
            catalog_revision: &revision,
            confirmed_explicit_full: true,
        })
        .unwrap();
    assert_eq!(migrated.iter().map(|view| view.access_mode.clone()).collect::<Vec<_>>(), vec!["full", "full"]);
    assert!(fixture.editor.state.policies.iter().all(|policy| policy.access_mode == "full"));
    assert!(fixture.editor.state.policies.iter().all(|policy| policy.web_search_enabled == Some(false)));
    assert!(fixture.editor.state.legacy_migration.is_some());
    let second = fixture
        .editor
        .migrate_legacy_bots_to_full(&MigrateLegacyBotsInput {
            bot_ids: &bots,
            archived_bot_ids: None,
            chats: None,
            catalog_revision: &revision,
            confirmed_explicit_full: true,
        })
        .unwrap();
    assert_eq!(second, migrated);
    fixture.editor.state.policies.retain(|policy| policy.bot_id != "bot:legacy-b");
    let error = fixture
        .editor
        .migrate_legacy_bots_to_full(&MigrateLegacyBotsInput {
            bot_ids: &bots,
            archived_bot_ids: None,
            chats: None,
            catalog_revision: &revision,
            confirmed_explicit_full: true,
        })
        .unwrap_err();
    assert!(error.to_string().contains("already sealed"), "{error}");
    assert!(!fixture.editor.audit_bot_inventory(&bots).unwrap().complete);
}

/// ts: Full Bot Web Search is a durable explicit grant and legacy omission normalizes closed
#[test]
fn full_bot_web_search_is_a_durable_explicit_grant_and_legacy_omission_normalizes_closed() {
    let mut fixture = fixture();
    let current = snapshot();
    let access = json!({
        "accessMode": "full",
        "catalogRevision": current.catalog.revision,
        "confirmedForeground": true,
        "webSearchEnabled": true,
    });
    let created = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:web-authority",
            catalog: &current.catalog,
            access: &access,
            binding: None,
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap();
    let granted = fixture.editor.state.policies.iter().find(|policy| policy.bot_id == created.bot_id).unwrap();
    assert_eq!(granted.access_mode, "full");
    assert_eq!(granted.web_search_enabled, Some(true));
    let revoked = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: &created.bot_id,
            expected_revision: &created.revision,
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "webSearchEnabled": false,
            }),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap();
    assert!(revoked.narrowed);
    assert!(revoked.authority_changed);
    assert_eq!(fixture.editor.state.policies[0].web_search_enabled, Some(false));
    let mut legacy = bot_capability_state_to_value(&fixture.editor.state);
    legacy["policies"][0].as_object_mut().unwrap().remove("webSearchEnabled");
    let normalized = parse_bot_capability_state(&legacy).unwrap();
    assert_eq!(normalized.policies[0].web_search_enabled, Some(false));
}

/// ts: legacy migration atomically seals historical chat policies and never widens a lost reduction
#[test]
fn legacy_migration_atomically_seals_historical_chat_policies_and_never_widens_a_lost_reduction() {
    let mut fixture = fixture();
    let current = snapshot();
    let bots = vec!["bot:legacy".to_owned()];
    let chats = vec![("chat:legacy".to_owned(), "bot:legacy".to_owned())];
    let revision = current.catalog.revision.clone();
    fixture
        .editor
        .migrate_legacy_bots_to_full(&MigrateLegacyBotsInput {
            bot_ids: &bots,
            archived_bot_ids: None,
            chats: Some(&chats),
            catalog_revision: &revision,
            confirmed_explicit_full: true,
        })
        .unwrap();
    assert_eq!(fixture.editor.state.policies[0].access_mode, "full");
    assert_eq!(fixture.editor.state.chats[0].mode, "inherit");
    assert!(fixture.editor.state.legacy_migration.is_some());
    fixture.editor.state.chats.clear();
    let error = fixture
        .editor
        .migrate_legacy_bots_to_full(&MigrateLegacyBotsInput {
            bot_ids: &bots,
            archived_bot_ids: None,
            chats: Some(&chats),
            catalog_revision: &revision,
            confirmed_explicit_full: true,
        })
        .unwrap_err();
    assert!(error.to_string().contains("already sealed"), "{error}");
}

/// ts: missing, old, future, rolled-back, duplicate, and widening stored state fails closed
#[test]
fn missing_old_future_rolled_back_duplicate_and_widening_stored_state_fails_closed() {
    assert!(parse_bot_capability_state(&Value::Null).is_err());
    let mut old = bot_capability_state_to_value(&empty_bot_capability_state());
    old["version"] = json!(1);
    assert!(parse_bot_capability_state(&old).is_err());
    let mut future = bot_capability_state_to_value(&empty_bot_capability_state());
    future["version"] = json!(99);
    assert!(parse_bot_capability_state(&future).is_err());

    let mut fixture = fixture();
    let current = snapshot();
    let bot_custom = selection(&current);
    let bound = bind(&current, &bot_custom);
    let bot = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:one",
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &bot_custom),
            binding: Some(&bound),
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap();
    let mail_id = current.catalog.connections[0].id.clone();
    let calendar_id = current.catalog.connections[1].id.clone();
    let mut chat_custom = selection(&current);
    chat_custom.connection_ids = vec![mail_id.clone()];
    let chat = fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:one",
            bot_id: "bot:one",
            expected_bot_policy_revision: &bot.revision,
            catalog: &current.catalog,
            custom: Some(&serde_json::to_value(&chat_custom).unwrap()),
        })
        .unwrap();
    assert!(!chat.revision.is_empty());

    let mut rollback = bot_capability_state_to_value(&fixture.editor.state);
    rollback["sequence"] = json!(0);
    assert!(parse_bot_capability_state(&rollback).unwrap_err().to_string().contains("revision history"));
    let mut duplicate = bot_capability_state_to_value(&fixture.editor.state);
    let first_policy = duplicate["policies"][0].clone();
    duplicate["policies"].as_array_mut().unwrap().push(first_policy);
    assert!(parse_bot_capability_state(&duplicate).unwrap_err().to_string().contains("duplicate Bot"));
    let mut widened = bot_capability_state_to_value(&fixture.editor.state);
    widened["chats"][0]["custom"]["connectionIds"].as_array_mut().unwrap().push(json!(calendar_id));
    let mut narrow_custom = selection(&current);
    narrow_custom.connection_ids = vec![mail_id];
    let narrow_binding = bind(&current, &narrow_custom);
    widened["policies"][0]["custom"] = serde_json::to_value(&narrow_custom).unwrap();
    widened["policies"][0]["binding"] = serde_json::to_value(&narrow_binding).unwrap();
    assert!(parse_bot_capability_state(&widened).unwrap_err().to_string().contains("exceeds its stored"));
}

/// ts: catalog and optimistic revisions are exact and forged chat widening is rejected
#[test]
fn catalog_and_optimistic_revisions_are_exact_and_forged_chat_widening_is_rejected() {
    let mut fixture = fixture();
    let current = snapshot();
    let bot_custom = selection(&current);
    let bound = bind(&current, &bot_custom);
    let bot = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:one",
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &bot_custom),
            binding: Some(&bound),
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap();
    let other_catalog = catalog_copy(&current, Some("catalog:other"));
    let error = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: &bot.revision,
            catalog: &other_catalog,
            access: &access_full(&current.catalog.revision),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap_err();
    assert!(matches!(error, aiden_bots::capability::shared::CapabilityError::CatalogConflict(_)));
    let error = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: "revision:stale",
            catalog: &current.catalog,
            access: &access_full(&current.catalog.revision),
            binding: None,
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap_err();
    assert!(matches!(error, aiden_bots::capability::shared::CapabilityError::RevisionConflict(_)));
    let mail_id = current.catalog.connections[0].id.clone();
    let mut chat_custom = selection(&current);
    chat_custom.shell_enabled = false;
    chat_custom.connection_ids = vec![mail_id];
    let chat = fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:one",
            bot_id: "bot:one",
            expected_bot_policy_revision: &bot.revision,
            catalog: &current.catalog,
            custom: Some(&serde_json::to_value(&chat_custom).unwrap()),
        })
        .unwrap();
    let unknown = json!({
        "mode": "custom",
        "catalogRevision": current.catalog.revision,
        "expectedBotPolicyRevision": bot.revision,
        "custom": {
            "providerId": bot_custom.provider_id,
            "modelId": bot_custom.model_id,
            "fileScopeIds": bot_custom.file_scope_ids,
            "shellEnabled": false,
            "connectionIds": ["connection:unknown"],
            "skillIds": bot_custom.skill_ids,
            "otherCapabilityIds": bot_custom.other_capability_ids,
        }
    });
    let error = fixture
        .editor
        .update_chat_policy(&UpdateChatPolicyInput {
            chat_id: "chat:one",
            expected_revision: &chat.revision,
            catalog: &current.catalog,
            access: &unknown,
        })
        .unwrap_err();
    assert!(error.to_string().contains("unavailable connection"), "{error}");
    let mut narrowed_custom = selection(&current);
    narrowed_custom.shell_enabled = false;
    narrowed_custom.connection_ids.clear();
    let narrowed_binding = bind(&current, &narrowed_custom);
    let narrow_bot = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: &bot.revision,
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &narrowed_custom),
            binding: Some(&narrowed_binding),
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap();
    assert!(narrow_bot.narrowed);
    assert_eq!(narrow_bot.narrowed_chats.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(), vec!["chat:one"]);
    let reduced_view = project_bot_chat_access_view(&fixture.editor.state, "chat:one").unwrap();
    assert_eq!(reduced_view.mode, "custom");
    let reduced = reduced_view.custom.unwrap();
    assert_eq!(reduced.connection_ids, Vec::<String>::new());
    assert_eq!(reduced.shell_enabled, false);
}

/// ts: Full model authority bumps revisions and rebases only the canonical reduced chat
#[test]
fn full_model_authority_bumps_revisions_and_rebases_only_the_canonical_reduced_chat() {
    let mut fixture = fixture();
    let current = snapshot();
    let initial_selection = selection_for_model(&current, 0);
    let bound0 = bind(&current, &initial_selection);
    let initial = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:model-owner",
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": initial_selection.provider_id,
                "modelId": initial_selection.model_id,
            }),
            binding: None,
            model_binding: Some(&bound0.provider),
            vision_model_binding: None,
        })
        .unwrap();
    let mail_id = current.catalog.connections[0].id.clone();
    let writing_id = current.catalog.skills[0].id.clone();
    let mut reduced = selection_for_model(&current, 0);
    reduced.shell_enabled = false;
    reduced.connection_ids = vec![mail_id.clone()];
    reduced.skill_ids = vec![writing_id.clone()];
    reduced.other_capability_ids.clear();
    let canonical = fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:canonical",
            bot_id: &initial.bot_id,
            expected_bot_policy_revision: &initial.revision,
            catalog: &current.catalog,
            custom: Some(&serde_json::to_value(&reduced).unwrap()),
        })
        .unwrap();
    let legacy = fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:legacy",
            bot_id: &initial.bot_id,
            expected_bot_policy_revision: &initial.revision,
            catalog: &current.catalog,
            custom: Some(&serde_json::to_value(&reduced).unwrap()),
        })
        .unwrap();
    let legacy_before = fixture.editor.state.chats.iter().find(|chat| chat.chat_id == legacy.chat_id).unwrap().clone();
    let next_selection = selection_for_model(&current, 1);
    let next_binding = model_binding(&current, 1);
    let updated = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: &initial.bot_id,
            expected_revision: &initial.revision,
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": next_selection.provider_id,
                "modelId": next_selection.model_id,
            }),
            binding: None,
            model_binding: Some(&next_binding),
            vision_model_binding: None,
            canonical_chat_id: Some("chat:canonical"),
        })
        .unwrap();
    assert!(updated.authority_changed);
    assert_ne!(updated.view.revision, initial.revision);
    assert_ne!(updated.view.policy_epoch, initial.policy_epoch);
    assert_eq!(
        updated.narrowed_chats.iter().map(|(id, _)| id.as_str()).collect::<Vec<_>>(),
        vec![canonical.chat_id.as_str()]
    );
    let model_authority = fixture.editor.get_bot_model_authority(&initial.bot_id).unwrap().unwrap();
    assert_eq!(model_authority.selection.provider_id, next_selection.provider_id);
    assert_eq!(model_authority.selection.model_id, next_selection.model_id);
    let canonical_after = project_bot_chat_access_view(&fixture.editor.state, &canonical.chat_id).unwrap();
    assert_eq!(canonical_after.mode, "custom");
    let canonical_custom = canonical_after.custom.unwrap();
    assert_eq!(canonical_custom.provider_id, next_selection.provider_id);
    assert_eq!(canonical_custom.model_id, next_selection.model_id);
    assert_eq!(canonical_custom.shell_enabled, false);
    assert_eq!(canonical_custom.connection_ids, vec![mail_id]);
    assert_eq!(canonical_custom.skill_ids, vec![writing_id]);
    assert_eq!(canonical_custom.other_capability_ids, Vec::<String>::new());
    assert_ne!(canonical_after.revision, canonical.revision);
    assert_eq!(
        fixture.editor.state.chats.iter().find(|chat| chat.chat_id == canonical.chat_id).unwrap().policy_epoch,
        2
    );
    assert_eq!(fixture.editor.state.chats.iter().find(|chat| chat.chat_id == legacy.chat_id).unwrap(), &legacy_before);
    fixture
        .editor
        .assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
            bot_id: &initial.bot_id,
            chat_id: Some(&canonical.chat_id),
            snapshot: &current,
            skills_enabled: None,
            routine_model_grant: None,
        })
        .unwrap();
    let mut changed_inventory = inventory();
    changed_inventory["providers"][0]["connectionFingerprint"] = json!(digest("provider-credentials-changed"));
    let changed_snapshot = snapshot_for(&changed_inventory);
    assert!(
        fixture
            .editor
            .assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
                bot_id: &initial.bot_id,
                chat_id: Some(&canonical.chat_id),
                snapshot: &changed_snapshot,
                skills_enabled: None,
                routine_model_grant: None,
            })
            .is_err()
    );
    parse_bot_capability_state(&bot_capability_state_to_value(&fixture.editor.state)).unwrap();
    let error = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: &initial.bot_id,
            expected_revision: &initial.revision,
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": initial_selection.provider_id,
                "modelId": initial_selection.model_id,
            }),
            binding: None,
            model_binding: Some(&bound0.provider),
            vision_model_binding: None,
            canonical_chat_id: Some(&canonical.chat_id),
        })
        .unwrap_err();
    assert!(matches!(error, aiden_bots::capability::shared::CapabilityError::RevisionConflict(_)));
}

/// ts: companion vision authority is exact, revisioned, preserved when omitted, and explicitly clearable
#[test]
fn companion_vision_authority_is_exact_revisioned_preserved_when_omitted_and_explicitly_clearable() {
    let mut fixture = fixture();
    let current = snapshot();
    let provider = &current.catalog.providers[0];
    let text_model = provider.models.iter().find(|model| model.supports_images != Some(true)).unwrap();
    let vision_model = provider.models.iter().find(|model| model.supports_images == Some(true)).unwrap();
    let mut primary = selection(&current);
    primary.model_id = text_model.id.clone();
    let mut vision = selection(&current);
    vision.model_id = vision_model.id.clone();
    let error = bind_bot_provider_model(&BindBotProviderModelInput {
        provider_id: &primary.provider_id,
        model_id: &primary.model_id,
        catalog_revision: &current.catalog.revision,
        snapshot: &current,
        require_images: Some(true),
    })
    .unwrap_err();
    assert!(error.to_string().contains("must support image input"), "{error}");
    let primary_binding = bind(&current, &primary).provider;
    let vision_binding = bind_bot_provider_model(&BindBotProviderModelInput {
        provider_id: &vision.provider_id,
        model_id: &vision.model_id,
        catalog_revision: &current.catalog.revision,
        snapshot: &current,
        require_images: Some(true),
    })
    .unwrap();
    let created = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:vision-companion",
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": primary.provider_id,
                "modelId": primary.model_id,
                "visionModel": { "providerId": vision.provider_id, "modelId": vision.model_id },
            }),
            binding: None,
            model_binding: Some(&primary_binding),
            vision_model_binding: Some(&vision_binding),
        })
        .unwrap();
    let authority = fixture.editor.get_bot_vision_model_authority(&created.bot_id).unwrap().unwrap();
    assert_eq!(authority.selection.provider_id, vision.provider_id);
    assert_eq!(authority.selection.model_id, vision.model_id);
    let mut lost_inventory = inventory();
    for model in lost_inventory["providers"][0]["models"].as_array_mut().unwrap() {
        if model["sourceId"] == "private-model-next" {
            model["supportsImages"] = json!(false);
        }
    }
    let lost_snapshot = snapshot_for(&lost_inventory);
    assert!(
        fixture
            .editor
            .assert_authority_bindings_current(&AssertAuthorityBindingsCurrentInput {
                bot_id: &created.bot_id,
                chat_id: None,
                snapshot: &lost_snapshot,
                skills_enabled: None,
                routine_model_grant: None,
            })
            .is_err()
    );
    let preserved = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: &created.bot_id,
            expected_revision: &created.revision,
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": primary.provider_id,
                "modelId": primary.model_id,
            }),
            binding: None,
            model_binding: Some(&primary_binding),
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap();
    assert!(!preserved.authority_changed);
    let preserved_authority = fixture.editor.get_bot_vision_model_authority(&created.bot_id).unwrap().unwrap();
    assert_eq!(preserved_authority.selection.provider_id, vision.provider_id);
    assert_eq!(preserved_authority.selection.model_id, vision.model_id);
    let cleared = fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: &created.bot_id,
            expected_revision: &preserved.view.revision,
            catalog: &current.catalog,
            access: &json!({
                "accessMode": "full",
                "catalogRevision": current.catalog.revision,
                "confirmedForeground": true,
                "providerId": primary.provider_id,
                "modelId": primary.model_id,
                "visionModel": null,
            }),
            binding: None,
            model_binding: Some(&primary_binding),
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap();
    assert!(cleared.authority_changed);
    assert_eq!(fixture.editor.get_bot_vision_model_authority(&created.bot_id).unwrap(), None);
}

/// ts: create rollback removes only an uncommitted identity policy and its impossible chats
#[test]
fn create_rollback_removes_only_an_uncommitted_identity_policy_and_its_impossible_chats() {
    let mut fixture = fixture();
    let current = snapshot();
    let first = create_full(&mut fixture.editor, &current, "bot:first");
    fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:first",
            bot_id: "bot:first",
            expected_bot_policy_revision: &first.revision,
            catalog: &current.catalog,
            custom: None,
        })
        .unwrap();
    create_full(&mut fixture.editor, &current, "bot:second");
    assert_eq!(fixture.editor.rollback_uncommitted_bot_policy("bot:missing", false).unwrap(), false);
    assert_eq!(fixture.editor.state.policies.len(), 2);
    let error = fixture.editor.rollback_uncommitted_bot_policy("bot:first", true).unwrap_err();
    assert!(error.to_string().contains("committed Bot identity"), "{error}");
    assert_eq!(fixture.editor.state.policies.len(), 2);
    assert_eq!(fixture.editor.rollback_uncommitted_bot_policy("bot:first", false).unwrap(), true);
    assert_eq!(
        fixture.editor.state.policies.iter().map(|policy| policy.bot_id.clone()).collect::<Vec<_>>(),
        vec!["bot:second"]
    );
    assert!(fixture.editor.state.chats.is_empty());
}

/// ts: a Custom chat cannot exceed its Bot even with otherwise valid catalog grants
#[test]
fn a_custom_chat_cannot_exceed_its_bot_even_with_otherwise_valid_catalog_grants() {
    let mut fixture = fixture();
    let current = snapshot();
    let mail_id = current.catalog.connections[0].id.clone();
    let calendar_id = current.catalog.connections[1].id.clone();
    let mut bot_custom = selection(&current);
    bot_custom.connection_ids = vec![mail_id.clone()];
    let bound = bind(&current, &bot_custom);
    let bot = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:one",
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &bot_custom),
            binding: Some(&bound),
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap();
    let mut wider = selection(&current);
    wider.connection_ids = vec![mail_id, calendar_id];
    let error = fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:one",
            bot_id: "bot:one",
            expected_bot_policy_revision: &bot.revision,
            catalog: &current.catalog,
            custom: Some(&serde_json::to_value(&wider).unwrap()),
        })
        .unwrap_err();
    assert!(matches!(error, aiden_bots::capability::shared::CapabilityError::Subset));
}

/// ts: a Full Mac Custom bot permits narrower home and chosen-location chats
#[test]
fn a_full_mac_custom_bot_permits_narrower_home_and_chosen_location_chats() {
    let mut fixture = fixture();
    let current = snapshot();
    let full_mac = current.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::FullMac).unwrap();
    let home = current.catalog.file_scopes.iter().find(|scope| scope.kind == BotFileScopeKind::BotHome).unwrap();
    let mut full_mac_custom = selection(&current);
    full_mac_custom.file_scope_ids = vec![full_mac.id.clone()];
    let full_mac_binding = bind(&current, &full_mac_custom);
    let bot = fixture
        .editor
        .create_bot_policy(&CreateBotPolicyInput {
            bot_id: "bot:full-mac",
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &full_mac_custom),
            binding: Some(&full_mac_binding),
            model_binding: None,
            vision_model_binding: None,
        })
        .unwrap();
    let chat_selection = selection(&current);
    fixture
        .editor
        .create_chat_policy(&CreateChatPolicyInput {
            chat_id: "chat:narrow-files",
            bot_id: "bot:full-mac",
            expected_bot_policy_revision: &bot.revision,
            catalog: &current.catalog,
            custom: Some(&serde_json::to_value(&chat_selection).unwrap()),
        })
        .unwrap();
    parse_bot_capability_state(&bot_capability_state_to_value(&fixture.editor.state)).unwrap();
    let mut narrowed_bot = selection(&current);
    narrowed_bot.file_scope_ids = vec![home.id.clone()];
    let narrowed_binding = bind(&current, &narrowed_bot);
    fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: "bot:full-mac",
            expected_revision: &bot.revision,
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &narrowed_bot),
            binding: Some(&narrowed_binding),
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap();
    let chat = project_bot_chat_access_view(&fixture.editor.state, "chat:narrow-files").unwrap();
    assert_eq!(chat.mode, "custom");
    assert_eq!(chat.custom.unwrap().file_scope_ids, vec![home.id.clone()]);
}

/// ts: notice acknowledgement is isolated by stable audience and action admission never shares it
#[test]
fn notice_acknowledgement_is_isolated_by_stable_audience_and_action_admission_never_shares_it() {
    let mut fixture = fixture();
    let current = snapshot();
    create_full(&mut fixture.editor, &current, "bot:one");
    assert!(fixture.editor.assert_bot_may_act("device:b", "bot:one", None).is_err());
    let accepted = fixture.editor.acknowledge_notice("device:a", &acknowledgement("continue_full"), false).unwrap();
    assert!(!accepted.requires_acknowledgement());
    assert!(project_bot_notice_status(&fixture.editor.state, "device:b").unwrap().requires_acknowledgement());
    fixture.editor.assert_bot_may_act("device:a", "bot:one", None).unwrap();
    assert!(fixture.editor.assert_bot_may_act("device:b", "bot:one", None).is_err());
    fixture.editor.acknowledge_notice("device:b", &acknowledgement("customize_first"), false).unwrap();
    assert!(fixture.editor.assert_bot_may_act("device:b", "bot:one", None).is_err());
    let current_view = project_bot_access_view(&fixture.editor.state, "bot:one").unwrap();
    let mut custom = selection(&current);
    custom.shell_enabled = false;
    let bound = bind(&current, &custom);
    fixture
        .editor
        .update_bot_policy(&UpdateBotPolicyInput {
            bot_id: "bot:one",
            expected_revision: &current_view.revision,
            catalog: &current.catalog,
            access: &access_custom(&current.catalog.revision, &custom),
            binding: Some(&bound),
            model_binding: None,
            vision_model_binding: None,
            canonical_chat_id: None,
        })
        .unwrap();
    fixture.editor.assert_bot_may_act("device:b", "bot:one", None).unwrap();
    fixture.editor.assert_bot_may_act("device:a", "bot:one", None).unwrap();
    assert_eq!(fixture.editor.revoke_notice_audience("device:a").unwrap(), true);
    assert!(project_bot_notice_status(&fixture.editor.state, "device:a").unwrap().requires_acknowledgement());
    assert!(fixture.editor.assert_bot_may_act("device:a", "bot:one", None).is_err());
    fixture.editor.assert_bot_may_act("device:b", "bot:one", None).unwrap();
}

/// ts: an app's revoke skips Bot notices only while Bot storage waits for repair
#[test]
fn an_apps_revoke_skips_bot_notices_only_while_bot_storage_waits_for_repair() {
    let unavailable = || {
        Err(aiden_bots::capability::shared::CapabilityError::Unavailable(
            aiden_bots::capability::errors::BotCapabilityUnavailableError::new().message,
        ))
    };
    let skipped = std::cell::Cell::new(0);
    revoke_bot_notice_audience(unavailable, BotNoticeRevokePolicy::WhenAvailable, || skipped.set(skipped.get() + 1))
        .unwrap();
    assert_eq!(skipped.get(), 1);
    assert!(
        revoke_bot_notice_audience(unavailable, BotNoticeRevokePolicy::Required, || skipped.set(skipped.get() + 1))
            .is_err()
    );
    let disk_full = || Err(aiden_bots::capability::shared::CapabilityError::Message("disk full".to_owned()));
    let error =
        revoke_bot_notice_audience(disk_full, BotNoticeRevokePolicy::WhenAvailable, || skipped.set(skipped.get() + 1))
            .unwrap_err();
    assert!(error.to_string().contains("disk full"));
    assert_eq!(skipped.get(), 1);
    let cleared = std::cell::Cell::new(0);
    revoke_bot_notice_audience(
        || {
            cleared.set(cleared.get() + 1);
            Ok(())
        },
        BotNoticeRevokePolicy::Required,
        || skipped.set(skipped.get() + 1),
    )
    .unwrap();
    assert_eq!(cleared.get(), 1);
    assert_eq!(skipped.get(), 1);
}
