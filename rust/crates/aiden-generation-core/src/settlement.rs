//! `main/services/generation-settlement.ts`: ends a generation's ownership exactly once, on
//! every terminal path, and decides what a finished run reports before its save.

use std::collections::HashMap;
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use aiden_json::{Object, Value};
use aiden_protocol::GenerationCancellationOrigin;

use crate::contracts::GenerationOwnerKind;

/// A teardown step's failure.
pub type StepError = Box<dyn std::error::Error + Send + Sync>;
/// A teardown step's outcome.
pub type StepResult = Result<(), StepError>;
/// One teardown step.
pub type Step<'a> = Box<dyn FnOnce() -> StepResult + 'a>;
/// A release callback an entry holds.
pub type ReleaseFn = Box<dyn FnOnce() -> StepResult + Send>;
/// A callback an entry may run more than once.
pub type CallbackFn = Box<dyn Fn() -> StepResult + Send + Sync>;

/// `runEveryStep`: runs every step even if one fails, then returns the first failure.
pub fn run_every_step(steps: Vec<Step<'_>>) -> StepResult {
    let mut failure = None;
    for step in steps {
        if let Err(error) = step() {
            failure.get_or_insert(error);
        }
    }
    failure.map_or(Ok(()), Err)
}

struct EntryInner {
    workspace_id: Option<String>,
    settled: AtomicBool,
    release_skill_reservation: Mutex<Option<ReleaseFn>>,
    release_bot_authority: Mutex<Option<ReleaseFn>>,
    remove_owner_invalidation: CallbackFn,
}

/// `GenerationOwnershipEntry`: what a run holds while it owns its stream. Clones share
/// identity (the TS object identity `owners` compares).
#[derive(Clone)]
pub struct GenerationOwnershipEntry {
    inner: Arc<EntryInner>,
}

impl std::fmt::Debug for GenerationOwnershipEntry {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GenerationOwnershipEntry")
            .field("workspace_id", &self.inner.workspace_id)
            .field("settled", &self.inner.settled.load(Ordering::SeqCst))
            .finish_non_exhaustive()
    }
}

impl PartialEq for GenerationOwnershipEntry {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.inner, &other.inner)
    }
}

