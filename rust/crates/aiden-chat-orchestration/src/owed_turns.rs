//! `main/services/chat-owed-turns.ts`: the chat's next turn, owed because its run ended before Pi
//! read saved input.
//!
//! Pi closes a run's queues at `agent_end`, but the host may still be saving input that admission
//! accepted a moment earlier, and a run can end on a turn that never polls its queues. Either way
//! the input is already in the chat, so the chat owes it a turn. Admission takes a hold before it
//! saves input and registers the input here when the run's queue no longer takes it; the run
//! reports the saved input Pi never read when it settles. Once the run has settled and every hold
//! is released, the owed turn starts exactly once.
//!
//! Nothing starts when the run recorded a Stop, when the chat is being deleted, or when the app is
//! quitting: the input stays as history. A Stop that reached the run after it recorded its outcome
//! stops the owed turn at once instead, so the person sees exactly one stopped turn.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crate::admission::run_input::{OwedChatInput, OwedInputHold};

/// `OwedTurnPlan`: the chat's next turn.
#[derive(Debug, Clone, PartialEq)]
pub struct OwedTurnPlan<Context, Origin> {
    /// The chat that owes the turn.
    pub chat_id: String,
    /// The run that ended without answering `inputs`.
    pub settled_stream_id: String,
    /// What the settling run ran with (provider, model, folder), for the owed turn.
    pub context: Context,
    /// Saved input in the order it was committed; the last one is the turn's prompt.
    pub inputs: Vec<OwedChatInput>,
    /// Set when Stop reached the run after it had already recorded its own outcome. The owed turn
    /// then starts only to stop at once with this origin.
    pub stop_origin: Option<Origin>,
}

/// `RunSettlement`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RunSettlement {
    /// Saved input Pi still held when the run ended, in queue order.
    pub committed: Vec<OwedChatInput>,
    /// The run already recorded a Stop, so the input it owed stays history.
    pub recorded_stop: bool,
}

/// What the owed turns need from the host.
pub trait OwedTurnHost<Context, Origin>: Send + Sync {
    /// True while main can no longer run a turn in this chat (deleting, or quitting).
    fn refuses(&self, chat_id: &str) -> bool;
    /// Starts the owed turn. Called at most once per run, never retried.
    fn start(&self, plan: OwedTurnPlan<Context, Origin>) -> Result<(), String>;
    /// A `start` that failed; the saved input stays in the chat as history.
    fn on_start_error(&self, _error: &str, _plan: &OwedTurnPlan<Context, Origin>) {}
}

struct Entry<Context, Origin> {
    id: u64,
    chat_id: String,
    owner_document_id: String,
    context: Context,
    holds: usize,
    registered: Vec<OwedChatInput>,
    committed: Vec<OwedChatInput>,
    stop: Option<Origin>,
    settled: Option<bool>,
}

struct State<Context, Origin> {
    entries: HashMap<String, Entry<Context, Origin>>,
    next_id: u64,
    shutting_down: bool,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Takes the run's plan when it is settled with every hold released, exactly once.
fn take_plan<Context, Origin>(
    state: &mut State<Context, Origin>,
    stream_id: &str,
    entry_id: u64,
    host: &dyn OwedTurnHost<Context, Origin>,
) -> Option<OwedTurnPlan<Context, Origin>> {
    let entry = state.entries.get(stream_id)?;
    if entry.settled.is_none() || entry.holds > 0 || entry.id != entry_id {
        return None;
    }
    let entry = state.entries.remove(stream_id)?;
    if state.shutting_down || entry.settled == Some(true) || host.refuses(&entry.chat_id) {
        return None;
    }
    let mut seen: Vec<String> = Vec::new();
    let mut inputs: Vec<OwedChatInput> = Vec::new();
    for input in entry.committed.into_iter().chain(entry.registered) {
        if seen.contains(&input.message_id) {
            continue;
        }
        seen.push(input.message_id.clone());
        inputs.push(input);
    }
    if inputs.is_empty() {
        return None;
    }
    Some(OwedTurnPlan {
        chat_id: entry.chat_id,
        settled_stream_id: stream_id.to_owned(),
        context: entry.context,
        inputs,
        stop_origin: entry.stop,
    })
}

fn start_plan<Context: Clone, Origin: Clone>(
    host: &dyn OwedTurnHost<Context, Origin>,
    plan: OwedTurnPlan<Context, Origin>,
) {
    if let Err(error) = host.start(plan.clone()) {
        host.on_start_error(&error, &plan);
    }
}

/// `createChatOwedTurns(deps)`: owed turns for runs that end with saved input they never answered.
pub struct ChatOwedTurns<Context, Origin> {
    host: Arc<dyn OwedTurnHost<Context, Origin>>,
    state: Arc<Mutex<State<Context, Origin>>>,
}

impl<Context, Origin> Clone for ChatOwedTurns<Context, Origin> {
    fn clone(&self) -> Self {
        Self { host: self.host.clone(), state: self.state.clone() }
    }
}

impl<Context, Origin> std::fmt::Debug for ChatOwedTurns<Context, Origin> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatOwedTurns").finish_non_exhaustive()
    }
}

