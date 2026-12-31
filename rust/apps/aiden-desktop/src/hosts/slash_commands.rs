//! What the composer's slash commands do in the app (`attemptSlashCommandAction`'s handlers in
//! `composer.tsx`), and what each of them can do right now (`slashActionContext`).

use aiden_feature_composer::{CommandEnd, ComposerHost};
use aiden_feature_models::ModelsHost;
use aiden_feature_voice::composer_dictation::ComposerDictationPhase;
use aiden_generation_core::compaction::CompactionEngine;
use aiden_kernel::KernelHost as _;
use aiden_keymap::CommandId;
use aiden_shell::host::TopBarToolTab;
use aiden_shell_core::route::Route;
use aiden_slash::actions::{
    HandlerOutcome, SlashCommandActionAttempt, SlashCommandActionContext, SlashCommandActionHandlers,
    SlashCommandAvailabilityResult, attempt_slash_command_action,
};
use aiden_slash::catalog::{FollowThroughAction, SlashCommandDefinition};
use aiden_ui::toast::ToastKind;
use rune::Tx;

use crate::app::App;
use crate::environment_ui::ReviewSubtab;

/// Runs `command`. The draft keeps it when the app could not.
pub(super) fn run(app: &mut App, command: &SlashCommandDefinition, argument: &str, tx: &mut Tx) -> CommandEnd {
    let newest = |app: &App| app.toasts.placements().iter().map(|toast| toast.id.0).max();
    let before = newest(app);
    match attempt_slash_command_action(command, argument, &mut Actions { app, tx }) {
        SlashCommandActionAttempt::Sync(done) if !done.handled => {
            if newest(app) > before {
                CommandEnd::Explained
            } else {
                CommandEnd::Unavailable
            }
        }
        // Work that takes time answers through the app's own events, so nothing waits here.
        SlashCommandActionAttempt::Sync(_) | SlashCommandActionAttempt::Async(_) => CommandEnd::Ran,
    }
}

/// The commands the composer finishes itself: `/btw <question>`, and `/goal` with nothing after it,
/// `pause`, `resume` or `clear`. A goal to set is a message, which the composer sends.
pub(super) fn run_in_composer(app: &mut App, name: &str, argument: &str) {
    match name {
        "btw" => crate::turns::btw::start_btw_from_slash(app, argument),
        "goal" => {
            let Some(command) = aiden_goals::parse_goal_command(format!("/goal {argument}").trim_end()) else {
                return;
            };
            // `goal_command` already says why it could not.
            drop(app.goal_command(&app.composer_chat_id(), command));
        }
        _ => {}
    }
}

/// `/compact`, with its engine when the person named one. A chat that is being compacted keeps its
/// hold (`claimCompactionCommand`).
fn compact(app: &mut App, engine: Option<CompactionEngine>) {
    let chat_id = app.composer_chat_id();
    if !app.turns.manual_compacting.contains_key(&chat_id)
        && let Err(error) = app.compact_chat(&chat_id, engine)
    {
        app.toast_error_now(&error, None);
    }
}

/// `/worktree [branch]` (`createWorktreeFromSlash`): a new chat opens New worktree. A started one
/// opens the branch menu ready to name an isolated worktree, or makes the one named.
fn open_worktree(app: &mut App, branch: &str) -> bool {
    let mut opened = true;
    if app.open_chat_id().is_none() {
        crate::worktree_send::select_new_worktree(app);
        if !branch.is_empty() {
            crate::worktree_send::update_worktree(app, None, None, Some(Some(branch)));
        }
        app.workspace_folder.branch_menu_open = true;
        app.workspace_folder.branch_menu_programmatic = true;
    } else if app.environment_ui.git_probe.unborn {
        // `openManagedWorktree` needs a commit to branch from.
        opened = false;
    } else if branch.is_empty() {
        let ui = &mut app.environment_ui;
        ui.branch_picker_open = true;
        ui.create_worktree_open = true;
        ui.create_branch_open = false;
        ui.branch_picker_programmatic = true;
        ui.branch_picker_from_composer = true;
        ui.new_branch_name = rune::TextEdit::new("");
    } else {
        // Git takes its time off the window: the toast comes with the worktree.
        opened = app.create_worktree_from_branch(branch, |app| {
            app.toast_now(ToastKind::Success, "Isolated worktree created", None);
        });
    }
    app.sync();
    opened
}

