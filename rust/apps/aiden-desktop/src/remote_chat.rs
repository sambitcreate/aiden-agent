//! NOTE O-peers3: `RemoteChatPane` (`renderer/main/remote-chat-view.tsx`) in the app. A chat on a
//! paired computer draws with the same transcript list and composer as a local chat: its saved
//! window, live run, images (read from the host, a few at a time), Fork from here / Edit in fork
//! (with summary), the failure card's Try again / Continue / Switch model, the header's fork
//! lineage and Chat actions (Rename… / Delete…), the host's model and effort for the next turn,
//! its context meter, and follow-ups queued on this computer or steered into the running turn.
//! Every read and control goes through the chat's `RemoteHostAdapter` and `ChatSessionControl`;
//! nothing here touches this computer's chats, files or models.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_composer_core::context_pressure::{ChatContextPressure, ContextPressureSource};
use aiden_composer_core::queue::QueuedChatMessage;
use aiden_feature_composer::{ComposerSlot, SendMode, SubmittedDraft};
use aiden_feature_peers::remote_chat_view::{
    RemoteChatLineageView, RemoteChatViewHandlers, RemoteChatViewSnapshot, remote_chat_dock, remote_chat_header,
    remote_composer_line, remote_composer_send_turn, remote_composer_submit_input, remote_fork_error_message,
};
use aiden_feature_peers::remote_fork_lineage::RemoteForkLineage;
use aiden_feature_transcript::{AttachmentImage, FailureActions, TranscriptSnapshot};
use aiden_json::Value;
use aiden_peer::hosts::chat_intent_ledger::ChatIntentKind;
use aiden_peer::hosts::chat_session_control::ChatSessionControl;
use aiden_peer::hosts::host_chat_adapter::{
    ChatRunInputMode, HostAvailability, HostChatAdapter as _, HostChatApprovalInput, HostChatCapability,
    HostChatControlError, HostChatError, HostChatForkSummaryInput, HostTurnModel, RemoteContextPressure,
    is_outcome_unknown,
};
use aiden_peer::hosts::host_resources::{HostModelCatalog, HostModelChoice};
use aiden_peer::hosts::remote_chat_session::RemoteChatSession;
use aiden_peer::hosts::remote_host_adapter::{RemoteHostAdapter, map_host_fork_lineage};
use aiden_peer::hosts::remote_images::{RemoteImageLoader, wanted_remote_images, with_remote_image_data};
use aiden_peer::hosts::remote_queue_fence::{RemoteQueueFenceRun, RemoteQueueFenceView, remote_queue_fence_holds};
use aiden_peer::hosts::remote_stream_translator::{RemoteRunStatus, RemoteRunView, remote_run_transcript};
use aiden_peer::hosts::remote_turn_selection::{RemoteTurnPick, RemoteTurnSelection, resolve_remote_turn_selection};
use aiden_shared::provider_failure::ProviderFailureAction;
use aiden_shell_core::route::Route;
use aiden_transcript_core::effects::{ForkPosition, TranscriptEffect};
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{Focus, input_submitting};
use aiden_ui::components::overlay::{
    AlertFrame, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem,
    MenuState, alert_dialog_small_description, dialog, dialog_footer, menu,
};
use aiden_ui::toast::ToastKind;
use aiden_ui::{Pal, Type};
use rune::{El, Tx, col, text};

use crate::app::App;
use crate::peers::{PeerRoute, active_peer_route};

/// The Chat actions trigger (`aria-label="Chat actions"`).
pub const REMOTE_CHAT_ACTIONS_KEY: &str = "remote-chat-actions";
/// The model trigger in the remote composer (`RemoteModelPicker`).
pub const REMOTE_MODEL_TRIGGER_KEY: &str = "remote-model-trigger";
const RENAME_KEY: &str = "remote-rename-chat";
const RENAME_INPUT: &str = "remote-rename-chat-input";
const DELETE_KEY: &str = "remote-delete-chat";

/// Which remote menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteMenu {
    /// `DropdownMenu` behind "Chat actions".
    ChatActions,
    /// `RemoteModelPicker`.
    Model,
}

/// Which remote dialog is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteDialog {
    Rename,
    Delete,
}

/// The host's models as `useQuery(hostQueryKeys.models(hostId))` has them.
#[derive(Clone, Debug, Default)]
pub struct ModelsRead {
    pub loading: bool,
    pub catalog: Option<HostModelCatalog>,
}

/// The context meter's reading for one (chat, revision, model) key.
#[derive(Clone, Debug, Default)]
struct ContextRead {
    key: String,
    loading: bool,
    /// Kept while the next one reads (`placeholderData: previous`).
    value: Option<RemoteContextPressure>,
}

/// The pane's `useRemoteForkLineage` query (`forkSummaryHoldsSend` decides what may still move).
#[derive(Debug)]
struct LineageQuery(RemoteForkLineage);

impl Default for LineageQuery {
    fn default() -> Self {
        Self(RemoteForkLineage::new(aiden_chats::contracts::fork_summary_holds_send))
    }
}

impl std::ops::Deref for LineageQuery {
    type Target = RemoteForkLineage;
    fn deref(&self) -> &RemoteForkLineage {
        &self.0
    }
}

impl std::ops::DerefMut for LineageQuery {
    fn deref_mut(&mut self) -> &mut RemoteForkLineage {
        &mut self.0
    }
}

/// Picture reads this Mac has sent to its hosts (`attachmentContent` calls).
#[derive(Default)]
struct ImageReadStats {
    active: AtomicUsize,
    most_at_once: AtomicUsize,
    sent: AtomicUsize,
}

/// The open remote chat's view state (owned by `DesktopPeersHost`).
#[derive(Default)]
pub struct RemoteChatUi {
    /// The remote chat the state belongs to.
    pub key: Option<String>,
    /// The transcript as the shared list draws it.
    pub transcript: TranscriptSnapshot,
    /// Set by background reads; the next poll re-projects.
    pub dirty: Arc<AtomicBool>,
    /// Whether the composer last applied a pending fork summary's hold on Send.
    composer_summary_hold: bool,
    pub menu: Option<(RemoteMenu, MenuState)>,
    pub dialog: Option<RemoteDialog>,
    pub dialog_state: DialogState,
    pub rename_edit: rune::TextEdit,
    pub rename_focused: bool,
    models: Arc<Mutex<BTreeMap<String, ModelsRead>>>,
    context: Arc<Mutex<ContextRead>>,
    /// The fork's lineage with its summary (`useRemoteForkLineage`).
    lineage: Arc<Mutex<LineageQuery>>,
    images: Arc<RemoteImageLoader>,
    image_reads: Arc<Mutex<BTreeSet<String>>>,
    /// Picture reads sent to hosts: how many, and the most at once (`REMOTE_IMAGE_READS_PER_HOST`).
    image_read_stats: Arc<ImageReadStats>,
    decoded: Mutex<BTreeMap<String, Option<rune::Image>>>,
    pub forking: bool,
    pub failure_busy: bool,
    pub fork_summary_busy: bool,
    /// Follow-ups queued on this computer for the open chat (`useChatMessageQueue`).
    pub queue: Vec<QueuedChatMessage>,
    pub queue_paused: bool,
    pub thinking: aiden_feature_models::thinking::ThinkingUi,
    /// The pane snapshot for the dock and header (title, lineage, notices).
    pub pane: Option<RemoteChatViewSnapshot>,
    /// The next turn's model and effort.
    pub selection: Option<RemoteTurnSelection>,
    /// `useComposerWaiting`: a send from an earlier pane is still unconfirmed.
    pub composer_waiting: Arc<AtomicBool>,
    next_queue_id: u64,
    /// The session this pane listens to, and its listener cleanups.
    bound_session: usize,
    listeners: Vec<aiden_peer::hosts::host_chat_adapter::Unsubscribe>,
}