impl<Context, Origin> ChatOwedTurns<Context, Origin>
where
    Context: Clone + Send + Sync + 'static,
    Origin: Clone + Send + Sync + 'static,
{
    /// A registry over `host`.
    pub fn new(host: Arc<dyn OwedTurnHost<Context, Origin>>) -> Self {
        Self { host, state: Arc::new(Mutex::new(State { entries: HashMap::new(), next_id: 0, shutting_down: false })) }
    }

    /// A run that can owe its chat a turn has started.
    pub fn open(&self, stream_id: &str, run: OwedTurnRun<Context>) {
        let mut state = lock(&self.state);
        if state.shutting_down || state.entries.contains_key(stream_id) {
            return;
        }
        let id = state.next_id;
        state.next_id += 1;
        state.entries.insert(
            stream_id.to_owned(),
            Entry {
                id,
                chat_id: run.chat_id,
                owner_document_id: run.owner_document_id,
                context: run.context,
                holds: 0,
                registered: Vec::new(),
                committed: Vec::new(),
                stop: None,
                settled: None,
            },
        );
    }

    /// Holds the run's owed turn open while admission saves one input. `None` once the run's owed
    /// turn can no longer take input.
    pub fn hold(&self, stream_id: &str) -> Option<OwedTurnHold<Context, Origin>> {
        let mut state = lock(&self.state);
        let shutting_down = state.shutting_down;
        let entry = state.entries.get_mut(stream_id)?;
        if shutting_down || entry.stop.is_some() || self.host.refuses(&entry.chat_id) {
            return None;
        }
        entry.holds += 1;
        let entry_id = entry.id;
        drop(state);
        Some(OwedTurnHold {
            state: self.state.clone(),
            host: self.host.clone(),
            stream_id: stream_id.to_owned(),
            entry_id,
            open: Mutex::new(true),
        })
    }

    /// Stop reached this run, which may already have settled while input is still being saved.
    /// The first origin wins. True when this marked a run whose owed turn has not started yet; a
    /// named owner must be the run's.
    pub fn stop(&self, stream_id: &str, origin: Origin, owner_document_id: Option<&str>) -> bool {
        let mut state = lock(&self.state);
        let Some(entry) = state.entries.get_mut(stream_id) else { return false };
        if entry.stop.is_some() || owner_document_id.is_some_and(|owner| owner != entry.owner_document_id) {
            return false;
        }
        entry.stop = Some(origin);
        true
    }

    /// Stop reached every run of the chat.
    pub fn stop_chat(&self, chat_id: &str, origin: Origin) {
        for entry in lock(&self.state).entries.values_mut() {
            if entry.chat_id == chat_id && entry.stop.is_none() {
                entry.stop = Some(origin.clone());
            }
        }
    }

    /// Update the owning desktop document id after a cross-window handoff.
    pub fn rebind_owner(&self, stream_id: &str, from_document_id: &str, to_document_id: &str) {
        if let Some(entry) = lock(&self.state).entries.get_mut(stream_id)
            && entry.owner_document_id == from_document_id
        {
            entry.owner_document_id = to_document_id.to_owned();
        }
    }

    /// The app is quitting: no owed turn starts again in this process.
    pub fn shut_down(&self) {
        let mut state = lock(&self.state);
        state.shutting_down = true;
        state.entries.clear();
    }

    /// A settled run is still waiting for input that is being saved.
    pub fn is_holding(&self, chat_id: &str) -> bool {
        lock(&self.state)
            .entries
            .values()
            .any(|entry| entry.chat_id == chat_id && entry.settled.is_some() && entry.holds > 0)
    }

    /// The run has settled; its owed turn starts once no input is being saved. Idempotent.
    pub fn settle(&self, stream_id: &str, settlement: RunSettlement) {
        let (entry_id, plan) = {
            let mut state = lock(&self.state);
            let Some(entry) = state.entries.get_mut(stream_id) else { return };
            if entry.settled.is_some() {
                return;
            }
            entry.settled = Some(settlement.recorded_stop);
            entry.committed = settlement.committed;
            let entry_id = entry.id;
            let plan = take_plan(&mut state, stream_id, entry_id, self.host.as_ref());
            (entry_id, plan)
        };
        let _ = entry_id;
        if let Some(plan) = plan {
            start_plan(self.host.as_ref(), plan);
        }
    }

    /// Ends the run's ownership, then settles it. The run settles even when ending its ownership
    /// fails, so saved input is never left unanswered; the failure still reaches the caller.
    pub fn settle_after<E>(
        &self,
        stream_id: &str,
        end_ownership: impl FnOnce() -> Result<(), E>,
        settlement: RunSettlement,
    ) -> Result<(), E> {
        let ended = end_ownership();
        self.settle(stream_id, settlement);
        ended
    }
}

