//! Where the durable Bots of `aiden serve` live: each conversation in its `session.sqlite` and each
//! memory in `MEMORY.md` and `USER.md`, the same files the desktop app and the npm CLI use
//! (`createBotSessionService` and `createBotMemoryStore` in `packages/cli/src/bot-durable.ts:178-783`).
//!
//! Earlier versions of this server kept a JSON file and one `memory.md` for each Bot. Both are brought
//! over once, when the Bot is first opened, and stay where they are.

use std::pin::Pin;
use std::sync::Weak;

use aiden_bot_runtime::bot_execution::BotBeforeCompact;
use aiden_bot_runtime::bot_extension::{
    BotExtensionRuntimeConfig, BotExtensionRuntimeHandle, BotReadmission, BotSpendingHooks,
    install_bot_extension_runtime,
};
use aiden_bot_runtime::bot_session_service::{
    BotModelFailure, BotSessionFailure, BotSessionService, BotSessionServiceHooks, BotSessionServiceOptions,
    BotSessionState, bot_session_deletion_pending, create_bot_session_service_with_hooks, require_bot_protected_roots,
};
use aiden_bot_runtime::durable_harness::{
    DurableConversation, DurableModelRef, DurableModelRequest, DurablePartialSink, DurableRegistry,
};
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::harness_host::{
    BotModelRuntime, BotModelSpec, BotModelStream, BotRuntimeModels, SessionSlot, bot_directory_name,
    bot_id_from_directory_name, create_bot_runtime_models,
};
use aiden_bot_runtime::import_serve_session;
use aiden_bot_runtime::live_projection::BotLeftOutConnector;
use aiden_bot_runtime::model_requests::recovery::BotModelCompaction;
use aiden_bot_runtime::session_compaction::DEFAULT_BOT_IDLE_COMPACTION;
use aiden_bot_runtime::tools::to_aiden;
use aiden_bots::ingress::{bot_ingress_allows_tool, bot_ingress_refusal};
use aiden_bots::managed_workspace::BotManagedWorkspaceCore;
use aiden_bots::memory::prompt::{render_bot_memory_section, with_bot_memory_edits};
use aiden_bots::memory::service::{BotMemoryRuntime, create_bot_memory_service};
use aiden_bots::memory::store::FileBotMemoryStore;
use aiden_bots::memory::tool::with_bot_memory_ingress;
use aiden_bots::system_prompt::bot_routine_guidance;
use aiden_pi_ai::{AssistantMessageEvent, Content, TextContent};
use aiden_remote_server::bots::session::Subscription;
use aiden_subagents::supervisor::SubagentReplyClock;
use tokio::sync::{Notify, broadcast};

use super::super::*;
use super::hooks::person_hooks;
use super::inventory::blocking_here;
use super::old_folder::{bring_over_folder, old_folder};

pub(in crate::serve_startup) type BoxFuture<T> = Pin<Box<dyn Future<Output = T> + Send>>;

/// The window of a model that names none, as for a model the person adds without one.
const UNKNOWN_CONTEXT_WINDOW: usize = 32_000;

pub(in crate::serve_startup) const STOPPING: &str = "Aiden is stopping.";

pub(super) fn locked<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type StateListener = Arc<dyn Fn(&str, &BotSessionState) + Send + Sync>;

/// The messages a turn answers, and the hour its helpers share.
type TurnClock = (Vec<String>, Arc<SubagentReplyClock>);

/// What the durable Bots of one server share.
pub(in crate::serve_startup) struct BotHost {
    agent_dir: PathBuf,
    /// The Bots, once something runs them. A copy that only looks at Bots has none.
    owner: OnceLock<Weak<CliBots>>,
    pub(in crate::serve_startup) memory: Arc<dyn BotMemoryRuntime>,
    memory_files: Arc<FileBotMemoryStore>,
    pub(in crate::serve_startup) models: BotRuntimeModels,
    /// The connections every Bot shares while the server runs.
    pub(in crate::serve_startup) mcp: CliMcpPool,
    registries: Mutex<HashMap<SessionSlot, DurableRegistry>>,
    extensions: Mutex<HashMap<SessionSlot, BotExtensionRuntimeHandle>>,
    /// Whose turn each conversation of a Bot answers now, for what it spends.
    answering: Mutex<HashMap<SessionSlot, Vec<Option<String>>>>,
    /// The helpers' clock of each conversation's current turn.
    reply_clocks: Mutex<HashMap<SessionSlot, TurnClock>>,
    /// Whether the model each Bot answers with reads images.
    image_inputs: Mutex<HashMap<String, bool>>,
    /// The connections the tools of each conversation were last made without.
    pub(super) left_out: Mutex<HashMap<SessionSlot, Vec<BotLeftOutConnector>>>,
    managed_workspace: Arc<BotManagedWorkspaceCore>,
    /// Bots that are being deleted.
    closing: Mutex<HashSet<String>>,
    /// Told whenever a Bot's conversation or state changed.
    pub(in crate::serve_startup) changed: Notify,
    /// Who hears when a Bot starts or stops working, is paused or fails (`stateChanges`).
    state_listeners: Mutex<Vec<(u64, StateListener)>>,
    next_listener: AtomicU64,
    /// The state of each Bot they heard last.
    told: Mutex<HashMap<String, BotSessionState>>,
    /// Bots whose state is being read, with whether they changed again meanwhile.
    telling: Mutex<HashMap<String, bool>>,
    followed: Mutex<HashMap<String, DurableConversation>>,
}

