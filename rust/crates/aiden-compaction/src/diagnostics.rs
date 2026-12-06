//! Closed compaction failure diagnostics (`compactionFailureDiagnosticFields`) and the summary
//! request size guard (`summaryRequestTokens`): which stage failed, and how far a summary
//! request would exceed the selected model's window before any provider I/O.

use std::collections::BTreeMap;

use aiden_agent_core::AgentMessage;
use aiden_json::Value;
use aiden_pi_ai::Model;

use crate::engine::{SummaryPrompt, estimate_tokens};

/// `CompactionSummaryBudgetError`: the summary request would not fit the window.
#[derive(Debug, Clone, Copy, PartialEq, thiserror::Error)]
#[error(
    "Compaction summary exceeds the selected model context window; use a larger-context model to compact this history."
)]
pub struct CompactionSummaryBudgetError {
    /// Estimated input tokens.
    pub input_tokens: f64,
    /// Requested output tokens.
    pub output_tokens: f64,
    /// Safety reserve.
    pub safety_tokens: f64,
    /// The model's window.
    pub context_window_tokens: f64,
}

impl CompactionSummaryBudgetError {
    /// `overBudgetTokens`.
    pub fn over_budget_tokens(&self) -> f64 {
        self.input_tokens + self.output_tokens + self.safety_tokens - self.context_window_tokens
    }
}

/// `CompactionRecoveryStage`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RecoveryStage {
    /// A local compiler reduction ran.
    LocalCompiler,
    /// The semantic summary request ran after local reduction.
    SemanticSummary,
    /// The checkpoint append ran.
    Checkpoint,
}

impl RecoveryStage {
    /// The TS name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::LocalCompiler => "local-compiler",
            Self::SemanticSummary => "semantic-summary",
            Self::Checkpoint => "checkpoint",
        }
    }
}

/// `hostFailure`: a closed provenance for an isolated host process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HostFailure {
    /// The isolated inference process failed.
    Inference,
    /// The main-owned provider hook failed.
    Policy,
}

/// A closed cause a failed compaction may report.
#[derive(Debug, Clone, PartialEq)]
pub enum CompactionCause {
    /// The summary request would exceed the window.
    SummaryBudget(CompactionSummaryBudgetError),
    /// The summary provider failed.
    SummaryProvider(String),
    /// The local compiler failed with its own code.
    LocalCompiler(String),
    /// The stored summary restated a memory fact.
    MemoryFact,
    /// The journal operation failed.
    Journal,
    /// The caller cancelled the compaction.
    Aborted,
    /// Nothing more specific.
    Other,
}

/// `summaryRequestTokens`: estimated size of one summary request; not a provider tokenizer.
pub fn summary_request_tokens(prompt: &SummaryPrompt, model: &Model) -> CompactionSummaryBudgetError {
    let unicode_allowance = |text: &str| {
        let non_ascii: String = text.chars().filter(|ch| !ch.is_ascii()).collect();
        non_ascii.len() as f64 - non_ascii.chars().count() as f64 / 4.0
    };
    let system_units = prompt.system_prompt.encode_utf16().count() as f64;
    let mut input_tokens = (system_units / 4.0 + unicode_allowance(prompt.system_prompt)).ceil();
    let message = AgentMessage::user_text(&prompt.text, 0.0);
    input_tokens += estimate_tokens(&message) + unicode_allowance(&prompt.text).ceil();
    CompactionSummaryBudgetError {
        input_tokens,
        output_tokens: prompt.max_tokens,
        safety_tokens: (model.context_window * 0.05).ceil().max(64.0),
        context_window_tokens: model.context_window,
    }
}

/// A diagnostic field value (`string | number`).
pub type DiagnosticValue = Value;

fn number(value: f64) -> DiagnosticValue {
    Value::Number(value)
}

fn text(value: impl Into<String>) -> DiagnosticValue {
    Value::String(value.into().into())
}

/// `budgetDiagnosticFields`.
pub fn budget_diagnostic_fields(error: &CompactionSummaryBudgetError) -> BTreeMap<String, DiagnosticValue> {
    BTreeMap::from([
        ("inputTokens".to_owned(), number(error.input_tokens)),
        ("outputTokens".to_owned(), number(error.output_tokens)),
        ("safetyTokens".to_owned(), number(error.safety_tokens)),
        ("contextWindowTokens".to_owned(), number(error.context_window_tokens)),
        ("overBudgetTokens".to_owned(), number(error.over_budget_tokens())),
    ])
}

/// `compactionFailureDiagnosticFields`: the caught cause wins; an attempted budget recovery is
/// reported through the recovery stage and budget token counts, and is the top-level cause only
/// when nothing more specific is known.
pub fn compaction_failure_diagnostic_fields(
    cause: &CompactionCause,
    reason: &str,
    session_failed: bool,
    host_failure: Option<HostFailure>,
    budget_failure: Option<&CompactionSummaryBudgetError>,
    recovery_stage: Option<RecoveryStage>,
) -> BTreeMap<String, DiagnosticValue> {
    let budget = match cause {
        CompactionCause::SummaryBudget(error) => Some(error),
        _ => budget_failure,
    };
    let failure = if session_failed {
        "journal"
    } else {
        match cause {
            CompactionCause::SummaryBudget(_) => "summary-budget",
            CompactionCause::SummaryProvider(_) => "summary-provider",
            CompactionCause::LocalCompiler(_) => "local-compiler",
            CompactionCause::MemoryFact | CompactionCause::Journal | CompactionCause::Aborted => "other",
            CompactionCause::Other => match host_failure {
                Some(HostFailure::Inference) => "host-inference",
                Some(HostFailure::Policy) => "host-policy",
                None => {
                    if budget_failure.is_some() {
                        "budget-recovery"
                    } else {
                        "other"
                    }
                }
            },
        }
    };
    let mut fields = BTreeMap::from([
        ("compactionReason".to_owned(), text(reason)),
        ("compactionFailure".to_owned(), text(failure)),
    ]);
    if let Some(budget) = budget {
        fields.extend(budget_diagnostic_fields(budget));
    }
    if let Some(stage) = recovery_stage {
        fields.insert("recoveryStage".to_owned(), text(stage.as_str()));
    }
    if let CompactionCause::LocalCompiler(code) = cause {
        fields.insert("localCompilerCause".to_owned(), text(code.clone()));
    }
    fields
}
