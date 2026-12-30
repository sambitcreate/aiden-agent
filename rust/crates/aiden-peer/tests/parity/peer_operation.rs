//! port-of: main/services/peer-operation.test.ts

use std::collections::HashMap;

use aiden_json::{Value, json};
use aiden_peer::{host_query_value, peer_operation_request, peer_operation_result, peer_request_url};
use pretty_assertions::assert_eq;
use regex::Regex;

const KEY: &str = "aiden-0123456789abcdef";

fn openapi() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap()
}

fn contract() -> Value {
    aiden_json::parse(&aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/contract.json")).unwrap()
}

fn g<'a>(mut v: &'a Value, path: &[&str]) -> &'a Value {
    for &key in path {
        v = v.get(key).unwrap_or_else(|| panic!("missing key {key} in path {path:?}"));
    }
    v
}

struct ContractRoute {
    operation_id: Option<String>,
    idempotent: bool,
    conditional: bool,
    query: HashMap<String, String>,
}

fn contract_route(spec: &Value, method: &str, url: &str) -> Option<ContractRoute> {
    let (pathname, search) = match url.split_once('?') {
        Some((p, s)) => (p, s),
        None => (url, ""),
    };
    let paths = spec.get("paths")?.as_object()?;
    let brace_re = Regex::new(r"\{[^}]+\}").unwrap();
    let method_lower = method.to_ascii_lowercase();
    for (template, methods) in paths {
        let pattern = format!("^{}$", brace_re.replace_all(template, "[^/]+"));
        let re = Regex::new(&pattern).unwrap();
        if !re.is_match(pathname) {
            continue;
        }
        let endpoint = methods.as_object()?.get(&method_lower)?;
        let params = endpoint.get("parameters").and_then(Value::as_array).cloned().unwrap_or_default();
        let refs: Vec<&str> = params.iter().filter_map(|e| e.get("$ref").and_then(Value::as_str)).collect();
        let query: HashMap<String, String> =
            url::form_urlencoded::parse(search.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        return Some(ContractRoute {
            operation_id: endpoint.get("operationId").and_then(Value::as_str).map(str::to_owned),
            idempotent: refs.iter().any(|r| r.ends_with("/IdempotencyKey")),
            conditional: refs.iter().any(|r| r.ends_with("/IfMatch")),
            query,
        });
    }
    None
}

/// ts: expanded peer operations resolve to the contract's routes, not arbitrary URLs
#[test]
fn expanded_peer_operations_resolve_to_the_contracts_routes_not_arbitrary_urls() {
    let spec = openapi();
    let long_att = format!("a{}", "x".repeat(200));
    let long_avatar = format!("avatar_revision_{}", "a".repeat(32));
    let staged_att = format!("att_{}", "A".repeat(43));
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({ "operation": "messagesWindow", "resourceId": "chat_1", "before": "msg:9", "limit": 50 }),
            "chatMessagesWindow",
        ),
        (
            json!({ "operation": "attachmentContent", "resourceId": "chat_1", "itemId": long_att }),
            "getChatAttachmentContent",
        ),
        (json!({ "operation": "skills", "resourceId": "chat_1" }), "getChatSkills"),
        (json!({ "operation": "tasks", "resourceId": "chat_1" }), "getChatTasks"),
        (json!({ "operation": "agents", "resourceId": "chat_1", "turnId": "turn_2" }), "getChatAgents"),
        (json!({ "operation": "streamQuestion", "resourceId": "stream_1" }), "getStreamQuestion"),
        (json!({ "operation": "bots" }), "listBots"),
        (json!({ "operation": "bot", "resourceId": "bot_1" }), "getBot"),
        (
            json!({ "operation": "botConversations", "query": "release notes & more", "botId": "bot_1", "limit": 20 }),
            "listBotConversations",
        ),
        (json!({ "operation": "botCapabilities", "botId": "bot_1" }), "getBotCapabilityCatalog"),
        (
            json!({ "operation": "markRead", "resourceId": "chat_1", "idempotencyKey": KEY, "body": { "throughMessageId": "m1" } }),
            "markChatRead",
        ),
        (
            json!({ "operation": "setTriage", "resourceId": "chat_1", "idempotencyKey": KEY, "body": { "done": true, "ifRevision": 2 } }),
            "setChatTriage",
        ),
        (
            json!({ "operation": "interruptAgent", "resourceId": "chat_1", "itemId": "agent_1", "idempotencyKey": KEY }),
            "interruptChatAgent",
        ),
        (json!({ "operation": "respondQuestion", "resourceId": "prompt_1", "idempotencyKey": KEY }), "respondQuestion"),
        (json!({ "operation": "inputs", "resourceId": "stream_1", "idempotencyKey": KEY }), "submitStreamInput"),
        (json!({ "operation": "runCancel", "resourceId": "run_1", "idempotencyKey": KEY }), "cancelRun"),
        (
            json!({ "operation": "runRespondApproval", "resourceId": "run_1", "itemId": "approval_1", "idempotencyKey": KEY }),
            "respondRunApproval",
        ),
        (
            json!({ "operation": "runRespondQuestion", "resourceId": "run_1", "itemId": "prompt_1", "idempotencyKey": KEY }),
            "respondRunQuestion",
        ),
        (json!({ "operation": "runInputs", "resourceId": "run_1", "idempotencyKey": KEY }), "submitRunInput"),
        (json!({ "operation": "createBotChat", "resourceId": "bot_1", "idempotencyKey": KEY }), "createBotChat"),
        (json!({ "operation": "botSessionImage", "resourceId": "bot_1", "itemId": "entry_7" }), "getBotSessionImage"),
        (json!({ "operation": "botAvatar", "resourceId": "bot_1", "itemId": long_avatar }), "getBotAvatarContent"),
        (
            json!({ "operation": "uploadAttachment", "resourceId": "chat_1", "body": { "name": "a.txt" } }),
            "uploadChatAttachment",
        ),
        (
            json!({ "operation": "removeAttachment", "resourceId": "chat_1", "itemId": staged_att }),
            "removeChatAttachment",
        ),
        (json!({ "operation": "botSession", "resourceId": "bot_1" }), "getBotSession"),
        (
            json!({ "operation": "botSessionEntries", "resourceId": "bot_1", "before": "entry_7", "limit": 50 }),
            "getBotSessionEntries",
        ),
        (
            json!({ "operation": "botWithdrawQueued", "resourceId": "bot_1", "itemId": "42", "idempotencyKey": KEY }),
            "withdrawBotQueuedMessage",
        ),
        (
            json!({ "operation": "botSend", "resourceId": "bot_1", "idempotencyKey": KEY, "body": { "text": "hi" } }),
            "sendBotMessage",
        ),
        (json!({ "operation": "botResume", "resourceId": "bot_1", "idempotencyKey": KEY }), "resumeBotSession"),
        (json!({ "operation": "botDismiss", "resourceId": "bot_1", "idempotencyKey": KEY }), "dismissBotSession"),
        (json!({ "operation": "botStop", "resourceId": "bot_1", "idempotencyKey": KEY }), "stopBotSession"),
        (
            json!({ "operation": "botAnswerQuestion", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY }),
            "answerBotQuestion",
        ),
        (
            json!({ "operation": "botAnswerHandoff", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "outcome": "done" } }),
            "answerBotHandoff",
        ),
        (
            json!({ "operation": "botHandoffOpenOnMac", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY }),
            "openBotHandoffOnMac",
        ),
        (json!({ "operation": "botPause", "resourceId": "bot_1", "idempotencyKey": KEY }), "pauseBot"),
        (json!({ "operation": "botUnpause", "resourceId": "bot_1", "idempotencyKey": KEY }), "unpauseBot"),
        (
            json!({ "operation": "botConnectionRequest", "resourceId": "bot_1", "idempotencyKey": KEY, "body": { "pluginId": "notion" } }),
            "requestBotConnection",
        ),
        (
            json!({ "operation": "botRespondPlan", "resourceId": "bot_1", "itemId": "plan-1", "idempotencyKey": KEY, "body": { "decision": "approve" } }),
            "respondBotPlan",
        ),
        (
            json!({ "operation": "botAnswerAccessRequest", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "choice": "once" } }),
            "answerBotAccessRequest",
        ),
        (
            json!({ "operation": "botRespondRoutineProposal", "resourceId": "bot_1", "itemId": "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10", "idempotencyKey": KEY, "body": { "decision": "accept" } }),
            "respondBotRoutineProposal",
        ),
        (
            json!({ "operation": "uploadBotAttachment", "resourceId": "bot_1", "body": { "name": "a.png" } }),
            "uploadBotAttachment",
        ),
        (
            json!({ "operation": "removeBotAttachment", "resourceId": "bot_1", "itemId": staged_att }),
            "removeBotAttachment",
        ),
    ];
    for (op, expected) in cases {
        let req = peer_operation_request(&op).unwrap_or_else(|e| panic!("failed {op:?}: {e}"));
        let route = contract_route(&spec, req.method.as_deref().unwrap_or("GET"), &req.path)
            .unwrap_or_else(|| panic!("no route for {} {}", req.method.as_deref().unwrap_or("GET"), req.path));
        assert_eq!(route.operation_id.as_deref(), Some(expected), "{op:?}");
        if route.idempotent {
            assert_eq!(req.idempotency_key.as_deref(), Some(KEY));
        }
        if route.conditional {
            assert!(req.revision.is_some());
        }
    }
    let search_req = peer_operation_request(&json!({
        "operation": "botConversations",
        "query": "release notes & more",
        "limit": 20,
    }))
    .unwrap();
    let search = contract_route(&spec, "GET", &search_req.path).unwrap();
    assert_eq!(search.query.get("query").map(String::as_str), Some("release notes & more"));
    assert_eq!(search.query.get("limit").map(String::as_str), Some("20"));
}

