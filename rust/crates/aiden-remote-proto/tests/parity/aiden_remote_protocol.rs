//! port-of: main/services/aiden-remote-protocol.test.ts
//!
//! The v0.1 cases: pairing vector and identity, the wire allowlists, fail-closed pairing, server,
//! error and stream-event parsing, the endpoint grammar, sequence bounds, the strict JSON
//! reader, chat text bounds, SSE framing and stream input. Every other case is listed under
//! `excludedCases` in `rust/parity/entries/remote-foundation.json` with its milestone.

use aiden_json::{JsString, Object, Value, json};
use aiden_remote_proto::contract::parse_contract_core;
use aiden_remote_proto::dto::{parse_chat_projection, parse_stream_input_request, parse_stream_input_result};
use aiden_remote_proto::sse::{
    SseFrame, assert_ordered_events, parse_sse_frames, parse_stream_event, reconcile_sse_frames,
};
use aiden_remote_proto::{BASE_PATH, ErrorCode, MAX_SAFE_INTEGER, MAX_SSE_FRAME_BYTES};

fn json_file(relative: &str) -> Value {
    let text = aiden_testkit::repo_file(&format!("protocol/aiden-remote/v1/{relative}"));
    aiden_json::parse(&text).unwrap()
}

fn contract() -> Value {
    json_file("fixtures/contract.json")
}

fn openapi() -> Value {
    json_file("openapi.json")
}

fn record<'a>(value: &'a Value, label: &str) -> &'a Object {
    value.as_object().unwrap_or_else(|| panic!("{label} must be an object"))
}

fn record_mut<'a>(value: &'a mut Value, key: &str) -> &'a mut Object {
    value.as_object_mut().unwrap().get_mut(key).unwrap().as_object_mut().unwrap()
}

fn at<'a>(value: &'a Value, path: &[&str]) -> &'a Value {
    path.iter().fold(value, |current, key| current.get(key).unwrap_or_else(|| panic!("missing {key}")))
}

fn assert_err<T: std::fmt::Debug>(result: Result<T, aiden_remote_proto::ProtoError>, needle: &str, label: &str) {
    match result {
        Ok(value) => panic!("{label}: expected an error containing {needle:?}, got {value:?}"),
        Err(error) => {
            assert!(error.message().contains(needle), "{label}: {:?} does not contain {needle:?}", error.message())
        }
    }
}

fn assert_err_matches<T: std::fmt::Debug>(
    result: Result<T, aiden_remote_proto::ProtoError>,
    pattern: &str,
    label: &str,
) {
    let regex = fancy_regex::Regex::new(pattern).unwrap();
    match result {
        Ok(value) => panic!("{label}: expected an error matching {pattern:?}, got {value:?}"),
        Err(error) => {
            assert!(regex.is_match(error.message()).unwrap(), "{label}: {:?} !~ {pattern:?}", error.message())
        }
    }
}

// Keep this authority vector byte-for-byte aligned with
// AidenRemotePhase0Tests.testEndpointAuthorityGrammarMatchesDesktopVectors.
const ENDPOINT_AUTHORITY_VECTORS: &[(&str, bool)] = &[
    ("aiden.example.test", true),
    ("localhost", true),
    ("aiden-lan.local", true),
    ("192.168.1.42", true),
    ("192.0.2.1:443", true),
    ("aiden.0", false),
    ("aiden.123", false),
    ("aiden.example.test:1", true),
    ("aiden.example.test:65535", true),
    ("[::]", true),
    ("[::1]", true),
    ("[2001:db8::1]:443", true),
    ("[::ffff:192.0.2.1]", true),
    ("aiden.example.test:0443", false),
    ("aiden.example.test:00001", false),
    ("aiden.example.test:0", false),
    ("aiden.example.test:65536", false),
    ("aiden.example.test:abc", false),
    ("aiden.example.test:", false),
    (":443", false),
    ("aiden.example.test:1:2", false),
    ("aiden.example.test%2eexample.test", false),
    ("aiden.example.test%25", false),
    ("aiden\u{ff0e}example.test", false),
    ("aiden\u{0301}.example.test", false),
    ("aiden.example.test\u{0009}", false),
    ("aiden.example.test\u{001f}", false),
    ("aiden.example.test\u{007f}", false),
    ("aiden..example.test", false),
    ("-aiden.example.test", false),
    ("aiden-.example.test", false),
    ("aiden_example.test", false),
    ("123", false),
    ("192.168.001.1", false),
    ("256.1.1.1", false),
    ("[fe80::1%25en0]", false),
    ("[v1.fe]", false),
    ("[::1", false),
    ("[::1]x", false),
    ("::1", false),
    ("[::1]:00001", false),
    ("[::1]:65536", false),
    ("[2001:db8::1::2]", false),
    ("[192.0.2.1::]", false),
    ("[::ffff:192.000.2.1]", false),
    ("[2001:db8:0:0:0:0:0]", false),
];

/// `Buffer.from(value, "base64url")`.
fn base64url_decode(value: &str) -> Vec<u8> {
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let (mut bytes, mut buffer, mut bits) = (Vec::new(), 0u32, 0);
    for byte in value.bytes() {
        let index = alphabet.iter().position(|candidate| *candidate == byte).unwrap() as u32;
        buffer = (buffer << 6) | index;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            bytes.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    bytes
}

/// ts: shared manual pairing vector decrypts with the frozen cross-platform construction
#[test]
fn shared_manual_pairing_vector_decrypts_with_the_frozen_cross_platform_construction() {
    let vector = json_file("fixtures/manual-pairing-vector.json");
    let bootstrap = record(at(&vector, &["bootstrap"]), "manual bootstrap");
    let code = vector.get("code").and_then(Value::as_str).unwrap().replace('-', "");
    let payload = vector.get("payload").and_then(Value::as_str).unwrap();
    let crockford = fancy_regex::Regex::new("^[0-9A-HJKMNP-TV-Z]{20}$").unwrap();
    assert!(crockford.is_match(&code).unwrap());
    assert_eq!(bootstrap.get("kind").and_then(Value::as_str), Some("aiden-manual-pairing-v1"));
    assert_eq!(bootstrap.get("protocolVersion").and_then(Value::as_f64), Some(1.0));
    let session_id = bootstrap.get("sessionId").and_then(Value::as_str).unwrap();
    assert!(fancy_regex::Regex::new("^pairing_[A-Za-z0-9_-]{32}$").unwrap().is_match(session_id).unwrap());
    let field = |key: &str| bootstrap.get(key).and_then(Value::as_str).unwrap();

    let key = aiden_remote_crypto::hkdf_sha256(
        code.as_bytes(),
        &base64url_decode(field("salt")),
        format!("aiden-manual-pairing-v1\n{session_id}").as_bytes(),
        32,
    );
    let aad = format!("aiden-manual-pairing-v1\n{session_id}\n{}", field("expiresAt"));
    let plaintext = aiden_remote_crypto::open_aes_gcm(
        &key,
        &base64url_decode(field("nonce")),
        &base64url_decode(field("ciphertext")),
        &base64url_decode(field("tag")),
        aad.as_bytes(),
    )
    .unwrap();
    let plaintext = String::from_utf8(plaintext).unwrap();
    assert_eq!(plaintext, payload);
    let serialized_bootstrap = aiden_json::to_string(at(&vector, &["bootstrap"]));
    assert!(!serialized_bootstrap.contains(&code));
    let decrypted = aiden_json::parse(payload).unwrap();
    let secret = at(&decrypted, &["bootstrap", "secret"]).as_str().unwrap();
    assert!(fancy_regex::Regex::new("^[A-Za-z0-9_-]{43}$").unwrap().is_match(secret).unwrap());
    assert!(!serialized_bootstrap.contains(secret));
}

fn schema<'a>(document: &'a Value, name: &str) -> &'a Value {
    at(document, &["components", "schemas", name])
}

fn conditional_for_type<'a>(variants: &'a [Value], event_type: &str) -> Option<&'a Value> {
    variants.iter().find(|variant| {
        variant
            .get("if")
            .and_then(|condition| condition.get("properties"))
            .and_then(|properties| properties.get("type"))
            .and_then(|condition| condition.get("const"))
            .and_then(Value::as_str)
            == Some(event_type)
    })
}

/// ts: wire schemas are allowlists and pairing requires pinned HTTPS identity
#[test]
fn wire_schemas_are_allowlists_and_pairing_requires_pinned_https_identity() {
    let document = openapi();
    for name in [
        "Server",
        "Workspace",
        "Chat",
        "MessageAttachment",
        "FileIndex",
        "FileDocument",
        "GitResult",
        "ScheduledTask",
        "ErrorEnvelope",
        "PairingBootstrap",
        "GitDiffRequest",
        "GitCreateBranchRequest",
        "GitCheckoutRequest",
        "GitCommitRequest",
        "GitPushRequest",
        "GitCompareRequest",
        "GitComparisonDiffRequest",
        "GitCreateWorktreeRequest",
    ] {
        assert_eq!(
            schema(&document, name).get("additionalProperties"),
            Some(&Value::Bool(false)),
            "{name} must be an allowlist"
        );
    }
    let attachment_variants = schema(&document, "AttachmentUpload").get("oneOf").and_then(Value::as_array).unwrap();
    assert_eq!(attachment_variants.len(), 2);
    for variant in attachment_variants {
        assert_eq!(variant.get("additionalProperties"), Some(&Value::Bool(false)));
    }
    let git_variants = schema(&document, "GitProjection").get("oneOf").and_then(Value::as_array).unwrap();
    assert!(!git_variants.is_empty());
    for variant in git_variants {
        assert_eq!(variant.get("additionalProperties"), Some(&Value::Bool(false)));
    }

    let fixture = parse_contract_core(&contract()).unwrap();
    let bootstrap = &fixture.pairing_bootstrap;
    assert!(bootstrap.endpoint.starts_with("https://"));
    assert!(
        fancy_regex::Regex::new("^sha256/[A-Za-z0-9+/]{43}=$")
            .unwrap()
            .is_match(&bootstrap.server_spki_sha256)
            .unwrap()
    );
    assert!(bootstrap.secret.len() >= 32);
    assert_eq!(fixture.pairing_exchange.endpoint, bootstrap.endpoint);
    assert_eq!(fixture.pairing_exchange.server_spki_sha256, bootstrap.server_spki_sha256);

    for owner in ["PairingBootstrap", "PairingExchangeResponse"] {
        let pattern = at(schema(&document, owner), &["properties", "endpoint", "pattern"]).as_str().unwrap();
        let endpoint = fancy_regex::Regex::new(pattern).unwrap();
        for (authority, valid) in ENDPOINT_AUTHORITY_VECTORS {
            assert_eq!(
                endpoint.is_match(&format!("https://{authority}{BASE_PATH}")).unwrap(),
                *valid,
                "OpenAPI endpoint pattern disagrees for {authority}"
            );
        }
        assert!(!endpoint.is_match("https://user:secret@aiden.example.test/api/aiden/v1").unwrap());
    }
    assert_eq!(schema(&document, "WorkspacePatch").get("required"), Some(&json!(["confirmedForeground"])));
    assert_eq!(
        schema(&document, "MemorySettingsMutation").get("required"),
        Some(&json!(["enabled", "confirmedForeground"]))
    );
    assert_eq!(schema(&document, "ScheduleSettingsMutation").get("required"), Some(&json!(["confirmedForeground"])));
    let roles = at(schema(&document, "Message"), &["properties", "role", "enum"]).as_array().unwrap();
    assert!(!roles.contains(&Value::from("system")));
    assert_eq!(schema(&document, "ErrorDetails").get("additionalProperties"), Some(&Value::Bool(false)));
    let stream_event = schema(&document, "StreamEvent");
    assert_eq!(
        stream_event.get("additionalProperties"),
        Some(&Value::Bool(true)),
        "SSE envelopes must remain additively extensible"
    );
    let variants = stream_event.get("allOf").and_then(Value::as_array).unwrap();
    for (event_type, terminal) in [("heartbeat", false), ("done", true), ("error", true), ("cancelled", true)] {
        let conditional = conditional_for_type(variants, event_type).unwrap();
        assert_eq!(at(conditional, &["then", "properties", "terminal", "const"]), &Value::Bool(terminal));
    }
    let unknown =
        variants.iter().find(|variant| at(variant, &["if", "properties", "type"]).get("not").is_some()).unwrap();
    assert_eq!(at(unknown, &["then", "properties", "terminal", "const"]), &Value::Bool(false));
    let states = at(schema(&document, "StreamStatus"), &["properties", "state", "enum"]).as_array().unwrap();
    assert!(states.contains(&Value::from("reconciling")));
    let status = conditional_for_type(variants, "status").unwrap();
    assert_eq!(
        at(status, &["then", "properties", "payload", "properties", "state", "enum"]),
        &json!(["queued", "running", "waiting_for_approval", "reconciling"])
    );
    let codes: Vec<Value> = ErrorCode::ALL.iter().map(|code| Value::from(code.as_str())).collect();
    assert_eq!(schema(&document, "ErrorCode").get("enum"), Some(&Value::Array(codes)));
    let remote = at(schema(&document, "GitPushRequest"), &["properties", "remote", "pattern"]).as_str().unwrap();
    let safe_remote = fancy_regex::Regex::new(remote).unwrap();
    assert!(safe_remote.is_match("origin").unwrap());
    assert!(!safe_remote.is_match("https://user:secret@example.test/repo.git").unwrap());
}

