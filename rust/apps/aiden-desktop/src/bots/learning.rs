//! Production wiring of Bot learning (`main/services/bot-learning/learning-main.ts` and
//! `bot-commitments/commitments-main.ts`): lessons, corrections, follow-ups, the daily budget,
//! memory tidying and routine reflection. Everything runs on the Bot's own admitted model;
//! nothing runs at startup.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use aiden_bot_runtime::bot_execution::{BotDispatchCoordinator, BotExecutionToolDeclaration};
use aiden_bot_runtime::error::BotSignal;
use aiden_bots::application_service::BotApplicationService;
use aiden_bots::commitments::{
    BotCommitmentProposer, BotCommitmentStatus, BotCommitmentStore, CommitmentProposalError, CommitmentProposalInput,
    CommitmentProposalPort, NOTE_FOLLOW_UP_INSTRUCTIONS, NOTE_FOLLOW_UP_TOOL_NAME, execute_note_follow_up_tool,
    note_follow_up_tool_declaration,
};
use aiden_bots::learning::{
    BotLearningBudget, BotLearningChangeInput, BotLearningHistory, BotLearningReservation, BotLearningTarget,
};
use aiden_bots::lessons::{
    BOT_LESSON_STATUS_ENTRY_KIND, BotLesson, BotLessonStatus, BotLessonStore, NOTE_HOW_TO_INSTRUCTIONS, NoteHowToTool,
};
use aiden_bots::memory::BotMemoryError;
use aiden_bots::memory::review::{BotMemoryAdmission, BotMemoryAuthorityLease, MemoryReviewExtras, ReviewReservation};
use aiden_bots::memory::store::{BotMemoryApplyOptions, store_view};
use aiden_bots::memory::tidy::{
    BOT_MEMORY_TIDY_MAX_TOKENS, BOT_MEMORY_TIDY_MIN_INTERVAL_MS, needs_memory_tidy, propose_memory_tidy,
};
use aiden_bots::memory::tool::BotMemoryToolOptions;
use aiden_bots::memory::transcript::{
    CancelSignal, ContentPart, MemoryModel, MemoryTool, Message, MessageRole, ModelRequest, StopReason,
    ToolDeclaration, ToolOutput,
};
use aiden_bots::routine_models::BotRoutineModelService;
use aiden_bots::routine_notes::BotRoutineNotesStore;
use aiden_bots::routine_proposals::{
    BOT_ROUTINE_PROPOSAL_PENDING_LIMIT, BotRoutineProposalEntryData, BotRoutineProposalInput,
    BotRoutineProposalRespondInput, BotRoutineProposalService, BotRoutineProposeResult, ProposalSuggestionBudgetPort,
};
use aiden_bots::routine_reflection::{ReflectionOutcome, RoutineReflection, RoutineReflectionDeps};
use aiden_bots::runtime_authority::BotRuntimeAuthorityResolver;
use aiden_bots::scheduled_routines::ScheduledTask;
use aiden_limits::spending_core::SpendingOwner;
use aiden_schedule::tz::{system_timezone, to_local_datetime};
use aiden_shared::provider_failure::provider_error_log_label;
use serde_json::{Value, json};

use super::execution_port::{
    BotProviderRequest, DESKTOP_AUDIENCE_ID, canonical_chat_id, settle_cost_of_last_answer, stream_bot_request,
};
use super::tools::{DesktopBotToolContext, admit_memory_work, memory_text_from_view, restore_memory_fenced};
use crate::quit::LateSlot;
use crate::turns::generation::PiRuntime;

/// How many suggestion cards may wait on the person at once (`BOT_ROUTINE_PROPOSAL_PENDING_LIMIT`).
const PENDING_PROPOSALS: usize = BOT_ROUTINE_PROPOSAL_PENDING_LIMIT;
/// What one memory review may answer with, over all of its rounds.
const REVIEW_RESERVED_TOKENS: i64 = 3_072;

fn locked<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A memory-work request on the Bot's own model, tools and tool calls included.
pub(super) struct DesktopMemoryModel {
    pub pi_runtime: Arc<Mutex<Option<PiRuntime>>>,
    pub dispatches: Arc<BotDispatchCoordinator>,
    pub routine_models: Arc<BotRoutineModelService>,
    pub owner: SpendingOwner,
    pub bot_id: String,
    pub provider_id: String,
    pub model_id: String,
    pub max_tokens: i64,
}

