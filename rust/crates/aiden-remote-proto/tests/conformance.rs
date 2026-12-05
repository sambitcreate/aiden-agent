//! Contract conformance (no TS twin): every v0.1 DTO round-trips its
//! `protocol/aiden-remote/v1/fixtures/contract.json` section byte for byte, request bodies reject
//! unknown fields, the generated route and token tables match `openapi.json` and the TS module
//! (through the `remote-foundation` fixtures), and the SSE encoder feeds the SSE reader.

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly on malformed fixtures")]

use aiden_json::{Value, json};
use aiden_remote_proto::dto::{
    self, ApprovalRespondRequest, ChatMessagesWindow, ChatProjection, ChatSummaryPage, DeviceCapabilitiesUpdateRequest,
    DeviceCapabilitiesUpdateResponse, DeviceIdentity, ErrorEnvelope, Health, ModelsResponse, PairingBootstrap,
    PairingExchangeRequest, PairingExchangeResponse, ServerInfo, StreamApprovalSnapshot, StreamInputRequest,
    StreamInputResult, StreamStatus, TurnStartRequest, TurnStartResponse, UsageSummary, Workspace, WorkspaceList,
};
use aiden_remote_proto::sse::{StreamEvent, encode_sse_frame, parse_sse_frames, reconcile_sse_frames};
use aiden_remote_proto::time::{compare_rfc3339, iso_millis, parse_rfc3339};
use aiden_remote_proto::{
    Capability, ErrorCode, EventType, FORBIDDEN_WIRE_KEYS, FeatureToken, Method, ROUTE_TEMPLATES, ROUTES, RouteLabel,
    match_route,
};
use pretty_assertions::assert_eq;
use serde::Serialize;
use serde::de::DeserializeOwned;

fn json_file(relative: &str) -> Value {
    aiden_json::parse(&aiden_testkit::repo_file(relative)).unwrap()
}

fn contract() -> Value {
    json_file("protocol/aiden-remote/v1/fixtures/contract.json")
}

fn section<'a>(contract: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(contract, |value, key| value.get(key).unwrap_or_else(|| panic!("missing {key}")))
}

/// Decode `value` as `T`, encode it again and compare the JSON text byte for byte.
fn round_trip<T: DeserializeOwned + Serialize>(value: &Value, label: &str) -> T {
    let decoded: T = dto::from_value(value).unwrap_or_else(|error| panic!("{label}: {error}"));
    assert_eq!(dto::to_json(&decoded).unwrap(), aiden_json::to_string(value), "{label} must round-trip byte for byte");
    decoded
}

#[test]
fn every_v0_1_contract_section_round_trips_byte_for_byte() {
    let contract = contract();
    let capabilities: Vec<Capability> = round_trip(section(&contract, &["capabilities"]), "capabilities");
    assert!(!capabilities.is_empty());
    round_trip::<Health>(section(&contract, &["health"]), "health");
    round_trip::<PairingBootstrap>(section(&contract, &["pairingBootstrap"]), "pairingBootstrap");
    round_trip::<PairingExchangeResponse>(section(&contract, &["pairingExchange"]), "pairingExchange");
    round_trip::<ServerInfo>(section(&contract, &["server"]), "server");
    round_trip::<ChatSummaryPage>(section(&contract, &["chatSummaries"]), "chatSummaries");
    round_trip::<ChatProjection>(section(&contract, &["chat"]), "chat");
    round_trip::<ChatMessagesWindow>(section(&contract, &["messagesWindow"]), "messagesWindow");
    round_trip::<TurnStartResponse>(section(&contract, &["turnStart"]), "turnStart");
    round_trip::<StreamStatus>(section(&contract, &["streamStatus"]), "streamStatus");
    round_trip::<StreamApprovalSnapshot>(section(&contract, &["streamApproval"]), "streamApproval");
    round_trip::<StreamInputRequest>(section(&contract, &["streamInput", "request"]), "streamInput.request");
    round_trip::<StreamInputResult>(section(&contract, &["streamInput", "response"]), "streamInput.response");
    round_trip::<Vec<StreamEvent>>(section(&contract, &["events"]), "events");
    round_trip::<Vec<Workspace>>(section(&contract, &["workspaces"]), "workspaces");
    round_trip::<DeviceCapabilitiesUpdateRequest>(
        section(&contract, &["deviceCapabilitiesUpdate", "request"]),
        "deviceCapabilitiesUpdate.request",
    );
    round_trip::<DeviceCapabilitiesUpdateResponse>(
        section(&contract, &["deviceCapabilitiesUpdate", "response"]),
        "deviceCapabilitiesUpdate.response",
    );
    round_trip::<ErrorEnvelope>(section(&contract, &["error"]), "error");
}

