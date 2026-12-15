//! Test-support harness for the Bot memory parity tests.
//!
//! This is the Rust equivalent of the TS fixtures (`bot-runtime/test-support/{faux,harness,
//! fixtures}.ts`): a scripted faux model, an in-memory durable conversation with submissions,
//! routine/intro notices, Pi-style threshold compaction, and a hold-next-read seam. Domain code —
//! the memory store, service, tool, review scheduler, recall and compaction steering — is the
//! production code; only the runtime around it is simulated.

#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::type_complexity,
    clippy::collapsible_if,
    reason = "test-support harness: poisoned mutexes are fatal test failures and the seam types are intentionally explicit"
)]

use std::collections::VecDeque;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use serde_json::Value;

use aiden_core::Clock;

use super::review::{BotMemoryReviewOutcome, MemoryAuthority};
use super::service::BotMemoryRuntime;
use super::store::LoadedBotMemory;
use super::transcript::{
    BotToolEntry, CancelSignal, ContentPart, EntryData, EntryRecord, MemoryConversation, MemoryModel,
    MemoryReviewModel, Message, MessageContent, MessageRole, ModelRequest, PI_ASSISTANT_KIND, PI_COMPACTION_KIND,
    PI_TOOL_RESULT_KIND, PI_USER_KIND, StopReason, SubmissionRecord, ToolCall, ToolDeclaration, ToolOutput, text_of,
};
use super::types::{BotMemoryError, BotMemoryReviewEntryData};

/// A scripted faux model step.
pub type FauxStep = Arc<dyn Fn(&FauxRequest) -> Result<Message, String> + Send + Sync>;

/// One model request the faux model observed.
#[derive(Clone)]
pub struct FauxRequest {
    /// System prompt.
    pub system_prompt: String,
    /// Messages.
    pub messages: Vec<Message>,
    /// Tool declarations.
    pub tools: Vec<ToolDeclaration>,
    /// Cache retention.
    pub cache_retention: Option<&'static str>,
    /// Abort signal.
    pub signal: CancelSignal,
}

impl FauxRequest {
    /// The offered tool names (`getCurrentTools(messages).map(tool => tool.name)`).
    pub fn tool_names(&self) -> Vec<String> {
        self.tools.iter().map(|tool| tool.name.clone()).collect()
    }

    /// The text of the last user message (`lastUserText`).
    pub fn last_user_text(&self) -> String {
        self.messages
            .iter()
            .rev()
            .find(|message| message.role == MessageRole::User)
            .map(Message::text)
            .unwrap_or_default()
    }

