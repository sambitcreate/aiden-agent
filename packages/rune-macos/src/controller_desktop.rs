//! Desktop navigation, separate from message admission and server authority.
use super::*;

#[derive(Default)]
pub(super) struct DesktopState {
    pub session_path: Option<std::path::PathBuf>,
    pub restoring: bool,
    pub resume_navigation: Option<u64>,
    pub creation: Option<Creation>,
    pub workspace_paths: std::collections::HashMap<String, String>,
}
pub(super) struct Creation {
    navigation: u64,
    id: Option<String>,
}

impl Controller {
    pub(super) fn clear_workspace_metadata(&mut self) {
        self.desktop.workspace_paths.clear();
        self.local_status_generation += 1;
    }

    pub(super) fn workspace_row(&self, s: &UiState, workspace: Workspace) -> WorkspaceRow {
        let path = if s.host_mode == Some(HostMode::Local) && s.local_host.owned {
            self.desktop
                .workspace_paths
                .get(&workspace.id)
                .cloned()
                .unwrap_or_default()
        } else {
            workspace.permission
        };
        WorkspaceRow {
            id: workspace.id,
            name: workspace.name,
            path,
        }
    }

    pub(super) fn adopt_private_workspace_paths(&mut self, s: &mut UiState, value: &Value) {
        if s.host_mode != Some(HostMode::Local)
            || !s.local_host.owned
            || s.local_host.phase != LocalHostPhase::Ready
            || !s.connected
        {
            return;
        }
        let Some(workspaces) = value["workspaces"].as_array() else {
            return;
        };
        self.desktop.workspace_paths = workspaces
            .iter()
            .filter_map(|workspace| {
                let id = workspace["id"].as_str()?;
                let path = workspace["folderPath"].as_str()?;
                (!id.is_empty()
                    && id.len() <= 512
                    && path.len() <= 32_768
                    && std::path::Path::new(path).is_absolute())
                .then(|| (id.into(), path.into()))
            })
            .collect();
        for row in &mut s.workspaces {
            row.path = self
                .desktop
                .workspace_paths
                .get(&row.id)
                .cloned()
                .unwrap_or_default();
        }
    }

    pub(super) fn remember_workspace(&self, s: &UiState, id: &str) {
        if s.desktop_mode && s.host_mode == Some(HostMode::Local) {
            if let Some(path) = &self.desktop.session_path {
                // This is a navigation preference, never authority to create or send.
                let _ = crate::desktop_session::save(path, id);
            }
        }
    }

    pub(super) fn open_initial_workspace(&mut self, s: &mut UiState) {
        let restoring = std::mem::take(&mut self.desktop.restoring);
        let remembered = restoring
            .then(|| {
                self.desktop
                    .session_path
                    .as_deref()
                    .and_then(crate::desktop_session::load)
            })
            .flatten();
        let workspace = remembered
            .filter(|id| s.workspaces.iter().any(|w| &w.id == id))
            .or_else(|| s.workspaces.first().map(|w| w.id.clone()));
        if let Some(id) = workspace {
            self.load_chats(s, id);
            if restoring {
                self.desktop.resume_navigation = Some(self.navigation);
            }
        }
    }

    pub(super) fn create_workspace(&mut self, s: &mut UiState) {
        if s.host_mode != Some(HostMode::Local)
            || s.local_host.phase != LocalHostPhase::Ready
            || s.local_host.operation != LocalOperation::Idle
            || s.onboarding.is_some()
            || s.auth_flow.is_some()
            || s.busy
            || s.loading
            || s.run_state_pending
            || self.desktop.creation.is_some()
            || !self.local_host.as_ref().is_some_and(host::Host::is_alive)
        {
            return;
        }
        // The native picker supplied an exact filesystem identity. Whitespace
        // in a folder name is significant; never select its trimmed sibling.
        let path = s.workspace_path.text.clone();
        if !std::path::Path::new(&path).is_absolute() {
            s.local_host.error = Some("Choose a folder using its full path.".into());
            return;
        }
        self.desktop.resume_navigation = None;
        // A pre-mutation read cannot describe the result of this creation.
        self.local_catalog_generation += 1;
        self.local_status_generation += 1;
        self.desktop.creation = Some(Creation {
            navigation: self.navigation,
            id: None,
        });
        s.local_host.operation = LocalOperation::AddingWorkspace;
        s.local_host.error = None;
        self.local_request("workspace.add", serde_json::json!({"path":path}));
    }

