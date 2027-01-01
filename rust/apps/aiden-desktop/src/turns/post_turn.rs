//! Decoupled post-turn settlement wiring for the desktop app (B-35, origin/main `#1165`).
//!
//! Non-critical post-turn side effects (display-image artifact cleanup, generative-UI HTML commit,
//! design-canvas placement, and subagent transcript flush) run on
//! [`Services::post_turn_settlement`] in per-chat FIFO order with bounded retries after the durable
//! assistant message write and terminal `run_records` delta settlement have already completed.

use std::path::PathBuf;
use std::sync::Arc;

use aiden_chat_orchestration::{
    DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS, DEFAULT_POST_TURN_SHUTDOWN_TIMEOUT_MS, PostTurnSettlementQueue,
    PostTurnSettlementQueueOptions, PostTurnSettlementTaskOptions,
};
use aiden_chats::deletion::{ChatDeletionGate, OwnedChatDeletionRelease};
use aiden_chats::store::ChatStore;
use aiden_json::{Object, Value};
use aiden_shell::host::LoadState;
use aiden_subagents::supervisor::SUBAGENT_TRANSCRIPT_TURN_END_WAIT_MS;

use crate::app::{App, AppEvent, Services, UiEvent};
use crate::app_proposals::WindowTask;
use crate::turns::reply_visuals::TurnVisuals;

/// Queue task label for staged display-image artifact cleanup after a reply persists.
pub(crate) const DISPLAY_IMAGE_CLEANUP_LABEL: &str = "display-image-artifact-cleanup";
/// Queue task label for committing a saved reply's staged HTML visuals.
pub(crate) const HTML_ARTIFACT_COMMIT_LABEL: &str = "generative-ui-artifact-commit";

/// Creates the desktop's [`PostTurnSettlementQueue`] with retry and abandonment logging matching
/// `main/services/post-turn-settlement-queue.ts` (`#1165`).
pub(crate) fn new_queue() -> Arc<PostTurnSettlementQueue> {
    PostTurnSettlementQueue::new(PostTurnSettlementQueueOptions {
        on_retry: Some(Arc::new(|info| {
            eprintln!(
                "aiden: post-turn settlement retrying {} for chat {} (attempt {}/{}, delay {}ms): {}",
                info.label, info.chat_id, info.attempt, info.max_retries, info.delay_ms, info.error
            );
        })),
        on_exhausted: Some(Arc::new(|info| {
            eprintln!(
                "aiden: post-turn settlement abandoned {} for chat {} after {} attempts: {}",
                info.label, info.chat_id, info.attempts, info.error
            );
        })),
        ..PostTurnSettlementQueueOptions::default()
    })
}

/// The settlement of the reply a chat write just saved. It carries the message as the store holds
/// it: its images are references to stored files, not the bytes the reply was written with.
pub(super) fn saved_reply_settlement(
    chat: &Object,
    message_id: &str,
    previous_summary_revision: Option<&str>,
) -> aiden_chats::ChatTurnSettlement {
    let saved = chat.get("messages").and_then(Value::as_array).and_then(|messages| {
        let mut newest_first = messages.iter().rev().filter_map(Value::as_object);
        newest_first.find(|message| message.get("id").and_then(Value::as_str) == Some(message_id))
    });
    aiden_chats::chat_turn_settlement_for_renderer(chat, saved, previous_summary_revision)
}

/// Publishes the terminal `chat:done` / `chat:error` event to `run_records` (`cancelled: true` on
/// a stopped turn's) with a constant-size delta `settlement` payload when a turn persisted a chat
/// update, then settles `run_records` and `progress_events`.
pub(super) fn publish_terminal_run_event(
    services: &Services,
    chat_id: &str,
    stream_id: Option<&str>,
    cancelled: bool,
    has_error: bool,
    settlement: Option<&aiden_chats::ChatTurnSettlement>,
) {
    let Some(stream_id) = stream_id else { return };
    let channel = if has_error { "chat:error" } else { "chat:done" };
    let mut payload = Object::new();
    if cancelled {
        payload.insert("cancelled", true.into());
    }
    if let Some(delta) = settlement {
        payload.insert("settlement", Value::Object(delta.to_object()));
    }
    services.run_records.publish(stream_id, channel, &Value::Object(payload));
    services.run_records.settle(stream_id);
    services.progress_events.settle(chat_id, stream_id);
}

