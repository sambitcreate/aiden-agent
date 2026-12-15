//! port-of: main/services/telegram/telegram-service-core.test.ts
//!
//! The poll loop is a detached task. The mock `getUpdates` serves the configured batches in
//! order; once they are exhausted it either stops the service or parks until it is stopped.

mod harness;

use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, OnceLock};

use aiden_telegram::binding_store::{
    TelegramBotBindingInput, TelegramBotBindingStore, TelegramBotBindingStoreOptions, TelegramBotBindingStorePort,
};
use aiden_telegram::bot_api::{
    TelegramApiError, TelegramButtonStyle, TelegramDocument, TelegramInlineKeyboardButton,
    TelegramInlineKeyboardMarkup, TelegramMessage, TelegramMessageReactionUpdated, TelegramPhotoSize,
    TelegramReactionTypeEmoji, TelegramUpdate, TelegramUser,
};
use aiden_telegram::bot_reply_outbox::{
    AdmitError, AdmitResult, BotReplyOutcome, BotSessionPort, BotSessionSendError, BotSessionSendInput,
    BotSessionSendResult, BotSessionStateKind, BotWhenBusy, TelegramBotIngress, TelegramBotIngressHost,
    TelegramBotMessage, TelegramBotReply, telegram_bot_request_id,
};
use aiden_telegram::controls::TelegramModelChoice;
use aiden_telegram::extension_registry::TelegramVoiceSynthesisResult;
use aiden_telegram::outbound::{TelegramButtonAction, TelegramButtonScope, TelegramButtonStore};
use aiden_telegram::ownership::OwnershipAcquireResult;
use aiden_telegram::queue::{TelegramBotBindingSnapshot, TelegramSkillInvocation};
use aiden_telegram::service_core::{
    DurableBotSessionState, OutboundAttachmentBytes, TelegramPromptCommand, TelegramRunInputRequest,
    TelegramRunInputResult, TelegramServiceConfig, TelegramServiceStatus, telegram_bot_binding_key,
    telegram_compaction_callback,
};
use aiden_telegram::session::{
    CompactChatResult, ContextLifecyclePort, TelegramCompactionResult, create_telegram_lifecycle_adapter,
};
use aiden_telegram::telegram_turn::{TelegramWorkspaceResolution, telegram_chat_id};
use aiden_telegram::types::{PatchField, TelegramRenderingMode, TelegramSettingsPatch, TelegramVoiceMode};
use async_trait::async_trait;
use harness::*;
use pretty_assertions::assert_eq;
use tempfile::TempDir;
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

fn workspace_patch(id: Option<&str>) -> TelegramSettingsPatch {
    TelegramSettingsPatch {
        telegram_workspace_id: PatchField::Set(id.map(str::to_owned)),
        ..TelegramSettingsPatch::default()
    }
}

fn accepted() -> Result<AdmitResult, AdmitError> {
    Ok(AdmitResult { request_id: "r".into(), deduped: false, paused: false })
}

fn rejected(message: &str) -> Result<AdmitResult, AdmitError> {
    Err(AdmitError::Rejected(message.to_owned()))
}

fn voice() -> TelegramVoiceSynthesisResult {
    TelegramVoiceSynthesisResult {
        bytes: vec![1],
        name: Some("voice.ogg".into()),
        mime_type: Some("audio/ogg".into()),
        caption: None,
    }
}

fn reacts(update_id: i64, message_id: i64, emoji: &str) -> TelegramUpdate {
    TelegramUpdate {
        message_reaction: Some(TelegramMessageReactionUpdated {
            chat: private_chat(100),
            message_id,
            user: Some(person(OWNER)),
            old_reaction: Vec::new(),
            new_reaction: vec![TelegramReactionTypeEmoji { reaction_type: "emoji".into(), emoji: emoji.into() }],
            date: 0,
            message_thread_id: None,
        }),
        ..blank_update(update_id)
    }
}

fn menu_message(message_id: i64, text: &str) -> TelegramMessage {
    message_from(message_id, bot_user(), text)
}

// ---------------------------------------------------------------------------
// Lifecycle
// ---------------------------------------------------------------------------

/// ts: Connect fails and stays saved as off when another process owns polling
#[tokio::test]
async fn connect_fails_when_another_process_owns_polling() {
    let h = harness(Options {
        enabled: false,
        ownership: OwnershipAcquireResult { acquired: false, recovered: false, owner_pid: Some(4242) },
        ..Options::default()
    });

    let cause = h.service.set_enabled(true).await.unwrap_err();

    assert!(cause.contains("already owned by process 4242"), "{cause}");
    assert!(!h.config.state().enabled);
    assert_eq!(h.api.count("getMe"), 0);
}

/// ts: Connect stops polling again when the on setting cannot be saved
#[tokio::test]
async fn connect_stops_polling_when_the_setting_cannot_be_saved() {
    let h = harness(Options { enabled: false, auto_stop: false, delay_after_first_batch: true, ..Options::default() });
    *h.config.fail_settings.lock().unwrap() = Some("disk full".into());

    assert_eq!(h.service.set_enabled(true).await.unwrap_err(), "disk full");

    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Disabled);
}

/// ts: Connect starts polling and saves the bridge as on
#[tokio::test]
async fn connect_starts_polling_and_saves_the_bridge_as_on() {
    let h = harness(Options { enabled: false, auto_stop: false, delay_after_first_batch: true, ..Options::default() });

    h.service.set_enabled(true).await.unwrap();

    assert!(h.config.state().enabled);
    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Polling);
}

/// ts: Disconnect fails when the running Telegram turn cannot be stopped, with polling off
#[tokio::test]
async fn disconnect_fails_when_the_running_turn_cannot_be_stopped() {
    let h = harness(Options {
        auto_stop: false,
        pending_turn: true,
        delay_after_first_batch: true,
        batches: vec![vec![says(1, 1, "long job")]],
        abort_chat: Some(hook(|_| async { Err("The running turn did not stop in time.".to_owned()) })),
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1).await;

    let cause = h.service.set_enabled(false).await.unwrap_err();

    assert!(cause.contains("did not stop in time"), "{cause}");
    assert!(!h.config.state().enabled);
    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Disabled);
    h.turn.complete_pending_turn();
}

/// ts: Disconnect ends the running Telegram turn and succeeds
#[tokio::test]
async fn disconnect_ends_the_running_turn() {
    let stopped = shared::<Vec<String>>();
    let running = Arc::new(OnceLock::<Arc<TurnMock>>::new());
    let h = harness(Options {
        auto_stop: false,
        pending_turn: true,
        delay_after_first_batch: true,
        batches: vec![vec![says(1, 1, "long job")]],
        abort_chat: Some(hook({
            let (stopped, running) = (stopped.clone(), running.clone());
            move |chat_id| {
                stopped.lock().unwrap().push(chat_id);
                running.get().unwrap().complete_pending_turn();
                async { Ok(()) }
            }
        })),
        ..Options::default()
    });
    assert!(running.set(h.turn.clone()).is_ok());
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1).await;

    h.service.set_enabled(false).await.unwrap();

    assert_eq!(read(&stopped).len(), 1);
    assert!(!h.config.state().enabled);
}

/// ts: start() is a no-op when the bridge is not enabled (status stays disabled)
#[tokio::test]
async fn start_is_a_no_op_when_not_enabled() {
    let h = harness(Options { enabled: false, allowed_user_id: None, ..Options::default() });

    h.service.start().await.unwrap();
    settle().await;

    assert_eq!(h.api.methods(), Vec::<String>::new(), "neither getMe nor getUpdates is called");
    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Disabled);
}

/// ts: start() begins polling when enabled with a token (getMe then getUpdates)
#[tokio::test]
async fn start_begins_polling_when_enabled_with_a_token() {
    let h = harness(Options { allowed_user_id: None, ..Options::default() });

    h.service.start().await.unwrap();
    wait_for(|| h.api.count("getMe") >= 1 && h.api.count("getUpdates") >= 1).await;

    let methods = h.api.methods();
    let first = |method: &str| methods.iter().position(|m| m == method).unwrap();
    assert!(first("getMe") < first("getUpdates"), "getMe precedes getUpdates");
    assert_eq!(h.service.get_status().bot_username.as_deref(), Some("aiden_bot"));
}

/// ts: stop() halts polling and clears the queue
#[tokio::test]
async fn stop_halts_polling_and_clears_the_queue() {
    let h = harness(Options {
        batches: vec![vec![says(1, 10, "first"), says(2, 11, "second")]],
        auto_stop: false,
        pending_turn: true,
        ..Options::default()
    });

    h.service.start().await.unwrap();
    // First message dispatches and hangs (pending turn); second is gated behind it.
    wait_for(|| h.service.is_active() && h.service.queue_size() >= 1).await;
    assert!(h.api.count("getMe") >= 1 && h.api.count("getUpdates") >= 1, "polling had begun");

    h.service.stop();

    assert_eq!(h.service.queue_size(), 0, "queue cleared");
    // stop() must not reset the in-flight turn, or a concurrent dispatch on the same chat would be allowed.
    assert!(h.service.is_active(), "in-flight turn still tracked as active");
    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Disabled);
}

/// ts: stop() clears a failed start, so an off bridge no longer reads as failed
#[tokio::test]
async fn stop_clears_a_failed_start() {
    let h = harness(Options { allowed_user_id: None, auto_stop: false, ..Options::default() });
    h.api.fails("getMe", "401: Unauthorized");

    h.service.start().await.unwrap();
    wait_for(|| h.service.get_status().last_error.as_deref() == Some("401: Unauthorized")).await;
    assert_eq!(h.released.load(Ordering::SeqCst), 1, "a failed session gives its lease back");

    h.service.stop();

    assert_eq!(h.service.get_status().last_error, None);
}

/// Hold `getMe` until the returned handle releases its failure.
fn held_bot_check(h: &Harness) -> (Arc<Notify>, Shared<Option<CancellationToken>>) {
    let (fail, signal) = (Arc::new(Notify::new()), shared::<Option<CancellationToken>>());
    h.api.on("getMe", {
        let (fail, signal) = (fail.clone(), signal.clone());
        move |(_, options)| {
            *signal.lock().unwrap() = options.cancel;
            let fail = fail.clone();
            async move {
                fail.notified().await;
                Some(Err(TelegramApiError::transport("401: Unauthorized")))
            }
        }
    });
    (fail, signal)
}

/// ts: a bot check that fails after stop() leaves the stopped bridge clean
#[tokio::test]
async fn a_bot_check_that_fails_after_stop_leaves_the_bridge_clean() {
    let h = harness(Options { allowed_user_id: None, auto_stop: false, ..Options::default() });
    let (fail, signal) = held_bot_check(&h);

    h.service.start().await.unwrap();
    wait_for(|| signal.lock().unwrap().is_some()).await;
    h.service.stop();
    assert!(read(&signal).unwrap().is_cancelled(), "stop() cancels the request in flight");
    fail.notify_one();
    settle().await;

    assert_eq!(h.service.get_status().last_error, None);
    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Disabled);
}

/// ts: a stale bot check cannot end the session that replaced it
#[tokio::test]
async fn a_stale_bot_check_cannot_end_its_replacement() {
    let h = harness(Options { allowed_user_id: None, auto_stop: false, ..Options::default() });
    let (fail, signal) = held_bot_check(&h);

    h.service.connect().await.unwrap();
    wait_for(|| signal.lock().unwrap().is_some()).await;
    h.service.stop();
    h.api.restore("getMe");
    h.service.connect().await.unwrap();
    wait_for(|| h.service.get_status().bot_username.as_deref() == Some("aiden_bot")).await;
    fail.notify_one();
    settle().await;

    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Polling);
    assert_eq!(h.service.get_status().last_error, None);
}

/// ts: a reconnect forgets the bot that answered last time until the new check passes
#[tokio::test]
async fn a_reconnect_forgets_the_previous_bot() {
    let h = harness(Options { allowed_user_id: None, auto_stop: false, ..Options::default() });
    h.service.start().await.unwrap();
    wait_for(|| h.service.get_status().bot_username.as_deref() == Some("aiden_bot")).await;
    h.service.stop();

    h.api.fails("getMe", "401: Unauthorized");
    h.service.start().await.unwrap();
    wait_for(|| h.service.get_status().last_error.as_deref() == Some("401: Unauthorized")).await;

    assert_eq!(h.service.get_status().bot_username, None);
}

/// ts: connect() throws when no bot token is configured
#[tokio::test]
async fn connect_throws_without_a_token() {
    let h = harness(Options { has_token: false, allowed_user_id: None, ..Options::default() });

    assert!(h.service.connect().await.unwrap_err().contains("Cannot connect without a bot token"));
    settle().await;

    assert_eq!(h.api.methods(), Vec::<String>::new(), "no polling attempted");
    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Disabled);
}

/// ts: disconnect() clears polling and resets the persisted offset
#[tokio::test]
async fn disconnect_clears_polling_and_resets_the_offset() {
    let h = harness(Options { allowed_user_id: None, auto_stop: false, ..Options::default() });
    h.service.start().await.unwrap();
    wait_for(|| h.service.get_status().bot_username.as_deref() == Some("aiden_bot")).await;

    h.service.disconnect().await.unwrap();

    assert_eq!(h.config.clear_offset_calls.load(Ordering::SeqCst), 1, "offset cleared on disconnect");
    assert_eq!(h.service.get_status().status, TelegramServiceStatus::Disabled);
}

// ---------------------------------------------------------------------------
// Authorization / pairing
// ---------------------------------------------------------------------------