/// ts: expanded peer mutations demand a client-minted key and reject malformed parameters
#[test]
fn expanded_peer_mutations_demand_a_client_minted_key_and_reject_malformed_parameters() {
    for op in [
        "setTriage",
        "markRead",
        "interruptAgent",
        "respondQuestion",
        "inputs",
        "runCancel",
        "runRespondApproval",
        "runRespondQuestion",
        "runInputs",
        "createBotChat",
        "botSend",
        "botResume",
        "botDismiss",
        "botStop",
        "botAnswerQuestion",
        "botAnswerHandoff",
        "botHandoffOpenOnMac",
        "botPause",
        "botUnpause",
        "botConnectionRequest",
        "botRespondPlan",
        "botAnswerAccessRequest",
        "botRespondRoutineProposal",
    ] {
        assert!(
            peer_operation_request(&json!({
                "operation": op,
                "resourceId": "resource_1",
                "itemId": "item_1",
            }))
            .is_err(),
            "{op}"
        );
    }

    let long_q = "q".repeat(201);
    let bad_att = format!("../{}", "A".repeat(43));
    for invalid in [
        json!({ "operation": "messagesWindow", "resourceId": "chat_1", "limit": 0 }),
        json!({ "operation": "messagesWindow", "resourceId": "chat_1", "limit": 201 }),
        json!({ "operation": "messagesWindow", "resourceId": "chat_1", "before": "../x" }),
        json!({ "operation": "botConversations", "limit": 51 }),
        json!({ "operation": "botConversations", "query": long_q }),
        json!({ "operation": "attachmentContent", "resourceId": "chat_1", "itemId": "a/b" }),
        json!({ "operation": "botAnswerQuestion", "resourceId": "bot_1", "itemId": "wait/1", "idempotencyKey": KEY }),
        json!({ "operation": "botStop", "resourceId": "bot_1", "idempotencyKey": KEY, "body": { "force": true } }),
        json!({ "operation": "botAnswerHandoff", "resourceId": "bot_1", "itemId": "wait/1", "idempotencyKey": KEY, "body": { "outcome": "done" } }),
        json!({ "operation": "botAnswerHandoff", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "outcome": "maybe" } }),
        json!({ "operation": "botAnswerHandoff", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "outcome": "done", "note": "   " } }),
        json!({ "operation": "botAnswerHandoff", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "outcome": "done", "password": "x" } }),
        json!({ "operation": "botAnswerHandoff", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY }),
        json!({ "operation": "botHandoffOpenOnMac", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "url": "https://x" } }),
        json!({ "operation": "botPause", "resourceId": "bot_1", "idempotencyKey": KEY, "body": { "by": "mac" } }),
        json!({ "operation": "botRespondPlan", "resourceId": "bot_1", "itemId": "plan/1", "idempotencyKey": KEY, "body": { "decision": "approve" } }),
        json!({ "operation": "botRespondPlan", "resourceId": "bot_1", "itemId": "plan-1", "idempotencyKey": KEY, "body": { "decision": "always" } }),
        json!({ "operation": "botAnswerAccessRequest", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "choice": "forever" } }),
        json!({ "operation": "botAnswerAccessRequest", "resourceId": "bot_1", "itemId": "wait-1", "idempotencyKey": KEY, "body": { "choice": "once", "path": "/" } }),
        json!({ "operation": "botRespondRoutineProposal", "resourceId": "bot_1", "itemId": "not-a-proposal", "idempotencyKey": KEY, "body": { "decision": "accept" } }),
        json!({ "operation": "botRespondRoutineProposal", "resourceId": "bot_1", "itemId": "4b1f8a52-7f0e-4b8e-9d55-3f2c1a6b7e10", "idempotencyKey": KEY, "body": { "decision": "accept", "reason": "other" } }),
        json!({ "operation": "runCancel", "resourceId": "../../server", "idempotencyKey": KEY }),
        json!({ "operation": "bots", "url": "https://elsewhere" }),
        json!({ "operation": "removeAttachment", "resourceId": "chat_1", "itemId": "att_short" }),
        json!({ "operation": "removeAttachment", "resourceId": "chat_1", "itemId": bad_att }),
    ] {
        assert!(peer_operation_request(&invalid).is_err(), "{invalid:?}");
    }
}

