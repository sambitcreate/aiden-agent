//! Desktop Bots subsystem mount (`aiden-bots`, `aiden-bot-runtime`, `aiden-bot-routine-events`,
//! `aiden-bot-handlers`, `aiden-bot-computers`, `aiden-feature-bots`,
//! `aiden-feature-bots-pages`, `aiden-feature-bot-bubbles`, and Remote Access Bot routes).

mod access_answers;
pub mod agent_tools;
pub(crate) mod approval_keys;
pub mod approved_folders;
pub mod authority;
pub mod bubble_feed;
pub mod bubbles;
mod chat_face;
pub(crate) mod chat_sync;
pub(crate) mod composer_sync;
mod computer_handoff;
pub mod computer_screen;
pub(crate) mod computers;
pub mod connect_cards;
mod connector_sources;
mod connector_transport;
mod connectors;
mod execution_issues;
pub mod execution_port;
pub mod file_access;
pub(crate) mod find;
pub mod handlers;
mod health;
pub(crate) mod hooks;
mod instructions;
pub mod inventory_changes;
pub mod issues;
mod learning;
mod left_sends;
mod lifecycle_effects;
mod linked_work;
pub mod live;
pub(crate) mod message_boxes;
mod message_files;
pub mod panel;
mod peer_tool_host;
pub mod peers;
pub mod pending_changes;
mod person_answers;
pub mod phone_skills;
pub mod remote;
pub mod remote_lists;
mod reply_admission;
pub mod routine_events;
pub mod runtime;
mod self_readout;
pub(crate) mod settings_links;
pub mod side_panel;
pub mod sidebar;
mod skill_files;
mod skill_reviews;
mod spending;
mod spending_gate;
mod started_chats;
pub mod starter;
mod startup;
pub mod tool_access;
pub mod tools;
pub mod ui;

use std::future::Future;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::{Arc, Mutex, PoisonError};

use aiden_bot_handlers::bot_lazy_groups::{BotPlatformCapabilities, BotStartupOutcome};
use aiden_bot_runtime::bot_resume_operations::BotResumeOperationOptions;
use aiden_bot_runtime::bot_session_service::{BotInputAttachment, BotSendInput, BotWithdrawResult};
use aiden_bot_runtime::bot_starter::creation_keys::{BotCreationKeyStore, preset_bots};
use aiden_bot_runtime::bot_starter::{BOT_TEMPLATE_STALE_MESSAGE, BotStartOptions, BotStarter, get_bot_preset};
use aiden_bot_runtime::live_projection::stop_with_intents;
use aiden_bots::application_service::AppBotAccessUpdate;
use aiden_bots::capability::shared::{
    BOT_FULL_ACCESS_NOTICE_VERSION, BotCustomSelection, BotNoticeDecision, BotNoticeStatus,
};
use aiden_bots::types::BotDefinition;
use aiden_browser::engine::BrowserService;
use aiden_chats::ChatStore;
use aiden_config::PortableConfigStores;
use aiden_core::{Clock, EnvSnapshot, Platform};
use aiden_schedule::store::ScheduleStore as RealScheduleStore;
use aiden_secrets::pi_store::EncryptedPiCredentialStore;
use aiden_secrets::provider_keys::ProviderKeyStore;
use aiden_subagents::child_runtime::SubagentRuntimeRegistry;

use self::bubbles::DesktopBotBubbles;
use self::handlers::{DesktopBotHandlers, desktop_bot_platform_capabilities};
use self::live::{BotLiveFeed, BotUiOutcome};
use self::runtime::{DESKTOP_AUDIENCE_ID, DesktopBotRuntime};
use crate::app::UiSender;
use crate::bot_computers::DesktopBotComputers;
use crate::turns::generation::{PiRuntime, ProviderBook};

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Top-level Bots service mounted on [`crate::app::Services`].
///
/// On platforms where `!capabilities.bots`, Bot services stay completely inert and ordinary chat
/// paths never activate them; `handlers.invoke(...)` refuses all Bot channels.
pub struct DesktopBots {
    pub capabilities: BotPlatformCapabilities,
    pub runtime: Arc<DesktopBotRuntime>,
    pub bubbles: Arc<DesktopBotBubbles>,
    pub handlers: Arc<DesktopBotHandlers>,
    pub live: BotLiveFeed,
    creation_keys: Arc<BotCreationKeyStore>,
    starter: BotStarter,
    tokio_handle: Mutex<Option<tokio::runtime::Handle>>,
    /// Bots that started or stopped needing the person.
    attention: Arc<Mutex<Vec<String>>>,
    /// How many reads and changes the panel asked for (`panel::next_read`).
    panel_reads: AtomicU64,
    /// Why Bots could not start. Until they do, every list of them is this error (`list`).
    startup_error: Mutex<Option<String>>,
    ui: UiSender,
}

