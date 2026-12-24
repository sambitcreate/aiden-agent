//! port-of: main/services/aiden-remote-operation-contract.test.ts
//!
//! The canonical Chat fixture section: every Message field a client may receive is validated
//! (attachments, outcome, generation timeline) and the Chat/Bot identity agreement fails closed.
//! The fixture itself is read, never edited.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use aiden_json::{Object, Value, json};
use aiden_remote_proto::contract::parse_contract_core;

fn fixture() -> Value {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json");
    aiden_json::parse(&text).unwrap()
}

fn chat_mut(fixture: &mut Value) -> &mut Object {
    fixture.as_object_mut().unwrap().get_mut("chat").unwrap().as_object_mut().unwrap()
}

fn message_mut(fixture: &mut Value, index: usize) -> &mut Object {
    chat_mut(fixture).get_mut("messages").unwrap().as_array_mut().unwrap()[index].as_object_mut().unwrap()
}

fn assert_fails(source: &Value, mutate: impl FnOnce(&mut Value), needle: &str) {
    let mut candidate = source.clone();
    mutate(&mut candidate);
    match parse_contract_core(&candidate) {
        Ok(_) => panic!("expected an error containing {needle:?}"),
        Err(error) => assert!(error.message().contains(needle), "{:?} does not contain {needle:?}", error.message()),
    }
}

/// ts: canonical Chat fixtures validate bounded classification and every known Message field
#[test]
fn canonical_chat_fixtures_validate_bounded_classification_and_every_known_message_field() {
    let source = fixture();

    let mut known = source.clone();
    message_mut(&mut known, 0).insert(
        "attachments",
        json!([{ "id": "attachment.fixture", "name": "brief.txt", "mimeType": "text/plain", "kind": "text", "size": 42 }]),
    );
    message_mut(&mut known, 0)
        .insert("outcome", json!({ "status": "failed", "category": "timeout", "attempts": 2, "retryExhausted": true }));
    message_mut(&mut known, 0).insert(
        "timeline",
        json!({
            "version": 3,
            "generationId": "generation.fixture",
            "status": "completed",
            "startedAt": 0,
            "finishedAt": 1,
            "steps": [],
        }),
    );
    chat_mut(&mut known).insert("futureDisplayHint", Value::Bool(true));
    let parsed = parse_contract_core(&known).expect("known Message fields parse");
    let message = &parsed.chat.messages[0];
    assert_eq!(message.attachments.as_ref().unwrap()[0].name, "brief.txt");
    assert_eq!(message.outcome.as_ref().unwrap().category.as_deref(), Some("timeout"));
    assert_eq!(message.outcome.as_ref().unwrap().attempts, Some(2));
    assert_eq!(message.outcome.as_ref().unwrap().retry_exhausted, Some(true));
    assert_eq!(
        message.timeline.as_ref().and_then(|timeline| timeline.get("generationId")).and_then(Value::as_str),
        Some("generation.fixture")
    );
    let serialized = aiden_json::to_value(&parsed.chat).unwrap();
    assert!(!serialized.as_object().unwrap().contains_key("futureDisplayHint"), "unknown chat fields are dropped");

    assert_fails(
        &source,
        |fixture| {
            chat_mut(fixture).remove("botId");
        },
        "Chat response selections or Bot identity do not agree",
    );

    for (field, value, expected) in [
        ("id", Value::from("i".repeat(129)), "Chat response id"),
        ("workspaceId", Value::from("w".repeat(129)), "workspaceId"),
        ("revision", Value::from("r".repeat(129)), "revision"),
        ("title", Value::from("t".repeat(1_025)), "title"),
        ("providerId", Value::from("p".repeat(257)), "providerId"),
        ("modelId", Value::from("m".repeat(513)), "modelId"),
        ("botId", Value::from("../private"), "canonical Bot identifier grammar"),
        ("title", Value::from(42.0), "title"),
    ] {
        assert_fails(
            &source,
            |fixture| {
                chat_mut(fixture).insert(field, value.clone());
            },
            expected,
        );
    }
    assert_fails(
        &source,
        |fixture| {
            chat_mut(fixture).insert("updatedAt", Value::from("2026-08-18T18:00:00.000Z"));
        },
        "updatedAt must not precede createdAt",
    );
    assert_fails(
        &source,
        |fixture| {
            message_mut(fixture, 0).insert("id", Value::from(""));
        },
        "message 0 id",
    );
    for (field, value, expected) in [
        ("attachments", json!({}), "attachments must contain at most 20 items"),
        ("outcome", json!({ "status": "completed" }), "outcome status is invalid"),
        ("timeline", json!({}), "timeline is invalid"),
    ] {
        assert_fails(
            &source,
            |fixture| {
                message_mut(fixture, 0).insert(field, value.clone());
            },
            expected,
        );
    }
    assert_fails(
        &source,
        |fixture| {
            let messages = (0..10_001)
                .map(|_| json!({ "id": "m", "role": "user", "text": "", "createdAt": "2026-01-01T00:00:00Z" }))
                .collect();
            chat_mut(fixture).insert("messages", Value::Array(messages));
        },
        "messages must contain at most 10000 items",
    );
    assert_fails(
        &source,
        |fixture| {
            let text = "x".repeat(200_000);
            let messages = (0..6)
                .map(|index| {
                    json!({
                        "id": format!("message_{index}"),
                        "role": "user",
                        "text": text,
                        "createdAt": "2026-01-01T00:00:00Z",
                    })
                })
                .collect();
            chat_mut(fixture).insert("messages", Value::Array(messages));
        },
        "exceeds the 1 MiB JSON response ceiling",
    );
}