/// ts: hand-off and pause operations send what the host's revision-37 routes take, and read their answers
#[test]
fn hand_off_and_pause_operations_send_what_the_hosts_revision_37_routes_take_and_read_their_answers() {
    let c = contract();
    let fixture = g(&c, &["botHandoffs"]);
    let wait_id = g(fixture, &["answer", "response", "waitId"]).as_str().unwrap();
    let answer = peer_operation_request(&json!({
        "operation": "botAnswerHandoff",
        "resourceId": "bot_1",
        "itemId": wait_id,
        "idempotencyKey": KEY,
        "body": g(fixture, &["answer", "request"]),
    }))
    .unwrap();
    assert_eq!(answer.path, format!("/bots/bot_1/handoffs/{wait_id}/answer"));
    assert_eq!(answer.body.as_ref(), Some(g(fixture, &["answer", "request"])));

    let err = peer_operation_request(&json!({
        "operation": "botAnswerHandoff",
        "resourceId": "bot_1",
        "itemId": "wait-1",
        "body": g(fixture, &["answer", "request"]),
    }))
    .unwrap_err();
    assert!(err.contains("Invalid peer text"), "got: {err}");

    assert_eq!(
        peer_operation_request(&json!({
            "operation": "botHandoffOpenOnMac",
            "resourceId": "bot_1",
            "itemId": "wait-1",
            "idempotencyKey": KEY,
        }))
        .unwrap()
        .body
        .as_ref(),
        Some(g(fixture, &["openOnMac", "request"]))
    );
    let pause = peer_operation_request(&json!({
        "operation": "botPause",
        "resourceId": "bot_1",
        "idempotencyKey": KEY,
    }))
    .unwrap();
    assert_eq!(pause.method.as_deref(), Some("POST"));
    assert_eq!(pause.path, "/bots/bot_1/pause");
    assert_eq!(pause.body.as_ref(), Some(g(fixture, &["pause", "request"])));

    let unpause = peer_operation_request(&json!({
        "operation": "botUnpause",
        "resourceId": "bot_1",
        "idempotencyKey": KEY,
        "body": {},
    }))
    .unwrap();
    assert_eq!(unpause.method.as_deref(), Some("DELETE"));
    assert_eq!(unpause.path, "/bots/bot_1/pause");
    assert_eq!(unpause.body, None);
    assert_eq!(unpause.idempotency_key.as_deref(), Some(KEY));

    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botAnswerHandoff" }),
            Some(g(fixture, &["answer", "response"]).clone())
        )
        .unwrap(),
        Some(g(fixture, &["answer", "response"]).clone())
    );
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botHandoffOpenOnMac" }),
            Some(g(fixture, &["openOnMac", "response"]).clone())
        )
        .unwrap(),
        Some(g(fixture, &["openOnMac", "response"]).clone())
    );
    assert_eq!(
        peer_operation_result(&json!({ "operation": "botPause" }), Some(g(fixture, &["pause", "response"]).clone()))
            .unwrap(),
        Some(g(fixture, &["pause", "response"]).clone())
    );
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botUnpause" }),
            Some(g(fixture, &["unpause", "response"]).clone())
        )
        .unwrap(),
        Some(g(fixture, &["unpause", "response"]).clone())
    );
    for (op, invalid) in [
        ("botAnswerHandoff", json!({ "waitId": "wait/1" })),
        ("botAnswerHandoff", json!({ "waitId": "wait-1", "extra": true })),
        ("botHandoffOpenOnMac", json!({ "waitId": "wait-1" })),
        ("botPause", json!({ "state": "asleep", "interrupted": false })),
        ("botUnpause", json!({})),
    ] {
        assert!(peer_operation_result(&json!({ "operation": op }), Some(invalid)).is_err(), "{op}");
    }
}

/// ts: only an attachment upload may send a body past the 1 MiB JSON cap
#[test]
fn only_an_attachment_upload_may_send_a_body_past_the_1_mib_json_cap() {
    let upload = peer_operation_request(&json!({
        "operation": "uploadAttachment",
        "resourceId": "chat_1",
        "body": {},
    }))
    .unwrap();
    assert!(upload.max_body_bytes.unwrap_or(0) >= 12 * 1024 * 1024);
    assert_eq!(upload.idempotency_key, None);
    let att_id = format!("att_{}", "A".repeat(43));
    for op in [
        json!({ "operation": "send", "resourceId": "chat_1", "idempotencyKey": KEY, "body": { "text": "hi" } }),
        json!({ "operation": "createChat", "idempotencyKey": KEY, "body": { "workspaceId": "ws" } }),
        json!({ "operation": "createWorkspace", "idempotencyKey": KEY, "body": { "mode": "scratch" } }),
        json!({ "operation": "removeAttachment", "resourceId": "chat_1", "itemId": att_id }),
    ] {
        assert_eq!(peer_operation_request(&op).unwrap().max_body_bytes, None, "{op:?}");
    }
}

