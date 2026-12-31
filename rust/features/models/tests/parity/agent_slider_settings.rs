//! port-of: renderer/components/settings/agent-slider-settings.test.tsx
//!
//! Settings → Agent Slider. The TS IPC server (`settings:setAgentSlider`, `settleSave`) is
//! [`FakeModelsHost`]: `slider_saves` records every save it was asked for, `save_plan` decides
//! each one (keep, refuse, or hold until the test answers), and `action_toast` is the one action
//! toast with its Undo. The 500 ms name pause runs on the fake clock through `tick` (the host's
//! poll in the app).

use std::collections::{BTreeMap, HashMap};

use aiden_feature_models::Look;
use aiden_feature_models::fake::{FakeModelsHost, FakeToast, FakeWrite, SavePlan, provider, stop};
use aiden_feature_models::host::ModelSelection;
use aiden_feature_models::slider::THUMB_KEY;
use aiden_feature_models::slider_settings::{
    ADD_KEY, ANNOUNCEMENT_KEY, LABEL_SAVE_DELAY_MS, REPLACE_DIALOG_KEY, SAVE_BANNER_KEY, TEMPLATES_KEY,
    finish_agent_slider_save, move_key, name_key, page, tick, undo_from_toast,
};
use aiden_provider_prefs::agent_slider_view::{AgentSliderSettings, AgentSliderStop};
use aiden_provider_prefs::types::{ModelInfo, Provider, ProviderModelMetadata};
use aiden_rune_test::{Harness, Node};
use rune::{Cx, El};

use crate::{a11y_node, field, states};

const SAVE_ERROR: &str = "Aiden couldn’t save the Agent Slider.";

fn acme() -> Provider {
    let mut p = provider(
        "acme",
        "Acme Cloud",
        "https://acme.invalid/v1",
        &["fast-model", "mid-model", "smart-model"],
        false,
        true,
    );
    p.kind = "openai".into();
    p.is_builtin = Some(true);
    p.model_metadata = Some(BTreeMap::from([(
        "smart-model".to_owned(),
        ProviderModelMetadata {
            thinking_levels: Some(vec!["low".into(), "medium".into(), "high".into()]),
            ..ProviderModelMetadata::default()
        },
    )]));
    p
}

fn lab() -> Provider {
    let mut p = provider("lab", "Home Lab", "http://127.0.0.1:1234/v1", &["tiny-local"], false, true);
    p.kind = "openai".into();
    p
}

fn info(id: &str, name: &str, reasoning: Option<bool>) -> ModelInfo {
    ModelInfo { id: id.into(), name: Some(name.into()), reasoning, ..ModelInfo::default() }
}

/// `MODEL_INFO`.
fn catalog() -> HashMap<String, HashMap<String, ModelInfo>> {
    HashMap::from([
        (
            "acme".to_owned(),
            HashMap::from([
                ("fast-model".to_owned(), info("fast-model", "Fast Model", None)),
                ("mid-model".to_owned(), info("mid-model", "Mid Model", None)),
                ("smart-model".to_owned(), info("smart-model", "Smart Model", Some(true))),
            ]),
        ),
        ("lab".to_owned(), HashMap::from([("tiny-local".to_owned(), info("tiny-local", "Tiny Local", None))])),
    ])
}

/// `threeStops`.
fn three_stops() -> AgentSliderSettings {
    AgentSliderSettings {
        stops: vec![
            stop("fast", "Fast", Some(("acme", "fast-model")), None),
            stop("mid", "Balanced", Some(("acme", "mid-model")), None),
            stop("smart", "Smart", Some(("acme", "smart-model")), Some("medium")),
        ],
        home_stop_id: "mid".into(),
    }
}

fn view(s: &FakeModelsHost, _: &mut Cx<FakeModelsHost>) -> El {
    let look = Look::fallback(false);
    rune::col().w_full().h_full().fill(look.p.window_base).padding(24.0).child(page(s, &look))
}