/// Enqueues non-critical post-turn side effects onto the per-chat FIFO
/// [`Services::post_turn_settlement`] queue so turn settlement is not blocked by disk cleanup,
/// HTML artifact commit, design-canvas placement, or subagent transcript flushing.
pub(super) fn enqueue_post_turn_side_effects(app: &App, chat_id: &str, persisted_chat: &Object, visuals: TurnVisuals) {
    let queue = Arc::clone(&app.services.post_turn_settlement);
    let opts = PostTurnSettlementTaskOptions::default();
    let (staged_images, staged_html) =
        (&app.services.display_image_artifacts, app.services.extensions.generative_ui_artifacts());
    visuals.settle_staged(&queue, staged_images, staged_html, &app.services.ui, chat_id);
    let TurnVisuals { images: displayed_images, html: presented_html_visuals, .. } = visuals;

    let chat_design_on = app.services.design.is_chat_design_mode_on(chat_id)
        || persisted_chat.get("designMode") == Some(&Value::Bool(true));
    if app.services.design.design_mode_enabled() && chat_design_on {
        let design = Arc::clone(&app.services.design);
        let cid = chat_id.to_owned();
        let view_state = app.design_pane.mode_store.design_canvas_view_for(&cid);
        let pages = design.turn_pages(&cid, view_state);

        if !presented_html_visuals.is_empty() {
            let canvas_artifacts: Vec<aiden_design_canvas::canvas_tools::artifact_frames::CanvasArtifact> =
                presented_html_visuals
                    .into_iter()
                    .map(|item| aiden_design_canvas::canvas_tools::artifact_frames::CanvasArtifact {
                        media_id: item.artifact.media_id,
                        title: item.artifact.title,
                    })
                    .collect();
            let d_art = Arc::clone(&design);
            let cid_art = cid.clone();
            let pages_art = pages.clone();
            queue.enqueue(
                chat_id,
                "design-canvas-place-artifacts",
                Arc::new(move || {
                    let d_art = Arc::clone(&d_art);
                    let cid_art = cid_art.clone();
                    let pages_art = pages_art.clone();
                    let artifacts = canvas_artifacts.clone();
                    Box::pin(async move {
                        crate::design::place_turn_artifacts(&d_art, &cid_art, &pages_art, &artifacts).await.map(|_| ())
                    })
                }),
                opts,
            );
        }

        if !displayed_images.is_empty()
            && let Some(ws_root) = app
                .services
                .tool_folders
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(chat_id)
                .cloned()
        {
            let image_names: Vec<String> =
                displayed_images.into_iter().map(|img| img.artifact.attachment.name).collect();
            let d_img = Arc::clone(&design);
            queue.enqueue(
                chat_id,
                "design-canvas-place-images",
                Arc::new(move || {
                    let d_img = Arc::clone(&d_img);
                    let cid = cid.clone();
                    let pages = pages.clone();
                    let ws_root: PathBuf = ws_root.clone();
                    let names = image_names.clone();
                    Box::pin(async move {
                        let mut canvas_images = Vec::new();
                        for raw in &names {
                            let rel = raw.trim();
                            if rel.is_empty() || rel.starts_with('/') || rel.contains("..") {
                                continue;
                            }
                            let candidate = ws_root.join(rel);
                            if candidate.is_file()
                                && let Ok((w, h)) = image::image_dimensions(&candidate)
                                && w > 0
                                && h > 0
                            {
                                canvas_images.push(aiden_design_canvas::canvas_tools::artifact_frames::CanvasImage {
                                    path: rel.to_owned(),
                                    width: f64::from(w),
                                    height: f64::from(h),
                                });
                            }
                        }
                        if !canvas_images.is_empty() {
                            crate::design::place_turn_images(&d_img, &cid, &pages, &canvas_images).await.map(|_| ())?;
                        }
                        Ok(())
                    })
                }),
                opts,
            );
        }
    }

    let sups = app.services.subagents.chat_supervisors(chat_id);
    if !sups.is_empty() {
        queue.enqueue(
            chat_id,
            "subagent-transcript-flush",
            Arc::new(move || {
                let sups = sups.clone();
                Box::pin(async move {
                    for sup in &sups {
                        sup.flush_transcripts_only(Some(SUBAGENT_TRANSCRIPT_TURN_END_WAIT_MS)).await;
                    }
                    Ok(())
                })
            }),
            opts,
        );
    }
}