/// ts: first message from a non-bot user pairs the owner (sets telegramAllowedUserId)
#[tokio::test]
async fn first_message_from_a_person_pairs_the_owner() {
    let h = harness(Options {
        allowed_user_id: None,
        batches: vec![vec![update(1, message_from(10, person(777), "hi"))]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("paired")).await;

    let paired =
        TelegramSettingsPatch { telegram_allowed_user_id: PatchField::some(777), ..TelegramSettingsPatch::default() };
    assert_eq!(h.config.patches()[0], paired);
    assert_eq!(h.config.state().settings.telegram_allowed_user_id, Some(777));
}

/// ts: unhealthy binding authority blocks both pairing and ordinary Telegram fallback
#[tokio::test]
async fn unhealthy_binding_authority_blocks_pairing_and_fallback() {
    for allowed_user_id in [None, Some(OWNER)] {
        let h = harness(Options {
            allowed_user_id,
            unhealthy_store: Some(
                "Telegram routing data is unavailable. Open Aiden on your computer to repair it.".into(),
            ),
            batches: vec![vec![says(1, 10, "must not fall back")]],
            ..Options::default()
        });

        h.service.start().await.unwrap();
        wait_for(|| h.api.said("Telegram routing data is unavailable")).await;
        settle().await;

        assert_eq!(h.turn.starts(), 0);
        assert_eq!(h.service.queue_size(), 0);
        assert_eq!(h.config.state().settings.telegram_allowed_user_id, allowed_user_id);
        assert_eq!(h.config.patches(), vec![]);
    }
}

/// ts: messages from a user other than the paired owner are ignored
#[tokio::test]
async fn messages_from_strangers_are_ignored() {
    let h = harness(Options {
        batches: vec![vec![update(1, message_from(10, person(999), "let me in"))]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.logs.warned("999")).await;
    settle().await;

    assert_eq!(h.turn.starts(), 0, "no LLM turn started");
    assert_eq!(h.service.queue_size(), 0, "nothing enqueued");
    assert_eq!(h.api.sent(), vec![], "no reply sent");
}

// ---------------------------------------------------------------------------
// Control commands
// ---------------------------------------------------------------------------

/// ts: /start opens the operator menu and starts no LLM turn
#[tokio::test]
async fn start_command_opens_the_operator_menu() {
    let h = harness(Options { batches: vec![vec![says(1, 10, "/start")]], ..Options::default() });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Aiden Telegram Agent")).await;
    settle().await;

    assert_eq!(h.turn.starts(), 0, "no LLM turn for /start");
    assert_eq!(h.service.queue_size(), 0, "command not enqueued");
    let menu = h.api.message_with("Aiden Telegram Agent");
    assert_eq!(menu.parse_mode.as_deref(), Some("HTML"), "operator menu uses Telegram HTML");
    assert!(menu.text.contains("Queue:"));
}

fn two_workspaces() -> Vec<aiden_telegram::controls::TelegramWorkspaceChoice> {
    vec![workspace("aiden", "Aiden", "/tmp/aiden"), workspace("notes", "Notes", "/tmp/notes")]
}

/// ts: /workspace lists configured folders without creating a turn
#[tokio::test]
async fn workspace_lists_configured_folders() {
    let h = harness(Options {
        workspaces: two_workspaces(),
        batches: vec![vec![says(1, 10, "/workspace")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Aiden")).await;
    settle().await;

    let reply = h.api.message_with("Aiden").text;
    for line in ["1. Aiden", "2. Notes", "/workspace &lt;number&gt;"] {
        assert!(reply.contains(line), "{line} is in {reply}");
    }
    assert_eq!(h.turn.starts(), 0, "workspace command is never an LLM prompt");
}

fn in_notes() -> Options {
    let mut options = Options { workspaces: vec![workspace("notes", "Notes", "/tmp/notes")], ..Options::default() };
    options.settings.telegram_workspace_id = Some("notes".into());
    options
}

/// ts: /workspace identifies the currently selected workspace
#[tokio::test]
async fn workspace_identifies_the_selected_workspace() {
    let h = harness(Options { batches: vec![vec![says(1, 10, "/workspace")]], ..in_notes() });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Current: Notes")).await;
}

/// ts: /workspace number persists the selected configured workspace
#[tokio::test]
async fn workspace_number_persists_the_selection() {
    let h = harness(Options {
        workspaces: two_workspaces(),
        batches: vec![vec![says(1, 10, "/workspace 2")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Notes")).await;
    settle().await;

    assert_eq!(h.config.patches(), vec![workspace_patch(Some("notes"))]);
    assert_eq!(h.config.state().settings.telegram_workspace_id.as_deref(), Some("notes"));
    assert_eq!(h.turn.starts(), 0, "workspace command is never an LLM prompt");
}

/// ts: /workspace selection scopes the following Telegram prompt
#[tokio::test]
async fn workspace_selection_scopes_the_following_prompt() {
    let h = harness(Options {
        workspaces: vec![workspace("notes", "Notes", "/tmp/notes")],
        batches: vec![vec![says(1, 10, "/workspace notes"), says(2, 11, "list files")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Mock reply")).await;

    let created = CreatedChat { id: "telegram-42-notes".into(), workspace_id: Some("notes".into()), bot_id: None };
    assert_eq!(h.turn.created(), vec![created]);
    let started = &h.turn.started()[0];
    assert_eq!(started.chat_id, "telegram-42-notes");
    assert_eq!(started.workspace_id.as_deref(), Some("notes"));
    assert_eq!(started.mode.as_deref(), Some("assistant-automation"));
}

/// ts: /workspace preserves consecutive spaces in an exact workspace name
#[tokio::test]
async fn workspace_preserves_consecutive_spaces() {
    let h = harness(Options {
        workspaces: vec![workspace("team-notes", "Team  Notes", "/tmp/team-notes")],
        batches: vec![vec![says(1, 10, "/workspace Team  Notes")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Telegram workspace set to Team  Notes.")).await;
    settle().await;

    assert_eq!(h.config.patches(), vec![workspace_patch(Some("team-notes"))]);
    assert_eq!(h.turn.starts(), 0, "workspace command is never an LLM prompt");
}

/// ts: /workspace rejects a case-mismatched workspace name
#[tokio::test]
async fn workspace_rejects_a_case_mismatched_name() {
    let h = harness(Options {
        workspaces: vec![workspace("workspace-notes", "Notes", "/tmp/notes")],
        batches: vec![vec![says(1, 10, "/workspace notes")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Workspace \"notes\" was not found.")).await;
    settle().await;

    assert_eq!(h.config.patches(), vec![]);
    assert_eq!(h.turn.starts(), 0, "workspace command is never an LLM prompt");
}

/// ts: queued prompts retain the workspace selection present at receipt
#[tokio::test]
async fn queued_prompts_retain_their_workspace() {
    let h = harness(Options {
        pending_turn: true,
        workspaces: vec![workspace("notes", "Notes", "/tmp/notes")],
        batches: vec![vec![says(1, 10, "first prompt"), says(2, 11, "queued prompt")]],
        auto_stop: false,
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1).await;
    h.config.set_settings(workspace_patch(Some("notes"))).await.unwrap();
    h.turn.complete_pending_turn();
    wait_for(|| h.turn.starts() == 2).await;

    let routes: Vec<_> = h.turn.started().into_iter().map(|params| (params.workspace_id, params.mode)).collect();
    assert_eq!(routes, vec![(None, Some("assistant-unattended".to_owned())); 2]);
}

/// ts: /workspace off restores assistant-only mode
#[tokio::test]
async fn workspace_off_restores_assistant_only_mode() {
    let h = harness(Options { batches: vec![vec![says(1, 10, "/workspace off")]], ..in_notes() });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("assistant-only mode")).await;
    settle().await;

    assert_eq!(h.config.patches(), vec![workspace_patch(None)]);
    assert_eq!(h.config.state().settings.telegram_workspace_id, None);
    assert_eq!(h.turn.starts(), 0, "workspace command is never an LLM prompt");
}

/// ts: /status replies with bridge status info
#[tokio::test]
async fn status_replies_with_bridge_status() {
    let h = harness(Options { batches: vec![vec![says(1, 10, "/status")]], ..Options::default() });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("<b>Bot:</b>")).await;

    let status = h.api.message_with("<b>Bot:</b>").text;
    for line in ["<b>Bot:</b> @aiden_bot", "<b>Paired owner:</b> <code>42</code>", "<b>Queue:</b>"] {
        assert!(status.contains(line), "{line} is in {status}");
    }
}

// ---------------------------------------------------------------------------
// Turn dispatch
// ---------------------------------------------------------------------------

/// ts: a text message from the owner is dispatched as a headless turn and replied
#[tokio::test]
async fn a_text_message_is_dispatched_and_replied() {
    let h = harness(Options {
        batches: vec![vec![says(1, 10, "hello there")]],
        reply: "Hi from Aiden".into(),
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Hi from Aiden")).await;
    settle().await;

    assert_eq!(h.turn.starts(), 1, "exactly one turn dispatched");
    assert_eq!(h.service.queue_size(), 0, "queue drained after dispatch");
    assert!(!h.service.is_active(), "turn settled");
    let reply = h.api.message_with("Hi from Aiden");
    assert_eq!(reply.parse_mode.as_deref(), Some("HTML"), "reply delivered as Telegram HTML");
    assert!(reply.disable_preview, "link preview disabled");
}

/// ts: always voice mode intercepts automatic text and falls back only when synthesis fails
#[tokio::test]
async fn always_voice_mode_falls_back_only_when_synthesis_fails() {
    let voiced = harness(
        Options {
            batches: vec![vec![says(1, 10, "Speak")]],
            synthesize_voice: Some(hook(|_| async { Ok(Some(voice())) })),
            ..Options::default()
        }
        .rich_voice(TelegramVoiceMode::Always),
    );
    voiced.service.start().await.unwrap();
    wait_for(|| voiced.api.voices.lock().unwrap().len() == 1).await;
    settle().await;
    assert_eq!(voiced.api.count("sendRichMessage"), 0);

    let fallback = harness(
        Options {
            batches: vec![vec![says(1, 10, "Speak")]],
            synthesize_voice: Some(hook(|_| async { Ok(None) })),
            ..Options::default()
        }
        .rich_voice(TelegramVoiceMode::Always),
    );
    fallback.service.start().await.unwrap();
    wait_for(|| fallback.api.count("sendRichMessage") == 1).await;
    settle().await;
    assert_eq!(fallback.api.voices.lock().unwrap().len(), 0);
}

/// ts: a scoped Telegram prompt uses an isolated project chat
#[tokio::test]
async fn a_scoped_prompt_uses_an_isolated_project_chat() {
    let h = harness(Options {
        workspace: Some(TelegramWorkspaceResolution::Project { workspace_id: "workspace-a".into() }),
        batches: vec![vec![says(1, 10, "list files")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Mock reply")).await;

    let created =
        CreatedChat { id: "telegram-42-workspace-a".into(), workspace_id: Some("workspace-a".into()), bot_id: None };
    assert_eq!(h.turn.created(), vec![created]);
    let started = &h.turn.started()[0];
    assert_eq!(started.chat_id, "telegram-42-workspace-a");
    assert_eq!(started.workspace_id.as_deref(), Some("workspace-a"));
    assert_eq!(started.mode.as_deref(), Some("assistant-automation"));
}

/// ts: bot-bound Telegram turns use the profile/bot backing chat and normal Pi mode
#[tokio::test]
async fn bot_bound_turns_use_the_backing_chat_and_normal_mode() {
    let h = harness(Options {
        resolve_bot_binding: Some(hook(|input: aiden_telegram::service_core::TelegramBotBindingLookup| async move {
            Ok((input.profile == "work").then(durable_binding))
        })),
        workspaces: vec![workspace("work", "Work", "/work")],
        batches: vec![vec![says(1, 10, "bot prompt")]],
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Mock reply")).await;

    assert_eq!(h.turn.created(), vec![]);
    let started = &h.turn.started()[0];
    assert_eq!(started.chat_id, "telegram-work-bot-a");
    assert_eq!(started.workspace_id.as_deref(), Some("bot-home-a"));
    assert_eq!(started.mode, None);
}

// ---------------------------------------------------------------------------
// Durable Bot ingress
// ---------------------------------------------------------------------------

/// ts: a Bot-bound message is admitted to the durable Bot session before the offset advances
#[tokio::test]
async fn a_bot_message_is_admitted_before_the_offset_advances() {
    let admitted = shared::<Vec<TelegramBotMessage>>();
    let gate = Arc::new(Notify::new());
    let h = harness(Options {
        batches: vec![vec![says(7, 10, "plan dinner")]],
        bot_ingress: Some(hook({
            let (admitted, gate) = (admitted.clone(), gate.clone());
            move |message| {
                admitted.lock().unwrap().push(message);
                let gate = gate.clone();
                async move {
                    gate.notified().await;
                    accepted()
                }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| admitted.lock().unwrap().len() == 1).await;
    settle().await;
    assert_eq!(h.config.persist_calls(), 0, "the offset waits for durable admission");
    gate.notify_one();
    wait_for(|| h.config.persist_calls() == 1).await;
    settle().await;

    let message = read(&admitted).remove(0);
    assert_eq!((message.bot_id.as_str(), message.text.as_str()), ("bot-a", "plan dinner"));
    assert_eq!(h.config.offsets.lock().unwrap()[..], [8], "the resume offset follows the admitted update");
    assert_eq!(h.turn.starts(), 0, "the legacy turn path is not used");
}

/// ts: a Bot message whose admission fails keeps the offset so Telegram redelivers it
#[tokio::test]
async fn a_bot_message_whose_admission_fails_keeps_the_offset() {
    let attempts = shared::<usize>();
    let h = harness(Options {
        batches: vec![vec![says(7, 10, "plan dinner")]],
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |_| {
                bump(&attempts);
                async { rejected("Bots are open in another Aiden window.") }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| read(&attempts) == 1 && !h.logs.errors().is_empty()).await;
    settle().await;
    assert_eq!(h.config.persist_calls(), 0);
}

/// ts: a Bot message that keeps failing is retried with a growing pause, not in a hot loop
#[tokio::test]
async fn a_failing_bot_message_is_retried_with_a_growing_pause() {
    let attempts = shared::<usize>();
    let h = harness(Options {
        // Telegram redelivers the same update on every poll while it stays unacknowledged.
        batches: vec![vec![says(7, 10, "plan dinner")]; 3],
        auto_stop: false,
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |_| {
                bump(&attempts);
                async { rejected("Bots are open in another Aiden window.") }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.count("getUpdates") == 4).await;
    h.service.stop();

    assert_eq!(read(&attempts), 3, "each redelivery is retried once");
    assert_eq!(h.pauses(), vec![3_000, 6_000, 12_000], "every failed attempt waits longer before the next poll");
    assert_eq!(h.config.persist_calls(), 0, "the offset is kept so Telegram redelivers");
    assert_eq!(h.api.sent(), vec![], "no error is sent while the failure may still be transient");
}

/// ts: a Bot message that fails the same way on every redelivery is reported to the chat and skipped
#[tokio::test]
async fn a_poison_bot_message_is_reported_and_skipped() {
    let attempts = shared::<usize>();
    let admitted = shared::<Vec<String>>();
    let poison = says(7, 10, "plan dinner");
    let mut batches = vec![vec![poison.clone()]; 5];
    batches.push(vec![poison, says(8, 11, "plan lunch")]);
    let h = harness(Options {
        batches,
        bot_ingress: Some(hook({
            let (attempts, admitted) = (attempts.clone(), admitted.clone());
            move |message: TelegramBotMessage| {
                let poison = message.text == "plan dinner";
                if poison {
                    bump(&attempts);
                } else {
                    admitted.lock().unwrap().push(message.text);
                }
                async move { if poison { rejected("The Bot's storage is unreadable.") } else { accepted() } }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| admitted.lock().unwrap().len() == 1 && h.config.persist_calls() >= 2).await;

    assert_eq!(read(&attempts), 5, "the poison update is given a bounded number of attempts");
    assert_eq!(h.told(), vec!["⚠️ Error: The Bot's storage is unreadable."]);
    assert_eq!(read(&admitted), vec!["plan lunch"], "later updates on the profile are no longer blocked");
}

/// ts: a Bot turn accepted before its reply row could be written is never skipped at the retry cutoff
#[tokio::test]
async fn an_accepted_bot_turn_is_never_skipped_at_the_cutoff() {
    let attempts = shared::<usize>();
    let h = harness(Options {
        batches: vec![vec![says(7, 10, "plan dinner")]; 7],
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |_| {
                let failing = bump(&attempts) <= 6;
                async move {
                    if failing {
                        Err(AdmitError::AdmittedUnrecorded("ENOSPC: no space left on device".into()))
                    } else {
                        accepted()
                    }
                }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| read(&attempts) == 7 && h.config.persist_calls() >= 1).await;

    assert_eq!(h.told(), Vec::<String>::new(), "no error is sent for a turn the Bot already accepted");
    assert_eq!(h.pauses(), vec![3_000, 6_000, 12_000, 24_000, 48_000, 60_000], "the pause stops growing at a minute");
}

type SendScript = Box<dyn Fn(usize) -> Result<BotSessionSendResult, BotSessionSendError> + Send + Sync>;

/// A Bot session scripted by its send count.
struct ScriptedSession {
    sends: Shared<usize>,
    send: SendScript,
}

#[async_trait]
impl BotSessionPort for ScriptedSession {
    async fn send(
        &self,
        _bot_id: &str,
        _input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        (self.send)(bump(&self.sends))
    }
    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        Ok(BotReplyOutcome::Completed { text: "Pasta.".into() })
    }
}

struct Deliveries(Shared<Vec<TelegramBotReply>>);

#[async_trait]
impl TelegramBotIngressHost for Deliveries {
    async fn deliver(&self, reply: TelegramBotReply) -> Result<(), String> {
        self.0.lock().unwrap().push(reply);
        Ok(())
    }
    async fn bot_name(&self, _bot_id: &str) -> Option<String> {
        Some("Ada".into())
    }
}

/// ts: an accepted Bot turn stays unskippable when later redeliveries fail on the outbox read instead
#[tokio::test]
async fn an_accepted_bot_turn_stays_unskippable_when_the_outbox_read_fails() {
    let dir = TempDir::new().unwrap();
    let outbox = dir.path().join("outbox.json");
    let delivered = shared::<Vec<TelegramBotReply>>();
    let ingress = TelegramBotIngress::new(
        outbox.clone(),
        Arc::new(ScriptedSession {
            sends: shared(),
            send: Box::new({
                let outbox = outbox.clone();
                move |sends| {
                    // The session accepts the turn, then the outbox path breaks and stays broken.
                    if sends == 1 {
                        std::fs::create_dir(&outbox).unwrap();
                    }
                    Ok(BotSessionSendResult { submission_id: "77".into(), deduped: sends > 1 })
                }
            }),
        }),
        Arc::new(Deliveries(delivered.clone())),
        None,
    );
    let attempts = shared::<usize>();
    let h = harness(Options {
        batches: vec![vec![says(7, 10, "plan dinner")]; 8],
        bot_ingress: Some(hook({
            let (attempts, ingress, outbox) = (attempts.clone(), ingress.clone(), outbox.clone());
            move |message| {
                // Storage recovers only after the retry cutoff has passed.
                if bump(&attempts) == 8 {
                    std::fs::remove_dir_all(&outbox).unwrap();
                }
                let ingress = ingress.clone();
                async move { ingress.admit(message).await }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| delivered.lock().unwrap().len() == 1).await;

    assert_eq!(read(&attempts), 8, "the update is redelivered past the cutoff until its row is written");
    assert!(!h.told().iter().any(|text| text.starts_with("⚠️")), "no error is sent for a turn the Bot accepted");
    assert_eq!(read(&delivered)[0].text, "Pasta.");
    h.service.stop();
    ingress.stop();
    ingress.idle().await;
}

/// ts: a Bot that cannot take messages at all is told once and the update is not redelivered
#[tokio::test]
async fn a_bot_that_cannot_take_messages_is_reported_once() {
    let attempts = shared::<usize>();
    let h = harness(Options {
        batches: vec![vec![says(7, 10, "plan dinner")]],
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |_| {
                bump(&attempts);
                async {
                    Err(AdmitError::Session {
                        reason: "needs_model".into(),
                        message: "This Bot needs an AI model.".into(),
                    })
                }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 1).await;

    assert_eq!(read(&attempts), 1, "a Bot without a model is not retried");
    assert_eq!(h.told(), vec!["⚠️ Error: This Bot needs an AI model."]);
}

/// ts: a message to a paused Bot is answered with its one line, consumed once, and shows no typing
#[tokio::test]
async fn a_paused_bot_answers_with_its_one_line() {
    let dir = TempDir::new().unwrap();
    let delivered = shared::<Vec<TelegramBotReply>>();
    let sends = shared::<usize>();
    let ingress = TelegramBotIngress::new(
        dir.path().join("outbox.json"),
        Arc::new(ScriptedSession {
            sends: sends.clone(),
            send: Box::new(|_| Err(BotSessionSendError::PausedByPerson)),
        }),
        Arc::new(Deliveries(delivered.clone())),
        None,
    );
    let h = harness(Options {
        batches: vec![vec![says(7, 10, "plan dinner")]],
        bot_ingress: Some(hook({
            let ingress = ingress.clone();
            move |message| {
                let ingress = ingress.clone();
                async move { ingress.admit(message).await }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 1).await;
    settle().await;

    assert_eq!(read(&sends), 1, "the update is not redelivered");
    let lines: Vec<_> = read(&delivered).into_iter().map(|reply| reply.text).collect();
    assert_eq!(lines, vec!["Ada is paused. Resume it in Aiden to continue."]);
    assert!(!h.told().iter().any(|text| text.starts_with("⚠️")), "a pause is not an error");
    assert_eq!(h.api.count("sendChatAction"), 0, "a paused Bot is not typing");
    assert_eq!(ingress.rows().await.unwrap(), vec![]);
    ingress.stop();
    ingress.idle().await;
}

/// ts: an ordinary unbound route never enters Bot validation or changes fallback routing
#[tokio::test]
async fn an_unbound_route_never_enters_bot_validation() {
    let validations = shared::<usize>();
    let h = harness(Options {
        profile: "work".into(),
        resolve_bot_binding: Some(hook(|_| async { Ok(None) })),
        validate_bot_binding: Some(hook({
            let validations = validations.clone();
            move |_| {
                bump(&validations);
                async { Err("Bot validation must not run for an unbound route.".to_owned()) }
            }
        })),
        batches: vec![vec![says(1, 10, "ordinary prompt")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Mock reply")).await;

    assert_eq!(read(&validations), 0);
    assert_eq!(h.turn.started()[0].chat_id, "telegram-work-42");
    assert_eq!(h.turn.started()[0].mode.as_deref(), Some("assistant-unattended"));
}

/// ts: a persisted Bot binding dispatches in its managed home while retaining its external route
#[tokio::test]
async fn a_persisted_binding_dispatches_in_its_managed_home() {
    let root = TempDir::new().unwrap();
    let mut options = TelegramBotBindingStoreOptions::new(root.path().to_path_buf());
    options.now = Some(Arc::new(|| 100));
    options.create_backing_chat_id = Some(Arc::new(|| "telegram-bot-11111111-1111-4111-8111-111111111111".to_owned()));
    let bindings = Arc::new(TelegramBotBindingStore::new(options));
    let binding = bindings
        .bind(TelegramBotBindingInput {
            bot_id: "bot-a".into(),
            profile: "work".into(),
            chat_id: 100,
            thread_id: None,
            owner_user_id: OWNER,
            workspace_id: "external-work".into(),
            backing_workspace_id: "managed-bot-home".into(),
        })
        .await
        .unwrap();
    let h = harness(Options {
        profile: "work".into(),
        resolve_bot_binding: Some(hook({
            let bindings = bindings.clone();
            move |input: aiden_telegram::service_core::TelegramBotBindingLookup| {
                let bindings = bindings.clone();
                async move {
                    let found = bindings.resolve(&input.profile, input.chat_id, input.thread_id).await?;
                    Ok(found.map(|b| TelegramBotBindingSnapshot {
                        bot_id: b.bot_id,
                        profile: b.profile,
                        chat_id: b.chat_id,
                        thread_id: b.thread_id,
                        owner_user_id: b.owner_user_id,
                        workspace_id: b.workspace_id,
                        backing_workspace_id: b.backing_workspace_id,
                        backing_chat_id: b.backing_chat_id,
                        enabled: Some(b.enabled),
                    }))
                }
            }
        })),
        existing_chats: vec![CreatedChat {
            id: binding.backing_chat_id.clone(),
            workspace_id: Some(binding.backing_workspace_id.clone()),
            bot_id: Some(binding.bot_id.clone()),
        }],
        batches: vec![vec![says(1, 10, "managed prompt")]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Mock reply")).await;

    assert_eq!(binding.workspace_id, "external-work");
    assert_eq!(h.turn.started()[0].workspace_id.as_deref(), Some("managed-bot-home"));
    assert_eq!(h.turn.started()[0].chat_id, binding.backing_chat_id);
}

/// ts: Bot-bound Telegram files carry exact Bot identity into managed-home storage
#[tokio::test]
async fn bot_files_carry_exact_bot_identity_into_storage() {
    let stored = shared::<Vec<(Option<String>, Option<String>, String)>>();
    let mut inbound = message(10, "inspect this file");
    inbound.document = Some(TelegramDocument {
        file_id: "file-1".into(),
        file_unique_id: "unique-file-1".into(),
        file_name: Some("report.pdf".into()),
        mime_type: Some("application/pdf".into()),
        file_size: Some(3),
    });
    let h = harness(Options {
        resolve_bot_binding: bound_to(TelegramBotBindingSnapshot {
            workspace_id: "external-work".into(),
            enabled: Some(true),
            ..durable_binding()
        }),
        store_inbound_file: Some(hook({
            let stored = stored.clone();
            move |(input, workspace_id, bot_id): (aiden_telegram::inbound::StoreInboundFileInput, _, _)| {
                stored.lock().unwrap().push((workspace_id, bot_id, input.name));
                async { Ok("/private/bot-home/.aiden/telegram-inbox/work/report.pdf".to_owned()) }
            }
        })),
        batches: vec![vec![update(1, inbound)]],
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Mock reply")).await;

    assert_eq!(read(&stored), vec![(Some("bot-home-a".into()), Some("bot-a".into()), "report.pdf".into())]);
}

/// ts: bot binding validation rejects archived or missing bot identities before queue admission
#[tokio::test]
async fn binding_validation_rejects_archived_bots_before_the_queue() {
    let h = harness(Options {
        validate_bot_binding: Some(hook(|_| async { Err("This Telegram bot is unavailable or archived.".to_owned()) })),
        batches: vec![vec![says(1, 10, "should not run")]],
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("unavailable or archived")).await;
    settle().await;

    assert_eq!(h.turn.starts(), 0);
    assert_eq!(h.service.queue_size(), 0);
}

/// ts: a binding resolver is never called for group chats or unauthorized users
#[tokio::test]
async fn the_binding_resolver_is_never_called_for_groups_or_strangers() {
    let calls = shared::<usize>();
    let mut group = message(10, "group prompt");
    group.chat.id = -100;
    group.chat.chat_type = "group".into();
    let h = harness(Options {
        resolve_bot_binding: Some(hook({
            let calls = calls.clone();
            move |_| {
                bump(&calls);
                async { Ok(None) }
            }
        })),
        batches: vec![vec![update(1, group), update(2, message_from(11, person(99), "private intruder"))]],
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.service.get_status().status == TelegramServiceStatus::Disabled).await;

    assert_eq!(h.config.persist_calls(), 2, "both updates were handled");
    assert_eq!(read(&calls), 0);
}

/// ts: queued turns retain their captured backing chat when a source is rebound
#[tokio::test]
async fn queued_turns_retain_their_backing_chat_when_rebound() {
    let second = TelegramBotBindingSnapshot {
        backing_workspace_id: "bot-home-b".into(),
        ..binding("bot-b", "telegram-work-bot-b")
    };
    let resolves = shared::<usize>();
    let mut options = Options::bound();
    options.existing_chats.push(CreatedChat {
        id: "telegram-work-bot-b".into(),
        workspace_id: Some("bot-home-b".into()),
        bot_id: Some("bot-b".into()),
    });
    let h = harness(Options {
        pending_turn: true,
        resolve_bot_binding: Some(hook(move |_| {
            let resolved = if bump(&resolves) == 1 { durable_binding() } else { second.clone() };
            async move { Ok(Some(resolved)) }
        })),
        batches: vec![vec![says(1, 10, "first"), says(2, 11, "second")]],
        auto_stop: false,
        ..options
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.service.queue_size() == 1).await;
    h.turn.complete_pending_turn();
    wait_for(|| h.turn.starts() == 2).await;

    assert_eq!(h.turn.created(), vec![]);
    let chats: Vec<_> = h.turn.started().into_iter().map(|params| params.chat_id).collect();
    assert_eq!(chats, vec!["telegram-work-bot-a", "telegram-work-bot-b"]);
}

/// ts: dispatch gate blocks a second turn while one is already active
#[tokio::test]
async fn the_dispatch_gate_blocks_a_second_turn() {
    let h = harness(Options {
        batches: vec![vec![says(1, 10, "first"), says(2, 11, "second")]],
        auto_stop: false,
        pending_turn: true,
        ..Options::default()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.service.is_active() && h.service.queue_size() >= 1).await;
    settle().await;

    assert_eq!(h.turn.starts(), 1, "only the first turn was dispatched");
    assert!(h.service.is_active(), "a turn is active");
    assert_eq!(h.service.queue_size(), 1, "second turn held behind the active turn");
}

/// ts: thumbs-down reaction removes the matching queued prompt
#[tokio::test]
async fn thumbs_down_removes_the_queued_prompt() {
    let h = harness(Options {
        pending_turn: true,
        delay_after_first_batch: true,
        batches: vec![vec![says(1, 10, "active"), says(2, 11, "queued")], vec![reacts(3, 11, "👎")]],
        auto_stop: false,
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Queued prompt removed")).await;
    assert_eq!(h.service.queue_size(), 0);
}

/// ts: reaction shortcut variants normalize variation selectors and promote queued prompts
#[tokio::test]
async fn reactions_normalize_variation_selectors_and_promote() {
    let h = harness(Options {
        pending_turn: true,
        auto_stop: false,
        delay_after_first_batch: true,
        batches: vec![
            vec![says(1, 10, "active"), says(2, 11, "waiting"), says(3, 12, "favorite")],
            vec![reacts(4, 12, "❤️")],
        ],
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("promoted")).await;
    h.turn.complete_pending_turn();
    wait_for(|| h.turn.starts() == 2).await;
    assert_eq!(h.turn.prompts(), vec!["active", "favorite"], "the promoted prompt runs first");
}

/// ts: thread provisioning reports the BotFather capability prerequisite
#[tokio::test]
async fn thread_provisioning_reports_the_botfather_prerequisite() {
    let mut options = Options {
        allowed_user_id: None,
        me: Some(TelegramUser { has_topics_enabled: Some(false), ..bot_user() }),
        ..Options::default()
    };
    options.settings.telegram_threaded_mode = Some(true);
    let h = harness(options);
    h.service.start().await.unwrap();
    assert!(h.service.ensure_threads().await.unwrap_err().contains("BotFather"));
    wait_for(|| h.service.get_status().recent_diagnostics.iter().any(|event| event.message.contains("BotFather")))
        .await;
}

/// ts: reaction updates are offered to registered extension routing first
#[tokio::test]
async fn reactions_are_offered_to_extensions_first() {
    let calls = shared::<usize>();
    let h = harness(Options {
        batches: vec![vec![reacts(1, 10, "👍")]],
        handle_extension_update: Some(hook({
            let calls = calls.clone();
            move |(update, context): (TelegramUpdate, aiden_telegram::service_core::TelegramServiceExtensionContext)| {
                assert!(update.message_reaction.is_some());
                assert_eq!((context.chat_id, context.owner_user_id), (100, OWNER));
                bump(&calls);
                async { Ok(true) }
            }
        })),
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| read(&calls) == 1).await;
}

/// ts: thread messages capture their durable workspace and replies stay in the thread
#[tokio::test]
async fn thread_messages_capture_their_workspace_and_reply_in_the_thread() {
    let mut options = Options {
        workspaces: vec![workspace("project", "Project", "/tmp/project")],
        resolve_thread_workspace: Some(hook(
            |thread_id| async move { Ok((thread_id == 77).then(|| "project".to_owned())) },
        )),
        batches: vec![vec![update(1, in_thread(77, message(10, "inspect")))]],
        ..Options::default()
    };
    options.settings.telegram_rendering = Some(TelegramRenderingMode::Rich);
    let h = harness(options);
    h.service.start().await.unwrap();
    wait_for(|| h.api.count("sendRichMessage") == 1).await;
    assert_eq!(h.turn.started()[0].workspace_id.as_deref(), Some("project"));
    assert_eq!(h.api.bodies("sendRichMessage")[0]["message_thread_id"], 77);
}

/// ts: pairing reset clears queued work and durable thread bindings
#[tokio::test]
async fn pairing_reset_clears_queued_work_and_threads() {
    let cleared = shared::<usize>();
    let h = harness(Options {
        pending_turn: true,
        clear_thread_targets: Some(hook({
            let cleared = cleared.clone();
            move |()| {
                bump(&cleared);
                async { Ok(()) }
            }
        })),
        batches: vec![vec![says(1, 10, "active"), says(2, 11, "queued")]],
        auto_stop: false,
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.service.queue_size() == 1).await;
    h.service.reset_pairing().await.unwrap();
    assert_eq!(read(&cleared), 1);
    assert_eq!(h.service.queue_size(), 0);
    assert_eq!(h.config.state().settings.telegram_allowed_user_id, None);
}

/// ts: offset persistence failure is diagnostic and polling remains live
#[tokio::test]
async fn offset_persistence_failure_is_diagnostic_and_polling_survives() {
    let h = harness(Options {
        batches: vec![vec![says(1, 10, "/help")], vec![says(2, 11, "/help")]],
        ..Options::default()
    });
    let calls = shared::<usize>();
    *h.config.on_persist.lock().unwrap() = Some(hook(move |_| {
        let failing = bump(&calls) == 1;
        async move { if failing { Err("disk unavailable".to_owned()) } else { Ok(()) } }
    }));
    h.service.start().await.unwrap();
    wait_for(|| h.told().iter().filter(|text| text.contains("Aiden Telegram Agent")).count() == 2).await;
    assert!(h.service.get_status().recent_diagnostics.iter().any(|event| event.message.contains("disk unavailable")));
}

/// ts: active-run model switching persists first, aborts safely, and queues a continuation
#[tokio::test]
async fn active_run_model_switching_queues_a_continuation() {
    let choice = TelegramModelChoice {
        provider_id: "next-provider".into(),
        provider_label: "Next".into(),
        model: "next-model".into(),
        model_label: None,
        reasoning: true,
        thinking_levels: None,
    };
    let events = shared::<Vec<String>>();
    let running = Arc::new(OnceLock::<Arc<TurnMock>>::new());
    let h = harness(Options {
        pending_turn: true,
        delay_after_first_batch: true,
        auto_stop: false,
        batches: vec![
            vec![says(1, 10, "long task")],
            vec![taps(2, "model", "model:set:0", menu_message(20, "model menu"))],
        ],
        list_models: Some(hook({
            let choice = choice.clone();
            move |()| {
                let choice = choice.clone();
                async move { Ok(vec![choice]) }
            }
        })),
        apply_model_selection: Some(hook({
            let events = events.clone();
            move |selected| {
                assert_eq!(selected, choice);
                events.lock().unwrap().push("applied".into());
                async { Ok(()) }
            }
        })),
        abort_chat: Some(hook({
            let (events, running) = (events.clone(), running.clone());
            move |_| {
                events.lock().unwrap().push("aborted".into());
                running.get().unwrap().complete_pending_turn();
                async { Ok(()) }
            }
        })),
        ..Options::default()
    });
    assert!(running.set(h.turn.clone()).is_ok());
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 2).await;
    assert_eq!(read(&events), vec!["applied", "aborted"], "the choice is saved before the turn is aborted");
    assert!(h.turn.prompts()[1].contains("Continue the interrupted task using Next/next-model"));
}

/// ts: a stale model callback cannot select a model omitted by the current visible catalog
#[tokio::test]
async fn a_stale_model_callback_cannot_select_a_hidden_model() {
    let applied = shared::<usize>();
    let h = harness(Options {
        batches: vec![vec![taps(1, "hidden-model", "model:set:0", menu_message(20, "model menu"))]],
        list_models: Some(hook(|()| async { Ok(Vec::new()) })),
        apply_model_selection: Some(hook({
            let applied = applied.clone();
            move |_| {
                bump(&applied);
                async { Ok(()) }
            }
        })),
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.api.count("answerCallbackQuery") > 0).await;
    settle().await;
    assert_eq!(read(&applied), 0);
    assert_eq!(h.config.patches(), vec![]);
}

struct CompactingLifecycle(Shared<Vec<(String, String)>>);

#[async_trait]
impl ContextLifecyclePort for CompactingLifecycle {
    async fn compact_chat(&self, chat_id: &str, profile: &str) -> CompactChatResult {
        self.0.lock().unwrap().push((chat_id.to_owned(), profile.to_owned()));
        CompactChatResult::Compacted { tokens_before: 123_456, estimated_tokens_after: 1_000 }
    }
    async fn cancel_chat(&self, _chat_id: &str, _profile: &str) {}
}

/// ts: bound Bot compaction callback targets the immutable canonical backing chat
#[tokio::test]
async fn bound_bot_compaction_targets_the_backing_chat() {
    let compacted = shared::<Vec<(String, String)>>();
    let lifecycle = create_telegram_lifecycle_adapter(Arc::new(CompactingLifecycle(compacted.clone())), "work");
    let bound = TelegramBotBindingSnapshot { enabled: Some(true), ..binding("bot-1", "canonical-bot-chat") };
    let h = harness(Options {
        resolve_bot_binding: bound_to(bound.clone()),
        batches: vec![vec![taps(
            1,
            "compact-bound-bot",
            &telegram_compaction_callback(Some(&bound)),
            menu_message(20, "session menu"),
        )]],
        compact_chat: Some(hook(move |chat_id: String| {
            let lifecycle = lifecycle.clone();
            async move { Ok(lifecycle.compact_chat(&chat_id).await) }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Session compacted from about 123,456 tokens")).await;

    assert_eq!(read(&compacted), vec![("canonical-bot-chat".to_owned(), "work".to_owned())]);
}

/// ts: manual Telegram compaction preserves the shared busy admission result
#[tokio::test]
async fn manual_compaction_preserves_the_busy_result() {
    let compacted = shared::<Vec<String>>();
    let mut options = Options {
        profile: "work".into(),
        batches: vec![vec![taps(1, "compact-busy", "compact:yes", menu_message(20, "session menu"))]],
        compact_chat: Some(hook({
            let compacted = compacted.clone();
            move |chat_id| {
                compacted.lock().unwrap().push(chat_id);
                async {
                    Ok(TelegramCompactionResult {
                        compacted: false,
                        error: Some("Wait for the active turn to finish or abort it first.".into()),
                        tokens_before: None,
                        estimated_tokens_after: None,
                    })
                }
            }
        })),
        ..Options::default()
    };
    options.settings.telegram_workspace_id = Some("workspace-a".into());
    let h = harness(options);

    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Wait for the active turn to finish or abort it first")).await;
    settle().await;

    assert_eq!(read(&compacted), vec![telegram_chat_id(OWNER, Some("workspace-a"), Some("work"))]);
    assert_eq!(h.turn.starts(), 0);
}

// ---------------------------------------------------------------------------
// Skills, final delivery and admission edges
// ---------------------------------------------------------------------------

/// `abortChat` that records the chat and ends the running turn, like the real runtime.
#[derive(Default)]
struct Aborts {
    chats: Shared<Vec<String>>,
    turn: Arc<OnceLock<Arc<TurnMock>>>,
}

impl Aborts {
    fn hook(&self) -> Option<Hook<String, Result<(), String>>> {
        let (chats, turn) = (self.chats.clone(), self.turn.clone());
        Some(hook(move |chat_id| {
            chats.lock().unwrap().push(chat_id);
            turn.get().unwrap().complete_pending_turn();
            async { Ok(()) }
        }))
    }

    fn wire(&self, h: &Harness) {
        assert!(self.turn.set(h.turn.clone()).is_ok());
    }

    fn chats(&self) -> Vec<String> {
        read(&self.chats)
    }
}

/// A running turn that stays open, and one update per later poll.
fn while_running(later: Vec<Vec<TelegramUpdate>>) -> Options {
    let mut batches = vec![vec![says(1, 1, "active")]];
    batches.extend(later);
    Options { batches, pending_turn: true, auto_stop: false, delay_after_first_batch: true, ..Options::default() }
}

/// A durable binding of the `default` profile.
fn default_binding(bot_id: &str, backing_chat_id: &str) -> TelegramBotBindingSnapshot {
    TelegramBotBindingSnapshot {
        profile: "default".into(),
        workspace_id: "home".into(),
        backing_workspace_id: "home".into(),
        ..binding(bot_id, backing_chat_id)
    }
}

fn registered_commands(h: &Harness) -> Vec<String> {
    let last = h.api.bodies("setMyCommands").pop().expect("commands were registered");
    last["commands"].as_array().unwrap().iter().map(|entry| entry["command"].as_str().unwrap().to_owned()).collect()
}

/// ts: a skill queued before global disable is rejected at dispatch and command registration refreshes
#[tokio::test]
async fn a_skill_queued_before_global_disable_is_rejected_at_dispatch() {
    let skills_enabled = Arc::new(Mutex::new(true));
    let validations = shared::<usize>();
    let skill = TelegramSkillInvocation { workspace_id: "project".into(), invocation_id: "opaque-skill".into() };
    let mut options = Options {
        pending_turn: true,
        auto_stop: false,
        workspaces: vec![workspace("project", "Project", "/tmp/project")],
        batches: vec![vec![says(1, 10, "ordinary work"), says(2, 11, "/review inspect the patch")]],
        list_prompt_commands: Some(hook({
            let skills_enabled = skills_enabled.clone();
            move |_| {
                let commands = if read(&skills_enabled) {
                    vec![TelegramPromptCommand {
                        command: "review".into(),
                        description: "Review code".into(),
                        skill_invocation: Some(skill.clone()),
                        ..TelegramPromptCommand::default()
                    }]
                } else {
                    Vec::new()
                };
                async move { Ok(commands) }
            }
        })),
        validate_skill: Some(hook({
            let (skills_enabled, validations) = (skills_enabled.clone(), validations.clone());
            move |_| {
                bump(&validations);
                let enabled = read(&skills_enabled);
                async move { if enabled { Ok(()) } else { Err("Skills are disabled".to_owned()) } }
            }
        })),
        ..Options::default()
    };
    options.settings.telegram_workspace_id = Some("project".into());
    let h = harness(options);

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && h.service.queue_size() == 1).await;
    assert!(registered_commands(&h).contains(&"review".to_owned()));
    *skills_enabled.lock().unwrap() = false;
    h.service.refresh_commands().await;
    assert!(!registered_commands(&h).contains(&"review".to_owned()));
    h.turn.complete_pending_turn();
    wait_for(|| h.api.said("Skills are disabled")).await;
    assert_eq!(read(&validations), 1);
    assert_eq!(h.turn.starts(), 1, "disabled queued skill never starts inference");
    assert_eq!(
        h.turn.appended.load(Ordering::SeqCst),
        1,
        "expanded or disabled skill text never enters visible history"
    );
    *skills_enabled.lock().unwrap() = true;
    h.service.refresh_commands().await;
    assert!(registered_commands(&h).contains(&"review".to_owned()));
}

/// A finished HTML turn whose draft preview was already sent as a message.
fn previewed(draft: &str, reply: &str, inbound: TelegramMessage) -> Options {
    let mut options = Options {
        draft: Some(draft.to_owned()),
        reply: reply.to_owned(),
        batches: vec![vec![update(1, inbound)]],
        ..Options::default()
    };
    options.settings.telegram_draft_previews = Some(true);
    options
}

/// ts: unchanged final HTML draft still delivers remaining chunks and voice actions once
#[tokio::test]
async fn an_unchanged_final_draft_still_delivers_the_rest_once() {
    let reply = "a".repeat(5_000);
    let h = harness(Options {
        synthesize_voice: Some(hook(|_| async { Ok(Some(voice())) })),
        ..previewed(&reply, &format!("{reply}\n<!-- telegram_voice {{\"text\":\"Done\"}} -->"), message(10, "hello"))
    });
    h.api.on("editMessageText", |_| async {
        Some(Err(TelegramApiError::new(
            "Bad Request: message is not modified: specified new message content is exactly the same",
            400,
            None,
        )))
    });

    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1 && !h.service.is_active()).await;

    assert_eq!(h.logs.errors(), vec![]);
    let edited = h.api.edited();
    assert_eq!(edited.len(), 1);
    assert_eq!(edited[0].text, h.api.texts()[0], "final edit matches the persisted preview");
    assert_eq!(h.api.sent().len(), 2, "preview and remaining chunk without a duplicate first chunk");
    assert_eq!(h.api.texts().concat(), reply);
    assert_eq!(h.api.voices.lock().unwrap().len(), 1, "final delivery continues to outbound actions");
}

/// ts: final HTML reply replaces an unavailable preview: ${description}
#[tokio::test]
async fn a_final_reply_replaces_an_unavailable_preview() {
    for description in ["message to edit not found", "message can't be edited"] {
        let inbound = in_thread(17, TelegramMessage { chat: private_chat(123), ..message(10, "hello") });
        let h = harness(previewed(
            "Final answer",
            "Final answer\n<!-- telegram_button {\"label\":\"Next\",\"prompt\":\"Continue\"} -->",
            inbound,
        ));
        h.api.on("editMessageText", move |_| async move {
            Some(Err(TelegramApiError::new(format!("Bad Request: {description}"), 400, None)))
        });

        h.service.start().await.unwrap();
        wait_for(|| h.turn.starts() == 1 && !h.service.is_active()).await;

        assert_eq!(h.logs.errors(), vec![], "{description}");
        assert_eq!(h.api.edited().len(), 1);
        let sent = h.api.sent();
        assert_eq!(sent.len(), 2, "one replacement for the unavailable preview");
        let replacement = &sent[1];
        assert_eq!(replacement.text, "Final answer");
        assert_eq!(replacement.chat_id, 123);
        assert_eq!(replacement.thread_id, Some(17));
        assert_eq!(replacement.parse_mode.as_deref(), Some("HTML"));
        assert!(replacement.disable_preview);
        assert_eq!(replacement.reply_markup, h.api.edited()[0].reply_markup);
        assert_eq!(replacement.reply_markup.as_ref().unwrap().inline_keyboard[0][0].text, "Next");
    }
}

/// ts: final HTML edit does not mask or resend on ${failure.message} (${failure instanceof TelegramApiError ? failure.code : "transport"})
#[tokio::test]
async fn a_failed_final_edit_is_neither_masked_nor_resent() {
    for failure in [
        TelegramApiError::new("Too Many Requests: retry after 10", 429, Some(10)),
        TelegramApiError::new("Bad Request: can't parse entities", 400, None),
        TelegramApiError::new("Internal Server Error", 500, None),
        TelegramApiError::new("message is not modified", 403, None),
        TelegramApiError::transport("message to edit not found"),
    ] {
        let h = harness(previewed("Final answer", "Final answer", message(10, "hello")));
        h.api.on("editMessageText", {
            let failure = failure.clone();
            move |_| {
                let failure = failure.clone();
                async move { Some(Err(failure)) }
            }
        });

        h.service.start().await.unwrap();
        wait_for(|| h.turn.starts() == 1 && !h.service.is_active()).await;

        let errors = h.logs.errors();
        assert_eq!(errors.len(), 1, "{}", failure.message);
        assert_eq!(errors[0].1.as_deref(), Some(failure.message.as_str()));
        assert_eq!(
            h.api.texts().iter().filter(|text| *text == "Final answer").count(),
            1,
            "no speculative resend after uncertain edit failure"
        );
    }
}

/// ts: duplicate Telegram updates admit one prompt
#[tokio::test]
async fn duplicate_updates_admit_one_prompt() {
    let repeated = says(1, 1, "one prompt");
    let h =
        harness(Options { batches: vec![vec![repeated.clone(), repeated]], auto_stop: false, ..Options::default() });
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1).await;
    settle().await;
    assert_eq!(h.turn.appended.load(Ordering::SeqCst), 1);
    assert_eq!(h.turn.starts(), 1);
}

/// A turn whose workspace lookup waits for `gate`, then settles with `outcome`; `/stop` arrives meanwhile.
fn stopped_while_preparing(gate: &CancellationToken, outcome: Result<TelegramWorkspaceResolution, String>) -> Options {
    let gate = gate.clone();
    Options {
        auto_stop: false,
        delay_after_first_batch: true,
        batches: vec![vec![says(1, 1, "work")], vec![says(2, 2, "/stop")]],
        workspace_resolver: Some(hook(move |_| {
            let (gate, outcome) = (gate.clone(), outcome.clone());
            async move {
                gate.cancelled().await;
                outcome
            }
        })),
        ..Options::default()
    }
}

/// ts: Stop cancels a prompt still resolving its workspace
#[tokio::test]
async fn stop_cancels_a_prompt_still_resolving_its_workspace() {
    let gate = CancellationToken::new();
    let h = harness(stopped_while_preparing(&gate, Ok(TelegramWorkspaceResolution::Assistant)));
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("active turn was aborted")).await;
    gate.cancel();
    settle().await;
    assert_eq!(h.turn.starts(), 0);
    assert_eq!(h.turn.appended.load(Ordering::SeqCst), 0);
}

/// ts: Bot /new offers compaction without creating or replacing a chat
#[tokio::test]
async fn bot_new_offers_compaction() {
    let h = harness(Options {
        auto_stop: false,
        resolve_bot_binding: bound_to(default_binding("bot", "forever")),
        batches: vec![vec![says(1, 1, "/new")]],
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("one permanent conversation")).await;
    settle().await;
    assert_eq!(h.turn.created(), vec![]);
    assert_eq!(h.turn.starts(), 0);
}

/// ts: busy admission acknowledges once and bounds a flood without blocking Stop
#[tokio::test]
async fn a_flood_is_bounded_and_never_blocks_stop() {
    let aborts = Aborts::default();
    let flood = (0..21).map(|i| says(i + 2, i + 2, &format!("queued-{i}"))).collect();
    let h = harness(Options { abort_chat: aborts.hook(), ..while_running(vec![flood, vec![says(30, 30, "/stop")]]) });
    aborts.wire(&h);
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Cleared 20 queued")).await;
    assert_eq!(h.api.texts().iter().filter(|text| text.contains("queue is full")).count(), 1);
    assert_eq!(h.turn.starts(), 1);
    assert_eq!(h.service.queue_size(), 0);
}

/// ts: Interrupt runs an accepted replacement after the active turn settles
#[tokio::test]
async fn interrupt_runs_the_replacement_after_the_active_turn() {
    let aborts = Aborts::default();
    let h = harness(Options {
        abort_chat: aborts.hook(),
        ..while_running(vec![vec![says(2, 2, "/interrupt replacement")]])
    });
    aborts.wire(&h);
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 2).await;
    assert_eq!(h.turn.prompts(), vec!["active", "replacement"]);
}

// ---------------------------------------------------------------------------
// /steer
// ---------------------------------------------------------------------------

type SteerHook = Hook<TelegramRunInputRequest, Result<TelegramRunInputResult, String>>;

fn steer_answers(
    calls: &Shared<Vec<TelegramRunInputRequest>>,
    answer: Result<TelegramRunInputResult, String>,
) -> Option<SteerHook> {
    let calls = calls.clone();
    Some(hook(move |request| {
        calls.lock().unwrap().push(request);
        let answer = answer.clone();
        async move { answer }
    }))
}

fn steered() -> Result<TelegramRunInputResult, String> {
    Ok(TelegramRunInputResult { admitted: true, committed: true, reason: None })
}

/// ts: /steer admits guidance into this route's running turn without stopping or queueing it
#[tokio::test]
async fn steer_admits_guidance_into_the_running_turn() {
    let admissions = shared::<Vec<TelegramRunInputRequest>>();
    let aborts = shared::<usize>();
    let h = harness(Options {
        abort_chat: Some(hook({
            let aborts = aborts.clone();
            move |_| {
                bump(&aborts);
                async { Ok(()) }
            }
        })),
        admit_run_input: steer_answers(&admissions, steered()),
        ..while_running(vec![vec![says(2, 2, "/steer  keep it short")]])
    });
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Guidance accepted")).await;
    let (stream_id, owner_document_id) = h.turn.streams.lock().unwrap()[0].clone();
    assert_eq!(
        read(&admissions),
        vec![TelegramRunInputRequest {
            stream_id,
            chat_id: Some(h.turn.started()[0].chat_id.clone()),
            mode: "steer".into(),
            text: "keep it short".into(),
            owner_document_id,
        }]
    );
    assert_eq!(h.service.queue_size(), 0);
    assert_eq!(h.turn.starts(), 1);
    h.turn.complete_pending_turn();
    settle().await;
    assert_eq!(h.turn.starts(), 1, "steered guidance is never replayed as its own turn");
    assert_eq!(read(&aborts), 0, "/steer must never abort the active turn");
}

/// ts: /steer reports ${name} once and never queues or retries it
#[tokio::test]
async fn steer_reports_each_outcome_once() {
    let refused = |reason: &str, committed| {
        Ok(TelegramRunInputResult { admitted: false, committed, reason: Some(reason.to_owned()) })
    };
    for (name, receipt, reply) in [
        ("a committed receipt after the run ended", refused("run_not_active", true), "saved to the conversation"),
        ("a capacity rejection", refused("capacity", false), "maximum pending guidance. Use /queue"),
        ("a cancelled rejection", refused("cancelled", false), "stopping, so it can't take guidance"),
        (
            "an unknown outcome",
            Err("operation outcome requires reconciliation".to_owned()),
            "couldn't confirm the guidance",
        ),
    ] {
        let calls = shared::<Vec<TelegramRunInputRequest>>();
        let h = harness(Options {
            admit_run_input: steer_answers(&calls, receipt),
            ..while_running(vec![vec![says(2, 2, "/steer use tables")]])
        });
        h.service.start().await.unwrap();
        wait_for(|| h.api.said(reply)).await;
        assert_eq!(read(&calls).len(), 1, "{name}");
        assert_eq!(h.service.queue_size(), 0, "{name}");
        h.turn.complete_pending_turn();
        settle().await;
        assert_eq!(h.api.texts().iter().filter(|text| text.contains(reply)).count(), 1, "{name}");
        assert_eq!(h.turn.starts(), 1, "{name}");
    }
}

fn topic(id: i64, thread_id: i64, text: &str) -> TelegramUpdate {
    update(id, in_thread(thread_id, message(id, text)))
}

/// ts: /steer without a running turn on this route never reaches admission
#[tokio::test]
async fn steer_without_a_running_turn_never_reaches_admission() {
    let calls = shared::<Vec<TelegramRunInputRequest>>();
    let h = harness(Options {
        admit_run_input: steer_answers(&calls, steered()),
        batches: vec![
            vec![says(1, 1, "/steer nothing is running")],
            vec![topic(2, 10, "active")],
            vec![topic(3, 20, "/steer other topic"), topic(4, 10, "/steer")],
        ],
        ..while_running(Vec::new())
    });
    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 4).await;
    assert_eq!(read(&calls), vec![]);
    let texts = h.api.texts();
    assert_eq!(texts.iter().filter(|text| text.starts_with("No response here is accepting guidance")).count(), 2);
    assert_eq!(
        texts.iter().filter(|text| *text == "Use /steer followed by guidance for the running response.").count(),
        1
    );
    assert_eq!(h.service.queue_size(), 0);
}

/// ts: an edited /steer is never sent as guidance
#[tokio::test]
async fn an_edited_steer_is_never_guidance() {
    let calls = shared::<Vec<TelegramRunInputRequest>>();
    let h = harness(Options {
        admit_run_input: steer_answers(&calls, steered()),
        ..while_running(vec![vec![edits(2, 1, "/steer edited")]])
    });
    h.service.start().await.unwrap();
    wait_for(|| h.api.texts().iter().any(|text| text.starts_with("Edited /steer commands are not sent"))).await;
    assert_eq!(read(&calls), vec![]);
    assert_eq!(h.service.queue_size(), 0);
}

// ---------------------------------------------------------------------------
// Stop, offsets and replays
// ---------------------------------------------------------------------------

/// ts: unbound topic Stop cannot clear or abort another topic
#[tokio::test]
async fn a_topic_stop_cannot_touch_another_topic() {
    let aborts = Aborts::default();
    let h = harness(Options {
        abort_chat: aborts.hook(),
        batches: vec![vec![topic(1, 10, "active"), topic(2, 10, "pending")], vec![topic(3, 20, "/stop")]],
        ..while_running(Vec::new())
    });
    aborts.wire(&h);
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("No messages were queued")).await;
    assert_eq!(aborts.chats(), Vec::<String>::new());
    assert_eq!(h.service.queue_size(), 1);
}

/// ts: stale Bot compaction confirmation cannot target a replacement binding
#[tokio::test]
async fn a_stale_compaction_confirmation_cannot_target_a_replacement() {
    let compactions = shared::<usize>();
    let h = harness(Options {
        auto_stop: false,
        resolve_bot_binding: bound_to(default_binding("new", "new-chat")),
        compact_chat: Some(hook({
            let compactions = compactions.clone();
            move |_| {
                bump(&compactions);
                async {
                    Ok(TelegramCompactionResult {
                        compacted: true,
                        error: None,
                        tokens_before: None,
                        estimated_tokens_after: None,
                    })
                }
            }
        })),
        batches: vec![vec![taps(
            1,
            "stale",
            &telegram_compaction_callback(Some(&default_binding("old", "old-chat"))),
            menu_message(1, "confirm"),
        )]],
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.api.count("answerCallbackQuery") > 0).await;
    settle().await;
    assert_eq!(read(&compactions), 0);
}

/// ts: dispatch waits for durable polling offset before executing admitted work
#[tokio::test]
async fn dispatch_waits_for_the_durable_offset() {
    let h = harness(Options { auto_stop: false, batches: vec![vec![says(1, 1, "work")]], ..Options::default() });
    let persisted = CancellationToken::new();
    *h.config.on_persist.lock().unwrap() = Some(hook({
        let persisted = persisted.clone();
        move |_| {
            let persisted = persisted.clone();
            async move {
                persisted.cancelled().await;
                Ok(())
            }
        }
    }));
    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 1).await;
    settle().await;
    assert_eq!(h.turn.starts(), 0);
    persisted.cancel();
    wait_for(|| h.turn.starts() == 1).await;
}

/// ts: a failed update is retried before later updates advance the offset
#[tokio::test]
async fn a_failed_update_is_retried_before_later_updates() {
    let batch = vec![says(1, 1, "one"), says(2, 2, "two")];
    let h = harness(Options { auto_stop: false, batches: vec![batch.clone(), batch], ..Options::default() });
    let failed = shared::<bool>();
    *h.config.on_get_settings.lock().unwrap() = Some(hook({
        let (failed, api) = (failed.clone(), Arc::downgrade(&h.api));
        move |()| {
            let polling = api.upgrade().is_some_and(|api| api.count("getUpdates") > 0);
            let fails = polling && !std::mem::replace(&mut *failed.lock().unwrap(), polling);
            async move { if fails { Err("temporary read failure".to_owned()) } else { Ok(()) } }
        }
    }));
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 2).await;
    assert!(read(&failed), "the first read while polling failed");
    assert_eq!(h.turn.prompts(), vec!["one", "two"]);
    assert_eq!(h.config.offsets.lock().unwrap()[..], [2, 3]);
}

/// ts: pairing reset aborts an already running bound Bot turn
#[tokio::test]
async fn pairing_reset_aborts_a_running_bot_turn() {
    let aborts = Aborts::default();
    let h = harness(Options {
        auto_stop: false,
        pending_turn: true,
        resolve_bot_binding: bound_to(default_binding("bot", "forever")),
        existing_chats: vec![CreatedChat {
            id: "forever".into(),
            workspace_id: Some("home".into()),
            bot_id: Some("bot".into()),
        }],
        batches: vec![vec![says(1, 1, "work")]],
        abort_chat: aborts.hook(),
        ..Options::default()
    });
    aborts.wire(&h);
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 1).await;
    h.service.reset_pairing().await.unwrap();
    assert_eq!(aborts.chats(), vec!["forever"]);
}

/// ts: offset storage failure stops active work before polling waits for recovery
#[tokio::test]
async fn offset_storage_failure_stops_active_work() {
    let aborts = Aborts::default();
    let h = harness(Options { abort_chat: aborts.hook(), ..while_running(vec![vec![says(2, 2, "queued")]]) });
    aborts.wire(&h);
    let failed = shared::<bool>();
    *h.config.on_persist.lock().unwrap() = Some(hook(move |offset| {
        let fails = offset == 3 && !std::mem::replace(&mut *failed.lock().unwrap(), true);
        async move { if fails { Err("storage unavailable".to_owned()) } else { Ok(()) } }
    }));
    h.service.start().await.unwrap();
    wait_for(|| aborts.chats().len() == 1 && h.turn.starts() == 2).await;
    assert_eq!(h.turn.prompts(), vec!["active", "queued"]);
}

/// ts: a cancelled dispatch rejection does not send a late error reply
#[tokio::test]
async fn a_cancelled_dispatch_sends_no_late_error() {
    let gate = CancellationToken::new();
    let h = harness(stopped_while_preparing(&gate, Err("late preparation failure".into())));
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("active turn was aborted")).await;
    gate.cancel();
    settle().await;
    assert!(!h.api.said("late preparation failure"));
    assert_eq!(h.turn.starts(), 0);
}

const QUEUED: [&str; 3] = ["Queued for the next turn", "Follow-up accepted", "Continuation queued"];

fn confirmations(h: &Harness, accepted: &[&str]) -> usize {
    h.api.texts().iter().filter(|text| accepted.iter().any(|known| text.contains(known))).count()
}

/// ts: ${command} sends one confirmation while ${preparing ? "preparing" : "running"}
#[tokio::test]
async fn a_queued_command_sends_one_confirmation() {
    for command in ["/queue follow-up", "/continue follow-up"] {
        for preparing in [false, true] {
            let gate = CancellationToken::new();
            let h = harness(Options {
                workspace_resolver: preparing.then(|| {
                    let gate = gate.clone();
                    hook(move |_| {
                        let gate = gate.clone();
                        async move {
                            gate.cancelled().await;
                            Ok(TelegramWorkspaceResolution::Assistant)
                        }
                    })
                }),
                ..while_running(vec![vec![says(2, 2, command)]])
            });
            h.service.start().await.unwrap();
            wait_for(|| h.config.persist_calls() == 2).await;
            assert_eq!(confirmations(&h, &QUEUED), 1, "{command} while preparing={preparing}");
            assert_eq!(h.service.queue_size(), 1);
            h.service.stop();
            gate.cancel();
        }
    }
}

/// ts: ${command} acknowledgment failure cannot replay admission
#[tokio::test]
async fn an_acknowledgment_failure_cannot_replay_admission() {
    for command in ["/queue follow-up", "/continue follow-up"] {
        let queued = says(2, 2, command);
        let h = harness(while_running(vec![vec![queued.clone()], vec![queued]]));
        h.api.on("sendMessage", |(body, _)| async move {
            let text = body["text"].as_str().unwrap();
            QUEUED[1..]
                .iter()
                .any(|known| text.contains(known))
                .then(|| Err(TelegramApiError::transport("Telegram acknowledgment outcome unknown")))
        });
        h.service.start().await.unwrap();
        wait_for(|| h.api.count("getUpdates") >= 3).await;
        assert_eq!(confirmations(&h, &QUEUED[1..]), 1, "{command}");
        assert_eq!(h.config.persist_calls(), 2, "accepted command advances offset despite acknowledgment failure");
        assert_eq!(h.service.queue_size(), 1);
        h.turn.complete_pending_turn();
        wait_for(|| h.turn.starts() == 2).await;
        assert_eq!(h.turn.prompts(), vec!["active", "follow-up"], "{command}");
    }
}

/// ts: editing queued ${command} reports unchanged text without contradictory success
#[tokio::test]
async fn editing_a_queued_command_reports_unchanged_text() {
    for command in ["/queue", "/continue"] {
        let h = harness(while_running(vec![vec![
            says(2, 2, &format!("{command} original")),
            edits(3, 2, &format!("{command} edited")),
        ]]));
        h.service.start().await.unwrap();
        wait_for(|| h.config.persist_calls() == 3).await;
        assert_eq!(h.service.queue_size(), 1);
        assert_eq!(confirmations(&h, &QUEUED[1..]), 1, "{command}");
        let unchanged = "This message is already queued; its saved text is unchanged. Use /queue to manage it.";
        assert_eq!(h.api.texts().iter().filter(|text| *text == unchanged).count(), 1);
        h.turn.complete_pending_turn();
        wait_for(|| h.turn.starts() == 2).await;
        assert_eq!(h.turn.prompts(), vec!["active", "original"], "{command}");
    }
}

/// ts: editing dequeued ${command} cannot start or interrupt another turn
#[tokio::test]
async fn editing_a_dequeued_command_does_nothing() {
    for command in ["/queue", "/continue", "/interrupt"] {
        let aborts = Aborts::default();
        let h = harness(Options {
            abort_chat: aborts.hook(),
            batches: vec![
                vec![says(1, 1, &format!("{command} original"))],
                vec![edits(2, 1, &format!("{command} edited"))],
            ],
            ..while_running(Vec::new())
        });
        aborts.wire(&h);
        h.service.start().await.unwrap();
        wait_for(|| h.config.persist_calls() == 2).await;
        assert_eq!(aborts.chats(), Vec::<String>::new(), "a command edit must not abort the active turn");
        assert_eq!(h.turn.prompts(), vec!["original"], "{command}");
        assert_eq!(h.service.queue_size(), 0);
        let refused = "This command edit was not sent because the original message is not queued.";
        assert_eq!(h.api.texts().iter().filter(|text| *text == refused).count(), 1, "{command}");
    }
}

// ---------------------------------------------------------------------------
// Durable Bot routes: commands, callbacks and controls
// ---------------------------------------------------------------------------

type IngressHook = Hook<TelegramBotMessage, Result<AdmitResult, AdmitError>>;

/// A durable ingress that takes everything and remembers it.
fn admits(admitted: &Shared<Vec<TelegramBotMessage>>) -> Option<IngressHook> {
    let admitted = admitted.clone();
    Some(hook(move |message| {
        admitted.lock().unwrap().push(message);
        async { accepted() }
    }))
}

fn request_id(message: &TelegramBotMessage) -> String {
    telegram_bot_request_id(
        &message.bot_id,
        message.chat_id,
        message.thread_id,
        message.message_id,
        message.callback_query_id.as_deref(),
    )
    .unwrap()
}

/// The scope of a button sent on `bot-a`'s route.
fn bot_button_scope() -> TelegramButtonScope {
    TelegramButtonScope {
        profile: Some("work".into()),
        chat_id: 100,
        thread_id: None,
        owner_user_id: OWNER,
        message_id: None,
        binding_key: Some(telegram_bot_binding_key(Some(&durable_binding()))),
    }
}

fn button(label: &str, prompt: &str) -> TelegramButtonAction {
    TelegramButtonAction { label: label.into(), prompt: prompt.into(), selected_style: None }
}

fn button_message(message_id: i64, text: &str, buttons: &[(&str, &str)]) -> TelegramMessage {
    let mut message = menu_message(message_id, text);
    message.reply_markup = Some(TelegramInlineKeyboardMarkup {
        inline_keyboard: buttons
            .iter()
            .map(|(label, token)| {
                vec![TelegramInlineKeyboardButton {
                    text: (*label).to_owned(),
                    callback_data: Some((*token).to_owned()),
                    url: None,
                    style: None,
                }]
            })
            .collect(),
    });
    message
}

/// ts: Telegram never answers an approval: 'Allow' is a message and an approval button does nothing
#[tokio::test]
async fn telegram_never_answers_an_approval() {
    let admitted = shared::<Vec<TelegramBotMessage>>();
    let h = harness(Options {
        batches: vec![vec![
            says(7, 10, "Allow"),
            taps(8, "approval-press", "approval:wait-61:allow", menu_message(11, "Send the note?")),
        ]],
        auto_stop: false,
        bot_ingress: admits(&admitted),
        ..Options::bound()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.api.count("answerCallbackQuery") > 0 && read(&admitted).len() == 1).await;
    settle().await;
    let texts: Vec<_> = read(&admitted).into_iter().map(|message| message.text).collect();
    assert_eq!(texts, vec!["Allow"], "the reply reaches the Bot as its own words, and the button press admits nothing");
    assert_eq!(h.turn.starts(), 0);
}

/// ts: Bot-bound /queue, /continue, expanded prompt templates, and tgbtn: callbacks admit through botIngress and never start a legacy turn
#[tokio::test]
async fn bot_bound_prompts_all_admit_through_the_durable_ingress() {
    let buttons = Arc::new(TelegramButtonStore::new(Arc::new(|| 0), None));
    let styled = |label: &str, prompt: &str, style| TelegramButtonAction {
        selected_style: Some(style),
        ..button(label, prompt)
    };
    let approve =
        buttons.register(styled("Approve", "Approve the plan", TelegramButtonStyle::Success), Some(bot_button_scope()));
    let revise =
        buttons.register(styled("Revise", "Revise the plan", TelegramButtonStyle::Primary), Some(bot_button_scope()));
    buttons.bind_message(&[approve.clone(), revise.clone()], 50);
    let reply = button_message(50, "Choose next step:", &[("Approve", &approve), ("Revise", &revise)]);
    let admitted = shared::<Vec<TelegramBotMessage>>();
    let direct_calls = shared::<usize>();
    let h = harness(Options {
        button_store: Some(buttons),
        list_prompt_commands: Some(hook({
            let direct_calls = direct_calls.clone();
            move |_| {
                let direct_calls = direct_calls.clone();
                let commands = vec![
                    TelegramPromptCommand {
                        command: "summarize".into(),
                        description: "Summarize topic".into(),
                        expand: Some(Arc::new(|arg| format!("Summarize concisely: {arg}"))),
                        ..TelegramPromptCommand::default()
                    },
                    TelegramPromptCommand {
                        command: "pingext".into(),
                        description: "Direct extension command".into(),
                        handle: Some(Arc::new(move |arg, _, _| {
                            bump(&direct_calls);
                            Box::pin(async move { Ok(Some(format!("pong:{arg}"))) })
                        })),
                        ..TelegramPromptCommand::default()
                    },
                ];
                async move { Ok(commands) }
            }
        })),
        batches: vec![vec![
            says(1, 11, "/queue remember Y"),
            says(2, 12, "/continue"),
            says(3, 13, "/continue check step 2"),
            says(4, 14, "/summarize Q4 notes"),
            says(5, 15, "/pingext ok"),
            taps(6, "cb-approve", &approve, reply.clone()),
            taps(7, "cb-revise", &revise, reply),
        ]],
        bot_ingress: admits(&admitted),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 7).await;

    assert_eq!(h.turn.starts(), 0, "legacy dispatchTurn never runs");
    assert_eq!(h.turn.appended.load(Ordering::SeqCst), 0, "legacy transcript never receives messages");
    assert_eq!(h.service.queue_size(), 0, "legacy queue stays empty");
    assert_eq!(read(&direct_calls), 1, "direct extension handlers remain direct");
    assert!(h.api.texts().contains(&"pong:ok".to_owned()));
    let summary: Vec<_> = read(&admitted)
        .iter()
        .map(|item| (item.bot_id.clone(), item.text.clone(), item.when_busy, request_id(item)))
        .collect();
    let follow_up = |text: &str, id: &str| {
        ("bot-a".to_owned(), text.to_owned(), Some(BotWhenBusy::FollowUp), format!("tg:bot-a:100:0:{id}"))
    };
    assert_eq!(
        summary,
        vec![
            follow_up("remember Y", "11"),
            follow_up("Continue.", "12"),
            follow_up("check step 2", "13"),
            follow_up("Summarize concisely: Q4 notes", "14"),
            follow_up("Approve the plan", "cbq:cb-approve"),
            follow_up("Revise the plan", "cbq:cb-revise"),
        ]
    );
    assert_eq!(h.api.count("editMessageReplyMarkup"), 2, "tapped buttons mark selected styles");
}

/// ts: Bot-bound command admission waits before offset persistence and ignores failed acknowledgments or command edits
#[tokio::test]
async fn bot_command_admission_waits_and_survives_failed_acknowledgments() {
    let admitted = shared::<Vec<String>>();
    let gate = CancellationToken::new();
    let queued = says(1, 21, "/queue follow-up once");
    let h = harness(Options {
        list_prompt_commands: Some(hook(|_| async {
            Ok(vec![TelegramPromptCommand {
                command: "summarize".into(),
                description: "Summarize".into(),
                expand: Some(Arc::new(|arg| format!("Summary: {arg}"))),
                ..TelegramPromptCommand::default()
            }])
        })),
        batches: vec![
            vec![queued.clone()],
            vec![queued, edits(2, 21, "/queue edited follow-up"), edits(3, 22, "/summarize edited template")],
        ],
        auto_stop: false,
        delay_after_first_batch: true,
        bot_ingress: Some(hook({
            let (admitted, gate) = (admitted.clone(), gate.clone());
            move |message| {
                let id = request_id(&message);
                let mut seen = admitted.lock().unwrap();
                let deduped = !seen.is_empty();
                seen.push(id.clone());
                let gate = gate.clone();
                async move {
                    if !deduped {
                        gate.cancelled().await;
                    }
                    Ok(AdmitResult { request_id: id, deduped, paused: false })
                }
            }
        })),
        ..Options::bound()
    });
    let acknowledgments = shared::<usize>();
    h.api.on("sendMessage", {
        let acknowledgments = acknowledgments.clone();
        move |(body, _)| {
            let dropped = body["text"] == "Follow-up accepted.";
            if dropped {
                bump(&acknowledgments);
            }
            async move { dropped.then(|| Err(TelegramApiError::transport("acknowledgment transport dropped"))) }
        }
    });

    h.service.start().await.unwrap();
    wait_for(|| read(&admitted).len() == 1).await;
    settle().await;
    assert_eq!(h.config.persist_calls(), 0, "offset waits until /queue is durably admitted");
    gate.cancel();
    wait_for(|| h.config.persist_calls() == 3).await;

    assert_eq!(read(&acknowledgments), 1);
    assert_eq!(read(&admitted), vec!["tg:bot-a:100:0:21"], "failed acknowledgment and edits never re-admit");
    let refused =
        h.api.texts().iter().filter(|text| text.starts_with("Edited commands are not sent to this Bot.")).count();
    assert_eq!(refused, 2);
    assert_eq!(h.turn.starts(), 0);
}

/// ts: Bot-bound unsupported operations (/interrupt, /next, /steer, explicit skills, queue item edits) reply explicitly and never fall back to backingChatId
#[tokio::test]
async fn unsupported_bot_operations_reply_explicitly() {
    let admitted = shared::<Vec<TelegramBotMessage>>();
    let aborts = Aborts::default();
    let h = harness(Options {
        abort_chat: aborts.hook(),
        list_prompt_commands: Some(hook(|_| async {
            Ok(vec![TelegramPromptCommand {
                command: "review".into(),
                description: "Review patch".into(),
                skill_invocation: Some(TelegramSkillInvocation {
                    workspace_id: "bot-home-a".into(),
                    invocation_id: "skill:review".into(),
                }),
                ..TelegramPromptCommand::default()
            }])
        })),
        batches: vec![vec![
            says(1, 31, "/interrupt urgent replacement"),
            says(2, 32, "/next"),
            says(3, 33, "/steer shorter please"),
            says(4, 34, "/review src/index.ts"),
            taps(5, "cb-next", "turn:next", menu_message(35, "menu")),
            taps(6, "cb-q-clear", "queue:clear:yes", menu_message(36, "queue")),
        ]],
        bot_ingress: admits(&admitted),
        ..Options::bound()
    });
    aborts.wire(&h);

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 6).await;

    assert!(read(&admitted).is_empty(), "unsupported commands are not misrouted as plain prompts");
    assert_eq!(h.turn.starts(), 0, "legacy turn never started");
    assert_eq!(h.turn.appended.load(Ordering::SeqCst), 0, "legacy backingChatId never touched");
    assert_eq!(aborts.chats(), Vec::<String>::new(), "legacy abortChat never called");
    for text in [
        "Interrupt is unavailable on Bot-bound Telegram chats",
        "/next is unavailable on Bot-bound Telegram chats",
        "Steering is unavailable on Bot-bound Telegram chats",
        "/review is unavailable on Bot-bound Telegram chats",
        "Next is unavailable on Bot-bound Telegram chats",
    ] {
        assert!(h.api.said(text), "{text}");
    }
    assert!(
        h.api
            .callback_answers()
            .iter()
            .any(|(id, text)| { id == "cb-q-clear" && text.as_ref().is_some_and(|text| text.contains("unavailable")) })
    );
}

const EXPIRED: &str = "This action has expired.";

/// A Bot session that accepts every send as one submission and answers it with `reply`.
/// The first accepted send leaves a directory where the outbox file belongs, so its row cannot be recorded.
struct BlockedOutboxSession {
    submission_id: &'static str,
    reply: &'static str,
    outbox: std::path::PathBuf,
    sends: Shared<Vec<BotSessionSendInput>>,
}

#[async_trait]
impl BotSessionPort for BlockedOutboxSession {
    async fn send(
        &self,
        _bot_id: &str,
        input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        let mut sends = self.sends.lock().unwrap();
        sends.push(input);
        if sends.len() == 1 {
            std::fs::create_dir(&self.outbox).unwrap();
        }
        Ok(BotSessionSendResult { submission_id: self.submission_id.into(), deduped: sends.len() > 1 })
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        _submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        Ok(BotReplyOutcome::Completed { text: self.reply.into() })
    }
}

/// Route the core's admissions into a real ingress.
fn admits_into(ingress: &Arc<TelegramBotIngress>) -> Option<IngressHook> {
    let ingress = ingress.clone();
    Some(hook(move |message| {
        let ingress = ingress.clone();
        async move { ingress.admit(message).await }
    }))
}

fn bot_reply(text: &str) -> TelegramBotReply {
    TelegramBotReply {
        bot_id: None,
        bot_incarnation: None,
        chat_id: 100,
        thread_id: None,
        owner_user_id: OWNER,
        text: text.into(),
    }
}

/// ts: Bot-bound tgbtn: callback retries transient failures without losing the button, recovers across restart, and fails closed on stale or rebound routes
#[tokio::test]
async fn a_bot_button_survives_failures_and_restarts_but_not_a_rebind() {
    let dir = TempDir::new().unwrap();
    let buttons_file = dir.path().join("buttons.json");
    let outbox_file = dir.path().join("outbox.json");
    let store = |now: i64| Arc::new(TelegramButtonStore::new(Arc::new(move || now), Some(buttons_file.clone())));

    // A transient admission failure retries through the poll loop without consuming the
    // button, and UI errors after acceptance neither fail nor replay it.
    let transient = Arc::new(TelegramButtonStore::new(Arc::new(|| 100), None));
    let deploy = transient.register(button("Deploy", "Deploy build"), Some(bot_button_scope()));
    transient.bind_message(std::slice::from_ref(&deploy), 60);
    let other_thread = transient.register(
        button("WrongThread", "Must not run"),
        Some(TelegramButtonScope { thread_id: Some(99), ..bot_button_scope() }),
    );
    transient.bind_message(std::slice::from_ref(&other_thread), 60);
    let ready = button_message(60, "Ready?", &[("Deploy", &deploy)]);
    let tap = taps(10, "cb-deploy-1", &deploy, ready.clone());
    let attempts = shared::<usize>();
    let h = harness(Options {
        button_store: Some(transient),
        batches: vec![
            vec![tap.clone()],
            vec![
                tap,
                taps(11, "cb-deploy-2", &deploy, ready.clone()),
                taps(12, "cb-wrong-thread", &other_thread, ready.clone()),
                taps(13, "cb-unknown", "tgbtn:unknown", ready),
            ],
        ],
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |_| {
                let failing = bump(&attempts) == 1;
                async move { if failing { rejected("Bots are open in another Aiden window.") } else { accepted() } }
            }
        })),
        ..Options::bound()
    });
    h.api.fails("editMessageReplyMarkup", "Telegram markup edit failed after acceptance");

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 4).await;

    assert_eq!(read(&attempts), 2, "one retry succeeded; consumed and invalid buttons never reached admit");
    assert_eq!(h.pauses(), vec![3_000]);
    assert_eq!(h.turn.starts(), 0);
    let expired: Vec<_> = h
        .api
        .callback_answers()
        .into_iter()
        .filter(|(_, text)| text.as_deref() == Some(EXPIRED))
        .map(|(id, _)| id)
        .collect();
    assert_eq!(expired, vec!["cb-deploy-2", "cb-wrong-thread", "cb-unknown"]);

    // A crash after the session accepted the prompt, before its outbox row was saved.
    let sends = shared::<Vec<BotSessionSendInput>>();
    let delivered = shared::<Vec<TelegramBotReply>>();
    let ingress = || {
        let session = BlockedOutboxSession {
            submission_id: "501",
            reply: "Deployed cleanly.",
            outbox: outbox_file.clone(),
            sends: sends.clone(),
        };
        let host = Arc::new(Deliveries(delivered.clone()));
        Arc::new(TelegramBotIngress::new(outbox_file.clone(), Arc::new(session), host, None))
    };
    let before_crash = store(200);
    let ship = before_crash.register(button("Ship", "Ship release"), Some(bot_button_scope()));
    before_crash.bind_message(std::slice::from_ref(&ship), 70);
    before_crash.flush().unwrap();
    let crash_tap = taps(20, "cb-crash-recover", &ship, menu_message(70, "Ship?"));
    let first_ingress = ingress();
    let first = harness(Options {
        button_store: Some(before_crash),
        batches: vec![vec![crash_tap.clone()]],
        auto_stop: false,
        bot_ingress: admits_into(&first_ingress),
        ..Options::bound()
    });
    first.service.start().await.unwrap();
    wait_for(|| read(&sends).len() == 1 && first.logs.errors().len() == 1).await;
    assert_eq!(first.config.persist_calls(), 0, "unrecorded outbox failure holds offset before crash");
    first.service.stop();
    first_ingress.stop();

    // Storage recovers and a new process reads the button file.
    std::fs::remove_dir(&outbox_file).unwrap();
    let second_ingress = ingress();
    let second = harness(Options {
        button_store: Some(store(205)),
        batches: vec![vec![crash_tap]],
        bot_ingress: admits_into(&second_ingress),
        ..Options::bound()
    });
    second.service.start().await.unwrap();
    wait_for(|| read(&delivered).len() == 1 && second.config.persist_calls() == 1).await;
    second_ingress.idle().await;
    second_ingress.stop();
    assert_eq!(read(&sends).len(), 2, "replayed callback deduplicated in session and wrote missing outbox row");
    assert_eq!(read(&delivered), vec![bot_reply("Deployed cleanly.")]);

    // Rebinding the route rejects any button registered for the previous Bot.
    let rebound = store(300);
    let old = rebound.register(button("OldBot", "Old prompt"), Some(bot_button_scope()));
    rebound.bind_message(std::slice::from_ref(&old), 80);
    rebound.flush().unwrap();
    let admissions = shared::<Vec<TelegramBotMessage>>();
    let third = harness(Options {
        button_store: Some(rebound),
        resolve_bot_binding: bound_to(binding("bot-b", "telegram-work-bot-b")),
        batches: vec![vec![taps(30, "cb-rebound", &old, menu_message(80, "Old?"))]],
        bot_ingress: admits(&admissions),
        ..Options::bound()
    });
    third.service.start().await.unwrap();
    wait_for(|| third.config.persist_calls() == 1).await;
    assert!(read(&admissions).is_empty(), "button scoped to bot-a never fires against rebound bot-b");
    assert!(third.api.callback_answers().contains(&("cb-rebound".to_owned(), Some(EXPIRED.to_owned()))));
}

/// ts: Bot-bound /stop, /abort, /cancel, /status, /queue and /help reflect durable session state and fence Stop against successor turns
#[tokio::test]
async fn bot_controls_reflect_durable_state_and_fence_stop() {
    let running = |submission: &str| DurableBotSessionState {
        kind: BotSessionStateKind::Running,
        active_submission_id: Some(submission.to_owned()),
    };
    let idle = DurableBotSessionState { kind: BotSessionStateKind::Idle, active_submission_id: None };
    let current = Arc::new(Mutex::new(running("101")));
    let stops = shared::<Vec<(String, String)>>();
    let aborts = Aborts::default();
    let stop = says(2, 202, "/stop");
    let h = harness(Options {
        button_store: Some(Arc::new(TelegramButtonStore::new(Arc::new(|| 0), None))),
        workspaces: vec![workspace("work", "Work", "/work")],
        abort_chat: aborts.hook(),
        bot_ingress: Some(hook(|_| async { accepted() })),
        bot_state: Some(hook({
            let current = current.clone();
            move |_| {
                let state = read(&current);
                async move { Ok(state) }
            }
        })),
        bot_stop: Some(hook({
            let (current, stops, idle) = (current.clone(), stops.clone(), idle.clone());
            let successor = running("102");
            move |(bot_id, expected): (String, String)| {
                let mut stops = stops.lock().unwrap();
                let mut state = current.lock().unwrap();
                stops.push((bot_id, expected.clone()));
                let answer = if stops.len() == 1 {
                    // 101 ends, 102 starts, and the reply is lost: Telegram redelivers /stop.
                    *state = successor.clone();
                    Err("transient IPC timeout after 101 ended".to_owned())
                } else {
                    if state.active_submission_id.as_deref() == Some(expected.as_str()) {
                        *state = idle.clone();
                    }
                    Ok(state.clone())
                };
                async move { answer }
            }
        })),
        batches: vec![
            vec![says(1, 201, "/status")],
            vec![stop.clone()],
            vec![stop],
            vec![
                taps(3, "cb-stale-stop", "turn:stop:101", menu_message(203, "status")),
                says(4, 204, "/abort"),
                says(5, 205, "/queue"),
                says(6, 206, "/help"),
            ],
        ],
        delay_after_first_batch: true,
        ..Options::bound()
    });
    aborts.wire(&h);

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 6).await;

    assert_eq!(aborts.chats(), Vec::<String>::new(), "legacy abortChat(backingChatId) is never called");
    assert_eq!(
        read(&stops),
        vec![("bot-a".to_owned(), "101".to_owned()), ("bot-a".to_owned(), "102".to_owned())],
        "replayed /stop and the stale button spared successor 102; only the fresh /abort stopped it"
    );
    assert_eq!(read(&current), idle);

    let status = h.api.message_with("<b>Status:</b> working");
    assert!(status.text.contains("<b>Queue:</b> managed in Bot session"), "{}", status.text);
    let callbacks: Vec<_> =
        status.reply_markup.unwrap().inline_keyboard.into_iter().flatten().filter_map(|b| b.callback_data).collect();
    assert!(callbacks.contains(&"turn:stop:101".to_owned()), "{callbacks:?}");
    let texts = h.api.texts();
    assert!(texts.contains(&"That Bot reply already finished.".to_owned()));
    let stopped = "🛑 Stopped the Bot's active reply and withdrew any queued follow-ups.";
    assert!(texts.contains(&stopped.to_owned()), "/abort reports truthful durable Stop behavior");
    assert!(h.api.said("<b>⏳ Bot follow-ups</b>"), "bound /queue explains durable follow-ups");
    assert!(h.api.said("Unavailable on durable Bot chats: /interrupt, /next"));
}

/// One Bot conversation: every accepted prompt joins the history the next one sees.
#[derive(Default)]
struct Conversation {
    /// The prompts visible to each turn.
    seen: Shared<Vec<Vec<String>>>,
}

#[async_trait]
impl BotSessionPort for Conversation {
    async fn send(
        &self,
        _bot_id: &str,
        input: BotSessionSendInput,
    ) -> Result<BotSessionSendResult, BotSessionSendError> {
        let mut seen = self.seen.lock().unwrap();
        let mut prompts = seen.last().cloned().unwrap_or_default();
        prompts.push(input.text);
        seen.push(prompts);
        Ok(BotSessionSendResult { submission_id: seen.len().to_string(), deduped: false })
    }

    async fn await_reply(
        &self,
        _bot_id: &str,
        submission_id: &str,
        _cancel: CancellationToken,
    ) -> Result<BotReplyOutcome, String> {
        let text = match submission_id {
            "1" => "Noted: marigold.",
            "2" => "The code word is marigold.",
            _ => "Confirmed marigold from button.",
        };
        Ok(BotReplyOutcome::Completed { text: text.into() })
    }
}

/// The session here is a fixture: the durable history itself belongs to `bot-session-service`,
/// which is not ported yet. This proves the Telegram half: one Bot, in order, through the real outbox.
///
/// ts: Bot-bound /queue and tgbtn: share the Bot's real durable conversation history with earlier plain messages
#[tokio::test]
async fn queue_and_buttons_share_the_conversation_with_plain_messages() {
    let dir = TempDir::new().unwrap();
    let session = Arc::new(Conversation::default());
    let delivered = shared::<Vec<TelegramBotReply>>();
    let ingress = Arc::new(TelegramBotIngress::new(
        dir.path().join("outbox.json"),
        session.clone(),
        Arc::new(Deliveries(delivered.clone())),
        None,
    ));
    let buttons = Arc::new(TelegramButtonStore::new(Arc::new(|| 10), None));
    let confirm = buttons.register(button("Confirm", "Confirm the code word again"), Some(bot_button_scope()));
    buttons.bind_message(std::slice::from_ref(&confirm), 99);
    let h = harness(Options {
        button_store: Some(buttons),
        batches: vec![
            vec![says(1, 10, "Remember the code word is marigold.")],
            vec![says(2, 11, "/queue What was the code word?")],
            vec![taps(3, "cb-history-1", &confirm, menu_message(99, "Confirm?"))],
        ],
        delay_after_first_batch: true,
        bot_ingress: admits_into(&ingress),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| read(&delivered).len() == 3).await;
    ingress.idle().await;

    assert_eq!(h.turn.starts(), 0, "zero legacy backing-chat turns");
    assert_eq!(h.turn.appended.load(Ordering::SeqCst), 0, "zero legacy backing-chat messages");
    let replies: Vec<_> = read(&delivered).into_iter().map(|reply| reply.text).collect();
    assert_eq!(replies, vec!["Noted: marigold.", "The code word is marigold.", "Confirmed marigold from button."]);
    let seen = read(&session.seen);
    assert_eq!(seen.len(), 3);
    assert!(seen[1].iter().any(|entry| entry.contains("marigold")), "/queue turn sees the plain Bot message");
    assert!(seen[2].iter().any(|entry| entry.contains("What was the code word?")), "the button sees the /queue turn");
}

// ---------------------------------------------------------------------------
// Albums of a durable Bot
// ---------------------------------------------------------------------------

fn photo(message_id: i64, group: &str, file_id: &str, caption: Option<&str>) -> TelegramMessage {
    TelegramMessage {
        text: None,
        caption: caption.map(str::to_owned),
        media_group_id: Some(group.into()),
        photo: Some(vec![TelegramPhotoSize {
            file_id: file_id.into(),
            file_unique_id: format!("u-{file_id}"),
            width: 640,
            height: 480,
            file_size: Some(4),
        }]),
        ..message(message_id, "")
    }
}

/// ts: Bot-bound two-photo album retries transient admission failure without re-downloading, preserving both images, caption and identity
#[tokio::test]
async fn an_album_retries_without_downloading_again() {
    let timers = Arc::new(ManualTimers::default());
    let attempts = shared::<Vec<TelegramBotMessage>>();
    let h = harness(Options {
        resolve_bot_binding: bound_to(TelegramBotBindingSnapshot { thread_id: Some(7), ..durable_binding() }),
        timers: Some(timers.clone()),
        // The caption on the second item verifies no "Please review the attached file." prefix leaks in.
        batches: vec![vec![
            update(1, in_thread(7, photo(501, "album-trip", "photo-a", None))),
            update(2, in_thread(7, photo(502, "album-trip", "photo-b", Some("Trip receipts")))),
        ]],
        auto_stop: false,
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |message| {
                let mut attempts = attempts.lock().unwrap();
                attempts.push(message);
                let failing = attempts.len() == 1;
                async move { if failing { rejected("Bot runtime is still starting.") } else { accepted() } }
            }
        })),
        ..Options::bound()
    });

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 2).await;
    settle().await;
    assert_eq!(timers.waiting(), 1, "one debounced timer remains after coalescing two album photos");
    assert_eq!(h.api.count("getFile"), 2, "each photo downloaded once while buffering");

    timers.fire_all();
    wait_for(|| read(&attempts).len() == 2 && h.api.count("sendChatAction") == 1).await;

    assert_eq!(h.api.count("getFile"), 2, "retries reuse frozen attachments without re-downloading");
    assert_eq!(h.pauses(), vec![3_000], "first retry backs off 3s");
    assert_eq!(h.turn.starts(), 0, "no legacy dispatch");
    assert_eq!(h.api.texts(), Vec::<String>::new(), "no user-facing error on a recovered transient failure");
    let last = read(&attempts).remove(1);
    assert_eq!((last.bot_id.as_str(), last.chat_id, last.thread_id), ("bot-a", 100, Some(7)));
    assert_eq!(last.message_id, Some(501), "the first album message ID is retained for deduplication");
    assert_eq!(last.text, "Trip receipts");
    assert_eq!(last.attachments.len(), 2);
    assert_ne!(last.attachments[0].data, last.attachments[1].data);
}

type SleepHook = Hook<(u64, CancellationToken), ()>;

/// Backoffs that end only when the test releases them or the core cancels them.
#[derive(Clone, Default)]
struct HeldSleeps {
    recorded: Shared<Vec<u64>>,
    gates: Shared<Vec<Arc<Notify>>>,
    aborted: Shared<usize>,
}

impl HeldSleeps {
    fn hook(&self) -> Option<SleepHook> {
        let held = self.clone();
        Some(hook(move |(ms, cancel): (u64, CancellationToken)| {
            let held = held.clone();
            async move {
                held.recorded.lock().unwrap().push(ms);
                let gate = Arc::new(Notify::new());
                held.gates.lock().unwrap().push(gate.clone());
                tokio::select! {
                    () = gate.notified() => {}
                    () = cancel.cancelled() => {
                        bump(&held.aborted);
                    }
                }
            }
        }))
    }

    fn waiting(&self) -> usize {
        self.gates.lock().unwrap().len()
    }

    fn release_all(&self) {
        for gate in self.gates.lock().unwrap().drain(..) {
            gate.notify_one();
        }
    }
}

/// ts: Bot-bound album retry exhaustion reports one error after five attempts, accounts for capacity while pending, and keeps polling
#[tokio::test]
async fn an_exhausted_album_reports_one_error_and_polling_continues() {
    let timers = Arc::new(ManualTimers::default());
    let sleeps = HeldSleeps::default();
    let album_attempts = shared::<usize>();
    let plain = shared::<Vec<String>>();
    let second_batch = CancellationToken::new();
    let fillers =
        (0..20).map(|i| update(10 + i, photo(700 + i, &format!("fill-{i}"), &format!("p-{i}"), None))).collect();
    let h = harness(Options {
        timers: Some(timers.clone()),
        sleep: sleeps.hook(),
        batches: vec![
            vec![
                update(1, photo(601, "album-fail", "photo-1", Some("Failing album"))),
                update(2, photo(602, "album-fail", "photo-2", None)),
            ],
            fillers,
            vec![says(40, 800, "After exhaustion")],
        ],
        auto_stop: false,
        bot_ingress: Some(hook({
            let (album_attempts, plain) = (album_attempts.clone(), plain.clone());
            move |message: TelegramBotMessage| {
                let failing = message.message_id == Some(601);
                if failing {
                    bump(&album_attempts);
                } else {
                    plain.lock().unwrap().push(message.text);
                }
                async move { if failing { rejected("Temporary disk failure.") } else { accepted() } }
            }
        })),
        ..Options::bound()
    });
    let polls = shared::<usize>();
    h.api.on("getUpdates", {
        let second_batch = second_batch.clone();
        move |_| {
            let holds = bump(&polls) == 2;
            let second_batch = second_batch.clone();
            async move {
                if holds {
                    second_batch.cancelled().await;
                }
                None
            }
        }
    });

    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 2).await;
    // Move the failing album from buffering to retrying before the second batch arrives.
    timers.fire_all();
    wait_for(|| read(&album_attempts) == 1 && sleeps.waiting() == 1).await;
    assert_eq!(timers.waiting(), 0, "the failing album left the buffer");

    second_batch.cancel();
    wait_for(|| h.config.persist_calls() >= 22).await;
    assert_eq!(
        h.api.texts().iter().filter(|text| text.contains("queue is full")).count(),
        1,
        "the retrying album held one of 20 slots, so the 20th new album exceeded capacity"
    );

    while read(&album_attempts) < 5 {
        sleeps.release_all();
        settle().await;
    }
    let exhausted = "⚠️ Error: Temporary disk failure.".to_owned();
    wait_for(|| h.api.texts().contains(&exhausted) && read(&plain).len() == 1).await;
    sleeps.release_all();
    settle().await;

    assert_eq!(read(&album_attempts), 5, "five total attempts before giving up");
    assert_eq!(read(&sleeps.recorded), vec![3_000, 6_000, 12_000, 24_000]);
    let errors: Vec<_> = h.api.texts().into_iter().filter(|text| text.starts_with("⚠️ Error:")).collect();
    assert_eq!(errors, vec![exhausted], "exactly one error message sent upon exhaustion");
    assert_eq!(read(&plain), vec!["After exhaustion"], "polling continues normally after album exhaustion");
}

/// ts: Bot-bound album terminal BotSessionError reports immediately without retries, and stop() during backoff cancels old tasks across restart
#[tokio::test]
async fn a_terminal_album_error_is_immediate_and_stop_cancels_backoff() {
    let timers = Arc::new(ManualTimers::default());
    let attempts = shared::<usize>();
    let h = harness(Options {
        timers: Some(timers.clone()),
        batches: vec![vec![
            update(1, photo(901, "album-term", "p1", Some("Needs model"))),
            update(2, photo(902, "album-term", "p2", None)),
        ]],
        auto_stop: false,
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |_| {
                bump(&attempts);
                async {
                    Err(AdmitError::Session {
                        reason: "needs_model".into(),
                        message: "This Bot needs an AI model.".into(),
                    })
                }
            }
        })),
        ..Options::bound()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 2).await;
    settle().await;
    timers.fire_all();
    wait_for(|| h.api.texts().len() == 1).await;
    settle().await;
    assert_eq!(read(&attempts), 1, "terminal BotSessionError does not retry");
    assert_eq!(h.pauses(), Vec::<u64>::new());
    assert_eq!(h.api.texts(), vec!["⚠️ Error: This Bot needs an AI model."]);
    h.service.stop();

    // Stop during backoff, then restart: the old retry must never admit or report again.
    let timers = Arc::new(ManualTimers::default());
    let sleeps = HeldSleeps::default();
    let attempts = shared::<usize>();
    let h = harness(Options {
        timers: Some(timers.clone()),
        sleep: sleeps.hook(),
        batches: vec![vec![update(1, photo(910, "album-stop", "p1", Some("Cancel me")))], vec![]],
        auto_stop: false,
        bot_ingress: Some(hook({
            let attempts = attempts.clone();
            move |_| {
                bump(&attempts);
                async { rejected("Transient lock") }
            }
        })),
        ..Options::bound()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 1).await;
    settle().await;
    timers.fire_all();
    wait_for(|| read(&attempts) == 1 && sleeps.waiting() == 1).await;

    h.service.stop();
    wait_for(|| read(&sleeps.aborted) == 1).await;
    sleeps.release_all();

    h.service.start().await.unwrap();
    wait_for(|| h.api.count("getMe") == 2).await;
    settle().await;
    assert_eq!(read(&attempts), 1, "cancelled album task never retries after restart");
    assert_eq!(h.api.texts(), Vec::<String>::new(), "cancelled album task sends no error");
}

/// ts: Bot-bound album with BotReplyAdmittedUnrecordedError keeps retrying past five attempts across generic outbox errors until durable, while unbound albums stay unchanged
#[tokio::test]
async fn an_accepted_album_retries_until_it_is_durable() {
    let dir = TempDir::new().unwrap();
    let outbox_file = dir.path().join("outbox.json");
    let sends = shared::<Vec<BotSessionSendInput>>();
    let delivered = shared::<Vec<TelegramBotReply>>();
    let ingress = Arc::new(TelegramBotIngress::new(
        outbox_file.clone(),
        Arc::new(BlockedOutboxSession {
            submission_id: "88",
            reply: "Reviewed both receipts.",
            outbox: outbox_file.clone(),
            sends: sends.clone(),
        }),
        Arc::new(Deliveries(delivered.clone())),
        None,
    ));
    let timers = Arc::new(ManualTimers::default());
    let attempts = shared::<usize>();
    let revalidations = shared::<usize>();
    let h = harness(Options {
        timers: Some(timers.clone()),
        validate_bot_binding: Some(hook({
            let revalidations = revalidations.clone();
            move |captured: TelegramBotBindingSnapshot| {
                assert_eq!(captured.bot_id, "bot-a");
                bump(&revalidations);
                async { Ok(()) }
            }
        })),
        batches: vec![vec![
            update(1, photo(950, "album-sticky", "img-1", Some("Receipts"))),
            update(2, photo(951, "album-sticky", "img-2", None)),
        ]],
        auto_stop: false,
        bot_ingress: Some(hook({
            let (attempts, ingress) = (attempts.clone(), ingress.clone());
            move |message| {
                // Attempts 2..7 cannot read the outbox; attempt 8 finds storage repaired.
                if bump(&attempts) == 8 {
                    std::fs::remove_dir(&outbox_file).unwrap();
                }
                let ingress = ingress.clone();
                async move { ingress.admit(message).await }
            }
        })),
        ..Options::bound()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 2).await;
    settle().await;
    timers.fire_all();
    wait_for(|| read(&delivered).len() == 1).await;
    ingress.idle().await;

    assert_eq!(read(&attempts), 8, "an accepted album retries past the cutoff until its outbox row is written");
    assert_eq!(read(&revalidations), 10, "2 inbound updates + 8 admission attempts each revalidate the binding");
    assert_eq!(h.pauses(), vec![3_000, 6_000, 12_000, 24_000, 48_000, 60_000, 60_000], "backoff caps at 60s");
    assert_eq!(h.api.texts(), Vec::<String>::new(), "no error sent for an already-accepted album");
    let calls: Vec<_> = read(&sends).into_iter().map(|input| (input.request_id, input.attachments.len())).collect();
    assert_eq!(calls, vec![("tg:bot-a:100:0:950".to_owned(), 2), ("tg:bot-a:100:0:950".to_owned(), 2)]);
    assert_eq!(read(&delivered), vec![bot_reply("Reviewed both receipts.")]);

    // Unbound album queueing is unchanged.
    let timers = Arc::new(ManualTimers::default());
    let h = harness(Options {
        timers: Some(timers.clone()),
        batches: vec![vec![
            update(1, photo(960, "album-unbound", "u1", Some("Unbound album"))),
            update(2, photo(961, "album-unbound", "u2", None)),
        ]],
        auto_stop: false,
        reply: "Unbound album reply".into(),
        ..Options::default()
    });
    h.service.start().await.unwrap();
    wait_for(|| h.config.persist_calls() == 2).await;
    settle().await;
    timers.fire_all();
    wait_for(|| h.turn.starts() == 1 && h.api.said("Unbound album reply")).await;
    assert_eq!(h.turn.prompts(), vec!["Unbound album"]);
}

// ---------------------------------------------------------------------------
// Guarantees the detached Rust tasks add
// ---------------------------------------------------------------------------

/// rust-only: a turn that panics reopens the dispatch gate for the next prompt
#[tokio::test]
async fn a_panicking_turn_reopens_the_gate() {
    let h = harness(Options {
        batches: vec![vec![says(1, 1, "breaks"), says(2, 2, "works")]],
        auto_stop: false,
        ..Options::default()
    });
    let starts = shared::<usize>();
    *h.turn.on_start.lock().unwrap() = Some(hook(move |_| {
        let first = bump(&starts) == 1;
        async move {
            assert!(!first, "deliberate test panic");
            Ok(false)
        }
    }));
    h.service.start().await.unwrap();
    wait_for(|| h.turn.starts() == 2 && !h.service.is_active()).await;
    assert_eq!(h.turn.prompts(), vec!["breaks", "works"]);
}

/// rust-only: stopping in the middle of a batch leaves the rest for redelivery
#[tokio::test]
async fn stopping_mid_batch_leaves_the_rest_for_redelivery() {
    let admitted = shared::<Vec<TelegramBotMessage>>();
    let gate = CancellationToken::new();
    let h = harness(Options {
        batches: vec![vec![says(1, 1, "first"), says(2, 2, "second")]],
        auto_stop: false,
        bot_ingress: Some(hook({
            let (admitted, gate) = (admitted.clone(), gate.clone());
            move |message| {
                admitted.lock().unwrap().push(message);
                let gate = gate.clone();
                async move {
                    gate.cancelled().await;
                    accepted()
                }
            }
        })),
        ..Options::bound()
    });
    h.service.start().await.unwrap();
    wait_for(|| read(&admitted).len() == 1).await;
    h.service.stop();
    gate.cancel();
    settle().await;
    assert_eq!(read(&admitted).len(), 1, "the second update was never acknowledged, so Telegram sends it again");
    assert!(!h.config.offsets.lock().unwrap().contains(&3));
}

/// rust-only: outbound files are read through the turn's workspace and a refusal names only the file
#[tokio::test]
async fn outbound_files_are_read_through_the_workspace() {
    let reads = shared::<Vec<(Option<String>, String)>>();
    let mut options = Options {
        workspaces: vec![workspace("project", "Project", "/tmp/project")],
        reply:
            "Here\n<!-- telegram_attach {\"path\":\"report.pdf\"} -->\n<!-- telegram_attach {\"path\":\"../key\"} -->"
                .into(),
        read_outbound: Some(hook({
            let reads = reads.clone();
            move |(workspace_id, path): (Option<String>, String)| {
                let outside = path.starts_with("..");
                reads.lock().unwrap().push((workspace_id, path));
                async move {
                    if outside {
                        return Err("Path is outside the workspace.".to_owned());
                    }
                    Ok(OutboundAttachmentBytes {
                        bytes: vec![1],
                        name: "report.pdf".into(),
                        mime_type: "application/pdf".into(),
                    })
                }
            }
        })),
        batches: vec![vec![says(1, 1, "send it")]],
        ..Options::default()
    };
    options.settings.telegram_workspace_id = Some("project".into());
    let h = harness(options);
    h.service.start().await.unwrap();
    wait_for(|| h.api.said("Could not attach ../key: Path is outside the workspace.")).await;
    assert_eq!(h.api.documents.lock().unwrap()[..], ["report.pdf"]);
    let project = Some("project".to_owned());
    assert_eq!(read(&reads), vec![(project.clone(), "report.pdf".to_owned()), (project, "../key".to_owned())]);
}