/// `/follow`: the chat hears about its branch's pull request.
fn follow_pull_request(app: &mut App) -> bool {
    let Some(chat_id) = app.open_chat_id().map(str::to_owned) else { return false };
    match crate::github_pr::follow_current_pull_request(app, &chat_id) {
        Ok(()) => {
            let words = "Following this pull request. The chat hears about failed checks, conflicts and reviews.";
            app.toast_now(ToastKind::Success, words, None);
            app.sync();
            true
        }
        Err(error) => {
            app.toast_error_now(&error, None);
            false
        }
    }
}

/// Why the open chat cannot be copied, compacted or forked (`slashSessionBlockedReason`).
pub(super) fn session_blocked_reason(app: &App) -> Option<&'static str> {
    let chat_id = app.open_chat_id()?;
    if crate::turns::recovery::is_append_reconciliation_required(app, chat_id) {
        return Some("Reload Aiden before copying this chat.");
    }
    let images = crate::turns::recovery::image_recovery_state(app, chat_id);
    if images.unavailable {
        Some(
            "Open Settings → Storage & About → About → Diagnostics and choose Reveal to locate the image staging file that needs repair.",
        )
    } else if images.pending {
        Some("Delete this chat to discard the unrecovered visual artifact before copying.")
    } else {
        None
    }
}

/// Whether a command is still working on the chat (`sessionCommandBusy`).
pub(crate) fn session_command_busy(app: &App) -> bool {
    app.chat_copy_export.export_active || crate::composer::session_dialogs::signing_out(app)
}

/// Whether the composer hears speech or waits for its text.
fn dictating(app: &App) -> bool {
    matches!(app.composer_dictation.phase, ComposerDictationPhase::Recording | ComposerDictationPhase::Transcribing)
}

/// Why a side question cannot be asked in this chat (`sideQuestionBlockedReason`).
fn side_question_blocked_reason(app: &App) -> Option<&'static str> {
    if app.open_chat_id().is_none() {
        return Some("Send the first message before asking a side question.");
    }
    aiden_providers::remote_models::is_acp_harness_provider(
        &aiden_feature_models::ModelsHost::model_selection(app).provider_id,
    )
    .then_some("Side questions are not available with agent-backed models.")
}

/// Why the approvals of this chat cannot be changed now (`composerControlBlockedReason`).
fn approvals_blocked_reason(app: &App, answering: bool) -> Option<String> {
    let said = |reason: &str| Some(reason.to_owned());
    if app.composer.approvals_saving {
        return said("Wait for approvals to finish updating.");
    }
    if let Some(reason) = &app.composer_snap.workspace_blocked_reason {
        return Some(reason.clone());
    }
    if app.environment_ui.git_busy {
        return said("Wait for the current Git operation to finish.");
    }
    if answering { said("Finish the current response first.") } else { None }
}

