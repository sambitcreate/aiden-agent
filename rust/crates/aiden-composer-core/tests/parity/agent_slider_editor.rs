//! port-of: renderer/lib/agent-slider-editor.test.ts

use aiden_composer_core::agent_slider::{AgentSliderSettings, AgentSliderStop, parse_agent_slider_patch};
use aiden_composer_core::agent_slider_editor::{
    AgentSliderChoice, AgentSliderLadderModel, AgentSliderTemplateModel, add_agent_slider_stop,
    agent_slider_label_error, assign_agent_slider_stop, effort_ladder_template, local_to_cloud_template,
    move_agent_slider_stop, remove_agent_slider_stop, rename_agent_slider_stop,
};

fn ids(prefix: &str) -> impl FnMut() -> String {
    let prefix = prefix.to_owned();
    let mut next = 0;
    move || {
        next += 1;
        format!("{prefix}_{next}")
    }
}

fn stop(id: &str, label: &str, model: Option<&str>, level: Option<&str>) -> AgentSliderStop {
    AgentSliderStop {
        id: id.into(),
        label: label.into(),
        provider_id: model.map(|_| "p".to_owned()),
        model: model.map(str::to_owned),
        thinking_level: level.map(str::to_owned),
    }
}

fn base() -> AgentSliderSettings {
    AgentSliderSettings {
        home_stop_id: "b".into(),
        stops: vec![
            stop("a", "Fast", Some("fast"), None),
            stop("b", "Stop 4", Some("mid"), None),
            stop("c", "Smart", Some("smart"), Some("high")),
        ],
    }
}

fn stop_ids(slider: &AgentSliderSettings) -> Vec<&str> {
    slider.stops.iter().map(|stop| stop.id.as_str()).collect()
}

/// ts: every edit gives a slider main's parser accepts as it is
#[test]
fn every_edit_gives_a_slider_mains_parser_accepts_as_it_is() {
    let base = base();
    let edits = [
        add_agent_slider_stop(&base, ids("new")).unwrap(),
        remove_agent_slider_stop(&add_agent_slider_stop(&base, ids("new")).unwrap(), "b"),
        move_agent_slider_stop(&base, "a", 1),
        rename_agent_slider_stop(&base, "a", "  Quick  "),
        assign_agent_slider_stop(
            &base,
            "a",
            &AgentSliderChoice { provider_id: "q", model: "m", levels: &["low", "high"], default_level: Some("low") },
        ),
        effort_ladder_template(
            &AgentSliderLadderModel { provider_id: "p", model: "smart", levels: &["low", "medium", "high"] },
            ids("lad"),
        )
        .unwrap()
        .unwrap(),
        local_to_cloud_template(
            None,
            Some(&AgentSliderTemplateModel { provider_id: "p".into(), model: "mid".into(), thinking_level: None }),
            ids("ltc"),
        )
        .unwrap(),
    ];
    for slider in edits {
        assert_eq!(parse_agent_slider_patch(&slider.to_value()).as_ref(), Ok(&slider));
    }
}

/// ts: a new stop gets the next free Stop number and no model
#[test]
fn a_new_stop_gets_the_next_free_stop_number_and_no_model() {
    let added = add_agent_slider_stop(&base(), ids("new")).unwrap();
    // "Stop 4" is taken by a renamed stop, so the fourth stop is "Stop 5".
    assert_eq!(added.stops[3], stop("new_1", "Stop 5", None, None));
}

/// ts: stop counts stay within 3 to 7
#[test]
fn stop_counts_stay_within_3_to_7() {
    let base = base();
    assert_eq!(remove_agent_slider_stop(&base, "a"), base);
    let mut full = base;
    for count in 0..6 {
        full = add_agent_slider_stop(&full, ids(&format!("n{count}"))).unwrap();
    }
    assert_eq!(full.stops.len(), 7);
    assert_eq!(add_agent_slider_stop(&full, ids("more")).unwrap(), full);
}

