//! port-of: main/services/aiden-remote-chat-progress-authorize.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_json::{Object, Value};
use aiden_remote_host::HostError;
use aiden_remote_host::chat_progress_authorize::{
    ChatProgressAuthorizePorts, ChatProgressAuthorizer, ProgressAuthorizeDevice, ProgressChatMeta,
};
use aiden_remote_host::progress_events::ChatProgressEvents;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::{Capability, ErrorCode};

fn meta() -> ProgressChatMeta {
    ProgressChatMeta {
        id: "chat-1".to_owned(),
        workspace_id: Some("workspace-1".to_owned()),
        updated_at: 2.0,
        ..ProgressChatMeta::default()
    }
}

fn chat() -> Value {
    let mut timeline = Object::new();
    timeline.insert("version", 3.into());
    timeline.insert("generationId", "stream_latest".into());
    timeline.insert("status", "completed".into());
    timeline.insert("startedAt", 1.into());
    timeline.insert("finishedAt", 2.into());
    timeline.insert("steps", Value::Array(Vec::new()));
    let mut message = Object::new();
    message.insert("id", "m1".into());
    message.insert("role", "assistant".into());
    message.insert("content", "Done".into());
    message.insert("createdAt", 2.into());
    message.insert("timeline", Value::Object(timeline));
    let mut record = Object::new();
    record.insert("id", "chat-1".into());
    record.insert("title", "Chat".into());
    record.insert("workspaceId", "workspace-1".into());
    record.insert("createdAt", 1.into());
    record.insert("updatedAt", 2.into());
    record.insert("messages", Value::Array(vec![Value::Object(message)]));
    Value::Object(record)
}

fn not_found(error: &HostError) -> bool {
    matches!(error, HostError::Service(service) if service.code == ErrorCode::NotFound && service.status == 404)
}

fn message(error: &HostError) -> String {
    match error {
        HostError::Service(service) => service.message.clone(),
        HostError::Message(text) => text.clone(),
    }
}

fn caps(names: &[&str]) -> Vec<Capability> {
    names.iter().filter_map(|name| Capability::parse(name)).collect()
}

#[derive(Clone, Default)]
struct DeviceOverride {
    set: bool,
    device: ProgressAuthorizeDevice,
}

struct Fixture {
    authorizer: ChatProgressAuthorizer,
    held: Arc<AtomicI64>,
    reads: Arc<AtomicI64>,
}

struct Options {
    device: DeviceOverride,
    metadata: Option<Vec<ProgressChatMeta>>,
    read_chat: Option<Arc<dyn Fn() + Send + Sync>>,
    authorize_bot: Option<bool>,
    events: Option<Arc<ChatProgressEvents>>,
    reads: Arc<AtomicI64>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            device: DeviceOverride::default(),
            metadata: None,
            read_chat: None,
            authorize_bot: None,
            events: None,
            reads: Arc::new(AtomicI64::new(0)),
        }
    }
}