/// What this chat and composer can run now. `payload` is what the draft holds besides its command:
/// the ⌘K palette has no draft of its own.
fn context(app: &App, payload: bool) -> SlashCommandActionContext<'_> {
    let has_chat = app.open_chat_id().is_some();
    let messages = if has_chat { app.transcript.messages.as_slice() } else { &[] };
    let forks = aiden_transcript_core::chat_copy_view::fork_turn_eligibility(
        messages,
        aiden_transcript_core::chat_copy_view::ForkTurnOptions { edit_in_fork: true },
    );
    // A running `/compact` holds the queue, not the palette: a second one is taken and does
    // nothing, rather than being queued as a message (`chat-message-queue.spec.ts`).
    let answering = app.open_chat_busy() && !app.turns.manual_compacting.contains_key(&app.composer_chat_id());
    let attaching = app.composer.attach_op.is_busy();
    let idle = !answering && !app.composer.sending && !attaching && !dictating(app) && !session_command_busy(app);
    let owned = |reason: Option<&'static str>| reason.map(str::to_owned);
    SlashCommandActionContext {
        can_execute_command: Box::new(|id| CommandId::parse(id).is_some_and(|id| app.kernel.commands.can_run(id, app))),
        has_chat,
        has_completed_turn: !forks.turns.is_empty(),
        has_latest_assistant_response: messages
            .iter()
            .rev()
            .any(|m| m.role == aiden_protocol::ChatRole::Assistant && !m.content.trim().is_empty()),
        has_authenticated_provider: crate::composer::session_dialogs::can_sign_out(app),
        has_workspace: crate::workspaces::effective_composer_workspace_id(app).is_some(),
        inline_visuals_off: app.appearance.inline_visuals == aiden_theme::InlineVisuals::Off,
        idle,
        idle_blocked_reason: if attaching {
            Some("Wait for the selected attachments to finish loading.".to_owned())
        } else {
            dictating(app).then(|| "Finish voice input before changing this session.".to_owned())
        },
        // `/worktree`: a draft in a repository can make one; the composer's own branch state
        // says why not when it cannot (`slashCommandAvailability`'s worktree context).
        // React: `workspace?.folderPath && gitBranch && onCreateGitWorktree && !gitUnborn`, on
        // a started chat as on a draft (a started chat reads the chat workspace's Git probe).
        has_managed_worktree_flow: if has_chat {
            let probe = &app.environment_ui.git_probe;
            app.top_bar_workspace_entry()
                .is_some_and(|w| w.folder_path.as_deref().is_some_and(|p| !p.is_empty()) && !w.no_workspace)
                && probe.is_repo
                && probe.branch.is_some()
                && !probe.unborn
        } else {
            crate::workspaces::effective_composer_workspace_id(app).is_some()
        },
        payload_after_token: payload && aiden_feature_composer::payload_after_command(app),
        has_attachments_or_selected_skill: aiden_feature_composer::has_attachments_or_skill(app),
        navigation_blocked_reason: ModelsHost::settings_blocked_reason(app),
        session_action_blocked_reason: owned(session_blocked_reason(app)),
        side_question_blocked_reason: owned(side_question_blocked_reason(app)),
        composer_control_blocked_reason: approvals_blocked_reason(app, answering || app.composer.sending),
        environment_blocked_reason: app
            .environment_ui
            .git_busy
            .then(|| crate::commands::PANELS_BLOCKED_GIT_BUSY.to_owned()),
        chat_clone_blocked_reason: forks
            .clone_blocked
            .then(|| "This chat has too many messages to clone safely. Fork from an earlier turn instead.".to_owned()),
        worktree_blocked_reason: crate::worktree_send::worktree_blocked_reason(app),
        // React `composer.tsx:1378-1385`: `/until` and `/follow` require a workspace folder
        // with folder access on this computer; `/goal` works on any local chat (drafts too).
        follow_through_blocked_reason: match app.active_workspace() {
            Some(ws) if !ws.no_workspace && ws.folder_path.as_deref().is_some_and(|p| !p.is_empty()) => {
                (ws.permission.as_deref() == Some("none"))
                    .then(|| "Turn on folder access for this chat first.".to_owned())
            }
            _ => Some("This chat has no folder.".to_owned()),
        },
        goal_blocked_reason: None,
        design_mode_available: ComposerHost::design_mode_controls(app).is_some(),
    }
}

/// `slashActionContext` for the draft in the composer.
pub(super) fn composer_context(app: &App) -> SlashCommandActionContext<'_> {
    context(app, true)
}

/// `slashCommandAvailability(command, context)`, except that `/visualize` is only stopped by the
/// setting that turns visuals off. Its words are a message: they also start a chat, and wait their
/// turn in a busy one, where Electron refuses them.
pub(super) fn availability(
    command: &SlashCommandDefinition,
    context: &SlashCommandActionContext<'_>,
) -> SlashCommandAvailabilityResult {
    if command.name != "visualize" {
        aiden_slash::actions::slash_command_availability(command, context)
    } else if context.inline_visuals_off {
        SlashCommandAvailabilityResult::unavailable(aiden_slash::actions::INLINE_VISUALS_OFF)
    } else {
        SlashCommandAvailabilityResult::ok()
    }
}