/// ts: expanded peer reads reject malformed DTOs and attachment bytes stay bounded images
#[test]
fn expanded_peer_reads_reject_malformed_dtos_and_attachment_bytes_stay_bounded_images() {
    for op in [
        "messagesWindow",
        "skills",
        "tasks",
        "agents",
        "streamQuestion",
        "bots",
        "bot",
        "botConversations",
        "botCapabilities",
        "setTriage",
        "markRead",
        "interruptAgent",
        "respondQuestion",
        "inputs",
        "runCancel",
        "runRespondApproval",
        "runRespondQuestion",
        "runInputs",
        "createBotChat",
        "uploadAttachment",
        "removeAttachment",
    ] {
        assert!(peer_operation_result(&json!({ "operation": op }), Some(json!({}))).is_err(), "{op}");
    }

    let staged = json!({
        "id": format!("att_{}", "A".repeat(43)),
        "name": "notes.md",
        "mimeType": "text/markdown",
        "kind": "text",
        "size": 12,
        "expiresAt": "2026-10-03T12:10:00.000Z",
    });
    assert_eq!(
        peer_operation_result(&json!({ "operation": "uploadAttachment" }), Some(staged.clone())).unwrap(),
        Some(staged)
    );
    assert_eq!(peer_operation_result(&json!({ "operation": "removeAttachment" }), None).unwrap(), None);
    assert_eq!(peer_operation_result(&json!({ "operation": "markRead" }), None).unwrap(), None);

    let triage = json!({
        "chatId": "chat_1",
        "revision": 3,
        "updatedAt": "2026-11-02T10:00:00.000Z",
        "doneAt": "2026-11-02T10:00:00.000Z",
    });
    assert_eq!(
        peer_operation_result(&json!({ "operation": "setTriage" }), Some(triage.clone())).unwrap(),
        Some(triage)
    );
    assert!(
        peer_operation_result(
            &json!({ "operation": "setTriage" }),
            Some(json!({
                "chatId": "chat_1",
                "revision": 0,
                "updatedAt": "2026-11-02T10:00:00.000Z",
                "doneAt": "2026-11-02T10:00:00.000Z",
            }))
        )
        .is_err()
    );

    let png = json!([0x89, 0x50, 0x4e, 0x47]);
    let bytes_of = |content: &Value| -> (String, Vec<u8>) {
        // TS `{ mimeType, bytes }`: a plain byte copy, never the `data` it was read from.
        assert!(content.get("data").is_none());
        let mime = content.get("mimeType").and_then(Value::as_str).unwrap().to_owned();
        let bytes = content
            .get("bytes")
            .and_then(Value::as_array)
            .unwrap()
            .iter()
            .map(|b| u8::try_from(b.as_i64().unwrap()).unwrap())
            .collect();
        (mime, bytes)
    };
    let content = peer_operation_result(
        &json!({ "operation": "attachmentContent" }),
        Some(json!({ "mimeType": "image/png", "data": png })),
    )
    .unwrap()
    .unwrap();
    let (mime, bytes) = bytes_of(&content);
    assert_eq!(mime, "image/png");
    assert_eq!(bytes, vec![0x89, 0x50, 0x4e, 0x47]);
    // A Bot's shared image (revision 45) comes back the same way.
    let shared = peer_operation_result(
        &json!({ "operation": "botSessionImage" }),
        Some(json!({ "mimeType": "image/jpeg", "data": png })),
    )
    .unwrap()
    .unwrap();
    assert_eq!(bytes_of(&shared), ("image/jpeg".to_owned(), vec![0x89, 0x50, 0x4e, 0x47]));
    // A Bot's photo avatar too.
    let photo = peer_operation_result(
        &json!({ "operation": "botAvatar" }),
        Some(json!({ "mimeType": "image/png", "data": png })),
    )
    .unwrap()
    .unwrap();
    assert_eq!(bytes_of(&photo), ("image/png".to_owned(), vec![0x89, 0x50, 0x4e, 0x47]));
    for op in ["attachmentContent", "botSessionImage", "botAvatar"] {
        for invalid in [
            json!({ "mimeType": "text/html", "data": png }),
            json!({ "mimeType": "image/png", "data": [] }),
            json!({ "mimeType": "image/png", "data": "iVBOR" }),
        ] {
            assert!(peer_operation_result(&json!({ "operation": op }), Some(invalid)).is_err(), "{op}");
        }
    }
}

/// ts: fork operations reach the contract's fork routes with the headers each one declares
#[test]
fn fork_operations_reach_the_contracts_fork_routes_with_the_headers_each_one_declares() {
    let spec = openapi();
    let c = contract();
    let fork_req_body = g(&c, &["chatFork", "fork", "request"]);
    let fork = peer_operation_request(&json!({
        "operation": "forkChat",
        "resourceId": "chat_1",
        "body": fork_req_body,
        "idempotencyKey": KEY,
        "revision": "rev_1",
    }))
    .unwrap();
    let route = contract_route(&spec, fork.method.as_deref().unwrap_or("GET"), &fork.path).unwrap();
    assert_eq!(route.operation_id.as_deref(), Some("forkChat"));
    assert_eq!(fork.method.as_deref(), Some("POST"));
    assert!(route.idempotent && route.conditional);
    assert_eq!(fork.idempotency_key.as_deref(), Some(KEY));
    assert_eq!(fork.revision.as_deref(), Some("rev_1"));
    assert_eq!(fork.body.as_ref(), Some(fork_req_body));

    for (op, action) in [("forkSummaryRetry", "retry"), ("forkSummarySkip", "skip"), ("forkSummaryCancel", "cancel")] {
        let req = peer_operation_request(&json!({ "operation": op, "resourceId": "chat_1" })).unwrap();
        assert_eq!(req.path, format!("/chats/chat_1/fork-summary/{action}"));
        let summary_route = contract_route(&spec, req.method.as_deref().unwrap_or("GET"), &req.path).unwrap();
        assert_eq!(summary_route.operation_id.as_deref(), Some("chatForkSummaryAction"));
        assert!(!summary_route.idempotent);
        assert!(!summary_route.conditional);
        assert_eq!(req.idempotency_key, None);
        assert_eq!(req.revision, None);
        assert_eq!(req.body, Some(json!({})));
    }
}

