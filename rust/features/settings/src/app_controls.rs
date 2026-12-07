//! Settings → Approvals → Controls in chat (`renderer/components/settings/app-control-settings.tsx`).

use aiden_core::Platform;
use aiden_json::json;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::components::field::{SelectSize, select_trigger};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::components::settings::FieldLayout;
use aiden_ui::focus::FocusExt;
use rune::{El, col, row, text};

use crate::Look;
use crate::host::SettingsHost;
use crate::widgets::{field, settings_group};

/// Element key for the "Agent app actions" policy combobox.
pub const POLICY_TRIGGER_KEY: &str = "app-controls-policy-trigger";
/// Element key for the "Paired-device chat controls" switch.
pub const REMOTE_SWITCH_KEY: &str = "app-controls-remote-switch";
/// Element key for the confirmation dialog.
pub const CONFIRM_DIALOG_KEY: &str = "app-controls-confirm-dialog";
/// Element key for the confirmation primary button ("Allow chat controls").
pub const CONFIRM_ALLOW_KEY: &str = "app-controls-confirm-allow";
/// Element key for the confirmation cancel button.
pub const CONFIRM_CANCEL_KEY: &str = "app-controls-confirm-cancel";

/// Policy options in `app-control-settings.tsx`.
const POLICIES: [(&str, &str); 3] = [("disabled", "Disabled"), ("ask", "Ask every time"), ("safe", "Safe controls")];

/// Local UI state for `AppControlSettings`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppControlSettingsUi {
    pub policy_open: bool,
    pub confirm_open: bool,
    pub confirm_dialog: DialogState,
    pub busy: bool,
    pub error: Option<String>,
}

/// `resolveAppControlPolicy(settings)`: defaults to `"safe"` when unset or unknown.
pub fn resolve_app_control_policy(raw: Option<&str>) -> &'static str {
    match raw {
        Some("disabled") => "disabled",
        Some("ask") => "ask",
        _ => "safe",
    }
}

fn local_computer_noun(platform: Platform) -> &'static str {
    match platform {
        Platform::MacOs => "Mac",
        Platform::Linux | Platform::Other => "computer",
    }
}

fn policy_label(value: &str) -> &'static str {
    POLICIES.iter().find_map(|(v, label)| (*v == value).then_some(*label)).unwrap_or("Safe controls")
}

fn current_policy<H: SettingsHost>(host: &H) -> &'static str {
    let raw = host.app_settings().and_then(|s| s.extra.get("appControlPolicy")).and_then(aiden_json::Value::as_str);
    resolve_app_control_policy(raw)
}

fn current_remote<H: SettingsHost>(host: &H) -> bool {
    host.app_settings().and_then(|s| s.extra.get("remoteAppControlsEnabled")).and_then(aiden_json::Value::as_bool)
        == Some(true)
}

fn save_patch<H: SettingsHost>(host: &mut H, patch: aiden_json::Value) {
    host.settings_ui_mut().app_controls.busy = true;
    host.settings_ui_mut().app_controls.error = None;
    if host.save_settings(&patch).is_err() {
        host.settings_ui_mut().app_controls.error = Some("App-control settings could not be saved.".to_owned());
    }
    host.settings_ui_mut().app_controls.busy = false;
}

