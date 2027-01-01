//! The desktop's one notice delivery (TS `notice-delivery-main.ts` over
//! `main/services/follow-through/notice-delivery.ts`).
//!
//! Every follow-up notice — a started chat's ending, a followed pull request, a check-back, a
//! background helper's report — goes through one [`NoticeDelivery`] per window. It runs on the
//! background runtime; each of its steps that touches the chat (queue into the running turn, wake
//! an unattended turn, record in the transcript, wait for the chat to go idle) is a request the UI
//! thread answers here, because the chat store, the live turns and the generation service live on
//! the [`App`].
//!
//! - `queueIntoRun`: the chat's own running turn takes the notice as a queued follow-up
//!   (`admitRunInput` mode `queue` with the notice card), so the agent reads it before it
//!   finishes; a scheduled task's run is `busy` (it never reads notices), named by its stream.
//! - `startTurn`: an unattended turn on the chat's own model, the notice saved first.
//! - `append`: the notice is only recorded; `busy` while a turn runs, `gone` for a deleted chat.
//! - `waitForIdle` / `waitForRunToSettle` / `waitForRunToEnd` (one day): until the chat has no
//!   live turn.
//!
//! - `startGoalRound`: while the chat has an active keep-going goal, a waking notice is answered by
//!   a goal round (`goalTurnHooks().noticeRound`, the desktop goal loop), not a follow-up turn.
//! - `startTurn(chatId)` with no post: the notice is already saved, so the turn starts on the saved
//!   chat with its newest user message as the input (`messages: []`).

use std::sync::Arc;
use std::time::Duration;

use aiden_chat_orchestration::notice_delivery::{
    AgentNoticeOutcome, AgentNoticePost, AppendResult, NoticeDelivery, NoticeDeliveryDeps, QueueIntoRunResult,
    StartTurnResult,
};
use aiden_chat_orchestration::{ChatRunInputAdmissionRequest, ChatRunInputMode, RunInputRejectionReason};
use aiden_json::Value;
use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::app::{App, AppEvent, UiEvent, UiSender, owner};
use crate::github_pr::GitHubEvent;

/// `waitForRunToEnd`: a run that never ends keeps a notice waiting at most a day.
const RUN_END_WAIT: Duration = Duration::from_secs(24 * 60 * 60);

/// A step of the delivery the UI thread answers.
#[derive(Debug)]
pub enum NoticeOp {
    QueueIntoRun(AgentNoticePost, oneshot::Sender<Result<QueueIntoRunResult, String>>),
    StartTurn(String, Option<AgentNoticePost>, oneshot::Sender<Result<StartTurnResult, String>>),
    Append(AgentNoticePost, oneshot::Sender<Result<AppendResult, String>>),
    WaitIdle(String, oneshot::Sender<()>),
}

/// The waits for chats to go idle.
#[derive(Default)]
pub struct DesktopNotices {
    idle_waiters: Vec<(String, oneshot::Sender<()>)>,
}

impl std::fmt::Debug for DesktopNotices {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DesktopNotices").field("idle_waiters", &self.idle_waiters.len()).finish_non_exhaustive()
    }
}

struct DesktopNoticeDeps {
    ui: UiSender,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    /// This app's own keep-going loop: the shared hooks look through every app in the process.
    goal_loop: std::sync::Weak<aiden_goals::GoalLoop>,
}

impl DesktopNoticeDeps {
    async fn ask<T>(&self, op: impl FnOnce(oneshot::Sender<T>) -> NoticeOp) -> Option<T> {
        let (tx, rx) = oneshot::channel();
        if !self.ui.try_send(UiEvent::App(AppEvent::GitHub(GitHubEvent::NoticeOp(op(tx))))) {
            return None;
        }
        rx.await.ok()
    }
}

const CLOSING: &str = "Aiden is closing.";

/// The post as a goal round's saved message (`{ text: post.text, notice: post.notice }`).
fn goal_round_message(post: &AgentNoticePost) -> Option<aiden_goals::GoalRoundMessage> {
    let notice = aiden_shared::follow_through::parse_agent_notice_v1(&post.notice)?;
    Some(aiden_goals::GoalRoundMessage {
        text: post.text.clone(),
        notice: aiden_goals::AgentNoticeV1 {
            version: 1,
            source: notice.source.as_str().to_owned(),
            tone: notice.tone.as_str().to_owned(),
            title: notice.title,
            summary: notice.summary,
            outside: notice.outside,
        },
    })
}

