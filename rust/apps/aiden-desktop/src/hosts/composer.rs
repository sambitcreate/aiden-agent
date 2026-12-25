//! `ComposerHost`: sending, queueing, steering, stopping, workspaces and the composer's slots.

use std::path::{Path, PathBuf};

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_composer_core::history::{HistoryEntry, composer_history_from_messages};
use aiden_composer_core::queue::{QueueError, QueuedChatMessage, RunInputRejectionReason, steer_rejection_message};
use aiden_composer_core::submission::BusySendMode;
use aiden_feature_composer::{
    ComposerApprovalsPatch, ComposerHost, ComposerSlot, ComposerSnapshot, ComposerState, SendCommand, SendMode,
    SubmittedDraft, WorkspaceApprovals,
};
use aiden_json::Value;
use aiden_shell_core::route::Route;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, Tx};

use crate::app::App;
use crate::turns::queue;

/// `contextChips.tasks` (`ChatTaskChip`): the scheduled tasks that post into a started chat whose
/// workspace has a readable folder.
fn chat_task_chip(app: &App, p: &Pal, t: &Type) -> Option<El> {
    use aiden_feature_scheduled::chat_task_chips;
    let chat_id = app.open_chat_id()?;
    let workspace = app.top_bar_workspace_entry()?;
    let has_folder = workspace.folder_path.as_deref().is_some_and(|path| !path.is_empty()) && !workspace.no_workspace;
    if !has_folder || app.workspace_permission_for(&workspace.id) == "none" {
        return None;
    }
    chat_task_chips::chat_task_chip(
        &chat_task_chips::tasks_posting_in_chat(&app.scheduled.view_state.tasks, chat_id),
        app.now(),
        &aiden_schedule::system_timezone(),
        |app: &mut App, task, _| {
            crate::hosts::scheduled::open_scheduled_view(app);
            if task.is_some() {
                aiden_feature_scheduled::ScheduledViewHost::scheduled_select_task(app, task);
            }
        },
        p,
        t,
    )
}