    /// All user text joined with `"\n"` (`userText`).
    pub fn user_text(&self) -> String {
        self.messages
            .iter()
            .filter(|message| message.role == MessageRole::User)
            .map(Message::text)
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// A faux models registry (`createFauxModels`).
#[derive(Clone, Default)]
pub struct FauxModels {
    steps: Arc<Mutex<VecDeque<FauxStep>>>,
    calls: Arc<Mutex<Vec<FauxRequest>>>,
}

impl FauxModels {
    /// Script the model with these steps, consumed in order.
    pub fn new(steps: Vec<FauxStep>) -> Self {
        Self { steps: Arc::new(Mutex::new(steps.into_iter().collect())), calls: Arc::new(Mutex::new(Vec::new())) }
    }

    /// A model answering with fixed messages, then failing on further requests.
    pub fn from_messages(messages: Vec<Message>) -> Self {
        Self::new(messages.into_iter().map(step_message).collect())
    }

    /// Append a step.
    pub fn push(&self, step: FauxStep) {
        self.steps.lock().unwrap_or_else(|e| e.into_inner()).push_back(step);
    }

    /// Every request observed.
    pub fn calls(&self) -> Vec<FauxRequest> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The model port.
    pub fn model(&self) -> Arc<dyn MemoryModel> {
        Arc::new(FauxModelPort { models: self.clone() })
    }

    /// A review model wrapping this faux model.
    pub fn review_model(&self) -> MemoryReviewModel {
        MemoryReviewModel::new(self.model())
    }
}

struct FauxModelPort {
    models: FauxModels,
}

impl MemoryModel for FauxModelPort {
    fn complete_simple(&self, request: ModelRequest) -> Result<Message, BotMemoryError> {
        let observed = FauxRequest {
            system_prompt: request.system_prompt,
            messages: request.messages,
            tools: request.tools,
            cache_retention: request.cache_retention,
            signal: request.signal,
        };
        self.models.calls.lock().unwrap_or_else(|e| e.into_inner()).push(observed.clone());
        let step = self.models.steps.lock().unwrap_or_else(|e| e.into_inner()).pop_front();
        match step {
            Some(step) => step(&observed).map_err(BotMemoryError::Model),
            None => Err(BotMemoryError::Model("unexpected model request".to_owned())),
        }
    }
}

/// A faux assistant text answer (`fauxAssistantMessage(text)`).
pub fn faux_assistant_text(text: impl Into<String>) -> Message {
    Message::assistant_text(text, StopReason::Stop)
}

/// A faux assistant tool-use answer (`fauxAssistantMessage([...], { stopReason: "toolUse" })`).
pub fn faux_tool_use(calls: Vec<ToolCall>) -> Message {
    let parts = calls
        .into_iter()
        .map(|call| ContentPart::ToolCall { id: call.id, name: call.name, arguments: call.arguments })
        .collect();
    Message::assistant(parts, StopReason::ToolUse)
}

/// A text part.
pub fn faux_text(text: impl Into<String>) -> ContentPart {
    ContentPart::Text { text: text.into() }
}

static CALL_ID: AtomicUsize = AtomicUsize::new(1);

/// A faux tool call (`fauxToolCall`).
pub fn faux_tool_call(name: &str, arguments: Value) -> ToolCall {
    let id = CALL_ID.fetch_add(1, Ordering::SeqCst);
    ToolCall { id: format!("call-{id}"), name: name.to_owned(), arguments }
}

/// A step returning one fixed message.
pub fn step_message(message: Message) -> FauxStep {
    Arc::new(move |_request| Ok(message.clone()))
}

/// A step returning a fixed message (`fauxAssistantMessage(value)`).
pub fn step_value(message: Message) -> FauxStep {
    step_message(message)
}

/// A step that always fails with `message`.
pub fn step_error(message: &str) -> FauxStep {
    let message = message.to_owned();
    Arc::new(move |_request| Err(message.clone()))
}

/// The text of a message, or the joined text (`textOf`).
pub fn message_text(message: &Message) -> String {
    text_of(message)
}

/// `fakeMemoryAuthority`.
pub fn fake_memory_authority() -> MemoryAuthority {
    MemoryAuthority::new()
}

/// A hold-next-read seam for the memory store (`holdNextRead`).
#[derive(Default)]
pub struct HoldNextRead {
    armed: AtomicBool,
    reached: (Mutex<bool>, Condvar),
    resumed: (Mutex<bool>, Condvar),
}

impl HoldNextRead {
    /// A disarmed hold.
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Arm the next read.
    pub fn arm(&self) {
        self.armed.store(true, Ordering::SeqCst);
    }

    /// The store's read hook.
    pub fn hook(self: &Arc<Self>) -> Arc<dyn Fn(&Path) + Send + Sync> {
        let this = Arc::clone(self);
        Arc::new(move |_path| this.hit())
    }

    fn hit(&self) {
        if !self.armed.swap(false, Ordering::SeqCst) {
            return;
        }
        {
            let mut reached = self.reached.0.lock().unwrap_or_else(|e| e.into_inner());
            *reached = true;
            self.reached.1.notify_all();
        }
        let mut resumed = self.resumed.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*resumed {
            let (guard, _timeout) = self.resumed.1.wait_timeout(resumed, Duration::from_millis(5)).unwrap();
            resumed = guard;
        }
    }

    /// Block until the armed read is reached.
    pub fn wait_reached(&self) {
        let mut reached = self.reached.0.lock().unwrap_or_else(|e| e.into_inner());
        while !*reached {
            let (guard, _timeout) = self.reached.1.wait_timeout(reached, Duration::from_millis(5)).unwrap();
            reached = guard;
        }
    }

    /// Release the waiting read.
    pub fn resume(&self) {
        let mut resumed = self.resumed.0.lock().unwrap_or_else(|e| e.into_inner());
        *resumed = true;
        self.resumed.1.notify_all();
    }
}

/// Compaction settings (`settings.compaction`).
#[derive(Debug, Clone, Copy)]
pub struct CompactionSettings {
    /// Whether compaction runs.
    pub enabled: bool,
    /// Tokens reserved below the context window.
    pub reserve_tokens: i64,
    /// Tokens kept verbatim.
    pub keep_recent_tokens: usize,
    /// Background compaction headroom.
    pub background_tokens: i64,
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self { enabled: true, reserve_tokens: 16_384, keep_recent_tokens: 20_000, background_tokens: 0 }
    }
}

const CONTEXT_WINDOW: i64 = 200_000;

fn estimate_tokens_of_message(message: &Message) -> i64 {
    if let Some(usage) = message.usage_tokens {
        if usage > 0 {
            return usage;
        }
    }
    let chars = match &message.content {
        MessageContent::Text(text) => text.chars().count(),
        MessageContent::Parts(parts) => parts
            .iter()
            .map(|part| match part {
                ContentPart::Text { text } => text.chars().count(),
                ContentPart::Thinking { thinking } => thinking.chars().count(),
                ContentPart::ToolCall { name, arguments, .. } => {
                    name.chars().count() + arguments.to_string().chars().count()
                }
            })
            .sum(),
    };
    (chars as f64 / 3.5).ceil() as i64
}

fn estimate_tokens(messages: &[Message]) -> i64 {
    messages.iter().map(estimate_tokens_of_message).sum()
}

fn select_cut(contributions: &[Vec<Message>], keep_recent_tokens: usize, start: usize) -> Option<usize> {
    let mut candidates: Vec<usize> = Vec::new();
    for (index, messages) in contributions.iter().enumerate() {
        let Some(first) = messages.first() else {
            continue;
        };
        match first.role {
            MessageRole::Assistant => candidates.push(index),
            MessageRole::User => candidates.push(index),
            _ => {}
        }
    }
    let mut kept = 0i64;
    let mut cut: Option<usize> = None;
    for index in (start..contributions.len()).rev() {
        for message in &contributions[index] {
            kept += estimate_tokens_of_message(message);
        }
        if kept < i64::try_from(keep_recent_tokens).unwrap_or(i64::MAX) {
            continue;
        }
        cut = candidates.iter().copied().find(|candidate| *candidate >= index).or_else(|| candidates.last().copied());
        break;
    }
    let cut = cut?;
    if contributions[start..cut].iter().any(|messages| !messages.is_empty()) { Some(cut) } else { None }
}

/// Turn configuration captured by the test conversation.
pub struct TurnConfig {
    /// The Bot id.
    pub bot_id: String,
    /// Scripted model.
    pub model: FauxModels,
    /// Offered tools.
    pub tools: Vec<BotToolEntry>,
    /// Base system sections.
    pub system_sections: Vec<String>,
    /// Memory section renderer.
    pub memory_section: Option<Arc<dyn Fn(&LoadedBotMemory, bool) -> String + Send + Sync>>,
    /// Memory runtime (for snapshots).
    pub memory: Option<Arc<dyn BotMemoryRuntime>>,
    /// Compaction steering hook.
    pub before_compact: Option<super::compaction::BotCompactionSteering>,
    /// Compaction settings.
    pub compaction: CompactionSettings,
    /// Compaction observer.
    pub on_compact: Option<Arc<dyn Fn(&super::compaction::BotCompaction) + Send + Sync>>,
    /// Turn tool policy.
    pub turn_allows: super::tool::TurnAllows,
    /// Manual compaction instructions.
    pub compaction_instructions: Option<String>,
}

impl std::fmt::Debug for TurnConfig {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("TurnConfig").field("bot_id", &self.bot_id).finish_non_exhaustive()
    }
}