impl RemoteChatUi {
    /// `(reads sent, most in flight at once)` for pictures read from hosts.
    pub fn image_reads(&self) -> (usize, usize) {
        let stats = &self.image_read_stats;
        (stats.sent.load(Ordering::SeqCst), stats.most_at_once.load(Ordering::SeqCst))
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn chat_key(host_id: &str, chat_id: &str) -> String {
    format!("{host_id}\u{0}{chat_id}")
}

/// A picker provider: id, label and its `(model id, label)` rows.
type PickerProvider = (String, String, Vec<(String, String)>);

type Binding = (String, String, Arc<RemoteHostAdapter>, Arc<RemoteChatSession>, Arc<ChatSessionControl>);

/// The open remote chat's adapter, session and control, when the window shows it.
fn open_binding(app: &App) -> Option<Binding> {
    let Some(PeerRoute::Chat { host_id, chat_id }) = active_peer_route(app) else { return None };
    let (adapter, session, ctrl) = app.peers.active_session.clone()?;
    if adapter.host_id() != host_id || session.get_snapshot().chat_id != chat_id {
        return None;
    }
    Some((host_id, chat_id, adapter, session, ctrl))
}

/// Whether the window shows a remote chat.
pub fn active(app: &App) -> bool {
    matches!(active_peer_route(app), Some(PeerRoute::Chat { .. }))
}

fn wake(app: &App) -> Arc<dyn Fn() + Send + Sync> {
    let dirty = Arc::clone(&app.peers.remote_ui.dirty);
    let ui = app.peers.wake_fn();
    Arc::new(move || {
        dirty.store(true, Ordering::SeqCst);
        ui();
    })
}

fn feed_row(app: &App, host_id: &str, chat_id: &str) -> Option<Value> {
    let feed = app.peers.manager.feed_snapshot(host_id).ok().flatten()?;
    feed.summaries.into_iter().find(|row| row.get("id").and_then(Value::as_str) == Some(chat_id))
}

fn row_title(row: &Value) -> String {
    row.get("title").and_then(Value::as_str).filter(|t| !t.trim().is_empty()).unwrap_or("Remote chat").to_owned()
}

fn row_revision(row: Option<&Value>) -> Option<String> {
    row?.get("revision").and_then(Value::as_str).map(str::to_owned)
}

/// `feedRowLineage`: a feed row's lineage, or nothing when the row carries none or a malformed one.
fn feed_row_lineage(row: Option<&Value>) -> Option<Value> {
    let forked = row?.get("forkedFrom")?;
    if forked.is_null() {
        return None;
    }
    mapped_lineage(&serde_json::Value::from(forked))
}

/// `mapHostForkLineage` on a host's (serde) value, as this window's JSON.
fn mapped_lineage(value: &serde_json::Value) -> Option<Value> {
    map_host_fork_lineage(value).ok().map(Value::from)
}

fn holds_send(lineage: Option<&Value>) -> bool {
    aiden_chats::contracts::fork_summary_holds_send(lineage)
}

/// `remoteQueueFenceHolds` for the open chat: a turn this window started keeps the queue until
/// its run settles, even before the host's stream reaches this computer.
fn fence_holds(app: &App, key: &str, run: &RemoteRunView, row: Option<&Value>) -> bool {
    let fence = app.peers.queue_fences.get(key);
    remote_queue_fence_holds(
        fence.as_ref(),
        &RemoteQueueFenceView {
            run: Some(RemoteQueueFenceRun { run_id: run.run_id.clone(), ended: run.ended }),
            host_run_state: row.and_then(|r| r.get("runState")).and_then(Value::as_str).map(str::to_owned),
            now: app.now(),
        },
    )
}

/// The lineage the pane shows: the chat's own read once it answered, else the feed row's.
fn current_lineage(app: &App, _key: &str, row: Option<&Value>) -> Option<Value> {
    let listed = feed_row_lineage(row);
    let messages_window = open_binding(app)
        .is_some_and(|(_, _, adapter, _, _)| adapter.capabilities().contains(&HostChatCapability::MessagesWindow));
    lock(&app.peers.remote_ui.lineage).forked_from(listed.as_ref(), messages_window)
}

/// Re-reads everything the pane shows from the session, control, feed and background reads, and
/// starts the reads the pane needs (models, fork lineage, context pressure, images).
pub fn refresh(app: &mut App) {
    let Some((host_id, chat_id, adapter, session, ctrl)) = open_binding(app) else {
        if !active(app) {
            app.peers.remote_ui.key = None;
            app.peers.remote_ui.pane = None;
        }
        return;
    };
    let key = chat_key(&host_id, &chat_id);
    if app.peers.remote_ui.key.as_deref() != Some(key.as_str()) {
        reset_for(app, &key, &ctrl);
    }
    listen(app, &session, &ctrl);
    let live = session.get_snapshot();
    let control = ctrl.get_snapshot();
    let caps = adapter.capabilities();
    let online = adapter.status().availability == HostAvailability::Online;
    let host = app.peers.live_host(&host_id);

    // The host's models (`hostQueryKeys.models`), read when it lets this computer start chats.
    if caps.contains(&HostChatCapability::CreateChat) && online {
        read_models(app, &host_id, &adapter);
    }
    let models = lock(&app.peers.remote_ui.models).get(&host_id).cloned().unwrap_or_default();

    // Title, forkability and lineage from the host feed (`RemoteChatRoute`).
    let summary = feed_row(app, &host_id, &chat_id);
    let title = summary.as_ref().map(row_title).unwrap_or_else(|| "Remote chat".to_owned());
    read_lineage(app, &adapter, &key, &chat_id, summary.as_ref());
    let forked_from = current_lineage(app, &key, summary.as_ref());
    let lineage = forked_from.as_ref().map(|lineage| {
        let source_id = lineage.get("chatId").and_then(Value::as_str).map(str::to_owned);
        let source = source_id.and_then(|id| feed_row(app, &host_id, &id).map(|row| (id, row_title(&row))));
        RemoteChatLineageView {
            label: match &source {
                Some((_, title)) => aiden_transcript_core::chat_copy_view::forked_from_label(Some(title)),
                None => "Forked from another chat".to_owned(),
            },
            source_chat_id: source.map(|(id, _)| id),
        }
    });

    // The next turn's model and effort (`resolveRemoteTurnSelection`).
    let pick = app.peers.turn_picks.get(&key);
    let chat_model = live
        .transcript
        .model
        .as_ref()
        .map(|m| HostModelChoice { provider_id: m.provider_id.clone(), model_id: m.model_id.clone() });
    let selection = resolve_remote_turn_selection(models.catalog.as_ref(), chat_model.as_ref(), &pick);

    // Images listed without bytes are read from the host, a few at a time (`useRemoteChatImages`).
    if online && live.loaded {
        read_images(app, &host_id, &chat_id, &adapter, &live.transcript.messages);
    }
    let messages = with_remote_image_data(&live.transcript.messages, &app.peers.remote_ui.images.loaded_map());

    let run = &live.run;
    let row = remote_run_transcript(run, &messages);
    let run_live = run.run_id.is_some() && !run.ended;

    // The context meter (`contextPressure` query): read when the chat opens, when a reply settles
    // and when another model is picked; never on a timer.
    if caps.contains(&HostChatCapability::ContextPressure)
        && live.loaded
        && !live.stale
        && !run_live
        && let Some(revision) = live.transcript.revision.clone()
    {
        read_context(app, &adapter, &host_id, &chat_id, &revision, selection.extras.model.clone());
    }

    // Fork offers (`forkOffered`, `forkWithSummaryOffered`, `forkDisabledReason`): only for a chat
    // the host lists.
    let fork_offered = summary.is_some() && caps.contains(&HostChatCapability::Fork);
    let fork_busy_reason = if run_live || control.sending {
        Some("Finish the current response or approval before forking".to_owned())
    } else if app.peers.remote_ui.forking {
        Some("A fork is already being made".to_owned())
    } else {
        ctrl.refusal(HostChatCapability::Fork)
    };

    // The latest failed reply (`failureActions`): Try again and Continue go to the host as new
    // turns; compaction and provider sign-in happen on that computer.
    let fence = fence_holds(app, &key, run, summary.as_ref());
    let failure_actions = messages
        .last()
        .filter(|m| !run_live && m.role == aiden_protocol::ChatRole::Assistant && m.provider_failure.is_some())
        .filter(|_| caps.contains(&HostChatCapability::Send))
        .map(|m| FailureActions {
            message_id: m.id.clone(),
            busy: app.peers.remote_ui.failure_busy
                || control.sending
                || ctrl.refusal(HostChatCapability::Send).is_some()
                || fence,
            switch_model: models.catalog.is_some(),
        });

    let previous = std::mem::take(&mut app.peers.remote_ui.transcript);
    app.peers.remote_ui.transcript = TranscriptSnapshot {
        chat_id: chat_id.clone(),
        messages: messages.clone(),
        streaming_text: row.streaming_text.clone(),
        streaming_reasoning: row.streaming_reasoning.clone(),
        stream_complete: row.stream_complete,
        persisted_handoff_message_id: row.persisted_handoff_message_id.clone(),
        timeline: row.timeline.clone(),
        agent_activity: row.agent_activity.clone(),
        error: row.error.clone(),
        failure_actions,
        can_fork: fork_offered,
        can_fork_with_summary: fork_offered && caps.contains(&HostChatCapability::ForkSummary),
        fork_busy_reason,
        // `forkBeforeFirstPrompt={transcript.hasOlder}`: the host refuses to fork before a chat's
        // first prompt.
        unforkable_first_prompt: !live.transcript.has_older,
        work_details: app.transcript.work_details,
        retain_latest_work_details: previous.retain_latest_work_details,
        ..TranscriptSnapshot::default()
    };
    app.bump_transcript_find_rev();
    let retry_refusal = control.unresolved.as_ref().and_then(|u| {
        ctrl.refusal(match u.kind {
            ChatIntentKind::SubmitInput => HostChatCapability::Steer,
            ChatIntentKind::Send => HostChatCapability::Send,
            ChatIntentKind::Cancel => HostChatCapability::Cancel,
            ChatIntentKind::RespondApproval => HostChatCapability::RespondApproval,
            ChatIntentKind::AnswerQuestion => HostChatCapability::AnswerQuestion,
        })
    });
    app.peers.remote_ui.pane = Some(RemoteChatViewSnapshot {
        title,
        host,
        transcript: aiden_peer::hosts::remote_chat_mapper::RemoteTranscript { messages, ..live.transcript.clone() },
        run: live.run.clone(),
        loading_initial: live.loading && !live.loaded,
        loading_older: live.loading_older,
        error: live.error.clone(),
        unresolved: control.unresolved.clone(),
        elsewhere: control.elsewhere.clone(),
        recovery_error: control.recovery_error.clone(),
        reconnecting: false,
        can_respond_approval: caps.contains(&HostChatCapability::RespondApproval),
        can_answer_question: caps.contains(&HostChatCapability::AnswerQuestion),
        can_rename: caps.contains(&HostChatCapability::Rename),
        can_delete: caps.contains(&HostChatCapability::Remove),
        lineage,
        unresolved_fork: control.unresolved_fork,
        question_refusal: ctrl.refusal(HostChatCapability::AnswerQuestion),
        approval_refusal: ctrl.refusal(HostChatCapability::RespondApproval),
        retry_refusal,
        deciding_approval_id: control.deciding_approval_id.clone(),
    });
    app.peers.remote_ui.selection = Some(selection);
}

/// The pane re-projects whenever the open session or its control publishes.
fn listen(app: &mut App, session: &Arc<RemoteChatSession>, ctrl: &Arc<ChatSessionControl>) {
    let id = Arc::as_ptr(session) as usize;
    if app.peers.remote_ui.bound_session == id {
        return;
    }
    for cleanup in app.peers.remote_ui.listeners.drain(..) {
        cleanup();
    }
    app.peers.remote_ui.bound_session = id;
    let on_session = wake(app);
    let on_control = wake(app);
    app.peers.remote_ui.listeners.push(session.subscribe(Arc::new(move || on_session())));
    app.peers.remote_ui.listeners.push(ctrl.subscribe(Arc::new(move || on_control())));
}

/// A different remote chat opened: its own queue, reads and pickers.
fn reset_for(app: &mut App, key: &str, ctrl: &Arc<ChatSessionControl>) {
    let ui = &mut app.peers.remote_ui;
    ui.key = Some(key.to_owned());
    ui.queue.clear();
    ui.queue_paused = false;
    ui.forking = false;
    ui.failure_busy = false;
    ui.menu = None;
    *lock(&ui.context) = ContextRead::default();
    *lock(&ui.lineage) = LineageQuery::default();
    lock(&ui.decoded).clear();
    // `useComposerWaiting`: captured once per control, before this pane's composer submits.
    let settle = ctrl.submissions_settled();
    ui.composer_waiting.store(settle.is_some(), Ordering::SeqCst);
    if let Some(settle) = settle {
        let waiting = Arc::clone(&app.peers.remote_ui.composer_waiting);
        let done = wake(app);
        app.peers.spawn(async move {
            settle.await;
            waiting.store(false, Ordering::SeqCst);
            done();
        });
    }
}

fn read_models(app: &App, host_id: &str, adapter: &Arc<RemoteHostAdapter>) {
    {
        let mut models = lock(&app.peers.remote_ui.models);
        let entry = models.entry(host_id.to_owned()).or_default();
        if entry.catalog.is_some() || entry.loading {
            return;
        }
        entry.loading = true;
    }
    let models = Arc::clone(&app.peers.remote_ui.models);
    let reader = Arc::clone(adapter);
    let hid = host_id.to_owned();
    let done = wake(app);
    app.peers.spawn(async move {
        let read = reader.models().await;
        {
            let mut map = lock(&models);
            let entry = map.entry(hid).or_default();
            entry.loading = false;
            if let Ok(catalog) = read {
                entry.catalog = Some(catalog);
            }
        }
        done();
    });
}

/// `useRemoteForkLineage`: a listed fork reads its chat once for the summary, and again whenever
/// its feed row moved while the summary can still change.
fn read_lineage(app: &App, adapter: &Arc<RemoteHostAdapter>, key: &str, chat_id: &str, row: Option<&Value>) {
    let listed = feed_row_lineage(row);
    let messages_window = adapter.capabilities().contains(&HostChatCapability::MessagesWindow);
    let state = Arc::clone(&app.peers.remote_ui.lineage);
    let Some(ticket) = lock(&state).render(key, listed.as_ref(), messages_window, row_revision(row).as_deref()) else {
        return;
    };
    let reader = Arc::clone(adapter);
    let cid = chat_id.to_owned();
    let done = wake(app);
    app.peers.spawn(async move {
        let result = match reader.fork_lineage(&cid).await {
            // NOTE O-peers7: `adapter.forkLineage` already mapped it (`mapHostChatLineage`);
            // mapping again rejected the numeric `at` and dropped the summary.
            Some(Ok(lineage)) => Ok(lineage.forked_from.map(Value::from)),
            // A chat too large for one read keeps the feed's lineage.
            _ => Err(()),
        };
        lock(&state).finish_read(ticket, result);
        done();
    });
}

fn read_images(
    app: &App,
    host_id: &str,
    chat_id: &str,
    adapter: &Arc<RemoteHostAdapter>,
    messages: &[aiden_protocol::ChatMessage],
) {
    for wanted in wanted_remote_images(messages) {
        if !lock(&app.peers.remote_ui.image_reads).insert(wanted.id.clone()) {
            continue;
        }
        let loader = Arc::clone(&app.peers.remote_ui.images);
        let stats = Arc::clone(&app.peers.remote_ui.image_read_stats);
        let reader = Arc::clone(adapter);
        let (hid, cid) = (host_id.to_owned(), chat_id.to_owned());
        let done = wake(app);
        app.peers.spawn(async move {
            let read = loader
                .load_one(&hid, &wanted, |id| {
                    let reader = Arc::clone(&reader);
                    let cid = cid.clone();
                    let stats = Arc::clone(&stats);
                    async move {
                        stats.sent.fetch_add(1, Ordering::SeqCst);
                        let now = stats.active.fetch_add(1, Ordering::SeqCst) + 1;
                        stats.most_at_once.fetch_max(now, Ordering::SeqCst);
                        let read = reader.attachment_content(&cid, &id).await;
                        stats.active.fetch_sub(1, Ordering::SeqCst);
                        read.unwrap_or_else(|| {
                            Err(HostChatError {
                                code: "unsupported".to_owned(),
                                message: "That computer doesn't share images.".to_owned(),
                                status: None,
                                remote_code: None,
                                retryable: Some(false),
                            })
                        })
                    }
                })
                .await;
            drop(read);
            done();
        });
    }
}

fn read_context(
    app: &App,
    adapter: &Arc<RemoteHostAdapter>,
    host_id: &str,
    chat_id: &str,
    revision: &str,
    model: Option<HostTurnModel>,
) {
    let read_key = format!(
        "{host_id}\u{0}{chat_id}\u{0}{revision}\u{0}{}",
        model.as_ref().map(|m| format!("{}/{}", m.provider_id, m.model_id)).unwrap_or_default()
    );
    {
        let mut ctx = lock(&app.peers.remote_ui.context);
        if ctx.key == read_key || ctx.loading {
            return;
        }
        ctx.key = read_key.clone();
        ctx.loading = true;
    }
    let context = Arc::clone(&app.peers.remote_ui.context);
    let reader = Arc::clone(adapter);
    let cid = chat_id.to_owned();
    let done = wake(app);
    app.peers.spawn(async move {
        let read = reader.context_pressure(&cid, model).await;
        {
            let mut ctx = lock(&context);
            ctx.loading = false;
            if ctx.key == read_key
                && let Some(Ok(value)) = read
            {
                ctx.value = value;
            }
        }
        done();
    });
}

/// Applies background reads to the window and moves the queue once the host's run settled.
/// Returns whether anything changed.
pub fn poll(app: &mut App) -> bool {
    if !active(app) {
        return false;
    }
    let dirty = app.peers.remote_ui.dirty.swap(false, Ordering::SeqCst);
    // The fork summary card reads the host feed as it draws, and a feed update sets no `dirty`:
    // the composer's hold follows the same lineage, so the card and the hold never disagree.
    let hold_moved =
        !dirty && summary_hold_now(app).is_some_and(|hold| hold != app.peers.remote_ui.composer_summary_hold);
    if dirty || hold_moved {
        // Readiness is recomputed from the host first: a hold this pane set earlier (a pending
        // fork summary) is released once the read that settled it lands, not at the next sync.
        crate::peers::sync_remote_composer(app);
        sync_composer(app);
    }
    let before = app.peers.remote_ui.queue.len();
    drain_queue(app);
    dirty || hold_moved || before != app.peers.remote_ui.queue.len()
}

/// Whether the open remote chat's lineage holds Send now (a pending fork summary).
fn summary_hold_now(app: &App) -> Option<bool> {
    let (host_id, chat_id, ..) = open_binding(app)?;
    let row = feed_row(app, &host_id, &chat_id);
    Some(holds_send(current_lineage(app, &chat_key(&host_id, &chat_id), row.as_ref()).as_ref()))
}

/// The composer on a remote chat (`RemoteChatPane`'s `Composer` props). Called at the end of
/// `App::sync`, after `peers::sync_remote_composer` set readiness and the host's question.
pub fn sync_composer(app: &mut App) {
    refresh(app);
    let Some((host_id, chat_id, adapter, session, ctrl)) = open_binding(app) else { return };
    let live = session.get_snapshot();
    let control = ctrl.get_snapshot();
    let caps = adapter.capabilities();
    let run_live = live.run.run_id.is_some() && !live.run.ended;
    let generating = run_live && live.run.status == RemoteRunStatus::Running;
    let steer_ok = ctrl.refusal(HostChatCapability::Steer).is_none();
    let pressure = lock(&app.peers.remote_ui.context).value.clone();
    let row = feed_row(app, &host_id, &chat_id);
    let summary_hold = holds_send(current_lineage(app, &chat_key(&host_id, &chat_id), row.as_ref()).as_ref());
    let queued = app.peers.remote_ui.queue.clone();
    app.peers.remote_ui.composer_summary_hold = summary_hold;
    let snap = &mut app.composer_snap;
    snap.is_generating = generating || control.sending;
    snap.stopping = control.stopping;
    // Steer joins the running turn on the host directly.
    snap.steer_available = steer_ok && run_live && !control.stopping;
    snap.queued = queued;
    // A disabled query still answers from the cache: show only what this host grants.
    snap.context = pressure.filter(|_| caps.contains(&HostChatCapability::ContextPressure)).map(to_composer_pressure);
    snap.show_context_meter = snap.context.is_some();
    if summary_hold && snap.ready {
        snap.ready = false;
        snap.readiness_message = Some(aiden_chats::contracts::FORK_SUMMARY_HOLD_MESSAGE.to_owned());
    }
}

fn to_composer_pressure(p: RemoteContextPressure) -> ChatContextPressure {
    ChatContextPressure {
        context_tokens: p.context_tokens,
        context_window: p.context_window,
        input_budget_tokens: p.input_budget_tokens,
        reserved_tokens: p.reserved_tokens,
        percent_of_window: p.percent_of_window,
        percent_of_usable_input: p.percent_of_usable_input,
        should_compact: p.should_compact,
        message_tokens: p.message_tokens,
        static_tokens: p.static_tokens,
        provider_usage_tokens: None,
        added_after_usage_anchor_tokens: None,
        compressible_history_messages: 0.0,
        source: if p.source == "provider-anchored" {
            ContextPressureSource::ProviderAnchored
        } else {
            ContextPressureSource::Estimated
        },
        computed_at: p.computed_at,
        breakdown: None,
        prompt_cache: None,
        last_cache_miss: None,
    }
}

// ---------------------------------------------------------------------------------------------
// Sending, queueing, steering and stopping.

/// The composer's Send / Queue / Steer on a remote chat. `None` when the window shows no remote chat.
pub fn send(app: &mut App, draft: &SubmittedDraft, mode: SendMode) -> Option<Result<(), String>> {
    let (host_id, _, _, session, ctrl) = open_binding(app)?;
    let label = app.peers.live_host(&host_id).label;
    let live = session.get_snapshot();
    let run_id = live.run.run_id.clone().filter(|_| !live.run.ended);
    let result = match mode {
        SendMode::Steer => {
            let text = draft.text.clone();
            let extra = !draft.attachments.is_empty() || draft.skill.is_some();
            let outcome = app.peers.run_async(async move {
                remote_composer_submit_input(
                    Some(&ctrl),
                    run_id.as_deref(),
                    &label,
                    ChatRunInputMode::Steer,
                    &text,
                    extra,
                )
                .await
            });
            outcome.map(|notice| {
                if let Some(notice) = notice {
                    app.toast_now(ToastKind::Info, notice, None);
                }
            })
        }
        // Queued follow-ups wait on this computer and go to the host one at a time.
        SendMode::Queue if run_id.is_some() || ctrl.get_snapshot().sending || app.peers.remote_ui.queue_paused => {
            app.peers.remote_ui.next_queue_id += 1;
            let id = format!("remote-queued-{}", app.peers.remote_ui.next_queue_id);
            let mut message = QueuedChatMessage::text(id, draft.text.clone());
            message.attachments = draft.attachments.clone();
            app.peers.remote_ui.queue.push(message);
            Ok(())
        }
        SendMode::Send | SendMode::Queue => {
            // A new turn with an empty queue resumes it.
            if app.peers.remote_ui.queue.is_empty() {
                app.peers.remote_ui.queue_paused = false;
            }
            send_turn(app, &draft.text, &draft.attachments)
        }
    };
    refresh(app);
    Some(result)
}

/// A typed send, a queued one and Try again: a fenced new turn on the host.
fn send_turn(app: &mut App, text: &str, attachments: &[aiden_protocol::Attachment]) -> Result<(), String> {
    let Some((host_id, chat_id, _, _, ctrl)) = open_binding(app) else {
        return Err("That computer isn't connected.".to_owned());
    };
    let label = app.peers.live_host(&host_id).label;
    let key = chat_key(&host_id, &chat_id);
    let extras = app.peers.remote_ui.selection.as_ref().map(|s| s.extras.clone()).unwrap_or_default();
    let uploads = aiden_peer::hosts::remote_attachments::remote_attachment_uploads(attachments).map_err(|e| e.0)?;
    let text = text.to_owned();
    let fences = Arc::clone(&app.peers.queue_fences);
    let now = app.now();
    app.peers.run_async(async move {
        fences
            .send_fenced_turn(
                Some(&key),
                || async {
                    remote_composer_send_turn(Some(&ctrl), &label, &text, uploads, None, extras)
                        .await
                        .map(|receipt| receipt.map(|r| r.stream_id))
                },
                move || now,
            )
            .await
    })
}

/// Sends the next queued follow-up once the host's run has settled (`useChatMessageQueue`'s
/// `enabled`).
fn drain_queue(app: &mut App) {
    if app.peers.remote_ui.queue.is_empty() || app.peers.remote_ui.queue_paused {
        return;
    }
    let Some((host_id, chat_id, adapter, session, ctrl)) = open_binding(app) else { return };
    let live = session.get_snapshot();
    let control = ctrl.get_snapshot();
    let key = chat_key(&host_id, &chat_id);
    let row = feed_row(app, &host_id, &chat_id);
    let enabled = !fence_holds(app, &key, &live.run, row.as_ref())
        && adapter.status().availability == HostAvailability::Online
        && !(live.run.run_id.is_some() && !live.run.ended)
        && !control.sending
        && !control.recovering
        && control.unresolved.is_none()
        && ctrl.refusal(HostChatCapability::Send).is_none()
        && !holds_send(current_lineage(app, &key, row.as_ref()).as_ref());
    if !enabled {
        return;
    }
    let next = app.peers.remote_ui.queue.remove(0);
    if let Err(err) = send_turn(app, &next.text, &next.attachments) {
        // A refused send stays queued, paused, for the person to resume or delete.
        app.peers.remote_ui.queue.insert(0, next);
        app.peers.remote_ui.queue_paused = true;
        app.toast_error_now(&err, None);
    }
    app.composer_snap.queued = app.peers.remote_ui.queue.clone();
}

/// Stop: ends this response only; queued follow-ups stay, paused. `false` on a local chat.
pub fn stop(app: &mut App) -> bool {
    if !active(app) {
        return false;
    }
    let Some((_, _, _, session, ctrl)) = open_binding(app) else { return true };
    app.peers.remote_ui.queue_paused = true;
    let live = session.get_snapshot();
    let Some(run_id) = live.run.run_id.clone().filter(|_| !live.run.ended) else { return true };
    let result = app.peers.run_async(async move { ctrl.cancel(run_id).await });
    if let Err(error) = result {
        report_control_error(app, &error, "Aiden could not stop that run.");
    }
    refresh(app);
    true
}

/// Removes a queued follow-up. `false` when the window shows no remote chat.
pub fn remove_queued(app: &mut App, id: &str) -> bool {
    if !active(app) {
        return false;
    }
    app.peers.remote_ui.queue.retain(|m| m.id != id);
    app.composer_snap.queued = app.peers.remote_ui.queue.clone();
    true
}

/// `reportControlError`: a toast, unless the reconciliation banner already explains it.
fn report_control_error(app: &mut App, error: &HostChatControlError, fallback: &str) {
    if is_outcome_unknown(error)
        && app.peers.active_session.as_ref().is_some_and(|(_, _, ctrl)| ctrl.get_snapshot().unresolved.is_some())
    {
        return;
    }
    let message = if error.message.is_empty() { fallback.to_owned() } else { error.message.clone() };
    app.toast_error_now(&message, None);
}

// ---------------------------------------------------------------------------------------------
// The transcript host on a remote chat.

/// The snapshot the shared transcript list draws on a remote chat.
pub fn transcript(app: &App) -> Option<&TranscriptSnapshot> {
    (active(app) && app.peers.remote_ui.key.is_some()).then_some(&app.peers.remote_ui.transcript)
}

/// Transcript effects on a remote chat (`forkFromTranscript`, `setForkSummaryRequest`). `false`
/// when the window shows a local chat.
pub fn transcript_effect(app: &mut App, effect: &TranscriptEffect, tx: &mut Tx) -> bool {
    if !active(app) {
        return false;
    }
    match effect {
        TranscriptEffect::Fork { message_id, position, .. } => {
            let success =
                if *position == ForkPosition::Before { "Forked — edit your message and send" } else { "Chat forked" };
            match fork_at(app, message_id, *position, None) {
                Ok(()) => app.toast_now(ToastKind::Success, success, None),
                Err(err) => app.toast_error_now(&err, None),
            }
            true
        }
        TranscriptEffect::ForkWithSummary { chat_id, message_id, position } => {
            crate::chat_copy_export::open_fork_summary_dialog(app, chat_id.clone(), message_id.clone(), *position, tx);
            true
        }
        // Save and Copy read this computer's stored chats; this chat is stored on its host.
        TranscriptEffect::Image { .. } => true,
        _ => false,
    }
}

/// "Fork with summary…" confirmed for a remote chat. `None` when the window shows a local chat.
pub fn fork_with_summary(
    app: &mut App,
    message_id: &str,
    position: ForkPosition,
    instructions: Option<&str>,
) -> Option<Result<(), String>> {
    if !active(app) {
        return None;
    }
    let summary = HostChatForkSummaryInput { instructions: instructions.map(str::to_owned) };
    Some(fork_at(app, message_id, position, Some(summary)))
}

/// `forkAt`: forks on the host and opens the fork. `Before` hands the prompt back as the fork's
/// draft; its staged attachments are released and the person is told to attach them again.
fn fork_at(
    app: &mut App,
    message_id: &str,
    position: ForkPosition,
    summary: Option<HostChatForkSummaryInput>,
) -> Result<(), String> {
    let Some((host_id, _, adapter, session, ctrl)) = open_binding(app) else {
        return Err("Connecting to that computer…".to_owned());
    };
    let label = app.peers.live_host(&host_id).label;
    if let Some(reason) = app.peers.remote_ui.transcript.fork_busy_reason.clone() {
        return Err(format!("{reason}."));
    }
    app.peers.remote_ui.forking = true;
    let revision = session.get_snapshot().transcript.revision;
    let position = if position == ForkPosition::Before { "before" } else { "after" };
    let message_id = message_id.to_owned();
    let result =
        app.peers.run_async(async move { ctrl.fork(message_id, position, summary, revision.as_deref()).await });
    app.peers.remote_ui.forking = false;
    let forked = result.map_err(|error| remote_fork_error_message(&error, &label))?;
    if let Some(prefill) = forked.prefill.as_ref().filter(|p| !p.attachment_ids.is_empty()) {
        let ids = prefill.attachment_ids.clone();
        let fork_id = forked.id.clone();
        app.peers.spawn(async move {
            aiden_peer::hosts::chat_session_control::release_attachments(adapter.as_ref(), &fork_id, &ids).await;
        });
        app.toast_now(
            ToastKind::Info,
            "The prompt's attachments weren't copied into the fork. Attach them again before you send.",
            None,
        );
    }
    open_chat(app, &host_id, &forked.id);
    if let Some(prefill) = forked.prefill {
        app.composer.edit = rune::TextEdit::new(&prefill.text);
    }
    Ok(())
}

/// Opens another chat on the same host: a new fork, or a fork's source.
fn open_chat(app: &mut App, host_id: &str, chat_id: &str) {
    app.navigate(Route::parse(&format!("/host/{host_id}/chat/{chat_id}")));
    if open_binding(app).is_none() {
        app.peers.open_remote_chat(host_id, chat_id);
    }
    refresh(app);
}

/// The failure card's actions on a remote chat. `false` when the window shows a local chat.
pub fn provider_failure_action(app: &mut App, action: ProviderFailureAction) -> bool {
    if !active(app) {
        return false;
    }
    // Only Try again and Continue are offered here; compaction and sign-in live on the host.
    let follow_up = match action {
        ProviderFailureAction::Continue | ProviderFailureAction::TryAgain => action.follow_up(),
        _ => None,
    };
    let Some(text) = follow_up else { return true };
    app.peers.remote_ui.failure_busy = true;
    if let Err(err) = send_turn(app, text, &[]) {
        app.toast_error_now(if err.is_empty() { "Couldn't try that again." } else { &err }, None);
    }
    app.peers.remote_ui.failure_busy = false;
    refresh(app);
    true
}

/// Switch model on a remote chat opens the host's model menu. `false` on a local chat.
pub fn switch_model(app: &mut App) -> bool {
    if !active(app) {
        return false;
    }
    app.peers.remote_ui.menu = Some((RemoteMenu::Model, MenuState::default()));
    true
}

/// An image read from the host, decoded once. `None` when the window shows a local chat.
pub fn attachment_image(app: &App, attachment: &aiden_protocol::Attachment) -> Option<AttachmentImage> {
    if !active(app) {
        return None;
    }
    let Some(data) = attachment.data.as_deref().filter(|d| !d.is_empty()) else {
        // A file chip until its bytes arrive, and for good when the host no longer has it.
        return Some(AttachmentImage::Failed);
    };
    let image = lock(&app.peers.remote_ui.decoded)
        .entry(attachment.id.clone())
        .or_insert_with(|| {
            use base64::Engine as _;
            base64::engine::general_purpose::STANDARD
                .decode(data)
                .ok()
                .map(|bytes| app.shell_cores.image_cache.load(bytes))
        })
        .clone();
    Some(match image {
        None => AttachmentImage::Failed,
        Some(image) => app.shell_cores.picture(image),
    })
}

/// The fork summary card on a remote fork (`ForkSummaryCard`). `None` on a local chat.
pub fn fork_summary_slot(app: &App, after_message_id: &str) -> Option<Option<El>> {
    if !active(app) {
        return None;
    }
    let Some((host_id, chat_id, ..)) = open_binding(app) else { return Some(None) };
    let row = feed_row(app, &host_id, &chat_id);
    let lineage = current_lineage(app, &chat_key(&host_id, &chat_id), row.as_ref());
    let Some(summary) =
        lineage.as_ref().and_then(|l| l.get("summary")).and_then(crate::chat_copy_export::summary_from_json)
    else {
        return Some(None);
    };
    if summary.after_message_id != after_message_id {
        return Some(None);
    }
    let open = app.transcript_ui.fork_summary_open.contains(&summary.after_message_id);
    let options = aiden_feature_transcript::fork_summary::ForkSummaryCardOptions {
        busy: app.peers.remote_ui.fork_summary_busy,
        open,
        now_s: (app.now() as f64) / 1_000.0,
    };
    let theme = aiden_markdown::MarkdownTheme::new(&app.applied, app.applied.reduce_motion);
    let anchor = summary.after_message_id.clone();
    Some(Some(aiden_feature_transcript::fork_summary::view(
        &summary,
        options,
        &theme,
        move |s: &mut App, action, _tx| {
            run_fork_summary_action(s, &anchor, action);
        },
    )))
}

/// Cheap fingerprint of a remote fork's summary card without building a Rune `El`. `None` on a local chat.
pub fn fork_summary_fingerprint(app: &App) -> Option<u64> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    if !active(app) {
        return None;
    }
    let mut h = DefaultHasher::new();
    app.peers.remote_ui.fork_summary_busy.hash(&mut h);
    if let Some((host_id, chat_id, ..)) = open_binding(app) {
        let row = feed_row(app, &host_id, &chat_id);
        let lineage = current_lineage(app, &chat_key(&host_id, &chat_id), row.as_ref());
        if let Some(summary) =
            lineage.as_ref().and_then(|l| l.get("summary")).and_then(crate::chat_copy_export::summary_from_json)
        {
            1u8.hash(&mut h);
            summary.after_message_id.hash(&mut h);
            std::mem::discriminant(&summary.state).hash(&mut h);
            summary.instructions.hash(&mut h);
            summary.text.hash(&mut h);
            summary.error.hash(&mut h);
            if let Some(files) = &summary.files {
                files.read.hash(&mut h);
                files.modified.hash(&mut h);
            }
        } else {
            0u8.hash(&mut h);
        }
    }
    Some(h.finish())
}

/// `runForkSummaryAction` on a remote fork: Cancel, Retry and Continue without summary go to the
/// host; the answer replaces the lineage only while its feed row has not moved.
fn run_fork_summary_action(
    app: &mut App,
    anchor: &str,
    action: aiden_feature_transcript::fork_summary::ForkSummaryAction,
) {
    use aiden_feature_transcript::fork_summary::ForkSummaryAction;
    let verb = match action {
        ForkSummaryAction::ToggleOpen => {
            if !app.transcript_ui.fork_summary_open.remove(anchor) {
                app.transcript_ui.fork_summary_open.insert(anchor.to_owned());
            }
            return;
        }
        ForkSummaryAction::Cancel => "cancel",
        ForkSummaryAction::Retry => "retry",
        ForkSummaryAction::Skip => "skip",
    };
    let Some((_, _, _, _, ctrl)) = open_binding(app) else { return };
    app.peers.remote_ui.fork_summary_busy = true;
    let update = lock(&app.peers.remote_ui.lineage).begin_update();
    let failed = |app: &mut App, err: HostChatControlError| {
        let message = if err.message.is_empty() { "Couldn't update the fork's summary." } else { &err.message };
        app.toast_error_now(message, None);
    };
    if verb == "cancel" {
        match app.peers.run_async(async move { ctrl.cancel_fork_summary().await }) {
            Ok(false) => app.toast_now(ToastKind::Info, "The summary already finished.", None),
            Ok(true) => {}
            Err(err) => failed(app, err),
        }
    } else {
        match app.peers.run_async(async move { ctrl.fork_summary(verb).await }) {
            Ok(answer) => {
                // Applies only while the row has not moved since the action started; otherwise
                // the chat is read again (`beginUpdate`).
                let forked = answer.forked_from.as_ref().and_then(mapped_lineage);
                lock(&app.peers.remote_ui.lineage).apply_update(update, forked);
            }
            Err(err) => failed(app, err),
        }
    }
    app.peers.remote_ui.fork_summary_busy = false;
    refresh(app);
}

/// Cheap O(1) fingerprint of [`empty_state`] without constructing a Rune `El`. `None` on a local chat.
pub fn empty_state_fingerprint(app: &App) -> Option<u64> {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};

