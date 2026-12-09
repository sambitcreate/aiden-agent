//! port-of: main/services/aiden-remote-chats.test.ts
//!
//! The v0.3 halves of the phone's chat surface: context pressure (`chat-context-pressure-v1`,
//! revision 41), the new-worktree first message (`chat:new-worktree`, revision 53), the folder
//! refusal and Continue in a new chat (revision 64).

#![allow(clippy::unwrap_used, clippy::expect_used, reason = "test helpers fail loudly")]

use std::sync::{Arc, Mutex};

use aiden_json::{Object, Value, json};
use aiden_remote_host::HostError;
use aiden_remote_host::ports::ModelsPort;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::chats::{
    ContextPressureSource, NewWorktree, NewWorktrees, WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL, WorkspaceFolderRefusal,
    WorkspaceFolderRefusalPort,
};

use crate::chats_fixture::{Fixture, FixtureOptions, fixture};

type Log = Arc<Mutex<Vec<String>>>;

fn code_of(error: &HostError) -> Option<ErrorCode> {
    match error {
        HostError::Service(service) => Some(service.code),
        HostError::Message(_) => None,
    }
}

fn details_of(error: &HostError) -> Option<Value> {
    error.as_service_error().details.map(Value::Object)
}

/// `configuredModels`: the catalog a device may price a chat's context with.
struct ConfiguredCatalog;

impl ModelsPort for ConfiguredCatalog {
    fn list(&self) -> aiden_remote_host::HostResult<Value> {
        Ok(json!({
            "providers": [
                {"id": "provider-1", "models": [{"id": "model-1"}]},
                {"id": "custom:local", "models": [{"id": "org/model-large"}]},
            ],
            "defaults": {"providerId": "provider-1", "modelId": "model-1"},
        }))
    }
}

fn desktop_projection() -> Value {
    json!({
        "contextTokens": 9_000,
        "contextWindow": 128_000,
        "inputBudgetTokens": 100_000,
        "reservedTokens": 28_000,
        "percentOfWindow": 7.03,
        "percentOfUsableInput": 9,
        "shouldCompact": false,
        "messageTokens": 3_000,
        "staticTokens": 6_000,
        "providerUsageTokens": 8_500,
        "addedAfterUsageAnchorTokens": 500,
        "compressibleHistoryMessages": 2,
        "source": "provider-anchored",
        "computedAt": 1_787_166_120_000i64,
        "breakdown": {
            "categories": [{"id": "mcp-tools", "tokens": 6_000}],
            "deferred": [{"id": "mcp-tools", "tokens": 400, "count": 1, "servers": [{"name": "Acme internal tracker", "count": 1, "tokens": 400}]}],
        },
        "promptCache": {"ttlMs": 300_000, "lastRequestAt": 1_787_166_000_000i64},
    })
}

fn wire_projection() -> Value {
    json!({
        "contextTokens": 9_000,
        "contextWindow": 128_000,
        "inputBudgetTokens": 100_000,
        "reservedTokens": 28_000,
        "percentOfWindow": 7.03,
        "percentOfUsableInput": 9,
        "shouldCompact": false,
        "messageTokens": 3_000,
        "staticTokens": 6_000,
        "source": "provider-anchored",
        "computedAt": 1_787_166_120_000i64,
    })
}

/// ts: context pressure sends the host's own projection as counts, priced with a configured model
#[tokio::test]
async fn context_pressure_sends_the_hosts_own_projection_as_counts_priced_with_a_configured_model() {
    let projections: Log = Arc::default();
    let recorded = projections.clone();
    let app = fixture(FixtureOptions {
        models: Some(Arc::new(ConfiguredCatalog)),
        context_pressure: Some(ContextPressureSource {
            project: Arc::new(move |chat_id: &str, selection: Option<(String, String)>| {
                let entry = match &selection {
                    Some((provider, model)) => format!("{chat_id}:{provider}/{model}"),
                    None => format!("{chat_id}:chat-model"),
                };
                recorded.lock().unwrap().push(entry);
                let pressure = desktop_projection();
                Box::pin(async move { pressure.as_object().cloned() })
            }),
        }),
        ..FixtureOptions::default()
    });
    assert!(app.service.supports_context_pressure());

    let own = app.service.context_pressure(&app.chat_id, None).await.unwrap();
    assert_eq!(own, json!({"chatId": app.chat_id, "pressure": wire_projection()}));
    // Nothing about the host's tools, servers or cache reaches the device.
    let wire = aiden_json::to_string(&own);
    for forbidden in ["Acme", "breakdown", "promptCache", "compressible"] {
        assert!(!wire.contains(forbidden), "{forbidden}");
    }

    app.service.context_pressure(&app.chat_id, Some(("custom:local", "org/model-large"))).await.unwrap();
    let refused =
        app.service.context_pressure(&app.chat_id, Some(("custom:local", "retired-model"))).await.unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::InvalidRequest));
    assert_eq!(refused.as_service_error().status, 400);
    let missing = app.service.context_pressure("chat-missing", None).await.unwrap_err();
    assert_eq!(code_of(&missing), Some(ErrorCode::NotFound));
    assert_eq!(
        *projections.lock().unwrap(),
        vec![format!("{}:chat-model", app.chat_id), format!("{}:custom:local/org/model-large", app.chat_id),]
    );
}

/// ts: context pressure is null when the host cannot project, and Bot chats and unwired hosts have none
#[tokio::test]
async fn context_pressure_is_null_when_the_host_cannot_project_and_bot_chats_and_unwired_hosts_have_none() {
    let nothing = fixture(FixtureOptions {
        context_pressure: Some(ContextPressureSource {
            project: Arc::new(|_: &str, _: Option<(String, String)>| Box::pin(async { None })),
        }),
        ..FixtureOptions::default()
    });
    assert_eq!(
        nothing.service.context_pressure(&nothing.chat_id, None).await.unwrap(),
        json!({"chatId": nothing.chat_id, "pressure": null})
    );

    // A projection the allowlist cannot describe is dropped, as the desktop meter drops it.
    let broken = fixture(FixtureOptions {
        context_pressure: Some(ContextPressureSource {
            project: Arc::new(|_: &str, _: Option<(String, String)>| {
                Box::pin(async {
                    json!({"contextTokens": 1, "contextWindow": 0, "source": "estimated"}).as_object().cloned()
                })
            }),
        }),
        ..FixtureOptions::default()
    });
    assert_eq!(
        broken.service.context_pressure(&broken.chat_id, None).await.unwrap(),
        json!({"chatId": broken.chat_id, "pressure": null})
    );

    let bot_projections = Arc::new(Mutex::new(0));
    let counted = bot_projections.clone();
    let bot = fixture(FixtureOptions {
        bot_id: Some("bot-1".to_owned()),
        context_pressure: Some(ContextPressureSource {
            project: Arc::new(move |_: &str, _: Option<(String, String)>| {
                *counted.lock().unwrap() += 1;
                Box::pin(async { None })
            }),
        }),
        ..FixtureOptions::default()
    });
    let refused = bot.service.context_pressure(&bot.chat_id, None).await.unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::NotFound));
    assert_eq!(*bot_projections.lock().unwrap(), 0);

    let unwired = fixture(FixtureOptions::default());
    assert!(!unwired.service.supports_context_pressure());
    let refused = unwired.service.context_pressure(&unwired.chat_id, None).await.unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::NotFound));
}

