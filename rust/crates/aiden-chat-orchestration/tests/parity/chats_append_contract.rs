//! port-of: main/handlers/chats.append.contract.test.ts
//!
//! The renderer chat channels over a real chat store and the real turn admission, so reservations,
//! releases and reconciliation fences are the production ones. The TS IPC handler is synchronous up
//! to its first persistence await; in Rust that split is explicit:
//! `RendererChatMutations::begin_append` is the synchronous half and `PendingRendererAppend::commit`
//! the persistence frame, so "held inside its first await" is "begun and not yet committed".

use std::sync::Arc;

use aiden_chat_orchestration::ParseError;
use aiden_chat_orchestration::admission::{ChatTurnAdmission, ChatTurnAdmissionOptions};
use aiden_chat_orchestration::parse::append::AppendedRole;
use aiden_chat_orchestration::parse::{ParsedChatAppend, parse_chat_append};
use aiden_chat_orchestration::renderer_mutations::{
    PendingRendererAppend, RendererChatCreate, RendererChatError, RendererChatMutationDeps, RendererChatMutations,
    RendererChatStore, RendererDocumentOwner,
};
use aiden_chats::renderer::chat_for_renderer;
use aiden_chats::store::{
    AppendMeta, ChatStore, ChatStoreError, ChatStoreOptions, CopyVisibleHistory, NewChat, TakeBackOptions,
};
use aiden_core::RandomIds;
use aiden_json::{Object, Value, json};
use aiden_protocol::chat_message_contract::{
    AppendReconciliationFailureKind, MAX_CHAT_ID_CHARS, MAX_MODEL_ID_CHARS, MAX_PROVIDER_ID_CHARS,
    append_reconciliation_failure_message,
};

// Private Pi protocol stored on an assistant message. It must stay on disk and never appear in
// anything the renderer channels return.
const PRIVATE_RESPONSE_ID: &str = "PRIVATE_PI_RESPONSE_SENTINEL_7f3c";
const PRIVATE_THINKING: &str = "PRIVATE_PI_THINKING_SENTINEL_19ad";

fn blocked() -> String {
    append_reconciliation_failure_message(AppendReconciliationFailureKind::Blocked).to_owned()
}

/// `wrapStore`: a storage failure injected around the real store.
#[derive(Default)]
struct Faults {
    get: Option<&'static str>,
    append: Option<&'static str>,
    create_reconciliation: bool,
}

struct WrappedStore {
    inner: Arc<ChatStore>,
    faults: Faults,
}

impl RendererChatStore for WrappedStore {
    fn get_with_image_references(&self, id: &str) -> Result<Option<Object>, ChatStoreError> {
        if let Some(message) = self.faults.get {
            return Err(ChatStoreError::Io(std::io::Error::other(message)));
        }
        self.inner.get_with_image_references(id)
    }
    fn append_message(&self, id: &str, message: &Value, meta: AppendMeta<'_>) -> Result<Object, ChatStoreError> {
        if let Some(message) = self.faults.append {
            return Err(ChatStoreError::Io(std::io::Error::other(message)));
        }
        self.inner.append_message(id, message, meta)
    }
    fn create(&self, input: NewChat<'_>) -> Result<Object, ChatStoreError> {
        if self.faults.create_reconciliation {
            return Err(ChatStoreError::ReconciliationRequired { chat_id: "assistant-chat".to_owned() });
        }
        self.inner.create(input)
    }
    fn remove_trailing_user_message(
        &self,
        id: &str,
        message_id: &str,
        options: TakeBackOptions<'_>,
    ) -> Result<Option<Object>, ChatStoreError> {
        self.inner.remove_trailing_user_message(id, message_id, options)
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    chat_store: Arc<ChatStore>,
    handlers: RendererChatMutations,
    admission: ChatTurnAdmission,
    owner: Arc<RendererDocumentOwner>,
}

impl Fixture {
    fn get(&self, id: &str) -> Option<Object> {
        self.chat_store.get(id).unwrap()
    }
    fn messages(&self, id: &str) -> Vec<Value> {
        self.get(id).unwrap().get("messages").and_then(Value::as_array).cloned().unwrap()
    }
    fn list(&self) -> Vec<Object> {
        self.chat_store.list(None).unwrap()
    }
    fn begin(
        &self,
        chat_id: &str,
        message: &Value,
        meta: &Value,
    ) -> Result<PendingRendererAppend<'_>, RendererChatError> {
        self.handlers.begin_append(&self.owner, Some(&json!(chat_id)), Some(message), Some(meta))
    }
    fn append(&self, chat_id: &str, message: &Value, meta: &Value) -> Result<Object, RendererChatError> {
        self.begin(chat_id, message, meta)?.commit()
    }
    fn create(&self, input: RendererChatCreate) -> Result<Object, RendererChatError> {
        self.handlers.create(input, &self.owner)
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        self.admission.release_all();
    }
}