/// One review message as the provider request reads it.
fn provider_message(message: &Message) -> Option<Value> {
    let parts = |message: &Message| match &message.content {
        aiden_bots::memory::transcript::MessageContent::Text(text) => json!([{ "type": "text", "text": text }]),
        aiden_bots::memory::transcript::MessageContent::Parts(parts) => {
            serde_json::to_value(parts).unwrap_or_else(|_| json!([]))
        }
    };
    let timestamp = message.timestamp.unwrap_or(0);
    match message.role {
        MessageRole::System => None,
        MessageRole::User => Some(json!({ "role": "user", "content": message.text(), "timestamp": timestamp })),
        MessageRole::Assistant => {
            let stop = if message.tool_calls().is_empty() { "stop" } else { "toolUse" };
            Some(json!({
                "role": "assistant", "content": parts(message), "timestamp": timestamp, "stopReason": stop,
            }))
        }
        MessageRole::ToolResult => Some(json!({
            "role": "toolResult",
            "toolCallId": message.tool_call_id,
            "toolName": message.tool_name,
            "content": parts(message),
            "isError": message.is_error,
            "timestamp": timestamp,
        })),
    }
}

/// The provider's answer as the memory review reads it, its tool calls included.
fn memory_answer(assistant: aiden_pi_ai::types::AssistantMessage) -> Message {
    use aiden_pi_ai::types::{Content, StopReason as PiStop};
    let parts = assistant
        .content
        .into_iter()
        .filter_map(|content| match content {
            Content::Text(text) => Some(ContentPart::Text { text: text.text }),
            Content::ToolCall(call) => Some(ContentPart::ToolCall {
                id: call.id,
                name: call.name,
                arguments: serde_json::Value::from(&aiden_json::Value::Object(call.arguments)),
            }),
            _ => None,
        })
        .collect();
    let stop = match assistant.stop_reason {
        PiStop::Error => StopReason::Error,
        PiStop::Aborted => StopReason::Aborted,
        PiStop::ToolUse => StopReason::ToolUse,
        PiStop::Length => StopReason::Length,
        _ => StopReason::Stop,
    };
    let mut message = Message::assistant(parts, stop);
    message.error_message = assistant.error_message;
    let output = assistant.usage.output as i64;
    message.output_tokens = (output > 0).then_some(output);
    message
}

impl MemoryModel for DesktopMemoryModel {
    fn max_tokens(&self) -> i64 {
        self.max_tokens
    }

    fn complete_simple(&self, request: ModelRequest) -> Result<Message, BotMemoryError> {
        let pi = locked(&self.pi_runtime)
            .clone()
            .ok_or_else(|| BotMemoryError::Store("Model runtime is not ready yet.".to_owned()))?;
        let spending = pi.usage_limit_bridge().map(|bridge| Arc::clone(&bridge.limits.spending));
        let owner = self.owner.clone();
        let routine_models = Arc::clone(&self.routine_models);
        let provider_request = BotProviderRequest {
            bot_id: self.bot_id.clone(),
            provider_id: self.provider_id.clone(),
            model_id: self.model_id.clone(),
            thinking_level: None,
            system_prompt: Some(request.system_prompt),
            messages: request.messages.iter().filter_map(provider_message).collect(),
            tools: request
                .tools
                .into_iter()
                .map(|tool| BotExecutionToolDeclaration {
                    name: tool.name,
                    description: tool.description,
                    parameters: tool.parameters,
                })
                .collect(),
        };
        let signal = BotSignal::new();
        let cancelled = request.signal;
        let scopes: Vec<String> = owner.all_scopes().iter().map(|scope| format!("bot:{}", scope.id)).collect();
        let (dispatches, provider_id) = (Arc::clone(&self.dispatches), self.provider_id.clone());
        super::peers::run_sync(async move {
            let abort = signal.clone();
            // `beforeDispatch` and `afterDispatch` of `createBotBackgroundExecutionModels`: memory work counts
            // toward the Bot's month, and toward the run it is part of, and stops at its limit. It waits for a reply's request to end first, which
            // until then is one of unknown cost. As in main, only a cancelled review ends that wait
            // (bot-session-main.ts:784, review.ts:188).
            let answer = async {
                let _turn = dispatches.acquire("memory", &scopes, signal.clone()).await?;
                if let Some(spending) = &spending {
                    settle_cost_of_last_answer(&routine_models, spending, &owner)?;
                }
                let refusal = spending.as_ref().map(|spending| spending.refusal(&owner, None)).transpose();
                if let Some(refusal) = refusal.map_err(|error| error.message)?.flatten() {
                    return Err(refusal);
                }
                let answer = stream_bot_request(pi, provider_request, signal, None, None).await?;
                if let Some(spending) = &spending {
                    drop(spending.record_answer(&owner, &provider_id, answer.usage.cost.total));
                }
                Ok(answer)
            };
            tokio::pin!(answer);
            loop {
                tokio::select! {
                    answer = &mut answer => return answer,
                    () = tokio::time::sleep(Duration::from_millis(50)) => {
                        if cancelled.is_aborted() && !abort.aborted() {
                            abort.abort(cancelled.reason().unwrap_or_else(|| "Memory work was cancelled.".to_owned()));
                        }
                    }
                }
            }
        })
        .map(memory_answer)
        .map_err(BotMemoryError::Store)
    }
}