/// Shows a settled turn in the sidebar and the open transcript without listing every chat or making
/// the chat's other messages again. Anything the settlement does not fit falls back to
/// `reload_chats` / `reload_transcript` (`#1165`).
pub(super) fn apply_settled_turn_to_window(
    app: &mut App,
    chat_id: &str,
    settlement: Option<&aiden_chats::ChatTurnSettlement>,
) {
    let mut sidebar_merged = false;
    if let Some(delta) = settlement
        && app.sidebar.load == LoadState::Ready
        && !app.palette_faults.chats_list_fails
        && let Some(pos) = app.sidebar.chats.iter().position(|c| c.id == chat_id)
    {
        let meta = &delta.meta;
        let row = &mut app.sidebar.chats[pos];
        if let Some(title) = meta.get("title").and_then(Value::as_str) {
            row.title = title.to_owned();
        }
        if let Some(updated_at) = meta.get("updatedAt").and_then(Value::as_f64) {
            row.last_activity_at = updated_at.max(row.created_at);
        }
        row.last_assistant_at = meta.get("lastAssistantAt").and_then(Value::as_f64);
        row.last_assistant_sequence = meta.get("lastAssistantSequence").and_then(Value::as_f64);
        row.failed = meta.get("lastAssistantFailed").and_then(Value::as_bool).unwrap_or(false);
        row.state = if app.turns.live.contains_key(chat_id) || app.subagents_ui.has_active_background_run(chat_id) {
            aiden_shared::chat_row_state::ChatRowState::Working
        } else {
            aiden_shared::chat_row_state::ChatRowState::Idle
        };
        let new_title = row.title.clone();
        app.sidebar.chats.sort_by(|a, b| b.last_activity_at.total_cmp(&a.last_activity_at));
        if app.ready
            && let Some(previous) = app.known_titles.get(chat_id)
            && *previous != new_title
        {
            app.title_reveal = Some(aiden_shell::top_bar_presence::TitleReveal::new(chat_id, previous, &new_title));
        }
        app.known_titles.insert(chat_id.to_owned(), new_title);
        app.prune_dead_opened_chats();
        sidebar_merged = true;
    }
    if !sidebar_merged {
        app.reload_chats();
    }

    if app.transcript.chat_id == chat_id {
        let merged = settlement.is_some_and(|delta| app.try_apply_transcript_settlement(chat_id, delta));
        if !merged {
            app.reload_transcript();
        }
    }
}

/// `drainPostTurnSettlement`'s warning: the caller goes on either way.
fn note_drain(chat_id: &str, drained: bool) {
    if !drained {
        eprintln!(
            "aiden: queued post-turn settlement for chat {chat_id} did not finish within \
             {DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS}ms; continuing."
        );
    }
}

/// Waits for `chat_id`'s queued post-turn work before the chat is moved or deleted
/// (`drainPostTurnSettlement`).
pub(crate) async fn drain(queue: &PostTurnSettlementQueue, chat_id: &str) {
    note_drain(chat_id, queue.drain_chat(chat_id, Some(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS)).await);
}

/// [`drain`] for a caller without an async context.
pub(crate) fn drain_blocking(queue: &PostTurnSettlementQueue, chat_id: &str) {
    note_drain(chat_id, queue.drain_chat_blocking(chat_id, Some(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS)));
}

/// Drains the queued cleanup of `chat_id`'s staged images and HTML visuals without waiting behind
/// slower post-turn tasks (such as subagent transcript flushes) queued afterwards.
pub(crate) fn drain_artifact_cleanup(queue: &PostTurnSettlementQueue, chat_id: &str) {
    for label in [DISPLAY_IMAGE_CLEANUP_LABEL, HTML_ARTIFACT_COMMIT_LABEL] {
        let timeout = Some(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS);
        note_drain(chat_id, queue.drain_label_blocking(chat_id, label, timeout));
    }
}

