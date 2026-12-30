//! The desktop's keep-going goal wiring (`main/services/goal/goal-main.ts`): one
//! [`aiden_goals::GoalLoop`] per profile, bound to the chat store, the generation service, the
//! reviewer side call, `/until` checks, analytics and the window. The bar, `/goal`, `/until`
//! and the suggested-goal card reach it through [`aiden_goals::GoalHandlers`] (the in-process
//! `chats:goal:*` channels), and every settled run feeds it (`goalTurnHooks().runSettled`).
//!
//! Threads: the loop and its deps run on the background tokio runtime. Anything that needs the
//! [`App`] (starting a round's generation, running a check process, re-rendering) is a
//! [`GoalEvent`] the UI thread handles; the deps that wait on one carry a oneshot reply, so the
//! UI thread never blocks on the loop's async work (only `set`, whose awaits are thread-safe
//! reads, is driven to completion from the UI thread).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_agent_core::AgentMessage;
use aiden_chat_orchestration::usage::{ResponseCostStatus, ResponseUsage, ResponseUsageStatus};
use aiden_chat_orchestration::{ChatTurnAdmission, ChatTurnLease, GenerationService};
use aiden_chats::{AppendMeta, ChatStore};
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, IdSource};
use aiden_goals::{
    ActiveDocumentGuard, AgentNoticeV1, AppendNoticeOptions, ChatGenerationOwner, ClosedMidRound, GoalAnalyticsEvent,
    GoalChatInfo, GoalCheckInput, GoalCheckResult, GoalCheckRunner, GoalHandlers, GoalLoop, GoalLoopDeps, GoalLoopPort,
    GoalNotification, GoalProposalView, GoalProposals, GoalProposalsDeps, GoalProposalsPort, GoalRecordV1,
    GoalReviewOutcome, GoalReviewerDeps, GoalRoundActivity, GoalRoundLease, GoalRoundMessage, GoalRoundStart,
    GoalRoundStarter, GoalRoundStarterDeps, GoalRunSettled, GoalText, GoalTurnHooks, GoalView, GoalWindowDocument,
    GoalWindowRoundRequest, GoalWindowRoundResult, GoalWindowRoundSettle, GoalWindowRounds, GoalWindowRoundsDeps,
    GoalWindowView, OwedTurnContext, OwedTurnStartOptions, OwedTurnStartParams, ReviewCallRequest, ReviewModelInfo,
    ReviewProviderInfo, ReviewUsageRecord, RoundStillCurrent, SideCallPrefix, StartTurnResult, TimerCancel,
    WindowRoundOwner, WindowRoundPayload, goal_chat_refusal, goal_notification_category, goal_view, review_goal,
    settled_goal_notification,
};
use aiden_json::{JsString, Object, Value};
use aiden_limits::spending_core::SpendingOwner;
use aiden_pi_ai::AssistantMessage;
use aiden_shared::provider_failure::provider_error_log_label;
use async_trait::async_trait;
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

use crate::app::{App, UiEvent, UiSender};
use crate::notifications::{BannerText, message_previews, post_banner};
use crate::turns::generation::ProviderBook;
use crate::turns::limits::Limits;
use crate::turns::{DesktopGenerationStart, Event, LeaseGuard, LiveTurn, block_on_ready};
use aiden_shell_core::route::Route;

/// The window's renderer document (`chatGenerationOwner(event.sender).documentId`).
pub const GOAL_WINDOW_DOCUMENT_ID: &str = crate::app::DOCUMENT_ID;
/// How often a look waiting for a busy chat checks it again (`IDLE_POLL_MS`).
const IDLE_POLL_MS: u64 = 1_000;
fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// What the goal loop's background work hands the UI thread.
pub enum GoalEvent {
    /// `chats:goal-changed`: re-render.
    Changed,
    /// `chats:goal-proposal-changed`.
    ProposalChanged,
    /// `goal:window-round`: the loop offers this window a due round (`token`).
    WindowRound { chat_id: String, token: String },
    /// The round starter's `start`: run the saved round message (or the chat's last prompt) as
    /// a generation under the round's lease.
    StartRound {
        chat_id: String,
        stream_id: String,
        lease: Option<ChatTurnLease>,
        prompt_id: Option<String>,
        params: Box<OwedTurnStartParams>,
        reply: oneshot::Sender<Result<bool, String>>,
    },
    /// The round starter appended its notice: reload the open transcript.
    TranscriptChanged { chat_id: String },
    /// Clicking a desktop notification opens what it is about: a settled goal's chat (`#1080`), or the
    /// chat or Bot whose reply stopped waiting for a usage limit.
    Open(Route),
    /// A window round could not start (`declineGoalWindowRound`) or failed: a toast.
    Error { message: String },
}

impl std::fmt::Debug for GoalEvent {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Changed => "Changed",
            Self::ProposalChanged => "ProposalChanged",
            Self::WindowRound { .. } => "WindowRound",
            Self::StartRound { .. } => "StartRound",
            Self::TranscriptChanged { .. } => "TranscriptChanged",
            Self::Open(_) => "Open",
            Self::Error { .. } => "Error",
        };
        f.debug_tuple("GoalEvent").field(&name).finish()
    }
}

fn send(ui: &UiSender, event: GoalEvent) {
    ui.send(UiEvent::Turns(Event::Goal(event)));
}

/// The parts that exist only once the background runtime starts (`App::start`).
#[derive(Default)]
pub struct GoalLinks {
    handle: Mutex<Option<tokio::runtime::Handle>>,
    engine: Mutex<Option<(GenerationService, ChatTurnAdmission, aiden_chat_orchestration::CommandSender)>>,
    pi: Mutex<Option<crate::turns::generation::PiRuntime>>,
    /// The chats whose turn the window runs (`App::turns.live`), mirrored on every sync: the
    /// window's own turns never register with the generation service.
    live: Mutex<std::collections::HashSet<String>>,
}

impl GoalLinks {
    /// Lets go of what [`GoalEngine::attach`] was given, which holds these links in turn.
    fn detach(&self) {
        drop(lock(&self.engine).take());
        drop(lock(&self.pi).take());
        drop(lock(&self.handle).take());
    }

    /// The background runtime, once it runs.
    pub fn handle(&self) -> Option<tokio::runtime::Handle> {
        lock(&self.handle).clone()
    }

    /// The generation service, once it runs.
    pub fn generations(&self) -> Option<GenerationService> {
        lock(&self.engine).as_ref().map(|(service, _, _)| service.clone())
    }

    /// Runs `future` to its end from the UI thread.
    pub fn block_on<T>(&self, future: impl std::future::Future<Output = T>) -> T {
        match self.handle() {
            Some(handle) => handle.block_on(future),
            None => futures_block_on(future),
        }
    }

    /// TS `isChatBusy`: a registered generation or an admitted append lease.
    pub fn is_chat_busy(&self, chat_id: &str) -> bool {
        lock(&self.engine)
            .as_ref()
            .is_some_and(|(service, admission, _)| service.is_busy(chat_id) || admission.is_admitted(chat_id))
            || lock(&self.live).contains(chat_id)
    }

    /// Mirrors the window's live turns.
    pub fn set_live<'a>(&self, chats: impl Iterator<Item = &'a String>) {
        let next: std::collections::HashSet<String> = chats.cloned().collect();
        let mut live = lock(&self.live);
        if *live != next {
            *live = next;
        }
    }
}

/// What the loop reads of a saved chat.
pub(crate) fn goal_chat_info(meta: &Object) -> GoalChatInfo {
    let text = |key: &str| meta.get(key).and_then(Value::as_str).map(str::to_owned);
    GoalChatInfo {
        bot_id: text("botId"),
        owner: meta.get("owner").filter(|v| !v.is_null()).map(|_| "owner".to_owned()),
        workspace_id: text("workspaceId"),
        provider_id: text("providerId"),
        model: text("model"),
        ephemeral: meta.get("ephemeral").and_then(Value::as_bool),
    }
}

