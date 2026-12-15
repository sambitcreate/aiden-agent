//! port-of: main/services/aiden-remote-chats.test.ts
//!
//! The Bot chats, visual documents, browser recordings and spending cases. Everything runs the
//! real `ChatService` over a real `ChatStore`; pauses, spending and live runs come from the real
//! `BotPauseStore`, `SpendingService` and `HostRunRegistry`. The TS cases also count
//! `notifyChanged`, which this service has no counterpart for (the store broadcasts on its own).

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::pause_store::{BotPauseOrigin, BotPauseStore};
use aiden_chats::store::ChatStore;
use aiden_json::{Object, Value, json};
use aiden_remote_host::attachments::{AttachmentStore, AttachmentStoreOptions};
use aiden_remote_host::host_runs::{HostRunOptions, HostRunOrigin, HostRunRegistry};
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::{
    BotTurnAuthorityRequest, ChatAccess, ChatAnalytics, ChatBackend, ChatBots, ChatBrowserRecordings,
    ChatCreateOptions, ChatService, ChatVisualViewer, MessageOrigin, RetainedBotChatAuthorizer, RetainedBotChatRequest,
    SentMessageFacts,
};
use aiden_remote_server::workspace_artifacts::{VisualViewerAppearance, VisualViewerSource};
use base64::Engine as _;
use pretty_assertions::assert_eq;

use crate::chats_fixture::{Fixture, FixtureOptions, ONE_PIXEL_PNG, fixture};

pub const NAMED: &str = "recording-0f1e2d3c-4b5a-4678-9abc-def012345678";

fn png() -> Vec<u8> {
    base64::engine::general_purpose::STANDARD.decode(ONE_PIXEL_PNG).unwrap()
}

/// `fixture(chat({ messages }))`: the stored chat as the TS fake serves it, damaged entries and
/// all, over the real store.
struct Seeded {
    inner: Arc<ChatStore>,
    messages: Value,
    image: Option<(String, Vec<u8>)>,
    created: Arc<Mutex<Vec<ChatCreateOptions>>>,
}

impl ChatBackend for Seeded {
    fn list_summary_metadata(&self) -> HostResult<Vec<Object>> {
        ChatBackend::list_summary_metadata(self.inner.as_ref())
    }
    fn list_all(&self) -> HostResult<Vec<Object>> {
        ChatBackend::list_all(self.inner.as_ref())
    }
    fn list_regular(&self, workspace_id: Option<&str>) -> HostResult<Vec<Object>> {
        ChatBackend::list_regular(self.inner.as_ref(), workspace_id)
    }
    fn get(&self, chat_id: &str) -> HostResult<Option<Object>> {
        Ok(ChatBackend::get(self.inner.as_ref(), chat_id)?.map(|mut chat| {
            if !self.messages.is_null() {
                chat.insert("messages", self.messages.clone());
            }
            chat
        }))
    }
    fn create(&self, workspace_id: &str, provider_id: Option<&str>, model: Option<&str>) -> HostResult<Object> {
        ChatBackend::create(self.inner.as_ref(), workspace_id, provider_id, model)
    }
    fn create_with(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        options: &ChatCreateOptions,
    ) -> HostResult<Object> {
        self.created.lock().unwrap().push(options.clone());
        ChatBackend::create_with(self.inner.as_ref(), workspace_id, provider_id, model, options)
    }
    fn append(&self, chat_id: &str, message: &Value, provider_id: &str, model: &str) -> HostResult<Object> {
        ChatBackend::append(self.inner.as_ref(), chat_id, message, provider_id, model)
    }
    fn read_image(&self, sha256: &str, size: u64) -> HostResult<Option<Vec<u8>>> {
        Ok(self
            .image
            .as_ref()
            .filter(|(hash, bytes)| hash == sha256 && bytes.len() as u64 == size)
            .map(|(_, bytes)| bytes.clone()))
    }
}

fn seeded(messages: Value, image: Option<(String, Vec<u8>)>) -> Fixture {
    fixture(FixtureOptions {
        backend: Some(Box::new(move |inner| Arc::new(Seeded { inner, messages, image, created: Arc::default() }))),
        ..FixtureOptions::default()
    })
}

fn bot_chat() -> FixtureOptions {
    FixtureOptions { bot_id: Some("bot-1".to_owned()), ..FixtureOptions::default() }
}

/// `retainedBotChatAuthorizer: () => true` and the TS fixture's default preflight.
fn allowed_bots() -> ChatBots {
    ChatBots {
        retained_authorizer: Some(Arc::new(|_| Box::pin(async { Ok(true) }))),
        turn_preflight: Some(Arc::new(|_| Box::pin(async { Ok(false) }))),
        ..ChatBots::default()
    }
}

fn wired(options: FixtureOptions, wire: impl FnOnce(ChatService) -> ChatService) -> Fixture {
    let Fixture { service, store, streams, turns, dir, chat_id } = fixture(options);
    Fixture { service: wire(service), store, streams, turns, dir, chat_id }
}

fn rewire(app: Fixture, wire: impl FnOnce(ChatService) -> ChatService) -> Fixture {
    let Fixture { service, store, streams, turns, dir, chat_id } = app;
    Fixture { service: wire(service), store, streams, turns, dir, chat_id }
}