    if !active(app) {
        return None;
    }
    let mut h = DefaultHasher::new();
    let Some(pane) = app.peers.remote_ui.pane.as_ref() else {
        1u8.hash(&mut h);
        return Some(h.finish());
    };
    let snap = &app.peers.remote_ui.transcript;
    let has_live = snap.streaming_text.as_deref().is_some_and(|s| !s.is_empty())
        || snap.streaming_reasoning.is_some()
        || snap.timeline.is_some();
    if pane.loading_initial && !has_live {
        1u8.hash(&mut h);
    } else if pane.transcript.revision.is_none() && pane.error.is_some() && !has_live && snap.messages.is_empty() {
        2u8.hash(&mut h);
        pane.error.hash(&mut h);
    } else if snap.messages.is_empty() && !has_live && snap.agent_activity.is_none() {
        3u8.hash(&mut h);
    } else {
        0u8.hash(&mut h);
    }
    Some(h.finish())
}

/// The scrollport's empty / loading / load-failure states (`RemoteChatPane`). `None` on a local chat.
pub fn empty_state(app: &App) -> Option<Option<El>> {
    if !active(app) {
        return None;
    }
    let (p, t, _) = crate::hosts::kit(app);
    let Some(pane) = app.peers.remote_ui.pane.as_ref() else {
        return Some(Some(loading(&p)));
    };
    let snap = &app.peers.remote_ui.transcript;
    let has_live = snap.streaming_text.as_deref().is_some_and(|s| !s.is_empty())
        || snap.streaming_reasoning.is_some()
        || snap.timeline.is_some();
    if pane.loading_initial && !has_live {
        return Some(Some(loading(&p)));
    }
    if pane.transcript.revision.is_none() && pane.error.is_some() && !has_live && snap.messages.is_empty() {
        return Some(Some(empty("This chat could not be opened", pane.error.as_deref(), &p, &t)));
    }
    if snap.messages.is_empty() && !has_live && snap.agent_activity.is_none() {
        return Some(Some(empty("No messages yet", None, &p, &t)));
    }
    Some(None)
}