/// ts: removing the home stop moves home to the middle of what is left
#[test]
fn removing_the_home_stop_moves_home_to_the_middle_of_what_is_left() {
    let four = add_agent_slider_stop(&base(), ids("new")).unwrap();
    let removed = remove_agent_slider_stop(&four, "b");
    assert_eq!(stop_ids(&removed), ["a", "c", "new_1"]);
    assert_eq!(removed.home_stop_id, "c");
}

/// ts: moves stop at the ends
#[test]
fn moves_stop_at_the_ends() {
    let base = base();
    assert_eq!(move_agent_slider_stop(&base, "a", -1), base);
    assert_eq!(move_agent_slider_stop(&base, "c", 1), base);
    assert_eq!(stop_ids(&move_agent_slider_stop(&base, "c", -1)), ["a", "c", "b"]);
}

/// ts: an invalid name says why and leaves the slider alone
#[test]
fn an_invalid_name_says_why_and_leaves_the_slider_alone() {
    assert_eq!(agent_slider_label_error("").as_deref(), Some("Give this stop a name."));
    assert_eq!(agent_slider_label_error(&"x".repeat(25)).as_deref(), Some("Use 24 characters or fewer."));
    assert_eq!(
        agent_slider_label_error("bad\u{0007}").as_deref(),
        Some("Remove the control characters from this name.")
    );
    assert_eq!(agent_slider_label_error(&"x".repeat(24)), None);
    assert_eq!(rename_agent_slider_stop(&base(), "a", "  "), base());
}

/// ts: a reassigned stop keeps its effort when the new model has it, else takes the default
#[test]
fn a_reassigned_stop_keeps_its_effort_when_the_new_model_has_it_else_takes_the_default() {
    let base = base();
    let kept = assign_agent_slider_stop(
        &base,
        "c",
        &AgentSliderChoice {
            provider_id: "q",
            model: "other",
            levels: &["low", "medium", "high"],
            default_level: Some("medium"),
        },
    );
    assert_eq!(kept.stops[2].thinking_level.as_deref(), Some("high"));
    let defaulted = assign_agent_slider_stop(
        &base,
        "c",
        &AgentSliderChoice {
            provider_id: "q",
            model: "other",
            levels: &["low", "medium"],
            default_level: Some("medium"),
        },
    );
    assert_eq!(defaulted.stops[2].thinking_level.as_deref(), Some("medium"));
    let none = assign_agent_slider_stop(
        &base,
        "c",
        &AgentSliderChoice { provider_id: "q", model: "plain", levels: &[], default_level: None },
    );
    assert_eq!(none.stops[2].thinking_level, None);
}

/// ts: the effort ladder needs three levels and puts home in the middle
#[test]
fn the_effort_ladder_needs_three_levels_and_puts_home_in_the_middle() {
    assert!(
        effort_ladder_template(
            &AgentSliderLadderModel { provider_id: "p", model: "m", levels: &["low", "high"] },
            ids("x")
        )
        .is_none()
    );
    let ladder = effort_ladder_template(
        &AgentSliderLadderModel { provider_id: "p", model: "m", levels: &["off", "low", "medium", "high", "xhigh"] },
        ids("lad"),
    )
    .unwrap()
    .unwrap();
    let levels: Vec<_> = ladder.stops.iter().map(|stop| stop.thinking_level.as_deref()).collect();
    assert_eq!(levels, [Some("off"), Some("low"), Some("medium"), Some("high"), Some("xhigh")]);
    assert_eq!(ladder.home_stop_id, ladder.stops[2].id);
}

/// ts: Local to cloud leaves a stop empty when there is no model for it
#[test]
fn local_to_cloud_leaves_a_stop_empty_when_there_is_no_model_for_it() {
    let slider = local_to_cloud_template(None, None, ids("ltc")).unwrap();
    let pairs: Vec<_> = slider.stops.iter().map(|stop| (stop.label.as_str(), stop.model.as_deref())).collect();
    assert_eq!(pairs, [("Local", None), ("Balanced", None), ("Cloud", None)]);
    assert_eq!(slider.home_stop_id, slider.stops[1].id);
}