fn assert_bot_fails(source: &Value, mutate: impl FnOnce(&mut Value), needle: &str) {
    let mut candidate = source.clone();
    mutate(&mut candidate);
    match aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&candidate) {
        Ok(_) => panic!("expected an error containing {needle:?}"),
        Err(error) => assert!(error.message().contains(needle), "{:?} does not contain {needle:?}", error.message()),
    }
}

fn obj_mut<'a>(value: &'a mut Value, key: &str) -> &'a mut Object {
    value.as_object_mut().unwrap().get_mut(key).unwrap().as_object_mut().unwrap()
}

/// ts: canonical revision-14 fixtures parse into explicit bounded contract views
#[test]
fn canonical_revision_14_fixtures_parse_into_explicit_bounded_contract_views() {
    let source = fixture();
    let parsed = aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&source).unwrap();

    assert_eq!(parsed.contract_revision, aiden_remote_proto::CONTRACT_REVISION);
    assert_eq!(parsed.bot_list.get("maxBots").and_then(Value::as_f64), Some(256.0));
    assert_eq!(parsed.bot_summary.get("health").and_then(Value::as_str), Some("ready"));
    assert_eq!(parsed.bot_detail.get("access").and_then(|a| a.get("botId")), parsed.bot_detail.get("id"));
    assert_eq!(parsed.bot_policy.get("accessMode").and_then(Value::as_str), Some("full"));
    assert!(parsed.bot_policy.get("custom").is_none());
    assert!(parsed.bot_detail.get("openingGreeting").is_none());
    assert!(parsed.bot_identity_request.get("openingGreeting").is_none());
    assert!(parsed.bot_create_request.get("access").is_none());
    assert_eq!(parsed.bot_chat_create_response.bot_id.as_deref(), parsed.bot_summary.get("id").and_then(Value::as_str));
    assert_eq!(parsed.bot_conversation.get("activityState").and_then(Value::as_str), Some("waiting_for_approval"));
    assert_eq!(parsed.bot_conversation.get("canRespondToApproval").and_then(Value::as_bool), Some(true));
    assert_eq!(parsed.bot_avatar_metadata.get("mimeType").and_then(Value::as_str), Some("image/png"));
    assert_eq!(parsed.bot_avatar_metadata.get("width").and_then(Value::as_f64), Some(512.0));
    assert_eq!(parsed.bot_avatar_metadata.get("height").and_then(Value::as_f64), Some(512.0));

    assert_eq!(parsed.bot_policy_update_request.get("accessMode").and_then(Value::as_str), Some("custom"));
    assert_eq!(parsed.bot_policy_update_request.get("catalogRevision"), parsed.bot_capability_catalog.get("revision"));
    let custom = parsed.bot_policy_update_request.get("custom").unwrap();
    assert_eq!(custom.get("providerId").and_then(Value::as_str), Some("provider_fixture"));
    assert_eq!(custom.get("modelId").and_then(Value::as_str), Some("model_fixture"));

    let skills = parsed.chat_skills.get("skills").and_then(Value::as_array).unwrap();
    assert_eq!(skills.len(), 3);
    assert_eq!(skills[0].get("name").and_then(Value::as_str), Some("review-code"));
    assert_eq!(skills[0].get("available").and_then(Value::as_bool), Some(true));
    assert!(skills[0].get("unavailableReason").is_none());
    assert_eq!(skills[1].get("available").and_then(Value::as_bool), Some(false));
    assert_eq!(
        skills[1].get("unavailableReason").and_then(Value::as_str),
        Some("Shadowed by workspace skill \"release-notes\".")
    );
    assert_eq!(skills[2].get("name").and_then(Value::as_str), Some("triage"));
    assert_eq!(skills[2].get("description").and_then(Value::as_str), Some(""));
    assert_eq!(skills[2].get("available").and_then(Value::as_bool), Some(true));

    let legacy_server = parsed.legacy_non_negotiating.get("server").unwrap();
    let legacy_caps: Vec<&str> =
        legacy_server.get("capabilities").and_then(Value::as_array).unwrap().iter().filter_map(Value::as_str).collect();
    assert!(!legacy_caps.contains(&"bot:read"));
    assert!(!legacy_caps.contains(&"bot:write"));
    assert!(legacy_server.get("serverCapabilities").is_none());
}