#[async_trait]
impl NoticeDeliveryDeps for DesktopNoticeDeps {
    async fn queue_into_run(&self, post: &AgentNoticePost) -> Result<QueueIntoRunResult, String> {
        let post = post.clone();
        self.ask(|tx| NoticeOp::QueueIntoRun(post, tx)).await.unwrap_or_else(|| Err(CLOSING.to_owned()))
    }
    async fn start_turn(&self, chat_id: &str, post: Option<&AgentNoticePost>) -> Result<StartTurnResult, String> {
        let (chat_id, post) = (chat_id.to_owned(), post.cloned());
        self.ask(|tx| NoticeOp::StartTurn(chat_id, post, tx)).await.unwrap_or_else(|| Err(CLOSING.to_owned()))
    }
    async fn start_goal_round(
        &self,
        chat_id: &str,
        post: Option<&AgentNoticePost>,
    ) -> Result<Option<StartTurnResult>, String> {
        // `goalTurnHooks().noticeRound(chatId, post ? { text, notice } : undefined)`.
        let notice = post.and_then(goal_round_message);
        if post.is_some() && notice.is_none() {
            // A notice the card cannot read starts no round; it wakes the chat as usual.
            return Ok(None);
        }
        let Some(goal_loop) = self.goal_loop.upgrade() else { return Ok(None) };
        let round = goal_loop.notice_round(chat_id, notice).await;
        Ok(round.map(|round| match round {
            aiden_goals::StartTurnResult::Started { stream_id, message_id } => {
                StartTurnResult::Started { stream_id, message_id }
            }
            aiden_goals::StartTurnResult::Busy => StartTurnResult::Busy,
            aiden_goals::StartTurnResult::Unavailable { reason, message_id } => {
                StartTurnResult::Unavailable { reason, message_id }
            }
        }))
    }
    async fn append(&self, post: &AgentNoticePost) -> Result<AppendResult, String> {
        let post = post.clone();
        self.ask(|tx| NoticeOp::Append(post, tx)).await.unwrap_or_else(|| Err(CLOSING.to_owned()))
    }
    async fn wait_for_idle(&self, chat_id: &str) {
        let chat_id = chat_id.to_owned();
        let _ = self.ask(|tx| NoticeOp::WaitIdle(chat_id, tx)).await;
    }
    async fn wait_for_run_to_settle(&self, chat_id: &str) {
        self.wait_for_idle(chat_id).await;
    }
    async fn wait_for_run_to_end(&self, chat_id: &str) -> bool {
        tokio::time::timeout(RUN_END_WAIT, self.wait_for_idle(chat_id)).await.is_ok()
    }
    fn now(&self) -> u64 {
        (self.clock)()
    }
    fn on_error(&self, message: &str) {
        eprintln!("[aiden] notice delivery: {}", aiden_shared::redaction::redact_diagnostic_text(message));
    }
}

fn delivery(app: &mut App) -> Arc<NoticeDelivery> {
    let slot = Arc::clone(&app.goals.follow_through.notices);
    let mut slot = slot.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(delivery) = slot.as_ref() {
        return Arc::clone(delivery);
    }
    let clock = Arc::clone(&app.env.clock);
    let deps = DesktopNoticeDeps {
        ui: app.services.ui.clone(),
        clock: Arc::new(move || u64::try_from(clock.now_ms()).unwrap_or(0)),
        goal_loop: Arc::downgrade(&app.goals.engine.goal_loop),
    };
    let delivery = Arc::new(NoticeDelivery::new(Arc::new(deps)));
    *slot = Some(Arc::clone(&delivery));
    delivery
}

/// `noticeDelivery.post(post)`: delivers on the background runtime and hands the outcome to
/// `done`. Without a runtime yet the notice is dropped (still owed where its caller keeps it).
pub fn post(app: &mut App, post: AgentNoticePost, done: impl FnOnce(AgentNoticeOutcome) + Send + 'static) {
    let delivery = delivery(app);
    let Some(background) = app.services.background.as_ref() else {
        done(AgentNoticeOutcome::Dropped { reason: "Aiden is still starting.".to_owned(), gone: false });
        return;
    };
    let on_the_way = app.services.child_chats.work.notices.begin(&post.chat_id);
    background.runtime.spawn(async move {
        let outcome = delivery.post(post).await;
        drop(on_the_way);
        done(outcome);
    });
}

