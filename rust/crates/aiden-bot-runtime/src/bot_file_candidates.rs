//! The Bot file router as durable-turn candidates (`main/services/bot-runtime/bot-file-candidates.ts`).

use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, SpecTool, ToolFailure, ToolUpdates};
use aiden_bots::file_tool_router::{
    BOT_FILE_TOOL_NAMES, BotFileToolLateLocation, BotFileToolLocation, BotFileToolRouterOptions, build_bot_file_tools,
};
use aiden_bots::plans::model::{
    BOT_RUN_ACCESS_LOCATION_ID, BOT_RUN_ACCESS_LOCATION_LABEL, BOT_RUN_SAVED_LOCATION_ID, BOT_RUN_SAVED_LOCATION_LABEL,
};
use aiden_json::Object;
use aiden_tools::foreground::ReadScope;
use aiden_tools::seam::ToolSpec;

use crate::bot_tool_policy::bot_turn_of_request;
use crate::error::{BotError, BotResult};
use crate::tools::{BotToolCall, BotToolCandidate};

/// Journals one file a routine run wrote with `write_file` or `edit_file`, as the write left it.
pub type BotFileRecordOwnWrite = Arc<dyn Fn(&Path) + Send + Sync>;

/// Late location resolution for one calling run.
pub type BotFileLocationResolver = Arc<
    dyn Fn(&BotToolCall) -> Pin<Box<dyn Future<Output = BotResult<Option<BotFileToolLocation>>> + Send>> + Send + Sync,
>;

/// `BotFileCandidateInput`.
#[derive(Clone)]
pub struct BotFileCandidateInput {
    /// The turn the tools were built for is a routine run.
    pub routine: bool,
    /// Journals one file a routine run wrote with `write_file` or `edit_file`, as the write left it.
    pub record_own_write: BotFileRecordOwnWrite,
    /// Per-call `run.access` location.
    pub run_access: Option<BotFileLocationResolver>,
    /// Per-call `run.saved` location.
    pub saved_access: Option<BotFileLocationResolver>,
    /// `ownerKey`: whose file reads these are.
    pub reads: ReadScope,
}

impl BotFileCandidateInput {
    /// An input with just the routine flag and own-write journal.
    pub fn new(routine: bool, record_own_write: BotFileRecordOwnWrite) -> Self {
        Self { routine, record_own_write, run_access: None, saved_access: None, reads: ReadScope::default() }
    }

    /// Set `ownerKey`.
    pub fn with_reads(mut self, reads: ReadScope) -> Self {
        self.reads = reads;
        self
    }

    /// Set `runAccess`.
    pub fn with_run_access(mut self, run_access: BotFileLocationResolver) -> Self {
        self.run_access = Some(run_access);
        self
    }

    /// Set `savedAccess`.
    pub fn with_saved_access(mut self, saved_access: BotFileLocationResolver) -> Self {
        self.saved_access = Some(saved_access);
        self
    }
}

struct CandidateShared {
    locations: Vec<BotFileToolLocation>,
    input: BotFileCandidateInput,
    routine_tools: Mutex<Option<Vec<ToolSpec>>>,
}

fn build_tools(
    shared: &CandidateShared,
    routine: bool,
    run_location: Option<BotFileToolLocation>,
    saved_location: Option<BotFileToolLocation>,
) -> Result<Vec<ToolSpec>, String> {
    let options = BotFileToolRouterOptions {
        default_location: shared.locations[0].clone(),
        additional_locations: shared.locations[1..].to_vec(),
        late_location: shared.input.run_access.as_ref().map(|_| BotFileToolLateLocation {
            id: BOT_RUN_ACCESS_LOCATION_ID.to_owned(),
            label: BOT_RUN_ACCESS_LOCATION_LABEL.to_owned(),
            resolve: Arc::new(move || Ok(run_location.clone())),
        }),
        late_locations: shared
            .input
            .saved_access
            .as_ref()
            .map(|_| {
                vec![BotFileToolLateLocation {
                    id: BOT_RUN_SAVED_LOCATION_ID.to_owned(),
                    label: BOT_RUN_SAVED_LOCATION_LABEL.to_owned(),
                    resolve: Arc::new(move || Ok(saved_location.clone())),
                }]
            })
            .unwrap_or_default(),
        protected_roots: None,
        temporary_private_roots: None,
        on_write: routine.then(|| Arc::clone(&shared.input.record_own_write)),
        reads: shared.input.reads.clone(),
    };
    build_bot_file_tools(options)
}

