//! Chat recovery, append reconciliation, detached-stream reconciliation, and race-test seams:
//! - Unpersisted image artifact recovery (`imageArtifactRecoveryPending` / `Unavailable`)
//! - Indeterminate append reconciliation (`appendReconciliationRequired`)
//! - The detached stream text-streaming window
//! - Test-only pause/fault seams reproducing TS async IPC races honestly against [`App`].

use std::collections::BTreeMap;
use std::sync::Arc;

use aiden_chat_orchestration::{ChatTurnLease, PostTurnSettlementQueue};
use aiden_chats::ChatStore;
use aiden_chats::display_image_store::{DisplayImageArtifactStore, DisplayImageAvailability};
use aiden_chats::generative_ui_store::{GenerativeUiArtifactStore, RecoveryChat, StoreAvailability};
use aiden_protocol::Attachment;
use aiden_shell_core::route::Route;

use crate::app::{App, ToastKind};
use crate::turns::post_turn::{DISPLAY_IMAGE_CLEANUP_LABEL, HTML_ARTIFACT_COMMIT_LABEL};

/// `VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE` (`renderer/main/chat-pane.tsx`).
pub const VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE: &str = "Visual artifact staging is unavailable. Open Settings → Storage & About → About → Diagnostics and choose Reveal to locate the staging file that needs repair.";
/// Send refusal when a chat has an unpersisted image response.
pub const IMAGE_RECOVERY_PENDING_SEND_MESSAGE: &str =
    "A previous visual artifact could not be recovered. Delete this chat to discard it before sending another message.";
/// Copy refusal when a chat has an unpersisted image response.
pub const IMAGE_RECOVERY_PENDING_COPY_MESSAGE: &str =
    "A previous visual artifact could not be recovered. Delete this chat to discard it before copying.";
/// Composer readiness message when a chat has an unpersisted image response.
pub const IMAGE_RECOVERY_PENDING_COMPOSER_MESSAGE: &str =
    "A visual artifact could not be recovered. Delete this chat to discard it before sending another message.";
/// Transcript error message when a chat has an unpersisted image response.
pub const IMAGE_RECOVERY_PENDING_TRANSCRIPT_MESSAGE: &str =
    "A visual artifact could not be recovered. Delete this chat to discard it before continuing.";

/// Persistent root toast when an append outcome is unknown (`renderer/main/root-view.tsx`).
pub const APPEND_RECONCILIATION_TOAST: &str =
    "Message save status is unknown. Reload Aiden before creating or sending again.";
/// Composer readiness message when append reconciliation is required (`composer-placeholder.ts`).
pub const APPEND_RECONCILIATION_COMPOSER: &str =
    "Message save status is unknown. Reload Aiden before sending another message.";
/// Copy refusal when append reconciliation is required (`renderer/main/chat-pane.tsx`).
pub const APPEND_RECONCILIATION_COPY: &str = "Reload Aiden before copying this chat.";
/// Empty/index notice when append reconciliation is required (`renderer/main/chat-layout.tsx`).
pub const APPEND_RECONCILIATION_INDEX: &str = "Reload Aiden to reconcile the previous message before continuing.";

/// Image-artifact recovery state for one chat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ImageRecoveryState {
    pub pending: bool,
    pub unavailable: bool,
}

impl ImageRecoveryState {
    pub fn blocked(self) -> bool {
        self.pending || self.unavailable
    }
}

/// A copy/fork whose completion was held by [`TurnTestSeams::hold_copy_visible_history`].
#[derive(Debug, Clone)]
pub struct PendingCopy {
    pub source_chat_id: String,
    pub new_chat_id: String,
    pub prefill_prompt: Option<String>,
    /// NOTE O-browser5a: Edit in fork's `prefill.attachments` (with bytes) and
    /// `prefill.grabbedElements` for the fork's composer.
    pub prefill_attachments: Vec<aiden_protocol::Attachment>,
    /// The prompt's grabbed browser elements.
    pub prefill_grabbed: Vec<aiden_shared::browser_element_grab::GrabbedElementContextV1>,
    /// Where the person was when the copy started; a later route is newer navigation.
    pub route_at_start: Route,
}

/// A send paused after `create`/`append_message` committed, before draft promotion / generation start.
pub struct PendingPostAppendStart {
    pub chat_id: String,
    pub was_draft: bool,
    /// The composer showed this draft when it was sent (TS `firstDraft`).
    pub view_owned: bool,
    pub workspace_id: Option<String>,
    pub provider_id: String,
    pub model: String,
    pub thinking_level: Option<String>,
    pub text: String,
    pub attachments: Vec<Attachment>,
    /// The saved user message (`visibleMessageId`).
    pub message_id: String,
    /// The turn the append was admitted under (`meta.turnId`; `desktopChatExecutionOptions`).
    pub turn_id: String,
    pub history: Vec<aiden_json::Value>,
    pub intent: u64,
    pub lease: Option<ChatTurnLease>,
    /// Where the message came from for analytics (`chat_message_sent`); `None` for a notice
    /// Aiden wrote itself, which is never counted as a person's message.
    pub analytics_origin: Option<&'static str>,
    /// The turn's start options (`StartTurnParams.extra`: `leadChatTurn`, `scheduledRun`).
    pub extra: aiden_json::Object,
}

