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
use aiden_json::{Object, Value};
use aiden_shell::host::LoadState;

use crate::app::{App, AppEvent, Services, UiEvent};
use crate::app_proposals::WindowTask;
use crate::turns::extensions::{PendingHtmlVisual, PendingImage};

/// Queue task label for staged display-image artifact cleanup after a reply persists.
pub(crate) const DISPLAY_IMAGE_CLEANUP_LABEL: &str = "display-image-artifact-cleanup";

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

/// Publishes the terminal `chat:done` / `chat:error` / `chat:cancelled` event to `run_records`
/// with a constant-size delta `settlement` payload when a turn persisted a chat update, then
/// settles `run_records` and `progress_events`.
pub(super) fn publish_terminal_run_event(
    services: &Services,
    chat_id: &str,
    stream_id: Option<&str>,
    cancelled: bool,
    has_error: bool,
    settlement: Option<&aiden_chats::ChatTurnSettlement>,
) {
    let Some(stream_id) = stream_id else { return };
    let channel = if has_error {
        "chat:error"
    } else if cancelled {
        "chat:cancelled"
    } else {
        "chat:done"
    };
    let mut payload = Object::new();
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
///
/// Fast artifact cleanup/commit tasks are queued ahead of `subagent-transcript-flush` (which can
/// take up to 5 s) and wake the window when they settle so image-recovery state never flashes a
/// stale banner or blocks a quick follow-up message.
pub(super) fn enqueue_post_turn_side_effects(
    app: &App,
    chat_id: &str,
    persisted_chat: &Object,
    displayed_images: Vec<PendingImage>,
    presented_html_visuals: Vec<PendingHtmlVisual>,
) {
    let queue = Arc::clone(&app.services.post_turn_settlement);
    let opts = PostTurnSettlementTaskOptions::default();

    if !displayed_images.is_empty() {
        let store = Arc::clone(&app.services.display_image_artifacts);
        let wake = app.services.wake.clone();
        let cid = chat_id.to_owned();
        let ids: Vec<String> = displayed_images.iter().map(|img| img.artifact.attachment.id.clone()).collect();
        queue.enqueue_sync(
            chat_id,
            DISPLAY_IMAGE_CLEANUP_LABEL,
            move || {
                let res = store.remove(&cid, &ids).map_err(|e| format!("display-image cleanup: {e}"));
                wake.wake();
                res
            },
            opts,
        );
    }

    if !presented_html_visuals.is_empty() {
        let store = Arc::clone(app.services.extensions.generative_ui_artifacts());
        let wake = app.services.wake.clone();
        let cid = chat_id.to_owned();
        let media_ids: Vec<String> = presented_html_visuals.iter().map(|item| item.artifact.media_id.clone()).collect();
        queue.enqueue_sync(
            chat_id,
            "generative-ui-artifact-commit",
            move || {
                let refs: Vec<&str> = media_ids.iter().map(String::as_str).collect();
                let res = store.commit(&cid, &refs).map_err(|e| format!("html artifact commit: {e}"));
                wake.wake();
                res
            },
            opts,
        );
    }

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
                        sup.flush_transcripts_only(Some(5_000)).await;
                    }
                    Ok(())
                })
            }),
            opts,
        );
    }
}

/// Applies a settled turn delta to the sidebar list and open transcript in O(1) using
/// [`aiden_chats::apply_chat_turn_settlement`] when possible, falling back to `reload_chats` /
/// `reload_transcript` on missing cache or any fail-closed rejection (`#1165`).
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

/// Drains queued display-image artifact cleanup for `chat_id` without waiting behind slower
/// post-turn tasks (such as subagent transcript flushes) queued afterwards.
pub(crate) fn drain_image_cleanup(services: &Services, chat_id: &str) {
    let _drained = services.post_turn_settlement.drain_label_blocking(
        chat_id,
        DISPLAY_IMAGE_CLEANUP_LABEL,
        Some(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS),
    );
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
        let _drained = queue.drain_chat(&cid, Some(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS)).await;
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
            app.draft_id = app.env.ids.uuid();
        }
        app.cleanup_deleted_chat_state(id);
        app.sync();
        return Ok(());
    }
    if app.services.deleting_chats.is_deleting(id) {
        return Err("This chat is already being deleted.".to_owned());
    }
    let chat_id = id.to_owned();
    if run_after_drain(app, id, move |app| {
        if let Err(error) = finish_delete_chat_entry(app, &chat_id) {
            app.toast_error_now(&error, None);
        }
    }) {
        return Ok(());
    }
    finish_delete_chat_entry(app, id)
}

