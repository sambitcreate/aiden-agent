//! IPC handler registry for the `botComputers:*` channels (`main/handlers/bot-computers.ts`).

use async_trait::async_trait;
use regex::Regex;
use serde::Serialize;
use serde_json::Value;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use crate::bounded_process::CancelToken;
use crate::control::BotComputerControlRegistry;
use crate::linux::host::{BotComputerHostService, DeleteComputerOptions, spawn_detached};
use crate::linux::sessions::BotComputerSessionsRegistry;
use crate::linux::shared::{
    BOT_COMPUTERS_CHANGED_CHANNEL, BotComputerAssignTarget, BotComputerPointer, BotComputerRunState, BotComputerStatus,
    BotComputerViewerGrant, BotComputerVmStatus, BotComputersSettings, BotComputersSettingsPatch, BotComputersStatus,
    channels, parse_bot_computer_assign_target, parse_bot_computer_force, parse_bot_computer_id,
    parse_bot_computer_name, parse_bot_computer_viewer_request, parse_bot_computers_settings_patch,
};
use crate::linux::viewer_hub::ViewerGrantHost;
use crate::types::{BotComputerError, BotComputerStopReason, BotComputerTakeOverSource};

static BOT_ID_RE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._:-]{1,160}$").expect("bot id regex"));

/// Validate a Bot id (`parseBotId`).
pub fn parse_bot_id(value: Option<&Value>) -> Result<String, String> {
    let s = value.and_then(Value::as_str).ok_or_else(|| "Invalid bot id.".to_owned())?;
    if !BOT_ID_RE.is_match(s) {
        return Err("Invalid bot id.".to_owned());
    }
    Ok(s.to_owned())
}

/// Bot existence lookup injected into [`BotComputerHandlers`].
#[async_trait]
pub trait BotExistsLookup: Send + Sync {
    async fn bot_exists(&self, bot_id: &str) -> bool;
}

/// Broadcast sink for `botComputers:changed` coalesced status updates.
pub trait StatusBroadcaster: Send + Sync {
    fn broadcast(&self, channel: &str, payload: Value);
}

