//! Which of the Bot's own computer tools a durable turn gets
//! (`main/services/bot-runtime/bot-computer-candidates.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, ToolFailure, ToolUpdates};
use aiden_bot_computers::bounded_process::CancelToken;
use aiden_bot_computers::computer_shell_tool::{
    BOT_COMPUTER_SHELL_TOOL_DESCRIPTION, BotComputerShellTool, ShellHostPort, ShellTurnOptions,
    bot_computer_shell_parameters_schema,
};
use aiden_bot_computers::computer_tool::{
    BotComputerTool, BotComputerToolState, BotComputerToolTurn, ComputerToolHostPort, ScreenOpenError,
    bot_computer_parameters_schema, bot_computer_tool_description,
};
use aiden_bot_computers::control::{
    BOT_COMPUTER_UNATTENDED_WAIT_MS, BotComputerControlRegistry, BotComputerGiveBackBudget, SharedGiveBackBudget,
};
use aiden_bot_computers::lease::ComputerLease;
use aiden_bot_computers::shared::BotComputerPointer;
use aiden_bot_computers::types::{
    BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerScreen, BotComputerStartReason,
    BotComputerStatus,
};
use aiden_computer_use::driver::CuaDriverHostFactory;
use aiden_json::Object;
use serde_json::{Value, json};

use crate::bot_tool_policy::bot_turn_of_request;
use crate::error::{BotResult, BotSignal};
use crate::tools::{BotToolCall, BotToolCandidate, BotToolReplay, arguments_to_serde, to_aiden};

/// Runs `work` with a token that follows the call's own signal, so Stop, pause and delete reach the
/// guest. The work still settles itself: it may have to end a process or let go of a button.
async fn cancelled_with<T>(signal: CancelSignal, work: impl AsyncFnOnce(CancelToken) -> T) -> T {
    let token = CancelToken::new();
    if signal.is_cancelled() {
        token.cancel();
    }
    let running = work(token.clone());
    tokio::pin!(running);
    tokio::select! {
        biased;
        result = &mut running => result,
        () = signal.cancelled() => {
            token.cancel();
            running.await
        }
    }
}

fn computer_result_to_agent(result: aiden_bot_computers::computer_tool::ComputerToolResult) -> AgentToolResult {
    let mut content = vec![aiden_pi_ai::Content::text(result.text)];
    if let (Some(data), Some(mime)) = (result.image_base64, result.image_mime) {
        content.push(aiden_pi_ai::Content::Image(aiden_pi_ai::types::ImageContent { data, mime_type: mime }));
    }
    let details = json!({
        "action": result.details.action,
        "width": result.details.width,
        "height": result.details.height,
        "person": result.details.person,
        "lane": result.details.lane,
        "elementCount": result.details.element_count,
    });
    AgentToolResult {
        content,
        details: Some(to_aiden(&details)),
        is_error: result.is_error.then_some(true),
        ..AgentToolResult::default()
    }
}

/// The Bot computer host services a turn's tools run on.
#[async_trait::async_trait]
pub trait BotComputerHostServices: Send + Sync {
    async fn computer(&self, bot_id: &str) -> BotResult<Option<BotComputerStatus>>;
    /// Waits for the Bot's turn on a computer it may share. `None` when turns aren't taken.
    async fn acquire_lease(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError>;
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError>;
    fn touch(&self, bot_id: &str);
    async fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError>;
    async fn guest_driver(&self, bot_id: &str) -> BotResult<Option<Arc<dyn CuaDriverHostFactory>>>;
}

/// The Bot computer screen/session services.
#[async_trait::async_trait]
pub trait BotComputerSessionServices: Send + Sync {
    async fn screen(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError>;
    fn record_pointer(&self, bot_id: &str, pointer: BotComputerPointer);
    fn set_activity(&self, bot_id: &str, text: Option<&str>);
}

/// The Bot computer services a turn's tools run on.
#[derive(Clone)]
pub struct BotComputerToolServices {
    pub host: Arc<dyn BotComputerHostServices>,
    pub sessions: Arc<dyn BotComputerSessionServices>,
    pub control: BotComputerControlRegistry,
}

struct CompositeToolHost {
    host: Arc<dyn BotComputerHostServices>,
    sessions: Arc<dyn BotComputerSessionServices>,
}

#[async_trait::async_trait]
impl ComputerToolHostPort for CompositeToolHost {
    async fn acquire_lease(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        self.host.acquire_lease(bot_id, cancel, on_progress).await
    }
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.host.ensure_running(bot_id, reason, cancel, on_progress).await
    }
    async fn screen(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<Arc<dyn BotComputerScreen>, ScreenOpenError> {
        self.sessions.screen(bot_id, reason, cancel).await
    }
    fn running_connection(&self, _bot_id: &str) -> Option<BotComputerConnection> {
        None
    }
    fn record_pointer(&self, bot_id: &str, pointer: BotComputerPointer) {
        self.sessions.record_pointer(bot_id, pointer);
    }
    fn touch(&self, bot_id: &str) {
        self.host.touch(bot_id);
    }
    fn set_activity(&self, bot_id: &str, text: Option<&str>) {
        self.sessions.set_activity(bot_id, text);
    }
    async fn guest_driver(&self, bot_id: &str) -> Option<Arc<dyn CuaDriverHostFactory>> {
        self.host.guest_driver(bot_id).await.ok().flatten()
    }
}

struct CompositeShellHost {
    host: Arc<dyn BotComputerHostServices>,
}

#[async_trait::async_trait]
impl ShellHostPort for CompositeShellHost {
    async fn acquire_lease(
        &self,
        bot_id: &str,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        self.host.acquire_lease(bot_id, cancel, on_progress).await
    }
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.host.ensure_running(bot_id, reason, cancel, None).await
    }
    async fn ensure_running_with_progress(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        on_progress: Option<Arc<dyn for<'a> Fn(&'a str) + Send + Sync>>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.host.ensure_running(bot_id, reason, cancel, on_progress).await
    }
    async fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError> {
        self.host.run_guest_command(bot_id, command, timeout_ms, max_output_bytes, cancel).await
    }
    fn touch(&self, bot_id: &str) {
        self.host.touch(bot_id);
    }
}

