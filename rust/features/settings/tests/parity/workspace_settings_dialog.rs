//! port-of: renderer/components/workspace-settings-dialog.test.tsx

use aiden_feature_settings::Look;
use aiden_feature_settings::workspace_settings::{
    WORKSPACE_MEMORY_OPEN_SETTINGS_KEY, WORKSPACE_MEMORY_SWITCH_KEY, WorkspaceMemoryHost, workspace_memory_field,
};
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use rune::{Cx, El, Tx, col};

use crate::{has_text, states};

struct DialogHost {
    open: bool,
    global_memory: bool,
    workspace_memory: bool,
    navigated: Option<SettingsSection>,
    dialog_state: DialogState,
    changing: bool,
}

impl WorkspaceMemoryHost for DialogHost {
    fn global_memory_enabled(&self) -> bool {
        self.global_memory
    }
    fn workspace_memory_enabled(&self) -> bool {
        self.workspace_memory
    }
    fn set_workspace_memory_enabled(&mut self, enabled: bool) {
        self.workspace_memory = enabled;
    }
    fn workspace_changing(&self) -> bool {
        self.changing
    }
    fn open_memory_settings(&mut self, _tx: &mut Tx) {
        self.navigated = Some(SettingsSection::Memory);
        self.open = false;
    }
}

fn mount_dialog(global_memory: bool, workspace_memory: bool) -> Harness<DialogHost> {
    fn view(s: &DialogHost, _cx: &mut Cx<DialogHost>) -> El {
        let look = Look::fallback(false);
        let mut root = col().w_full().h_full().fill(look.p.window_base);
        if s.open {
            root = root.child(dialog(
                DialogFrame {
                    key: "ws-dialog",
                    title: "Workspace settings",
                    description: None,
                    size: DialogSize::Wide,
                    layer: DialogLayer::Modal,
                    viewport: (1000.0, 800.0),
                },
                &s.dialog_state,
                workspace_memory_field(s, &look),
                None,
                |s: &mut DialogHost, _tx: &mut Tx| s.open = false,
                &look.m,
                &look.p,
                &look.t,
            ));
        }
        root
    }
    Harness::mount(
        DialogHost {
            open: true,
            global_memory,
            workspace_memory,
            navigated: None,
            dialog_state: DialogState::default(),
            changing: false,
        },
        view,
        (1000.0, 800.0),
        false,
    )
}

/// ts: with memory on in Settings, a workspace's Memory switch can be changed
#[test]
fn with_memory_on_in_settings_a_workspace_s_memory_switch_can_be_changed() {
    let h = mount_dialog(true, true);
    assert!(h.by_role("dialog", "Workspace settings").is_some());
    let toggle = h.by_role("switch", "Use memory in this workspace").expect("memory switch");
    assert!(states(&h, toggle.key()).iter().any(|s| s == "checked"));
    assert!(!states(&h, toggle.key()).iter().any(|s| s == "disabled"));
    assert!(!has_text(&h, "Memory is off in Settings"));
}

/// ts: with memory off in Settings, the workspace's choice is kept but locked, and Settings is one click away
#[test]
fn with_memory_off_in_settings_the_workspace_s_choice_is_kept_but_locked_and_settings_is_one_click_away() {
    let mut h = mount_dialog(false, false);
    assert!(h.by_role("dialog", "Workspace settings").is_some());
    let toggle = h.by_role("switch", "Use memory in this workspace").expect("memory switch");
    assert!(states(&h, toggle.key()).iter().any(|s| s == "disabled"));
    assert!(
        !states(&h, WORKSPACE_MEMORY_SWITCH_KEY).iter().any(|s| s == "checked"),
        "the workspace's own choice still shows"
    );
    assert!(has_text(&h, "Memory is off in Settings. This choice applies when it's back on."));

    assert!(h.click(WORKSPACE_MEMORY_OPEN_SETTINGS_KEY));
    h.settle();
    assert_eq!(h.state().navigated, Some(SettingsSection::Memory));
    assert!(h.by_role("dialog", "Workspace settings").is_none());
}

/// Rust-only: what works in the workspace stops before its memory changes, which takes seconds. main
/// shows the new choice at once and takes another press; here the switch waits for its answer.
#[test]
fn a_workspaces_memory_switch_waits_while_its_change_is_saved() {
    let mut h = mount_dialog(true, false);
    h.update(|s, _| s.changing = true);
    h.settle();
    assert!(states(&h, WORKSPACE_MEMORY_SWITCH_KEY).iter().any(|s| s == "disabled"));
    h.click(WORKSPACE_MEMORY_SWITCH_KEY);
    assert!(!h.state().workspace_memory);
}
