//! This computer's approval mode and rules for a paired phone (`approvals:settings`, contract
//! revision 61, `aiden-remote-service-main.ts:1818-1875`): the window's own mode save and rules
//! page, run on the window.

use std::sync::Arc;

use aiden_approvals::approval_mode::{ApprovalMode, effective_approval_mode, parse_approval_mode};
use aiden_approvals::approval_rules::{ApprovalRuleAddInput, ApprovalRuleChangeInput, ApprovalRuleRowRef};
use aiden_json::Value;
use aiden_provider_prefs::model_picker_data::is_usable;
use aiden_remote_host::ports::ApprovalSettingsPort;
use aiden_remote_host::util::BoxFut;
use aiden_remote_host::{HostError, HostResult};
use aiden_remote_server::approval_settings::{AidenRemoteApprovalSettingsService, ApprovalSettingsPorts};

use super::DesktopRemoteDeps;
use crate::app::App;
use crate::app_proposals::Window;
use crate::hosts::approval_rules as page;

struct WindowApprovals {
    deps: DesktopRemoteDeps,
}

impl WindowApprovals {
    /// Runs `task` on the window without holding an async thread while it waits.
    async fn on_window<T: Send + 'static>(
        &self,
        task: impl FnOnce(&mut App) -> Result<T, String> + Send + 'static,
    ) -> Result<T, String> {
        let window = Window::new(self.deps.ui.clone());
        tokio::task::spawn_blocking(move || window.call(task)).await.map_err(|error| error.to_string())?
    }
}

/// `writeMode(mode)`: saved as the window saves it, counted, and shown everywhere at once.
fn save_mode(app: &mut App, mode: &str) -> Result<(), String> {
    let saved_mode = |app: &App| {
        let document = app.services.stores.settings.load().ok()?;
        parse_approval_mode(document.get("settings")?.get("approvalMode"))
    };
    let before = saved_mode(app);
    app.services.settings.set(&aiden_json::json!({ "approvalMode": mode })).map_err(|error| error.to_string())?;
    app.reload_settings();
    app.sync();
    let after = saved_mode(app);
    if let Some(mode) = after.filter(|_| after != before) {
        let props = aiden_json::json!({ "mode": mode.as_str(), "scope": "global" });
        app.services.analytics.track_raw("approval_mode_changed", props.as_object());
    }
    Ok(())
}

impl ApprovalSettingsPorts for WindowApprovals {
    /// Auto needs a model that can judge; without one it reads as Ask.
    fn read_mode(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async {
            let document = self.deps.stores.settings.load().map_err(|error| HostError::msg(error.to_string()))?;
            let usable = self.deps.providers.all().iter().any(is_usable);
            let mode: ApprovalMode = effective_approval_mode(document.get("settings"), usable);
            Ok(aiden_json::json!({ "mode": mode.as_str(), "autoAvailable": usable }))
        })
    }

    fn write_mode(&self, mode: &str) -> BoxFut<'_, HostResult<()>> {
        let mode = mode.to_owned();
        Box::pin(async move { self.on_window(move |app| save_mode(app, &mode)).await.map_err(HostError::msg) })
    }

    fn list_rules(&self) -> BoxFut<'_, HostResult<Value>> {
        Box::pin(async { self.on_window(|app| Ok(page::view(app))).await.map_err(HostError::msg) })
    }

    fn picker_options(&self) -> BoxFut<'_, HostResult<Vec<Value>>> {
        Box::pin(async { self.on_window(|app| Ok(page::picker_options(app))).await.map_err(HostError::msg) })
    }

    fn add_rule(&self, input: ApprovalRuleAddInput) -> BoxFut<'_, Result<(), String>> {
        Box::pin(self.on_window(move |app| page::add(app, input)))
    }

    fn change_rule(&self, input: ApprovalRuleChangeInput) -> BoxFut<'_, Result<bool, String>> {
        Box::pin(self.on_window(move |app| page::change(app, &input)))
    }

    fn remove_rule(&self, target: ApprovalRuleRowRef) -> BoxFut<'_, Result<bool, String>> {
        Box::pin(self.on_window(move |app| page::remove_ref(app, &target)))
    }

    fn log(&self, message: &str, error: &str) {
        eprintln!("aiden remote: {message} {error}");
    }
}

/// `approvalSettings`.
pub(super) fn service(deps: &DesktopRemoteDeps) -> Arc<dyn ApprovalSettingsPort> {
    Arc::new(AidenRemoteApprovalSettingsService::new(Arc::new(WindowApprovals { deps: deps.clone() })))
}
