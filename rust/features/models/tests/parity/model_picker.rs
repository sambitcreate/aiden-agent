//! port-of: renderer/components/model-list-panel.test.tsx
//!
//! A Bot's chat model picker: the searchable list, with the detail card beside it. The TS
//! settings server is [`FakeModelsHost`]: it records every `settings:set` write.

use aiden_feature_models::Look;
use aiden_feature_models::fake::{FakeModelsHost, FakeToast, provider};
use aiden_feature_models::list::{list_model, model_entries};
use aiden_feature_models::popover::{PICKER_LIST_KEY, PICKER_TRIGGER_KEY, model_picker};
use aiden_feature_models::text_match::marked_parts;
use aiden_provider_prefs::model_preferences::ModelPreferences;
use aiden_provider_prefs::types::Provider;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{field, states};

fn acme() -> Provider {
    provider(
        "acme",
        "Acme Cloud",
        "https://acme.invalid/v1",
        &["placed-one", "placed-two", "current-model"],
        false,
        true,
    )
}

fn view(s: &FakeModelsHost, _: &mut Cx<FakeModelsHost>) -> El {
    let look = Look::fallback(false);
    rune::col()
        .w_full()
        .h_full()
        .fill(look.p.window_base)
        .justify_end()
        .items_end()
        .padding(24.0)
        .child(model_picker(s, &look))
}

pub fn server(pinned: &[&str], recent: &[&str]) -> FakeModelsHost {
    let mut host = FakeModelsHost::with_providers(vec![acme()]);
    host.prefs = ModelPreferences {
        pinned_models: pinned.iter().map(|s| (*s).to_owned()).collect(),
        recent_models: recent.iter().map(|s| (*s).to_owned()).collect(),
    };
    host.bot = ("acme".into(), "current-model".into());
    host
}

/// The filter field's accessible name. TS finds it with `findByLabelText("Filter chat models")`,
/// which jsdom matches on the `aria-label` attribute; in Chromium cmdk's input is
/// `aria-labelledby` its visually hidden `<label>` ("Chat model"), which wins, so the real app and
/// the React reference tree name the combobox "Chat model". Same element, the name AT hears.
const FILTER_NAME: &str = "Chat model";

/// `mountPicker` + `openList`: the trigger is named “Choose a model…”; opening focuses the filter.
pub fn open_list(host: FakeModelsHost) -> Harness<FakeModelsHost> {
    let mut h = Harness::mount(host, view, (1280.0, 900.0), false);
    let trigger = h.by_key(PICKER_TRIGGER_KEY).expect("trigger");
    assert!(trigger.name().unwrap_or_default().contains("Choose a model"), "{:?}", trigger.name());
    h.click(PICKER_TRIGGER_KEY);
    h.settle();
    assert!(h.by_role("combobox", FILTER_NAME).is_some(), "the list opened");
    h
}

fn options(h: &Harness<FakeModelsHost>) -> Vec<aiden_rune_test::Node> {
    h.all_by_role("option")
}

/// `modelOption`: the option whose content includes the label. Chromium names an option from
/// its content (label, provider line, format), as the TS `textContent` lookup reads it.
fn option(h: &Harness<FakeModelsHost>, label: &str) -> aiden_rune_test::Node {
    options(h)
        .into_iter()
        .find(|o| o.name().is_some_and(|n| n.contains(label)))
        .unwrap_or_else(|| panic!("option {label}"))
}

const MODEL_LABELS: [&str; 3] = ["Current Model", "Placed One", "Placed Two"];

/// The model a row names (`MODEL_LABELS.find((label) => option.textContent?.includes(label))`),
/// else its whole name (the Show more row).
fn model_label(name: &str) -> String {
    MODEL_LABELS.iter().find(|label| name.contains(*label)).map_or_else(|| name.to_owned(), |l| (*l).to_owned())
}

fn row_description(h: &Harness<FakeModelsHost>, label: &str) -> String {
    field(h, option(h, label).key(), "description").unwrap_or_default()
}

/// The model each listed row names, in list order.
fn option_names(h: &Harness<FakeModelsHost>) -> Vec<String> {
    options(h).iter().filter_map(|o| o.name().map(model_label)).collect()
}

fn selected(h: &Harness<FakeModelsHost>) -> Option<String> {
    options(h)
        .into_iter()
        .find(|o| states(h, o.key()).iter().any(|s| s == "selected"))
        .and_then(|o| o.name().map(model_label))
}