fn loading(p: &Pal) -> El {
    let bar = |w: f32, h: f32, end: bool| {
        let b = rune::el().w(w).h(h).radius(aiden_theme::generated::RADII.card).fill(p.well);
        if end { rune::row().w_full().justify_end().child(b) } else { rune::row().w_full().child(b) }
    };
    col()
        .key("remote-chat-loading")
        .role("status")
        .label("Loading conversation")
        .w_full()
        .gap(16.0)
        .py(32.0)
        .child(bar(192.0, 36.0, true))
        .child(bar(288.0, 64.0, false))
        .child(bar(144.0, 36.0, true))
}

fn empty(title: &str, description: Option<&str>, p: &Pal, t: &Type) -> El {
    let mut out = col()
        .key("remote-chat-empty")
        .w_full()
        .items_center()
        .justify_center()
        .gap(6.0)
        .child(text(title.to_owned()).role("heading").font(t.strong).color(p.text));
    if let Some(d) = description {
        out = out.child(text(d.to_owned()).font(t.small).color(p.text2).wrap());
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The composer slots on a remote chat.

/// The host's model picker and effort control in the composer. `None` on a local chat.
pub fn composer_slot(app: &App, slot: ComposerSlot, p: &Pal, t: &Type) -> Option<Option<El>> {
    if !active(app) {
        return None;
    }
    let Some((host_id, _, _, session, ctrl)) = open_binding(app) else { return Some(None) };
    let models = lock(&app.peers.remote_ui.models).get(&host_id).cloned().unwrap_or_default();
    let Some(selection) = app.peers.remote_ui.selection.clone() else { return Some(None) };
    let label = app.peers.live_host(&host_id).label;
    let live = session.get_snapshot();
    let busy = (live.run.run_id.is_some() && !live.run.ended) || ctrl.get_snapshot().sending;
    match slot {
        ComposerSlot::ModelTrigger => {
            if models.catalog.is_none() && !models.loading {
                return Some(None);
            }
            Some(Some(model_trigger(app, &label, &models, selection.model.as_ref(), busy, p, t)))
        }
        ComposerSlot::ThinkingControl => {
            let Some(level) = selection.thinking_level.clone() else { return Some(None) };
            let levels: Vec<&'static str> = selection.levels.iter().filter_map(|l| static_level(l)).collect();
            if levels.is_empty() {
                return Some(None);
            }
            let provider_label = selection.host_model.as_ref().map_or_else(|| "Model".to_owned(), |m| m.label.clone());
            Some(Some(aiden_feature_models::thinking::thinking_control(
                aiden_feature_models::thinking::ThinkingProps {
                    key: "remote-composer-thinking",
                    level: &level,
                    levels: &levels,
                    can_disable: selection.can_disable,
                    disabled: busy,
                    disabled_reason: Some("Change the effort after this response finishes."),
                    provider_label: &provider_label,
                    on_change: set_thinking,
                    ui: |app: &mut App| &mut app.peers.remote_ui.thinking,
                },
                &app.peers.remote_ui.thinking,
                p,
                t,
            )))
        }
        _ => Some(None),
    }
}

fn static_level(level: &str) -> Option<&'static str> {
    ["off", "minimal", "low", "medium", "high", "xhigh", "max"].into_iter().find(|l| *l == level)
}

fn set_thinking(app: &mut App, level: &'static str) {
    let Some(key) = app.peers.remote_ui.key.clone() else { return };
    let mut pick = app.peers.turn_picks.get(&key);
    pick.thinking_level = Some(level.to_owned());
    app.peers.turn_picks.set(&key, pick);
    refresh(app);
}

fn set_model(app: &mut App, choice: HostModelChoice) {
    let Some(key) = app.peers.remote_ui.key.clone() else { return };
    let pick = app.peers.turn_picks.get(&key);
    app.peers.turn_picks.set(&key, RemoteTurnPick { model: Some(choice), ..pick });
    refresh(app);
}

/// The catalog's providers with the models a picker lists (a hidden model only for the chat on it).
fn visible_providers(catalog: Option<&HostModelCatalog>, selected: Option<&HostModelChoice>) -> Vec<PickerProvider> {
    let Some(catalog) = catalog else { return Vec::new() };
    catalog
        .providers
        .iter()
        .filter_map(|provider| {
            let models: Vec<(String, String)> = provider
                .models
                .iter()
                .filter(|m| !m.hidden || selected.is_some_and(|s| s.provider_id == provider.id && s.model_id == m.id))
                .map(|m| (m.id.clone(), m.label.clone()))
                .collect();
            (!models.is_empty()).then(|| (provider.id.clone(), provider.label.clone(), models))
        })
        .collect()
}

/// `RemoteModelPicker`'s trigger: `Model on <host>: <label>`.
fn model_trigger(
    app: &App,
    host_label: &str,
    models: &ModelsRead,
    selected: Option<&HostModelChoice>,
    disabled: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let providers = visible_providers(models.catalog.as_ref(), selected);
    let label = selected
        .and_then(|s| {
            providers
                .iter()
                .find(|(id, ..)| *id == s.provider_id)
                .and_then(|(_, _, list)| list.iter().find(|(mid, _)| *mid == s.model_id).map(|(_, l)| l.clone()))
        })
        .unwrap_or_else(|| if models.loading { "Loading models…".to_owned() } else { "Computer default".to_owned() });
    let open = matches!(app.peers.remote_ui.menu, Some((RemoteMenu::Model, _)));
    Button::<App>::new(REMOTE_MODEL_TRIGGER_KEY, label.clone())
        .variant(Variant::Transparent)
        .size(Size::Small)
        .aria_label(format!("Model on {host_label}: {label}"))
        .trailing_icon(&aiden_icons::lucide::CHEVRON_DOWN)
        .expanded(open)
        .disabled(disabled || providers.is_empty())
        .on_press(|s: &mut App, _| toggle_menu(s, RemoteMenu::Model))
        .build(p, t)
}

// ---------------------------------------------------------------------------------------------
// Menus and dialogs.

fn toggle_menu(app: &mut App, which: RemoteMenu) {
    app.peers.remote_ui.menu = match app.peers.remote_ui.menu {
        Some((open, _)) if open == which => None,
        _ => Some((which, MenuState::default())),
    };
}

fn anchor_key(which: RemoteMenu) -> &'static str {
    match which {
        RemoteMenu::ChatActions => REMOTE_CHAT_ACTIONS_KEY,
        RemoteMenu::Model => REMOTE_MODEL_TRIGGER_KEY,
    }
}