/// Thread-safe things every dep reads.
struct Shared {
    ui: UiSender,
    chats: Arc<ChatStore>,
    stores: Arc<PortableConfigStores>,
    user_data: PathBuf,
    clock: Arc<dyn Clock>,
    ids: Arc<dyn IdSource>,
    boot: String,
    links: Arc<GoalLinks>,
    analytics: Arc<aiden_analytics::service::AnalyticsService>,
    /// Late-bound (the window rounds and the loop refer to each other).
    window_rounds: Mutex<Weak<GoalWindowRounds<WindowRoundPayload>>>,
    goal_loop: Mutex<Weak<GoalLoop>>,
    jobs: Arc<aiden_chat_orchestration::background_jobs::BackgroundJobs>,
    helpers: Arc<crate::subagents_ui::DesktopSubagentRuntime>,
    checks: Arc<GoalCheckRunner>,
    /// `/until` checks from an older release whose chat couldn't be read yet (`savedLegacyChecks`).
    kept_checks: Vec<serde_json::Value>,
    /// The round starter's appended notice, by chat, for its `start` (one lease per chat).
    appended: Mutex<HashMap<String, String>>,
    /// Leases handed out by `begin_chat_turn`, by stream, so `start` can hand the live one over.
    leases: Mutex<HashMap<String, Weak<RoundLease>>>,
    /// Settle notifications shown, newest last.
    notices: Mutex<Vec<GoalNotification>>,
    /// Whether they reach the desktop: test runs only record them.
    post_notices: bool,
    /// Whether this computer is locked. A test run never asks the real one.
    screen_locked: Mutex<fn() -> bool>,
}

impl Shared {
    fn chat(&self, chat_id: &str) -> Option<Object> {
        self.chats.get(chat_id).ok().flatten()
    }

    fn chat_info(&self, chat_id: &str) -> Option<GoalChatInfo> {
        let meta = self.chats.get_meta(chat_id).ok().flatten()?;
        Some(goal_chat_info(&meta))
    }

    fn window_rounds(&self) -> Option<Arc<GoalWindowRounds<WindowRoundPayload>>> {
        lock(&self.window_rounds).upgrade()
    }

    fn goal_loop(&self) -> Option<Arc<GoalLoop>> {
        lock(&self.goal_loop).upgrade()
    }

    fn show_notice(&self, opens: Route, notice: GoalNotification) {
        use aiden_remote_host::pairing_requests::{PairingRequestNotificationContent, PairingRequestNotifierSystem};
        let system = crate::notifications::SystemNotifications::new();
        if self.post_notices && system.is_supported() {
            let content = PairingRequestNotificationContent { title: notice.title.clone(), body: notice.body.clone() };
            let ui = self.ui.clone();
            system.notify(&content, Arc::new(move || send(&ui, GoalEvent::Open(opens.clone())))).ok();
        }
        lock(&self.notices).push(notice);
    }

    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) -> TimerCancel {
        let Some(handle) = self.links.handle() else {
            // No runtime yet (nothing can be due before launch finishes): the timer never fires.
            return Box::new(|| {});
        };
        let task = handle.spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
            run();
        });
        Box::new(move || task.abort())
    }
}

// ---------------------------------------------------------------------------------------------
// The loop's deps (`goalLoop = new GoalLoop({...})`).

struct LoopDeps(Arc<Shared>, Arc<GoalRoundStarter>);

#[async_trait]
impl GoalLoopDeps for LoopDeps {
    fn enabled(&self) -> bool {
        aiden_goals::goal_loop_enabled()
    }

    fn boot(&self) -> &str {
        &self.0.boot
    }

    fn now(&self) -> i64 {
        self.0.clock.now_ms()
    }

    fn new_id(&self) -> String {
        format!("goal-{}", self.0.ids.uuid())
    }

