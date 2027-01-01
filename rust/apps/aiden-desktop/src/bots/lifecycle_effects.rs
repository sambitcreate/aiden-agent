//! What follows a Bot's session: what a state change, pause, unpause, Stop or delete also ends or
//! starts (`createBotSessionService` options and `afterBotPaused` in
//! `main/services/bot-runtime/bot-session-main.ts`).

use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_bot_computers::types::BotComputerStopReason;
use aiden_bot_routine_events::store::BotEventRoutineStore;
use aiden_bot_routine_events::url_watch_authority::BotUrlWatchAuthority;
use aiden_bot_runtime::bot_allow_list::BotAllowList;
use aiden_bot_runtime::bot_pause_steps::{BotPauseStep, LegacyChatWorkHost};
use aiden_bot_runtime::bot_session_service::{
    BOT_NOTICE_ENTRY_KIND, BotDeleteEffect, BotPeerWork, BotSessionServiceHooks, BotSessionState, BotSpendingRefusal,
};
use aiden_bot_runtime::harness_host::BotRuntimeModels;
use aiden_bot_runtime::live_projection::{BotTurnIntent, BotTurnIntents, SessionBotLiveProjection};
use aiden_bots::application_service::BotApplicationService;
use aiden_bots::connection_dismissals::BotConnectionDismissalStore;
use aiden_bots::delivery::BotDeliveryLog;
use aiden_bots::issues::store::BotIssueStore;
use aiden_bots::memory::service::BotMemoryRuntime;
use aiden_bots::open_work::service::BotOpenWorkService;
use aiden_bots::pause_store::BotPauseRecord;
use aiden_bots::plans::{BotPlans, BotSessionKind as PlanSessionKind, BotSessionState as PlanSessionState};
use aiden_bots::routine_models::BotRoutineModelService;
use aiden_bots::rules::store::BotRuleStore;
use aiden_bots::runtime_authority::BotRuntimeAuthorityResolver;
use aiden_bots::scheduled_routines::{ScheduleStore as BotScheduleStore, count_skipped_while_paused};
use serde_json::json;

use super::execution_issues::ServicesSlot;
use super::execution_port::{DESKTOP_AUDIENCE_ID, canonical_chat_id};
use super::peers::DesktopBotPeersService;
use super::pending_changes::PendingChanges;
use super::runtime::plan_session_state;
use super::tools::BotStateChanges;
use crate::bot_computers::DesktopBotComputers;
use crate::quit::LateSlot;
use crate::turns::generation::PiRuntime;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The one peers service, held by the handlers that use it.
pub(super) type PeersSlot = Arc<Mutex<Weak<super::peers::DesktopBotPeersService>>>;

/// What a deleted Bot leaves behind, in the order `deleteEffects` erases it.
pub(super) struct BotDeleteDeps {
    pub memory: Arc<dyn BotMemoryRuntime>,
    pub event_routines: BotEventRoutineStore,
    pub models: BotRuntimeModels,
    pub pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    pub schedule_store: Arc<BotScheduleStore>,
    pub plans: Arc<BotPlans>,
    pub issues: Arc<BotIssueStore>,
    pub allow_list: Arc<BotAllowList>,
    pub rule_store: Arc<BotRuleStore>,
    pub bot_computers: Arc<DesktopBotComputers>,
    pub connection_dismissals: Arc<BotConnectionDismissalStore>,
    pub pending_changes: Arc<PendingChanges>,
    pub app_service: BotApplicationService,
    /// Filled before any delete can run.
    pub services: ServicesSlot,
}

