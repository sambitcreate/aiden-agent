//! What ends with a Settings page. In `settings-view.tsx` each section is its own mounted component,
//! so leaving one, by any route, ends its unsaved changes, dialogs, menus, folds and pairing.

use aiden_settings_core::SettingsSection;

use crate::{SettingsHost, SettingsUi};

/// Leaves the open section: for another one, or for the rest of the app. Safe to call again.
pub fn leave_section(host: &mut dyn SettingsHost) {
    match host.settings_ui().section {
        // Shortcuts work again once nothing records one.
        SettingsSection::Shortcut => crate::shortcuts::release_recording(host),
        // A typed provider key is dropped.
        SettingsSection::ImageGeneration => crate::image_generation::leave(host),
        _ => {}
    }
    leave_appearance(host);
    // A pairing code never outlives the page that shows it.
    crate::remote_access::close_open_pairing(host);
    crate::remote_access::peer_hosts::close_dialogs(host);
    crate::mcp::close_dialogs(host);
    let ui = host.settings_ui_mut();
    ui.close_subpages();
    ui.saves.clear();
    ui.workspace_return = None;
    ui.reveal.clear();
    ui.open_hint.close();
    ui.close_page_dialogs();
    ui.close_page_menus();
    ui.reset_folds();
}

/// The page closes: an edit that still waits for its quiet period saves now. A save that failed
/// ends with the page and its Retry (both are state of the mounted `appearance-settings.tsx`), so
/// the chat can change the appearance again and nothing is tried a second time.
fn leave_appearance(host: &mut dyn SettingsHost) {
    if host.settings_ui().appearance.save_due_ms.is_some() {
        crate::appearance::flush(host);
    }
    let ui = &mut host.settings_ui_mut().appearance;
    ui.pending_save = None;
    ui.save_error = None;
}

impl SettingsUi {
    /// Back to the page itself from whatever opened in its place.
    pub(crate) fn close_subpages(&mut self) {
        self.mcp.unmount();
        self.web_search.close_providers();
    }

    /// Whether a page's dialog is open (`hasOpenLayer(isModalLayer)` for the Settings pages).
    #[must_use]
    pub fn modal_open(&self) -> bool {
        let remote = &self.remote;
        let peers = &remote.peers;
        let hooks = &self.hooks;
        let mcp = &self.mcp;
        let agents = &self.subagents;
        [
            self.about.diagnostics_delete.open,
            self.about.diagnostics_crash.open,
            self.about.reset.open,
            self.about.usage_sheet_open,
            self.approval_rules.widening.is_some(),
            self.approval_rules.adding.is_some(),
            self.app_controls.confirm_open,
            self.computer_use.enable_dialog.open,
            self.bot_computers.dialog_open(),
            self.memory_pending_delete.is_some(),
            self.image_generation.setup.open,
            self.image_generation.confirm_remove.open,
            self.image_generation.add.dialog.open,
            self.web_search.dialog.is_some(),
            self.skills.editing.is_some(),
            self.skills.removing.is_some(),
            hooks.add_form.dialog.open,
            hooks.approving.is_some(),
            hooks.explain_dialog.open,
            hooks.detail.id.is_some(),
            mcp.editing.is_some(),
            mcp.setup.is_some(),
            mcp.removing.is_some(),
            mcp.disabling.is_some(),
            agents.reviewing_agent_id.is_some(),
            agents.inspecting_agent_id.is_some(),
            agents.reviewing_watchdog_id.is_some(),
            agents.clear_memory.open,
            remote.setup_review.is_some(),
            remote.pairing.is_some(),
            remote.revoke_device.is_some(),
            remote.remove_root_id.is_some(),
            remote.takeover_review.is_some(),
            remote.move_port_review,
            peers.add_sheet.is_some(),
            peers.renaming.is_some(),
            peers.forgetting.is_some(),
            peers.removing_route.is_some(),
        ]
        .contains(&true)
    }

    fn close_page_dialogs(&mut self) {
        let layers = &mut self.layers;
        self.about.diagnostics_delete.close(layers);
        self.about.diagnostics_crash.close(layers);
        self.about.reset.close(layers);
        self.about.reset_error = None;
        self.about.usage_sheet_open = false;
        self.approval_rules.close_add();
        self.approval_rules.close_widening();
        self.app_controls.confirm_open = false;
        self.computer_use.enable_dialog.close(layers);
        self.bot_computers.close_dialogs(layers);
        self.memory_pending_delete = None;
        self.web_search.dialog = None;
        self.skills.editing = None;
        self.skills.removing = None;
        self.hooks = crate::hooks::HooksSettingsUi::default();
        let agents = &mut self.subagents;
        agents.reviewing_agent_id = None;
        agents.inspecting_agent_id = None;
        agents.clear_memory = Default::default();
        agents.refinement_proposal = None;
        agents.reviewing_watchdog_id = None;
        agents.mid_run_interval_error = None;
        let remote = &mut self.remote;
        remote.setup_review = None;
        remote.setup_review_dialog.open = false;
        remote.revoke_device = None;
        remote.revoke_dialog.open = false;
        remote.remove_root_id = None;
        remote.remove_root_dialog.open = false;
        remote.takeover_review = None;
        remote.takeover_dialog.open = false;
        remote.move_port_review = false;
        remote.move_port_dialog.open = false;
    }

    fn close_page_menus(&mut self) {
        self.open_select = None;
        self.select_highlight = None;
        self.memory_workspace_menu_open = false;
        self.approval_model_menu_open = false;
        self.approval_rules.open_row_menu = None;
        self.app_controls.policy_open = false;
        self.bot_computers.close_menus();
        self.subagents.open_menu = None;
        self.limits.open_menu = None;
        self.limits.menu_highlight = None;
        self.web_search.add_route_select_open = false;
        self.web_search.fixed_provider_select_open = false;
        self.mcp.overflow_open = false;
        self.remote.connection_mode_menu_open = false;
        self.remote.add_device_menu_open = false;
        self.remote.peers.open_menu_host_id = None;
    }

    /// Folds follow their own defaults again (`SettingsDisclosure` mounts afresh).
    fn reset_folds(&mut self) {
        self.folds = crate::folds::PageFolds::default();
        let rules = &mut self.approval_rules;
        let agents = &mut self.subagents;
        for fold in [
            &mut rules.empty_rules_fold,
            &mut rules.other_groups_fold,
            &mut rules.inert_allow_fold,
            &mut rules.inert_ask_fold,
            &mut rules.trust_links_fold,
            &mut rules.advanced_fold,
            &mut agents.roles_fold,
            &mut agents.allowed_fold,
            &mut agents.advanced_fold,
            &mut agents.guidance_fold,
            &mut self.remote.connection_disclosure,
        ] {
            fold.reset();
        }
    }
}
