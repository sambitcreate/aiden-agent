//! port-of: renderer/lib/slash-command-actions.test.ts

use std::future::Future;
use std::task::{Context, Poll, Waker};

use aiden_slash::actions::{
    ActionCompletion, HandlerOutcome, SlashCommandActionAttempt, SlashCommandActionContext, SlashCommandActionHandlers,
    SlashCommandArgumentResult, SlashCommandAvailabilityResult, attempt_slash_command_action,
    execute_slash_command_action, slash_command_availability, validate_slash_command_argument,
};
use aiden_slash::catalog::{
    ComposerInstruction, FollowThroughAction, SLASH_COMMANDS, SlashCommandAction, SlashCommandArgument,
    SlashCommandDefinition,
};

fn block_on_ready<F: Future>(fut: F) -> F::Output {
    let waker = Waker::noop();
    let mut cx = Context::from_waker(waker);
    let mut pinned = std::pin::pin!(fut);
    match pinned.as_mut().poll(&mut cx) {
        Poll::Ready(out) => out,
        Poll::Pending => panic!("expected ready future"),
    }
}

fn command(name: &str) -> &'static SlashCommandDefinition {
    SLASH_COMMANDS.iter().find(|entry| entry.name == name).unwrap()
}

fn base_context() -> SlashCommandActionContext<'static> {
    SlashCommandActionContext {
        can_execute_command: Box::new(|_| true),
        has_chat: true,
        has_latest_assistant_response: true,
        has_workspace: true,
        has_completed_turn: true,
        has_authenticated_provider: true,
        has_managed_worktree_flow: true,
        idle: true,
        payload_after_token: false,
        ..SlashCommandActionContext::default()
    }
}

