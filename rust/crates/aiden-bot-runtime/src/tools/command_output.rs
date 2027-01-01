//! What a Bot's `run_command` prints while it runs, for the call it belongs to: secrets masked, line by
//! line (`commandOutputChunk` in `tool-adapter.ts`, `onChunk` in `coding-tools.ts:3070`). Without it a
//! command that is stopped leaves the Bot nothing of what it had printed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, SpecTool, ToolFailure, ToolUpdates};
use aiden_shared::command_output::CommandOutputRedactor;
use aiden_tools::bounded_shell::ShellOutputStream;
use aiden_tools::coding::CommandOutputObserver;
use aiden_tools::seam::ToolSpec;

use crate::tools::{BotCallShowOutput, BotToolCall, BotToolCandidate};

struct Running {
    stdout: CommandOutputRedactor,
    stderr: CommandOutputRedactor,
    show: BotCallShowOutput,
}

/// The running commands of one shell tool.
#[derive(Clone, Default)]
pub struct BotCommandOutput(Arc<Mutex<HashMap<String, Running>>>);

impl BotCommandOutput {
    fn running(&self) -> MutexGuard<'_, HashMap<String, Running>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Given to the shell tool as `on_command_output`.
    pub fn observer(&self) -> CommandOutputObserver {
        let output = self.clone();
        Arc::new(move |call_id, stream, text| {
            let mut running = output.running();
            let Some(call) = running.get_mut(call_id) else { return };
            let masked = match stream {
                ShellOutputStream::Stdout => call.stdout.push(text),
                ShellOutputStream::Stderr => call.stderr.push(text),
            };
            if masked.is_empty() {
                return;
            }
            let show = Arc::clone(&call.show);
            drop(running);
            show(&masked);
        })
    }

    /// Shows what the command of `call_id` prints until the returned value is dropped.
    pub fn follow(&self, call_id: &str, show: BotCallShowOutput) -> FollowedCommand {
        let call = Running { stdout: CommandOutputRedactor::new(), stderr: CommandOutputRedactor::new(), show };
        self.running().insert(call_id.to_owned(), call);
        FollowedCommand { output: self.clone(), call_id: call_id.to_owned() }
    }

    /// `run_command` as a Bot is offered it. `shell` reports to [`Self::observer`].
    pub fn candidate(&self, shell: ToolSpec) -> BotToolCandidate {
        let (output, shell) = (self.clone(), Arc::new(SpecTool(shell)));
        BotToolCandidate::bound(Arc::clone(&shell) as Arc<dyn AgentTool>, None, move |call: BotToolCall| {
            let Some(show) = call.show_output else { return Arc::clone(&shell) as Arc<dyn AgentTool> };
            Arc::new(ShownCommand { shell: Arc::clone(&shell), output: output.clone(), show })
        })
    }
}

/// See [`BotCommandOutput::follow`].
pub struct FollowedCommand {
    output: BotCommandOutput,
    call_id: String,
}

impl Drop for FollowedCommand {
    fn drop(&mut self) {
        let Some(call) = self.output.running().remove(&self.call_id) else { return };
        // A line without its end was not shown yet.
        for open in [call.stdout.open_line(), call.stderr.open_line()].into_iter().filter(|line| !line.is_empty()) {
            (call.show)(open);
        }
    }
}

struct ShownCommand {
    shell: Arc<SpecTool>,
    output: BotCommandOutput,
    show: BotCallShowOutput,
}

#[async_trait::async_trait]
impl AgentTool for ShownCommand {
    fn name(&self) -> &str {
        self.shell.name()
    }
    fn label(&self) -> &str {
        self.shell.label()
    }
    fn description(&self) -> &str {
        self.shell.description()
    }
    fn parameters(&self) -> &aiden_json::Value {
        self.shell.parameters()
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        arguments: aiden_json::Object,
        signal: CancelSignal,
        updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let _followed = self.output.follow(tool_call_id, Arc::clone(&self.show));
        self.shell.execute(tool_call_id, arguments, signal, updates).await
    }
}