struct SubmissionEntry {
    request_id: Option<String>,
    record: SubmissionRecord,
}

/// An in-memory durable conversation (`Conversation` + `ConversationHarness`).
pub struct TestConversation {
    entries: Mutex<Vec<EntryRecord>>,
    submissions: Mutex<Vec<SubmissionEntry>>,
    next_id: AtomicUsize,
    head_marker: Mutex<Option<String>>,
    first_kept: Mutex<Option<String>>,
    config: Mutex<Option<Arc<TurnConfig>>>,
    order: AtomicUsize,
    served: Mutex<usize>,
    served_condvar: Condvar,
}

impl TestConversation {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            entries: Mutex::new(Vec::new()),
            submissions: Mutex::new(Vec::new()),
            next_id: AtomicUsize::new(1),
            head_marker: Mutex::new(None),
            first_kept: Mutex::new(None),
            config: Mutex::new(None),
            order: AtomicUsize::new(0),
            served: Mutex::new(0),
            served_condvar: Condvar::new(),
        })
    }

    fn set_config(&self, config: Arc<TurnConfig>) {
        *self.config.lock().unwrap_or_else(|e| e.into_inner()) = Some(config);
    }

    fn config(&self) -> Arc<TurnConfig> {
        self.config.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("conversation opened by a harness")
    }

    fn next_entry_id(&self) -> String {
        format!("entry:{}", self.next_id.fetch_add(1, Ordering::SeqCst))
    }

    fn append_internal(&self, kind: &str, data: Option<EntryData>, model: Vec<Message>) -> EntryRecord {
        let entry = EntryRecord::new(self.next_entry_id(), kind, data, model);
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).push(entry.clone());
        entry
    }

    /// All committed entries, oldest first (`conversation.entries()`).
    pub fn entries(&self) -> Vec<EntryRecord> {
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Entries in the current model context: the head marker, then the entries from `first_kept`.
    pub fn context_entries(&self) -> Vec<EntryRecord> {
        let entries = self.entries.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let head_marker = self.head_marker.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let first_kept = self.first_kept.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let Some(head_id) = head_marker else {
            return entries;
        };
        let Some(head) = entries.iter().find(|entry| entry.id == head_id).cloned() else {
            return entries;
        };
        let mut context = vec![head];
        if let Some(first_kept) = first_kept {
            let start_index = entries.iter().position(|entry| entry.id == first_kept).unwrap_or(entries.len());
            context.extend(entries.into_iter().skip(start_index).filter(|entry| entry.kind != PI_COMPACTION_KIND));
        }
        context
    }

    /// The newest `count` entries, oldest first.
    pub fn last_entries(&self, count: usize) -> Vec<EntryRecord> {
        let entries = self.entries();
        let start = entries.len().saturating_sub(count);
        entries.into_iter().skip(start).collect()
    }

    /// Append a host entry (`conversation.submit({type: "write", ...})`).
    pub fn submit_write(&self, kind: &str, data: Option<EntryData>) -> EntryRecord {
        self.append_internal(kind, data, Vec::new())
    }

    /// A submission handle (`await conversation.submit(...)`).
    pub fn submit_input(self: &Arc<Self>, text: &str, request_id: Option<&str>) -> SubmissionHandle {
        self.submit_typed_input(text, request_id, PI_USER_KIND, None)
    }

    /// Submit an input with its own host-owned entry kind and data.
    pub fn submit_typed_input(
        self: &Arc<Self>,
        text: &str,
        request_id: Option<&str>,
        kind: &str,
        data: Option<EntryData>,
    ) -> SubmissionHandle {
        let mut message = Message::user(text.to_owned());
        message.timestamp = Some(1_000 + self.next_id.load(Ordering::SeqCst) as i64);
        let entry = self.append_internal(kind, data, vec![message]);
        let index = {
            let mut submissions = self.submissions.lock().unwrap_or_else(|e| e.into_inner());
            submissions.push(SubmissionEntry {
                request_id: request_id.map(ToOwned::to_owned),
                record: SubmissionRecord {
                    kind: "input".to_owned(),
                    entry: Some(entry.id.clone()),
                    status: "queued".to_owned(),
                    answer: None,
                },
            });
            submissions.len() - 1
        };
        let order = self.order.fetch_add(1, Ordering::SeqCst);
        let conversation = Arc::clone(self);
        let text = text.to_owned();
        let request_id = request_id.map(ToOwned::to_owned);
        let join = std::thread::spawn(move || {
            {
                let mut served = conversation.served.lock().unwrap_or_else(|e| e.into_inner());
                while *served != order {
                    let (guard, _timeout) =
                        conversation.served_condvar.wait_timeout(served, Duration::from_millis(2)).unwrap();
                    served = guard;
                }
            }
            let config = conversation.config();
            let result = run_turn(&conversation, &config, &entry, &text, request_id.as_deref());
            if result.is_ok() {
                let answer = conversation
                    .entries()
                    .iter()
                    .rev()
                    .find(|candidate| candidate.kind == PI_ASSISTANT_KIND)
                    .map(|candidate| candidate.id.clone());
                let mut submissions = conversation.submissions.lock().unwrap_or_else(|e| e.into_inner());
                if let Some(submission) = submissions.get_mut(index) {
                    submission.record.status = "done".to_owned();
                    submission.record.answer = answer;
                }
            }
            let mut served = conversation.served.lock().unwrap_or_else(|e| e.into_inner());
            *served += 1;
            conversation.served_condvar.notify_all();
        });
        SubmissionHandle { join: Some(join) }
    }

    /// Memory-review markers, newest last.
    pub fn markers(&self) -> Vec<BotMemoryReviewEntryData> {
        self.entries()
            .into_iter()
            .filter(|entry| entry.kind == super::types::BOT_MEMORY_REVIEW_ENTRY_KIND)
            .filter_map(|entry| match entry.data {
                Some(EntryData::Review(data)) => Some(data),
                _ => None,
            })
            .collect()
    }

    /// Tool results in order (`botToolResults`).
    pub fn tool_results(&self) -> Vec<RecordedToolResult> {
        self.entries()
            .into_iter()
            .filter(|entry| entry.kind == PI_TOOL_RESULT_KIND)
            .filter_map(|entry| {
                let message = entry.first_message()?.clone();
                Some(RecordedToolResult {
                    tool_name: message.tool_name.clone().unwrap_or_default(),
                    is_error: message.is_error,
                    text: message.text(),
                    content: message.content,
                })
            })
            .collect()
    }

    /// Run one manual compaction (`service.compact`).
    pub fn compact_manual(self: &Arc<Self>, reason: &str, instructions: Option<&str>) -> bool {
        let config = self.config();
        compact_now(self, &config, reason, instructions)
    }

    fn submission(&self, request_id: &str) -> Option<SubmissionRecord> {
        self.submissions
            .lock()
            .unwrap()
            .iter()
            .find(|submission| submission.request_id.as_deref() == Some(request_id))
            .map(|submission| submission.record.clone())
    }
}

