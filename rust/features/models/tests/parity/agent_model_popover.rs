//! port-of: renderer/components/agent-model-popover.test.tsx

use aiden_feature_models::Look;
use aiden_feature_models::fake::{FakeModelsHost, FakeWrite, provider, stop};
use aiden_feature_models::host::ModelSelection;
use aiden_feature_models::popover::{THUMB_KEY, TRIGGER_KEY, agent_model_popover};
use aiden_provider_prefs::agent_slider_view::AgentSliderSettings;
use aiden_rune_test::Harness;
use rune::{Cx, El};

fn view(s: &FakeModelsHost, _: &mut Cx<FakeModelsHost>) -> El {
    let look = Look::fallback(false);
    rune::col()
        .w_full()
        .h_full()
        .fill(look.p.window_base)
        .justify_end()
        .items_end()
        .padding(24.0)
        .child(agent_model_popover(s, &look))
}

/// Fast, Balanced (home), a stop whose provider isn't signed in, Smart, and an empty stop.
fn slider() -> AgentSliderSettings {
    AgentSliderSettings {
        stops: vec![
            stop("fast", "Fast", Some(("acme", "fast-model")), None),
            stop("balanced", "Balanced", Some(("acme", "mid-model")), None),
            stop("locked", "Locked", Some(("locked", "locked-model")), None),
            stop("smart", "Smart", Some(("acme", "smart-model")), Some("high")),
            stop("spare", "Spare", None, None),
        ],
        home_stop_id: "balanced".into(),
    }
}

fn open_popover(slider: Option<AgentSliderSettings>) -> Harness<FakeModelsHost> {
    let mut host = FakeModelsHost::with_providers(vec![
        provider(
            "acme",
            "Acme Cloud",
            "https://acme.invalid/v1",
            &["fast-model", "mid-model", "smart-model", "other-model"],
            false,
            true,
        ),
        provider("locked", "Locked Cloud", "https://locked.invalid/v1", &["locked-model"], true, false),
    ]);
    host.slider = slider;
    host.selection = ModelSelection { provider_id: "acme".into(), model: "mid-model".into(), thinking_level: None };
    let mut h = Harness::mount(host, view, (1280.0, 900.0), false);
    assert!(h.by_key(TRIGGER_KEY).unwrap().name().unwrap_or_default().contains("Choose a model"));
    h.click(TRIGGER_KEY);
    h.settle();
    h
}

