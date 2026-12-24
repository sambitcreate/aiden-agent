//! port-of: main/services/empty-chat-migration.test.ts

//! Launch-time artifact recovery and legacy empty-chat migration
//! (`main/index.ts` startup order): recover the display images and HTML visuals staged by an
//! interrupted turn, then run the one-time empty-chat cleanup, before any renderer, schedule or remote client can write.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_chats::display_image_store::{
    DisplayImageArtifactStore, DisplayImageAvailability, DisplayImageRecoveryChat, DisplayImageStoreError,
    RecoveredDisplayImageMessage,
};
use aiden_chats::empty_chat_migration::{
    EmptyChatMigrationDeps, EmptyChatMigrationError, is_empty_chat_migration_state, is_legacy_empty_workspace_chat,
    migrate_empty_workspace_chats,
};
use aiden_chats::generative_ui_store::{
    GenerativeUiArtifactStore, GenerativeUiStoreError, RecoveredHtmlMessage, RecoveryChat, StoreAvailability,
};
use aiden_chats::staged_recovery::{
    RecoveredArtifact, StagedArtifactRecoveryStore, StagedArtifactStartupRecovery, recover_staged_artifacts_at_startup,
};
use aiden_chats::store::{AppendMeta, ChatStoreError};
use aiden_fs::store::{DataStore, DataStoreOptions};
use aiden_json::{Object, Value, json};

use crate::app::App;

const MIGRATION_FILE: &str = "empty-workspace-chats-migration-v1.json";

struct DisplayStoreAdapter {
    store: Arc<DisplayImageArtifactStore>,
}

impl StagedArtifactRecoveryStore for DisplayStoreAdapter {
    fn pending_chat_ids(&self) -> Result<Vec<String>, String> {
        self.store.pending_chat_ids().map_err(|error| error.to_string())
    }

    fn recover(
        &self,
        chats: &[Value],
        append: &mut dyn FnMut(RecoveredArtifact) -> Result<(), String>,
    ) -> Result<(), String> {
        let recovery_chats: Vec<DisplayImageRecoveryChat> = chats
            .iter()
            .filter_map(|chat| {
                let id = chat.get("id").and_then(Value::as_str)?.to_owned();
                let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
                Some(DisplayImageRecoveryChat { id, messages })
            })
            .collect();
        let mut adapter = |message: RecoveredDisplayImageMessage| -> Result<(), DisplayImageStoreError> {
            let mut payloads = Object::new();
            payloads.insert("attachments".to_owned(), Value::Array(message.attachments));
            append(RecoveredArtifact {
                chat_id: message.chat_id,
                created_at: message.created_at,
                model: message.model,
                payloads,
            })
            .map_err(DisplayImageStoreError::Message)
        };
        self.store.recover(&recovery_chats, &mut adapter).map_err(|error| error.to_string())
    }
}

struct HtmlStoreAdapter {
    store: Arc<GenerativeUiArtifactStore>,
}

impl StagedArtifactRecoveryStore for HtmlStoreAdapter {
    fn pending_chat_ids(&self) -> Result<Vec<String>, String> {
        self.store.pending_chat_ids().map_err(|error| error.to_string())
    }

    fn recover(
        &self,
        chats: &[Value],
        append: &mut dyn FnMut(RecoveredArtifact) -> Result<(), String>,
    ) -> Result<(), String> {
        let recovery_chats: Vec<RecoveryChat> = chats
            .iter()
            .filter_map(|chat| {
                let chat = chat.as_object()?;
                Some(RecoveryChat::of(chat.get("id").and_then(Value::as_str)?, chat))
            })
            .collect();
        let adapter = |message: RecoveredHtmlMessage| -> Result<(), String> {
            let artifacts = message.html_artifacts.iter().map(|artifact| artifact.to_value()).collect();
            let mut payloads = Object::new();
            payloads.insert("htmlArtifacts".to_owned(), Value::Array(artifacts));
            append(RecoveredArtifact {
                chat_id: message.chat_id,
                created_at: message.created_at,
                model: message.model,
                payloads,
            })
        };
        self.store.recover(&recovery_chats, adapter).map_err(|error: GenerativeUiStoreError| error.to_string())
    }
}

/// `recoverStagedArtifactsAtStartup` for one store: what an interrupted turn staged becomes a
/// reply marked interrupted, so the chat is not left blocked.
fn recover_staged(app: &App, store: &dyn StagedArtifactRecoveryStore, payload_key: &str, what: &str) {
    let chats = app.services.chats.clone();
    let load_chat =
        move |chat_id: &str| chats.get(chat_id).map(|chat| chat.map(Value::Object)).map_err(|error| error.to_string());
    let chats = app.services.chats.clone();
    let mut append_message = move |chat_id: &str, message: Value| {
        chats.append_message(chat_id, &message, AppendMeta::default()).map(|_| ()).map_err(|error| error.to_string())
    };
    let mut on_error = |error: String| {
        eprintln!("aiden: could not recover staged {what} artifacts; affected chats remain blocked: {error}");
    };
    recover_staged_artifacts_at_startup(&mut StagedArtifactStartupRecovery {
        available: true,
        store,
        payload_key,
        load_chat: &load_chat,
        append_message: &mut append_message,
        on_error: &mut on_error,
    });
}