/// ts: a fork without its key, revision or a well-formed cut point never leaves this Mac
#[test]
fn a_fork_without_its_key_revision_or_a_well_formed_cut_point_never_leaves_this_mac() {
    let valid = json!({
        "operation": "forkChat",
        "resourceId": "chat_1",
        "body": { "messageId": "m1", "position": "before" },
        "idempotencyKey": KEY,
        "revision": "rev_1",
    });
    assert!(peer_operation_request(&valid).is_ok());
    let long_focus = "x".repeat(1001);
    for invalid in [
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "before" }, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "before" }, "idempotencyKey": KEY }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "before" }, "idempotencyKey": "short", "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1" }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "middle" }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "../m1", "position": "after" }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "after", "extra": true }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "after", "summary": { "instructions": "x" } }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "after", "summary": { "focus": "   " } }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "chat_1", "body": { "messageId": "m1", "position": "after", "summary": { "focus": long_focus } }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkChat", "resourceId": "../server", "body": { "messageId": "m1", "position": "before" }, "idempotencyKey": KEY, "revision": "rev_1" }),
        json!({ "operation": "forkSummaryRetry", "resourceId": "chat_1", "body": { "force": true } }),
    ] {
        assert!(peer_operation_request(&invalid).is_err(), "{invalid:?}");
    }
    let max_focus = "x".repeat(1000);
    for summary in [json!({}), json!({ "focus": max_focus })] {
        let req = peer_operation_request(&json!({
            "operation": "forkChat",
            "resourceId": "chat_1",
            "body": { "messageId": "m1", "position": "after", "summary": summary },
            "idempotencyKey": KEY,
            "revision": "rev_1",
        }))
        .unwrap();
        assert_eq!(req.body, Some(json!({ "messageId": "m1", "position": "after", "summary": summary })));
    }
}

/// ts: fork answers are parsed into the contract's chat and prefill shapes
#[test]
fn fork_answers_are_parsed_into_the_contracts_chat_and_prefill_shapes() {
    let c = contract();
    let restaged = format!("att_{}", "B".repeat(43));
    let mut edit_fork = g(&c, &["chatFork", "editFork", "response"]).clone();
    if let Some(atts) = edit_fork
        .as_object_mut()
        .and_then(|o| o.get_mut("prefill"))
        .and_then(Value::as_object_mut)
        .and_then(|p| p.get_mut("attachments"))
        .and_then(Value::as_array_mut)
    {
        for a in atts {
            if let Some(obj) = a.as_object_mut() {
                obj.insert("id".to_owned(), Value::from(restaged.clone()));
            }
        }
    }
    let edited = peer_operation_result(&json!({ "operation": "forkChat" }), Some(edit_fork)).unwrap().unwrap();
    assert_eq!(g(&edited, &["chat", "id"]).as_str(), Some("chat_fixture_fork_02"));
    assert_eq!(g(&edited, &["chat", "forkedFrom", "position"]).as_str(), Some("before"));
    assert_eq!(g(&edited, &["prefill", "text"]).as_str(), Some("Now check the error codes."));
    let ids: Vec<&str> = g(&edited, &["prefill", "attachments"])
        .as_array()
        .unwrap()
        .iter()
        .map(|a| g(a, &["id"]).as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![restaged.as_str()]);

    let fork_chat = g(&c, &["chatFork", "fork", "response", "chat"]);
    let summarized =
        peer_operation_result(&json!({ "operation": "forkSummaryRetry" }), Some(fork_chat.clone())).unwrap().unwrap();
    assert_eq!(g(&summarized, &["forkedFrom", "summary", "state"]).as_str(), Some("pending"));
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "forkSummaryCancel" }),
            Some(g(&c, &["chatFork", "summaryCancel"]).clone()),
        )
        .unwrap(),
        Some(json!({ "cancelled": true }))
    );

    let mut plain = fork_chat.as_object().unwrap().clone();
    plain.remove("forkedFrom");
    assert!(
        peer_operation_result(&json!({ "operation": "forkChat" }), Some(json!({ "chat": Value::Object(plain) })))
            .is_err()
    );
    for op in ["forkChat", "forkSummaryRetry", "forkSummarySkip", "forkSummaryCancel"] {
        assert!(peer_operation_result(&json!({ "operation": op }), Some(json!({}))).is_err(), "{op}");
    }
    assert!(
        peer_operation_result(&json!({ "operation": "forkSummaryCancel" }), Some(json!({ "cancelled": "yes" })))
            .is_err()
    );
}

/// ts: server reads strip route trust before crossing into the renderer
#[test]
fn server_reads_strip_route_trust_before_crossing_into_the_renderer() {
    let c = contract();
    let base_server = g(&c, &["server"]);
    let mut server = base_server.as_object().unwrap().clone();
    server.insert(
        "peerRoutes".to_owned(),
        json!([{
            "endpoint": "https://private.local/api/aiden/v1",
            "caCertificateDerBase64": "private-route-trust",
            "serverSpkiSha256": "secret-pin",
        }]),
    );
    let with_routes = Value::Object(server.clone());
    assert_eq!(
        peer_operation_result(&json!({ "operation": "server" }), Some(with_routes)).unwrap(),
        Some(base_server.clone())
    );
    server.insert("nested".to_owned(), json!({ "credential": "still-forbidden" }));
    assert!(peer_operation_result(&json!({ "operation": "server" }), Some(Value::Object(server))).is_err());
}

/// ts: a newer host's Bot session reads here as far as this Mac understands it
#[test]
fn a_newer_hosts_bot_session_reads_here_as_far_as_this_mac_understands_it() {
    let session = peer_operation_result(
        &json!({ "operation": "botSession", "resourceId": "bot_1" }),
        Some(json!({
            "botId": "bot_1",
            "epoch": "e1",
            "seq": 3,
            "state": "hibernating",
            "interrupted": false,
            "entries": [
                { "type": "message", "id": "m1", "role": "assistant", "text": "Done." },
                { "type": "hand_off", "id": "h1", "text": "Sign in" },
            ],
            "hasOlder": false,
            "question": null,
            "approval": null,
            "rules": ["a field from a newer host"],
        })),
    )
    .unwrap()
    .unwrap();
    assert_eq!(g(&session, &["state"]).as_str(), Some("unavailable"));
    let ids: Vec<&str> =
        g(&session, &["entries"]).as_array().unwrap().iter().map(|e| g(e, &["id"]).as_str().unwrap()).collect();
    assert_eq!(ids, vec!["m1"]);
    assert!(
        peer_operation_result(
            &json!({ "operation": "botSession", "resourceId": "bot_1" }),
            Some(json!({ "botId": "bot_1" }))
        )
        .is_err()
    );
}