fn button(h: &Harness<FakeModelsHost>, name: &str) -> aiden_rune_test::Node {
    h.all_by_role("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.contains(name)))
        .unwrap_or_else(|| panic!("button {name}"))
}

/// `document.activeElement === element`: the focused element's tree path (one element, never a
/// suffix match on keys).
fn focused_path<S>(h: &Harness<S>) -> Option<String> {
    h.focused_node().map(|n| n.info.path)
}

/// The tree path of the one element keyed `key` (it must be drawn).
fn element_path<S>(h: &Harness<S>, key: &str) -> Option<String> {
    Some(h.by_key(key).unwrap_or_else(|| panic!("{key} is drawn")).info.path)
}

/// ts: typing on the slider opens the model list filtered by that key
#[test]
fn typing_on_the_slider_opens_the_model_list_filtered_by_that_key() {
    let mut h = open_popover(Some(slider()));
    assert!(h.by_role("slider", "Agent Slider").is_some());
    assert_eq!(focused_path(&h), element_path(&h, THUMB_KEY), "opening focuses the thumb");
    h.press("o");
    assert!(h.by_role("combobox", "Chat model").is_some());
    assert_eq!(h.state().ui.popover.list.search.text, "o");
    assert!(h.by_role("slider", "Agent Slider").is_none());
}

/// ts: Other models… opens the full list, and a model from it changes the model only
#[test]
fn other_models_opens_the_full_list_and_a_model_from_it_changes_the_model_only() {
    let mut h = open_popover(Some(slider()));
    let other = button(&h, "Other models");
    h.click_node(&other);
    assert!(h.by_role("heading", "Other models").is_some());
    let option =
        h.all_by_role("option").into_iter().find(|o| o.name().is_some_and(|n| n.contains("Other Model"))).unwrap();
    h.click_node(&option);
    assert_eq!(h.state().picks, vec![("acme".to_owned(), "other-model".to_owned())]);
    assert!(h.state().stops.is_empty());
}

/// Return presses the popover's buttons, as it does any `<button>`.
#[test]
fn return_opens_other_models_with_the_filter_focused() {
    let mut h = open_popover(Some(slider()));
    let other = button(&h, "Other models").key().to_owned();
    h.focus(&other);
    h.press("Enter");
    h.settle();
    assert!(h.by_role("combobox", "Chat model").expect("the filter").info.focused);
}

/// ts: Back from the list returns to the slider
#[test]
fn back_from_the_list_returns_to_the_slider() {
    let mut h = open_popover(Some(slider()));
    let other = button(&h, "Other models");
    h.click_node(&other);
    let back = h.by_role("button", "Back to slider").unwrap();
    h.click_node(&back);
    assert!(h.by_role("slider", "Agent Slider").is_some());
}

/// ts: Customize slider… opens the slider's Settings section
#[test]
fn customize_slider_opens_the_slider_s_settings_section() {
    let mut h = open_popover(Some(slider()));
    let customize = button(&h, "Customize slider");
    h.click_node(&customize);
    assert_eq!(h.state().sections, vec!["agentSlider".to_owned()]);
}

fn open_at(slider: Option<AgentSliderSettings>, selection: (&str, &str, Option<&str>)) -> Harness<FakeModelsHost> {
    let mut h = mount_at(slider, selection);
    h.click(TRIGGER_KEY);
    h.settle();
    h
}

fn mount_at(slider: Option<AgentSliderSettings>, selection: (&str, &str, Option<&str>)) -> Harness<FakeModelsHost> {
    let mut host = FakeModelsHost::with_providers(vec![
        provider(
            "acme",
            "Acme Cloud",
            "https://acme.invalid/v1",
            &["fast-model", "mid-model", "smart-model", "other-model"],
            false,
            true,
        ),
        provider("locked", "Locked Cloud", "https://locked.invalid/v1", &["locked-model"], true, false),
    ]);
    host.slider = slider;
    host.selection = ModelSelection {
        provider_id: selection.0.into(),
        model: selection.1.into(),
        thinking_level: selection.2.map(str::to_owned),
    };
    Harness::mount(host, view, (1280.0, 900.0), false)
}

/// The slider's `[aria-valuenow, aria-valuetext]`.
fn thumb(h: &Harness<FakeModelsHost>) -> (f64, String) {
    let node = crate::a11y_node(h, THUMB_KEY).expect("thumb");
    let now = node.get("range").and_then(|r| r.get(0)).and_then(serde_json::Value::as_f64).unwrap_or(f64::NAN);
    (now, node.get("value").and_then(serde_json::Value::as_str).unwrap_or_default().to_owned())
}

fn thumb_range(h: &Harness<FakeModelsHost>) -> (f64, f64) {
    let node = crate::a11y_node(h, THUMB_KEY).expect("thumb");
    let r = node.get("range").expect("range");
    (r.get(1).and_then(serde_json::Value::as_f64).unwrap(), r.get(2).and_then(serde_json::Value::as_f64).unwrap())
}

fn key_on_thumb(h: &mut Harness<FakeModelsHost>, key: &str) {
    h.focus(THUMB_KEY);
    h.press(key);
    h.settle();
}

fn stop_pick(p: &str, m: &str, l: Option<&str>) -> (String, String, Option<String>) {
    (p.to_owned(), m.to_owned(), l.map(str::to_owned))
}

/// ts: on a stop the thumb reads the stop, its model and effort; it always has a valid value
#[test]
fn on_a_stop_the_thumb_reads_the_stop_its_model_and_effort_it_always_has_a_valid_value() {
    let mut h = mount_at(Some(slider()), ("acme", "mid-model", None));
    // The trigger shows the stop's name and still says which model runs.
    let name = h.by_key(TRIGGER_KEY).and_then(|t| t.name().map(str::to_owned)).unwrap_or_default();
    let shows_stop = h.elements().iter().any(|e| e.text.as_deref() == Some("Balanced"));
    h.click(TRIGGER_KEY);
    h.settle();
    assert_eq!(thumb_range(&h), (1.0, 5.0));
    assert_eq!(thumb(&h), (2.0, "Balanced, Mid Model".to_owned()));
    assert!(name.starts_with("Selected model:"), "{name}");
    assert!(name.contains("Mid Model, Balanced on the Agent Slider"), "{name}");
    assert!(shows_stop, "the trigger shows the stop's name");
}

/// ts: a chat on no stop is Custom: the thumb rests on the home stop and names the model
#[test]
fn a_chat_on_no_stop_is_custom_the_thumb_rests_on_the_home_stop_and_names_the_model() {
    let h = open_at(Some(slider()), ("acme", "other-model", None));
    assert_eq!(thumb(&h), (2.0, "Custom: Other Model".to_owned()));
    let h = open_at(Some(slider()), ("acme", "mid-model", Some("low")));
    assert!(thumb(&h).1.starts_with("Custom: Mid Model"), "{:?}", thumb(&h));
}

/// ts: arrow keys, Home and End move only among stops that can run
#[test]
fn arrow_keys_home_and_end_move_only_among_stops_that_can_run() {
    let mut h = open_at(Some(slider()), ("acme", "mid-model", None));
    key_on_thumb(&mut h, "ArrowRight");
    assert_eq!(h.state().stops.last(), Some(&stop_pick("acme", "smart-model", Some("high"))));
    assert_eq!(thumb(&h), (4.0, "Smart, Smart Model, High".to_owned()));
    key_on_thumb(&mut h, "ArrowRight");
    key_on_thumb(&mut h, "End");
    assert_eq!(h.state().stops.len(), 1);
    key_on_thumb(&mut h, "Home");
    assert_eq!(h.state().stops.last(), Some(&stop_pick("acme", "fast-model", None)));
    key_on_thumb(&mut h, "ArrowLeft");
    assert_eq!(h.state().stops.len(), 2);
}

/// ts: in Custom a step starts from the home stop
#[test]
fn in_custom_a_step_starts_from_the_home_stop() {
    let mut h = open_at(Some(slider()), ("acme", "other-model", None));
    key_on_thumb(&mut h, "ArrowLeft");
    assert_eq!(h.state().stops, vec![stop_pick("acme", "fast-model", None)]);
}

/// ts: clicking a stop that can run moves the chat; one that can't asks for a model instead
#[test]
fn clicking_a_stop_that_can_run_moves_the_chat_one_that_can_t_asks_for_a_model_instead() {
    let mut h = open_at(Some(slider()), ("acme", "mid-model", None));
    assert!(h.click("agent-slider-stop-0"));
    h.settle();
    assert_eq!(h.state().stops, vec![stop_pick("acme", "fast-model", None)]);
    assert!(h.click("agent-slider-stop-2"));
    h.settle();
    assert_eq!(h.state().stops.len(), 1, "an unavailable stop never moves the chat");
    assert!(h.by_role("heading", "Choose a model for Locked").is_some());
    assert!(h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Sign in to Locked Cloud"))));
    let filter = h.by_role("combobox", "Chat model").expect("filter");
    h.focus(filter.key());
    h.press("Escape");
    h.settle();
    assert!(h.by_role("slider", "Agent Slider").is_some());
    assert!(!h.state().writes.iter().any(|w| matches!(w, FakeWrite::Slider(_))), "Escape saves nothing");
}

/// ts: choosing a model for an unavailable stop saves it on the stop and moves the chat there
#[test]
fn choosing_a_model_for_an_unavailable_stop_saves_it_on_the_stop_and_moves_the_chat_there() {
    let mut h = open_at(Some(slider()), ("acme", "mid-model", None));
    assert!(h.click("agent-slider-stop-4"));
    h.settle();
    assert!(h.by_role("heading", "Choose a model for Spare").is_some());
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Choose a model")));
    let option =
        h.all_by_role("option").into_iter().find(|o| o.name().is_some_and(|n| n.contains("Other Model"))).unwrap();
    h.click_node(&option);
    h.settle();
    assert_eq!(h.state().stops, vec![stop_pick("acme", "other-model", None)]);
    assert!(h.state().picks.is_empty(), "a reassign is a stop pick, not a list pick");
    let saved = h.state().slider.clone().unwrap();
    assert_eq!(saved.stops[4], stop("spare", "Spare", Some(("acme", "other-model")), None));
    assert_eq!(saved.stops[..4], slider().stops[..4]);
    assert!(h.by_role("slider", "Agent Slider").is_none());
}

/// ts: each stop that can't run has a keyboard path to choosing its model
#[test]
fn each_stop_that_can_t_run_has_a_keyboard_path_to_choosing_its_model() {
    let mut h = open_at(Some(slider()), ("acme", "mid-model", None));
    let list = h.by_role("list", "Stops without a model to run").expect("fix list");
    let [x, y, w, hh] = list.info.rect;
    let fixes: Vec<_> = h
        .all_by_role("button")
        .into_iter()
        .filter(|b| {
            let [bx, by, ..] = b.info.rect;
            bx >= x && bx < x + w && by >= y && by < y + hh
        })
        .collect();
    let names: Vec<_> = fixes.iter().map(|b| b.name().unwrap_or_default().to_owned()).collect();
    assert_eq!(names, vec!["Locked · Sign in to Locked Cloud".to_owned(), "Spare · Choose a model".to_owned()]);
    let spare = fixes[1].clone();
    assert!(spare.info.focusable);
    h.focus(spare.key());
    assert_eq!(focused_path(&h), Some(spare.info.path.clone()), "the button takes keyboard focus");
    h.click_node(&spare);
    h.settle();
    assert!(h.by_role("heading", "Choose a model for Spare").is_some());
    assert!(h.state().stops.is_empty(), "opening reassign never moves the chat");
}

/// ts: reset returns to the home stop and is off while the chat is already there
#[test]
fn reset_returns_to_the_home_stop_and_is_off_while_the_chat_is_already_there() {
    let mut h = open_at(Some(slider()), ("acme", "mid-model", None));
    let reset = h.by_role("button", "Reset to Balanced").expect("reset");
    assert!(crate::states(&h, reset.key()).iter().any(|s| s == "disabled"), "{:?}", crate::states(&h, reset.key()));
    key_on_thumb(&mut h, "Home");
    let reset = h.by_role("button", "Reset to Balanced").expect("reset");
    assert!(!crate::states(&h, reset.key()).iter().any(|s| s == "disabled"));
    h.click_node(&reset);
    h.settle();
    assert_eq!(h.state().stops.last(), Some(&stop_pick("acme", "mid-model", None)));
}

/// ts: with no saved slider, opening the popover seeds one around the model in use, once
#[test]
fn with_no_saved_slider_opening_the_popover_seeds_one_around_the_model_in_use_once() {
    let h = open_at(None, ("acme", "mid-model", None));
    assert!(h.by_role("slider", "Agent Slider").is_some());
    let seeds = h.state().writes.iter().filter(|w| matches!(w, FakeWrite::Seed { .. })).count();
    assert_eq!(seeds, 1);
    let seeded = h.state().slider.clone().unwrap();
    let home = seeded.stops.iter().find(|s| s.id == seeded.home_stop_id).unwrap();
    assert_eq!((home.provider_id.as_deref(), home.model.as_deref()), (Some("acme"), Some("mid-model")));
    assert!(!thumb(&h).1.starts_with("Custom"), "{:?}", thumb(&h));
}

/// ts: a stop list where nothing can run leaves the chat in Custom
#[test]
fn a_stop_list_where_nothing_can_run_leaves_the_chat_in_custom() {
    let offline = AgentSliderSettings {
        stops: vec![
            stop("a", "A", Some(("locked", "locked-model")), None),
            stop("b", "B", None, None),
            stop("c", "C", Some(("gone", "x")), None),
        ],
        home_stop_id: "a".into(),
    };
    let mut h = open_at(Some(offline), ("acme", "mid-model", None));
    assert!(thumb(&h).1.starts_with("Custom: "), "{:?}", thumb(&h));
    key_on_thumb(&mut h, "ArrowRight");
    assert!(h.state().stops.is_empty());
    assert!(h.click("agent-slider-stop-2"));
    h.settle();
    assert!(h.by_role("heading", "Choose a model for C").is_some());
    assert!(h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("gone was removed"))));
}