#[test]
fn the_contract_core_parser_accepts_the_shared_fixture() {
    let core = aiden_remote_proto::contract::parse_contract_core(&contract()).unwrap();
    assert_eq!(core.contract_revision, i64::from(aiden_remote_proto::CONTRACT_REVISION));
    assert_eq!(core.events.len(), section(&contract(), &["events"]).as_array().unwrap().len());
    assert_eq!(core.error.error.code, ErrorCode::RevisionConflict);
}

#[test]
fn routes_without_a_contract_section_round_trip_their_openapi_shapes() {
    let approval: StreamApprovalSnapshot = round_trip(&json!({ "approval": null }), "no approval");
    assert_eq!(approval.approval, None);
    round_trip::<WorkspaceList>(&json!({ "workspaces": [] }), "workspace list");
    round_trip::<ModelsResponse>(
        &json!({
            "providers": [{ "id": "provider_fixture", "label": "Fixture", "models": [{ "id": "model_fixture", "label": "Model" }] }],
            "defaults": { "providerId": "provider_fixture", "modelId": "model_fixture", "thinkingLevel": "high" },
        }),
        "models",
    );
    round_trip::<UsageSummary>(
        &json!({
            "range": "7d", "startDate": "2026-08-12", "endDate": "2026-08-18",
            "totals": {
                "requests": 3, "completedRequests": 2, "failedRequests": 1, "cancelledRequests": 0,
                "reportedTokenRequests": 2, "unmeteredRequests": 0, "localRequests": 0, "costedRequests": 2,
                "unpricedHostedRequests": 0, "hostedCostUsd": 0.42, "activeDays": 2, "currentStreak": 1, "longestStreak": 2,
                "tokens": { "input": 10, "output": 20, "cacheRead": 0, "cacheWrite": 0, "reasoning": 5, "total": 35 },
            },
            "days": [], "models": [],
        }),
        "usage",
    );
    round_trip::<dto::ApprovalRespondResponse>(
        &json!({ "approvalId": "approval_fixture_01", "decision": "allow", "scope": "chat", "resolvedAt": "2026-08-18T19:02:00.000Z" }),
        "approval respond",
    );
}

#[test]
fn request_bodies_reject_unknown_fields_and_unknown_tokens() {
    fn rejects<T: DeserializeOwned + std::fmt::Debug>(value: Value, label: &str) {
        assert!(dto::from_value::<T>(&value).is_err(), "{label} must be refused");
    }
    rejects::<TurnStartRequest>(json!({ "text": "Hi", "folderPath": "/private" }), "turn start extra");
    rejects::<StreamInputRequest>(json!({ "mode": "steer", "text": "x", "extra": 1 }), "stream input extra");
    rejects::<StreamInputRequest>(json!({ "mode": "read", "text": "x" }), "stream input mode");
    rejects::<ApprovalRespondRequest>(json!({ "decision": "allow", "scope": "workspace" }), "approval scope");
    rejects::<ApprovalRespondRequest>(json!({ "decision": "maybe" }), "approval decision");
    rejects::<PairingExchangeRequest>(
        json!({ "secret": "s", "deviceName": "Phone", "deviceType": "iphone", "clientVersion": "1.0.0", "extra": true }),
        "pairing exchange extra",
    );
    rejects::<DeviceIdentity>(json!({ "name": "Phone", "type": "iphone" }), "device identity extra");
    rejects::<DeviceCapabilitiesUpdateRequest>(json!({ "accepts": ["admin:everything"] }), "unknown capability");

    let deny_with_scope: ApprovalRespondRequest =
        dto::from_value(&json!({ "decision": "deny", "scope": "chat" })).unwrap();
    assert!(deny_with_scope.validate().is_err());
    let allow_with_scope: ApprovalRespondRequest =
        dto::from_value(&json!({ "decision": "allow", "scope": "always" })).unwrap();
    allow_with_scope.validate().unwrap();
}

