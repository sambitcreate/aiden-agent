//! What linked Open Work reads from, and asks of, the Bot session that runs it
//! (`main/services/bot-open-work/stop.ts`). The session side lives in
//! `aiden_bot_runtime::bot_linked_work`.

/// Inspection result for a linked submission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotLinkedWorkInspection {
    /// Queued in inbox.
    Queued,
    /// Actively running.
    Running {
        /// Task id.
        task_id: String,
        /// All input submission ids in this run.
        input_submission_ids: Vec<String>,
    },
    /// Interrupted (paused scheduler).
    Interrupted {
        /// Task id.
        task_id: String,
        /// All input submission ids in this run.
        input_submission_ids: Vec<String>,
    },
    /// Terminal (`done` or `unanswered`).
    Terminal {
        /// Optional terminal answer entry id.
        result_entry_id: Option<String>,
        /// Whether stopped/aborted.
        stopped: bool,
    },
    /// Submission missing or belongs to another conversation.
    Missing,
}

/// Outcome of a single-source linked Stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotLinkedWorkStopOutcome {
    /// Stopped/aborted.
    Stopped,
    /// Already finished normally.
    AlreadyFinished,
    /// Not running or missing.
    NotRunning,
    /// Active run contains multiple inputs; refused per-input Stop.
    MixedInputs,
    /// Stop could not be confirmed (e.g. paused scheduler).
    Uncertain,
}

impl BotLinkedWorkStopOutcome {
    /// Wire state string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stopped => "stopped",
            Self::AlreadyFinished => "already_finished",
            Self::NotRunning => "not_running",
            Self::MixedInputs => "mixed_inputs",
            Self::Uncertain => "uncertain",
        }
    }
}

/// Bounded evidence text read from an owned submission's source or terminal result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotLinkedWorkEvidence {
    /// Submission id.
    pub submission_id: String,
    /// Entry id.
    pub entry_id: String,
    /// Bounded UTF-8 text (max 32 KiB).
    pub text: String,
    /// Whether `text` was truncated.
    pub truncated: bool,
    /// Optional timestamp.
    pub created_at: Option<i64>,
}

/// One accepted input of a Bot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BotLinkedInput<'a> {
    /// Its number. Every conversation of a Bot counts its own inputs, so a routine's run and a message in
    /// the chat may have the same one.
    pub submission_id: &'a str,
    /// The request it was sent with, which says whose conversation is meant. Without one it is an input of
    /// the chat.
    pub request_id: Option<&'a str>,
}

impl<'a> BotLinkedInput<'a> {
    /// An input of the conversation the Bot has with the person.
    pub fn in_chat(submission_id: &'a str) -> Self {
        Self { submission_id, request_id: None }
    }
}

/// Execution port used by [`crate::open_work::BotOpenWorkService`].
pub trait BotLinkedWorkExecutionPort: Send + Sync {
    /// Inspect linked execution of one accepted input.
    fn inspect(&self, bot_id: &str, input: BotLinkedInput<'_>) -> Result<BotLinkedWorkInspection, String>;
    /// Stop linked execution of one accepted input.
    fn stop(
        &self,
        bot_id: &str,
        input: BotLinkedInput<'_>,
        intent_id: Option<&str>,
    ) -> Result<BotLinkedWorkStopOutcome, String>;
    /// Read bounded evidence (`"source"` or `"result"`).
    fn evidence(
        &self,
        _bot_id: &str,
        _input: BotLinkedInput<'_>,
        _kind: &str,
    ) -> Result<Option<BotLinkedWorkEvidence>, String> {
        Ok(None)
    }
}