impl MemoryConversation for TestConversation {
    fn entries(&self) -> Vec<EntryRecord> {
        TestConversation::entries(self)
    }

    fn append_entry(&self, kind: &str, data: Option<EntryData>, model: Vec<Message>) -> EntryRecord {
        self.append_internal(kind, data, model)
    }

    fn submission_by_request(&self, request_id: &str) -> Option<SubmissionRecord> {
        self.submission(request_id)
    }
}

/// A recorded tool result.
#[derive(Debug, Clone)]
pub struct RecordedToolResult {
    /// Tool name.
    pub tool_name: String,
    /// Whether it failed.
    pub is_error: bool,
    /// Its text.
    pub text: String,
    /// Its content parts.
    pub content: MessageContent,
}

/// A handle to a submitted turn (`submission.wait(ctx)`).
pub struct SubmissionHandle {
    join: Option<std::thread::JoinHandle<()>>,
}

impl SubmissionHandle {
    /// Wait for the turn to finish.
    pub fn wait(mut self) {
        if let Some(join) = self.join.take() {
            drop(join.join());
        }
    }
}

fn tool_declarations(tools: &[BotToolEntry], conversation: &Arc<dyn MemoryConversation>) -> Vec<ToolDeclaration> {
    tools.iter().map(|entry| entry.bind_to(Arc::clone(conversation)).declaration()).collect()
}