/// Follow-ups become one-time routine cards through the Bot's own proposal service.
struct FollowUpProposals<'a>(&'a BotRoutineProposalService);

impl CommitmentProposalPort for FollowUpProposals<'_> {
    fn propose(&self, bot_id: &str, input: CommitmentProposalInput) -> Result<String, CommitmentProposalError> {
        let schedule =
            serde_json::to_value(&input.schedule).map_err(|e| CommitmentProposalError::Failed(e.to_string()))?;
        let input = BotRoutineProposalInput {
            name: input.name,
            schedule: Some(schedule),
            trigger: None,
            prompt: input.prompt,
            reason: Some(input.reason),
            host_follow_up: input.host_follow_up,
            requested: false,
            repair: None,
            read_outside: None,
        };
        match self.0.propose(bot_id, input).map_err(CommitmentProposalError::Failed)? {
            BotRoutineProposeResult::Ok { proposal, .. } => Ok(proposal.proposal_id),
            BotRoutineProposeResult::Err { code, .. } => Err(CommitmentProposalError::Refused(code)),
        }
    }

    fn pending_count(&self, bot_id: &str) -> Result<usize, String> {
        self.0.pending_count(bot_id)
    }

    fn dismiss(&self, bot_id: &str, proposal_id: &str) -> Result<(), String> {
        self.0
            .respond(BotRoutineProposalRespondInput {
                bot_id: bot_id.to_owned(),
                proposal_id: proposal_id.to_owned(),
                decision: "dismiss".to_owned(),
                reason: None,
                settled_by: Some("host".to_owned()),
            })
            .map(drop)
    }
}

struct NoteFollowUpTool {
    bot_id: String,
    learning: Arc<BotLearning>,
}

impl MemoryTool for NoteFollowUpTool {
    fn declaration(&self) -> ToolDeclaration {
        let declared = note_follow_up_tool_declaration();
        ToolDeclaration {
            name: NOTE_FOLLOW_UP_TOOL_NAME.to_owned(),
            description: declared.get("description").and_then(Value::as_str).unwrap_or_default().to_owned(),
            parameters: declared.get("parameters").cloned().unwrap_or(Value::Null),
        }
    }

    fn execute(&self, _call_id: &str, params: &Value, _signal: &CancelSignal) -> Result<ToolOutput, BotMemoryError> {
        let body = execute_note_follow_up_tool(&self.bot_id, &self.learning.commitments, params, || {
            self.learning.in_background(&self.bot_id, "follow-up proposal", |learning, bot_id| learning.pump(bot_id));
        })
        .map_err(BotMemoryError::Tool)?;
        let is_error = body.get("ok").and_then(Value::as_bool) != Some(true);
        Ok(ToolOutput { content: vec![ContentPart::Text { text: body.to_string() }], details: Value::Null, is_error })
    }
}

struct Reserved(Mutex<Option<BotLearningReservation>>);