/// The TS `newWorktrees` fake: made and discarded workspaces, keyed by the chat.
#[derive(Clone, Default)]
struct FakeWorktrees {
    made: Log,
    discarded: Log,
    failure: Arc<Mutex<Option<String>>>,
    /// `discard` answers an error, as a worktree with files Aiden did not provision does.
    discard_fails: Arc<std::sync::atomic::AtomicBool>,
    /// Runs inside `create`, before it answers (`create` may race another device's action).
    during_create: Arc<Mutex<Option<Box<dyn FnOnce() + Send>>>>,
    /// Held creates wait for this gate (`None`: answer at once).
    gate: Arc<Mutex<Option<tokio::sync::oneshot::Receiver<()>>>>,
    /// Signals that `create` began, so a test can race another action against it.
    started: Arc<Mutex<Option<tokio::sync::oneshot::Sender<()>>>>,
}

impl FakeWorktrees {
    fn port(&self) -> NewWorktrees {
        let made = self.made.clone();
        let discarded = self.discarded.clone();
        let failure = self.failure.clone();
        let discard_fails = self.discard_fails.clone();
        let during_create = self.during_create.clone();
        let gate = self.gate.clone();
        let started = self.started.clone();
        let branch_made = self.made.clone();
        NewWorktrees {
            create: Arc::new(move |device_id: &str, source: &str, text: &str, chat_id: &str| {
                let made = made.clone();
                let failure = failure.clone();
                let entry = format!("{device_id}:{source}:{text}:{chat_id}");
                let gate = gate.lock().unwrap().take();
                let during = during_create.lock().unwrap().take();
                if let Some(sender) = started.lock().unwrap().take() {
                    sender.send(()).ok();
                }
                Box::pin(async move {
                    if let Some(receiver) = gate {
                        receiver.await.ok();
                    }
                    if let Some(action) = during {
                        action();
                    }
                    if let Some(message) = failure.lock().unwrap().clone() {
                        return Err(HostError::msg(message));
                    }
                    made.lock().unwrap().push(entry);
                    Ok(NewWorktree {
                        workspace_id: "workspace-worktree".to_owned(),
                        branch: "aiden/fix-the-login-bug".to_owned(),
                    })
                })
            }),
            discard: Some(Arc::new(move |workspace_id: &str| {
                let discarded = discarded.clone();
                let discard_fails = discard_fails.clone();
                let entry = workspace_id.to_owned();
                Box::pin(async move {
                    discarded.lock().unwrap().push(entry);
                    if discard_fails.load(std::sync::atomic::Ordering::SeqCst) {
                        return Err(HostError::msg(
                            "This managed worktree contains ignored files Aiden did not provision.",
                        ));
                    }
                    Ok(())
                })
            })),
            worktree_branch: Arc::new(move |chat_id: &str, workspace_id: &str| {
                let made = branch_made.clone();
                let chat_id = chat_id.to_owned();
                let workspace_id = workspace_id.to_owned();
                Box::pin(async move {
                    (workspace_id == "workspace-worktree"
                        && made.lock().unwrap().iter().any(|entry| entry.ends_with(&format!(":{chat_id}"))))
                    .then(|| "aiden/fix-the-login-bug".to_owned())
                })
            }),
        }
    }
}

fn revision_of(app: &crate::chats_fixture::Fixture) -> String {
    let chat = app.store.get(&app.chat_id).unwrap().unwrap();
    aiden_remote_host::chats::chat_revision(&chat)
}

