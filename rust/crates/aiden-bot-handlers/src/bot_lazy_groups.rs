//! Platform-gated Bot IPC lazy groups and startup orchestration.
//! Port of `main/handlers/bot-lazy-groups.ts` and `main/services/bot-startup-core.ts`.

use std::future::Future;

use aiden_core::HostCapabilities;
use aiden_profile::capabilities::host_platform_capabilities;

/// `BOT_ROUTINE_CHANNELS`.
pub const BOT_ROUTINE_CHANNELS: &[&str] = &[
    "bots:routines:list",
    "bots:routines:create",
    "bots:routines:update",
    "bots:routines:delete",
    "bots:routines:runNow",
    "bots:routineProposals:respond",
];

/// `BOT_COMPUTER_CHANNELS`.
pub const BOT_COMPUTER_CHANNELS: &[&str] = &[
    "botComputers:status",
    "botComputers:setUp",
    "botComputers:updateBase",
    "botComputers:cancelSetUp",
    "botComputers:setUpElementControl",
    "botComputers:checkPermissions",
    "botComputers:skipPermissions",
    "botComputers:baseViewerGrant",
    "botComputers:removeEverything",
    "botComputers:updateSettings",
    "botComputers:give",
    "botComputers:reset",
    "botComputers:remove",
    "botComputers:stop",
    "botComputers:viewerGrant",
    "botComputers:takeOver",
    "botComputers:giveBack",
    "botComputers:pointer",
];

/// `BOT_CHANNELS`.
pub const BOT_CHANNELS: &[&str] = &[
    "bots:getAccessNotice",
    "bots:acknowledgeAccessNotice",
    "bots:acceptFirstBotAccess",
    "bots:create",
    "bots:getCapabilityCatalog",
    "bots:getModelThinkingLevels",
    "bots:getBotAccess",
    "bots:updateBotAccess",
    "bots:list",
    "bots:get",
    "bots:getCanonicalPhoto",
    "bots:sessionState",
    "bots:send",
    "bots:resume",
    "bots:dismiss",
    "bots:pause",
    "bots:unpause",
    "bots:withdraw",
    "bots:stop",
    "bots:createFromPreset",
    "bots:createFirst",
    "bots:presetBots",
    "bots:introduce",
    "bots:connections:grant",
    "bots:connections:dismiss",
    "bots:photo:set",
    "bots:photo:remove",
    "bots:live:subscribe",
    "bots:live:unsubscribe",
    "bots:live:summary",
    "bots:approve",
    "bots:pendingApprovals",
    "bots:answerQuestion",
    "bots:answerAccessRequest",
    "bots:plans:respond",
    "bots:answerHandoff",
    "bots:openHandoff",
    "bots:issues:act",
    "bots:issues:list",
    "bots:connectorWatches:list",
    "bots:connectorWatches:discoverSources",
    "bots:connectorWatches:create",
    "bots:connectorWatches:update",
    "bots:connectorWatches:setEnabled",
    "bots:connectorWatches:remove",
    "bots:connectorWatches:testCheck",
    "bots:connectorWatches:runNow",
    "bots:openWork:snapshot",
    "bots:openWork:mutate",
    "bots:openWork:evidence",
    "bots:pendingChanges:retired",
    "bots:routineModels:read",
    "bots:routineModels:catalog",
    "bots:routineModels:runs",
    "bots:routineModels:save",
    "bots:routineModels:resumeStatus",
    "bots:routineModels:directory",
    "bots:peers:settings",
    "bots:peers:catalog",
    "bots:peers:mutate",
    "bots:peers:exchanges",
    "bots:peers:exchange",
    "bots:peers:stop",
    "bots:peers:evidence",
    "bots:eventRoutines:list",
    "bots:eventRoutines:create",
    "bots:eventRoutines:update",
    "bots:eventRoutines:remove",
    "bots:eventRoutines:rotateLink",
    "bots:skillProposals:respond",
    "bots:settingsChanges:respond",
    "bots:learning:get",
    "bots:learning:undo",
    "bots:learning:undoInChat",
    "bots:lessons:respond",
    "bots:lessons:remove",
    "bots:health:report",
    "bots:health:check",
    "bots:memory:get",
    "bots:memory:edit",
    "bots:rules:get",
    "bots:rules:update",
    "bots:files:list",
    "bots:files:read",
    "bots:files:readImage",
    "bots:files:reveal",
    "bots:browser:workspace",
    "bots:delete",
    "bots:update",
    "bots:getTelegramBinding",
    "bots:listTelegramTargets",
    "bots:bindTelegram",
    "bots:unbindTelegram",
    "bots:chatPlaces",
    "bots:setChatPlaces",
    "bots:startedChats",
    "bots:stopStartedChat",
];