/// ts: Bot fixture parsing tolerates response additions and rejects authority-shaping ambiguity
#[test]
fn bot_fixture_parsing_tolerates_response_additions_and_rejects_authority_shaping_ambiguity() {
    let source = fixture();

    let mut additive = source.clone();
    obj_mut(&mut additive, "botDetail").insert("futureDisplayHint", "future-safe-value".into());
    let parsed = aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&additive).unwrap();
    assert!(parsed.bot_detail.get("futureDisplayHint").is_none());

    for private_key in [
        "managedHomePath",
        "managedWorkspacePath",
        "workspacePath",
        "botHomePath",
        "systemPrompt",
        "skillContent",
        "skillContents",
        "skillPath",
        "skillPaths",
        "providerCredential",
        "mcpCredential",
        "connectionCredential",
        "authorizationHeader",
        "providerHeaders",
        "mcpHeaders",
        "connectionHeaders",
        "providerApiKey",
        "mcpApiKey",
        "connectionApiKey",
        "credentialMaterial",
        "assetFilename",
        "avatarAssetFilename",
        "temporaryAssetURL",
        "temporaryURL",
        "credential",
        "secret",
        "apiKey",
        "token",
        "headers",
        "endpoint",
        "path",
        "toolArgs",
        "toolResult",
        "reasoning",
        "provider_api_key",
        "authorization-header",
        "skill.path",
        "temporary asset url",
        "avatar_asset_filename",
    ] {
        assert_bot_fails(
            &source,
            |f| {
                obj_mut(f, "botDetail").insert(private_key, "private".into());
            },
            "Forbidden private Bot wire key",
        );
    }

    for (root, private_key) in [
        ("botSummary", "instructions"),
        ("botSummary", "openingGreeting"),
        ("botDetail", "openingGreeting"),
        ("botConversation", "reasoning"),
    ] {
        assert_bot_fails(
            &source,
            |f| {
                obj_mut(f, root).insert(private_key, "private".into());
            },
            "Forbidden private Bot wire key",
        );
    }

    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botCreate")
                .get_mut("request")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("unexpectedAuthority", true.into());
        },
        "Bot create request contains unsupported field",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botIdentity")
                .get_mut("request")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("openingGreeting", Value::Null);
        },
        "openingGreeting",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botChatCreate")
                .get_mut("response")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("botId", "bot_other".into());
        },
        "conversation identities do not agree",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botPolicyUpdate")
                .get_mut("request")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("custom")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("fileScopeIds", json!(["../private"]));
        },
        "path-safe opaque identifiers",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botPolicyUpdate")
                .get_mut("request")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("custom")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove("modelId");
        },
        "modelId",
    );
    assert_bot_fails(
        &source,
        |f| {
            let custom = f.get("botPolicyUpdate").unwrap().get("request").unwrap().get("custom").unwrap().clone();
            obj_mut(f, "botPolicy").insert("custom", custom);
        },
        "access and custom selection must agree",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botAvatarMetadata").insert("mimeType", "image/jpeg".into());
        },
        "avatar MIME type",
    );
    assert_bot_fails(
        &source,
        |f| {
            let conv = obj_mut(f, "botConversation");
            conv.insert("activityState", "idle".into());
            conv.insert("canRespondToApproval", true.into());
        },
        "approval responses require waiting_for_approval",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "legacyNonNegotiating")
                .get_mut("server")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("serverCapabilities", json!([]));
        },
        "Legacy server projection contains unsupported field",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botChatCreate").get_mut("request").unwrap().as_object_mut().unwrap().remove("modelId");
        },
        "providerId and modelId must be supplied together",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botChatCreate").get_mut("response").unwrap().as_object_mut().unwrap().remove("modelId");
        },
        "providerId and modelId must be supplied together",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botChatCreate").insert("request", json!({}));
            obj_mut(f, "botCapabilityCatalog").get_mut("providers").unwrap().as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("available", false.into());
        },
        "Bot chat create response contains an unknown or unavailable provider",
    );
    assert_bot_fails(
        &source,
        |f| {
            let chat = obj_mut(f, "chat");
            chat.insert("providerId", "provider_missing".into());
            chat.insert("modelId", "model_missing".into());
        },
        "Canonical Bot Chat contains an unknown or unavailable provider",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botPolicy").insert("summary", "Contradictory access".into());
        },
        "Canonical Bot policy identities do not agree",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botAvatar")
                .get_mut("semantic")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("color", "mint".into());
        },
        "Canonical Bot avatar and detail projections do not agree",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botSummary").insert("updatedAt", "2026-08-18T16:59:59.000Z".into());
        },
        "Bot updatedAt must not precede createdAt",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botConversation").insert("updatedAt", "2026-08-18T18:49:59.000Z".into());
        },
        "Bot conversation updatedAt must not precede createdAt",
    );
    for key in ["botSummary", "botConversation", "chat"] {
        assert_bot_fails(
            &source,
            |f| {
                let obj = obj_mut(f, key);
                obj.insert("createdAt", "2026-08-18T19:00:00.1239Z".into());
                obj.insert("updatedAt", "2026-08-18T19:00:00.1230Z".into());
            },
            "updatedAt must not precede createdAt",
        );
    }
    let mut offset_eq = source.clone();
    let chat = obj_mut(&mut offset_eq, "chat");
    chat.insert("createdAt", "2026-08-18T20:00:00.1239+01:00".into());
    chat.insert("updatedAt", "2026-08-18T19:00:00.123900Z".into());
    aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&offset_eq).unwrap();
    assert_bot_fails(
        &source,
        |f| {
            let chat = obj_mut(f, "chat");
            chat.insert("createdAt", "2026-08-18T20:00:00.1239+01:00".into());
            chat.insert("updatedAt", "2026-08-18T19:00:00.1238Z".into());
        },
        "updatedAt must not precede createdAt",
    );
}