/// ts: New worktree moves an empty chat into the worktree made for it, once per chat, and leaves a chat with messages alone
#[tokio::test]
async fn new_worktree_moves_an_empty_chat_into_the_worktree_made_for_it_once_per_chat_and_leaves_a_ch() {
    let fake = FakeWorktrees::default();
    let app = fixture(FixtureOptions { new_worktrees: Some(fake.port()), ..FixtureOptions::default() });
    let plain = fixture(FixtureOptions::default());
    assert!(app.service.supports_new_worktrees());
    assert!(!plain.service.supports_new_worktrees());
    let revision = revision_of(&app);

    let refused = app
        .service
        .move_to_new_worktree(
            "device-1",
            &app.chat_id,
            &revision,
            "new-worktree-0001",
            &json!({"text": "Fix", "branch": "mine"}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::InvalidRequest));
    let stale = app
        .service
        .move_to_new_worktree(
            "device-1",
            &app.chat_id,
            "rev-stale",
            "new-worktree-0002",
            &json!({"text": "Fix the login bug"}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_of(&stale), Some(ErrorCode::RevisionConflict));
    assert!(fake.made.lock().unwrap().is_empty(), "nothing is made for a refused request");

    let moved = app
        .service
        .move_to_new_worktree(
            "device-1",
            &app.chat_id,
            &revision,
            "new-worktree-0003",
            &json!({"text": "Fix the login bug"}),
        )
        .await
        .unwrap();
    assert_eq!(moved.get("chat").unwrap().get("workspaceId"), Some(&json!("workspace-worktree")));
    assert_eq!(moved.get("branch"), Some(&json!("aiden/fix-the-login-bug")));
    let current = app.store.get(&app.chat_id).unwrap().unwrap();
    assert_eq!(current.get("workspaceId"), Some(&json!("workspace-worktree")));
    assert_eq!(
        *fake.made.lock().unwrap(),
        vec![format!("device-1:workspace-1:Fix the login bug:{}", app.chat_id)],
        "made from the chat's workspace, keyed by the chat"
    );
    let replay = app
        .service
        .move_to_new_worktree(
            "device-1",
            &app.chat_id,
            &revision,
            "new-worktree-0003",
            &json!({"text": "Fix the login bug"}),
        )
        .await
        .unwrap();
    assert_eq!(replay, moved, "the same key answers again without making another");
    assert_eq!(fake.made.lock().unwrap().len(), 1);
    // The answer was lost, the phone has since read the moved chat, and it retries on the same
    // key with that newer revision.
    let moved_revision = moved.get("chat").unwrap().get("revision").and_then(Value::as_str).unwrap().to_owned();
    let refreshed = app
        .service
        .move_to_new_worktree(
            "device-1",
            &app.chat_id,
            &moved_revision,
            "new-worktree-0003",
            &json!({"text": "Fix the login bug"}),
        )
        .await
        .unwrap();
    assert_eq!(refreshed, moved, "the same key with the chat's newer revision answers with the worktree");
    assert_eq!(fake.made.lock().unwrap().len(), 1);
    // The phone stopped waiting before that answer, so it still holds the old revision, and its
    // retry carries a new key and the message as edited.
    let late = app
        .service
        .move_to_new_worktree(
            "device-1",
            &app.chat_id,
            &revision,
            "new-worktree-0006",
            &json!({"text": "Fix the login bug on Safari"}),
        )
        .await
        .unwrap();
    assert_eq!(late, moved, "an empty chat already in a worktree answers with it");
    assert_eq!(fake.made.lock().unwrap().len(), 1, "and nothing more is made");
    assert!(fake.discarded.lock().unwrap().is_empty(), "a worktree the chat moved into stays");

    let busy = fixture(FixtureOptions {
        messages: json!([{"id": "user-1", "role": "user", "content": "Hello", "createdAt": 1_000}]),
        new_worktrees: Some(fake.port()),
        ..FixtureOptions::default()
    });
    // The phone read the chat while it was empty; another device then sent the first message,
    // which also changed the revision the phone holds.
    let while_empty = {
        let empty = fixture(FixtureOptions::default());
        revision_of(&empty)
    };
    let busy_revision = revision_of(&busy);
    assert_ne!(while_empty, busy_revision);
    for (held, key) in [(while_empty.as_str(), "new-worktree-0004"), (busy_revision.as_str(), "new-worktree-0009")] {
        let refused = busy
            .service
            .move_to_new_worktree("device-1", &busy.chat_id, held, key, &json!({"text": "Fix"}))
            .await
            .unwrap_err();
        assert_eq!(code_of(&refused), Some(ErrorCode::OperationStale));
        assert_eq!(refused.as_service_error().status, 409);
    }
    assert_eq!(fake.made.lock().unwrap().len(), 1, "a chat with messages stays where it is");

    // Git's own words (with a path) never reach the phone.
    *fake.failure.lock().unwrap() = Some("fatal: '/Users/sam/.aiden/worktrees/site-1' already exists".to_owned());
    let failing = fixture(FixtureOptions { new_worktrees: Some(fake.port()), ..FixtureOptions::default() });
    let refused = failing
        .service
        .move_to_new_worktree(
            "device-1",
            &failing.chat_id,
            &revision_of(&failing),
            "new-worktree-0005",
            &json!({"text": "Fix"}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::GitCapabilityDenied));
    assert!(!refused.to_string().contains("/Users/"));
    let current = failing.store.get(&failing.chat_id).unwrap().unwrap();
    assert_eq!(current.get("workspaceId"), Some(&json!("workspace-1")));

    // Someone moves the empty chat while its worktree is still being made: that move stands and
    // the late worktree request is refused.
    *fake.failure.lock().unwrap() = None;
    let racing_fake = FakeWorktrees::default();
    let (release, held) = tokio::sync::oneshot::channel();
    *racing_fake.gate.lock().unwrap() = Some(held);
    let (began, started) = tokio::sync::oneshot::channel();
    *racing_fake.started.lock().unwrap() = Some(began);
    let racing = fixture(FixtureOptions { new_worktrees: Some(racing_fake.port()), ..FixtureOptions::default() });
    let store = racing.store.clone();
    let chat_id = racing.chat_id.clone();
    let before = revision_of(&racing);
    let service = Arc::new(racing.service);
    let pending = tokio::spawn({
        let service = service.clone();
        let chat_id = chat_id.clone();
        let before = before.clone();
        async move {
            service
                .move_to_new_worktree("device-1", &chat_id, &before, "new-worktree-0007", &json!({"text": "Fix"}))
                .await
        }
    });
    started.await.unwrap();
    service
        .move_chat(
            "device-2",
            &chat_id,
            &before,
            "move-other-device-0001",
            &json!({"workspaceId": "workspace-2", "confirmedForeground": true}),
        )
        .await
        .unwrap();
    release.send(()).ok();
    let refused = pending.await.unwrap().unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::RevisionConflict));
    let current = store.get(&chat_id).unwrap().unwrap();
    assert_eq!(current.get("workspaceId"), Some(&json!("workspace-2")));
    assert_eq!(*racing_fake.discarded.lock().unwrap(), vec!["workspace-worktree".to_owned()]);

    // Moved by someone else into a worktree this chat never made: a stale request is refused
    // rather than answered with that worktree.
    let elsewhere_fake = FakeWorktrees::default();
    let elsewhere = fixture(FixtureOptions { new_worktrees: Some(elsewhere_fake.port()), ..FixtureOptions::default() });
    let stale = revision_of(&elsewhere);
    elsewhere
        .service
        .move_chat(
            "device-2",
            &elsewhere.chat_id,
            &stale,
            "move-other-device-0002",
            &json!({"workspaceId": "workspace-worktree", "confirmedForeground": true}),
        )
        .await
        .unwrap();
    let refused = elsewhere
        .service
        .move_to_new_worktree("device-1", &elsewhere.chat_id, &stale, "new-worktree-0008", &json!({"text": "Fix"}))
        .await
        .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::RevisionConflict));
    assert!(elsewhere_fake.made.lock().unwrap().is_empty());
}

/// ts: a worktree made for a chat that then can't move into it is removed again, and a failed removal still answers
#[tokio::test]
async fn a_worktree_made_for_a_chat_that_then_cant_move_into_it_is_removed_again_and_a_failed_removal_s() {
    for discard_fails in [false, true] {
        let fake = FakeWorktrees::default();
        fake.discard_fails.store(discard_fails, std::sync::atomic::Ordering::SeqCst);
        let app = fixture(FixtureOptions { new_worktrees: Some(fake.port()), ..FixtureOptions::default() });
        // The chat is deleted on another device while its worktree is being made.
        let store = app.store.clone();
        let chat_id = app.chat_id.clone();
        let revision = revision_of(&app);
        *fake.during_create.lock().unwrap() = Some(Box::new(move || {
            store.remove(&chat_id).unwrap();
        }));
        let refused = app
            .service
            .move_to_new_worktree("device-1", &app.chat_id, &revision, "new-worktree-0010", &json!({"text": "Fix"}))
            .await
            .unwrap_err();
        assert_eq!(code_of(&refused), Some(ErrorCode::OperationInProgress), "discard fails: {discard_fails}");
        assert!(!refused.to_string().contains("ignored files"));
        assert_eq!(*fake.discarded.lock().unwrap(), vec!["workspace-worktree".to_owned()]);
    }
}

fn next_key(cell: &std::cell::Cell<u32>) -> String {
    let id = cell.get();
    cell.set(id + 1);
    format!("continue-bad-key-{id:04}")
}

async fn continue_fork(fixture: &ContinueFixture, revision: &str, key: &str, body: &Value) -> Result<Value, HostError> {
    fixture.app.service.fork("device-1", &fixture.app.chat_id, revision, key, body).await
}

/// `continueFixture`: two real folders, the chat in workspace-1, and the store-backed fork
/// service wired for Continue in a new chat.
struct ContinueFixture {
    app: crate::chats_fixture::Fixture,
    root: std::path::PathBuf,
    folders: std::collections::HashMap<String, std::path::PathBuf>,
}

impl ContinueFixture {
    fn source(&self) -> Object {
        self.app.store.get(&self.app.chat_id).unwrap().unwrap()
    }
}

struct ContinueOptions {
    capable: bool,
    continue_wired: bool,
    bot_id: Option<String>,
    replied: bool,
}

impl Default for ContinueOptions {
    fn default() -> Self {
        Self { capable: true, continue_wired: true, bot_id: None, replied: true }
    }
}

