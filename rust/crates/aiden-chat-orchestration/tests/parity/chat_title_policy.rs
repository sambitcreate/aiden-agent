//! port-of: main/services/chat-title-policy.test.ts
//!
//! The two cases that exercise the title request and the title service
//! (`aiden_chat_orchestration::title`). The pure policy cases live in
//! `aiden-chats/tests/parity/chat_title_policy.rs`.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::title::{
    ChatTitleService, ChatTitleServiceDeps, ChatTitleStore, ChatTitleUpdate, FoundationModelsConnection,
    TITLE_TIMEOUT_MS, TitleModelRuntime, TitleStreams, request_chat_title,
};
use aiden_chat_orchestration::usage::{ResponseUsage, UsageRecorder};
use aiden_chats::store::{ChatStoreOptions, FirstMessageChat};
use aiden_chats::{CHAT_IMAGES_DIRECTORY, ChatImageStore, ChatStore, image_sha256};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{
    AbortHandle, AssistantMessage, AssistantMessageEvent, CacheRetention, Content, Context, EventStream, Message,
    MessageContent, Model, SimpleStreamOptions, StopReason, TextContent, Usage,
};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;

fn attachment(kind: &str, name: &str) -> Value {
    json!({
        "id": format!("attachment-{kind}"),
        "name": name,
        "mimeType": if kind == "image" { "image/png" } else { "text/plain" },
        "kind": kind,
        "size": 123
    })
}

fn model(id: &str, name: &str, input: &[&str]) -> Model {
    Model {
        id: id.into(),
        name: name.into(),
        api: "anthropic-messages".into(),
        provider: "anthropic".into(),
        base_url: "https://example.invalid".into(),
        reasoning: false,
        input: input.iter().map(|i| (*i).to_owned()).collect(),
        context_window: 200_000.0,
        max_tokens: 8_192.0,
        ..Model::default()
    }
}

fn reply(text: &str) -> AssistantMessage {
    AssistantMessage {
        content: vec![Content::Text(TextContent { text: text.into(), text_signature: None })],
        api: "anthropic-messages".into(),
        provider: "anthropic".into(),
        model: "model-title".into(),
        usage: Usage { input: 10.0, output: 4.0, total_tokens: 14.0, ..Usage::default() },
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        stop_reason: StopReason::Stop,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        duration_ms: None,
        timestamp: 1.0,
    }
}

fn done(message: AssistantMessage) -> EventStream {
    let (sender, receiver) = mpsc::channel();
    drop(sender.send(AssistantMessageEvent::Done { reason: message.stop_reason, message }));
    EventStream::new(receiver, AbortHandle::new())
}

fn part_types(content: &MessageContent) -> Vec<&'static str> {
    match content {
        MessageContent::Text(_) => vec!["text"],
        MessageContent::Blocks(blocks) => blocks
            .iter()
            .map(|block| match block {
                Content::Text(_) => "text",
                Content::Image(_) => "image",
                Content::Thinking(_) => "thinking",
                Content::ToolCall(_) => "toolCall",
            })
            .collect(),
    }
}

fn user_contents(context: &Context) -> Vec<MessageContent> {
    context
        .messages
        .iter()
        .filter_map(|message| match message {
            Message::User(user) => Some(user.content.clone()),
            _ => None,
        })
        .collect()
}

type Sent = Arc<Mutex<Vec<(Context, SimpleStreamOptions)>>>;

struct RecordingStreams {
    sent: Sent,
    text: &'static str,
}

impl TitleStreams for RecordingStreams {
    fn stream_simple(
        &self,
        _model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
    ) -> Result<EventStream, String> {
        self.sent.lock().unwrap().push((context.clone(), options.clone()));
        Ok(done(reply(self.text)))
    }
}

