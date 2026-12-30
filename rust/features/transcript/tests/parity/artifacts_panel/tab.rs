//! port-of: renderer/components/artifacts-panel.test.tsx
//!
//! When the Artifacts tab opens and closes by itself, and when its list is read.

use super::*;

fn changed(
    workspace: &str,
    page: &str,
    reason: WorkspaceArtifactChangeReason,
    chat: Option<&str>,
) -> WorkspaceArtifactsChangedEvent {
    WorkspaceArtifactsChangedEvent {
        workspace_id: workspace.to_owned(),
        artifact_id: page.to_owned(),
        reason,
        chat_id: chat.map(str::to_owned),
    }
}

fn page(id: &str, title: &str) -> WorkspaceArtifactView {
    make_view(id, title, ViewOpts { approved: true, ..Default::default() })
}

/// The Artifacts tab over workspaces that answer the list call, as the desktop's
/// `artifacts_ui::sync_artifacts` drives it.
#[derive(Default)]
struct TabHost {
    ctrl: ArtifactsTabController,
    pages: BTreeMap<String, Result<Vec<WorkspaceArtifactView>, String>>,
    /// Every `workspaces:artifacts:list` call.
    calls: Vec<String>,
}

impl TabHost {
    fn in_workspace(workspace: &str) -> Self {
        let mut host = Self::default();
        host.select(workspace);
        host
    }

    fn with(mut self, workspace: &str, pages: Result<Vec<WorkspaceArtifactView>, &str>) -> Self {
        self.pages.insert(workspace.to_owned(), pages.map_err(str::to_owned));
        self
    }

    fn select(&mut self, workspace: &str) {
        self.ctrl.set_active_chat(Some("chat-1".to_owned()), Some(workspace.to_owned()));
        self.read();
    }

    fn read(&mut self) {
        if let Some(workspace) = self.ctrl.list_to_read().map(str::to_owned) {
            self.reload(&workspace);
        }
    }

    fn reload(&mut self, workspace: &str) {
        self.calls.push(workspace.to_owned());
        let pages = self.pages.get(workspace).cloned().unwrap_or_else(|| Ok(Vec::new()));
        self.ctrl.apply_list_result(workspace, pages);
    }

    fn open(&mut self) {
        self.ctrl.open_artifacts_tab();
        self.read();
    }

    fn close(&mut self) {
        self.ctrl.follow_panel(true, false, false);
        self.select(&self.ctrl.active_workspace_id.clone().unwrap());
    }

    fn emit(&mut self, event: &WorkspaceArtifactsChangedEvent) {
        self.ctrl.on_changed(event);
        self.read();
    }

    fn views(&self) -> Vec<&str> {
        self.ctrl.artifacts.views.iter().map(|view| view.artifact.id.as_str()).collect()
    }
}

/// ts: the launcher offers Artifacts only when told the workspace's list is ready
///
/// main: renderer/components/environment-panel.tsx:472 (v0.75.0) tells it for every active
/// workspace, before any list is read.
#[test]
fn launcher_offers_artifacts_for_every_open_workspace() {
    let mut host = TabHost::default();
    assert!(!host.ctrl.launcher_offers_artifacts());
    host.select("ws-1");
    assert!(host.ctrl.launcher_offers_artifacts());
    assert!(host.calls.is_empty());
    host.ctrl.set_active_chat(None, None);
    assert!(!host.ctrl.launcher_offers_artifacts());
}

