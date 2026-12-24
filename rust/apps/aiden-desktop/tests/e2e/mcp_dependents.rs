//! port-of: main/services/mcp-dependents.test.ts
//!
//! Removing a connector names what depends on it, reached from the app (S-final2).

use crate::scheduled_storage_mcp::launch_with_an_mcp_bound_task;

/// rust-only (S-final2): `mcp:dependents` (`scheduledTasksUsingMcpServer`) — removing a connector
/// a scheduled task is approved for names that task in the confirmation.
#[test]
fn removing_a_connector_a_scheduled_task_uses_names_the_task() {
    use aiden_feature_settings::shell::nav_key;
    use aiden_settings_core::SettingsPageId;
    let (mut app, _task_id, _prompt) = launch_with_an_mcp_bound_task();
    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.h.by_key(&nav_key(SettingsPageId::SkillsConnectors)).is_some());
    app.click_key(&nav_key(SettingsPageId::SkillsConnectors));
    app.wait_until("Connectors tab", |a| a.role("tab", "Connectors").is_some());
    app.click_role("tab", "Connectors");
    app.wait_until("the connector tile", |a| a.h.by_key("connector-tile-mcp-inbox").is_some());
    app.click_key("connector-tile-mcp-inbox");
    app.wait_until("the connector page Advanced disclosure", |a| a.h.by_key("mcp-detail-advanced").is_some());
    app.click_key("mcp-detail-advanced");
    app.wait_until("the connector remove button", |a| a.h.by_key("mcp-remove-mcp-inbox").is_some());
    // This connector can't be reached, so its error pushes the button below the fold.
    app.click_role("button", "Remove Inbox");
    app.wait_until("the remove confirmation", |a| {
        a.has_text_containing(
            "Scheduled task “Inbox digest” uses this connector. They will stop running with it until you choose another connector.",
        )
    });
}