/// ts: the title request is a tool-free one-off that writes no prompt cache
#[test]
fn the_title_request_is_a_tool_free_one_off_that_writes_no_prompt_cache() {
    let sent: Sent = Arc::default();
    let runtime = TitleModelRuntime {
        provider_id: "anthropic".into(),
        provider_label: "Anthropic".into(),
        local: false,
        model: model("model-a", "Model A", &["text", "image"]),
        api_key: Some("title-secret".into()),
        headers: Vec::new(),
        streams: Arc::new(RecordingStreams { sent: Arc::clone(&sent), text: "Fix login" }),
    };
    let mut image = attachment("image", "screen.png");
    image.as_object_mut().unwrap().insert("data", "aGVsbG8=".into());
    request_chat_title(
        &runtime,
        &json!({ "content": "Fix the login redirect", "attachments": [image] }),
        &AbortHandle::new(),
        None,
        1.0,
    )
    .unwrap();
    let sent = sent.lock().unwrap();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1.cache_retention, Some(CacheRetention::None));
    assert_eq!(sent[0].1.api_key.as_deref(), Some("title-secret"));
    assert!(sent[0].0.tools.clone().unwrap_or_default().is_empty());
    let user = user_contents(&sent[0].0);
    assert_eq!(user.len(), 1);
    assert_eq!(part_types(&user[0]), ["text", "image"]);
}

const ONE_PIXEL_PNG: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

fn stored_png_attachment(id: &str, variant_byte: u8) -> Value {
    let mut bytes = STANDARD.decode(ONE_PIXEL_PNG).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= variant_byte;
    json!({
        "id": id,
        "name": format!("{id}.png"),
        "mimeType": "image/png",
        "kind": "image",
        "size": bytes.len(),
        "data": STANDARD.encode(&bytes)
    })
}

/// `chatStore` with `images.read` wrapped to record each hash it reads.
struct ReadRecordingStore {
    inner: Arc<ChatStore>,
    read_hashes: Arc<Mutex<Vec<String>>>,
}

impl ChatTitleStore for ReadRecordingStore {
    fn get_with_image_references(&self, id: &str) -> Result<Option<Object>, String> {
        ChatTitleStore::get_with_image_references(&*self.inner, id)
    }
    fn read_image(&self, sha256: &str, size: u64) -> Option<Vec<u8>> {
        self.read_hashes.lock().unwrap().push(sha256.to_owned());
        ChatTitleStore::read_image(&*self.inner, sha256, size)
    }
    fn replace_auto_title(
        &self,
        id: &str,
        expected_seed: &str,
        title: &str,
        first_user_message_id: Option<&str>,
    ) -> Result<Option<Object>, String> {
        ChatTitleStore::replace_auto_title(&*self.inner, id, expected_seed, title, first_user_message_id)
    }
    fn replace_title_if_unchanged(&self, id: &str, expected: &str, title: &str) -> Result<Option<Object>, String> {
        ChatTitleStore::replace_title_if_unchanged(&*self.inner, id, expected, title)
    }
}

struct ReadyFoundationModels;

impl FoundationModelsConnection for ReadyFoundationModels {
    fn status(&self) -> Option<Value> {
        Some(json!({
            "id": "apple-foundation-models",
            "label": "Apple Foundation Models",
            "state": "ready",
            "detail": "Ready",
            "local": true,
            "titleOnly": true,
            "retryable": false
        }))
    }
    fn generate_title(&self, _prompt: &str, _abort: &AbortHandle) -> Result<String, String> {
        Ok("On-device summary title".to_owned())
    }
}

struct NoUsage;

impl UsageRecorder for NoUsage {
    fn record(&self, _usage: &ResponseUsage) {}
}

/// Records the user content of every chat-model title request.
struct ModelSentStreams {
    sent: Arc<Mutex<Vec<MessageContent>>>,
}

impl TitleStreams for ModelSentStreams {
    fn stream_simple(
        &self,
        _model: &Model,
        context: &Context,
        _options: &SimpleStreamOptions,
    ) -> Result<EventStream, String> {
        let user = user_contents(context).into_iter().next().unwrap_or(MessageContent::Blocks(Vec::new()));
        self.sent.lock().unwrap().push(user);
        Ok(done(reply("Vision model title")))
    }
}

fn second_part_data(content: &MessageContent) -> Option<String> {
    match content {
        MessageContent::Blocks(blocks) => match blocks.get(1) {
            Some(Content::Image(image)) => Some(image.data.clone()),
            _ => None,
        },
        MessageContent::Text(_) => None,
    }
}

