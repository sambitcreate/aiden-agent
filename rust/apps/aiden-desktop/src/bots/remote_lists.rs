//! What other devices list about this computer's Bots: the host feed's Bot rows, the phone's Bot
//! conversations, the routines a model can be chosen for, and the model a phone picked.

use std::sync::{Arc, Mutex, PoisonError, Weak};

use aiden_bot_routine_events::store::BotEventRoutine;
use aiden_bot_runtime::bot_execution::BotExecutionResumeStatus;
use aiden_bot_runtime::bot_session_service::bot_session_deletion_pending;
use aiden_bots::inbox_projection::{
    BotInboxBatchItem, BotInboxChatMeta, BotInboxProjectionDeps, BotInboxProjectionService, BotInboxQuery,
    merge_bot_inbox_activity_previews,
};
use aiden_bots::routine_trigger::BotRoutineTrigger;
use aiden_json::{Object, Value, json};
use aiden_remote_host::host_feed::{BotLiveSignals, HostFeedBotSignalsCache};
use aiden_remote_host::{HostError, ServiceError};
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::RemoteBotsHost;
use aiden_remote_server::bots::handoffs::{BotHandoffAudience, project_bot_summary_for_audience};
use aiden_remote_server::bots::issues::project_bot_summary_issues_for_audience;
use aiden_remote_server::bots::service::{BotProviderLease, BotProviderSelection, BotServiceError};

use super::runtime::DesktopBotRuntime;

type HostResult<T> = Result<T, HostError>;

/// The directory of one Bot never grows past what its settings can show.
const MAX_ROUTINE_ROWS: usize = 1024;

fn available_bot(runtime: &DesktopBotRuntime, bot_id: &str) -> Result<i64, String> {
    let bot = runtime.bot_store.get(bot_id).map_err(|error| error.to_string())?;
    match bot {
        Some(bot) if !bot_session_deletion_pending(&runtime.profile_dir, bot_id)? => Ok(bot.created_at),
        _ => Err("This Bot is not available.".to_owned()),
    }
}

fn event_row(event: &BotEventRoutine) -> Value {
    let kind = if matches!(event.trigger, BotRoutineTrigger::Watch { .. }) { "watch" } else { "event" };
    json!({ "id": event.id.as_str(), "name": event.name.as_str(), "kind": kind })
}

/// Every routine whose model can be chosen: scheduled, event and watch (`listRoutines`).
pub(super) async fn routine_model_directory(runtime: &DesktopBotRuntime, bot_id: &str) -> Result<Value, String> {
    let before = available_bot(runtime, bot_id)?;
    let mut routines: Vec<Value> = runtime
        .schedule_store
        .list()
        .iter()
        .filter(|task| task.bot_id.as_deref() == Some(bot_id) && task.wake_up.is_none())
        .map(|task| json!({ "id": task.id.as_str(), "name": task.name.as_str(), "kind": "scheduled" }))
        .collect();
    let events = runtime.event_routines.list(bot_id).await?;
    routines.extend(
        events
            .iter()
            .filter(|event| event.connector.as_ref().is_none_or(|watch| watch.deleted_at.is_none()))
            .map(event_row),
    );
    if available_bot(runtime, bot_id) != Ok(before) || routines.len() > MAX_ROUTINE_ROWS {
        return Err("Routine ownership changed. Refresh and try again.".to_owned());
    }
    Ok(json!({ "botId": bot_id, "routines": routines }))
}

/// What resuming an interrupted turn needs confirmed first, without the parts that don't apply.
pub(super) fn resume_status_value(status: &BotExecutionResumeStatus) -> Value {
    let mut value = Object::new();
    value.insert("requiresUnknownCostAcknowledgement", status.requires_unknown_cost_acknowledgement.into());
    if let Some(id) = &status.interrupted_submission_id {
        value.insert("interruptedSubmissionId", id.as_str().into());
    }
    if let Some(id) = &status.cost_receipt_id {
        value.insert("costReceiptId", id.as_str().into());
    }
    Value::Object(value)
}

fn selection_stale(message: &str) -> HostError {
    ServiceError::new(ErrorCode::OperationStale, message, 409).retryable().into()
}