fn system_prompt_for(config: &TurnConfig, memory_offered: bool) -> String {
    let mut sections = config.system_sections.clone();
    if let (Some(render), Some(memory)) = (&config.memory_section, &config.memory) {
        match memory.snapshot(&config.bot_id) {
            Ok(snapshot) => sections.push(render(&snapshot, memory_offered)),
            Err(_) => sections.push(String::new()),
        }
    }
    sections.join("\n")
}

fn run_turn(
    conversation: &Arc<TestConversation>,
    config: &Arc<TurnConfig>,
    input: &EntryRecord,
    _text: &str,
    request_id: Option<&str>,
) -> Result<(), BotMemoryError> {
    let memory_conversation: Arc<dyn MemoryConversation> = conversation.clone();
    let tools = config.tools.clone();
    let request_ids = [request_id];
    let mut compacted_this_turn = false;
    let turn_signal = CancelSignal::new();
    for _ in 0..12 {
        if !compacted_this_turn {
            let context = conversation.context_entries();
            let messages: Vec<Message> =
                context.iter().flat_map(|entry| entry.model.clone().unwrap_or_default()).collect();
            let tokens = estimate_tokens(&messages);
            let blocking = CONTEXT_WINDOW - config.compaction.reserve_tokens;
            let background = blocking - config.compaction.background_tokens;
            let over = tokens > blocking || (config.compaction.background_tokens > 0 && tokens > background);
            if over {
                let contributions: Vec<Vec<Message>> =
                    context.iter().map(|entry| entry.model.clone().unwrap_or_default()).collect();
                let start = usize::from(conversation.head_marker.lock().unwrap_or_else(|e| e.into_inner()).is_some());
                if select_cut(&contributions, config.compaction.keep_recent_tokens, start).is_some() {
                    compacted_this_turn = true;
                    compact_now(conversation, config, "threshold", None);
                }
            }
        }
        let declarations = tool_declarations(&tools, &memory_conversation);
        let memory_offered = declarations.iter().any(|declaration| declaration.name == "bot_memory");
        let system_prompt = system_prompt_for(config, memory_offered);
        let messages: Vec<Message> =
            conversation.context_entries().iter().flat_map(|entry| entry.model.clone().unwrap_or_default()).collect();
        let answer = config.model.model().complete_simple(ModelRequest {
            system_prompt,
            messages,
            tools: declarations,
            max_tokens: 0,
            cache_retention: None,
            signal: turn_signal.clone(),
        })?;
        let mut stored_answer = answer.clone();
        if stored_answer.timestamp.is_none() {
            stored_answer.timestamp = Some(1_000 + conversation.next_id.load(Ordering::SeqCst) as i64);
        }
        conversation.append_internal(PI_ASSISTANT_KIND, None, vec![stored_answer]);
        let calls = answer.tool_calls();
        if answer.stop_reason != Some(StopReason::ToolUse) || calls.is_empty() {
            break;
        }
        for call in calls {
            let bound = tools
                .iter()
                .map(|entry| entry.bind_to(Arc::clone(&memory_conversation)))
                .find(|tool| tool.declaration().name == call.name);
            let Some(tool) = bound else {
                let mut message =
                    Message::tool_result(call.id.clone(), call.name.clone(), vec![faux_text("No such tool.")], true);
                message.timestamp = Some(0);
                conversation.append_internal(PI_TOOL_RESULT_KIND, None, vec![message]);
                continue;
            };
            if !(config.turn_allows)(&call.name, &request_ids) {
                let refusal = super::tool::bot_ingress_refusal(&call.name, &request_ids);
                let mut message = Message::tool_result(
                    call.id.clone(),
                    call.name.clone(),
                    vec![ContentPart::Text { text: refusal }],
                    true,
                );
                message.timestamp = Some(0);
                conversation.append_internal(PI_TOOL_RESULT_KIND, None, vec![message]);
                continue;
            }
            match tool.execute(&call.id, &call.arguments, &turn_signal) {
                Ok(ToolOutput { content, is_error, .. }) => {
                    let mut message = Message::tool_result(call.id.clone(), call.name.clone(), content, is_error);
                    message.timestamp = Some(0);
                    conversation.append_internal(PI_TOOL_RESULT_KIND, None, vec![message]);
                }
                Err(error) => {
                    return Err(error);
                }
            }
        }
    }
    let _ = input;
    Ok(())
}