/// `app.appends()`: the chat's saved messages.
fn appends(app: &Fixture) -> usize {
    ChatBackend::get(app.store.as_ref(), &app.chat_id)
        .unwrap()
        .unwrap()
        .get("messages")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

fn starts(app: &Fixture) -> usize {
    app.turns.started.lock().unwrap().len()
}

fn text<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

#[track_caller]
fn has_code(error: HostError, code: ErrorCode, status: u16) {
    assert_eq!(error.code(), Some(code), "{error:?}");
    assert_eq!(error.as_service_error().status, status);
}

fn retained(app: &Fixture, access: ChatAccess) -> RetainedBotChatRequest {
    RetainedBotChatRequest {
        device_id: "device-1".to_owned(),
        chat_id: app.chat_id.clone(),
        bot_id: "bot-1".to_owned(),
        access,
        host_owner: false,
    }
}

/// ts: retained Bot chat authorization is absent-by-default and fails closed
#[tokio::test]
async fn retained_bot_chat_authorization_is_absent_by_default_and_fails_closed() {
    let denied = fixture(bot_chat());
    assert!(!denied.service.authorize_retained_bot_chat(retained(&denied, ChatAccess::Read)).await);

    let seen: Arc<Mutex<Vec<RetainedBotChatRequest>>> = Arc::default();
    let recorded = seen.clone();
    let authorizer: RetainedBotChatAuthorizer = Arc::new(move |request| {
        let read = request.access == ChatAccess::Read;
        recorded.lock().unwrap().push(request);
        Box::pin(async move { Ok(read) })
    });
    let allowed = wired(bot_chat(), |service| {
        service.with_bots(ChatBots { retained_authorizer: Some(authorizer), ..ChatBots::default() })
    });
    assert!(allowed.service.authorize_retained_bot_chat(retained(&allowed, ChatAccess::Read)).await);
    assert!(!allowed.service.authorize_retained_bot_chat(retained(&allowed, ChatAccess::Write)).await);
    assert_eq!(*seen.lock().unwrap(), [retained(&allowed, ChatAccess::Read), retained(&allowed, ChatAccess::Write)]);

    let throwing = wired(bot_chat(), |service| {
        service.with_bots(ChatBots {
            retained_authorizer: Some(Arc::new(|_| Box::pin(async { Err(HostError::msg("policy unavailable")) }))),
            ..ChatBots::default()
        })
    });
    assert!(!throwing.service.authorize_retained_bot_chat(retained(&throwing, ChatAccess::Read)).await);
}

/// ts: Bot policy narrowing between preflight and the lifecycle gate prevents the effect
#[tokio::test]
async fn bot_policy_narrowing_between_preflight_and_the_lifecycle_gate_prevents_the_effect() {
    let authorized = Arc::new(AtomicBool::new(true));
    let live = authorized.clone();
    let app = wired(bot_chat(), |service| {
        service.with_bots(ChatBots {
            retained_authorizer: Some(Arc::new(move |_| {
                let answer = live.load(Ordering::SeqCst);
                Box::pin(async move { Ok(answer) })
            })),
            ..ChatBots::default()
        })
    });
    let classification = app.service.classify(&app.chat_id).unwrap();
    assert!(app.service.authorize_retained_bot_chat(retained(&app, ChatAccess::Write)).await);

    authorized.store(false, Ordering::SeqCst);
    let mut mutated = false;
    let outcome = app.service.begin_mutation("device-1", &app.chat_id, &classification).await;
    if outcome.is_ok() {
        mutated = true;
    }
    has_code(outcome.err().unwrap(), ErrorCode::NotFound, 404);
    assert!(!mutated);
}

/// ts: ordinary workspace moves always reject Bot chats and preserve managed-home binding
#[tokio::test]
async fn ordinary_workspace_moves_always_reject_bot_chats_and_preserve_managed_home_binding() {
    let app = wired(FixtureOptions { workspace_id: Some("bot-home-1".to_owned()), ..bot_chat() }, |s| {
        s.with_bots(allowed_bots())
    });
    let revision = text(&app.service.get(&app.chat_id).unwrap(), "revision").to_owned();
    let refused = app
        .service
        .move_chat(
            "device-1",
            &app.chat_id,
            &revision,
            "bot-move-denied-0001",
            &json!({"workspaceId": "workspace-2", "confirmedForeground": true}),
        )
        .await;
    has_code(refused.unwrap_err(), ErrorCode::NotFound, 404);
    let current = ChatBackend::get(app.store.as_ref(), &app.chat_id).unwrap().unwrap();
    assert_eq!(current.get("workspaceId").and_then(Value::as_str), Some("bot-home-1"));
}

/// ts: Bot chat classification fails closed when its authoritative Bot is unavailable
#[tokio::test]
async fn bot_chat_classification_fails_closed_when_its_authoritative_bot_is_unavailable() {
    let app = wired(bot_chat(), |service| {
        service.with_bots(ChatBots { exists: Some(Arc::new(|_| Ok(false))), ..allowed_bots() })
    });
    assert_eq!(app.service.classify(&app.chat_id).err().unwrap().code(), Some(ErrorCode::NotFound));
}

/// `visualsMessage(overrides)`.
pub fn visuals_message(overrides: Value) -> Value {
    let snapshot_html = format!("visual-snapshot_{}", "a".repeat(64));
    let snapshot_ui = format!("visual-snapshot_{}", "b".repeat(64));
    let size = png().len();
    let mut message = json!({
        "id": "assistant-visuals",
        "role": "assistant",
        "content": "Here are your numbers.",
        "createdAt": 2000,
        "timeline": {
            "version": 3,
            "generationId": "stream-visuals",
            "status": "completed",
            "startedAt": 1000,
            "finishedAt": 2000,
            "steps": [
                {"id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "render_artifact",
                 "label": "Draw visual", "status": "completed", "startedAt": 1000, "updatedAt": 1500,
                 "finishedAt": 1500, "contentOffset": 0},
                {"id": "tool-2", "order": 1, "kind": "tool", "toolCallId": "call-2", "toolName": "render_ui",
                 "label": "Draw visual", "status": "completed", "startedAt": 1500, "updatedAt": 2000,
                 "finishedAt": 2000, "contentOffset": 0},
            ],
        },
        "htmlArtifacts": [{"mediaId": "html-1", "title": "Weekly total"}],
        "htmlArtifactPlacements": [{"mediaId": "html-1", "toolCallId": "call-1", "layout": "wide"}],
        "uiVisuals": [ui_visual()],
        "visualSnapshots": [
            {"visualId": "html-1", "attachmentId": snapshot_html.as_str()},
            {"visualId": "ui-1", "attachmentId": snapshot_ui.as_str()},
        ],
        "attachments": [
            {"id": snapshot_html.as_str(), "name": "Weekly total.png", "mimeType": "image/png", "kind": "image",
             "size": size, "data": ONE_PIXEL_PNG},
            {"id": snapshot_ui.as_str(), "name": "Plan options.png", "mimeType": "image/png", "kind": "image",
             "size": size, "data": ONE_PIXEL_PNG},
        ],
    });
    merge(&mut message, &overrides);
    message
}

fn merge(target: &mut Value, overrides: &Value) {
    for (key, value) in overrides.as_object().unwrap() {
        target.as_object_mut().unwrap().insert(key.clone(), value.clone());
    }
}

fn ui_visual() -> Value {
    json!({
        "version": 1,
        "kind": "ui",
        "id": "ui-1",
        "toolCallId": "call-2",
        "title": "Plan options",
        "catalogVersion": 1,
        "tree": {"t": "Visual", "k": "0", "c": [{"t": "#text", "k": "0.0", "s": "Team"}]},
        "dataJson": "{\"path\":\"/Users/private/secret\"}",
        "state": {"plan": "team"},
        "fallbackText": "Plan options: Team $60",
    })
}

/// The stored visual showing `photo-1`, with that picture attached beside the snapshots.
fn message_with_photo(photo: Value) -> Value {
    let stored = visuals_message(json!({}));
    let mut attachments = stored.get("attachments").and_then(Value::as_array).cloned().unwrap();
    attachments.push(photo);
    let mut visual = ui_visual();
    merge(
        &mut visual,
        &json!({"tree": {"t": "Visual", "k": "0", "c": [
            {"t": "Image", "k": "0.0", "p": {"attachment": {"op": "lit", "v": "photo-1"}}},
        ]}}),
    );
    visuals_message(json!({"attachments": attachments, "uiVisuals": [visual]}))
}

#[derive(Default)]
struct ViewerRecorder {
    rendered: Mutex<Vec<(VisualViewerSource, VisualViewerAppearance)>>,
    html_reads: Mutex<Vec<(String, String)>>,
}

/// `viewerRecorder(html)`.
fn viewer_recorder(html: &[(&str, &str)]) -> (Arc<ViewerRecorder>, ChatVisualViewer) {
    let recorder = Arc::new(ViewerRecorder::default());
    let html: Vec<(String, String)> = html.iter().map(|(id, html)| ((*id).to_owned(), (*html).to_owned())).collect();
    let (reads, renders) = (recorder.clone(), recorder.clone());
    let viewer = ChatVisualViewer {
        html_for: Arc::new(move |chat_id, media_id| {
            let found = html.iter().find(|(id, _)| *id == media_id).map(|(_, html)| html.clone());
            reads.html_reads.lock().unwrap().push((chat_id, media_id));
            Box::pin(async move { Ok(found) })
        }),
        render: Arc::new(move |source, appearance| {
            let title = match &source {
                VisualViewerSource::Html { title, .. } | VisualViewerSource::Ui { title, .. } => title.clone(),
            };
            renders.rendered.lock().unwrap().push((source, appearance));
            Box::pin(async move { Ok(format!("<!DOCTYPE html><title>{title}</title>")) })
        }),
    };
    (recorder, viewer)
}

fn appearance(scheme: &str, preset: &str) -> VisualViewerAppearance {
    VisualViewerAppearance { scheme: scheme.to_owned(), preset: preset.to_owned() }
}

fn light() -> VisualViewerAppearance {
    appearance("light", "aiden")
}

/// ts: visual documents open the projected HTML and native visuals with the images they show
#[tokio::test]
async fn visual_documents_open_the_projected_html_and_native_visuals_with_the_images_they_show() {
    let photo = json!({"id": "photo-1", "name": "team.png", "mimeType": "image/png", "kind": "image",
        "size": png().len(), "data": ONE_PIXEL_PNG});
    let (recorder, viewer) = viewer_recorder(&[("html-1", "<p>Weekly</p>")]);
    let app = rewire(seeded(json!([message_with_photo(photo)]), None), |s| s.with_visual_viewer(viewer));
    assert!(app.service.supports_visual_viewer());
    let dark = appearance("dark", "moss");

    assert_eq!(
        app.service.visual_document(&app.chat_id, "html-1", dark.clone()).await.unwrap(),
        "<!DOCTYPE html><title>Weekly total</title>"
    );
    assert_eq!(*recorder.html_reads.lock().unwrap(), [(app.chat_id.clone(), "html-1".to_owned())]);
    {
        let rendered = recorder.rendered.lock().unwrap();
        let (VisualViewerSource::Html { title, html, layout }, shown) = &rendered[0] else { panic!("{rendered:?}") };
        assert_eq!((title.as_str(), html.as_str(), layout.as_deref()), ("Weekly total", "<p>Weekly</p>", Some("wide")));
        assert_eq!(*shown, dark);
    }

    app.service.visual_document(&app.chat_id, "ui-1", dark).await.unwrap();
    let rendered = recorder.rendered.lock().unwrap();
    let (VisualViewerSource::Ui { visual, attachments, .. }, _) = &rendered[1] else { panic!("{rendered:?}") };
    assert_eq!(visual.id, "ui-1");
    // Only the picture the visual names travels, never its own snapshot.
    assert_eq!(*attachments, [("photo-1".to_owned(), "image/png".to_owned(), ONE_PIXEL_PNG.to_owned())]);
}

/// ts: visual documents read a stored picture back from its file
#[tokio::test]
async fn visual_documents_read_a_stored_picture_back_from_its_file() {
    use sha2::Digest as _;
    let bytes = png();
    let sha256: String = sha2::Sha256::digest(&bytes).iter().map(|byte| format!("{byte:02x}")).collect();
    // As the Mac stores it now: the picture's hash, no bytes in the chat.
    let photo = json!({"id": "photo-1", "name": "team.png", "mimeType": "image/png", "kind": "image",
        "size": bytes.len(), "sha256": sha256.as_str()});
    let (recorder, viewer) = viewer_recorder(&[("html-1", "<p>Weekly</p>")]);
    let app =
        rewire(seeded(json!([message_with_photo(photo)]), Some((sha256, bytes))), |s| s.with_visual_viewer(viewer));
    app.service.visual_document(&app.chat_id, "ui-1", light()).await.unwrap();
    let rendered = recorder.rendered.lock().unwrap();
    let (VisualViewerSource::Ui { attachments, .. }, _) = &rendered[0] else { panic!("{rendered:?}") };
    assert_eq!(*attachments, [("photo-1".to_owned(), "image/png".to_owned(), ONE_PIXEL_PNG.to_owned())]);
}

/// ts: visual documents open a visual from a later message, past messages that cannot project it
#[tokio::test]
async fn visual_documents_open_a_visual_from_a_later_message_past_messages_that_cannot_project_it() {
    let titled = |title: &str| {
        let mut visual = ui_visual();
        merge(&mut visual, &json!({"title": title}));
        visual
    };
    let mut damaged = ui_visual();
    damaged.as_object_mut().unwrap().remove("tree");
    let (recorder, viewer) = viewer_recorder(&[("html-1", "<p>Weekly</p>"), ("html-2", "<p>Later</p>")]);
    let messages = json!([
        // A user message never projects visuals, whatever it carries.
        {"id": "user-1", "role": "user", "content": "Draw it", "createdAt": 500, "uiVisuals": [titled("From the user")]},
        // An earlier reply whose copy of the visual is damaged is passed over.
        visuals_message(json!({
            "id": "assistant-damaged", "htmlArtifacts": [{"mediaId": "html-2"}], "uiVisuals": [damaged],
        })),
        {"id": "assistant-plain", "role": "assistant", "content": "Thinking.", "createdAt": 1500},
        visuals_message(json!({
            "id": "assistant-later",
            "htmlArtifacts": [
                {"mediaId": "html-1", "title": "Weekly total"}, {"mediaId": "html-2", "title": "Later total"},
            ],
            "uiVisuals": [titled("Later plan")],
        })),
    ]);
    let app = rewire(seeded(messages, None), |s| s.with_visual_viewer(viewer));

    assert_eq!(
        app.service.visual_document(&app.chat_id, "ui-1", light()).await.unwrap(),
        "<!DOCTYPE html><title>Later plan</title>"
    );
    assert_eq!(
        app.service.visual_document(&app.chat_id, "html-2", light()).await.unwrap(),
        "<!DOCTYPE html><title>Later total</title>"
    );
    assert_eq!(*recorder.html_reads.lock().unwrap(), [(app.chat_id.clone(), "html-2".to_owned())]);
}

/// ts: visual documents only open the visuals a message's capped projection lists
#[tokio::test]
async fn visual_documents_only_open_the_visuals_a_messages_capped_projection_lists() {
    let artifacts: Vec<Value> =
        (1..=41).map(|index| json!({"mediaId": format!("html-{index}"), "title": format!("Chart {index}")})).collect();
    let ids: Vec<String> = (1..=41).map(|index| format!("html-{index}")).collect();
    let html: Vec<(&str, &str)> = ids.iter().map(|id| (id.as_str(), "<p>x</p>")).collect();
    let (_, viewer) = viewer_recorder(&html);
    let message = visuals_message(json!({
        "htmlArtifacts": artifacts, "htmlArtifactPlacements": [], "uiVisuals": [], "visualSnapshots": [],
    }));
    let app = rewire(seeded(json!([message]), None), |s| s.with_visual_viewer(viewer));
    assert_eq!(
        app.service.visual_document(&app.chat_id, "html-40", light()).await.unwrap(),
        "<!DOCTYPE html><title>Chart 40</title>"
    );
    has_code(
        app.service.visual_document(&app.chat_id, "html-41", light()).await.unwrap_err(),
        ErrorCode::NotFound,
        404,
    );
}

/// ts: visual documents refuse visuals the chat does not project and hosts without a viewer
#[tokio::test]
async fn visual_documents_refuse_visuals_the_chat_does_not_project_and_hosts_without_a_viewer() {
    let messages = || json!([visuals_message(json!({}))]);
    let (recorder, viewer) = viewer_recorder(&[]);
    let app = rewire(seeded(messages(), None), |s| s.with_visual_viewer(viewer));
    let snapshot = format!("visual-snapshot_{}", "a".repeat(64));
    for (visual_id, code, status) in [
        // The snapshot attachment and a user-supplied id are not visuals.
        (snapshot.as_str(), ErrorCode::NotFound, 404),
        ("missing", ErrorCode::NotFound, 404),
        ("../etc", ErrorCode::InvalidRequest, 400),
        // The HTML is gone from the artifact store.
        ("html-1", ErrorCode::NotFound, 404),
    ] {
        has_code(app.service.visual_document(&app.chat_id, visual_id, light()).await.unwrap_err(), code, status);
    }
    assert_eq!(recorder.rendered.lock().unwrap().len(), 0);

    let failing = rewire(seeded(messages(), None), |s| {
        s.with_visual_viewer(ChatVisualViewer {
            html_for: Arc::new(|_, _| Box::pin(async { Ok(Some("<p>x</p>".to_owned())) })),
            render: Arc::new(|_, _| {
                Box::pin(async { Err(HostError::msg("This visual is too large to open on a phone.")) })
            }),
        })
    });
    has_code(
        failing.service.visual_document(&failing.chat_id, "html-1", light()).await.unwrap_err(),
        ErrorCode::NotFound,
        404,
    );

    let without = seeded(messages(), None);
    assert!(!without.service.supports_visual_viewer());
    has_code(
        without.service.visual_document(&without.chat_id, "html-1", light()).await.unwrap_err(),
        ErrorCode::NotFound,
        404,
    );
}

/// `recordingMessage(id)`'s timeline.
fn recording_timeline(recording_id: &str) -> Value {
    json!({
        "version": 3,
        "generationId": "stream-recording",
        "status": "completed",
        "startedAt": 1000,
        "finishedAt": 2000,
        "steps": [{
            "id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "browser_recording_stop",
            "label": "Stop browser recording", "status": "completed", "startedAt": 1000, "updatedAt": 1500,
            "finishedAt": 1500, "contentOffset": 0,
            "recording": {"id": recording_id, "mimeType": "video/mp4", "durationMs": 4000, "sizeBytes": 32},
        }],
    })
}

fn recording_messages(recording_id: &str) -> Value {
    json!([{
        "id": "assistant-recording",
        "role": "assistant",
        "content": "Here is the checkout flow.",
        "createdAt": 2000,
        "timeline": recording_timeline(recording_id),
    }])
}

fn video() -> (String, Vec<u8>) {
    ("video/mp4".to_owned(), b"video bytes".to_vec())
}

/// ts: a chat's browser recordings are read only by the id its own timeline names
#[tokio::test]
async fn a_chats_browser_recordings_are_read_only_by_the_id_its_own_timeline_names() {
    let other = "recording-11111111-2222-4333-8444-555555555555";
    let reads: Arc<Mutex<Vec<String>>> = Arc::default();
    let recorded = reads.clone();
    let app = rewire(seeded(recording_messages(NAMED), None), |s| {
        s.with_browser_recordings(ChatBrowserRecordings {
            read: Arc::new(move |id| {
                let found = (id == NAMED || id == other).then(video);
                recorded.lock().unwrap().push(id);
                Box::pin(async move { Ok(found) })
            }),
            named_by_live_run: None,
        })
    });
    assert!(app.service.supports_browser_recordings());
    assert_eq!(app.service.browser_recording(&app.chat_id, NAMED).await.unwrap(), video());
    // Another chat's recording, though it is on the Mac, is not this chat's to read.
    has_code(app.service.browser_recording(&app.chat_id, other).await.unwrap_err(), ErrorCode::NotFound, 404);
    has_code(
        app.service.browser_recording(&app.chat_id, "../secret").await.unwrap_err(),
        ErrorCode::InvalidRequest,
        400,
    );
    assert_eq!(*reads.lock().unwrap(), [NAMED]);

    let gone = rewire(seeded(recording_messages(NAMED), None), |s| {
        s.with_browser_recordings(ChatBrowserRecordings {
            read: Arc::new(|_| Box::pin(async { Ok(None) })),
            named_by_live_run: None,
        })
    });
    has_code(gone.service.browser_recording(&gone.chat_id, NAMED).await.unwrap_err(), ErrorCode::NotFound, 404);
    let without = seeded(recording_messages(NAMED), None);
    assert!(!without.service.supports_browser_recordings());
    has_code(without.service.browser_recording(&without.chat_id, NAMED).await.unwrap_err(), ErrorCode::NotFound, 404);
}

/// ts: a recording a still-running turn has shown can be played before the reply is saved
#[tokio::test]
async fn a_recording_a_still_running_turn_has_shown_can_be_played_before_the_reply_is_saved() {
    let runs = Arc::new(HostRunRegistry::new(HostRunOptions::new(Arc::new(|| 1_000.0))));
    // The turn stopped the recording and keeps working: only its user prompt is saved so far.
    let live = runs.clone();
    let app = rewire(seeded(json!([]), None), |s| {
        s.with_browser_recordings(ChatBrowserRecordings {
            read: Arc::new(|id| Box::pin(async move { Ok((id == NAMED).then(video)) })),
            named_by_live_run: Some(Arc::new(move |chat_id, id| live.chat_run_names_recording(chat_id, id))),
        })
    });
    runs.begin("stream-recording", &app.chat_id, HostRunOrigin::Remote);
    runs.begin("stream-other", "chat-2", HostRunOrigin::Renderer);
    let running = |generation_id: &str| {
        let mut timeline = recording_timeline(NAMED);
        merge(&mut timeline, &json!({"status": "running", "generationId": generation_id}));
        timeline.as_object_mut().unwrap().remove("finishedAt");
        timeline
    };
    has_code(app.service.browser_recording(&app.chat_id, NAMED).await.unwrap_err(), ErrorCode::NotFound, 404);
    runs.publish(
        "stream-other",
        "chat:timeline",
        &json!({"streamId": "stream-other", "timeline": running("stream-other")}),
    );
    // Another chat's run names it.
    has_code(app.service.browser_recording(&app.chat_id, NAMED).await.unwrap_err(), ErrorCode::NotFound, 404);
    runs.publish(
        "stream-recording",
        "chat:timeline",
        &json!({"streamId": "stream-recording", "timeline": running("stream-recording")}),
    );
    assert_eq!(app.service.browser_recording(&app.chat_id, NAMED).await.unwrap(), video());
}

/// ts: once Bots run in their durable session, a workspace-chat turn to a Bot is refused with an update hint
#[tokio::test]
async fn once_bots_run_in_their_durable_session_a_workspace_chat_turn_to_a_bot_is_refused_with_an_update_hint() {
    let durable = Arc::new(AtomicBool::new(true));
    let live = durable.clone();
    let app = wired(bot_chat(), |service| {
        service.with_bots(ChatBots {
            durable_sessions: Some(Arc::new(move || live.load(Ordering::SeqCst))),
            ..allowed_bots()
        })
    });
    let hello = json!({"text": "Hello"});
    let refused = app.service.start_turn("device-1", &app.chat_id, "legacy-bot-turn-0001", &hello).await.unwrap_err();
    assert!(refused.as_service_error().message.contains("Update Aiden"), "{refused:?}");
    has_code(refused, ErrorCode::InvalidRequest, 400);
    assert_eq!(appends(&app), 0);
    assert_eq!(starts(&app), 0);

    // Ordinary chats are untouched, and a host without durable sessions still runs Bot turns.
    let ordinary = wired(FixtureOptions::default(), |service| {
        service.with_bots(ChatBots { durable_sessions: Some(Arc::new(|| true)), ..ChatBots::default() })
    });
    ordinary.service.start_turn("device-1", &ordinary.chat_id, "ordinary-turn-0001", &hello).await.unwrap();
    assert_eq!(appends(&ordinary), 1);
    assert!(ordinary.turns.bot_audiences.lock().unwrap().is_empty());
    durable.store(false, Ordering::SeqCst);
    app.service.start_turn("device-1", &app.chat_id, "legacy-bot-turn-0002", &hello).await.unwrap();
    assert_eq!(appends(&app), 1);
    // A Bot chat's turn runs under its Bot audience, never as an ordinary chat's.
    assert_eq!(*app.turns.bot_audiences.lock().unwrap(), ["device-1"]);
}

/// ts: remote Bot turn rejects a provider-model override before durable append
#[tokio::test]
async fn remote_bot_turn_rejects_a_provider_model_override_before_durable_append() {
    let app = wired(bot_chat(), |service| service.with_bots(allowed_bots()));
    let refused = app
        .service
        .start_turn(
            "device-1",
            &app.chat_id,
            "bot-model-override-0001",
            &json!({"text": "must not persist", "providerId": "provider-2", "modelId": "model-2"}),
        )
        .await;
    has_code(refused.unwrap_err(), ErrorCode::InvalidRequest, 400);
    assert_eq!(appends(&app), 0);
    let current = ChatBackend::get(app.store.as_ref(), &app.chat_id).unwrap().unwrap();
    assert_eq!(current.get("providerId").and_then(Value::as_str), Some("provider-1"));
    assert_eq!(current.get("model").and_then(Value::as_str), Some("model-1"));
}

fn one_upload(fill: char) -> AttachmentStore {
    AttachmentStore::new(AttachmentStoreOptions {
        now: Some(Arc::new(|| 10_000)),
        random_id: Some(Arc::new(move || format!("att_{}", fill.to_string().repeat(43)))),
        ..AttachmentStoreOptions::default()
    })
}

fn upload_png(app: &Fixture, name: &str) -> String {
    let image = app
        .service
        .upload_attachment(
            "device-1",
            &app.chat_id,
            &json!({"name": name, "mimeType": "image/png", "kind": "image", "data": ONE_PIXEL_PNG}),
        )
        .unwrap();
    text(&image, "id").to_owned()
}

/// ts: remote Bot turn preflights protected runtime authority before reserving or consuming
#[tokio::test]
async fn remote_bot_turn_preflights_protected_runtime_authority_before_reserving_or_consuming() {
    let protected_pair_matches = Arc::new(AtomicBool::new(false));
    let seen: Arc<Mutex<Vec<BotTurnAuthorityRequest>>> = Arc::default();
    let (matches, requests) = (protected_pair_matches.clone(), seen.clone());
    let app = wired(FixtureOptions { attachments: Some(one_upload('A')), ..bot_chat() }, |service| {
        service.with_bots(ChatBots {
            turn_preflight: Some(Arc::new(move |request| {
                requests.lock().unwrap().push(request);
                let allowed = matches.load(Ordering::SeqCst);
                Box::pin(async move {
                    if allowed { Ok(false) } else { Err(HostError::msg("protected Bot policy uses another model")) }
                })
            })),
            ..allowed_bots()
        })
    });
    let image = upload_png(&app, "still-available.png");
    let before = app.streams.snapshot();

    let refused = app
        .service
        .start_turn(
            "device-1",
            &app.chat_id,
            "bot-policy-mismatch-0001",
            &json!({"text": "must not persist", "attachmentIds": [image.as_str()]}),
        )
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("protected Bot policy uses another model"), "{refused:?}");
    assert_eq!(appends(&app), 0);
    assert_eq!(app.streams.snapshot(), before);
    assert_eq!(starts(&app), 0);

    // The same one-shot attachment can be used after authority is restored, proving the denied
    // preflight did not consume it.
    protected_pair_matches.store(true, Ordering::SeqCst);
    let accepted = app
        .service
        .start_turn(
            "device-1",
            &app.chat_id,
            "bot-policy-restored-0001",
            &json!({"text": "now allowed", "attachmentIds": [image.as_str()]}),
        )
        .await
        .unwrap();
    assert_eq!(text(&accepted, "status"), "accepted");
    assert_eq!(appends(&app), 1);
    assert_eq!(starts(&app), 1);
    let expected = BotTurnAuthorityRequest {
        audience_id: "device-1".to_owned(),
        bot_id: "bot-1".to_owned(),
        chat_id: app.chat_id.clone(),
        provider_id: "provider-1".to_owned(),
        model: "model-1".to_owned(),
    };
    assert_eq!(*seen.lock().unwrap(), [expected.clone(), expected]);
}

