//! port-of: main/services/bot-capability-catalog-core.test.ts

use aiden_shared::private_wire_keys::BASE_PRIVATE_WIRE_KEYS;
use serde_json::{Value, json};

use aiden_bots::capability::bindings::create_bot_capability_opaque_id_mint;
use aiden_bots::capability::catalog_core::{
    BOT_CAPABILITY_CATALOG_MAX_PUBLIC_BYTES, ClosureOpaqueIdMint, FinalizeBotCapabilityCatalogInput,
    assert_safe_bot_capability_catalog_projection_value, build_bot_capability_catalog_snapshot_from_value,
    finalize_bot_capability_catalog,
};
use aiden_bots::capability::shared::{
    BotCapabilityOption, BotFileScopeKind, BotFileScopeOption, BotModelOption, BotNoticeStatus, BotProviderOption,
};

use crate::capability_support::digest;

fn notice() -> BotNoticeStatus {
    BotNoticeStatus::Pending
}

fn inventory() -> Value {
    json!({
        "providers": [{
            "sourceId": "provider.internal.primary",
            "label": "Aiden Cloud",
            "available": true,
            "connectionFingerprint": digest("provider-connection"),
            "models": [
                {
                    "sourceId": "model/internal/large",
                    "label": "Aiden Large",
                    "available": true,
                    "modelFingerprint": digest("model-large")
                },
                {
                    "sourceId": "model/internal/small",
                    "label": "Aiden Small",
                    "available": false,
                    "modelFingerprint": digest("model-small")
                }
            ]
        }],
        "fileScopes": [
            {
                "sourceId": "files.private-full",
                "label": "Full Mac",
                "description": "Files in locations your Mac lets Aiden access.",
                "available": true,
                "kind": "full_mac",
                "scopeFingerprint": digest("full-file-policy")
            },
            {
                "sourceId": "files.private-home",
                "label": "Bot folder",
                "description": "Files in this bot's private Aiden folder.",
                "available": true,
                "kind": "bot_home",
                "scopeFingerprint": digest("bot-home-policy")
            },
            {
                "sourceId": "root.internal.documents",
                "label": "Documents",
                "available": true,
                "kind": "approved_location",
                "scopeFingerprint": digest("private-root-device-inode-and-policy")
            }
        ],
        "shell": { "available": true, "shellFingerprint": digest("shell-policy") },
        "connections": [{
            "sourceId": "mcp.internal.calendar",
            "label": "Calendar",
            "description": "Use the configured Calendar connection.",
            "available": true,
            "connectionFingerprint": digest("mcp-config-and-credential-revision"),
            "tools": [
                {
                    "name": "list_events",
                    "inputSchemaFingerprint": digest("list-input-schema"),
                    "outputSchemaFingerprint": digest("list-output-schema"),
                    "effect": "read",
                    "effectFingerprint": digest("read-effect")
                },
                {
                    "name": "create_event",
                    "inputSchemaFingerprint": digest("create-input-schema"),
                    "outputSchemaFingerprint": digest("create-output-schema"),
                    "effect": "mutating",
                    "effectFingerprint": digest("conservative-mutation-effect")
                }
            ]
        }],
        "skills": [{
            "sourceId": "skill.stable.research",
            "label": "Research brief",
            "description": "Prepare a concise research brief.",
            "available": true,
            "identityFingerprint": digest("skill-identity-without-path"),
            "contentFingerprint": digest("exact-private-skill-content")
        }],
        "otherCapabilities": [
            {
                "kind": "web",
                "label": "Web",
                "description": "Find current public information online.",
                "available": true,
                "capabilityFingerprint": digest("web-runtime-policy")
            },
            {
                "kind": "computer_use",
                "label": "Computer Use",
                "available": false,
                "capabilityFingerprint": digest("computer-use-runtime-policy")
            }
        ]
    })
}

fn snapshot_with(value: &Value) -> Value {
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let result = build_bot_capability_catalog_snapshot_from_value(value, notice(), &mint).unwrap();
    serde_json::to_value(&result).unwrap()
}

