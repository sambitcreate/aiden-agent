//! port-of: main/services/aiden-remote-protocol.test.ts
//! Contract revision 76 (main #1130): push registration and Live Activity tokens.

use aiden_json::{Value, json};
use aiden_remote_proto::push::{ApnsEnvironment, PushPlatform, PushRegistration, parse_live_activity_token};
use aiden_remote_proto::tokens::{HOST_CAPABILITIES, NEGOTIABLE_CAPABILITIES, OPT_IN_CAPABILITIES};
use aiden_remote_proto::{CONTRACT_REVISION, Capability, PUSH_CONTRACT_REVISION};
use base64::Engine as _;

fn key(bytes: usize) -> String {
    base64::engine::general_purpose::STANDARD.encode(vec![7; bytes])
}

fn ios() -> Value {
    json!({
        "platform": "ios",
        "apnsEnvironment": "production",
        "token": "a".repeat(64),
        "previewKey": key(32),
        "preferences": {
            "needsAnswer": true, "responseReady": true, "runFailed": true, "botNeedsMe": true,
            "scheduledTasks": true, "showMessageText": true
        }
    })
}

fn with(base: Value, fields: &[(&str, Option<Value>)]) -> Value {
    let mut out = base;
    let object = out.as_object_mut().unwrap();
    for (key, value) in fields {
        match value {
            Some(value) => drop(object.insert(*key, value.clone())),
            None => drop(object.remove(key)),
        }
    }
    out
}

/// ts: revision 76 adds push:alerts opt-in, strict push registration and live activity parsers, and OpenAPI routes
#[test]
fn revision_76_adds_push_alerts_opt_in_strict_push_registration_and_live_activity_parsers_and_openapi_routes() {
    assert_eq!((PUSH_CONTRACT_REVISION, CONTRACT_REVISION), (76, 76));
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::PushAlerts));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::PushAlerts));
    assert!(!HOST_CAPABILITIES.contains(&Capability::PushAlerts));

    let valid = PushRegistration::parse(&ios()).unwrap();
    assert_eq!(valid.platform, PushPlatform::Ios);
    assert_eq!(valid.apns_environment, Some(ApnsEnvironment::Production));
    assert_eq!(Value::Object(valid.to_object()), ios());

    let android = |fields: &[(&str, Option<Value>)]| {
        with(with(ios(), &[("platform", Some("android".into())), ("apnsEnvironment", None)]), fields)
    };
    let fcm = ("token", Some("fcm-token-1234567890".into()));
    assert!(PushRegistration::parse(&android(std::slice::from_ref(&fcm))).is_ok());
    for (refused, message) in [
        (
            with(ios(), &[("apnsEnvironment", None), ("environment", Some("production".into()))]),
            "Push registration has missing or unexpected fields.",
        ),
        (with(ios(), &[("apnsEnvironment", None)]), "Push registration has missing or unexpected fields."),
        (android(&[("token", Some("short".into()))]), "Push token must be a string between 16 and 4096 characters."),
        (android(&[fcm, ("previewKey", Some(key(16).into()))]), "Push previewKey must be base64 encoding of 32 bytes."),
        (with(ios(), &[("extra", Some(true.into()))]), "Push registration has missing or unexpected fields."),
        (with(ios(), &[("token", Some("z".repeat(64).into()))]), "iOS push token must be a hexadecimal string."),
        (
            with(ios(), &[("preferences", Some(json!({ "needsAnswer": true })))]),
            "Push preferences must contain the exact boolean flags.",
        ),
    ] {
        assert_eq!(PushRegistration::parse(&refused).unwrap_err().to_string(), message);
    }

    let token = "b".repeat(64);
    assert_eq!(parse_live_activity_token(&json!({ "token": token.clone() })).unwrap(), token);
    assert!(parse_live_activity_token(&json!({ "token": "not-hex!" })).is_err());
    assert!(parse_live_activity_token(&json!({ "token": token, "runId": "run" })).is_err());

    let spec = aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap();
    for (path, method) in [
        ("/device/push", "put"),
        ("/device/push", "delete"),
        ("/device/push/test", "post"),
        ("/device/push/live-activities/{runId}", "put"),
        ("/device/push/live-activities/{runId}", "delete"),
    ] {
        let operation = spec.get("paths").and_then(|paths| paths.get(path)).and_then(|item| item.get(method));
        let capability = operation.and_then(|operation| operation.get("x-aiden-capability"));
        assert_eq!(capability.and_then(Value::as_str), Some("push:alerts"), "{method} {path}");
    }
}

/// rust-only: a registration never prints its token or key
#[test]
fn a_registration_never_prints_its_token_or_key() {
    let registration = PushRegistration::parse(&ios()).unwrap();
    assert_eq!(format!("{registration:?}"), "PushRegistration(ios)");
}