fn mutated(edit: impl FnOnce(&mut Value)) -> Value {
    let mut value = contract();
    edit(&mut value);
    value
}

fn set(value: &mut Value, section: &str, key: &str, field: Value) {
    record_mut(value, section).insert(key, field);
}

fn error_body(value: &mut Value) -> &mut Object {
    record_mut(value, "error").get_mut("error").unwrap().as_object_mut().unwrap()
}

/// ts: pairing, typed SSE payloads, and error details fail closed
///
/// The chat-progress mutations (taskProgress, agentRoster, chatProgressEvents and
/// deviceCapabilitiesUpdate sections, and the progress-heartbeat fixture) port with chat
/// progress in v0.3; every other assertion is here.
#[test]
fn pairing_typed_sse_payloads_and_error_details_fail_closed() {
    let check = |value: Value, needle: &str| assert_err(parse_contract_core(&value), needle, needle);
    check(mutated(|value| set(value, "pairingBootstrap", "unexpected", Value::Bool(true))), "unsupported field");
    check(mutated(|value| set(value, "pairingExchange", "unexpected", Value::Bool(true))), "unsupported field");
    check(mutated(|value| set(value, "error", "unexpected", Value::Bool(true))), "unsupported field");
    check(
        mutated(|value| {
            error_body(value).insert("unexpected", Value::Bool(true));
        }),
        "unsupported field",
    );
    check(
        mutated(|value| {
            error_body(value).insert("details", json!({ "unexpected": true }));
        }),
        "unsupported field",
    );

    let regex = |value: Value, pattern: &str| assert_err_matches(parse_contract_core(&value), pattern, pattern);
    regex(
        mutated(|value| set(value, "pairingBootstrap", "instanceId", Value::from("i".repeat(129)))),
        "instanceId.*128",
    );
    regex(
        mutated(|value| set(value, "pairingExchange", "instanceId", Value::from("i".repeat(129)))),
        "instanceId.*128",
    );
    regex(mutated(|value| set(value, "pairingExchange", "deviceId", Value::from("d".repeat(129)))), "deviceId.*128");
    check(
        mutated(|value| {
            set(
                value,
                "pairingBootstrap",
                "endpoint",
                Value::from(format!("https://{}.test/api/aiden/v1", "é".repeat(1_020))),
            );
        }),
        "UTF-8 bytes",
    );
    check(
        mutated(|value| {
            set(value, "pairingBootstrap", "secret", Value::from("predictable-secret-that-is-long-enough"))
        }),
        "32 random bytes",
    );
    check(
        mutated(|value| {
            set(value, "pairingExchange", "endpoint", Value::from("https://other.example.test/api/aiden/v1"))
        }),
        "does not match bootstrap",
    );
    check(
        mutated(|value| {
            set(
                value,
                "pairingBootstrap",
                "endpoint",
                Value::from("https://user:secret@aiden-fixture.example.test/api/aiden/v1"),
            );
        }),
        "canonical HTTPS Aiden v1 URL",
    );
    for endpoint in [
        "https://:443/api/aiden/v1",
        "https://aiden-fixture.example.test:0/api/aiden/v1",
        "https://aiden-fixture.example.test:65536/api/aiden/v1",
        "https://aiden-fixture.example.test:abc/api/aiden/v1",
        "https://aiden-fixture.example.test/api/aiden/v1?",
        "https://aiden-fixture.example.test/api/aiden/v1#",
        "https://aiden-fixture.example.test/api/./aiden/v1",
        "https://aiden-fixture.example.test/api/aiden/../aiden/v1",
        "https://aiden-fixture.example.test/api/aiden/v1/../v1",
        "https://aiden-fixture.example.test/api/aiden/v1/%2e%2e/v1",
        "https://aiden-fixture.example.test/api/aiden/v1/%2E",
        "https://aiden-fixture.example.test/%61pi/aiden/v1",
        "https://aiden-fixture.example.test/api/aiden/%76%31",
    ] {
        check(
            mutated(|value| set(value, "pairingBootstrap", "endpoint", Value::from(endpoint))),
            "canonical HTTPS Aiden v1 URL",
        );
    }
    check(
        mutated(|value| set(value, "pairingBootstrap", "expiresAt", Value::from("2026-08-18T19:06:00.000Z"))),
        "five minutes",
    );
    check(
        mutated(|value| set(value, "pairingBootstrap", "expiresAt", Value::from("August 18, 2026 19:05:00 GMT"))),
        "strict RFC 3339",
    );
    regex(mutated(|value| set(value, "server", "serverTime", Value::from("not-a-date"))), "serverTime.*RFC 3339");
    regex(
        mutated(|value| {
            record_mut(value, "server").remove("serverTime");
        }),
        "serverTime.*RFC 3339",
    );
    for invalid in ["Uppercase".to_owned(), "future:feature".to_owned(), format!("f{}", "x".repeat(64))] {
        check(
            mutated(|value| set(value, "server", "features", json!(["chat-summaries-v1", invalid]))),
            "server feature is invalid",
        );
    }
    check(
        mutated(|value| set(value, "pairingExchange", "capabilities", json!(["admin:everything"]))),
        "Unknown pairing capability",
    );
    check(
        mutated(|value| set(value, "server", "serverCapabilities", json!(["admin:everything"]))),
        "Unknown server-supported capability",
    );
    check(
        mutated(|value| set(value, "server", "capabilities", json!(["bot:write"]))),
        "bot:write capability requires bot:read",
    );
    check(
        mutated(|value| set(value, "pairingExchange", "capabilities", json!(["bot:write"]))),
        "bot:write capability requires bot:read",
    );
    check(
        mutated(|value| set(value, "server", "serverCapabilities", json!(["bot:write"]))),
        "bot:write capability requires bot:read",
    );
    check(
        mutated(|value| {
            error_body(value).insert("details", json!({ "absolutePath": "/private/secret" }));
        }),
        "unsupported field",
    );
    for required in ["message", "requestId", "retryable"] {
        assert!(
            parse_contract_core(&mutated(|value| {
                error_body(value).remove(required);
            }))
            .is_err(),
            "{required}"
        );
    }
    for (field, detail) in [
        ("retryAfterSeconds", json!(86_401)),
        ("limit", json!(1_000_001)),
        ("minimumClientVersion", Value::from("v".repeat(41))),
        ("field", Value::from("f".repeat(121))),
    ] {
        let mut details = Object::new();
        details.insert(field, detail);
        check(
            mutated(|value| {
                error_body(value).insert("details", Value::Object(details));
            }),
            &format!("Error detail {field} is invalid"),
        );
    }

    let source = contract();
    let event = at(&source, &["events"]).as_array().unwrap()[0].clone();
    let with = |edit: &dyn Fn(&mut Object)| {
        let mut changed = event.clone();
        edit(changed.as_object_mut().unwrap());
        changed
    };
    let mut payload = record(&event, "event").get("payload").unwrap().clone();
    payload.as_object_mut().unwrap().insert("hiddenPrompt", Value::from("secret"));
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("payload", payload.clone());
        })),
        "unsupported field",
        "hiddenPrompt",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("payload", json!({ "chatId": "chat_fixture_01" }));
        })),
        "missing required field",
        "missing",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert(
                "payload",
                json!({ "chatId": "chat_fixture_01", "turnId": "turn_fixture_01", "nextSequence": "2" }),
            );
        })),
        "must be positive",
        "nextSequence",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("protocolVersion", json!(2));
        })),
        "unsupported protocolVersion",
        "version",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("streamId", Value::from(""));
        })),
        "non-empty string",
        "streamId",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("sequence", json!(0));
        })),
        "positive",
        "sequence",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("timestamp", Value::from("August 18, 2026 19:01:01 GMT"));
        })),
        "strict RFC 3339",
        "timestamp",
    );
    parse_stream_event(&with(&|e| {
        e.insert("futureEnvelopeMetadata", json!({ "ignored": true }));
    }))
    .unwrap();
    parse_stream_event(&with(&|e| {
        e.insert("type", Value::from("status"));
        e.insert("payload", json!({ "state": "reconciling" }));
    }))
    .unwrap();
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("type", Value::from("status"));
            e.insert("payload", json!({ "state": "done" }));
        })),
        "status state is invalid",
        "status",
    );
    for (code, message) in [
        ("idempotency_capacity", "Retry later."),
        ("idempotency_in_flight", "Still reconciling."),
        ("handle_capacity", "Browse again later."),
    ] {
        parse_stream_event(&with(&|e| {
            e.insert("type", Value::from("error"));
            e.insert("terminal", Value::Bool(true));
            e.insert("payload", json!({ "code": code, "message": message }));
        }))
        .unwrap();
    }
    assert_eq!(
        parse_stream_event(&with(&|e| {
            e.insert("type", Value::from("future_progress"));
            e.insert("terminal", Value::Bool(false));
            e.insert("payload", json!({}));
            e.insert("futureEnvelopeMetadata", Value::Bool(true));
        }))
        .unwrap(),
        None
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("type", Value::from("future_progress"));
            e.insert("terminal", Value::Bool(false));
            e.remove("payload");
        })),
        "payload must be an object",
        "payload",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("type", Value::from("future_progress"));
            e.insert("terminal", Value::Bool(false));
            e.insert("payload", json!({ "absolutePath": "/private/secret" }));
        })),
        "Forbidden Aiden Remote wire key",
        "forbidden",
    );
    assert_err(
        parse_stream_event(&with(&|e| {
            e.insert("type", Value::from("future_terminal"));
            e.insert("terminal", Value::Bool(true));
            e.insert("payload", json!({}));
        })),
        "Unknown terminal",
        "terminal",
    );

    let ordinary_progress = mutated(|value| {
        let progress = at(value, &["chatProgressEvents"]).as_array().unwrap()[0].clone();
        let mut first = progress;
        let first_record = first.as_object_mut().unwrap();
        first_record.insert("streamId", Value::from("stream_fixture_01"));
        first_record.insert("sequence", json!(1));
        value.as_object_mut().unwrap().get_mut("events").unwrap().as_array_mut().unwrap()[0] = first;
    });
    assert_err(
        parse_contract_core(&ordinary_progress),
        "task_update payload chatId must match the event streamId",
        "ordinary progress",
    );
}

/// ts: endpoint authority grammar stays exact across LAN and tailnet host forms
#[test]
fn endpoint_authority_grammar_stays_exact_across_lan_and_tailnet_host_forms() {
    for (authority, valid) in ENDPOINT_AUTHORITY_VECTORS {
        let endpoint = Value::from(format!("https://{authority}{BASE_PATH}"));
        let candidate = mutated(|value| {
            set(value, "pairingBootstrap", "endpoint", endpoint.clone());
            if *valid {
                set(value, "pairingExchange", "endpoint", endpoint.clone());
            }
        });
        if *valid {
            parse_contract_core(&candidate).unwrap_or_else(|error| panic!("{authority}: {error}"));
        } else {
            assert_err(parse_contract_core(&candidate), "canonical HTTPS Aiden v1 URL", authority);
        }
    }
}