#[test]
fn optional_fields_are_omitted_never_null() {
    let request = TurnStartRequest {
        text: "Continue.".to_owned(),
        provider_id: None,
        model_id: None,
        thinking_level: None,
        save_selection: None,
        attachment_ids: None,
        skill: None,
    };
    assert_eq!(dto::to_json(&request).unwrap(), r#"{"text":"Continue."}"#);
    let envelope = ErrorEnvelope::new(ErrorCode::NotFound, "Not found.", "request_1", false);
    assert_eq!(
        dto::to_json(&envelope).unwrap(),
        r#"{"error":{"code":"not_found","message":"Not found.","requestId":"request_1","retryable":false}}"#
    );
}

fn openapi() -> Value {
    json_file("protocol/aiden-remote/v1/openapi.json")
}

fn strings(value: Option<&Value>) -> Vec<String> {
    value
        .and_then(Value::as_array)
        .map_or_else(Vec::new, |items| items.iter().map(|item| item.as_str().unwrap().to_owned()).collect())
}

#[test]
fn the_route_table_is_every_openapi_operation_with_its_grants() {
    let document = openapi();
    let global_security = document.get("security").and_then(Value::as_array).map_or(0, Vec::len);
    let mut seen = 0;
    for (template, item) in document.get("paths").and_then(Value::as_object).unwrap().iter() {
        for method in ["get", "put", "post", "delete", "patch"] {
            let Some(operation) = item.get(method) else { continue };
            seen += 1;
            let method = Method::parse(&method.to_uppercase()).unwrap();
            let spec = ROUTES
                .iter()
                .find(|spec| spec.method == method && spec.template == template)
                .unwrap_or_else(|| panic!("{} {template} is missing from ROUTES", method.as_str()));
            let security = operation.get("security").and_then(Value::as_array).map_or(global_security, Vec::len);
            assert_eq!(Some(spec.operation_id), operation.get("operationId").and_then(Value::as_str), "{template}");
            assert_eq!(spec.authenticated, security > 0, "{template} authentication");
            assert_eq!(
                spec.capability,
                operation.get("x-aiden-capability").and_then(Value::as_str),
                "{template} capability"
            );
            let mut all_of = strings(operation.get("x-aiden-capabilities"));
            all_of.extend(strings(operation.get("x-aiden-additional-capabilities")));
            assert_eq!(spec.all_of, all_of, "{template} all-of grants");
            assert_eq!(spec.any_of, strings(operation.get("x-aiden-any-capability")), "{template} any-of grants");
            assert_eq!(spec.feature, operation.get("x-aiden-feature").and_then(Value::as_str), "{template} feature");
            assert_eq!(
                spec.archived_access,
                operation.get("x-aiden-archived-access").and_then(Value::as_str),
                "{template} archived access"
            );
            for capability in spec.capability.iter().chain(spec.all_of).chain(spec.any_of) {
                assert!(Capability::parse(capability).is_some(), "{template} grants unknown {capability}");
            }
            if let Some(feature) = spec.feature {
                assert!(FeatureToken::parse(feature).is_some(), "{template} gates on unknown {feature}");
            }
        }
    }
    assert_eq!(seen, ROUTES.len(), "ROUTES has operations openapi.json does not");
}

#[test]
fn route_templates_match_the_router_labels() {
    let fixture = json_file("rust/parity/fixtures/remote-foundation/route-templates.json");
    let templates = fixture.get("templates").and_then(Value::as_object).unwrap();
    assert_eq!(templates.len(), RouteLabel::ALL.len());
    assert_eq!(ROUTE_TEMPLATES.len(), RouteLabel::ALL.len());
    for ((label, declared), (name, expected)) in ROUTE_TEMPLATES.iter().zip(templates.iter()) {
        assert_eq!(label.as_str(), name);
        assert_eq!(declared.iter().map(|t| (*t).to_owned()).collect::<Vec<_>>(), strings(Some(expected)), "{name}");
    }
    for spec in ROUTES {
        assert!(
            aiden_remote_proto::routes::templates_of(spec.label).iter().any(|template| {
                let declared: Vec<&str> = template.split('/').collect();
                let actual: Vec<&str> = spec.template.split('/').collect();
                declared.len() == actual.len()
                    && declared.iter().zip(&actual).all(|(d, a)| d.starts_with(':') || a.starts_with('{') || d == a)
            }),
            "{} {} is not served by {}",
            spec.method.as_str(),
            spec.template,
            spec.label.as_str()
        );
    }
}

#[test]
fn routes_match_literals_before_parameters_and_carry_their_grants() {
    let health = match_route(Method::Get, "/health").unwrap();
    assert!(!health.spec.authenticated);
    assert!(health.spec.is_granted_by(&[]));
    let chat = match_route(Method::Get, "/chats/chat_fixture_01").unwrap();
    assert_eq!(chat.spec.label, RouteLabel::Chat);
    assert_eq!(chat.param("chatId"), Some("chat_fixture_01"));
    assert!(chat.spec.is_granted_by(&["chat:read"]));
    assert!(!chat.spec.is_granted_by(&["server:read"]));
    let respond = match_route(Method::Post, "/approvals/approval_1/respond").unwrap();
    assert_eq!(respond.param("approvalId"), Some("approval_1"));
    assert_eq!(match_route(Method::Get, "/chats/"), None);
    assert_eq!(match_route(Method::Delete, "/health"), None);
    let summaries = match_route(Method::Get, "/chat-summaries").unwrap();
    assert_eq!(summaries.spec.label, RouteLabel::ChatSummaries);
    let context = match_route(Method::Get, "/chats/chat_1/context").unwrap();
    assert!(context.spec.feature.is_some(), "the context route is feature-gated");
}

#[test]
fn token_tables_match_the_ts_module() {
    let fixture = json_file("rust/parity/fixtures/remote-foundation/tokens.json");
    let list = |key: &str| strings(fixture.get(key));
    assert_eq!(Capability::ALL.iter().map(|c| c.as_str().to_owned()).collect::<Vec<_>>(), list("capabilities"));
    assert_eq!(FeatureToken::ALL.iter().map(|c| c.as_str().to_owned()).collect::<Vec<_>>(), list("features"));
    assert_eq!(ErrorCode::ALL.iter().map(|c| c.as_str().to_owned()).collect::<Vec<_>>(), list("errorCodes"));
    assert_eq!(EventType::ALL.iter().map(|c| c.as_str().to_owned()).collect::<Vec<_>>(), list("eventTypes"));
    assert_eq!(FORBIDDEN_WIRE_KEYS.iter().map(|k| (*k).to_owned()).collect::<Vec<_>>(), list("forbiddenWireKeys"));
    let groups = fixture.get("groups").and_then(Value::as_object).unwrap();
    let group = |name: &str| strings(groups.get(name));
    use aiden_remote_proto::tokens as t;
    for (name, values) in [
        ("LEGACY_CAPABILITIES", t::LEGACY_CAPABILITIES),
        ("BOT_CAPABILITIES", t::BOT_CAPABILITIES),
        ("PROGRESS_CAPABILITIES", t::PROGRESS_CAPABILITIES),
        ("SIMULATOR_CAPABILITIES", t::SIMULATOR_CAPABILITIES),
        ("MOBILE_SIMULATOR_CAPABILITIES", t::MOBILE_SIMULATOR_CAPABILITIES),
        ("HOST_CAPABILITIES", t::HOST_CAPABILITIES),
        ("OPT_IN_CAPABILITIES", t::OPT_IN_CAPABILITIES),
        ("NEGOTIABLE_CAPABILITIES", t::NEGOTIABLE_CAPABILITIES),
    ] {
        assert_eq!(values.iter().map(|c| c.as_str().to_owned()).collect::<Vec<_>>(), group(name), "{name}");
    }
    for event_type in EventType::ALL {
        assert_eq!(
            event_type.is_terminal(),
            matches!(event_type.as_str(), "done" | "error" | "cancelled"),
            "{event_type}"
        );
    }
}

#[test]
fn iso_millis_is_date_to_iso_string() {
    assert_eq!(iso_millis(0).as_deref(), Some("1970-01-01T00:00:00.000Z"));
    assert_eq!(iso_millis(1_787_079_660_000).as_deref(), Some("2026-08-18T19:01:00.000Z"));
    assert_eq!(iso_millis(951_782_400_123).as_deref(), Some("2000-02-29T00:00:00.123Z"));
    assert_eq!(iso_millis(-1).as_deref(), Some("1969-12-31T23:59:59.999Z"));
    assert_eq!(iso_millis(253_402_300_800_000).as_deref(), Some("+010000-01-01T00:00:00.000Z"));
    assert_eq!(iso_millis(-62_198_755_200_000).as_deref(), Some("-000001-01-01T00:00:00.000Z"));
    assert_eq!(iso_millis(8_640_000_000_000_001), None);
    for ms in [0, 1_787_079_660_000, 951_782_400_123, -1] {
        let text = iso_millis(ms).unwrap();
        assert_eq!(parse_rfc3339(&text, "round trip").unwrap(), ms);
    }
    assert_eq!(parse_rfc3339("2026-08-18T21:01:00.000+02:00", "offset").unwrap(), 1_787_079_660_000);
    assert!(parse_rfc3339("2026-02-29T00:00:00Z", "not a leap year").is_err());
    assert!(parse_rfc3339("2026-08-18 19:01:00Z", "space").is_err());
    assert!(compare_rfc3339("2026-08-18T19:01:00.1Z", "a", "2026-08-18T19:01:00.10001Z", "b").unwrap().is_lt());
}

#[test]
fn encoded_frames_read_back_as_the_same_events() {
    let contract = contract();
    let all: Vec<StreamEvent> = dto::from_value(section(&contract, &["events"])).unwrap();
    let events: Vec<StreamEvent> = all.into_iter().filter(|event| event.stream_id == "stream_fixture_01").collect();
    assert!(events.len() > 2);
    let wire: String = events.iter().map(encode_sse_frame).collect();
    let frames = parse_sse_frames(&wire).unwrap();
    let reconciled = reconcile_sse_frames(&frames, 0, &events[0].stream_id).unwrap();
    assert!(!reconciled.reconcile_required);
    assert_eq!(reconciled.events, events);
}
