//! port-of: renderer/lib/agent-slider-view.test.ts

use std::collections::BTreeMap;

use aiden_provider_prefs::agent_slider_view::{
    AgentSliderComposerState, AgentSliderInventory, AgentSliderSelection, AgentSliderSettings, AgentSliderStop,
    InventoryProvider, StandardRules, agent_slider_composer_state, agent_slider_step_target,
    agent_slider_stop_sets_effort,
};
use aiden_provider_prefs::composer_thinking_levels::{ComposerThinkingLevels, composer_thinking_levels};
use aiden_provider_prefs::types::{Provider, ProviderModelMetadata};

fn stop(id: &str, label: &str, provider_id: Option<&str>, model: Option<&str>, level: Option<&str>) -> AgentSliderStop {
    AgentSliderStop {
        id: id.into(),
        label: label.into(),
        provider_id: provider_id.map(Into::into),
        model: model.map(Into::into),
        thinking_level: level.map(Into::into),
    }
}

fn slider() -> AgentSliderSettings {
    AgentSliderSettings {
        home_stop_id: "mid".into(),
        stops: vec![
            stop("fast", "Fast", Some("acme"), Some("fast"), None),
            stop("mid", "Balanced", Some("acme"), Some("mid"), Some("medium")),
            stop("gone", "Gone", Some("acme"), Some("retired"), None),
            stop("smart", "Smart", Some("acme"), Some("smart"), Some("high")),
        ],
    }
}

fn inventory() -> AgentSliderInventory {
    AgentSliderInventory {
        providers: vec![InventoryProvider {
            id: "acme".into(),
            models: vec!["fast".into(), "mid".into(), "smart".into()],
            needs_key: Some(false),
            has_key: Some(true),
        }],
        hidden_models_by_provider: None,
    }
}

fn select(model: &str, level: Option<&str>) -> AgentSliderSelection {
    AgentSliderSelection { provider_id: "acme".into(), model: model.into(), thinking_level: level.map(Into::into) }
}

fn state(slider: Option<&AgentSliderSettings>, selection: &AgentSliderSelection) -> Option<AgentSliderComposerState> {
    agent_slider_composer_state(&StandardRules, slider, &inventory(), selection)
}

fn target_id(state: Option<&AgentSliderComposerState>, direction: isize) -> Option<String> {
    agent_slider_step_target(state, direction).map(|v| v.id.clone())
}

/// ts: the step shortcuts land on the next stop that can run, with its effort
#[test]
fn the_step_shortcuts_land_on_the_next_stop_that_can_run_with_its_effort() {
    let slider = slider();
    let on_balanced = state(Some(&slider), &select("mid", Some("medium")));
    assert!(!on_balanced.as_ref().unwrap().position.custom);
    assert_eq!(target_id(on_balanced.as_ref(), 1).as_deref(), Some("smart"));
    assert_eq!(
        agent_slider_step_target(on_balanced.as_ref(), 1).and_then(|v| v.thinking_level.as_deref()),
        Some("high")
    );
    assert_eq!(target_id(on_balanced.as_ref(), -1).as_deref(), Some("fast"));

    let on_smart = state(Some(&slider), &select("smart", Some("high")));
    assert_eq!(target_id(on_smart.as_ref(), 1), None, "nothing past the last stop");
    assert_eq!(target_id(on_smart.as_ref(), -1).as_deref(), Some("mid"), "the missing model is skipped");
}

/// ts: Custom steps from the home stop, and with no slider there is nothing to step
#[test]
fn custom_steps_from_the_home_stop_and_with_no_slider_there_is_nothing_to_step() {
    let slider = slider();
    // The home stop's model at another effort is not on the slider.
    let custom = state(Some(&slider), &select("mid", Some("low")));
    assert!(custom.as_ref().unwrap().position.custom);
    assert_eq!(target_id(custom.as_ref(), 1).as_deref(), Some("smart"));
    assert_eq!(target_id(custom.as_ref(), -1).as_deref(), Some("fast"));

    let none = state(None, &select("mid", None));
    assert_eq!(none, None);
    assert_eq!(target_id(none.as_ref(), 1), None);
}

/// ts: with the home stop the only one that can run, a step from Custom lands on it
#[test]
fn with_the_home_stop_the_only_one_that_can_run_a_step_from_custom_lands_on_it() {
    let lonely = AgentSliderSettings {
        home_stop_id: "mid".into(),
        stops: vec![
            stop("a", "A", None, None, None),
            stop("mid", "Balanced", Some("acme"), Some("mid"), None),
            stop("b", "B", Some("nowhere"), Some("x"), None),
        ],
    };
    let custom = state(Some(&lonely), &select("smart", None));
    assert_eq!(target_id(custom.as_ref(), 1).as_deref(), Some("mid"));
    assert_eq!(target_id(custom.as_ref(), -1).as_deref(), Some("mid"));
}

/// ts: only a stop with its own effort takes over the effort control
#[test]
fn only_a_stop_with_its_own_effort_takes_over_the_effort_control() {
    let slider = slider();
    let on_balanced = state(Some(&slider), &select("mid", Some("medium")));
    assert!(agent_slider_stop_sets_effort(on_balanced.as_ref()));
    // Fast has no level: the model's own effort setting applies and stays adjustable.
    let on_fast = state(Some(&slider), &select("fast", None));
    assert!(!on_fast.as_ref().unwrap().position.custom);
    assert!(!agent_slider_stop_sets_effort(on_fast.as_ref()));
    let custom = state(Some(&slider), &select("mid", Some("low")));
    assert!(custom.as_ref().unwrap().position.custom);
    assert!(!agent_slider_stop_sets_effort(custom.as_ref()));
    assert!(!agent_slider_stop_sets_effort(None), "no slider, no stop");
}

/// ts: composerThinkingLevels honors declared Google xhigh and keeps undeclared fallback capped at high
#[test]
fn composer_thinking_levels_honors_declared_google_xhigh_and_keeps_undeclared_fallback_capped_at_high() {
    let declared = |levels: &[&str]| ProviderModelMetadata {
        thinking_levels: Some(levels.iter().map(|l| (*l).to_owned()).collect()),
        ..ProviderModelMetadata::new("provider")
    };
    let mut metadata = BTreeMap::new();
    metadata.insert("gemini-4-hydrogen".to_owned(), declared(&["off", "low", "medium", "high", "xhigh"]));
    metadata.insert("gemini-4-carbon".to_owned(), declared(&["off", "low", "medium", "high"]));
    let provider = Provider {
        id: "google".into(),
        kind: "openai".into(),
        is_builtin: Some(true),
        model_metadata: Some(metadata),
        ..Provider::default()
    };
    let expect =
        |levels: &[&'static str]| ComposerThinkingLevels { levels: levels.to_vec(), default_level: Some("off") };
    assert_eq!(
        composer_thinking_levels(Some(&provider), "gemini-4-hydrogen", Some(true)),
        expect(&["off", "low", "medium", "high", "xhigh"])
    );
    assert_eq!(
        composer_thinking_levels(Some(&provider), "gemini-4-carbon", Some(true)),
        expect(&["off", "low", "medium", "high"])
    );
    assert_eq!(
        composer_thinking_levels(Some(&provider), "gemini-undeclared", Some(true)),
        expect(&["off", "low", "medium", "high"])
    );
}