/// ts: a page made in this chat opens beside it, and the tab goes away with the last page
#[test]
fn page_made_in_this_chat_opens_beside_it_and_tab_goes_away_with_last_page() {
    use WorkspaceArtifactChangeReason::{Created, Deleted};
    let mut host = TabHost::in_workspace("ws-1");
    assert!(!host.ctrl.tools_open);

    // Another chat's page does not open it.
    host = host.with("ws-1", Ok(vec![page("art0", "Release")]));
    host.emit(&changed("ws-1", "art0", Created, Some("chat-2")));
    assert!(!host.ctrl.tools_open);

    // This chat's page opens the Artifacts tab and selects it.
    host = host.with("ws-1", Ok(vec![page("art0", "Release"), page("art1", "Open PRs")]));
    host.emit(&changed("ws-1", "art1", Created, Some("chat-1")));
    assert!(host.ctrl.tools_open);
    assert_eq!(host.ctrl.active_tab, "artifacts");
    assert_eq!(host.ctrl.selected_artifact_id.as_deref(), Some("art1"));
    assert_eq!(host.views(), ["art0", "art1"]);

    // Another workspace's change leaves it alone.
    host.emit(&changed("ws-2", "art9", Deleted, None));
    assert_eq!(host.calls.len(), 1);

    // Deleting one page keeps the tab, deleting the last one removes it.
    host = host.with("ws-1", Ok(vec![page("art0", "Release")]));
    host.emit(&changed("ws-1", "art1", Deleted, None));
    assert!(host.ctrl.is_open());
    host = host.with("ws-1", Ok(Vec::new()));
    host.emit(&changed("ws-1", "art0", Deleted, None));
    assert!(!host.ctrl.is_open());
    assert_ne!(host.ctrl.active_tab, "artifacts");
}

/// main: renderer/components/artifacts-panel.test.tsx (v0.75.0) "closed Artifacts tab triggers 0
/// list IPC calls on mount and workspace switch, then 1 call when opened"
#[test]
fn a_closed_tab_reads_no_list_and_opening_it_reads_one() {
    let mut host = TabHost::default()
        .with("ws-1", Ok(vec![page("art1", "First workspace")]))
        .with("ws-2", Ok(vec![page("art2", "Second workspace")]));
    host.select("ws-1");
    host.select("ws-2");
    // An unrelated chat's change while closed does not read either.
    host.emit(&changed("ws-2", "art2", WorkspaceArtifactChangeReason::Updated, Some("chat-other")));
    assert!(host.calls.is_empty());

    host.open();
    assert!(host.ctrl.artifacts.loaded);
    assert_eq!(host.ctrl.artifacts.workspace_id.as_deref(), Some("ws-2"));
    assert_eq!(host.views(), ["art2"]);
    assert_eq!(host.calls, ["ws-2"]);
}

/// main: renderer/components/artifacts-panel.test.tsx (v0.75.0) "revealing an artifact while the tab
/// is closed opens it and fetches the list once"
#[test]
fn revealing_a_page_while_the_tab_is_closed_opens_it_and_reads_the_list_once() {
    let mut host = TabHost::in_workspace("ws-1").with("ws-1", Ok(vec![page("art1", "Open PRs")]));
    assert!(host.calls.is_empty());
    host.emit(&changed("ws-1", "art1", WorkspaceArtifactChangeReason::Created, Some("chat-1")));
    assert!(host.ctrl.tools_open && host.ctrl.is_open());
    assert_eq!(host.ctrl.active_tab, "artifacts");
    assert_eq!(host.ctrl.selected_artifact_id.as_deref(), Some("art1"));
    assert!(host.ctrl.artifacts.loaded);
    assert_eq!(host.views(), ["art1"]);
    assert_eq!(host.calls, ["ws-1"]);
}

/// main: renderer/components/artifacts-panel.test.tsx (v0.75.0) "switching from a workspace with an
/// open Artifacts tab to an empty workspace closes the tab"
#[test]
fn switching_to_an_empty_workspace_closes_the_tab() {
    let mut host = TabHost::in_workspace("ws-1").with("ws-1", Ok(vec![page("art1", "Open PRs")]));
    host.open();
    assert_eq!(host.views(), ["art1"]);
    host.select("ws-2");
    assert!(!host.ctrl.is_open());
    assert_ne!(host.ctrl.active_tab, "artifacts");
    assert_eq!(host.calls, ["ws-1", "ws-2"]);
}

/// main: renderer/components/artifacts-panel.test.tsx (v0.75.0) "reopening Artifacts after the last
/// page was removed while closed stays open on the empty state"
#[test]
fn reopening_after_the_last_page_was_removed_while_closed_stays_on_the_empty_state() {
    let mut host = TabHost::in_workspace("ws-1").with("ws-1", Ok(vec![page("art1", "Open PRs")]));
    host.open();
    host.close();
    assert!(!host.ctrl.is_open());
    assert!(!host.ctrl.artifacts.loaded && host.views().is_empty());

    host = host.with("ws-1", Ok(Vec::new()));
    host.emit(&changed("ws-1", "art1", WorkspaceArtifactChangeReason::Deleted, None));
    host.open();
    assert!(host.ctrl.artifacts.loaded && host.views().is_empty());
    assert!(host.ctrl.tools_open && host.ctrl.is_open());
    assert_eq!(host.ctrl.active_tab, "artifacts");
    assert_eq!(host.calls, ["ws-1", "ws-1"]);
}