impl std::fmt::Debug for PendingPostAppendStart {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PendingPostAppendStart")
            .field("chat_id", &self.chat_id)
            .field("was_draft", &self.was_draft)
            .field("message_id", &self.message_id)
            .field("turn_id", &self.turn_id)
            .field("intent", &self.intent)
            .finish()
    }
}

/// Test-only pause and fault-injection seams for reproducing TS async IPC races against [`App`].
#[derive(Debug, Default)]
pub struct TurnTestSeams {
    /// Forces `imageArtifactRecoveryUnavailable = true` (simulating an un-quarantinable staging file).
    pub image_staging_unavailable: bool,
    /// Makes the next `append_message` fail with `ChatStoreError::ReconciliationRequired`.
    pub fail_next_append_indeterminate: bool,
    /// Makes the next `start_generation_and_maybe_title` fail with this message after append commits.
    pub fail_next_generation_start: Option<String>,
    /// Holds `fork_or_duplicate` after copying the chat, before navigating.
    pub hold_copy_visible_history: bool,
    /// Holds `start_turn_with` after chat creation + user-message append, before draft promotion & generation start.
    pub hold_after_append: bool,
    /// Makes a manual compaction wait for its cancellation before it runs, so a local engine that
    /// finishes at once has a busy state to act on.
    pub hold_compactions: bool,
    /// Held copies waiting for [`complete_pending_copies`].
    pub pending_copies: Vec<PendingCopy>,
    /// Held post-append sends waiting for [`release_pending_post_append_starts`].
    pub pending_post_append: Vec<PendingPostAppendStart>,
    /// Per-chat generation intent counter (bumped on stop/cancel).
    pub generation_intent: BTreeMap<String, u64>,
}

impl TurnTestSeams {
    pub fn intent_for(&self, chat_id: &str) -> u64 {
        self.generation_intent.get(chat_id).copied().unwrap_or(0)
    }

    pub fn bump_intent(&mut self, chat_id: &str) -> u64 {
        let entry = self.generation_intent.entry(chat_id.to_owned()).or_insert(0);
        *entry += 1;
        *entry
    }
}

/// Computes `imageArtifactRecoveryPending` and `imageArtifactRecoveryUnavailable` for `chat_id`.
///
/// Both staging stores count: shown images and inline HTML visuals (`readChatForRenderer`).
///
/// While a store's decoupled post-turn cleanup is still queued for `chat_id`, treats its staged
/// artifacts as settling (not pending recovery) without blocking the UI thread; the cleanup wakes
/// the window as soon as it finishes so genuine failures still surface promptly.
pub fn image_recovery_state(app: &App, chat_id: &str) -> ImageRecoveryState {
    let staged = StagedArtifacts::of(app);
    let unavailable = app.turns.test_seams.image_staging_unavailable || staged.unavailable();
    let busy = app.turns.live.contains_key(chat_id)
        || app.services.background.as_ref().is_some_and(|bg| bg.service.is_busy(chat_id));
    let pending = !unavailable
        && !busy
        && (staged.pending(chat_id)
            || (app.turns.unpersisted_image_chats.contains(chat_id)
                && !staged.settlement.has_pending_label(chat_id, DISPLAY_IMAGE_CLEANUP_LABEL)));
    ImageRecoveryState { pending, unavailable }
}

/// Where a reply's images and HTML visuals wait until the reply is saved. A paired phone's copy
/// asks about them off the window.
#[derive(Clone)]
pub(crate) struct StagedArtifacts {
    pub(crate) images: Arc<DisplayImageArtifactStore>,
    pub(crate) html: Arc<GenerativeUiArtifactStore>,
    pub(crate) settlement: Arc<PostTurnSettlementQueue>,
    pub(crate) chats: Arc<ChatStore>,
}

impl StagedArtifacts {
    fn of(app: &App) -> Self {
        Self {
            images: Arc::clone(&app.services.display_image_artifacts),
            html: Arc::clone(app.services.extensions.generative_ui_artifacts()),
            settlement: Arc::clone(&app.services.post_turn_settlement),
            chats: Arc::clone(&app.services.chats),
        }
    }

    fn unavailable(&self) -> bool {
        !matches!(self.images.availability(), Ok(DisplayImageAvailability::Available))
            || !matches!(self.html.availability(), Ok(StoreAvailability::Available))
    }

    /// Whether something staged for `chat_id` has nothing left that would settle it.
    fn pending(&self, chat_id: &str) -> bool {
        let queued = |label| self.settlement.has_pending_label(chat_id, label);
        (!queued(DISPLAY_IMAGE_CLEANUP_LABEL) && self.images.has_pending(chat_id).unwrap_or(false))
            || (!queued(HTML_ARTIFACT_COMMIT_LABEL) && self.html.has_pending(chat_id).unwrap_or(false))
    }