#[allow(clippy::type_complexity, reason = "the `ChatBots::paused` closure")]
fn paused_by(
    pauses: &Arc<BotPauseStore>,
) -> Option<Arc<dyn Fn(String) -> aiden_remote_host::util::BoxFut<'static, HostResult<bool>> + Send + Sync>> {
    let pauses = pauses.clone();
    Some(Arc::new(move |bot_id| {
        let paused = pauses.get(&bot_id).map(|record| record.is_some()).map_err(|e| HostError::msg(e.to_string()));
        Box::pin(async move { paused })
    }))
}

/// ts: a paused Bot's chat refuses a phone turn before anything is written, and the same request runs once it is resumed
#[tokio::test]
async fn a_paused_bots_chat_refuses_a_phone_turn_and_the_same_request_runs_once_it_is_resumed() {
    let root = tempfile::tempdir().unwrap();
    let pauses = Arc::new(BotPauseStore::at(root.path()));
    let preflights = Arc::new(AtomicUsize::new(0));
    let counted = preflights.clone();
    let app = wired(bot_chat(), |service| {
        service.with_bots(ChatBots {
            turn_preflight: Some(Arc::new(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(false) })
            })),
            paused: paused_by(&pauses),
            ..allowed_bots()
        })
    });
    pauses.pause("bot-1", BotPauseOrigin::Mac).unwrap();
    let before = app.streams.snapshot();

    let turn = json!({"text": "are you there?"});
    let refused = app.service.start_turn("device-1", &app.chat_id, "paused-bot-turn-0001", &turn).await;
    has_code(refused.unwrap_err(), ErrorCode::OperationStale, 409);
    assert_eq!(appends(&app), 0);
    assert_eq!(app.streams.snapshot(), before);
    assert_eq!(starts(&app), 0, "a paused Bot makes no provider request");

    // Nothing ran, so the refusal is not replayed: the same key runs after Resume.
    pauses.unpause("bot-1").unwrap();
    let accepted = app.service.start_turn("device-1", &app.chat_id, "paused-bot-turn-0001", &turn).await.unwrap();
    assert_eq!(text(&accepted, "status"), "accepted");
    assert_eq!(starts(&app), 1);
    assert_eq!(preflights.load(Ordering::SeqCst), 1, "the refused turn never reached the Bot's authority");
}