/// ts: the host's real Bot session, send receipt and controls pass this Mac's contract check
#[test]
fn the_hosts_real_bot_session_send_receipt_and_controls_pass_this_macs_contract_check() {
    let c = contract();
    for key in ["botSession", "botSessionNeedsModel", "botSessionCards"] {
        let fixture = g(&c, &[key]);
        let session =
            peer_operation_result(&json!({ "operation": "botSession", "resourceId": "bot_1" }), Some(fixture.clone()))
                .unwrap()
                .unwrap();
        assert_eq!(g(&session, &["botId"]), g(fixture, &["botId"]), "{key}");
    }
    let handoffs = g(&c, &["botHandoffs"]);
    let waiting = peer_operation_result(
        &json!({ "operation": "botSession", "resourceId": "bot_1" }),
        Some(g(handoffs, &["session"]).clone()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(g(&waiting, &["handoff"]), g(handoffs, &["session", "handoff"]));

    let paused = peer_operation_result(
        &json!({ "operation": "botSession", "resourceId": "bot_1" }),
        Some(g(handoffs, &["pausedSession"]).clone()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(g(&paused, &["state"]).as_str(), Some("paused"));
    assert_eq!(g(&paused, &["handoff"]), g(handoffs, &["pausedSession", "handoff"]));

    let asking = peer_operation_result(
        &json!({ "operation": "botSession", "resourceId": "bot_1" }),
        Some(g(&c, &["botAccessRequests", "session"]).clone()),
    )
    .unwrap()
    .unwrap();
    assert_eq!(g(&asking, &["accessRequest"]), g(&c, &["botAccessRequests", "session", "accessRequest"]));

    let plan_session = g(&c, &["botPlans", "session"]);
    let planning =
        peer_operation_result(&json!({ "operation": "botSession", "resourceId": "bot_1" }), Some(plan_session.clone()))
            .unwrap()
            .unwrap();
    assert_eq!(g(&planning, &["plan"]), g(plan_session, &["plan"]));

    let mut unreadable_plan_session = plan_session.as_object().unwrap().clone();
    let mut plan_obj = g(plan_session, &["plan"]).as_object().unwrap().clone();
    plan_obj.insert("status".to_owned(), Value::from("reconsidering"));
    unreadable_plan_session.insert("plan".to_owned(), Value::Object(plan_obj));
    let unreadable = peer_operation_result(
        &json!({ "operation": "botSession", "resourceId": "bot_1" }),
        Some(Value::Object(unreadable_plan_session)),
    )
    .unwrap()
    .unwrap();
    assert_eq!(g(&unreadable, &["plan"]), &Value::Null);

    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botSend", "resourceId": "bot_1" }),
            Some(g(&c, &["botSessionSend", "response"]).clone()),
        )
        .unwrap(),
        Some(g(&c, &["botSessionSend", "response"]).clone())
    );
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botResume", "resourceId": "bot_1" }),
            Some(g(&c, &["botSessionResume", "response"]).clone()),
        )
        .unwrap(),
        Some(g(&c, &["botSessionResume", "response"]).clone())
    );
    assert!(
        peer_operation_result(
            &json!({ "operation": "botResume", "resourceId": "bot_1" }),
            Some(g(&c, &["botSessionSend", "response"]).clone()),
        )
        .is_err()
    );
}

