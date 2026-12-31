//! port-of: renderer/lib/workspace-files-sync.test.ts
//!
//! In the app the notice itself expires the workspace's skills, so these run the app's notifier over
//! real skill folders.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use aiden_desktop::app::{AppEvent, UiEvent, UiSender};
use aiden_desktop::turns::skills::workspace_files_notifier;
use aiden_skills::workspace_files_touched::{WORKSPACE_FILES_TOUCHED_DELAY, WorkspaceFilesTouched};
use aiden_skills::{HostSkills, RegistryWorkspace, SkillHostSources, WorkspacePermission};

struct Harness {
    root: tempfile::TempDir,
    _runtime: tokio::runtime::Runtime,
    skills: Arc<HostSkills>,
    events: Receiver<UiEvent>,
    files: WorkspaceFilesTouched,
}

impl Harness {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        for id in ["ws-1", "ws-2"] {
            std::fs::create_dir_all(root.path().join(id)).unwrap();
        }
        let folders = root.path().to_path_buf();
        let workspace = move |id: &str| {
            Some(RegistryWorkspace {
                id: id.to_owned(),
                folder_path: Some(folders.join(id).to_string_lossy().into_owned()),
                permission: WorkspacePermission::Ask,
                disabled_skills: Vec::new(),
            })
        };
        let sources = SkillHostSources::new(Vec::new, workspace, || true).with_home(root.path().join("home"));
        let skills = Arc::new(HostSkills::new(sources).unwrap());
        let (ui, events) = UiSender::channel(Default::default());
        let runtime = tokio::runtime::Runtime::new().unwrap();
        let files = workspace_files_notifier(Some(Arc::clone(&skills)), ui, runtime.handle().clone());
        Self { root, _runtime: runtime, skills, events, files }
    }

    /// Whether the `/` menu of `workspace_id` offers the skill the agent wrote.
    fn offers(&self, workspace_id: &str) -> bool {
        self.skills.catalog(workspace_id).unwrap().iter().any(|entry| entry.name == "release-notes")
    }

    fn touched(&self, wait: Duration) -> Option<String> {
        match self.events.recv_timeout(wait) {
            Ok(UiEvent::App(AppEvent::WorkspaceFilesTouched { workspace_id })) => Some(workspace_id),
            _ => None,
        }
    }
}

fn write_skill(workspace: &Path) {
    let folder = workspace.join(".agents/skills/release-notes");
    std::fs::create_dir_all(&folder).unwrap();
    let skill = "---\nname: release-notes\ndescription: Write the release notes\n---\nList what changed.\n";
    std::fs::write(folder.join("SKILL.md"), skill).unwrap();
}

/// ts: files the agent touched re-read that workspace's skills and file index
/// rust-only: a case main had until v0.75.0, "files the agent touched re-read that workspace's skills for the / menu"
#[test]
fn files_the_agent_touched_re_read_that_workspaces_skills_for_the_menu() {
    let h = Harness::new();
    assert!(!h.offers("ws-1"));
    write_skill(&h.root.path().join("ws-1"));
    h.files.notify(Some("ws-1"), "write_file");
    // Sooner than the menu's own five-second cache would have read the folder again.
    assert_eq!(h.touched(Duration::from_secs(10)).as_deref(), Some("ws-1"));
    assert!(h.offers("ws-1"));
    assert_eq!(h.touched(Duration::from_millis(50)), None, "the other workspace is left alone");
}

/// ts: a notice without a workspace changes nothing
#[test]
fn a_notice_without_a_workspace_changes_nothing() {
    let h = Harness::new();
    h.files.notify(None, "write_file");
    h.files.notify(Some("ws-1"), "read_file");
    assert_eq!(h.touched(WORKSPACE_FILES_TOUCHED_DELAY * 2), None);
}