/// ts: Bot capability catalogs allow the documented per-provider model bound
#[test]
fn bot_capability_catalogs_allow_the_documented_per_provider_model_bound() {
    let mut source = fixture();
    let original_provider =
        source.get("botCapabilityCatalog").unwrap().get("providers").unwrap().as_array().unwrap()[0].clone();
    let mut first = original_provider.clone();
    first.as_object_mut().unwrap().insert(
        "models",
        Value::Array(
            (0..256)
                .map(|i| {
                    json!({
                        "id": if i == 0 { "model_fixture".to_owned() } else { format!("model_fixture_{i}") },
                        "label": format!("Model {i}"),
                        "available": true,
                        "supportsImages": i == 0,
                    })
                })
                .collect(),
        ),
    );
    let mut second = original_provider.clone();
    second.as_object_mut().unwrap().insert("id", "provider_fixture_two".into());
    second.as_object_mut().unwrap().insert(
        "models",
        Value::Array(
            (0..256)
                .map(|i| {
                    json!({
                        "id": format!("model_fixture_two_{i}"),
                        "label": format!("Second model {i}"),
                        "available": true,
                        "supportsImages": false,
                    })
                })
                .collect(),
        ),
    );
    obj_mut(&mut source, "botCapabilityCatalog").insert("providers", Value::Array(vec![first.clone(), second.clone()]));
    let parsed = aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&source).unwrap();
    let providers = parsed.bot_capability_catalog.get("providers").and_then(Value::as_array).unwrap();
    assert_eq!(providers.len(), 2);
    assert_eq!(providers[0].get("models").and_then(Value::as_array).unwrap().len(), 256);
    assert_eq!(providers[1].get("models").and_then(Value::as_array).unwrap().len(), 256);

    let mut third = original_provider;
    third.as_object_mut().unwrap().insert("id", "provider_fixture_three".into());
    third.as_object_mut().unwrap().insert(
        "models",
        json!([{"id": "model_fixture_three", "label": "Overflow model", "available": true, "supportsImages": false}]),
    );
    obj_mut(&mut source, "botCapabilityCatalog").insert("providers", Value::Array(vec![first, second, third]));
    let err = aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&source).unwrap_err();
    assert!(err.message().contains("exceeds 512 total provider models"));
}