fn continue_fixture(options: ContinueOptions) -> ContinueFixture {
    let root = tempfile::tempdir().unwrap().keep();
    let mut folders = std::collections::HashMap::new();
    for id in ["workspace-1", "workspace-2"] {
        let path = root.join(id);
        std::fs::create_dir_all(&path).unwrap();
        folders.insert(id.to_owned(), path);
    }
    let messages = if options.replied {
        json!([
            {"role": "user", "content": "Why does it fail?"},
            {"role": "assistant", "content": "A missing token."},
            {"role": "user", "content": "Fix it."},
            {"role": "assistant", "content": "Fixed."},
        ])
    } else {
        json!([{"role": "user", "content": "Why does it fail?"}])
    };
    let workspace_exists = folders.clone();
    let continue_folders = folders.clone();
    let refusal_folders = folders.clone();
    let refusal: WorkspaceFolderRefusalPort = Arc::new(move |workspace_id: &str| {
        let missing = refusal_folders.get(workspace_id).is_some_and(|folder| !folder.is_dir())
            && refusal_folders.contains_key(workspace_id);
        Box::pin(async move {
            missing.then(|| WorkspaceFolderRefusal {
                message: WORKSPACE_FOLDER_MISSING_REMOTE_REFUSAL.to_owned(),
                reason: "folder_missing".to_owned(),
            })
        })
    });
    let wires_continue = options.continue_wired;
    let capable = options.capable;
    let app = fixture(FixtureOptions {
        messages,
        bot_id: options.bot_id.clone(),
        workspace_folder_refusal: Some(refusal),
        continue_in_new_chat: Some(Arc::new(move |_: &str| Box::pin(async move { capable }))),
        forks: Some(Box::new(move |store| {
            let mut service = aiden_remote_server::chats::StoreForks::new(
                store,
                Arc::new(|_: &str| true),
                Arc::new(move |id: &str| workspace_exists.contains_key(id)),
            );
            if wires_continue {
                let folders = continue_folders.clone();
                service = service
                    .with_continue(Arc::new(move |id: &str| folders.get(id).is_some_and(|folder| !folder.is_dir())));
            }
            aiden_remote_server::chats::ForkDeps {
                service: Arc::new(service),
                admit_workspace: Arc::new(|_: &str| aiden_remote_server::chats::WorkspaceAdmission {
                    is_aborted: Box::new(|| false),
                    release: Box::new(|| {}),
                }),
                summaries: None,
            }
        })),
        ..FixtureOptions::default()
    });
    ContinueFixture { app, root, folders }
}

fn chat_message_pairs(chat: &Value) -> Vec<(String, String)> {
    chat.get("messages")
        .and_then(Value::as_array)
        .map(|messages| {
            messages
                .iter()
                .map(|message| {
                    (
                        message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned(),
                        message.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
                    )
                })
                .collect()
        })
        .unwrap_or_default()
}

/// ts: a phone turn in a workspace whose folder moved is refused before it is stored, and the same request runs once it is back
#[tokio::test]
async fn a_phone_turn_in_a_workspace_whose_folder_moved_is_refused_before_it_is_stored_and_the_same_requ() {
    let fixture = continue_fixture(ContinueOptions { replied: false, ..ContinueOptions::default() });
    let folder = fixture.folders["workspace-1"].clone();
    let moved = fixture.root.join("project-moved");
    std::fs::rename(&folder, &moved).unwrap();

    let refused = fixture
        .app
        .service
        .start_turn("device-1", &fixture.app.chat_id, "missing-folder-turn-0001", &json!({"text": "still there?"}))
        .await
        .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::WorkspaceUnavailable));
    assert_eq!(refused.as_service_error().status, 409);
    assert!(refused.to_string().contains("folder is missing on your computer"));
    // Remote errors never carry a path.
    assert!(!refused.to_string().contains(&fixture.root.to_string_lossy().to_string()));
    let stored = fixture.app.store.get(&fixture.app.chat_id).unwrap().unwrap();
    let messages = stored.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
    assert_eq!(messages.len(), 1, "only the message the fixture started with is stored");
    assert_eq!(fixture.app.turns.started.lock().unwrap().len(), 0, "no provider request");

    std::fs::rename(&moved, &folder).unwrap();
    let accepted = fixture
        .app
        .service
        .start_turn("device-1", &fixture.app.chat_id, "missing-folder-turn-0001", &json!({"text": "still there?"}))
        .await
        .unwrap();
    assert_eq!(accepted.get("status"), Some(&json!("accepted")));
    assert_eq!(fixture.app.turns.started.lock().unwrap().len(), 1);
}

/// ts: a phone that negotiated it hears why the folder is gone and continues the whole chat in another workspace, leaving the original as it is
#[tokio::test]
async fn a_phone_that_negotiated_it_hears_why_the_folder_is_gone_and_continues_the_whole_chat_in_another() {
    let fixture = continue_fixture(ContinueOptions::default());
    std::fs::remove_dir_all(fixture.folders["workspace-1"].clone()).unwrap();

    let refusal = fixture
        .app
        .service
        .start_turn("device-1", &fixture.app.chat_id, "continue-refused-turn-0001", &json!({"text": "still there?"}))
        .await
        .unwrap_err();
    assert_eq!(code_of(&refusal), Some(ErrorCode::WorkspaceUnavailable));
    assert_eq!(refusal.as_service_error().status, 409);
    assert_eq!(details_of(&refusal), Some(json!({"reason": "folder_missing", "canContinueInNewChat": true})));
    // The wire envelope a phone parses, with no path anywhere in it.
    let wire = aiden_json::to_string(&json!({"error": {
        "code": "workspace_unavailable",
        "message": refusal.to_string(),
        "retryable": false,
        "details": details_of(&refusal),
    }}));
    assert!(!wire.contains(&fixture.root.to_string_lossy().to_string()), "a Remote error never carries a path");

    let source = fixture.source();
    let revision = aiden_remote_host::chats::chat_revision(&source);
    let forked = fixture
        .app
        .service
        .fork(
            "device-1",
            &fixture.app.chat_id,
            &revision,
            "continue-key-00000001",
            &json!({"continueIn": {"workspaceId": "workspace-2"}}),
        )
        .await
        .unwrap();
    assert!(!aiden_json::to_string(&forked).contains(&fixture.root.to_string_lossy().to_string()));
    let forked_id = forked.get("chat").unwrap().get("id").and_then(Value::as_str).unwrap().to_owned();
    assert_ne!(forked_id, fixture.app.chat_id);
    let chat = forked.get("chat").unwrap();
    assert_eq!(chat.get("workspaceId"), Some(&json!("workspace-2")));
    assert_eq!(forked.get("prefill"), None);
    assert_eq!(
        chat_message_pairs(chat),
        vec![
            ("user".to_owned(), "Why does it fail?".to_owned()),
            ("assistant".to_owned(), "A missing token.".to_owned()),
            ("user".to_owned(), "Fix it.".to_owned()),
            ("assistant".to_owned(), "Fixed.".to_owned()),
        ]
    );
    let last_source_id = source
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| messages.last())
        .and_then(|message| message.get("id"))
        .cloned()
        .unwrap();
    let lineage = chat.get("forkedFrom").unwrap();
    assert_eq!(lineage.get("chatId"), Some(&json!(fixture.app.chat_id)));
    assert_eq!(lineage.get("position"), Some(&json!("after")));
    assert_eq!(lineage.get("messageId"), Some(&last_source_id));

    let stored = fixture.app.store.get(&forked_id).unwrap().unwrap();
    assert_eq!(stored.get("workspaceId"), Some(&json!("workspace-2")));
    let original = fixture.app.store.get(&fixture.app.chat_id).unwrap().unwrap();
    assert_eq!(original, source, "the original chat is untouched");

    // The same key replays the same chat rather than making another.
    let replay = fixture
        .app
        .service
        .fork(
            "device-1",
            &fixture.app.chat_id,
            &revision,
            "continue-key-00000001",
            &json!({"continueIn": {"workspaceId": "workspace-2"}}),
        )
        .await
        .unwrap();
    assert_eq!(replay.get("chat").unwrap().get("id").and_then(Value::as_str), Some(forked_id.as_str()));
    assert_eq!(fixture.app.store.list(None).unwrap().len(), 2);
}