fn type_filter(h: &mut Harness<FakeModelsHost>, text: &str) {
    h.update(|s, _| {
        s.ui.picker.list.search = rune::TextEdit::new(text);
    });
    h.update(|s, _| aiden_feature_models::list::search_changed(s, &picker_props()));
}

fn picker_props() -> aiden_feature_models::list::ListProps<FakeModelsHost> {
    aiden_feature_models::list::ListProps {
        key: PICKER_LIST_KEY,
        ui: |h: &FakeModelsHost| &h.ui.picker.list,
        ui_mut: |h: &mut FakeModelsHost| &mut h.ui.picker.list,
        selected: |h: &FakeModelsHost| format!("{}::{}", h.bot.0, h.bot.1),
        choose: |_, _, _| {},
        escape: |_, _| {},
        label: "Chat model",
        filter_label: "Filter chat models",
        placeholder: "Filter models…",
        label_for: None,
    }
}

pub fn is_open(h: &Harness<FakeModelsHost>) -> bool {
    h.by_role("combobox", FILTER_NAME).is_some()
}

pub fn action_announcement(h: &Harness<FakeModelsHost>) -> String {
    h.state().ui.picker.list.action_announcement.clone()
}

fn count_announcement(h: &Harness<FakeModelsHost>) -> String {
    h.by_key(&format!("{PICKER_LIST_KEY}-count")).and_then(|n| n.info.text).unwrap_or_default()
}

/// ts: the side card names the other providers that serve the same model
#[test]
fn the_side_card_names_the_other_providers_that_serve_the_same_model() {
    let relay = provider(
        "relay",
        "Relay Hub",
        "https://relay.invalid/v1",
        &["acme/current-model", "acme/placed-one"],
        false,
        true,
    );
    let mut host = server(&[], &[]);
    host.providers = vec![acme(), relay];
    let h = open_list(host);
    let card = h.all_by_role("complementary");
    assert_eq!(card.len(), 1);
    let [x, y, w, hh] = card[0].info.rect;
    let inside: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.rect[0] >= x && e.rect[1] >= y && e.rect[0] < x + w && e.rect[1] < y + hh)
        .filter_map(|e| e.text)
        .collect();
    assert!(inside.iter().any(|t| t == "Current Model"), "{inside:?}");
    assert!(inside.iter().any(|t| t == "Also via Relay Hub"), "{inside:?}");
}

/// ts: list rows say whether each model is pinned, with no control inside the option and no Pad action
#[test]
fn list_rows_say_whether_each_model_is_pinned_with_no_control_inside_the_option_and_no_pad_action() {
    let mut h = open_list(server(&["acme::placed-two"], &[]));
    assert!(
        row_description(&h, "Placed One").ends_with("Not pinned. ⌘⇧P pins it."),
        "{}",
        row_description(&h, "Placed One")
    );
    assert!(row_description(&h, "Placed Two").ends_with("Pinned. ⌘⇧P unpins it."));
    assert!(!row_description(&h, "Placed One").contains("Pad"));
    // The mouse-only Pin action: titled by what pressing it does, hidden from assistive tech.
    let elements = h.elements();
    let pin_one =
        elements.iter().find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("row-acme--placed-one-pin"))).unwrap();
    let pin_two =
        elements.iter().find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("row-acme--placed-two-pin"))).unwrap();
    assert!(!pin_one.focusable && !pin_two.focusable);
    assert!(h.a11y().to_string().contains("acme--placed-one"));
    for o in options(&h) {
        // No focusable control inside an option, and each names its shortcut.
        let [x, y, w, hh] = o.info.rect;
        let nested = elements
            .iter()
            .filter(|e| {
                e.focusable
                    && e.key != o.info.key
                    && e.rect[0] >= x
                    && e.rect[1] >= y
                    && e.rect[0] < x + w
                    && e.rect[1] < y + hh
            })
            .count();
        assert_eq!(nested, 0, "{:?}", o.name());
        assert!(
            field(&h, o.key(), "shortcut").is_some() || field(&h, o.key(), "keyboardShortcut").is_some(),
            "{:?}",
            crate::a11y_node(&h, o.key())
        );
    }
    assert!(h.all_by_role("button").iter().all(|b| !b.name().unwrap_or_default().starts_with("Pin ")));
    // The retired "add to Pad" shortcut does nothing now.
    h.press("mod+shift+a");
    assert!(h.state().pinned_writes().is_empty());
    assert!(is_open(&h), "the list stayed open");
}

