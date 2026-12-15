//! Bot `computer_shell` tool (`main/services/bot-computers/computer-shell-tool.ts`).

use async_trait::async_trait;
use std::sync::Arc;

use crate::bounded_process::CancelToken;
use crate::control::{
    BOT_COMPUTER_UNATTENDED_WAIT_MS, BotComputerControlRegistry, BotComputerGiveBackBudget, ControlRunError,
    SharedGiveBackBudget, bot_computer_unattended_gave_up, wait_for_bot_within,
};
use crate::shared::BotComputerController;
use crate::types::{BotComputerConnection, BotComputerError, BotComputerGuestCommandResult, BotComputerStartReason};

pub const BOT_COMPUTER_SHELL_TIMEOUT_MS: u64 = 120_000;
pub const BOT_COMPUTER_SHELL_OUTPUT_BYTES: usize = 64 * 1024;
pub const BOT_COMPUTER_SHELL_RESULT_CHARS: usize = 20_000;
pub const BOT_COMPUTER_SHELL_COMMAND_MAX_CHARS: usize = 8_000;

pub const BOT_COMPUTER_SHELL_TOOL_DESCRIPTION: &str = "Run a shell command inside your own computer (the macOS virtual machine), never on the person's Mac. Use it to install and run tools there. Runs as the computer's user, without the password sudo asks for, for up to 120 seconds, with up to 64 KiB of output. ~/Shared (/Volumes/My Shared Files) is your Computer folder, shared with the person's Files panel.";

/// Tool execution result matching `AgentToolResult`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellToolResult {
    pub text: String,
    pub is_error: bool,
}

/// The turn's progress callback (`AgentTool onUpdate`).
pub type ShellProgress = Arc<dyn for<'a> Fn(&'a str) + Send + Sync>;

/// Host port needed by `computer_shell`.
#[async_trait]
pub trait ShellHostPort: Send + Sync {
    async fn ensure_running(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
    ) -> Result<BotComputerConnection, BotComputerError>;
    /// [`Self::ensure_running`], reporting each step of a start (`onProgress`).
    async fn ensure_running_with_progress(
        &self,
        bot_id: &str,
        reason: BotComputerStartReason,
        cancel: Option<CancelToken>,
        _on_progress: Option<ShellProgress>,
    ) -> Result<BotComputerConnection, BotComputerError> {
        self.ensure_running(bot_id, reason, cancel).await
    }
    async fn run_guest_command(
        &self,
        bot_id: &str,
        command: &str,
        timeout_ms: u64,
        max_output_bytes: usize,
        cancel: CancelToken,
    ) -> Result<BotComputerGuestCommandResult, BotComputerError>;
    fn touch(&self, bot_id: &str);
}

/// Truncate long output keeping start + end (`boundedToolOutput`).
pub fn bounded_tool_output(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.to_owned();
    }
    let marker = "\n...[Output truncated]...\n";
    let keep = max_chars.saturating_sub(marker.len());
    let head = keep / 2;
    let tail = keep - head;
    let start: String = text.chars().take(head).collect();
    let end: String = text.chars().skip(total - tail).collect();
    format!("{start}{marker}{end}")
}

/// Format guest command result (`formatBotComputerShellResult`).
pub fn format_bot_computer_shell_result(result: &BotComputerGuestCommandResult) -> ShellToolResult {
    let combined = [result.stdout.as_str(), result.stderr.as_str()]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let combined = combined.trim();
    let cut = if result.truncated {
        format!("\n[Output cut at {} KiB.]", BOT_COMPUTER_SHELL_OUTPUT_BYTES / 1024)
    } else {
        String::new()
    };
    if result.exit_code == Some(0) && !result.timed_out {
        let body = if combined.is_empty() { "[no output]" } else { combined };
        return ShellToolResult {
            text: bounded_tool_output(&format!("{body}{cut}"), BOT_COMPUTER_SHELL_RESULT_CHARS),
            is_error: false,
        };
    }
    let reason = if result.timed_out {
        format!("Command timed out after {} seconds.", BOT_COMPUTER_SHELL_TIMEOUT_MS / 1000)
    } else {
        let code = result.exit_code.map_or_else(|| "?".to_owned(), |c| c.to_string());
        format!("Command exited with error (code {code}).")
    };
    let body = if combined.is_empty() { format!("{reason}{cut}") } else { format!("{reason}\n{combined}{cut}") };
    ShellToolResult { text: bounded_tool_output(&body, BOT_COMPUTER_SHELL_RESULT_CHARS), is_error: true }
}

/// Turn options for [`BotComputerShellTool`].
#[derive(Debug, Clone)]
pub struct ShellTurnOptions {
    pub routine: bool,
    pub unattended: Option<bool>,
    pub unattended_wait_ms: Option<u64>,
    pub give_back_budget: Option<BotComputerGiveBackBudget>,
}

/// `computer_shell` tool executor (`createBotComputerShellTool`).
pub struct BotComputerShellTool {
    bot_id: String,
    bot_name: String,
    host: Arc<dyn ShellHostPort>,
    control: BotComputerControlRegistry,
    reason: BotComputerStartReason,
    budget: SharedGiveBackBudget,
}

