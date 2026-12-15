//! IPC handler registry for all 18 `botComputers:*` channels (`main/handlers/bot-computers.ts`).

use async_trait::async_trait;
use regex::Regex;
use serde_json::{Value, json};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Duration;

use crate::control::BotComputerControlRegistry;
use crate::host::BotComputerHostService;
use crate::sessions::BotComputerSessionsRegistry;
use crate::shared::{
    BOT_COMPUTERS_CHANGED_CHANNEL, BotComputerPointer, BotComputerRunState, BotComputerStatus, BotComputerViewerGrant,
    BotComputerViewerRequest, BotComputersSettings, BotComputersSettingsPatch, BotComputersStatus, channels,
    parse_bot_computer_viewer_request, parse_bot_computers_settings_patch,
};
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
    async fn reset(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError>;
    async fn delete_for_bot(&self, bot_id: &str) -> Result<(), BotComputerError>;
    async fn stop(&self, bot_id: &str, reason: BotComputerStopReason) -> Result<(), BotComputerError>;
    async fn computer(&self, bot_id: &str) -> Option<BotComputerStatus>;
    async fn set_up_element_control(&self) -> Result<(), BotComputerError>;
    fn check_permissions(&self);
    fn skip_permissions(&self);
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
    async fn reset(&self, bot_id: &str) -> Result<BotComputerStatus, BotComputerError> {
        BotComputerHostService::reset(self, bot_id).await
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
    async fn set_up_element_control(&self) -> Result<(), BotComputerError> {
        BotComputerHostService::set_up_element_control(self).await
    }
    fn check_permissions(&self) {
        BotComputerHostService::check_permissions(self);
    }
    fn skip_permissions(&self) {
        BotComputerHostService::skip_permissions(self);
    }
    fn on_change(&self, listener: Arc<dyn Fn(Option<&str>) + Send + Sync>) -> Box<dyn FnOnce() + Send> {
        Box::new(BotComputerHostService::on_change(self, listener))
    }
}

/// Viewer grant port (`Pick<BotComputerViewer, "grant" | "grantBase">`).
#[async_trait]
pub trait HandlersViewerPort: Send + Sync {
    async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<crate::bounded_process::CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError>;
    async fn grant_base(&self) -> Result<BotComputerViewerGrant, BotComputerError>;
}

#[async_trait]
impl HandlersViewerPort for crate::viewer_main::BotComputerViewer {
    async fn grant(
        &self,
        bot_id: &str,
        start: bool,
        cancel: Option<crate::bounded_process::CancelToken>,
    ) -> Result<BotComputerViewerGrant, BotComputerError> {
        crate::viewer_main::BotComputerViewer::grant(self, bot_id, start, cancel).await
    }
    async fn grant_base(&self) -> Result<BotComputerViewerGrant, BotComputerError> {
        crate::viewer_main::BotComputerViewer::grant_base(self).await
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

/// All 18 `botComputers:*` IPC channel names in deterministic order.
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
    channels::SET_UP_ELEMENT_CONTROL,
    channels::CHECK_PERMISSIONS,
    channels::SKIP_PERMISSIONS,
    channels::BASE_VIEWER_GRANT,
];

/// The status says how setup ended; the log says why, as in TS.
fn log_failure(what: &str, message: &str) {
    eprintln!("bot-computers: {what} {message}");
}

/// Dispatcher implementing `registerBotComputerHandlers`.
pub struct BotComputerHandlers {
    host: Arc<dyn HandlersHostPort>,
    viewer: Arc<dyn HandlersViewerPort>,
    control: BotComputerControlRegistry,
    sessions: Arc<dyn LastPointerPort>,
    bot_exists: Arc<dyn BotExistsLookup>,
    _keep_unsub: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl BotComputerHandlers {
    pub fn new(
        host: Arc<dyn HandlersHostPort>,
        viewer: Arc<dyn HandlersViewerPort>,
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
            crate::host::spawn_detached(async move {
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
        let status = self.host.status().await.map_err(|e| e.message)?;
        serde_json::to_value(status).map_err(|e| e.to_string())
    }

    /// Invoke one `botComputers:*` IPC channel (`handle`). `sender_gone` is the invoking window.
    pub async fn invoke(
        &self,
        channel: &str,
        args: &[Value],
        sender_gone: Option<&dyn SenderGone>,
    ) -> Result<Value, String> {
        match channel {
            channels::STATUS => self.json_status().await,
            channels::SET_UP => {
                let host = Arc::clone(&self.host);
                tokio::spawn(async move {
                    if let Err(error) = host.set_up().await {
                        log_failure("Setting up Bot computers did not finish.", &error.message);
                    }
                });
                tokio::task::yield_now().await;
                self.json_status().await
            }
            channels::UPDATE_BASE => {
                let host = Arc::clone(&self.host);
                tokio::spawn(async move {
                    if let Err(error) = host.update_base().await {
                        log_failure("Updating the base computer did not finish.", &error.message);
                    }
                });
                tokio::task::yield_now().await;
                self.json_status().await
            }
            channels::CANCEL_SET_UP => {
                self.host.cancel_set_up();
                Ok(Value::Null)
            }
            channels::SET_UP_ELEMENT_CONTROL => {
                let host = Arc::clone(&self.host);
                tokio::spawn(async move {
                    if let Err(error) = host.set_up_element_control().await {
                        log_failure("Setting up element control did not finish.", &error.message);
                    }
                });
                tokio::task::yield_now().await;
                self.json_status().await
            }
            channels::CHECK_PERMISSIONS => {
                self.host.check_permissions();
                Ok(Value::Null)
            }
            channels::SKIP_PERMISSIONS => {
                self.host.skip_permissions();
                Ok(Value::Null)
            }
            channels::BASE_VIEWER_GRANT => {
                let grant = self.viewer.grant_base().await.map_err(|e| e.message)?;
                serde_json::to_value(grant).map_err(|e| e.to_string())
            }
            channels::REMOVE_EVERYTHING => {
                self.host.remove_everything().await.map_err(|e| e.message)?;
                self.json_status().await
            }
            channels::UPDATE_SETTINGS => {
                let raw = args.first().cloned().unwrap_or(Value::Null);
                let patch = parse_bot_computers_settings_patch(&raw)?;
                let updated = self.host.update_settings(patch).await.map_err(|e| e.message)?;
                serde_json::to_value(updated).map_err(|e| e.to_string())
            }
            channels::GIVE => {
                let id = self.known_bot(args.first()).await?;
                let status = self.host.give(&id).await.map_err(|e| e.message)?;
                serde_json::to_value(status).map_err(|e| e.to_string())
            }
            channels::RESET => {
                let id = self.known_bot(args.first()).await?;
                let status = self.host.reset(&id).await.map_err(|e| e.message)?;
                serde_json::to_value(status).map_err(|e| e.to_string())
            }
            channels::REMOVE => {
                let id = parse_bot_id(args.first())?;
                self.host.delete_for_bot(&id).await.map_err(|e| e.message)?;
                Ok(Value::Null)
            }
            channels::STOP => {
                let id = parse_bot_id(args.first())?;
                self.host.stop(&id, BotComputerStopReason::Person).await.map_err(|e| e.message)?;
                Ok(Value::Null)
            }
            channels::VIEWER_GRANT => {
                let id = self.known_bot(args.first()).await?;
                let request: BotComputerViewerRequest = parse_bot_computer_viewer_request(args.get(1))?;
                let token = crate::bounded_process::CancelToken::new();
                let unsubscribe = sender_gone.map(|sender| {
                    let token = token.clone();
                    sender.on_gone(Arc::new(move || token.cancel()))
                });
                let result = self.viewer.grant(&id, request.start, Some(token)).await.map_err(|e| e.message);
                if let Some(unsubscribe) = unsubscribe {
                    unsubscribe();
                }
                let grant = result?;
                serde_json::to_value(grant).map_err(|e| e.to_string())
            }
            channels::TAKE_OVER => {
                let id = self.known_bot(args.first()).await?;
                let comp = self.computer_of(&id).await?;
                if comp.state != BotComputerRunState::Running {
                    return Err("This Bot's computer isn't running.".to_owned());
                }
                self.control.take_over(&id, BotComputerTakeOverSource::Viewer);
                serde_json::to_value(self.computer_of(&id).await?).map_err(|e| e.to_string())
            }
            channels::GIVE_BACK => {
                let id = self.known_bot(args.first()).await?;
                let _ = self.computer_of(&id).await?;
                self.control.give_back(&id);
                serde_json::to_value(self.computer_of(&id).await?).map_err(|e| e.to_string())
            }
            channels::POINTER => {
                let id = parse_bot_id(args.first())?;
                match self.sessions.last_pointer(&id) {
                    Some(ptr) => serde_json::to_value(ptr).map_err(|e| e.to_string()),
                    None => Ok(json!(null)),
                }
            }
            other => Err(format!("Unknown Bot computers channel: {other}")),
        }
    }
}
