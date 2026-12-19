//! The local compaction engine (`main/services/pi-vcc/`, pi-vcc 0.7.1): a deterministic
//! compiler that turns the messages before the retained tail into goals, files, commits, open
//! problems, preferences and a ranked brief transcript, with no model call.
//!
//! A coordinator runs it for the `vcc` engine, and to shrink a summary request that does not fit
//! the model's window. Hosts attach it with
//! [`Coordinator::with_local_compiler`](crate::Coordinator::with_local_compiler).

mod blocks;
mod brief;
mod extract;
mod history;
mod rank;
mod recall;
mod text;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use aiden_agent_core::{AgentMessage, CancelSignal};
use aiden_agent_runtime::session::SessionEntry;
use aiden_json::json;
use futures_util::future::BoxFuture;
use tokio::sync::Semaphore;

pub use recall::{RECALL_TOOL_NAME, RecallInput, RecallTool, recall};

use crate::engine::{CompactionResult, Preparation, estimate_tokens};

/// `VCC_REVISION`.
pub const VCC_REVISION: &str = "1f1575b6e0a07df51e0a9ea8413394ccac3714ae";

/// `RECALL_NOTE`.
const RECALL_NOTE: &str = "Use `vcc_recall` to search for prior work, decisions, and context from before this summary. Do not redo work already completed.";
const SEPARATOR: &str = "\n\n---\n\n";
const WORKERS: usize = 2;
const MAX_WAITING: usize = 32;
const TIMEOUT: Duration = Duration::from_secs(15);

/// Removes credentials from text before the compiler reads it (`sanitizeCredentialText`).
pub type Sanitizer = fn(&str) -> String;

/// `VccCompileInput`.
#[derive(Debug, Clone, PartialEq)]
pub struct LocalCompileInput {
    /// The active branch.
    pub branch: Vec<SessionEntry>,
    /// What is summarized and kept.
    pub preparation: Preparation,
    /// The window the result must fit, reserve included.
    pub context_window: f64,
}

/// `VccFailureCode`: the only failures the compiler reports. They never carry history.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VccFailureCode {
    /// `history_limit`.
    HistoryLimit,
    /// `unsafe_boundary`.
    UnsafeBoundary,
    /// `empty_summary`.
    EmptySummary,
    /// `insufficient_reduction`.
    InsufficientReduction,
    /// `missing_query`: a recall without keywords or a reference.
    MissingQuery,
    /// `busy`.
    Busy,
    /// `cancelled`.
    Cancelled,
    /// `timeout`.
    Timeout,
    /// `worker_failed`.
    WorkerFailed,
}

impl VccFailureCode {
    /// The wire code.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::HistoryLimit => "history_limit",
            Self::UnsafeBoundary => "unsafe_boundary",
            Self::EmptySummary => "empty_summary",
            Self::InsufficientReduction => "insufficient_reduction",
            Self::MissingQuery => "missing_query",
            Self::Busy => "busy",
            Self::Cancelled => "cancelled",
            Self::Timeout => "timeout",
            Self::WorkerFailed => "worker_failed",
        }
    }

    /// `vccErrorMessage("compile", code)`.
    pub fn message(self) -> &'static str {
        match self {
            Self::HistoryLimit => "VCC history exceeds its bounded processing limit.",
            Self::UnsafeBoundary => "VCC could not establish a safe history boundary.",
            Self::EmptySummary => "VCC produced no usable summary.",
            Self::InsufficientReduction => {
                "VCC could not reduce context enough. Try /compact-LLM or a larger-context model."
            }
            Self::MissingQuery => "Missing recall query.",
            Self::Busy => "Local compaction is busy. Try again shortly.",
            Self::Cancelled => "Compaction cancelled.",
            Self::Timeout => "VCC compilation timed out.",
            Self::WorkerFailed => "VCC compilation worker failed. Try again or choose /compact-LLM.",
        }
    }

    /// `vccErrorMessage("recall", code)`: never suggests compacting.
    pub fn recall_message(self) -> &'static str {
        match self {
            Self::HistoryLimit => "Chat history exceeds the bounded local recall processing limit.",
            Self::MissingQuery => "Missing recall query. Provide keywords or a history reference.",
            Self::Busy => "Local history recall is busy. Try again shortly.",
            Self::Cancelled => "History recall cancelled.",
            Self::Timeout => "History recall timed out. Try a narrower query or try again.",
            Self::UnsafeBoundary | Self::EmptySummary | Self::InsufficientReduction | Self::WorkerFailed => {
                "History recall worker failed. Try again."
            }
        }
    }
}

/// `options.compileVcc`: compiles one input; cancelling the signal ends the wait.
pub type LocalCompiler = Arc<
    dyn Fn(LocalCompileInput, CancelSignal) -> BoxFuture<'static, Result<CompactionResult, VccFailureCode>>
        + Send
        + Sync,
>;

fn section(title: &str, items: &[String]) -> Option<String> {
    (!items.is_empty())
        .then(|| format!("[{title}]\n{}", items.iter().map(|item| format!("- {item}")).collect::<Vec<_>>().join("\n")))
}