/// The open menu's rows.
fn menu_entries(app: &App, which: RemoteMenu) -> Vec<MenuEntry> {
    let Some((host_id, _, adapter, _, ctrl)) = open_binding(app) else { return Vec::new() };
    match which {
        RemoteMenu::ChatActions => {
            let caps = adapter.capabilities();
            let mut out = Vec::new();
            if caps.contains(&HostChatCapability::Rename) {
                out.push(MenuEntry::Item(
                    MenuItem::new("rename", "Rename…").disabled(ctrl.refusal(HostChatCapability::Rename).is_some()),
                ));
            }
            if caps.contains(&HostChatCapability::Remove) {
                out.push(MenuEntry::Item(
                    MenuItem::new("delete", "Delete…").disabled(ctrl.refusal(HostChatCapability::Remove).is_some()),
                ));
            }
            out
        }
        RemoteMenu::Model => {
            let models = lock(&app.peers.remote_ui.models).get(&host_id).cloned().unwrap_or_default();
            let selected = app.peers.remote_ui.selection.as_ref().and_then(|s| s.model.clone());
            let mut out = Vec::new();
            for (index, (provider_id, provider_label, list)) in
                visible_providers(models.catalog.as_ref(), selected.as_ref()).into_iter().enumerate()
            {
                if index > 0 {
                    out.push(MenuEntry::Separator);
                }
                out.push(MenuEntry::Label(provider_label));
                for (model_id, label) in list {
                    let checked =
                        selected.as_ref().is_some_and(|s| s.provider_id == provider_id && s.model_id == model_id);
                    let id = format!("{provider_id}\u{0}{model_id}");
                    out.push(MenuEntry::Radio { item: MenuItem::new(&id, &label), checked });
                }
            }
            out
        }
    }
}