/// ts: OpenAPI and runtime stream sequence bounds stay at the JSON safe-integer maximum
#[test]
fn openapi_and_runtime_stream_sequence_bounds_stay_at_the_json_safe_integer_maximum() {
    let document = openapi();
    let parameters = at(&document, &["paths", "/streams/{streamId}/events", "get", "parameters"]).as_array().unwrap();
    for name in ["Last-Event-ID", "after"] {
        let parameter = parameters
            .iter()
            .find(|candidate| candidate.get("name").and_then(Value::as_str) == Some(name))
            .unwrap_or_else(|| panic!("missing stream sequence parameter {name}"));
        assert_eq!(at(parameter, &["schema", "maximum"]).as_f64(), Some(MAX_SAFE_INTEGER as f64), "{name} maximum");
    }
    let status_properties = record(at(schema(&document, "StreamStatus"), &["properties"]), "StreamStatus properties");
    assert_eq!(
        at(&Value::Object(status_properties.clone()), &["lastSequence", "maximum"]).as_f64(),
        Some(MAX_SAFE_INTEGER as f64)
    );
    assert!(!status_properties.contains_key("approval"));
    assert_eq!(
        schema(&document, "PendingApproval").get("required"),
        Some(&json!([
            "approvalId",
            "streamId",
            "chatId",
            "summary",
            "toolCallId",
            "toolName",
            "expiresAt",
            "canAllow"
        ]))
    );
    assert_eq!(schema(&document, "StreamApprovalSnapshot").get("required"), Some(&json!(["approval"])));
    let stream_event = schema(&document, "StreamEvent");
    assert_eq!(at(stream_event, &["properties", "sequence", "maximum"]).as_f64(), Some(MAX_SAFE_INTEGER as f64));
    let variants = stream_event.get("allOf").and_then(Value::as_array).unwrap();
    let snapshot = conditional_for_type(variants, "snapshot").expect("missing snapshot conditional");
    assert_eq!(
        at(snapshot, &["then", "properties", "payload", "properties", "nextSequence", "maximum"]).as_f64(),
        Some(MAX_SAFE_INTEGER as f64)
    );

    let fixture = parse_contract_core(&contract()).unwrap();
    let event = fixture.events[0].to_value();
    let with = |key: &str, value: Value| {
        let mut changed = event.clone();
        changed.as_object_mut().unwrap().insert(key, value);
        changed
    };
    parse_stream_event(&with("sequence", Value::from(MAX_SAFE_INTEGER as f64))).unwrap();
    assert_err(parse_stream_event(&with("sequence", Value::from(9_007_199_254_740_992.0))), "safe integer", "sequence");
    parse_stream_event(&with(
        "payload",
        json!({ "chatId": "chat_fixture_01", "turnId": "turn_fixture_01", "nextSequence": 9_007_199_254_740_991_u64 }),
    ))
    .unwrap();
    assert_err(
        parse_stream_event(&with(
            "payload",
            json!({ "chatId": "chat_fixture_01", "turnId": "turn_fixture_01", "nextSequence": 9_007_199_254_740_992_u64 }),
        )),
        "positive",
        "nextSequence",
    );
}

/// ts: JSON entry points reject non-finite values, invalid UTF-16, and unsupported object graphs
///
/// A [`Value`] cannot hold a cycle, so the TS cyclic-metadata step has nothing to reject here;
/// every other step is ported.
#[test]
fn json_entry_points_reject_non_finite_values_invalid_utf_16_and_unsupported_object_graphs() {
    let fixture = parse_contract_core(&contract()).unwrap();
    let event = fixture.events[0].to_value();
    let with_metadata = |metadata: Value| {
        let mut changed = event.clone();
        changed.as_object_mut().unwrap().insert("futureEnvelopeMetadata", metadata);
        changed
    };
    for value in [f64::INFINITY, f64::NAN] {
        assert_err(
            parse_stream_event(&with_metadata(json!({ "value": 0 }).map_number(value))),
            "numbers must be finite",
            "finite",
        );
    }
    for token in ["Infinity", "NaN", "1e400"] {
        assert_err(parse_sse_frames(&format!("id: 1\ndata: {token}\n\n")), "Malformed Aiden SSE JSON data", token);
    }
    let mut deep = json!({});
    for _ in 0..129 {
        let mut wrapper = Object::new();
        wrapper.insert("nested", deep);
        deep = Value::Object(wrapper);
    }
    assert_err(parse_stream_event(&with_metadata(deep)), "maximum nesting depth", "depth");
    let mut many = Object::new();
    for index in 0..16_385 {
        many.insert(format!("key{index}"), Value::from(index as f64));
    }
    assert_err(parse_stream_event(&with_metadata(Value::Object(many))), "maximum object-key count", "keys");

    for escape in ["\\ud800", "\\udc00"] {
        assert_err(
            parse_sse_frames(&format!("id: 1\ndata: {{\"value\":\"{escape}\"}}\n\n")),
            "Malformed Aiden SSE JSON data",
            escape,
        );
    }
    let valid_pair = parse_sse_frames("id: 1\ndata: {\"value\":\"\\ud83d\\ude00\"}\n\n").unwrap();
    assert_eq!(valid_pair[0].data, json!({ "value": "😀" }));
    assert_err(
        parse_sse_frames("id: 1\ndata: {\"😀\":1,\"\\ud83d\\ude00\":2}\n\n"),
        "Malformed Aiden SSE JSON data",
        "duplicate",
    );
}

trait MapNumber {
    fn map_number(self, number: f64) -> Value;
}

impl MapNumber for Value {
    /// Replace `value` with a raw number (JSON text cannot spell a non-finite one).
    fn map_number(mut self, number: f64) -> Value {
        self.as_object_mut().unwrap().insert("value", Value::Number(number));
        self
    }
}

fn unicode_projection() -> Value {
    json!({
        "id": "chat-unicode",
        "workspaceId": "workspace-unicode",
        "title": format!("{}😀", "t".repeat(1_023)),
        "messages": [{
            "id": "message-unicode",
            "role": "assistant",
            "text": "😀",
            "createdAt": "2026-08-23T00:00:00.000Z",
            "timeline": {
                "version": 3,
                "generationId": "generation-unicode",
                "status": "completed",
                "startedAt": 1,
                "finishedAt": 2,
                "steps": [{
                    "id": "think-1",
                    "order": 0,
                    "kind": "thinking",
                    "startedAt": 1,
                    "updatedAt": 2,
                    "finishedAt": 2,
                    "contentOffset": 2,
                }],
            },
        }],
        "createdAt": "2026-08-23T00:00:00.000Z",
        "updatedAt": "2026-08-23T00:00:00.000Z",
        "revision": "revision-unicode",
    })
}

fn lone(prefix: &str, unit: u16, suffix: &str) -> Value {
    let mut units: Vec<u16> = prefix.encode_utf16().collect();
    units.push(unit);
    units.extend(suffix.encode_utf16());
    Value::String(JsString::from_utf16(&units))
}

/// ts: Chat text keeps scalar bounds, validates UTF-16 timeline offsets, and rejects lone surrogates
#[test]
fn chat_text_keeps_scalar_bounds_validates_utf_16_timeline_offsets_and_rejects_lone_surrogates() {
    let projection = unicode_projection();
    let parsed = parse_chat_projection(&projection).unwrap();
    assert_eq!(Some(parsed.title.as_str()), projection.get("title").and_then(Value::as_str));
    let timeline = parsed.messages[0].timeline.as_ref().unwrap();
    assert_eq!(at(timeline, &["steps"]).as_array().unwrap()[0].get("contentOffset").and_then(Value::as_f64), Some(2.0));

    let mut bad_title = projection.clone();
    bad_title.as_object_mut().unwrap().insert("title", lone("private-title-", 0xd800, "-tail"));
    let mut bad_text = projection.clone();
    let messages = bad_text.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap();
    messages[0].as_object_mut().unwrap().insert("text", lone("private-text-", 0xdc00, "-tail"));
    for invalid in [bad_title, bad_text] {
        assert_err(parse_chat_projection(&invalid), "characters", "lone surrogate");
    }
}

fn reasoning_projection() -> Value {
    json!({
        "id": "chat-1", "workspaceId": "workspace-1", "title": "Chat",
        "messages": [{ "id": "message-1", "role": "assistant", "text": "Done", "reasoning": "visible",
            "createdAt": "2026-08-23T00:00:00.000Z" }],
        "createdAt": "2026-08-23T00:00:00.000Z",
        "updatedAt": "2026-08-23T00:00:00.000Z", "revision": "revision-1",
    })
}

fn with_reasoning(reasoning: String) -> Value {
    let mut projection = reasoning_projection();
    let messages = projection.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap();
    messages[0].as_object_mut().unwrap().insert("reasoning", Value::from(reasoning));
    projection
}

/// ts: chat parser limits reasoning to regular assistants and 100,000 UTF-16 units
#[test]
fn chat_parser_limits_reasoning_to_regular_assistants_and_100_000_utf_16_units() {
    let projection = reasoning_projection();
    assert_eq!(parse_chat_projection(&projection).unwrap().messages[0].reasoning.as_deref(), Some("visible"));
    let mut bot = projection.clone();
    bot.as_object_mut().unwrap().insert("botId", Value::from("bot-1"));
    assert_err(parse_chat_projection(&bot), "regular-assistant-only", "bot");
    assert_err(parse_chat_projection(&with_reasoning("😀".repeat(60_000))), "UTF-16", "utf16");
    let reasoning =
        parse_chat_projection(&with_reasoning("😀".repeat(50_000))).unwrap().messages[0].reasoning.clone().unwrap();
    assert_eq!(reasoning.encode_utf16().count(), 100_000);
}

fn frame(id: &str, data: Value) -> SseFrame {
    SseFrame { id: id.to_owned(), data }
}

fn with_fields(value: &Value, fields: &[(&str, Value)]) -> Value {
    let mut changed = value.clone();
    for (key, field) in fields {
        changed.as_object_mut().unwrap().insert(*key, field.clone());
    }
    changed
}

/// ts: SSE framing resumes by id, ignores duplicates and unknown nonterminal events, and reconciles gaps
#[test]
fn sse_framing_resumes_by_id_ignores_duplicates_and_unknown_nonterminal_events_and_reconciles_gaps() {
    let fixture = parse_contract_core(&contract()).unwrap();
    let (first, second) = (&fixture.events[0], &fixture.events[1]);
    let wire = format!(
        "id: {}\ndata: {}\n\nid: {}\ndata: {}\n\n",
        first.sequence,
        first.to_json(),
        second.sequence,
        second.to_json()
    );
    let frames = parse_sse_frames(&wire).unwrap();
    assert_err(parse_sse_frames("id: 1\ndata: {\"a\":1,\"a\":2}\n\n"), "Malformed Aiden SSE JSON data", "dup");
    assert_err(
        parse_sse_frames("id: 1\ndata: {\"outer\":{\"a\":1,\"\\u0061\":2}}\n\n"),
        "Malformed Aiden SSE JSON data",
        "escaped dup",
    );
    assert_err(
        parse_sse_frames(&format!("id: 1\ndata: {}\n\n", "x".repeat(MAX_SSE_FRAME_BYTES))),
        "exceeds the byte limit",
        "size",
    );
    let stream = first.stream_id.as_str();
    let result = reconcile_sse_frames(&frames, 0, stream).unwrap();
    assert_eq!((result.events, result.reconcile_required), (vec![first.clone(), second.clone()], false));
    let result = reconcile_sse_frames(&frames, 1, stream).unwrap();
    assert_eq!((result.events, result.reconcile_required), (vec![second.clone()], false));
    assert!(reconcile_sse_frames(&[frame("3", frames[1].data.clone())], 1, stream).unwrap().reconcile_required);
    let resequenced = with_fields(&frames[1].data, &[("sequence", json!(3))]);
    assert!(reconcile_sse_frames(&[frame(&frames[1].id, resequenced)], 1, stream).unwrap().reconcile_required);
    let future = with_fields(
        &frames[0].data,
        &[("type", Value::from("future_progress")), ("terminal", Value::Bool(false)), ("payload", json!({}))],
    );
    let result = reconcile_sse_frames(&[frame("1", future.clone())], 0, stream).unwrap();
    assert_eq!((result.events.len(), result.reconcile_required), (0, false));
    let future_between = with_fields(&future, &[("sequence", json!(2))]);
    let third = with_fields(&second.to_value(), &[("sequence", json!(3))]);
    let result = reconcile_sse_frames(
        &[frame("1", first.to_value()), frame("2", future_between), frame("3", third.clone())],
        0,
        stream,
    )
    .unwrap();
    assert!(!result.reconcile_required);
    assert_eq!(result.events.iter().map(|event| event.to_value()).collect::<Vec<_>>(), vec![first.to_value(), third]);
    let terminal = with_fields(
        &first.to_value(),
        &[
            ("sequence", json!(1)),
            ("type", Value::from("done")),
            ("terminal", Value::Bool(true)),
            ("payload", json!({ "messageId": "message-terminal" })),
        ],
    );
    let after_terminal = with_fields(
        &second.to_value(),
        &[
            ("sequence", json!(2)),
            ("type", Value::from("heartbeat")),
            ("terminal", Value::Bool(false)),
            ("payload", json!({})),
        ],
    );
    let result = reconcile_sse_frames(&[frame("1", terminal), frame("2", after_terminal)], 0, stream).unwrap();
    assert!(result.reconcile_required);
    assert_eq!(result.events.iter().map(|event| event.event_type.as_str()).collect::<Vec<_>>(), vec!["done"]);
    let foreign = with_fields(&first.to_value(), &[("streamId", Value::from("stream_other"))]);
    assert!(reconcile_sse_frames(&[frame("1", foreign)], 0, stream).unwrap().reconcile_required);
    let foreign_future = with_fields(&future, &[("streamId", Value::from("stream_other"))]);
    assert!(reconcile_sse_frames(&[frame("1", foreign_future)], 0, stream).unwrap().reconcile_required);
}