struct NoSpendingFile;

impl aiden_limits::spending_service::SpendingPersistence for NoSpendingFile {
    fn load(&self) -> Result<Option<Value>, String> {
        Ok(None)
    }
    fn save(&self, _document: &aiden_limits::spending_core::SpendingDocument) -> Result<(), String> {
        Ok(())
    }
}

/// ts: a chat over its spending limit refuses a phone turn with the limit's line, and the same request runs once more is allowed
#[tokio::test]
async fn a_chat_over_its_spending_limit_refuses_a_phone_turn_and_the_same_request_runs_once_more_is_allowed() {
    use aiden_limits::spending_core::{ScopeKind, SpendingOwner};
    use aiden_limits::spending_service::{SpendingService, SpendingServiceDependencies};
    let spending = Arc::new(SpendingService::new(SpendingServiceDependencies {
        persistence: Arc::new(NoSpendingFile),
        settings: Arc::new(|| Ok(Some(json!({"chatUsd": 2})))),
        broadcast: Arc::new(|_| Ok(())),
        clock: Arc::new(aiden_core::FakeClock::new(5_000)),
        zone: Arc::new(aiden_limits::zone::UTC),
        on_error: None,
    }));
    let limits = spending.clone();
    let app = wired(FixtureOptions::default(), |service| {
        service.with_spending_refusal(Arc::new(move |chat_id, _bot_id| {
            let refusal =
                limits.refusal(&SpendingOwner::chat(&chat_id), None).map_err(|e| HostError::msg(e.to_string()));
            Box::pin(async move { refusal })
        }))
    });
    spending.record(&SpendingOwner::chat(&app.chat_id), 2.5).unwrap();

    let turn = json!({"text": "one more thing"});
    let refused = app.service.start_turn("device-1", &app.chat_id, "over-the-limit-turn-0001", &turn).await;
    let refused = refused.unwrap_err();
    assert_eq!(
        refused.as_service_error().message,
        "This chat reached its $2.00 spending limit. Allow more to keep going."
    );
    has_code(refused, ErrorCode::OperationStale, 409);
    assert_eq!(appends(&app), 0);
    assert_eq!(starts(&app), 0, "no provider request");

    spending.allow_more(ScopeKind::Chat, &app.chat_id).unwrap();
    let accepted = app.service.start_turn("device-1", &app.chat_id, "over-the-limit-turn-0001", &turn).await.unwrap();
    assert_eq!(text(&accepted, "status"), "accepted");
    assert_eq!(starts(&app), 1);
}