impl ReviewReservation for Reserved {
    fn settle(&self, output_tokens: Option<i64>) -> Result<(), BotMemoryError> {
        match locked(&self.0).take() {
            Some(reservation) => reservation.settle(output_tokens).map_err(BotMemoryError::Store),
            None => Ok(()),
        }
    }
}

struct HeldLease(BotMemoryAuthorityLease);

impl Drop for HeldLease {
    fn drop(&mut self) {
        self.0.release();
    }
}

/// What one tidy pass did (`maybeTidyMemory`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TidyOutcome {
    NotNeeded,
    TooSoon,
    Busy,
    Budget,
    Tidied,
    Unchanged,
    NotAdmitted,
}

/// What the app's one Bot learning service reads and writes through.
pub struct BotLearning {
    ctx: DesktopBotToolContext,
    pub lessons: Arc<BotLessonStore>,
    pub history: Arc<BotLearningHistory>,
    pub commitments: Arc<BotCommitmentStore>,
    pub budget: BotLearningBudget,
    proposals: LateSlot<Arc<BotRoutineProposalService>>,
    reflection: RoutineReflection,
    last_tidy: Mutex<HashMap<String, i64>>,
    tidying: Mutex<HashSet<String>>,
}

fn append_entry(ctx: &DesktopBotToolContext, bot_id: &str, kind: &str, data: Value) -> Result<(), String> {
    let (sessions, bot_id, kind) = (ctx.sessions.clone(), bot_id.to_owned(), kind.to_owned());
    super::peers::run_sync(async move { sessions.append_entry(&bot_id, &kind, Some(data), None).await }).map(drop)
}

/// `bots/.routine-reflections.json`: when each routine's newest reviewed run finished.
fn reflection_marks(file: &std::path::Path) -> HashMap<String, i64> {
    std::fs::read_to_string(file)
        .ok()
        .and_then(|text| serde_json::from_str::<HashMap<String, Value>>(&text).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(id, at)| Some((id, at.as_i64()?)))
        .collect()
}

/// `bot_memory` refuses a note saying the Bot can't schedule while it can (bot-session-main.ts:1299).
pub(super) fn memory_tool_options(ctx: &DesktopBotToolContext, bot_id: &str) -> BotMemoryToolOptions {
    let (app_service, authority, bot_id) = (ctx.app_service.clone(), Arc::clone(&ctx.authority), bot_id.to_owned());
    BotMemoryToolOptions::new().with_can_schedule(Arc::new(move || {
        bot_can_schedule(&app_service, &authority, &bot_id).map_err(BotMemoryError::Store)
    }))
}

/// Whether the Bot's access lets it run routines now (`botCanSchedule`).
pub(super) fn bot_can_schedule(
    app_service: &BotApplicationService,
    authority: &BotRuntimeAuthorityResolver,
    bot_id: &str,
) -> Result<bool, String> {
    let chat_id = canonical_chat_id(app_service, bot_id)?;
    let admitted = authority.admit(DESKTOP_AUDIENCE_ID, bot_id, &chat_id).map_err(|e| e.message)?;
    let allowed = admitted.authority.other_capabilities.iter().any(|grant| grant.kind == "schedules");
    admitted.release();
    Ok(allowed)
}