fn select_menu_row(app: &mut App, which: RemoteMenu, id: &str, tx: &mut Tx) {
    app.peers.remote_ui.menu = None;
    match which {
        RemoteMenu::ChatActions => match id {
            "rename" => {
                let title = app.peers.remote_ui.pane.as_ref().map(|p| p.title.clone()).unwrap_or_default();
                app.peers.remote_ui.rename_edit = rune::TextEdit::new(&title);
                app.peers.remote_ui.rename_focused = true;
                open_dialog(app, RemoteDialog::Rename);
                tx.focus(RENAME_INPUT, false);
            }
            "delete" => open_dialog(app, RemoteDialog::Delete),
            _ => {}
        },
        RemoteMenu::Model => {
            if let Some((provider_id, model_id)) = id.split_once('\u{0}') {
                let choice = HostModelChoice { provider_id: provider_id.to_owned(), model_id: model_id.to_owned() };
                set_model(app, choice);
            }
        }
    }
}

fn open_dialog(app: &mut App, which: RemoteDialog) {
    app.peers.remote_ui.dialog = Some(which);
    app.peers.remote_ui.dialog_state = DialogState::new();
    app.peers.remote_ui.dialog_state.open(&mut app.shell.layers, Some(REMOTE_CHAT_ACTIONS_KEY));
}