/// ts: stream input contracts reject unknown modes, oversized text, and unknown reasons
#[test]
fn stream_input_contracts_reject_unknown_modes_oversized_text_and_unknown_reasons() {
    let admitted = parse_stream_input_result(&json!({
        "streamId": "stream_1", "chatId": "chat_1", "turnId": "turn_1", "mode": "steer",
        "status": "admitted", "queue": "steer", "committed": true, "messageId": "msg_1",
    }))
    .unwrap();
    assert_eq!(admitted.mode.as_str(), "steer");
    assert_eq!(admitted.status, "admitted");
    assert_eq!(admitted.queue, Some(aiden_remote_proto::dto::StreamInputQueue::Steer));

    let rejected = parse_stream_input_result(&json!({
        "streamId": "stream_1", "chatId": "chat_1", "turnId": "turn_1", "mode": "queue",
        "status": "rejected", "reason": "capacity", "committed": false,
    }))
    .unwrap();
    assert_eq!(rejected.reason, Some(aiden_remote_proto::dto::StreamInputRejection::Capacity));

    assert_err(parse_stream_input_request(&json!({ "mode": "read", "text": "x" })), "mode", "mode");
    assert_err(parse_stream_input_request(&json!({ "mode": "steer", "text": "x".repeat(200_001) })), "text", "text");
    assert_err(
        parse_stream_input_result(&json!({
            "streamId": "stream_1", "chatId": "chat_1", "turnId": "turn_1", "mode": "queue",
            "status": "rejected", "reason": "violence", "committed": false,
        })),
        "reason",
        "reason",
    );
    // Admitted receipts must name the queue lane; rejected receipts must not.
    assert_err(
        parse_stream_input_result(&json!({
            "streamId": "stream_1", "chatId": "chat_1", "turnId": "turn_1", "mode": "steer",
            "status": "admitted", "committed": true,
        })),
        "queue",
        "queue",
    );
}

// ---------------------------------------------------------------------------
// v0.2: the OpenAPI document and the revision 28/46/50/62/65/70 contracts
// ---------------------------------------------------------------------------

fn openapi_json() -> serde_json::Value {
    serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap()
}

/// Ajv's `{ $ref, components }` wrapper: the published document resolves every `$ref`.
fn schema_validator(spec: &serde_json::Value, schema: serde_json::Value) -> jsonschema::Validator {
    let mut root = schema;
    root["components"] = spec["components"].clone();
    jsonschema::validator_for(&root).unwrap()
}

fn named_validator(spec: &serde_json::Value, name: &str) -> jsonschema::Validator {
    schema_validator(spec, serde_json::json!({ "$ref": format!("#/components/schemas/{name}") }))
}

fn path_validator(spec: &serde_json::Value, route: &str, method: &str) -> jsonschema::Validator {
    let schema = spec["paths"][route][method]["requestBody"]["content"]["application/json"]["schema"].clone();
    schema_validator(spec, schema)
}

fn validates(validator: &jsonschema::Validator, value: &Value) -> bool {
    validator.is_valid(&serde_json::to_value(value).unwrap())
}

fn object_with(base: &Value, fields: &[(&str, Value)]) -> Value {
    let mut value = base.clone();
    let record = value.as_object_mut().unwrap();
    for (key, field) in fields {
        record.insert(*key, field.clone());
    }
    value
}

/// ts: mutation contracts require idempotency or revision preconditions
#[test]
fn mutation_contracts_require_idempotency_or_revision_preconditions() {
    let document = openapi_json();
    let parameter_refs = |route: &str, method: &str| -> Vec<String> {
        document["paths"][route][method]
            .get("parameters")
            .and_then(serde_json::Value::as_array)
            .map(|parameters| {
                parameters
                    .iter()
                    .filter_map(|parameter| parameter.get("$ref").and_then(serde_json::Value::as_str))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    };
    for (route, method) in [
        ("/workspaces", "post"),
        ("/chats/{chatId}/triage", "post"),
        ("/chats", "post"),
        ("/chats/{chatId}/move", "post"),
        ("/chats/{chatId}/fork", "post"),
        ("/chats/{chatId}/turns", "post"),
        ("/bots", "post"),
        ("/bots/{botId}/chats", "post"),
        ("/bots/{botId}/avatar", "put"),
        ("/streams/{streamId}/cancel", "post"),
        ("/streams/{streamId}/inputs", "post"),
        ("/approvals/{approvalId}/respond", "post"),
        ("/questions/{promptId}/respond", "post"),
        ("/workspaces/{workspaceId}/git/branches", "post"),
        ("/workspaces/{workspaceId}/git/checkout", "post"),
        ("/workspaces/{workspaceId}/git/commit", "post"),
        ("/workspaces/{workspaceId}/git/push", "post"),
        ("/workspaces/{workspaceId}/git/worktrees", "post"),
        ("/workspaces/{workspaceId}/git/managed-worktree", "delete"),
        ("/scheduled-tasks", "post"),
        ("/scheduled-tasks/{taskId}/pause", "post"),
        ("/scheduled-tasks/{taskId}/resume", "post"),
        ("/scheduled-tasks/{taskId}/run", "post"),
        ("/bots/{botId}/handoffs/{waitId}/answer", "post"),
        ("/bots/{botId}/handoffs/{waitId}/open-on-mac", "post"),
        ("/bots/{botId}/issues/{issueId}/act", "post"),
        ("/bots/{botId}/pause", "post"),
        ("/bots/{botId}/pause", "delete"),
    ] {
        assert!(
            parameter_refs(route, method).iter().any(|reference| reference == "#/components/parameters/IdempotencyKey"),
            "{method} {route}"
        );
    }
    for (route, method) in [
        ("/workspaces/{workspaceId}", "patch"),
        ("/workspaces/{workspaceId}", "delete"),
        ("/chats/{chatId}", "patch"),
        ("/chats/{chatId}", "delete"),
        ("/chats/{chatId}/fork", "post"),
        ("/bots/{botId}", "patch"),
        ("/bots/{botId}", "delete"),
        ("/bots/{botId}/capabilities", "patch"),
        ("/bots/{botId}/avatar", "put"),
        ("/bots/{botId}/avatar", "delete"),
        ("/scheduled-tasks/{taskId}", "patch"),
        ("/scheduled-tasks/{taskId}", "delete"),
        ("/scheduled-tasks/settings", "patch"),
        ("/scheduled-tasks/{taskId}/pause", "post"),
        ("/scheduled-tasks/{taskId}/resume", "post"),
        ("/chats/{chatId}/spending/allow-more", "post"),
        ("/bots/{botId}/spending/allow-more", "post"),
    ] {
        assert!(
            parameter_refs(route, method).iter().any(|reference| reference == "#/components/parameters/IfMatch"),
            "{method} {route}"
        );
    }
}

/// ts: produced-file OpenAPI constraints agree with runtime path and provenance validation
#[test]
fn produced_file_openapi_constraints_agree_with_runtime_path_and_provenance_validation() {
    let spec = openapi_json();
    let validate = named_validator(&spec, "GenerationToolStep");
    let base = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "write_file",
        "label": "Write file", "status": "completed", "startedAt": 1, "updatedAt": 1,
    });
    let mut paths = Vec::new();
    for separator in ["\u{2028}", "\u{2029}"] {
        for suffix in ["/b", "/../b", "/./b", "//b", "/"] {
            paths.push(format!("a/{separator}{suffix}"));
        }
    }
    for path in [
        "out/report.txt",
        "foo:bar.txt",
        "a:b/c.txt",
        "K:/secret",
        &"😀".repeat(121),
        &"😀".repeat(241),
        "/abs",
        "../secret",
        "a/../b",
        "a/./b",
        "a\\b",
        "a//b",
        "a/",
        "~file",
        "C:/secret",
        "bad\nname",
    ] {
        paths.push(path.to_owned());
    }
    for relative_path in paths {
        let file = json!({ "relativePath": relative_path, "operation": "written", "bytes": 12 });
        let expected = aiden_generation_core::recaps::parse_produced_file(Some(&file), "write_file").is_some();
        assert_eq!(validates(&validate, &object_with(&base, &[("producedFile", file)])), expected, "{relative_path}");
    }
    let produced_file = json!({ "relativePath": "report.txt", "operation": "written", "bytes": 12 });
    assert!(!validates(
        &validate,
        &object_with(&base, &[("producedFile", produced_file.clone()), ("status", Value::from("failed"))])
    ));
    assert!(!validates(
        &validate,
        &object_with(&base, &[("producedFile", produced_file.clone()), ("toolName", Value::from("mcp_write"))])
    ));
    assert!(!validates(
        &validate,
        &object_with(&base, &[("producedFile", produced_file.clone()), ("toolName", Value::from("edit_file"))])
    ));
    let edited = json!({ "relativePath": "report.txt", "operation": "edited", "bytes": 12 });
    assert!(validates(
        &validate,
        &object_with(&base, &[("producedFile", edited), ("toolName", Value::from("edit_file"))])
    ));
}

struct HostRecaps;

impl aiden_generation_core::recaps::StepRecaps for HostRecaps {
    fn questionnaire(&self, value: &Value) -> Option<Value> {
        aiden_composer_core::ask_user_question::parse_ask_user_question_recap(value).map(|recap| recap.to_value())
    }
    fn extraction(&self, value: &Value) -> Option<Value> {
        aiden_tools::web_extract::parse_web_extract_recap(value)
    }
}

fn timeline_step(step: Value, overrides: &[(&str, Value)]) -> Value {
    object_with(&step, overrides)
}

fn generation_timeline(step: Value) -> Value {
    json!({
        "version": 3,
        "generationId": "gen-1",
        "status": "completed",
        "startedAt": 1,
        "finishedAt": 1,
        "steps": [step],
    })
}

