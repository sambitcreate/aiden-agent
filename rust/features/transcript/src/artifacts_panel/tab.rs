//! The Artifacts tab itself (`EnvironmentArtifactsProvider` in
//! `renderer/components/environment-panel.tsx` and `renderer/lib/use-workspace-artifacts.ts`): when
//! the workspace's list is read, and when the tab opens and closes by itself.

use aiden_artifacts::types::{WorkspaceArtifactView, WorkspaceArtifactsChangedEvent};
use aiden_artifacts::view::reveals_workspace_artifact;

use super::ArtifactsState;

const TAB: &str = "artifacts";

/// Environment-panel controller for the Artifacts tab:
/// - the list is read only while the tab is in the strip, and again each time it opens;
/// - a page this chat makes opens the tab and is selected;
/// - the tab closes when the last page is deleted, and on a workspace that has none, unless the
///   person just opened it there. A failed read never closes it.
#[derive(Debug, Clone, Default)]
pub struct ArtifactsTabController {
    pub tools_open: bool,
    pub active_tab: String,
    pub open_tabs: Vec<String>,
    pub selected_artifact_id: Option<String>,
    pub active_chat_id: Option<String>,
    pub active_workspace_id: Option<String>,
    pub artifacts: ArtifactsState,
    /// The workspace and whether the tab was in the strip, as last followed (`prevTabStateRef`).
    followed: (Option<String>, bool),
    /// The person opened the tab on the active workspace, and its list has not loaded since
    /// (`openedOnActiveWorkspaceRef`).
    opened_here: bool,
    /// The workspace of the last list that was read, and how many pages it had (`artifactsSeenRef`).
    seen: Option<(String, usize)>,
    /// A page changed since the list was read.
    stale: bool,
}

impl ArtifactsTabController {
    /// Whether the tab is in the strip.
    pub fn is_open(&self) -> bool {
        self.open_tabs.iter().any(|tab| tab == TAB)
    }

    /// What the Environment panel shows now: whether it is open, whether the Artifacts tab is in its
    /// strip, and whether that tab is the selected one. [`Self::set_active_chat`] then acts on it.
    pub fn follow_panel(&mut self, tools_open: bool, in_strip: bool, selected: bool) {
        self.tools_open = tools_open;
        if in_strip && !self.is_open() {
            self.open_tabs.push(TAB.to_owned());
        } else if !in_strip {
            self.open_tabs.clear();
        }
        self.active_tab = if in_strip && selected { TAB } else { "" }.to_owned();
    }

    /// Sets the active chat and workspace.
    pub fn set_active_chat(&mut self, chat_id: Option<String>, workspace_id: Option<String>) {
        self.active_chat_id = chat_id;
        self.active_workspace_id = workspace_id;
        self.settle();
    }

    /// Opens and selects the Artifacts tab.
    pub fn open_artifacts_tab(&mut self) {
        self.follow_panel(true, true, true);
        self.settle();
    }

    /// Tells a tab the person opened from one that came with its workspace, and forgets a list that
    /// is not this workspace's, or that nobody sees.
    fn settle(&mut self) {
        let now = (self.active_workspace_id.clone(), self.is_open());
        let before = std::mem::replace(&mut self.followed, now.clone());
        let same_workspace = before.0 == now.0;
        if same_workspace && now.0.is_some() && !before.1 && now.1 {
            self.opened_here = true;
        } else if !now.1 || !same_workspace {
            self.opened_here = false;
        }
        if !now.1 || self.artifacts.workspace_id != now.0 {
            self.artifacts = ArtifactsState { loaded: now.0.is_none(), workspace_id: now.0, ..Default::default() };
            self.stale = false;
        }
    }

    /// The workspace whose list has to be read now: the tab is in the strip, and its list was not
    /// read yet or a page changed since.
    pub fn list_to_read(&self) -> Option<&str> {
        let workspace = self.active_workspace_id.as_deref().filter(|_| self.is_open())?;
        (!self.artifacts.loaded || self.stale).then_some(workspace)
    }

    /// Applies what reading the list of `workspace_id` gave, and closes the tab when the workspace
    /// has no pages (any more).
    pub fn apply_list_result(&mut self, workspace_id: &str, result: Result<Vec<WorkspaceArtifactView>, String>) {
        if !self.is_open() || self.active_workspace_id.as_deref() != Some(workspace_id) {
            return;
        }
        self.artifacts.workspace_id = Some(workspace_id.to_owned());
        self.artifacts.loaded = true;
        self.stale = false;
        let seen = self.seen.as_ref().filter(|(workspace, _)| workspace == workspace_id).map(|(_, count)| *count);
        match result {
            Ok(views) => {
                let count = views.len();
                self.artifacts.error = None;
                self.artifacts.views = views;
                self.seen = Some((workspace_id.to_owned(), count));
                let opened_here = std::mem::take(&mut self.opened_here);
                if count == 0 && !opened_here && seen != Some(0) {
                    self.close();
                }
            }
            Err(error) => {
                // The last good list stays: a failed read is not an empty workspace. Remembering the
                // workspace keeps the tab when Try again then finds no pages.
                self.artifacts.error = Some(error);
                self.seen = Some((workspace_id.to_owned(), seen.unwrap_or(0)));
            }
        }
    }

    fn close(&mut self) {
        self.open_tabs.retain(|tab| tab != TAB);
        if self.active_tab == TAB {
            self.active_tab = self.open_tabs.first().cloned().unwrap_or_else(|| "new-tab".to_owned());
        }
        self.selected_artifact_id = None;
        self.settle();
    }

    /// A `workspaces:artifacts-changed` notification: a page this chat made opens the tab, and an
    /// open tab reads its list again ([`Self::list_to_read`]).
    pub fn on_changed(&mut self, event: &WorkspaceArtifactsChangedEvent) {
        if self.active_workspace_id.as_deref() != Some(event.workspace_id.as_str()) {
            return;
        }
        if reveals_workspace_artifact(event, self.active_chat_id.as_deref(), self.active_workspace_id.as_deref()) {
            self.selected_artifact_id = Some(event.artifact_id.clone());
            self.open_artifacts_tab();
        }
        self.stale = self.is_open();
    }

    /// Whether the launcher and the command palette offer Artifacts (`artifactsOffered`): for every
    /// open workspace.
    pub fn launcher_offers_artifacts(&self) -> bool {
        self.active_workspace_id.is_some()
    }
}
