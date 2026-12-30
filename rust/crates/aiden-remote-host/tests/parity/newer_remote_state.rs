//! Rust-only: phones paired with a newer Electron on the same profile (contract revision 77
//! and later) keep Remote Access working here and keep what they were granted there.

use aiden_json::{Value, json};
use aiden_remote_host::state::{
    DataStoreStateStorage, DeviceType, STATE_FILE, StateDocument, StateStorage as _, parse_state_document,
};
use aiden_remote_proto::Capability;

use crate::support::{Fixture, at, at_mut, caps, default_doc, obj_mut, push_caps};

const REV_74: &[&str] = &["inbox:events", "runs:prompt-snapshot"];
const REV_75: &[&str] = &["inbox:events", "runs:prompt-snapshot", "app-proposals:read"];
const REV_76: &[&str] = &["inbox:events", "runs:prompt-snapshot", "app-proposals:read", "push:alerts"];
/// No contract has it: it stands for whatever the next one adds.
const LATER: &str = "glasses:hud";

fn push(platform: &str) -> Value {
    let mut push = json!({
        "platform": platform,
        "token": "c".repeat(64),
        "previewKey": "AwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwMDAwM=",
        "preferences": {
            "needsAnswer": true, "responseReady": true, "runFailed": true, "botNeedsMe": true,
            "scheduledTasks": false, "showMessageText": true
        },
        "updatedAt": "2026-12-20T09:30:00.000Z"
    });
    if platform == "ios" {
        obj_mut(&mut push, "").insert("apnsEnvironment", "production".into());
    }
    push
}

/// A document with one device per contract revision, 73 (nothing newer) to 76, whose last two
/// also hold a grant from after 76, and the phones' credentials in the same order.
async fn paired_with_newer() -> (Value, Vec<String>) {
    let state = Fixture::new(None);
    state.registry.initialize().await.unwrap();
    let mut credentials = Vec::new();
    for (name, device_type) in [
        ("rev 73", DeviceType::Iphone),
        ("rev 74", DeviceType::Ipad),
        ("rev 75", DeviceType::Android),
        ("rev 76 ios", DeviceType::Iphone),
        ("rev 76 android", DeviceType::Android),
    ] {
        credentials.push(state.issue(name, device_type, "1").await.credential);
    }
    let mut document = state.stored();
    for (index, newer) in [(1, REV_74), (2, REV_75), (3, REV_76), (4, REV_76)] {
        push_caps(&mut document, index, newer);
        if index > 2 {
            push_caps(&mut document, index, &[LATER]);
        }
    }
    obj_mut(&mut document, "devices.3").insert("push", push("ios"));
    obj_mut(&mut document, "devices.4").insert("push", push("android"));
    (document, credentials)
}

fn with_device(change: impl FnOnce(&mut Value)) -> Value {
    let mut document = default_doc(1, None);
    let mut device = json!({
        "id": "device", "name": "Phone", "type": "iphone", "clientVersion": "1",
        "lookupDigest": "a".repeat(43), "credentialSalt": "b".repeat(43), "credentialDigest": "c".repeat(43),
        "capabilities": ["server:read"], "createdAt": 1, "lastSeenAt": 1
    });
    change(&mut device);
    *at_mut(&mut document, "devices") = Value::Array(vec![device]);
    document
}

/// rust-only: phones from every newer revision sign in and keep their grants and push registration
#[tokio::test]
async fn phones_from_every_newer_revision_sign_in_and_keep_their_grants_and_push_registration() {
    let (document, credentials) = paired_with_newer().await;
    let state = Fixture::new(Some(document.clone()));
    state.registry.initialize().await.unwrap();
    for (index, credential) in credentials.iter().enumerate() {
        let device = state.registry.authenticate(credential).await.unwrap().unwrap();
        assert!(device.has(Capability::ServerRead));
        // This build serves these revisions, so those grants work.
        assert_eq!(device.has(Capability::InboxEvents), index > 0);
        assert_eq!(device.has(Capability::RunsPromptSnapshot), index > 0);
        assert_eq!(device.has(Capability::AppProposalsRead), index > 1);
        assert_eq!(device.has(Capability::PushAlerts), index > 2);
        // The later one is kept, but this build can't be asked for anything with it.
        assert!(!device.capabilities.iter().any(|c| c.as_str() == LATER));
    }
    state.registry.set_display_name("Studio").await.unwrap();
    let stored = state.stored();
    assert_eq!(at(&stored, "displayName").as_str(), Some("Studio"));
    for index in 0..credentials.len() {
        assert_eq!(caps(&stored, index), caps(&document, index), "device {index}");
        assert_eq!(
            at(&stored, &format!("devices.{index}")).get("push"),
            at(&document, &format!("devices.{index}")).get("push"),
            "device {index}"
        );
    }
}