impl BotHost {
    pub(in crate::serve_startup) fn new(
        agent_dir: &Path,
        mcp: CliMcpPool,
        managed_workspace: Arc<BotManagedWorkspaceCore>,
    ) -> Arc<Self> {
        let memory_files = Arc::new(FileBotMemoryStore::new(agent_dir));
        Arc::new(Self {
            agent_dir: agent_dir.to_path_buf(),
            owner: OnceLock::new(),
            memory: create_bot_memory_service(Arc::clone(&memory_files) as _),
            memory_files,
            models: create_bot_runtime_models(),
            mcp,
            registries: Mutex::default(),
            extensions: Mutex::default(),
            answering: Mutex::default(),
            reply_clocks: Mutex::default(),
            image_inputs: Mutex::default(),
            left_out: Mutex::default(),
            managed_workspace,
            closing: Mutex::default(),
            changed: Notify::new(),
            state_listeners: Mutex::default(),
            next_listener: AtomicU64::new(0),
            told: Mutex::default(),
            telling: Mutex::default(),
            followed: Mutex::default(),
        })
    }

    /// Lets the Bots' turns reach `bots`.
    pub(in crate::serve_startup) fn bind(&self, bots: &Arc<CliBots>) {
        drop(self.owner.set(Arc::downgrade(bots)));
    }

    fn owner(&self) -> Result<Arc<CliBots>, String> {
        self.owner.get().and_then(Weak::upgrade).ok_or_else(|| STOPPING.to_owned())
    }

    /// Calls `listener` with each Bot's new state until the subscription ends.
    pub(in crate::serve_startup) fn on_state(self: &Arc<Self>, listener: StateListener) -> Subscription {
        let id = self.next_listener.fetch_add(1, Ordering::Relaxed);
        locked(&self.state_listeners).push((id, listener));
        let host = Arc::downgrade(self);
        Subscription::new(move || {
            if let Some(host) = host.upgrade() {
                locked(&host.state_listeners).retain(|(other, _)| *other != id);
            }
        })
    }

    /// Tells the listeners `state` unless they heard it last.
    fn tell_state(&self, bot_id: &str, state: &BotSessionState) {
        if locked(&self.told).insert(bot_id.to_owned(), state.clone()).as_ref() == Some(state) {
            return;
        }
        let listeners: Vec<StateListener> =
            locked(&self.state_listeners).iter().map(|(_, listener)| Arc::clone(listener)).collect();
        for listener in listeners {
            listener(bot_id, state);
        }
    }

    /// The Bot takes no more work: it is being deleted.
    pub(in crate::serve_startup) fn close(&self, bot_id: &str) {
        locked(&self.closing).insert(bot_id.to_owned());
    }

    /// Whether `bot_id` is being deleted, also when an earlier run could not finish it.
    pub(in crate::serve_startup) fn is_closing(&self, bot_id: &str) -> bool {
        locked(&self.closing).contains(bot_id) || bot_session_deletion_pending(&self.agent_dir, bot_id).unwrap_or(true)
    }

    pub(in crate::serve_startup) fn forget(&self, bot_id: &str) {
        self.memory.forget_bot(bot_id);
        self.models.forget(bot_id);
        self.forget_conversations(|slot| slot.bot_id() == bot_id);
        locked(&self.image_inputs).remove(bot_id);
        locked(&self.told).remove(bot_id);
    }

    /// Drops what the turns of the conversations that are `gone` left.
    pub(in crate::serve_startup) fn forget_conversations(&self, gone: impl Fn(&SessionSlot) -> bool) {
        locked(&self.registries).retain(|slot, _| !gone(slot));
        locked(&self.extensions).retain(|slot, _| !gone(slot));
        locked(&self.answering).retain(|slot, _| !gone(slot));
        locked(&self.reply_clocks).retain(|slot, _| !gone(slot));
        locked(&self.left_out).retain(|slot, _| !gone(slot));
    }

    /// The hour the helpers of the turn that answers `run` share.
    pub(in crate::serve_startup) fn reply_clock(
        &self,
        slot: &SessionSlot,
        run: Vec<String>,
    ) -> Arc<SubagentReplyClock> {
        let mut clocks = locked(&self.reply_clocks);
        if let Some((of, clock)) = clocks.get(slot)
            && *of == run
        {
            return Arc::clone(clock);
        }
        let clock = Arc::new(SubagentReplyClock::new());
        clocks.insert(slot.clone(), (run, Arc::clone(&clock)));
        clock
    }

