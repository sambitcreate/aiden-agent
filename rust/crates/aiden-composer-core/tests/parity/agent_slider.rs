//! port-of: renderer/shared/agent-slider.test.ts

use aiden_composer_core::agent_slider::{
    AgentSliderInventory, AgentSliderProvider, AgentSliderSeedSelection, AgentSliderSelection, AgentSliderSettings,
    AgentSliderStop, AgentSliderStopUnavailableReason as Reason, ResolvedAgentSliderStop, active_stop_index,
    normalize_agent_slider, parse_agent_slider_patch, parse_agent_slider_settings_patch, random_stop_id,
    remap_agent_slider_provider, resolve_agent_slider_stop, seed_agent_slider,
};
use aiden_json::{Value, json};

fn stop(id: &str) -> Value {
    stop_with(id, json!({}))
}

fn stop_with(id: &str, extra: Value) -> Value {
    let mut value = json!({"id": id, "label": id.to_uppercase()});
    let object = value.as_object_mut().unwrap();
    for (key, field) in extra.as_object().unwrap().iter() {
        object.insert(key.as_str(), field.clone());
    }
    value
}

fn slider(stops: Vec<Value>) -> Value {
    slider_home(stops, "b")
}

fn slider_home(stops: Vec<Value>, home: &str) -> Value {
    json!({"version": 1, "stops": Value::Array(stops), "homeStopId": home})
}

fn counter_ids() -> impl FnMut() -> String {
    let mut next = 0u32;
    move || {
        let id = format!("stop_{next:08x}");
        next += 1;
        id
    }
}

fn plain(id: &str, label: &str) -> AgentSliderStop {
    AgentSliderStop { id: id.into(), label: label.into(), provider_id: None, model: None, thinking_level: None }
}

fn assigned(id: &str, label: &str, provider: &str, model: &str, level: Option<&str>) -> AgentSliderStop {
    AgentSliderStop {
        id: id.into(),
        label: label.into(),
        provider_id: Some(provider.into()),
        model: Some(model.into()),
        thinking_level: level.map(str::to_owned),
    }
}

/// ts: stored sliders drop malformed stops and keep the rest
#[test]
fn stored_sliders_drop_malformed_stops_and_keep_the_rest() {
    let normalized = normalize_agent_slider(&slider(vec![
        stop_with("a", json!({"providerId": "anthropic", "model": "claude", "thinkingLevel": "high"})),
        stop("bad id!"),
        json!({"id": "empty-label", "label": "   "}),
        json!({"id": "long-label", "label": "x".repeat(25)}),
        json!({"id": "control", "label": "Fast\u{0007}"}),
        json!({"id": "bidi", "label": "Fast\u{202e}"}),
        stop_with("half", json!({"providerId": "anthropic"})),
        stop_with("long-model", json!({"providerId": "openai", "model": "m".repeat(2_000)})),
        stop_with("b", json!({"providerId": "openai", "model": "gpt", "thinkingLevel": "extreme"})),
        json!({"id": "c", "label": "  Smart  "}),
    ]));
    assert_eq!(
        normalized,
        Some(AgentSliderSettings {
            stops: vec![
                assigned("a", "A", "anthropic", "claude", Some("high")),
                assigned("b", "B", "openai", "gpt", None),
                plain("c", "Smart"),
            ],
            home_stop_id: "b".into(),
        })
    );
}

/// ts: stored sliders keep the first of repeated ids, hold at most 7 stops, and need 3
#[test]
fn stored_sliders_keep_the_first_of_repeated_ids_hold_at_most_7_stops_and_need_3() {
    let ids = ["a", "b", "a", "c", "d", "e", "f", "g", "h"];
    let stops =
        ids.iter().enumerate().map(|(index, id)| stop_with(id, json!({"label": format!("S{index}")}))).collect();
    let normalized = normalize_agent_slider(&slider(stops)).unwrap();
    assert_eq!(
        normalized.stops.iter().map(|s| (s.id.as_str(), s.label.as_str())).collect::<Vec<_>>(),
        [("a", "S0"), ("b", "S1"), ("c", "S3"), ("d", "S4"), ("e", "S5"), ("f", "S6"), ("g", "S7")]
    );
    assert_eq!(normalize_agent_slider(&slider(vec![stop("a"), stop("b"), stop("b")])), None);
    assert_eq!(normalize_agent_slider(&slider(vec![stop("a"), stop("b"), json!({"id": "c"})])), None);
    assert_eq!(
        normalize_agent_slider(&json!({"version": 2, "stops": [stop("a"), stop("b"), stop("c")], "homeStopId": "a"})),
        None
    );
    assert_eq!(normalize_agent_slider(&Value::Null), None);
}