/// Whether the Bot has its own computer.
pub async fn bot_has_computer(
    bot_id: &str,
    enabled: impl FnOnce() -> bool,
    computers: impl FnOnce() -> Arc<dyn BotComputerHostServices>,
) -> bool {
    if !enabled() {
        return false;
    }
    matches!(computers().computer(bot_id).await, Ok(Some(_)))
}

/// `BotComputerCandidateInput`.
pub struct BotComputerCandidateInput {
    pub granted: bool,
    pub has_computer: bool,
    pub supports_images: bool,
    pub routine: bool,
    pub unattended: bool,
    pub computers: Arc<dyn Fn() -> BotComputerToolServices + Send + Sync>,
    pub state: Arc<dyn Fn(&BotComputerControlRegistry) -> Arc<BotComputerToolState> + Send + Sync>,
    pub bot_name: Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = String> + Send>> + Send + Sync>,
    pub unattended_wait_ms: Option<u64>,
}

struct BuiltTurn {
    computer: Option<Arc<dyn AgentTool>>,
    shell: Arc<dyn AgentTool>,
}

struct RunContext {
    bot_id: String,
    services: BotComputerToolServices,
    state: Arc<BotComputerToolState>,
    bot_name: Arc<dyn Fn(&str) -> Pin<Box<dyn Future<Output = String> + Send>> + Send + Sync>,
    supports_images: bool,
    element_control: bool,
    wait_ms: u64,
    turns: tokio::sync::Mutex<BuiltTurns>,
}

/// The tools built so far, by who the run answers. A new unattended pair starts with the wait the run
/// has left, never a full one.
#[derive(Default)]
struct BuiltTurns {
    by_kind: HashMap<(bool, bool), Arc<BuiltTurn>>,
    give_back_budget: Option<SharedGiveBackBudget>,
}

impl RunContext {
    async fn turn(&self, routine: bool, unattended_extra: bool) -> Arc<BuiltTurn> {
        let mut built = self.turns.lock().await;
        if let Some(turn) = built.by_kind.get(&(routine, unattended_extra)) {
            return Arc::clone(turn);
        }
        let name = (self.bot_name)(&self.bot_id).await;
        let unattended = routine || unattended_extra;
        let left = match &built.give_back_budget {
            Some(budget) if unattended => budget.lock().await.clone(),
            _ => None,
        };
        let host = Arc::new(CompositeToolHost {
            host: Arc::clone(&self.services.host),
            sessions: Arc::clone(&self.services.sessions),
        });
        let (computer, computer_budget): (Option<Arc<dyn AgentTool>>, Option<SharedGiveBackBudget>) =
            if self.supports_images {
                let tool = Arc::new(BotComputerTool::new(
                    self.bot_id.clone(),
                    name.clone(),
                    host,
                    self.services.control.clone(),
                    Arc::clone(&self.state),
                    BotComputerToolTurn {
                        routine,
                        unattended: Some(unattended),
                        element_control: self.element_control,
                        give_back_budget: left.clone(),
                    },
                    Some(self.wait_ms),
                ));
                let budget = tool.give_back_budget();
                let adapter: Arc<dyn AgentTool> =
                    Arc::new(ComputerExec { tool, description: bot_computer_tool_description(self.element_control) });
                (Some(adapter), Some(budget))
            } else {
                (None, None)
            };
        let shell_host = Arc::new(CompositeShellHost { host: Arc::clone(&self.services.host) });
        let shell_budget: SharedGiveBackBudget = computer_budget.unwrap_or_else(|| {
            Arc::new(tokio::sync::Mutex::new(
                unattended.then(|| left.unwrap_or(BotComputerGiveBackBudget { remaining_ms: self.wait_ms })),
            ))
        });
        if unattended {
            built.give_back_budget = Some(Arc::clone(&shell_budget));
        }
        let shell = BotComputerShellTool::new(
            self.bot_id.clone(),
            name,
            shell_host,
            self.services.control.clone(),
            ShellTurnOptions {
                routine,
                unattended: Some(unattended),
                unattended_wait_ms: Some(self.wait_ms),
                give_back_budget: None,
            },
        )
        .with_give_back_budget(shell_budget)
        .with_tool_state(Arc::clone(&self.state));
        let shell_adapter: Arc<dyn AgentTool> = Arc::new(ShellExec { tool: Arc::new(shell) });
        let turn = Arc::new(BuiltTurn { computer, shell: shell_adapter });
        built.by_kind.insert((routine, unattended_extra), Arc::clone(&turn));
        turn
    }
}

