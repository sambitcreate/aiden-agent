//! Port of `renderer/lib/slash-command-actions.ts`: availability checks, argument validation,
//! and action dispatch / async attempt wrappers for slash commands.

use std::future::Future;
use std::pin::Pin;
use std::sync::LazyLock;

use regex::Regex;

use crate::catalog::{
    ChatSlashAction, ComposerInstruction, DraftPolicy, FollowThroughAction, SessionSlashAction, SlashCommandAction,
    SlashCommandArgument, SlashCommandAvailability, SlashCommandBehavior, SlashCommandDefinition,
};

#[allow(clippy::expect_used, reason = "constant regex patterns")]
mod re {
    use super::*;

    pub static CONTROL_OR_FORMAT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\p{Cc}\p{Cf}]").expect("valid"));
    pub static INVALID_BRANCH_CHARS: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"[\s~^:?*\\\p{Cc}\p{Cf}]").expect("valid"));
}

/// Why `/visualize` cannot run while inline visuals are turned off.
pub const INLINE_VISUALS_OFF: &str = "Inline visuals are off. Turn them on in Settings → Preferences → Appearance.";

/// Composer and shell state used to decide whether a slash command is available right now.
pub struct SlashCommandActionContext<'a> {
    pub can_execute_command: Box<dyn Fn(&str) -> bool + 'a>,
    pub has_chat: bool,
    pub has_completed_turn: bool,
    pub has_latest_assistant_response: bool,
    pub has_authenticated_provider: bool,
    pub has_workspace: bool,
    pub inline_visuals_off: bool,
    pub has_managed_worktree_flow: bool,
    pub idle: bool,
    pub idle_blocked_reason: Option<String>,
    pub navigation_blocked_reason: Option<String>,
    pub composer_control_blocked_reason: Option<String>,
    pub environment_blocked_reason: Option<String>,
    pub session_action_blocked_reason: Option<String>,
    pub side_question_blocked_reason: Option<String>,
    pub chat_clone_blocked_reason: Option<String>,
    pub worktree_blocked_reason: Option<String>,
    pub follow_through_blocked_reason: Option<String>,
    pub goal_blocked_reason: Option<String>,
    pub payload_after_token: bool,
    pub has_attachments_or_selected_skill: bool,
    pub design_mode_available: bool,
}

impl Default for SlashCommandActionContext<'_> {
    fn default() -> Self {
        Self {
            can_execute_command: Box::new(|_| true),
            has_chat: false,
            has_completed_turn: false,
            has_latest_assistant_response: false,
            has_authenticated_provider: false,
            has_workspace: false,
            inline_visuals_off: false,
            has_managed_worktree_flow: false,
            idle: true,
            idle_blocked_reason: None,
            navigation_blocked_reason: None,
            composer_control_blocked_reason: None,
            environment_blocked_reason: None,
            session_action_blocked_reason: None,
            side_question_blocked_reason: None,
            chat_clone_blocked_reason: None,
            worktree_blocked_reason: None,
            follow_through_blocked_reason: None,
            goal_blocked_reason: None,
            payload_after_token: false,
            has_attachments_or_selected_skill: false,
            design_mode_available: false,
        }
    }
}

/// Availability result for a slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommandAvailabilityResult {
    pub available: bool,
    pub reason: Option<String>,
}

impl SlashCommandAvailabilityResult {
    #[must_use]
    pub const fn ok() -> Self {
        Self { available: true, reason: None }
    }

    #[must_use]
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self { available: false, reason: Some(reason.into()) }
    }
}

/// Argument validation result for a slash command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlashCommandArgumentResult {
    pub valid: bool,
    pub value: Option<String>,
    pub reason: Option<String>,
}

/// Result of an async or sync slash command action execution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionCompletion {
    pub handled: bool,
    pub error: Option<String>,
}

/// Boxed future for async slash command completions.
pub type ActionFuture = Pin<Box<dyn Future<Output = ActionCompletion> + Send>>;

/// Distinguishes synchronous UI dispatch from delayed async work (clipboard, send, export).
pub enum SlashCommandActionAttempt {
    Sync(ActionCompletion),
    Async(ActionFuture),
}

/// Return value from a handler that may complete synchronously or asynchronously.
pub enum HandlerOutcome {
    Sync(bool),
    Async(Pin<Box<dyn Future<Output = Result<bool, String>> + Send>>),
}

impl From<bool> for HandlerOutcome {
    fn from(handled: bool) -> Self {
        Self::Sync(handled)
    }
}