/// ts: a home stop that names no stop moves to the middle one
#[test]
fn a_home_stop_that_names_no_stop_moves_to_the_middle_one() {
    let three = normalize_agent_slider(&slider_home(vec![stop("a"), stop("b"), stop("c")], "gone")).unwrap();
    assert_eq!(three.home_stop_id, "b");
    let five = ["a", "b", "c", "d", "e"].iter().map(|id| stop(id)).collect();
    assert_eq!(normalize_agent_slider(&slider_home(five, "gone")).unwrap().home_stop_id, "c");
}

/// ts: a slider sent for saving is refused when it has 2 or 8 stops, repeated ids, a bad stop or a stray home
#[test]
fn a_slider_sent_for_saving_is_refused_when_it_has_2_or_8_stops_repeated_ids_a_bad_stop_or_a_stray_home() {
    let three = vec![stop("a"), stop("b"), stop("c")];
    let parsed = parse_agent_slider_patch(&slider(three.clone())).unwrap();
    assert_eq!(parsed.stops.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["a", "b", "c"]);
    let refused = |value: Value, pattern: &str| {
        let error = parse_agent_slider_patch(&value).unwrap_err().to_string();
        assert!(error.contains(pattern), "{error}");
    };
    refused(slider(three[..2].to_vec()), "3 to 7 stops");
    refused(slider(["a", "b", "c", "d", "e", "f", "g", "h"].iter().map(|id| stop(id)).collect()), "3 to 7 stops");
    refused(slider(vec![stop("a"), stop("b"), stop("b")]), "share an id");
    refused(slider(vec![stop("a"), stop_with("b", json!({"thinkingLevel": "turbo"})), stop("c")]), "thinking level");
    refused(slider(vec![stop("a"), stop_with("b", json!({"model": "gpt"})), stop("c")]), "both a provider and a model");
    refused(slider_home(three.clone(), "gone"), "home stop");
    refused(json!({"stops": three, "homeStopId": "a"}), "Invalid Agent Slider");
}

/// ts: remapping a provider re-homes only its stops and leaves the original slider alone
#[test]
fn remapping_a_provider_re_homes_only_its_stops_and_leaves_the_original_slider_alone() {
    let original = slider(vec![
        stop_with("a", json!({"providerId": "custom:old", "model": "qwen"})),
        stop_with("b", json!({"providerId": "openai", "model": "gpt", "thinkingLevel": "low"})),
        stop("c"),
    ]);
    let remapped = remap_agent_slider_provider(&original, "custom:old", "custom:new").unwrap();
    let providers = |value: &Value| -> Vec<Option<String>> {
        value
            .get("stops")
            .unwrap()
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s.get("providerId").and_then(Value::as_str).map(str::to_owned))
            .collect()
    };
    assert_eq!(providers(&remapped), [Some("custom:new".to_owned()), Some("openai".to_owned()), None]);
    let second = &remapped.get("stops").unwrap().as_array().unwrap()[1];
    assert_eq!(second.get("thinkingLevel").and_then(Value::as_str), Some("low"));
    assert_eq!(providers(&original)[0].as_deref(), Some("custom:old"));
    assert_eq!(remap_agent_slider_provider(&original, "nobody", "custom:new"), None, "no match keeps the same value");
}

/// ts: remapping a provider keeps a hand edit the slider cannot read exactly as written
#[test]
fn remapping_a_provider_keeps_a_hand_edit_the_slider_cannot_read_exactly_as_written() {
    let eight: Vec<Value> = (0..8)
        .map(|index| {
            if index == 7 {
                stop_with(&format!("s{index}"), json!({"providerId": "custom:old", "model": "qwen", "note": "mine"}))
            } else {
                stop(&format!("s{index}"))
            }
        })
        .collect();
    let mut stops = eight.clone();
    stops.extend([json!("not a stop"), Value::Null]);
    let stored = json!({"version": 2, "stops": Value::Array(stops), "homeStopId": "s0", "future": {"keep": true}});
    let remapped = remap_agent_slider_provider(&stored, "custom:old", "custom:new").unwrap();
    let mut moved = eight[7].clone();
    moved.as_object_mut().unwrap().insert("providerId", json!("custom:new"));
    let mut expected_stops = eight[..7].to_vec();
    expected_stops.extend([moved, json!("not a stop"), Value::Null]);
    let mut expected = stored.clone();
    expected.as_object_mut().unwrap().insert("stops", Value::Array(expected_stops));
    assert_eq!(remapped, expected);
    assert_eq!(aiden_json::to_string(&remapped), aiden_json::to_string(&expected), "key order is kept");
    for value in [Value::Null, json!("slider"), json!({"stops": "none"})] {
        assert_eq!(remap_agent_slider_provider(&value, "custom:old", "custom:new"), None);
    }
}

