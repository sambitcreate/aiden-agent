//! Aiden Desktop entry and project presentation. Lifecycle and saved identity belong to root.
#[cfg(test)]
#[path = "ui_desktop_tests.rs"]
mod tests;
use super::{HostMode, LocalHostPhase, LocalOperation, UiAction, UiState, body, caption};
use crate::theme::{
    self, BODY, CHAT_WIDTH, HEADING, RADIUS_CARD, SPACE_LG, SPACE_MD, SPACE_SM, SPACE_XL,
};
use rune::{El, ScrollSpec, Tx, col, el, row, text};
use rune_kit::{Button, ButtonVariant, ControlSize, Kit, TextInput};

pub(super) fn connect_other_host(s: &mut UiState) {
    if s.desktop_mode
        && matches!(s.host_mode, None | Some(HostMode::Local))
        && !s.connected
        && !s.local_host.owned
        && matches!(
            s.local_host.phase,
            LocalHostPhase::Stopped | LocalHostPhase::Failed
        )
        && s.onboarding.is_none()
        && s.auth_flow.is_none()
        && s.auth_prompt.is_none()
    {
        s.settings_open = false;
        s.dispatch(UiAction::ChooseHostMode(HostMode::Remote));
    }
}

pub fn startup(s: &UiState, k: &Kit) -> El {
    let (title, detail, waiting) = match s.local_host.phase {
        LocalHostPhase::Failed => (
            "Aiden couldn't open",
            "Try again, or open connection settings for more details.",
            false,
        ),
        LocalHostPhase::Stopped => (
            "Aiden is closed",
            "Open Aiden to return to your work.",
            false,
        ),
        LocalHostPhase::Stopping => ("Closing Aiden…", "Finishing the current connection.", true),
        _ => (
            "Opening Aiden…",
            "Your conversations and workspace will appear here.",
            true,
        ),
    };
    let mut content = col()
        .w_full()
        .max_w(480.0)
        .gap(SPACE_LG)
        .child(super::onboarding::brand(s, 56.0))
        .child(text(title).font(HEADING).color(k.c.text_base).wrap())
        .child(body(detail, k));
    if waiting {
        content = content.child(
            caption("Please wait…", k)
                .role("status")
                .key("desktop-startup-status"),
        );
    } else {
        content = content.child(super::button(
            if s.local_host.phase == LocalHostPhase::Failed {
                "Try again"
            } else {
                "Open Aiden"
            },
            "desktop-retry-startup",
            UiAction::StartLocalHost,
            !s.local_host.owned && !s.loading,
            true,
            k,
        ));
    }
    content = content.child(
        Button::new("Connection settings")
            .variant(ButtonVariant::Ghost)
            .on_press(|s: &mut UiState| {
                s.open_desktop_settings();
            })
            .build(k)
            .key("desktop-settings"),
    );
    if matches!(
        s.local_host.phase,
        LocalHostPhase::Stopped | LocalHostPhase::Failed
    ) && !s.local_host.owned
    {
        content = content.child(
            Button::new("Connect to another Aiden host…")
                .variant(ButtonVariant::Ghost)
                .on_press(connect_other_host)
                .build(k)
                .key("desktop-connect-host"),
        );
    }
    col()
        .key("desktop-startup")
        .role("region")
        .label("Opening Aiden")
        .w_full()
        .h_full()
        .padding(SPACE_XL)
        .center()
        .child(content)
}

pub(super) fn navigation_ready(s: &UiState) -> bool {
    s.desktop_mode
        && s.host_mode == Some(HostMode::Local)
        && s.local_host.phase == LocalHostPhase::Ready
        && s.connected
        && s.onboarding.is_none()
        && !s.settings_open
        && !s.loading
        && !s.busy
        && !s.run_state_pending
        && s.auth_flow.is_none()
        && s.auth_prompt.is_none()
        && s.pending_question.is_none()
        && s.local_host.operation == LocalOperation::Idle
        && !s.desktop_folder_pending
}