/// ts: a pause that lands while a phone turn is being admitted refuses it before anything is written
#[tokio::test]
async fn a_pause_that_lands_while_a_phone_turn_is_being_admitted_refuses_it_before_anything_is_written() {
    let root = tempfile::tempdir().unwrap();
    let pauses = Arc::new(BotPauseStore::at(root.path()));
    let pause_during_preflight = Arc::new(AtomicBool::new(true));
    let (store, pausing) = (pauses.clone(), pause_during_preflight.clone());
    let app = wired(bot_chat(), |service| {
        service.with_bots(ChatBots {
            // The person pauses the Bot after the route's first check, while the turn is admitted.
            turn_preflight: Some(Arc::new(move |_| {
                if pausing.load(Ordering::SeqCst) {
                    store.pause("bot-1", BotPauseOrigin::Mac).unwrap();
                }
                Box::pin(async { Ok(false) })
            })),
            paused: paused_by(&pauses),
            ..allowed_bots()
        })
    });

    let turn = json!({"text": "are you there?"});
    let refused = app.service.start_turn("device-1", &app.chat_id, "paused-mid-admission-0001", &turn).await;
    has_code(refused.unwrap_err(), ErrorCode::OperationStale, 409);
    assert_eq!(appends(&app), 0);
    assert_eq!(starts(&app), 0, "a paused Bot makes no provider request");

    // Nothing ran, so the same key runs once the Bot is resumed.
    pause_during_preflight.store(false, Ordering::SeqCst);
    pauses.unpause("bot-1").unwrap();
    let accepted = app.service.start_turn("device-1", &app.chat_id, "paused-mid-admission-0001", &turn).await.unwrap();
    assert_eq!(text(&accepted, "status"), "accepted");
    assert_eq!(appends(&app), 1);
    assert_eq!(starts(&app), 1);
}