/// ts: an older phone hears only the missing-folder sentence, and may not continue in a new chat
#[tokio::test]
async fn an_older_phone_hears_only_the_missing_folder_sentence_and_may_not_continue_in_a_new_chat() {
    let fixture = continue_fixture(ContinueOptions { capable: false, ..ContinueOptions::default() });
    std::fs::remove_dir_all(fixture.folders["workspace-1"].clone()).unwrap();

    let refusal = fixture
        .app
        .service
        .start_turn("device-1", &fixture.app.chat_id, "continue-plain-turn-00001", &json!({"text": "still there?"}))
        .await
        .unwrap_err();
    assert_eq!(code_of(&refusal), Some(ErrorCode::WorkspaceUnavailable));
    assert_eq!(details_of(&refusal), None, "older iPhones refuse detail keys they do not know");
    assert!(refusal.to_string().contains("folder is missing on your computer"));

    let revision = aiden_remote_host::chats::chat_revision(&fixture.source());
    let refused = fixture
        .app
        .service
        .fork(
            "device-1",
            &fixture.app.chat_id,
            &revision,
            "continue-key-00000002",
            &json!({"continueIn": {"workspaceId": "workspace-2"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::CapabilityDenied));
    assert_eq!(refused.as_service_error().status, 403);
    assert_eq!(fixture.app.store.list(None).unwrap().len(), 1, "nothing was created");
}

/// ts: a chat with no reply yet hears it cannot be continued, and a host that cannot continue refuses the route
#[tokio::test]
async fn a_chat_with_no_reply_yet_hears_it_cannot_be_continued_and_a_host_that_cannot_continue_refuses() {
    let fresh = continue_fixture(ContinueOptions { replied: false, ..ContinueOptions::default() });
    std::fs::remove_dir_all(fresh.folders["workspace-1"].clone()).unwrap();
    let refusal = fresh
        .app
        .service
        .start_turn("device-1", &fresh.app.chat_id, "continue-fresh-turn-00001", &json!({"text": "Hello again"}))
        .await
        .unwrap_err();
    assert_eq!(details_of(&refusal), Some(json!({"reason": "folder_missing", "canContinueInNewChat": false})));

    let unwired = continue_fixture(ContinueOptions { continue_wired: false, ..ContinueOptions::default() });
    std::fs::remove_dir_all(unwired.folders["workspace-1"].clone()).unwrap();
    let plain = unwired
        .app
        .service
        .start_turn("device-1", &unwired.app.chat_id, "continue-unwired-turn-001", &json!({"text": "still there?"}))
        .await
        .unwrap_err();
    assert_eq!(details_of(&plain), Some(json!({"reason": "folder_missing", "canContinueInNewChat": false})));
    let revision = aiden_remote_host::chats::chat_revision(&unwired.source());
    let refused = unwired
        .app
        .service
        .fork(
            "device-1",
            &unwired.app.chat_id,
            &revision,
            "continue-key-00000003",
            &json!({"continueIn": {"workspaceId": "workspace-2"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::NotFound));
    assert_eq!(refused.as_service_error().status, 404);
}

/// ts: Continue in a new chat refuses malformed bodies, a present folder, the same or a missing workspace, and Bot chats
#[tokio::test]
async fn continue_in_a_new_chat_refuses_malformed_bodies_a_present_folder_the_same_or_a_missing_workspa() {
    let fixture = continue_fixture(ContinueOptions::default());
    let revision = aiden_remote_host::chats::chat_revision(&fixture.source());
    let key = std::cell::Cell::new(0u32);
    for body in [
        json!({"continueIn": {}}),
        json!({"continueIn": {"workspaceId": "workspace-2", "folderPath": "/tmp"}}),
        json!({"continueIn": {"workspaceId": "../workspace-2"}}),
        json!({"continueIn": "workspace-2"}),
        json!({"continueIn": {"workspaceId": "workspace-2"}, "messageId": "a1", "position": "after"}),
    ] {
        let refused = continue_fork(&fixture, &revision, &next_key(&key), &body).await.unwrap_err();
        assert_eq!(code_of(&refused), Some(ErrorCode::InvalidRequest), "{}", aiden_json::to_string(&body));
        assert_eq!(refused.as_service_error().status, 400, "{}", aiden_json::to_string(&body));
    }
    // The folder is still there, so the chat keeps working where it is.
    let refused =
        continue_fork(&fixture, &revision, &next_key(&key), &json!({"continueIn": {"workspaceId": "workspace-2"}}))
            .await
            .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::InvalidRequest));

    std::fs::remove_dir_all(fixture.folders["workspace-1"].clone()).unwrap();
    let refused =
        continue_fork(&fixture, &revision, &next_key(&key), &json!({"continueIn": {"workspaceId": "workspace-1"}}))
            .await
            .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::InvalidRequest));
    let refused =
        continue_fork(&fixture, &revision, &next_key(&key), &json!({"continueIn": {"workspaceId": "workspace-9"}}))
            .await
            .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::NotFound));
    assert_eq!(refused.as_service_error().status, 404);
    std::fs::remove_dir_all(fixture.folders["workspace-2"].clone()).unwrap();
    let refused =
        continue_fork(&fixture, &revision, &next_key(&key), &json!({"continueIn": {"workspaceId": "workspace-2"}}))
            .await
            .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::WorkspaceUnavailable));
    assert_eq!(refused.as_service_error().status, 409);
    assert!(refused.to_string().contains("folder is missing too"));
    assert_eq!(fixture.app.store.list(None).unwrap().len(), 1, "no refusal created a chat");

    let bot = continue_fixture(ContinueOptions { bot_id: Some("bot-1".to_owned()), ..ContinueOptions::default() });
    std::fs::remove_dir_all(bot.folders["workspace-1"].clone()).unwrap();
    let bot_revision = aiden_remote_host::chats::chat_revision(&bot.source());
    let refused = bot
        .app
        .service
        .fork(
            "device-1",
            &bot.app.chat_id,
            &bot_revision,
            "continue-bot-key-0001",
            &json!({"continueIn": {"workspaceId": "workspace-2"}}),
        )
        .await
        .unwrap_err();
    assert_eq!(code_of(&refused), Some(ErrorCode::NotFound));
    assert_eq!(bot.app.store.list(None).unwrap().len(), 1);
}