impl BotComputerShellTool {
    pub fn new(
        bot_id: impl Into<String>,
        bot_name: impl Into<String>,
        host: Arc<dyn ShellHostPort>,
        control: BotComputerControlRegistry,
        turn: ShellTurnOptions,
    ) -> Self {
        let reason = if turn.routine { BotComputerStartReason::Routine } else { BotComputerStartReason::Tool };
        let is_unattended = turn.unattended.unwrap_or(turn.routine);
        let budget = if is_unattended {
            Some(turn.give_back_budget.unwrap_or(BotComputerGiveBackBudget {
                remaining_ms: turn.unattended_wait_ms.unwrap_or(BOT_COMPUTER_UNATTENDED_WAIT_MS),
            }))
        } else {
            None
        };
        Self {
            bot_id: bot_id.into(),
            bot_name: bot_name.into(),
            host,
            control,
            reason,
            budget: Arc::new(tokio::sync::Mutex::new(budget)),
        }
    }

    /// Waits for Give back on the turn's shared budget (`BotComputerTool::give_back_budget`).
    #[must_use]
    pub fn with_give_back_budget(mut self, budget: SharedGiveBackBudget) -> Self {
        self.budget = budget;
        self
    }

    pub async fn execute(
        &self,
        command: &str,
        cancel: Option<CancelToken>,
    ) -> Result<ShellToolResult, BotComputerError> {
        self.execute_with_progress(command, cancel, None).await
    }

    /// [`Self::execute`] with the turn's progress callback.
    pub async fn execute_with_progress(
        &self,
        command: &str,
        cancel: Option<CancelToken>,
        on_update: Option<ShellProgress>,
    ) -> Result<ShellToolResult, BotComputerError> {
        if command.trim().is_empty() {
            return Ok(ShellToolResult { text: "computer_shell needs a command.".to_owned(), is_error: true });
        }
        let owner = if self.bot_name.is_empty() { "The Bot" } else { self.bot_name.as_str() };
        let res = self.execute_inner(command, owner, cancel, on_update).await;
        self.host.touch(&self.bot_id);
        res
    }

    async fn wait_for_give_back(
        &self,
        owner: &str,
        cancel: Option<CancelToken>,
        on_update: Option<&ShellProgress>,
    ) -> Result<bool, BotComputerError> {
        if let Some(report) = on_update {
            report(&format!("Waiting for the person to give {owner}'s computer back."));
        }
        let mut guard = self.budget.lock().await;
        wait_for_bot_within(&self.control, &self.bot_id, cancel, guard.as_mut()).await
    }

    async fn execute_inner(
        &self,
        command: &str,
        owner: &str,
        cancel: Option<CancelToken>,
        on_update: Option<ShellProgress>,
    ) -> Result<ShellToolResult, BotComputerError> {
        if self.control.controller(&self.bot_id) == BotComputerController::Person
            && !self.wait_for_give_back(owner, cancel.clone(), on_update.as_ref()).await?
        {
            return Ok(ShellToolResult {
                text: bot_computer_unattended_gave_up(&format!("{owner}'s")),
                is_error: true,
            });
        }
        if let Err(err) =
            self.host.ensure_running_with_progress(&self.bot_id, self.reason, cancel.clone(), on_update.clone()).await
        {
            if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                return Err(err);
            }
            return Ok(ShellToolResult { text: err.message, is_error: true });
        }
        let host = Arc::clone(&self.host);
        let bot_id = self.bot_id.clone();
        let cmd = command.to_owned();
        let run_res = self
            .control
            .run(&self.bot_id, cancel.clone(), move |action_cancel| async move {
                host.run_guest_command(
                    &bot_id,
                    &cmd,
                    BOT_COMPUTER_SHELL_TIMEOUT_MS,
                    BOT_COMPUTER_SHELL_OUTPUT_BYTES,
                    action_cancel,
                )
                .await
                .map_err(|e| e.message)
            })
            .await;

        match run_res {
            Ok(guest_res) => Ok(format_bot_computer_shell_result(&guest_res)),
            Err(ControlRunError::TakenOver(_)) => {
                let back = self.wait_for_give_back(owner, cancel, on_update.as_ref()).await?;
                let stopped = "The person took over the computer, so Aiden stopped waiting for the command. It may have partly run, or still be running in the computer: check before running it again.";
                let text = if back {
                    stopped.to_owned()
                } else {
                    format!("{stopped} {}", bot_computer_unattended_gave_up(&format!("{owner}'s")))
                };
                Ok(ShellToolResult { text, is_error: true })
            }
            Err(ControlRunError::Cancelled(err)) => Err(err),
            Err(ControlRunError::Action(msg)) => {
                if cancel.as_ref().is_some_and(CancelToken::is_cancelled) {
                    return Err(BotComputerError::new(
                        crate::types::BotComputerErrorCode::Cancelled,
                        "The computer action was cancelled.",
                    ));
                }
                Ok(ShellToolResult { text: msg, is_error: true })
            }
        }
    }
}