fn finish_delete_chat_entry(app: &mut App, id: &str) -> Result<(), String> {
    if app.turns.live.contains_key(id) || app.turns.manual_compacting.contains_key(id) {
        return Err("Finish or stop the current run before deleting this chat.".to_owned());
    }
    if app.services.deleting_chats.is_deleting(id) {
        return Err("This chat is already being deleted.".to_owned());
    }
    let deleted_workspace = crate::workspaces::chat_workspace_id(app, id);
    let service = app.chat_application();
    service.remove(
        id,
        &aiden_chats::application::ChatMutationOptions { reject_feature_owned: true, ..Default::default() },
    )?;
    app.after_chat_removed(id, deleted_workspace.as_deref());
    Ok(())
}

/// Drains queued post-turn side effects for `chat_id` before a paired phone deletes the chat
/// (`remote_api.rs` -> `GatedChats::with_before_delete`).
pub(crate) fn before_remote_delete(
    queue: Arc<PostTurnSettlementQueue>,
) -> aiden_remote_server::chat_deletion::OnChatDeleted {
    Arc::new(move |chat_id: &str| {
        let _drained = queue.drain_chat_blocking(chat_id, Some(DEFAULT_POST_TURN_DRAIN_TIMEOUT_MS));
    })
}

/// Flushes pending post-turn settlement tasks and any coalesced `index.json` rewrite during clean
/// app shutdown (`main/shutdown-budgets.ts`, origin/main `#1165`).
pub(crate) fn shutdown(services: &Services) {
    let _flushed = services.post_turn_settlement.flush_all_blocking(Some(DEFAULT_POST_TURN_SHUTDOWN_TIMEOUT_MS));
    if let Err(error) = services.chats.flush_index() {
        eprintln!("aiden: could not flush coalesced chat index on shutdown: {error}");
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    use aiden_chat_orchestration::PostTurnSettlementTaskOptions;
    use aiden_fake_provider::FakeProvider;
    use aiden_json::{Object, Value, json};
    use aiden_remote_server::chats::ChatBackend as _;
    use tokio::sync::Notify;

    use super::{
        DISPLAY_IMAGE_CLEANUP_LABEL, apply_settled_turn_to_window, delete_chat_entry, publish_terminal_run_event,
        shutdown,
    };
    use crate::turns::recovery::{guard_image_recovery_send, image_recovery_state};

    #[test]
    fn desktop_app_wires_post_turn_settlement_drain_shutdown_and_delta_done_event() {
        let provider = FakeProvider::start();
        let (mut app, _dir) = super::super::tests::test_app_prepared(&provider, |_| {});
        let chat = app
            .services
            .chats
            .create(aiden_chats::CreateChatInput {
                title: Some("Settlement test".to_owned()),
                workspace_id: None,
                provider_id: Some("fake-lm".to_owned()),
                model: Some("fake-model".to_owned()),
                ..Default::default()
            })
            .unwrap();
        let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
        app.reload_chats();
        app.transcript.chat_id = chat_id.clone();
        app.reload_transcript();
        let prev_rev = chat.get("summaryRevision").and_then(Value::as_str).map(str::to_owned);

        let assistant_msg = json!({
            "id": "a_settled_1",
            "role": "assistant",
            "content": "Done!",
            "createdAt": 1_767_225_600_100.0
        });
        let persisted =
            app.services.chats.append_message(&chat_id, &assistant_msg, aiden_chats::AppendMeta::default()).unwrap();

        // 1. Constant-size delta settlement published on terminal chat:done run record.
        let settlement =
            aiden_chats::chat_turn_settlement_for_renderer(&persisted, assistant_msg.as_object(), prev_rev.as_deref());
        let stream_id = "stream_post_turn_1";
        app.services.run_records.begin(stream_id, &chat_id, aiden_remote_host::streams::HostRunOrigin::Renderer);
        let seen_done = Arc::new(std::sync::Mutex::new(None::<Object>));
        let seen_c = Arc::clone(&seen_done);
        let _sub = app.services.run_records.subscribe(
            stream_id,
            Arc::new(move |event| {
                if event.event_type == "done" {
                    *seen_c.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(event.payload.clone());
                }
            }),
        );
        publish_terminal_run_event(&app.services, &chat_id, Some(stream_id), false, false, Some(&settlement));
        let payload = seen_done
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .expect("terminal done event must be projected from constant-size settlement");
        assert_eq!(payload.get("messageId").and_then(Value::as_str), Some("a_settled_1"));

        // 2. O(1) settlement merge updates sidebar + open transcript without calling reload_chats().
        let list_calls_before = app.palette_faults.chats_list_calls;
        apply_settled_turn_to_window(&mut app, &chat_id, Some(&settlement));
        assert_eq!(
            app.palette_faults.chats_list_calls, list_calls_before,
            "normal turn settlement must merge in-place without rescanning all chats"
        );
        assert!(
            app.transcript.messages.iter().any(|m| m.id == "a_settled_1"),
            "open transcript must include the settled assistant message via apply_chat_turn_settlement"
        );

        // 3. Per-chat FIFO queue drains through ChatApplicationService on delete and flushes index on shutdown.
        let ran = Arc::new(AtomicUsize::new(0));
        let ran_c = Arc::clone(&ran);
        app.services.post_turn_settlement.enqueue_sync(
            &chat_id,
            "test-deferred-cleanup",
            move || {
                ran_c.fetch_add(1, Ordering::SeqCst);
                Ok(())
            },
            PostTurnSettlementTaskOptions::default(),
        );
        delete_chat_entry(&mut app, &chat_id).unwrap();
        assert_eq!(ran.load(Ordering::SeqCst), 1, "delete_chat_entry must drain queued post-turn work");

        shutdown(&app.services);
        let index_path = app.paths.user_data.join("chats").join("index.json");
        assert!(index_path.is_file(), "shutdown must flush coalesced index.json to disk");
    }

    #[test]
    fn image_reply_then_quick_message_does_not_show_spurious_recovery_or_block_behind_subagent_flush() {
        let provider = FakeProvider::start();
        let (app, _dir) = super::super::tests::test_app_prepared(&provider, |_| {});
        let chat = app
            .services
            .chats
            .create(aiden_chats::CreateChatInput { title: Some("Image reply".to_owned()), ..Default::default() })
            .unwrap();
        let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();

        // Stage a real display-image artifact on disk, as display_image does during a turn.
        let staged = app
            .services
            .display_image_artifacts
            .stage(&chat_id, "img_1", "chart.png", "image/png", &[0x89, 0x50, 0x4E, 0x47])
            .unwrap();
        assert!(app.services.display_image_artifacts.has_pending(&chat_id).unwrap());

        // Hold cleanup briefly, then enqueue a slow subagent-transcript-flush AFTER it.
        let release_cleanup = Arc::new(Notify::new());
        let rc = Arc::clone(&release_cleanup);
        let store = Arc::clone(&app.services.display_image_artifacts);
        let cid = chat_id.clone();
        let aid = staged.attachment.id.clone();
        app.services.post_turn_settlement.enqueue(
            &chat_id,
            DISPLAY_IMAGE_CLEANUP_LABEL,
            Arc::new(move || {
                let rc = Arc::clone(&rc);
                let store = Arc::clone(&store);
                let cid = cid.clone();
                let aid = aid.clone();
                Box::pin(async move {
                    rc.notified().await;
                    store.remove(&cid, &[aid]).map_err(|e| e.to_string())
                })
            }),
            PostTurnSettlementTaskOptions::default(),
        );
        let subagent_done = Arc::new(AtomicBool::new(false));
        let sd = Arc::clone(&subagent_done);
        let hold_subagent = Arc::new(Notify::new());
        let hs = Arc::clone(&hold_subagent);
        app.services.post_turn_settlement.enqueue(
            &chat_id,
            "subagent-transcript-flush",
            Arc::new(move || {
                let hs = Arc::clone(&hs);
                let sd = Arc::clone(&sd);
                Box::pin(async move {
                    hs.notified().await;
                    sd.store(true, Ordering::SeqCst);
                    Ok(())
                })
            }),
            PostTurnSettlementTaskOptions::default(),
        );

        // 1. UI render check while cleanup is queued must NOT flash a recovery error.
        let ui_state = image_recovery_state(&app, &chat_id);
        assert!(!ui_state.pending, "queued image cleanup must not show spurious recovery pending banner");

        // 2. Release cleanup (while subagent flush remains held!) and immediately guard a quick next send.
        release_cleanup.notify_one();
        let guard_result = guard_image_recovery_send(&app, &chat_id);
        assert!(guard_result.is_ok(), "quick next message must succeed once image cleanup drains: {guard_result:?}");
        assert!(
            !subagent_done.load(Ordering::SeqCst),
            "image send guard must not block waiting for unrelated subagent-transcript-flush"
        );
        assert!(!app.services.display_image_artifacts.has_pending(&chat_id).unwrap());

        hold_subagent.notify_one();
        shutdown(&app.services);
    }

    #[test]
    fn paired_phone_delete_drains_queued_post_turn_writes_before_removing_chat() {
        let provider = FakeProvider::start();
        let (app, _dir) = super::super::tests::test_app_prepared(&provider, |_| {});
        let chat = app
            .services
            .chats
            .create(aiden_chats::CreateChatInput { title: Some("Phone delete test".to_owned()), ..Default::default() })
            .unwrap();
        let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
        let rev = chat.get("summaryRevision").and_then(Value::as_str).unwrap().to_owned();

        let order = Arc::new(std::sync::Mutex::new(Vec::<&'static str>::new()));
        let order_write = Arc::clone(&order);
        let chat_still_exists_during_write = Arc::new(AtomicBool::new(false));
        let exists_c = Arc::clone(&chat_still_exists_during_write);
        let store_c = Arc::clone(&app.services.chats);
        let cid = chat_id.clone();

        app.services.post_turn_settlement.enqueue(
            &chat_id,
            "deferred-post-turn-write",
            Arc::new(move || {
                let order_write = Arc::clone(&order_write);
                let exists_c = Arc::clone(&exists_c);
                let store_c = Arc::clone(&store_c);
                let cid = cid.clone();
                Box::pin(async move {
                    tokio::time::sleep(Duration::from_millis(30)).await;
                    let present = store_c.get(&cid).ok().flatten().is_some();
                    exists_c.store(present, Ordering::SeqCst);
                    order_write.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push("post_turn_write");
                    Ok(())
                })
            }),
            PostTurnSettlementTaskOptions::default(),
        );

        let queue = Arc::clone(&app.services.post_turn_settlement);
        let order_del = Arc::clone(&order);
        let gated = aiden_remote_server::chat_deletion::GatedChats::new(
            Arc::clone(&app.services.chats),
            Arc::clone(&app.services.deleting_chats),
            Arc::new(move |_| {
                order_del.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push("on_deleted");
            }),
        )
        .with_before_delete(Arc::new(move |id: &str| {
            let _drained = queue.drain_chat_blocking(id, Some(5_000));
        }));

        gated.remove(&chat_id, &rev).expect("paired phone delete must succeed");
        assert!(
            chat_still_exists_during_write.load(Ordering::SeqCst),
            "queued post-turn write must complete before the chat is deleted from ChatStore"
        );
        assert_eq!(
            *order.lock().unwrap_or_else(std::sync::PoisonError::into_inner),
            vec!["post_turn_write", "on_deleted"]
        );
        assert!(app.services.chats.get(&chat_id).unwrap().is_none());
    }
}