impl ComposerHost for App {
    fn appearance(&self) -> Option<&aiden_theme::AppliedAppearance> {
        Some(&self.applied)
    }
    fn attachment_thumbnail(&self, attachment: &aiden_protocol::Attachment) -> Option<rune::Image> {
        queue::attachment_thumbnail(self, attachment)
    }
    fn open_folder_shortcut(&self) -> Option<String> {
        let binding = self.bindings().get(aiden_keymap::CommandId::WorkspaceOpenFolder)?;
        let platform = aiden_keymap::accelerator::KeyboardPlatform::from_host(self.env.platform);
        Some(aiden_keymap::accelerator::pretty_accelerator_for_platform(Some(binding), platform))
    }
    fn composer(&self) -> &ComposerState {
        &self.composer
    }
    fn composer_mut(&mut self) -> &mut ComposerState {
        &mut self.composer
    }
    fn snapshot(&self) -> &ComposerSnapshot {
        &self.composer_snap
    }
    fn surfaces(&self) -> aiden_feature_composer::ComposerSurfaces {
        // NOTE R-peers: a remote route hides this computer's surfaces (`composerSurfacesFor`).
        crate::peers::composer_surfaces(self).unwrap_or(aiden_feature_composer::ComposerSurfaces {
            attachments: true,
            slash_commands: self.slash_commands_enabled(),
            local_context: true,
        })
    }
    fn send(&mut self, mut draft: SubmittedDraft, mode: SendMode) -> Result<(), String> {
        // NOTE R-peers: on `/host/<id>/…` the composer's Send goes to that computer.
        // NOTE O-peers3: a remote chat sends, queues and steers on its host (`remoteComposerActions`).
        if let Some(result) = crate::remote_chat::send(self, &draft, mode) {
            return result;
        }
        if let Some(result) = crate::peers::send_from_composer(self, &draft.text, &draft.attachments) {
            return result;
        }
        match mode {
            SendMode::Send => {
                // NOTE R-worktrees: a New worktree draft's first send creates its worktree first.
                if crate::worktree_send::begin(self, &draft)? {
                    return Ok(());
                }
                let prepared = crate::workspaces::prepare_no_workspace_send(self)?;
                let chat_id = self.composer_chat_id();
                let sent = attach_design_element_chips(self, &chat_id, &mut draft).and_then(|had_chips| {
                    let SubmittedDraft { text, attachments, skill, grabbed_elements } = draft;
                    self.send_message_with_grabbed(&text, attachments, skill, &grabbed_elements).map(|()| had_chips)
                });
                let had_design_chips = match sent {
                    Ok(had_chips) => had_chips,
                    Err(err) => {
                        crate::workspaces::rollback_no_workspace_send(self, &chat_id, prepared);
                        return Err(err);
                    }
                };
                if had_design_chips {
                    self.design_pane.element_chips.clear(&chat_id);
                }
                // A new turn with an empty queue resumes it, as `startGeneration` does.
                let chat_id = self.composer_chat_id();
                queue::resume_empty(self, &chat_id);
                Ok(())
            }
            SendMode::Queue => {
                let chat_id = self.composer_chat_id();
                if !self.open_chat_busy() && !self.turns.manual_compacting.contains_key(&chat_id) {
                    let prepared = crate::workspaces::prepare_no_workspace_send(self)?;
                    let sent = attach_design_element_chips(self, &chat_id, &mut draft).and_then(|had_chips| {
                        let SubmittedDraft { text, attachments, skill, grabbed_elements } = draft;
                        self.send_message_with_grabbed(&text, attachments, skill, &grabbed_elements).map(|()| had_chips)
                    });
                    let had_design_chips = match sent {
                        Ok(had_chips) => had_chips,
                        Err(err) => {
                            crate::workspaces::rollback_no_workspace_send(self, &chat_id, prepared);
                            return Err(err);
                        }
                    };
                    if had_design_chips {
                        self.design_pane.element_chips.clear(&chat_id);
                    }
                    let chat_id = self.composer_chat_id();
                    queue::resume_empty(self, &chat_id);
                    return Ok(());
                }
                let had_design_chips = attach_design_element_chips(self, &chat_id, &mut draft)?;
                queue_draft(self, draft)?;
                if had_design_chips {
                    self.design_pane.element_chips.clear(&chat_id);
                }
                Ok(())
            }
            SendMode::Steer => {
                if !draft.attachments.is_empty() || !draft.grabbed_elements.is_empty() {
                    return Err(steer_rejection_message(Some(RunInputRejectionReason::Invalid)).to_owned());
                }
                match queue::begin_steer_draft(self, &self.composer_chat_id(), &draft.text) {
                    // `None`: the receipt settles the draft later (the run is still live).
                    None => Ok(()),
                    Some(result) => result,
                }
            }
        }
    }
    /// `options.visualize`: the turn, or the queued row, asks for a visual. `options.goal`: the goal
    /// is set once the message, its objective, is saved.
    fn send_with_command(
        &mut self,
        mut draft: SubmittedDraft,
        mode: SendMode,
        command: SendCommand,
    ) -> Result<(), String> {
        match command {
            SendCommand::Visualize => self.turns.next_visualize = true,
            SendCommand::Goal => match aiden_goals::parse_goal_command(&format!("/goal {}", draft.text)) {
                Some(aiden_goals::GoalCommand::Set { objective }) => {
                    draft.text.clone_from(&objective);
                    self.turns.next_goal = Some(objective);
                }
                Some(other) => return self.goal_command(&self.composer_chat_id(), other),
                None => return Ok(()),
            },
        }
        let sent = self.send(draft, mode);
        self.turns.next_visualize = false;
        self.turns.next_goal = None;
        sent
    }
    fn send_deferred(&mut self, draft: SubmittedDraft, mode: SendMode) -> Option<Result<(), String>> {
        if crate::peers::active_peer_route(self).is_some() {
            return Some(self.send(draft, mode));
        }
        match mode {
            SendMode::Steer => {
                if !draft.attachments.is_empty() || !draft.grabbed_elements.is_empty() {
                    return Some(Err(steer_rejection_message(Some(RunInputRejectionReason::Invalid)).to_owned()));
                }
                let chat_id = self.composer_chat_id();
                queue::begin_steer_draft(self, &chat_id, &draft.text)
            }
            SendMode::Send | SendMode::Queue => Some(self.send(draft, mode)),
        }
    }
    fn remove_queued(&mut self, id: &str) {
        queue::remove(self, id);
    }
    fn set_busy_mode(&mut self, mode: BusySendMode) {
        crate::turns::busy_send::choose(self, mode);
    }
    fn stop(&mut self) {
        if crate::remote_chat::stop(self) {
            self.sync();
            return;
        }
        // Stop ends this response only. Queued follow-ups stay visible, paused, so the person can
        // resume or delete them (`onStop` in `chat-pane.tsx`).
        let chat_id = self.composer_chat_id();
        queue::pause_for_stop(self, &chat_id);
        App::stop(self);
        self.sync();
    }
    fn pick_files(&mut self, tx: &mut Tx) {
        self.pick_composer_files(tx);
    }
    fn select_workspace(&mut self, id: &str) {
        crate::workspaces::set_active_draft_workspace(self, id);
        if !self.workspaces.iter().any(|w| w.id == id && w.no_workspace) {
            let patch = aiden_json::json!({ "lastWorkspaceId": id });
            if self.services.settings.set(&patch).is_ok() {
                self.reload_settings();
            }
        }
        self.sync();
    }
    fn create_scratch_workspace(&mut self) {
        match crate::workspaces::create_scratch(self) {
            Ok(id) => {
                self.reload_workspaces();
                ComposerHost::select_workspace(self, &id);
            }
            Err(e) => self.toast_error_now("The workspace could not be created.", Some(&e)),
        }
    }
    fn choose_no_workspace(&mut self) {
        crate::workspaces::choose_no_workspace(self);
    }
    fn open_folder(&mut self, path: PathBuf) {
        match crate::workspaces::add_folder(self, &path) {
            Ok(id) => {
                self.reload_workspaces();
                ComposerHost::select_workspace(self, &id);
            }
            Err(e) => self.toast_error_now("The folder could not be added.", Some(&e)),
        }
    }
    fn home_dir(&self) -> Option<PathBuf> {
        Some(self.paths.home.clone())
    }
    fn inspect_workspace_path(
        &mut self,
        query: &str,
        relative_to_workspace_id: Option<&str>,
    ) -> Option<aiden_feature_composer::WorkspacePathInspection> {
        Some(crate::workspace_intake::inspect_path(self, query, relative_to_workspace_id))
    }
    fn open_workspace_path(
        &mut self,
        query: &str,
        create: bool,
        relative_to_workspace_id: Option<&str>,
    ) -> Result<aiden_feature_composer::WorkspaceEntry, String> {
        crate::workspace_intake::open_workspace_path(self, query, create, relative_to_workspace_id)
    }
    fn supports_workspace_clone(&self) -> bool {
        true
    }
    fn preview_workspace_clone(&mut self, url: &str) -> Option<aiden_feature_composer::WorkspaceClonePreview> {
        Some(crate::workspace_intake::preview_clone(self, url))
    }
    fn start_workspace_clone(
        &mut self,
        request: aiden_feature_composer::WorkspaceCloneRequest,
    ) -> Option<aiden_feature_composer::WorkspaceCloneOutcome> {
        crate::workspace_intake::start_clone(self, request)
    }
    fn cancel_workspace_clone(&mut self, clone_id: &str) {
        self.workspace_clones.cancel(clone_id);
    }
    fn register_cloned_workspace(&mut self, _workspace: aiden_feature_composer::WorkspaceEntry) {
        self.reload_workspaces();
    }
    fn select_cloned_workspace(&mut self, id: &str) -> bool {
        ComposerHost::select_workspace(self, id);
        true
    }
    fn context_bar_summary(&self, p: &Pal, t: &Type) -> Option<El> {
        let mut items = Vec::new();
        if let Some(ws) = self.top_bar_workspace_entry() {
            let perm = self.workspace_permission_for(&ws.id);
            if perm == "none" {
                items.push(
                    aiden_ui::components::button::Button::<App>::new("composer-approvals-chat-only", "Chat only")
                        .variant(aiden_ui::components::button::Variant::Bar)
                        .size(aiden_ui::components::button::Size::Small)
                        .aria_label("Approvals: Chat only. Workspace access is off.")
                        .on_press(|_, _| {})
                        .build(p, t),
                );
            } else if let Some(branch_chip) = crate::workspace_folder::started_chat_branch_chip(self, p, t) {
                items.push(branch_chip);
                // NOTE R-github: `ChatPullRequestsChip` follows the branch chip (`composer.tsx`).
                if let Some(chip) = crate::github_pr::composer_chip(self, p, t) {
                    items.push(chip);
                }
            }
        }
        // NOTE G-subui: `StartedChatsChip` appears in the summary bar (`composer.tsx:3306`) whenever the open chat started child chats.
        if self.open_chat_id().is_some()
            && let Some(chip) = aiden_feature_composer::started_chats_chip(self, p, t)
        {
            items.push(chip);
        }
        // NOTE Gate-rest2: running work keeps a summary strip even in a folder without Git
        // (`composerContextChips` `followThrough`), after the started chats.
        if let Some(chips) = aiden_feature_composer::follow_through_chips(self, p, t) {
            items.push(chips);
        }
        if let Some(chip) = chat_task_chip(self, p, t) {
            items.push(chip);
        }
        if items.is_empty() {
            return None;
        }
        let mut r = rune::row().items_center().gap(4.0);
        for item in items {
            r = r.child(item);
        }
        Some(r)
    }
    fn answer_question(&mut self, response: AskUserQuestionResponse) {
        // NOTE O-peers2: a remote chat's question is answered on its host.
        if crate::peers::answer_question_from_composer(self, &response) {
            return;
        }
        let open_chat = self.open_chat_id().map(str::to_owned);
        if let Some(chat_id) = open_chat.as_deref()
            && !self.turns.pending_questions.contains_key(chat_id)
            && let Some(wait_id) = self.turns.recovered_question_waits.get(chat_id).cloned()
            && wait_id == response.prompt_id
        {
            if response.cancelled {
                crate::turns::interrupted::dismiss_recovered_question(self, chat_id, &wait_id);
            } else if let Some(prompt) = self.composer_snap.question.clone() {
                crate::turns::interrupted::submit_recovered_question_answer(
                    self, chat_id, &wait_id, &prompt, &response,
                );
            }
            return;
        }
        if !crate::turns::late_answers::answer(self, &response) {
            // A phone turn's question shown in the window (`respondQuestionFromHost`).
            let chat_id = self
                .turns
                .pending_questions
                .iter()
                .find(|(_, prompt)| prompt.prompt_id == response.prompt_id)
                .map(|(chat_id, _)| chat_id.clone());
            if let Some(chat_id) = chat_id {
                self.services.extensions.respond_remote_question_from_host(&chat_id, &response);
            }
        }
        self.turns.pending_questions.retain(|_, p| p.prompt_id != response.prompt_id);
        self.composer.question.submitting = false;
        self.sync();
    }
    fn late_answer(&mut self, send: bool) {
        crate::turns::late_answers::settle_offer(self, send, |app, text| {
            queue_draft(
                app,
                SubmittedDraft { text, attachments: Vec::new(), skill: None, grabbed_elements: Vec::new() },
            )
        });
    }
    fn accept_expired_cache_offer(&mut self) {
        App::accept_expired_cache_offer(self);
    }
    fn dismiss_expired_cache_offer(&mut self) {
        let chat_id = self.composer_chat_id();
        self.settle_expired_cache(&chat_id);
    }
    fn cancel_compaction(&mut self) {
        let chat_id = self.composer_chat_id();
        self.cancel_manual_compaction(&chat_id);
    }
    fn run_slash_command(&mut self, name: &str, argument: &str) {
        match name {
            "new" => App::new_chat(self, None),
            "settings" => App::navigate(self, Route::Settings { section: None }),
            "compact" | "compact-LLM" | "compact-VCC" => {
                use aiden_generation_core::compaction::CompactionEngine;
                let engine = match name {
                    "compact-LLM" => Some(CompactionEngine::Llm),
                    "compact-VCC" => Some(CompactionEngine::Vcc),
                    _ => None,
                };
                let chat_id = self.composer_chat_id();
                if self.turns.manual_compacting.contains_key(&chat_id) {
                    // `claimCompactionCommand`: the running compaction keeps its hold.
                    return;
                }
                if let Err(error) = self.compact_chat(&chat_id, engine) {
                    self.toast_error_now(&error, None);
                }
            }
            "btw" => crate::turns::btw::start_btw_from_slash(self, argument),
            // `/worktree [branch]` (`createWorktreeFromSlash`): a draft opens New worktree; a
            // started chat opens the branch menu ready to name an isolated worktree.
            "worktree" => {
                let branch = argument.trim();
                if self.open_chat_id().is_some() {
                    if self.environment_ui.git_probe.unborn {
                        // `openManagedWorktree` needs a commit to branch from.
                    } else if branch.is_empty() {
                        // No name: the composer picker opens on its worktree form, empty.
                        self.environment_ui.branch_picker_open = true;
                        self.environment_ui.create_worktree_open = true;
                        self.environment_ui.create_branch_open = false;
                        self.environment_ui.branch_picker_programmatic = true;
                        self.environment_ui.branch_picker_from_composer = true;
                        self.environment_ui.new_branch_name = rune::TextEdit::new("");
                    } else if self.create_worktree_from_branch(branch) {
                        // A named branch is created at once (`createWorktreeFromSlash`).
                        self.toast_now(aiden_ui::toast::ToastKind::Success, "Isolated worktree created", None);
                    }
                } else {
                    crate::worktree_send::select_new_worktree(self);
                    if !branch.is_empty() {
                        crate::worktree_send::update_worktree(self, None, None, Some(Some(branch)));
                    }
                    self.workspace_folder.branch_menu_open = true;
                    self.workspace_folder.branch_menu_programmatic = true;
                }
                self.sync();
            }
            // `copyLatestResponse` (`/copy`, action `copy-latest`): needs this frame's clipboard.
            "copy" => {
                if let Some(id) = self.open_chat_id().map(str::to_owned) {
                    self.chat_copy_export.pending = Some(crate::chat_copy_export::PendingChatAction::CopyLatest(id));
                }
            }
            // `cloneChat` (`/clone`, `chat.duplicate`): the visible conversation into a new chat.
            "clone" => {
                if let Some(id) = self.open_chat_id().map(str::to_owned)
                    && let Err(err) = crate::turns::fork::fork_or_duplicate(self, &id, None)
                {
                    self.toast_error_now(&err, None);
                }
            }
            // `exportChat` (`/export`, `chat.export`): the save dialog needs this frame's `Tx`.
            "export" => match self.open_chat_id().map(str::to_owned) {
                Some(id) => {
                    self.chat_copy_export.pending = Some(crate::chat_copy_export::PendingChatAction::Export(id))
                }
                None => self.toast_error_now(crate::chat_copy_export::EXPORT_DRAFT_ERROR, None),
            },
            // `/fork` (`chat.fork`): open the completed-turn fork picker on the next frame's `Tx`.
            "fork" => {
                if let Some(id) = self.open_chat_id().map(str::to_owned) {
                    self.chat_copy_export.pending = Some(crate::chat_copy_export::PendingChatAction::ForkPicker(id));
                }
            }
            // `/goal [objective|pause|resume|clear]` (`composer.tsx` `goal:`): bare `/goal` shows
            // the current goal; `pause`/`resume`/`clear` act on it; an objective is sent as the
            // message its goal is set with.
            "goal" => {
                let arg = argument.trim();
                let raw = if arg.is_empty() { "/goal".to_owned() } else { format!("/goal {arg}") };
                let Some(cmd) = aiden_goals::parse_goal_command(&raw) else { return };
                let chat_id = self.composer_chat_id();
                match cmd {
                    aiden_goals::GoalCommand::Set { objective } => {
                        if self.open_chat_busy() || queue::queued_count(self, &chat_id) > 0 {
                            self.toast_now(
                                aiden_ui::toast::ToastKind::Info,
                                "Finish the current answer first, then set the goal.",
                                None,
                            );
                            return;
                        }
                        let prepared = match crate::workspaces::prepare_no_workspace_send(self) {
                            Ok(p) => p,
                            Err(err) => {
                                self.toast_error_now(&err, None);
                                return;
                            }
                        };
                        let attachments = std::mem::take(&mut self.composer.attachments);
                        let skill = self.composer.skill_selection.selected.take();
                        let chat_id = self.composer_chat_id();
                        self.turns.next_goal = Some(objective.clone());
                        if let Err(err) = self.send_message_with_skill(&objective, attachments, skill) {
                            crate::workspaces::rollback_no_workspace_send(self, &chat_id, prepared);
                            self.toast_error_now(&err, None);
                        }
                    }
                    other => {
                        // `goal_command` already surfaces `GoalCommand::Invalid` as an info toast.
                        drop(self.goal_command(&chat_id, other));
                    }
                }
            }
            // `/until <check>` (`composer.tsx` `followThrough: "until"`).
            "until" => {
                let check = argument.trim();
                if check.is_empty() {
                    self.toast_now(
                        aiden_ui::toast::ToastKind::Info,
                        "Add the check after /until, for example /until npm test.",
                        None,
                    );
                    return;
                }
                let chat_id = self.composer_chat_id();
                if let Err(err) = self.set_goal_check(&chat_id, check) {
                    self.toast_error_now(&err, None);
                }
            }
            // `/follow` (`composer.tsx` `followThrough: "follow"`): follow this chat's current PR.
            "follow" => {
                let Some(chat_id) = self.open_chat_id().map(str::to_owned) else { return };
                match crate::github_pr::follow_current_pull_request(self, &chat_id) {
                    Ok(()) => {
                        self.toast_now(
                            aiden_ui::toast::ToastKind::Success,
                            "Following this pull request. The chat hears about failed checks, conflicts and reviews.",
                            None,
                        );
                        self.sync();
                    }
                    Err(err) => {
                        self.toast_error_now(&err, None);
                    }
                }
            }
            // `/design [off]`: enter or leave Design Mode for the open chat.
            "design" => {
                if !self.design_mode_enabled() {
                    return;
                }
                let arg = argument.trim().to_ascii_lowercase();
                let enable = arg != "off";
                if let Some(chat_id) = self.open_chat_id().map(str::to_owned) {
                    let _ = self.set_chat_design_mode(
                        &chat_id,
                        enable,
                        aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Slash,
                    );
                }
            }
            _ => {}
        }
    }
    fn supports_argument_slash_commands(&self) -> bool {
        true
    }
    /// `slashCommandAvailability(command, paletteSlashContext)`: what this chat and composer can
    /// run right now (the palette's context never has a payload after the token).
    fn slash_command_availability(
        &self,
        command: &aiden_slash::catalog::SlashCommandDefinition,
    ) -> aiden_slash::actions::SlashCommandAvailabilityResult {
        let has_chat = self.open_chat_id().is_some();
        let messages = if has_chat { self.transcript.messages.as_slice() } else { &[] };
        let fork_eligibility = aiden_transcript_core::chat_copy_view::fork_turn_eligibility(
            messages,
            aiden_transcript_core::chat_copy_view::ForkTurnOptions { edit_in_fork: true },
        );
        let context = aiden_slash::actions::SlashCommandActionContext {
            can_execute_command: Box::new(|id| {
                aiden_keymap::CommandId::parse(id).is_some_and(|id| self.kernel.commands.can_run(id, self))
            }),
            has_chat,
            has_completed_turn: !fork_eligibility.turns.is_empty(),
            has_latest_assistant_response: messages
                .iter()
                .rev()
                .any(|m| m.role == aiden_protocol::ChatRole::Assistant && !m.content.trim().is_empty()),
            has_authenticated_provider: self.providers.list.iter().any(|p| p.needs_key && p.has_key),
            has_workspace: crate::workspaces::effective_composer_workspace_id(self).is_some(),
            // A running `/compact` holds the queue, not the palette: a second one is taken and
            // does nothing, rather than being queued as a message (`chat-message-queue.spec.ts`).
            idle: !self.open_chat_busy() || self.turns.manual_compacting.contains_key(&self.composer_chat_id()),
            // `/worktree`: a draft in a repository can make one; the composer's own branch state
            // says why not when it cannot (`slashCommandAvailability`'s worktree context).
            // React: `workspace?.folderPath && gitBranch && onCreateGitWorktree && !gitUnborn`, on
            // a started chat as on a draft (a started chat reads the chat workspace's Git probe).
            has_managed_worktree_flow: if self.open_chat_id().is_some() {
                let probe = &self.environment_ui.git_probe;
                self.top_bar_workspace_entry()
                    .is_some_and(|w| w.folder_path.as_deref().is_some_and(|p| !p.is_empty()) && !w.no_workspace)
                    && probe.is_repo
                    && probe.branch.is_some()
                    && !probe.unborn
            } else {
                crate::workspaces::effective_composer_workspace_id(self).is_some()
            },
            has_attachments_or_selected_skill: !self.composer.attachments.is_empty()
                || self.composer.skill_selection.selected.is_some(),
            worktree_blocked_reason: crate::worktree_send::worktree_blocked_reason(self),
            // React `composer.tsx:1378-1385`: `/until` and `/follow` require a workspace folder
            // with folder access on this computer; `/goal` works on any local chat (drafts too).
            follow_through_blocked_reason: match self.active_workspace() {
                Some(ws) if !ws.no_workspace && ws.folder_path.as_deref().is_some_and(|p| !p.is_empty()) => {
                    (ws.permission.as_deref() == Some("none"))
                        .then(|| "Turn on folder access for this chat first.".to_owned())
                }
                _ => Some("This chat has no folder.".to_owned()),
            },
            goal_blocked_reason: None,
            design_mode_available: ComposerHost::design_mode_controls(self).is_some(),
            ..aiden_slash::actions::SlashCommandActionContext::default()
        };
        aiden_slash::actions::slash_command_availability(command, &context)
    }
    fn skill_workspace_id(&self) -> Option<String> {
        if let Some(chat_id) = self.open_chat_id()
            && let Ok(Some(meta)) = self.services.chats.get_meta(chat_id)
            && let Some(ws) = meta.get("workspaceId").and_then(Value::as_str).filter(|s| !s.is_empty())
        {
            return Some(ws.to_owned());
        }
        self.composer_snap.active_workspace_id.clone().or_else(|| self.workspaces.first().map(|w| w.id.clone()))
    }
    fn host_skills(&self) -> Option<aiden_feature_composer::HostSkillCatalog> {
        crate::remote_chat::skills::host_skills(self)
    }
    fn skill_catalog(&self) -> Vec<aiden_slash::catalog::SkillCatalogEntry> {
        let Some(ws_id) = ComposerHost::skill_workspace_id(self) else {
            return Vec::new();
        };
        crate::turns::skills::catalog_for_workspace(self, &ws_id)
    }
    fn open_settings_section(&mut self, section: &str) {
        let target = (!section.is_empty()).then(|| section.to_owned());
        App::navigate(self, Route::Settings { section: target });
    }
    /// "Allow $X more" raises this chat's limit only while it still is the one shown.
    fn allow_more_spending(&mut self) {
        let chat_id = self.composer_snap.chat_id.clone();
        let requests = aiden_limits::spending_requests::SpendingRequests(&self.services.limits.spending);
        let answer = match (&self.composer_snap.spending, requests.status("chat", &chat_id)) {
            (Some(shown), Ok(Some(mut view))) => {
                view.period.clone_from(&shown.period);
                view.limit_usd = shown.limit_usd;
                view.extra_usd = shown.extra_usd;
                requests.allow_more("chat", &chat_id, &view).map(|_| ())
            }
            (_, Err(error)) => Err(error),
            _ => Ok(()),
        };
        self.composer.spending_allowing = false;
        if answer.is_err() {
            self.toast_error_now("The limit could not be raised. Please try again.", None);
        }
        self.sync();
    }
    fn open_spending_settings(&mut self) {
        ComposerHost::open_settings_section(self, "limits");
    }
    fn live_chat_access(&self) -> bool {
        self.live.settings.chat_access
    }
    fn live_send_slot(&self, p: &Pal, t: &Type) -> Option<El> {
        crate::live::composer_slot_button(self, p, t)
    }
    fn composer_window_height(&self) -> Option<f32> {
        Some(self.viewport().1).filter(|height| *height > 0.0)
    }
    // NOTE R-voice: the composer mic records through the dictation runtime and inserts at the caret.
    fn voice_input(&self) -> Option<aiden_feature_composer::ComposerVoiceInput> {
        use aiden_feature_voice::composer_dictation::ComposerDictationPhase;
        Some(aiden_feature_composer::ComposerVoiceInput {
            recording: self.composer_dictation.phase == ComposerDictationPhase::Recording,
            transcribing: self.composer_dictation.phase == ComposerDictationPhase::Transcribing,
            loading_model: self.dictation.loading_model(),
            mic_busy: !aiden_feature_live::composer_live_button::composer_dictation_enabled(self.live.session_active()),
            previewing: self.composer_dictation.is_textbox_readonly()
                && !self.composer_dictation.live_preview.is_empty(),
        })
    }
    fn toggle_voice_input(&mut self, _tx: &mut rune::Tx) {
        crate::dictation::toggle_composer(self);
    }
    fn extra_banner_slots(&self, p: &Pal, t: &Type) -> Vec<aiden_ui::components::banner_stack::BannerSlot> {
        use aiden_ui::components::banner_stack::{BannerGroup, BannerSlot};
        let mut slots = Vec::new();
        if let Some(notice) = crate::workspace_folder::missing_folder_notice(self) {
            slots.push(BannerSlot::custom("missing-workspace-folder", BannerGroup::Environment, notice));
        }
        if let Some(pill) = crate::subagents_ui::subagent_composer_pill_slot(self) {
            slots.push(BannerSlot::custom("subagent-pill", BannerGroup::Status, pill).keep_during_exclusive_prompt());
        }
        if let Some(goal_footer) = crate::turns::goals::goal_footer_view(self) {
            slots.push(
                BannerSlot::custom("chat-goal-bar", BannerGroup::Status, goal_footer).keep_during_exclusive_prompt(),
            );
        }
        if let Some(chat_id) = self.open_chat_id()
            && let Some(btw_view) = self.turns.btw.view_for(chat_id)
        {
            let card = aiden_feature_composer::btw_card::<App>(btw_view, self.turns.btw.draft_for(chat_id), p, t);
            slots.push(BannerSlot::custom("btw-card", BannerGroup::Status, card).keep_during_exclusive_prompt());
        }
        if let Some(status) = crate::worktree_send::first_send_status(self) {
            slots.push(BannerSlot::custom("worktree-send-status", BannerGroup::Status, status));
        }
        if let Some(chat_id) = self.open_chat_id() {
            if let Some(req) = self.design_pane.mode_consent_store.waiting_for(Some(chat_id)) {
                use aiden_feature_design_mode::app_chrome::mode_consent::{
                    DesignModeConsentChoice, design_mode_consent_card_view,
                };
                let answering = self.design_pane.mode_consent_store.answering(&req.request_id);
                let on_answer: aiden_feature_design_mode::app_chrome::mode_consent::ModeConsentAnswerHandler<App> =
                    std::rc::Rc::new(|app: &mut App, req_id: &str, choice: DesignModeConsentChoice, _tx: &mut Tx| {
                        if !app.design_pane.mode_consent_store.begin_answer(
                            req_id,
                            choice,
                            &mut app.design_pane.mode_store,
                        ) {
                            return;
                        }
                        let enter = choice == DesignModeConsentChoice::Enter;
                        if enter && let Some(chat_id) = app.open_chat_id().map(str::to_owned) {
                            app.design_layout.note_entry(
                                &chat_id,
                                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Card,
                            );
                        }
                        let on_enter = app.make_design_mode_consent_enter_fn();
                        app.design_pane
                            .ipc()
                            .borrow()
                            .answer_mode_consent_async(req_id, enter, move |cid| on_enter(&cid));
                    });
                let card = design_mode_consent_card_view::<App>(req, answering, on_answer, p, t);
                slots.push(BannerSlot::custom("design-mode-consent", BannerGroup::Status, card));
            }
            if !self.design_pane.app_consent_store.waiting_for(Some(chat_id)).is_empty() {
                use aiden_feature_design_mode::app_chrome::app_consent::design_app_consent_cards_view;
                use aiden_feature_design_mode::app_chrome::types::DesignAppConsentAnswer;
                let on_answer: aiden_feature_design_mode::app_chrome::app_consent::AppConsentAnswerHandler<App> =
                    std::rc::Rc::new(|app: &mut App, req_id: &str, choice: DesignAppConsentAnswer, _tx: &mut Tx| {
                        if !app.design_pane.app_consent_store.begin_answer(req_id, choice) {
                            return;
                        }
                        let allow = choice == DesignAppConsentAnswer::Allow;
                        let accepted = app.design_pane.ipc().borrow().answer_app_consent(req_id, allow);
                        app.design_pane.app_consent_store.finish_answer(req_id, Ok(accepted));
                    });
                let cards =
                    design_app_consent_cards_view::<App>(&self.design_pane.app_consent_store, chat_id, on_answer, p, t);
                slots.push(BannerSlot::custom("design-app-consents", BannerGroup::Status, cards));
            }
        }
        // NOTE Gate-sub-f: chat-pane `chatSubagentEscalations` (helper questions above the box).
        if let Some(cards) = crate::subagents_ui::main_chat_escalation_cards(self) {
            slots.push(BannerSlot::custom("subagent-escalations", BannerGroup::Status, cards));
        }
        slots
    }
    fn slot(&self, slot: ComposerSlot, p: &Pal, t: &Type) -> Option<El> {
        // NOTE O-peers3: a remote chat picks its host's model and effort (`RemoteModelPicker`).
        if let Some(remote) = crate::remote_chat::composer_slot(self, slot, p, t) {
            return remote;
        }
        // NOTE O-peers8: a new chat on a paired Mac picks that Mac's model (`modelPicker`) and
        // shows no thinking control of this Mac's.
        if let Some(remote) = crate::peers::new_chat_composer_slot(self, slot) {
            return remote;
        }
        match slot {
            ComposerSlot::ModelTrigger => {
                let look = aiden_feature_models::Look { p: *p, t: *t, m: Motion::new(self.applied.reduce_motion) };
                Some(aiden_feature_models::popover::agent_model_popover(self, &look))
            }
            ComposerSlot::ThinkingControl => {
                // chat-pane.tsx `thinkingControl`: on a slider stop with its own effort the stop
                // is the control, and a local model keeps only its reasoning switch; a local
                // model without effort levels gets the switch too.
                let local = self.selected_provider_is_local();
                let busy = self.open_chat_id().is_some_and(|id| self.turns.live.contains_key(id));
                let reasoning_switch = || {
                    aiden_feature_models::thinking::reasoning_visibility_control(
                        "composer-reasoning-visibility",
                        self.settings
                            .as_ref()
                            .and_then(|s| s.extra.get("showLocalModelReasoning"))
                            .and_then(Value::as_bool)
                            != Some(false),
                        busy,
                        |app: &mut App, visible| app.change_local_reasoning_visibility(visible),
                        p,
                        t,
                    )
                };
                if aiden_feature_models::popover::stop_sets_effort(self) {
                    return local.then(reasoning_switch);
                }
                let (provider_label, cfg) = self.active_thinking_levels();
                let Some(provider_label) = provider_label.filter(|_| !cfg.levels.is_empty()) else {
                    return local.then(reasoning_switch);
                };
                let sel = aiden_feature_models::ModelsHost::model_selection(self);
                let level = self
                    .effective_thinking_level(sel.thinking_level.as_deref())
                    .or_else(|| cfg.default_level.map(str::to_owned))
                    .unwrap_or_else(|| cfg.levels[0].to_owned());
                let provider_can_disable = self
                    .providers
                    .list
                    .iter()
                    .find(|p| p.id == sel.provider_id)
                    .and_then(|p| p.metadata(&sel.model))
                    .and_then(|m| m.thinking_can_disable)
                    .unwrap_or(true);
                Some(aiden_feature_models::thinking::thinking_control(
                    aiden_feature_models::thinking::ThinkingProps {
                        key: "composer-thinking",
                        level: &level,
                        levels: &cfg.levels,
                        can_disable: provider_can_disable,
                        disabled: busy,
                        disabled_reason: None,
                        provider_label: &provider_label,
                        // chat-pane.tsx `change*Thinking`: the level is saved for this model and
                        // the chat's own level clears, so the model's level applies here and to
                        // every new chat on it.
                        on_change: |app: &mut App, next| app.change_model_thinking_level(next),
                        ui: |app: &mut App| &mut app.models_ui.thinking,
                    },
                    &self.models_ui.thinking,
                    p,
                    t,
                ))
            }
            ComposerSlot::ApprovalCard => {
                // The card while one waits, then its status line (`ApprovalStatusLine`).
                if self.approvals.pending.is_some() || self.approvals.answered.is_some() {
                    Some(aiden_feature_approvals::view_with(self, p, t))
                } else if self.computer_use_pending_continue_open() {
                    let blocked = self.providers.selection.model.is_empty().then_some(crate::app::CHOOSE_MODEL);
                    Some(aiden_feature_approvals::computer_use_continue_callout(
                        self,
                        blocked,
                        false,
                        |app: &mut App| app.continue_computer_use_chat(),
                        |app: &mut App| app.dismiss_computer_use_continue(),
                        p,
                        t,
                    ))
                } else {
                    None
                }
            }
        }
    }
    fn remote_context(&self, _p: &Pal, _t: &Type) -> Option<El> {
        // NOTE O-peers8: `remoteContext`: the machine and project pickers of a new remote chat.
        crate::peers::new_chat_remote_context(self)
    }
    fn context_bar_extra(&self, p: &Pal, t: &Type) -> Option<El> {
        // NOTE R-github: a started chat's Pull requests chip sits after the branch control.
        let branch = crate::workspace_folder::composer_branch_control(self, p, t);
        let pr_chip = if self.open_chat_id().is_some()
            && self.top_bar_workspace_entry().is_some_and(|ws| self.workspace_permission_for(&ws.id) != "none")
        {
            crate::github_pr::composer_chip(self, p, t)
        } else {
            None
        };
        let started_chip =
            if self.open_chat_id().is_some() { aiden_feature_composer::started_chats_chip(self, p, t) } else { None };
        // NOTE O-peers4: a new chat's machine picker comes first (composer `machinePicker`,
        // after the workspace chip and before the branch control).
        let machine = crate::peers::new_chat_machine_picker(self);
        // NOTE Gate-rest2: `contextChips.followThrough` (`FollowThroughChips`) after the started chats.
        let follow_through = aiden_feature_composer::follow_through_chips(self, p, t);
        let tasks = chat_task_chip(self, p, t);
        let mut items: Vec<El> =
            [machine, branch, pr_chip, started_chip, follow_through, tasks].into_iter().flatten().collect();
        match items.len() {
            0 => None,
            1 => items.pop(),
            _ => {
                // NOTE S-final3: shrinks like the strip inside it, so the chips truncate.
                let mut strip = rune::row().items_center().gap(2.0).min_w(0.0).shrink();
                for item in items {
                    strip = strip.child(item);
                }
                Some(strip)
            }
        }
    }