struct ComputerExec {
    tool: Arc<BotComputerTool>,
    description: String,
}

impl std::fmt::Debug for ComputerExec {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.debug_struct("ComputerExec").finish_non_exhaustive()
    }
}

#[async_trait::async_trait]
impl AgentTool for ComputerExec {
    fn name(&self) -> &str {
        "computer"
    }
    fn label(&self) -> &str {
        "Computer"
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        static PARAMS: std::sync::LazyLock<aiden_json::Value> =
            std::sync::LazyLock::new(|| to_aiden(&bot_computer_parameters_schema()));
        &PARAMS
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let raw = arguments_to_serde(&arguments);
        let progress: Arc<dyn for<'a> Fn(&'a str) + Send + Sync> =
            Arc::new(move |text: &str| updates.update(crate::tools::text_result(text)));
        let result = cancelled_with(signal, async |cancel| {
            self.tool.execute_with_progress(&raw, Some(cancel), Some(progress)).await
        })
        .await
        .map_err(|error| ToolFailure(error.message))?;
        Ok(computer_result_to_agent(result))
    }
}

struct ShellExec {
    tool: Arc<BotComputerShellTool>,
}

#[async_trait::async_trait]
impl AgentTool for ShellExec {
    fn name(&self) -> &str {
        "computer_shell"
    }
    fn label(&self) -> &str {
        "Computer shell"
    }
    fn description(&self) -> &str {
        BOT_COMPUTER_SHELL_TOOL_DESCRIPTION
    }
    fn parameters(&self) -> &aiden_json::Value {
        static PARAMS: std::sync::LazyLock<aiden_json::Value> =
            std::sync::LazyLock::new(|| to_aiden(&bot_computer_shell_parameters_schema()));
        &PARAMS
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let raw = arguments_to_serde(&arguments);
        let command = raw.get("command").and_then(Value::as_str).unwrap_or("");
        let progress: Arc<dyn for<'a> Fn(&'a str) + Send + Sync> =
            Arc::new(move |text: &str| updates.update(crate::tools::text_result(text)));
        let result = cancelled_with(signal, async |cancel| {
            self.tool.execute_with_progress(command, Some(cancel), Some(progress)).await
        })
        .await
        .map_err(|error| ToolFailure(error.message))?;
        if result.is_error {
            Ok(crate::tools::error_tool_result(result.text, Value::Null))
        } else {
            Ok(crate::tools::text_result(result.text))
        }
    }
}

struct BoundComputer {
    name: String,
    label: String,
    description: String,
    parameters: aiden_json::Value,
    context: Arc<RunContext>,
    call: BotToolCall,
    offered_routine: bool,
    offered_unattended: bool,
    is_shell: bool,
}

impl BoundComputer {
    async fn resolve(&self) -> Result<Arc<BuiltTurn>, ToolFailure> {
        let (turns, ids_absent): (Vec<crate::bot_tool_policy::BotTurnFacts>, bool) =
            if self.call.run_request_ids.is_none() {
                (Vec::new(), true)
            } else {
                let ids = self.call.request_ids().map_err(|error| ToolFailure(error.message().to_owned()))?;
                (ids.iter().map(|id| bot_turn_of_request(id.as_deref())).collect(), false)
            };
        let routine = self.offered_routine || turns.iter().any(|turn| turn.routine || turn.peer);
        let unattended_extra = self.offered_unattended
            || ids_absent
            || turns.iter().any(|turn| turn.retired_ingress || turn.bot_message || turn.chat_bridge);
        Ok(self.context.turn(routine, unattended_extra).await)
    }
}