/// `modelSupportsImages: () => false`.
struct TextOnlyCatalog;

impl ModelsPort for TextOnlyCatalog {
    fn list(&self) -> HostResult<Value> {
        Ok(json!({
            "providers": [{"id": "provider-1", "models": [{"id": "model-1", "supportsImages": false}]}],
            "defaults": {"providerId": "provider-1", "modelId": "model-1"},
        }))
    }
}

/// ts: remote turns reject images for text-only models without consuming the attachment
#[tokio::test]
async fn remote_turns_reject_images_for_text_only_models_without_consuming_the_attachment() {
    let companion = Arc::new(AtomicBool::new(false));
    let supports = companion.clone();
    let options =
        FixtureOptions { attachments: Some(one_upload('V')), models: Some(Arc::new(TextOnlyCatalog)), ..bot_chat() };
    let app = wired(options, |service| {
        service.with_bots(ChatBots {
            turn_preflight: Some(Arc::new(move |_| {
                let images = supports.load(Ordering::SeqCst);
                Box::pin(async move { Ok(images) })
            })),
            ..allowed_bots()
        })
    });
    let image = upload_png(&app, "visible.png");
    let before = app.streams.snapshot();
    let turn = json!({"text": "Can you see this?", "attachmentIds": [image.as_str()]});

    let refused = app.service.start_turn("device-1", &app.chat_id, "text-only-image-0001", &turn).await.unwrap_err();
    assert!(refused.as_service_error().message.contains("Edit Bot"), "{refused:?}");
    has_code(refused, ErrorCode::InvalidRequest, 400);
    assert_eq!(appends(&app), 0);
    assert_eq!(app.streams.snapshot(), before);
    assert_eq!(starts(&app), 0);

    // The companion route reads the picture; the primary model stays text-only.
    companion.store(true, Ordering::SeqCst);
    let accepted = app.service.start_turn("device-1", &app.chat_id, "vision-image-0001", &turn).await.unwrap();
    assert_eq!(text(&accepted, "status"), "accepted");
    assert_eq!(appends(&app), 1);
}