impl AsRef<GenerationOwnershipEntry> for GenerationOwnershipEntry {
    fn as_ref(&self) -> &GenerationOwnershipEntry {
        self
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl GenerationOwnershipEntry {
    /// An entry holding a skill reservation, Bot authority and an owner-invalidation listener.
    pub fn new(
        workspace_id: Option<String>,
        release_skill_reservation: ReleaseFn,
        release_bot_authority: ReleaseFn,
        remove_owner_invalidation: CallbackFn,
    ) -> Self {
        Self {
            inner: Arc::new(EntryInner {
                workspace_id,
                settled: AtomicBool::new(false),
                release_skill_reservation: Mutex::new(Some(release_skill_reservation)),
                release_bot_authority: Mutex::new(Some(release_bot_authority)),
                remove_owner_invalidation,
            }),
        }
    }

    /// The owning workspace.
    pub fn workspace_id(&self) -> Option<&str> {
        self.inner.workspace_id.as_deref()
    }

    /// Replaces the skill-reservation release (before settling).
    pub fn set_release_skill_reservation(&self, release: ReleaseFn) {
        *lock(&self.inner.release_skill_reservation) = Some(release);
    }

    /// Replaces the Bot-authority release (before settling).
    pub fn set_release_bot_authority(&self, release: ReleaseFn) {
        *lock(&self.inner.release_bot_authority) = Some(release);
    }

    /// Whether this entry already settled.
    pub fn is_settled(&self) -> bool {
        self.inner.settled.load(Ordering::SeqCst)
    }

    fn take_skill_release(&self) -> Option<ReleaseFn> {
        lock(&self.inner.release_skill_reservation).take()
    }

    fn take_bot_release(&self) -> Option<ReleaseFn> {
        lock(&self.inner.release_bot_authority).take()
    }
}

/// `GenerationOwnershipPorts`: the services a settlement releases.
pub trait GenerationOwnershipPorts {
    /// Forgets artifacts approved for this run.
    fn forget_approved_artifacts(&self) -> StepResult;
    /// Releases pending approvals.
    fn release_approvals(&self) -> StepResult;
    /// Releases pending questionnaires.
    fn release_questionnaires(&self) -> StepResult;
    /// Announces that the chat is no longer busy.
    fn broadcast_settled(&self) -> StepResult;
}

/// `settleGenerationOwnership`: returns `Ok(false)` when this entry already settled. A failing
/// step cannot skip the later ones, because any of them left undone keeps the chat busy for
/// good. Only this entry leaves `owners`: a replacement under the same stream id stays.
pub fn settle_generation_ownership<E: AsRef<GenerationOwnershipEntry>>(
    stream_id: &str,
    entry: &GenerationOwnershipEntry,
    owners: &Mutex<HashMap<String, E>>,
    ports: &dyn GenerationOwnershipPorts,
) -> Result<bool, StepError> {
    if entry.inner.settled.swap(true, Ordering::SeqCst) {
        return Ok(false);
    }
    run_every_step(vec![
        Box::new(|| entry.take_skill_release().map_or(Ok(()), |release| release())),
        Box::new(|| entry.take_bot_release().map_or(Ok(()), |release| release())),
        Box::new(|| ports.forget_approved_artifacts()),
        Box::new(|| {
            let mut owners = lock(owners);
            if owners.get(stream_id).is_some_and(|owner| owner.as_ref() == entry) {
                owners.remove(stream_id);
            }
            Ok(())
        }),
        Box::new(|| (entry.inner.remove_owner_invalidation)()),
        Box::new(|| ports.release_approvals()),
        Box::new(|| ports.release_questionnaires()),
        Box::new(|| ports.broadcast_settled()),
    ])?;
    Ok(true)
}

/// `runAdmittedGeneration`: runs an admitted generation up to the point its completion task
/// takes over. Anything that escapes before then has no other owner, so `settle_escaped` ends
/// the run before the caller sees the failure. A failure while settling is reported but never
/// replaces the original error.
pub async fn run_admitted_generation<T, E, SE, Run, Settle>(
    run: impl FnOnce() -> Run,
    settle_escaped: impl FnOnce() -> Settle,
    on_settle_failure: impl FnOnce(SE),
) -> Result<T, E>
where
    Run: Future<Output = Result<T, E>>,
    Settle: Future<Output = Result<(), SE>>,
{
    match run().await {
        Ok(value) => Ok(value),
        Err(error) => {
            if let Err(settle_error) = settle_escaped().await {
                on_settle_failure(settle_error);
            }
            Err(error)
        }
    }
}

/// How the runtime returned (`GenerationTerminalInput.runtime`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerationRuntimeOutcome {
    /// The provider failed, with Pi's reason when it gave one.
    ProviderFailed {
        /// `"output-limit"`, `"context-overflow"`, `"compaction-failed"`, `"interrupted"`, ...
        reason: Option<String>,
    },
    /// The host runtime failed.
    HostFailed,
    /// The app cancelled the run.
    AppCancelled,
    /// The run completed.
    Completed,
}

impl GenerationRuntimeOutcome {
    /// The wire `kind`.
    pub fn kind(&self) -> &'static str {
        match self {
            Self::ProviderFailed { .. } => "provider_failed",
            Self::HostFailed => "host_failed",
            Self::AppCancelled => "app_cancelled",
            Self::Completed => "completed",
        }
    }
}

/// `GenerationTerminalInput`: facts the terminal decision reads once the runtime returned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerationTerminalInput {
    /// How the runtime returned.
    pub runtime: GenerationRuntimeOutcome,
    /// An emergency error (`null` and `undefined` are both `None`; `""` is kept).
    pub emergency_error: Option<String>,
    /// A spending refusal recorded during the run.
    pub spending_refusal: Option<String>,
    /// Whether the run was cancelled.
    pub was_cancelled: bool,
}

/// The timeline status a finished run settles to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FinishedTimeline {
    /// `"completed"`.
    Completed,
    /// `"cancelled"`.
    Cancelled,
}

/// `GenerationTerminalDecision`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GenerationTerminalDecision {
    /// The run failed with a visible message.
    Failed {
        /// The message.
        message: String,
        /// Whether the provider failure record is attached.
        attach_provider_failure: bool,
    },
    /// Nothing visible and nobody stopped it.
    Empty,
    /// The run finished.
    Finished {
        /// The timeline status.
        timeline: FinishedTimeline,
    },
}

impl GenerationTerminalDecision {
    /// The decision as `JSON.stringify` sees it.
    pub fn to_value(&self) -> Value {
        let mut out = Object::new();
        match self {
            Self::Failed { message, attach_provider_failure } => {
                out.insert("kind", Value::from("failed"));
                out.insert("message", Value::from(message.as_str()));
                out.insert("attachProviderFailure", Value::Bool(*attach_provider_failure));
            }
            Self::Empty => {
                out.insert("kind", Value::from("empty"));
            }
            Self::Finished { timeline } => {
                out.insert("kind", Value::from("finished"));
                let status = match timeline {
                    FinishedTimeline::Completed => "completed",
                    FinishedTimeline::Cancelled => "cancelled",
                };
                out.insert("timeline", Value::from(status));
            }
        }
        Value::Object(out)
    }
}