/// ts: chatTitleService reads zero images for Foundation Models and text models, and hydrates only the first image for vision models
#[test]
fn chat_title_service_reads_zero_images_for_foundation_models_and_text_models_and_hydrates_only_the_first_image_for_vision_models()
 {
    let root = tempfile::Builder::new().prefix("aiden-chat-title-images-").tempdir().unwrap();
    // Every read the image store itself serves, so a read outside the title service's own
    // `readImage` would show up too.
    let store_reads = Arc::new(AtomicUsize::new(0));
    let counter = Arc::clone(&store_reads);
    let raw_images = Arc::new(ChatImageStore::new(root.path(), None, None).with_read_hook(Arc::new(move || {
        counter.fetch_add(1, Ordering::SeqCst);
    })));
    let chat_store =
        Arc::new(ChatStore::new(root.path(), ChatStoreOptions { images: Some(raw_images), ..Default::default() }));
    let read_hashes: Arc<Mutex<Vec<String>>> = Arc::default();

    let route_setting = Arc::new(Mutex::new("apple-foundation-models".to_owned()));
    let model_inputs: Arc<Mutex<Vec<&'static str>>> = Arc::new(Mutex::new(vec!["text", "image"]));
    let model_sent_content: Arc<Mutex<Vec<MessageContent>>> = Arc::default();
    let broadcasts: Arc<Mutex<Vec<ChatTitleUpdate>>> = Arc::default();

    let title_service = ChatTitleService::new(ChatTitleServiceDeps {
        chat_store: Arc::new(ReadRecordingStore {
            inner: Arc::clone(&chat_store),
            read_hashes: Arc::clone(&read_hashes),
        }),
        title_provider_id: {
            let route_setting = Arc::clone(&route_setting);
            Arc::new(move || Some(route_setting.lock().unwrap().clone()))
        },
        foundation_models: Arc::new(ReadyFoundationModels),
        apple_foundation_models: Arc::new(|| true),
        resolve_model_runtime: {
            let model_inputs = Arc::clone(&model_inputs);
            let sent = Arc::clone(&model_sent_content);
            Arc::new(move |_provider: &str, _model: &str, _chat: &str| {
                Ok(TitleModelRuntime {
                    provider_id: "anthropic".into(),
                    provider_label: "Anthropic".into(),
                    local: false,
                    model: model("model-title", "Model Title", &model_inputs.lock().unwrap()),
                    api_key: Some("secret".into()),
                    headers: Vec::new(),
                    streams: Arc::new(ModelSentStreams { sent: Arc::clone(&sent) }),
                })
            })
        },
        usage: Arc::new(NoUsage),
        broadcast_metadata_updated: {
            let broadcasts = Arc::clone(&broadcasts);
            Arc::new(move |update: &ChatTitleUpdate| broadcasts.lock().unwrap().push(update.clone()))
        },
        log_warn: Arc::new(|_: &str, _: &str, _: &str| {}),
        now_ms: Arc::new(|| 1.0),
        timeout: Duration::from_millis(TITLE_TIMEOUT_MS),
    });

    let first_img = stored_png_attachment("img-1", 0);
    let second_img = stored_png_attachment("img-2", 1);
    let third_img = stored_png_attachment("img-3", 2);
    let first_data = first_img.get("data").and_then(Value::as_str).unwrap().to_owned();
    let first_sha = image_sha256(&STANDARD.decode(&first_data).unwrap());

    let no_fence = || Ok(());
    let make_chat_with_attachments = |id: &str, content: &str, attachments: Vec<Value>| -> Object {
        chat_store
            .create_with_first_message(FirstMessageChat {
                id: id.to_owned(),
                title: Some("New agent".to_owned()),
                workspace_id: "workspace-1".to_owned(),
                ephemeral: false,
                provider_id: None,
                model: None,
                thinking_level: None,
                turn_id: format!("turn-{id}"),
                fingerprint: format!("fp-{id}"),
                message: json!({ "id": format!("msg-{id}"), "content": content, "attachments": attachments }),
                assert_current: &no_fence,
            })
            .unwrap()
    };
    let chat_id = |chat: &Object| chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let hashes = || read_hashes.lock().unwrap().clone();
    let sent_types = |index: usize| model_sent_content.lock().unwrap().get(index).map(part_types);

    // 1. Apple Foundation Models first-turn title and manual rename read 0 stored images.
    let fm_chat = make_chat_with_attachments(
        "fm-chat",
        "Review these three screenshots",
        vec![first_img.clone(), second_img.clone(), third_img.clone()],
    );
    assert_eq!(hashes(), Vec::<String>::new());

    title_service.start_for_first_turn(&chat_id(&fm_chat), "anthropic", "model-title");
    title_service.wait_for_first_turn(&chat_id(&fm_chat));
    assert_eq!(
        chat_store.get_with_image_references(&chat_id(&fm_chat)).unwrap().unwrap().get("title").and_then(Value::as_str),
        Some("On-device summary title")
    );
    // Manually rename again after seeding a distinct title to exercise generateFoundationModelsRename.
    chat_store.rename(&chat_id(&fm_chat), "Temporary manual title", None).unwrap();
    let rename_result = title_service.rename_with_foundation_models(&chat_id(&fm_chat), false).unwrap();
    assert_eq!(rename_result.title(), "On-device summary title");
    assert!(rename_result.changed);
    assert_eq!(hashes(), Vec::<String>::new(), "Foundation Models first-turn and rename read zero image files");
    assert_eq!(store_reads.load(Ordering::SeqCst), 0);

    // 2. Chat-model route with a text-only model reads 0 stored images.
    *route_setting.lock().unwrap() = "chat-model".to_owned();
    *model_inputs.lock().unwrap() = vec!["text"];
    let text_model_chat = make_chat_with_attachments(
        "text-model-chat",
        "Summarize layout issue",
        vec![first_img.clone(), second_img.clone(), third_img.clone()],
    );
    title_service.start_for_first_turn(&chat_id(&text_model_chat), "anthropic", "model-title");
    title_service.wait_for_first_turn(&chat_id(&text_model_chat));
    assert_eq!(hashes(), Vec::<String>::new(), "text-only chat model reads zero image files");
    assert_eq!(sent_types(0), Some(vec!["text"]));

    // 3. Chat-model route with a vision model hydrates only the first image out of three.
    *model_inputs.lock().unwrap() = vec!["text", "image"];
    model_sent_content.lock().unwrap().clear();
    let vision_chat = make_chat_with_attachments(
        "vision-chat",
        "Explain the modal alignment bug",
        vec![first_img.clone(), second_img.clone(), third_img.clone()],
    );
    title_service.start_for_first_turn(&chat_id(&vision_chat), "anthropic", "model-title");
    title_service.wait_for_first_turn(&chat_id(&vision_chat));
    assert_eq!(hashes(), vec![first_sha.clone()], "vision title reads only the first image hash");
    assert_eq!(sent_types(0), Some(vec!["text", "image"]));
    assert_eq!(model_sent_content.lock().unwrap().first().and_then(second_part_data), Some(first_data.clone()));
    assert_eq!(store_reads.load(Ordering::SeqCst), 1);

    // 4. Missing first-image file degrades cleanly to text-only prompt after 1 read attempt.
    read_hashes.lock().unwrap().clear();
    model_sent_content.lock().unwrap().clear();
    let missing_img_chat = make_chat_with_attachments(
        "missing-img-chat",
        "Describe missing screenshot",
        vec![first_img.clone(), second_img.clone()],
    );
    std::fs::remove_file(root.path().join(CHAT_IMAGES_DIRECTORY).join(&first_sha[..2]).join(&first_sha)).unwrap();
    title_service.start_for_first_turn(&chat_id(&missing_img_chat), "anthropic", "model-title");
    title_service.wait_for_first_turn(&chat_id(&missing_img_chat));
    assert_eq!(hashes(), vec![first_sha.clone()]);
    assert_eq!(sent_types(0), Some(vec!["text"]));
    assert!(broadcasts.lock().unwrap().iter().any(|entry| entry.chat_id == chat_id(&missing_img_chat)));
}