/// ts: Bot policy mutations bind catalog and Bot-policy revisions without hiding drift
#[test]
fn bot_policy_mutations_bind_catalog_and_bot_policy_revisions_without_hiding_drift() {
    let source = fixture();

    let mut omitted = source.clone();
    obj_mut(&mut omitted, "botCreate").get_mut("request").unwrap().as_object_mut().unwrap().remove("access");
    aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&omitted).unwrap();

    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botPolicyUpdate")
                .get_mut("request")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("catalogRevision", "stale_catalog_revision".into());
        },
        "does not target the canonical catalog revision",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botCapabilityCatalog").get_mut("connections").unwrap().as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("available", false.into());
        },
        "contains an unavailable connection",
    );

    let mut tombstone = source.clone();
    obj_mut(&mut tombstone, "botCapabilityCatalog")
        .get_mut("connections")
        .unwrap()
        .as_array_mut()
        .unwrap()
        .push(json!({"id": "connection.removed", "label": "Removed connection", "available": false}));
    let mut custom = tombstone.get("botPolicyUpdate").unwrap().get("request").unwrap().get("custom").unwrap().clone();
    custom.as_object_mut().unwrap().insert("connectionIds", json!(["connection.removed"]));
    let detail_id = tombstone.get("botDetail").unwrap().get("id").unwrap().clone();
    obj_mut(&mut tombstone, "botDetail").insert(
        "access",
        json!({
            "botId": detail_id,
            "accessMode": "custom",
            "revision": "bot_policy_revision_drift",
            "policyEpoch": "bot_policy_epoch_drift",
            "summary": "A selected connection is unavailable.",
            "custom": custom,
        }),
    );
    let drift = aiden_remote_proto::bot::fixture::parse_bot_contract_fixture(&tombstone).unwrap();
    assert_eq!(
        drift.bot_detail.get("access").and_then(|a| a.get("accessMode")).and_then(Value::as_str),
        Some("custom")
    );
    assert_eq!(
        drift.bot_detail.get("access").and_then(|a| a.get("custom")).and_then(|c| c.get("connectionIds")),
        Some(&json!(["connection.removed"]))
    );
}

/// ts: canonical Bot operation fixtures preserve exact identities and applied mutations
#[test]
fn canonical_bot_operation_fixtures_preserve_exact_identities_and_applied_mutations() {
    let source = fixture();

    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botList").get_mut("bots").unwrap().as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("name", "Divergent Scout".into());
        },
        "Same-revision Bot summary, list, and detail projections do not agree",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botConversations").get_mut("conversations").unwrap().as_array_mut().unwrap()[0]
                .as_object_mut()
                .unwrap()
                .insert("preview", "Divergent preview".into());
        },
        "Same-revision Bot conversation and page projections do not agree",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botCreate")
                .get_mut("response")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("purpose", "Different purpose".into());
        },
        "does not apply the exact requested identity",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botIdentity")
                .get_mut("response")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("purpose", "The patch did not apply".into());
        },
        "does not apply the exact requested patch",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botIdentity")
                .get_mut("response")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("openingGreeting", "Hello".into());
        },
        "Forbidden private Bot wire key openingGreeting",
    );
    assert_bot_fails(
        &source,
        |f| {
            obj_mut(f, "botPolicyUpdate")
                .get_mut("response")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .get_mut("custom")
                .unwrap()
                .as_object_mut()
                .unwrap()
                .insert("skillIds", json!([]));
        },
        "request and response Custom selections do not agree",
    );
}

/// Rust-only: the shared private-key list is the one the published contract forbids.
#[test]
fn the_shared_private_wire_keys_are_the_contracts_forbidden_names() {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json");
    let document = aiden_json::parse(&text).unwrap();
    let forbidden = document
        .as_object()
        .and_then(|root| root.get("x-aiden-context-private-response-fields"))
        .and_then(|fields| fields.get("forbiddenNormalizedNames"));
    assert_eq!(forbidden, Some(&json!(aiden_shared::private_wire_keys::BASE_PRIVATE_WIRE_KEYS.as_slice())));
}
