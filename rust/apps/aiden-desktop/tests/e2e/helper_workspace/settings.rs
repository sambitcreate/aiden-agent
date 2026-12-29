//! rust-only: Settings → Subagents saves what is chosen (`config-store-core.ts` `setSubagentModels`
//! and `setSubagentWatchdog`), and the next helper goes by it (`code_check.rs`).

use aiden_e2e::AppHarness;
use aiden_json::Value;
use aiden_settings_core::SettingsSection;

use super::launch;

pub(super) const PREPASS: &str = "Workspace LSP pre-pass";
const COSTLIER: &str = "Allow costlier models";

/// Turns the switch `name` on Settings' page of `section` over, as a person does.
pub(super) fn flip(app: &mut AppHarness, section: SettingsSection, name: &str) {
    crate::open_settings_section(app, section);
    app.wait_until(name, |a| a.role("switch", name).is_some());
    let on = app.has_state("switch", name, "checked");
    let key = app.role("switch", name).expect("the switch").key().to_owned();
    app.h.update(move |_, tx| tx.scroll_into_view(key));
    app.pump();
    app.click_role("switch", name);
    app.wait_until("the switch turned", |a| a.has_state("switch", name, "checked") != on);
}

fn saved(app: &AppHarness, key: &str) -> Option<Value> {
    app.state().services.stores.settings.load().ok()?.get("settings")?.get(key).cloned()
}

#[test]
fn choices_for_helpers_are_saved_and_kept_after_a_restart() {
    let mut app = launch("full", &[]);
    flip(&mut app, SettingsSection::SubagentWatchdog, PREPASS);
    flip(&mut app, SettingsSection::SubagentModels, COSTLIER);
    let mut app = app.relaunch();
    assert_eq!(saved(&app, "subagentWatchdog"), Some(aiden_json::json!({ "lspPrepass": false })));
    assert_eq!(saved(&app, "subagentModels"), Some(aiden_json::json!({ "allowCostlierModels": true })));

    // Back at the default nothing is left of it (`delete config.settings.subagentWatchdog`).
    flip(&mut app, SettingsSection::SubagentWatchdog, PREPASS);
    assert!(app.has_state("switch", PREPASS, "checked"));
    assert_eq!(saved(&app, "subagentWatchdog"), None);
    assert!(saved(&app, "subagentModels").is_some());
}