/// `mount`: new chats start on Acme's mid model.
fn mount(slider: Option<AgentSliderSettings>, plan: &[SavePlan]) -> Harness<FakeModelsHost> {
    let mut host = FakeModelsHost::with_providers(vec![acme(), lab()]);
    host.catalog = Some(catalog());
    host.slider = slider;
    host.save_plan = plan.to_vec();
    host.new_chat =
        Some(ModelSelection { provider_id: "acme".into(), model: "mid-model".into(), thinking_level: None });
    let mut h = Harness::mount(host, view, (1280.0, 1400.0), false);
    h.settle();
    h
}

fn saves(h: &Harness<FakeModelsHost>) -> Vec<AgentSliderSettings> {
    h.state().slider_saves.clone()
}

fn last_saved(h: &Harness<FakeModelsHost>) -> Option<AgentSliderSettings> {
    h.state().slider_saves.last().cloned()
}

fn seeds(h: &Harness<FakeModelsHost>) -> Vec<FakeWrite> {
    h.state().writes.iter().filter(|w| matches!(w, FakeWrite::Seed { .. })).cloned().collect()
}

/// The one element of `role` named exactly `name`.
fn by_role(h: &Harness<FakeModelsHost>, role: &str, name: &str) -> Node {
    h.by_role(role, name).unwrap_or_else(|| panic!("{role} {name:?}"))
}

fn is_home(h: &Harness<FakeModelsHost>, label: &str) -> bool {
    let radio = by_role(h, "radio", &format!("Home stop: {label}"));
    states(h, radio.key()).iter().any(|s| s == "checked")
}

fn aria_disabled(h: &Harness<FakeModelsHost>, node: &Node) -> bool {
    states(h, node.key()).iter().any(|s| s == "disabled")
}

fn description(h: &Harness<FakeModelsHost>, node: &Node) -> Option<String> {
    field(h, node.key(), "description")
}

/// `stopNames`: the name fields' values, left to right.
fn stop_names(h: &Harness<FakeModelsHost>) -> Vec<String> {
    h.all_by_role("textbox")
        .into_iter()
        .filter(|n| n.name().is_some_and(|name| name.starts_with("Name of stop")))
        .map(|n| field(h, n.key(), "value").unwrap_or_default())
        .collect()
}

/// `fireEvent.change` on a stop's name field: focus it, select its text and type the new value.
fn change_name(h: &mut Harness<FakeModelsHost>, stop_id: &str, value: &str) {
    h.focus(&name_key(stop_id));
    h.press("mod+a");
    h.type_text(value);
}

/// `fireEvent.blur` on the focused field.
fn blur(h: &mut Harness<FakeModelsHost>) {
    h.update(|_, tx| tx.blur());
    h.settle();
}

/// Time passes on the fake clock and the host's poll runs.
fn wait(h: &mut Harness<FakeModelsHost>, ms: i64) {
    h.update(|s, _| s.now += ms);
    h.update(|s, tx| {
        tick(s, tx);
    });
    h.settle();
}

/// The action toast offers Undo with this text, and the test presses it.
fn press_undo(h: &mut Harness<FakeModelsHost>, text: &str) {
    assert_eq!(h.state().action_toast, Some((text.to_owned(), true)), "the toast offers Undo");
    h.update(|s, _| undo_from_toast(s));
    h.settle();
}

fn toasted(h: &Harness<FakeModelsHost>, text: &str) -> bool {
    h.state().toasts.iter().any(|t| match t {
        FakeToast::Info(s) | FakeToast::Success(s) | FakeToast::Error(s) => s == text,
    })
}

fn click(h: &mut Harness<FakeModelsHost>, node: &Node) {
    h.click_node(node);
    h.settle();
}

/// ts: each stop is a row with its name, model and effort, and the preview rests on home
#[test]
fn each_stop_is_a_row_with_its_name_model_and_effort_and_the_preview_rests_on_home() {
    let h = mount(Some(three_stops()), &[]);
    assert_eq!(stop_names(&h), ["Fast", "Balanced", "Smart"]);
    by_role(&h, "button", "Model for Smart: Smart Model. Choose a model.");
    let preview = by_role(&h, "slider", "Agent Slider");
    assert_eq!(preview.key(), h.by_key(THUMB_KEY).unwrap().key());
    let value = a11y_node(&h, preview.key()).and_then(|n| n.get("value").and_then(|v| v.as_str().map(str::to_owned)));
    assert!(value.as_deref().unwrap_or_default().starts_with("Balanced, Mid Model"), "{value:?}");
    assert!(is_home(&h, "Balanced"));
}