/// `BOT_BUBBLE_CHANNELS`.
pub const BOT_BUBBLE_CHANNELS: &[&str] = &[
    "bots:bubbles:state",
    "bots:bubbles:bubble",
    "bots:bubbles:close",
    "bots:bubbles:open",
    "bots:bubbles:move",
    "bots:bubbles:bringBack",
    "bots:bubbles:forgetRecent",
    "bots:bubbles:setInteractive",
    "bots:bubbles:setDragging",
    "bots:bubbles:transitionShown",
    "bots:bubbles:overlayInfo",
];

/// Minimal host capability flags governing Bot surface registration.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotPlatformCapabilities {
    pub bots: bool,
    pub bot_computers: bool,
}

impl BotPlatformCapabilities {
    /// Mirrors `hostPlatformCapabilities(platform, arch)` for Bot surfaces.
    pub fn for_host(platform: &str, arch: &str) -> Self {
        Self::from(host_platform_capabilities(platform, arch))
    }
}

impl From<HostCapabilities> for BotPlatformCapabilities {
    fn from(host: HostCapabilities) -> Self {
        Self { bots: host.bots, bot_computers: host.bot_computers }
    }
}

/// A named lazy IPC group registered for a Bot surface.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredBotGroup {
    pub name: &'static str,
    pub channels: &'static [&'static str],
}

/// Registers Bot IPC lazy groups only on platforms whose main-owned host policy supports them.
pub fn register_bot_surface_lazy_groups(capabilities: BotPlatformCapabilities) -> Vec<RegisteredBotGroup> {
    let mut groups = Vec::new();
    if capabilities.bots {
        groups.push(RegisteredBotGroup { name: "bot-routines", channels: BOT_ROUTINE_CHANNELS });
        groups.push(RegisteredBotGroup { name: "bots", channels: BOT_CHANNELS });
        groups.push(RegisteredBotGroup { name: "bot-bubbles", channels: BOT_BUBBLE_CHANNELS });
    }
    if capabilities.bot_computers {
        groups.push(RegisteredBotGroup { name: "bot-computers", channels: BOT_COMPUTER_CHANNELS });
    }
    groups
}

/// Flatten all registered channels in registration order.
pub fn collect_bot_surface_channels(capabilities: BotPlatformCapabilities) -> Vec<&'static str> {
    register_bot_surface_lazy_groups(capabilities).into_iter().flat_map(|g| g.channels.iter().copied()).collect()
}

/// Outcome of `start_bot_application`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotStartupOutcome {
    Started,
    Failed,
    Unsupported,
}

/// Logged when Bot storage/keyring fails during launch.
pub const BOT_STARTUP_FAILURE_MESSAGE: &str =
    "Bot storage could not be restored safely; the rest of Aiden will remain available for repair.";

/// Starts the Bot application during app launch without ever blocking it.
pub async fn start_bot_application<F, Fut>(
    supported: bool,
    initialize: F,
    mut track_connection_setup_focus: impl FnMut() -> Result<(), String>,
    mut log_error: impl FnMut(&str, &str),
) -> BotStartupOutcome
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), String>>,
{
    if !supported {
        return BotStartupOutcome::Unsupported;
    }
    let mut outcome = BotStartupOutcome::Started;
    if let Err(err) = initialize().await {
        log_error(BOT_STARTUP_FAILURE_MESSAGE, &err);
        outcome = BotStartupOutcome::Failed;
    }
    if let Err(err) = track_connection_setup_focus() {
        log_error("Connection setup focus tracking could not start.", &err);
    }
    outcome
}

/// Launch order for Bot identity/migration and chat-scoped startup reconciliation.
///
/// Bot storage initialization (including the migration seal) settles before chat reconciliation
/// reads the full chat index, matching `main/index.ts`; reconciliation still runs when Bot startup
/// fails or the host does not support Bots, just as the launch path continues afterwards.
pub async fn start_bot_application_then_reconcile<F, Fut, R, RF, RFut>(
    supported: bool,
    initialize: F,
    track_connection_setup_focus: impl FnMut() -> Result<(), String>,
    log_error: impl FnMut(&str, &str),
    reconcile: RF,
) -> (BotStartupOutcome, Result<R, String>)
where
    F: FnOnce() -> Fut,
    Fut: Future<Output = Result<(), String>>,
    RF: FnOnce() -> RFut,
    RFut: Future<Output = Result<R, String>>,
{
    let outcome = start_bot_application(supported, initialize, track_connection_setup_focus, log_error).await;
    let reconciled = reconcile().await;
    (outcome, reconciled)
}