    // -------------------------------------------------------------------------------------
    // Footer workspace approvals chip (REVIEW-W1-12).

    fn workspace_approvals(&self) -> Option<WorkspaceApprovals> {
        let id = crate::workspaces::effective_composer_workspace_id(self)?;
        let record = self.workspace_record(&id)?;
        Some(WorkspaceApprovals {
            permission: record.get("permission").and_then(Value::as_str).map(str::to_owned),
            approval_mode: aiden_approvals::approval_mode::parse_approval_mode(record.get("approvalMode")),
        })
    }

    fn global_approval_mode(&self) -> aiden_approvals::approval_mode::ApprovalMode {
        let settings = aiden_json::json!({
            "approvalMode": self.settings.as_ref().and_then(|s| s.approval_mode.clone()),
            "approvalModeOrigin": self.settings.as_ref().and_then(|s| s.approval_mode_origin.clone()),
        });
        aiden_approvals::approval_mode::effective_approval_mode(Some(&settings), self.approvals_usable_model())
    }

    fn approvals_usable_model(&self) -> bool {
        !self.providers.selection.model.is_empty()
    }

    fn approvals_saving(&self) -> bool {
        false
    }

    fn change_workspace_approvals(&mut self, patch: ComposerApprovalsPatch) -> Result<(), String> {
        let Some(id) = crate::workspaces::effective_composer_workspace_id(self) else {
            return Err("This chat has no workspace.".to_owned());
        };
        let id_for_write = if self.open_chat_id().is_none() {
            crate::workspaces::prepare_no_workspace_for_draft_mutation(self, &id)?
        } else {
            id
        };
        let updated_at = self.now() as f64;
        self.services
            .stores
            .local
            .mutate(|config| {
                let Some(list) = config.get("workspaces").and_then(Value::as_array).cloned() else {
                    return Err(aiden_fs::StoreError::other("This workspace's approvals could not be saved."));
                };
                let mut next = Vec::with_capacity(list.len());
                let mut found = false;
                for workspace in list {
                    let Some(mut record) = workspace.as_object().cloned() else {
                        next.push(workspace);
                        continue;
                    };
                    if record.get("id").and_then(Value::as_str) != Some(id_for_write.as_str()) {
                        next.push(Value::Object(record));
                        continue;
                    }
                    found = true;
                    record.insert("updatedAt", Value::Number(updated_at));
                    if let Some(permission) = &patch.permission {
                        record.insert("permission", Value::from(permission.as_str()));
                    }
                    match &patch.approval_mode {
                        Some(Some(mode)) => {
                            record.insert("approvalMode", Value::from(mode.as_str()));
                        }
                        Some(None) => {
                            record.remove("approvalMode");
                        }
                        None => {}
                    }
                    next.push(Value::Object(record));
                }
                if !found {
                    return Err(aiden_fs::StoreError::other("This workspace's approvals could not be saved."));
                }
                if let Some(object) = config.as_object_mut() {
                    object.insert("workspaces", Value::Array(next));
                }
                Ok(())
            })
            .map_err(|_| "This workspace's approvals could not be saved.".to_owned())?;
        self.reload_workspaces();
        self.sync();
        Ok(())
    }

