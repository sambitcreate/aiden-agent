//! port-of: main/services/aiden-remote-protocol.test.ts
//!
//! The v0.1 cases: pairing vector and identity, the wire allowlists, fail-closed pairing, server,
//! error and stream-event parsing, the endpoint grammar, sequence bounds, the strict JSON
//! reader, chat text bounds, SSE framing and stream input. Every other case is listed under
//! `excludedCases` in `rust/parity/entries/remote-foundation.json` with its milestone.

use aiden_json::{JsString, Object, Value, json};
use aiden_remote_proto::contract::parse_contract_core;
use aiden_remote_proto::dto::{parse_chat_projection, parse_stream_input_request, parse_stream_input_result};
use aiden_remote_proto::sse::{SseFrame, parse_sse_frames, parse_stream_event, reconcile_sse_frames};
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