// ---------------------------------------------------------------------------------------------
// Inline visuals (revision 28) and their snapshots in the chat projection.
// ---------------------------------------------------------------------------------------------

const SNAPSHOT_HTML: &str =
    concat!("visual-snapshot_", "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
const SNAPSHOT_UI: &str =
    concat!("visual-snapshot_", "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb");
const SNAPSHOT_PNG_SIZE: f64 = 70.0;

fn snapshot_attachment(id: &str, name: &str) -> Value {
    json!({
        "id": id,
        "name": name,
        "mimeType": "image/png",
        "kind": "image",
        "size": SNAPSHOT_PNG_SIZE,
        "data": "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==",
    })
}

/// The TS test's `visualsMessage()`.
fn visuals_message() -> Value {
    json!({
        "id": "assistant-visuals",
        "role": "assistant",
        "content": "Here are your numbers.",
        "createdAt": 2_000.0,
        "timeline": {
            "version": 3,
            "generationId": "stream-visuals",
            "status": "completed",
            "startedAt": 1_000.0,
            "finishedAt": 2_000.0,
            "steps": [
                {"id": "tool-1", "order": 0, "kind": "tool", "toolCallId": "call-1", "toolName": "render_artifact",
                 "label": "Draw visual", "status": "completed", "startedAt": 1_000.0, "updatedAt": 1_500.0,
                 "finishedAt": 1_500.0, "contentOffset": 0.0},
                {"id": "tool-2", "order": 1, "kind": "tool", "toolCallId": "call-2", "toolName": "render_ui",
                 "label": "Draw visual", "status": "completed", "startedAt": 1_500.0, "updatedAt": 2_000.0,
                 "finishedAt": 2_000.0, "contentOffset": 0.0},
            ],
        },
        "htmlArtifacts": [{"mediaId": "html-1", "title": "Weekly total"}],
        "htmlArtifactPlacements": [{"mediaId": "html-1", "toolCallId": "call-1", "layout": "wide"}],
        "uiVisuals": [{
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
        }],
        "visualSnapshots": [
            {"visualId": "html-1", "attachmentId": SNAPSHOT_HTML},
            {"visualId": "ui-1", "attachmentId": SNAPSHOT_UI},
        ],
        "attachments": [
            snapshot_attachment(SNAPSHOT_HTML, "Weekly total.png"),
            snapshot_attachment(SNAPSHOT_UI, "Plan options.png"),
        ],
    })
}

fn visuals_chat(message: Value) -> Object {
    let mut chat = json!({
        "id": "chat-1",
        "title": "Visuals",
        "workspaceId": "workspace-1",
        "createdAt": 1_000.0,
        "updatedAt": 2_000.0,
        "messages": [message],
    });
    chat.as_object_mut().unwrap().clone()
}

/// ts: chat projection lists each inline visual with its snapshot and no private markup
#[test]
fn chat_projection_lists_each_inline_visual_with_its_snapshot_and_no_private_markup() {
    let chat = visuals_chat(visuals_message());
    let projection = aiden_remote_host::chats::project_chat(&chat).unwrap();
    let message = &projection.get("messages").and_then(Value::as_array).unwrap()[0];
    let attachment_ids: std::collections::HashMap<&str, &str> = message
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|attachment| {
            (
                attachment.get("name").and_then(Value::as_str).unwrap(),
                attachment.get("id").and_then(Value::as_str).unwrap(),
            )
        })
        .collect();
    assert_eq!(
        message.get("visuals").cloned().unwrap_or(Value::Null),
        json!([
            {
                "id": "html-1",
                "kind": "html",
                "title": "Weekly total",
                "toolCallId": "call-1",
                "snapshotAttachmentId": attachment_ids["Weekly total.png"],
                "layout": "wide",
            },
            {
                "id": "ui-1",
                "kind": "ui",
                "title": "Plan options",
                "toolCallId": "call-2",
                "fallbackText": "Plan options: Team $60",
                "snapshotAttachmentId": attachment_ids["Plan options.png"],
            },
        ])
    );
    // The tree, data and saved state stay on the Mac.
    let wire = aiden_json::to_string(&projection);
    for private in ["/Users/private", "dataJson", "\"tree\"", "\"state\""] {
        assert!(!wire.contains(private), "{private}");
    }
    // The projection is something a paired client accepts unchanged.
    let reparsed = aiden_remote_proto::dto::parse_chat_projection(&projection).unwrap();
    assert_eq!(
        aiden_json::to_value(&reparsed.messages[0].visuals).unwrap(),
        message.get("visuals").cloned().unwrap_or(Value::Null)
    );
}

/// ts: chat projection drops a damaged visual but keeps its message and neighbours
#[test]
fn chat_projection_drops_a_damaged_visual_but_keeps_its_message_and_neighbours() {
    let mut stored = visuals_message();
    stored.as_object_mut().unwrap().remove("uiVisuals");
    stored
        .as_object_mut()
        .unwrap()
        .insert("uiVisuals", json!([{"version": 1, "kind": "ui", "id": "ui-1", "title": "Plan options", "catalogVersion": 1, "fallbackText": "Plan options: Team $60"}]));
    let kept: Vec<Value> = stored
        .get("attachments")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter(|attachment| attachment.get("name").and_then(Value::as_str) != Some("Weekly total.png"))
        .cloned()
        .collect();
    stored.as_object_mut().unwrap().insert("attachments", Value::Array(kept));
    let chat = visuals_chat(stored);
    let projection = aiden_remote_host::chats::project_chat(&chat).unwrap();
    let message = &projection.get("messages").and_then(Value::as_array).unwrap()[0];
    assert_eq!(message.get("text").and_then(Value::as_str), Some("Here are your numbers."));
    let visuals: Vec<(String, Value)> = message
        .get("visuals")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .map(|visual| {
            (
                visual.get("id").and_then(Value::as_str).unwrap().to_owned(),
                visual.get("snapshotAttachmentId").cloned().unwrap_or(Value::Null),
            )
        })
        .collect();
    assert_eq!(visuals, vec![("html-1".to_owned(), Value::Null)]);
}

/// ts: a new snapshot changes the chat revision so phones refetch
#[test]
fn a_new_snapshot_changes_the_chat_revision_so_phones_refetch() {
    let stored = visuals_message();
    let with_snapshots = aiden_remote_host::chats::chat_revision(&visuals_chat(stored.clone()));
    let mut without = stored.clone();
    without.as_object_mut().unwrap().remove("visualSnapshots");
    without.as_object_mut().unwrap().remove("attachments");
    let without_snapshots = aiden_remote_host::chats::chat_revision(&visuals_chat(without));
    assert_ne!(with_snapshots, without_snapshots);
    let mut only_html_message = stored.clone();
    only_html_message
        .as_object_mut()
        .unwrap()
        .insert("visualSnapshots", json!([{"visualId": "html-1", "attachmentId": SNAPSHOT_HTML}]));
    let only_html = aiden_remote_host::chats::chat_revision(&visuals_chat(only_html_message));
    assert_ne!(only_html, with_snapshots);
}

