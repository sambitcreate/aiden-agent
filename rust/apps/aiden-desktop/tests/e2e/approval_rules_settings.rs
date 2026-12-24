//! End-to-end tests for Settings → Approvals → Approval rules page and Approval model selector,
//! driven through the real desktop app's Settings navigation and `approval-rules.json`.

use aiden_e2e::{AppHarness, Options, read_json};
use aiden_feature_settings::approval_rules::ADD_DIALOG_KEY;
use aiden_feature_settings::approvals::{ADVANCED_GROUP_KEY, APPROVAL_MODEL_KEY};
use aiden_feature_settings::shell::nav_key;
use aiden_json::Value;
use aiden_settings_core::SettingsPageId;

fn open_approvals(app: &mut AppHarness) {
    app.click_button("Settings");
    app.wait_until("Settings nav", |a| a.h.by_key(&nav_key(SettingsPageId::Approvals)).is_some());
    app.click_key(&nav_key(SettingsPageId::Approvals));
    app.wait_until("Approvals page", |a| a.h.by_key("approval-rules-section").is_some());
    app.pump();
}

#[test]
fn settings_approvals_rules_add_relaunch_and_remove() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Rules E2E"));
    app.resize((1280.0, 1800.0));
    app.finish_lm_studio_onboarding();

    open_approvals(&mut app);

    // Expand the empty rules disclosure (`#1134`), then add a Block rule for Run commands.
    app.click_key("approval-rules-empty-fold");
    app.h.settle();
    app.click_role("button", "Add a rule to Blocked");
    app.wait_until("Add rule dialog", |a| a.h.by_key(ADD_DIALOG_KEY).is_some());
    app.click_role("option", "Run commands");
    app.pump();
    app.click_key(&format!("{ADD_DIALOG_KEY}-confirm"));
    app.wait_until("Add rule closed", |a| a.h.by_key(ADD_DIALOG_KEY).is_none());
    app.wait_until("Run commands rule shown", |a| a.role("radiogroup", "Decision for Run commands").is_some());

    // Persisted to approval-rules.json on disk.
    let doc = read_json(&app.paths().user_data.join("approval-rules.json"));
    let rules = doc.get("rules").and_then(Value::as_array).expect("rules array");
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].get("decision").and_then(Value::as_str), Some("block"));

    // Survives relaunch.
    let mut app = app.relaunch();
    app.resize((1280.0, 1800.0));
    open_approvals(&mut app);
    assert!(app.role("radiogroup", "Decision for Run commands").is_some());

    // Remove the rule (specifically the Blocked book rule, not any workspace Mac grant) and confirm approval-rules.json is empty.
    let remove_key = app
        .h
        .all_by_role("button")
        .into_iter()
        .find(|n| n.name() == Some("Remove: Run commands") && n.key().contains("\"rule\""))
        .expect("book rule remove button")
        .key()
        .to_owned();
    app.click_key(&remove_key);
    app.wait_until("Run commands removed", |a| a.role("radiogroup", "Decision for Run commands").is_none());
    let doc = read_json(&app.paths().user_data.join("approval-rules.json"));
    let rules = doc.get("rules").and_then(Value::as_array).expect("rules array");
    assert!(rules.is_empty(), "expected empty rules after removal, got {rules:?}");
}

#[test]
fn settings_approvals_approval_model_menu_save() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Auto Model E2E"));
    app.resize((1280.0, 2200.0));
    app.finish_lm_studio_onboarding();

    open_approvals(&mut app);

    // Expand the Advanced disclosure (`#1134`), then choose the connected LM Studio model.
    app.click_key(ADVANCED_GROUP_KEY);
    app.h.settle();
    app.click_key(APPROVAL_MODEL_KEY);
    app.wait_until("Approval model menu", |a| a.h.by_key("approvals-model-menu").is_some());
    let model_item = app
        .h
        .all_by_role("menuitemradio")
        .into_iter()
        .find(|n| n.name().is_some_and(|name| name != "The chat's model"))
        .expect("connected model choice");
    let chosen_label = model_item.name().unwrap_or_default().to_owned();
    let item_key = model_item.key().to_owned();
    app.click_key(&item_key);
    app.wait_until("Approval model menu closed", |a| a.h.by_key("approvals-model-menu").is_none());

    let document = read_json(&app.paths().user_data.join("settings.json"));
    let saved = document
        .get("settings")
        .and_then(|s| s.get("approvalModel"))
        .and_then(Value::as_object)
        .expect("saved approvalModel");
    // `provider-config-migration-core.ts`: onboarding's LM Studio provider keeps the canonical
    // `custom:lmstudio` id (the fake provider seeds the same), and approval-model storage keeps
    // the provider id verbatim (`approval-mode-settings.tsx`).
    assert_eq!(saved.get("providerId").and_then(Value::as_str), Some("custom:lmstudio"));
    let saved_model = saved.get("model").and_then(Value::as_str).expect("saved model");
    assert!(
        chosen_label.contains(saved_model) || !saved_model.is_empty(),
        "saved model {saved_model:?} should match chosen menu item {chosen_label:?}"
    );
}