/// The window that invoked a viewer grant; aborting it cancels the grant (`onSenderGone`).
pub trait SenderGone: Send + Sync {
    fn on_gone(&self, listener: Arc<dyn Fn() + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

/// Host port the handlers use (`Pick<BotComputerHost, ...>` in `main/handlers/bot-computers.ts`).
#[async_trait]
pub trait HandlersHostPort: Send + Sync {
    async fn status(&self) -> Result<BotComputersStatus, BotComputerError>;
    async fn set_up(&self) -> Result<(), BotComputerError>;
    fn cancel_set_up(&self);
    async fn update_base(&self) -> Result<(), BotComputerError>;
    async fn remove_everything(&self) -> Result<(), BotComputerError>;
    async fn update_settings(&self, patch: BotComputersSettingsPatch)
    -> Result<BotComputersSettings, BotComputerError>;
    async fn give(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError>;
    async fn reset(&self, bot_id: &str, force: bool) -> Result<BotComputerStatus, BotComputerError>;
    async fn delete_for_bot(&self, bot_id: &str) -> Result<(), BotComputerError>;
    async fn stop(&self, bot_id: &str, reason: BotComputerStopReason) -> Result<(), BotComputerError>;
    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus>;
    async fn assign_computer(
        &self,
        bot_id: &str,
        target: BotComputerAssignTarget,
    ) -> Result<BotComputerStatus, BotComputerError>;
    async fn create_computer(&self, name: Option<&str>) -> Result<BotComputerVmStatus, BotComputerError>;
    async fn rename_computer(&self, computer_id: &str, name: &str) -> Result<BotComputerVmStatus, BotComputerError>;
    async fn delete_computer(&self, computer_id: &str, force: bool) -> Result<(), BotComputerError>;
    async fn reset_computer(&self, computer_id: &str, force: bool) -> Result<BotComputerVmStatus, BotComputerError>;
    async fn dismiss_migration_notice(&self) -> Result<(), BotComputerError>;
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send>;
}

#[async_trait]
impl HandlersHostPort for BotComputerHostService {
    async fn status(&self) -> Result<BotComputersStatus, BotComputerError> {
        BotComputerHostService::status(self).await
    }
    async fn set_up(&self) -> Result<(), BotComputerError> {
        BotComputerHostService::set_up(self).await
    }
    fn cancel_set_up(&self) {
        BotComputerHostService::cancel_set_up(self);
    }
    async fn update_base(&self) -> Result<(), BotComputerError> {
        BotComputerHostService::update_base(self).await
    }
    async fn remove_everything(&self) -> Result<(), BotComputerError> {
        BotComputerHostService::remove_everything(self).await
    }
    async fn update_settings(
        &self,
        patch: BotComputersSettingsPatch,
    ) -> Result<BotComputersSettings, BotComputerError> {
        BotComputerHostService::update_settings(self, patch).await
    }
    async fn give(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError> {
        BotComputerHostService::give(self, bot_id).await
    }
    async fn reset(&self, bot_id: &str, force: bool) -> Result<BotComputerStatus, BotComputerError> {
        BotComputerHostService::reset(self, bot_id, force).await
    }
    async fn delete_for_bot(&self, bot_id: &str) -> Result<(), BotComputerError> {
        BotComputerHostService::delete_for_bot(self, bot_id).await
    }
    async fn stop(&self, bot_id: &str, reason: BotComputerStopReason) -> Result<(), BotComputerError> {
        BotComputerHostService::stop(self, bot_id, reason).await
    }
    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus> {
        BotComputerHostService::computer(self, bot_id).await
    }
    async fn assign_computer(
        &self,
        bot_id: &str,
        target: BotComputerAssignTarget,
    ) -> Result<BotComputerStatus, BotComputerError> {
        BotComputerHostService::assign_computer(self, bot_id, target).await
    }
    async fn create_computer(&self, name: Option<&str>) -> Result<BotComputerVmStatus, BotComputerError> {
        BotComputerHostService::create_computer(self, name).await
    }
    async fn rename_computer(&self, computer_id: &str, name: &str) -> Result<BotComputerVmStatus, BotComputerError> {
        BotComputerHostService::rename_computer(self, computer_id, name).await
    }
    async fn delete_computer(&self, computer_id: &str, force: bool) -> Result<(), BotComputerError> {
        let options = DeleteComputerOptions { force, creation_token: None };
        BotComputerHostService::delete_computer(self, computer_id, options).await
    }
    async fn reset_computer(&self, computer_id: &str, force: bool) -> Result<BotComputerVmStatus, BotComputerError> {
        BotComputerHostService::reset_computer(self, computer_id, force).await
    }
    async fn dismiss_migration_notice(&self) -> Result<(), BotComputerError> {
        BotComputerHostService::dismiss_migration_notice(self).await
    }
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(BotComputerHostService::on_change(self, listener))
    }
}

/// Last-pointer port (`Pick<BotComputerSessions, "lastPointer">`).
pub trait LastPointerPort: Send + Sync {
    fn last_pointer(&self, bot_id: &str) -> Option<BotComputerPointer>;
}

impl LastPointerPort for BotComputerSessionsRegistry {
    fn last_pointer(&self, bot_id: &str) -> Option<BotComputerPointer> {
        BotComputerSessionsRegistry::last_pointer(self, bot_id)
    }
}

/// Every `botComputers:*` IPC channel name in deterministic order.
pub const ALL_BOT_COMPUTER_CHANNELS: &[&str] = &[
    channels::STATUS,
    channels::SET_UP,
    channels::CANCEL_SET_UP,
    channels::UPDATE_BASE,
    channels::REMOVE_EVERYTHING,
    channels::UPDATE_SETTINGS,
    channels::GIVE,
    channels::RESET,
    channels::REMOVE,
    channels::STOP,
    channels::VIEWER_GRANT,
    channels::TAKE_OVER,
    channels::GIVE_BACK,
    channels::POINTER,
    channels::DISMISS_MIGRATION_NOTICE,
    channels::ASSIGN_COMPUTER,
    channels::CREATE_COMPUTER,
    channels::RENAME_COMPUTER,
    channels::DELETE_COMPUTER,
    channels::RESET_COMPUTER,
];

/// The status says how setup ended; the log says why, as in TS.
fn log_failure(what: &str, message: &str) {
    eprintln!("bot-computers: {what} {message}");
}

/// Dispatcher implementing `registerBotComputerHandlers`.
pub struct BotComputerHandlers {
    host: Arc<dyn HandlersHostPort>,
    viewer: Arc<dyn ViewerGrantHost>,
    control: BotComputerControlRegistry,
    sessions: Arc<dyn LastPointerPort>,
    bot_exists: Arc<dyn BotExistsLookup>,
    _keep_unsub: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl BotComputerHandlers {
    pub fn new(
        host: Arc<dyn HandlersHostPort>,
        viewer: Arc<dyn ViewerGrantHost>,
        control: BotComputerControlRegistry,
        sessions: Arc<dyn LastPointerPort>,
        bot_exists: Arc<dyn BotExistsLookup>,
        broadcaster: Arc<dyn StatusBroadcaster>,
        coalesce_ms: u64,
    ) -> Self {
        let pending = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let host_bg = Arc::clone(&host);
        let unsubscribe = host.on_change(Arc::new(move |_| {
            if pending.swap(true, std::sync::atomic::Ordering::SeqCst) {
                return;
            }
            let pending_bg = Arc::clone(&pending);
            let host_call = Arc::clone(&host_bg);
            let bcast = Arc::clone(&broadcaster);
            spawn_detached(async move {
                tokio::time::sleep(Duration::from_millis(coalesce_ms)).await;
                pending_bg.store(false, std::sync::atomic::Ordering::SeqCst);
                if let Ok(status) = host_call.status().await
                    && let Ok(val) = serde_json::to_value(status)
                {
                    bcast.broadcast(BOT_COMPUTERS_CHANGED_CHANNEL, val);
                }
            });
        }));
        Self { host, viewer, control, sessions, bot_exists, _keep_unsub: Mutex::new(Some(unsubscribe)) }
    }

    /// Every channel this dispatcher handles.
    pub fn registered_channels(&self) -> &'static [&'static str] {
        ALL_BOT_COMPUTER_CHANNELS
    }

    async fn known_bot(&self, raw: Option<&Value>) -> Result<String, String> {
        let id = parse_bot_id(raw)?;
        if !self.bot_exists.bot_exists(&id).await {
            return Err("This Bot no longer exists.".to_owned());
        }
        Ok(id)
    }

    async fn computer_of(&self, bot_id: &str) -> Result<BotComputerStatus, String> {
        self.host.computer(bot_id).await.ok_or_else(|| "This Bot doesn't have a computer.".to_owned())
    }

    async fn json_status(&self) -> Result<Value, String> {
        answer(self.host.status().await)
    }

    /// Start something long: the answer is how it stands now, and changes are broadcast.
    async fn start<F>(
        &self,
        what: &'static str,
        work: impl FnOnce(Arc<dyn HandlersHostPort>) -> F,
    ) -> Result<Value, String>
    where
        F: Future<Output = Result<(), BotComputerError>> + Send + 'static,
    {
        let work = work(Arc::clone(&self.host));
        tokio::spawn(async move {
            if let Err(error) = work.await {
                log_failure(what, &error.message);
            }
        });
        tokio::task::yield_now().await;
        self.json_status().await
    }

    async fn viewer_grant(&self, args: &[Value], sender_gone: Option<&dyn SenderGone>) -> Result<Value, String> {
        let id = self.known_bot(args.first()).await?;
        let request = parse_bot_computer_viewer_request(args.get(1))?;
        // A start the asking window no longer waits for is cancelled, unless another caller still wants it.
        let token = CancelToken::new();
        let unsubscribe = sender_gone.map(|sender| {
            let token = token.clone();
            sender.on_gone(Arc::new(move || token.cancel()))
        });
        let granted = self.viewer.grant(&id, request.start, Some(token)).await;
        if let Some(unsubscribe) = unsubscribe {
            unsubscribe();
        }
        answer(granted)
    }

    /// Invoke one `botComputers:*` IPC channel (`handle`). `sender_gone` is the invoking window.
    pub async fn invoke(
        &self,
        channel: &str,
        args: &[Value],
        sender_gone: Option<&dyn SenderGone>,
    ) -> Result<Value, String> {
        let first = args.first();
        let second = args.get(1);
        match channel {
            channels::STATUS => self.json_status().await,
            channels::SET_UP => {
                self.start("Setting up Bot computers did not finish.", |host| async move { host.set_up().await }).await
            }
            channels::UPDATE_BASE => {
                self.start("Updating the base computer did not finish.", |host| async move { host.update_base().await })
                    .await
            }
            channels::CANCEL_SET_UP => {
                self.host.cancel_set_up();
                Ok(Value::Null)
            }
            channels::DISMISS_MIGRATION_NOTICE => {
                self.host.dismiss_migration_notice().await.map_err(|e| e.message)?;
                self.json_status().await
            }
            channels::REMOVE_EVERYTHING => {
                self.host.remove_everything().await.map_err(|e| e.message)?;
                self.json_status().await
            }
            channels::UPDATE_SETTINGS => {
                let limit = self.host.status().await.map_err(|e| e.message)?.requirements.max_running_limit;
                let patch = parse_bot_computers_settings_patch(first.unwrap_or(&Value::Null), limit)?;
                answer(self.host.update_settings(patch).await)
            }
            channels::GIVE => {
                let id = self.known_bot(first).await?;
                answer(self.host.give(&id).await)
            }
            channels::RESET => {
                let force = parse_bot_computer_force("Reset", second)?;
                let id = self.known_bot(first).await?;
                answer(self.host.reset(&id, force).await)
            }
            // Allowed for a Bot that is already gone: it is the cleanup.
            channels::REMOVE => answer(self.host.delete_for_bot(&parse_bot_id(first)?).await),
            channels::STOP => answer(self.host.stop(&parse_bot_id(first)?, BotComputerStopReason::Person).await),
            channels::ASSIGN_COMPUTER => {
                let target = parse_bot_computer_assign_target(second.unwrap_or(&Value::Null))?;
                let id = self.known_bot(first).await?;
                answer(self.host.assign_computer(&id, target).await)
            }
            channels::CREATE_COMPUTER => {
                let name = first.filter(|name| !name.is_null()).map(|name| computer_name(Some(name))).transpose()?;
                answer(self.host.create_computer(name.as_deref()).await)
            }
            channels::RENAME_COMPUTER => {
                let id = computer_id(first)?;
                answer(self.host.rename_computer(&id, &computer_name(second)?).await)
            }
            channels::DELETE_COMPUTER => {
                let id = computer_id(first)?;
                answer(self.host.delete_computer(&id, parse_bot_computer_force("Delete", second)?).await)
            }
            channels::RESET_COMPUTER => {
                let id = computer_id(first)?;
                answer(self.host.reset_computer(&id, parse_bot_computer_force("Reset", second)?).await)
            }
            channels::VIEWER_GRANT => self.viewer_grant(args, sender_gone).await,
            channels::TAKE_OVER => {
                let id = self.known_bot(first).await?;
                // Taking over a stopped one would keep the Bot waiting for a Give back the tab doesn't offer.
                if self.computer_of(&id).await?.state != BotComputerRunState::Running {
                    return Err("This Bot's computer isn't running.".to_owned());
                }
                self.control.take_over(&id, BotComputerTakeOverSource::Viewer);
                json(self.computer_of(&id).await?)
            }
            channels::GIVE_BACK => {
                let id = self.known_bot(first).await?;
                self.computer_of(&id).await?;
                self.control.give_back(&id);
                json(self.computer_of(&id).await?)
            }
            channels::POINTER => json(self.sessions.last_pointer(&parse_bot_id(first)?)),
            other => Err(format!("Unknown Bot computers channel: {other}")),
        }
    }
}

fn json(value: impl Serialize) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|error| error.to_string())
}

fn answer(result: Result<impl Serialize, BotComputerError>) -> Result<Value, String> {
    json(result.map_err(|error| error.message)?)
}

fn computer_id(value: Option<&Value>) -> Result<String, String> {
    parse_bot_computer_id(value.and_then(Value::as_str).unwrap_or_default())
}

fn computer_name(value: Option<&Value>) -> Result<String, String> {
    parse_bot_computer_name(value.and_then(Value::as_str).unwrap_or_default())
}