    /// Settles what can be settled before a send or a copy is refused (`unresolvedGuiArtifactMessage`):
    /// the queued cleanup runs, and HTML the chat's saved replies already hold is committed.
    fn settle(&self, chat_id: &str) {
        crate::turns::post_turn::drain_artifact_cleanup(&self.settlement, chat_id);
        let html = &self.html;
        if !matches!(html.availability(), Ok(StoreAvailability::Available))
            || !html.has_pending(chat_id).unwrap_or(false)
        {
            return;
        }
        let settled = self.chats.get(chat_id).map_err(|error| error.to_string()).and_then(|chat| match chat {
            Some(chat) => {
                html.reconcile_persisted(&RecoveryChat::of(chat_id, &chat)).map_err(|error| error.to_string())
            }
            None => Ok(()),
        });
        if let Err(error) = settled {
            eprintln!("aiden: could not settle chat {chat_id}'s staged HTML visuals: {error}");
        }
    }

    /// `blockedReason(chatId)` of `chat-fork-service-main.ts`, for a chat with no live reply. Waits
    /// for the queued cleanup.
    pub(crate) fn copy_refusal(&self, chat_id: &str) -> Option<String> {
        self.settle(chat_id);
        if self.unavailable() {
            return Some(VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE.to_owned());
        }
        self.pending(chat_id).then(|| IMAGE_RECOVERY_PENDING_COPY_MESSAGE.to_owned())
    }
}

/// Refuses a send when image recovery blocks `chat_id`, draining any queued artifact
/// cleanup first so a quick next message after an image reply is not falsely blocked.
pub fn guard_image_recovery_send(app: &App, chat_id: &str) -> Result<(), String> {
    StagedArtifacts::of(app).settle(chat_id);
    let state = image_recovery_state(app, chat_id);
    if state.unavailable {
        return Err(VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE.to_owned());
    }
    if state.pending {
        return Err(IMAGE_RECOVERY_PENDING_SEND_MESSAGE.to_owned());
    }
    Ok(())
}

/// Refuses a copy/fork when image recovery blocks `chat_id`, draining queued artifact
/// cleanup first.
pub fn guard_image_recovery_copy(app: &App, chat_id: &str) -> Result<(), String> {
    StagedArtifacts::of(app).settle(chat_id);
    let state = image_recovery_state(app, chat_id);
    if state.unavailable {
        return Err(VISUAL_ARTIFACT_STAGING_UNAVAILABLE_MESSAGE.to_owned());
    }
    if state.pending {
        return Err(IMAGE_RECOVERY_PENDING_COPY_MESSAGE.to_owned());
    }
    Ok(())
}

/// Whether append reconciliation blocks `chat_id` (per-chat OR app-wide).
pub fn is_append_reconciliation_required(app: &App, chat_id: &str) -> bool {
    app.turns.append_reconciliation_required
        || app.turns.append_reconciliation_chats.contains(chat_id)
        || app.services.admission.requires_append_reconciliation(crate::app::DOCUMENT_ID)
}

/// Marks `chat_id` and the app as requiring append reconciliation until reload, and surfaces the
/// persistent infinite-duration toast once.
pub fn mark_append_reconciliation_required(app: &mut App, chat_id: &str) {
    app.services.admission.mark_append_reconciliation_required(crate::app::DOCUMENT_ID);
    app.turns.append_reconciliation_required = true;
    app.turns.append_reconciliation_chats.insert(chat_id.to_owned());
    if !app.turns.append_reconciliation_toast_shown {
        app.turns.append_reconciliation_toast_shown = true;
        let spec = aiden_ui::toast::ToastSpec {
            kind: ToastKind::Error,
            title: APPEND_RECONCILIATION_TOAST.to_owned(),
            description: None,
            duration_ms: Some(f64::INFINITY),
            ..aiden_ui::toast::ToastSpec::default()
        };
        let now = app.now() as f64;
        app.toasts.push(spec, 56.0, now);
    }
}

/// `detachedTextStreamingRemaining(lastTextDeltaAt, now, idleMs)` (`renderer/lib/chat-terminal-sync.ts`).
pub fn detached_text_streaming_remaining(last_text_delta_at: Option<f64>, now: f64, idle_ms: f64) -> f64 {
    let Some(at) = last_text_delta_at else { return 0.0 };
    if !at.is_finite() || !now.is_finite() || !idle_ms.is_finite() || idle_ms <= 0.0 {
        return 0.0;
    }
    (idle_ms - (now - at).max(0.0)).max(0.0)
}

/// Releases copies held by [`TurnTestSeams::hold_copy_visible_history`]; each settles through the
/// same [`crate::turns::fork::finish_copy`] an unheld copy uses.
pub fn complete_pending_copies(app: &mut App) {
    for copy in std::mem::take(&mut app.turns.test_seams.pending_copies) {
        crate::turns::fork::finish_copy(app, copy);
    }
}