/// ts: a remote turn draws visuals by the Mac's Appearance setting and knows they arrive as images
#[tokio::test]
async fn a_remote_turn_draws_visuals_by_the_macs_appearance_setting_and_knows_they_arrive_as_images() {
    // `visualAudience: "remote"` is the remote audience `RemoteTurnExtensions` gives every phone
    // turn (`turn_extensions.rs`); the service passes the Mac's setting on the turn.
    let off = fixture(FixtureOptions {
        inline_visuals: Some(Arc::new(|| Box::pin(async { Some("off".to_owned()) }))),
        ..FixtureOptions::default()
    });
    off.service.start_turn("device-1", &off.chat_id, "visuals-turn-001", &json!({"text": "chart this"})).await.unwrap();
    assert_eq!(off.turns.inline_visuals.lock().unwrap().last().unwrap().as_deref(), Some("off"));

    let automatic = fixture(FixtureOptions {
        inline_visuals: Some(Arc::new(|| Box::pin(async { Some("automatic".to_owned()) }))),
        ..FixtureOptions::default()
    });
    automatic
        .service
        .start_turn("device-1", &automatic.chat_id, "visuals-turn-002", &json!({"text": "chart this"}))
        .await
        .unwrap();
    assert_eq!(automatic.turns.inline_visuals.lock().unwrap().last().unwrap().as_deref(), Some("automatic"));

    // An unreadable setting never costs the phone its turn; it gets the default.
    let unreadable = fixture(FixtureOptions {
        inline_visuals: Some(Arc::new(|| Box::pin(async { None }))),
        ..FixtureOptions::default()
    });
    unreadable
        .service
        .start_turn("device-1", &unreadable.chat_id, "visuals-turn-003", &json!({"text": "chart this"}))
        .await
        .unwrap();
    assert_eq!(unreadable.turns.started.lock().unwrap().len(), 1);
    assert_eq!(unreadable.turns.inline_visuals.lock().unwrap().last().unwrap(), &None);
}

// ---------------------------------------------------------------------------------------------
// `chat_message_sent` (product analytics).
// ---------------------------------------------------------------------------------------------

use aiden_remote_server::chats::{ChatAnalytics, MessageOrigin, SentMessageFacts};

/// A capture sink and the lookups the analytics decision reads.
fn analytics_fixture(
    options: FixtureOptions,
    device_reports: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    device_is_peer: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
    is_folder_workspace: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>,
) -> (Fixture, Arc<Mutex<Vec<SentMessageFacts>>>) {
    let sent: Arc<Mutex<Vec<SentMessageFacts>>> = Arc::default();
    let recorded = sent.clone();
    let flag = |lookup: Option<Arc<dyn Fn(&str) -> bool + Send + Sync>>| {
        lookup.map(|lookup| {
            Arc::new(move |value: &str| {
                let answer = lookup(value);
                Box::pin(async move { answer }) as aiden_remote_host::util::BoxFut<'static, bool>
            }) as aiden_remote_server::chats::AsyncFlagLookup
        })
    };
    let analytics = ChatAnalytics {
        device_reports: flag(device_reports),
        device_is_peer: flag(device_is_peer),
        is_folder_workspace: flag(is_folder_workspace),
        sink: Some(Arc::new(move |facts| recorded.lock().unwrap().push(facts))),
        ..ChatAnalytics::default()
    };
    (fixture(FixtureOptions { analytics: Some(analytics), ..options }), sent)
}

/// ts: a phone's message counts once for the turn it started, and a turn that never starts counts nothing
#[tokio::test]
async fn a_phones_message_counts_once_for_the_turn_it_started_and_a_turn_that_never_starts_counts_nothing() {
    let failed = fixture(FixtureOptions { ..FixtureOptions::default() });
    failed.turns.start_throws.store(true, std::sync::atomic::Ordering::SeqCst);
    let (failed, failed_sent) = {
        let recorded = Arc::new(Mutex::new(Vec::new()));
        let sink = recorded.clone();
        let analytics = ChatAnalytics {
            sink: Some(Arc::new(move |facts| sink.lock().unwrap().push(facts))),
            ..ChatAnalytics::default()
        };
        (fixture_with_analytics(failed, analytics), recorded)
    };
    failed
        .service
        .start_turn("device-1", &failed.chat_id, "counted-turn-00000001", &json!({"text": "hello"}))
        .await
        .ok();
    assert_eq!(failed_sent.lock().unwrap().len(), 0);

    let (app, sent) = analytics_fixture(
        FixtureOptions { workspace_id: Some("workspace-9".to_owned()), ..FixtureOptions::default() },
        None,
        None,
        Some(Arc::new(|workspace_id: &str| workspace_id == "workspace-9")),
    );
    let accepted = app
        .service
        .start_turn("device-1", &app.chat_id, "counted-turn-00000002", &json!({"text": "hello"}))
        .await
        .unwrap();
    assert_eq!(accepted.get("status").and_then(Value::as_str), Some("accepted"));
    app.service.start_turn("device-1", &app.chat_id, "counted-turn-00000002", &json!({"text": "hello"})).await.unwrap();
    assert_eq!(
        *sent.lock().unwrap(),
        vec![SentMessageFacts {
            provider_id: "provider-1".to_owned(),
            model: "model-1".to_owned(),
            thinking_level: None,
            origin: MessageOrigin::Phone,
            in_workspace: true,
        }],
        "a resend with the same key replays the first answer"
    );
}

fn fixture_with_analytics(mut app: Fixture, analytics: ChatAnalytics) -> Fixture {
    app.service = app.service.with_analytics(analytics);
    app
}

/// ts: a paired Mac's message is not counted as a phone's
#[tokio::test]
async fn a_paired_macs_message_is_not_counted_as_a_phones() {
    let (app, sent) = analytics_fixture(
        FixtureOptions { workspace_id: Some("workspace-9".to_owned()), ..FixtureOptions::default() },
        None,
        Some(Arc::new(|_device: &str| true)),
        None,
    );
    app.service.start_turn("device-1", &app.chat_id, "counted-turn-00000006", &json!({"text": "hello"})).await.unwrap();
    assert_eq!(sent.lock().unwrap()[0].origin, MessageOrigin::Peer);
}

/// ts: a phone's message outside a real workspace is not counted as in one
#[tokio::test]
async fn a_phones_message_outside_a_real_workspace_is_not_counted_as_in_one() {
    let (app, sent) = analytics_fixture(
        FixtureOptions { workspace_id: Some("assistant".to_owned()), ..FixtureOptions::default() },
        None,
        None,
        Some(Arc::new(|_workspace: &str| false)),
    );
    app.service.start_turn("device-1", &app.chat_id, "counted-turn-00000003", &json!({"text": "hello"})).await.unwrap();
    assert!(!sent.lock().unwrap()[0].in_workspace);
    assert_eq!(sent.lock().unwrap()[0].origin, MessageOrigin::Phone);
}