    async fn delay(&self, ms: u64, signal: CancellationToken) -> Result<(), String> {
        tokio::select! {
            () = tokio::time::sleep(std::time::Duration::from_millis(ms)) => Ok(()),
            () = signal.cancelled() => Err("cancelled".to_owned()),
        }
    }

    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) -> TimerCancel {
        self.0.set_timer(run, ms)
    }

    /// `saveFollowThroughGoals`: goals share `follow-through/state.json` with the PR follows.
    fn persist(&self, goals: Vec<GoalRecordV1>) {
        let values: Vec<serde_json::Value> = goals.iter().filter_map(|g| serde_json::to_value(g).ok()).collect();
        crate::github_pr::update_follow_through_state(&self.0.user_data, |doc| {
            doc.insert("checks".into(), serde_json::Value::Array(self.0.kept_checks.clone()));
            doc.insert("goals".into(), serde_json::Value::Array(values));
        });
    }

    fn on_change(&self, _chat_id: &str, _goal: Option<GoalView>) {
        send(&self.0.ui, GoalEvent::Changed);
    }

    /// `goalLoop.settled`: posted by the loop, so a goal that settles while no window is open
    /// (Aiden Remote keeping the app alive) still says so.
    fn settled(&self, goal: &GoalRecordV1) {
        let view = goal_view(goal);
        let Some(notice) = settled_goal_notification(&view) else { return };
        let text = BannerText {
            title: &notice.title,
            fallback: "Goal update",
            body: &notice.body,
            category: goal_notification_category(view.status),
        };
        let in_front = || self.0.window_rounds().is_some_and(|rounds| rounds.shows_focused(&goal.chat_id));
        let shown = post_banner(text, &in_front, &|| message_previews(&self.0.stores), |banner| {
            let notice = GoalNotification { title: banner.title, body: banner.body };
            self.0.show_notice(Route::Chat { chat_id: goal.chat_id.clone() }, notice);
            Ok(())
        });
        drop(shown);
    }

    async fn eligibility(&self, chat_id: &str) -> Option<String> {
        goal_chat_refusal(self.0.chat_info(chat_id).as_ref()).map(str::to_owned)
    }

    fn is_chat_busy(&self, chat_id: &str) -> bool {
        self.0.links.is_chat_busy(chat_id)
    }

    fn helper_running(&self, chat_id: &str) -> bool {
        self.0.helpers.chat_has_live_helpers(chat_id)
    }

    fn jobs_running(&self, chat_id: &str) -> bool {
        self.0.jobs.running_count(Some(chat_id)) > 0
    }

    async fn round_activity(&self, chat_id: &str) -> Result<GoalRoundActivity, String> {
        Ok(round_activity(self.0.chat(chat_id).as_ref()))
    }

    async fn fallback_context(&self, chat_id: &str) -> Result<Option<OwedTurnContext>, String> {
        let Some(chat) = self.0.chat(chat_id) else { return Ok(None) };
        let text = |key: &str| chat.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let (Some(provider_id), Some(model)) = (text("providerId"), text("model")) else { return Ok(None) };
        Ok(Some(OwedTurnContext {
            workspace_id: text("workspaceId"),
            provider_id,
            model,
            ..OwedTurnContext::default()
        }))
    }

    async fn review(
        &self,
        goal: GoalRecordV1,
        allow_wait: bool,
        signal: CancellationToken,
    ) -> Result<GoalReviewOutcome, String> {
        let unusable = GoalReviewOutcome::Unusable {
            why: aiden_goals::GoalReviewUnusableWhy::Failed,
            via: aiden_goals::GoalReviewPath::Isolated,
        };
        // With its PDFs: the reviewer reads their text.
        let Ok(Some(chat)) = self.0.chats.get_with_all_files(&goal.chat_id) else { return Ok(unusable) };
        let text = |key: &str| chat.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()).map(str::to_owned);
        let (Some(provider_id), Some(model_id)) = (text("providerId"), text("model")) else { return Ok(unusable) };
        let Some(pi) = lock(&self.0.links.pi).clone() else { return Ok(unusable) };
        let runtime = pi.title_runtime(&provider_id, &model_id)?;
        let limits = pi.usage_limit_bridge().map(|bridge| (bridge.limits.clone(), pi.provider_book()));
        let messages = chat.get("messages").and_then(Value::as_array).cloned().unwrap_or_default();
        let deps: Arc<dyn GoalReviewerDeps> =
            Arc::new(ReviewDeps::new(runtime, messages, &goal.chat_id, limits, Arc::clone(&self.0)));
        Ok(review_goal(&deps, GoalText::from(&goal), allow_wait, signal).await)
    }

    fn supports_check(&self) -> bool {
        true
    }

    async fn run_check(&self, goal: GoalRecordV1, signal: CancellationToken) -> Result<GoalCheckResult, String> {
        let Some(check) = goal.check.clone() else {
            return Ok(GoalCheckResult::Stopped { summary: "This goal has no check.".to_owned() });
        };
        let workspace_id = self
            .0
            .chats
            .get_meta(&goal.chat_id)
            .ok()
            .flatten()
            .and_then(|meta| meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned));
        let Some(workspace_id) = workspace_id else {
            return Ok(GoalCheckResult::Stopped {
                summary: "This chat has no folder, so the check can't run.".to_owned(),
            });
        };
        let input = GoalCheckInput { chat_id: goal.chat_id.clone(), workspace_id, command: check.command };
        Ok(self.0.checks.run(input, signal).await)
    }

    /// `prepareGoalCheck`: the chat's folder must be reachable and its worktree intact.
    async fn prepare_check(&self, chat_id: &str) -> Result<(), String> {
        check_folder(&self.0.chats, &self.0.stores, chat_id).map(drop)
    }

    async fn start_round(
        &self,
        chat_id: &str,
        context: OwedTurnContext,
        round: GoalRoundMessage,
        is_current: RoundStillCurrent,
    ) -> Result<GoalRoundStart, String> {
        Ok(match self.1.start_goal_round(chat_id, &context, Some(&round), is_current).await {
            StartTurnResult::Started { .. } => GoalRoundStart::Started,
            StartTurnResult::Busy => GoalRoundStart::Busy,
            StartTurnResult::Unavailable { .. } => GoalRoundStart::Unavailable,
        })
    }

    async fn start_notice_round(
        &self,
        chat_id: &str,
        context: OwedTurnContext,
        notice: Option<GoalRoundMessage>,
        is_current: RoundStillCurrent,
    ) -> Result<StartTurnResult, String> {
        Ok(self.1.start_goal_round(chat_id, &context, notice.as_ref(), is_current).await)
    }

    async fn wait_for_idle(&self, chat_id: &str, signal: CancellationToken) -> Result<(), String> {
        while !signal.is_cancelled() && self.0.links.is_chat_busy(chat_id) {
            tokio::select! {
                () = tokio::time::sleep(std::time::Duration::from_millis(IDLE_POLL_MS)) => {}
                () = signal.cancelled() => {}
            }
        }
        Ok(())
    }

    fn report(&self, event: GoalAnalyticsEvent) {
        let mut props = Object::new();
        match event {
            GoalAnalyticsEvent::GoalStarted { source } => {
                props.insert("source", source.as_str().into());
                self.0.analytics.track_raw("goal_started", Some(&props));
            }
            GoalAnalyticsEvent::GoalSettled { outcome, rounds } => {
                props.insert("outcome", outcome.into());
                props.insert("rounds", rounds.into());
                self.0.analytics.track_raw("goal_settled", Some(&props));
            }
        }
    }

    fn log(&self, message: &str, error: Option<&str>) {
        let error = error.map(|error| format!(" ({})", provider_error_log_label(error)));
        eprintln!("aiden goal: {message}{}", error.unwrap_or_default());
    }
}

/// `roundActivity(chat)`: what the round that just settled did, everything after the chat's
/// last user message.
pub fn round_activity(chat: Option<&Object>) -> GoalRoundActivity {
    let messages = chat.and_then(|c| c.get("messages")).and_then(Value::as_array).cloned().unwrap_or_default();
    let mut start = messages.len();
    while start > 0 && messages[start - 1].get("role").and_then(Value::as_str) != Some("user") {
        start -= 1;
    }
    let mut activity = GoalRoundActivity::default();
    for message in &messages[start..] {
        if message.get("role").and_then(Value::as_str) != Some("assistant") {
            continue;
        }
        let content = message.get("content").and_then(Value::as_str).unwrap_or_default();
        activity.new_text_chars += content.trim().encode_utf16().count();
        let steps = message.get("timeline").and_then(|t| t.get("steps")).and_then(Value::as_array);
        activity.tool_calls += steps
            .map_or(0, |steps| steps.iter().filter(|s| s.get("kind").and_then(Value::as_str) == Some("tool")).count());
    }
    activity
}