fn compact_now(
    conversation: &Arc<TestConversation>,
    config: &TurnConfig,
    reason: &str,
    instructions: Option<&str>,
) -> bool {
    let context = conversation.context_entries();
    let contributions: Vec<Vec<Message>> =
        context.iter().map(|entry| entry.model.clone().unwrap_or_default()).collect();
    let start = usize::from(conversation.head_marker.lock().unwrap_or_else(|e| e.into_inner()).is_some());
    let Some(cut) = select_cut(&contributions, config.compaction.keep_recent_tokens, start) else {
        return false;
    };
    let entries: Vec<EntryRecord> = context.iter().take(cut).cloned().collect();
    let messages: Vec<Message> = entries.iter().flat_map(|entry| entry.model.clone().unwrap_or_default()).collect();
    let compaction = super::compaction::BotCompaction {
        reason: reason.to_owned(),
        entries: entries.clone(),
        messages: messages.clone(),
        first_kept: context.get(cut).map(|entry| entry.id.clone()),
        instructions: instructions.map(ToOwned::to_owned),
    };
    if let Some(on_compact) = &config.on_compact {
        on_compact(&compaction);
    }
    let offer = super::compaction::BotCompactionOffer {
        memory_offered: true,
        conversation: Some(Arc::clone(conversation) as Arc<dyn MemoryConversation>),
    };
    let decision = match &config.before_compact {
        Some(steer) => steer(&config.bot_id, &compaction, &offer, &super::compaction::CompactionContext::default()),
        None => Ok(None),
    };
    let summary = match decision {
        Ok(Some(summary)) => Some(summary.summary),
        Ok(None) => pi_summary(config, &messages),
        Err(_) => None,
    };
    let Some(summary) = summary else {
        return false;
    };
    let entry = conversation.append_internal(
        PI_COMPACTION_KIND,
        None,
        vec![Message::assistant_text(summary, StopReason::Stop)],
    );
    *conversation.head_marker.lock().unwrap_or_else(|e| e.into_inner()) = Some(entry.id);
    *conversation.first_kept.lock().unwrap_or_else(|e| e.into_inner()) = compaction.first_kept.clone();
    true
}