fn migration_datastore(app: &App) -> DataStore<Value> {
    let root = app.paths.user_data.clone();
    DataStore::new(
        MIGRATION_FILE,
        json!({ "version": 1, "pending": null, "complete": false }),
        Arc::new(move || root.clone()),
        DataStoreOptions::<Value> {
            file_mode: Some(0o600),
            max_bytes: Some(4 * 1024 * 1024),
            is_safe: Some(Arc::new(|value: &Value| is_empty_chat_migration_state(value))),
            reject_corrupt_write: true,
            reject_unsafe_write: true,
            ..Default::default()
        },
    )
}

/// Runs the launch recovery and legacy cleanup. Failures are logged, never fatal: a chat whose
/// payload cannot be read is preserved, and an uncertain migration resumes on the next launch.
pub fn recover_and_migrate_at_launch(app: &mut App) {
    // Image limits learned from earlier rejections, read before any chat can generate.
    aiden_agent_runtime::media::persistence::attach_profile_media_limits(&app.paths.user_data);
    // The app's own store: a second one would sweep payload files the first still lists.
    let display_store = Arc::clone(&app.services.display_image_artifacts);
    let display_available = match display_store.initialize() {
        Ok(()) => match display_store.availability() {
            Ok(DisplayImageAvailability::Available) => true,
            Ok(DisplayImageAvailability::Unavailable(reason)) => {
                eprintln!("aiden: display-image artifact staging is unavailable: {reason}");
                false
            }
            Err(error) => {
                eprintln!("aiden: display-image artifact staging could not be checked: {error}");
                false
            }
        },
        Err(error) => {
            eprintln!("aiden: display-image artifact staging initialization failed: {error}");
            false
        }
    };
    if display_available {
        recover_staged(app, &DisplayStoreAdapter { store: display_store.clone() }, "attachments", "image");
    }
    let html_store = Arc::clone(app.services.extensions.generative_ui_artifacts());
    match html_store.availability() {
        Ok(StoreAvailability::Available) => {
            recover_staged(app, &HtmlStoreAdapter { store: html_store }, "htmlArtifacts", "HTML");
        }
        Ok(StoreAvailability::Unavailable { reason }) => {
            eprintln!("aiden: generative UI artifact staging is unavailable: {reason}");
        }
        Err(error) => eprintln!("aiden: generative UI artifact staging could not be checked: {error}"),
    }
    migrate_empty_chats(app, &display_store, display_available);
    // `toolOutputStore.pruneExpired()` at launch (expired rows are also dropped on every `put`).
    if let Err(error) = app.services.tool_outputs.prune_expired() {
        eprintln!("aiden: expired tool output cleanup could not complete: {error}");
    }
}

/// The chat-scoped store only the Electron app reads today (`generativeUiArtifactStore.hasPending`).
/// Both apps share the profile, so a chat with pending generative-UI records (matched by chat id) is
/// never treated as empty; an unreadable store preserves the candidate, as TS does. Subagent runs
/// (`subagentRunStore.listByChat`) and Pi journal history are read through their own stores.
fn electron_chat_state_present(user_data: &std::path::Path, chat_id: &str) -> Result<bool, EmptyChatMigrationError> {
    let preserve = |what: &str| EmptyChatMigrationError::Message(format!("{what} could not be checked safely."));
    for list in ["generative-ui-artifacts.json", "generative-ui-artifacts-v2.json"] {
        match aiden_fs::read::read_regular_file(&user_data.join(list), Some(32 * 1024 * 1024), None) {
            Ok(bytes) => {
                let text = String::from_utf8(bytes).map_err(|_| preserve("Generative UI artifacts"))?;
                let database = aiden_json::parse(&text).map_err(|_| preserve("Generative UI artifacts"))?;
                let records = database
                    .get("records")
                    .and_then(Value::as_array)
                    .ok_or_else(|| preserve("Generative UI artifacts"))?;
                if records.iter().any(|record| record.get("chatId").and_then(Value::as_str) == Some(chat_id)) {
                    return Ok(true);
                }
            }
            Err(aiden_fs::ReadError::Io(error)) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return Err(preserve("Generative UI artifacts")),
        }
    }
    Ok(false)
}