    fn open_workspace_settings(&mut self, workspace_id: &str) {
        self.open_workspace_settings_for(workspace_id, None);
    }

    // -------------------------------------------------------------------------------------
    // Queue host methods (REVIEW-W1-12).

    fn queue_paused(&self) -> bool {
        let chat_id = crate::remote_chat::queue::composer_queue_id(self);
        self.queue.paused(&chat_id)
    }

    fn set_queue_paused(&mut self, paused: bool) {
        let chat_id = crate::remote_chat::queue::composer_queue_id(self);
        if paused {
            queue::pause(self, &chat_id);
        } else {
            queue::resume(self, &chat_id);
        }
    }

    fn begin_queued_edit(&mut self, id: &str) -> bool {
        let chat_id = crate::remote_chat::queue::composer_queue_id(self);
        queue::begin_edit(self, &chat_id, id)
    }

    fn end_queued_edit(&mut self) {
        let chat_id = crate::remote_chat::queue::composer_queue_id(self);
        queue::end_edit(self, &chat_id);
    }

    fn edit_queued(&mut self, id: &str, text: &str) {
        let chat_id = crate::remote_chat::queue::composer_queue_id(self);
        if let Err(error) = queue::update(self, &chat_id, id, text) {
            self.toast_error_now(&error, None);
        }
    }