#[async_trait::async_trait]
impl AgentTool for BoundComputer {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let turn = self.resolve().await?;
        if self.is_shell {
            turn.shell.execute(tool_call_id, arguments, signal, updates).await
        } else if let Some(computer) = &turn.computer {
            computer.execute(tool_call_id, arguments, signal, updates).await
        } else {
            Err(ToolFailure("This turn has no computer screen.".to_owned()))
        }
    }
}

struct DeclaredTool {
    name: String,
    label: String,
    description: String,
    parameters: aiden_json::Value,
    offered: Arc<dyn AgentTool>,
}

#[async_trait::async_trait]
impl AgentTool for DeclaredTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn label(&self) -> &str {
        &self.label
    }
    fn description(&self) -> &str {
        &self.description
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        self.offered.execute(tool_call_id, arguments, signal, updates).await
    }
}

/// `botComputerCandidates`.
pub async fn bot_computer_candidates(
    bot_id: &str,
    input: BotComputerCandidateInput,
) -> BotResult<Vec<BotToolCandidate>> {
    if !input.granted || !input.has_computer {
        return Ok(Vec::new());
    }
    let services = (input.computers)();
    let state = (input.state)(&services.control);
    let element_control = input.supports_images && services.host.guest_driver(bot_id).await.ok().flatten().is_some();
    let wait_ms = input.unattended_wait_ms.unwrap_or(BOT_COMPUTER_UNATTENDED_WAIT_MS);
    let context = Arc::new(RunContext {
        bot_id: bot_id.to_owned(),
        services,
        state,
        bot_name: Arc::clone(&input.bot_name),
        supports_images: input.supports_images,
        element_control,
        wait_ms,
        turns: tokio::sync::Mutex::default(),
    });
    let mut candidates = Vec::new();
    let offered_routine = input.routine;
    let offered_unattended = input.unattended;
    if input.supports_images {
        let description = bot_computer_tool_description(element_control);
        let parameters = to_aiden(&bot_computer_parameters_schema());
        let bound_context = Arc::clone(&context);
        let offered_context = Arc::clone(&context);
        let declaration: Arc<dyn AgentTool> = Arc::new(DeclaredTool {
            name: "computer".to_owned(),
            label: "Computer".to_owned(),
            description: description.clone(),
            parameters: parameters.clone(),
            offered: Arc::new(BoundComputer {
                name: "computer".to_owned(),
                label: "Computer".to_owned(),
                description: description.clone(),
                parameters: parameters.clone(),
                context: offered_context,
                call: BotToolCall::new("", BotSignal::new()),
                offered_routine,
                offered_unattended,
                is_shell: false,
            }),
        });
        let bind: Arc<dyn Fn(BotToolCall) -> Arc<dyn AgentTool> + Send + Sync> = Arc::new(move |call| {
            Arc::new(BoundComputer {
                name: "computer".to_owned(),
                label: "Computer".to_owned(),
                description: description.clone(),
                parameters: parameters.clone(),
                context: Arc::clone(&bound_context),
                call,
                offered_routine,
                offered_unattended,
                is_shell: false,
            })
        });
        candidates.push(BotToolCandidate {
            tool: declaration,
            replay: Some(BotToolReplay::Unsafe),
            mcp: false,
            bind: Some(bind),
            interactive: false,
        });
    }
    let description = BOT_COMPUTER_SHELL_TOOL_DESCRIPTION.to_owned();
    let parameters = to_aiden(&bot_computer_shell_parameters_schema());
    let bound_context = Arc::clone(&context);
    let offered_context = Arc::clone(&context);
    let declaration: Arc<dyn AgentTool> = Arc::new(DeclaredTool {
        name: "computer_shell".to_owned(),
        label: "Computer shell".to_owned(),
        description: description.clone(),
        parameters: parameters.clone(),
        offered: Arc::new(BoundComputer {
            name: "computer_shell".to_owned(),
            label: "Computer shell".to_owned(),
            description: description.clone(),
            parameters: parameters.clone(),
            context: offered_context,
            call: BotToolCall::new("", BotSignal::new()),
            offered_routine,
            offered_unattended,
            is_shell: true,
        }),
    });
    let bind: Arc<dyn Fn(BotToolCall) -> Arc<dyn AgentTool> + Send + Sync> = Arc::new(move |call| {
        Arc::new(BoundComputer {
            name: "computer_shell".to_owned(),
            label: "Computer shell".to_owned(),
            description: description.clone(),
            parameters: parameters.clone(),
            context: Arc::clone(&bound_context),
            call,
            offered_routine,
            offered_unattended,
            is_shell: true,
        })
    });
    candidates.push(BotToolCandidate {
        tool: declaration,
        replay: Some(BotToolReplay::Unsafe),
        mcp: false,
        bind: Some(bind),
        interactive: false,
    });
    Ok(candidates)
}
