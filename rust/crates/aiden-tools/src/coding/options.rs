//! What the coding tools need from the host (`CodingToolOptions`, `main/services/coding-tools.ts`).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aiden_core::Clock;

use super::{AssertReadPath, COMMAND_TIMEOUT, CommandLeftovers, ReadScope, SearchSlots, WorkspaceObserver};
use crate::bounded_shell::ShellOutputStream;

/// Called after a write's checks and before it commits (tests revoke the call here).
pub type BeforeWriteCommit = Arc<dyn Fn() + Send + Sync>;

/// What the tools need from the host.
#[derive(Clone)]
pub struct CodingToolsOptions {
    /// The hardened environment (Aiden's own credentials already removed).
    pub env: Vec<(String, String)>,
    /// A device shim folder ahead of `PATH`, read per command so a revoke drops it from the next one.
    pub path_prefix: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// Deadline per command.
    pub timeout: Duration,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// `beforeWriteCommit`.
    pub before_write_commit: Option<BeforeWriteCommit>,
    /// `beforeFileWrite`, `afterFileStat` and the other observable steps.
    pub observer: WorkspaceObserver,
    /// The durable tool-output sink (`createDurableToolOutputs`): when set, an oversized
    /// `run_command` result is retained and its preview carries a `read_tool_output` handle.
    pub output_sink: Option<crate::tool_output_context::OutputSink>,
    /// `leftovers`: hands what a command leaves running to the chat's background jobs.
    pub leftovers: Option<Arc<dyn CommandLeftovers>>,
    /// Whose reads these are (one stuck read per owner), with the pool and time-limit seams.
    pub reads: ReadScope,
    /// Test seam: the search matcher capacity (defaults to the process-wide one).
    pub search_slots: Option<Arc<SearchSlots>>,
    /// Caller's canonical read fence (`CodingToolOptions.assertReadPath`).
    pub assert_read_path: Option<AssertReadPath>,
    /// Live decoded stdout/stderr chunks from `run_command`: `(raw_tool_call_id, stream, text)`.
    pub on_command_output: Option<CommandOutputObserver>,
    /// `includeSearchTools`: also offer `list_dir`, `glob` and `grep`.
    pub include_search_tools: bool,
    /// `includeRunCommandDescription`: `run_command` must say what it does, for the approval card.
    pub include_run_command_description: bool,
    /// `spillCommandOutput`: where the full text of an oversized result goes when nothing else
    /// retains it.
    pub spill: Option<CommandOutputSpill>,
}

/// Saves the full text of a command's output outside the workspace and answers where, or `None`
/// when it could not: a file that was not written never fails the command.
pub type CommandOutputSpill = Arc<dyn Fn(&str) -> Option<PathBuf> + Send + Sync>;

/// Live decoded stdout/stderr observer for `run_command`.
pub type CommandOutputObserver = Arc<dyn Fn(&str, ShellOutputStream, &str) + Send + Sync>;

impl CodingToolsOptions {
    /// Options with the default deadline and no extra `PATH` entries.
    pub fn new(env: Vec<(String, String)>, clock: Arc<dyn Clock>) -> Self {
        Self {
            env,
            path_prefix: Arc::new(|| None),
            timeout: COMMAND_TIMEOUT,
            clock,
            before_write_commit: None,
            observer: WorkspaceObserver::default(),
            output_sink: None,
            leftovers: None,
            reads: ReadScope::default(),
            search_slots: None,
            assert_read_path: None,
            on_command_output: None,
            include_search_tools: true,
            include_run_command_description: true,
            spill: None,
        }
    }
}
