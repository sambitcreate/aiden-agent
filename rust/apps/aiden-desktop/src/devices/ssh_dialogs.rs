//! The SSH host dialogs of Settings → Simulator: the editor and Remove
//! (`renderer/components/settings/simulator-ssh-hosts.tsx`).

use aiden_devices::shared::device_ssh_hosts::{DeviceHostCheck, validate_ssh_device_host_draft};
use aiden_feature_devices::{DevicesCommand, DevicesHost, ssh_host_editor_form};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, SubmitOnEnter, dialog_footer_explained,
    dialog_submitting,
};
use rune::{El, Tx, col};

use super::{Confirmation, confirmation};
use crate::app::App;
use crate::hosts::kit;

/// Settings → Simulator's SSH host editor and Remove confirmation, for the window's top layer.
pub fn ssh_host_dialogs(s: &App) -> Vec<El> {
    let editor = &s.devices.ui.ssh_editor;
    let mut out = Vec::new();
    if editor.open {
        out.push(ssh_host_editor_dialog(s));
    }
    if let Some(host_id) = editor.remove_confirm.clone() {
        let label = s
            .devices
            .ssh_hosts
            .iter()
            .find(|h| h.config.id == host_id)
            .map_or_else(|| host_id.clone(), |h| h.config.label.clone());
        let copy = Confirmation {
            key: "ssh-remove",
            title: &format!("Remove {label}?"),
            description: "Aiden disconnects, stops the helpers it started on the host, and forgets it. Helpers installed on the host stay there.",
            confirm_label: "Remove host",
            busy: editor.saving,
            error: editor.error.as_deref(),
            opener: &format!("ssh-more-{host_id}"),
        };
        out.push(confirmation(
            s,
            &copy,
            |s| {
                s.devices.ui.ssh_editor.remove_confirm = None;
                s.devices.ui.ssh_editor.error = None;
            },
            move |s, tx| s.on_device_command(DevicesCommand::RemoveSshHost { host_id: host_id.clone() }, tx),
        ));
    }
    out
}

/// The SSH host dialog's Save: a draft that is not valid shows its problems instead.
fn save_ssh_host(s: &mut App, tx: &mut Tx) {
    s.devices.ui.ssh_editor.save_attempted = true;
    let draft = s.devices.ui.ssh_editor.draft();
    if validate_ssh_device_host_draft(&draft).is_ok() {
        s.on_device_command(DevicesCommand::SaveSshHost { draft }, tx);
    }
}

fn ssh_host_editor_dialog(s: &App) -> El {
    let (p, t, m) = kit(s);
    let title = if s.devices.ui.ssh_editor.editing_id.is_none() { "Add SSH host" } else { "Edit SSH host" };
    let mut state = DialogState::new();
    state.open = true;
    let editor = &s.devices.ui.ssh_editor;
    state.busy = editor.saving;
    let check = editor.checks.get(editor.editing_id.as_deref().unwrap_or_default());
    let testing = matches!(check, Some(DeviceHostCheck::Pending));
    let footer = dialog_footer_explained(
        DialogActions::<App> {
            key: "ssh-editor",
            cancel_label: None,
            confirm_label: Some("Save host"),
            confirm_hidden: false,
            confirm_disabled: testing,
            confirm_destructive: false,
            on_cancel: Box::new(|s, _tx| s.devices.ui.ssh_editor = Default::default()),
            on_confirm: Box::new(save_ssh_host),
        },
        testing.then_some("Wait for the connection test to finish."),
        &state,
        &p,
        &t,
    );
    dialog_submitting::<App>(
        (!testing).then(|| SubmitOnEnter::new(save_ssh_host)),
        None,
        DialogFrame {
            key: "ssh-host-dialog",
            title,
            description: Some(aiden_feature_devices::settings::SSH_HOST_DIALOG_DESCRIPTION),
            size: DialogSize::Default,
            layer: DialogLayer::Modal,
            viewport: s.viewport(),
        },
        &state,
        col().key("ssh-host-dialog-body").w_full().gap(12.0).child(ssh_host_editor_form::<App>(s)),
        Some(footer),
        |s: &mut App, _tx| s.devices.ui.ssh_editor = Default::default(),
        &m,
        &p,
        &t,
    )
}