#[derive(Default)]
struct Options {
    admission: Option<ChatTurnAdmission>,
    faults: Faults,
    unresolved_gui_artifact_message: Option<&'static str>,
}

fn fixture(options: Options) -> Fixture {
    let dir = tempfile::Builder::new().prefix("aiden-chat-append-contract-").tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("chats")).unwrap();
    let chat_store = Arc::new(ChatStore::new(dir.path().join("chats"), ChatStoreOptions::default()));
    for (id, title) in [("chat-1", "Chat"), ("chat-2", "Other chat")] {
        chat_store
            .create(NewChat { id: Some(id.to_owned()), title: Some(title.to_owned()), ..NewChat::default() })
            .unwrap();
    }
    chat_store
        .append_message(
            "chat-1",
            &json!({
                "role": "assistant",
                "content": "Earlier answer",
                "pi": {
                    "role": "assistant",
                    "content": [
                        { "type": "thinking", "thinking": PRIVATE_THINKING },
                        { "type": "text", "text": "Earlier answer" }
                    ],
                    "api": "anthropic-messages",
                    "provider": "anthropic",
                    "model": "claude",
                    "responseId": PRIVATE_RESPONSE_ID,
                    "usage": {
                        "input": 1,
                        "output": 1,
                        "cacheRead": 0,
                        "cacheWrite": 0,
                        "totalTokens": 2,
                        "cost": { "input": 0, "output": 0, "cacheRead": 0, "cacheWrite": 0, "total": 0 }
                    },
                    "stopReason": "stop",
                    "timestamp": 10
                }
            }),
            AppendMeta::default(),
        )
        .unwrap();
    let admission = options.admission.unwrap_or_else(|| ChatTurnAdmission::new(ChatTurnAdmissionOptions::default()));
    let owner = RendererDocumentOwner::new("renderer:document-1");
    let unresolved = options.unresolved_gui_artifact_message;
    let handlers = RendererChatMutations::new(RendererChatMutationDeps {
        store: Arc::new(WrappedStore { inner: chat_store.clone(), faults: options.faults }),
        admission: admission.clone(),
        ids: Arc::new(RandomIds),
        unresolved_gui_artifact_message: Arc::new(move |_| unresolved.map(str::to_owned)),
        artifact_recovery_message: Arc::new(|message, _| message.to_owned()),
        chat_generating: Arc::new(|_| false),
        workspace_exists: Arc::new(|id| id == "workspace-1"),
    });
    Fixture { _dir: dir, chat_store, handlers, admission, owner }
}

fn user_message(content: &str) -> Value {
    json!({ "role": "user", "content": content })
}

fn meta(turn_id: &str) -> Value {
    json!({ "providerId": "openrouter", "model": "model-a", "turnId": turn_id })
}

fn with(value: &Value, key: &str, field: Value) -> Value {
    let mut object = value.as_object().cloned().unwrap();
    object.insert(key, field);
    Value::Object(object)
}