pub(super) fn bot_delete_effects(deps: BotDeleteDeps) -> Vec<BotDeleteEffect> {
    let deps = Arc::new(deps);
    vec![Arc::new(move |bot_id: String| {
        let deps = Arc::clone(&deps);
        Box::pin(async move {
            // No memory write may follow; its review was cancelled before its files went.
            if let Some((_, services)) = deps.services.get() {
                services.memory_review.cancel(&bot_id);
                if let Some(computer_use) = services.computer_use.get() {
                    computer_use.close_bot(&bot_id);
                }
                if let Err(error) = services.browser_tools.forget(&bot_id).await {
                    eprintln!("aiden-desktop: Could not close Bot {bot_id}'s browser tabs. {}", error.message());
                }
            }
            deps.memory.forget_bot(&bot_id);
            for routine in deps.event_routines.list(&bot_id).await? {
                deps.event_routines.remove(&bot_id, &routine.id).await?;
            }
            deps.models.forget(&bot_id);
            let spending = locked(&deps.pi_runtime)
                .as_ref()
                .and_then(|pi| pi.usage_limit_bridge().map(|b| b.limits.spending.clone()));
            if let Some(spending) = spending {
                spending.forget_bot(&bot_id).map_err(|e| e.message)?;
            }
            for task in deps.schedule_store.list() {
                if task.bot_id.as_deref() == Some(bot_id.as_str()) {
                    deps.schedule_store.remove(&task.id, None)?;
                }
            }
            deps.plans.forget_bot(&bot_id).wait().map_err(|e| e.to_string())?;
            deps.issues.forget_bot(&bot_id)?;
            deps.allow_list.forget_bot(&bot_id).await.map_err(|e| e.to_string())?;
            deps.rule_store.forget_bot(&bot_id).map_err(|e| e.to_string())?;
            deps.bot_computers.forget_bot(&bot_id).await?;
            deps.connection_dismissals.forget_bot(&bot_id).map_err(|e| e.to_string())?;
            // The workspaces it could start chats in, and the chats it started, which stop and stay.
            if let Some((_, services)) = deps.services.get() {
                services.chat_place_store.forget(&bot_id)?;
                if let Some(chats) = services.child_chats() {
                    chats.stop_deleted_bot_chats(&bot_id).await?;
                }
                services.delete_mcp_apps(&bot_id)?;
            }
            // Photo, managed home, access, chat rows, then the Bot record last.
            deps.app_service.delete_bot(&bot_id).map_err(|e| e.to_string())?;
            // Only a finished delete may drop changes whose outcome was never confirmed.
            if let Err(error) = deps.pending_changes.forget_bot(&bot_id) {
                eprintln!("aiden-desktop: Bot {bot_id} was deleted but its saved changes stay: {error}");
            }
            Ok(())
        })
    })]
}

/// What a pause stops once the Bot's own run has closed (`afterBotPaused`).
pub(super) fn bot_pause_steps(
    app_service: BotApplicationService,
    chat_work: Arc<LegacyChatWorkHost>,
    services: ServicesSlot,
    computers: Arc<DesktopBotComputers>,
) -> Vec<BotPauseStep> {
    let stop_chats = BotPauseStep {
        background: false,
        run: Arc::new(move |bot_id| {
            let (app, work) = (app_service.clone(), Arc::clone(&chat_work));
            Box::pin(async move {
                let Some(chat) = app.get_canonical_chat(&bot_id).map_err(|e| e.to_string())? else { return Ok(()) };
                match work.stop_chat_work(&chat.id).await? {
                    true => Ok(()),
                    false => Err("Its chat replies did not stop in time.".to_owned()),
                }
            })
        }),
    };
    // The chats it started in the person's workspaces stop with it (docs/bots-start-chats.md).
    let stop_started = BotPauseStep {
        background: false,
        run: Arc::new(move |bot_id| {
            let chats = services.get().and_then(|(_, services)| services.child_chats());
            Box::pin(async move {
                match chats {
                    Some(chats) => chats.stop_paused_bot_chats(&bot_id).await,
                    None => Ok(()),
                }
            })
        }),
    };
    // A graceful stop can take half a minute, so the pause answers without waiting for it.
    let stop_computer = BotPauseStep {
        background: true,
        run: Arc::new(move |bot_id| {
            let computers = Arc::clone(&computers);
            Box::pin(async move {
                if !computers.supported() {
                    return Ok(());
                }
                computers.host().stop(&bot_id, BotComputerStopReason::Pause).await.map_err(|e| e.message)
            })
        }),
    };
    vec![stop_chats, stop_started, stop_computer]
}