/// Trait implemented by the composer/desktop host to execute slash command actions.
pub trait SlashCommandActionHandlers {
    fn execute_command(&mut self, command_id: &str) -> bool;
    fn open_settings(&mut self, section: Option<&str>);
    fn request_rename(&mut self, initial_title: Option<&str>);
    fn copy_latest_response(&mut self) -> HandlerOutcome;
    fn open_review(&mut self);
    fn open_access(&mut self);

    fn open_fork(&mut self) -> Option<()> {
        None
    }
    fn clone_chat(&mut self) -> Option<HandlerOutcome> {
        None
    }
    fn export_chat(&mut self) -> Option<HandlerOutcome> {
        None
    }
    fn compact_chat(&mut self, _engine: Option<&str>) -> Option<HandlerOutcome> {
        None
    }
    fn open_session_details(&mut self) -> Option<()> {
        None
    }
    fn open_logout(&mut self) -> Option<()> {
        None
    }
    fn open_worktree(&mut self, _branch_name: Option<&str>) -> Option<HandlerOutcome> {
        None
    }
    fn submit_composer_instruction(
        &mut self,
        _instruction: ComposerInstruction,
        _prompt: &str,
    ) -> Option<HandlerOutcome> {
        None
    }
    fn follow_through(&mut self, _action: FollowThroughAction, _argument: &str) -> Option<HandlerOutcome> {
        None
    }
    fn set_design_mode(&mut self, _on: bool) -> Option<bool> {
        None
    }
    fn goal(&mut self, _argument: &str) -> Option<HandlerOutcome> {
        None
    }
}

/// Computes whether `command` is available in `context`, with a user-facing reason when not.
#[must_use]
pub fn slash_command_availability(
    command: &SlashCommandDefinition,
    context: &SlashCommandActionContext<'_>,
) -> SlashCommandAvailabilityResult {
    let unavailable = SlashCommandAvailabilityResult::unavailable;

    if command.draft_policy == DraftPolicy::RequireEmpty && context.payload_after_token {
        return unavailable("Clear the draft and attachments first.");
    }
    if command.behavior == SlashCommandBehavior::Navigation && context.payload_after_token {
        return unavailable("Clear the draft and attachments before navigating away.");
    }

    match command.availability {
        SlashCommandAvailability::ChatRequired => {
            if !context.has_chat {
                return unavailable("Open a chat first.");
            }
        }
        SlashCommandAvailability::IdleChatNavigation => {
            if !context.idle {
                return unavailable("Finish the current response first.");
            }
        }
        SlashCommandAvailability::LatestAssistantResponse => {
            if !context.has_latest_assistant_response {
                return unavailable("There is no assistant response to copy yet.");
            }
        }
        SlashCommandAvailability::IdleChatSession => {
            if !context.has_chat {
                return unavailable("Open a chat first.");
            }
            if command.action == SlashCommandAction::ComposerInstruction(ComposerInstruction::Btw)
                && !context.has_completed_turn
            {
                return unavailable("Complete an assistant turn before asking a side question.");
            }
            if matches!(command.action, SlashCommandAction::Session { action: SessionSlashAction::Fork, .. })
                && !context.has_completed_turn
            {
                return unavailable("Complete an assistant turn before forking this chat.");
            }
            if matches!(command.action, SlashCommandAction::Session { action: SessionSlashAction::Clone, .. })
                && let Some(reason) = &context.chat_clone_blocked_reason
            {
                return unavailable(reason);
            }
            if !context.idle {
                return unavailable(
                    context.idle_blocked_reason.as_deref().unwrap_or("Finish the current response or approval first."),
                );
            }
            if let Some(reason) = &context.session_action_blocked_reason {
                return unavailable(reason);
            }
        }
        SlashCommandAvailability::AuthenticatedProvider => {
            if !context.has_authenticated_provider {
                return unavailable("There is no authenticated provider to sign out.");
            }
        }
        SlashCommandAvailability::WorkspaceRequired
        | SlashCommandAvailability::WorkspaceTerminal
        | SlashCommandAvailability::WorkspaceEnvironment
        | SlashCommandAvailability::WorkspaceWorktree => {
            if !context.has_workspace {
                return unavailable("Open a workspace first.");
            }
        }
        SlashCommandAvailability::WorkspaceChat => {
            if !context.has_workspace {
                return unavailable("Open a workspace first.");
            }
            if !context.has_chat {
                return unavailable("Send a message first, then add this.");
            }
            if let Some(reason) = &context.follow_through_blocked_reason {
                return unavailable(reason);
            }
        }
        SlashCommandAvailability::DesignChat => {
            if !context.design_mode_available {
                return unavailable("Design mode isn't available in this chat.");
            }
        }
        SlashCommandAvailability::GoalChat => {
            if let Some(reason) = &context.goal_blocked_reason {
                return unavailable(reason);
            }
        }
        SlashCommandAvailability::IdleWorkspace => {
            if !context.has_workspace {
                return unavailable("Open a workspace first.");
            }
            if !context.has_chat {
                return unavailable("Open a chat first.");
            }
            if !context.idle {
                return unavailable(
                    context.idle_blocked_reason.as_deref().unwrap_or("Finish the current response first."),
                );
            }
        }
        SlashCommandAvailability::Always => {}
    }

    if matches!(command.action, SlashCommandAction::ComposerControl { .. })
        && let Some(reason) = &context.composer_control_blocked_reason
    {
        return unavailable(reason);
    }
    if command.action == SlashCommandAction::ComposerInstruction(ComposerInstruction::Visualize)
        && context.inline_visuals_off
    {
        return unavailable(INLINE_VISUALS_OFF);
    }
    if command.action == SlashCommandAction::ComposerInstruction(ComposerInstruction::Btw) {
        if let Some(reason) = &context.side_question_blocked_reason {
            return unavailable(reason);
        }
        if context.has_attachments_or_selected_skill {
            return unavailable("Remove attachments and the selected skill before asking a side question.");
        }
    }
    if (matches!(command.action, SlashCommandAction::Environment { .. })
        || matches!(
            command.action,
            SlashCommandAction::Command { command_id: "environment.toggle" | "quick-view.toggle" }
        ))
        && let Some(reason) = &context.environment_blocked_reason
    {
        return unavailable(reason);
    }
    if command.availability == SlashCommandAvailability::WorkspaceWorktree {
        if context.has_attachments_or_selected_skill {
            return unavailable("Remove draft attachments and the selected skill first.");
        }
        if !context.has_managed_worktree_flow {
            return unavailable("This workspace is not an available Git worktree source.");
        }
        if !context.idle {
            return unavailable(context.idle_blocked_reason.as_deref().unwrap_or("Finish the current response first."));
        }
        if let Some(reason) = &context.worktree_blocked_reason {
            return unavailable(reason);
        }
    }
    let navigates_away = matches!(command.action, SlashCommandAction::Settings { .. })
        || command.availability == SlashCommandAvailability::IdleChatNavigation
        || matches!(command.action, SlashCommandAction::Command { command_id: "settings.open" });
    if navigates_away && let Some(reason) = &context.navigation_blocked_reason {
        return unavailable(reason);
    }
    if let SlashCommandAction::Command { command_id } = command.action
        && !(context.can_execute_command)(command_id)
    {
        return unavailable("This app action is unavailable right now.");
    }
    SlashCommandAvailabilityResult::ok()
}