fn pi_summary(config: &TurnConfig, messages: &[Message]) -> Option<String> {
    let prompt = format!(
        "<conversation>\n{}\n</conversation>\n\n{}",
        super::compaction::serialize_for_summary(messages),
        "The messages above are a conversation to summarize. Create a structured context checkpoint summary."
    );
    let answer = config
        .model
        .model()
        .complete_simple(ModelRequest {
            system_prompt: super::compaction::pi_summarization_system_prompt().to_owned(),
            messages: vec![Message::user(prompt)],
            tools: Vec::new(),
            max_tokens: 16_384,
            cache_retention: Some("none"),
            signal: CancelSignal::new(),
        })
        .ok()?;
    let text = answer.text_parts().join("\n").trim().to_owned();
    if text.is_empty() { None } else { Some(text) }
}

/// Harness options (`openBotHarness`).
pub struct TestHarnessOptions {
    /// The Bot id.
    pub bot_id: String,
    /// Scripted model.
    pub model: FauxModels,
    /// Base system sections.
    pub system_sections: Vec<String>,
    /// Offered tools.
    pub tools: Vec<BotToolEntry>,
    /// Memory runtime.
    pub memory: Option<Arc<dyn BotMemoryRuntime>>,
    /// Memory section renderer.
    pub memory_section: Option<Arc<dyn Fn(&LoadedBotMemory, bool) -> String + Send + Sync>>,
    /// Compaction steering.
    pub before_compact: Option<super::compaction::BotCompactionSteering>,
    /// Compaction settings.
    pub compaction: CompactionSettings,
    /// Compaction observer.
    pub on_compact: Option<Arc<dyn Fn(&super::compaction::BotCompaction) + Send + Sync>>,
    /// Turn tool policy.
    pub turn_allows: super::tool::TurnAllows,
    /// Manual compaction instructions.
    pub compaction_instructions: Option<String>,
}

impl TestHarnessOptions {
    /// Required options.
    pub fn new(bot_id: impl Into<String>, model: FauxModels) -> Self {
        Self {
            bot_id: bot_id.into(),
            model,
            system_sections: vec!["<base>B</base>".to_owned()],
            tools: Vec::new(),
            memory: None,
            memory_section: None,
            before_compact: None,
            compaction: CompactionSettings::default(),
            on_compact: None,
            turn_allows: Arc::new(|_, _| true),
            compaction_instructions: None,
        }
    }

    /// Set the base system sections.
    pub fn with_system_sections(mut self, sections: Vec<String>) -> Self {
        self.system_sections = sections;
        self
    }

    /// Offer tools.
    pub fn with_tools(mut self, tools: Vec<BotToolEntry>) -> Self {
        self.tools = tools;
        self
    }

    /// Attach the memory runtime.
    pub fn with_memory(mut self, memory: Arc<dyn BotMemoryRuntime>) -> Self {
        self.memory = Some(memory);
        self
    }