/// Offloads draining queued post-turn work for `chat_id` onto the background Tokio runtime when
/// work is pending and a background runtime is active, then runs `finish` back on the UI thread
/// via [`AppEvent::WindowTask`]. Returns `true` if deferred asynchronously (caller returns
/// immediately without blocking the UI thread), or `false` when already idle or running without a
/// background runtime.
pub(crate) fn run_after_drain(app: &App, chat_id: &str, finish: impl FnOnce(&mut App) + Send + 'static) -> bool {
    if !app.services.post_turn_settlement.has_pending(chat_id) {
        return false;
    }
    let Some(bg) = app.services.background.as_ref() else {
        return false;
    };
    let queue = Arc::clone(&app.services.post_turn_settlement);
    let ui = app.services.ui.clone();
    let cid = chat_id.to_owned();
    bg.runtime.spawn(async move {
        drain(&queue, &cid).await;
        ui.send(UiEvent::App(AppEvent::WindowTask(WindowTask::from_fn(finish))));
    });
    true
}

/// Deletes a draft or persisted chat without blocking the UI thread while post-turn side effects
/// are still pending (draining asynchronously on the background runtime before removing).
pub(crate) fn delete_chat_entry(app: &mut App, id: &str) -> Result<(), String> {
    if app.turns.live.contains_key(id) || app.turns.manual_compacting.contains_key(id) {
        return Err("Finish or stop the current run before deleting this chat.".to_owned());
    }
    if app.is_draft(id) && app.services.chats.get(id).ok().flatten().is_none() {
        app.navigation.cancel_for_chat(id);
        app.draft_workspaces.remove(id);
        if app.draft_id == id {
            app.draft_id = aiden_subagents::new_ids::new_safe_uuid(app.env.ids.as_ref());
        }
        app.cleanup_deleted_chat_state(id);
        app.sync();
        return Ok(());
    }
    if app.services.post_turn_settlement.has_pending(id) {
        // Refused before the chat closes, as `remove` does: a feature's own run never sees its chat
        // being deleted.
        if let Some(chat) = app.services.chats.get(id).ok().flatten() {
            aiden_chats::title::assert_rename_allowed_from_chat(&chat, true)?;
        }
        // Closed before the wait: a message or a second delete must not slip in while the queued
        // work still runs. Every way out of here, a drain nobody finishes included, opens it again.
        let held = HeldChatDeletion::begin(&app.services.deleting_chats, id)?;
        let chat_id = id.to_owned();
        if run_after_drain(app, id, move |app| {
            if let Err(error) = finish_delete_chat_entry(app, &chat_id, Some(held)) {
                app.toast_error_now(&error, None);
            }
        }) {
            return Ok(());
        }
    }
    finish_delete_chat_entry(app, id, None)
}

/// A chat closed to new turns before the service that deletes it runs. Dropping it opens the chat.
pub(crate) struct HeldChatDeletion(Option<OwnedChatDeletionRelease>);

impl HeldChatDeletion {
    pub(crate) fn begin(gate: &Arc<ChatDeletionGate>, chat_id: &str) -> Result<Self, String> {
        gate.begin_owned(chat_id).map(|release| Self(Some(release)))
    }

    /// Hands the release to the deletion itself, which may keep the chat closed for good.
    pub fn into_release(mut self) -> Option<OwnedChatDeletionRelease> {
        self.0.take()
    }
}

impl Drop for HeldChatDeletion {
    fn drop(&mut self) {
        if let Some(release) = self.0.take() {
            release.release();
        }
    }
}