/// ts: a context pressure read names the host's route, and its model pair travels whole and literal
#[test]
fn a_context_pressure_read_names_the_hosts_route_and_its_model_pair_travels_whole_and_literal() {
    let spec = openapi();
    let own = peer_operation_request(&json!({ "operation": "contextPressure", "resourceId": "chat_1" })).unwrap();
    assert_eq!(
        contract_route(&spec, own.method.as_deref().unwrap_or("GET"), &own.path).unwrap().operation_id.as_deref(),
        Some("getChatContextPressure")
    );
    assert!(!own.path.contains('?'));

    let priced = peer_operation_request(&json!({
        "operation": "contextPressure",
        "resourceId": "chat_1",
        "providerId": "custom:local",
        "modelId": "org/model-large:free@2026",
    }))
    .unwrap();
    let route = contract_route(&spec, priced.method.as_deref().unwrap_or("GET"), &priced.path).unwrap();
    assert_eq!(route.operation_id.as_deref(), Some("getChatContextPressure"));
    assert_eq!(route.query.get("providerId").map(String::as_str), Some("custom:local"));
    assert_eq!(route.query.get("modelId").map(String::as_str), Some("org/model-large:free@2026"));
    assert!(!priced.path.contains('%'));

    let every_allowed = peer_operation_request(&json!({
        "operation": "contextPressure",
        "resourceId": "chat_1",
        "providerId": "aZ09._~:@/!$()*,;-",
        "modelId": "m",
    }))
    .unwrap();
    let sent = peer_request_url("https://studio.example.ts.net/api/aiden/v1", &every_allowed.path).unwrap();
    assert!(!format!("{}{}", sent.path(), sent.query().unwrap_or("")).contains('%'));
    let q: HashMap<String, String> = url::form_urlencoded::parse(sent.query().unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    assert_eq!(q.get("providerId").map(String::as_str), Some("aZ09._~:@/!$()*,;-"));

    let long_m = "m".repeat(257);
    for bad in [
        json!({ "operation": "contextPressure", "resourceId": "chat_1", "providerId": "custom:local" }),
        json!({ "operation": "contextPressure", "resourceId": "chat_1", "modelId": "model-1" }),
        json!({ "operation": "contextPressure", "resourceId": "chat_1", "providerId": "p", "modelId": "model one" }),
        json!({ "operation": "contextPressure", "resourceId": "chat_1", "providerId": "p&modelId=x", "modelId": "m" }),
        json!({ "operation": "contextPressure", "resourceId": "chat_1", "providerId": "p", "modelId": "o'brien" }),
        json!({ "operation": "contextPressure", "resourceId": "chat_1", "providerId": "p", "modelId": "" }),
        json!({ "operation": "contextPressure", "resourceId": "chat_1", "providerId": "p", "modelId": long_m }),
    ] {
        assert!(peer_operation_request(&bad).is_err(), "{bad:?}");
    }
}

/// ts: a context pressure answer is checked against the contract before it reaches the renderer
#[test]
fn a_context_pressure_answer_is_checked_against_the_contract_before_it_reaches_the_renderer() {
    let c = contract();
    let answer = g(&c, &["chatContextPressure"]);
    assert_eq!(
        peer_operation_result(&json!({ "operation": "contextPressure" }), Some(answer.clone())).unwrap(),
        Some(answer.clone())
    );
    let unknown = json!({ "chatId": "chat_1", "pressure": null });
    assert_eq!(
        peer_operation_result(&json!({ "operation": "contextPressure" }), Some(unknown.clone())).unwrap(),
        Some(unknown)
    );
    let pressure = g(answer, &["pressure"]).as_object().unwrap();

    let mut bad_breakdown = answer.as_object().unwrap().clone();
    let mut p1 = pressure.clone();
    p1.insert("breakdown".to_owned(), json!({ "categories": [], "deferred": [] }));
    bad_breakdown.insert("pressure".to_owned(), Value::Object(p1));

    let mut bad_cache = answer.as_object().unwrap().clone();
    let mut p2 = pressure.clone();
    p2.insert("promptCache".to_owned(), json!({ "ttlMs": 1, "lastRequestAt": 1 }));
    bad_cache.insert("pressure".to_owned(), Value::Object(p2));

    let mut neg_tokens = answer.as_object().unwrap().clone();
    let mut p3 = pressure.clone();
    p3.insert("contextTokens".to_owned(), Value::from(-5));
    neg_tokens.insert("pressure".to_owned(), Value::Object(p3));

    for refused in [
        json!({}),
        json!({ "chatId": "chat_1" }),
        Value::Object(bad_breakdown),
        Value::Object(bad_cache),
        Value::Object(neg_tokens),
    ] {
        assert!(peer_operation_result(&json!({ "operation": "contextPressure" }), Some(refused)).is_err());
    }
}

/// ts: a Bot search reaches the host exactly as typed, and plain words still work on older hosts
#[test]
fn a_bot_search_reaches_the_host_exactly_as_typed_and_plain_words_still_work_on_older_hosts() {
    let endpoint = "https://studio.example.ts.net/api/aiden/v1";
    let sent = |search: &str| {
        let req = peer_operation_request(&json!({ "operation": "botConversations", "query": search })).unwrap();
        let url = peer_request_url(endpoint, &req.path).unwrap();
        url.query().unwrap_or("").to_owned()
    };
    for search in ["plan week", "release notes & more", "café ☕ 100% done+", "it's #1 = best", "a/b:c@d"] {
        let query = sent(search);
        assert!(aiden_remote_server::http::is_safe_encoded_query(&query), "{search}: {query}");
        let parsed: HashMap<String, String> =
            url::form_urlencoded::parse(query.as_bytes()).map(|(k, v)| (k.into_owned(), v.into_owned())).collect();
        assert_eq!(parsed.get("query").map(String::as_str), Some(search), "{search}");
    }
    for search in ["plan week", "team: ops/weekly", "Q3, Q4; done"] {
        assert!(!sent(search).contains('%'), "{search}");
    }
    assert_eq!(host_query_value("plan week"), "plan+week");
}

/// ts: an unknown Inbox placement falls back without rejecting the paired host's page
#[test]
fn an_unknown_inbox_placement_falls_back_without_rejecting_the_paired_hosts_page() {
    let c = contract();
    let first = &g(&c, &["chatSummaries", "summaries"]).as_array().unwrap()[0];
    let mut row = first.as_object().unwrap().clone();
    row.insert("inboxBucket".to_owned(), Value::from("future_bucket"));
    row.insert("inboxSortAt".to_owned(), Value::from("unknown"));
    let row_id = row.get("id").and_then(Value::as_str).unwrap().to_owned();
    let result = peer_operation_result(
        &json!({ "operation": "summaries" }),
        Some(json!({ "summaries": [Value::Object(row.clone())] })),
    )
    .unwrap()
    .unwrap();
    let first_out = &g(&result, &["summaries"]).as_array().unwrap()[0];
    assert_eq!(g(first_out, &["id"]).as_str(), Some(row_id.as_str()));
    assert!(first_out.get("inboxBucket").is_none());
    assert!(first_out.get("inboxSortAt").is_none());

    row.insert("unread".to_owned(), Value::from("yes"));
    assert!(
        peer_operation_result(&json!({ "operation": "summaries" }), Some(json!({ "summaries": [Value::Object(row)] })))
            .is_err()
    );
}

/// ts: plan, access-card and routine-suggestion answers send what the host's routes take, and read their receipts
#[test]
fn plan_access_card_and_routine_suggestion_answers_send_what_the_hosts_routes_take_and_read_their_receipts() {
    let c = contract();
    let plan = g(&c, &["botPlans", "respond"]);
    let access = g(&c, &["botAccessRequests", "answer"]);
    let routine = g(&c, &["botRoutineProposalRespond"]);

    assert_eq!(
        peer_operation_request(&json!({
            "operation": "botRespondPlan",
            "resourceId": "bot_1",
            "itemId": g(plan, &["response", "planId"]),
            "idempotencyKey": KEY,
            "body": g(plan, &["request"]),
        }))
        .unwrap()
        .body
        .as_ref(),
        Some(g(plan, &["request"]))
    );
    assert_eq!(
        peer_operation_result(&json!({ "operation": "botRespondPlan" }), Some(g(plan, &["response"]).clone())).unwrap(),
        Some(g(plan, &["response"]).clone())
    );
    assert_eq!(
        peer_operation_request(&json!({
            "operation": "botAnswerAccessRequest",
            "resourceId": "bot_1",
            "itemId": "wait-1",
            "idempotencyKey": KEY,
            "body": g(access, &["request"]),
        }))
        .unwrap()
        .body
        .as_ref(),
        Some(g(access, &["request"]))
    );
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botAnswerAccessRequest" }),
            Some(g(access, &["response"]).clone())
        )
        .unwrap(),
        Some(g(access, &["response"]).clone())
    );
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botRespondRoutineProposal" }),
            Some(g(routine, &["response"]).clone()),
        )
        .unwrap(),
        Some(g(routine, &["response"]).clone())
    );

    let mut bad_plan = g(plan, &["response"]).as_object().unwrap().clone();
    bad_plan.insert("status".to_owned(), Value::from("pending"));
    assert!(peer_operation_result(&json!({ "operation": "botRespondPlan" }), Some(Value::Object(bad_plan))).is_err());
    assert!(
        peer_operation_result(&json!({ "operation": "botAnswerAccessRequest" }), Some(json!({ "answered": false })))
            .is_err()
    );
}