/// ts: slash availability combines the dispatcher with composer-specific state
#[test]
fn slash_availability_combines_the_dispatcher_with_composer_specific_state() {
    assert_eq!(slash_command_availability(command("copy"), &base_context()), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.has_latest_assistant_response = false;
    assert!(
        slash_command_availability(command("copy"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("no assistant response")
    );

    let mut ctx = base_context();
    ctx.payload_after_token = true;
    assert!(
        slash_command_availability(command("new"), &ctx).reason.unwrap().to_lowercase().contains("clear the draft")
    );
    assert!(
        slash_command_availability(command("settings"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("before navigating")
    );

    for name in ["new", "settings", "providers"] {
        let mut ctx = base_context();
        ctx.navigation_blocked_reason = Some("Navigation is blocked.".to_owned());
        assert!(
            slash_command_availability(command(name), &ctx)
                .reason
                .unwrap()
                .to_lowercase()
                .contains("navigation is blocked")
        );
    }
    let mut ctx = base_context();
    ctx.navigation_blocked_reason = Some("Navigation is blocked.".to_owned());
    assert_eq!(slash_command_availability(command("resume"), &ctx), SlashCommandAvailabilityResult::ok());

    let mut ctx = base_context();
    ctx.composer_control_blocked_reason = Some("Access is busy.".to_owned());
    assert!(
        slash_command_availability(command("access"), &ctx).reason.unwrap().to_lowercase().contains("access is busy")
    );

    let mut ctx = base_context();
    ctx.environment_blocked_reason = Some("Git is busy.".to_owned());
    assert!(
        slash_command_availability(command("environment"), &ctx).reason.unwrap().to_lowercase().contains("git is busy")
    );
    assert!(
        slash_command_availability(command("quick-view"), &ctx).reason.unwrap().to_lowercase().contains("git is busy")
    );

    let mut ctx = base_context();
    ctx.can_execute_command = Box::new(|_| false);
    assert!(
        slash_command_availability(command("terminal"), &ctx).reason.unwrap().to_lowercase().contains("unavailable")
    );

    let mut ctx = base_context();
    ctx.has_completed_turn = false;
    assert!(
        slash_command_availability(command("fork"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("complete an assistant turn")
    );

    let mut ctx = base_context();
    ctx.idle = false;
    assert!(
        slash_command_availability(command("clone"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("response or approval")
    );

    let mut ctx = base_context();
    ctx.idle = false;
    ctx.idle_blocked_reason = Some("Finish loading attachments.".to_owned());
    assert!(
        slash_command_availability(command("export"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("loading attachments")
    );

    let mut ctx = base_context();
    ctx.chat_clone_blocked_reason = Some("Too many messages to clone.".to_owned());
    assert!(
        slash_command_availability(command("clone"), &ctx).reason.unwrap().to_lowercase().contains("too many messages")
    );

    let mut ctx = base_context();
    ctx.has_authenticated_provider = false;
    assert!(
        slash_command_availability(command("logout"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("no authenticated provider")
    );

    let mut ctx = base_context();
    ctx.has_managed_worktree_flow = false;
    assert!(
        slash_command_availability(command("worktree"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("not an available git worktree source")
    );

    let mut ctx = base_context();
    ctx.has_attachments_or_selected_skill = true;
    assert!(
        slash_command_availability(command("worktree"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("remove draft attachments")
    );

    assert_eq!(slash_command_availability(command("visualize"), &base_context()), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.inline_visuals_off = true;
    assert_eq!(
        slash_command_availability(command("visualize"), &ctx).reason.as_deref(),
        Some("Inline visuals are off. Turn them on in Settings → Preferences → Appearance.")
    );

    let mut ctx = base_context();
    ctx.has_completed_turn = false;
    assert!(
        slash_command_availability(command("btw"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("complete an assistant turn")
    );

    let mut ctx = base_context();
    ctx.has_attachments_or_selected_skill = true;
    assert!(
        slash_command_availability(command("btw"), &ctx).reason.unwrap().to_lowercase().contains("remove attachments")
    );

    let mut ctx = base_context();
    ctx.side_question_blocked_reason = Some("Side questions are not available in Bot chats.".to_owned());
    assert!(
        slash_command_availability(command("btw"), &ctx)
            .reason
            .unwrap()
            .to_lowercase()
            .contains("not available in bot chats")
    );
    assert_eq!(slash_command_availability(command("clone"), &ctx), SlashCommandAvailabilityResult::ok());

    let mut ctx = base_context();
    ctx.payload_after_token = true;
    assert!(
        slash_command_availability(command("clone"), &ctx).reason.unwrap().to_lowercase().contains("clear the draft")
    );
}

#[derive(Default)]
struct RecordingHandlers {
    calls: Vec<String>,
}

impl SlashCommandActionHandlers for RecordingHandlers {
    fn execute_command(&mut self, command_id: &str) -> bool {
        self.calls.push(format!("command:{command_id}"));
        true
    }
    fn open_settings(&mut self, section: Option<&str>) {
        self.calls.push(format!("settings:{}", section.unwrap_or("root")));
    }
    fn request_rename(&mut self, initial_title: Option<&str>) {
        self.calls.push(format!("rename:{}", initial_title.unwrap_or("dialog")));
    }
    fn copy_latest_response(&mut self) -> HandlerOutcome {
        self.calls.push("copy".to_owned());
        HandlerOutcome::Sync(true)
    }
    fn open_review(&mut self) {
        self.calls.push("review".to_owned());
    }
    fn open_access(&mut self) {
        self.calls.push("access".to_owned());
    }
    fn open_fork(&mut self) -> Option<()> {
        self.calls.push("fork".to_owned());
        Some(())
    }
    fn clone_chat(&mut self) -> Option<HandlerOutcome> {
        self.calls.push("clone".to_owned());
        Some(HandlerOutcome::Sync(true))
    }
    fn export_chat(&mut self) -> Option<HandlerOutcome> {
        self.calls.push("export".to_owned());
        Some(HandlerOutcome::Sync(true))
    }
    fn compact_chat(&mut self, _engine: Option<&str>) -> Option<HandlerOutcome> {
        self.calls.push("compact".to_owned());
        Some(HandlerOutcome::Sync(true))
    }
    fn open_session_details(&mut self) -> Option<()> {
        self.calls.push("session".to_owned());
        Some(())
    }
    fn open_logout(&mut self) -> Option<()> {
        self.calls.push("logout".to_owned());
        Some(())
    }
    fn open_worktree(&mut self, branch_name: Option<&str>) -> Option<HandlerOutcome> {
        self.calls.push(format!("worktree:{}", branch_name.unwrap_or("picker")));
        Some(HandlerOutcome::Sync(true))
    }
}

/// ts: slash action adapters route canonical actions without interpreting draft text
#[test]
fn slash_action_adapters_route_canonical_actions_without_interpreting_draft_text() {
    let mut handlers = RecordingHandlers::default();
    execute_slash_command_action(command("model"), " ignored", &mut handlers);
    execute_slash_command_action(command("hotkeys"), "", &mut handlers);
    execute_slash_command_action(command("name"), "  A better title  ", &mut handlers);
    execute_slash_command_action(command("copy"), "", &mut handlers);
    execute_slash_command_action(command("review"), "", &mut handlers);
    execute_slash_command_action(command("access"), "", &mut handlers);
    execute_slash_command_action(command("theme"), "", &mut handlers);
    execute_slash_command_action(command("fork"), "", &mut handlers);
    execute_slash_command_action(command("clone"), "", &mut handlers);
    execute_slash_command_action(command("export"), "", &mut handlers);
    execute_slash_command_action(command("compact"), "", &mut handlers);
    execute_slash_command_action(command("session"), "", &mut handlers);
    execute_slash_command_action(command("logout"), "", &mut handlers);
    execute_slash_command_action(command("worktree"), " feature/phase-four ", &mut handlers);

    assert_eq!(
        handlers.calls,
        vec![
            "command:model.change",
            "settings:shortcut",
            "rename:A better title",
            "copy",
            "review",
            "access",
            "command:settings.search",
            "fork",
            "clone",
            "export",
            "compact",
            "session",
            "logout",
            "worktree:feature/phase-four",
        ]
    );
}

/// ts: argument actions validate bounded single-line titles before dispatch
#[test]
fn argument_actions_validate_bounded_single_line_titles_before_dispatch() {
    assert_eq!(
        validate_slash_command_argument(command("name"), "  Better title  "),
        SlashCommandArgumentResult { valid: true, value: Some("Better title".to_owned()), reason: None }
    );
    assert_eq!(
        validate_slash_command_argument(command("name"), "   "),
        SlashCommandArgumentResult { valid: true, value: None, reason: None }
    );
    assert!(
        validate_slash_command_argument(command("name"), "bad\ntitle")
            .reason
            .unwrap()
            .to_lowercase()
            .contains("one line")
    );
    assert!(!validate_slash_command_argument(command("name"), &"x".repeat(121)).valid);
    assert_eq!(
        validate_slash_command_argument(command("worktree"), " feature/session-commands "),
        SlashCommandArgumentResult { valid: true, value: Some("feature/session-commands".to_owned()), reason: None }
    );
    for invalid in ["bad branch", "../escape", "refs//double", "branch.lock", "topic@{1}"] {
        assert!(!validate_slash_command_argument(command("worktree"), invalid).valid);
    }
}

struct AsyncCopyHandlers {
    fail: Option<String>,
}

impl SlashCommandActionHandlers for AsyncCopyHandlers {
    fn execute_command(&mut self, _: &str) -> bool {
        true
    }
    fn open_settings(&mut self, _: Option<&str>) {}
    fn request_rename(&mut self, _: Option<&str>) {}
    fn copy_latest_response(&mut self) -> HandlerOutcome {
        let fail = self.fail.clone();
        HandlerOutcome::Async(Box::pin(async move {
            match fail {
                Some(err) => Err(err),
                None => Ok(true),
            }
        }))
    }
    fn open_review(&mut self) {}
    fn open_access(&mut self) {}
}

/// ts: action attempts distinguish immediate UI dispatch from delayed clipboard work
#[test]
fn action_attempts_distinguish_immediate_ui_dispatch_from_delayed_clipboard_work() {
    let mut handlers = AsyncCopyHandlers { fail: None };
    assert!(matches!(
        attempt_slash_command_action(command("model"), "", &mut handlers),
        SlashCommandActionAttempt::Sync(ActionCompletion { handled: true, error: None })
    ));
    assert!(matches!(
        attempt_slash_command_action(command("name"), "", &mut handlers),
        SlashCommandActionAttempt::Sync(_)
    ));
    assert!(matches!(
        attempt_slash_command_action(command("access"), "", &mut handlers),
        SlashCommandActionAttempt::Sync(_)
    ));
    assert!(matches!(
        attempt_slash_command_action(command("resume"), "", &mut handlers),
        SlashCommandActionAttempt::Sync(_)
    ));

    let clipboard = attempt_slash_command_action(command("copy"), "", &mut handlers);
    match clipboard {
        SlashCommandActionAttempt::Async(fut) => {
            assert_eq!(block_on_ready(fut), ActionCompletion { handled: true, error: None });
        }
        SlashCommandActionAttempt::Sync(_) => panic!("expected async clipboard completion"),
    }
}

struct VisualizeHandlers {
    accept: bool,
    submitted: Vec<(ComposerInstruction, String)>,
    async_mode: bool,
}

impl SlashCommandActionHandlers for VisualizeHandlers {
    fn execute_command(&mut self, _: &str) -> bool {
        true
    }
    fn open_settings(&mut self, _: Option<&str>) {}
    fn request_rename(&mut self, _: Option<&str>) {}
    fn copy_latest_response(&mut self) -> HandlerOutcome {
        HandlerOutcome::Sync(true)
    }
    fn open_review(&mut self) {}
    fn open_access(&mut self) {}
    fn submit_composer_instruction(
        &mut self,
        instruction: ComposerInstruction,
        prompt: &str,
    ) -> Option<HandlerOutcome> {
        self.submitted.push((instruction, prompt.to_owned()));
        let accept = self.accept;
        let matches_expected = instruction == ComposerInstruction::Visualize && prompt == "chart sales";
        if self.async_mode {
            Some(HandlerOutcome::Async(Box::pin(async move { Ok(accept && matches_expected) })))
        } else {
            Some(HandlerOutcome::Sync(accept))
        }
    }
}

/// ts: visualize only commits the slash draft after the composer accepts the send
#[test]
fn visualize_only_commits_the_slash_draft_after_the_composer_accepts_the_send() {
    let mut rejecting = VisualizeHandlers { accept: false, submitted: Vec::new(), async_mode: true };
    match attempt_slash_command_action(command("visualize"), "", &mut rejecting) {
        SlashCommandActionAttempt::Async(fut) => {
            assert_eq!(block_on_ready(fut), ActionCompletion { handled: false, error: None });
        }
        SlashCommandActionAttempt::Sync(_) => panic!("expected async"),
    }

    let mut accepting = VisualizeHandlers { accept: true, submitted: Vec::new(), async_mode: true };
    match execute_slash_command_action(command("visualize"), "  chart sales  ", &mut accepting) {
        HandlerOutcome::Async(fut) => {
            assert_eq!(block_on_ready(fut), Ok(true));
        }
        HandlerOutcome::Sync(_) => panic!("expected async"),
    }
}

/// ts: failed async actions return a controlled failure before the composer commits
#[test]
fn failed_async_actions_return_a_controlled_failure_before_the_composer_commits() {
    let mut handlers = AsyncCopyHandlers { fail: Some("Clipboard access was denied.".to_owned()) };
    match attempt_slash_command_action(command("copy"), "", &mut handlers) {
        SlashCommandActionAttempt::Async(fut) => {
            assert_eq!(
                block_on_ready(fut),
                ActionCompletion { handled: false, error: Some("Clipboard access was denied.".to_owned()) }
            );
        }
        SlashCommandActionAttempt::Sync(_) => panic!("expected async"),
    }
}

/// ts: visualize works in any idle chat and submits a composer instruction
#[test]
fn visualize_works_in_any_idle_chat_and_submits_a_composer_instruction() {
    let visualize = command("visualize");
    assert_eq!(visualize.argument, SlashCommandArgument::OptionalPrompt);
    assert_eq!(visualize.action, SlashCommandAction::ComposerInstruction(ComposerInstruction::Visualize));
    assert_eq!(slash_command_availability(visualize, &base_context()), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.has_workspace = false;
    assert_eq!(slash_command_availability(visualize, &ctx), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.has_chat = false;
    assert!(slash_command_availability(visualize, &ctx).reason.unwrap().to_lowercase().contains("open a chat"));
    let mut ctx = base_context();
    ctx.idle = false;
    assert!(slash_command_availability(visualize, &ctx).reason.unwrap().to_lowercase().contains("current response"));
    assert_eq!(
        validate_slash_command_argument(visualize, "draw a DAG"),
        SlashCommandArgumentResult { valid: true, value: Some("draw a DAG".to_owned()), reason: None }
    );
    assert!(!validate_slash_command_argument(visualize, "bad\nprompt").valid);

    let mut handlers = VisualizeHandlers { accept: true, submitted: Vec::new(), async_mode: false };
    assert!(matches!(
        execute_slash_command_action(visualize, "  chart sales  ", &mut handlers),
        HandlerOutcome::Sync(true)
    ));
    assert_eq!(handlers.submitted, vec![(ComposerInstruction::Visualize, "chart sales".to_owned())]);
}

struct FollowThroughHandlers {
    enabled: bool,
    asked: Vec<(FollowThroughAction, String)>,
}

impl SlashCommandActionHandlers for FollowThroughHandlers {
    fn execute_command(&mut self, _: &str) -> bool {
        true
    }
    fn open_settings(&mut self, _: Option<&str>) {}
    fn request_rename(&mut self, _: Option<&str>) {}
    fn copy_latest_response(&mut self) -> HandlerOutcome {
        HandlerOutcome::Sync(true)
    }
    fn open_review(&mut self) {}
    fn open_access(&mut self) {}
    fn follow_through(&mut self, action: FollowThroughAction, argument: &str) -> Option<HandlerOutcome> {
        if !self.enabled {
            return None;
        }
        self.asked.push((action, argument.to_owned()));
        Some(HandlerOutcome::Sync(true))
    }
}

/// ts: /until and /follow need a chat with folder access, and /until can be set while an answer runs
#[test]
fn until_and_follow_need_a_chat_with_folder_access_and_until_can_be_set_while_an_answer_runs() {
    let until = command("until");
    let follow = command("follow");
    for entry in [until, follow] {
        assert_eq!(slash_command_availability(entry, &base_context()), SlashCommandAvailabilityResult::ok());
        let mut ctx = base_context();
        ctx.idle = false;
        assert_eq!(slash_command_availability(entry, &ctx), SlashCommandAvailabilityResult::ok());
        let mut ctx = base_context();
        ctx.has_workspace = false;
        assert!(slash_command_availability(entry, &ctx).reason.unwrap().to_lowercase().contains("open a workspace"));
        let mut ctx = base_context();
        ctx.has_chat = false;
        assert!(
            slash_command_availability(entry, &ctx).reason.unwrap().to_lowercase().contains("send a message first")
        );
        let mut ctx = base_context();
        ctx.follow_through_blocked_reason = Some("Turn on folder access for this workspace first.".to_owned());
        assert_eq!(
            slash_command_availability(entry, &ctx).reason.as_deref(),
            Some("Turn on folder access for this workspace first.")
        );
    }

    let mut handlers = FollowThroughHandlers { enabled: true, asked: Vec::new() };
    assert!(matches!(
        execute_slash_command_action(until, "  npm test -- --run  ", &mut handlers),
        HandlerOutcome::Sync(true)
    ));
    assert!(matches!(execute_slash_command_action(follow, "", &mut handlers), HandlerOutcome::Sync(true)));
    assert_eq!(
        handlers.asked,
        vec![
            (FollowThroughAction::Until, "npm test -- --run".to_owned()),
            (FollowThroughAction::Follow, String::new()),
        ]
    );
    let mut disabled = FollowThroughHandlers { enabled: false, asked: Vec::new() };
    assert!(matches!(execute_slash_command_action(until, "npm test", &mut disabled), HandlerOutcome::Sync(false)));
}

struct GoalHandlers {
    enabled: bool,
    asked: Vec<String>,
}

impl SlashCommandActionHandlers for GoalHandlers {
    fn execute_command(&mut self, _: &str) -> bool {
        true
    }
    fn open_settings(&mut self, _: Option<&str>) {}
    fn request_rename(&mut self, _: Option<&str>) {}
    fn copy_latest_response(&mut self) -> HandlerOutcome {
        HandlerOutcome::Sync(true)
    }
    fn open_review(&mut self) {}
    fn open_access(&mut self) {}
    fn goal(&mut self, argument: &str) -> Option<HandlerOutcome> {
        if !self.enabled {
            return None;
        }
        self.asked.push(argument.to_owned());
        Some(HandlerOutcome::Sync(true))
    }
}

/// ts: /goal works in a new chat and while an answer runs, only on this computer, and passes what follows it
#[test]
fn goal_works_in_a_new_chat_and_while_an_answer_runs_only_on_this_computer_and_passes_what_follows_it() {
    let goal = command("goal");
    assert_eq!(slash_command_availability(goal, &base_context()), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.idle = false;
    assert_eq!(slash_command_availability(goal, &ctx), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.has_workspace = false;
    assert_eq!(slash_command_availability(goal, &ctx), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.has_chat = false;
    assert_eq!(slash_command_availability(goal, &ctx), SlashCommandAvailabilityResult::ok());
    let mut ctx = base_context();
    ctx.goal_blocked_reason = Some("Available in chats on this Mac.".to_owned());
    assert_eq!(slash_command_availability(goal, &ctx).reason.as_deref(), Some("Available in chats on this Mac."));
    assert!(!validate_slash_command_argument(goal, &"x".repeat(4_001)).valid);

    let mut handlers = GoalHandlers { enabled: true, asked: Vec::new() };
    assert!(matches!(
        execute_slash_command_action(goal, "  ship the release notes  ", &mut handlers),
        HandlerOutcome::Sync(true)
    ));
    assert!(matches!(execute_slash_command_action(goal, "", &mut handlers), HandlerOutcome::Sync(true)));
    assert_eq!(handlers.asked, vec!["ship the release notes", ""]);
    let mut disabled = GoalHandlers { enabled: false, asked: Vec::new() };
    assert!(matches!(execute_slash_command_action(goal, "pause", &mut disabled), HandlerOutcome::Sync(false)));
}

struct DesignHandlers {
    enabled: bool,
    changes: Vec<bool>,
}

impl SlashCommandActionHandlers for DesignHandlers {
    fn execute_command(&mut self, _: &str) -> bool {
        true
    }
    fn open_settings(&mut self, _: Option<&str>) {}
    fn request_rename(&mut self, _: Option<&str>) {}
    fn copy_latest_response(&mut self) -> HandlerOutcome {
        HandlerOutcome::Sync(true)
    }
    fn open_review(&mut self) {}
    fn open_access(&mut self) {}
    fn set_design_mode(&mut self, on: bool) -> Option<bool> {
        if !self.enabled {
            return None;
        }
        self.changes.push(on);
        Some(true)
    }
}

/// ts: /design turns design mode on, /design off turns it off, and needs a chat that can use it
#[test]
fn design_turns_design_mode_on_design_off_turns_it_off_and_needs_a_chat_that_can_use_it() {
    let design = command("design");
    let mut ctx = base_context();
    ctx.design_mode_available = true;
    assert_eq!(slash_command_availability(design, &ctx), SlashCommandAvailabilityResult::ok());
    ctx.has_workspace = false;
    ctx.idle = false;
    assert_eq!(slash_command_availability(design, &ctx), SlashCommandAvailabilityResult::ok());
    assert!(!slash_command_availability(design, &base_context()).available);

    assert_eq!(
        validate_slash_command_argument(design, ""),
        SlashCommandArgumentResult { valid: true, value: None, reason: None }
    );
    assert_eq!(
        validate_slash_command_argument(design, " OFF "),
        SlashCommandArgumentResult { valid: true, value: Some("off".to_owned()), reason: None }
    );
    let other = validate_slash_command_argument(design, "please");
    assert!(!other.valid);
    assert!(other.reason.unwrap().contains("/design off"));

    let mut handlers = DesignHandlers { enabled: true, changes: Vec::new() };
    assert!(matches!(execute_slash_command_action(design, "", &mut handlers), HandlerOutcome::Sync(true)));
    assert!(matches!(execute_slash_command_action(design, "off", &mut handlers), HandlerOutcome::Sync(true)));
    assert_eq!(handlers.changes, vec![true, false]);
    let mut disabled = DesignHandlers { enabled: false, changes: Vec::new() };
    assert!(matches!(execute_slash_command_action(design, "", &mut disabled), HandlerOutcome::Sync(false)));
}