pub fn is_welcome(s: &UiState) -> bool {
    s.desktop_mode
        && s.host_mode == Some(HostMode::Local)
        && s.messages.is_empty()
        && s.approvals.is_empty()
        && s.pending_question.is_none()
        && s.question_recaps.is_empty()
        && !s.busy
        && !s.loading
        && !s.run_state_pending
}

pub fn workspace_button(s: &UiState, k: &Kit) -> El {
    let label = s
        .workspaces
        .iter()
        .find(|w| Some(&w.id) == s.selected_workspace.as_ref())
        .map(|w| w.name.as_str())
        .unwrap_or("Choose a workspace");
    Button::new(label)
        .variant(ButtonVariant::Ghost)
        .control_size(ControlSize::Large)
        .disabled(!navigation_ready(s))
        .on_press(|s: &mut UiState| {
            s.open_desktop_workspace_picker();
        })
        .build(k)
        .max_w(220.0)
        .shrink()
        .key("desktop-workspaces")
        .label("Choose a workspace")
}

pub fn open_folder(s: &mut UiState, tx: &mut Tx) {
    if !navigation_ready(s) || s.desktop_folder_pending {
        return;
    }
    s.desktop_workspace_picker_open = false;
    s.desktop_folder_request = s.desktop_folder_request.wrapping_add(1);
    let request = s.desktop_folder_request;
    s.desktop_folder_pending = true;
    s.desktop_workspace_error = None;
    tx.open_folder(
        rune::FileDialogOptions {
            title: "Open a workspace".into(),
            ..Default::default()
        },
        move |s: &mut UiState, result, _| {
            if request != s.desktop_folder_request {
                return;
            }
            s.desktop_folder_pending = false;
            if !navigation_ready(s) {
                return;
            }
            match result {
                Ok(Some(path)) => {
                    s.workspace_path
                        .replace_text(path.to_string_lossy().into_owned());
                    s.dispatch(UiAction::AddLocalWorkspace);
                }
                Ok(None) => {}
                Err(_) => {
                    s.desktop_workspace_error =
                        Some("The folder picker couldn't open. Try again.".into())
                }
            }
        },
    );
}

fn folder_button(s: &UiState, key: &str, k: &Kit) -> El {
    theme::action_surface(
        Button::new(if s.desktop_folder_pending {
            "Choosing folder…"
        } else if s.local_host.operation == LocalOperation::AddingWorkspace {
            "Opening folder…"
        } else {
            "Open folder…"
        })
        .variant(ButtonVariant::Submit)
        .control_size(ControlSize::ExtraLarge)
        .disabled(!navigation_ready(s) || s.desktop_folder_pending)
        .on_press_tx(open_folder)
        .build(k),
    )
    .key(key)
}

pub fn welcome(s: &UiState, k: &Kit) -> El {
    let workspace = s
        .workspaces
        .iter()
        .find(|w| Some(&w.id) == s.selected_workspace.as_ref());
    let title = workspace
        .map(|w| format!("What should we build in {}?", w.name))
        .unwrap_or_else(|| "What would you like to work on?".into());
    let mut content = col().w_full().max_w(CHAT_WIDTH).gap(SPACE_LG).child(
        text(title)
            .font(BODY)
            .color(k.c.text_base)
            .wrap()
            .self_center(),
    );
    if workspace.is_none() {
        content=content.child(row().w_full().flex_wrap().gap(SPACE_SM).center()
            .child(folder_button(s,"desktop-open-folder",k))
            .child(Button::new("Choose a workspace").variant(ButtonVariant::Ghost).control_size(ControlSize::ExtraLarge)
                .disabled(!navigation_ready(s)).on_press(|s: &mut UiState| {s.open_desktop_workspace_picker();})
                .build(k).key("desktop-choose-workspace")))
            .child(caption("Choose a folder or an existing workspace before sending. Your draft stays here.",k).self_center());
    }
    if s.models.is_empty() {
        content = content.child(
            row()
                .w_full()
                .flex_wrap()
                .gap(SPACE_SM)
                .center()
                .child(caption(
                    "Connect a provider in Settings to choose a model.",
                    k,
                ))
                .child(
                    Button::new("Settings")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut UiState| {
                            s.open_desktop_settings();
                        })
                        .build(k)
                        .key("desktop-provider-settings"),
                ),
        );
    }
    if let Some(error) = s
        .desktop_workspace_error
        .as_ref()
        .or(s.local_host.error.as_ref())
    {
        content = content.child(super::notice(error, true, k).key("desktop-workspace-error"));
    }
    col()
        .key("desktop-welcome")
        .role("region")
        .label("New chat")
        .w_full()
        .pt(SPACE_LG)
        .child(content)
}

