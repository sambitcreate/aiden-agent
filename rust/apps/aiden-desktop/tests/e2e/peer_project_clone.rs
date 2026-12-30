//! port-of: tests/e2e/peer-project-clone.spec.ts

use std::path::Path;
use std::process::Command;

use aiden_e2e::{AppHarness, Options};
use aiden_peer::hosts::host_resources::HostBrowserRoot;
use aiden_peer::types::{
    PEER_PROJECT_CLONE_FEATURE, PeerConnectionState, PeerFeedState, PeerHostStatus, PeerHostView, PeerProjectFileInfo,
    PeerProjectSource, PeerSupervisorState,
};

fn seed_clone_host(app: &mut AppHarness) {
    {
        let mut f = app.h.state().peers.faults.lock().unwrap();
        f.override_hosts = Some(vec![PeerHostView {
            id: "host-studio".into(),
            name: "Studio".into(),
            enabled: true,
            state: PeerConnectionState::Connected,
            features: vec![PEER_PROJECT_CLONE_FEATURE.into()],
            capabilities: vec!["workspace:manage".into(), "workspace:browse".into()],
            active_route_kind: None,
            routes: None,
            has_suppressed_routes: None,
        }]);
        f.override_statuses = Some(vec![PeerHostStatus {
            host_id: "host-studio".into(),
            generation: 1,
            state: PeerSupervisorState::Connected { since: 1 },
            feed: PeerFeedState::Live,
            stale: false,
            last_synced_at: None,
            failure: None,
            last_event_loop_stall: None,
        }]);
        f.override_roots = Some(vec![HostBrowserRoot {
            id: "root-projects".into(),
            label: "Projects".into(),
            location: "loc_projects".into(),
        }]);
        f.override_clone_source = Some(PeerProjectSource {
            name: "Clone Repo".into(),
            repository_name: "clone-repo".into(),
            url: "https://example.invalid/clone-repo.git".into(),
            files: vec![
                PeerProjectFileInfo { name: ".env".into(), bytes: 24 },
                PeerProjectFileInfo { name: ".dev.vars".into(), bytes: 16 },
            ],
        });
    }
    app.h.update(|s, _| s.peers.refresh_sync());
    app.pump();
}

/// Moves the new chat's draft into a folder workspace named `name` (TS `openFolder`: the
/// composer's "Choose a workspace" → "Open /…/name").
fn open_folder(app: &mut AppHarness, folder: &Path, name: &str) {
    app.h.update(|s, _| {
        let id = aiden_desktop::workspaces::create(s, name, Some(folder)).expect("create the folder workspace");
        s.reload_workspaces();
        aiden_feature_composer::ComposerHost::select_workspace(s, &id);
        s.sync();
    });
    app.pump();
}

/// Opens the machine picker ("Runs on This Mac. Choose where this chat runs").
fn open_machine_menu(app: &mut AppHarness) {
    let name =
        app.starting_with("button", "Runs on ").expect("the machine picker").name().unwrap_or_default().to_owned();
    assert!(name.ends_with("Choose where this chat runs"), "{name}");
    app.click_role("button", &name);
    app.wait_until("Run this chat on menu", |a| a.role("menuitemradio", "Studio").is_some());
}

/// ts: Add this project to another computer is offered only for a Git project, and starts with no environment file chosen
#[test]
fn add_this_project_to_another_computer_is_offered_only_for_a_git_project_and_starts_with_no_environment_file_chosen() {
    let mut app = AppHarness::launch(
        Options::default().with_env("AIDEN_ANALYTICS", "0").with_env("AIDEN_REMOTE_LOOPBACK_ONLY", "1"),
    );
    app.finish_lm_studio_onboarding();
    seed_clone_host(&mut app);
    let root = tempfile::tempdir().expect("test root");
    let widget = root.path().join("widget");
    std::fs::create_dir_all(&widget).unwrap();
    let status = Command::new("git").args(["init", "-q"]).current_dir(&widget).status().expect("git init");
    assert!(status.success());
    // A plain folder, like a scratch workspace, is not a repository.
    let notes = root.path().join("notes");
    std::fs::create_dir_all(&notes).unwrap();
    let add_project = "Add this project to another computer…";

    // A No workspace chat has no project folder to clone.
    open_machine_menu(&mut app);
    assert!(app.role("menuitemradio", "Studio").is_some());
    assert!(app.role("menuitem", add_project).is_none());
    app.press("Escape");
    app.wait_until("the machine menu closes", |a| a.role("menuitemradio", "Studio").is_none());

    // A folder outside a repository has no project to clone either.
    open_folder(&mut app, &notes, "notes");
    open_machine_menu(&mut app);
    assert!(app.role("menuitemradio", "Studio").is_some());
    assert!(app.role("menuitem", add_project).is_none());
    app.press("Escape");
    app.wait_until("the machine menu closes", |a| a.role("menuitemradio", "Studio").is_none());

    // Move the draft into a Git project.
    open_folder(&mut app, &widget, "widget");
    open_machine_menu(&mut app);
    app.click_role("menuitem", add_project);
    app.wait_until("clone dialog open", |a| a.role("dialog", "Add project to another computer").is_some());
    assert!(app.role("button", "Projects").is_some());
    assert!(app.is_disabled("button", "Clone project"), "Clone project waits for a folder");
    for name in [".env", ".dev.vars"] {
        let checkbox = app.starting_with("checkbox", name).unwrap_or_else(|| panic!("{name} checkbox"));
        assert!(!app.has_state("checkbox", checkbox.name().unwrap_or_default(), "checked"), "{name} starts unchecked");
    }

    if let Some(dir) = crate::snap_env("AIDEN_SNAP_DIR") {
        drop(std::fs::create_dir_all(&dir));
        for (mode, suffix) in
            [(aiden_theme::AppearanceMode::Light, "light"), (aiden_theme::AppearanceMode::Dark, "dark")]
        {
            app.h.update(|s, _| {
                s.appearance.mode = mode;
                s.apply_appearance();
                s.sync();
            });
            app.advance_clock(400);
            app.pump();
            drop(app.h.snap_to(Path::new(&dir).join(format!("peers-clone-dialog-{suffix}.png"))));
        }
    }

    app.click_role("button", "Cancel");
    app.wait_until("clone dialog closes", |a| a.role("dialog", "Add project to another computer").is_none());
}