    fn reorder_queued(&mut self, id: &str, delta: isize) {
        let chat_id = crate::remote_chat::queue::composer_queue_id(self);
        queue::reorder(self, &chat_id, id, delta);
    }

    fn steer_queued(&mut self, id: &str) {
        if !crate::remote_chat::queue::steer_queued(self, id) {
            queue::begin_steer_queued(self, id);
        }
    }

    // -------------------------------------------------------------------------------------
    // Draft, history, mentions and overlays.

    fn history_entries(&self) -> Vec<HistoryEntry> {
        // Fork is plan 8.2: no entry carries an editable fork message yet.
        composer_history_from_messages(&self.transcript.messages, None)
    }

    fn persist_draft(&mut self, text: &str) {
        let chat_id = self.composer_chat_id();
        self.remember_draft(&chat_id, text);
    }

    fn overlay_open(&self) -> bool {
        self.modal_open()
            || self.shell.overlay_open()
            || self.composer.picker.open
            || self.composer.approvals_menu_open
            || self.composer.busy_menu_open
            || self.workspace_folder.branch_menu_open
    }

    fn composer_history_blocked(&self) -> bool {
        // `slashPaletteBlocked={Boolean(pending)}`: a waiting approval card owns the keys.
        // NOTE R-voice2: `historyBlocked` also holds while composer dictation records or waits for
        // its final decode (`voice.recording || voice.transcribing`), so ↑ never abandons a capture.
        self.approvals.pending.is_some()
            || self.composer_dictation.phase != aiden_feature_voice::composer_dictation::ComposerDictationPhase::Idle
    }