fn finish_delete_chat_entry(app: &mut App, id: &str, held: Option<HeldChatDeletion>) -> Result<(), String> {
    // A reply that this window did not start (a phone's, a scheduled task's) counts as well: the
    // window's thread must not wait for it to stop.
    let replying =
        app.services.background.as_ref().is_some_and(|started| started.service.stream_id_for_chat(id).is_some());
    if replying || app.turns.live.contains_key(id) || app.turns.manual_compacting.contains_key(id) {
        return Err("Finish or stop the current run before deleting this chat.".to_owned());
    }
    if held.is_none() && app.services.deleting_chats.is_deleting(id) {
        return Err("This chat is already being deleted.".to_owned());
    }
    let deleted_workspace = crate::workspaces::chat_workspace_id(app, id);
    app.chat_application().deps().remove_chat(
        id,
        held,
        &aiden_chats::application::ChatMutationOptions { reject_feature_owned: true, ..Default::default() },
    )?;
    app.after_chat_removed(id, deleted_workspace.as_deref());
    Ok(())
}

/// Flushes pending post-turn settlement tasks and any coalesced `index.json` rewrite during clean
/// app shutdown (`main/shutdown-budgets.ts`, origin/main `#1165`).
pub(crate) fn shutdown(settlement: &PostTurnSettlementQueue, chats: &ChatStore) {
    if !settlement.flush_all_blocking(Some(DEFAULT_POST_TURN_SHUTDOWN_TIMEOUT_MS)) {
        eprintln!("aiden: quit before every chat's post-turn work finished");
    }
    if let Err(error) = chats.flush_index() {
        eprintln!("aiden: could not flush coalesced chat index on shutdown: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use aiden_chats::chat_artifacts::{ChatImageArtifact, ChatImageAttachment};
    use aiden_chats::store::{AppendMeta, NewChat};
    use aiden_fake_provider::FakeProvider;
    use aiden_json::json;
    use aiden_remote_host::host_runs::HostRunRead;
    use aiden_remote_server::chat_deletion::GatedChats;
    use aiden_remote_server::chats::ChatBackend as _;
    use aiden_remote_server::run_records::RunRecordOrigin;
    use tokio::sync::Notify;

    use super::*;
    use crate::turns::recovery::{guard_image_recovery_send, image_recovery_state};
    use crate::turns::tests::test_app_prepared;

    const PNG: &str =
        "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVQIHWP4z8DwHwAFgAI/ScL2aQAAAABJRU5ErkJggg==";

    fn create_chat(app: &App) -> Object {
        app.services
            .chats
            .create(NewChat {
                title: Some("Settlement test".to_owned()),
                provider_id: Some("fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..NewChat::default()
            })
            .unwrap()
    }

    fn text(object: &Object, key: &str) -> String {
        object.get(key).and_then(Value::as_str).unwrap().to_owned()
    }

    #[test]
    fn a_settled_turn_publishes_a_delta_joins_the_window_and_is_drained_on_delete_and_quit() {
        let provider = FakeProvider::start().expect("fake provider");
        let (mut app, _dir) = test_app_prepared(&provider, |_| {});
        let chat = create_chat(&app);
        let chat_id = text(&chat, "id");
        app.reload_chats();
        app.transcript.chat_id.clone_from(&chat_id);
        app.reload_transcript();
        let question = json!({ "id": "u_1", "role": "user", "content": "Ready?", "createdAt": 1_767_225_600_000.0 });
        let asked = app.services.chats.append_message(&chat_id, &question, AppendMeta::default()).unwrap();
        app.reload_transcript();
        let reply = json!({ "id": "a_1", "role": "assistant", "content": "Done!", "createdAt": 1_767_225_600_100.0 });
        let persisted = app.services.chats.append_message(&chat_id, &reply, AppendMeta::default()).unwrap();
        let before = text(&asked, "summaryRevision");
        let settlement = aiden_chats::chat_turn_settlement_for_renderer(&persisted, reply.as_object(), Some(&before));

        // 1. The run's journal ends with the saved reply's id, taken from the delta.
        app.services.run_records.begin("stream_1", &chat_id, RunRecordOrigin::Renderer);
        publish_terminal_run_event(&app.services, &chat_id, Some("stream_1"), false, false, Some(&settlement));
        let journal = Arc::clone(app.services.run_records.journal().expect("the Remote journal"));
        let HostRunRead::Events { events, .. } = journal.read("stream_1", 0.0, None, false).unwrap() else {
            panic!("a short run keeps every event")
        };
        let done = events.last().expect("a terminal event");
        assert!(done.terminal);
        assert_eq!(done.payload.get("messageId").and_then(Value::as_str), Some("a_1"));

        // 2. The sidebar row and the open transcript take the reply without listing every chat.
        let lists = app.palette_faults.chats_list_calls;
        apply_settled_turn_to_window(&mut app, &chat_id, Some(&settlement));
        assert_eq!(app.palette_faults.chats_list_calls, lists, "a settled turn lists no chats");
        let shown = |app: &App| app.transcript.messages.iter().map(|message| message.id.clone()).collect::<Vec<_>>();
        assert_eq!(shown(&app), ["u_1", "a_1"]);
        let at = |chat: &Object| chat.get("updatedAt").and_then(Value::as_f64).unwrap();
        let row = app.sidebar.chats.iter().find(|row| row.id == chat_id).expect("the chat's row");
        assert_eq!(row.last_activity_at, at(&persisted));
        app.reload_transcript();
        assert_eq!(shown(&app), ["u_1", "a_1"], "the saved chat says the same");

        // 3. A settlement that skips a message it never saw reads the chat again instead.
        let missed = json!({ "id": "u_2", "role": "user", "content": "And?", "createdAt": 1_767_225_600_200.0 });
        let missed = app.services.chats.append_message(&chat_id, &missed, AppendMeta::default()).unwrap();
        let next = json!({ "id": "a_2", "role": "assistant", "content": "Yes.", "createdAt": 1_767_225_600_300.0 });
        let persisted = app.services.chats.append_message(&chat_id, &next, AppendMeta::default()).unwrap();
        let revision = text(&missed, "summaryRevision");
        let settlement = aiden_chats::chat_turn_settlement_for_renderer(&persisted, next.as_object(), Some(&revision));
        apply_settled_turn_to_window(&mut app, &chat_id, Some(&settlement));
        assert_eq!(shown(&app), ["u_1", "a_1", "u_2", "a_2"]);

        // 4. Quit waits for queued work and writes the index; deleting does the queued work first.
        let ran = Arc::new(AtomicUsize::new(0));
        let queue_work = |app: &App| {
            let ran = Arc::clone(&ran);
            app.services.post_turn_settlement.enqueue(
                chat_id.as_str(),
                "test-deferred-cleanup",
                Arc::new(move || {
                    let ran = Arc::clone(&ran);
                    Box::pin(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        ran.fetch_add(1, Ordering::SeqCst);
                        Ok(())
                    })
                }),
                PostTurnSettlementTaskOptions::default(),
            );
        };
        queue_work(&app);
        shutdown(&app.services.post_turn_settlement, &app.services.chats);
        assert_eq!(ran.load(Ordering::SeqCst), 1, "quit drains queued post-turn work");
        let index = std::fs::read_to_string(app.paths.user_data.join("chats").join("index.json")).unwrap();
        assert!(index.contains(&text(&persisted, "summaryRevision")), "quit writes the coalesced index: {index}");
        queue_work(&app);
        app.chat_application().remove(&chat_id, &Default::default()).unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 2, "a delete drains queued post-turn work");
        assert!(app.services.chats.get(&chat_id).unwrap().is_none());
    }

    #[test]
    fn a_quick_message_after_an_image_reply_waits_for_the_image_cleanup_only() {
        let provider = FakeProvider::start().expect("fake provider");
        let (app, _dir) = test_app_prepared(&provider, |_| {});
        let chat_id = text(&create_chat(&app), "id");
        let queue = &app.services.post_turn_settlement;
        // `display_image` staged a picture during the turn.
        let stage = |id: &str| {
            let attachment = ChatImageAttachment {
                id: id.to_owned(),
                name: "chart.png".to_owned(),
                mime_type: "image/png".to_owned(),
                size: 70,
                data: PNG.to_owned(),
            };
            let artifact = ChatImageArtifact { attachment };
            app.services
                .display_image_artifacts
                .stage(&chat_id, "gen-1", Some("fake-model"), &artifact, 1)
                .expect("stage the picture");
        };
        stage("img_1");
        assert!(image_recovery_state(&app, &chat_id).pending, "a staged picture nobody cleans up needs recovery");

        // Its cleanup waits, and a transcript flush waits behind it.
        let release = Arc::new(Notify::new());
        let (gate, store, cid) =
            (Arc::clone(&release), Arc::clone(&app.services.display_image_artifacts), chat_id.clone());
        queue.enqueue(
            chat_id.as_str(),
            DISPLAY_IMAGE_CLEANUP_LABEL,
            Arc::new(move || {
                let (gate, store, cid) = (Arc::clone(&gate), Arc::clone(&store), cid.clone());
                Box::pin(async move {
                    gate.notified().await;
                    store.remove(&cid, &["img_1".to_owned()]).map_err(|error| error.to_string())
                })
            }),
            PostTurnSettlementTaskOptions::default(),
        );
        let (flushed, hold) = (Arc::new(AtomicBool::new(false)), Arc::new(Notify::new()));
        let (done, gate) = (Arc::clone(&flushed), Arc::clone(&hold));
        queue.enqueue(
            chat_id.as_str(),
            "subagent-transcript-flush",
            Arc::new(move || {
                let (done, gate) = (Arc::clone(&done), Arc::clone(&gate));
                Box::pin(async move {
                    gate.notified().await;
                    done.store(true, Ordering::SeqCst);
                    Ok(())
                })
            }),
            PostTurnSettlementTaskOptions::default(),
        );
        assert!(!image_recovery_state(&app, &chat_id).pending, "a queued cleanup is no recovery error");
        release.notify_one();
        guard_image_recovery_send(&app, &chat_id).expect("the next message goes out once the cleanup is done");
        assert!(!flushed.load(Ordering::SeqCst), "it does not wait for the transcript flush");
        assert!(!app.services.display_image_artifacts.has_pending(&chat_id).unwrap());
        hold.notify_one();

        // A cleanup that was given up on is a recovery error again.
        stage("img_2");
        queue.enqueue_sync(
            chat_id.as_str(),
            DISPLAY_IMAGE_CLEANUP_LABEL,
            || Err("the disk is full".to_owned()),
            PostTurnSettlementTaskOptions { max_retries: Some(0) },
        );
        assert!(guard_image_recovery_send(&app, &chat_id).is_err());
        assert!(image_recovery_state(&app, &chat_id).pending);
        shutdown(&app.services.post_turn_settlement, &app.services.chats);
    }

    #[test]
    fn a_paired_phones_delete_waits_for_queued_work_that_still_reads_the_chat() {
        let provider = FakeProvider::start().expect("fake provider");
        let (app, _dir) = test_app_prepared(&provider, |_| {});
        let chat = create_chat(&app);
        let (chat_id, revision) = (text(&chat, "id"), text(&chat, "summaryRevision"));
        let order = Arc::new(Mutex::new(Vec::new()));
        let (log, store, cid) = (Arc::clone(&order), Arc::clone(&app.services.chats), chat_id.clone());
        app.services.post_turn_settlement.enqueue(
            chat_id.as_str(),
            "deferred-post-turn-write",
            Arc::new(move || {
                let (log, store, cid) = (Arc::clone(&log), Arc::clone(&store), cid.clone());
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    let present = store.get(&cid).is_ok_and(|chat| chat.is_some());
                    log.lock().unwrap().push(if present { "work with the chat" } else { "work without the chat" });
                    Ok(())
                })
            }),
            PostTurnSettlementTaskOptions::default(),
        );
        let log = Arc::clone(&order);
        let gated = GatedChats::new(
            app.services.chats.clone(),
            Arc::clone(&app.services.deleting_chats),
            Arc::new(move |_| log.lock().unwrap().push("deleted")),
        )
        .with_remover(crate::remote_api::chat_deletion::remover(
            Arc::clone(&app.workspace_changes.runtime),
            Arc::clone(&app.services.deleting_chats),
        ));
        gated.remove(&chat_id, &revision).expect("the phone deletes the chat");
        assert_eq!(*order.lock().unwrap(), ["work with the chat", "deleted"]);
        assert!(app.services.chats.get(&chat_id).unwrap().is_none());
    }
}
