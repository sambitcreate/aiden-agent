//! rust-only: contract revision 75 (main #1129), App Proposal cards for paired phones.

use aiden_json::{Value, json};
use aiden_remote_proto::Capability;
use aiden_remote_proto::fixture::parse_fixture_sections;
use aiden_remote_proto::fork::parse_device_capabilities_update_request;
use aiden_remote_proto::limits::APP_PROPOSALS_CONTRACT_REVISION;
use aiden_remote_proto::tokens::{NEGOTIABLE_CAPABILITIES, OPT_IN_CAPABILITIES};

fn json_file(relative: &str) -> Value {
    aiden_json::parse(&aiden_testkit::repo_file(&format!("protocol/aiden-remote/v1/{relative}"))).unwrap()
}

fn serde(value: &Value) -> serde_json::Value {
    serde_json::from_str(&aiden_json::to_string(value)).unwrap()
}

/// rust-only: revision 75 adds the app proposals opt in its fixture and its schemas
#[test]
fn revision_75_adds_the_app_proposals_opt_in_its_fixture_and_its_schemas() {
    assert_eq!(APP_PROPOSALS_CONTRACT_REVISION, 75);
    assert!(OPT_IN_CAPABILITIES.contains(&Capability::AppProposalsRead));
    assert!(NEGOTIABLE_CAPABILITIES.contains(&Capability::AppProposalsRead));
    let accepts = json!({ "accepts": ["app-proposals:read"] });
    assert_eq!(parse_device_capabilities_update_request(&accepts).unwrap(), ["app-proposals:read"]);

    let raw = json_file("fixtures/contract.json");
    let fixture = parse_fixture_sections(&raw).unwrap().app_proposals.unwrap();
    // A fixture of an older contract cannot carry the cards.
    let mut older = raw.clone();
    let object = older.as_object_mut().unwrap();
    object.insert("contractRevision", 74.into());
    object.get_mut("hostHealth").and_then(Value::as_object_mut).unwrap().insert("contractRevision", 74.into());
    let error = parse_fixture_sections(&older).err().unwrap().to_string();
    assert!(error.contains("revision 75"), "{error}");
    older.as_object_mut().unwrap().remove("appProposals");
    assert_eq!(parse_fixture_sections(&older).unwrap().app_proposals, None);

    let spec = serde(&json_file("openapi.json"));
    let schema = |name: &str| {
        let root = serde_json::json!({
            "$ref": format!("#/components/schemas/{name}"),
            "components": spec["components"].clone(),
        });
        jsonschema::validator_for(&root).unwrap()
    };
    for (name, key) in [
        ("AppProposalRef", "ref"),
        ("AppProposalView", "view"),
        ("AppProposalView", "settledView"),
        ("AppProposalView", "hostOnlyView"),
        ("AppProposalDecision", "decision"),
    ] {
        let entry = fixture.get(key).unwrap();
        assert!(schema(name).is_valid(&serde(entry)), "{key}");
        let mut extra = entry.clone();
        extra.as_object_mut().unwrap().insert("payload", "x".into());
        assert!(!schema(name).is_valid(&serde(&extra)), "{key} refuses a field it does not know");
    }
    let route = &spec["paths"]["/chats/{chatId}/proposals/{proposalId}"];
    assert_eq!(route["get"]["x-aiden-capability"], "app-proposals:read");
    assert_eq!(route["post"]["x-aiden-capability"], "app-controls:respond");
}
