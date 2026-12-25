//! Bot `computer_shell` tool (`main/services/bot-computers/computer-shell-tool.ts`).
//!
//! Commands run as [`BOT_COMPUTER_LINUX_SHELL_USER`], apart from the desktop's user who is signed in
//! to things, and in the Bot's own folder, so Bots that share a computer don't mix their files.

use async_trait::async_trait;
use serde_json::Value;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::bounded_process::CancelToken;
use crate::computer_tool::BotComputerToolState;
use crate::control::{
    BOT_COMPUTER_UNATTENDED_WAIT_MS, BotComputerControlRegistry, BotComputerGiveBackBudget, ControlRunError,
    SharedGiveBackBudget, bot_computer_unattended_gave_up, wait_for_bot_within,
};
use crate::lease::{CombinedCancel, ComputerLease};
use crate::shared::BotComputerController;
use crate::ssh::quote_remote_arg;
use crate::types::BOT_COMPUTER_LINUX_SHELL_USER;
use crate::types::{
    BotComputerConnection, BotComputerError, BotComputerErrorCode, BotComputerGuestCommandResult,
    BotComputerStartReason,
};
use crate::vm_names::bot_computer_workspace_dir_name;

pub const BOT_COMPUTER_SHELL_TIMEOUT_MS: u64 = 120_000;
pub const BOT_COMPUTER_SHELL_OUTPUT_BYTES: usize = 64 * 1024;
pub const BOT_COMPUTER_SHELL_RESULT_CHARS: usize = 20_000;
pub const BOT_COMPUTER_SHELL_COMMAND_MAX_CHARS: usize = 8_000;

/// What the tool tells the model (`BOT_COMPUTER_SHELL_TOOL_DESCRIPTION`).
pub const BOT_COMPUTER_SHELL_TOOL_DESCRIPTION: &str = "Run a shell command inside your computer (a Linux virtual machine), never on the person's Mac. Use it to install and run tools there. Runs as the separate aiden-bot user, without sudo privileges, for up to 120 seconds, with up to 64 KiB of output. Starts in your working folder under ~/bots/<id> (also ~/Bots/<id>), and ~/Shared is the computer's shared folder (shared with any other Bots using the same computer).";

/// The `computer_shell` tool's JSON parameter schema (`BotComputerShellParameters`).
pub fn bot_computer_shell_parameters_schema() -> Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["command"],
        "properties": {
            "command": {
                "type": "string", "minLength": 1, "maxLength": BOT_COMPUTER_SHELL_COMMAND_MAX_CHARS,
                "description": format!("The command to run in your computer, with /bin/sh as {BOT_COMPUTER_LINUX_SHELL_USER}, in your working folder.")
            },
            "description": {
                "type": "string", "maxLength": 200,
                "description": "A short present-tense description of what the command does, in 5-10 words, e.g. \"Install the project's dependencies\"."
            },
        }
    })
}

