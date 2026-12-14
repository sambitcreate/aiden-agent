//! Behaviour of the append, create and first-message parsers beyond the parity cases the ledger
//! records as v0.4 browser exclusions: the renderer append envelope is the only way a message
//! reaches a model, so its bounds, attachment admission and turn identity are checked here.

use aiden_json::json;

use super::{parse_chat_append, parse_chat_create, parse_chat_first_message};

/// The 1 × 1 PNG the TS append test attaches.
const TINY_PNG_BASE64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
const DRAFT_ID: &str = "11111111-1111-4111-8111-111111111111";

fn append(message: aiden_json::Value, meta: aiden_json::Value) -> Result<super::ParsedChatAppend, super::ParseError> {
    parse_chat_append(Some(&json!("chat-1")), Some(&json!(message)), Some(&json!(meta)))
}

fn valid_append() -> Result<super::ParsedChatAppend, super::ParseError> {
    append(json!({ "role": "user", "content": "Hello" }), json!({ "turnId": "turn-1" }))
}

#[test]
fn a_user_append_keeps_its_bounded_selectors_and_has_no_history_cost() {
    let parsed = valid_append().expect("valid append");
    assert_eq!(parsed.chat_id, "chat-1");
    assert_eq!(parsed.content, "Hello");
    assert_eq!(parsed.role, super::append::AppendedRole::User);
    assert_eq!(parsed.turn_id, "turn-1");
    assert!(!parsed.auto_title);
    assert!(parsed.attachments.is_none());
    assert!(parsed.retained_bytes > 256.0);
    let with_model = append(
        json!({ "role": "user", "content": "Hello", "model": "m-1" }),
        json!({ "turnId": "turn-1", "providerId": "p-1", "model": "m-2", "autoTitle": true }),
    )
    .expect("valid append");
    assert_eq!(with_model.message_model.as_deref(), Some("m-1"));
    assert_eq!(with_model.provider_id.as_deref(), Some("p-1"));
    assert_eq!(with_model.meta_model.as_deref(), Some("m-2"));
    assert!(with_model.auto_title);
    assert!(with_model.retained_bytes > parsed.retained_bytes);
}

#[test]
fn the_append_envelope_refuses_roles_keys_and_turn_identities_it_does_not_own() {
    let cases = [
        (
            json!({ "role": "assistant", "content": "hi" }),
            json!({ "turnId": "turn-1" }),
            "Renderer chat appends accept only user messages.",
        ),
        (
            json!({ "role": "user", "content": "hi", "extra": true }),
            json!({ "turnId": "turn-1" }),
            "Invalid chat message fields.",
        ),
        (
            json!({ "role": "user", "content": "hi" }),
            json!({ "turnId": "turn-1", "extra": true }),
            "Invalid chat message metadata fields.",
        ),
        (json!({ "role": "user", "content": "hi" }), json!({}), "Invalid chat message turn identifier."),
        (
            json!({ "role": "user", "content": "hi" }),
            json!({ "turnId": "has space" }),
            "Invalid chat message turn identifier.",
        ),
        (json!({ "role": "user" }), json!({ "turnId": "turn-1" }), "Invalid message text."),
        (
            json!({ "role": "user", "content": "hi" }),
            json!({ "turnId": "turn-1", "autoTitle": "yes" }),
            "Invalid auto-title flag.",
        ),
        (
            json!({ "role": "user", "content": "hi" }),
            json!({ "turnId": "turn-1", "inputSource": "text" }),
            "Invalid chat message input source.",
        ),
    ];
    for (message, meta, expected) in cases {
        assert_eq!(append(message, meta).expect_err("refused").message, expected);
    }
}

#[test]
fn the_append_envelope_accepts_voice_input_and_a_valid_skill_reference() {
    let parsed = append(
        json!({ "role": "user", "content": "hi" }),
        json!({
            "turnId": "turn-1",
            "inputSource": "voice",
            "skillInvocation": {
                "version": 1,
                "invocationId": format!("sk1_{}", "a".repeat(43)),
                "displayName": "Review",
                "source": "configured",
            },
        }),
    )
    .expect("valid append");
    assert_eq!(parsed.input_source, Some(super::append::ChatInputSource::Voice));
    let skill = parsed.skill_reference.expect("skill");
    assert_eq!(skill.display_name, "Review");
    assert_eq!(skill.source, "configured");
    let forged = append(
        json!({ "role": "user", "content": "hi" }),
        json!({ "turnId": "turn-1", "skillInvocation": { "version": 2, "invocationId": "sk1_x", "displayName": "x", "source": "configured" } }),
    );
    assert_eq!(forged.expect_err("refused").message, "Invalid skill invocation reference.");
}