/// The `/until` admission (`goalChecks.run` + `prepareGoalCheck`): the chat's workspace folder,
/// or why the check can't run there.
fn check_folder(chats: &ChatStore, stores: &PortableConfigStores, chat_id: &str) -> Result<(String, PathBuf), String> {
    const OFF: &str = "Folder access is off for this chat, so the check can't run.";
    let chat = chats.get_meta(chat_id).ok().flatten().ok_or_else(|| "This chat no longer exists.".to_owned())?;
    let workspace_id = chat.get("workspaceId").and_then(Value::as_str).ok_or_else(|| OFF.to_owned())?.to_owned();
    let workspace = stores.get_workspace(&workspace_id).ok().flatten().ok_or_else(|| OFF.to_owned())?;
    if workspace.get("permission").and_then(Value::as_str) == Some("none") {
        return Err(OFF.to_owned());
    }
    let folder = workspace
        .get("folderPath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| OFF.to_owned())?
        .to_owned();
    crate::turns::goals::assert_managed_worktree_valid(&workspace)?;
    Ok((workspace_id, PathBuf::from(folder)))
}

// ---------------------------------------------------------------------------------------------
// The reviewer (`reviewGoal` with the chat's runtime).

struct ReviewDeps {
    runtime: aiden_chat_orchestration::title::TitleModelRuntime,
    model: ReviewModelInfo,
    provider: ReviewProviderInfo,
    messages: Vec<Value>,
    shared: Arc<Shared>,
    /// The chat's spending and Usage, where the review is counted.
    limits: Option<(Limits, ProviderBook)>,
    owner: SpendingOwner,
}

impl ReviewDeps {
    fn new(
        runtime: aiden_chat_orchestration::title::TitleModelRuntime,
        messages: Vec<Value>,
        chat_id: &str,
        limits: Option<(Limits, ProviderBook)>,
        shared: Arc<Shared>,
    ) -> Self {
        let m = &runtime.model;
        let model = ReviewModelInfo {
            api: m.api.clone(),
            provider: m.provider.clone(),
            id: m.id.clone(),
            name: m.name.clone(),
            base_url: Some(m.base_url.clone()).filter(|s| !s.is_empty()),
            max_tokens: m.max_tokens.max(0.0) as u32,
            context_window: m.context_window.max(0.0) as u32,
            supports_images: m.input.iter().any(|i| i == "image"),
        };
        let provider = ReviewProviderInfo {
            id: runtime.provider_id.clone(),
            label: runtime.provider_label.clone(),
            local: runtime.local,
        };
        Self { runtime, model, provider, messages, shared, limits, owner: SpendingOwner::chat(chat_id) }
    }
}

/// `chat.messages.map(chatMessageToPiMessage)`.
fn review_messages(
    messages: &[Value],
    model: &aiden_generation_core::messages::PiModelRef,
    supports_images: bool,
) -> Vec<AgentMessage> {
    use aiden_generation_core::messages::{StandardGrabbedElements, chat_message_to_pi_message};
    messages
        .iter()
        .filter_map(|raw| {
            let message = aiden_json::from_value_ref::<aiden_protocol::ChatMessage>(raw).ok()?;
            let pi =
                chat_message_to_pi_message(&message, model, supports_images, false, None, &StandardGrabbedElements);
            serde_json::from_str::<AgentMessage>(&aiden_json::to_string(&pi)).ok()
        })
        .collect()
}

#[async_trait]
impl GoalReviewerDeps for ReviewDeps {
    fn model(&self) -> &ReviewModelInfo {
        &self.model
    }

    fn provider(&self) -> &ReviewProviderInfo {
        &self.provider
    }

    fn api_key(&self) -> Option<String> {
        self.runtime.api_key.clone()
    }

    /// No side-call prefix is recorded by this build's turns, so the review always takes the
    /// isolated path (TS falls back to it whenever the prefix is missing).
    async fn prefix(&self) -> Result<Option<SideCallPrefix>, String> {
        Ok(None)
    }

    /// `chat.messages.map(chatMessageToPiMessage)`. The reviewer gets a PDF as its text, which can
    /// take a while to read.
    async fn messages(&self) -> Result<Vec<AgentMessage>, String> {
        let model = aiden_generation_core::messages::PiModelRef {
            id: self.model.id.clone(),
            api: self.model.api.clone(),
            provider: self.model.provider.clone(),
        };
        let (messages, supports_images) = (self.messages.clone(), self.model.supports_images);
        tokio::task::spawn_blocking(move || review_messages(&messages, &model, supports_images))
            .await
            .map_err(|error| error.to_string())
    }

    async fn spending_refusal(&self) -> Option<String> {
        let (limits, _) = self.limits.as_ref()?;
        limits.spending.refusal(&self.owner, None).unwrap_or_else(|error| Some(error.message))
    }

    fn count_spend(&self, message: &AssistantMessage) {
        let Some((limits, _)) = &self.limits else { return };
        let counted = limits.spending.record_answer(&self.owner, &self.provider.id, message.usage.cost.total);
        if let Err(error) = counted {
            eprintln!("aiden-desktop: a goal review's cost was not counted: {}", error.message);
        }
    }

    async fn record_usage(&self, record: ReviewUsageRecord) -> Result<(), String> {
        let Some((limits, providers)) = &self.limits else { return Ok(()) };
        let now = self.shared.clock.now_ms() as f64;
        let usage = match &record.answer {
            Some(answer) => {
                ResponseUsage::from_assistant(answer, &self.runtime.model, record.local, &record.source, now)
            }
            None => ResponseUsage {
                timestamp: now,
                source: record.source,
                provider_id: record.provider_id,
                model_label: if record.model_label.is_empty() { record.model_id.clone() } else { record.model_label },
                model_id: record.model_id,
                local: record.local,
                status: if record.status == "cancelled" {
                    ResponseUsageStatus::Cancelled
                } else {
                    ResponseUsageStatus::Failed
                },
                tokens: None,
                cost_status: if record.local {
                    ResponseCostStatus::NotApplicable
                } else {
                    ResponseCostStatus::Unavailable
                },
                cost_usd: None,
            },
        };
        limits.usage_recorder(providers.clone()).record(&usage);
        Ok(())
    }

    async fn stream_call(
        &self,
        request: ReviewCallRequest,
        signal: CancellationToken,
    ) -> Result<AssistantMessage, String> {
        use aiden_pi_ai::{CacheRetention, Context, SimpleStreamOptions};
        let context = Context { system_prompt: Some(request.system_prompt), messages: request.messages, tools: None };
        let options = SimpleStreamOptions {
            api_key: request.options.api_key.clone(),
            temperature: None,
            sampling_params: None,
            max_tokens: request.options.max_tokens.map(f64::from),
            cache_retention: Some(match request.options.cache_retention.as_deref() {
                Some("short") => CacheRetention::Short,
                _ => CacheRetention::None,
            }),
            session_id: None,
            headers: self.runtime.headers.clone(),
            metadata: None,
            tool_choice: None,
            reasoning: request.options.reasoning.clone(),
            thinking_budgets: None,
            user_agent: None,
        };
        let streams = Arc::clone(&self.runtime.streams);
        let model = self.runtime.model.clone();
        let mut stream = streams.stream_simple(&model, &context, &options)?;
        let abort = stream.abort_handle();
        let abort_bg = abort.clone();
        let signal_bg = signal.clone();
        let wait = tokio::task::spawn_blocking(move || {
            let poll = std::time::Duration::from_millis(25);
            loop {
                if signal_bg.is_cancelled() {
                    abort_bg.abort();
                }
                match stream.next_event_timeout(poll) {
                    Ok(Some(aiden_pi_ai::AssistantMessageEvent::Done { message, .. })) => return Some(message),
                    Ok(Some(aiden_pi_ai::AssistantMessageEvent::Error { error, .. })) => return Some(error),
                    Ok(Some(_)) => {}
                    Ok(None) => return None,
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => return None,
                }
            }
        });
        tokio::select! {
            joined = wait => joined.map_err(|e| e.to_string())?.ok_or_else(|| "The review ended without a reply.".to_owned()),
            () = signal.cancelled() => {
                abort.abort();
                Err("cancelled".to_owned())
            }
        }
    }

    fn now(&self) -> i64 {
        self.shared.clock.now_ms()
    }
}

// ---------------------------------------------------------------------------------------------
// The round starter's deps (`createGoalRoundStarter({...})`).

struct StarterDeps(Arc<Shared>);

/// The round's chat lease (`beginChatTurn`), handed to the generation by `start`.
struct RoundLease(Mutex<Option<ChatTurnLease>>);

impl GoalRoundLease for RoundLease {
    fn is_active(&self) -> bool {
        lock(&self.0).as_ref().is_some_and(ChatTurnLease::is_active)
    }
    fn reserve_append_payload(&self, bytes: usize) {
        if let Some(lease) = lock(&self.0).as_ref() {
            drop(lease.reserve_append_payload(bytes as f64));
        }
    }
    fn settle_async_work(&self) {
        if let Some(lease) = lock(&self.0).as_ref() {
            drop(lease.settle_async_work(false));
        }
    }
    fn release(&self) {
        if let Some(lease) = lock(&self.0).take() {
            drop(lease.release());
            drop(lease.settle_async_work(false));
        }
    }
}

#[async_trait]
impl GoalRoundStarterDeps for StarterDeps {
    async fn offer(&self, chat_id: &str, payload: WindowRoundPayload) -> GoalWindowRoundResult {
        match self.0.window_rounds() {
            Some(rounds) => rounds.offer(chat_id, payload).await,
            None => GoalWindowRoundResult::NoWindow,
        }
    }

    fn new_stream_id(&self) -> String {
        format!("goal-{}", self.0.ids.uuid())
    }

    fn attended_turn_owner(&self, chat_id: &str, stream_id: &str) -> ChatGenerationOwner {
        ChatGenerationOwner { document_id: format!("goal:{stream_id}"), label: format!("goal round for {chat_id}") }
    }

    fn begin_chat_turn(&self, chat_id: &str, stream_id: &str, owner_id: &str) -> Option<Arc<dyn GoalRoundLease>> {
        let guard = lock(&self.0.links.engine);
        let (service, admission, _) = guard.as_ref()?;
        let lease = admission.try_begin(chat_id, stream_id, owner_id, service.is_busy(chat_id))?;
        let lease = Arc::new(RoundLease(Mutex::new(Some(lease))));
        lock(&self.0.leases).insert(stream_id.to_owned(), Arc::downgrade(&lease));
        Some(lease)
    }

    async fn append_message(
        &self,
        chat_id: &str,
        text: &str,
        notice: &AgentNoticeV1,
        options: AppendNoticeOptions,
    ) -> Result<Option<String>, String> {
        let id = self.0.ids.uuid();
        let notice_value = aiden_json::to_value(notice).map_err(|e| e.to_string())?;
        let message = aiden_json::json!({
            "id": id.as_str(),
            "role": "user",
            "content": text,
            "notice": notice_value,
            "createdAt": self.0.clock.now_ms() as f64,
        });
        if let Some(expected) = options.expected_workspace_id.as_deref() {
            let current = self.0.chats.get_meta(chat_id).ok().flatten();
            let workspace = current.as_ref().and_then(|m| m.get("workspaceId")).and_then(Value::as_str);
            if workspace != Some(expected) {
                return Err("The chat moved to another workspace before the round began.".to_owned());
            }
        }
        let is_current = || (options.is_current)();
        self.0
            .chats
            .append_message(
                chat_id,
                &message,
                AppendMeta {
                    provider_id: Some(options.provider_id.clone()),
                    model: Some(options.model.clone()),
                    is_current: Some(&is_current),
                    ..AppendMeta::default()
                },
            )
            .map_err(|e| e.to_string())?;
        lock(&self.0.appended).insert(chat_id.to_owned(), id.clone());
        Ok(Some(id))
    }

    async fn start(
        &self,
        stream_id: &str,
        params: OwedTurnStartParams,
        _owner: ChatGenerationOwner,
        _options: OwedTurnStartOptions,
    ) -> Result<bool, String> {
        let lease =
            lock(&self.0.leases).remove(stream_id).and_then(|weak| weak.upgrade()).and_then(|l| lock(&l.0).take());
        let prompt_id = lock(&self.0.appended).remove(&params.chat_id);
        let (reply, rx) = oneshot::channel();
        send(
            &self.0.ui,
            GoalEvent::StartRound {
                chat_id: params.chat_id.clone(),
                stream_id: stream_id.to_owned(),
                lease,
                prompt_id,
                params: Box::new(params),
                reply,
            },
        );
        rx.await.unwrap_or(Ok(false))
    }

    fn transcript_changed(&self, chat_id: &str) {
        send(&self.0.ui, GoalEvent::TranscriptChanged { chat_id: chat_id.to_owned() });
    }

    fn log(&self, message: &str, error: &str) {
        eprintln!("aiden goal: {message} ({})", provider_error_log_label(error));
    }
}

// ---------------------------------------------------------------------------------------------
// Window rounds (`goalWindowRounds`).

struct WindowDeps(Arc<Shared>);

impl GoalWindowRoundsDeps<WindowRoundPayload> for WindowDeps {
    fn new_token(&self) -> String {
        self.0.ids.uuid()
    }

    /// `powerMonitor.getSystemIdleState(1) === "locked"`: nobody sees a locked computer's window.
    fn screen_locked(&self) -> bool {
        let read = *lock(&self.0.screen_locked);
        read()
    }

    fn set_timer(&self, run: Box<dyn FnOnce() + Send>, ms: u64) -> TimerCancel {
        self.0.set_timer(run, ms)
    }

    /// Pause first, so the stop below reads as the window closing, not the person's Stop.
    fn closed_mid_round(&self, round: ClosedMidRound<WindowRoundPayload>) {
        if let Some(goal_loop) = self.0.goal_loop() {
            goal_loop.window_closed(&round.chat_id);
        }
        if let Some((_, _, commands)) = lock(&self.0.links.engine).as_ref() {
            commands.send(aiden_generation_core::contracts::AgentCommand::Cancel {
                stream_id: round.stream_id,
                owner: crate::app::owner(),
                origin: aiden_generation_core::contracts::CancelOrigin::UserStop,
            });
        }
    }
}

/// The app window as a goal window document.
struct WindowDocument(UiSender);

impl GoalWindowDocument for WindowDocument {
    fn document_id(&self) -> &str {
        GOAL_WINDOW_DOCUMENT_ID
    }

    fn send(&self, request: GoalWindowRoundRequest) -> Result<(), String> {
        if self.0.try_send(UiEvent::Turns(Event::Goal(GoalEvent::WindowRound {
            chat_id: request.chat_id,
            token: request.token,
        }))) {
            Ok(())
        } else {
            Err("The window is gone.".to_owned())
        }
    }
}

// ---------------------------------------------------------------------------------------------
// Proposals and handlers.

struct ProposalDeps(Arc<Shared>);

#[async_trait]
impl GoalProposalsDeps for ProposalDeps {
    fn now(&self) -> i64 {
        self.0.clock.now_ms()
    }

    fn on_change(&self, _chat_id: &str, _proposal: Option<GoalProposalView>) {
        send(&self.0.ui, GoalEvent::ProposalChanged);
    }

    async fn refusal(&self, chat_id: &str) -> Option<String> {
        if let Some(refusal) = goal_chat_refusal(self.0.chat_info(chat_id).as_ref()) {
            return Some(refusal.to_owned());
        }
        let active = self
            .0
            .goal_loop()
            .and_then(|l| l.get(chat_id))
            .is_some_and(|g| g.status == aiden_goals::GoalStatus::Active);
        active.then(|| "This chat already has a goal at work.".to_owned())
    }
}

/// The window is the app's one document and is always active.
struct WindowGuard;

impl ActiveDocumentGuard for WindowGuard {
    fn assert_active(&self, _sender: &str) -> Result<(), String> {
        Ok(())
    }
}

/// The window-rounds IPC port (`chats:goal:view` / `startWindowRound` / `declineWindowRound`).
struct WindowPort(Arc<GoalWindowRounds<WindowRoundPayload>>, Arc<GoalRoundStarter>, Weak<GoalLoop>, UiSender);

#[async_trait]
impl aiden_goals::GoalWindowRoundsPort for WindowPort {
    fn report(&self, _sender: &str, view: GoalWindowView) -> Result<(), String> {
        self.0.report(Arc::new(WindowDocument(self.3.clone())), view);
        Ok(())
    }

    /// `startGoalWindowRound(owner, token, streamId)`.
    async fn start(&self, sender: &str, token: &str, stream_id: &str) -> Result<StartTurnResult, String> {
        let claim = self
            .0
            .claim(token, sender)
            .ok_or_else(|| "This keep-going round is no longer waiting for this window.".to_owned())?;
        let owner = WindowRoundOwner {
            owner: ChatGenerationOwner { document_id: sender.to_owned(), label: "window".to_owned() },
            stream_id: stream_id.to_owned(),
        };
        let payload = claim.payload.clone();
        let result = self
            .1
            .start_attended_round(
                &claim.chat_id,
                &payload.context,
                payload.round.as_ref(),
                Some(owner),
                Some(Arc::clone(&payload.is_current)),
            )
            .await;
        payload.set_outcome(result.clone());
        claim.settle(match &result {
            StartTurnResult::Started { stream_id, .. } => {
                GoalWindowRoundSettle::Started { stream_id: stream_id.clone() }
            }
            StartTurnResult::Busy => GoalWindowRoundSettle::Busy,
            StartTurnResult::Unavailable { .. } => GoalWindowRoundSettle::Unavailable,
        });
        if matches!(result, StartTurnResult::Started { .. })
            && let Some(goal_loop) = self.2.upgrade()
        {
            goal_loop.window_round_started(&claim.chat_id);
        }
        Ok(result)
    }

    fn decline(&self, sender: &str, token: &str) -> Result<(), String> {
        self.0.decline(token, sender);
        Ok(())
    }
}

/// The desktop's goal subsystem (`goal-main.ts`).
pub struct GoalEngine {
    pub goal_loop: Arc<GoalLoop>,
    pub proposals: Arc<GoalProposals>,
    pub window_rounds: Arc<GoalWindowRounds<WindowRoundPayload>>,
    pub handlers: Arc<GoalHandlers>,
    pub links: Arc<GoalLinks>,
    pub checks: Arc<GoalCheckRunner>,
    shared: Arc<Shared>,
    /// The last view the window reported (`chats:goal:view`).
    reported_view: Mutex<Option<GoalWindowView>>,
}

/// Live engines (several app instances share one test process).
static ENGINES: std::sync::LazyLock<Mutex<Vec<Weak<GoalLoop>>>> = std::sync::LazyLock::new(Mutex::default);
/// Each profile's proposals, by the chat store that profile's tools hold: a chat id alone can
/// name a chat in more than one profile (several windows in one test process).
#[allow(clippy::type_complexity, reason = "a registry of weak pairs")]
static PROPOSALS: std::sync::LazyLock<Mutex<Vec<(Weak<ChatStore>, Weak<GoalProposals>)>>> =
    std::sync::LazyLock::new(Mutex::default);

impl GoalEngine {
    /// Builds the loop and restores the saved goals (an active one from an earlier run comes back
    /// paused: each process has its own boot id).
    #[allow(clippy::too_many_arguments, reason = "called once, with the app's own seams and what it saved")]
    pub fn new(
        services: &crate::app::Services,
        user_data: PathBuf,
        clock: Arc<dyn Clock>,
        ids: Arc<dyn IdSource>,
        boot: String,
        env: &aiden_core::EnvSnapshot,
        saved: &[GoalRecordV1],
        kept_checks: Vec<serde_json::Value>,
        post_notices: bool,
    ) -> Self {
        let links = Arc::new(GoalLinks::default());
        let checks = Arc::new(GoalCheckRunner::new(Arc::new(crate::follow_through::DesktopCheckDeps {
            folder: {
                let (chats, stores) = (Arc::clone(&services.chats), Arc::clone(&services.stores));
                Arc::new(move |chat_id| check_folder(&chats, &stores, chat_id))
            },
            jobs: Arc::clone(&services.background_jobs),
            env: env.clone(),
            clock: Arc::clone(&clock),
            changed: {
                let ui = services.ui.clone();
                Arc::new(move || ui.send(UiEvent::Turns(Event::GoalChecksChanged)))
            },
        })));
        let shared = Arc::new(Shared {
            ui: services.ui.clone(),
            chats: Arc::clone(&services.chats),
            stores: Arc::clone(&services.stores),
            user_data,
            clock,
            ids,
            boot,
            links: Arc::clone(&links),
            analytics: Arc::clone(&services.analytics),
            window_rounds: Mutex::new(Weak::new()),
            goal_loop: Mutex::new(Weak::new()),
            jobs: Arc::clone(&services.background_jobs),
            helpers: Arc::clone(&services.subagents),
            checks: Arc::clone(&checks),
            kept_checks,
            appended: Mutex::default(),
            leases: Mutex::default(),
            notices: Mutex::default(),
            post_notices,
            screen_locked: Mutex::new(if post_notices { crate::online_signal::is_screen_locked } else { || false }),
        });
        let starter = Arc::new(GoalRoundStarter::new(Arc::new(StarterDeps(Arc::clone(&shared)))));
        let goal_loop = GoalLoop::new(Arc::new(LoopDeps(Arc::clone(&shared), Arc::clone(&starter))));
        let window_rounds = GoalWindowRounds::new(Arc::new(WindowDeps(Arc::clone(&shared))));
        *lock(&shared.window_rounds) = Arc::downgrade(&window_rounds);
        *lock(&shared.goal_loop) = Arc::downgrade(&goal_loop);
        let proposals = Arc::new(GoalProposals::new(Arc::new(ProposalDeps(Arc::clone(&shared)))));
        let handlers = Arc::new(GoalHandlers::new(
            Arc::new(Arc::clone(&goal_loop)) as Arc<dyn GoalLoopPort>,
            Arc::new(WindowGuard),
            Some(Arc::clone(&proposals) as Arc<dyn GoalProposalsPort>),
            Some(Arc::new(WindowPort(
                Arc::clone(&window_rounds),
                Arc::clone(&starter),
                Arc::downgrade(&goal_loop),
                services.ui.clone(),
            ))),
        ));
        goal_loop.restore(saved);
        {
            let mut engines = lock(&ENGINES);
            engines.retain(|w| w.strong_count() > 0);
            engines.push(Arc::downgrade(&goal_loop));
            let mut proposals_list = lock(&PROPOSALS);
            proposals_list.retain(|(_, w)| w.strong_count() > 0);
            proposals_list.push((Arc::downgrade(&services.chats), Arc::downgrade(&proposals)));
        }
        aiden_goals::install_goal_turn_hooks(Arc::new(DesktopGoalTurnHooks));
        Self { goal_loop, proposals, window_rounds, handlers, links, checks, shared, reported_view: Mutex::new(None) }
    }

    /// `App::start`: the runtime, the generation service and the model runtime exist now.
    pub fn attach(
        &self,
        handle: tokio::runtime::Handle,
        service: GenerationService,
        admission: ChatTurnAdmission,
        commands: aiden_chat_orchestration::CommandSender,
        pi: crate::turns::generation::PiRuntime,
    ) {
        *lock(&self.links.handle) = Some(handle);
        *lock(&self.links.engine) = Some((service, admission, commands));
        *lock(&self.links.pi) = Some(pi);
    }

    /// Answers for the computer's lock in place of the window server.
    pub fn set_screen_locked_for_tests(&self, locked: fn() -> bool) {
        *lock(&self.shared.screen_locked) = locked;
    }

    /// Lets go of what [`Self::attach`] was given (`crate::quit`).
    pub fn detach(&self) {
        self.links.detach();
    }

    /// Runs one `chats:goal:*` channel to completion. Only channels whose awaits are
    /// thread-safe reads may be driven from the UI thread (`get`, `set`, `pause`, `clear`,
    /// `proposal`, `dismissProposal`, `view`); `resume` may start a round and goes through
    /// [`GoalEngine::spawn_invoke`].
    pub fn invoke(&self, channel: &str, arg: serde_json::Value) -> Result<serde_json::Value, String> {
        let handlers = Arc::clone(&self.handlers);
        let channel = channel.to_owned();
        let future = async move { handlers.invoke(&channel, GOAL_WINDOW_DOCUMENT_ID, &arg).await };
        self.links.block_on(future)
    }

    /// Runs one channel on the runtime; a refusal becomes a toast.
    pub fn spawn_invoke(&self, channel: &str, arg: serde_json::Value) {
        let Some(handle) = self.links.handle() else {
            send(
                &self.shared.ui,
                GoalEvent::Error { message: "Aiden is still starting. Try again in a moment.".to_owned() },
            );
            return;
        };
        let handlers = Arc::clone(&self.handlers);
        let channel = channel.to_owned();
        let ui = self.shared.ui.clone();
        handle.spawn(async move {
            if let Err(message) = handlers.invoke(&channel, GOAL_WINDOW_DOCUMENT_ID, &arg).await {
                send(&ui, GoalEvent::Error { message });
            }
        });
    }

    /// `goalTurnHooks().runSettled(...)` after any run of a chat settles.
    pub fn run_settled(&self, event: GoalRunSettled) {
        self.window_rounds.settled(&event.stream_id);
        let Some(handle) = self.links.handle() else { return };
        let _entered = handle.enter();
        self.goal_loop.run_settled(event);
    }

    /// `chats:goal:view`: the window reports which chat it shows (only on a change).
    /// `useReportGoalView`: a chat reports itself (focused); a new-chat view reports no chat;
    /// leaving a chat for Settings or another page that is not a conversation keeps the chat
    /// but unfocused, so its round keeps running and no new round is offered.
    pub fn report_view(&self, route: &Route, window_focused: bool) {
        let view = {
            let mut reported = lock(&self.reported_view);
            let view = match route {
                Route::Chat { chat_id } => GoalWindowView { chat_id: Some(chat_id.clone()), focused: window_focused },
                Route::Home => GoalWindowView { chat_id: None, focused: window_focused },
                _ => GoalWindowView { chat_id: reported.as_ref().and_then(|v| v.chat_id.clone()), focused: false },
            };
            if reported.as_ref() == Some(&view) {
                return;
            }
            *reported = Some(view.clone());
            view
        };
        let mut arg = serde_json::Map::new();
        arg.insert("focused".into(), serde_json::Value::Bool(view.focused));
        arg.insert("chatId".into(), view.chat_id.map_or(serde_json::Value::Null, serde_json::Value::String));
        drop(self.invoke(aiden_goals::GOAL_VIEW_CHANNEL, serde_json::Value::Object(arg)));
    }

    /// Shows a system notification; a click on it goes to `opens`.
    pub fn show_notice(&self, opens: Route, notice: GoalNotification) {
        self.shared.show_notice(opens, notice);
    }

    /// The notifications shown, newest last.
    #[must_use]
    pub fn notifications(&self) -> Vec<GoalNotification> {
        lock(&self.shared.notices).clone()
    }

    pub fn shutdown(&self) {
        self.goal_loop.shutdown();
    }
}

/// Drives a future with no runtime (only before launch, where no channel awaits anything).
fn futures_block_on<F: std::future::Future>(future: F) -> F::Output {
    let mut context = std::task::Context::from_waker(std::task::Waker::noop());
    let mut future = std::pin::pin!(future);
    loop {
        if let std::task::Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return output;
        }
        std::thread::yield_now();
    }
}