/// Validates a slash command's optional argument before dispatch.
#[must_use]
pub fn validate_slash_command_argument(command: &SlashCommandDefinition, argument: &str) -> SlashCommandArgumentResult {
    if command.argument == SlashCommandArgument::None {
        return SlashCommandArgumentResult { valid: true, value: None, reason: None };
    }
    let value = argument.trim();
    if value.is_empty() {
        return SlashCommandArgumentResult { valid: true, value: None, reason: None };
    }
    match command.argument {
        SlashCommandArgument::None => SlashCommandArgumentResult { valid: true, value: None, reason: None },
        SlashCommandArgument::OptionalPrompt => {
            if value.encode_utf16().count() > 4000 || re::CONTROL_OR_FORMAT.is_match(value) {
                SlashCommandArgumentResult {
                    valid: false,
                    value: None,
                    reason: Some("Enter a short prompt without control characters.".to_owned()),
                }
            } else {
                SlashCommandArgumentResult { valid: true, value: Some(value.to_owned()), reason: None }
            }
        }
        SlashCommandArgument::OptionalOff => {
            if value.to_lowercase() == "off" {
                SlashCommandArgumentResult { valid: true, value: Some("off".to_owned()), reason: None }
            } else {
                SlashCommandArgumentResult {
                    valid: false,
                    value: None,
                    reason: Some("Type /design to turn design mode on, or /design off to leave it.".to_owned()),
                }
            }
        }
        SlashCommandArgument::OptionalTitle => {
            if !re::CONTROL_OR_FORMAT.is_match(value) && value.chars().count() <= 120 {
                SlashCommandArgumentResult { valid: true, value: Some(value.to_owned()), reason: None }
            } else {
                SlashCommandArgumentResult {
                    valid: false,
                    value: None,
                    reason: Some("Chat titles must be one line and no longer than 120 characters.".to_owned()),
                }
            }
        }
        SlashCommandArgument::OptionalBranch => {
            if value.encode_utf16().count() > 100
                || re::INVALID_BRANCH_CHARS.is_match(value)
                || value.contains('[')
                || value.contains(']')
                || value.starts_with('/')
                || value.starts_with('.')
                || value.starts_with('-')
                || value.ends_with('/')
                || value.ends_with('.')
                || value.ends_with(".lock")
                || value.contains("..")
                || value.contains("//")
                || value.contains("@{")
            {
                SlashCommandArgumentResult {
                    valid: false,
                    value: None,
                    reason: Some("Enter a valid Git branch name, such as feature/my-change.".to_owned()),
                }
            } else {
                SlashCommandArgumentResult { valid: true, value: Some(value.to_owned()), reason: None }
            }
        }
    }
}