/// ts: at 3 stops Remove does nothing and says why
#[test]
fn at_3_stops_remove_does_nothing_and_says_why() {
    let mut h = mount(Some(three_stops()), &[]);
    let remove = by_role(&h, "button", "Remove Fast");
    assert!(aria_disabled(&h, &remove));
    assert_eq!(description(&h, &remove).as_deref(), Some("The slider needs at least 3 stops. Add one first."));
    click(&mut h, &remove);
    wait(&mut h, 20);
    assert_eq!(saves(&h).len(), 0);
    assert_eq!(stop_names(&h), ["Fast", "Balanced", "Smart"]);
}

/// ts: Add stop puts a uniquely named Choose a model stop at the end, up to 7, then says why not
#[test]
fn add_stop_puts_a_uniquely_named_choose_a_model_stop_at_the_end_up_to_7_then_says_why_not() {
    let mut slider = three_stops();
    slider.stops.extend([
        stop("s4", "Stop 5", None, None),
        stop("s5", "Extra", None, None),
        stop("s6", "More", None, None),
    ]);
    let mut h = mount(Some(slider), &[]);
    let add = by_role(&h, "button", "Add stop");
    click(&mut h, &add);
    assert_eq!(saves(&h).len(), 1);
    let added: AgentSliderStop = saves(&h)[0].stops[6].clone();
    // "Stop 7" is the seventh stop's name; nothing else is called that.
    assert_eq!(added.label, "Stop 7");
    assert_eq!(added.model, None);
    by_role(&h, "button", "Choose a model for Stop 7");

    let add = by_role(&h, "button", "Add stop");
    assert_eq!(add.key(), h.by_key(ADD_KEY).unwrap().key());
    assert!(aria_disabled(&h, &add));
    assert_eq!(description(&h, &add).as_deref(), Some("The slider holds up to 7 stops."));
    click(&mut h, &add);
    wait(&mut h, 20);
    assert_eq!(saves(&h).len(), 1);
}

/// ts: removing a stop above 3 saves without it, and a removed home moves to the middle
#[test]
fn removing_a_stop_above_3_saves_without_it_and_a_removed_home_moves_to_the_middle() {
    let mut slider = three_stops();
    slider.stops.push(stop("spare", "Spare", None, None));
    let mut h = mount(Some(slider), &[]);
    let remove = by_role(&h, "button", "Remove Balanced");
    click(&mut h, &remove);
    let saved = last_saved(&h).expect("saved");
    assert_eq!(saved.stops.iter().map(|s| s.label.as_str()).collect::<Vec<_>>(), ["Fast", "Smart", "Spare"]);
    assert_eq!(saved.home_stop_id, "smart");
}

/// ts: the move buttons reorder by keyboard, keep focus and announce the new place
#[test]
fn the_move_buttons_reorder_by_keyboard_keep_focus_and_announce_the_new_place() {
    let mut h = mount(Some(three_stops()), &[]);
    let down = by_role(&h, "button", "Move Fast down");
    assert!(aria_disabled(&h, &by_role(&h, "button", "Move Fast up")));
    h.focus(down.key());
    click(&mut h, &down);
    let saved = last_saved(&h).expect("saved");
    assert_eq!(saved.stops.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(), ["mid", "fast", "smart"]);
    assert_eq!(stop_names(&h), ["Balanced", "Fast", "Smart"]);
    let focused = h.focused_node().expect("focus stays on a control");
    assert_eq!(focused.key(), by_role(&h, "button", "Move Fast down").key());
    assert!(focused.key().ends_with(&move_key("down", "fast")));
    let announcement = h.by_key(ANNOUNCEMENT_KEY).expect("live region");
    assert_eq!(announcement.info.text.as_deref(), Some("Moved Fast to position 2 of 3"));
}