/// ts: a remote Bot chat pages back from its oldest entry and takes back a queued message on the host's own routes
#[test]
fn a_remote_bot_chat_pages_back_from_its_oldest_entry_and_takes_back_a_queued_message_on_the_hosts_own_routes() {
    let c = contract();
    let page = peer_operation_request(&json!({
        "operation": "botSessionEntries",
        "resourceId": "bot_1",
        "before": "entry_7",
        "limit": 50,
    }))
    .unwrap();
    assert_eq!(page.method.as_deref(), Some("GET"));
    assert_eq!(page.path, "/bots/bot_1/session/entries?before=entry_7&limit=50");
    assert_eq!(
        peer_operation_request(&json!({
            "operation": "botSessionEntries",
            "resourceId": "bot_1",
            "before": "entry_7",
        }))
        .unwrap()
        .path,
        "/bots/bot_1/session/entries?before=entry_7"
    );
    for bad in [
        json!({ "operation": "botSessionEntries", "resourceId": "bot_1", "before": "a/b" }),
        json!({ "operation": "botSessionEntries", "resourceId": "bot_1" }),
        json!({ "operation": "botSessionEntries", "resourceId": "bot_1", "before": "entry_7", "limit": 201 }),
        json!({ "operation": "botSessionEntries", "resourceId": "bot_1", "before": "entry_7", "limit": 0 }),
    ] {
        assert!(peer_operation_request(&bad).is_err(), "{bad:?}");
    }

    let withdraw = peer_operation_request(&json!({
        "operation": "botWithdrawQueued",
        "resourceId": "bot_1",
        "itemId": "42",
        "idempotencyKey": KEY,
    }))
    .unwrap();
    assert_eq!(withdraw.method.as_deref(), Some("POST"));
    assert_eq!(withdraw.path, "/bots/bot_1/queued/42/withdraw");
    assert_eq!(withdraw.body, Some(json!({})));
    assert!(
        peer_operation_request(&json!({
            "operation": "botWithdrawQueued",
            "resourceId": "bot_1",
            "itemId": "../x",
            "idempotencyKey": KEY,
        }))
        .is_err()
    );
    assert!(
        peer_operation_request(&json!({
            "operation": "botWithdrawQueued",
            "resourceId": "bot_1",
            "itemId": "42",
            "idempotencyKey": KEY,
            "body": { "now": true },
        }))
        .is_err()
    );

    let entries: Vec<Value> = g(&c, &["botSession", "entries"]).as_array().unwrap().iter().take(2).cloned().collect();
    let oldest = g(&entries[0], &["id"]).as_str().unwrap().to_owned();
    let unreadable = json!({ "type": "hand_off", "id": "h1", "text": "Sign in" });
    let mut with_tail = entries.clone();
    with_tail.push(unreadable);
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botSessionEntries", "resourceId": "bot_1" }),
            Some(json!({ "botId": "bot_1", "epoch": "e1", "entries": with_tail, "hasOlder": true })),
        )
        .unwrap(),
        Some(json!({
            "botId": "bot_1",
            "epoch": "e1",
            "entries": entries,
            "hasOlder": true,
            "olderCursor": oldest,
            "hostCount": 3,
        }))
    );

    let unreadable0 = json!({ "type": "hand_off", "id": "h0", "text": "Sign in" });
    let mut with_head = vec![unreadable0.clone()];
    with_head.extend(entries.clone());
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botSessionEntries", "resourceId": "bot_1" }),
            Some(json!({ "botId": "bot_1", "epoch": "e1", "entries": with_head, "hasOlder": true })),
        )
        .unwrap(),
        Some(json!({
            "botId": "bot_1",
            "epoch": "e1",
            "entries": entries,
            "hasOlder": true,
            "olderCursor": "h0",
            "hostCount": 3,
        }))
    );
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botSessionEntries", "resourceId": "bot_1" }),
            Some(json!({ "botId": "bot_1", "epoch": "e1", "entries": [unreadable0], "hasOlder": true })),
        )
        .unwrap(),
        Some(json!({
            "botId": "bot_1",
            "epoch": "e1",
            "entries": [],
            "hasOlder": true,
            "olderCursor": "h0",
            "hostCount": 1,
        }))
    );
    assert!(
        peer_operation_result(
            &json!({ "operation": "botSessionEntries", "resourceId": "bot_1" }),
            Some(json!({ "botId": "bot_1", "epoch": "e1", "entries": entries })),
        )
        .is_err()
    );
    assert_eq!(
        peer_operation_result(
            &json!({ "operation": "botWithdrawQueued", "resourceId": "bot_1" }),
            Some(json!({ "submissionId": "42", "outcome": "started" })),
        )
        .unwrap(),
        Some(json!({ "submissionId": "42", "outcome": "started" }))
    );
    assert!(
        peer_operation_result(
            &json!({ "operation": "botWithdrawQueued", "resourceId": "bot_1" }),
            Some(json!({ "submissionId": "42", "outcome": "maybe" })),
        )
        .is_err()
    );
}

/// rust-only: a file by its path on a computer of revision 77. Main has no such call yet: only
/// phones ask for it there.
#[test]
fn a_file_is_asked_for_by_its_path() {
    let by_path = |path: &str| {
        peer_operation_request(&json!({ "operation": "fileByPath", "workspaceId": "ws-1", "filePath": path }))
    };
    let request = by_path("src/my views/a&b=c.ts").unwrap();
    assert_eq!(request.method.as_deref().unwrap_or("GET"), "GET");
    assert_eq!(request.path, "/workspaces/ws-1/files/by-path?path=src%2Fmy%20views%2Fa%26b%3Dc.ts");
    assert!(by_path("").is_err());
    assert!(by_path(&"a".repeat(1_025)).is_err());
    assert!(peer_operation_request(&json!({ "operation": "fileByPath", "filePath": "a.ts" })).is_err());

    let document = json!({
        "id": format!("file_{}", "a".repeat(43)).as_str(),
        "displayPath": "a.ts",
        "content": "a",
        "version": "0".repeat(64).as_str(),
        "truncated": false,
    });
    let operation = json!({ "operation": "fileByPath", "workspaceId": "ws-1", "filePath": "a.ts" });
    assert_eq!(peer_operation_result(&operation, Some(document.clone())).unwrap(), Some(document));
    assert!(peer_operation_result(&operation, Some(json!({ "id": "file_x" }))).is_err());
}