/// ts: questionnaire recap OpenAPI constraints agree with the runtime timeline parser
#[test]
fn questionnaire_recap_openapi_constraints_agree_with_the_runtime_timeline_parser() {
    let spec = openapi_json();
    let validate = named_validator(&spec, "GenerationTimeline");
    let step = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "ask_user_question",
        "label": "Ask a question", "status": "completed", "startedAt": 1, "updatedAt": 1, "finishedAt": 1,
        "contentOffset": 0,
    });
    let item = |kind: &str, answers: &[&str], question: &str, header: &str| {
        json!({
            "question": question,
            "header": header,
            "kind": kind,
            "answers": answers.iter().map(|answer| Value::from(*answer)).collect::<Vec<_>>(),
        })
    };
    let timeline = |questionnaire: Value, overrides: &[(&str, Value)]| {
        generation_timeline(timeline_step(object_with(&step, &[("questionnaire", questionnaire)]), overrides))
    };
    let answered = |items: Vec<Value>| json!({ "version": 1, "outcome": "answered", "items": items });
    let cases: Vec<(&str, Value, bool)> = vec![
        (
            "option and skipped",
            timeline(
                answered(vec![
                    item("option", &["Plain text"], "Which format?", "Format"),
                    item("skipped", &[], "Which format?", "Format"),
                ]),
                &[],
            ),
            true,
        ),
        (
            "multi and multi-line custom",
            timeline(
                answered(vec![
                    item("multi", &["A", "B"], "Which format?", "Format"),
                    item("custom", &["line one\n\tline two"], "Which format?", "Format"),
                ]),
                &[],
            ),
            true,
        ),
        (
            "dismissed, all skipped",
            timeline(
                json!({ "version": 1, "outcome": "dismissed", "items": [item("skipped", &[], "Which format?", "Format")] }),
                &[],
            ),
            true,
        ),
        (
            "expired, all skipped",
            timeline(
                json!({
                    "version": 1, "outcome": "expired",
                    "items": [item("skipped", &[], "Which format?", "Format"), item("skipped", &[], "Which format?", "Format")],
                }),
                &[],
            ),
            true,
        ),
        (
            "four items",
            timeline(answered((0..4).map(|_| item("skipped", &[], "Which format?", "Format")).collect()), &[]),
            true,
        ),
        (
            "60 astral code points in a label",
            timeline(answered(vec![item("option", &[&"😀".repeat(60)], "Which format?", "Format")]), &[]),
            true,
        ),
        (
            "61 code points in a label",
            timeline(answered(vec![item("option", &[&"x".repeat(61)], "Which format?", "Format")]), &[]),
            false,
        ),
        (
            "1000 astral code points of custom text",
            timeline(answered(vec![item("custom", &[&"😀".repeat(1000)], "Which format?", "Format")]), &[]),
            true,
        ),
        (
            "1001 code points of custom text",
            timeline(answered(vec![item("custom", &[&"x".repeat(1001)], "Which format?", "Format")]), &[]),
            false,
        ),
        (
            "16 astral code points in a header",
            timeline(answered(vec![item("skipped", &[], "Which?", &"😀".repeat(16))]), &[]),
            true,
        ),
        (
            "17 code points in a header",
            timeline(answered(vec![item("skipped", &[], "Which?", &"x".repeat(17))]), &[]),
            false,
        ),
        ("line separator in a question", timeline(answered(vec![item("skipped", &[], "a b", "Format")]), &[]), true),
        (
            "duplicate multi labels",
            timeline(answered(vec![item("multi", &["A", "A"], "Which format?", "Format")]), &[]),
            false,
        ),
        (
            "six multi labels",
            timeline(answered(vec![item("multi", &["A", "B", "C", "D", "E", "F"], "Which format?", "Format")]), &[]),
            false,
        ),
        ("empty multi", timeline(answered(vec![item("multi", &[], "Which format?", "Format")]), &[]), false),
        (
            "two option labels",
            timeline(answered(vec![item("option", &["A", "B"], "Which format?", "Format")]), &[]),
            false,
        ),
        (
            "two custom answers",
            timeline(answered(vec![item("custom", &["A", "B"], "Which format?", "Format")]), &[]),
            false,
        ),
        (
            "skipped with an answer",
            timeline(answered(vec![item("skipped", &["A"], "Which format?", "Format")]), &[]),
            false,
        ),
        (
            "dismissed with an option answer",
            timeline(
                json!({ "version": 1, "outcome": "dismissed", "items": [item("option", &["A"], "Which format?", "Format")] }),
                &[],
            ),
            false,
        ),
        (
            "expired with a custom answer",
            timeline(
                json!({ "version": 1, "outcome": "expired", "items": [item("custom", &["A"], "Which format?", "Format")] }),
                &[],
            ),
            false,
        ),
        ("bell in a question", timeline(answered(vec![item("skipped", &[], "ring\u{0007}", "Format")]), &[]), false),
        (
            "carriage return in an answer",
            timeline(answered(vec![item("custom", &["a\rb"], "Which format?", "Format")]), &[]),
            false,
        ),
        ("DEL in a header", timeline(answered(vec![item("skipped", &[], "Which?", "Fo\u{007F}rmat")]), &[]), false),
        ("blank question", timeline(answered(vec![item("skipped", &[], " \n\t ", "Format")]), &[]), false),
        (
            "no-break-space header",
            timeline(answered(vec![item("skipped", &[], "Which?", " \u{00A0}\u{FEFF}")]), &[]),
            false,
        ),
        (
            "blank option label",
            timeline(answered(vec![item("option", &["  "], "Which format?", "Format")]), &[]),
            false,
        ),
        (
            "five items",
            timeline(answered((0..5).map(|_| item("skipped", &[], "Which format?", "Format")).collect()), &[]),
            false,
        ),
        ("no items", timeline(answered(Vec::new()), &[]), false),
        (
            "unknown recap version",
            timeline(
                json!({ "version": 2, "outcome": "answered", "items": [item("skipped", &[], "Which format?", "Format")] }),
                &[],
            ),
            false,
        ),
        (
            "unknown outcome",
            timeline(
                json!({ "version": 1, "outcome": "cancelled", "items": [item("skipped", &[], "Which format?", "Format")] }),
                &[],
            ),
            false,
        ),
        ("unknown kind", timeline(answered(vec![item("text", &["A"], "Which format?", "Format")]), &[]), false),
        (
            "wrong tool",
            timeline(
                answered(vec![item("option", &["A"], "Which format?", "Format")]),
                &[("toolName", Value::from("read_file")), ("label", Value::from("Read file"))],
            ),
            false,
        ),
        (
            "failed step",
            timeline(
                answered(vec![item("option", &["A"], "Which format?", "Format")]),
                &[("status", Value::from("failed"))],
            ),
            false,
        ),
        (
            "running step",
            timeline(
                answered(vec![item("option", &["A"], "Which format?", "Format")]),
                &[("status", Value::from("running")), ("finishedAt", Value::Null)],
            ),
            false,
        ),
    ];
    let mut cases = cases;
    let version_two_step = {
        let mut step = step.clone();
        step.as_object_mut().unwrap().remove("contentOffset");
        step
    };
    cases.push((
        "version 2 timeline",
        json!({
            "version": 2, "generationId": "gen-1", "status": "completed", "startedAt": 1, "finishedAt": 1,
            "steps": [object_with(&version_two_step, &[
                ("questionnaire", answered(vec![item("option", &["A"], "Which format?", "Format")])),
            ])],
        }),
        false,
    ));
    for (name, candidate, expected) in cases {
        // `finishedAt: undefined` is dropped by `JSON.stringify`, and so is `finishedAt: null`.
        let wire = if name == "running step" {
            let object = candidate.as_object().unwrap();
            let steps = object.get("steps").unwrap().as_array().unwrap();
            let mut step = steps[0].as_object().unwrap().clone();
            step.remove("finishedAt");
            let mut timeline = object.clone();
            timeline.insert("steps", Value::Array(vec![Value::Object(step)]));
            Value::Object(timeline)
        } else {
            candidate
        };
        assert_eq!(validates(&validate, &wire), expected, "schema: {name}");
        let parsed = aiden_generation_core::timeline::parse_generation_timeline_value(&wire, None, None, &HostRecaps);
        assert_eq!(parsed.is_some(), expected, "runtime: {name}");
    }
    // Without the recap the base step is valid on both sides, so each rejection above is the
    // questionnaire rule rather than the surrounding step.
    let mut bare = step.clone();
    bare.as_object_mut().unwrap().remove("questionnaire");
    for overrides in [
        Vec::new(),
        vec![("toolName", Value::from("read_file")), ("label", Value::from("Read file"))],
        vec![("status", Value::from("failed"))],
    ] {
        let plain = generation_timeline(object_with(&bare, &overrides));
        assert!(validates(&validate, &plain), "{overrides:?}");
        assert!(
            aiden_generation_core::timeline::parse_generation_timeline_value(&plain, None, None, &HostRecaps).is_some(),
            "{overrides:?}"
        );
    }
    let version_two = json!({
        "version": 2, "generationId": "gen-1", "status": "completed", "startedAt": 1, "finishedAt": 1,
        "steps": [version_two_step],
    });
    assert!(validates(&validate, &version_two));
    assert!(
        aiden_generation_core::timeline::parse_generation_timeline_value(&version_two, None, None, &HostRecaps)
            .is_some()
    );
}

/// ts: web page extract recap OpenAPI constraints agree with the runtime timeline parser
#[test]
fn web_page_extract_recap_openapi_constraints_agree_with_the_runtime_timeline_parser() {
    let spec = openapi_json();
    let validate = named_validator(&spec, "GenerationTimeline");
    let step = json!({
        "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "web_fetch",
        "label": "Fetch web page", "status": "completed", "startedAt": 1, "updatedAt": 1, "finishedAt": 1,
        "contentOffset": 0, "detail": "acme.example",
    });
    let timeline = |extraction: Value, overrides: &[(&str, Value)]| {
        let mut with = overrides.to_vec();
        with.push(("extraction", extraction));
        generation_timeline(object_with(&step, &with))
    };
    let read = json!({
        "name": "pro_monthly", "status": "extracted", "value": "20", "confidence": 0.97,
        "sourceLine": "Pro is $20 per month.",
    });
    let recap = |fields: Vec<Value>, extra: &[(&str, Value)]| {
        object_with(&json!({ "version": 1, "host": "acme.example", "cut": false, "fields": fields }), extra)
    };
    let with_read = |overrides: &[(&str, Value)]| object_with(&read, overrides);
    let nulls =
        |count: usize| (0..count).map(|index| json!({ "name": format!("f{index}"), "status": "null" })).collect();
    let mut cases: Vec<(&str, Value, bool)> = vec![
        (
            "extracted, uncertain and null",
            timeline(
                recap(
                    vec![
                        read.clone(),
                        json!({"name": "seats", "status": "uncertain", "value": "50", "confidence": 0.4, "sourceLine": "Up to 50 seats."}),
                        json!({"name": "enterprise", "status": "null"}),
                    ],
                    &[],
                ),
                &[],
            ),
            true,
        ),
        (
            "a guess that is not on the page",
            timeline(
                recap(vec![json!({"name": "team", "status": "uncertain", "value": "1399", "notFound": true})], &[]),
                &[],
            ),
            true,
        ),
        (
            "an uncertain field with nothing to show",
            timeline(recap(vec![json!({"name": "team", "status": "uncertain"})], &[]), &[]),
            true,
        ),
        ("cut page", timeline(recap(vec![read.clone()], &[("cut", Value::Bool(true))]), &[]), true),
        ("failed extraction", timeline(recap(Vec::new(), &[("error", Value::from("quota"))]), &[]), true),
        ("sixteen fields", timeline(recap(nulls(16), &[]), &[]), true),
        (
            "200 astral code points in a value",
            timeline(recap(vec![with_read(&[("value", Value::from("😀".repeat(200)))])], &[]), &[]),
            true,
        ),
        (
            "201 code points in a source line",
            timeline(recap(vec![with_read(&[("sourceLine", Value::from("x".repeat(201)))])], &[]), &[]),
            false,
        ),
        ("seventeen fields", timeline(recap(nulls(17), &[]), &[]), false),
        ("no fields and no error", timeline(recap(Vec::new(), &[]), &[]), false),
        ("an error with fields", timeline(recap(vec![read.clone()], &[("error", Value::from("quota"))]), &[]), false),
        ("unknown error", timeline(recap(Vec::new(), &[("error", Value::from("teapot"))]), &[]), false),
        (
            "extracted without its page line",
            timeline(
                recap(vec![json!({"name": "pro", "status": "extracted", "value": "20", "confidence": 0.9})], &[]),
                &[],
            ),
            false,
        ),
        (
            "extracted without confidence",
            timeline(
                recap(
                    vec![json!({"name": "pro", "status": "extracted", "value": "20", "sourceLine": "Pro is $20."})],
                    &[],
                ),
                &[],
            ),
            false,
        ),
        (
            "extracted marked not found",
            timeline(recap(vec![with_read(&[("notFound", Value::Bool(true))])], &[]), &[]),
            false,
        ),
        (
            "null with a value",
            timeline(recap(vec![json!({"name": "pro", "status": "null", "value": "20"})], &[]), &[]),
            false,
        ),
        (
            "notFound false",
            timeline(recap(vec![json!({"name": "pro", "status": "uncertain", "notFound": false})], &[]), &[]),
            false,
        ),
        (
            "confidence above one",
            timeline(recap(vec![with_read(&[("confidence", Value::from(1.2))])], &[]), &[]),
            false,
        ),
        (
            "field name with a space",
            timeline(recap(vec![json!({"name": "pro monthly", "status": "null"})], &[]), &[]),
            false,
        ),
        (
            "field name starting with a digit",
            timeline(recap(vec![json!({"name": "1price", "status": "null"})], &[]), &[]),
            false,
        ),
        (
            "newline in a source line",
            timeline(recap(vec![with_read(&[("sourceLine", Value::from("Pro is\n$20"))])], &[]), &[]),
            false,
        ),
        (
            "double space in a value",
            timeline(recap(vec![with_read(&[("value", Value::from("20  USD"))])], &[]), &[]),
            false,
        ),
        (
            "trailing space in the host",
            timeline(recap(vec![read.clone()], &[("host", Value::from("acme.example "))]), &[]),
            false,
        ),
        (
            "no-break space in a value",
            timeline(recap(vec![with_read(&[("value", Value::from("20\u{a0}USD"))])], &[]), &[]),
            false,
        ),
        ("unknown status", timeline(recap(vec![json!({"name": "pro", "status": "maybe"})], &[]), &[]), false),
        ("unknown recap version", timeline(recap(vec![read.clone()], &[("version", Value::from(2))]), &[]), false),
        (
            "wrong tool",
            timeline(
                recap(vec![read.clone()], &[]),
                &[("toolName", Value::from("web_search")), ("label", Value::from("Search the web"))],
            ),
            false,
        ),
        ("failed step", timeline(recap(vec![read.clone()], &[]), &[("status", Value::from("failed"))]), false),
    ];
    let mut version_two_step = step.clone();
    version_two_step.as_object_mut().unwrap().remove("contentOffset");
    version_two_step.as_object_mut().unwrap().insert("extraction", recap(vec![read.clone()], &[]));
    cases.push((
        "version 2 timeline",
        json!({
            "version": 2, "generationId": "gen-1", "status": "completed", "startedAt": 1, "finishedAt": 1,
            "steps": [version_two_step],
        }),
        false,
    ));
    for (name, candidate, expected) in cases {
        assert_eq!(validates(&validate, &candidate), expected, "schema: {name}");
        let parsed =
            aiden_generation_core::timeline::parse_generation_timeline_value(&candidate, None, None, &HostRecaps);
        assert_eq!(parsed.is_some(), expected, "runtime: {name}");
    }
    // The wire refuses keys it does not name; the runtime parser rebuilds the recap, so a stray
    // key never reaches what the host sends.
    let stray = timeline(recap(vec![read.clone()], &[("page", Value::from("the whole page"))]), &[]);
    assert!(!validates(&validate, &stray));
    let rebuilt = aiden_generation_core::timeline::parse_generation_timeline_value(&stray, None, None, &HostRecaps)
        .expect("the runtime parser rebuilds the recap");
    assert!(validates(&validate, &rebuilt));
    // Without the recap the base step is valid on both sides, so each rejection above comes from
    // the extraction rule rather than the surrounding step.
    for overrides in [
        Vec::new(),
        vec![("toolName", Value::from("web_search")), ("label", Value::from("Search the web"))],
        vec![("status", Value::from("failed"))],
    ] {
        let plain = generation_timeline(object_with(&step, &overrides));
        assert!(validates(&validate, &plain), "{overrides:?}");
        assert!(
            aiden_generation_core::timeline::parse_generation_timeline_value(&plain, None, None, &HostRecaps).is_some(),
            "{overrides:?}"
        );
    }
}