/// ts: a name saves after a pause; an invalid one shows why and is never saved
#[test]
fn a_name_saves_after_a_pause_an_invalid_one_shows_why_and_is_never_saved() {
    let mut h = mount(Some(three_stops()), &[]);
    change_name(&mut h, "fast", "Quick");
    assert_eq!(saves(&h).len(), 0, "typing waits for a pause");
    wait(&mut h, LABEL_SAVE_DELAY_MS);
    assert_eq!(saves(&h).len(), 1);
    assert_eq!(saves(&h)[0].stops[0].label, "Quick");

    let field_key = name_key("fast");
    change_name(&mut h, "fast", "   ");
    h.settle();
    let input = h.by_key(&field_key).unwrap();
    assert!(states(&h, input.key()).iter().any(|s| s == "invalid"), "{:?}", states(&h, input.key()));
    assert_eq!(description(&h, &input).as_deref(), Some("Give this stop a name."));
    change_name(&mut h, "fast", &"x".repeat(25));
    h.settle();
    let input = h.by_key(&field_key).unwrap();
    assert_eq!(description(&h, &input).as_deref(), Some("Use 24 characters or fewer."));
    blur(&mut h);
    wait(&mut h, 700);
    assert_eq!(saves(&h).len(), 1);
    let input = h.by_key(&field_key).unwrap();
    assert!(states(&h, input.key()).iter().any(|s| s == "invalid"), "the bad name stays for fixing");
}

/// ts: choosing a home stop saves it, and Undo in the toast puts the old home back
#[test]
fn choosing_a_home_stop_saves_it_and_undo_in_the_toast_puts_the_old_home_back() {
    let mut h = mount(Some(three_stops()), &[]);
    let smart = by_role(&h, "radio", "Home stop: Smart");
    click(&mut h, &smart);
    assert_eq!(last_saved(&h).unwrap().home_stop_id, "smart");
    press_undo(&mut h, "Smart is now the home stop");
    assert_eq!(saves(&h).len(), 2);
    assert_eq!(last_saved(&h), Some(three_stops()));
    assert!(is_home(&h, "Balanced"));
}

/// ts: Undo after the slider changed elsewhere saves nothing and says so
#[test]
fn undo_after_the_slider_changed_elsewhere_saves_nothing_and_says_so() {
    let mut h = mount(Some(three_stops()), &[]);
    let smart = by_role(&h, "radio", "Home stop: Smart");
    click(&mut h, &smart);
    assert_eq!(h.state().action_toast, Some(("Smart is now the home stop".to_owned(), true)));
    // Another window (or the composer's reassign) saves a different slider.
    h.update(|s, _| s.slider = Some(AgentSliderSettings { home_stop_id: "fast".into(), ..three_stops() }));
    h.update(|s, _| undo_from_toast(s));
    h.settle();
    assert!(toasted(&h, "Can’t undo — the slider changed since"));
    assert_eq!(h.state().action_toast, Some(("Can’t undo — the slider changed since".to_owned(), false)));
    assert_eq!(saves(&h).len(), 1);
    assert!(is_home(&h, "Fast"));
}

/// ts: the effort select lists only the model's levels and is absent for a model without them
#[test]
fn the_effort_select_lists_only_the_model_s_levels_and_is_absent_for_a_model_without_them() {
    let mut h = mount(Some(three_stops()), &[]);
    let effort = by_role(&h, "combobox", "Effort for Smart");
    assert!(h.by_role("combobox", "Effort for Fast").is_none());
    assert!(h.by_role("combobox", "Effort for Balanced").is_none());
    click(&mut h, &effort);
    let options: Vec<String> = h.all_by_role("option").iter().filter_map(|o| o.name().map(str::to_owned)).collect();
    assert_eq!(options, ["Low", "Medium", "High"]);
    let high = by_role(&h, "option", "High");
    click(&mut h, &high);
    assert_eq!(last_saved(&h).unwrap().stops[2].thinking_level.as_deref(), Some("high"));
}

/// ts: a model chosen for an empty stop is saved on that stop
#[test]
fn a_model_chosen_for_an_empty_stop_is_saved_on_that_stop() {
    let mut slider = three_stops();
    slider.stops.push(stop("spare", "Spare", None, None));
    let mut h = mount(Some(slider), &[]);
    let choose = by_role(&h, "button", "Choose a model for Spare");
    click(&mut h, &choose);
    let smart = h
        .all_by_role("option")
        .into_iter()
        .find(|o| o.name().is_some_and(|n| n.contains("Smart Model")))
        .expect("Smart Model option");
    click(&mut h, &smart);
    assert_eq!(last_saved(&h).unwrap().stops[3], stop("spare", "Spare", Some(("acme", "smart-model")), Some("medium")));
}