/// ts: the Pin shortcut pins the highlighted row, says so, and keeps the list open
#[test]
fn the_pin_shortcut_pins_the_highlighted_row_says_so_and_keeps_the_list_open() {
    let mut h = open_list(server(&[], &[]));
    h.press("ArrowUp");
    assert_eq!(selected(&h).as_deref(), Some("Placed Two"));
    h.press("mod+shift+p");
    assert!(row_description(&h, "Placed Two").contains(". Pinned."), "{}", row_description(&h, "Placed Two"));
    assert_eq!(action_announcement(&h), "Pinned Placed Two");
    assert_eq!(h.state().pinned_writes(), vec![vec!["acme::placed-two".to_owned()]]);
    assert!(h.state().bot_picks.is_empty());
    assert!(is_open(&h), "the list stayed open");
}

fn bulk(n: usize, extra: &[&str]) -> Provider {
    let mut models: Vec<String> = (0..n).map(|i| format!("bulk-{i:03}")).collect();
    models.extend(extra.iter().map(|s| (*s).to_owned()));
    let mut p = acme();
    p.models = models;
    p
}

/// ts: a long List shows a page of models and a Show more row that reveals the rest
#[test]
fn a_long_list_shows_a_page_of_models_and_a_show_more_row_that_reveals_the_rest() {
    let mut host = server(&[], &[]);
    host.providers = vec![bulk(130, &[])];
    let mut h = open_list(host);
    assert_eq!(options(&h).len(), 101);
    assert_eq!(options(&h)[100].name(), Some("Show 30 more, 30 not shown"));
    // Keyboard: End reaches Show more, Enter reveals the rest and selects the first revealed.
    h.press("End");
    assert_eq!(selected(&h).as_deref(), Some("Show 30 more, 30 not shown"));
    h.press("Enter");
    assert_eq!(options(&h).len(), 130);
    assert!(options(&h)[100].name().is_some_and(|n| n.contains("100")), "{:?}", options(&h)[100].name());
    assert!(states(&h, options(&h)[100].key()).iter().any(|s| s == "selected"));
    assert!(is_open(&h), "Show more doesn't choose a model or close the picker");
    // A new query starts from one page again; the count names every match after 500 ms.
    type_filter(&mut h, "bulk");
    assert_eq!(options(&h).len(), 101);
    h.update(|s, _| s.now += 550);
    assert_eq!(count_announcement(&h), "130 results");
    // Back to the empty filter, and closing and reopening, start from one page too.
    type_filter(&mut h, "");
    assert_eq!(options(&h).len(), 101);
    h.press("End");
    h.press("Enter");
    assert_eq!(options(&h).len(), 130);
    h.press("Escape");
    assert!(!is_open(&h));
    h.click(PICKER_TRIGGER_KEY);
    assert_eq!(options(&h).len(), 101);
}

/// ts: the current model stays listed, selected and choosable when it falls past the first page
#[test]
fn the_current_model_stays_listed_selected_and_choosable_when_it_falls_past_the_first_page() {
    let mut host = server(&[], &[]);
    host.providers = vec![bulk(130, &["current-model"])];
    let mut h = open_list(host);
    assert_eq!(options(&h).len(), 102);
    assert!(options(&h)[100].name().is_some_and(|n| n.contains("Current Model")), "{:?}", options(&h)[100].name());
    assert!(states(&h, options(&h)[100].key()).iter().any(|s| s == "selected"));
    assert_eq!(options(&h)[101].name(), Some("Show 30 more, 30 not shown"));
    h.press("Enter");
    assert!(!is_open(&h), "choosing closes the picker");
    assert_eq!(h.state().recent_writes(), vec![vec!["acme::current-model".to_owned()]]);
}

/// rust-only: a case main had until v0.75.0, "the list filter is cleared when the picker reopens"
#[test]
fn the_list_filter_is_cleared_when_the_picker_reopens() {
    let mut h = open_list(server(&[], &[]));
    h.type_text("pl");
    assert_eq!(h.state().ui.picker.list.search.text, "pl");
    h.press("Escape");
    assert!(!is_open(&h));
    h.click(PICKER_TRIGGER_KEY);
    assert!(is_open(&h));
    assert_eq!(h.state().ui.picker.list.search.text, "");
}