fn new_chat(provider: Option<&str>, model: Option<&str>) -> RendererChatCreate {
    RendererChatCreate {
        workspace_id: "workspace-1".to_owned(),
        title: Some("New".to_owned()),
        provider_id: provider.map(str::to_owned),
        model: model.map(str::to_owned),
    }
}

fn last(chat: &Object) -> Value {
    chat.get("messages").and_then(Value::as_array).and_then(|m| m.last()).cloned().unwrap()
}

fn error_message<T: std::fmt::Debug>(result: Result<T, RendererChatError>) -> String {
    result.unwrap_err().0
}

/// ts: renderer channels return the visible chat and never private Pi protocol
#[test]
fn renderer_channels_return_the_visible_chat_and_never_private_pi_protocol() {
    let f = fixture(Options::default());
    let stored = aiden_json::to_string(&Value::Object(f.get("chat-1").unwrap()));
    assert!(stored.contains(PRIVATE_RESPONSE_ID), "the private protocol is persisted");

    let appended = f.append("chat-1", &user_message("Next question"), &meta("turn-1")).unwrap();
    let pairs: Vec<(String, String)> = appended
        .get("messages")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|m| {
            (
                m.get("role").and_then(Value::as_str).unwrap().to_owned(),
                m.get("content").and_then(Value::as_str).unwrap().to_owned(),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        vec![("assistant".to_owned(), "Earlier answer".to_owned()), ("user".to_owned(), "Next question".to_owned())]
    );
    assert!(appended.get("messages").and_then(Value::as_array).unwrap()[0].get("pi").is_none());
    let read = chat_for_renderer(&f.chat_store.get_with_image_references("chat-1").unwrap().unwrap());
    let created = f.create(new_chat(Some("openrouter"), Some("model-a"))).unwrap();
    assert_eq!(created.get("workspaceId").and_then(Value::as_str), Some("workspace-1"));
    // Visible-history copies (chats:copyVisibleHistory) start from a payload that never carries
    // the source's private protocol.
    let copied = f
        .chat_store
        .copy_visible_history_with(CopyVisibleHistory { source_chat_id: "chat-1", ..CopyVisibleHistory::default() })
        .unwrap();
    for visible in [appended, read, created, copied] {
        let serialized = aiden_json::to_string(&Value::Object(visible));
        assert!(!serialized.contains(PRIVATE_RESPONSE_ID), "private response id leaked to the renderer");
        assert!(!serialized.contains(PRIVATE_THINKING), "private thinking leaked to the renderer");
    }
    assert!(
        aiden_json::to_string(&Value::Object(f.get("chat-1").unwrap())).contains(PRIVATE_RESPONSE_ID),
        "projection does not delete it"
    );
}

/// ts: renderer appends cannot author private or main-owned message fields
#[test]
fn renderer_appends_cannot_author_private_or_main_owned_message_fields() {
    let f = fixture(Options::default());
    let before = f.get("chat-1");
    for forged in [
        with(&user_message("hello"), "pi", json!({ "responseId": "forged" })),
        with(&user_message("hello"), "timeline", json!([])),
        with(&user_message("hello"), "reasoning", json!("forged")),
        json!({ "role": "assistant", "content": "forged" }),
    ] {
        assert!(f.begin("chat-1", &forged, &meta("turn-forged")).is_err());
    }
    assert_eq!(f.get("chat-1"), before);
    assert!(!f.admission.is_admitted("chat-1"), "a rejected envelope never takes a turn");
}

/// ts: an owner that needs append reconciliation is fenced from create and append
#[test]
fn an_owner_that_needs_append_reconciliation_is_fenced_from_create_and_append() {
    let f = fixture(Options::default());
    f.admission.mark_append_reconciliation_required(f.owner.document_id());
    let before = f.list();

    assert_eq!(error_message(f.begin("chat-2", &user_message("hello"), &meta("turn-1"))), blocked());
    assert_eq!(error_message(f.create(new_chat(None, None))), blocked());
    assert_eq!(f.list(), before, "nothing was created or appended");
    assert_eq!(f.messages("chat-2").len(), 0);
}

/// ts: an append whose durability is indeterminate fences the document until it is replaced
#[test]
fn an_append_whose_durability_is_indeterminate_fences_the_document_until_it_is_replaced() {
    let f = fixture(Options {
        faults: Faults { get: Some("disk unavailable"), append: Some("directory sync failed"), ..Faults::default() },
        ..Options::default()
    });

    assert_eq!(
        error_message(f.append("chat-2", &user_message("hello"), &meta("turn-1"))),
        append_reconciliation_failure_message(AppendReconciliationFailureKind::Current)
    );
    assert!(f.admission.requires_append_reconciliation(f.owner.document_id()));
    assert!(!f.admission.is_admitted("chat-2"), "the failed turn released its lease");
    assert_eq!(error_message(f.begin("chat-2", &user_message("hello"), &meta("turn-2"))), blocked());
    assert_eq!(error_message(f.create(new_chat(None, None))), blocked());

    f.owner.invalidate();
    assert!(!f.admission.requires_append_reconciliation(f.owner.document_id()), "a reload clears the fence");
}

/// ts: a chat whose creation is indeterminate fences the document
#[test]
fn a_chat_whose_creation_is_indeterminate_fences_the_document() {
    let f =
        fixture(Options { faults: Faults { create_reconciliation: true, ..Faults::default() }, ..Options::default() });

    assert_eq!(error_message(f.create(new_chat(None, None))), blocked());
    assert!(f.admission.requires_append_reconciliation(f.owner.document_id()));
    assert_eq!(error_message(f.begin("chat-2", &user_message("hello"), &meta("turn-1"))), blocked());
    f.owner.invalidate();
    assert!(!f.admission.requires_append_reconciliation(f.owner.document_id()));
}

/// ts: a chat is not installed for a renderer document that is gone
#[test]
fn a_chat_is_not_installed_for_a_renderer_document_that_is_gone() {
    let f = fixture(Options::default());
    let before = f.list();
    f.owner.invalidate();
    let error = error_message(f.create(new_chat(None, None)));
    assert!(error.contains("no longer active"), "{error}");
    assert_eq!(f.list(), before);
}

/// ts: append payload capacity is reserved synchronously, before any persistence await
#[test]
fn append_payload_capacity_is_reserved_synchronously_before_any_persistence_await() {
    let f = fixture(Options {
        admission: Some(ChatTurnAdmission::new(ChatTurnAdmissionOptions {
            max_append_turns: 1.0,
            ..ChatTurnAdmissionOptions::default()
        })),
        ..Options::default()
    });

    // Held inside its persistence frame: begun, not yet committed.
    let first = f.begin("chat-1", &user_message("first"), &meta("turn-1")).unwrap();
    let error = error_message(f.begin("chat-2", &user_message("second"), &meta("turn-2")));
    assert!(error.contains("Too many messages are waiting to be saved"), "{error}");
    assert!(!f.admission.is_admitted("chat-2"), "the refused turn released its lease");
    first.commit().unwrap();
    assert_eq!(f.messages("chat-2").len(), 0);
    // The saved turn stays leased for the generation handoff.
    assert!(f.admission.is_admitted("chat-1"));
}

/// ts: an append larger than the remaining payload budget is refused without touching the store
#[test]
fn an_append_larger_than_the_remaining_payload_budget_is_refused_without_touching_the_store() {
    let f = fixture(Options {
        admission: Some(ChatTurnAdmission::new(ChatTurnAdmissionOptions {
            max_append_bytes: 64.0,
            ..ChatTurnAdmissionOptions::default()
        })),
        ..Options::default()
    });
    let error = error_message(f.begin("chat-2", &user_message(&"x".repeat(256)), &meta("turn-1")));
    assert!(error.contains("Too many messages are waiting to be saved"), "{error}");
    assert!(!f.admission.is_admitted("chat-2"));
    assert_eq!(f.messages("chat-2").len(), 0);
}

/// ts: the persisted message is the envelope parsed at call time, not the live IPC object
#[test]
fn the_persisted_message_is_the_envelope_parsed_at_call_time_not_the_live_ipc_object() {
    let f = fixture(Options::default());
    let mut message = user_message("original");
    let mut metadata = meta("turn-1");
    let pending = f.begin("chat-2", &message, &metadata).unwrap();
    let object = message.as_object_mut().unwrap();
    object.insert("content", "mutated after the call".into());
    object.insert("role", "assistant".into());
    metadata.as_object_mut().unwrap().insert("model", "mutated-model".into());
    let chat = pending.commit().unwrap();
    let saved = last(&chat);
    assert_eq!(
        (saved.get("role").and_then(Value::as_str), saved.get("content").and_then(Value::as_str)),
        (Some("user"), Some("original"))
    );
    assert_eq!(f.get("chat-2").unwrap().get("model").and_then(Value::as_str), Some("model-a"));
}

/// ts: an Aiden Live send is saved and read back as By voice; a typed send is not
#[test]
fn an_aiden_live_send_is_saved_and_read_back_as_by_voice_a_typed_send_is_not() {
    let f = fixture(Options::default());
    let typed = f.append("chat-1", &user_message("typed"), &meta("turn-typed")).unwrap();
    assert!(last(&typed).get("inputSource").is_none());
    let spoken =
        f.append("chat-2", &user_message("spoken"), &with(&meta("turn-voice"), "inputSource", "voice".into())).unwrap();
    assert_eq!(last(&spoken).get("inputSource").and_then(Value::as_str), Some("voice"));
    let saved = f.messages("chat-2");
    assert_eq!(saved.last().unwrap().get("inputSource").and_then(Value::as_str), Some("voice"));
}

/// ts: the renderer cannot claim any other input source
#[test]
fn the_renderer_cannot_claim_any_other_input_source() {
    let f = fixture(Options::default());
    let before = f.get("chat-2");
    for input_source in [json!("dictation"), json!(true), json!({ "kind": "voice" }), json!("")] {
        let error = error_message(f.begin(
            "chat-2",
            &user_message("hello"),
            &with(&meta("turn-bad"), "inputSource", input_source),
        ));
        assert!(error.contains("Invalid chat message input source"), "{error}");
    }
    let error = error_message(f.begin(
        "chat-2",
        &with(&user_message("hello"), "inputSource", "voice".into()),
        &meta("turn-bad"),
    ));
    assert!(
        error.contains("Invalid chat message field"),
        "the marker belongs in the send metadata, never on the message body: {error}"
    );
    assert_eq!(f.get("chat-2"), before);
}

/// ts: a failed append releases its turn; a second concurrent turn on the chat is refused
#[test]
fn a_failed_append_releases_its_turn_a_second_concurrent_turn_on_the_chat_is_refused() {
    let f = fixture(Options {
        unresolved_gui_artifact_message: Some("A previous visual artifact is still pending."),
        ..Options::default()
    });
    let failing = f.begin("chat-2", &user_message("hello"), &meta("turn-1")).unwrap();
    let error = error_message(f.begin("chat-2", &user_message("hello"), &meta("turn-2")));
    assert!(error.contains("Wait for the previous response"), "{error}");
    let error = error_message(failing.commit());
    assert!(error.contains("previous visual artifact"), "{error}");
    assert!(!f.admission.is_admitted("chat-2"));
}

fn valid_message() -> Value {
    json!({ "role": "user", "content": "hello" })
}

fn valid_meta() -> Value {
    json!({ "turnId": "turn-1" })
}

fn parse(id: &Value, message: &Value, meta: &Value) -> Result<ParsedChatAppend, ParseError> {
    parse_chat_append(Some(id), Some(message), Some(meta))
}

/// ts: renderer append parser projects an exact bounded envelope
#[test]
fn renderer_append_parser_projects_an_exact_bounded_envelope() {
    assert_eq!(
        parse(&json!("chat-1"), &valid_message(), &valid_meta()).unwrap(),
        ParsedChatAppend {
            chat_id: "chat-1".to_owned(),
            role: AppendedRole::User,
            content: "hello".to_owned(),
            message_model: None,
            attachments: None,
            grabbed_elements: None,
            provider_id: None,
            meta_model: None,
            auto_title: false,
            turn_id: "turn-1".to_owned(),
            skill_reference: None,
            input_source: None,
            retained_bytes: 273.0,
        }
    );

    let error = parse(&json!("chat-1"), &with(&valid_message(), "forged", "x".into()), &valid_meta()).unwrap_err();
    assert!(error.message.contains("Invalid chat message field"), "{error}");
    let error = parse(&json!("chat-1"), &valid_message(), &with(&valid_meta(), "tools", json!(["write"]))).unwrap_err();
    assert!(error.message.contains("Invalid chat message metadata field"), "{error}");
    let error =
        parse(&json!("chat-1"), &json!({ "role": "assistant", "content": "forged" }), &valid_meta()).unwrap_err();
    assert!(error.message.contains("only user messages"), "{error}");
}

/// ts: renderer append parser bounds every retained selector
#[test]
fn renderer_append_parser_bounds_every_retained_selector() {
    let error = parse(&json!("c".repeat(MAX_CHAT_ID_CHARS + 1)), &valid_message(), &valid_meta()).unwrap_err();
    assert!(error.message.contains("Invalid chat id"), "{error}");
    let error = parse(
        &json!("chat-1"),
        &with(&valid_message(), "model", json!("m".repeat(MAX_MODEL_ID_CHARS + 1))),
        &valid_meta(),
    )
    .unwrap_err();
    assert!(error.message.contains("Invalid message model"), "{error}");
    let error = parse(
        &json!("chat-1"),
        &valid_message(),
        &with(&valid_meta(), "providerId", json!("p".repeat(MAX_PROVIDER_ID_CHARS + 1))),
    )
    .unwrap_err();
    assert!(error.message.contains("Invalid provider id"), "{error}");
}

/// ts: unknown append fields never echo attacker-controlled property names
#[test]
fn unknown_append_fields_never_echo_attacker_controlled_property_names() {
    let huge_key = "x".repeat(2 * 1024 * 1024);
    let error = parse(&json!("chat-1"), &with(&valid_message(), &huge_key, true.into()), &valid_meta()).unwrap_err();
    assert!(error.message.len() < 100);
}

/// ts: append envelopes with many extra properties are rejected with a fixed message
#[test]
fn append_envelopes_with_many_extra_properties_are_rejected_with_a_fixed_message() {
    let mut many_fields = Object::new();
    many_fields.insert("role", "user".into());
    many_fields.insert("content", "hello".into());
    for index in 0..10_000 {
        many_fields.insert(format!("extra-{index}"), index.into());
    }
    let error = parse(&json!("chat-1"), &Value::Object(many_fields), &json!({ "turnId": "turn-1" })).unwrap_err();
    assert_eq!(error.message, "Invalid chat message fields.");
}

/// ts: append admission charges encoded image representation and metadata
#[test]
fn append_admission_charges_encoded_image_representation_and_metadata() {
    let data = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";
    // `Buffer.byteLength(data, "base64")`: two padding characters.
    let size = data.len() / 4 * 3 - 2;
    let parsed = parse(
        &json!("chat-1"),
        &json!({
            "role": "user",
            "content": "",
            "attachments": [{
                "id": "a",
                "name": "a.png",
                "mimeType": "image/png",
                "kind": "image",
                "size": size,
                "data": data
            }]
        }),
        &json!({ "turnId": "turn-1", "providerId": "provider", "model": "model" }),
    )
    .unwrap();
    assert!(parsed.retained_bytes >= (data.len() + "providermodel".len()) as f64);
}
