//! port-of: renderer/lib/bot-peers-api.test.ts

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use aiden_json::{Value, parse};
use aiden_shared::bots::peers_api::create_bot_peer_api;
use aiden_testkit::assert_json_eq;

fn field<'a>(value: &'a Value, key: &str) -> &'a Value {
    value.get(key).expect("fixture field")
}

fn fixture() -> Value {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../protocol/aiden-remote/v1/fixtures/bot-peers.json");
    let text = std::fs::read_to_string(path).expect("bot-peers fixture");
    parse(&text).expect("fixture json")
}

/// ts: peer IPC client preserves original owner commands, string evidence IDs and missing records
#[test]
fn peer_ipc_client_preserves_original_owner_commands_string_evidence_ids_and_missing_records() {
    let fixture = fixture();
    let requests: Rc<RefCell<Vec<(String, Value)>>> = Rc::new(RefCell::new(Vec::new()));
    let api = create_bot_peer_api({
        let requests = Rc::clone(&requests);
        let fixture = fixture.clone();
        move |channel: &str, input: &Value| -> Result<Value, String> {
            requests.borrow_mut().push((channel.to_owned(), input.clone()));
            if channel.ends_with(":mutate") {
                return Ok(fixture.get("accepted").cloned().unwrap_or(Value::Null));
            }
            if channel.ends_with(":evidence") {
                return Ok(fixture.get("evidence").cloned().unwrap_or(Value::Null));
            }
            Ok(Value::Null)
        }
    });
    let command = field(&fixture, "approve").clone();
    let result = api.mutate(&command).unwrap();
    assert_eq!(result.get("ok"), Some(&Value::Bool(true)));
    {
        let requests = requests.borrow();
        assert_eq!(requests[0].0, "bots:peers:mutate");
        assert_json_eq(&requests[0].1, field(&fixture, "approve"));
    }
    let bot_id = field(field(&fixture, "settings"), "botId").as_str().unwrap();
    let exchange_id = field(field(&fixture, "detail"), "id").as_str().unwrap();
    let evidence = api.evidence(bot_id, exchange_id, "source").unwrap().unwrap();
    assert_eq!(evidence.get("submissionId").and_then(Value::as_str), Some("9007199254740993"));
    assert_eq!(evidence.get("entryId").and_then(Value::as_str), Some("9007199254740995"));
    assert!(api.exchange(bot_id, exchange_id).unwrap().is_none());
}

/// ts: peer IPC client rejects extra command authority, changed receipts and wrong-resource replies
#[test]
fn peer_ipc_client_rejects_extra_command_authority_changed_receipts_and_wrong_resource_replies() {
    let fixture = fixture();
    let calls = Rc::new(Cell::new(0usize));
    let reply = Rc::new(RefCell::new(field(&fixture, "accepted").clone()));
    let api = create_bot_peer_api({
        let calls = Rc::clone(&calls);
        let reply = Rc::clone(&reply);
        move |_channel: &str, _input: &Value| -> Result<Value, String> {
            calls.set(calls.get() + 1);
            Ok(reply.borrow().clone())
        }
    });
    let mut extra_authority = field(&fixture, "approve").clone();
    if let Some(object) = extra_authority.as_object_mut() {
        object.insert("rootBotId", Value::from("caller"));
    }
    assert!(api.mutate(&extra_authority).is_err());
    assert_eq!(calls.get(), 0);

    let mut changed_receipt = field(&fixture, "accepted").clone();
    if let Some(object) = changed_receipt.as_object_mut() {
        object.insert("mutationId", field(field(&fixture, "stop"), "mutationId").clone());
    }
    *reply.borrow_mut() = changed_receipt;
    assert!(api.mutate(field(&fixture, "approve")).is_err());

    let mut wrong_settings = field(&fixture, "settings").clone();
    if let Some(object) = wrong_settings.as_object_mut() {
        object.insert("botId", Value::from("other_bot"));
    }
    *reply.borrow_mut() = wrong_settings;
    let bot_id = field(field(&fixture, "settings"), "botId").as_str().unwrap();
    assert!(api.settings(bot_id).is_err());

    let exchange_id = field(field(&fixture, "detail"), "id").as_str().unwrap();
    let mut wrong_exchange = field(&fixture, "detail").clone();
    if let Some(object) = wrong_exchange.as_object_mut() {
        object.insert("id", Value::from("other_exchange"));
    }
    *reply.borrow_mut() = wrong_exchange;
    assert!(api.exchange(bot_id, exchange_id).is_err());

    let mut wrong_evidence = field(&fixture, "evidence").clone();
    if let Some(object) = wrong_evidence.as_object_mut() {
        object.insert("kind", Value::from("result"));
    }
    *reply.borrow_mut() = wrong_evidence;
    assert!(api.evidence(bot_id, exchange_id, "source").is_err());

    let mut leaked_detail = field(&fixture, "detail").clone();
    if let Some(object) = leaked_detail.as_object_mut() {
        object.insert("privateSourceClaim", Value::from("hidden"));
    }
    *reply.borrow_mut() = leaked_detail;
    assert!(api.exchange(bot_id, exchange_id).is_err());
}