#[test]
fn image_attachments_keep_the_raster_allow_list_and_the_size_must_match_the_bytes() {
    let parsed = append(
        json!({
            "role": "user",
            "content": "",
            "attachments": [{
                "id": "a-1",
                "name": "dot.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": 70,
                "data": TINY_PNG_BASE64,
            }],
        }),
        json!({ "turnId": "turn-1" }),
    )
    .expect("valid image append");
    assert_eq!(parsed.attachments.as_ref().map(Vec::len), Some(1));
    let mismatch = append(
        json!({
            "role": "user",
            "content": "",
            "attachments": [{
                "id": "a-1",
                "name": "dot.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": 71,
                "data": TINY_PNG_BASE64,
            }],
        }),
        json!({ "turnId": "turn-1" }),
    );
    assert_eq!(mismatch.expect_err("refused").message, "Invalid image attachment size.");
    let not_a_png = append(
        json!({
            "role": "user",
            "content": "",
            "attachments": [{
                "id": "a-2",
                "name": "fake.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": 4,
                "data": "QUJDRA==",
            }],
        }),
        json!({ "turnId": "turn-1" }),
    );
    assert_eq!(not_a_png.expect_err("refused").message, "Image attachment bytes do not match the declared image type.",);
}

#[test]
fn text_attachments_are_bounded_and_an_unknown_kind_is_refused() {
    let parsed = append(
        json!({
            "role": "user",
            "content": "",
            "attachments": [{
                "id": "a-1",
                "name": "notes.txt",
                "mimeType": "text/plain",
                "kind": "text",
                "size": 5,
                "text": "hello",
            }],
        }),
        json!({ "turnId": "turn-1" }),
    )
    .expect("valid text append");
    assert_eq!(parsed.attachments.expect("attachments")[0].text.as_deref(), Some("hello"));
    let unknown = append(
        json!({
            "role": "user",
            "content": "",
            "attachments": [{ "id": "a-1", "name": "x", "mimeType": "x/y", "kind": "audio", "size": 1 }],
        }),
        json!({ "turnId": "turn-1" }),
    );
    assert_eq!(unknown.expect_err("refused").message, "Invalid attachment kind.");
}

#[test]
fn browser_grabbed_elements_are_empty_or_validated() {
    let empty =
        append(json!({ "role": "user", "content": "hi", "grabbedElements": [] }), json!({ "turnId": "turn-1" }))
            .expect("an empty default is dropped");
    assert_eq!(empty.content, "hi");
    assert!(empty.grabbed_elements.is_none());
    let incomplete = append(
        json!({ "role": "user", "content": "hi", "grabbedElements": [{ "id": "grab_1" }] }),
        json!({ "turnId": "turn-1" }),
    );
    assert_eq!(incomplete.expect_err("refused").message, "Unsupported grabbed element schema version.");
    let malformed =
        append(json!({ "role": "user", "content": "hi", "grabbedElements": "nope" }), json!({ "turnId": "turn-1" }));
    assert_eq!(malformed.expect_err("refused").message, "Invalid grabbedElements.");
}

#[test]
fn chat_creation_requires_a_workspace_and_refuses_unknown_fields() {
    let parsed = parse_chat_create(&json!({ "workspaceId": "w-1", "title": "T" })).expect("valid create");
    assert_eq!(parsed.workspace_id, "w-1");
    assert_eq!(parsed.title.as_deref(), Some("T"));
    assert!(parsed.provider_id.is_none());
    assert_eq!(parse_chat_create(&json!({ "title": "T" })).expect_err("refused").message, "Invalid workspace id.",);
    assert_eq!(
        parse_chat_create(&json!({ "workspaceId": "w-1", "botId": "b" })).expect_err("refused").message,
        "Invalid chat creation fields.",
    );
    assert_eq!(
        parse_chat_create(&json!({ "workspaceId": "w".repeat(257) })).expect_err("refused").message,
        "Invalid workspace id.",
    );
}

#[test]
fn the_first_message_envelope_creates_a_plain_chat_and_scopes_its_level_to_its_model() {
    let parsed = parse_chat_first_message(Some(&json!({
        "draftId": DRAFT_ID,
        "workspaceId": "workspace-1",
        "providerId": "p",
        "model": "m",
        "turnId": "turn-1",
        "thinkingLevel": "high",
        "message": { "role": "user", "content": "Hello" },
    })))
    .expect("valid first message");
    assert_eq!(parsed.workspace_id, "workspace-1");
    assert_eq!(parsed.append.content, "Hello");
    assert_eq!(parsed.thinking_level, Some(super::start::ThinkingLevel::High));
    assert!(parsed.append.auto_title);
    // Without a model the level describes nothing and is dropped.
    let no_model = parse_chat_first_message(Some(&json!({
        "draftId": DRAFT_ID,
        "workspaceId": "workspace-1",
        "turnId": "turn-1",
        "thinkingLevel": "high",
        "message": { "role": "user", "content": "Hello" },
    })))
    .expect("valid first message");
    assert_eq!(no_model.thinking_level, None);
}

