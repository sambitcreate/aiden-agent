//! port-of: renderer/components/settings/compaction-budget-settings.test.tsx

use aiden_feature_settings::SettingsHost;
use aiden_feature_settings::fake::FakeSettingsHost;
use aiden_feature_settings::limits::{
    BUDGET_MODEL_KEY, BUDGET_RECENT_KEY, BUDGET_RESERVED_KEY, BUDGETS_KEY, LimitsProviderView, compaction_budget_group,
    sync_disclosure,
};
use aiden_json::Value;
use aiden_rune_test::Harness;
use aiden_settings_core::SettingsSection;
use rune::{Cx, El, col};
use serde_json::json;

use crate::{field, has_text, states};

fn mount_budget(host: FakeSettingsHost) -> Harness<FakeSettingsHost> {
    fn view(s: &FakeSettingsHost, _cx: &mut Cx<FakeSettingsHost>) -> El {
        let look = s.settings_look();
        let settings = s.app_settings().map(|a| a.to_object()).unwrap_or_default();
        col().w_full().fill(look.p.window_base).padding(24.0).child(compaction_budget_group(s, &settings, &look))
    }
    Harness::mount(host, view, (900.0, 1600.0), false)
}

fn host_with(overrides: serde_json::Value, model_keys: &[&str]) -> FakeSettingsHost {
    let mut host = FakeSettingsHost::new(SettingsSection::Limits)
        .with_settings(&Value::from(json!({ "compactionModelOverrides": overrides })));
    if !model_keys.is_empty() {
        host.limits_providers = Some(
            model_keys
                .iter()
                .filter_map(|k| k.split_once('/'))
                .map(|(id, m)| LimitsProviderView {
                    id: id.to_owned(),
                    base_url: None,
                    deployment: None,
                    has_key: true,
                    credential_type: None,
                    models: vec![m.to_owned()],
                })
                .collect(),
        );
    }
    // The page mounting with these settings (`shell::open_section` syncs the disclosure).
    sync_disclosure(&mut host);
    host
}

fn fold_open(h: &Harness<FakeSettingsHost>) -> bool {
    states(h, BUDGETS_KEY).iter().any(|s| s == "expanded")
}

/// Replaces the text in the visible Model combobox input by selecting all and typing `text`.
fn set_model_input(h: &mut Harness<FakeSettingsHost>, text: &str) {
    h.focus(BUDGET_MODEL_KEY);
    h.press(if cfg!(target_os = "macos") { "Meta+a" } else { "Control+a" });
    h.press("Backspace");
    h.type_text(text);
    h.settle();
}

/// Reads the rendered input value from the AccessKit node for `key`.
fn input_value(h: &Harness<FakeSettingsHost>, key: &str) -> String {
    field(h, key, "value").unwrap_or_default()
}

/// ts: switching to a model without an override clears the other model's budget instead of saving it
#[test]
fn switching_to_a_model_without_an_override_clears_the_other_model_s_budget_instead_of_saving_it() {
    let mut h =
        mount_budget(host_with(json!({ "a/x": { "reserveTokens": 50000, "keepRecentTokens": 20000 } }), &["b/y"]));
    assert!(h.click("limits-saved-a/x"));
    h.settle();
    assert_eq!(input_value(&h, BUDGET_MODEL_KEY), "a/x");
    assert_eq!(input_value(&h, BUDGET_RESERVED_KEY), "50000");
    assert_eq!(input_value(&h, BUDGET_RECENT_KEY), "20000");

    // Clear the model input so the suggestion listbox shows `b/y`, then click it.
    set_model_input(&mut h, "");
    let by_opt = h.by_role("option", "b/y").expect("b/y suggestion option");
    assert!(h.click(by_opt.key()));
    h.settle();
    assert_eq!(input_value(&h, BUDGET_RESERVED_KEY), "");
    assert_eq!(input_value(&h, BUDGET_RECENT_KEY), "");

    assert!(h.click("limits-save-budget"));
    h.settle();
    assert_eq!(h.state().compaction_budget_saves, vec![("b/y".to_owned(), None)]);
}

/// ts: choosing a model with a saved override restores its own numbers
#[test]
fn choosing_a_model_with_a_saved_override_restores_its_own_numbers() {
    let mut h = mount_budget(host_with(
        json!({
            "a/x": { "reserveTokens": 50000, "keepRecentTokens": 20000 },
            "c/z": { "reserveTokens": 8000 }
        }),
        &[],
    ));
    assert!(h.click("limits-saved-a/x"));
    h.settle();
    set_model_input(&mut h, "c/z");
    assert_eq!(input_value(&h, BUDGET_RESERVED_KEY), "8000");
    assert_eq!(input_value(&h, BUDGET_RECENT_KEY), "");

    assert!(h.click("limits-saved-a/x"));
    h.settle();
    assert_eq!(input_value(&h, BUDGET_RESERVED_KEY), "50000");
    assert_eq!(input_value(&h, BUDGET_RECENT_KEY), "20000");
}