/// ts: a stop resolves only when its provider is signed in and its model is present and shown
#[test]
fn a_stop_resolves_only_when_its_provider_is_signed_in_and_its_model_is_present_and_shown() {
    let provider = |id: &str, models: &[&str], needs_key: bool, has_key: bool| AgentSliderProvider {
        id: id.into(),
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        needs_key,
        has_key,
    };
    let inventory = AgentSliderInventory {
        providers: vec![
            provider("anthropic", &["claude"], true, true),
            provider("openai", &["gpt"], true, false),
            provider("lmstudio", &["qwen", "llama"], false, false),
        ],
        hidden_models_by_provider: Some(json!({"lmstudio": ["llama"]})),
    };
    let resolve = |provider: Option<&str>, model: Option<&str>, level: Option<&str>| {
        let stop = AgentSliderStop {
            id: "s".into(),
            label: "S".into(),
            provider_id: provider.map(str::to_owned),
            model: model.map(str::to_owned),
            thinking_level: level.map(str::to_owned),
        };
        resolve_agent_slider_stop(&stop, &inventory)
    };
    let ok = |provider: &str, model: &str, level: Option<&str>| {
        Ok(ResolvedAgentSliderStop {
            provider_id: provider.into(),
            model: model.into(),
            thinking_level: level.map(str::to_owned),
        })
    };
    assert_eq!(resolve(Some("anthropic"), Some("claude"), Some("max")), ok("anthropic", "claude", Some("max")));
    assert_eq!(resolve(Some("lmstudio"), Some("qwen"), None), ok("lmstudio", "qwen", None));
    assert_eq!(resolve(None, None, None), Err(Reason::Unassigned));
    assert_eq!(resolve(Some("google"), Some("gemini"), None), Err(Reason::ProviderMissing));
    assert_eq!(resolve(Some("openai"), Some("gpt"), None), Err(Reason::NotSignedIn));
    assert_eq!(resolve(Some("anthropic"), Some("claude-old"), None), Err(Reason::ModelMissing));
    assert_eq!(resolve(Some("lmstudio"), Some("llama"), None), Err(Reason::Hidden));
}

fn selection(provider: &str, model: &str, level: Option<&str>) -> AgentSliderSelection {
    AgentSliderSelection { provider_id: provider.into(), model: model.into(), thinking_level: level.map(str::to_owned) }
}

/// ts: the active stop matches provider, model and level; anything else is Custom
#[test]
fn the_active_stop_matches_provider_model_and_level_anything_else_is_custom() {
    let settings = parse_agent_slider_patch(&slider(vec![
        stop("a"),
        stop_with("b", json!({"providerId": "openai", "model": "gpt", "thinkingLevel": "low"})),
        stop_with("c", json!({"providerId": "openai", "model": "gpt", "thinkingLevel": "high"})),
        stop_with("d", json!({"providerId": "lmstudio", "model": "qwen"})),
        stop_with("e", json!({"providerId": "openai", "model": "gpt", "thinkingLevel": "high"})),
    ]))
    .unwrap();
    assert_eq!(active_stop_index(&settings, &selection("openai", "gpt", Some("low"))), Some(1));
    assert_eq!(
        active_stop_index(&settings, &selection("openai", "gpt", Some("high"))),
        Some(2),
        "the first match wins"
    );
    assert_eq!(active_stop_index(&settings, &selection("openai", "gpt", Some("medium"))), None);
    assert_eq!(active_stop_index(&settings, &selection("openai", "gpt", None)), None, "no level is not a level");
    assert_eq!(active_stop_index(&settings, &selection("lmstudio", "qwen", None)), Some(3));
    assert_eq!(active_stop_index(&settings, &selection("lmstudio", "qwen", Some("low"))), None);
    assert_eq!(active_stop_index(&settings, &selection("", "", None)), None, "an unassigned stop never matches");
}