/// `installGoalTurnHooks({...})`: the shared turn path's view of every profile's loop.
struct DesktopGoalTurnHooks;

fn loops() -> Vec<Arc<GoalLoop>> {
    lock(&ENGINES).iter().filter_map(Weak::upgrade).collect()
}

fn loop_for(chat_id: &str) -> Option<Arc<GoalLoop>> {
    loops().into_iter().find(|l| l.get(chat_id).is_some())
}

#[async_trait]
impl GoalTurnHooks for DesktopGoalTurnHooks {
    fn kickoff(&self, chat_id: &str) -> Option<String> {
        loop_for(chat_id)?.kickoff(chat_id)
    }

    fn reminder(&self, chat_id: &str) -> Option<String> {
        loop_for(chat_id)?.reminder(chat_id)
    }

    fn objective(&self, chat_id: &str) -> Option<String> {
        loop_for(chat_id)?.get(chat_id).map(|goal| goal.objective)
    }

    fn run_settled(&self, _event: GoalRunSettled) {}

    fn chat_deleted(&self, chat_id: &str) {
        if let Some(goal_loop) = loop_for(chat_id) {
            goal_loop.delete_chat(chat_id);
        }
    }

    fn access_changed(&self, chat_ids: &[String]) {
        for goal_loop in loops() {
            goal_loop.access_changed(chat_ids);
        }
    }