/// ts: an Artifacts tab restored at launch survives while the workspace loads
#[test]
fn artifacts_tab_restored_at_launch_survives_while_workspace_loads() {
    let mut host = TabHost::default().with("ws-1", Ok(vec![page("art1", "Open PRs")]));
    host.ctrl.follow_panel(true, true, true);
    host.ctrl.set_active_chat(None, None);
    host.read();
    assert!(host.calls.is_empty());
    assert_eq!(host.ctrl.active_tab, "artifacts");
    assert!(host.ctrl.is_open());
    host.select("ws-1");
    assert!(host.ctrl.artifacts.loaded);
    assert_eq!(host.ctrl.artifacts.workspace_id.as_deref(), Some("ws-1"));
    assert!(host.ctrl.is_open());

    // main: renderer/components/environment-panel.tsx:518 closes it on a workspace without pages.
    let mut empty = TabHost::default();
    empty.ctrl.follow_panel(true, true, true);
    empty.select("ws-1");
    assert!(!empty.ctrl.is_open());
}

/// ts: a failed read leaves the tab open instead of treating the workspace as empty
#[test]
fn failed_read_leaves_tab_open_instead_of_treating_workspace_as_empty() {
    let mut host = TabHost::default().with("ws-1", Err("disk busy"));
    host.ctrl.follow_panel(true, true, true);
    host.select("ws-1");
    assert!(host.ctrl.artifacts.error.as_deref().unwrap_or("").contains("disk busy"));
    assert_eq!(host.ctrl.active_tab, "artifacts");
    assert!(host.ctrl.is_open());
    // It is not read over and over; Try again that finds no pages keeps the tab.
    host.select("ws-1");
    assert_eq!(host.calls.len(), 1);
    host = host.with("ws-1", Ok(Vec::new()));
    host.reload("ws-1");
    assert!(host.ctrl.is_open());
}

/// ts: opened on a workspace with no pages, the Artifacts tab stays to offer New page
#[test]
fn opened_on_workspace_with_no_pages_artifacts_tab_stays_to_offer_new_page() {
    let mut host = TabHost::in_workspace("ws-1");
    host.open();
    assert!(host.ctrl.artifacts.loaded);
    assert!(host.ctrl.tools_open);
    assert_eq!(host.ctrl.active_tab, "artifacts");
    assert!(host.ctrl.is_open());
    // Later looks at the same empty workspace leave it.
    host.select("ws-1");
    host.reload("ws-1");
    assert!(host.ctrl.is_open());
}

/// ts: a tab opened while the list failed stays when Try again finds no pages
#[test]
fn tab_opened_while_list_failed_stays_when_try_again_finds_no_pages() {
    let mut host = TabHost::in_workspace("ws-1").with("ws-1", Err("disk busy"));
    host.open();
    assert_eq!(host.ctrl.artifacts.error.as_deref(), Some("disk busy"));
    assert!(host.ctrl.is_open());
    host = host.with("ws-1", Ok(Vec::new()));
    host.reload("ws-1");
    assert!(host.ctrl.artifacts.error.is_none());
    assert_eq!(host.ctrl.active_tab, "artifacts");
    assert!(host.ctrl.is_open());
}

/// A closed tab shows no list, so opening it again counts as opening its page.
#[test]
fn a_page_reads_its_sources_again_when_the_tab_opens_again() {
    let stale = ViewOpts { approved: true, pulls: Some(json!([])), refreshed_at: Some(1), ..Default::default() };
    let views = vec![make_view("art1", "Open PRs", stale)];
    let mut h = mount_panel(PanelHost::new(views.clone()));
    assert_eq!(h.state().refreshes.len(), 1);
    update_panel(&mut h, |s| s.state.views.clear());
    assert_eq!(h.state().refreshes.len(), 1);
    update_panel(&mut h, |s| s.state.views = views);
    assert_eq!(h.state().refreshes.len(), 2);
}