/// ts: the List shows recent models after pinned ones, without the current model or duplicates
#[test]
fn the_list_shows_recent_models_after_pinned_ones_without_the_current_model_or_duplicates() {
    let h = open_list(server(
        &["acme::current-model"],
        &["acme::current-model", "acme::gone", "acme::placed-two", "acme::placed-one"],
    ));
    let recent = h.by_role("group", "Recent").expect("a Recent group");
    let [x, y, w, hh] = recent.info.rect;
    let in_recent: Vec<String> = options(&h)
        .into_iter()
        .filter(|o| o.info.rect[1] >= y && o.info.rect[1] < y + hh && o.info.rect[0] >= x && o.info.rect[0] < x + w)
        .filter_map(|o| o.name().map(model_label))
        .collect();
    assert_eq!(in_recent, vec!["Placed Two", "Placed One"]);
    assert_eq!(option_names(&h), vec!["Current Model", "Placed Two", "Placed One"]);
}

/// ts: filtering the List shows a flat list without the Recent group
#[test]
fn filtering_the_list_shows_a_flat_list_without_the_recent_group() {
    let mut h = open_list(server(&[], &["acme::placed-two"]));
    assert!(h.by_role("group", "Recent").is_some());
    h.type_text("placed");
    assert!(h.by_role("group", "Recent").is_none());
    let mut names = option_names(&h);
    names.sort();
    assert_eq!(names, vec!["Placed One", "Placed Two"]);
}

/// ts: filtering marks the matched part of each label and matches the provider unmarked
#[test]
fn filtering_marks_the_matched_part_of_each_label_and_matches_the_provider_unmarked() {
    let mut h = open_list(server(&[], &[]));
    let marks = |h: &Harness<FakeModelsHost>| -> Vec<String> {
        let s = h.state();
        let (_, entries) = model_entries(s);
        let model = list_model(&entries, "acme::current-model", &s.ui.picker.list, &s.prefs, true);
        model.rows().flat_map(|r| marked_parts(&r.entry.label, &r.ranges)).collect()
    };
    type_filter(&mut h, "two");
    assert_eq!(option_names(&h), vec!["Placed Two"]);
    assert_eq!(marks(&h), vec!["Two"]);
    // Initials: "pt" is Placed Two's word starts.
    type_filter(&mut h, "pt");
    assert_eq!(option_names(&h), vec!["Placed Two"]);
    assert_eq!(marks(&h), vec!["P", "T"]);
    // The provider name matches every row without marking anything.
    type_filter(&mut h, "acme");
    assert_eq!(option_names(&h).len(), 3);
    assert!(marks(&h).is_empty());
    h.update(|s, _| s.now += 550);
    assert_eq!(count_announcement(&h), "3 results");
}

/// ts: choosing a model in the List records it as the most recent
#[test]
fn choosing_a_model_in_the_list_records_it_as_the_most_recent() {
    let mut h = open_list(server(&[], &["acme::placed-one"]));
    let two = option(&h, "Placed Two");
    h.click_node(&two);
    assert_eq!(h.state().bot_picks, vec![("acme".to_owned(), "placed-two".to_owned())]);
    assert_eq!(h.state().recent_writes(), vec![vec!["acme::placed-two".to_owned(), "acme::placed-one".to_owned()]]);
}

/// ts: choosing the newest recent model again writes nothing
#[test]
fn choosing_the_newest_recent_model_again_writes_nothing() {
    let mut h = open_list(server(&[], &["acme::placed-two"]));
    let two = option(&h, "Placed Two");
    h.click_node(&two);
    assert_eq!(h.state().bot_picks, vec![("acme".to_owned(), "placed-two".to_owned())]);
    assert!(h.state().writes.is_empty());
}

/// ts: a failed recents write neither blocks the choice nor shows an error
#[test]
fn a_failed_recents_write_neither_blocks_the_choice_nor_shows_an_error() {
    let mut host = server(&[], &[]);
    host.fail_writes = Some("disk full".into());
    let mut h = open_list(host);
    let two = option(&h, "Placed Two");
    h.click_node(&two);
    assert_eq!(h.state().bot_picks, vec![("acme".to_owned(), "placed-two".to_owned())]);
    assert_eq!(h.state().warnings.len(), 1);
    assert!(
        !h.state().toasts.iter().any(|t| matches!(t, FakeToast::Error(e) if e.contains("disk full"))),
        "no error toast for history"
    );
}