fn fixture(options: Options) -> Fixture {
    let events = options.events.clone().unwrap_or_else(|| Arc::new(ChatProgressEvents::new()));
    let held = Arc::new(AtomicI64::new(0));
    let reads = Arc::clone(&options.reads);
    let device = if options.device.set {
        options.device.device
    } else {
        ProgressAuthorizeDevice {
            id: "device-1".to_owned(),
            capabilities: caps(&["chat:read", "tasks:read", "agents:read"]),
            accepts_progress_capabilities: true,
            ..ProgressAuthorizeDevice::default()
        }
    };
    let metadata = options.metadata.clone().unwrap_or_else(|| vec![meta()]);
    let read_chat = options.read_chat.clone();
    let authorize_bot = options.authorize_bot.unwrap_or(true);
    let counter = Arc::clone(&held);
    let ports = ChatProgressAuthorizePorts {
        acquire_device_authorization: Arc::new(move |_device_id| {
            counter.fetch_add(1, Ordering::SeqCst);
            let release = Arc::clone(&counter);
            Ok(Box::new(move || {
                release.fetch_sub(1, Ordering::SeqCst);
            }) as Box<dyn FnOnce() + Send>)
        }),
        device: {
            let device = device.clone();
            Arc::new(move |_device_id: &str| {
                let device = device.clone();
                Box::pin(async move { Ok(Some(device)) }) as BoxFut<'static, aiden_remote_host::HostResult<_>>
            })
        },
        chat_metadata: {
            let metadata = metadata.clone();
            Arc::new(move || {
                let metadata = metadata.clone();
                Box::pin(async move { Ok(metadata) }) as BoxFut<'static, aiden_remote_host::HostResult<_>>
            })
        },
        read_chat: Arc::new(move |chat_id: String| {
            let reads = Arc::clone(&options.reads);
            let read_chat = read_chat.clone();
            Box::pin(async move {
                reads.fetch_add(1, Ordering::SeqCst);
                if let Some(override_read) = read_chat {
                    override_read();
                }
                if chat_id == "chat-1" { Ok(Some(chat())) } else { Ok(None) }
            }) as BoxFut<'static, aiden_remote_host::HostResult<_>>
        }),
        authorize_retained_bot_chat: Arc::new(move |_device_id, _chat_id, _bot_id| {
            Box::pin(async move { Ok(authorize_bot) }) as BoxFut<'static, aiden_remote_host::HostResult<_>>
        }),
        events,
    };
    Fixture { authorizer: ChatProgressAuthorizer::new(ports), held, reads }
}

fn device(capabilities: &[&str], accepts: bool, revoked_at: Option<f64>) -> DeviceOverride {
    DeviceOverride {
        set: true,
        device: ProgressAuthorizeDevice {
            id: "device-1".to_owned(),
            revoked_at,
            capabilities: caps(capabilities),
            accepts_progress_capabilities: accepts,
        },
    }
}

fn refused(error: &HostError) -> bool {
    let text = message(error);
    text.contains("Progress access is unavailable") || text.contains("unavailable")
}

