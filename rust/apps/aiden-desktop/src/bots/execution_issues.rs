//! Blocked and failed Bot runs on the desktop: quiet retries, the cards and notices that follow
//! them, and the hooks the Bot execution service calls (`executionIssues` in
//! `bot-runtime/bot-session-main.ts`).

use std::sync::Arc;

use aiden_bot_runtime::bot_execution::{BotExecutionBlockedCallback, BotExecutionProviderErrorCallback};
use aiden_bot_runtime::bot_execution_issues::{
    BotExecutionBlockKind, BotExecutionIssueOptions, BotExecutionRetryResult, BotProviderErrorNotice,
    ExecutionIssueTimerHandle,
};
use aiden_bot_runtime::bot_session_service::{BotSessionService, BotSessionState};
use aiden_bots::delivery::{BotDeliveryClass, BotDeliveryFunnel, BotDeliveryInput};
use aiden_shared::provider_failure::provider_error_log_label;

use crate::quit::LateSlot;

use super::tools::{BackgroundTimerRegistry, DesktopBotServices, DesktopBotToolContext};

/// The Bot services, filled in after the execution service that reports to them exists.
/// Emptied on quit: the services hold that execution service in turn.
pub(super) type ServicesSlot = Arc<LateSlot<(DesktopBotToolContext, Arc<DesktopBotServices>)>>;

/// Tells the issue service that a run is blocked.
pub(super) fn execution_blocked(slot: &ServicesSlot) -> BotExecutionBlockedCallback {
    let slot = Arc::clone(slot);
    Arc::new(move |bot_id, claim, message, kind, settings_section| {
        let (slot, bot_id, claim, message) = (Arc::clone(&slot), bot_id.to_owned(), claim.clone(), message.to_owned());
        let kind = if kind == "spending_unknown" {
            BotExecutionBlockKind::SpendingUnknown
        } else {
            BotExecutionBlockKind::Unavailable
        };
        Box::pin(async move {
            let Some((_, services)) = slot.get() else { return Ok(()) };
            services.execution_issues.blocked(&bot_id, &claim, &message, kind, settings_section).await
        })
    })
}

/// Tells the issue service that a provider refused or failed a request whose cost is settled.
pub(super) fn provider_error(slot: &ServicesSlot) -> BotExecutionProviderErrorCallback {
    let slot = Arc::clone(slot);
    Arc::new(move |bot_id, claim, message| {
        let slot = Arc::clone(&slot);
        Box::pin(async move {
            let Some((_, services)) = slot.get() else { return Ok(()) };
            services.execution_issues.provider_error(&bot_id, &claim, &message).await
        })
    })
}

/// The desktop's timers, Resume, delivery and names for `BotExecutionIssues`.
pub(super) fn execution_issue_options(
    ctx: &DesktopBotToolContext,
    timers: &Arc<BackgroundTimerRegistry>,
    delivery_funnel: &Arc<BotDeliveryFunnel>,
) -> BotExecutionIssueOptions {
    let sessions = ctx.sessions.clone();
    let timers = Arc::clone(timers);
    let funnel = Arc::clone(delivery_funnel);
    let bots = Arc::clone(&ctx.bot_store);
    BotExecutionIssueOptions {
        retry: Some(Arc::new(move |bot_id, claim, attempt| {
            let sessions = sessions.clone();
            Box::pin(async move { retry_blocked_run(&sessions, &bot_id, &claim.id, attempt).await })
        })),
        set_timer: Some(Arc::new(move |callback, ms| {
            let id = timers.add_one_shot(callback, i64::try_from(ms).unwrap_or(i64::MAX));
            Box::new(ExecutionTimerHandle { id, timers: Arc::clone(&timers) })
        })),
        deliver_error: Some(Arc::new(move |notice| {
            let delivered = funnel.deliver(&provider_error_delivery(notice)).map(drop);
            Box::pin(async move { delivered })
        })),
        bot_name: Some(Arc::new(move |bot_id| bots.get(bot_id).ok().flatten().map(|bot| bot.name))),
        on_error: Some(Arc::new(|bot_id, error| {
            eprintln!("aiden-desktop: Bot {bot_id} quiet retry failed: {}", provider_error_log_label(error));
        })),
    }
}

struct ExecutionTimerHandle {
    id: u64,
    timers: Arc<BackgroundTimerRegistry>,
}

impl ExecutionIssueTimerHandle for ExecutionTimerHandle {
    fn cancel(&self) {
        self.timers.cancel_one_shot(self.id);
    }
}

/// A failed chat turn no setting would fix, told like any other issue.
fn provider_error_delivery(notice: BotProviderErrorNotice) -> BotDeliveryInput {
    BotDeliveryInput {
        bot_id: notice.bot_id,
        class: BotDeliveryClass::Issue,
        required_capability: None,
        dedupe_key: notice.dedupe_key,
        title: notice.title,
        body: notice.body,
        status: "failed".to_owned(),
        routine_task: None,
        request_id: None,
        chat_id: None,
        quiet: None,
        publication: None,
    }
}

/// A quiet try is the person's Resume, made for them while the block may be passing. Anything but
/// the same interrupted run (resumed, dismissed, paused) ends the tries without a card.
async fn retry_blocked_run(
    sessions: &BotSessionService,
    bot_id: &str,
    claim_id: &str,
    attempt: usize,
) -> Result<BotExecutionRetryResult, String> {
    let before = sessions.state(bot_id).await?;
    if !matches!(before, BotSessionState::Interrupted { .. }) || sessions.blocked(bot_id).is_some() {
        return Ok(BotExecutionRetryResult::Moot);
    }
    let operation = format!("auto-retry:{claim_id}:{attempt}");
    if sessions.try_resume_with_options_automatic(bot_id, Some(&operation), None, true).await.is_err() {
        return Ok(BotExecutionRetryResult::Failed);
    }
    Ok(match sessions.state(bot_id).await {
        Ok(BotSessionState::Running { .. }) => BotExecutionRetryResult::Resumed,
        Ok(BotSessionState::Interrupted { .. }) | Err(_) => BotExecutionRetryResult::Failed,
        Ok(_) => BotExecutionRetryResult::Moot,
    })
}