/// ts: a drag snaps the thumb from stop to stop and moves the chat once, where it is let go
#[test]
fn a_drag_snaps_the_thumb_from_stop_to_stop_and_moves_the_chat_once_where_it_is_let_go() {
    let mut h = open_popover(Some(slider()));
    let track = h.by_key("agent-slider-track").expect("slider track").info.rect;
    let cy = track[1] + track[3] / 2.0;
    let start_x = track[0] + track[2] * 0.25;
    let smart_x = track[0] + track[2] * 0.78;

    h.rt.pointer_down(start_x, cy);
    h.rt.frame(0.0);
    h.rt.pointer_move(smart_x, cy);
    h.rt.frame(0.0);
    assert_eq!(thumb(&h).1, "Smart, Smart Model, High");
    let while_dragging_x = h.by_key(THUMB_KEY).expect("thumb").info.rect[0];
    assert!(h.state().stops.is_empty(), "a drag moves the chat only when it is let go");

    h.rt.pointer_up(smart_x, cy);
    h.settle();
    assert_eq!(h.state().stops, vec![("acme".to_owned(), "smart-model".to_owned(), Some("high".to_owned()))]);
    assert_eq!(thumb(&h).0, 4.0);
    let after_x = h.by_key(THUMB_KEY).expect("thumb").info.rect[0];
    assert!((after_x - while_dragging_x).abs() < 0.5, "mid-drag the thumb already sat on Smart");
}