    fn registry(&self, slot: &SessionSlot) -> DurableRegistry {
        let registry = DurableRegistry::new();
        locked(&self.registries).insert(slot.clone(), registry.clone());
        // What was installed belongs to the session that was open before.
        locked(&self.extensions).remove(slot);
        registry
    }

    /// The routine that `slot` runs now.
    fn routine_run(&self, slot: &SessionSlot) -> Option<String> {
        locked(&self.answering).get(slot)?.iter().flatten().find(|id| id.starts_with("routine:")).cloned()
    }

    /// Before a Bot's session opens: brings over what an earlier version of this server kept.
    fn bring_over(&self, bot_id: &str) -> Result<(), String> {
        let name = bot_directory_name(bot_id).map_err(|error| error.to_string())?;
        // One file it can't read must not take the whole Bot away; it stays for a later version.
        match self.memory_files.import_serve_memory(bot_id) {
            Ok(Some(done)) if done.left_out > 0 => {
                eprintln!(
                    "aiden: {} old notes of Bot {bot_id} did not fit its memory; memory.md keeps them.",
                    done.left_out
                );
            }
            Ok(_) => {}
            Err(error) => eprintln!("aiden: the old memory of Bot {bot_id} could not be brought over: {error}"),
        }
        let bot_dir = self.agent_dir.join("bots").join(name);
        let old = self.old_session(bot_id);
        if let Err(error) = import_serve_session(&bot_dir.join("session.sqlite"), &old) {
            eprintln!("aiden: the old conversation of Bot {bot_id} could not be brought over: {error}");
        }
        self.bring_over_folder(bot_id, &bot_dir);
        self.memory.begin_session(bot_id);
        Ok(())
    }

    /// Copies what a Bot made in the folder an earlier version of this server gave it, which was named
    /// after the id itself.
    fn bring_over_folder(&self, bot_id: &str, bot_dir: &Path) {
        let Some(old) = old_folder(&self.agent_dir.join("bots"), bot_id) else { return };
        let old = old.join("workspace");
        let done = blocking_here(|| {
            let home = self.managed_workspace.resolve(bot_id).map_err(|error| error.to_string())?;
            bring_over_folder(&old, Path::new(&home.home_path), bot_dir)
        });
        for left in done.unwrap_or_else(|error| vec![error]) {
            eprintln!("aiden: Bot {bot_id} did not get everything from {}: {left}", old.display());
        }
    }

    /// Whether `bot_id` has a conversation, brought over yet or not.
    pub(in crate::serve_startup) fn has_session(&self, bot_id: &str) -> bool {
        let session =
            bot_directory_name(bot_id).map(|name| self.agent_dir.join("bots").join(name).join("session.sqlite"));
        session.is_ok_and(|session| session.exists()) || self.old_session(bot_id).exists()
    }

    /// Where an earlier version of this server kept the conversation of `bot_id`.
    pub(in crate::serve_startup) fn old_session(&self, bot_id: &str) -> PathBuf {
        self.agent_dir.join("bot-service").join("sessions").join(format!("{bot_id}.json"))
    }
}