// ---------------------------------------------------------------------------------------------
// Outside MCP apps and skill turns (the last two `chat_message_sent` / skill analytics cases).
// ---------------------------------------------------------------------------------------------

use aiden_remote_server::chats::{ChatBackend, ChatCreateOptions};

/// A backend over the real store that records the options each create carries.
struct RecordedCreates {
    inner: Arc<dyn ChatBackend>,
    options: Arc<Mutex<Vec<ChatCreateOptions>>>,
}

impl ChatBackend for RecordedCreates {
    fn list_summary_metadata(&self) -> aiden_remote_host::HostResult<Vec<Object>> {
        self.inner.list_summary_metadata()
    }

    fn list_all(&self) -> aiden_remote_host::HostResult<Vec<Object>> {
        self.inner.list_all()
    }

    fn list_regular(&self, workspace_id: Option<&str>) -> aiden_remote_host::HostResult<Vec<Object>> {
        self.inner.list_regular(workspace_id)
    }

    fn get(&self, chat_id: &str) -> aiden_remote_host::HostResult<Option<Object>> {
        self.inner.get(chat_id)
    }

    fn create(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
    ) -> aiden_remote_host::HostResult<Object> {
        self.inner.create(workspace_id, provider_id, model)
    }

    fn create_with(
        &self,
        workspace_id: &str,
        provider_id: Option<&str>,
        model: Option<&str>,
        options: &ChatCreateOptions,
    ) -> aiden_remote_host::HostResult<Object> {
        self.options.lock().unwrap().push(options.clone());
        self.inner.create_with(workspace_id, provider_id, model, options)
    }

    fn append(
        &self,
        chat_id: &str,
        message: &Value,
        provider_id: &str,
        model: &str,
    ) -> aiden_remote_host::HostResult<Object> {
        self.inner.append(chat_id, message, provider_id, model)
    }

    fn rename(&self, chat_id: &str, title: &str, revision: &str) -> aiden_remote_host::HostResult<Object> {
        self.inner.rename(chat_id, title, revision)
    }

    fn remove(&self, chat_id: &str, revision: &str) -> aiden_remote_host::HostResult<()> {
        self.inner.remove(chat_id, revision)
    }
}

/// ts: an outside MCP app's new chat and turns send no usage data, and a phone's still do
#[tokio::test]
async fn an_outside_mcp_apps_new_chat_and_turns_send_no_usage_data_and_a_phones_still_do() {
    let sent: Arc<Mutex<Vec<SentMessageFacts>>> = Arc::default();
    let sink = sent.clone();
    let creates: Arc<Mutex<Vec<ChatCreateOptions>>> = Arc::default();
    let recorded = creates.clone();
    let app = fixture(FixtureOptions {
        workspace_id: Some("workspace-9".to_owned()),
        analytics: Some(ChatAnalytics {
            device_reports: Some(Arc::new(|device_id: &str| {
                let reports = device_id != "app-1";
                Box::pin(async move { reports }) as aiden_remote_host::util::BoxFut<'static, bool>
            })),
            sink: Some(Arc::new(move |facts| sink.lock().unwrap().push(facts))),
            ..ChatAnalytics::default()
        }),
        backend: Some(Box::new(move |store| {
            Arc::new(RecordedCreates { inner: store, options: recorded }) as Arc<dyn ChatBackend>
        })),
        ..FixtureOptions::default()
    });
    app.service.start_turn("app-1", &app.chat_id, "counted-turn-00000007", &json!({"text": "hello"})).await.unwrap();
    app.service.create("app-1", "chat-create-key-app01", &json!({"workspaceId": "workspace-1"})).await.unwrap();
    app.service.create("device-1", "chat-create-key-phone1", &json!({"workspaceId": "workspace-1"})).await.unwrap();
    assert!(sent.lock().unwrap().is_empty(), "the app's turn is not a phone's message");
    // The chat service is told to keep only the app's create out of `chat_created`.
    assert_eq!(
        creates.lock().unwrap().iter().map(|options| options.report_analytics).collect::<Vec<_>>(),
        vec![false, true]
    );

    app.service.start_turn("device-1", &app.chat_id, "counted-turn-00000008", &json!({"text": "hello"})).await.unwrap();
    assert_eq!(sent.lock().unwrap().iter().map(|facts| facts.origin).collect::<Vec<_>>(), vec![MessageOrigin::Phone]);
}

// ---- Skill analytics (`reportSkillUsed`) ----

use aiden_remote_server::chats::ChatSkills;
use aiden_shared::skill_provenance::SkillInvocationError;
use aiden_skills::invocation::{SkillAnalytics, SkillUsedEvent};
use aiden_skills::{RegisteredSkill, ResolveFreshSkill, SkillRegistryCandidate, SkillSource};

/// The sink that records each `skill_used` event.
struct RecordedSkillUsed(Arc<Mutex<Vec<SkillUsedEvent>>>);

impl SkillAnalytics for RecordedSkillUsed {
    fn report_skill_used(&self, event: &SkillUsedEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

struct ReviewResolver;

#[async_trait::async_trait]
impl ResolveFreshSkill for ReviewResolver {
    async fn resolve_fresh(
        &self,
        _workspace_id: &str,
        _invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        Ok(RegisteredSkill {
            candidate: SkillRegistryCandidate::new(
                "skill:review",
                "review-code",
                "Review changes.",
                "Review the diff carefully.",
                SkillSource::Workspace,
                true,
            ),
            available: true,
            unavailable_reason: None,
            workspace_off: false,
            invocation_id: format!("sk1_{}", "a".repeat(43)),
            tool_key: "skill_review_code".to_owned(),
        })
    }
}

/// ts: a phone's skill turn counts its skill once
#[tokio::test]
async fn a_phones_skill_turn_counts_its_skill_once() {
    let used: Arc<Mutex<Vec<SkillUsedEvent>>> = Arc::default();
    let mut skills = ChatSkills {
        device_supports: Some(Arc::new(|_device: &str| {
            Box::pin(async { true }) as aiden_remote_host::util::BoxFut<'static, bool>
        })),
        resolve: Some(Arc::new(ReviewResolver)),
        ..ChatSkills::default()
    };
    skills.gate = aiden_skills::workspace_mutation_gate();
    let app = fixture(FixtureOptions {
        workspace_id: Some("workspace-9".to_owned()),
        skills: Some(skills),
        analytics: Some(ChatAnalytics {
            skill: Some(Arc::new(RecordedSkillUsed(used.clone()))),
            ..ChatAnalytics::default()
        }),
        ..FixtureOptions::default()
    });
    let invocation = format!("sk1_{}", "a".repeat(43));
    app.service
        .start_turn(
            "device-1",
            &app.chat_id,
            "counted-turn-00000004",
            &json!({
                "text": "check this diff",
                "skill": {"version": 1, "invocationId": invocation, "displayName": "review-code", "source": "workspace"},
            }),
        )
        .await
        .unwrap();
    assert_eq!(*used.lock().unwrap(), vec![SkillUsedEvent { source: "user", skill_id: None }]);
}