/// ts: catalog projects only bounded public data and includes explicit Full Mac
#[test]
fn catalog_projects_only_bounded_public_data_and_includes_explicit_full_mac() {
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let result = build_bot_capability_catalog_snapshot_from_value(&inventory(), notice(), &mint).unwrap();
    assert_eq!(result.catalog.file_scopes[0].kind, BotFileScopeKind::FullMac);
    assert_eq!(result.catalog.file_scopes[1].kind, BotFileScopeKind::BotHome);
    assert!(result.catalog.file_scopes.iter().any(|scope| scope.kind == BotFileScopeKind::ApprovedLocation));
    let revision = result.catalog.revision.clone();
    assert!(revision.starts_with("bot_catalog_"));
    assert_eq!(revision.len(), "bot_catalog_".len() + 64);
    assert!(revision["bot_catalog_".len()..].bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    assert_safe_bot_capability_catalog_projection_value(&serde_json::to_value(&result.catalog).unwrap()).unwrap();
    let public_json = serde_json::to_string(&result.catalog).unwrap();
    for private_value in [
        "provider.internal.primary",
        "model/internal/large",
        "mcp.internal.calendar",
        "root.internal.documents",
        "skill.stable.research",
        digest("exact-private-skill-content").as_str(),
        "create_event",
    ] {
        assert!(!public_json.contains(private_value), "{private_value}");
    }
    let lower = public_json.to_lowercase();
    for forbidden_key in ["fingerprint", "path", "credential", "tools"] {
        assert!(!lower.contains(&format!("\"{forbidden_key}\"")), "{forbidden_key}");
    }
}

/// ts: catalog revision and opaque ids are deterministic independent of inventory ordering
#[test]
fn catalog_revision_and_opaque_ids_are_deterministic_independent_of_inventory_ordering() {
    let first = snapshot_with(&inventory());
    let mut reordered = inventory();
    reordered["providers"][0]["models"].as_array_mut().unwrap().reverse();
    reordered["fileScopes"].as_array_mut().unwrap().reverse();
    reordered["otherCapabilities"].as_array_mut().unwrap().reverse();
    let second = snapshot_with(&reordered);
    assert_eq!(second["catalog"], first["catalog"]);

    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let accepted = build_bot_capability_catalog_snapshot_from_value(
        &reordered,
        BotNoticeStatus::Acknowledged {
            accepted_at: "2026-08-23T14:00:00.000Z".to_owned(),
            accepted_decision: aiden_bots::capability::shared::BotNoticeDecision::ContinueFull,
        },
        &mint,
    )
    .unwrap();
    assert_eq!(accepted.catalog.revision, first["catalog"]["revision"].as_str().unwrap());
    assert_ne!(serde_json::to_value(&accepted.catalog.notice).unwrap(), first["catalog"]["notice"]);
}

/// ts: MCP public ids stay identity-stable while private fingerprints still drift
#[test]
fn mcp_public_ids_stay_identity_stable_while_private_fingerprints_still_drift() {
    let baseline = snapshot_with(&inventory());
    let baseline_connection = &baseline["resources"]["connections"][0];
    let base_id = baseline_connection["option"]["id"].as_str().unwrap().to_owned();
    let base_exact = baseline_connection["exactFingerprint"].as_str().unwrap().to_owned();
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let base = build_bot_capability_catalog_snapshot_from_value(&inventory(), notice(), &mint).unwrap();
    assert_eq!(base.resources.connections[0].tools.len(), 2);
    assert!(crate::capability_support::is_sha256_hex(&base.resources.connections[0].tools[0].exact_fingerprint));
    assert!(crate::capability_support::is_sha256_hex(&base.resources.connections[0].toolset_fingerprint));

    let mutations: Vec<Box<dyn Fn(&mut Value)>> = vec![
        Box::new(|value| value["connections"][0]["connectionFingerprint"] = json!(digest("new-credential-revision"))),
        Box::new(|value| {
            value["connections"][0]["tools"][0]["inputSchemaFingerprint"] = json!(digest("new-input-schema"));
        }),
        Box::new(|value| {
            value["connections"][0]["tools"][0]["outputSchemaFingerprint"] = json!(digest("new-output-schema"));
        }),
        Box::new(|value| {
            value["connections"][0]["tools"][0]["effectFingerprint"] = json!(digest("new-effect-profile"));
        }),
        Box::new(|value| value["connections"][0]["tools"][0]["effect"] = json!("mutating")),
    ];
    for mutate in mutations {
        let mut changed = inventory();
        mutate(&mut changed);
        let drifted = snapshot_with(&changed);
        assert_eq!(drifted["catalog"]["connections"][0]["id"].as_str().unwrap(), base_id);
        assert_ne!(drifted["resources"]["connections"][0]["exactFingerprint"].as_str().unwrap(), base_exact);
    }
}

/// ts: skill grants bind identity and content without projecting content or paths
#[test]
fn skill_grants_bind_identity_and_content_without_projecting_content_or_paths() {
    let baseline = snapshot_with(&inventory());
    let mut changed = inventory();
    changed["skills"][0]["contentFingerprint"] = json!(digest("changed-private-skill-content"));
    let drifted = snapshot_with(&changed);
    assert_eq!(drifted["catalog"]["skills"][0]["id"], baseline["catalog"]["skills"][0]["id"]);
    assert_ne!(
        drifted["resources"]["skills"][0]["exactFingerprint"],
        baseline["resources"]["skills"][0]["exactFingerprint"]
    );
    assert!(!serde_json::to_string(&drifted["catalog"]).unwrap().contains("changed-private-skill-content"));

    let mut with_path = inventory();
    with_path["skills"][0]["path"] = json!("/Users/private/.agents/research/SKILL.md");
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let error = build_bot_capability_catalog_snapshot_from_value(&with_path, notice(), &mint).unwrap_err();
    assert!(error.to_string().contains("unsafe or unexpected field"), "{error}");
}

/// ts: a Bot computer is an ordinary capability; an unknown kind fails closed
#[test]
fn a_bot_computer_is_an_ordinary_capability_and_an_unknown_kind_fails_closed() {
    let mut with_computer = inventory();
    with_computer["otherCapabilities"].as_array_mut().unwrap().push(json!({
        "kind": "computer",
        "label": "Bot computer",
        "description": "Use its own computer.",
        "available": true,
        "capabilityFingerprint": digest("bot-computer-runtime-policy")
    }));
    let result = snapshot_with(&with_computer);
    let option = result["catalog"]["otherCapabilities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|option| option["label"] == "Bot computer")
        .unwrap();
    assert_eq!(option["available"], true);
    let text = serde_json::to_string(&result["catalog"]).unwrap();
    assert!(!text.contains("\"computer\""));

    let mut unknown = inventory();
    unknown["otherCapabilities"].as_array_mut().unwrap().push(json!({
        "kind": "virtual_machine",
        "label": "VM",
        "available": true,
        "capabilityFingerprint": digest("vm")
    }));
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let error = build_bot_capability_catalog_snapshot_from_value(&unknown, notice(), &mint).unwrap_err();
    assert!(error.to_string().contains("ordinary capability 2 is invalid"), "{error}");
}

/// ts: catalog fails closed on duplicates, invalid effects, missing required file modes, and opaque collisions
#[test]
fn catalog_fails_closed_on_duplicates_invalid_effects_missing_required_file_modes_and_opaque_collisions() {
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let mut duplicate = inventory();
    let connection = duplicate["connections"][0].clone();
    duplicate["connections"].as_array_mut().unwrap().push(connection);
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&duplicate, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("duplicate identities")
    );

    let mut duplicate_tools = inventory();
    let tool = duplicate_tools["connections"][0]["tools"][0].clone();
    duplicate_tools["connections"][0]["tools"].as_array_mut().unwrap().push(tool);
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&duplicate_tools, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("duplicate identities")
    );

    let mut invalid_effect = inventory();
    invalid_effect["connections"][0]["tools"][0]["effect"] = json!("unknown");
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&invalid_effect, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("tool 0 is invalid")
    );

    let mut missing_full_mac = inventory();
    missing_full_mac["fileScopes"] = Value::Array(
        missing_full_mac["fileScopes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|scope| scope["kind"] != "full_mac")
            .cloned()
            .collect(),
    );
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&missing_full_mac, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("exactly one Full Mac")
    );

    let collision = ClosureOpaqueIdMint(|_, _, _| "constant_id".to_owned());
    let error = build_bot_capability_catalog_snapshot_from_value(&inventory(), notice(), &collision).unwrap_err();
    assert!(error.to_string().contains("duplicate"), "{error}");
}

