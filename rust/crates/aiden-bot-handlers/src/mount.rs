//! Unified desktop mount surface (`BotHandlers`) for `aiden-desktop`.
//!
//! Bundles the IPC `BotHandlerRegistry`, `BotLiveHandlers` and `BotBubbleHandlers` behind one typed
//! entrypoint. It covers the channels its `with_*` methods register, which is not all of
//! `BOT_CHANNELS`: [`BotHandlers::unregistered_channels`] lists what the host still owes.
//!
//! TS runs every Bot mutation through one `botMutationGate`. Here there are two: the synchronous
//! `BotMutationGate` of `BotApplicationService` (a clone is the same gate, so a host can share it) and
//! the [`AsyncBotMutationGate`] held here, for work that awaits. They do not exclude each other: a
//! host must take this one around the Bot application service's mutations too.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_bot_routine_events::store::BotEventRoutineStore;
use aiden_bot_runtime::bot_approvals::BotApprovals;
use aiden_bot_runtime::bot_handoffs::BotHandoffs;
use aiden_bot_runtime::bot_questions::BotQuestions;
use aiden_bots::memory::service::BotMemoryService;
use aiden_bots::plans::BotPlans;
use aiden_bots::rules::store::BotRuleStore;
use aiden_json::Value;
use tokio::sync::Mutex as AsyncMutex;

/// `BotMutationGate` for operations that await: the lane is held until the operation settles.
#[derive(Default)]
pub struct AsyncBotMutationGate {
    lanes: Mutex<HashMap<String, Arc<AsyncMutex<()>>>>,
}

impl AsyncBotMutationGate {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn run<T, F, Fut>(&self, bot_id: &str, operation: F) -> T
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = T>,
    {
        let _guard = self.enter(bot_id).await;
        operation().await
    }

    /// Waits for every earlier change of `bot_id`; the next one waits until the guard is dropped.
    pub async fn enter(&self, bot_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let lane = {
            let mut map = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
            map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))).clone()
        };
        lane.lock_owned().await
    }
}

use crate::bot_access::{BotAccessHandlerDeps, register_bot_access_handlers};
use crate::bot_access_requests::{BotAccessRequestHandlerPort, register_bot_access_request_handlers};
use crate::bot_approvals::register_bot_approval_decision_handler;
use crate::bot_browser::{BotBrowserHandlerPort, register_bot_browser_handlers};
use crate::bot_bubbles::{BotBubbleHandlers, BotBubbleServicePort, BotBubbleWindowPort};
use crate::bot_connector_watches::{BotConnectorWatchServiceFactory, register_bot_connector_watch_registry_handlers};
use crate::bot_event_routines::{BotEventRoutineHostPort, register_bot_event_routine_handlers};
use crate::bot_files::{BotFileHandlerPort, register_bot_file_handlers};
use crate::bot_handoffs::{BotHandoffOpenPort, register_bot_handoff_handlers};
use crate::bot_health::{BotHealthHandlerPort, register_bot_health_handlers};
use crate::bot_issues::{BotIssueHandlerPort, register_bot_issue_handlers};
use crate::bot_lazy_groups::{
    BOT_BUBBLE_CHANNELS, BotPlatformCapabilities, RegisteredBotGroup, collect_bot_surface_channels,
    register_bot_surface_lazy_groups,
};
use crate::bot_live::{
    BOT_LIVE_SUBSCRIBE_CHANNEL, BOT_LIVE_SUMMARY_CHANNEL, BOT_LIVE_UNSUBSCRIBE_CHANNEL, BotLiveHandlers,
    BotLiveProjectionPort,
};
use crate::bot_memory::{BotExistsPort, register_bot_memory_handlers};
use crate::bot_open_work::{BotOpenWorkServiceFactory, register_bot_open_work_handlers};
use crate::bot_params::parse_bot_id;
use crate::bot_pause::{BotPauseRuntimeFactory, register_bot_pause_handlers};
use crate::bot_peers::{BotPeerServiceFactory, register_bot_peer_handlers};
use crate::bot_pending_changes::{BotPendingChangeCleanupPort, register_bot_pending_change_cleanup};
use crate::bot_photo::{BotPhotoHandlerDeps, register_bot_photo_handlers};
use crate::bot_plans::register_bot_plan_handlers;
use crate::bot_questions::register_bot_question_handlers;
use crate::bot_routine_models::{BotRoutineModelServiceFactory, register_bot_routine_models};
use crate::bot_rules::register_bot_rule_handlers;
use crate::ipc::{BotHandlerRegistry, IpcResult, RendererDocumentOwner};