impl BotLearning {
    pub fn new(
        ctx: &DesktopBotToolContext,
        lessons: Arc<BotLessonStore>,
        history: Arc<BotLearningHistory>,
        commitments: Arc<BotCommitmentStore>,
        suggestion_budget: Arc<dyn ProposalSuggestionBudgetPort>,
    ) -> Arc<Self> {
        let profile: Arc<dyn Fn() -> PathBuf + Send + Sync> = {
            let profile = ctx.profile_dir.clone();
            Arc::new(move || profile.clone())
        };
        let now: Arc<dyn Fn() -> i64 + Send + Sync> = {
            let clock = Arc::clone(&ctx.clock);
            Arc::new(move || clock.now_ms())
        };
        let budget = BotLearningBudget::new(Arc::clone(&profile), Arc::new(system_timezone), Arc::clone(&now));
        let notes = BotRoutineNotesStore::new(profile, now);
        let marks_file = ctx.profile_dir.join("bots").join(".routine-reflections.json");
        let marks_to_read = marks_file.clone();
        let marks_lock = Mutex::new(());
        let schedule = Arc::clone(&ctx.schedule_store);
        let (admit_ctx, append_ctx) = (ctx.clone(), ctx.clone());
        let reflection = RoutineReflection::new(RoutineReflectionDeps {
            runs: Box::new(move |task_id| Ok(schedule.runs(task_id))),
            notes: Box::new(move |bot_id, task_id| notes.render(bot_id, task_id)),
            lessons: (*lessons).clone(),
            budget: budget.clone(),
            suggestion_budget: Some(suggestion_budget),
            admit: Box::new(move |bot_id| admit_memory_work(&admit_ctx, bot_id).map_err(|e| e.to_string())),
            append_entry: Box::new(move |bot_id, kind, data| append_entry(&append_ctx, bot_id, kind, data)),
            last_reflected: Box::new(move |task_id| Ok(reflection_marks(&marks_to_read).get(task_id).copied())),
            set_reflected: Box::new(move |task_id, at| {
                let _writing = locked(&marks_lock);
                let mut marks = reflection_marks(&marks_file);
                marks.insert(task_id.to_owned(), at);
                let value = aiden_json::Value::from(serde_json::to_value(marks).map_err(|e| e.to_string())?);
                let write =
                    aiden_fs::durable::WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() };
                let options = aiden_fs::durable::WriteJson { write, ..Default::default() };
                aiden_fs::durable::write_json_atomic(&marks_file, &value, options).map_err(|e| e.to_string())
            }),
        });
        Arc::new(Self {
            ctx: ctx.clone(),
            lessons,
            history,
            commitments,
            budget,
            proposals: LateSlot::default(),
            reflection,
            last_tidy: Mutex::default(),
            tidying: Mutex::default(),
        })
    }

    /// The proposal service is built after this one, whose settlements it reports.
    pub fn set_proposals(&self, proposals: Arc<BotRoutineProposalService>) {
        self.proposals.set(proposals);
    }

    /// Lets go of the proposal service, which holds this one (`crate::quit`).
    pub fn detach(&self) {
        self.proposals.clear();
    }

    /// Runs `work` on its own thread: the callers hold a store's lock or a model's turn.
    fn in_background(
        self: &Arc<Self>,
        bot_id: &str,
        what: &'static str,
        work: impl FnOnce(&Self, &str) -> Result<(), String> + Send + 'static,
    ) {
        let (learning, bot_id) = (Arc::clone(self), bot_id.to_owned());
        let spawned = std::thread::Builder::new().name("aiden-bot-learning".to_owned()).spawn(move || {
            if let Err(error) = work(&learning, &bot_id) {
                eprintln!("aiden-desktop: Bot {bot_id} {what} failed: {}", provider_error_log_label(&error));
            }
        });
        if let Err(error) = spawned {
            eprintln!("aiden-desktop: Bot {what} could not start: {error}");
        }
    }

    fn with_proposer<T>(
        &self,
        work: impl FnOnce(&BotCommitmentProposer<'_>) -> Result<T, String>,
    ) -> Result<T, String> {
        let proposals = self.proposals.get().ok_or_else(|| "Routines are still starting. Try again.".to_owned())?;
        let port = FollowUpProposals(&proposals);
        let clock = Arc::clone(&self.ctx.clock);
        work(&BotCommitmentProposer::new(
            &self.commitments,
            &port,
            PENDING_PROPOSALS,
            Box::new(system_timezone),
            Box::new(move || clock.now_ms()),
        ))
    }

    /// Turn the follow-ups that wait into routine cards.
    pub fn pump(&self, bot_id: &str) -> Result<(), String> {
        self.with_proposer(|proposer| proposer.pump(bot_id))
    }

    /// A routine card was answered: settle its follow-up and propose the next one.
    pub fn proposal_settled(self: &Arc<Self>, bot_id: &str, proposal_id: &str, status: &str) {
        let (proposal_id, accepted) = (proposal_id.to_owned(), status == "accepted");
        self.in_background(bot_id, "follow-up bookkeeping", move |learning, bot_id| {
            learning.with_proposer(|proposer| proposer.on_proposal_settled(bot_id, &proposal_id, accepted))
        });
    }

    /// A follow-up's card was revised: keep the follow-up on the card that replaced it.
    pub fn proposal_revised(self: &Arc<Self>, bot_id: &str, replaced_id: &str, next: &BotRoutineProposalEntryData) {
        let (replaced_id, next_id) = (replaced_id.to_owned(), next.proposal_id.clone());
        let schedule = next.schedule.clone().and_then(|schedule| serde_json::from_value(schedule).ok());
        self.in_background(bot_id, "follow-up bookkeeping", move |learning, bot_id| {
            learning.with_proposer(|proposer| {
                proposer.on_proposal_revised(bot_id, &replaced_id, &next_id, schedule.as_ref())
            })
        });
    }

    /// The memory review's follow-up and correction tools, with today's date so due dates are real.
    pub fn review_extras(self: &Arc<Self>, bot_id: &str) -> MemoryReviewExtras {
        let mut instructions = Vec::new();
        if let Some(today) = to_local_datetime(&system_timezone(), self.ctx.clock.now_ms().div_euclid(1_000)) {
            instructions.push(format!("Today is {}, {}.", today.weekday(), today.date()));
        }
        instructions.extend(NOTE_FOLLOW_UP_INSTRUCTIONS.iter().map(|line| (*line).to_owned()));
        instructions.extend(NOTE_HOW_TO_INSTRUCTIONS.iter().map(|line| (*line).to_owned()));
        let append_ctx = self.ctx.clone();
        let recorder = Arc::clone(self);
        MemoryReviewExtras {
            tools: vec![
                Arc::new(NoteFollowUpTool { bot_id: bot_id.to_owned(), learning: Arc::clone(self) }),
                Arc::new(NoteHowToTool {
                    bot_id: bot_id.to_owned(),
                    lessons: (*self.lessons).clone(),
                    append_entry: Arc::new(move |bot_id, kind, data| append_entry(&append_ctx, bot_id, kind, data)),
                    recorded: Arc::new(move |bot_id, lesson, retired| recorder.record_lesson(bot_id, lesson, retired)),
                }),
            ],
            instructions,
        }
    }

    /// Whether the Bot's access lets it run routines now (`botCanSchedule`).
    pub fn can_schedule(&self, bot_id: &str) -> Result<bool, String> {
        bot_can_schedule(&self.ctx.app_service, &self.ctx.authority, bot_id)
    }

    /// Count one memory review against the day's learning budget; `None` once it is spent.
    pub fn reserve_review(&self, bot_id: &str) -> Result<Option<Arc<dyn ReviewReservation>>, String> {
        Ok(self
            .budget
            .reserve(bot_id, REVIEW_RESERVED_TOKENS)?
            .map(|reserved| Arc::new(Reserved(Mutex::new(Some(reserved)))) as Arc<dyn ReviewReservation>))
    }

    fn record(
        &self,
        bot_id: &str,
        kind: &str,
        summary: String,
        lesson_id: &str,
        before: Option<&str>,
        after: Option<&str>,
    ) -> Result<(), String> {
        self.history
            .record(BotLearningChangeInput {
                bot_id: bot_id.to_owned(),
                kind: kind.to_owned(),
                summary,
                target: BotLearningTarget::Lesson { lesson_id: lesson_id.to_owned() },
                before: before.map(str::to_owned),
                after: after.map(str::to_owned),
                fingerprint_before: None,
            })
            .map(drop)
    }

    fn record_lesson(&self, bot_id: &str, lesson: &BotLesson, retired: &[BotLesson]) -> Result<(), String> {
        let learned = format!("Learned: {}", lesson.lesson);
        self.record(bot_id, "lesson_added", learned, &lesson.id, None, Some(&lesson.lesson))?;
        for old in retired {
            let summary = format!("Retired: {}", old.lesson);
            self.record(bot_id, "lesson_removed", summary, &old.id, Some(&old.lesson), None)?;
        }
        Ok(())
    }

    /// The person answered a lesson card: keep it (or, for "stop", retire its target).
    pub fn respond_lesson(&self, bot_id: &str, lesson_id: &str, keep: bool) -> Result<&'static str, String> {
        let lesson = self
            .lessons
            .list(bot_id, None, None)?
            .into_iter()
            .find(|lesson| lesson.id == lesson_id)
            .ok_or_else(|| "This lesson is no longer available.".to_owned())?;
        if lesson.status != BotLessonStatus::Proposed {
            return Ok(if lesson.status == BotLessonStatus::Active { "active" } else { "dismissed" });
        }
        let status = if keep { "active" } else { "dismissed" };
        match (&lesson.retires, keep) {
            (Some(retires), true) => {
                if let Some(target) = self.lessons.set_status(bot_id, retires, BotLessonStatus::Retired, None)? {
                    let summary = format!("Stopped: {}", target.lesson);
                    self.record(bot_id, "lesson_removed", summary, &target.id, Some(&target.lesson), None)?;
                }
                self.lessons.set_status(bot_id, lesson_id, BotLessonStatus::Dismissed, None)?;
            }
            (_, true) => {
                self.lessons.set_status(bot_id, lesson_id, BotLessonStatus::Active, None)?;
                self.record_lesson(bot_id, &lesson, &[])?;
            }
            (_, false) => {
                self.lessons.set_status(bot_id, lesson_id, BotLessonStatus::Dismissed, None)?;
            }
        }
        append_entry(
            &self.ctx,
            bot_id,
            BOT_LESSON_STATUS_ENTRY_KIND,
            json!({ "lessonId": lesson_id, "status": status }),
        )?;
        Ok(status)
    }

    /// Remove an active lesson; whether there was one to remove.
    pub fn remove_lesson(&self, bot_id: &str, lesson_id: &str) -> Result<bool, String> {
        let removed =
            self.lessons.set_status(bot_id, lesson_id, BotLessonStatus::Retired, Some(BotLessonStatus::Active))?;
        let Some(lesson) = removed else { return Ok(false) };
        let summary = format!("Removed: {}", lesson.lesson);
        self.record(bot_id, "lesson_removed", summary, lesson_id, Some(&lesson.lesson), None)?;
        let data = json!({ "lessonId": lesson_id, "status": "retired" });
        if let Err(error) = append_entry(&self.ctx, bot_id, BOT_LESSON_STATUS_ENTRY_KIND, data) {
            eprintln!("aiden-desktop: Bot lesson status entry was not appended: {error}");
        }
        Ok(true)
    }

    /// What `bots:learning:get` answers (`botLearningOverview`).
    pub fn overview(&self, bot_id: &str) -> Result<Value, String> {
        let lessons = self.lessons.list(bot_id, None, Some(BotLessonStatus::Active))?;
        let mut changes = self.history.list(bot_id)?;
        changes.truncate(20);
        let follow_ups: Vec<Value> = self
            .commitments
            .list(bot_id)
            .into_iter()
            .filter(|entry| matches!(entry.status, BotCommitmentStatus::Waiting | BotCommitmentStatus::Proposed))
            .map(|entry| json!({ "id": entry.id, "text": entry.text, "dueDate": entry.due_date, "status": entry.status }))
            .collect();
        let today = self.budget.today(bot_id)?;
        Ok(json!({
            "lessons": lessons,
            "changes": changes,
            "followUps": follow_ups,
            "budget": { "requests": today.requests, "outputTokens": today.output_tokens },
        }))
    }

    /// When memory is nearly full: one tidy pass, at most once a day, within the budget.
    pub fn maybe_tidy(&self, bot_id: &str) -> Result<TidyOutcome, String> {
        if !locked(&self.tidying).insert(bot_id.to_owned()) {
            return Ok(TidyOutcome::Busy);
        }
        let outcome = self.tidy(bot_id);
        locked(&self.tidying).remove(bot_id);
        outcome
    }

    fn tidy(&self, bot_id: &str) -> Result<TidyOutcome, String> {
        let (sessions, owner) = (self.ctx.sessions.clone(), bot_id.to_owned());
        let state = super::peers::run_sync(async move { sessions.state(&owner).await })?;
        if !matches!(state, aiden_bot_runtime::bot_session_service::BotSessionState::Idle) {
            return Ok(TidyOutcome::Busy);
        }
        let now = self.ctx.clock.now_ms();
        if now - locked(&self.last_tidy).get(bot_id).copied().unwrap_or(0) < BOT_MEMORY_TIDY_MIN_INTERVAL_MS {
            return Ok(TidyOutcome::TooSoon);
        }
        let memory = &self.ctx.memory;
        let view = memory.view(bot_id).map_err(|e| e.to_string())?;
        let Some(target) = needs_memory_tidy(&view).into_iter().next() else { return Ok(TidyOutcome::NotNeeded) };
        let Some(reserved) = self.budget.reserve(bot_id, BOT_MEMORY_TIDY_MAX_TOKENS)? else {
            return Ok(TidyOutcome::Budget);
        };
        locked(&self.last_tidy).insert(bot_id.to_owned(), now);
        let (model, lease) = match admit_memory_work(&self.ctx, bot_id).map_err(|e| e.to_string())? {
            BotMemoryAdmission::Admitted { model, lease } => (model, HeldLease(lease)),
            BotMemoryAdmission::NoModel | BotMemoryAdmission::NotAdmitted => {
                reserved.settle(Some(0))?;
                return Ok(TidyOutcome::NotAdmitted);
            }
        };
        let proposed = propose_memory_tidy(&model, &lease.0, &view, target, &CancelSignal::new());
        reserved.settle(None)?;
        let Some(operations) = proposed.map_err(|e| e.to_string())? else { return Ok(TidyOutcome::Unchanged) };
        lease.0.revalidate().map_err(|e| e.to_string())?;
        // The person may have edited memory during the model call: never tidy over their change.
        let fresh = memory.view(bot_id).map_err(|e| e.to_string())?;
        if fresh.revision != view.revision {
            return Ok(TidyOutcome::Unchanged);
        }
        let used_before = fresh.store(target).used_chars;
        let fence_lease = lease.0.clone();
        let fence: aiden_bots::memory::store::MemoryFence = Arc::new(move || fence_lease.revalidate());
        let options = BotMemoryApplyOptions {
            expect_texts: Some(fresh.store(target).entries.iter().map(|entry| entry.text.clone()).collect()),
            assert_current: Some(Arc::clone(&fence)),
            ..BotMemoryApplyOptions::default()
        };
        let result = memory.apply(bot_id, target, &operations, &options).map_err(|e| e.to_string())?;
        if !result.ok {
            return Ok(TidyOutcome::Unchanged);
        }
        // What the guarded write produced, so Undo never restores over a later edit.
        let written = json!({
            "memory": result.loaded.stores.memory.texts,
            "user": result.loaded.stores.user.texts,
        })
        .to_string();
        let before = memory_text_from_view(&fresh);
        if store_view(&result.loaded, target).used_chars >= used_before {
            restore_memory_fenced(&self.ctx, bot_id, Some(&before), Some(&written), Some(fence))?;
            return Ok(TidyOutcome::Unchanged);
        }
        let change = self.history.record(BotLearningChangeInput {
            bot_id: bot_id.to_owned(),
            kind: "memory_tidy".to_owned(),
            summary: "Tidied memory".to_owned(),
            target: BotLearningTarget::Memory,
            before: Some(before),
            after: Some(written),
            fingerprint_before: None,
        })?;
        let data = json!({ "targets": [target.as_str()], "changeId": change.id });
        if let Err(error) = append_entry(&self.ctx, bot_id, "aiden.memory-tidy", data) {
            eprintln!("aiden-desktop: Bot memory tidy entry was not appended: {error}");
        }
        Ok(TidyOutcome::Tidied)
    }

    /// A review settled: tidy memory when it is nearly full.
    pub fn after_review(self: &Arc<Self>, bot_id: &str) {
        self.in_background(bot_id, "memory tidy", |learning, bot_id| learning.maybe_tidy(bot_id).map(drop));
    }

    /// After a routine run is recorded: maybe reflect on its recent runs. The delivery never waits.
    pub fn after_routine_run(self: &Arc<Self>, task: &ScheduledTask) {
        let Some(bot_id) = task.bot_id.clone() else { return };
        let task = task.clone();
        self.in_background(&bot_id, "routine reflection", move |learning, _| {
            match learning.reflection.after_run(&task) {
                ReflectionOutcome::Failed => Err(format!("routine {} was not reviewed", task.id)),
                _ => Ok(()),
            }
        });
    }
}