fn migrate_empty_chats(app: &App, display_store: &Arc<DisplayImageArtifactStore>, display_available: bool) {
    let state = migration_datastore(app);
    let loaded = match state.load() {
        Ok(value) => value,
        Err(error) => {
            eprintln!("aiden: empty-chat migration receipt could not be read: {error}");
            return;
        }
    };
    if state.loaded_from_corrupt_file().unwrap_or(false) || state.loaded_from_unsafe_file().unwrap_or(false) {
        eprintln!("aiden: empty-chat migration receipt could not be read safely; the cleanup is skipped.");
        return;
    }
    if loaded.get("complete").and_then(Value::as_bool) == Some(true) {
        return;
    }
    // `eligibilityContext()`: read only after the candidate snapshot is saved. If it is unreadable,
    // every candidate is preserved and the migration still completes (no later re-snapshot).
    let workspace_ids: HashSet<String> = app.workspaces.iter().map(|workspace| workspace.id.clone()).collect();
    let user_data = app.paths.user_data.clone();
    let context: std::cell::OnceCell<Result<HashSet<String>, String>> = std::cell::OnceCell::new();
    let eligibility_context = || -> Result<&HashSet<String>, EmptyChatMigrationError> {
        context
            .get_or_init(|| {
                if !display_available {
                    return Err("Empty-chat cleanup requires readable artifact recovery stores.".to_owned());
                }
                aiden_schedule::run_ledger::scheduled_chat_ids(&user_data)
            })
            .as_ref()
            .map_err(|error| EmptyChatMigrationError::Message(error.clone()))
    };
    let migrated = {
        let state_value = loaded.clone();
        let load = || Ok(state_value.clone());
        let save = |next: Value| {
            state.save(next, &|| true).map_err(|error| EmptyChatMigrationError::Message(error.to_string()))
        };
        let chats = app.services.chats.clone();
        let list = || {
            chats
                .list(None)
                .map(|rows| rows.into_iter().map(Value::Object).collect())
                .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))
        };
        let chats = app.services.chats.clone();
        let get = |id: &str| {
            chats
                .get(id)
                .map(|chat| chat.map(Value::Object))
                .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))
        };
        let effects = app.services.effects.clone();
        let subagents_core = Arc::clone(&app.services.subagents_core);
        let pi_sessions = aiden_compaction::session_store::PiCompactionSessionStore::new(
            user_data.join("pi-compaction-sessions"),
            app.env.clock.clone(),
            app.env.ids.clone(),
        );
        let rt = tokio::runtime::Builder::new_current_thread().build().ok();
        let eligible = |chat: &Value| {
            let scheduled = eligibility_context()?;
            let Some(object) = chat.as_object() else { return Ok(false) };
            if !is_legacy_empty_workspace_chat(object, &workspace_ids, scheduled) {
                return Ok(false);
            }
            let Some(chat_id) = object.get("id").and_then(Value::as_str) else { return Ok(false) };
            if electron_chat_state_present(&user_data, chat_id)? {
                return Ok(false);
            }
            // `(await subagentRunStore.listByChat(chat.id)).length === 0`; an unreadable run history
            // preserves the chat.
            let runs = subagents_core.try_runs_for_chat(chat_id).map_err(EmptyChatMigrationError::Message)?;
            if !runs.is_empty() {
                return Ok(false);
            }
            let pending = display_store
                .has_pending(chat_id)
                .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))?;
            if pending {
                return Ok(false);
            }
            let operations = effects
                .operations_by_chat(chat_id)
                .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))?;
            let staged_effects = effects
                .effects_by_chat(chat_id)
                .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))?;
            if !operations.is_empty() || !staged_effects.is_empty() {
                return Ok(false);
            }
            let has_pi_history = match &rt {
                Some(rt) => rt
                    .block_on(pi_sessions.has_chat_history(chat_id))
                    .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))?,
                None => {
                    return Err(EmptyChatMigrationError::Message(
                        "Pi journal history could not be checked safely.".to_owned(),
                    ));
                }
            };
            Ok(!has_pi_history)
        };
        let chats = app.services.chats.clone();
        let remove = |id: &str, check: &dyn Fn(&Value) -> Result<(), EmptyChatMigrationError>| {
            if let Some(chat) = chats.get(id).map_err(|e| EmptyChatMigrationError::Message(e.to_string()))? {
                check(&Value::Object(chat))?;
            }
            if let Some(rt) = &rt {
                rt.block_on(pi_sessions.delete_chat(id))
                    .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))?;
            }
            chats
                .remove_if(
                    id,
                    Some(&|chat: Option<&Object>| match chat {
                        Some(chat) => check(&Value::Object(chat.clone()))
                            .map_err(|error| ChatStoreError::Refused(error.to_string())),
                        None => Ok(()),
                    }),
                )
                .map_err(|error| EmptyChatMigrationError::Message(error.to_string()))
        };
        let reported = std::cell::Cell::new(false);
        let on_preserved = |error: &EmptyChatMigrationError| {
            // `reportedPreservation`: one warning per launch.
            if !reported.replace(true) {
                eprintln!("aiden: empty-chat cleanup preserved records it could not read safely: {error}");
            }
        };
        migrate_empty_workspace_chats(&EmptyChatMigrationDeps {
            load: &load,
            save: &save,
            list: &list,
            get: &get,
            eligible: &eligible,
            remove: &remove,
            on_preserved: Some(&on_preserved),
        })
    };
    match migrated {
        Ok(0) => {}
        Ok(removed) => eprintln!("aiden: removed {removed} legacy empty workspace chat(s)."),
        Err(EmptyChatMigrationError::Snapshot(error)) => {
            eprintln!("aiden: empty-chat migration could not save its snapshot: {error}");
        }
        Err(error) => {
            eprintln!("aiden: empty-chat migration is incomplete and will resume on the next launch: {error}");
        }
    }
}