    pub(super) fn workspace_created(&mut self, s: &mut UiState, value: Value) {
        s.local_host.operation = LocalOperation::Idle;
        let id = value["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512 && !id.chars().any(char::is_control));
        let Some(id) = id else {
            self.desktop.creation = None;
            s.local_host.error = Some("Aiden could not confirm which workspace was created. Refresh workspaces to check the saved result.".into());
            self.refresh_local();
            return;
        };
        if let Some(pending) = &mut self.desktop.creation {
            pending.id = Some(id.into());
        }
        if s.workspaces.iter().any(|w| w.id == id) {
            self.adopt_created_workspace(s);
        }
        self.refresh_local();
    }

    /// True means a creation owns this catalog adoption; don't select its first row.
    pub(super) fn adopt_created_workspace(&mut self, s: &mut UiState) -> bool {
        let Some(pending) = &self.desktop.creation else {
            return false;
        };
        if pending.navigation != self.navigation {
            self.desktop.creation = None;
            return false;
        }
        if let Some(id) = &pending.id {
            if s.workspaces.iter().any(|w| &w.id == id) {
                let id = id.clone();
                self.desktop.creation = None;
                s.local_host.error = None;
                self.load_chats(s, id);
            } else {
                s.loading = false;
                s.local_host.error = Some("The saved workspace is not in the current list yet. Refresh to check it; the creation request was not repeated.".into());
            }
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace(id: &str) -> Workspace {
        Workspace {
            id: id.into(),
            name: id.into(),
            permission: "ask".into(),
            no_workspace: false,
        }
    }
    fn client() -> Client {
        Client::new(
            remote::Connection {
                endpoint: "https://127.0.0.1:1/api/aiden/v1".into(),
                instance_id: "desktop-fixture".into(),
                device_id: "device_desktop".into(),
                display_name: "This Mac".into(),
                server_spki_sha256: "sha256/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=".into(),
                trust: remote::Trust {
                    mode: "system".into(),
                    ca_certificate_der_base64: None,
                },
                capabilities: vec![],
            },
            "desktop-fixture-token".into(),
        )
        .unwrap()
    }
    fn setup() -> (Controller, UiState) {
        let mut c = Controller::new(Arc::new(|| {}));
        c.client = Some(client());
        let mut s = UiState::default();
        s.desktop_mode = true;
        s.host_mode = Some(HostMode::Local);
        s.local_host.phase = LocalHostPhase::Ready;
        s.local_host.owned = true;
        s.connected = true;
        (c, s)
    }

    #[test]
    fn added_workspace_waits_for_its_exact_id_instead_of_opening_the_first_row() {
        let (mut c, mut s) = setup();
        s.draft.replace_text("Keep this draft");
        c.desktop.creation = Some(Creation {
            navigation: c.navigation,
            id: Some("new".into()),
        });
        c.adopt_catalog(&mut s, vec![workspace("old")], vec![]);
        assert_eq!(s.selected_workspace, None);
        assert!(c.desktop.creation.is_some());
        c.adopt_catalog(&mut s, vec![workspace("old"), workspace("new")], vec![]);
        assert_eq!(s.selected_workspace.as_deref(), Some("new"));
        assert!(s.selected_chat.is_none());
        assert_eq!(s.draft.text, "Keep this draft");
        assert!(c.desktop.creation.is_none());
        assert!(!s.can_send());
    }

    #[test]
    fn catalog_before_creation_receipt_does_not_navigate_away_from_its_owner() {
        let (mut c, mut s) = setup();
        c.desktop.creation = Some(Creation {
            navigation: c.navigation,
            id: None,
        });
        let nav = c.navigation;
        c.adopt_catalog(
            &mut s,
            vec![workspace("first"), workspace("created")],
            vec![],
        );
        assert_eq!(c.navigation, nav);
        assert_eq!(s.selected_workspace, None);
        c.workspace_created(&mut s, serde_json::json!({"id":"created"}));
        assert_eq!(s.selected_workspace.as_deref(), Some("created"));
    }

    #[test]
    fn delayed_creation_cannot_replace_a_later_workspace_selection() {
        let (mut c, mut s) = setup();
        c.adopt_catalog(&mut s, vec![workspace("chosen")], vec![]);
        c.desktop.creation = Some(Creation {
            navigation: c.navigation,
            id: None,
        });
        c.action(&mut s, UiAction::SelectWorkspace("chosen".into()));
        c.workspace_created(&mut s, serde_json::json!({"id":"created"}));
        c.adopt_catalog(
            &mut s,
            vec![workspace("created"), workspace("chosen")],
            vec![],
        );
        assert_eq!(s.selected_workspace.as_deref(), Some("chosen"));
        assert!(c.desktop.creation.is_none());
    }

    #[test]
    fn invalid_workspace_selection_cannot_change_context() {
        let (mut c, mut s) = setup();
        c.adopt_catalog(&mut s, vec![workspace("owned")], vec![]);
        let nav = c.navigation;
        c.action(&mut s, UiAction::SelectWorkspace("foreign".into()));
        assert_eq!(c.navigation, nav);
        assert_eq!(s.selected_workspace.as_deref(), Some("owned"));
    }

    #[test]
    fn same_named_local_projects_display_authoritative_private_folder_paths() {
        let (mut c, mut s) = setup();
        let mut a = workspace("one");
        a.name = "project".into();
        let mut b = workspace("two");
        b.name = "project".into();
        // The ordinary Remote DTO intentionally contains permission, not a path.
        c.update(
            &mut s,
            Update::LocalStatus(serde_json::json!({"workspaces":[
                {"id":"one","folderPath":"/a/project"}, {"id":"two","folderPath":"/b/project"}
            ]})),
        );
        c.adopt_catalog(&mut s, vec![a.clone(), b.clone()], vec![]);
        assert_eq!(s.workspaces[0].path, "/a/project");
        assert_eq!(s.workspaces[1].path, "/b/project");
        // A later private response must enrich already-mounted rows as well.
        c.update(
            &mut s,
            Update::LocalStatus(serde_json::json!({"workspaces":[
                {"id":"one","folderPath":"/moved/project"}, {"id":"two","folderPath":"/b/project"}
            ]})),
        );
        assert_eq!(s.workspaces[0].path, "/moved/project");
        // Local paths never become data for the public/paired connection UI.
        s.host_mode = Some(HostMode::Remote);
        s.local_host.owned = false;
        c.adopt_catalog(&mut s, vec![a, b], vec![]);
        assert_eq!(s.workspaces[0].path, "ask");
        assert_eq!(s.workspaces[1].path, "ask");
    }

    #[test]
    fn late_private_status_cannot_replace_newer_paths_or_cross_a_host_reset() {
        let (mut c, mut s) = setup();
        c.adopt_catalog(&mut s, vec![workspace("owned")], vec![]);
        c.local_status_generation = 2;
        let status =
            |path: &str| serde_json::json!({"workspaces":[{"id":"owned","folderPath":path}]});
        c.update(
            &mut s,
            Update::LocalAction("status|2".into(), Ok(status("/new/project"))),
        );
        c.update(
            &mut s,
            Update::LocalAction("status|1".into(), Ok(status("/old/project"))),
        );
        assert_eq!(s.workspaces[0].path, "/new/project");
        c.clear_workspace_metadata();
        c.update(
            &mut s,
            Update::LocalAction("status|2".into(), Ok(status("/new/project"))),
        );
        c.adopt_catalog(&mut s, vec![workspace("owned")], vec![]);
        assert!(s.workspaces[0].path.is_empty());
        assert!(c.desktop.workspace_paths.is_empty());
    }

    #[test]
    fn pre_creation_catalog_arriving_after_adoption_cannot_restore_the_old_project() {
        let (mut c, mut s) = setup();
        c.adopt_catalog(&mut s, vec![workspace("old")], vec![]);
        let delayed = Update::LocalCatalog(
            c.local_catalog_generation,
            Ok((vec![workspace("old")], vec![])),
        );
        c.desktop.creation = Some(Creation {
            navigation: c.navigation,
            id: None,
        });
        c.workspace_created(&mut s, serde_json::json!({"id":"created"}));
        c.update(
            &mut s,
            Update::LocalCatalog(
                c.local_catalog_generation,
                Ok((vec![workspace("old"), workspace("created")], vec![])),
            ),
        );
        assert_eq!(s.selected_workspace.as_deref(), Some("created"));
        let navigation = c.navigation;
        c.update(&mut s, delayed);
        assert_eq!(s.selected_workspace.as_deref(), Some("created"));
        assert_eq!(c.navigation, navigation);
        assert!(s.workspaces.iter().any(|w| w.id == "created"));
        c.update(
            &mut s,
            Update::LocalCatalog(c.local_catalog_generation - 1, Err("old failure".into())),
        );
        assert!(s.local_host.error.is_none());
    }

    fn chat(id: &str, workspace_id: &str) -> Chat {
        Chat {
            id: id.into(),
            workspace_id: workspace_id.into(),
            title: id.into(),
            provider_id: None,
            model_id: None,
            messages: vec![],
            revision: "fixture".into(),
        }
    }

    #[test]
    fn desktop_reopen_restores_only_an_inventory_validated_workspace_and_its_latest_chat() {
        use std::os::unix::fs::PermissionsExt;
        let directory = std::env::temp_dir().join(format!("rune-resume-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&directory).unwrap();
        std::fs::set_permissions(&directory, std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = directory.join("desktop-session.json");
        crate::desktop_session::save(&path, "selected").unwrap();
        let (mut c, mut s) = setup();
        c.desktop.session_path = Some(path.clone());
        c.desktop.restoring = true;
        c.update(
            &mut s,
            Update::Connected(
                client(),
                vec![workspace("first"), workspace("selected")],
                vec![],
            ),
        );
        assert_eq!(s.selected_workspace.as_deref(), Some("selected"));
        c.update(
            &mut s,
            Update::Chats(vec![
                chat("foreign", "other"),
                chat("latest", "selected"),
                chat("older", "selected"),
            ]),
        );
        assert_eq!(s.selected_chat.as_deref(), Some("latest"));
        assert!(s.run_state_pending);
        assert!(s.draft.text.is_empty());
        assert!(s.messages.is_empty());
        // A missing saved project is only a preference miss, never authority to create it.
        crate::desktop_session::save(&path, "deleted").unwrap();
        c.desktop.restoring = true;
        c.update(
            &mut s,
            Update::Connected(client(), vec![workspace("fallback")], vec![]),
        );
        assert_eq!(s.selected_workspace.as_deref(), Some("fallback"));
        c.update(&mut s, Update::Chats(vec![chat("foreign", "deleted")]));
        assert_eq!(s.selected_chat, None);
        std::fs::remove_dir_all(directory).unwrap();
    }

    #[test]
    fn explicit_new_chat_wins_over_startup_recent_chat_restoration() {
        let (mut c, mut s) = setup();
        c.desktop.restoring = true;
        c.update(
            &mut s,
            Update::Connected(client(), vec![workspace("owned")], vec![]),
        );
        c.action(&mut s, UiAction::NewChat);
        c.update(&mut s, Update::Chats(vec![chat("old", "owned")]));
        assert_eq!(s.selected_chat, None);
        assert!(s.messages.is_empty());
        assert!(!s.loading && !s.busy);
        assert!(!s.can_send());
    }
}