/// The service that runs the Bots' conversations. Nothing is opened or locked yet.
pub(in crate::serve_startup) fn open_bot_service(
    host: &Arc<BotHost>,
    bot_store: Arc<BotStore>,
    clock: Arc<dyn aiden_core::Clock>,
) -> Result<BotSessionService, String> {
    let (models, registries, opened) = (Arc::clone(host), Arc::clone(host), Arc::clone(host));
    let (resolving, limits, readmits) = (Arc::clone(host), Arc::clone(host), Arc::clone(host));
    let (preparing, states, erased) = (Arc::clone(host), Arc::clone(host), Arc::clone(host));
    let (writers, reported) = (Arc::clone(host), Arc::clone(host));
    let (connecting, troubles) = (Arc::clone(host), Arc::clone(host));
    let bots_dir = host.agent_dir.join("bots");
    let known: Arc<dyn Fn() -> BoxFuture<Result<HashSet<String>, String>> + Send + Sync> = Arc::new(move || {
        let (bot_store, bots_dir) = (Arc::clone(&bot_store), bots_dir.clone());
        Box::pin(async move { known_bots(&bot_store, &bots_dir) })
    });
    let options = BotSessionServiceOptions {
        profile_dir: host.agent_dir.clone(),
        config_dir: None,
        service_dir: None,
        models: Arc::new(move |slot| models.models.models_for(slot)),
        build_registry: Some(Arc::new(move |slot| registries.registry(slot))),
        resolve_model: Arc::new(|_| Box::pin(async { Ok(None) })),
        known_bot_ids: Some(known),
        after_paused: Vec::new(),
        delete_effects: vec![Arc::new(move |bot_id| {
            let host = Arc::clone(&erased);
            Box::pin(async move { host.owner()?.erase_bot(&bot_id).await })
        })],
        on_pause_error: None,
        on_deleted: None,
        now: Some(Arc::new(move || clock.now_ms())),
    };
    let hooks = BotSessionServiceHooks {
        resolve_model: Some(Arc::new(move |bot_id| {
            let host = Arc::clone(&resolving);
            Box::pin(async move {
                let failed = |message| BotModelFailure { message, authority: None };
                host.owner().map_err(failed)?.durable_model(&bot_id).map_err(failed)
            })
        })),
        spending_refusal: Some(Arc::new(move |bot_id, _| {
            let host = Arc::clone(&limits);
            Box::pin(async move { host.owner()?.spending_refusal(&bot_id, None) })
        })),
        connect_to_resume: Some(Arc::new(move |bot_id| {
            let host = Arc::clone(&connecting);
            Box::pin(async move { host.owner().map_err(BotSessionFailure::plain)?.connect_to_resume(&bot_id).await })
        })),
        problem: Some(Arc::new(move |bot_id| {
            let bots = troubles.owner().ok()?;
            Some(bots.authority.application.bot_problem(bot_id)?.message().to_owned())
        })),
        readmit: Some(Arc::new(move |bot_id| {
            let host = Arc::clone(&readmits);
            Box::pin(async move { host.owner()?.readmits(&bot_id).map_err(ToOwned::to_owned) })
        })),
        on_state_change: Some(Arc::new(move |bot_id, state| {
            states.tell_state(bot_id, state);
            if let Ok(bots) = states.owner() {
                bots.follow(bot_id);
                bots.bot_changed(bot_id);
            }
        })),
        on_routine_report: Some(Arc::new(move |bot_id| {
            if let Ok(bots) = reported.owner() {
                // The Bot does what it did, so its state alone would tell nobody.
                locked(&reported.told).remove(bot_id);
                bots.bot_changed(bot_id);
            }
        })),
        on_report: Some(Arc::new(|bot_id, error| {
            eprintln!("aiden: Bot {bot_id}: {}", aiden_shared::redaction::redact_diagnostic_text(error));
        })),
        prepare_tools: Some(Arc::new(move |slot, _| {
            let host = Arc::clone(&preparing);
            Box::pin(async move { host.prepare(&slot).await })
        })),
        on_session_open: Some(Arc::new(move |bot_id| opened.bring_over(bot_id))),
        before_delete: Some(Arc::new(move |bot_id| {
            let host = Arc::clone(&writers);
            Box::pin(async move { host.owner()?.stop_writing(&bot_id).await })
        })),
        // Another `aiden` command may look at the Bots of a running server.
        defer_profile_lock: true,
        idle_compaction: Some(DEFAULT_BOT_IDLE_COMPACTION),
        ..BotSessionServiceHooks::default()
    };
    create_bot_session_service_with_hooks(options, hooks)
}

/// Every Bot whose folder must stay. With no Bots at all that is every folder: a store that reads as
/// empty more likely was lost than leaves folders nobody wants.
fn known_bots(bot_store: &BotStore, bots_dir: &Path) -> Result<HashSet<String>, String> {
    let mut known: HashSet<String> = bot_store.stored_ids().map_err(|error| error.to_string())?.into_iter().collect();
    if known.is_empty()
        && let Ok(folders) = fs::read_dir(bots_dir)
    {
        let names = folders.flatten().map(|folder| folder.file_name().to_string_lossy().into_owned());
        known.extend(names.map(|name| bot_id_from_directory_name(&name).unwrap_or(name)));
    }
    known.insert(PENDING_PURGE.to_owned());
    Ok(known)
}

/// The folder in `bots` that names deleted Bots.
pub(in crate::serve_startup) const PENDING_PURGE: &str = "pending-purge";

impl BotHost {
    /// Installs the Bot's tools, sections and checks, or reads them again for the next turn.
    async fn prepare(&self, slot: &SessionSlot) -> Result<(), String> {
        self.owner()?.open_connections(slot.bot_id()).await?;
        let installed = locked(&self.extensions).get(slot).cloned();
        if let Some(extension) = installed {
            return extension.refresh().await;
        }
        require_bot_protected_roots()?;
        let bots = self.owner()?;
        let registry = locked(&self.registries).get(slot).cloned().ok_or(STOPPING)?;
        let extension = install_bot_extension_runtime(&registry, extension_config(&bots, slot)).await?;
        extension.refresh().await?;
        locked(&self.extensions).insert(slot.clone(), extension);
        Ok(())
    }
}