/// ts: catalog rejects private-looking fields, path-like display copy, malformed fingerprints, and sparse arrays
#[test]
fn catalog_rejects_private_looking_fields_path_like_display_copy_malformed_fingerprints_and_sparse_arrays() {
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let mut private_field = inventory();
    private_field["credentials"] = json!("do-not-project");
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&private_field, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("unsafe or unexpected field")
    );

    let mut path_label = inventory();
    path_label["skills"][0]["description"] = json!("Loaded from /Users/alice/private/SKILL.md");
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&path_label, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("cannot be projected safely")
    );

    let mut malformed = inventory();
    malformed["providers"][0]["connectionFingerprint"] = json!("not-a-digest");
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&malformed, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("exact SHA-256 digest")
    );

    let mut sparse = inventory();
    sparse["skills"] = json!([null]);
    assert!(
        build_bot_capability_catalog_snapshot_from_value(&sparse, notice(), &mint)
            .unwrap_err()
            .to_string()
            .contains("sparse or unsafe entry")
    );
}

/// ts: catalog enforces provider/model aggregate limits
#[test]
fn catalog_enforces_provider_and_model_aggregate_limits() {
    let providers: Vec<Value> = (0..3)
        .map(|provider_index| {
            let models: Vec<Value> = (0..256)
                .map(|model_index| {
                    json!({
                        "sourceId": format!("model-{provider_index}-{model_index}"),
                        "label": format!("Model {provider_index}-{model_index}"),
                        "available": true,
                        "modelFingerprint": digest(&format!("model-{provider_index}-{model_index}"))
                    })
                })
                .collect();
            json!({
                "sourceId": format!("provider-{provider_index}"),
                "label": format!("Provider {provider_index}"),
                "available": true,
                "connectionFingerprint": digest(&format!("provider-{provider_index}")),
                "models": models
            })
        })
        .collect();
    let mut oversized = inventory();
    oversized["providers"] = Value::Array(providers);
    let mint = create_bot_capability_opaque_id_mint(&[7u8; 32]).unwrap();
    let error = build_bot_capability_catalog_snapshot_from_value(&oversized, notice(), &mint).unwrap_err();
    assert!(error.to_string().contains("aggregate model limit"), "{error}");
}

