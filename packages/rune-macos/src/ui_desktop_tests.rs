//! Focused headless runtime coverage for Desktop transitions not covered by flow_tests.
use super::super::{ModelRow, WorkspaceRow};
use super::*;
use rune::{Env, Key, KeyEvent, Mods, Runtime};

fn ready() -> UiState {
    let mut state = UiState::default();
    state.desktop_mode = true;
    state.reduced_motion = true;
    state.host_mode = Some(HostMode::Local);
    state.local_host.phase = LocalHostPhase::Ready;
    state.local_host.owned = true;
    state.connected = true;
    state.workspaces = vec![WorkspaceRow {
        id: "existing-workspace".into(),
        name: "Existing workspace".into(),
        path: "/fixture/existing-workspace".into(),
    }];
    state.models = vec![ModelRow {
        id: "fixture-model".into(),
        name: "Fixture model".into(),
        provider: "Fixture provider".into(),
    }];
    state.selected_workspace = Some("existing-workspace".into());
    state.selected_model = Some("fixture-model".into());
    state.workspace_path.replace_text("/fixture/original-path");
    state.draft.replace_text("Preserve this draft 日本語");
    assert!(state.show_desktop_conversations());
    state
}

fn runtime(state: UiState) -> Runtime<UiState> {
    super::super::onboarding::prepare_assets().unwrap();
    let mut runtime = Runtime::new(
        state,
        super::super::view,
        (1200.0, 800.0),
        Env::new(false, 1.0),
    );
    runtime.on_key = Some(crate::on_key);
    runtime.frame(0.0);
    runtime.frame(0.0);
    runtime.settle_all();
    runtime.frame(0.0);
    runtime
}

fn click(runtime: &mut Runtime<UiState>, key: &str) {
    runtime.frame(0.3);
    let (x, y) = runtime.find(key).unwrap_or_else(|| panic!("missing {key}"));
    runtime.pointer_down(x, y);
    runtime.pointer_up(x, y);
    runtime.frame(0.0);
}

fn key(runtime: &mut Runtime<UiState>, key: Key, command: bool) {
    runtime.key(KeyEvent {
        key,
        mods: Mods {
            cmd: command,
            ..Default::default()
        },
    });
    runtime.frame(0.0);
}

#[test]
fn desktop_sidebar_identifies_this_mac_and_preserves_paired_host_names() {
    let mut state = ready();
    state.host_name = "Aiden CLI".into();
    let mut runtime = runtime(state);
    let visible_text = |runtime: &Runtime<UiState>| {
        runtime
            .elements()
            .into_iter()
            .filter(|element| {
                !element.exiting && element.visible[2] > 0.0 && element.visible[3] > 0.0
            })
            .filter_map(|element| element.text)
            .collect::<Vec<_>>()
    };
    let texts = visible_text(&runtime);
    assert!(texts.iter().any(|text| text == "Aiden on this Mac"));
    assert!(!texts.iter().any(|text| text == "Aiden CLI"));
    assert_eq!(runtime.state.host_name, "Aiden CLI");

    runtime.state.host_mode = Some(HostMode::Remote);
    for name in ["Studio Mac", "Aiden CLI", ""] {
        runtime.state.host_name = name.into();
        runtime.invalidate();
        runtime.frame(0.0);
        let texts = visible_text(&runtime);
        assert!(texts.iter().any(|text| text
            == if name.is_empty() {
                "Connected to Aiden"
            } else {
                name
            }));
        assert!(!texts.iter().any(|text| text == "Aiden on this Mac"));
    }

    runtime.state.host_mode = Some(HostMode::Local);
    runtime.invalidate();
    runtime.frame(0.0);
    assert!(
        visible_text(&runtime)
            .iter()
            .any(|text| text == "Aiden on this Mac")
    );
}