pub fn project_picker(s: &UiState, k: &Kit, overlays: &mut Vec<El>) {
    if !s.desktop_workspace_picker_open
        || !s.desktop_mode
        || s.onboarding.is_some()
        || s.settings_open
    {
        return;
    }
    let query = s.desktop_workspace_search.text.trim().to_lowercase();
    let input = theme::input_kit(k);
    let search = TextInput::new(&s.desktop_workspace_search)
        .plain()
        .width(None)
        .placeholder("Search workspaces")
        .on_edit(|s: &mut UiState| {
            if s.desktop_workspace_picker_open && navigation_ready(s) {
                &mut s.desktop_workspace_search
            } else {
                &mut s.composer_rejected_edit
            }
        })
        .build(&input)
        .label("Search workspaces")
        .key("desktop-workspace-search");
    let mut choices = col().w_full().gap(SPACE_SM);
    let mut found = false;
    for workspace in s.workspaces.iter().filter(|w| {
        query.is_empty()
            || w.name.to_lowercase().contains(&query)
            || w.path.to_lowercase().contains(&query)
    }) {
        found = true;
        let id = workspace.id.clone();
        choices = choices.child(
            col()
                .key(format!("desktop-workspace-{}", workspace.id))
                .role("button")
                .label(format!("Open {}", workspace.name))
                .focusable(navigation_ready(s))
                .focus_ring(2.0, 2.0, k.c.border_focus)
                .w_full()
                .padding(SPACE_MD)
                .gap(4.0)
                .radius(RADIUS_CARD)
                .hover(k.c.hover)
                .on_press(move |s: &mut UiState| {
                    if navigation_ready(s)
                        && s.desktop_workspace_picker_open
                        && s.workspaces.iter().any(|w| w.id == id)
                    {
                        s.desktop_workspace_picker_open = false;
                        s.dispatch(UiAction::SelectWorkspace(id.clone()));
                    }
                })
                .child(text(&workspace.name).font(BODY).color(k.c.text_base).wrap())
                .child(caption(&workspace.path, k).wrap()),
        );
    }
    if !found {
        choices = choices.child(caption(
            if s.workspaces.is_empty() {
                "Open a folder to add your first workspace."
            } else {
                "No workspace matches your search."
            },
            k,
        ));
    }
    let panel = col()
        .key("desktop-workspace-dialog")
        .role("dialog")
        .label("Choose a workspace")
        .focus_return("desktop-workspaces")
        .w_full()
        .max_w(480.0)
        .h(440.0)
        .padding(SPACE_XL)
        .gap(SPACE_LG)
        .radius(RADIUS_CARD)
        .fill(k.c.bg_base)
        .child(
            row()
                .w_full()
                .items_center()
                .child(
                    text("Choose a workspace")
                        .font(HEADING)
                        .color(k.c.text_base),
                )
                .child(el().grow(1.0))
                .child(
                    Button::new("Close")
                        .variant(ButtonVariant::Ghost)
                        .on_press(|s: &mut UiState| s.desktop_workspace_picker_open = false)
                        .build(k)
                        .key("desktop-close-workspaces"),
                ),
        )
        .child(search)
        .child(
            col()
                .w_full()
                .grow(1.0)
                .shrink()
                .min_h(0.0)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(choices),
        )
        .child(folder_button(s, "desktop-picker-open-folder", k))
        .modal(true, |s: &mut UiState| {
            s.desktop_workspace_picker_open = false
        })
        .modal_click_outside(true);
    overlays.push(
        el().key("desktop-project-scrim")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .fill(k.c.scrim)
            .a11y_hidden(),
    );
    overlays.push(
        el().key("desktop-project-layer")
            .absolute(0.0, 0.0)
            .w_full()
            .h_full()
            .padding(SPACE_LG)
            .center()
            .child(panel),
    );
}