/// How the turns of one conversation of a Bot ask the server for everything (`bot-durable.ts:358-690`).
fn extension_config(bots: &Arc<CliBots>, slot: &SessionSlot) -> BotExtensionRuntimeConfig {
    let bot_id = slot.bot_id();
    let owner = Arc::downgrade(bots);
    // Each callback finds the Bots again: the runtime must not keep a stopped server alive.
    let bots_of = move || owner.upgrade().ok_or_else(|| STOPPING.to_owned());
    let (check, ask) = (bots_of.clone(), bots_of.clone());
    let checked = slot.clone();
    let mut config = BotExtensionRuntimeConfig::new(
        bot_id,
        Arc::new(move |call| {
            let (bots, slot) = (check(), checked.clone());
            Box::pin(async move { bots?.check_bot_tool(slot.bot_id(), call).await })
        }),
        Arc::new(move |request| {
            let bots = ask();
            Box::pin(async move { bots?.ask_person(request).await })
        }),
    );
    let clock = Arc::clone(&bots.clock);
    config.now = Some(Arc::new(move || clock.now_ms()));
    let (of, bot) = (bots_of.clone(), bot_id.to_owned());
    config.system_sections = Some(Arc::new(move |offered| {
        let (bots, bot_id, offered) = (of(), bot.clone(), offered.iter().cloned().collect::<HashSet<_>>());
        Box::pin(async move { bots?.bot_sections(&bot_id, &offered) })
    }));
    let (of, bot) = (bots_of.clone(), bot_id.to_owned());
    config.memory_section = Some(Arc::new(move |offered| {
        let (bots, bot_id) = (of(), bot.clone());
        Box::pin(async move {
            let bots = bots?;
            let memory = bots.host.memory.snapshot(&bot_id).map_err(|error| error.to_string())?;
            Ok(render_bot_memory_section(&memory, offered, bots.plans_routines(&bot_id)))
        })
    }));
    let (of, bot) = (bots_of.clone(), bot_id.to_owned());
    config.prompt_tail = Some(Arc::new(move |_| {
        let (bots, bot_id) = (of(), bot.clone());
        Box::pin(async move { Ok(with_bot_memory_edits("", &bots?.host.memory.take_edits(&bot_id))) })
    }));
    let (of, conversation) = (bots_of.clone(), slot.clone());
    config.current_tools = Some(Arc::new(move || {
        let (bots, slot) = (of(), conversation.clone());
        Box::pin(async move { bots?.bot_tools(&slot).await })
    }));
    let allows = with_bot_memory_ingress(Arc::new(bot_ingress_allows_tool));
    config.turn_allows = Some(Arc::new(move |name, request_ids| {
        let ids: Vec<Option<&str>> = request_ids.iter().map(Option::as_deref).collect();
        allows(name, &ids)
    }));
    config.turn_refusal = Some(Arc::new(|name, request_ids| {
        bot_ingress_refusal(name, &request_ids.iter().map(Option::as_deref).collect::<Vec<_>>())
    }));
    let of = bots_of.clone();
    config.readmit = Some(Arc::new(move |bot_id| {
        let answer =
            of().map(|bots| bots.readmits(bot_id).map_or_else(BotReadmission::refused, |()| BotReadmission::ok()));
        Box::pin(async move { answer })
    }));
    let of = bots_of.clone();
    config.image_input = Some(Arc::new(move |bot_id| {
        let (bots, bot_id) = (of(), bot_id.to_owned());
        Box::pin(async move { Ok(locked(&bots?.host.image_inputs).get(&bot_id).copied().unwrap_or(false)) })
    }));
    let (of, conversation) = (bots_of.clone(), slot.clone());
    config.hooks = Some(person_hooks(bots));
    config.spending = Some(BotSpendingHooks {
        refusal: Arc::new(move |_, request_ids| {
            let (bots, slot, ids) = (of(), conversation.clone(), request_ids.to_vec());
            Box::pin(async move {
                let bots = bots?;
                locked(&bots.host.answering).insert(slot.clone(), ids);
                let run = bots.host.routine_run(&slot);
                let refusal = bots.spending_refusal(slot.bot_id(), run.as_deref())?;
                if refusal.is_none() {
                    // The model is asked now, so the turn has begun and its message is in the conversation.
                    bots.tell_left_out(&slot).await;
                }
                Ok(refusal)
            })
        }),
        // Counted once for each response as it arrives, in [`ServeModelStream`]. This callback is given
        // the answers of earlier turns again after the Bot's session was closed and opened.
        record: Arc::new(|_, _, _| Box::pin(async { Ok(()) })),
    });
    config
}

/// Sends a Bot's requests to the model it is bound to, with the credentials it has now.
struct ServeModelStream {
    bots: Weak<CliBots>,
}

impl BotModelStream for ServeModelStream {
    fn generate(
        &self,
        slot: &SessionSlot,
        model: &BotModelSpec,
        request: DurableModelRequest,
        signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.answer(slot, model, request, signal, None)
    }

    fn generate_streaming(
        &self,
        slot: &SessionSlot,
        model: &BotModelSpec,
        request: DurableModelRequest,
        signal: BotSignal,
        partial: DurablePartialSink,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        self.answer(slot, model, request, signal, Some(partial))
    }
}