/// Answers one delivery step on the UI thread.
pub fn apply(app: &mut App, op: NoticeOp) {
    match op {
        NoticeOp::QueueIntoRun(post, reply) => drop(reply.send(Ok(queue_into_run(app, &post)))),
        NoticeOp::StartTurn(chat_id, post, reply) => drop(reply.send(Ok(start_turn(app, &chat_id, post.as_ref())))),
        NoticeOp::Append(post, reply) => drop(reply.send(Ok(append(app, &post)))),
        NoticeOp::WaitIdle(chat_id, reply) => {
            if app.turns.live.contains_key(&chat_id) {
                app.notice_delivery.idle_waiters.push((chat_id, reply));
            } else {
                reply.send(()).unwrap_or_default();
            }
        }
    }
}

/// Per-poll: wakes the waits whose chat has no live turn any more.
pub fn tick(app: &mut App) -> bool {
    if app.notice_delivery.idle_waiters.is_empty() {
        return false;
    }
    let live = &app.turns.live;
    let (idle, waiting): (Vec<_>, Vec<_>) = std::mem::take(&mut app.notice_delivery.idle_waiters)
        .into_iter()
        .partition(|(chat, _)| !live.contains_key(chat));
    app.notice_delivery.idle_waiters = waiting;
    for (_, reply) in idle {
        reply.send(()).unwrap_or_default();
    }
    false
}

fn chat_exists(app: &App, chat_id: &str) -> bool {
    matches!(app.services.chats.get_meta(chat_id), Ok(Some(_)))
}

/// `queueIntoRun` (`notice-delivery-main.ts`): `agentNoticeRun` picks the chat's own running turn,
/// which takes the notice as a queued follow-up; a scheduled task's run holds the chat (`busy`).
fn queue_into_run(app: &mut App, post: &AgentNoticePost) -> QueueIntoRunResult {
    let Some(live) = app.turns.live.get(&post.chat_id) else { return QueueIntoRunResult::NoRun };
    if live.stopping {
        return QueueIntoRunResult::NoRun;
    }
    let stream_id = live.stream_id.clone();
    if app.services.subagents.turn_audiences().task_holds(&post.chat_id) {
        return QueueIntoRunResult::Busy { holder: stream_id };
    }
    let Some(background) = &app.services.background else { return QueueIntoRunResult::NoRun };
    let Some(stream_id) = stream_id.or_else(|| background.service.stream_id_for_chat(&post.chat_id)) else {
        // Still starting: the run takes no input yet.
        return QueueIntoRunResult::Rejected;
    };
    let request = ChatRunInputAdmissionRequest {
        chat_id: Some(post.chat_id.clone()),
        owner_document_id: Some(owner().id),
        notice: Some(post.notice.clone()),
        ..ChatRunInputAdmissionRequest::new(stream_id.clone(), ChatRunInputMode::Queue, post.text.clone())
    };
    let Ok(result) = background.runtime.block_on(background.service.admit_run_input(request)) else {
        return QueueIntoRunResult::Rejected;
    };
    if result.committed {
        app.reload_chats();
        if app.transcript.chat_id == post.chat_id {
            app.reload_transcript();
        }
    }
    let message_id = result.message_id.clone().unwrap_or_default();
    match (result.admitted, result.committed, result.reason) {
        (true, _, _) => QueueIntoRunResult::Queued { message_id, stream_id: Some(stream_id) },
        (false, true, _) => QueueIntoRunResult::Saved { message_id },
        (false, false, Some(RunInputRejectionReason::RunNotActive)) => QueueIntoRunResult::NoRun,
        (false, false, _) => QueueIntoRunResult::Rejected,
    }
}

/// `followUpChat(chatId)`: the chat a follow-up turn may run in, with its workspace and model.
struct FollowUpChat {
    workspace_id: String,
    provider_id: String,
    model: String,
}