#[cfg(test)]
mod flow_tests {
    use super::super::{ModelRow, WorkspaceRow};
    use super::*;
    use rune::{Env, Key, KeyEvent, Mods, Runtime};

    fn ready() -> UiState {
        let mut s = UiState::default();
        s.desktop_mode = true;
        s.reduced_motion = true;
        s.host_mode = Some(HostMode::Local);
        s.local_host.phase = LocalHostPhase::Ready;
        s.local_host.owned = true;
        s.connected = true;
        assert!(s.show_desktop_conversations());
        s
    }
    fn runtime(s: UiState, size: (f32, f32)) -> Runtime<UiState> {
        super::super::onboarding::prepare_assets().unwrap();
        let mut rt = Runtime::new(s, super::super::view, size, Env::new(false, 1.0));
        rt.frame(0.0);
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
        rt
    }
    fn click(rt: &mut Runtime<UiState>, key: &str) {
        rt.frame(0.3);
        let (x, y) = rt.find(key).unwrap_or_else(|| panic!("missing{key}"));
        rt.pointer_down(x, y);
        rt.pointer_up(x, y);
        rt.frame(0.0);
    }
    fn key(rt: &mut Runtime<UiState>, key: Key) {
        rt.key(KeyEvent {
            key,
            mods: Mods::default(),
        });
        rt.frame(0.0);
    }
    fn type_draft(rt: &mut Runtime<UiState>, value: &str) {
        click(rt, "composer-input");
        key(rt, Key::Text(value.into()));
    }
    fn admit_project(rt: &mut Runtime<UiState>) {
        rt.state.workspaces = vec![WorkspaceRow {
            id: "acknowledged-project".into(),
            name: "Project Atlas".into(),
            path: "/fixture/atlas".into(),
        }];
        rt.state.models = vec![ModelRow {
            id: "fixture-model".into(),
            name: "Fixture model".into(),
            provider: "Fixture provider".into(),
        }];
        rt.state.selected_workspace = Some("acknowledged-project".into());
        rt.state.selected_model = Some("fixture-model".into());
        rt.state.local_host.operation = LocalOperation::Idle;
        rt.state.show_desktop_conversations();
        rt.invalidate();
        rt.frame(0.0);
        rt.settle_all();
        rt.frame(0.0);
    }

    #[test]
    fn startup_is_app_presentation_without_host_choice_or_implicit_start_actions() {
        let mut s = UiState::default();
        s.desktop_mode = true;
        s.host_mode = Some(HostMode::Local);
        s.local_host.phase = LocalHostPhase::Starting;
        let mut rt = runtime(s, (1200.0, 800.0));
        rt.frame(1.0);
        assert!(rt.find("desktop-startup").is_some());
        assert!(rt.find("choose-local").is_none());
        assert!(rt.find("start-local-host").is_none());
        assert!(
            rt.state.pending_actions.is_empty(),
            "controller, not presentation, owns automatic startup"
        );
        assert!(rt.find("desktop-connect-host").is_none());
    }

    #[test]
    fn startup_failure_retry_waits_for_root_instead_of_marking_ready() {
        let mut s = UiState::default();
        s.desktop_mode = true;
        s.host_mode = Some(HostMode::Local);
        s.local_host.phase = LocalHostPhase::Failed;
        let mut rt = runtime(s, (680.0, 560.0));
        click(&mut rt, "desktop-retry-startup");
        assert_eq!(rt.state.pending_actions, vec![UiAction::StartLocalHost]);
        assert_eq!(rt.state.local_host.phase, LocalHostPhase::Failed);
        assert!(!rt.state.connected);
    }

