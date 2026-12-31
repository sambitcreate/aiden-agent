//! What a person asks of the Computer Use helper. Starting it and asking macOS takes seconds, so
//! the host does it away from the window and hands the answer to [`finish`]; the page and the chat's
//! card draw what is under way (`renderer/components/settings/computer-use-settings.tsx`,
//! `renderer/hooks/use-computer-use-readiness.ts`).

use aiden_computer_use::platform::{ComputerUseState, ComputerUseStatus};

use super::{ComputerUseRefreshEvent, reduce_computer_use_refresh_state};
use crate::SettingsHost;

/// One thing asked of Computer Use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputerUseWork {
    /// `computerUse:setEnabled(enabled)`.
    SetEnabled(bool),
    /// `computerUse:status(true)`.
    Refresh(ComputerUseAsker),
    /// `computerUse:requestPermissions()`.
    RequestPermissions(ComputerUseAsker),
}

/// Where it was asked, which is where a refusal is said.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ComputerUseAsker {
    /// Settings → Computer Use, in a toast.
    Page,
    /// The chat's access card, in its checklist.
    Card,
}

fn refreshed(host: &mut dyn SettingsHost, event: ComputerUseRefreshEvent) {
    let cu = &mut host.settings_ui_mut().computer_use;
    cu.refresh = reduce_computer_use_refresh_state(&cu.refresh, event);
}

/// Starts `work` unless the same is under way.
pub fn start(host: &mut dyn SettingsHost, work: ComputerUseWork) {
    let cu = &mut host.settings_ui_mut().computer_use;
    match work {
        ComputerUseWork::SetEnabled(_) if !cu.saving => {
            cu.saving = true;
            cu.enable_error = None;
        }
        ComputerUseWork::Refresh(_) if !cu.refresh.refreshing => refreshed(host, ComputerUseRefreshEvent::Start),
        ComputerUseWork::RequestPermissions(_) if !cu.requesting => {
            cu.requesting = true;
            cu.request_error = None;
        }
        _ => return,
    }
    if let Err(error) = host.computer_use_start(work) {
        finish(host, work, Err(error));
    }
}

/// `work` has its answer.
pub fn finish(host: &mut dyn SettingsHost, work: ComputerUseWork, answer: Result<ComputerUseStatus, String>) {
    let said = |error: String, fallback: &str| if error.trim().is_empty() { fallback.to_owned() } else { error };
    let cu = &mut host.settings_ui_mut().computer_use;
    match work {
        ComputerUseWork::SetEnabled(_) => cu.saving = false,
        ComputerUseWork::RequestPermissions(_) => cu.requesting = false,
        ComputerUseWork::Refresh(_) => {}
    }
    match (work, answer) {
        (ComputerUseWork::SetEnabled(enabled), Ok(next)) => {
            refreshed(host, ComputerUseRefreshEvent::Succeeded);
            let ui = host.settings_ui_mut();
            ui.computer_use.enable_dialog.close(&mut ui.layers);
            if enabled && !matches!(next.state, ComputerUseState::Ready | ComputerUseState::PermissionRequired) {
                host.toast_error(&next.detail, None);
            }
        }
        (ComputerUseWork::SetEnabled(_), Err(error)) => {
            let message = said(error, "Couldn't update Computer Use.");
            cu.enable_error = Some(message.clone());
            host.toast_error(&message, None);
        }
        (ComputerUseWork::Refresh(_), Ok(_)) => refreshed(host, ComputerUseRefreshEvent::Succeeded),
        (ComputerUseWork::Refresh(asker), Err(error)) => {
            let error = said(error, "Couldn't check Computer Use.");
            refreshed(host, ComputerUseRefreshEvent::Failed { error: error.clone() });
            if asker == ComputerUseAsker::Page {
                host.toast_error(&error, None);
            }
        }
        (ComputerUseWork::RequestPermissions(asker), Ok(next)) => {
            refreshed(host, ComputerUseRefreshEvent::Succeeded);
            if asker == ComputerUseAsker::Page && !next.ready {
                host.toast(&next.detail, None);
            }
        }
        (ComputerUseWork::RequestPermissions(ComputerUseAsker::Page), Err(error)) => {
            host.toast_error(&said(error, "Couldn't request access."), None);
        }
        (ComputerUseWork::RequestPermissions(ComputerUseAsker::Card), Err(error)) => cu.request_error = Some(error),
    }
}