impl ServeModelStream {
    fn answer(
        &self,
        slot: &SessionSlot,
        model: &BotModelSpec,
        request: DurableModelRequest,
        signal: BotSignal,
        partial: Option<DurablePartialSink>,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        let (bots, slot, model) = (self.bots.upgrade(), slot.clone(), model.clone());
        Box::pin(async move {
            let bots = bots.ok_or_else(|| STOPPING.to_owned())?;
            bots.answer_request(&slot, &model, request, &signal, partial).await
        })
    }
}

/// Shows `partial` the text of an answer while it is written.
fn show_text(model: &aiden_pi_ai::Model, partial: DurablePartialSink) -> impl FnMut(&AssistantMessageEvent) + use<> {
    let mut live = AssistantMessage::pending(model, 0.0);
    let mut texts: Vec<(usize, String)> = Vec::new();
    move |event| {
        let AssistantMessageEvent::TextDelta { content_index, delta } = event else { return };
        match texts.iter_mut().find(|(index, _)| index == content_index) {
            Some((_, text)) => text.push_str(delta),
            None => texts.push((*content_index, delta.clone())),
        }
        let text =
            |(_, text): &(usize, String)| Content::Text(TextContent { text: text.clone(), text_signature: None });
        live.content = texts.iter().map(text).collect();
        partial(&live);
    }
}

/// A saved conversation as the messages a provider reads. The system prompt travels apart from them.
fn provider_messages(saved: Vec<Value>, model: &aiden_pi_ai::Model) -> Result<Vec<Message>, String> {
    let unreadable = "This Bot's saved conversation could not be read";
    let mut messages = Vec::with_capacity(saved.len());
    for mut message in saved.into_iter().filter(|message| message["role"] != "system") {
        let assistant = message["role"] == "assistant";
        let fields = message.as_object_mut().ok_or_else(|| format!("{unreadable}."))?;
        fields.entry("timestamp").or_insert_with(|| json!(0));
        if assistant {
            // A summary of what was compacted, and an answer an earlier version saved, carry only text.
            fields.entry("api").or_insert_with(|| json!(model.api));
            fields.entry("provider").or_insert_with(|| json!(model.provider));
            fields.entry("model").or_insert_with(|| json!(model.id));
            fields.entry("stopReason").or_insert_with(|| json!("stop"));
            fields.entry("usage").or_insert_with(|| json!(aiden_pi_ai::Usage::default()));
        }
        messages.push(serde_json::from_value(message).map_err(|error| format!("{unreadable}: {error}"))?);
    }
    Ok(messages)
}

impl CliBots {
    /// The model `bot_id` is bound to now, ready for its next turn. None when it has none.
    fn durable_model(self: &Arc<Self>, bot_id: &str) -> Result<Option<DurableModelRef>, String> {
        if self.bot_store.get(bot_id).map_err(|error| error.to_string())?.is_none() {
            return Err("This Bot no longer exists.".to_owned());
        }
        if !self.has_model(bot_id)? {
            return Ok(None);
        }
        let admitted = self.authority.admit(bot_id)?;
        let bound = &admitted.authority().provider;
        let resolved = self.admitted_model(&admitted, bound)?;
        let reads_images = resolved.model.input.iter().any(|input| input == "image");
        locked(&self.host.image_inputs).insert(bot_id.to_owned(), reads_images);
        let (provider, model_id) = (bound.source_provider_id.clone(), bound.source_model_id.clone());
        let stream = ServeModelStream { bots: Arc::downgrade(self) };
        let runtime = BotModelRuntime {
            model: BotModelSpec::new(provider.as_str(), model_id.as_str(), HashMap::new()),
            stream: Arc::new(stream),
            compaction: Some(self.compaction(resolved.model.context_window)),
        };
        self.host.models.register(bot_id, runtime);
        Ok(Some(DurableModelRef { provider, model_id }))
    }

    /// How the conversations of a Bot are shortened: main's CLI leaves it to pi-durable, which asks the
    /// Bot's hooks first (`beforeCompact`, bot-extension.ts:2216-2240).
    fn compaction(self: &Arc<Self>, context_window: f64) -> BotModelCompaction {
        let owner = Arc::downgrade(self);
        let spender = owner.clone();
        BotModelCompaction {
            may_ask: Arc::new(move |slot| {
                let bots = spender.upgrade().ok_or(STOPPING)?;
                let run = bots.host.routine_run(slot);
                bots.spending_refusal(slot.bot_id(), run.as_deref())?.map_or(Ok(()), Err)
            }),
            context_window: if context_window > 0.0 { context_window as usize } else { UNKNOWN_CONTEXT_WINDOW },
            before_compact: Arc::new(move |compaction| {
                let bots = owner.upgrade();
                Box::pin(async move {
                    let bots = bots.ok_or_else(|| STOPPING.to_owned())?;
                    bots.before_compact(compaction).await
                })
            }),
        }
    }