    fn mention_files(&self) -> aiden_feature_composer::MentionFiles {
        match self.active_workspace() {
            Some(ActiveWorkspace { folder_path: Some(root), no_workspace: false, permission })
                if permission.as_deref() != Some("none") =>
            {
                self.composer_mention_files(Path::new(&root))
            }
            _ => aiden_feature_composer::MentionFiles::Unavailable,
        }
    }

    fn paste_image(&mut self, png_bytes: &[u8]) {
        self.read_pasted_image(png_bytes);
    }

    fn attach_paths(&mut self, paths: &[PathBuf]) {
        self.read_dropped_files(paths);
    }

    // NOTE G-hooksgoals: `/until` goal check wiring on ComposerHost.
    fn has_folder_access(&self) -> bool {
        self.active_workspace()
            .is_some_and(|w| !w.no_workspace && w.folder_path.is_some() && w.permission.as_deref() != Some("none"))
    }

    fn set_until_goal(&mut self, chat_id: &str, command: &str) -> Result<(), String> {
        self.set_goal_check(chat_id, command).map(|_| ())
    }

    // -------------------------------------------------------------------------------------
    // Design Mode controls, comment tray, and element chips (`v0.6`).

    fn design_mode_controls(&self) -> Option<aiden_feature_composer::DesignModeControls> {
        if !self.design_mode_enabled() {
            return None;
        }
        let chat_id = self.open_chat_id()?;
        self.design_pane
            .mode_store
            .controls(Some(chat_id))
            .map(|c| aiden_feature_composer::DesignModeControls { chat_id: c.chat_id, on: c.on })
    }