/// ts: numbers typed before finishing the model name survive each keystroke of the name
#[test]
fn numbers_typed_before_finishing_the_model_name_survive_each_keystroke_of_the_name() {
    let mut h = mount_budget(host_with(json!({ "a/x": { "reserveTokens": 50000 } }), &[]));
    set_model_input(&mut h, "fixture/exact");
    h.focus(BUDGET_RESERVED_KEY);
    h.type_text("8192");
    h.focus(BUDGET_RECENT_KEY);
    h.type_text("0");
    h.settle();

    h.focus(BUDGET_MODEL_KEY);
    h.type_text("-model");
    h.settle();
    assert_eq!(input_value(&h, BUDGET_RESERVED_KEY), "8192");
    assert_eq!(input_value(&h, BUDGET_RECENT_KEY), "0");

    assert!(h.click("limits-save-budget"));
    h.settle();
    assert_eq!(h.state().compaction_budget_saves.len(), 1);
    let (key, budget) = &h.state().compaction_budget_saves[0];
    assert_eq!(key, "fixture/exact-model");
    let obj = budget.as_ref().expect("budget");
    assert_eq!(obj.get("reserveTokens").and_then(Value::as_f64), Some(8192.0));
    assert_eq!(obj.get("keepRecentTokens").and_then(Value::as_f64), Some(0.0));
}

/// ts: after saving a new override, choosing another unconfigured model starts blank
#[test]
fn after_saving_a_new_override_choosing_another_unconfigured_model_starts_blank() {
    let mut h = mount_budget(host_with(json!({}), &["b/y"]));
    assert!(h.click(BUDGETS_KEY));
    h.settle();
    set_model_input(&mut h, "a/x");
    h.focus(BUDGET_RESERVED_KEY);
    h.type_text("9000");
    h.settle();
    assert!(h.click("limits-save-budget"));
    h.settle();
    assert_eq!(h.state().compaction_budget_saves.len(), 1);

    set_model_input(&mut h, "");
    let by_opt = h.by_role("option", "b/y").expect("b/y suggestion option");
    assert!(h.click(by_opt.key()));
    h.settle();
    assert_eq!(input_value(&h, BUDGET_RESERVED_KEY), "", "a/x's saved numbers do not carry over to b/y");
    assert_eq!(input_value(&h, BUDGET_RECENT_KEY), "");
}

/// ts: with no overrides the form stays folded and the summary says defaults apply
#[test]
fn with_no_overrides_the_form_stays_folded_and_the_summary_says_defaults_apply() {
    let h = mount_budget(host_with(json!({}), &[]));
    assert!(!fold_open(&h));
    assert!(has_text(&h, "No overrides · models use automatic defaults"));
}

/// ts: saved overrides open the form, including when they load after the page
#[test]
fn saved_overrides_open_the_form_including_when_they_load_after_the_page() {
    let mut h = mount_budget(host_with(json!({}), &[]));
    assert!(!fold_open(&h));
    h.update(|s, _| {
        let mut stored = s.stored.clone().unwrap_or_default();
        stored.insert("compactionModelOverrides", Value::from(json!({ "a/x": { "reserveTokens": 50000 } })));
        s.set_stored(stored);
    });
    h.settle();
    assert!(fold_open(&h));
    assert!(has_text(&h, "1 model has a saved budget"));
}

/// ts: resetting the last override leaves the form open where the person is working
#[test]
fn resetting_the_last_override_leaves_the_form_open_where_the_person_is_working() {
    let mut h = mount_budget(host_with(json!({ "a/x": { "reserveTokens": 50000 } }), &[]));
    assert!(fold_open(&h));
    h.update(|s, _| {
        let mut stored = s.stored.clone().unwrap_or_default();
        stored.remove("compactionModelOverrides");
        s.set_stored(stored);
    });
    h.settle();
    assert!(fold_open(&h));
}

/// ts: a person who closed the form keeps it closed, with what they typed intact
#[test]
fn a_person_who_closed_the_form_keeps_it_closed_with_what_they_typed_intact() {
    let mut h = mount_budget(host_with(json!({}), &[]));
    assert!(h.click(BUDGETS_KEY));
    h.settle();
    assert!(fold_open(&h));
    set_model_input(&mut h, "b/y");
    assert!(h.click(BUDGETS_KEY));
    h.settle();
    assert!(!fold_open(&h));
    assert_eq!(h.state().ui.limits.model.text, "b/y");
    h.update(|s, _| {
        let mut stored = s.stored.clone().unwrap_or_default();
        stored.insert("compactionModelOverrides", Value::from(json!({ "a/x": { "reserveTokens": 50000 } })));
        s.set_stored(stored);
    });
    h.settle();
    assert!(!fold_open(&h));
}
