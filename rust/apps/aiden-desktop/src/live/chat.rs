//! Aiden Live's hold on the chat in the window: the chat tools (read, send, stop, find, open, new),
//! the approvals it reads out, the spoken notes about replies it asked for, and the one-time
//! chat access notice (`live-chat-tools-host.tsx`, `use-live-chat-voice-approvals.ts` and the Live
//! parts of `chat-pane.tsx`).
//!
//! Live's handlers run on the Live runtime and the window's state belongs to the UI thread, so a
//! handler reads the facts the last frame left in [`ChatLink`] and hands every change over as a
//! [`ChatCommand`]. A command names the chat it was meant for and is refused once another is open.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::mpsc::SyncSender;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use aiden_chat_orchestration::RunInputRejectionReason;
use aiden_chats::store::ChatStore;
use aiden_composer_core::queue::RUN_INPUT_START_RETRY_MS;
use aiden_feature_approvals::{ApprovalsHost, Decision};
use aiden_feature_composer::{ComposerHost, SendMode, SubmittedDraft};
use aiden_json::{Object, Value};
use aiden_live::live_chat_approvals::{
    ApprovalDecision, ApprovalPreview, ApprovalPrompt, LiveChatApprovalDecide, LiveChatApprovalsSnapshot,
    LiveChatApprovalsStore,
};
use aiden_live::live_chat_controller::{
    ASSISTANT_WORKSPACE_ID, ChatRunInputAdmissionResult, ChatSurfaceInput, LiveChatControlRegistry, LiveChatPaneState,
    PaneMessage, create_live_chat_controller, live_chat_reachable,
};
use aiden_live::live_chat_notes::{LiveChatActivity, LiveChatNoteWatcher, TurnMessage, live_chat_turn};
use aiden_live::live_chat_tools::{
    LIVE_CHAT_TOOL_NAMES, LiveChatNotice, LiveChatRole, LiveChatTimelineStep, LiveWorkspaceCandidate,
};
use aiden_live::live_chat_tools_renderer::{
    LiveChatListing, LiveChatRequestGate, LiveChatToolDeps, LiveChatToolHandlers, create_live_chat_access_notice,
    registry_wait_for,
};
use aiden_live::live_open_chat::{LiveOpenChatSnapshot, LiveOpenChatStore};
use aiden_live::live_session_bus::LiveSessionBus;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_ui::toast::{ToastAction, ToastKind, ToastSpec};
use tokio::sync::oneshot;

use super::{live_runtime, locked, navigation_blocked, persist_setting, spawn_detached};
use crate::app::{App, WakeSlot};
use crate::turns::RunInputMode;
use crate::turns::queue;

/// The window has one chat pane, so one owner publishes for it.
const PANE_OWNER: u64 = 1;
/// How long Live waits for a chat it opened to be on screen (`live-chat-control.ts`).
const OPEN_CHAT_WAIT_MS: u64 = 5_000;
/// How long Stop waits for the window's answer.
const STOP_WAIT: Duration = Duration::from_secs(5);
/// How long the chat access notice stays (`duration: 10_000`).
const NOTICE_MS: f64 = 10_000.0;
/// The notice's Settings button.
const NOTICE_SETTINGS_ACTION: &str = "aiden-live-chat-access:settings";
/// Live messages remembered per chat, to know whose reply a note is about.
const MAX_SENT: usize = 32;

/// `usePublishLiveChatApprovals`' refusal, for every change meant for a chat no longer on screen.
const CHAT_CHANGED: &str = "The chat on screen changed.";

enum SteerReceipt {
    /// Nothing is running, or it is stopping.
    NoRun,
    /// The run has not started yet: nothing was saved, ask again.
    Starting,
    Receipt(ChatRunInputAdmissionResult),
}

enum ChatCommand {
    Send {
        chat_id: String,
        text: String,
        mode: SendMode,
        reply: oneshot::Sender<Result<(), String>>,
    },
    Steer {
        chat_id: String,
        text: String,
        reply: oneshot::Sender<Result<SteerReceipt, String>>,
    },
    Stop {
        chat_id: String,
        reply: SyncSender<bool>,
    },
    ShowError(String),
    Open {
        chat_id: String,
        reply: oneshot::Sender<bool>,
    },
    OpenNew {
        workspace_id: String,
        reply: oneshot::Sender<Option<String>>,
    },
    Notice(String),
    RememberNotice,
    Decide {
        chat_id: String,
        approval_id: String,
        decision: ApprovalDecision,
        reply: oneshot::Sender<Result<(), String>>,
    },
}