#[test]
fn the_first_message_envelope_refuses_identities_it_cannot_own() {
    let cases = [
        (aiden_json::Value::Null, "Invalid first-message request."),
        (json!({ "draftId": DRAFT_ID, "extra": true }), "Invalid first-message fields."),
        (
            json!({ "draftId": "not-a-draft", "workspaceId": "w", "turnId": "turn-1", "message": { "role": "user", "content": "hi" } }),
            "Invalid draft identifier.",
        ),
        (
            json!({ "draftId": DRAFT_ID, "workspaceId": "assistant", "turnId": "turn-1", "message": { "role": "user", "content": "hi" } }),
            "Ordinary chat creation cannot create Aiden Assistant chats.",
        ),
        (
            json!({ "draftId": DRAFT_ID, "workspaceId": "w", "turnId": "turn-1", "message": { "role": "user", "content": "   " } }),
            "Add a message or attachment before sending.",
        ),
        (
            json!({ "draftId": DRAFT_ID, "workspaceId": "w", "turnId": "turn-1", "ephemeral": "yes", "message": { "role": "user", "content": "hi" } }),
            "Expected a boolean for \"ephemeral\".",
        ),
        (
            json!({ "draftId": DRAFT_ID, "workspaceId": "w", "turnId": "turn-1", "thinkingLevel": "minimal", "message": { "role": "user", "content": "hi" } }),
            "Invalid thinking level.",
        ),
    ];
    for (value, expected) in cases {
        assert_eq!(parse_chat_first_message(Some(&value)).expect_err("refused").message, expected);
    }
}

#[test]
fn first_message_worktree_requests_belong_to_their_draft_and_workspace() {
    let worktree = json!({
        "sourceWorkspaceId": "w",
        "baseRef": "HEAD",
        "fromOrigin": true,
        "idempotencyKey": DRAFT_ID,
    });
    let parsed = parse_chat_first_message(Some(&json!({
        "draftId": DRAFT_ID,
        "workspaceId": "w",
        "turnId": "turn-1",
        "worktree": worktree,
        "message": { "role": "user", "content": "hi" },
    })))
    .expect("a worktree request from its own draft");
    assert_eq!(parsed.worktree.expect("kept").base_ref, "HEAD");
    for (field, value) in
        [("sourceWorkspaceId", json!("other")), ("idempotencyKey", json!("22222222-2222-4222-8222-222222222222"))]
    {
        let mut request = json!({
            "sourceWorkspaceId": "w",
            "baseRef": "HEAD",
            "fromOrigin": true,
            "idempotencyKey": DRAFT_ID,
        });
        request.as_object_mut().unwrap().insert(field, value);
        assert!(
            parse_chat_first_message(Some(&json!({
                "draftId": DRAFT_ID,
                "workspaceId": "w",
                "turnId": "turn-1",
                "worktree": request,
                "message": { "role": "user", "content": "hi" },
            })))
            .is_err(),
            "{field} must belong to the draft"
        );
    }
    let temporary = parse_chat_first_message(Some(&json!({
        "draftId": DRAFT_ID,
        "workspaceId": "w",
        "turnId": "turn-1",
        "ephemeral": true,
        "worktree": { "sourceWorkspaceId": "w", "baseRef": "HEAD", "fromOrigin": true, "idempotencyKey": DRAFT_ID },
        "message": { "role": "user", "content": "hi" },
    })));
    assert_eq!(temporary.expect_err("refused").message, "Temporary chats cannot create a worktree.");
}

#[test]
fn a_first_message_title_is_charged_in_utf8_bytes_and_a_bom_only_message_is_empty() {
    let first = |title: &str, content: &str| {
        parse_chat_first_message(Some(&json!({
            "draftId": DRAFT_ID,
            "workspaceId": "workspace-1",
            "turnId": "turn-1",
            "title": title,
            "message": { "role": "user", "content": content },
        })))
    };
    // "日本" is 2 UTF-16 units but 6 UTF-8 bytes; "ab" is 2 of each.
    let ascii = first("ab", "Hello").expect("valid first message");
    let wide = first("日本", "Hello").expect("valid first message");
    assert_eq!(wide.retained_bytes - ascii.retained_bytes, 4.0);
    // JavaScript's trim strips U+FEFF, so a BOM alone is no message.
    assert_eq!(
        first("ab", "\u{feff}").map(drop),
        Err(super::ParseError::new("Add a message or attachment before sending."))
    );
}

#[test]
fn an_attachment_missing_a_field_its_kind_requires_is_refused_by_its_fields() {
    let image = json!({ "id": "a1", "name": "x.png", "mimeType": "image/png", "kind": "image", "size": 70 });
    let text = json!({ "id": "a2", "name": "x.txt", "mimeType": "text/plain", "kind": "text", "text": "hi" });
    for (index, attachment) in [image, text].into_iter().enumerate() {
        let refused = append(
            json!({ "role": "user", "content": "Hello", "attachments": [attachment] }),
            json!({ "turnId": "turn-1" }),
        );
        assert_eq!(refused.map(drop), Err(super::ParseError::new("Invalid attachment fields at index 0.")), "{index}");
    }
}

#[test]
fn a_start_envelope_sent_as_an_array_is_read_as_a_record_of_index_keys() {
    use super::parse_chat_start;
    assert_eq!(parse_chat_start(&json!([])).map(drop), Err(super::ParseError::new("Invalid chat id.")));
    assert_eq!(parse_chat_start(&json!(["x"])).map(drop), Err(super::ParseError::new("Invalid generation fields.")));
    assert_eq!(parse_chat_start(&json!("x")).map(drop), Err(super::ParseError::new("Invalid generation params.")));
}