    /// Before a summary is asked for: it is paid from what the turn may spend, and the person's
    /// `PreCompact` hooks hear of it.
    async fn before_compact(&self, compaction: BotBeforeCompact) -> Result<Option<String>, String> {
        let slot = compaction.slot.clone();
        let answered = compaction.conversation.iter().flat_map(|conversation| {
            let inputs = conversation.running_inputs().into_iter();
            inputs.filter_map(|id| conversation.submission_by_id(id).ok().flatten().map(|input| input.request_id))
        });
        locked(&self.host.answering).insert(slot.clone(), answered.collect());
        if let Some(refusal) = self.spending_refusal(slot.bot_id(), self.host.routine_run(&slot).as_deref())? {
            return Err(refusal);
        }
        let extension = locked(&self.host.extensions).get(&slot).cloned();
        match extension {
            Some(extension) => Ok(extension.before_compact(compaction).await),
            None => Ok(None),
        }
    }

    /// Whether the person chose a model for `bot_id`. A Bot never falls back to another.
    pub(in crate::serve_startup) fn has_model(&self, bot_id: &str) -> Result<bool, String> {
        let model = blocking_here(|| self.capability_store.get_bot_model_authority(bot_id));
        Ok(model.map_err(|error| error.to_string())?.is_some())
    }

    /// Why `bot_id` may not spend more, for its month or for the routine `run`.
    pub(in crate::serve_startup) fn spending_refusal(
        &self,
        bot_id: &str,
        run: Option<&str>,
    ) -> Result<Option<String>, String> {
        let bot = self.get_bot(bot_id)?;
        let name = bot.as_ref().and_then(|bot| bot.get("name")).and_then(Value::as_str);
        self.spending.refusal(bot_id, name, run)
    }

