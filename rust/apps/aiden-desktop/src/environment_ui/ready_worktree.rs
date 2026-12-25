//! A new isolated worktree from the branch menu or `/worktree`, between Git making it and the chat
//! that opens in it: the person's setup hooks run in between, off the window's thread.

use rune::{TextEdit, Tx};

use crate::app::App;
use crate::git_review_ui::GitJobOutcome;
use crate::worktree_delete::setup::SetupRun;

/// Where a new isolated worktree was asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorktreeForm {
    /// The branch menu's form.
    Menu,
    /// `/worktree <branch>`.
    Slash,
}

/// A worktree that is made and set up, and the chat the person asked for it in.
#[derive(Debug)]
pub struct ReadyWorktree {
    id: String,
    from: WorktreeForm,
    chat: Option<String>,
    draft_id: String,
}

impl ReadyWorktree {
    pub(super) fn new(id: String, from: WorktreeForm, chat: Option<String>, draft_id: String) -> Self {
        Self { id, from, chat, draft_id }
    }
}

impl App {
    /// Runs a new worktree's setup hooks; the worktree opens once they are done.
    pub(crate) fn start_worktree_setup(&mut self, workspace_id: String, setup: SetupRun, ready: ReadyWorktree) {
        self.start_git_job(workspace_id, None, false, move |_| {
            setup.run();
            GitJobOutcome::Worktree(ready)
        });
    }

    pub(crate) fn finish_worktree_setup(&mut self, ready: ReadyWorktree, tx: &mut Tx) {
        if self.open_ready_worktree(ready) {
            tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
        }
    }

    /// What follows a worktree the branch menu or `/worktree` made (`createGitWorktree` after
    /// `gitApi.createWorktree`). `true` when the chat it opened takes the focus.
    pub(crate) fn open_ready_worktree(&mut self, ready: ReadyWorktree) -> bool {
        self.environment_ui.create_worktree_open = false;
        self.environment_ui.create_branch_open = false;
        self.environment_ui.branch_picker_open = false;
        self.environment_ui.branch_picker_programmatic = false;
        self.environment_ui.create_name_focused = false;
        self.environment_ui.branch_search = TextEdit::new("");
        self.environment_ui.new_branch_name = TextEdit::new("");
        self.reload_workspaces();
        if let Some(source) = self.top_bar_workspace_entry().map(|ws| ws.id.clone()) {
            self.git_changed(&source);
        }
        if self.workspace_by_id(&ready.id).is_none() {
            // Deleted while its setup hooks ran.
            self.refresh_workspace_git_probe();
            self.sync();
            return false;
        }
        let moved_on =
            self.open_chat_id() != ready.chat.as_deref() || (ready.chat.is_none() && self.draft_id != ready.draft_id);
        // A person who went to another chat meanwhile stays there. A started chat stays where it is
        // and a new one opens in the worktree; a new chat moves to the worktree itself
        // (`moveNewChatToWorkspace`). No file edit is lost: one that was there refused the worktree,
        // and the editor is read-only while the hooks run.
        if !moved_on {
            if ready.chat.is_some() {
                self.new_chat(Some(&ready.id));
            } else {
                self.enter_workspace(&ready.id);
            }
        }
        if ready.from == WorktreeForm::Slash {
            self.toast_now(aiden_ui::toast::ToastKind::Success, "Isolated worktree created", None);
        }
        self.refresh_workspace_git_probe();
        self.sync();
        !moved_on && ready.chat.is_some() && ready.from == WorktreeForm::Menu
    }
}