/// Whether the command palette, the menus and the shortcuts can run `name` now. The words in the
/// message box are not theirs, so they do not count.
pub(crate) fn available_without_draft(app: &App, name: &str) -> bool {
    slash_command(name).is_some_and(|command| availability(command, &context(app, false)).available)
}

/// Runs `name` for them, and leaves the message box as it is.
pub(crate) fn run_without_draft(app: &mut App, name: &str, tx: &mut Tx) {
    if let Some(command) = slash_command(name) {
        run(app, command, "", tx);
    }
}

fn slash_command(name: &str) -> Option<&'static SlashCommandDefinition> {
    aiden_slash::catalog::SLASH_COMMANDS.iter().find(|command| command.name == name)
}

/// One command's handlers, with this event's `Tx`.
struct Actions<'a> {
    app: &'a mut App,
    tx: &'a mut Tx,
}

impl SlashCommandActionHandlers for Actions<'_> {
    fn execute_command(&mut self, command_id: &str) -> bool {
        CommandId::parse(command_id).is_some_and(|id| self.app.dispatch_command(id, self.tx))
    }

    fn open_settings(&mut self, section: Option<&str>) {
        self.app.go_to(Route::Settings { section: section.map(str::to_owned) });
    }

    /// `requestRename(title)`: the dialog opens with the words typed after the command, or with
    /// the chat's own title.
    fn request_rename(&mut self, title: Option<&str>) {
        let Some(chat_id) = self.app.open_chat_id().map(str::to_owned) else { return };
        let title = title.map_or_else(|| self.app.top.title.clone(), str::to_owned);
        aiden_shell::dialogs::open_rename(self.app, &chat_id, &title, true, None, self.tx);
    }

    fn copy_latest_response(&mut self) -> HandlerOutcome {
        self.execute_command(CommandId::ChatCopyLatest.as_str()).into()
    }

    fn open_review(&mut self) {
        self.app.show_environment_tools(TopBarToolTab::Review, Some(ReviewSubtab::Changes), None, self.tx);
    }

    /// `openAccessMenu`: without a chip in the composer, approvals change in Workspace settings.
    fn open_access(&mut self) {
        if aiden_feature_composer::open_approvals_menu(self.app, self.tx) {
            return;
        }
        if let Some(workspace) = crate::workspaces::effective_composer_workspace_id(self.app) {
            self.app.open_workspace_settings_for(&workspace, None);
        }
    }

    fn open_fork(&mut self) -> Option<()> {
        crate::chat_copy_export::open_fork_picker(self.app, self.tx);
        Some(())
    }

    fn clone_chat(&mut self) -> Option<HandlerOutcome> {
        Some(self.execute_command(CommandId::ChatDuplicate.as_str()).into())
    }

    fn export_chat(&mut self) -> Option<HandlerOutcome> {
        crate::chat_copy_export::export_open_chat(self.app, self.tx);
        Some(true.into())
    }

    fn compact_chat(&mut self, engine: Option<&str>) -> Option<HandlerOutcome> {
        compact(
            self.app,
            match engine {
                Some("llm") => Some(CompactionEngine::Llm),
                Some("vcc") => Some(CompactionEngine::Vcc),
                _ => None,
            },
        );
        Some(true.into())
    }

    fn open_session_details(&mut self) -> Option<()> {
        crate::composer::session_dialogs::open_session_details(self.app, self.tx).then_some(())
    }

    fn open_logout(&mut self) -> Option<()> {
        crate::composer::session_dialogs::open_sign_out(self.app, self.tx);
        Some(())
    }

    fn open_worktree(&mut self, branch: Option<&str>) -> Option<HandlerOutcome> {
        Some(open_worktree(self.app, branch.unwrap_or_default().trim()).into())
    }

    fn follow_through(&mut self, action: FollowThroughAction, _argument: &str) -> Option<HandlerOutcome> {
        match action {
            // The composer sets the check itself, and keeps the words when it cannot.
            FollowThroughAction::Until => None,
            FollowThroughAction::Follow => Some(follow_pull_request(self.app).into()),
        }
    }
}