fn close_dialog(app: &mut App, _tx: &mut Tx) {
    app.peers.remote_ui.dialog = None;
    app.peers.remote_ui.dialog_state.busy = false;
    app.peers.remote_ui.dialog_state.close(&mut app.shell.layers);
}

/// `commitRename`: the trimmed name, saved on the host with the transcript's revision.
fn commit_rename(app: &mut App, tx: &mut Tx) {
    let next = app.peers.remote_ui.rename_edit.text.trim().to_owned();
    let Some((_, _, _, session, ctrl)) = open_binding(app) else { return };
    if next.is_empty() || app.peers.remote_ui.dialog_state.busy {
        return;
    }
    app.peers.remote_ui.dialog_state.busy = true;
    let revision = session.get_snapshot().transcript.revision;
    let result = app.peers.run_async(async move { ctrl.rename(next, revision).await });
    app.peers.remote_ui.dialog_state.busy = false;
    match result {
        Ok(()) => {
            close_dialog(app, tx);
            app.peers.refresh_sync();
            refresh(app);
        }
        Err(error) => report_control_error(app, &error, "Aiden could not rename that chat."),
    }
}

/// `commitRemove`: deletes the chat on its host and leaves its view.
fn commit_remove(app: &mut App, tx: &mut Tx) {
    let Some((_, _, _, session, ctrl)) = open_binding(app) else { return };
    if app.peers.remote_ui.dialog_state.busy {
        return;
    }
    app.peers.remote_ui.dialog_state.busy = true;
    let revision = session.get_snapshot().transcript.revision;
    let result = app.peers.run_async(async move { ctrl.remove(revision.as_deref()).await });
    app.peers.remote_ui.dialog_state.busy = false;
    match result {
        Ok(()) => {
            close_dialog(app, tx);
            app.peers.refresh_sync();
            app.navigate(Route::Home);
        }
        Err(error) => report_control_error(app, &error, "Aiden could not delete that chat."),
    }
}