/// What the session's own hooks reach.
pub(super) struct SessionHookDeps {
    pub memory: Arc<dyn BotMemoryRuntime>,
    pub app_service: BotApplicationService,
    pub authority: Arc<BotRuntimeAuthorityResolver>,
    pub changes: BotStateChanges,
    pub live: Arc<LateSlot<SessionBotLiveProjection>>,
    /// Filled before any session runs.
    pub services: ServicesSlot,
    pub intents: Arc<BotTurnIntents>,
    pub peers: PeersSlot,
    pub open_work: Arc<BotOpenWorkService>,
    pub deliveries: BotDeliveryLog,
    pub routine_models: Arc<BotRoutineModelService>,
    pub url_watches: Arc<dyn BotUrlWatchAuthority>,
    pub schedule: Arc<BotScheduleStore>,
    pub spending_refusal: BotSpendingRefusal,
}

/// The requests between Bots, as a Stop reaches them.
struct PeerWork(PeersSlot);

impl PeerWork {
    fn peers(&self) -> Option<Arc<DesktopBotPeersService>> {
        locked(&self.0).upgrade()
    }
}

impl BotPeerWork for PeerWork {
    fn has_source(&self, bot_id: &str, request_ids: &[String]) -> Result<bool, String> {
        self.peers().map_or(Ok(false), |peers| peers.service().has_source(bot_id, request_ids))
    }

    fn stop_source(&self, bot_id: &str, request_ids: &[String]) -> Result<bool, String> {
        let Some(peers) = self.peers() else { return Ok(false) };
        let owned = peers.service().stop_source(bot_id, request_ids);
        peers.wake();
        owned
    }
}

pub(super) fn session_hooks(deps: SessionHookDeps) -> BotSessionServiceHooks {
    let deps = Arc::new(deps);
    let services = |deps: &Arc<SessionHookDeps>| {
        let slot = Arc::clone(&deps.services);
        move || slot.get().map(|(_, services)| services)
    };
    BotSessionServiceHooks {
        // Notes saved since the last session reach the next prompt.
        on_session_open: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id| {
                deps.memory.begin_session(bot_id);
                Ok(())
            })
        }),
        problem: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id| Some(deps.app_service.bot_problem(bot_id)?.message().to_owned()))
        }),
        defer_profile_lock: true,
        idle_compaction: Some(aiden_bot_runtime::session_compaction::DEFAULT_BOT_IDLE_COMPACTION),
        readmit: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id: String| {
                let allowed = canonical_chat_id(&deps.app_service, &bot_id).and_then(|chat_id| {
                    let admission =
                        deps.authority.admit(DESKTOP_AUDIENCE_ID, &bot_id, &chat_id).map_err(|e| e.message)?;
                    let current = admission.revalidate_before_effect().map_err(|e| e.message);
                    admission.release();
                    current
                });
                Box::pin(async move { allowed.map_err(|_| "access_changed".to_owned()) })
            })
        }),
        on_state_change: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id, state| state_changed(&deps, bot_id, state))
        }),
        on_active_routines: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id, active| {
                if let Some(live) = deps.live.get() {
                    live.set_active_routines(bot_id, active);
                }
                if let Some((ctx, services)) = deps.services.get() {
                    services.routines_changed(bot_id, active, &ctx.sessions);
                }
            })
        }),
        on_routine_report: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id| deps.changes.notify(bot_id))
        }),
        on_resumed: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id| deps.intents.announce(bot_id, BotTurnIntent::Resuming))
        }),
        on_stopped: Some({
            let services = services(&deps);
            Arc::new(move |bot_id| {
                if let Some(services) = services() {
                    services.run_ended(bot_id);
                    services.plan_lifecycle.stopped(bot_id);
                }
            })
        }),
        on_paused: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id| paused(&deps, bot_id))
        }),
        on_unpaused: Some({
            let deps = Arc::clone(&deps);
            Arc::new(move |bot_id, record| Box::pin(unpaused(Arc::clone(&deps), bot_id, record)))
        }),
        spending_refusal: Some(Arc::clone(&deps.spending_refusal)),
        peer_work: Some(Arc::new(PeerWork(Arc::clone(&deps.peers)))),
        before_delete: Some(Arc::new(move |bot_id| Box::pin(before_delete(Arc::clone(&deps), bot_id)))),
        ..BotSessionServiceHooks::default()
    }
}