/// The model a phone chose by its opaque ids, held until the chat is saved (`resolveProviderModel`).
pub(super) fn resolve_provider_model(
    runtime: &DesktopBotRuntime,
    selection: &BotProviderSelection,
) -> Result<BotProviderLease, BotServiceError> {
    const UNAVAILABLE: &str = "Provider selection is unavailable. Refresh the Bot capability list.";
    const CHANGED: &str = "Provider selection changed. Refresh the Bot capability list.";
    let (lease, snapshot) = runtime
        .catalog
        .leased_snapshot(&selection.audience_id, &selection.bot_id, &runtime.capability_store)
        .map_err(HostError::msg)?;
    // Released on every way out of here.
    let held = Arc::clone(&lease);
    let mut resolved = BotProviderLease {
        provider_id: String::new(),
        model: String::new(),
        assert_current: Some(Arc::new(move || held.assert_current().map_err(|_| selection_stale(CHANGED)))),
        release: Some(Box::new(move || lease.release())),
    };
    let provider = snapshot
        .resources
        .providers
        .iter()
        .find(|provider| provider.option.available && Some(&provider.option.id) == selection.provider_id.as_ref());
    let model = provider.and_then(|provider| {
        provider
            .models
            .iter()
            .find(|model| model.option.available && Some(&model.option.id) == selection.model_id.as_ref())
    });
    let (Some(provider), Some(model)) = (provider, model) else {
        return Err(selection_stale(UNAVAILABLE).into());
    };
    resolved.provider_id = provider.source_id.clone();
    resolved.model = model.source_id.clone();
    Ok(resolved)
}

/// One page of the phone's Bot conversations (`inbox.list`). A Bot runs in its own session, never
/// in a chat stream, so a row carries no activity; the Bot's own row says what it is doing.
pub(super) fn list_conversations(runtime: &DesktopBotRuntime, query: &Value) -> HostResult<Value> {
    let text = |key: &str| query.get(key).and_then(Value::as_str).map(str::to_owned);
    let input = BotInboxQuery {
        query: text("query"),
        bot_id: text("botId"),
        limit: query.get("limit").and_then(Value::as_i64).and_then(|limit| usize::try_from(limit).ok()),
        cursor: text("cursor"),
    };
    let (app, chats) = (runtime.app_service.clone(), Arc::clone(&runtime.chats));
    let page = BotInboxProjectionService::new(BotInboxProjectionDeps {
        list_bots: Box::new(move || app.list().map_err(|error| error.to_string())),
        list_chat_metadata: Box::new(move || {
            let rows = chats.list_summary_metadata().map_err(|error| error.to_string())?;
            Ok(rows.iter().filter_map(chat_meta).collect())
        }),
        project_batch: Box::new(|request| {
            let idle: Vec<BotInboxBatchItem> = request
                .iter()
                .map(|row| BotInboxBatchItem {
                    chat_id: row.chat_id.clone(),
                    activity_state: "idle".to_owned(),
                    can_respond_to_approval: false,
                    preview: None,
                })
                .collect();
            Ok(merge_bot_inbox_activity_previews(request, &idle))
        }),
    })
    .list(&input)
    .map_err(|error| HostError::msg(error.0))?;
    aiden_json::to_value(&page).map_err(|error| HostError::msg(error.to_string()))
}

fn chat_meta(chat: &Object) -> Option<BotInboxChatMeta> {
    let text = |key: &str| chat.get(key).and_then(Value::as_str).map(str::to_owned);
    let at = |key: &str| chat.get(key).and_then(Value::as_i64);
    Some(BotInboxChatMeta {
        id: text("id")?,
        title: text("title").unwrap_or_default(),
        bot_id: text("botId"),
        has_feature_owner: chat.get("owner").is_some_and(|owner| !owner.is_null()),
        created_at: at("createdAt")?,
        updated_at: at("updatedAt")?,
        preview: text("preview"),
    })
}

/// The feed's Bot rows as a desktop without `bot:handoffs` reads them, then as one with it.
pub struct RemoteBotRows {
    pub legacy: Vec<Value>,
    pub handoffs: Vec<Value>,
}

type FeedWake = Arc<dyn Fn() + Send + Sync>;

/// The Bots a paired computer sees in its sidebar, kept fresh by every `bots:changed` and
/// `bots:attention`.
pub struct RemoteBotFeed {
    bots: Arc<dyn RemoteBotsHost>,
    signals: HostFeedBotSignalsCache,
    wake: Mutex<Option<FeedWake>>,
}