/// ts: approval scope schemas accept the shared fixture and only allow-with-scope requests
#[test]
fn approval_scope_schemas_accept_the_shared_fixture_and_only_allow_with_scope_requests() {
    let spec = openapi_json();
    let pending = named_validator(&spec, "PendingApproval");
    let request = path_validator(&spec, "/approvals/{approvalId}/respond", "post");
    let fixture = contract();
    let approval = at(&fixture, &["streamApproval", "approval"]).clone();
    assert!(validates(&pending, &approval));
    let mut legacy = approval.clone();
    legacy.as_object_mut().unwrap().remove("scopes");
    assert!(validates(&pending, &legacy), "revision 16 servers omit scopes");
    assert!(
        !validates(&pending, &object_with(&approval, &[("scopes", json!(["once"]))])),
        "a once-only offer is omitted, not listed"
    );
    assert!(!validates(&pending, &object_with(&approval, &[("scopes", json!(["once", "forever"]))])));
    assert!(validates(&request, &json!({ "decision": "allow" })));
    assert!(validates(&request, &json!({ "decision": "allow", "scope": "always" })));
    assert!(!validates(&request, &json!({ "decision": "deny", "scope": "chat" })));
    assert!(!validates(&request, &json!({ "decision": "allow", "scope": "workspace" })));
}

/// ts: chat visuals arrive in revision 28 and a malformed visual never costs its message
#[test]
fn chat_visuals_arrive_in_revision_28_and_a_malformed_visual_never_costs_its_message() {
    let raw = contract();
    let fixture = parse_contract_core(&raw).unwrap();
    let message = fixture
        .chat
        .messages
        .iter()
        .find(|message| message.visuals.as_ref().is_some_and(|visuals| !visuals.is_empty()))
        .expect("the fixture chat carries visuals");
    let kinds: Vec<(&str, &str)> = message
        .visuals
        .as_ref()
        .unwrap()
        .iter()
        .map(|visual| (visual.kind.as_str(), visual.tool_call_id.as_deref().unwrap_or_default()))
        .collect();
    assert_eq!(kinds, vec![("html", "call-1"), ("ui", "call-2")]);
    for visual in message.visuals.as_ref().unwrap() {
        let attachment = message.attachments.as_ref().and_then(|attachments| {
            attachments
                .iter()
                .find(|attachment| Some(attachment.id.as_str()) == visual.snapshot_attachment_id.as_deref())
        });
        assert_eq!(attachment.map(|attachment| attachment.kind.as_str()), Some("image"));
    }

    let mut chat = at(&raw, &["chat"]).clone();
    let messages = chat.as_object_mut().unwrap().get_mut("messages").unwrap().as_array_mut().unwrap();
    let index = messages.iter().position(|message| message.get("visuals").is_some_and(Value::is_array)).unwrap();
    let target = messages[index].clone();
    let visuals = at(&target, &["visuals"]).as_array().unwrap();
    let (html, ui) = (visuals[0].clone(), visuals[1].clone());
    messages[index].as_object_mut().unwrap().insert(
        "visuals",
        Value::Array(vec![
            object_with(&html, &[("snapshotAttachmentId", Value::from("attachment-that-is-not-here"))]),
            object_with(&ui, &[("kind", Value::from("video"))]),
            object_with(&ui, &[("id", Value::from("ui_fixture_02")), ("title", Value::from(" padded "))]),
            object_with(&ui, &[("id", Value::from("ui_fixture_03")), ("toolCallId", Value::from("tool_fixture_01"))]),
            object_with(&ui, &[("id", Value::from("ui_fixture_04")), ("privateTree", json!({}))]),
            ui.clone(),
        ]),
    );
    let target_id = at(&target, &["id"]).as_str().unwrap().to_owned();
    let target_text = at(&target, &["text"]).clone();
    let parsed = parse_chat_projection(&chat).unwrap();
    let kept = parsed.messages.iter().find(|message| message.id == target_id).unwrap();
    assert_eq!(Some(kept.text.as_str()), target_text.as_str());
    assert_eq!(
        kept.visuals.as_ref().unwrap().iter().map(|visual| visual.id.as_str()).collect::<Vec<_>>(),
        vec!["ui_fixture_01"]
    );

    let mut revision27 = raw.clone();
    revision27.as_object_mut().unwrap().insert("contractRevision", json!(27));
    record_mut(&mut revision27, "hostHealth").insert("contractRevision", json!(27));
    assert_err(parse_contract_core(&revision27), "require contract revision 28", "visuals revision");
}

/// ts: raw upload fixtures need their own revision, and every client spells a picture's name the same way
#[test]
fn raw_upload_fixtures_need_their_own_revision_and_every_client_spells_a_pictures_name_the_same_way() {
    let raw = contract();
    let sections = aiden_remote_proto::fixture::parse_fixture_sections(&raw).unwrap();
    let uploads = sections.raw_uploads.as_ref().expect("the fixture carries raw uploads");
    assert_eq!(at(&uploads.request, &["encodedName"]).as_str(), Some("Caf%C3%A9%20photo.png"));
    let body = at(&uploads.request, &["bodyBase64"]).as_str().unwrap();
    let decoded = aiden_remote_proto::fixture::decode_base64(body);
    assert_eq!(at(&uploads.response, &["size"]).as_f64(), Some(decoded.len() as f64));
    assert_eq!(uploads.without_grant.error.code, aiden_remote_proto::ErrorCode::CapabilityDenied);

    assert_eq!(aiden_remote_proto::fixture::encode_attachment_name("it's (1)*!.png"), "it%27s%20%281%29%2A%21.png");
    assert_eq!(aiden_remote_proto::fixture::encode_attachment_name("a-b_c.d~e.jpg"), "a-b_c.d~e.jpg");
    assert_eq!(
        aiden_remote_proto::fixture::encode_attachment_name("写真 📷.jpeg"),
        "%E5%86%99%E7%9C%9F%20%F0%9F%93%B7.jpeg"
    );

    let mut older = raw.clone();
    for key in [
        "botAccessRequests",
        "botPlans",
        "botAllowed",
        "voiceInput",
        "stoppedSteps",
        "backgroundJobsChatSettled",
        "continueInNewChat",
        "streamRecovery",
        "agentSlider",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
        "chatNewWorktree",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", json!(49));
    record_mut(&mut older, "hostHealth").insert("contractRevision", json!(49));
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&older),
        "require contract revision 50",
        "raw uploads revision",
    );
    older.as_object_mut().unwrap().remove("rawUploads");
    assert!(
        aiden_remote_proto::fixture::parse_fixture_sections(&older).unwrap().raw_uploads.is_none(),
        "an older fixture carries no raw uploads"
    );

    let bad = |change: &dyn Fn(&mut Value)| {
        let mut copy = raw.clone();
        let uploads = copy.as_object_mut().unwrap().get_mut("rawUploads").unwrap();
        change(uploads);
        aiden_remote_proto::fixture::parse_fixture_sections(&copy)
    };
    assert_err(
        bad(&|uploads| {
            record_mut(uploads, "request").insert("encodedName", Value::from("Caf%C3%A9+photo.png"));
        }),
        "percent-encoded",
        "encoded name",
    );
    assert_err(
        bad(&|uploads| {
            let request = record_mut(uploads, "request");
            request.insert(
                "contentLength",
                json!(request.get("contentLength").and_then(Value::as_f64).unwrap() as u64 + 1),
            );
        }),
        "exact length",
        "content length",
    );
    assert_err(
        bad(&|uploads| {
            record_mut(uploads, "request").insert("contentType", Value::from("image/gif"));
        }),
        "PNG or JPEG",
        "content type",
    );
    assert_err(
        bad(&|uploads| {
            let response = record_mut(uploads, "response");
            response.insert("size", json!(response.get("size").and_then(Value::as_f64).unwrap() as u64 + 1));
        }),
        "describes the picture",
        "size",
    );
    assert_err(
        bad(&|uploads| {
            record_mut(uploads, "withoutGrant").insert(
                "error",
                json!({
                    "code": "not_found",
                    "message": "x",
                    "requestId": "request_fixture_50",
                    "retryable": false,
                }),
            );
        }),
        "capability_denied",
        "grant",
    );
}