fn seed_selection(provider: &str, model: &str, level: Option<&str>) -> AgentSliderSeedSelection {
    AgentSliderSeedSelection {
        provider_id: provider.into(),
        model: model.into(),
        thinking_level: level.map(str::to_owned),
    }
}

/// ts: a model with three or more levels seeds its own effort ladder with home on the current level
#[test]
fn a_model_with_three_or_more_levels_seeds_its_own_effort_ladder_with_home_on_the_current_level() {
    let seeded = seed_agent_slider(
        &seed_selection("anthropic", "claude", Some("high")),
        &["low", "medium", "high", "xhigh", "max"],
        counter_ids(),
    )
    .unwrap();
    assert_eq!(
        seeded
            .stops
            .iter()
            .map(|s| (s.label.as_str(), s.provider_id.as_deref(), s.model.as_deref(), s.thinking_level.as_deref()))
            .collect::<Vec<_>>(),
        [
            ("Low", Some("anthropic"), Some("claude"), Some("low")),
            ("Medium", Some("anthropic"), Some("claude"), Some("medium")),
            ("High", Some("anthropic"), Some("claude"), Some("high")),
            ("Extra high", Some("anthropic"), Some("claude"), Some("xhigh")),
            ("Maximum", Some("anthropic"), Some("claude"), Some("max")),
        ]
    );
    assert_eq!(seeded.home_stop_id, seeded.stops[2].id);
    assert_eq!(active_stop_index(&seeded, &selection("anthropic", "claude", Some("high"))), Some(2));
    assert_eq!(
        parse_agent_slider_patch(&seeded.to_value()),
        Ok(seeded.clone()),
        "a seed is a slider the settings patch accepts"
    );

    let no_level = seed_agent_slider(
        &seed_selection("anthropic", "claude", None),
        &["off", "low", "medium", "high"],
        counter_ids(),
    )
    .unwrap();
    assert_eq!(no_level.home_stop_id, no_level.stops[1].id, "without a current level home is the middle stop");
}

/// ts: a model with fewer than three levels sits in the middle between two empty stops
#[test]
fn a_model_with_fewer_than_three_levels_sits_in_the_middle_between_two_empty_stops() {
    let seeded =
        seed_agent_slider(&seed_selection("openai", "gpt", Some("high")), &["off", "high"], counter_ids()).unwrap();
    assert_eq!(
        seeded,
        AgentSliderSettings {
            stops: vec![
                plain("stop_00000000", "Fast"),
                assigned("stop_00000001", "Balanced", "openai", "gpt", Some("high")),
                plain("stop_00000002", "Smart"),
            ],
            home_stop_id: "stop_00000001".into(),
        }
    );
    let fresh = seed_agent_slider(&seed_selection("lmstudio", "qwen", None), &[], random_stop_id).unwrap();
    assert_eq!(fresh.stops.iter().map(|s| s.model.as_deref()).collect::<Vec<_>>(), [None, Some("qwen"), None]);
    assert_eq!(fresh.home_stop_id, fresh.stops[1].id);
    for entry in &fresh.stops {
        let hex = entry.id.strip_prefix("stop_").unwrap();
        assert!(
            hex.len() == 8 && hex.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()),
            "{}",
            entry.id
        );
    }
    let unique: std::collections::BTreeSet<_> = fresh.stops.iter().map(|s| s.id.clone()).collect();
    assert_eq!(unique.len(), 3);
}

/// ts: settings:set takes the new-chat level, clears it with null, and refuses the slider itself
#[test]
fn settings_set_takes_the_new_chat_level_clears_it_with_null_and_refuses_the_slider_itself() {
    let patch = |value: Value| parse_agent_slider_settings_patch(value.as_object().unwrap());
    assert_eq!(patch(json!({"lastThinkingLevel": "high"})), Ok(Some(Some("high".to_owned()))));
    let cleared = patch(json!({"lastThinkingLevel": null})).unwrap();
    assert_eq!(cleared, Some(None), "present and cleared");
    assert_eq!(patch(json!({"lastModel": "gpt"})), Ok(None), "an absent level is left alone");
    assert!(patch(json!({"lastThinkingLevel": "turbo"})).unwrap_err().to_string().contains("Invalid thinking level"));
    let refused = patch(json!({"agentSlider": slider(vec![stop("a"), stop("b"), stop("c")])})).unwrap_err();
    assert!(refused.to_string().contains("its own settings call"));
}