#[test]
fn actual_settings_navigation_preserves_draft_and_rejects_hidden_editor_shortcuts() {
    let mut runtime = runtime(ready());
    click(&mut runtime, "composer-input");
    key(&mut runtime, Key::Text(" edited".into()), false);
    let draft = runtime.state.draft.text.clone();
    assert!(
        draft.contains(" edited"),
        "the real editor accepts text before Settings"
    );
    assert!(runtime.state.can_send());
    click(&mut runtime, "host-settings");
    assert!(runtime.find("local-host-settings").is_some());
    assert!(runtime.find("composer-input").is_none());
    assert!(!runtime.state.can_send());
    for (value, command) in [
        (Key::Text("hidden edit".into()), false),
        (Key::Enter, true),
        (Key::Text("n".into()), true),
        (Key::Text("r".into()), true),
    ] {
        key(&mut runtime, value, command);
        assert!(runtime.state.pending_actions.is_empty());
        assert_eq!(runtime.state.draft.text, draft);
    }
    click(&mut runtime, "desktop-return");
    assert!(runtime.find("composer-input").is_some());
    assert!(runtime.state.can_send());
    assert_eq!(runtime.state.draft.text, draft);
    assert_eq!(
        runtime.state.selected_workspace.as_deref(),
        Some("existing-workspace")
    );
    assert_eq!(
        runtime.state.selected_model.as_deref(),
        Some("fixture-model")
    );
    click(&mut runtime, "send");
    assert_eq!(runtime.state.pending_actions, vec![UiAction::Send]);
}

#[test]
fn native_folder_result_cannot_outlive_local_ready_connection_or_settings_cover() {
    for transition in ["failed", "disconnected", "remote", "settings"] {
        let mut runtime = runtime(ready());
        click(&mut runtime, "desktop-workspaces");
        click(&mut runtime, "desktop-picker-open-folder");
        assert_eq!(
            runtime.file_dialog().unwrap().0,
            rune::FileDialogKind::Folder
        );
        match transition {
            "failed" => runtime.state.local_host.phase = LocalHostPhase::Failed,
            "disconnected" => runtime.state.connected = false,
            "remote" => runtime.state.host_mode = Some(HostMode::Remote),
            "settings" => {
                assert!(runtime.state.open_desktop_settings());
            }
            _ => unreachable!(),
        }
        runtime
            .resolve_file_dialog(Some(std::path::PathBuf::from("/fixture/stale-project")))
            .unwrap();
        runtime.frame(0.0);
        assert!(
            runtime.state.pending_actions.is_empty(),
            "stale result after {transition}"
        );
        assert_eq!(
            runtime.state.workspace_path.text, "/fixture/original-path",
            "{transition}"
        );
        assert_eq!(
            runtime.state.selected_workspace.as_deref(),
            Some("existing-workspace")
        );
        assert_eq!(runtime.state.draft.text, "Preserve this draft 日本語");
        assert!(!runtime.state.desktop_folder_pending);
    }
}

#[test]
fn unresolved_run_blocks_project_and_send_while_busy_run_keeps_stop_available() {
    for (busy, pending) in [(true, false), (false, true), (true, true)] {
        let mut state = ready();
        state.busy = busy;
        state.run_state_pending = pending;
        let mut runtime = runtime(state);
        click(&mut runtime, "desktop-workspaces");
        assert!(runtime.find("desktop-workspace-dialog").is_none());
        assert!(runtime.file_dialog().is_none());
        assert!(runtime.state.pending_actions.is_empty());
        assert_eq!(
            runtime.state.selected_workspace.as_deref(),
            Some("existing-workspace")
        );
        assert_eq!(runtime.state.draft.text, "Preserve this draft 日本語");
        if busy {
            click(&mut runtime, "new-chat");
            key(&mut runtime, Key::Text("n".into()), true);
            assert!(runtime.state.pending_actions.is_empty());
            assert!(runtime.find("send").is_none());
            click(&mut runtime, "stop");
            assert_eq!(runtime.state.pending_actions, vec![UiAction::Stop]);
        } else {
            click(&mut runtime, "send");
            key(&mut runtime, Key::Enter, true);
            assert!(runtime.state.pending_actions.is_empty());
            // Deliberate New chat is the accepted escape from an unknown old run.
            click(&mut runtime, "new-chat");
            assert_eq!(runtime.state.pending_actions, vec![UiAction::NewChat]);
        }
    }
}