impl DesktopBots {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        profile_dir: &Path,
        config_dir: &Path,
        platform: Platform,
        stores: Arc<PortableConfigStores>,
        keys: Arc<ProviderKeyStore>,
        pi_credentials: EncryptedPiCredentialStore,
        chats: Arc<ChatStore>,
        providers: ProviderBook,
        pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
        browser: Arc<BrowserService>,
        subagents: Arc<SubagentRuntimeRegistry>,
        approval_rules: Arc<aiden_approvals::rules::ToolApprovalRuleBook>,
        bot_computers: Arc<DesktopBotComputers>,
        real_schedule_store: Arc<RealScheduleStore>,
        clock: Arc<dyn Clock>,
        env: &EnvSnapshot,
        ui: UiSender,
    ) -> Arc<Self> {
        let capabilities = desktop_bot_platform_capabilities(platform);
        let runtime = DesktopBotRuntime::new(
            profile_dir,
            config_dir,
            Arc::clone(&chats),
            providers.clone(),
            pi_runtime,
            Arc::clone(&stores),
            Arc::clone(&keys),
            pi_credentials,
            browser,
            subagents,
            approval_rules,
            bot_computers,
            real_schedule_store,
            Arc::clone(&clock),
            env,
        );
        let bubbles = DesktopBotBubbles::new(
            profile_dir,
            platform,
            Arc::clone(&stores),
            Arc::clone(&runtime.bot_store),
            ui.clone(),
        );
        bubbles.set_headless(bubbles::is_e2e_headless_env(env));
        if capabilities.bots {
            // The heads left open come back with Aiden.
            bubbles.service.ready();
        }
        let waiting = Arc::downgrade(&runtime.approvals);
        bubbles.set_approval_lookup(Arc::new(move |wait_id| {
            let prompts = waiting.upgrade()?.pending(None);
            prompts.into_iter().find(|prompt| prompt.wait_id == wait_id).map(|prompt| prompt.bot_id)
        }));
        let navigation_ui = ui.clone();
        runtime.services.set_navigation_wake(Arc::new(move || navigation_ui.wake()));
        // The open chat shows its Bot's waiting approvals as they come and go.
        let approvals_ui = ui.clone();
        let _ = runtime.approvals.on_change(move |_| approvals_ui.wake());
        let attention: Arc<Mutex<Vec<String>>> = Arc::default();
        let (needing, attention_ui) = (Arc::clone(&attention), ui.clone());
        drop(runtime.services.subscribe_attention(move |_, payload| {
            locked(&needing).push(payload.bot_id);
            attention_ui.wake();
        }));
        runtime.panel_changes.show_in(ui.clone());
        let handlers = DesktopBotHandlers::new(platform, &runtime, &bubbles, ui.clone());

        let live = BotLiveFeed::new(runtime.live_projection.clone(), ui.clone());
        let starter::SharedBotStarter { keys: creation_keys, starter } = starter::shared_starter(&runtime);

        Arc::new(Self {
            capabilities,
            runtime,
            bubbles,
            handlers,
            live,
            creation_keys,
            starter,
            tokio_handle: Mutex::new(None),
            attention,
            panel_reads: AtomicU64::new(0),
            startup_error: Mutex::default(),
            ui,
        })
    }

    /// Attach the desktop's tokio runtime and start the Bot application service
    /// (`start_bot_application_then_reconcile`) when the platform supports Bots.
    pub fn start(self: &Arc<Self>, handle: tokio::runtime::Handle) {
        *locked(&self.tokio_handle) = Some(handle.clone());
        if !self.capabilities.bots {
            return;
        }
        self.runtime.services.start_background_timers(&handle);
        let handlers = Arc::clone(&self.handlers);
        let runtime = Arc::clone(&self.runtime);
        let ui = self.ui.clone();
        let bots = Arc::clone(self);
        handle.spawn(async move {
            let (outcome, started) = handlers.start_and_reconcile(&runtime).await;
            if outcome != BotStartupOutcome::Started {
                bots.initialize();
            }
            access_answers::repair_approval_history(&runtime.tool_ctx).await;
            if let Err(error) = started {
                eprintln!("[bots] Bots could not finish starting: {error}");
            }
            let opened = runtime.open_sessions();
            drop((handlers, runtime, bots));
            opened.await;
            ui.wake();
        });
    }

    /// Starts the Bot application service, or remembers why it can't (`ensureInitialized`).
    fn initialize(&self) {
        let failed = self.runtime.app_service.initialize().err().map(|error| error.to_string());
        if let Some(error) = &failed {
            eprintln!("[bots] Bots could not start: {error}");
        }
        *locked(&self.startup_error) = failed;
        self.live.report(BotUiOutcome::Startup);
    }

    /// Whether Bots could not start.
    pub(crate) fn startup_failed(&self) -> bool {
        locked(&self.startup_error).is_some()
    }

    /// The list's Try again after Bots could not start: main starts them again for every list.
    pub(crate) fn retry_startup(self: &Arc<Self>) {
        let Some(handle) = locked(&self.tokio_handle).clone().filter(|_| self.startup_failed()) else { return };
        let bots = Arc::clone(self);
        handle.spawn_blocking(move || bots.initialize());
    }

    /// How a Bot's file is shown in its folder.
    pub fn set_opener(&self, opener: Arc<dyn aiden_core::Opener>) {
        drop(self.handlers.opener.set(opener));
    }

    /// Attach desktop's live `PiRuntime` once `App::start` initializes it.
    pub fn set_pi_runtime(&self, pi: PiRuntime) {
        self.runtime.set_pi_runtime(pi);
    }

    /// Lets go of what `App::start` attached (`crate::quit`). Unlike [`Self::shutdown`] it also runs
    /// for a simulated crash: it writes nothing.
    pub fn detach(&self) {
        drop(locked(&self.tokio_handle).take());
        self.runtime.detach();
    }

    /// Clean shutdown on app quit: tear down live projection disposer and extension handles.
    pub fn shutdown(&self) {
        self.live.unwatch();
        self.bubbles.close_all_overlays();
        self.runtime.shutdown();
    }

    fn take_attention(&self) -> Vec<String> {
        std::mem::take(&mut *locked(&self.attention))
    }

    pub fn list_bots(&self) -> Result<Vec<BotDefinition>, String> {
        if !self.capabilities.bots {
            return Ok(Vec::new());
        }
        if let Some(error) = locked(&self.startup_error).clone() {
            return Err(error);
        }
        self.runtime.bot_store.list().map_err(|e| e.to_string())
    }

    pub fn get_bot(&self, bot_id: &str) -> Result<Option<BotDefinition>, String> {
        if !self.capabilities.bots {
            return Ok(None);
        }
        self.runtime.bot_store.get(bot_id).map_err(|e| e.to_string())
    }

    /// Run session work to its end for a caller on the UI thread. A thread of its own keeps this
    /// safe when that caller is already inside a runtime.
    pub(crate) fn wait<T: Send>(&self, work: impl Future<Output = Result<T, String>> + Send) -> Result<T, String> {
        let handle = locked(&self.tokio_handle).clone();
        std::thread::scope(|scope| {
            scope
                .spawn(move || match handle {
                    Some(handle) => handle.block_on(work),
                    None => tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .map_err(|error| error.to_string())?
                        .block_on(work),
                })
                .join()
                .unwrap_or_else(|_| Err("The Bot runtime stopped unexpectedly.".to_owned()))
        })
    }

    /// Every tool, site and folder the Bots are always allowed.
    pub fn allowances(&self) -> Result<Vec<aiden_bot_runtime::bot_allow_list::BotAllowedEntry>, String> {
        self.require_bots()?;
        self.wait(async { self.runtime.allow_list.list(None).await.map_err(|error| error.to_string()) })
    }

    /// Takes one allowance away. Returns whether it was there.
    pub fn remove_allowance(&self, bot_id: &str, entry_id: &str) -> Result<bool, String> {
        self.require_bots()?;
        self.wait(async { self.runtime.allow_list.remove(bot_id, entry_id).await.map_err(|error| error.to_string()) })
    }

    /// The Bot's scheduled and event routines. One that cannot be read counts as none.
    pub(crate) fn routine_count(&self, bot_id: &str) -> usize {
        let scheduled =
            self.runtime.schedule_store.list().iter().filter(|task| task.bot_id.as_deref() == Some(bot_id)).count();
        let events =
            self.wait(async { self.runtime.event_routines.list(bot_id).await.map_err(|error| error.to_string()) });
        scheduled + events.map_or(0, |events| events.len())
    }

    fn require_bots(&self) -> Result<(), String> {
        if self.capabilities.bots {
            return Ok(());
        }
        Err("Bot chats are not available on this platform.".to_owned())
    }

    /// The silent first Bot. Asking again opens the one it already made.
    pub fn create_first_bot(&self) -> Result<BotDefinition, String> {
        self.require_bots()?;
        if let Some(existing) = self.list_bots()?.into_iter().next() {
            return Ok(existing);
        }
        let options = BotStartOptions { introduce: false, ..BotStartOptions::default() };
        let started = self.wait(self.starter.start_first(options))?;
        self.get_bot(&started.bot.id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())
    }

    /// Create (or find) the Bot of a template. Returns whether this call made it.
    ///
    /// Without `access` it gets this computer's default, and an unanswered full access notice is
    /// accepted. After a choice to review access first it gets only a model: it can talk and
    /// introduce itself, and the person widens it in its Settings tab.
    pub fn create_from_preset(
        &self,
        preset_id: &str,
        version: Option<u32>,
        mut access: Option<AppBotAccessUpdate>,
    ) -> Result<(BotDefinition, bool), String> {
        self.require_bots()?;
        // A template that cannot start answers no notice.
        let preset = get_bot_preset(preset_id).ok_or("That starter Bot isn't available.")?;
        if version.is_some_and(|shown| shown != preset.version) {
            return Err(BOT_TEMPLATE_STALE_MESSAGE.to_owned());
        }
        if access.as_ref().is_none_or(|access| access.access_mode == "full") {
            // Full access the person confirmed for this Bot accepts the notice, as New bot does;
            // only the default keeps an earlier choice to review access first.
            let notice = self.acknowledge_notice("continue_full", access.is_none())?;
            let review_first = matches!(
                notice,
                BotNoticeStatus::Acknowledged { accepted_decision: BotNoticeDecision::CustomizeFirst, .. }
            );
            if access.is_none() && review_first {
                access = Some(self.review_first_access()?);
            }
        }
        let options = BotStartOptions { access, version, introduce: false, create_bot: None };
        let started = self.wait(self.starter.start_from_preset(preset_id, options))?;
        if started.created {
            self.introduce_async(&started.bot.id);
        }
        let bot = self.get_bot(&started.bot.id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        Ok((bot, started.created))
    }

    /// Access to the first model that can be used, and to nothing else.
    fn review_first_access(&self) -> Result<AppBotAccessUpdate, String> {
        let catalog = self
            .runtime
            .app_service
            .capability_catalog(DESKTOP_AUDIENCE_ID, None)
            .map_err(|error| error.to_string())?;
        let (provider_id, model_id) = catalog
            .providers
            .iter()
            .filter(|provider| provider.available)
            .find_map(|provider| {
                let model = provider.models.iter().find(|model| model.available)?;
                Some((provider.id.clone(), model.id.clone()))
            })
            .ok_or("A new Bot requires an available provider and model.")?;
        Ok(AppBotAccessUpdate {
            access_mode: "custom".to_owned(),
            catalog_revision: catalog.revision,
            confirmed_foreground: None,
            web_search_enabled: None,
            provider_id: None,
            model_id: None,
            custom: Some(BotCustomSelection {
                provider_id,
                model_id,
                file_scope_ids: Vec::new(),
                shell_enabled: false,
                connection_ids: Vec::new(),
                skill_ids: Vec::new(),
                other_capability_ids: Vec::new(),
            }),
            vision_model: None,
        })
    }

    /// The Bots made from templates, by preset id.
    pub fn preset_bots(&self) -> std::collections::BTreeMap<String, String> {
        if !self.capabilities.bots {
            return Default::default();
        }
        preset_bots(&self.creation_keys, &self.runtime.bot_store)
    }

    /// What this computer answered to the full access notice.
    pub fn access_notice(&self) -> Result<BotNoticeStatus, String> {
        self.runtime.capability_store.notice_status(DESKTOP_AUDIENCE_ID).map_err(|e| e.to_string())
    }

    /// Save the answer to the full access notice. With `keep_review_first`, an earlier choice to
    /// review access first stands.
    pub fn acknowledge_notice(&self, decision: &str, keep_review_first: bool) -> Result<BotNoticeStatus, String> {
        self.require_bots()?;
        let answer = serde_json::json!({
            "version": BOT_FULL_ACCESS_NOTICE_VERSION,
            "decision": decision,
            "confirmedForeground": true,
        });
        self.runtime
            .capability_store
            .acknowledge_notice(DESKTOP_AUDIENCE_ID, &answer, None, keep_review_first)
            .map_err(|e| e.to_string())
    }

    /// Stops the Bot's work, then removes it and everything it owns. A quit part way through is
    /// finished at the next start.
    pub fn delete_bot(&self, bot_id: &str) -> Result<(), String> {
        self.require_bots()?;
        self.wait(self.runtime.sessions.delete_bot(bot_id))
    }

    /// Follow `bot_id`'s conversation for the open chat.
    pub fn watch_bot(&self, bot_id: &str) {
        if !self.capabilities.bots {
            return;
        }
        if let Some(handle) = locked(&self.tokio_handle).clone() {
            self.live.watch(&handle, bot_id);
        }
    }

    /// Gives background work a runtime, without the timers and watchers `start` brings.
    #[cfg(test)]
    pub(crate) fn run_on_test_runtime(&self) {
        static RUNTIME: std::sync::LazyLock<tokio::runtime::Runtime> =
            std::sync::LazyLock::new(|| tokio::runtime::Runtime::new().expect("test runtime"));
        *locked(&self.tokio_handle) = Some(RUNTIME.handle().clone());
    }

    /// Whether background work can start yet.
    fn can_run(&self) -> bool {
        locked(&self.tokio_handle).is_some()
    }

    fn run<F: Future<Output = ()> + Send + 'static>(self: &Arc<Self>, work: impl FnOnce(Arc<Self>) -> F) {
        match locked(&self.tokio_handle).clone() {
            Some(handle) => drop(handle.spawn(work(Arc::clone(self)))),
            None => {
                self.live.report(BotUiOutcome::Stop { result: Err("Bots are still starting. Try again.".to_owned()) })
            }
        }
    }

    pub(super) fn spawn(self: &Arc<Self>, work: impl Future<Output = BotUiOutcome> + Send + 'static) {
        let Some(handle) = locked(&self.tokio_handle).clone() else { return };
        let bots = Arc::clone(self);
        handle.spawn(async move { bots.live.report(work.await) });
    }

    /// The one-time self-intro: only the Bot's reply shows, and it never asks twice.
    pub fn introduce_async(&self, bot_id: &str) {
        if !self.capabilities.bots {
            return;
        }
        let Some(handle) = locked(&self.tokio_handle).clone() else { return };
        let starter = self.starter.clone();
        let bot_id = bot_id.to_owned();
        handle.spawn(async move { starter.introduce(&bot_id).await });
    }

    pub fn send_message_async(self: &Arc<Self>, bot_id: &str, message: BotChatMessage) {
        let BotChatMessage { text, attachments, request_id, when_busy } = message;
        if let Err(error) = self.require_bots() {
            self.live.report(BotUiOutcome::Send { bot_id: bot_id.to_owned(), request_id, result: Err(error) });
            return;
        }
        let sessions = self.runtime.sessions.clone();
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let mut input = BotSendInput::new(text);
            input.attachments = attachments;
            input.request_id = request_id.clone();
            input.when_busy = when_busy;
            let result = sessions.send(&bot_id, input).await.map(|_| ());
            BotUiOutcome::Send { bot_id, request_id, result }
        });
    }

    /// Sends what the person typed in a head's chat. The answer goes back to the heads.
    fn send_from_head_async(self: &Arc<Self>, bot_id: &str, text: String, request_id: String, follow_up: bool) {
        let bot_id = bot_id.to_owned();
        if locked(&self.tokio_handle).is_none() {
            let error = "Bots are still starting. Try again.".to_owned();
            self.bubbles.report(bubbles::HeadResult::Sent { bot_id, result: Err(error) });
            return;
        }
        self.run(|bots| async move {
            let mut input = BotSendInput::new(text);
            input.request_id = Some(request_id);
            input.when_busy = follow_up.then(|| "followUp".to_owned());
            let result = bots.runtime.sessions.send(&bot_id, input).await.map(|_| ());
            bots.bubbles.report(bubbles::HeadResult::Sent { bot_id, result });
        });
    }

    pub fn stop_bot_async(self: &Arc<Self>, bot_id: &str) {
        let sessions = self.runtime.sessions.clone();
        let intents = Arc::clone(&self.runtime.live_turn_intents);
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let result = stop_with_intents(&intents, &bot_id, || sessions.stop(&bot_id)).await;
            BotUiOutcome::Stop { result }
        });
    }

    /// What resuming the interrupted turn needs confirmed first.
    pub fn resume_status_async(self: &Arc<Self>, bot_id: &str, submission_id: String, token: u64, request_id: String) {
        let sessions = self.runtime.sessions.clone();
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let result = sessions.execution_resume_status(&bot_id).await.map(|status| {
                aiden_feature_bots_pages::chat_pane::BotResumeStatus {
                    requires_unknown_cost_acknowledgement: status.requires_unknown_cost_acknowledgement,
                    interrupted_submission_id: status.interrupted_submission_id,
                    cost_receipt_id: status.cost_receipt_id,
                }
            });
            BotUiOutcome::ResumeStatus { bot_id, submission_id, token, request_id, result }
        });
    }

    pub fn resume_bot_async(self: &Arc<Self>, bot_id: &str, request_id: String, options: BotResumeOperationOptions) {
        let sessions = self.runtime.sessions.clone();
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let result = async {
                let resumed = sessions.resume_with_options(&bot_id, Some(&request_id), Some(&options)).await?;
                if resumed.blocked.is_some() {
                    return Err(aiden_feature_bots_pages::chat_pane::BOT_ACCESS_CHANGED_TEXT.to_owned());
                }
                live::pane_state(&sessions.state(&bot_id).await?.into())
            }
            .await;
            BotUiOutcome::Resume { bot_id, request_id, result }
        });
    }

    pub fn dismiss_bot_async(self: &Arc<Self>, bot_id: &str, request_id: String) {
        let sessions = self.runtime.sessions.clone();
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let result = match sessions.dismiss_request(&bot_id, &request_id).await {
                Ok(state) => live::pane_state(&state.into()),
                Err(error) => Err(error),
            };
            BotUiOutcome::Dismiss { bot_id, request_id, result }
        });
    }

    /// A connect card was answered: the Bot's open chats show its new status.
    pub fn refresh_connect_cards_async(self: &Arc<Self>, bot_id: &str) {
        let live = self.runtime.live_projection.clone();
        let bot_id = bot_id.to_owned();
        self.run(|_| async move { live.refresh_connect_cards(Some(&bot_id)).await });
    }

    pub fn unpause_bot_async(self: &Arc<Self>, bot_id: &str) {
        let sessions = self.runtime.sessions.clone();
        let bot_id = bot_id.to_owned();
        // A refusal shows like a refused Stop: a toast with the reason.
        self.run(|bots| async move {
            let result = sessions.unpause(&bot_id).await.map(|_| ());
            bots.live.report(BotUiOutcome::Stop { result });
            bots.read_summary_async(&bot_id);
        });
    }

    pub fn withdraw_async(self: &Arc<Self>, bot_id: &str, submission_id: String) {
        let sessions = self.runtime.sessions.clone();
        let bot_id = bot_id.to_owned();
        self.spawn(async move {
            let result = sessions.withdraw(&bot_id, &submission_id, true).await.map(|outcome| {
                match outcome {
                    BotWithdrawResult::Withdrawn => "withdrawn",
                    BotWithdrawResult::Started => "started",
                    BotWithdrawResult::Gone => "gone",
                }
                .to_owned()
            });
            BotUiOutcome::Withdraw { bot_id, submission_id, result }
        });
    }
}