/// `providerFailureMessage(reason)`.
pub fn provider_failure_message(reason: Option<&str>) -> &'static str {
    match reason {
        Some("output-limit") => "The model reached its output limit.",
        Some("context-overflow") => "The model context was too large to recover safely.",
        Some("compaction-failed") => "The model context could not be compacted safely.",
        Some("interrupted") => "The provider interrupted the response.",
        _ => "The model could not complete this response.",
    }
}

/// The message a host failure reports.
pub const HOST_FAILURE_MESSAGE: &str = "The local agent runtime could not complete this response safely.";

/// `decideGenerationTerminal`: what the run reports before its save is attempted.
/// `has_visible_output` is read only when no failure already decided the outcome.
pub fn decide_generation_terminal(
    input: &GenerationTerminalInput,
    has_visible_output: impl FnOnce() -> bool,
) -> GenerationTerminalDecision {
    let provider_failed = matches!(input.runtime, GenerationRuntimeOutcome::ProviderFailed { .. });
    let spending_error = if provider_failed { input.spending_refusal.as_deref() } else { None };
    let message = input.emergency_error.as_deref().or(spending_error).or(match &input.runtime {
        GenerationRuntimeOutcome::ProviderFailed { reason } => Some(provider_failure_message(reason.as_deref())),
        GenerationRuntimeOutcome::HostFailed => Some(HOST_FAILURE_MESSAGE),
        _ => None,
    });
    if let Some(message) = message.filter(|message| !message.is_empty()) {
        return GenerationTerminalDecision::Failed {
            message: message.to_owned(),
            attach_provider_failure: provider_failed && spending_error.is_none_or(str::is_empty),
        };
    }
    if !input.was_cancelled && !has_visible_output() {
        return GenerationTerminalDecision::Empty;
    }
    GenerationTerminalDecision::Finished {
        timeline: if input.was_cancelled { FinishedTimeline::Cancelled } else { FinishedTimeline::Completed },
    }
}

/// `VisibleAssistantOutputInput`: what a settled run left to show.
#[derive(Debug, Clone, Copy, Default)]
pub struct VisibleAssistantOutput<'a> {
    /// The reply's text.
    pub content: &'a str,
    /// The run's timeline steps.
    pub timeline_steps: &'a [Value],
    /// Whether the reply names subagents.
    pub has_subagents: bool,
    /// Whether a provider failure is saved with it.
    pub has_provider_failure: bool,
    /// Its images.
    pub attachment_count: usize,
    /// Its HTML artifacts.
    pub html_artifact_count: usize,
    /// Its interface visuals.
    pub ui_visual_count: usize,
    /// Its app panels.
    pub app_panel_count: usize,
}

impl VisibleAssistantOutput<'_> {
    /// `hasVisibleAssistantOutput`: whether any of it should survive an early Stop. Reasoning and
    /// thinking-only steps don't count.
    pub fn is_visible(&self) -> bool {
        !aiden_shared::js::trim(self.content).is_empty()
            || self.timeline_steps.iter().any(|step| step.get("kind").and_then(Value::as_str) != Some("thinking"))
            || self.has_subagents
            || self.has_provider_failure
            || self.attachment_count + self.html_artifact_count + self.ui_visual_count + self.app_panel_count > 0
    }
}

/// `EmptyCancelledReplySkipInput`: the facts that decide whether a stopped run saves nothing.
#[derive(Debug, Clone, Copy)]
pub struct EmptyCancelledReply<'a> {
    /// [`VisibleAssistantOutput::is_visible`].
    pub has_visible_output: bool,
    /// The timeline's final status.
    pub timeline_status: &'a str,
    /// What stopped the run.
    pub cancellation_origin: Option<GenerationCancellationOrigin>,
    /// The Stop asked for the prompt back.
    pub take_back_on_empty: bool,
    /// Input sent during the run is in the chat.
    pub mid_flight_input_committed: bool,
    /// Guidance the run never read.
    pub undelivered_guidance_count: usize,
    /// Saved input owed a turn of its own.
    pub owed_committed_count: usize,
    /// Who owns the run.
    pub owner_kind: GenerationOwnerKind,
    /// The owning window closed or left the chat (`ownerDestroyed`, `rendererDetached`).
    pub owner_gone: bool,
}

impl EmptyCancelledReply<'_> {
    /// `shouldSkipEmptyCancelledReply`: only a live window that asked for its prompt back, before
    /// anything showed and with nothing sent after the prompt, leaves no cancelled reply behind.
    pub fn is_skipped(&self) -> bool {
        !self.has_visible_output
            && self.timeline_status == "cancelled"
            && self.cancellation_origin == Some(GenerationCancellationOrigin::UserStop)
            && self.take_back_on_empty
            && !self.mid_flight_input_committed
            && self.undelivered_guidance_count == 0
            && self.owed_committed_count == 0
            && self.owner_kind == GenerationOwnerKind::Renderer
            && !self.owner_gone
    }
}