struct BoundFileTool {
    declaration: SpecTool,
    offered: ToolSpec,
    index: usize,
    shared: Arc<CandidateShared>,
    initial_routine: bool,
    call: BotToolCall,
}

impl BoundFileTool {
    async fn target(&self) -> Result<ToolSpec, ToolFailure> {
        let routine = if self.initial_routine {
            true
        } else {
            let raw = self.call.request_ids().map_err(|error| ToolFailure(error.message().to_owned()))?;
            raw.iter().any(|id| bot_turn_of_request(id.as_deref()).routine)
        };
        let has_late = self.shared.input.run_access.is_some() || self.shared.input.saved_access.is_some();
        if has_late {
            let run_location = match &self.shared.input.run_access {
                Some(resolver) => {
                    resolver(&self.call).await.map_err(|error| ToolFailure(error.message().to_owned()))?
                }
                None => None,
            };
            let saved_location = match &self.shared.input.saved_access {
                Some(resolver) => {
                    resolver(&self.call).await.map_err(|error| ToolFailure(error.message().to_owned()))?
                }
                None => None,
            };
            return build_tools(&self.shared, routine, run_location, saved_location)
                .map_err(ToolFailure)?
                .into_iter()
                .nth(self.index)
                .ok_or_else(|| ToolFailure("The Bot file tool is unavailable.".to_owned()));
        }
        if routine {
            if self.initial_routine {
                return Ok(self.offered.clone());
            }
            let mut cached = self.shared.routine_tools.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if cached.is_none() {
                *cached = Some(build_tools(&self.shared, true, None, None).map_err(ToolFailure)?);
            }
            return cached
                .as_ref()
                .and_then(|tools| tools.get(self.index))
                .cloned()
                .ok_or_else(|| ToolFailure("The Bot file tool is unavailable.".to_owned()));
        }
        Ok(self.offered.clone())
    }
}

#[async_trait::async_trait]
impl AgentTool for BoundFileTool {
    fn name(&self) -> &str {
        self.declaration.name()
    }
    fn label(&self) -> &str {
        self.declaration.label()
    }
    fn description(&self) -> &str {
        self.declaration.description()
    }
    fn parameters(&self) -> &aiden_json::Value {
        self.declaration.parameters()
    }
    fn execution_mode(&self) -> Option<aiden_tools::seam::ExecutionMode> {
        self.declaration.execution_mode()
    }
    fn replay(&self) -> Option<aiden_tools::seam::ReplayPolicy> {
        self.declaration.replay()
    }
    fn output_schema(&self) -> Option<&aiden_json::Value> {
        self.declaration.output_schema()
    }
    fn codemode(&self) -> Option<bool> {
        self.declaration.codemode()
    }
    fn mcp_identity(&self) -> Option<(String, String)> {
        self.declaration.mcp_identity()
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let spec = self.target().await?;
        SpecTool(spec).execute(tool_call_id, arguments, signal, updates).await
    }
}

/// `botFileCandidates`.
pub fn bot_file_candidates(
    locations: &[BotFileToolLocation],
    input: BotFileCandidateInput,
) -> BotResult<Vec<BotToolCandidate>> {
    if locations.is_empty() {
        return Ok(Vec::new());
    }
    let shared = Arc::new(CandidateShared { locations: locations.to_vec(), input, routine_tools: Mutex::new(None) });
    let initial_routine = shared.input.routine;
    let offered = build_tools(&shared, initial_routine, None, None).map_err(BotError::new)?;
    if initial_routine {
        *shared.routine_tools.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some(offered.clone());
    }
    let mut candidates = Vec::new();
    for (index, spec) in offered.into_iter().enumerate() {
        debug_assert_eq!(spec.name, BOT_FILE_TOOL_NAMES[index]);
        let declaration = SpecTool(spec.clone());
        let shared_for_bind = Arc::clone(&shared);
        let bind = move |call: BotToolCall| -> Arc<dyn AgentTool> {
            let owned_spec = spec.clone();
            Arc::new(BoundFileTool {
                declaration: SpecTool(owned_spec.clone()),
                offered: owned_spec,
                index,
                shared: Arc::clone(&shared_for_bind),
                initial_routine,
                call,
            })
        };
        candidates.push(BotToolCandidate {
            tool: Arc::new(declaration),
            replay: None,
            mcp: false,
            bind: Some(Arc::new(bind)),
            interactive: false,
        });
    }
    Ok(candidates)
}