/// What the last frame knew about the chat pane.
#[derive(Clone, Debug, Default, PartialEq)]
struct PaneFacts {
    chat_id: String,
    reachable: bool,
    workspace_id: Option<String>,
    is_draft: bool,
    title: String,
    busy: bool,
    steer_available: bool,
    has_queued: bool,
    queue_paused: bool,
    ready: bool,
    first_sending: bool,
    waiting_for_approval: bool,
    stream_id: Option<String>,
}

/// What Live's handlers and the window share.
struct ChatLink {
    commands: Mutex<VecDeque<ChatCommand>>,
    pane: Mutex<Option<PaneFacts>>,
    workspaces: Mutex<Vec<LiveWorkspaceCandidate>>,
    active_workspace: Mutex<Option<String>>,
    /// What Live sent, by chat.
    sent: Mutex<HashMap<String, VecDeque<String>>>,
    saved: Arc<Mutex<Object>>,
    chats: Arc<ChatStore>,
    wake: WakeSlot,
}

impl ChatLink {
    fn push(&self, command: ChatCommand) {
        locked(&self.commands).push_back(command);
        self.wake.wake();
    }

    fn chat_access(&self) -> bool {
        locked(&self.saved).get("aidenLiveChatAccess").and_then(Value::as_bool) != Some(false)
    }

    /// What `project` makes of each saved message. Live reads words and counts, never image bytes.
    fn messages<T>(&self, chat_id: &str, project: impl Fn(&Value) -> T) -> Vec<T> {
        let chat = self.chats.get_shared(chat_id).ok().flatten();
        let messages = chat.as_ref().and_then(|chat| chat.get("messages")).and_then(Value::as_array);
        messages.into_iter().flatten().map(project).collect()
    }

    fn remember_sent(&self, chat_id: &str, text: &str) {
        let mut sent = locked(&self.sent);
        let texts = sent.entry(chat_id.to_owned()).or_default();
        if texts.len() >= MAX_SENT {
            texts.pop_front();
        }
        texts.push_back(text.trim().to_owned());
    }

    /// Whether Live sent this user message. The saved message has no "By voice" mark yet, so the
    /// window remembers what Live sent in this run of the app.
    fn sent_by_live(&self, chat_id: &str, message: &Value) -> bool {
        message.get("inputSource").and_then(Value::as_str) == Some("voice")
            || message.get("content").and_then(Value::as_str).is_some_and(|content| {
                locked(&self.sent).get(chat_id).is_some_and(|texts| texts.iter().any(|text| text == content.trim()))
            })
    }
}

/// The window side of Live's chat tools, notes and spoken approvals.
pub(super) struct LiveChat {
    link: Arc<ChatLink>,
    bus: LiveSessionBus,
    open_chat: Arc<Mutex<LiveOpenChatStore>>,
    approvals: Arc<Mutex<LiveChatApprovalsStore>>,
    registry: LiveChatControlRegistry,
    requests: LiveChatRequestGate,
    watcher: LiveChatNoteWatcher,
    handlers: LiveChatToolHandlers,
    /// Releases the tools while "Let Live use the open chat" is on.
    tools: Vec<Arc<dyn Fn() + Send + Sync>>,
    /// The registered pane: its chat, workspace and draft state.
    registered: Option<((String, Option<String>, bool), Arc<dyn Fn() + Send + Sync>)>,
    /// The pane's own answer path, bound to its chat.
    decide: Option<(String, LiveChatApprovalDecide)>,
    activity: Option<LiveChatActivity>,
    /// The session and chat access the notes were last reset for.
    watching: Option<String>,
    /// The open chat's record, re-read when the chat changes and while a session runs.
    record: Option<(String, i64, ChatRecord)>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ChatRecord {
    surface: Option<ChatSurfaceInput>,
    title: Option<String>,
}

impl LiveChat {
    pub(super) fn new(
        bus: LiveSessionBus,
        open_chat: Arc<Mutex<LiveOpenChatStore>>,
        approvals: Arc<Mutex<LiveChatApprovalsStore>>,
        saved: Arc<Mutex<Object>>,
        chats: Arc<ChatStore>,
        wake: WakeSlot,
    ) -> Self {
        let link = Arc::new(ChatLink {
            commands: Mutex::new(VecDeque::new()),
            pane: Mutex::new(None),
            workspaces: Mutex::new(Vec::new()),
            active_workspace: Mutex::new(None),
            sent: Mutex::new(HashMap::new()),
            saved,
            chats,
            wake,
        });
        let requests = LiveChatRequestGate::new(bus.clone());
        let watcher = {
            let requests = requests.clone();
            let link = Arc::clone(&link);
            LiveChatNoteWatcher::new(
                move |text| {
                    let requests = requests.clone();
                    spawn_detached(async move {
                        requests.deliver_note(&text).await;
                    });
                },
                move |chat_id| {
                    let link = Arc::clone(&link);
                    Box::pin(async move {
                        let turn = link.messages(&chat_id, |message| turn_message(&link, &chat_id, message));
                        (!turn.is_empty()).then(|| live_chat_turn(&turn))
                    })
                },
            )
        };
        let registry = LiveChatControlRegistry::new();
        let handlers = LiveChatToolHandlers::new(tool_deps(&link, &registry, &requests, &watcher));
        Self {
            link,
            bus,
            open_chat,
            approvals,
            registry,
            requests,
            watcher,
            handlers,
            tools: Vec::new(),
            registered: None,
            decide: None,
            activity: None,
            watching: None,
            record: None,
        }
    }