/// ts: AgentSlider syncs its thumb element with both object and callback thumbRef props and focuses on track press
#[test]
fn agent_slider_syncs_its_thumb_element_and_focuses_on_track_press() {
    let mut h = open_popover(Some(slider()));
    h.update(|_, tx| tx.blur());
    h.settle();
    let track = h.by_key("agent-slider-track").expect("slider track").info.rect;
    let cy = track[1] + track[3] / 2.0;
    h.rt.pointer_down(track[0] + 10.0, cy);
    h.rt.frame(0.0);
    assert_eq!(focused_path(&h), element_path(&h, THUMB_KEY), "track press focuses the thumb");
    h.rt.pointer_up(track[0] + 10.0, cy);
    h.settle();
}

/// Radix `PopoverTrigger`: the closed trigger says it opens a dialog (`aria-haspopup="dialog"`)
/// and is not expanded. (React's open trigger stays exposed, `modal = false`; Rune's modal popover
/// hides it, a known Rune gap, so the open state is not asserted here.)
#[test]
fn the_trigger_announces_its_dialog_popup() {
    let closed = mount_at(Some(slider()), ("acme", "mid-model", None));
    let node = crate::a11y_node(&closed, TRIGGER_KEY).expect("the trigger");
    assert_eq!(node["hasPopup"], "dialog", "{node}");
    assert!(!node.to_string().contains("\"expanded\""), "closed: {node}");

    let open = open_at(Some(slider()), ("acme", "mid-model", None));
    assert!(crate::a11y_node(&open, aiden_feature_models::popover::POPOVER_KEY).is_some());
}

#[test]
fn outside_wheel_and_escape_dismiss_the_popover_and_return_focus_to_the_trigger() {
    let mut h = open_at(Some(slider()), ("acme", "mid-model", None));
    assert!(h.state().ui.popover.open);
    // Non-momentum wheel outside the popover dismisses it like a transient popover.
    h.rt.pointer_move(10.0, 10.0);
    h.rt.wheel(10.0, 10.0, -40.0);
    h.settle();
    assert!(!h.state().ui.popover.open, "outside wheel dismisses the popover");
    assert_eq!(focused_path(&h), element_path(&h, TRIGGER_KEY), "dismissal returns focus to the trigger");

    // Reopening and pressing Escape closes the popover and returns focus to the trigger.
    h.click(TRIGGER_KEY);
    h.settle();
    assert!(h.state().ui.popover.open);
    h.press("Escape");
    h.settle();
    assert!(!h.state().ui.popover.open, "Escape dismisses the popover");
    assert_eq!(focused_path(&h), element_path(&h, TRIGGER_KEY), "Escape returns focus to the trigger");
}