fn follow_up_chat(app: &App, chat_id: &str) -> Result<FollowUpChat, String> {
    let Ok(Some(meta)) = app.services.chats.get_meta(chat_id) else {
        return Err("The chat no longer exists.".to_owned());
    };
    let field = |key: &str| meta.get(key).and_then(Value::as_str).filter(|v| !v.is_empty()).map(str::to_owned);
    if field("botId").is_some() || meta.get("owner").is_some_and(|owner| !owner.is_null()) {
        return Err("This conversation runs its own way.".to_owned());
    }
    let (Some(provider_id), Some(model)) = (field("providerId"), field("model")) else {
        return Err("The chat has no model yet.".to_owned());
    };
    let Some(workspace_id) = field("workspaceId") else { return Err("The chat has no folder.".to_owned()) };
    let workspace = app.workspaces.iter().find(|w| w.id == workspace_id);
    if workspace.is_none_or(|w| w.folder_path.as_deref().is_none_or(str::is_empty))
        || app.workspace_permission_for(&workspace_id) == "none"
    {
        return Err("Folder access is off for this chat.".to_owned());
    }
    Ok(FollowUpChat { workspace_id, provider_id, model })
}

/// `UNATTENDED_FOLLOW_UP_GENERATION` (`notice-delivery.ts`): how every turn notice delivery
/// starts runs. Nobody is watching it, so the client refuses what needs a person or the chat's
/// window, and the chat's own connectors stay withheld (declaring them would start MCP
/// connections in a run nobody started).
pub fn unattended_follow_up_generation() -> aiden_json::Object {
    let mut extra = aiden_json::Object::new();
    extra.insert("usageSource", "chat".into());
    extra.insert("unattended", Value::Bool(true));
    extra.insert("allowMcpTools", Value::Bool(false));
    extra
}

/// `workflowResumeGeneration(workflowId)`: an unattended follow-up whose only extra permission is
/// `subagent({ action: "resume_workflow", workflowId })` for that workflow.
pub fn workflow_resume_generation(workflow_id: &str) -> aiden_json::Object {
    let mut extra = unattended_follow_up_generation();
    extra.insert("workflowResumeGrant", workflow_id.into());
    extra
}

/// `startTurn(chatId, post)`: an unattended turn on the chat's own model; with `post` the notice
/// is saved as its user message first, without it the newest saved message is the notice.
fn start_turn(app: &mut App, chat_id: &str, post: Option<&AgentNoticePost>) -> StartTurnResult {
    start_follow_up_turn(app, chat_id, post, unattended_follow_up_generation())
}

/// `startTurn(chatId, post?, generation)` (`notice-delivery-main.ts`): under its own
/// `followup-` turn and an unattended owner (`createUnattendedOwner(streamId)`), never the
/// window's, the notice (when posted) is saved as the chat's user message while that lease is
/// active, then `llmClient.start(streamId, { messages: [] }, owner, { turnId, ...generation })`
/// runs the saved chat.
pub(crate) fn start_follow_up_turn(
    app: &mut App,
    chat_id: &str,
    post: Option<&AgentNoticePost>,
    generation: aiden_json::Object,
) -> StartTurnResult {
    let target = match follow_up_chat(app, chat_id) {
        Ok(target) => target,
        Err(reason) => return StartTurnResult::Unavailable { reason, message_id: None },
    };
    if app.turns.live.contains_key(chat_id) {
        return StartTurnResult::Busy;
    }
    let Some(background) = app.services.background.as_ref() else {
        return StartTurnResult::Unavailable { reason: "Aiden is still starting.".to_owned(), message_id: None };
    };
    let generation_busy = background.service.is_busy(chat_id);
    let now = u64::try_from(app.env.clock.now_ms()).unwrap_or(0);
    let stream_id =
        aiden_subagents::new_ids::draw_safe_id(|| format!("followup-{}-{}", base36(now), &app.env.ids.uuid()[..8]));
    // `createUnattendedOwner(streamId)`.
    let owner_id = format!("follow-up:{stream_id}");
    let Some(lease) = app.services.admission.try_begin(chat_id, &stream_id, &owner_id, generation_busy) else {
        return StartTurnResult::Busy;
    };
    let mut message_id = None;
    if let Some(post) = post {
        let saved = save_notice(app, chat_id, &target, post, &lease);
        match saved {
            Ok(id) => message_id = Some(id),
            Err(reason) => {
                drop(lease.release());
                drop(lease.settle_async_work(false));
                return StartTurnResult::Unavailable { reason, message_id: None };
            }
        }
    }
    if let Err(error) = lease.settle_async_work(false) {
        drop(lease.release());
        return StartTurnResult::Unavailable { reason: error.to_string(), message_id };
    }
    let selection = app.chat_model_selection_for(chat_id);
    let params = aiden_goals::OwedTurnStartParams {
        chat_id: chat_id.to_owned(),
        workspace_id: Some(target.workspace_id.clone()),
        provider_id: target.provider_id.clone(),
        model: target.model.clone(),
        thinking_level: selection.thinking_level,
        inline_visuals: None,
        messages: Vec::new(),
    };
    match app.start_saved_prompt_turn(chat_id, &stream_id, Some(lease), message_id.as_deref(), &params, generation) {
        Ok(true) => StartTurnResult::Started { stream_id, message_id },
        Ok(false) => StartTurnResult::Unavailable {
            reason: "The follow-up turn stopped before it began.".to_owned(),
            message_id,
        },
        Err(reason) => StartTurnResult::Unavailable { reason, message_id },
    }
}