/// Unified Bot IPC handler bundle mounted by `aiden-desktop`.
#[derive(Clone)]
pub struct BotHandlers {
    registry: BotHandlerRegistry,
    live: Option<BotLiveHandlers>,
    bubbles: Option<BotBubbleHandlers>,
    async_mutation_gate: Arc<AsyncBotMutationGate>,
    capabilities: BotPlatformCapabilities,
}

impl BotHandlers {
    /// Start building a `BotHandlers` bundle for the host platform.
    pub fn builder(capabilities: BotPlatformCapabilities) -> BotHandlersBuilder {
        BotHandlersBuilder {
            registry: BotHandlerRegistry::new(),
            live: None,
            bubbles: None,
            async_mutation_gate: Arc::new(AsyncBotMutationGate::new()),
            capabilities,
        }
    }

    /// Underlying channel registry.
    pub fn registry(&self) -> &BotHandlerRegistry {
        &self.registry
    }

    /// Live-view subscription coordinator, if mounted.
    pub fn live(&self) -> Option<&BotLiveHandlers> {
        self.live.as_ref()
    }

    /// Bubble IPC coordinator, if mounted.
    pub fn bubbles(&self) -> Option<&BotBubbleHandlers> {
        self.bubbles.as_ref()
    }

    /// The async per-Bot gate for operations that await. See the module docs: it excludes a
    /// Bot application service mutation only if the host takes it there too.
    pub fn async_mutation_gate(&self) -> &Arc<AsyncBotMutationGate> {
        &self.async_mutation_gate
    }

    /// Lazy IPC groups permitted on this host platform.
    pub fn lazy_groups(&self) -> Vec<RegisteredBotGroup> {
        register_bot_surface_lazy_groups(self.capabilities)
    }

    /// Channels this platform offers that no `with_*` call registered, in registration order.
    pub fn unregistered_channels(&self) -> Vec<&'static str> {
        let live = [BOT_LIVE_SUBSCRIBE_CHANNEL, BOT_LIVE_UNSUBSCRIBE_CHANNEL, BOT_LIVE_SUMMARY_CHANNEL];
        collect_bot_surface_channels(self.capabilities)
            .into_iter()
            .filter(|channel| {
                !(self.registry.contains(channel)
                    || self.live.is_some() && live.contains(channel)
                    || self.bubbles.is_some() && BOT_BUBBLE_CHANNELS.contains(channel))
            })
            .collect()
    }

    /// Invoke a registered channel on the underlying registry, narrowed by host policy.
    ///
    /// A channel the host platform does not offer is refused exactly like the main-owned
    /// `hostPlatformCapabilities().bots` guards, even if a handler was wired into the registry.
    pub async fn invoke(&self, channel: &str, owner: RendererDocumentOwner, input: Value) -> IpcResult<Value> {
        if !collect_bot_surface_channels(self.capabilities).contains(&channel) {
            return Err("Bot chats are not available on this platform.".to_owned());
        }
        self.registry.invoke(channel, owner, input).await
    }
}

/// Incremental builder for [`BotHandlers`].
pub struct BotHandlersBuilder {
    registry: BotHandlerRegistry,
    live: Option<BotLiveHandlers>,
    bubbles: Option<BotBubbleHandlers>,
    async_mutation_gate: Arc<AsyncBotMutationGate>,
    capabilities: BotPlatformCapabilities,
}

impl BotHandlersBuilder {
    pub fn with_async_mutation_gate(mut self, gate: Arc<AsyncBotMutationGate>) -> Self {
        self.async_mutation_gate = gate;
        self
    }

    pub fn with_access(mut self, deps: BotAccessHandlerDeps) -> Self {
        register_bot_access_handlers(&mut self.registry, deps);
        self
    }

    pub fn with_access_requests(mut self, port: Arc<dyn BotAccessRequestHandlerPort>) -> Self {
        register_bot_access_request_handlers(&mut self.registry, port);
        self
    }