/// rust-only: negotiating here adds to a newer phones grants and removing it drops only its push
#[tokio::test]
async fn negotiating_here_adds_to_a_newer_phones_grants_and_removing_it_drops_only_its_push() {
    let (document, _) = paired_with_newer().await;
    let state = Fixture::new(Some(document.clone()));
    state.registry.initialize().await.unwrap();
    let id = at(&document, "devices.3.id").as_str().unwrap().to_owned();

    // Asking this build for a newer capability is refused, and doesn't lose the saved one.
    assert_eq!(state.registry.upgrade_device_capabilities(&id, &[LATER]).await.unwrap(), None);
    state.registry.upgrade_device_capabilities(&id, &["bot:activity"]).await.unwrap().unwrap();
    let after = caps(&state.stored(), 3);
    assert!(after.iter().any(|c| c == "bot:activity"));
    assert!(REV_76.iter().chain(&[LATER]).all(|newer| after.iter().any(|c| c == newer)));

    assert!(state.registry.revoke_device(&id).await.unwrap());
    let stored = state.stored();
    assert!(at(&stored, "devices.3").get("push").is_none(), "a removed phone gets no more alerts");
    assert_eq!(at(&stored, "devices.4").get("push"), Some(&push("android")));
}

/// rust-only: the production store reads and rewrites a newer document
#[tokio::test]
async fn the_production_store_reads_and_rewrites_a_newer_document() {
    let (document, _) = paired_with_newer().await;
    let root = tempfile::tempdir().unwrap();
    let path = root.path().join(STATE_FILE);
    std::fs::write(&path, aiden_json::to_string(&document)).unwrap();
    let fallback: StateDocument = parse_state_document(&default_doc(9, None), None).unwrap();
    let storage = DataStoreStateStorage::production(root.path(), &fallback, "Mac");
    let loaded = storage.load().await.unwrap();
    assert_eq!(loaded, document, "nothing is lost and the file isn't treated as damaged");
    let mut parsed = parse_state_document(&loaded, None).unwrap();
    parsed.enabled = true;
    storage.save(parsed.to_value()).await.unwrap();
    let saved = aiden_json::parse(&std::fs::read_to_string(&path).unwrap()).unwrap();
    assert_eq!(at(&saved, "devices"), at(&document, "devices"));
}

/// rust-only: a capability from a later contract is kept and damage still fails
#[test]
fn a_capability_from_a_later_contract_is_kept_and_damage_still_fails() {
    let list = |entries: Value| with_device(|d| *at_mut(d, "capabilities") = entries);
    let future = list(json!(["glasses:hud-v2", "server:read", "bot:future:part"]));
    let parsed = parse_state_document(&future, None).unwrap();
    assert_eq!(parsed.devices[0].capabilities, [Capability::ServerRead]);
    assert_eq!(caps(&parsed.to_value(), 0), ["server:read", "glasses:hud-v2", "bot:future:part"]);

    let many: Vec<Value> = (0..65).map(|i| Value::from(format!("later:c{i}"))).collect();
    for damaged in [
        json!(["server:read", 7]),
        json!(["server:read", null]),
        json!(["server:read", "everything"]),
        json!(["server:read", "Push:Alerts"]),
        json!(["server:read", "push: alerts"]),
        json!(["server:read", format!("later:{}", "x".repeat(64))]),
        json!(["push:alerts", "push:alerts"]),
        json!(["server:read", "server:read"]),
        Value::Array(many),
        json!("server:read"),
    ] {
        let error = parse_state_document(&list(damaged.clone()), None).unwrap_err().to_string();
        assert!(error.contains("invalid device"), "{damaged:?}: {error}");
    }
}

/// rust-only: a push registration is checked as the app that writes it checks it
#[test]
fn a_push_registration_is_checked_as_the_app_that_writes_it_checks_it() {
    let with_push = |push: Value| {
        with_device(|d| {
            d.as_object_mut().unwrap().insert("push", push);
        })
    };
    for platform in ["ios", "android"] {
        let parsed = parse_state_document(&with_push(push(platform)), None).unwrap();
        assert_eq!(at(&parsed.to_value(), "devices.0.push"), &push(platform));
        assert!(!format!("{parsed:?}").contains("AwMD"), "the preview key is never printed");
    }
    let set = |platform: &str, path: &str, value: Value| {
        let mut push = push(platform);
        *at_mut(&mut push, path) = value;
        push
    };
    let mut extra = push("ios");
    obj_mut(&mut extra, "").insert("credential", "x".into());
    let mut apns_on_android = push("android");
    obj_mut(&mut apns_on_android, "").insert("apnsEnvironment", "production".into());
    for damaged in [
        Value::Null,
        extra,
        apns_on_android,
        set("ios", "platform", "web".into()),
        set("ios", "token", "not hex".repeat(8).into()),
        set("android", "token", "short".into()),
        set("ios", "apnsEnvironment", "staging".into()),
        set("ios", "previewKey", "AAAA".into()),
        set("ios", "preferences.needsAnswer", 1.into()),
        set("ios", "preferences", json!({})),
        set("ios", "updatedAt", "yesterday".into()),
    ] {
        assert!(parse_state_document(&with_push(damaged.clone()), None).is_err(), "{damaged:?}");
    }
}