/// ts: a chat a Bot's conversation starts records the Bot, and a lead chat's records the chat
#[tokio::test]
async fn a_chat_a_bots_conversation_starts_records_the_bot_and_a_lead_chats_records_the_chat() {
    let created: Arc<Mutex<Vec<ChatCreateOptions>>> = Arc::default();
    let recorded = created.clone();
    let options = FixtureOptions {
        workspace_id: Some("workspace-9".to_owned()),
        backend: Some(Box::new(move |inner| {
            Arc::new(Seeded { inner, messages: Value::Null, image: None, created: recorded })
        })),
        ..FixtureOptions::default()
    };
    let app = wired(options, |service| {
        service.with_bots(ChatBots {
            bot_of_chat: Some(Arc::new(|chat_id| {
                Box::pin(async move { Ok((chat_id == "bot-chat-1").then(|| "bot-cos".to_owned())) })
            })),
            ..ChatBots::default()
        })
    });
    for (device_id, key) in [
        ("chat:bot-chat-1", "agent-chat:bot-chat-1:k:0"),
        ("chat:lead-1", "agent-chat:lead-1:k:0000"),
        ("device-1", "chat-create-key-phone9"),
    ] {
        app.service.create(device_id, key, &json!({"workspaceId": "workspace-1"})).await.unwrap();
    }
    let created = created.lock().unwrap();
    let [by_bot, by_chat, by_phone] = created.as_slice() else { panic!("{created:?}") };
    let by_bot = by_bot.started_by.as_ref().unwrap();
    assert_eq!((text(by_bot, "kind"), text(by_bot, "botId"), text(by_bot, "chatId")), ("bot", "bot-cos", "bot-chat-1"));
    let by_chat = by_chat.started_by.as_ref().unwrap();
    assert_eq!((text(by_chat, "kind"), text(by_chat, "chatId")), ("chat", "lead-1"));
    assert!(by_phone.started_by.is_none());
}

/// ts: a phone's message to a Bot counts as a Bot message, outside any workspace
#[tokio::test]
async fn a_phones_message_to_a_bot_counts_as_a_bot_message_outside_any_workspace() {
    let sent: Arc<Mutex<Vec<SentMessageFacts>>> = Arc::default();
    let recorded = sent.clone();
    let options = FixtureOptions {
        workspace_id: Some("workspace-9".to_owned()),
        analytics: Some(ChatAnalytics {
            is_folder_workspace: Some(Arc::new(|_| Box::pin(async { true }))),
            sink: Some(Arc::new(move |facts| recorded.lock().unwrap().push(facts))),
            ..ChatAnalytics::default()
        }),
        ..bot_chat()
    };
    let app = wired(options, |service| service.with_bots(allowed_bots()));
    app.service.start_turn("device-1", &app.chat_id, "counted-turn-00000005", &json!({"text": "hello"})).await.unwrap();
    let counted: Vec<(MessageOrigin, bool)> =
        sent.lock().unwrap().iter().map(|facts| (facts.origin, facts.in_workspace)).collect();
    assert_eq!(counted, [(MessageOrigin::Bot, false)]);
}