    fn move_refusal(&self, chat_id: &str) -> Option<String> {
        loop_for(chat_id)?.move_refusal(chat_id).map(str::to_owned)
    }

    async fn notice_round(&self, chat_id: &str, notice: Option<GoalRoundMessage>) -> Option<StartTurnResult> {
        loop_for(chat_id)?.notice_round(chat_id, notice).await
    }

    fn window_tool_refused(&self, chat_id: &str) {
        if let Some(goal_loop) = loop_for(chat_id) {
            goal_loop.window_wanted(chat_id);
        }
    }

    async fn propose_goal(&self, chat_id: &str, objective: &str) -> Result<GoalProposalView, String> {
        // The profile that owns the chat (`goalProposals.propose`).
        let proposals: Vec<Arc<GoalProposals>> = lock(&PROPOSALS).iter().filter_map(|(_, w)| w.upgrade()).collect();
        let mut last = Err("Keep-going goals aren't available yet.".to_owned());
        for proposals in proposals {
            last = proposals.propose(chat_id, objective).await;
            if last.is_ok() {
                return last;
            }
        }
        last
    }
}

// ---------------------------------------------------------------------------------------------
// UI-thread handlers.

/// Handles a [`GoalEvent`] on the UI thread.
pub fn handle(s: &mut App, event: GoalEvent) {
    match event {
        GoalEvent::Changed | GoalEvent::ProposalChanged => s.sync(),
        GoalEvent::TranscriptChanged { chat_id } => {
            if s.transcript.chat_id == chat_id {
                s.reload_transcript();
            }
            s.reload_chats();
            s.sync();
        }
        GoalEvent::Open(route) => {
            s.go_to(route);
            s.sync();
        }
        GoalEvent::Error { message } => s.toast_error_now(&message, None),
        GoalEvent::WindowRound { chat_id, token } => {
            // The window takes a round only for the chat it shows, and only when idle; otherwise
            // it declines and the round runs without it.
            let busy = s.turns.live.contains_key(&chat_id);
            let mut arg = serde_json::Map::new();
            arg.insert("token".into(), serde_json::Value::String(token));
            if s.open_chat_id() != Some(chat_id.as_str()) || busy {
                drop(
                    s.goals
                        .engine
                        .invoke(aiden_goals::GOAL_DECLINE_WINDOW_ROUND_CHANNEL, serde_json::Value::Object(arg)),
                );
                return;
            }
            arg.insert("streamId".into(), serde_json::Value::String(format!("goal-{}", s.env.ids.uuid())));
            s.goals.engine.spawn_invoke(aiden_goals::GOAL_START_WINDOW_ROUND_CHANNEL, serde_json::Value::Object(arg));
        }
        GoalEvent::StartRound { chat_id, stream_id, lease, prompt_id, params, reply } => {
            let started = s.start_goal_round_turn(&chat_id, &stream_id, lease, prompt_id.as_deref(), &params);
            drop(reply.send(started));
        }
    }
}