/// `compileVcc(input)`.
pub fn compile(input: &LocalCompileInput, sanitize: Sanitizer) -> Result<CompactionResult, VccFailureCode> {
    let preparation = &input.preparation;
    let source = history::source_of(&input.branch, preparation)?;
    let selected: Vec<_> = source
        .messages
        .iter()
        .filter_map(|(reference, message)| {
            history::compiler_message(message, sanitize).map(|message| (reference.clone(), message))
        })
        .collect();
    let opaque = source.opaque.iter().map(|text| sanitize(text)).collect::<Vec<_>>().join("\n\n");
    let tokens = |messages: &[AgentMessage]| messages.iter().map(estimate_tokens).sum::<f64>();
    let text_tokens = |text: &str| estimate_tokens(&AgentMessage::user_text(text, 0.0));
    let tail_tokens = tokens(&preparation.retained_tail);
    let budget = (input.context_window - preparation.settings.reserve_tokens).max(0.0);
    let before = text_tokens(preparation.previous_summary.as_deref().unwrap_or_default())
        + tokens(&preparation.messages_to_summarize)
        + tokens(&preparation.turn_prefix_messages)
        + tail_tokens;

    let ops = &preparation.file_ops;
    let read: Vec<String> = ops.read.iter().cloned().collect();
    let modified: Vec<String> = ops.written.iter().chain(&ops.edited).cloned().collect();
    let safe = |paths: &[String]| paths.iter().map(|path| sanitize(path)).collect::<Vec<_>>();
    let (safe_read, safe_modified) = (safe(&read), safe(&modified));

    let blocks = blocks::blocks_of(&selected);
    let goals = extract::goals(&blocks);
    let preferences = extract::preferences(&blocks, &goals);
    let header = [
        section("Session Goal", &goals),
        section("Files And Changes", &extract::files(&blocks, &safe_read, &safe_modified)),
        section("Commits", &extract::commits(&blocks)),
        section("Outstanding Context", &extract::outstanding(&blocks)),
        section("User Preferences", &preferences),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join("\n\n");
    let ranking = rank::Ranking::new(&blocks, &safe_modified, &safe_read);

    for brief_chars in [8_000, 4_400, 2_200, 1_000, 400] {
        let brief = brief::compile_brief(&ranking.select(brief_chars));
        let body: Vec<&str> = [header.as_str(), brief.as_str()].into_iter().filter(|part| !part.is_empty()).collect();
        let mut parts = Vec::new();
        if !opaque.is_empty() {
            parts.push(format!("[Imported context — preserved verbatim except credentials]\n{opaque}"));
        }
        if !body.is_empty() {
            parts.push(text::wrap_long_lines(&format!("{}{SEPARATOR}{RECALL_NOTE}", body.join(SEPARATOR))));
        }
        let summary = parts.join("\n\n");
        if summary.trim().is_empty() {
            return Err(VccFailureCode::EmptySummary);
        }
        let after = tail_tokens + text_tokens(&summary) + 64.0;
        if after >= before || after >= budget {
            continue;
        }
        return Ok(CompactionResult {
            summary,
            tokens_before: preparation.tokens_before,
            usage: None,
            retained_tail: preparation.retained_tail.clone(),
            details: json!({
                "engine": "vcc",
                "version": 1,
                "compiler": "pi-vcc",
                "compilerVersion": "0.7.1",
                "compilerRevision": VCC_REVISION,
                "sourceMessageCount": selected.len(),
                "sourceLeafId": input.branch.last().map(|entry| entry.id.clone()).unwrap_or_default(),
                "readFiles": read,
                "modifiedFiles": modified,
            }),
        });
    }
    Err(VccFailureCode::InsufficientReduction)
}

/// `compileVccInWorker`: [`compile`] off the async threads. `sanitize` removes credentials from
/// everything the summary may quote.
pub fn local_compiler(sanitize: Sanitizer) -> LocalCompiler {
    Arc::new(move |input, signal| Box::pin(async move { run_worker(&signal, move || compile(&input, sanitize)).await }))
}

/// `runVccWorker`: compilations and recalls share two workers, a bounded queue and a deadline.
async fn run_worker<T: Send + 'static>(
    signal: &CancelSignal,
    work: impl FnOnce() -> Result<T, VccFailureCode> + Send + 'static,
) -> Result<T, VccFailureCode> {
    static SLOTS: Semaphore = Semaphore::const_new(WORKERS);
    static WAITING: AtomicUsize = AtomicUsize::new(0);
    struct Waiting;
    impl Drop for Waiting {
        fn drop(&mut self) {
            WAITING.fetch_sub(1, Ordering::SeqCst);
        }
    }
    if signal.is_cancelled() {
        return Err(VccFailureCode::Cancelled);
    }
    let slot = match SLOTS.try_acquire() {
        Ok(slot) => slot,
        Err(_) => {
            let queued = WAITING.fetch_add(1, Ordering::SeqCst);
            let _waiting = Waiting;
            if queued >= MAX_WAITING {
                return Err(VccFailureCode::Busy);
            }
            tokio::select! {
                biased;
                () = signal.cancelled() => return Err(VccFailureCode::Cancelled),
                slot = SLOTS.acquire() => slot.map_err(|_| VccFailureCode::WorkerFailed)?,
            }
        }
    };
    let work = tokio::task::spawn_blocking(move || {
        // Held until the work ends, also when the caller stopped waiting.
        let _slot = slot;
        work()
    });
    tokio::select! {
        biased;
        () = signal.cancelled() => Err(VccFailureCode::Cancelled),
        done = tokio::time::timeout(TIMEOUT, work) => match done {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(VccFailureCode::WorkerFailed),
            Err(_) => Err(VccFailureCode::Timeout),
        },
    }
}