/// ts: browser recordings need their own revision, and a recording step carries only a playable recap
#[test]
fn browser_recordings_need_their_own_revision_and_a_recording_step_carries_only_a_playable_recap() {
    let spec = openapi_json();
    let step_schema = named_validator(&spec, "GenerationToolStep");
    let raw = contract();
    let sections = aiden_remote_proto::fixture::parse_fixture_sections(&raw).unwrap();
    let recordings = sections.browser_recordings.as_ref().expect("the fixture carries browser recordings");
    let recording_id = at(&recordings.step, &["recording", "id"]).as_str().unwrap();
    assert!(recordings.recording_path.ends_with(&format!("/{recording_id}")));

    let mut older = raw.clone();
    for key in [
        "botAccessRequests",
        "botPlans",
        "botAllowed",
        "voiceInput",
        "stoppedSteps",
        "backgroundJobsChatSettled",
        "continueInNewChat",
        "streamRecovery",
        "agentSlider",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", json!(45));
    record_mut(&mut older, "hostHealth").insert("contractRevision", json!(45));
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&older),
        "require contract revision 46",
        "recording revision",
    );
    for key in ["browserRecordings", "spending", "backgroundJobs", "rawUploads", "chatNewWorktree"] {
        older.as_object_mut().unwrap().remove(key);
    }
    assert!(aiden_remote_proto::fixture::parse_fixture_sections(&older).unwrap().browser_recordings.is_none());

    let sample = at(&raw, &["browserRecordings", "step"]).clone();
    assert!(validates(&step_schema, &sample));
    let recording = at(&sample, &["recording"]).clone();
    let refused = [
        object_with(
            &sample,
            &[("recording", object_with(&recording, &[("path", Value::from("/Users/me/recording.mp4"))]))],
        ),
        object_with(&sample, &[("recording", object_with(&recording, &[("mimeType", Value::from("image/gif"))]))]),
        object_with(&sample, &[("toolName", Value::from("browser_screenshot"))]),
        object_with(&sample, &[("status", Value::from("running"))]),
    ];
    for refused in refused {
        assert!(!validates(&step_schema, &refused), "{}", aiden_json::to_string(&refused));
        let timeline = json!({
            "version": 3, "generationId": "g", "status": "completed", "startedAt": 0, "finishedAt": 0,
            "steps": [refused.clone()],
        });
        let parsed = aiden_generation_core::timeline::parse_generation_timeline_value(
            &timeline,
            None,
            None,
            &aiden_generation_core::recaps::NoRecaps,
        );
        assert_eq!(
            parsed
                .as_ref()
                .and_then(|timeline| at(timeline, &["steps"]).as_array())
                .and_then(|steps| steps.first())
                .and_then(|step| step.get("recording")),
            None
        );
    }

    let mut mismatched = raw.clone();
    record_mut(&mut mismatched, "browserRecordings").insert(
        "recordingPath",
        Value::from("/chats/chat_fixture_01/recordings/recording-11111111-2222-4333-8444-555555555555"),
    );
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&mismatched),
        "must name the recording",
        "recording path",
    );
}

/// ts: revision 62 reads only the steps Stop cancelled as stopped, and every other cancelled step stays an issue
#[test]
fn revision_62_reads_only_the_steps_stop_cancelled_as_stopped_and_every_other_cancelled_step_stays_an_issue() {
    assert_eq!(aiden_remote_proto::STOPPED_BY_USER_CONTRACT_REVISION, 62);
    assert_eq!(aiden_remote_proto::CONTRACT_REVISION, 73);
    let raw = contract();
    let sections = aiden_remote_proto::fixture::parse_fixture_sections(&raw).unwrap();
    let stopped = sections.stopped_steps.as_ref().expect("the fixture carries stopped steps");
    assert_eq!(stopped.stopped_step_ids, vec!["tool-3".to_owned()]);
    assert_eq!(
        stopped.issue_step_ids,
        vec!["tool-2".to_owned(), "tool-4".to_owned()],
        "a step cancelled before Stop is still an issue"
    );
    let flags: Vec<Option<bool>> = at(&stopped.timeline, &["steps"])
        .as_array()
        .unwrap()
        .iter()
        .map(|step| {
            (step.get("kind").and_then(Value::as_str) == Some("tool"))
                .then(|| step.get("stoppedByUser").and_then(Value::as_bool))
                .flatten()
        })
        .collect();
    assert_eq!(flags, vec![None, None, Some(true), None], "the mark survives the shared timeline parser");

    let mut wrong = raw.clone();
    {
        let section = record_mut(&mut wrong, "stoppedSteps");
        section.insert("stoppedStepIds", json!(["tool-2", "tool-3"]));
        section.insert("issueStepIds", json!(["tool-4"]));
    }
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&wrong),
        "marks different steps",
        "wrong stopped set",
    );
    let mut marked = raw.clone();
    record_mut(&mut marked, "stoppedSteps")
        .get_mut("timeline")
        .unwrap()
        .as_object_mut()
        .unwrap()
        .get_mut("steps")
        .unwrap()
        .as_array_mut()
        .unwrap()[3]
        .as_object_mut()
        .unwrap()
        .insert("stoppedByUser", Value::Bool(true));
    assert_err(aiden_remote_proto::fixture::parse_fixture_sections(&marked), "valid timeline", "mark on a failed step");
    let mut older = raw.clone();
    for key in [
        "backgroundJobsChatSettled",
        "continueInNewChat",
        "streamRecovery",
        "agentSlider",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    older.as_object_mut().unwrap().insert("contractRevision", json!(61));
    record_mut(&mut older, "hostHealth").insert("contractRevision", json!(61));
    assert_err(aiden_remote_proto::fixture::parse_fixture_sections(&older), "revision 62", "stopped steps revision");
    older.as_object_mut().unwrap().remove("stoppedSteps");
    assert!(aiden_remote_proto::fixture::parse_fixture_sections(&older).unwrap().stopped_steps.is_none());

    let spec = openapi_json();
    let step_schema = named_validator(&spec, "GenerationToolStep");
    let steps = at(&raw, &["stoppedSteps", "timeline", "steps"]).as_array().unwrap();
    let cancelled = steps[1].clone();
    let stopped_step = steps[2].clone();
    let failed = steps[3].clone();
    assert!(validates(&step_schema, &stopped_step));
    assert!(validates(&step_schema, &cancelled), "the field is optional, so older hosts stay valid");
    assert!(
        !validates(&step_schema, &object_with(&failed, &[("stoppedByUser", Value::Bool(true))])),
        "only a cancelled step can carry the mark"
    );
    assert!(!validates(&step_schema, &object_with(&stopped_step, &[("status", Value::from("completed"))])));
    assert!(
        !validates(&step_schema, &object_with(&stopped_step, &[("stoppedByUser", Value::Bool(false))])),
        "hosts send only the true marker"
    );

    let timeline_schema = named_validator(&spec, "GenerationTimeline");
    let mut older_stopped = stopped_step.clone();
    older_stopped.as_object_mut().unwrap().remove("contentOffset");
    let mut older_plain = older_stopped.clone();
    older_plain.as_object_mut().unwrap().remove("stoppedByUser");
    let timeline_of = |version: u8, step: &Value| {
        json!({
            "version": version, "generationId": "gen-1", "status": "cancelled", "startedAt": 1, "finishedAt": 2,
            "steps": [object_with(step, &[("order", json!(0))])],
        })
    };
    let current = timeline_of(3, &stopped_step);
    assert!(validates(&timeline_schema, &current));
    assert!(
        aiden_generation_core::timeline::parse_generation_timeline_value(
            &current,
            None,
            None,
            &aiden_generation_core::recaps::NoRecaps
        )
        .is_some()
    );
    for version in [1, 2] {
        let marked = timeline_of(version, &older_stopped);
        assert!(!validates(&timeline_schema, &marked), "schema: version {version} with the mark");
        assert_eq!(
            aiden_generation_core::timeline::parse_generation_timeline_value(
                &marked,
                None,
                None,
                &aiden_generation_core::recaps::NoRecaps
            ),
            None,
            "runtime: version {version} with the mark"
        );
        let plain = timeline_of(version, &older_plain);
        assert!(validates(&timeline_schema, &plain), "schema: version {version} without the mark");
        assert!(
            aiden_generation_core::timeline::parse_generation_timeline_value(
                &plain,
                None,
                None,
                &aiden_generation_core::recaps::NoRecaps
            )
            .is_some(),
            "runtime: version {version} without the mark"
        );
    }
}