    fn set_design_mode(&mut self, enabled: bool, source: aiden_feature_composer::DesignModeSource) -> bool {
        let Some(chat_id) = self.open_chat_id().map(str::to_owned) else {
            return false;
        };
        let mapped = match source {
            aiden_feature_composer::DesignModeSource::Toggle => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Toggle
            }
            aiden_feature_composer::DesignModeSource::Shortcut => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Shortcut
            }
            aiden_feature_composer::DesignModeSource::Slash => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Slash
            }
            aiden_feature_composer::DesignModeSource::Card => {
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Card
            }
        };
        self.set_chat_design_mode(&chat_id, enabled, mapped)
    }

    fn design_live(&self) -> bool {
        self.design_live_enabled()
    }

    fn design_comment_tray(&self) -> Option<aiden_feature_composer::DesignCommentTray> {
        if !self.design_mode_enabled() {
            return None;
        }
        let chat_id = self.open_chat_id()?;
        self.design_pane.queued_comment_tray(chat_id)
    }

    fn mark_design_comments_sent(
        &mut self,
        chat_id: &str,
        ids: &[String],
        save_id: u64,
    ) -> aiden_feature_composer::MarkDesignCommentsResult {
        self.design_pane.mark_comments_sent(chat_id, ids, save_id)
    }

    fn finish_design_comment_send(&mut self, token: aiden_feature_composer::DesignCommentSendToken, accepted: bool) {
        let _ = self.design_pane.finish_comment_send(token, accepted);
    }

    fn remove_design_comment(&mut self, id: &str) {
        self.design_pane.remove_comment(id);
    }

    fn open_design_comment(&mut self, id: &str) {
        self.design_pane.shell.open_existing_comment(id, None);
    }
}