/// ts: public catalog enforces its aggregate UTF-8 byte ceiling
#[test]
fn public_catalog_enforces_its_aggregate_utf8_byte_ceiling() {
    let emoji_label = "😀".repeat(120);
    let emoji_model_label = "😀".repeat(160);
    let emoji_description = "😀".repeat(280);
    let providers: Vec<BotProviderOption> = (0..64)
        .map(|provider_index| BotProviderOption {
            id: format!("provider_{provider_index}"),
            label: emoji_label.clone(),
            available: true,
            models: (0..8)
                .map(|model_index| BotModelOption {
                    id: format!("model_{provider_index}_{model_index}"),
                    label: emoji_model_label.clone(),
                    available: true,
                    supports_images: Some(false),
                })
                .collect(),
        })
        .collect();
    let options = |count: usize, prefix: &str| -> Vec<BotCapabilityOption> {
        (0..count)
            .map(|index| BotCapabilityOption {
                id: format!("{prefix}_{index}"),
                label: emoji_label.clone(),
                available: true,
                description: Some(emoji_description.clone()),
            })
            .collect()
    };
    let file_scopes: Vec<BotFileScopeOption> = options(64, "file")
        .into_iter()
        .enumerate()
        .map(|(index, option)| BotFileScopeOption {
            id: option.id,
            label: option.label,
            available: option.available,
            description: option.description,
            kind: if index == 0 {
                BotFileScopeKind::FullMac
            } else if index == 1 {
                BotFileScopeKind::BotHome
            } else {
                BotFileScopeKind::ApprovedLocation
            },
        })
        .collect();
    let error = finalize_bot_capability_catalog(&FinalizeBotCapabilityCatalogInput {
        providers,
        file_scopes,
        shell_available: true,
        connections: options(128, "connection"),
        skills: options(256, "skill"),
        skills_enabled: None,
        other_capabilities: options(128, "other"),
        notice: BotNoticeStatus::Pending,
    })
    .unwrap_err();
    assert!(error.to_string().contains("safe public byte limit"), "{error}");
    assert_eq!(BOT_CAPABILITY_CATALOG_MAX_PUBLIC_BYTES, 900 * 1024);
}

/// ts: projection guard rejects a private key before serialization
#[test]
fn projection_guard_rejects_a_private_key_before_serialization() {
    let base = snapshot_with(&inventory());
    for key in BASE_PRIVATE_WIRE_KEYS.into_iter().chain(["accessIdentity", "fingerprint"]) {
        let mut catalog = base.clone();
        catalog["catalog"]["skills"][0][key] = json!(digest("leak"));
        let error = assert_safe_bot_capability_catalog_projection_value(&catalog["catalog"]).expect_err(key);
        assert!(error.to_string().contains("private main-process data"), "{key}: {error}");
    }
    let mut catalog = base;
    catalog["catalog"]["skills"][0]["providerFingerprint"] = json!(digest("leak"));
    let error = assert_safe_bot_capability_catalog_projection_value(&catalog["catalog"]).unwrap_err();
    assert!(error.to_string().contains("private main-process data"), "{error}");
}