/// The run a [`ChatOwedTurns`] registry opens.
#[derive(Debug, Clone, PartialEq)]
pub struct OwedTurnRun<Context> {
    /// The chat the run belongs to.
    pub chat_id: String,
    /// The desktop document that owns it.
    pub owner_document_id: String,
    /// What the run ran with.
    pub context: Context,
}

/// One admission hold on a run's owed turn.
pub struct OwedTurnHold<Context, Origin> {
    state: Arc<Mutex<State<Context, Origin>>>,
    host: Arc<dyn OwedTurnHost<Context, Origin>>,
    stream_id: String,
    entry_id: u64,
    open: Mutex<bool>,
}

impl<Context, Origin> std::fmt::Debug for OwedTurnHold<Context, Origin> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwedTurnHold").field("stream_id", &self.stream_id).finish_non_exhaustive()
    }
}

impl<Context, Origin> OwedTurnHold<Context, Origin>
where
    Context: Clone + Send + Sync + 'static,
    Origin: Clone + Send + Sync + 'static,
{
    fn finalize(&self) {
        let plan = {
            let mut state = lock(&self.state);
            take_plan(&mut state, &self.stream_id, self.entry_id, self.host.as_ref())
        };
        if let Some(plan) = plan {
            start_plan(self.host.as_ref(), plan);
        }
    }
}

impl<Context, Origin> OwedInputHold for OwedTurnHold<Context, Origin>
where
    Context: Clone + Send + Sync + 'static,
    Origin: Clone + Send + Sync + 'static,
{
    fn register(&self, input: OwedChatInput) -> bool {
        let open = lock(&self.open);
        if !*open {
            return false;
        }
        drop(open);
        let mut state = lock(&self.state);
        let closed = state.shutting_down;
        let Some(entry) = state.entries.get_mut(&self.stream_id) else { return false };
        if entry.id != self.entry_id || closed || entry.stop.is_some() || self.host.refuses(&entry.chat_id) {
            return false;
        }
        entry.registered.push(input);
        true
    }

    fn release(&self) {
        let mut open = lock(&self.open);
        if !*open {
            return;
        }
        *open = false;
        drop(open);
        {
            let mut state = lock(&self.state);
            // Only this hold's own run: a reopened stream id is a different entry.
            if let Some(entry) = state.entries.get_mut(&self.stream_id)
                && entry.id == self.entry_id
            {
                entry.holds = entry.holds.saturating_sub(1);
            }
        }
        self.finalize();
    }
}