impl App {
    /// Tells the goal loop which chat the window shows. A closed window shows none.
    pub(crate) fn report_goal_view(&self) {
        if self.shell_cores.window.destroyed {
            self.goals.engine.report_view(&Route::Home, false);
        } else {
            self.goals.engine.report_view(self.route(), self.terminal.window_active);
        }
    }

    /// The round starter's `start` (`llmClient.start(streamId, goalRoundStartRequest(...))`): the
    /// saved round message (or, for a round with none, the chat's last prompt) runs as the turn's
    /// input under the lease `begin_chat_turn` took. `Ok(false)` leaves the lease to the starter.
    fn start_goal_round_turn(
        &mut self,
        chat_id: &str,
        stream_id: &str,
        lease: Option<ChatTurnLease>,
        prompt_id: Option<&str>,
        params: &OwedTurnStartParams,
    ) -> Result<bool, String> {
        let mut extra = Object::new();
        // `options.goalRound`: the turn works toward the goal's objective.
        extra.insert("goalRound", Value::Bool(true));
        // `attendedTurnOwner` / `attendedWindowOwner`: a round's cards wait 30 minutes, and only a
        // round no window offered to run is answered with host authority.
        let in_window = lease.as_ref().is_some_and(|lease| lease.owner_id() != format!("goal:{stream_id}"));
        self.services.owed_runs.insert_attended(stream_id, in_window);
        if !in_window {
            // No window owns the round, so its calls that need one are refused.
            extra.insert("offScreen", Value::Bool(true));
        }
        let started = self.start_saved_prompt_turn(chat_id, stream_id, lease, prompt_id, params, extra);
        if !matches!(started, Ok(true)) {
            self.services.owed_runs.remove(stream_id);
        }
        started
    }