/// ts: a stop that can't run says why
#[test]
fn a_stop_that_can_t_run_says_why() {
    let mut slider = three_stops();
    slider.stops[0] = stop("fast", "Fast", Some(("acme", "retired-model")), None);
    let h = mount(Some(slider), &[]);
    let trigger = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name().is_some_and(|n| n.starts_with("Model for Fast")))
        .expect("Model for Fast");
    assert_eq!(description(&h, &trigger).as_deref(), Some("Model not found"));
}

/// `openTemplates` + the menu item whose name holds `name`.
fn choose_template(h: &mut Harness<FakeModelsHost>, name: &str) {
    let trigger = by_role(h, "button", "Templates");
    assert_eq!(trigger.key(), h.by_key(TEMPLATES_KEY).unwrap().key());
    click(h, &trigger);
    let item = h
        .all_by_role("menuitem")
        .into_iter()
        .find(|m| m.name().is_some_and(|n| n.contains(name)))
        .unwrap_or_else(|| panic!("menuitem {name}"));
    click(h, &item);
}

/// ts: the Effort ladder template replaces the slider with one stop per level, home in the middle
#[test]
fn the_effort_ladder_template_replaces_the_slider_with_one_stop_per_level_home_in_the_middle() {
    let mut h = mount(Some(three_stops()), &[]);
    // The home stop's model has no levels, so the ladder uses the next model that has three.
    by_role(&h, "combobox", "Effort for Smart");
    choose_template(&mut h, "Effort ladder");
    let saved = last_saved(&h).expect("saved");
    assert_eq!(saved.stops.len(), 3);
    assert_eq!(
        saved
            .stops
            .iter()
            .map(|s| (s.provider_id.as_deref(), s.model.as_deref(), s.thinking_level.as_deref()))
            .collect::<Vec<_>>(),
        [
            (Some("acme"), Some("smart-model"), Some("low")),
            (Some("acme"), Some("smart-model"), Some("medium")),
            (Some("acme"), Some("smart-model"), Some("high")),
        ]
    );
    assert_eq!(saved.home_stop_id, saved.stops[1].id);
    assert!(toasted(&h, "Applied the Effort ladder"));
}

/// ts: Local to cloud puts the first local model, an empty Balanced and the new-chat model in place
#[test]
fn local_to_cloud_puts_the_first_local_model_an_empty_balanced_and_the_new_chat_model_in_place() {
    let mut h = mount(Some(three_stops()), &[]);
    by_role(&h, "combobox", "Effort for Smart");
    choose_template(&mut h, "Local to cloud");
    assert_eq!(saves(&h).len(), 1);
    let saved = last_saved(&h).unwrap();
    let without_ids: Vec<AgentSliderStop> =
        saved.stops.iter().map(|s| AgentSliderStop { id: String::new(), ..s.clone() }).collect();
    assert_eq!(
        without_ids,
        [
            stop("", "Local", Some(("lab", "tiny-local")), None),
            stop("", "Balanced", None, None),
            stop("", "Cloud", Some(("acme", "mid-model")), None),
        ]
    );
    assert_eq!(saved.home_stop_id, saved.stops[1].id);
    // A template is one action: Undo brings the whole old slider back.
    press_undo(&mut h, "Applied Local to cloud");
    assert_eq!(last_saved(&h), Some(three_stops()));
}