/// One message from the person to a Bot.
#[derive(Debug, Clone, Default)]
pub struct BotChatMessage {
    pub text: String,
    pub attachments: Vec<BotInputAttachment>,
    /// Repeating an id never sends twice.
    pub request_id: Option<String>,
    /// `steer` or `queue` while the Bot is working.
    pub when_busy: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::app::{App, AppPaths, LaunchEnv};
    use aiden_bot_handlers::bot_lazy_groups::BotPlatformCapabilities;
    use aiden_bot_handlers::ipc::RendererDocumentOwner;
    use aiden_bot_runtime::bot_session_service::bot_protected_roots_installed;
    use aiden_bot_runtime::harness_host::BotModelSpec;
    use aiden_json::json;
    use aiden_shell_core::route::Route;
    use std::collections::HashMap;

    #[test]
    fn desktop_app_mounts_bots_subsystem_and_protected_roots() {
        let tmp = tempfile::tempdir().expect("tempdir");
        let paths = AppPaths {
            user_data: tmp.path().join("user-data"),
            config_dir: tmp.path().join("config"),
            home: tmp.path().to_path_buf(),
        };
        let env = LaunchEnv {
            platform: Platform::MacOs,
            env_snapshot: aiden_core::EnvSnapshot::empty(),
            clock: Arc::new(aiden_core::SystemClock::new()),
            ids: Arc::new(aiden_core::SequentialIds::new(1, 1)),
            child_env: Vec::new(),
            dark: false,
            viewport: (1280.0, 800.0),
            version: "0.5.0-test".to_owned(),
            opener: Arc::new(aiden_core::RecordingOpener::default()),
            redirect: None,
            transcript_image_allow_address: None,
        };
        let mut app = App::new(paths, env);

        assert!(bot_protected_roots_installed(), "protected roots must be installed on App::new");

        // Open Bots home route and a Bot chat route cleanly without panicking.
        app.navigate(Route::NotFound { pathname: ui::BOTS_PATH.to_owned() });
        assert_eq!(ui::parse_bots_route(&app.route().path()), Some(ui::DesktopBotsRoute::Home));

        app.open_bot_route("bot-smoke-1");
        assert_eq!(app.bots_ui.active_bot_id.as_deref(), Some("bot-smoke-1"));
        assert_eq!(
            ui::parse_bots_route(&app.route().path()),
            Some(ui::DesktopBotsRoute::Bot { bot_id: "bot-smoke-1".to_owned() })
        );

        // OpenRouter attribution headers are stripped by BotModelSpec::new.
        let mut headers = HashMap::new();
        headers.insert("HTTP-Referer".to_owned(), "https://aiden.dev".to_owned());
        headers.insert("X-Title".to_owned(), "Aiden".to_owned());
        headers.insert("X-Custom".to_owned(), "keep".to_owned());
        let spec = BotModelSpec::new("openrouter", "openai/gpt-4o", headers);
        assert!(!spec.headers.contains_key("HTTP-Referer"));
        assert!(!spec.headers.contains_key("X-Title"));
        assert_eq!(spec.headers.get("X-Custom").map(String::as_str), Some("keep"));

        // Remote Bot extensions mount every port this app has a service for. Bot messaging and task
        // links have none yet, so phones are not offered them.
        let ext = remote::build_remote_bots_extensions(&app.services.bots.runtime, None);
        assert!(ext.bots.is_some());
        assert!(ext.sessions.is_some());
        assert!(ext.allowed.is_some());
        assert!(ext.open_work.is_some());
        assert!(ext.peers.is_some());
        assert!(ext.watches.is_some());
        assert!(ext.routine_models.is_some());
        assert!(ext.files.is_some());
        assert!(ext.needs_you.is_some());
        assert!(ext.recency.is_some());
        assert!(ext.routine_webhook.is_some());
        assert!(ext.task_webhook.is_some());

        // Unsupported platforms refuse all Bot IPC channels.
        let unsupported =
            aiden_bot_handlers::BotHandlers::builder(BotPlatformCapabilities { bots: false, bot_computers: false })
                .build();
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("rt");
        let err = rt
            .block_on(unsupported.invoke("bots:getCanonicalPhoto", RendererDocumentOwner::always_live(), json!({})))
            .expect_err("unsupported platform must refuse Bot channels");
        assert!(err.contains("not available"), "unexpected error: {err}");
    }
}