/// Renders the `AppControlSettings` section (`Settings → Approvals → Controls in chat`).
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = &host.settings_ui().app_controls;
    let ready = host.app_settings().is_some();
    let disabled = !ready || ui.busy;
    let policy = current_policy(host);
    let remote = current_remote(host);
    let computer = local_computer_noun(host.platform());

    // `<SelectTrigger size="small" aria-label="Agent app actions">`.
    let trigger = select_trigger(
        POLICY_TRIGGER_KEY,
        "Agent app actions",
        policy_label(policy),
        ui.policy_open && !disabled,
        (SelectSize::Small, disabled),
        |s: &mut H| {
            s.settings_ui_mut().app_controls.policy_open = !s.settings_ui().app_controls.policy_open;
        },
        p,
        t,
    );

    let mut policy_col = col().w_full().child(field(
        "app-controls-policy-row",
        "Agent app actions",
        Some(
            "Safe controls permits reversible presentation changes and turning features off. Enablement requires your foreground choice. Workspace file access grants no app authority.",
        ),
        trigger,
        FieldLayout::Trailing,
        look,
    ));

    if ui.policy_open && !disabled {
        let mut opts = col()
            .key("app-controls-policy-listbox")
            .role("listbox")
            .label("Agent app actions")
            .focus_group()
            .gap(2.0)
            .padding(4.0)
            .mx(16.0)
            .mb(8.0)
            .radius(RADII.menu)
            .fill(p.popover);
        for (value, label) in POLICIES {
            let selected = value == policy;
            let mut opt = row()
                .key(format!("app-controls-policy-opt-{value}"))
                .role("option")
                .label(label)
                .focus_selected(selected)
                .focusable(true)
                .focus_default(p)
                .px(10.0)
                .py(6.0)
                .radius(RADII.control)
                .hover_fill(p.list_hover)
                .on_press(move |s: &mut H| {
                    s.settings_ui_mut().app_controls.policy_open = false;
                    save_patch(s, json!({ "appControlPolicy": value }));
                })
                .child(text(label).font(t.small).color(p.text));
            if selected {
                opt = opt.fill(p.list_selection);
            }
            opts = opts.child(opt);
        }
        policy_col = policy_col.child(opts);
    }

    let remote_desc = format!(
        "Allow paired clients to request access to supported settings on this {computer} through chat. A phone's own appearance stays separate."
    );
    let mut remote_sw = switch(
        REMOTE_SWITCH_KEY,
        "Paired-device chat controls",
        remote,
        move |s: &mut H| {
            if disabled {
                return;
            }
            if !remote {
                let ui = &mut s.settings_ui_mut().app_controls;
                ui.confirm_open = true;
                ui.confirm_dialog = DialogState::default();
            } else {
                save_patch(s, json!({ "remoteAppControlsEnabled": false }));
            }
        },
        p,
    );
    if disabled {
        remote_sw = remote_sw.opacity(aiden_ui::components::DISABLED_OPACITY).disabled(true);
    }

    let remote_row = field(
        "app-controls-remote-row",
        "Paired-device chat controls",
        Some(&remote_desc),
        remote_sw,
        FieldLayout::Trailing,
        look,
    );

    let mut content = col().key("app-controls-settings-page").w_full().child(settings_group(
        "app-controls-fieldset",
        "",
        None,
        vec![policy_col, remote_row],
        look,
    ));

    if let Some(err) = ui.error.as_deref() {
        content = content.child(
            row()
                .key("app-controls-error")
                .role("alert")
                .items_center()
                .gap(8.0)
                .mb(28.0)
                .child(text(err.to_owned()).font(t.small).color(p.status(aiden_ui::pal::Tone::Red).ink))
                .child(
                    Button::<H>::new("app-controls-retry", "Retry")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(|s: &mut H, _| {
                            s.settings_ui_mut().app_controls.error = None;
                        })
                        .build(p, t),
                ),
        );
    }

    content
}

/// Modal confirmation dialog for enabling paired-device chat controls.
pub fn overlays<H: SettingsHost + 'static>(host: &H, look: &Look) -> Vec<El> {
    let ui = &host.settings_ui().app_controls;
    if !ui.confirm_open {
        return Vec::new();
    }
    let (p, t, m) = (&look.p, &look.t, &look.m);
    let computer = local_computer_noun(host.platform());
    let description = format!(
        "Paired clients may request access to theme, chat width, Memory, Web Search and Skills controls on this {computer}. Their pairing and workspace grants, app policy and existing setup requirements still apply. This does not allow credentials, terminal access or arbitrary app administration."
    );
    let footer = row()
        .w_full()
        .justify_end()
        .gap(8.0)
        .child(
            Button::<H>::new(CONFIRM_CANCEL_KEY, "Cancel")
                .size(Size::Small)
                .variant(Variant::Filled)
                .on_press(|s: &mut H, _| {
                    s.settings_ui_mut().app_controls.confirm_open = false;
                })
                .build(p, t),
        )
        .child(
            Button::<H>::new(CONFIRM_ALLOW_KEY, "Allow chat controls")
                .size(Size::Small)
                .variant(Variant::Accent)
                .on_press(|s: &mut H, _| {
                    s.settings_ui_mut().app_controls.confirm_open = false;
                    save_patch(s, json!({ "remoteAppControlsEnabled": true }));
                })
                .build(p, t),
        );

    vec![dialog(
        DialogFrame {
            key: CONFIRM_DIALOG_KEY,
            title: "Allow paired-device chat controls?",
            description: Some(&description),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: (host.viewport_width(), host.settings_viewport_height()),
        },
        &ui.confirm_dialog,
        col(),
        Some(footer),
        |s: &mut H, _| {
            s.settings_ui_mut().app_controls.confirm_open = false;
        },
        m,
        p,
        t,
    )]
}