/// ts: unknown and revoked devices are refused before any chat read
#[tokio::test]
async fn unknown_and_revoked_devices_are_refused_before_any_chat_read() {
    let missing_ports = ChatProgressAuthorizePorts {
        acquire_device_authorization: Arc::new(|_| Ok(Box::new(|| {}))),
        device: Arc::new(|_| Box::pin(async { Ok(None) }) as BoxFut<'static, _>),
        chat_metadata: Arc::new(|| Box::pin(async { Ok(vec![meta()]) }) as BoxFut<'static, _>),
        read_chat: Arc::new(|_| Box::pin(async { Ok(Some(chat())) }) as BoxFut<'static, _>),
        authorize_retained_bot_chat: Arc::new(|_, _, _| Box::pin(async { Ok(true) }) as BoxFut<'static, _>),
        events: Arc::new(ChatProgressEvents::new()),
    };
    let missing = ChatProgressAuthorizer::new(missing_ports);
    let error = missing.authorize("ghost", "chat-1", Capability::TasksRead).await.unwrap_err();
    assert!(message(&error).contains("no longer paired"), "{error:?}");

    let revoked =
        fixture(Options { device: device(&["chat:read", "tasks:read"], true, Some(5.0)), ..Options::default() });
    let error = revoked.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap_err();
    assert!(message(&error).contains("no longer paired"), "{error:?}");
    assert_eq!(revoked.reads.load(Ordering::SeqCst), 0);
}

/// ts: progress reads require negotiated chat plus the requested grant
#[tokio::test]
async fn progress_reads_require_negotiated_chat_plus_the_requested_grant() {
    let not_negotiated =
        fixture(Options { device: device(&["chat:read", "tasks:read"], false, None), ..Options::default() });
    assert!(not_negotiated.authorizer.authorize("d", "chat-1", Capability::TasksRead).await.is_err());

    let no_chat_read = fixture(Options { device: device(&["tasks:read"], true, None), ..Options::default() });
    assert!(refused(&no_chat_read.authorizer.authorize("d", "chat-1", Capability::TasksRead).await.unwrap_err()));

    let wrong_grant =
        fixture(Options { device: device(&["chat:read", "tasks:read"], true, None), ..Options::default() });
    assert!(refused(&wrong_grant.authorizer.authorize("d", "chat-1", Capability::AgentsRead).await.unwrap_err()));
}

/// ts: missing chats and the Assistant workspace report not found
#[tokio::test]
async fn missing_chats_and_the_assistant_workspace_report_not_found() {
    let missing = fixture(Options { metadata: Some(Vec::new()), ..Options::default() });
    let error = missing.authorizer.authorize("device-1", "chat-9", Capability::TasksRead).await.unwrap_err();
    assert!(refused(&error), "{error:?}");

    let assistant = fixture(Options {
        metadata: Some(vec![ProgressChatMeta { workspace_id: Some("assistant".to_owned()), ..meta() }]),
        ..Options::default()
    });
    let error = assistant.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap_err();
    assert!(refused(&error), "{error:?}");
}

/// ts: bot chats require bot read access plus retained authorization
#[tokio::test]
async fn bot_chats_require_bot_read_access_plus_retained_authorization() {
    let bot_meta = ProgressChatMeta { bot_id: Some("bot-1".to_owned()), ..meta() };
    let no_grant = fixture(Options {
        device: device(&["chat:read", "tasks:read"], true, None),
        metadata: Some(vec![bot_meta.clone()]),
        ..Options::default()
    });
    let error = no_grant.authorizer.authorize("d", "chat-1", Capability::TasksRead).await.unwrap_err();
    assert!(refused(&error), "{error:?}");

    let denied = fixture(Options {
        device: device(&["chat:read", "tasks:read", "bot:read"], true, None),
        metadata: Some(vec![bot_meta.clone()]),
        authorize_bot: Some(false),
        ..Options::default()
    });
    let error = denied.authorizer.authorize("d", "chat-1", Capability::TasksRead).await.unwrap_err();
    assert!(refused(&error), "{error:?}");

    let allowed = fixture(Options {
        device: device(&["chat:read", "tasks:read", "bot:read"], true, None),
        metadata: Some(vec![bot_meta]),
        ..Options::default()
    });
    let result = allowed.authorizer.authorize("d", "chat-1", Capability::TasksRead).await.unwrap();
    assert_eq!(result.id, "chat-1");
}

/// ts: the latest durable generation is cached per metadata revision and fenced
#[tokio::test]
async fn the_latest_durable_generation_is_cached_per_metadata_revision_and_fenced() {
    let first = fixture(Options::default());
    let authorized = first.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap();
    assert_eq!(authorized.latest_generation_id.as_deref(), Some("stream_latest"));

    // A mid-read generation begin discards the stale result instead of caching it.
    let events = Arc::new(ChatProgressEvents::new());
    let begun = Arc::new(AtomicI64::new(0));
    let racing = fixture(Options {
        events: Some(Arc::clone(&events)),
        read_chat: Some({
            let events = Arc::clone(&events);
            let begun = Arc::clone(&begun);
            Arc::new(move || {
                events.begin("chat-1", "stream_live");
                begun.fetch_add(1, Ordering::SeqCst);
            })
        }),
        ..Options::default()
    });
    let raced = racing.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap();
    assert_eq!(begun.load(Ordering::SeqCst), 1);
    // The begun generation wins over the idle-read result.
    assert_eq!(raced.latest_generation_id, None);

    let active = Arc::new(ChatProgressEvents::new());
    active.begin("chat-1", "stream_live");
    let active_read = fixture(Options { events: Some(Arc::clone(&active)), ..Options::default() });
    active_read.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap();
    assert_eq!(active_read.reads.load(Ordering::SeqCst), 0, "an active generation skips the transcript read");
}

/// ts: the authorization fence releases on success and failure
#[tokio::test]
async fn the_authorization_fence_releases_on_success_and_failure() {
    let ok = fixture(Options::default());
    ok.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap();
    assert_eq!(ok.held.load(Ordering::SeqCst), 0);

    let denied = fixture(Options { device: device(&[], true, None), ..Options::default() });
    assert!(denied.authorizer.authorize("d", "chat-1", Capability::TasksRead).await.is_err());
    assert_eq!(denied.held.load(Ordering::SeqCst), 0);
}

/// ts: feature-owned chats report not found to progress readers
#[tokio::test]
async fn feature_owned_chats_report_not_found_to_progress_readers() {
    let mut owner = Object::new();
    owner.insert("kind", "design-project".into());
    owner.insert("projectId", "project-1".into());
    let owned = fixture(Options {
        metadata: Some(vec![ProgressChatMeta { owner: Some(Value::Object(owner)), ..meta() }]),
        ..Options::default()
    });
    assert!(not_found(&owned.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap_err()));
    assert!(not_found(&owned.authorizer.authorize("device-1", "chat-1", Capability::AgentsRead).await.unwrap_err()));
    assert_eq!(owned.reads.load(Ordering::SeqCst), 0);
    assert_eq!(owned.held.load(Ordering::SeqCst), 0);
}

/// ts: Bot-tagged chats in the Assistant workspace still report not found
#[tokio::test]
async fn bot_tagged_chats_in_the_assistant_workspace_still_report_not_found() {
    let assistant_bot = fixture(Options {
        device: device(&["chat:read", "tasks:read", "agents:read", "bot:read"], true, None),
        metadata: Some(vec![ProgressChatMeta {
            workspace_id: Some("assistant".to_owned()),
            bot_id: Some("bot-1".to_owned()),
            ..meta()
        }]),
        ..Options::default()
    });
    assert!(not_found(
        &assistant_bot.authorizer.authorize("device-1", "chat-1", Capability::TasksRead).await.unwrap_err()
    ));
}

/// ts: agents:control-v1 re-authorization enforces chat:write, agents:read, agents:control-v1, live revocation, and non-Bot chats
#[tokio::test]
async fn agents_control_v1_re_authorization_enforces_chat_write_agents_read_agents_control_v1_live_revocation_and_non_bot_chats()
 {
    let full = ["chat:read", "chat:write", "agents:read", "agents:control-v1"];
    let allowed = fixture(Options { device: device(&full, true, None), ..Options::default() });
    let ok = allowed.authorizer.authorize("device-1", "chat-1", Capability::AgentsControlV1).await.unwrap();
    assert_eq!(ok.id, "chat-1");

    let no_write = fixture(Options {
        device: device(&["chat:read", "agents:read", "agents:control-v1"], true, None),
        ..Options::default()
    });
    let error = no_write.authorizer.authorize("device-1", "chat-1", Capability::AgentsControlV1).await.unwrap_err();
    assert!(message(&error).contains("Progress access is unavailable"), "{error:?}");

    let no_control = fixture(Options {
        device: device(&["chat:read", "chat:write", "agents:read"], true, None),
        ..Options::default()
    });
    let error = no_control.authorizer.authorize("device-1", "chat-1", Capability::AgentsControlV1).await.unwrap_err();
    assert!(message(&error).contains("Progress access is unavailable"), "{error:?}");

    let revoked = fixture(Options { device: device(&full, true, Some(99.0)), ..Options::default() });
    let error = revoked.authorizer.authorize("device-1", "chat-1", Capability::AgentsControlV1).await.unwrap_err();
    assert!(message(&error).contains("no longer paired"), "{error:?}");

    let mut bot_caps = full.to_vec();
    bot_caps.push("bot:read");
    let bot_chat = fixture(Options {
        device: device(&bot_caps, true, None),
        metadata: Some(vec![ProgressChatMeta { bot_id: Some("bot-1".to_owned()), ..meta() }]),
        ..Options::default()
    });
    assert!(not_found(
        &bot_chat.authorizer.authorize("device-1", "chat-1", Capability::AgentsControlV1).await.unwrap_err()
    ));
}

/// ts: agents:questions-v1 re-authorization enforces chat:write, agents:read, agents:questions-v1, live revocation, and non-Bot chats
#[tokio::test]
async fn agents_questions_v1_re_authorization_enforces_chat_write_agents_read_agents_questions_v1_live_revocation_and_non_bot_chats()
 {
    let full = ["chat:read", "chat:write", "agents:read", "agents:questions-v1"];
    let allowed = fixture(Options { device: device(&full, true, None), ..Options::default() });
    let ok = allowed.authorizer.authorize("device-1", "chat-1", Capability::AgentsQuestionsV1).await.unwrap();
    assert_eq!(ok.id, "chat-1");

    let no_write = fixture(Options {
        device: device(&["chat:read", "agents:read", "agents:questions-v1"], true, None),
        ..Options::default()
    });
    let error = no_write.authorizer.authorize("device-1", "chat-1", Capability::AgentsQuestionsV1).await.unwrap_err();
    assert!(message(&error).contains("Progress access is unavailable"), "{error:?}");

    let no_questions = fixture(Options {
        device: device(&["chat:read", "chat:write", "agents:read"], true, None),
        ..Options::default()
    });
    let error =
        no_questions.authorizer.authorize("device-1", "chat-1", Capability::AgentsQuestionsV1).await.unwrap_err();
    assert!(message(&error).contains("Progress access is unavailable"), "{error:?}");

    let revoked = fixture(Options { device: device(&full, true, Some(99.0)), ..Options::default() });
    let error = revoked.authorizer.authorize("device-1", "chat-1", Capability::AgentsQuestionsV1).await.unwrap_err();
    assert!(message(&error).contains("no longer paired"), "{error:?}");

    let mut bot_caps = full.to_vec();
    bot_caps.push("bot:read");
    let bot_chat = fixture(Options {
        device: device(&bot_caps, true, None),
        metadata: Some(vec![ProgressChatMeta { bot_id: Some("bot-1".to_owned()), ..meta() }]),
        ..Options::default()
    });
    assert!(not_found(
        &bot_chat.authorizer.authorize("device-1", "chat-1", Capability::AgentsQuestionsV1).await.unwrap_err()
    ));
}

/// ts: agents:workflow-resume-v1 re-authorization enforces chat:write, agents:read, agents:workflows-v1, agents:workflow-resume-v1, live revocation, and non-Bot chats
#[tokio::test]
async fn agents_workflow_resume_v1_re_authorization_enforces_chat_write_agents_read_agents_workflows_v1_agents_workflow_resume_v1_live_revocation_and_non_bot_chats()
 {
    let full = ["chat:read", "chat:write", "agents:read", "agents:workflows-v1", "agents:workflow-resume-v1"];
    let allowed = fixture(Options { device: device(&full, true, None), ..Options::default() });
    let ok = allowed.authorizer.authorize("device-1", "chat-1", Capability::AgentsWorkflowResumeV1).await.unwrap();
    assert_eq!(ok.id, "chat-1");

    let no_workflows = fixture(Options {
        device: device(&["chat:read", "chat:write", "agents:read", "agents:workflow-resume-v1"], true, None),
        ..Options::default()
    });
    let error =
        no_workflows.authorizer.authorize("device-1", "chat-1", Capability::AgentsWorkflowResumeV1).await.unwrap_err();
    assert!(message(&error).contains("Progress access is unavailable"), "{error:?}");

    let revoked = fixture(Options { device: device(&full, true, Some(99.0)), ..Options::default() });
    let error =
        revoked.authorizer.authorize("device-1", "chat-1", Capability::AgentsWorkflowResumeV1).await.unwrap_err();
    assert!(message(&error).contains("no longer paired"), "{error:?}");

    let mut bot_caps = full.to_vec();
    bot_caps.push("bot:read");
    let bot_chat = fixture(Options {
        device: device(&bot_caps, true, None),
        metadata: Some(vec![ProgressChatMeta { bot_id: Some("bot-1".to_owned()), ..meta() }]),
        ..Options::default()
    });
    assert!(not_found(
        &bot_chat.authorizer.authorize("device-1", "chat-1", Capability::AgentsWorkflowResumeV1).await.unwrap_err()
    ));
}