    #[test]
    fn ready_app_opens_without_workspace_or_model_but_cannot_send() {
        let mut rt = runtime(ready(), (1200.0, 800.0));
        assert!(rt.find("desktop-welcome").is_some());
        assert!(rt.find("local-host-settings").is_none());
        type_draft(&mut rt, "Keep this first thought");
        assert_eq!(rt.state.draft.text, "Keep this first thought");
        click(&mut rt, "send");
        assert!(rt.state.pending_actions.is_empty());
        assert!(!rt.state.can_send());
        assert!(rt.state.selected_workspace.is_none() && rt.state.selected_model.is_none());
    }

    #[test]
    fn advanced_remote_exit_from_stopped_settings_admits_the_connected_conversation() {
        for phase in [LocalHostPhase::Stopped, LocalHostPhase::Failed] {
            let mut rt = runtime(ready(), (1200.0, 800.0));
            admit_project(&mut rt);
            type_draft(&mut rt, "Continue on my other host");
            click(&mut rt, "host-settings");
            rt.state.connected = false;
            rt.state.local_host.phase = phase;
            rt.state.local_host.owned = false;
            rt.invalidate();
            rt.frame(0.0);
            click(&mut rt, "choose-another-host");
            // The legacy chooser path also reaches Remote before the regression fix.
            if rt.find("choose-remote").is_some() {
                click(&mut rt, "choose-remote");
            }
            assert_eq!(
                rt.state.pending_actions,
                vec![UiAction::ChooseHostMode(HostMode::Remote)]
            );
            rt.state.pending_actions.clear();
            // Only the controller's acknowledged connection makes the remote shell usable.
            rt.state.host_mode = Some(HostMode::Remote);
            rt.state.connected = true;
            rt.invalidate();
            rt.frame(0.0);
            assert!(
                rt.find("composer-input").is_some(),
                "Remote must not retain the local Settings cover"
            );
            assert!(rt.state.conversation_interactive());
            assert_eq!(rt.state.draft.text, "Continue on my other host");
            click(&mut rt, "send");
            assert_eq!(rt.state.pending_actions, vec![UiAction::Send]);
        }
    }

    #[test]
    fn native_folder_cancel_preserves_draft_and_picker_selection_requests_only_add() {
        let mut rt = runtime(ready(), (1200.0, 800.0));
        type_draft(&mut rt, "Draft before choosing a folder");
        click(&mut rt, "desktop-workspaces");
        click(&mut rt, "desktop-picker-open-folder");
        assert_eq!(rt.file_dialog().unwrap().0, rune::FileDialogKind::Folder);
        rt.resolve_file_dialog(None).unwrap();
        rt.frame(0.0);
        assert!(rt.state.pending_actions.is_empty());
        assert!(rt.state.selected_workspace.is_none());
        assert_eq!(rt.state.draft.text, "Draft before choosing a folder");
        click(&mut rt, "desktop-open-folder");
        rt.resolve_file_dialog(Some(std::path::PathBuf::from("/fixture/chosen-project")))
            .unwrap();
        rt.frame(0.0);
        assert_eq!(rt.state.pending_actions, vec![UiAction::AddLocalWorkspace]);
        assert_eq!(rt.state.workspace_path.text, "/fixture/chosen-project");
        assert!(
            rt.state.selected_workspace.is_none(),
            "only root's exact ack may adopt the new workspace"
        );
        assert_eq!(rt.state.draft.text, "Draft before choosing a folder");
        rt.state.pending_actions.clear();
        admit_project(&mut rt);
        click(&mut rt, "send");
        assert_eq!(rt.state.pending_actions, vec![UiAction::Send]);
        assert_eq!(
            rt.state.selected_workspace.as_deref(),
            Some("acknowledged-project")
        );
        assert_eq!(rt.state.draft.text, "Draft before choosing a folder");
    }

    #[test]
    fn duplicate_workspace_names_use_acknowledged_ids_and_searchable_paths() {
        let mut s = ready();
        s.workspaces = vec![
            WorkspaceRow {
                id: "first".into(),
                name: "Same name".into(),
                path: "/fixture/first".into(),
            },
            WorkspaceRow {
                id: "second".into(),
                name: "Same name".into(),
                path: "/fixture/second".into(),
            },
        ];
        let mut rt = runtime(s, (1200.0, 800.0));
        click(&mut rt, "desktop-workspaces");
        click(&mut rt, "desktop-workspace-search");
        key(&mut rt, Key::Text("second".into()));
        assert!(rt.find("desktop-workspace-first").is_none());
        click(&mut rt, "desktop-workspace-second");
        assert_eq!(
            rt.state.pending_actions,
            vec![UiAction::SelectWorkspace("second".into())]
        );
        assert!(rt.state.selected_workspace.is_none());
    }