    /// Whether the Bot may still do the work it was cut off from (`readmit`).
    fn readmits(&self, bot_id: &str) -> Result<(), &'static str> {
        if !matches!(self.get_bot(bot_id), Ok(Some(_))) {
            return Err("bot_missing");
        }
        self.authority.admit(bot_id).map(drop).map_err(|_| "access_changed")
    }

    /// What every durable Bot is told (`packages/cli/src/bots.ts:711-716`, `bot-durable.ts:385-389`).
    fn bot_sections(&self, bot_id: &str, offered: &HashSet<String>) -> Result<Vec<String>, String> {
        let bot = self.get_bot(bot_id)?.ok_or_else(|| "This Bot no longer exists.".to_owned())?;
        let name = bot.get("name").and_then(Value::as_str).unwrap_or(bot_id);
        let instructions = bot.get("instructions").and_then(Value::as_str).unwrap_or("").trim();
        let admitted = self.authority.admit(bot_id)?;
        Ok(vec![
            format!(
                "You are {name}. Follow these Bot instructions within the granted tools and access:\n{instructions}"
            ),
            format!(
                "Working directory: {}. Use only the offered tools within their granted locations.",
                admitted.authority().working_directory
            ),
            bot_routine_guidance(offered),
        ])
    }

    /// Answers one request of a Bot's turn, and counts what it cost.
    async fn answer_request(
        &self,
        slot: &SessionSlot,
        model: &BotModelSpec,
        request: DurableModelRequest,
        signal: &BotSignal,
        partial: Option<DurablePartialSink>,
    ) -> Result<AssistantMessage, String> {
        let bot_id = slot.bot_id();
        let admitted = self.authority.admit(bot_id)?;
        let bound = &admitted.authority().provider;
        if bound.source_provider_id != model.provider || bound.source_model_id != model.model_id {
            return Err("The Bot model changed.".to_owned());
        }
        let resolved = self.admitted_model(&admitted, bound)?;
        admitted.revalidate()?;
        let registry = locked(&self.host.registries).get(slot).cloned().ok_or(STOPPING)?;
        let declared: Vec<Tool> = request
            .tool_names
            .iter()
            .filter_map(|name| registry.tool(name))
            .map(|tool| Tool {
                name: tool.name,
                description: tool.description,
                parameters: to_aiden(&tool.parameters),
                constrained_sampling: None,
            })
            .collect();
        let context = Context {
            system_prompt: request.system_prompt,
            messages: provider_messages(request.messages, &resolved.model)?,
            tools: (!declared.is_empty()).then_some(declared),
        };
        let priced = resolved.model.clone();
        // The answer stops with the turn, and with the access the Bot was admitted with.
        let asking = BotSignal::new();
        // Also when the turn no longer waits for the answer: its request must not run on.
        let stopped = signal.add_listener({
            let asking = asking.clone();
            move || asking.abort("This operation was aborted")
        });
        let mut message = {
            let answer = self.ask_model(resolved, context, SimpleStreamOptions::default(), "chat", &asking, partial);
            tokio::pin!(answer);
            tokio::select! {
                answer = &mut answer => answer?,
                () = signal.cancelled() => {
                    asking.abort(signal.reason_or("This operation was aborted"));
                    answer.await?
                }
                () = admitted.ended() => {
                    asking.abort(admitted.signal().reason());
                    answer.await?
                }
            }
        };
        signal.remove_listener(stopped);
        let cost = compute_bot_message_cost_usd(&message, &priced);
        if message.stop_reason != StopReason::Aborted {
            let local = matches!(model.provider.as_str(), "ollama" | "lmstudio");
            let auth_type = self.provider_auth_type(&model.provider);
            let run = self.host.routine_run(slot);
            self.spending.record_request(bot_id, run.as_deref(), cost, local, auth_type.as_deref())?;
        }
        message.usage.cost.total = cost;
        Ok(message)
    }

    /// One provider request, written to this computer's usage.
    pub(in crate::serve_startup) async fn ask_model(
        &self,
        resolved: ResolvedCliRuntime,
        context: Context,
        options: SimpleStreamOptions,
        purpose: &'static str,
        signal: &BotSignal,
        partial: Option<DurablePartialSink>,
    ) -> Result<AssistantMessage, String> {
        let options = SimpleStreamOptions { api_key: resolved.api_key.clone(), ..options };
        let abort = AbortHandle::new();
        let stopped = abort.clone();
        let listener = signal.add_listener(move || stopped.abort());
        let dir = self.agent_dir.clone();
        let answered = tokio::task::spawn_blocking(move || {
            let mut show = partial.map(|partial| show_text(&resolved.model, partial));
            let message = resolved.stream_observed(&context, &options, abort, None, None, &mut |event| {
                if let Some(show) = &mut show {
                    show(event);
                }
            })?;
            let _ignored = record_usages(&dir, purpose, std::slice::from_ref(&message));
            Ok(message)
        });
        let answered = answered.await.map_err(|error| error.to_string());
        signal.remove_listener(listener);
        answered?
    }

    /// Tells everyone who waits for `bot_id` or watches it that it changed.
    pub(in crate::serve_startup) fn bot_changed(self: &Arc<Self>, bot_id: &str) {
        self.host.changed.notify_waiters();
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        {
            let mut telling = locked(&self.host.telling);
            if let Some(again) = telling.get_mut(bot_id) {
                *again = true;
                return;
            }
            telling.insert(bot_id.to_owned(), false);
        }
        let (bots, bot_id) = (Arc::clone(self), bot_id.to_owned());
        runtime.spawn(async move {
            loop {
                if let Ok(state) = bots.bot_service.state(&bot_id).await {
                    bots.host.tell_state(&bot_id, &state);
                }
                let mut telling = locked(&bots.host.telling);
                match telling.get_mut(&bot_id) {
                    Some(again) if *again => *again = false,
                    _ => {
                        telling.remove(&bot_id);
                        return;
                    }
                }
            }
        });
    }

    /// Watches the open conversation of `bot_id`: a turn that ends, and one that starts from the queue,
    /// change nothing the service reports.
    fn follow(self: &Arc<Self>, bot_id: &str) {
        let Ok(runtime) = tokio::runtime::Handle::try_current() else { return };
        if locked(&self.host.followed).get(bot_id).is_some_and(|conversation| !conversation.is_closed()) {
            return;
        }
        let (bots, bot_id) = (Arc::downgrade(self), bot_id.to_owned());
        let service = self.bot_service.clone();
        runtime.spawn(async move {
            let Ok(conversation) = service.conversation(&bot_id).await else { return };
            {
                let Some(bots) = bots.upgrade() else { return };
                let mut followed = locked(&bots.host.followed);
                if followed.get(&bot_id).is_some_and(|other| !other.is_closed()) {
                    return;
                }
                followed.insert(bot_id.clone(), conversation.clone());
            }
            let mut changes = conversation.changes();
            while !conversation.is_closed() {
                let change = timeout(Duration::from_secs(1), changes.recv()).await;
                let Some(bots) = bots.upgrade() else { return };
                match change {
                    Err(_) => {}
                    Ok(Err(broadcast::error::RecvError::Closed)) => break,
                    Ok(_) => bots.bot_changed(&bot_id),
                }
            }
            let Some(bots) = bots.upgrade() else { return };
            bots.host.changed.notify_waiters();
            let mut followed = locked(&bots.host.followed);
            if followed.get(&bot_id).is_some_and(DurableConversation::is_closed) {
                followed.remove(&bot_id);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// rust-only: a list of Bots that reads as empty makes every folder one that stays, and is no error:
    /// the server then goes on to the turns that wait for Resume (harness-host.ts:779-794)
    #[test]
    fn with_no_bots_every_folder_stays() {
        let dir = tempfile::tempdir().unwrap();
        let store = BotStore::at(dir.path().join("bot-service"));
        let bots = dir.path().join("bots");
        assert_eq!(known_bots(&store, &bots), Ok(HashSet::from([PENDING_PURGE.to_owned()])));
        for folder in ["bot~3a1", "bot_2", "bot:3"] {
            fs::create_dir_all(bots.join(folder)).unwrap();
        }
        let all = ["bot:1", "bot_2", "bot:3", PENDING_PURGE].map(ToOwned::to_owned);
        assert_eq!(known_bots(&store, &bots), Ok(HashSet::from(all)));
    }
}