/// `lease.reserveAppendPayload(...)` + `chatStore.appendMessage(chatId, { role: "user", content,
/// notice }, { providerId, model, expectedWorkspaceId, isCurrent: () => lease.isActive() })`.
fn save_notice(
    app: &mut App,
    chat_id: &str,
    target: &FollowUpChat,
    post: &AgentNoticePost,
    lease: &aiden_chat_orchestration::ChatTurnLease,
) -> Result<String, String> {
    lease.reserve_append_payload((post.text.len() + 1_024) as f64).map_err(|error| error.to_string())?;
    let mut message = aiden_json::Object::new();
    message.insert("role", "user".into());
    message.insert("content", post.text.as_str().into());
    message.insert("notice", post.notice.clone());
    let is_current = || lease.is_active();
    let saved = app
        .services
        .chats
        .append_message(
            chat_id,
            &Value::Object(message),
            aiden_chats::AppendMeta {
                provider_id: Some(target.provider_id.clone()),
                model: Some(target.model.clone()),
                expected_workspace_id: Some(target.workspace_id.clone()),
                is_current: Some(&is_current),
                ..aiden_chats::AppendMeta::default()
            },
        )
        .map_err(|error| error.to_string())?;
    // `transcriptChanged(chatId)`.
    if app.transcript.chat_id == chat_id {
        app.reload_transcript();
    }
    // `appendMessage` answers with the saved chat; the notice is its newest message.
    let message_id = saved
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|messages| messages.last())
        .and_then(|message| message.get("id"))
        .and_then(Value::as_str)
        .map(str::to_owned);
    message_id.or_else(|| newest_user_message_id(app, chat_id)).ok_or_else(|| "The notice was not saved.".to_owned())
}

/// `Date.now().toString(36)`.
fn base36(mut value: u64) -> String {
    const DIGITS: &[u8; 36] = b"0123456789abcdefghijklmnopqrstuvwxyz";
    let mut out = Vec::new();
    loop {
        out.push(DIGITS[(value % 36) as usize]);
        value /= 36;
        if value == 0 {
            break;
        }
    }
    out.reverse();
    String::from_utf8(out).unwrap_or_default()
}

fn newest_user_message_id(app: &App, chat_id: &str) -> Option<String> {
    let chat = app.services.chats.get(chat_id).ok().flatten()?;
    chat.get("messages")?
        .as_array()?
        .iter()
        .rev()
        .find(|m| m.get("role").and_then(Value::as_str) == Some("user"))?
        .get("id")?
        .as_str()
        .map(str::to_owned)
}

/// `append(post)`: the notice joins the transcript without a turn.
fn append(app: &mut App, post: &AgentNoticePost) -> AppendResult {
    if !chat_exists(app, &post.chat_id) {
        return AppendResult::Gone { reason: "This chat no longer exists.".to_owned() };
    }
    if app.turns.live.contains_key(&post.chat_id) {
        return AppendResult::Busy;
    }
    let mut message = aiden_json::Object::new();
    message.insert("role", "user".into());
    message.insert("content", post.text.as_str().into());
    message.insert("notice", post.notice.clone());
    match app.services.chats.append_message(&post.chat_id, &Value::Object(message), aiden_chats::AppendMeta::default())
    {
        Ok(saved) => {
            if app.transcript.chat_id == post.chat_id {
                app.reload_transcript();
            }
            app.reload_chats();
            let message_id = saved.get("id").and_then(Value::as_str).map(str::to_owned);
            AppendResult::Appended {
                message_id: message_id.or_else(|| newest_user_message_id(app, &post.chat_id)).unwrap_or_default(),
            }
        }
        Err(error) if !chat_exists(app, &post.chat_id) => AppendResult::Gone { reason: error.to_string() },
        Err(error) => AppendResult::Failed { reason: error.to_string() },
    }
}