/// ts: with no slider saved, Set up builds one around the new-chat model
#[test]
fn with_no_slider_saved_set_up_builds_one_around_the_new_chat_model() {
    let mut host = FakeModelsHost::with_providers(vec![acme(), lab()]);
    host.new_chat =
        Some(ModelSelection { provider_id: "acme".into(), model: "mid-model".into(), thinking_level: None });
    // The models are still loading.
    host.catalog = None;
    let mut h = Harness::mount(host, view, (1280.0, 1400.0), false);
    h.settle();
    let set_up = by_role(&h, "button", "Set up the Agent Slider");
    // Disabled, with its reason, until the models have loaded.
    assert!(aria_disabled(&h, &set_up));
    assert_eq!(description(&h, &set_up).as_deref(), Some("Loading your models…"));
    h.update(|s, _| s.catalog = Some(catalog()));
    h.settle();
    let set_up = by_role(&h, "button", "Set up the Agent Slider");
    assert!(!aria_disabled(&h, &set_up));
    click(&mut h, &set_up);
    let seeds = seeds(&h);
    assert_eq!(seeds.len(), 1);
    let home = h.state().slider.as_ref().and_then(|s| s.stops.iter().find(|st| st.id == s.home_stop_id).cloned());
    assert_eq!(home.as_ref().and_then(|s| s.provider_id.as_deref()), Some("acme"));
    assert_eq!(home.as_ref().and_then(|s| s.model.as_deref()), Some("mid-model"));
    assert!(
        matches!(&seeds[0], FakeWrite::Seed { provider_id, model, .. } if provider_id == "acme" && model == "mid-model")
    );
    by_role(&h, "slider", "Agent Slider");
}

/// ts: an unreadable slider is explained and replaced only after confirming
#[test]
fn an_unreadable_slider_is_explained_and_replaced_only_after_confirming() {
    let mut host = FakeModelsHost::with_providers(vec![acme(), lab()]);
    host.catalog = Some(catalog());
    host.unreadable = true;
    host.new_chat =
        Some(ModelSelection { provider_id: "acme".into(), model: "mid-model".into(), thinking_level: None });
    let mut h = Harness::mount(host, view, (1280.0, 1400.0), false);
    h.settle();
    assert!(
        h.elements()
            .iter()
            .any(|e| e.text.as_deref().is_some_and(|t| t.starts_with("Your config.json Agent Slider can’t be read")))
    );
    let replace = by_role(&h, "button", "Replace");
    click(&mut h, &replace);
    let dialog = h.all_by_role("alertdialog");
    assert_eq!(dialog.len(), 1);
    assert_eq!(saves(&h).len(), 0, "nothing is written before confirming");
    let confirm = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name() == Some("Replace") && b.key().contains(REPLACE_DIALOG_KEY))
        .expect("the dialog's Replace");
    click(&mut h, &confirm);
    assert_eq!(saves(&h).len(), 1);
    let saved = &saves(&h)[0];
    let home = saved.stops.iter().find(|s| s.id == saved.home_stop_id).expect("home");
    assert_eq!(home.model.as_deref(), Some("mid-model"));
    by_role(&h, "slider", "Agent Slider");
}

/// ts: an older save that fails while a newer one is queued neither reports nor undoes the newer edit
#[test]
fn an_older_save_that_fails_while_a_newer_one_is_queued_neither_reports_nor_undoes_the_newer_edit() {
    let mut h = mount(Some(three_stops()), &[SavePlan::Hold]);
    let smart = by_role(&h, "radio", "Home stop: Smart");
    click(&mut h, &smart);
    assert_eq!(saves(&h).len(), 1);
    let fast = by_role(&h, "radio", "Home stop: Fast");
    click(&mut h, &fast);
    h.update(|s, _| {
        let result = s.resolve_held_save(false);
        finish_agent_slider_save(s, result);
    });
    h.settle();
    assert_eq!(saves(&h).len(), 2);
    assert_eq!(h.state().slider.as_ref().unwrap().home_stop_id, "fast");
    wait(&mut h, 50);
    assert!(is_home(&h, "Fast"), "the newer edit stays on screen");
    assert!(h.by_key(SAVE_BANNER_KEY).is_none(), "a superseded failure isn't reported");
}