    pub fn with_approvals(mut self, approvals: Arc<BotApprovals>) -> Self {
        register_bot_approval_decision_handler(&mut self.registry, approvals);
        self
    }

    pub fn with_browser(mut self, port: Arc<dyn BotBrowserHandlerPort>) -> Self {
        register_bot_browser_handlers(&mut self.registry, port);
        self
    }

    pub fn with_bubbles(
        mut self,
        service: Arc<dyn BotBubbleServicePort>,
        windows: Arc<dyn BotBubbleWindowPort>,
    ) -> Self {
        self.bubbles = Some(BotBubbleHandlers::new(service, windows));
        self
    }

    pub fn with_connector_watches(mut self, factory: BotConnectorWatchServiceFactory) -> Self {
        register_bot_connector_watch_registry_handlers(&mut self.registry, factory);
        self
    }

    pub fn with_event_routines(mut self, store: BotEventRoutineStore, host: Arc<dyn BotEventRoutineHostPort>) -> Self {
        register_bot_event_routine_handlers(&mut self.registry, store, host);
        self
    }

    pub fn with_files(mut self, port: Arc<dyn BotFileHandlerPort>) -> Self {
        register_bot_file_handlers(&mut self.registry, port);
        self
    }

    pub fn with_handoffs(mut self, handoffs: Arc<BotHandoffs>, open_port: Arc<dyn BotHandoffOpenPort>) -> Self {
        register_bot_handoff_handlers(&mut self.registry, handoffs, open_port);
        self
    }

    pub fn with_health(mut self, port: Arc<dyn BotHealthHandlerPort>) -> Self {
        register_bot_health_handlers(&mut self.registry, port);
        self
    }

    pub fn with_issues(mut self, port: Arc<dyn BotIssueHandlerPort>) -> Self {
        register_bot_issue_handlers(&mut self.registry, port);
        self
    }

    pub fn with_live(mut self, projection: Arc<dyn BotLiveProjectionPort>) -> Self {
        self.live = Some(BotLiveHandlers::new(projection, parse_bot_id));
        self
    }

    pub fn with_memory(mut self, memory: Arc<dyn BotMemoryService>, bot_exists: Arc<dyn BotExistsPort>) -> Self {
        register_bot_memory_handlers(&mut self.registry, memory, bot_exists);
        self
    }

    pub fn with_open_work(mut self, factory: BotOpenWorkServiceFactory) -> Self {
        register_bot_open_work_handlers(&mut self.registry, factory);
        self
    }

    pub fn with_pause(mut self, runtime_factory: BotPauseRuntimeFactory, bot_exists: Arc<dyn BotExistsPort>) -> Self {
        register_bot_pause_handlers(&mut self.registry, runtime_factory, bot_exists);
        self
    }

    pub fn with_peers(mut self, factory: BotPeerServiceFactory) -> Self {
        register_bot_peer_handlers(&mut self.registry, factory);
        self
    }

    pub fn with_pending_changes(mut self, port: Arc<dyn BotPendingChangeCleanupPort>) -> Self {
        register_bot_pending_change_cleanup(&mut self.registry, port);
        self
    }

    pub fn with_photos(mut self, deps: BotPhotoHandlerDeps) -> Self {
        register_bot_photo_handlers(&mut self.registry, deps);
        self
    }

    pub fn with_plans(mut self, plans: Arc<BotPlans>) -> Self {
        register_bot_plan_handlers(&mut self.registry, plans);
        self
    }

    pub fn with_questions(mut self, questions: Arc<BotQuestions>) -> Self {
        register_bot_question_handlers(&mut self.registry, questions);
        self
    }

    pub fn with_routine_models(mut self, factory: BotRoutineModelServiceFactory) -> Self {
        register_bot_routine_models(&mut self.registry, factory);
        self
    }

    pub fn with_rules(mut self, rules: Arc<BotRuleStore>, bot_exists: Arc<dyn BotExistsPort>) -> Self {
        register_bot_rule_handlers(&mut self.registry, rules, bot_exists);
        self
    }

    pub fn build(self) -> BotHandlers {
        BotHandlers {
            registry: self.registry,
            live: self.live,
            bubbles: self.bubbles,
            async_mutation_gate: self.async_mutation_gate,
            capabilities: self.capabilities,
        }
    }
}