/// The ssh command that runs `command` as the shell user in the Bot's folder, or its home when the
/// folder can't be made (`botComputerShellCommand`).
pub fn bot_computer_shell_command(command: &str, bot_id: &str) -> Result<String, BotComputerError> {
    let folder = bot_computer_workspace_dir_name(bot_id)?;
    let inner = format!(
        "d=\"$HOME/bots/{folder}\"; mkdir -p \"$d\" 2>/dev/null; cd \"$d\" 2>/dev/null || cd \"$HOME\" || exit 1\n{command}"
    );
    let user = quote_remote_arg(BOT_COMPUTER_LINUX_SHELL_USER);
    Ok(format!("cd / && exec /usr/bin/sudo -n -H -u {user} -- /bin/sh -c {}", quote_remote_arg(&inner)))
}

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
    /// Waits for the Bot's turn on its computer. `None` when turns aren't taken.
    async fn acquire_lease(
        &self,
        _bot_id: &str,
        _cancel: Option<CancelToken>,
        _on_progress: Option<ShellProgress>,
    ) -> Result<Option<ComputerLease>, BotComputerError> {
        Ok(None)
    }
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
    state: Option<Arc<BotComputerToolState>>,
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
            state: None,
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

    /// Tells the `computer` tool's state that a command ran, as it may have changed the screen that
    /// other Bots on this computer last saw.
    #[must_use]
    pub fn with_tool_state(mut self, state: Arc<BotComputerToolState>) -> Self {
        self.state = Some(state);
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
        let gave_up =
            || ShellToolResult { text: bot_computer_unattended_gave_up(&format!("{owner}'s")), is_error: true };
        // The turn is never held while waiting for the person: other Bots on this computer would wait
        // behind this one instead of seeing that the person has it.
        let lease = loop {
            if self.control.controller(&self.bot_id) == BotComputerController::Person {
                match self.wait_for_give_back(owner, cancel.clone(), on_update.as_ref()).await {
                    Ok(true) => {}
                    Ok(false) => return Ok(gave_up()),
                    // Such as a Bot that got another computer meanwhile.
                    Err(err) => return failed(err, cancel.as_ref()),
                }
            }
            let lease = match self.host.acquire_lease(&self.bot_id, cancel.clone(), on_update.clone()).await {
                Ok(lease) => lease,
                Err(err) => return failed(err, cancel.as_ref()),
            };
            if self.control.controller(&self.bot_id) != BotComputerController::Person {
                break lease;
            }
        };
        let turn = lease.as_ref().map(ComputerLease::signal);
        let combined = CombinedCancel::new(cancel.as_ref(), turn);
        let ran = self.run(command, combined.token(), on_update.clone()).await;
        let ended = turn.filter(|turn| turn.ended()).map(|turn| {
            turn.reason().unwrap_or("The Bot's computer lease ended before the command finished.").to_owned()
        });
        drop(combined);
        drop(lease);
        let error = match ran {
            Ok(result) => return Ok(format_bot_computer_shell_result(&result)),
            Err(ControlRunError::TakenOver(_)) => {
                let back = self.wait_for_give_back(owner, cancel, on_update.as_ref()).await?;
                let stopped = "The person took over the computer, so Aiden stopped waiting for the command. It may have partly run, or still be running in the computer: check before running it again.";
                let text = if back { stopped.to_owned() } else { format!("{stopped} {}", gave_up().text) };
                return Ok(ShellToolResult { text, is_error: true });
            }
            Err(ControlRunError::Cancelled(err)) => err,
            Err(ControlRunError::Action(message)) => BotComputerError::new(BotComputerErrorCode::Cancelled, message),
        };
        match ended {
            Some(text) if !cancel.as_ref().is_some_and(CancelToken::is_cancelled) => {
                Ok(ShellToolResult { text, is_error: true })
            }
            _ => failed(error, cancel.as_ref()),
        }
    }

    async fn run(
        &self,
        command: &str,
        cancel: Option<CancelToken>,
        on_update: Option<ShellProgress>,
    ) -> Result<BotComputerGuestCommandResult, ControlRunError> {
        let connection = self
            .host
            .ensure_running_with_progress(&self.bot_id, self.reason, cancel.clone(), on_update)
            .await
            .map_err(ControlRunError::Cancelled)?;
        let command = bot_computer_shell_command(command, &self.bot_id).map_err(ControlRunError::Cancelled)?;
        let started = AtomicBool::new(false);
        let ran = self
            .control
            .run(&self.bot_id, cancel, |action_cancel| async {
                started.store(true, Ordering::SeqCst);
                self.host
                    .run_guest_command(
                        &self.bot_id,
                        &command,
                        BOT_COMPUTER_SHELL_TIMEOUT_MS,
                        BOT_COMPUTER_SHELL_OUTPUT_BYTES,
                        action_cancel,
                    )
                    .await
                    .map_err(|err| err.message)
            })
            .await;
        if started.load(Ordering::SeqCst)
            && let Some(state) = &self.state
        {
            state.note_vm_mutation(&connection.vm_name, &self.bot_id);
        }
        ran
    }
}

/// The call's own cancel ends it; anything else is the model's to read.
fn failed(err: BotComputerError, cancel: Option<&CancelToken>) -> Result<ShellToolResult, BotComputerError> {
    if cancel.is_some_and(CancelToken::is_cancelled) {
        return Err(BotComputerError::new(BotComputerErrorCode::Cancelled, "The computer action was cancelled."));
    }
    Ok(ShellToolResult { text: err.message, is_error: true })
}