    /// The open chat is one Live may use, so the composer may offer it
    /// (`offerLive={liveChatReachable(chat.data)}`).
    pub(super) fn reachable(&self) -> bool {
        locked(&self.link.pane).as_ref().is_some_and(|pane| pane.reachable)
    }

    fn sync_tools(&mut self) {
        let access = self.link.chat_access();
        if access && self.tools.is_empty() {
            let handlers = self.handlers.handlers();
            self.tools = LIVE_CHAT_TOOL_NAMES
                .iter()
                .filter_map(|name| handlers.get(*name).map(|handler| self.bus.register_tool(name, handler.clone())))
                .collect();
        } else if !access {
            for release in self.tools.drain(..) {
                release();
            }
        }
    }

    fn publish_pane(&mut self, pane: Option<PaneFacts>, prompts: Vec<ApprovalPrompt>) {
        let Some(pane) = pane else {
            locked(&self.link.pane).take();
            if let Some((_, release)) = self.registered.take() {
                release();
            }
            self.decide = None;
            locked(&self.open_chat).clear(PANE_OWNER);
            locked(&self.approvals).clear(PANE_OWNER);
            return;
        };
        locked(&self.link.pane).replace(pane.clone());
        let key = (pane.chat_id.clone(), pane.workspace_id.clone(), pane.is_draft);
        if self.registered.as_ref().is_none_or(|(current, _)| *current != key) || !pane.reachable {
            if let Some((_, release)) = self.registered.take() {
                release();
            }
            if pane.reachable {
                let link = Arc::clone(&self.link);
                let chat_id = pane.chat_id.clone();
                let controller = create_live_chat_controller(move || pane_state(&link, &chat_id));
                self.registered = Some((key, self.registry.register(self.registry.owner(), controller)));
            }
        }
        locked(&self.open_chat).publish(
            PANE_OWNER,
            LiveOpenChatSnapshot {
                chat_id: pane.chat_id.clone(),
                title: pane.title.clone(),
                workspace_id: pane.workspace_id.clone(),
                busy: pane.busy,
                stream_id: pane.stream_id.clone(),
            },
        );
        if self.decide.as_ref().is_none_or(|(chat_id, _)| *chat_id != pane.chat_id) {
            self.decide = Some((pane.chat_id.clone(), decide_for(&self.link, &pane.chat_id)));
        }
        if let Some((chat_id, decide)) = &self.decide {
            locked(&self.approvals).publish(
                PANE_OWNER,
                LiveChatApprovalsSnapshot { chat_id: chat_id.clone(), approvals: prompts, decide: Arc::clone(decide) },
            );
        }
    }