/// ts: when the newest save fails, the editor reports it and shows what main kept
#[test]
fn when_the_newest_save_fails_the_editor_reports_it_and_shows_what_main_kept() {
    let mut h = mount(Some(three_stops()), &[SavePlan::Hold, SavePlan::Refuse]);
    let smart = by_role(&h, "radio", "Home stop: Smart");
    click(&mut h, &smart);
    assert_eq!(saves(&h).len(), 1);
    let fast = by_role(&h, "radio", "Home stop: Fast");
    click(&mut h, &fast);
    assert!(is_home(&h, "Fast"), "the edit shows before main answers");
    h.update(|s, _| {
        let result = s.resolve_held_save(true);
        finish_agent_slider_save(s, result);
    });
    h.settle();
    assert!(!toasted(&h, SAVE_ERROR), "the banner reports it, not a toast");
    assert!(h.by_key(SAVE_BANNER_KEY).is_some());
    assert_eq!(h.state().slider.as_ref().unwrap().home_stop_id, "smart");
    assert!(is_home(&h, "Smart"), "the editor settles on the slider main kept");

    // Retry saves the refused edit; the banner goes.
    assert!(h.click(&format!("{SAVE_BANNER_KEY}-retry")));
    h.settle();
    assert_eq!(h.state().slider.as_ref().unwrap().home_stop_id, "fast");
    assert!(is_home(&h, "Fast"));
    assert!(h.by_key(SAVE_BANNER_KEY).is_none());
}

/// Radix `RadioGroup` (agent-slider-settings.tsx `<RadioGroup aria-label="Home stop">`): Tab
/// reaches only the home radio, and the arrow keys move home to the next or previous stop
/// (looping), saving it and taking focus along.
#[test]
fn the_home_radios_rove_like_a_radio_group() {
    use aiden_feature_models::slider_settings::home_key;
    let mut h = mount(Some(three_stops()), &[]);
    h.focus(&name_key("fast"));
    h.press("shift+Tab");
    assert_ne!(h.focused().as_deref(), Some(home_key("fast").as_str()), "Tab skips a radio that is not home");

    h.focus(&home_key("mid"));
    h.press("ArrowDown");
    h.settle();
    assert!(is_home(&h, "Smart"), "ArrowDown moves home to the next stop");
    assert_eq!(last_saved(&h).map(|s| s.home_stop_id), Some("smart".to_owned()));
    assert_eq!(h.focused().as_deref(), Some(home_key("smart").as_str()));
    h.press("ArrowDown");
    h.settle();
    assert!(is_home(&h, "Fast"), "the group loops");
    h.press("ArrowUp");
    h.settle();
    assert!(is_home(&h, "Smart"));
}

/// Radix `Select` (the stop's effort): opening it focuses the chosen option, the arrows move
/// between options, Enter chooses, and Escape closes it with focus back on the trigger.
/// (Space and ArrowDown open it; Rune's combobox does not open on Enter.)
#[test]
fn the_effort_select_is_keyboard_operable() {
    use aiden_feature_models::slider_settings::{effort_key, effort_option_key};
    let mut h = mount(Some(three_stops()), &[]);
    h.focus(&effort_key("smart"));
    h.press("Space");
    h.settle();
    assert_eq!(h.focused().as_deref(), Some(effort_option_key("smart", "medium").as_str()), "the chosen option");
    h.press("ArrowDown");
    assert_eq!(h.focused().as_deref(), Some(effort_option_key("smart", "high").as_str()));
    h.press("Escape");
    h.settle();
    assert!(h.by_key(&effort_option_key("smart", "high")).is_none(), "Escape closes the list");
    assert_eq!(h.focused().as_deref(), Some(effort_key("smart").as_str()), "focus returns to the trigger");

    h.press("ArrowDown");
    h.settle();
    h.press("ArrowDown");
    h.press("Enter");
    h.settle();
    assert_eq!(
        last_saved(&h).and_then(|s| s.stops[2].thinking_level.clone()).as_deref(),
        Some("high"),
        "Enter chooses the focused option"
    );
    assert_eq!(h.focused().as_deref(), Some(effort_key("smart").as_str()));
}

/// Radix `DropdownMenu` (Templates): the arrow keys move between the menu's items.
#[test]
fn the_templates_menu_moves_between_its_items_with_the_arrow_keys() {
    let mut h = mount(Some(three_stops()), &[]);
    h.focus(TEMPLATES_KEY);
    h.press("Space");
    h.settle();
    h.focus("agent-slider-template-ladder");
    h.press("ArrowDown");
    assert_eq!(h.focused().as_deref(), Some("agent-slider-template-local"));
    h.press("ArrowUp");
    assert_eq!(h.focused().as_deref(), Some("agent-slider-template-ladder"));
}