/// Dispatches `command` through `handlers`, returning either a synchronous or asynchronous
/// completion.
pub fn execute_slash_command_action<H: SlashCommandActionHandlers>(
    command: &SlashCommandDefinition,
    argument: &str,
    handlers: &mut H,
) -> HandlerOutcome {
    match command.action {
        SlashCommandAction::Command { command_id } => HandlerOutcome::Sync(handlers.execute_command(command_id)),
        SlashCommandAction::Settings { section } => {
            handlers.open_settings(Some(section));
            HandlerOutcome::Sync(true)
        }
        SlashCommandAction::Chat(ChatSlashAction::CopyLatest) => handlers.copy_latest_response(),
        SlashCommandAction::Chat(ChatSlashAction::Rename) => {
            let title = argument.trim();
            handlers.request_rename((!title.is_empty()).then_some(title));
            HandlerOutcome::Sync(true)
        }
        SlashCommandAction::Environment { .. } => {
            handlers.open_review();
            HandlerOutcome::Sync(true)
        }
        SlashCommandAction::ComposerControl { .. } => {
            handlers.open_access();
            HandlerOutcome::Sync(true)
        }
        SlashCommandAction::Session { action, engine } => match action {
            SessionSlashAction::Fork => HandlerOutcome::Sync(handlers.open_fork().is_some()),
            SessionSlashAction::Clone => handlers.clone_chat().unwrap_or(HandlerOutcome::Sync(false)),
            SessionSlashAction::Export => handlers.export_chat().unwrap_or(HandlerOutcome::Sync(false)),
            SessionSlashAction::Compact => handlers.compact_chat(engine).unwrap_or(HandlerOutcome::Sync(false)),
            SessionSlashAction::Details => HandlerOutcome::Sync(handlers.open_session_details().is_some()),
            SessionSlashAction::Logout => HandlerOutcome::Sync(handlers.open_logout().is_some()),
            SessionSlashAction::Worktree => {
                let branch = argument.trim();
                handlers.open_worktree((!branch.is_empty()).then_some(branch)).unwrap_or(HandlerOutcome::Sync(false))
            }
        },
        SlashCommandAction::ComposerInstruction(instruction) => {
            handlers.submit_composer_instruction(instruction, argument.trim()).unwrap_or(HandlerOutcome::Sync(false))
        }
        SlashCommandAction::FollowThrough(action) => {
            handlers.follow_through(action, argument.trim()).unwrap_or(HandlerOutcome::Sync(false))
        }
        SlashCommandAction::Goal => handlers.goal(argument.trim()).unwrap_or(HandlerOutcome::Sync(false)),
        SlashCommandAction::DesignMode => {
            let on = argument.trim().to_lowercase() != "off";
            HandlerOutcome::Sync(handlers.set_design_mode(on).unwrap_or(false))
        }
    }
}

/// Attempts a slash command action, normalizing async errors into controlled completions before
/// the composer commits the draft.
pub fn attempt_slash_command_action<H: SlashCommandActionHandlers>(
    command: &SlashCommandDefinition,
    argument: &str,
    handlers: &mut H,
) -> SlashCommandActionAttempt {
    match execute_slash_command_action(command, argument, handlers) {
        HandlerOutcome::Sync(handled) => SlashCommandActionAttempt::Sync(ActionCompletion { handled, error: None }),
        HandlerOutcome::Async(fut) => SlashCommandActionAttempt::Async(Box::pin(async move {
            match fut.await {
                Ok(handled) => ActionCompletion { handled, error: None },
                Err(error) => ActionCompletion { handled: false, error: Some(error) },
            }
        })),
    }
}