/// Puts the chips the person pointed at on the draft: `Design elements.txt` and a picture of each
/// one that fits (`designElementAttachments` in `composer.tsx`). Whether there were any.
fn attach_design_element_chips(app: &App, chat_id: &str, draft: &mut SubmittedDraft) -> Result<bool, String> {
    use aiden_feature_design_mode::canvas_core::element_chip_store::{
        DesignAttachment, DesignAttachmentKind, design_element_attachments,
    };
    use aiden_protocol::{Attachment, AttachmentKind, JsString};
    if !app.design_mode_enabled() {
        return Ok(false);
    }
    let peeked = app.design_pane.composer_chips(chat_id);
    if peeked.chips.is_empty() {
        return Ok(false);
    }
    let existing: Vec<DesignAttachment> = draft
        .attachments
        .iter()
        .map(|a| DesignAttachment {
            id: a.id.clone(),
            name: a.name.to_string(),
            kind: match a.kind {
                AttachmentKind::Image => DesignAttachmentKind::Image,
                AttachmentKind::Text => DesignAttachmentKind::Text,
            },
            mime_type: a.mime_type.clone(),
            text: a.text.as_ref().map(ToString::to_string),
            data: a.data.clone(),
            size: a.size as u64,
        })
        .collect();
    let supports_images = !app.composer_snap.text_only_model;
    let id = app.env.ids.uuid();
    let extra = design_element_attachments(&peeked.chips, &peeked.crops, &existing, supports_images, &id)
        .ok_or("Remove some attachments to send the design elements you pointed at.")?;
    draft.attachments.extend(extra.into_iter().map(|a| Attachment {
        id: a.id,
        name: JsString::from(a.name.as_str()),
        mime_type: a.mime_type,
        kind: match a.kind {
            DesignAttachmentKind::Image => AttachmentKind::Image,
            DesignAttachmentKind::Text => AttachmentKind::Text,
        },
        size: a.size as f64,
        data: a.data,
        sha256: None,
        width: None,
        height: None,
        url: None,
        text: a.text.map(JsString::from),
        extra: Default::default(),
    }));
    if draft.text.trim().is_empty() {
        aiden_design_core::element_chips::empty_design_chips_sentence(&peeked.chips).clone_into(&mut draft.text);
    }
    Ok(true)
}

/// Queues a draft (text and/or attachments) behind the running reply, with the TS validation copies.
fn queue_draft(app: &mut App, draft: SubmittedDraft) -> Result<(), String> {
    if app.turns.next_goal.take().is_some() {
        return Err(crate::turns::goals::GOAL_WAITS_FOR_ANSWER.to_owned());
    }
    let chat_id = app.composer_chat_id();
    // NOTE O-browser5a: a queued message keeps its grabbed browser elements.
    let grabbed_elements = (!draft.grabbed_elements.is_empty())
        .then(|| draft.grabbed_elements.iter().map(|e| e.to_aiden_value()).collect());
    let alone = draft.attachments.is_empty() && draft.grabbed_elements.is_empty() && draft.skill.is_none();
    let restored_source = app.take_restored_input_source(&chat_id, &draft.text, alone);
    let input_source = app.turns.next_input_source.take().or(restored_source);
    let visualize = std::mem::take(&mut app.turns.next_visualize).then_some(true);
    let options = (input_source.is_some() || visualize.is_some())
        .then_some(aiden_composer_core::queue::QueuedMessageOptions { visualize, input_source });
    let row = QueuedChatMessage {
        attachments: draft.attachments,
        grabbed_elements,
        skill_invocation: draft.skill.map(|skill| skill.invocation.to_value()),
        options,
        ..QueuedChatMessage::text(app.env.ids.uuid(), draft.text)
    };
    queue::queue_row(app, &chat_id, row).map_err(queue_error_message)
}

fn queue_error_message(error: QueueError) -> String {
    error.to_string()
}

/// The approval fields of a workspace record, from the local `config.json` store.
impl App {
    fn workspace_record(&self, id: &str) -> Option<aiden_json::Object> {
        let config = self.services.stores.local.load_shared().ok()?;
        config
            .get("workspaces")
            .and_then(Value::as_array)?
            .iter()
            .find(|w| w.get("id").and_then(Value::as_str) == Some(id))?
            .as_object()
            .cloned()
    }

    /// The active workspace's folder and approval fields, for the composer host.
    fn active_workspace(&self) -> Option<ActiveWorkspace> {
        let id = crate::workspaces::effective_composer_workspace_id(self)?;
        let workspace = self.workspaces.iter().find(|w| w.id == id)?;
        let record = self.workspace_record(&id);
        Some(ActiveWorkspace {
            folder_path: workspace.folder_path.clone(),
            no_workspace: workspace.no_workspace,
            permission: record.as_ref().and_then(|r| r.get("permission")).and_then(Value::as_str).map(str::to_owned),
        })
    }
}

struct ActiveWorkspace {
    folder_path: Option<String>,
    no_workspace: bool,
    permission: Option<String>,
}

impl aiden_feature_composer::StartedChatsChipHost for App {
    fn started_chats_views(&self) -> &[aiden_shared::child_chats::StartedChatView] {
        &self.child_chats.views
    }

    fn started_chats_chip_state(&self) -> &aiden_feature_composer::StartedChatsChipState {
        &self.child_chats.chip
    }

    fn started_chats_chip_state_mut(&mut self) -> &mut aiden_feature_composer::StartedChatsChipState {
        &mut self.child_chats.chip
    }

    fn open_started_chat(&mut self, chat_id: &str, _tx: &mut Tx) {
        self.navigate(aiden_shell_core::route::Route::Chat { chat_id: chat_id.to_owned() });
    }

    fn stop_started_chat(&mut self, chat_id: &str, _tx: &mut Tx) {
        let lead_chat_id = self.open_chat_id().map(str::to_owned);
        match (lead_chat_id, self.services.background.as_ref()) {
            (Some(lead_chat_id), Some(bg)) => {
                self.services.child_chats.spawn_stop(lead_chat_id, chat_id.to_owned(), bg.runtime.handle());
            }
            // Nothing can stop it from here: put the row back instead of leaving it "Stopping…".
            _ => {
                self.child_chats.chip.stopping.remove(chat_id);
            }
        }
    }

    fn stop_all_started_chats(&mut self, _tx: &mut Tx) {
        let lead_chat_id = self.open_chat_id().map(str::to_owned);
        match (lead_chat_id, self.services.background.as_ref()) {
            (Some(lead_chat_id), Some(bg)) => {
                self.services.child_chats.spawn_stop_all(lead_chat_id, bg.runtime.handle());
            }
            _ => self.child_chats.chip.stopping.clear(),
        }
    }
}