    #[test]
    fn settings_cover_rejects_retained_editor_and_chat_actions_and_can_return_without_route_ids() {
        let mut rt = runtime(ready(), (1200.0, 800.0));
        type_draft(&mut rt, "Visible draft");
        assert!(rt.state.open_desktop_settings());
        rt.key(KeyEvent {
            key: Key::Text("hidden edit".into()),
            mods: Mods::default(),
        });
        rt.frame(0.0);
        assert_eq!(rt.state.draft.text, "Visible draft");
        assert!(!rt.state.conversation_interactive());
        for action in [
            UiAction::NewChat,
            UiAction::Send,
            UiAction::SelectWorkspace("stale".into()),
        ] {
            rt.state.dispatch(action);
        }
        assert!(rt.state.pending_actions.is_empty());
        click(&mut rt, "desktop-return");
        assert!(rt.find("desktop-welcome").is_some());
        assert!(rt.state.selected_workspace.is_none() && rt.state.selected_model.is_none());
        admit_project(&mut rt);
        click(&mut rt, "host-settings");
        assert!(
            rt.find("open-local-conversations").is_none(),
            "Desktop Settings uses its working Back to Aiden control"
        );
        click(&mut rt, "desktop-return");
        assert!(rt.find("composer-input").is_some());
        assert_eq!(
            rt.state.selected_workspace.as_deref(),
            Some("acknowledged-project")
        );
    }

    #[test]
    fn stale_folder_result_after_busy_transition_cannot_create_workspace() {
        let mut rt = runtime(ready(), (1200.0, 800.0));
        click(&mut rt, "desktop-open-folder");
        rt.state.busy = true;
        rt.resolve_file_dialog(Some(std::path::PathBuf::from("/fixture/stale-folder")))
            .unwrap();
        rt.frame(0.0);
        assert!(rt.state.pending_actions.is_empty());
        assert!(rt.state.workspace_path.text.is_empty());
        assert!(!rt.state.desktop_folder_pending);
    }

    #[test]
    fn project_dialog_escape_restores_visible_trigger_without_consuming_draft() {
        let mut rt = runtime(ready(), (680.0, 560.0));
        type_draft(&mut rt, "Keep after escape");
        click(&mut rt, "desktop-workspaces");
        assert!(rt.find("desktop-workspace-dialog").is_some());
        key(&mut rt, Key::Escape);
        rt.settle_all();
        rt.frame(0.0);
        assert!(rt.find("desktop-workspace-dialog").is_none());
        assert_eq!(rt.state.draft.text, "Keep after escape");
        assert!(rt.state.pending_actions.is_empty());
    }

    #[test]
    fn empty_and_populated_workspace_states_keep_bottom_composer_visible_at_actual_minimum() {
        for dark in [false, true] {
            for project in [false, true] {
                let mut s = ready();
                s.dark = Some(dark);
                let mut rt = runtime(s, (680.0, 560.0));
                if project {
                    admit_project(&mut rt);
                }
                let nodes = rt.elements();
                let composer = nodes
                    .iter()
                    .find(|e| e.key.as_deref() == Some("composer"))
                    .unwrap();
                let send = nodes
                    .iter()
                    .find(|e| e.key.as_deref() == Some("send"))
                    .unwrap();
                assert!(
                    composer.rect[1] > 280.0,
                    "empty Desktop composer stays in bottom footer, not central hero"
                );
                assert!(
                    send.rect[0] >= 0.0
                        && send.rect[1] >= 0.0
                        && send.rect[0] + send.rect[2] <= 680.0
                        && send.rect[1] + send.rect[3] <= 560.0
                );
                assert!(rt.find("desktop-workspaces").is_some());
            }
        }
    }
}