/// The open remote menu and dialog, drawn over the window.
pub fn overlays(app: &App) -> Vec<El> {
    let mut out = Vec::new();
    if !active(app) {
        return out;
    }
    let (p, t, m) = crate::hosts::kit(app);
    if let Some((which, state)) = app.peers.remote_ui.menu.as_ref() {
        let which = *which;
        let entries = menu_entries(app, which);
        let handlers = MenuHandlers {
            select: Rc::new(move |s: &mut App, id: &str, tx: &mut Tx| select_menu_row(s, which, id, tx)),
            highlight: Rc::new(|s: &mut App, row: Option<usize>| {
                if let Some((_, menu)) = &mut s.peers.remote_ui.menu {
                    menu.hover(row);
                }
            }),
            dismiss: Box::new(|s: &mut App, _| s.peers.remote_ui.menu = None),
        };
        let (side, align, label) = match which {
            RemoteMenu::ChatActions => (rune::Side::Bottom, rune::Align::End, "Chat actions"),
            RemoteMenu::Model => (rune::Side::Top, rune::Align::End, "Choose a model"),
        };
        out.push(
            menu("remote-menu", anchor_key(which), &entries, state.highlighted, handlers, &m, &p, &t)
                .label(label)
                .min_w(224.0)
                .anchored(anchor_key(which), side, align, 6.0)
                .raise(),
        );
    }
    let Some(which) = app.peers.remote_ui.dialog else { return out };
    let host_label = app.peers.remote_ui.pane.as_ref().map(|p| p.host.label.clone()).unwrap_or_default();
    let title = app.peers.remote_ui.pane.as_ref().map(|p| p.title.clone()).unwrap_or_default();
    let state = &app.peers.remote_ui.dialog_state;
    let viewport = app.viewport();
    match which {
        RemoteDialog::Rename => {
            let edit = &app.peers.remote_ui.rename_edit;
            let refused = app
                .peers
                .active_session
                .as_ref()
                .is_some_and(|(_, _, ctrl)| ctrl.refusal(HostChatCapability::Rename).is_some());
            let field = input_submitting::<App>(
                RENAME_INPUT,
                "Chat name",
                edit,
                |s: &mut App| &mut s.peers.remote_ui.rename_edit,
                "",
                (false, state.busy),
                Focus {
                    focused: app.peers.remote_ui.rename_focused,
                    set: |s: &mut App, on| s.peers.remote_ui.rename_focused = on,
                },
                Some(commit_rename),
                &p,
                &t,
            );
            let footer = dialog_footer(
                DialogActions::<App> {
                    key: RENAME_KEY,
                    cancel_label: None,
                    confirm_label: Some("Save"),
                    confirm_hidden: false,
                    confirm_disabled: edit.text.trim().is_empty() || refused,
                    confirm_destructive: false,
                    on_cancel: Box::new(close_dialog),
                    on_confirm: Box::new(commit_rename),
                },
                state,
                &p,
                &t,
            );
            let description = format!("The new name is saved on {host_label}.");
            out.push(dialog(
                DialogFrame {
                    key: RENAME_KEY,
                    title: "Rename chat",
                    description: Some(&description),
                    size: DialogSize::Default,
                    layer: DialogLayer::Modal,
                    viewport,
                },
                state,
                field,
                Some(footer),
                close_dialog,
                &m,
                &p,
                &t,
            ));
        }
        RemoteDialog::Delete => {
            let footer = dialog_footer(
                DialogActions::<App> {
                    key: DELETE_KEY,
                    cancel_label: None,
                    confirm_label: Some(if state.busy { "Deleting…" } else { "Delete" }),
                    confirm_hidden: false,
                    confirm_disabled: false,
                    confirm_destructive: true,
                    on_cancel: Box::new(close_dialog),
                    on_confirm: Box::new(commit_remove),
                },
                state,
                &p,
                &t,
            );
            let description = format!("“{title}” and its messages will be permanently removed from {host_label}.");
            out.push(alert_dialog_small_description(
                AlertFrame {
                    key: DELETE_KEY,
                    title: "Delete this chat?",
                    description: Some(&description),
                    layer: DialogLayer::Modal,
                    viewport,
                },
                state,
                None,
                footer,
                close_dialog,
                &m,
                &p,
                &t,
            ));
        }
    }
    out
}

// ---------------------------------------------------------------------------------------------
// The pane.

/// The Chat actions trigger, when the host grants rename or delete.
fn chat_actions_trigger(app: &App, caps: &BTreeSet<HostChatCapability>, p: &Pal, t: &Type) -> Option<El> {
    if !caps.contains(&HostChatCapability::Rename) && !caps.contains(&HostChatCapability::Remove) {
        return None;
    }
    let open = matches!(app.peers.remote_ui.menu, Some((RemoteMenu::ChatActions, _)));
    Some(
        Button::<App>::new(REMOTE_CHAT_ACTIONS_KEY, "Chat actions")
            .variant(Variant::Bar)
            .size(Size::Small)
            .icon(&aiden_icons::lucide::ELLIPSIS)
            .icon_only()
            .expanded(open)
            .on_press(|s: &mut App, _| toggle_menu(s, RemoteMenu::ChatActions))
            .build(p, t),
    )
}

/// `/host/<hostId>/chat/<chatId>`: the shared transcript under the remote header, the dock and
/// the composer (or the line that replaces it). `None` until the session is open.
pub fn view(
    app: &App,
    cx: &rune::Cx<App>,
    frame: aiden_feature_peers::RemoteChatHeaderFrame,
    composer: El,
) -> Option<El> {
    let (p, t, _) = crate::hosts::kit(app);
    let pane = app.peers.remote_ui.pane.as_ref()?;
    let (host_id, _, adapter, _, ctrl) = open_binding(app)?;
    let caps = adapter.capabilities();
    let header = remote_chat_header::<App>(
        &pane.title,
        pane.lineage.as_ref(),
        Some(Box::new(move |s: &mut App, source: &str, _tx: &mut Tx| open_chat(s, &host_id, source))),
        &pane.host,
        chat_actions_trigger(app, &caps, &p, &t),
        frame,
        &p,
        &t,
    );
    let label = pane.host.label.clone();
    let open_question = caps.contains(&HostChatCapability::AnswerQuestion)
        && ctrl.refusal(HostChatCapability::AnswerQuestion).is_none()
        && !pane.run.ended
        && pane.run.run_id.is_some()
        && !pane.run.questions.is_empty();
    let composer_slot = if open_question
        || (caps.contains(&HostChatCapability::Send) && !app.peers.remote_ui.composer_waiting.load(Ordering::SeqCst))
    {
        composer
    } else if caps.contains(&HostChatCapability::Send) {
        let line = format!("Waiting for {label} to confirm your last message.");
        remote_composer_line("remote-send-pending", &line, &p, &t)
    } else {
        let refusal = ctrl.refusal(HostChatCapability::Send).unwrap_or_default();
        let line = format!("This chat runs on {label}. {refusal}");
        remote_composer_line("remote-send-unsupported", line.trim(), &p, &t)
    };
    let dock = remote_chat_dock::<App>(pane, Some(composer_slot), handlers(), &p, &t);
    let chrome = aiden_feature_transcript::TranscriptChrome { toolbar: Some(header), footer: Some(dock) };
    Some(
        col()
            .key(aiden_feature_peers::remote_chat_view::REMOTE_CHAT_VIEW_KEY)
            .w_full()
            .h_full()
            .min_h(0.0)
            .child(aiden_feature_transcript::view_with_chrome(app, cx, chrome).grow(1.0).min_h(0.0)),
    )
}

fn handlers() -> RemoteChatViewHandlers<App> {
    RemoteChatViewHandlers {
        on_load_older: Box::new(|s, _tx| {
            if let Some((_, session, _)) = s.peers.active_session.clone() {
                s.peers.run_async(async move { session.load_older().await });
                refresh(s);
            }
        }),
        on_reconnect: Box::new(|s, hid, _tx| {
            drop(s.peers.reconnect(hid));
        }),
        on_manage: Box::new(|s, _tx| {
            s.settings_ui.section = aiden_settings_core::SettingsSection::PeerHosts;
            s.navigate(Route::Settings {
                section: Some(aiden_settings_core::SettingsSection::PeerHosts.id().to_owned()),
            });
        }),
        on_retry_unresolved: Box::new(|s, _tx| {
            if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                if let Err(err) = s.peers.run_async(async move { ctrl.retry_unresolved().await })
                    && !is_outcome_unknown(&err)
                {
                    let message = if err.message.is_empty() { "The retry failed." } else { &err.message };
                    s.toast_error_now(message, None);
                }
                refresh(s);
            }
        }),
        on_dismiss_unresolved: Box::new(|s, _tx| {
            if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                s.peers.run_async(async move { ctrl.dismiss_unresolved().await });
                refresh(s);
            }
        }),
        on_dismiss_elsewhere: Box::new(|s, _tx| {
            if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                ctrl.dismiss_elsewhere();
                refresh(s);
            }
        }),
        on_retry_recovery: Box::new(|s, _tx| {
            if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                s.peers.run_async(async move { ctrl.restore().await });
                refresh(s);
            }
        }),
        on_approve: Box::new(|s, approval_id, allow, _tx| {
            let Some((_, session, ctrl)) = s.peers.active_session.clone() else { return };
            let live = session.get_snapshot();
            let input = HostChatApprovalInput {
                saved_intent: None,
                run_id: live.run.run_id.clone().filter(|_| !live.run.ended),
                approval_id: approval_id.to_owned(),
                decision: if allow { "allow" } else { "deny" }.to_owned(),
                scope: None,
                source: None,
                form_fill_excluded_orders: None,
                idempotency_key: None,
            };
            if let Err(err) = s.peers.run_async(async move { ctrl.respond_approval(input).await }) {
                report_control_error(s, &err, "Aiden could not send that decision.");
            }
            refresh(s);
        }),
        on_dismiss_fork: Box::new(|s, _tx| {
            if let Some((_, _, ctrl)) = s.peers.active_session.clone() {
                s.peers.run_async(async move { ctrl.dismiss_fork().await });
                refresh(s);
            }
        }),
    }
}
