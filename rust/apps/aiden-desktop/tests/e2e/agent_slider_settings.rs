//! port-of: tests/e2e/agent-slider-settings.spec.ts

use aiden_e2e::{AppHarness, Options};
use aiden_feature_models::slider::THUMB_KEY;
use aiden_feature_models::slider_settings::name_key;

/// The Agent Slider's `[aria-valuenow, aria-valuemin, aria-valuemax]` (one slider shows at a
/// time: the Settings preview, or the composer popover's).
fn slider_range(app: &AppHarness) -> Option<(f64, f64, f64)> {
    fn walk(v: &serde_json::Value) -> Option<serde_json::Value> {
        if v.get("key")
            .and_then(serde_json::Value::as_str)
            .is_some_and(|k| k == THUMB_KEY || k.ends_with(&format!("/{THUMB_KEY}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(walk)
    }
    let node = walk(&app.h.a11y())?;
    let r = node.get("range")?.as_array()?;
    Some((r.first()?.as_f64()?, r.get(1)?.as_f64()?, r.get(2)?.as_f64()?))
}

/// The composer's model trigger's accessible name, drawn under the open popover.
fn trigger_label(app: &AppHarness) -> Option<String> {
    let key = aiden_feature_models::popover::TRIGGER_KEY;
    app.h
        .elements()
        .into_iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k == key || k.ends_with(&format!("/{key}"))))
        .and_then(|e| e.label)
}

fn name_fields(app: &AppHarness) -> Vec<aiden_rune_test::Node> {
    app.all("textbox").into_iter().filter(|n| n.name().is_some_and(|name| name.starts_with("Name of stop"))).collect()
}

/// ts: a stop added in Settings → Agent Slider shows in the composer's slider and runs its model
#[test]
fn a_stop_added_in_settings_agent_slider_shows_in_the_composer_s_slider_and_runs_its_model() {
    // A second ready model to put on the new stop (TS `providers:save` + reload).
    let opts = Options {
        catalog: Some(vec!["aiden-e2e-default".to_owned(), "aiden-e2e-second".to_owned()]),
        ..Options::default().with_workspace("Aiden E2E workspace")
    };
    let mut app = AppHarness::launch(opts);
    app.finish_lm_studio_onboarding();

    app.click_button("Settings");
    let nav = app.role("navigation", "Settings").expect("the Settings nav");
    let entry = app
        .within(&nav.info.path, "button")
        .into_iter()
        .find(|b| b.name() == Some("Agent Slider"))
        .expect("Agent Slider in the Settings nav");
    app.h.click_node(&entry);
    app.pump();
    app.wait_until("the Agent Slider page", |a| a.role("heading", "Agent Slider").is_some());
    // Onboarding seeded Fast / Balanced / Smart around the connected model.
    app.wait_until("three stops", |a| name_fields(a).len() == 3);

    // Add stop: a fourth "Choose a model" stop, its name field focused.
    app.click_button("Add stop");
    app.wait_until("Name of stop 4", |a| a.role("textbox", "Name of stop 4").is_some());
    let name = app.role("textbox", "Name of stop 4").expect("the new stop's name");
    let added_id = app
        .state()
        .agent_slider
        .as_ref()
        .and_then(|s| s.stops.last())
        .map(|s| s.id.clone())
        .expect("the added stop is saved");
    assert_eq!(name.key(), app.h.by_key(&name_key(&added_id)).expect("name field").key());
    assert_eq!(app.h.focused_node().map(|n| n.info.path), Some(name.info.path.clone()), "the name field is focused");
    assert_eq!(name.info.text.as_deref(), Some("Stop 4"));
    app.fill(&name_key(&added_id), "Second");
    app.press("Tab");
    app.wait_until("the rename toast", |a| a.has_text("Renamed the stop to “Second”"));

    // Give it a model from the list.
    app.click_button("Choose a model for Second");
    app.wait_until("the model list", |a| {
        a.all("option").iter().any(|o| o.name().is_some_and(|n| n.to_lowercase().contains("second")))
    });
    let option = app
        .all("option")
        .into_iter()
        .find(|o| o.name().is_some_and(|n| n.to_lowercase().contains("second")))
        .expect("the second model");
    app.h.click_node(&option);
    app.pump();
    app.wait_until("the stop's model", |a| {
        a.all("button").iter().any(|b| {
            b.name().is_some_and(|n| {
                // `/^Model for Second: .+\. Choose a model\.$/u`
                n.strip_prefix("Model for Second: ")
                    .and_then(|rest| rest.strip_suffix(". Choose a model."))
                    .is_some_and(|model| !model.is_empty())
            })
        })
    });

    // Make it home; the preview rests there.
    app.click_role("radio", "Home stop: Second");
    app.wait_until("Second is home", |a| a.has_state("radio", "Home stop: Second", "checked"));
    assert_eq!(slider_range(&app).map(|r| r.0), Some(4.0));

    // The composer's popover shows the new stop, and Reset goes to the new home.
    app.click_button("Back to app");
    let picker = app.starting_with("button", "Selected model:").expect("model picker");
    app.h.click_node(&picker);
    app.pump();
    app.wait_until("the Choose agent dialog", |a| a.role("dialog", "Choose agent").is_some());
    assert_eq!(slider_range(&app).map(|r| r.2), Some(4.0));
    app.click_key("agent-slider-stop-3");
    // `expect(modelPicker).toHaveAttribute("aria-label", …)`: the trigger's label, read under the
    // open popover the way Playwright reads the attribute.
    let ok = app.try_wait_until(3000, &|a: &AppHarness| {
        trigger_label(a).is_some_and(|n| {
            n.starts_with("Selected model:") && n.ends_with(", Second on the Agent Slider. Choose a model.")
        })
    });
    let name = trigger_label(&app);
    assert!(ok, "the picker names the Second stop: {name:?}");
}

/// The page's action toast is the app's own toast (`toast(…, { id: "agent-slider-action",
/// action: { label: "Undo" } })`): pressing its Undo puts the old home back in `config.json`.
#[test]
fn the_agent_slider_toast_s_undo_puts_the_old_home_back() {
    let mut app = AppHarness::launch(Options::default().with_workspace("Aiden E2E workspace"));
    app.finish_lm_studio_onboarding();
    app.click_button("Settings");
    let nav = app.role("navigation", "Settings").expect("the Settings nav");
    let entry = app
        .within(&nav.info.path, "button")
        .into_iter()
        .find(|b| b.name() == Some("Agent Slider"))
        .expect("Agent Slider in the Settings nav");
    app.h.click_node(&entry);
    app.pump();
    app.wait_until("three stops", |a| name_fields(a).len() == 3);
    let before = app.state().agent_slider.clone().expect("onboarding seeded a slider");
    let other = before.stops.iter().find(|s| s.id != before.home_stop_id).expect("a stop that is not home").clone();

    app.click_role("radio", &format!("Home stop: {}", other.label));
    let toast = format!("{} is now the home stop", other.label);
    app.wait_until("the home toast", |a| a.has_text(&toast));
    assert_eq!(app.state().agent_slider.as_ref().map(|s| s.home_stop_id.clone()), Some(other.id.clone()));

    app.click_button("Undo");
    app.wait_until("the old home is back", |a| {
        a.state().agent_slider.as_ref().map(|s| s.home_stop_id.clone()) == Some(before.home_stop_id.clone())
    });
    let document = app.state().services.stores.portable.load().expect("config.json");
    let saved = document.get("agentSlider").and_then(|s| s.get("homeStopId")).and_then(|v| v.as_str());
    assert_eq!(saved, Some(before.home_stop_id.as_str()), "config.json holds the old home");
}