    /// Notes are only for chats Live sent to in this session, while chat access is on.
    fn observe(&mut self, activity: LiveChatActivity) {
        let watching = self.bus.current_session_id().filter(|_| self.link.chat_access());
        if watching != self.watching {
            self.watcher.reset();
            self.requests.reset();
            self.activity = None;
            self.watching.clone_from(&watching);
        }
        if watching.is_some() && self.activity.as_ref() != Some(&activity) {
            self.watcher.observe(activity.clone());
            self.activity = Some(activity);
        }
    }
}

fn tool_deps(
    link: &Arc<ChatLink>,
    registry: &LiveChatControlRegistry,
    requests: &LiveChatRequestGate,
    watcher: &LiveChatNoteWatcher,
) -> LiveChatToolDeps {
    let notice = {
        let (shown, show, remember) = (Arc::clone(link), Arc::clone(link), Arc::clone(link));
        create_live_chat_access_notice(
            move || locked(&shown.saved).get("aidenLiveChatAccessNoticeShown").and_then(Value::as_bool) == Some(true),
            move |text| show.push(ChatCommand::Notice(text)),
            move || {
                remember.push(ChatCommand::RememberNotice);
                Ok(())
            },
        )
    };
    let (enabled, listing, opening, workspaces, current, creating) =
        (Arc::clone(link), Arc::clone(link), Arc::clone(link), Arc::clone(link), Arc::clone(link), Arc::clone(link));
    let controller = registry.clone();
    let watcher = watcher.clone();
    LiveChatToolDeps {
        enabled: Arc::new(move || enabled.chat_access()),
        controller: Arc::new(move || controller.current()),
        wait_for_controller: registry_wait_for(registry.clone(), OPEN_CHAT_WAIT_MS),
        list_chats: Arc::new(move || {
            let link = Arc::clone(&listing);
            Box::pin(async move { link.chats.list(None).unwrap_or_default().iter().filter_map(chat_listing).collect() })
        }),
        open_chat: Arc::new(move |chat_id| {
            let (reply, answer) = oneshot::channel();
            opening.push(ChatCommand::Open { chat_id, reply });
            Box::pin(async move { answer.await.unwrap_or(false) })
        }),
        list_workspaces: Arc::new(move || {
            let workspaces = locked(&workspaces.workspaces).clone();
            Box::pin(async move { workspaces })
        }),
        current_workspace_id: Arc::new(move || {
            locked(&current.pane)
                .as_ref()
                .and_then(|pane| pane.workspace_id.clone())
                .or_else(|| locked(&current.active_workspace).clone())
        }),
        open_new_chat_in: Arc::new(move |workspace_id| {
            let (reply, answer) = oneshot::channel();
            creating.push(ChatCommand::OpenNew { workspace_id, reply });
            Box::pin(async move { answer.await.unwrap_or(None) })
        }),
        requests: requests.clone(),
        used: Arc::new(notice),
        watch: Arc::new(move |chat_id, title| watcher.watch(&chat_id, &title)),
    }
}

fn text_of(object: &Object, key: &str) -> Option<String> {
    object.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn surface_of(chat: &Object) -> ChatSurfaceInput {
    ChatSurfaceInput {
        workspace_id: text_of(chat, "workspaceId"),
        bot_id: text_of(chat, "botId"),
        owner: chat.contains_key("owner"),
        ephemeral: chat.get("ephemeral").and_then(Value::as_bool) == Some(true),
    }
}

fn chat_listing(chat: &Object) -> Option<LiveChatListing> {
    Some(LiveChatListing {
        id: text_of(chat, "id")?,
        title: text_of(chat, "title").unwrap_or_default(),
        updated_at: chat.get("updatedAt").and_then(Value::as_f64).unwrap_or_default() as i64,
        surface: surface_of(chat),
    })
}

fn turn_message(link: &ChatLink, chat_id: &str, message: &Value) -> TurnMessage {
    let role = message.get("role").and_then(Value::as_str).unwrap_or_default().to_owned();
    TurnMessage {
        input_source: (role == "user" && link.sent_by_live(chat_id, message)).then(|| "voice".to_owned()),
        role,
        hook_blocked: message
            .get("hookBlocked")
            .is_some_and(|value| !value.is_null() && value.as_bool() != Some(false)),
        notice: message.get("notice").is_some_and(Value::is_object),
        provider_failure: message.get("providerFailure").is_some_and(Value::is_object),
        timeline_status: message
            .get("timeline")
            .and_then(|timeline| timeline.get("status"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

fn pane_message(link: &ChatLink, chat_id: &str, message: &Value) -> PaneMessage {
    let role = match message.get("role").and_then(Value::as_str) {
        Some("user") => LiveChatRole::User,
        Some("assistant") => LiveChatRole::Assistant,
        _ => LiveChatRole::System,
    };
    let field = |value: &Value, key: &str| value.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    PaneMessage {
        role,
        content: field(message, "content"),
        attachments: message.get("attachments").and_then(Value::as_array).map_or(0, Vec::len),
        notice: message
            .get("notice")
            .filter(|notice| notice.is_object())
            .map(|notice| LiveChatNotice { title: field(notice, "title"), summary: field(notice, "summary") }),
        input_source: (role == LiveChatRole::User && link.sent_by_live(chat_id, message)).then(|| "voice".to_owned()),
        timeline_steps: message
            .get("timeline")
            .and_then(|timeline| timeline.get("steps"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|step| LiveChatTimelineStep {
                kind: field(step, "kind"),
                tool_name: step.get("toolName").and_then(Value::as_str).map(str::to_owned),
            })
            .collect(),
        provider_failure: message.get("providerFailure").is_some_and(Value::is_object),
    }
}

/// The pane as Live's tools see it, for the chat the controller was made for.
fn pane_state(link: &Arc<ChatLink>, chat_id: &str) -> LiveChatPaneState {
    let facts = locked(&link.pane).clone().filter(|pane| pane.chat_id == chat_id);
    let Some(facts) = facts else {
        // Another chat took the window: nothing can be read from or sent to this one any more.
        return LiveChatPaneState { chat_id: chat_id.to_owned(), ready: false, ..LiveChatPaneState::default() };
    };
    let messages = link.messages(chat_id, |message| pane_message(link, chat_id, message));
    let send = |mode: SendMode| {
        let link = Arc::clone(link);
        let chat_id = chat_id.to_owned();
        Arc::new(move |text: String| {
            let (reply, answer) = oneshot::channel();
            link.push(ChatCommand::Send { chat_id: chat_id.clone(), text, mode, reply });
            Box::pin(async move { answer.await.unwrap_or_else(|_| Err(CHAT_CHANGED.to_owned())) }) as _
        })
    };
    let (steer_link, steer_chat) = (Arc::clone(link), chat_id.to_owned());
    let (stop_link, stop_chat) = (Arc::clone(link), chat_id.to_owned());
    let error_link = Arc::clone(link);
    LiveChatPaneState {
        reachable: facts.reachable,
        chat_id: facts.chat_id,
        workspace_id: facts.workspace_id,
        is_draft: facts.is_draft,
        title: facts.title,
        messages,
        busy: facts.busy,
        steer_available: facts.steer_available,
        queue_available: !facts.is_draft,
        has_queued: facts.has_queued,
        queue_paused: facts.queue_paused,
        ready: facts.ready,
        first_sending: facts.first_sending,
        waiting_for_approval: facts.waiting_for_approval,
        send: send(SendMode::Send),
        queue: send(SendMode::Queue),
        steer: Arc::new(move |text| {
            let (link, chat_id) = (Arc::clone(&steer_link), steer_chat.clone());
            Box::pin(async move { steer_once_started(&link, &chat_id, &text).await })
        }),
        stop: Arc::new(move || {
            let (reply, answer) = std::sync::mpsc::sync_channel(1);
            stop_link.push(ChatCommand::Stop { chat_id: stop_chat.clone(), reply });
            answer.recv_timeout(STOP_WAIT).unwrap_or(false)
        }),
        show_error: Arc::new(move |message| error_link.push(ChatCommand::ShowError(message))),
    }
}

/// `admitRunInputOnceStarted`: a reply takes guidance only once main has started it. Until then
/// nothing is saved, so the same guidance is offered again.
async fn steer_once_started(
    link: &Arc<ChatLink>,
    chat_id: &str,
    text: &str,
) -> Result<Option<ChatRunInputAdmissionResult>, String> {
    for wait in RUN_INPUT_START_RETRY_MS.iter().map(|ms| Some(*ms)).chain([None]) {
        let (reply, answer) = oneshot::channel();
        link.push(ChatCommand::Steer { chat_id: chat_id.to_owned(), text: text.to_owned(), reply });
        let receipt = answer.await.map_err(|_| CHAT_CHANGED.to_owned())??;
        match (receipt, wait) {
            (SteerReceipt::NoRun, _) => return Ok(None),
            (SteerReceipt::Receipt(receipt), _) => return Ok(Some(receipt)),
            (SteerReceipt::Starting, Some(ms)) => tokio::time::sleep(Duration::from_millis(ms)).await,
            (SteerReceipt::Starting, None) => {}
        }
    }
    Ok(Some(ChatRunInputAdmissionResult {
        reason: Some("run_not_active".to_owned()),
        ..ChatRunInputAdmissionResult::default()
    }))
}

fn decide_for(link: &Arc<ChatLink>, chat_id: &str) -> LiveChatApprovalDecide {
    let link = Arc::clone(link);
    let chat_id = chat_id.to_owned();
    Arc::new(move |prompt: ApprovalPrompt, decision| {
        let (reply, answer) = oneshot::channel();
        link.push(ChatCommand::Decide { chat_id: chat_id.clone(), approval_id: prompt.approval_id, decision, reply });
        Box::pin(async move { answer.await.unwrap_or_else(|_| Err(CHAT_CHANGED.to_owned())) })
    })
}

// ---------------------------------------------------------------------------------------------
// The UI thread's half.

/// Runs what Live asked for and tells it what the window shows now. Returns whether the window
/// changed.
pub(super) fn poll(app: &mut App) -> bool {
    let commands: Vec<ChatCommand> = locked(&app.live.chat.link.commands).drain(..).collect();
    let changed = !commands.is_empty();
    // A reply lets Live carry on at once, so it waits until the new facts are out.
    let replies: Vec<Box<dyn FnOnce()>> = commands.into_iter().filter_map(|command| run(app, command)).collect();
    publish(app);
    for reply in replies {
        reply();
    }
    changed
}

fn publish(app: &mut App) {
    let _runtime = live_runtime().map(tokio::runtime::Runtime::enter);
    let pane = pane_facts(app);
    let prompts = if pane.is_some() { approval_prompts(app) } else { Vec::new() };
    let activity = chat_activity(app);
    let in_session = app.live.bus.current_session_id().is_some();
    if in_session || locked(&app.live.chat.link.workspaces).is_empty() {
        *locked(&app.live.chat.link.workspaces) = app
            .workspaces
            .iter()
            .filter(|workspace| {
                workspace.id != ASSISTANT_WORKSPACE_ID && !workspace.no_workspace && !workspace.managed_worktree
            })
            .map(|workspace| LiveWorkspaceCandidate { id: workspace.id.clone(), name: workspace.name.clone() })
            .collect();
    }
    locked(&app.live.chat.link.active_workspace).clone_from(&app.composer_snap.active_workspace_id);
    let chat = &mut app.live.chat;
    chat.sync_tools();
    chat.publish_pane(pane, prompts);
    chat.observe(activity);
}

/// The chat on screen; `None` while the window shows Settings or another computer's chat.
fn pane_facts(app: &mut App) -> Option<PaneFacts> {
    if !matches!(app.route(), Route::Home | Route::Chat { .. }) || crate::peers::active_peer_route(app).is_some() {
        return None;
    }
    let chat_id = app.composer_chat_id();
    let is_draft = app.open_chat_id().is_none();
    let workspace_id = crate::workspaces::effective_composer_workspace_id(app);
    let record = if is_draft {
        ChatRecord {
            surface: Some(ChatSurfaceInput { workspace_id: workspace_id.clone(), ..ChatSurfaceInput::default() }),
            title: None,
        }
    } else {
        chat_record(app, &chat_id)
    };
    let live = app.turns.live.get(&chat_id);
    let stream_id = live.and_then(|live| live.stream_id.clone());
    let followed = stream_id.as_deref().is_some_and(|stream| app.services.remote.is_phone_stream(stream));
    let sending = is_draft
        && (app.turns.test_seams.pending_post_append.iter().any(|pending| pending.chat_id == chat_id)
            || app.worktree_sends.sends.contains_key(&chat_id.to_ascii_lowercase()));
    let loaded = record.surface.is_some() && !app.chat_load_failed;
    Some(PaneFacts {
        reachable: loaded && live_chat_reachable(record.surface.as_ref()),
        workspace_id,
        is_draft,
        title: record.title.unwrap_or_else(|| "New agent".to_owned()),
        busy: app.open_chat_busy(),
        steer_available: !is_draft && !followed && queue::steer_available(app, &chat_id),
        has_queued: queue::queued_count(app, &chat_id) > 0,
        queue_paused: queue::paused(app, &chat_id),
        ready: loaded && app.composer_snap.ready,
        first_sending: sending,
        waiting_for_approval: app.approvals.pending.is_some(),
        stream_id,
        chat_id,
    })
}

fn chat_record(app: &mut App, chat_id: &str) -> ChatRecord {
    const FRESH_MS: i64 = 1_000;
    let now = app.now();
    let in_session = app.live.bus.current_session_id().is_some();
    if let Some((id, read_at, record)) = &app.live.chat.record
        && id == chat_id
        && record.surface.is_some()
        && (!in_session || now - read_at < FRESH_MS)
    {
        return record.clone();
    }
    let meta = app.services.chats.get_meta(chat_id).ok().flatten();
    let record = ChatRecord {
        surface: meta.as_ref().map(surface_of),
        title: meta.as_ref().and_then(|meta| text_of(meta, "title")),
    };
    app.live.chat.record = Some((chat_id.to_owned(), now, record.clone()));
    record
}

/// The approval on the open chat's card, as Live reads it out.
fn approval_prompts(app: &App) -> Vec<ApprovalPrompt> {
    let Some(pending) = &app.approvals.pending else { return Vec::new() };
    let preview = pending.preview.as_ref().map(|preview| {
        let raw = preview.to_value();
        let field = |key: &str| raw.get(key).and_then(Value::as_str).map(str::to_owned);
        ApprovalPreview {
            kind: field("kind").unwrap_or_default(),
            command: field("command"),
            path: field("path"),
            raw: Some(raw.clone()),
        }
    });
    let remote = app
        .turns
        .approval_owners
        .get(&pending.approval_id)
        .is_some_and(|owner| owner.kind == aiden_generation_core::contracts::GenerationOwnerKind::Remote);
    vec![ApprovalPrompt {
        approval_id: pending.approval_id.clone(),
        tool_call_id: String::new(),
        tool_name: pending.tool_name.clone(),
        summary: pending.summary.clone(),
        details: pending.details.clone(),
        preview,
        can_allow: Some(pending.can_allow),
        scopes: (!pending.scopes.is_empty())
            .then(|| pending.scopes.iter().map(|scope| scope.as_str().to_owned()).collect()),
        source: remote.then(|| "remote".to_owned()),
    }]
}

fn chat_activity(app: &App) -> LiveChatActivity {
    let mut approval_chat_ids: HashSet<String> = app
        .approvals_by_chat
        .iter()
        .filter(|(_, state)| state.pending.is_some())
        .map(|(chat_id, _)| chat_id.clone())
        .collect();
    if app.approvals.pending.is_some() {
        approval_chat_ids.insert(app.approvals_owner.clone());
    }
    LiveChatActivity {
        active_chat_ids: app.turns.live.keys().cloned().collect(),
        approval_chat_ids,
        input_chat_ids: app.turns.pending_questions.keys().cloned().collect(),
    }
}

fn on_screen(app: &App, chat_id: &str) -> bool {
    matches!(app.route(), Route::Home | Route::Chat { .. })
        && crate::peers::active_peer_route(app).is_none()
        && app.composer_chat_id() == chat_id
}

/// Runs one command; the returned closure gives Live its answer.
fn run(app: &mut App, command: ChatCommand) -> Option<Box<dyn FnOnce()>> {
    match command {
        ChatCommand::Send { chat_id, text, mode, reply } => {
            let outcome = if !on_screen(app, &chat_id) {
                Err(CHAT_CHANGED.to_owned())
            } else if !app.live.chat.link.chat_access() {
                Err("Chat access is off.".to_owned())
            } else {
                send(app, &chat_id, &text, mode)
            };
            Some(Box::new(move || {
                reply.send(outcome).ok();
            }))
        }
        ChatCommand::Steer { chat_id, text, reply } => {
            let outcome =
                if on_screen(app, &chat_id) { steer(app, &chat_id, &text) } else { Err(CHAT_CHANGED.to_owned()) };
            Some(Box::new(move || {
                reply.send(outcome).ok();
            }))
        }
        ChatCommand::Stop { chat_id, reply } => {
            let running = on_screen(app, &chat_id) && app.turns.live.get(&chat_id).is_some_and(|live| !live.stopping);
            if running {
                ComposerHost::stop(app);
            }
            Some(Box::new(move || {
                reply.send(running).ok();
            }))
        }
        ChatCommand::ShowError(message) => {
            app.toast_error_now(&message, None);
            None
        }
        ChatCommand::Open { chat_id, reply } => {
            let opened = !navigation_blocked(app);
            if opened {
                app.navigate(Route::Chat { chat_id });
            }
            Some(Box::new(move || {
                reply.send(opened).ok();
            }))
        }
        ChatCommand::OpenNew { workspace_id, reply } => {
            let known = app.workspaces.iter().any(|workspace| workspace.id == workspace_id);
            let opened = (known && !navigation_blocked(app) && !app.turns.append_reconciliation_required).then(|| {
                app.new_chat(Some(&workspace_id));
                app.sync();
                app.composer_chat_id()
            });
            Some(Box::new(move || {
                reply.send(opened).ok();
            }))
        }
        ChatCommand::Notice(text) => {
            let now = app.now() as f64;
            let spec = ToastSpec {
                kind: ToastKind::Info,
                title: text,
                action: Some(ToastAction { label: "Settings".to_owned(), id: NOTICE_SETTINGS_ACTION.to_owned() }),
                duration_ms: Some(NOTICE_MS),
                ..ToastSpec::default()
            };
            app.toasts.push(spec, crate::app::toast_height(false), now);
            None
        }
        ChatCommand::RememberNotice => {
            // A notice that could not be remembered shows again next time, as in React.
            drop(persist_setting(app, "aidenLiveChatAccessNoticeShown", Value::from(true)));
            None
        }
        ChatCommand::Decide { chat_id, approval_id, decision, reply } => {
            let outcome = if on_screen(app, &chat_id) {
                decide(app, &approval_id, decision)
            } else {
                Err(CHAT_CHANGED.to_owned())
            };
            Some(Box::new(move || {
                reply.send(outcome).ok();
            }))
        }
    }
}

/// The composer's own Send or Queue. What the person had typed stays in the message box.
fn send(app: &mut App, chat_id: &str, text: &str, mode: SendMode) -> Result<(), String> {
    let typed = app.composer.edit.clone();
    let draft =
        SubmittedDraft { text: text.to_owned(), attachments: Vec::new(), skill: None, grabbed_elements: Vec::new() };
    app.turns.next_input_source = Some("voice".to_owned());
    let res = ComposerHost::send(app, draft, mode);
    app.turns.next_input_source = None;
    res?;
    if !typed.text.is_empty() && app.composer.edit.text.is_empty() {
        app.composer.edit = typed;
    }
    app.live.chat.link.remember_sent(chat_id, text);
    app.sync();
    Ok(())
}

fn steer(app: &mut App, chat_id: &str, text: &str) -> Result<SteerReceipt, String> {
    if !app.live.chat.link.chat_access() || !queue::steer_available(app, chat_id) {
        return Ok(SteerReceipt::NoRun);
    }
    app.turns.next_input_source = Some("voice".to_owned());
    let receipt = app.run_input(chat_id, text, RunInputMode::Steer);
    app.turns.next_input_source = None;
    let receipt = receipt.map_err(|error| error.to_string())?;
    let not_active = receipt.reason == Some(RunInputRejectionReason::RunNotActive);
    if !receipt.admitted && !receipt.committed && not_active && queue::steer_available(app, chat_id) {
        return Ok(SteerReceipt::Starting);
    }
    if receipt.committed {
        app.live.chat.link.remember_sent(chat_id, text);
        app.reload_transcript();
        app.sync();
    }
    Ok(SteerReceipt::Receipt(ChatRunInputAdmissionResult {
        admitted: receipt.admitted,
        committed: receipt.committed,
        reason: receipt.reason.map(|reason| {
            match reason {
                RunInputRejectionReason::RunNotActive => "run_not_active",
                RunInputRejectionReason::Cancelled => "cancelled",
                RunInputRejectionReason::Capacity => "capacity",
                RunInputRejectionReason::Invalid => "invalid",
            }
            .to_owned()
        }),
        message_id: None,
    }))
}

/// The card's own answer path (`decideApproval`): once only, never a remembered scope.
fn decide(app: &mut App, approval_id: &str, decision: ApprovalDecision) -> Result<(), String> {
    let pending = app.approvals.pending.as_ref().filter(|pending| pending.approval_id == approval_id);
    let Some(pending) = pending else { return Err("This approval is no longer available.".to_owned()) };
    let decision = match decision {
        ApprovalDecision::Allow if !pending.can_allow => return Err("This approval cannot be allowed here.".to_owned()),
        ApprovalDecision::Allow => Decision::Allow,
        ApprovalDecision::Deny => Decision::Deny,
    };
    if let Some(reply) = app.approvals.reply.decide(approval_id, decision, None) {
        app.approvals.ui.menu_open = false;
        ApprovalsHost::send_decision(app, &reply);
    }
    app.sync();
    Ok(())
}

/// The chat access notice's Settings button. Returns whether `action` was that button.
pub(super) fn toast_action(app: &mut App, action: &str) -> bool {
    if action != NOTICE_SETTINGS_ACTION {
        return false;
    }
    app.navigate(Route::Settings { section: Some(SettingsSection::GeminiLive.id().to_owned()) });
    true
}