/// `OwedTurnContext`: what a run that can owe its chat a turn ran with, for that turn.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct OwedTurnContext {
    /// The workspace the run was in.
    pub workspace_id: Option<String>,
    /// Provider id.
    pub provider_id: String,
    /// Model id.
    pub model: String,
    /// Reasoning effort.
    pub thinking_level: Option<crate::parse::ThinkingLevel>,
    /// Inline visuals preference.
    pub inline_visuals: Option<crate::parse::InlineVisualsMode>,
    /// A paired device sent the run, so its visuals stay snapshots.
    pub visual_audience: Option<String>,
    /// Tools the run's surface withheld, which the owed turn withholds too.
    pub exclude_tool_names: std::collections::BTreeSet<String>,
}

/// `OwedTurnStartRequest["options"]`: main-owned execution options for the owed turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwedTurnOptions {
    /// The stream id the owed turn runs under.
    pub turn_id: String,
    /// `chat`.
    pub usage_source: &'static str,
    /// Subagents are allowed.
    pub allow_subagents: bool,
    /// Tools withheld from the settled run stay withheld.
    pub exclude_tool_names: std::collections::BTreeSet<String>,
    /// A paired device's visual audience.
    pub visual_audience: Option<String>,
    /// The screened prompt's hook context.
    pub screened_prompt: ScreenedPrompt,
}

/// The prompt an owed turn starts from, with the hook context that screened it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScreenedPrompt {
    /// The last saved input's message id.
    pub message_id: String,
    /// Its hook context, joined across the owed inputs.
    pub context: Option<String>,
}

/// `OwedTurnStartRequest`.
#[derive(Debug, Clone, PartialEq)]
pub struct OwedTurnStartRequest {
    /// The ordinary turn's start params, with empty main-owned history.
    pub params: crate::parse::ParsedChatStart,
    /// Main-owned execution options.
    pub options: OwedTurnOptions,
}

/// `owedTurnStartRequest`: the owed turn's start request. It sets no access of its own and no
/// Assistant mode, so a workspace chat's owed turn follows the approval mode (Ask, Auto or Never
/// ask) the same as the turn the person started. It withholds only what the settled run's surface
/// withheld.
#[allow(clippy::expect_used, reason = "an owed plan always has at least one saved input")]
pub fn owed_turn_start_request<Origin>(
    plan: &OwedTurnPlan<OwedTurnContext, Origin>,
    stream_id: &str,
) -> OwedTurnStartRequest {
    let prompt = plan.inputs.last().expect("an owed plan always has one saved input");
    let hook_context = plan
        .inputs
        .iter()
        .filter_map(|input| input.hook_context.as_deref())
        .filter(|context| !context.is_empty())
        .collect::<Vec<_>>()
        .join("\n\n");
    let context = &plan.context;
    OwedTurnStartRequest {
        params: crate::parse::ParsedChatStart {
            chat_id: plan.chat_id.clone(),
            workspace_id: context.workspace_id.clone(),
            provider_id: context.provider_id.clone(),
            model: context.model.clone(),
            thinking_level: context.thinking_level,
            mode: None,
            visualize: false,
            inline_visuals: context.inline_visuals,
            design_view: None,
            messages: Vec::new(),
        },
        options: OwedTurnOptions {
            turn_id: stream_id.to_owned(),
            usage_source: "chat",
            allow_subagents: true,
            exclude_tool_names: context.exclude_tool_names.clone(),
            visual_audience: context.visual_audience.clone(),
            screened_prompt: ScreenedPrompt {
                message_id: prompt.message_id.clone(),
                context: (!hook_context.is_empty()).then_some(hook_context),
            },
        },
    }
}