impl RemoteBotFeed {
    /// The feed's rows over `bots`, following `runtime`'s changes for as long as both live.
    pub fn new(runtime: &Arc<DesktopBotRuntime>, bots: Arc<dyn RemoteBotsHost>) -> Arc<Self> {
        let projection = runtime.live_projection.clone();
        let feed = Arc::new(Self {
            bots,
            signals: HostFeedBotSignalsCache::new(
                Arc::new(move |bot_id: &str| {
                    let (projection, bot_id) = (projection.clone(), bot_id.to_owned());
                    Box::pin(async move {
                        let live = projection.summary(&bot_id).await.map_err(HostError::msg)?;
                        Ok(Some(BotLiveSignals {
                            state_kind: live.state.kind_str().to_owned(),
                            needs_you: live.needs_you,
                            last_reply_at: live.last_reply_at.map(|at| at as f64),
                            preview: live.preview,
                        }))
                    })
                }),
                None,
            ),
            wake: Mutex::default(),
        });
        drop(runtime.remote_feed.set(Arc::downgrade(&feed)));
        // These listeners last as long as the runtime.
        let follow = |feed: &Arc<Self>| {
            let feed: Weak<Self> = Arc::downgrade(feed);
            move |bot_id: &str| {
                if let Some(feed) = feed.upgrade() {
                    feed.changed(Some(bot_id));
                }
            }
        };
        drop(runtime.tool_ctx.state_changes.subscribe(Arc::new(follow(&feed))));
        drop(runtime.services.subscribe_settings_changes(follow(&feed)));
        drop(runtime.app_service.on_access_change(Arc::new(follow(&feed))));
        // A Bot's memory and computer are no part of its row, so its signals stay as they are.
        let touched = |feed: &Arc<Self>| {
            let feed: Weak<Self> = Arc::downgrade(feed);
            move || {
                if let Some(feed) = feed.upgrade() {
                    feed.wake();
                }
            }
        };
        let memory = touched(&feed);
        runtime.memory.on_changed(Arc::new(move |_| memory()));
        if runtime.bot_computers.supported() {
            let computers = touched(&feed);
            drop(runtime.bot_computers.host().on_change(Arc::new(move |_| computers())));
        }
        let attention = follow(&feed);
        drop(runtime.services.subscribe_attention(move |_, payload| attention(&payload.bot_id)));
        feed
    }

    /// Where a change is told to the host feed.
    pub fn on_change(&self, wake: FeedWake) {
        *self.wake.lock().unwrap_or_else(PoisonError::into_inner) = Some(wake);
    }

    /// One Bot changed; with no Bot, any of them may have.
    pub fn changed(&self, bot_id: Option<&str>) {
        self.signals.invalidate(bot_id);
        self.wake();
    }

    fn wake(&self) {
        let wake = self.wake.lock().unwrap_or_else(PoisonError::into_inner).clone();
        if let Some(wake) = wake {
            wake();
        }
    }

    /// The rows the next feed refresh sends.
    pub async fn rows(&self) -> HostResult<RemoteBotRows> {
        let list = self.bots.list().await?;
        let bots = list.get("bots").and_then(Value::as_array).cloned().unwrap_or_default();
        let ids: Vec<String> =
            bots.iter().filter_map(|bot| bot.get("id").and_then(Value::as_str).map(str::to_owned)).collect();
        let signals = self.signals.signals(&ids).await;
        let rows = |handoffs: bool| {
            bots.iter()
                .map(|bot| {
                    // The open card count is a phone's field; the feed's rows don't carry it.
                    let shown = project_bot_summary_for_audience(bot, BotHandoffAudience { handoffs });
                    let mut row = project_bot_summary_issues_for_audience(&shown, false);
                    let id = bot.get("id").and_then(Value::as_str).unwrap_or_default();
                    if let (Value::Object(row), Some(live)) = (&mut row, signals.get(id)) {
                        for (key, value) in live.iter() {
                            row.insert(key.to_owned(), value.clone());
                        }
                    }
                    row
                })
                .collect()
        };
        Ok(RemoteBotRows { legacy: rows(false), handoffs: rows(true) })
    }
}