    /// Attach the memory section renderer.
    pub fn with_memory_section(mut self, render: Arc<dyn Fn(&LoadedBotMemory, bool) -> String + Send + Sync>) -> Self {
        self.memory_section = Some(render);
        self
    }

    /// Attach compaction steering.
    pub fn with_before_compact(mut self, steering: super::compaction::BotCompactionSteering) -> Self {
        self.before_compact = Some(steering);
        self
    }

    /// Set compaction settings.
    pub fn with_compaction(mut self, compaction: CompactionSettings) -> Self {
        self.compaction = compaction;
        self
    }

    /// Observe compactions.
    pub fn with_on_compact(mut self, on_compact: Arc<dyn Fn(&super::compaction::BotCompaction) + Send + Sync>) -> Self {
        self.on_compact = Some(on_compact);
        self
    }

    /// Set the turn tool policy.
    pub fn with_turn_allows(mut self, turn_allows: super::tool::TurnAllows) -> Self {
        self.turn_allows = turn_allows;
        self
    }

    /// Set manual compaction instructions.
    pub fn with_compaction_instructions(mut self, instructions: impl Into<String>) -> Self {
        self.compaction_instructions = Some(instructions.into());
        self
    }
}

/// A harness around one Bot conversation (`openBotHarness`).
pub struct TestHarness {
    /// The conversation.
    pub conversation: Arc<TestConversation>,
    /// The memory runtime, when opened with one.
    pub memory: Option<Arc<dyn BotMemoryRuntime>>,
}

impl TestHarness {
    /// Send a person input (`service.send`).
    pub fn send(&self, _bot_id: &str, text: &str) -> SubmissionHandle {
        self.conversation.submit_input(text, None)
    }

    /// Send a person input with a request id.
    pub fn send_with_request(&self, text: &str, request_id: &str) -> SubmissionHandle {
        self.conversation.submit_input(text, Some(request_id))
    }

    /// Wait for a turn (`service.awaitReply`).
    pub fn await_reply(&self, handle: SubmissionHandle) {
        handle.wait();
    }

    /// Run a manual compaction (`service.compact`).
    pub fn compact(&self, _bot_id: &str) {
        let config = self.conversation.config();
        let instructions = config.compaction_instructions.clone();
        self.conversation.compact_manual("manual", instructions.as_deref());
    }

    /// Shut the harness down (`service.shutdown`).
    pub fn shutdown(&self) {}

    /// Close the harness (`harness.close(ctx)`).
    pub fn close(&self) {}
}

/// Open a harness (`openBotHarness`).
pub fn open_bot_harness(options: TestHarnessOptions) -> TestHarness {
    let conversation = TestConversation::new();
    let config = Arc::new(TurnConfig {
        bot_id: options.bot_id.clone(),
        model: options.model,
        tools: options.tools,
        system_sections: options.system_sections,
        memory_section: options.memory_section,
        memory: options.memory.clone(),
        before_compact: options.before_compact,
        compaction: options.compaction,
        on_compact: options.on_compact,
        turn_allows: options.turn_allows,
        compaction_instructions: options.compaction_instructions,
    });
    conversation.set_config(config);
    if let Some(memory) = &options.memory {
        memory.begin_session(&options.bot_id);
    }
    TestHarness { conversation, memory: options.memory }
}

/// The outcome's `kind` string, for compact parity assertions.
pub fn outcome_kind(outcome: &BotMemoryReviewOutcome) -> &'static str {
    match outcome {
        BotMemoryReviewOutcome::Skipped { .. } => "skipped",
        BotMemoryReviewOutcome::Reviewed { .. } => "reviewed",
        BotMemoryReviewOutcome::Failed => "failed",
        BotMemoryReviewOutcome::Aborted => "aborted",
        BotMemoryReviewOutcome::Revoked { .. } => "revoked",
    }
}

/// Look up submission records for request ids (`tx.submissionByRequest`).
pub fn submissions_by_request(conversation: &TestConversation, ids: &[String]) -> Vec<Option<SubmissionRecord>> {
    ids.iter().map(|id| conversation.submission_by_request(id)).collect()
}

/// The lease's clock seam for tests (`aiden_core::FakeClock`).
pub fn fake_clock_now(clock: &aiden_core::FakeClock) -> Arc<dyn Fn() -> i64 + Send + Sync> {
    let clock = clock.clone();
    Arc::new(move || clock.now_ms())
}