/// ts: revision 65 distinguishes gap recovery snapshots from provider resets and gates stream:snapshot-reasons
#[test]
fn revision_65_distinguishes_gap_recovery_snapshots_from_provider_resets_and_gates_stream_snapshot_reasons() {
    assert_eq!(aiden_remote_proto::STREAM_SNAPSHOT_REASONS_CONTRACT_REVISION, 65);
    assert_eq!(aiden_remote_proto::CONTRACT_REVISION, 73);
    let raw = contract();
    let sections = aiden_remote_proto::fixture::parse_fixture_sections(&raw).unwrap();
    let recovery = sections.stream_recovery.as_ref().expect("the fixture carries stream recovery");
    let raw_gaps = at(&raw, &["streamRecovery", "gapEvents"]).as_array().unwrap();
    assert_eq!(recovery.gap_events.iter().map(|event| event.to_value()).collect::<Vec<_>>(), raw_gaps.clone());
    assert_eq!(at(&raw, &["streamRecovery", "capability"]).as_str(), Some("stream:snapshot-reasons"));
    let negotiated: aiden_remote_proto::dto::DeviceCapabilitiesUpdateRequest =
        aiden_remote_proto::dto::from_value(&json!({ "accepts": ["stream:snapshot-reasons"] })).unwrap();
    assert_eq!(negotiated.accepts, vec![aiden_remote_proto::Capability::StreamSnapshotReasons]);

    assert_ordered_events(&recovery.gap_events).unwrap();
    let mut legacy_first = vec![recovery.legacy_gap_snapshot.clone()];
    legacy_first.extend(recovery.gap_events.iter().skip(1).cloned());
    assert_ordered_events(&legacy_first).unwrap();
    assert_ordered_events(&recovery.reset_events).unwrap();

    let mut jumped = recovery.reset_events[1].clone();
    jumped.sequence = 5;
    jumped.payload.insert("nextSequence", json!(6));
    assert_err(assert_ordered_events(&[jumped]), "expected sequence 1, received 5", "reset jump");
    let mut bad_next = recovery.gap_events[0].clone();
    bad_next.payload.insert("nextSequence", json!(4099));
    assert_err(assert_ordered_events(&[bad_next]), "nextSequence must equal sequence + 1", "gap next");
    assert_err(assert_ordered_events(&recovery.gap_events[1..]), "expected sequence 1, received 4098", "gap tail");

    let first_gap = recovery.gap_events[0].to_value();
    for invalid_reason in [Value::from(""), Value::from("other"), Value::Null, json!(1), Value::Bool(true)] {
        let mut payload = at(&first_gap, &["payload"]).clone();
        payload.as_object_mut().unwrap().insert("reason", invalid_reason.clone());
        assert_err(
            parse_stream_event(&object_with(&first_gap, &[("payload", payload)])),
            "snapshot reason is invalid",
            "reason",
        );
    }
    let mut payload = at(&first_gap, &["payload"]).clone();
    payload.as_object_mut().unwrap().insert("extra", Value::Bool(true));
    assert_err(parse_stream_event(&object_with(&first_gap, &[("payload", payload)])), "unsupported field", "extra");

    let mut older = raw.clone();
    older.as_object_mut().unwrap().insert("contractRevision", json!(64));
    record_mut(&mut older, "hostHealth").insert("contractRevision", json!(64));
    assert_err(aiden_remote_proto::fixture::parse_fixture_sections(&older), "revision 65", "stream recovery revision");
    for key in [
        "streamRecovery",
        "agentSlider",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    assert!(aiden_remote_proto::fixture::parse_fixture_sections(&older).unwrap().stream_recovery.is_none());

    let spec = openapi_json();
    let stream_event = named_validator(&spec, "StreamEvent");
    for event in recovery.gap_events.iter().chain([&recovery.legacy_gap_snapshot]).chain(recovery.reset_events.iter()) {
        assert!(validates(&stream_event, &event.to_value()), "{}", aiden_json::to_string(&event.to_value()));
    }
    let mut unknown = at(&first_gap, &["payload"]).clone();
    unknown.as_object_mut().unwrap().insert("reason", Value::from("unknown"));
    assert!(!validates(&stream_event, &object_with(&first_gap, &[("payload", unknown)])));
}

fn slider_with_stop(slider: &Value, index: usize, patch: &[(&str, Value)]) -> Value {
    let mut slider = slider.clone();
    let stops = slider.as_object_mut().unwrap().get_mut("stops").unwrap().as_array_mut().unwrap();
    let stop = stops[index].clone();
    stops[index] = object_with(&stop, patch);
    slider
}

fn slider_without_stop_key(slider: &Value, index: usize, key: &str) -> Value {
    let mut slider = slider.clone();
    let stops = slider.as_object_mut().unwrap().get_mut("stops").unwrap().as_array_mut().unwrap();
    let mut stop = stops[index].clone();
    stop.as_object_mut().unwrap().remove(key);
    stops[index] = stop;
    slider
}

/// ts: revision 70 carries the Agent Slider on /models and the chat's own level, and gates chat:agent-slider
#[test]
fn revision_70_carries_the_agent_slider_on_models_and_the_chats_own_level_and_gates_chat_agent_slider() {
    assert_eq!(aiden_remote_proto::AGENT_SLIDER_CONTRACT_REVISION, 70);
    assert_eq!(aiden_remote_proto::CONTRACT_REVISION, 73);
    let raw = contract();
    let sections = aiden_remote_proto::fixture::parse_fixture_sections(&raw).unwrap();
    let section = sections.agent_slider.as_ref().expect("the fixture carries the Agent Slider");
    assert_eq!(at(&raw, &["agentSlider", "capability"]).as_str(), Some("chat:agent-slider"));
    assert_eq!(
        at(&section.models, &["agentSlider"]).clone(),
        at(&raw, &["agentSlider", "models", "agentSlider"]).clone()
    );
    assert_eq!(section.chat.thinking_level, Some(aiden_remote_proto::dto::ThinkingLevel::High));
    let negotiated: aiden_remote_proto::dto::DeviceCapabilitiesUpdateRequest =
        aiden_remote_proto::dto::from_value(&json!({ "accepts": ["chat:agent-slider"] })).unwrap();
    assert_eq!(negotiated.accepts, vec![aiden_remote_proto::Capability::ChatAgentSlider]);

    let slider = at(&raw, &["agentSlider", "models", "agentSlider"]).clone();
    let stops = at(&slider, &["stops"]).as_array().unwrap();
    let stop = |index: usize, patch: &[(&str, Value)]| slider_with_stop(&slider, index, patch);
    let without = |index: usize, key: &str| slider_without_stop_key(&slider, index, key);
    let mut eight: Vec<Value> = stops.clone();
    eight.extend(stops.iter().take(3).cloned());
    for (index, entry) in eight.iter_mut().enumerate() {
        entry.as_object_mut().unwrap().insert("id", Value::from(format!("stop_{index}")));
    }
    let provider_missing: Vec<Value> = stops
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            if index == 3 {
                json!({
                    "id": entry.get("id").unwrap().clone(),
                    "label": entry.get("label").unwrap().clone(),
                    "providerLabel": "Other Provider",
                    "availability": "provider-missing",
                })
            } else {
                entry.clone()
            }
        })
        .collect();
    let refused: Vec<(&str, Value)> = vec![
        ("two stops", object_with(&slider, &[("stops", Value::Array(stops.iter().take(2).cloned().collect()))])),
        ("eight stops", object_with(&slider, &[("stops", Value::Array(eight))])),
        ("repeated id", stop(1, &[("id", stops[0].get("id").unwrap().clone())])),
        ("home outside the stops", object_with(&slider, &[("homeStopId", Value::from("stop_ffffffff"))])),
        ("provider without model", without(1, "modelId")),
        ("level without model", stop(5, &[("thinkingLevel", Value::from("low"))])),
        ("model on an unassigned stop", stop(1, &[("availability", Value::from("unassigned"))])),
        ("ready without a model", stop(5, &[("availability", Value::from("ready"))])),
        (
            "ids on an unavailable stop",
            stop(
                3,
                &[
                    ("providerId", Value::from("provider_fixture_other")),
                    ("modelId", Value::from("model_fixture_other")),
                ],
            ),
        ),
        ("level on an unavailable stop", stop(3, &[("thinkingLevel", Value::from("max"))])),
        (
            "ids on a computer-only stop",
            stop(4, &[("providerId", Value::from("antigravity")), ("modelId", Value::from("agent"))]),
        ),
        ("labels on a computer-only stop", stop(4, &[("providerLabel", Value::from("Agent Provider"))])),
        ("provider label on an unassigned stop", stop(5, &[("providerLabel", Value::from("Fixture Provider"))])),
        ("model label on a model-missing stop", stop(3, &[("availability", Value::from("model-missing"))])),
        (
            "provider label on a provider-missing stop",
            object_with(&slider, &[("stops", Value::Array(provider_missing))]),
        ),
        ("provider label over 256 characters", stop(0, &[("providerLabel", Value::from("x".repeat(257)))])),
        ("empty model label", stop(0, &[("modelLabel", Value::from(""))])),
        ("unknown availability", stop(0, &[("availability", Value::from("busy"))])),
        ("unknown level", stop(1, &[("thinkingLevel", Value::from("extreme"))])),
        ("extra stop field", stop(0, &[("price", json!(1))])),
        ("control character label", stop(0, &[("label", Value::from("Fast\u{0007}"))])),
        ("label over 24 characters", stop(0, &[("label", Value::from("x".repeat(25)))])),
        ("padded label", stop(0, &[("label", Value::from(" Instant"))])),
    ];
    for (name, value) in refused {
        assert_err(aiden_remote_proto::agent_slider::parse_agent_slider(&value, "Agent Slider"), "", name);
    }

    let with_section = |patch: &[(&str, Value)]| {
        let mut fixture = raw.clone();
        let section = fixture.as_object_mut().unwrap().get_mut("agentSlider").unwrap().as_object_mut().unwrap();
        for (key, value) in patch {
            section.insert(*key, value.clone());
        }
        fixture
    };
    let turn = at(&raw, &["agentSlider", "turnRequest"]).clone();
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&with_section(&[(
            "turnRequest",
            object_with(&turn, &[("thinkingLevel", Value::from("low"))]),
        )])),
        "exactly a ready stop",
        "wrong level",
    );
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&with_section(&[(
            "turnRequest",
            json!({
                "text": "x", "providerId": "provider_fixture_other", "modelId": "model_fixture_other",
                "saveSelection": true,
            }),
        )])),
        "exactly a ready stop",
        "wrong model",
    );
    let mut unsaved = turn.clone();
    unsaved.as_object_mut().unwrap().remove("saveSelection");
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&with_section(&[("turnRequest", unsaved)])),
        "saveSelection",
        "saveSelection",
    );
    let parsed_stops = &section.slider.stops;
    let not_signed_in = parsed_stops.iter().find(|stop| stop.availability == "not-signed-in").unwrap();
    assert_eq!(
        aiden_json::to_value(not_signed_in).unwrap(),
        json!({
            "id": "stop_3d4e5f6a", "label": "Elsewhere", "providerLabel": "Other Provider",
            "modelLabel": "Other Model", "availability": "not-signed-in",
        })
    );
    let computer_only = parsed_stops.iter().find(|stop| stop.availability == "computer-only").unwrap();
    assert_eq!(
        aiden_json::to_value(computer_only).unwrap(),
        json!({ "id": "stop_5f6a7b8c", "label": "Agent", "availability": "computer-only" })
    );
    let chat_section = at(&raw, &["agentSlider", "chat"]).clone();
    assert_err(
        aiden_remote_proto::fixture::parse_fixture_sections(&with_section(&[(
            "chat",
            object_with(&chat_section, &[("thinkingLevel", Value::from("medium"))]),
        )])),
        "sent stop's selection",
        "chat level",
    );

    let chat = chat_section.clone();
    let mut modelless = chat.clone();
    {
        let record = modelless.as_object_mut().unwrap();
        record.remove("providerId");
        record.remove("modelId");
    }
    assert_err(parse_chat_projection(&modelless), "thinkingLevel needs a model", "modelless");
    assert_err(
        parse_chat_projection(&object_with(&chat, &[("botId", Value::from("bot_fixture_01"))])),
        "regular-chat-only",
        "bot chat",
    );
    assert_err(
        parse_chat_projection(&object_with(&chat, &[("thinkingLevel", Value::from("turbo"))])),
        "thinkingLevel is invalid",
        "level",
    );
    let mut legacy_chat = chat.clone();
    legacy_chat.as_object_mut().unwrap().remove("thinkingLevel");
    assert_eq!(parse_chat_projection(&legacy_chat).unwrap().thinking_level, None);

    let mut older = raw.clone();
    older.as_object_mut().unwrap().insert("contractRevision", json!(69));
    record_mut(&mut older, "hostHealth").insert("contractRevision", json!(69));
    assert_err(aiden_remote_proto::fixture::parse_fixture_sections(&older), "revision 70", "agent slider revision");
    for key in [
        "agentSlider",
        "phoneDirection",
        "liveVoice",
        "agentWorktrees",
        "agentBackground",
        "agentControl",
        "agentQuestions",
        "agentAcceptance",
        "agentCustom",
        "agentUsage",
        "agentWatchdog",
        "agentWorkflows",
        "agentWorkflowResume",
    ] {
        older.as_object_mut().unwrap().remove(key);
    }
    assert!(aiden_remote_proto::fixture::parse_fixture_sections(&older).unwrap().agent_slider.is_none());

    let spec = openapi_json();
    let models_schema = schema_validator(
        &spec,
        spec["paths"]["/models"]["get"]["responses"]["200"]["content"]["application/json"]["schema"].clone(),
    );
    let models = at(&raw, &["agentSlider", "models"]).clone();
    assert!(validates(&models_schema, &models));
    let mut legacy_models = models.clone();
    legacy_models.as_object_mut().unwrap().remove("agentSlider");
    assert!(validates(&models_schema, &legacy_models), "a host without a slider still validates");
    assert!(!validates(
        &models_schema,
        &object_with(&models, &[("agentSlider", stop(0, &[("availability", Value::from("busy"))]))])
    ));
    assert!(!validates(&models_schema, &object_with(&models, &[("agentSlider", without(1, "modelId"))])));
    assert!(
        !validates(
            &models_schema,
            &object_with(
                &models,
                &[(
                    "agentSlider",
                    stop(4, &[("providerId", Value::from("antigravity")), ("modelId", Value::from("agent"))])
                )]
            )
        ),
        "ids only on ready stops"
    );
    let defaults = at(&models, &["defaults"]).clone();
    assert!(!validates(
        &models_schema,
        &object_with(&models, &[("defaults", object_with(&defaults, &[("thinkingLevel", Value::from("turbo"))]),)])
    ));
    let chat_schema = named_validator(&spec, "Chat");
    assert!(validates(&chat_schema, &chat));
    assert!(!validates(&chat_schema, &modelless), "a level without a model is refused");
    assert!(
        !validates(&chat_schema, &object_with(&chat, &[("botId", Value::from("bot_fixture_01"))])),
        "a Bot chat carries no level"
    );
    assert!(validates(&chat_schema, &object_with(&legacy_chat, &[("botId", Value::from("bot_fixture_01"))])));
    let window_schema = named_validator(&spec, "ChatMessagesWindow");
    let window = json!({
        "chatId": chat.get("id").unwrap().clone(),
        "revision": chat.get("revision").unwrap().clone(),
        "messages": chat.get("messages").unwrap().clone(),
        "hasOlder": false,
        "workspaceId": chat.get("workspaceId").unwrap().clone(),
        "title": chat.get("title").unwrap().clone(),
        "providerId": chat.get("providerId").unwrap().clone(),
        "modelId": chat.get("modelId").unwrap().clone(),
        "thinkingLevel": chat.get("thinkingLevel").unwrap().clone(),
        "createdAt": chat.get("createdAt").unwrap().clone(),
        "updatedAt": chat.get("updatedAt").unwrap().clone(),
    });
    assert!(validates(&window_schema, &window));
    assert!(
        !validates(&window_schema, &object_with(&window, &[("botId", Value::from("bot_fixture_01"))])),
        "a Bot chat's window carries no level"
    );
    let mut levelless_window = window.clone();
    levelless_window.as_object_mut().unwrap().remove("thinkingLevel");
    assert!(validates(&window_schema, &object_with(&levelless_window, &[("botId", Value::from("bot_fixture_01"))])));
    let turn_schema = named_validator(&spec, "TurnStartRequest");
    assert!(validates(&turn_schema, &turn));
    assert!(!validates(&turn_schema, &object_with(&turn, &[("saveSelection", Value::from("yes"))])));
}