fn state_changed(deps: &SessionHookDeps, bot_id: &str, state: &BotSessionState) {
    deps.changes.notify(bot_id);
    // Work between Bots waits for one to be free.
    if let Some(peers) = locked(&deps.peers).upgrade() {
        peers.wake();
    }
    let live = deps.live.get();
    if let Some(live) = &live {
        live.notify_state(bot_id, state.clone().into());
    }
    let Some((ctx, services)) = deps.services.get() else { return };
    let ended = services.run_state_changed(bot_id, state, &ctx.sessions, live.as_ref());
    services.plan_lifecycle.state_changed(bot_id, plan_session_state(state));
    if ended && matches!(state, BotSessionState::Idle) {
        services.memory_review.after_reply(bot_id);
    }
}

/// The pause is saved and the Bot's run is still closing: what it does outside that run ends now.
fn paused(deps: &SessionHookDeps, bot_id: &str) {
    if let Some(peers) = locked(&deps.peers).upgrade() {
        peers.service().abort_bot_leases(bot_id);
    }
    let Some((ctx, services)) = deps.services.get() else { return };
    services.memory_review.cancel(bot_id);
    if let Some(host) = super::routine_events::host_for_profile(&ctx.profile_dir) {
        host.connector_watches().pause_bot(bot_id);
    }
    services.run_ended(bot_id);
    services.plan_lifecycle.state_changed(bot_id, PlanSessionState::new(PlanSessionKind::Paused));
}

/// Memory review picks up again, and routines that came due while the Bot was paused are listed with
/// Run now. Nothing catches up on its own, and a notice never starts the Bot.
async fn unpaused(deps: Arc<SessionHookDeps>, bot_id: String, record: BotPauseRecord) -> Result<(), String> {
    let Some((ctx, services)) = deps.services.get() else { return Ok(()) };
    services.memory_review.after_reply(&bot_id);
    let (schedule, bot, since) = (Arc::clone(&deps.schedule), bot_id.clone(), record.since);
    let skipped = tokio::task::spawn_blocking(move || count_skipped_while_paused(&schedule, &bot, since))
        .await
        .map_err(|error| error.to_string())?;
    if skipped.is_empty() {
        return Ok(());
    }
    let routines: Vec<_> = skipped
        .into_iter()
        .map(|row| json!({ "routineId": row.routine_id, "name": row.name, "count": row.count }))
        .collect();
    let notice = json!({ "notice": "routines_skipped", "since": since, "routines": routines });
    ctx.sessions.append_entry(&bot_id, BOT_NOTICE_ENTRY_KIND, Some(notice), None).await.map(drop)
}

/// What other Bots and its own tasks hold about it goes before anything it owns, and nothing writes into
/// its folder any more when that goes.
async fn before_delete(deps: Arc<SessionHookDeps>, bot_id: String) -> Result<(), String> {
    if let Some((_, services)) = deps.services.get() {
        services.memory_review.cancel(&bot_id);
    }
    let (early, bot) = (Arc::clone(&deps), bot_id.clone());
    tokio::task::spawn_blocking(move || {
        if let Some(peers) = locked(&early.peers).upgrade() {
            peers.service().forget_bot(&bot)?;
        }
        early.routine_models.forget_bot(&bot)?;
        early.open_work.forget_bot(&bot)?;
        early.deliveries.forget_bot(&bot).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())??;
    deps.url_watches.forget_bot(&bot_id).await
}