    /// NOTE Gate-rest2: the goal round's start, shared with a notice's follow-up turn on a saved
    /// chat (`startTurn(chatId)` with no post): the saved prompt `prompt_id` (else the newest user
    /// message) runs as the turn's input under `lease`, with `extra` as its generation options.
    pub(crate) fn start_saved_prompt_turn(
        &mut self,
        chat_id: &str,
        stream_id: &str,
        lease: Option<ChatTurnLease>,
        prompt_id: Option<&str>,
        params: &OwedTurnStartParams,
        extra: Object,
    ) -> Result<bool, String> {
        use aiden_chat_orchestration::generation::start::{
            ChatGenerationStartParams, desktop_chat_execution_options, start_generation_and_maybe_title,
        };
        // The round's admission lease names its turn and owner (`beginChatTurn(chatId,
        // streamId, owner.documentId)`); the handoff must name the same ones.
        let (lease_turn_id, lease_owner_id) = match &lease {
            Some(lease) => (lease.turn_id().to_owned(), lease.owner_id().to_owned()),
            None => return Ok(false),
        };
        let mut guard = match lease {
            Some(lease) => LeaseGuard::new(lease),
            None => return Ok(false),
        };
        let Some(background) = &self.services.background else { return Ok(false) };
        if self.turns.live.contains_key(chat_id) || self.services.deleting_chats.is_deleting(chat_id) {
            guard.take();
            return Ok(false);
        }
        let commands = background.commands.clone();
        let history = self.read_chat_messages(chat_id)?;
        let prompt_index = match prompt_id {
            Some(id) => history.iter().position(|m| m.get("id").and_then(Value::as_str) == Some(id)),
            None => history.iter().rposition(|m| m.get("role").and_then(Value::as_str) == Some("user")),
        };
        let Some(prompt_index) = prompt_index else {
            guard.take();
            return Ok(false);
        };
        let prompt = &history[prompt_index];
        let prompt_text = prompt.get("content").and_then(Value::as_str).unwrap_or_default().to_owned();
        let prompt_message_id = prompt.get("id").and_then(Value::as_str).unwrap_or_default().to_owned();
        let prior: Vec<Value> = history[..prompt_index].to_vec();
        let workspace_id = match self.services.chats.get_meta(chat_id) {
            Ok(Some(meta)) => meta.get("workspaceId").and_then(Value::as_str).map(str::to_owned),
            _ => params.workspace_id.clone(),
        };
        self.services.sessions.record_visible_history(chat_id, &prior);
        self.bind_turn_folder(chat_id, workspace_id.as_deref());
        self.turns.turn_errors.remove(chat_id);
        // NOTE Fix-sub: the turn's helpers bind to this generation (TS `subagentSupervisor` per
        // start): a round or follow-up turn's `subagent` tool (status, or a resume turn's
        // granted `resume_workflow`) runs under its own stream and model.
        self.services.subagents.register_turn(chat_id, stream_id, &params.provider_id, &params.model);
        self.services.subagents.model_policies.register_turn_thinking(chat_id, params.thinking_level.clone());
        self.begin_host_run(chat_id, stream_id);
        self.turns.live.insert(
            chat_id.to_owned(),
            LiveTurn {
                chat_id: chat_id.to_owned(),
                stream_id: Some(stream_id.to_owned()),
                provider_id: params.provider_id.clone(),
                model: params.model.clone(),
                started_at: self.env.clock.now_ms() as f64,
                ..LiveTurn::default()
            },
        );
        let options = desktop_chat_execution_options(lease_turn_id, Arc::new(|| {}), None);
        let start = aiden_generation_core::contracts::StartTurnParams {
            chat_id: chat_id.to_owned(),
            provider_id: params.provider_id.clone(),
            model: params.model.clone(),
            thinking_level: params.thinking_level.clone(),
            content: JsString::from(prompt_text.as_str()),
            attachments: super::saved_attachments(prompt),
            turn_id: Some(options.turn_id.clone()),
            visible_message_id: Some(prompt_message_id),
            extra,
        };
        let owner_id = lease_owner_id;
        let deps = DesktopGenerationStart {
            admission: self.services.admission.clone(),
            lease: Mutex::new(guard.take()),
            commands,
            ui: self.services.ui.clone(),
            owner_id,
            chat_id: chat_id.to_owned(),
            turn_id: options.turn_id.clone(),
            params: start,
            extensions: Arc::clone(&self.services.extensions),
            on_turn_accepted: Arc::clone(&options.on_turn_accepted),
            refusal: Mutex::default(),
            titles: self.services.titles.get(),
            quit: self.services.quit.clone(),
            stores: Arc::clone(&self.services.stores),
        };
        let start_params = ChatGenerationStartParams {
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.or_else(|| params.workspace_id.clone()).unwrap_or_default(),
            provider_id: params.provider_id.clone(),
            model: params.model.clone(),
        };
        let started = block_on_ready(start_generation_and_maybe_title(&deps, stream_id, &start_params));
        if !started {
            if let Some(lease) = deps.take_lease() {
                drop(lease.release());
                drop(lease.settle_async_work(false));
            }
            self.turns.live.remove(chat_id);
            self.settle_refused_run(chat_id, stream_id);
            return Ok(false);
        }
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
        self.reload_chats();
        self.sync();
        Ok(true)
    }
}

impl App {
    /// `goalTurnHooks().runSettled({...})`: a run of `chat_id` settled; a Bot's or an owned
    /// chat's runs are not the goal's (TS `!generationChat.botId && owner === undefined`).
    pub(crate) fn goal_run_settled(&mut self, chat_id: &str, stream_id: &str, stopped: bool, failed: bool) {
        let meta = self.services.chats.get_meta(chat_id).ok().flatten();
        if meta.as_ref().is_some_and(|m| {
            m.get("botId").and_then(Value::as_str).is_some_and(|s| !s.is_empty())
                || m.get("owner").is_some_and(|o| !o.is_null())
        }) {
            return;
        }
        self.goals.engine.links.set_live(self.turns.live.keys());
        self.goals.engine.run_settled(GoalRunSettled {
            chat_id: chat_id.to_owned(),
            stream_id: stream_id.to_owned(),
            context: None,
            stopped,
            failed,
        });
    }
}

/// The `propose_goal` tool's reply (`propose-goal-tool.ts`): the chat's profile shows the card.
pub fn propose_goal_now(chats: &Arc<ChatStore>, chat_id: &str, objective: &str) -> String {
    // `goalProposals.propose` of the profile whose tools run this call.
    let proposals = lock(&PROPOSALS)
        .iter()
        .find(|(store, _)| store.upgrade().is_some_and(|store| Arc::ptr_eq(&store, chats)))
        .and_then(|(_, proposals)| proposals.upgrade());
    let result = match proposals {
        Some(proposals) => futures_block_on(proposals.propose(chat_id, objective)),
        None => futures_block_on(aiden_goals::goal_turn_hooks().propose_goal(chat_id, objective)),
    };
    match result {
        Ok(proposal) => format!(
            "The person now sees \"Keep going until: {}\" with Start and Not now. Nothing starts unless they press Start. Don't repeat the suggestion; carry on with your answer.",
            proposal.objective
        ),
        Err(error) => format!("The goal wasn't suggested: {error}"),
    }
}
