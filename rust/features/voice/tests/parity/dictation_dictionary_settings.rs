//! port-of: renderer/components/settings/dictation-dictionary-settings.test.tsx

use aiden_feature_voice::dictionary::{DictationDictionaryState, dictation_dictionary_view};
use aiden_rune_test::Harness;
use aiden_voice::dictionary::DictationDictionaryEntry;
use rune::{Cx, El, TextEdit};

use crate::{has_text, is_disabled, states, test_look, text_content};

/// The row over a settings store: each save lands.
#[derive(Default)]
struct Host {
    state: DictationDictionaryState,
    saved: Vec<Vec<DictationDictionaryEntry>>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    dictation_dictionary_view(
        &s.state,
        |h: &mut Host| &mut h.state,
        |h: &mut Host, entries: Vec<DictationDictionaryEntry>| {
            h.saved.push(entries.clone());
            h.state.finish_save(entries, true);
        },
        &crate::motion(),
        &p,
        &t,
    )
}

fn mount(configure: impl FnOnce(&mut DictationDictionaryState)) -> Harness<Host> {
    let mut host = Host::default();
    configure(&mut host.state);
    let mut h = Harness::mount(host, view, (900.0, 600.0), false);
    h.settle();
    h
}

fn entry(from: &str, to: &str) -> DictationDictionaryEntry {
    DictationDictionaryEntry { from: from.into(), to: to.into() }
}

/// ts: an empty dictionary explains itself and cannot add a blank word
#[test]
fn an_empty_dictionary_explains_itself_and_cannot_add_a_blank_word() {
    let h = mount(|_| {});
    assert!(has_text(&h, "No replacements yet."));
    assert!(h.by_key("dict-heard").is_some_and(|n| n.info.label.as_deref() == Some("Heard as")));
    assert!(h.by_key("dict-replacement").is_some_and(|n| n.info.label.as_deref() == Some("Replace with")));
    assert!(is_disabled(&h, "dict-add"));
}

/// ts: saved rules list the spoken form, its replacement, and a named remove action
#[test]
fn saved_rules_list_the_spoken_form_its_replacement_and_a_named_remove_action() {
    let mut h = mount(|s| s.entries = vec![entry("aiden", "Aiden"), entry("Kubernetes", "")]);
    assert!(h.by_role("list", "Custom dictionary").is_some());
    let first = text_content(&h, "dict-item-aiden").unwrap_or_default();
    assert!(first.contains("aiden") && first.contains("Aiden"), "{first}");
    let second = text_content(&h, "dict-item-kubernetes").unwrap_or_default();
    assert!(second.contains("Kubernetes") && second.contains("exact spelling"), "{second}");
    let remove = h.by_role("button", "Remove Kubernetes").expect("Remove Kubernetes");
    h.click_node(&remove);
    h.settle();
    assert_eq!(h.state().saved, vec![vec![entry("aiden", "Aiden")]]);
}

/// ts: a rejected entry is announced and tied to the input
#[test]
fn a_rejected_entry_is_announced_and_tied_to_the_input() {
    let h = mount(|s| {
        s.heard = TextEdit::new("x");
        s.error = Some("Remove one first.".into());
    });
    let alert = h.by_key("dict-error").expect("alert");
    assert_eq!(alert.info.role, "alert");
    assert_eq!(alert.info.text.as_deref(), Some("Remove one first."));
    assert!(states(&h, "dict-heard").iter().any(|s| s == "invalid"), "{:?}", states(&h, "dict-heard"));
}

/// ts: submitting the form adds the rule without reloading the page
#[test]
fn submitting_the_form_adds_the_rule_without_reloading_the_page() {
    let mut h = mount(|s| s.heard = TextEdit::new("aiden"));
    h.focus("dict-heard");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().saved.len(), 1);
    assert_eq!(h.state().state.entries.len(), 1);
    assert_eq!(h.state().state.entries[0].from, "aiden");
    assert!(h.state().state.heard.text.is_empty(), "a landed add clears the inputs");
}

/// ts: dictionary row keys remain distinct under Turkish locale casing
#[test]
fn dictionary_row_keys_remain_distinct_under_turkish_locale_casing() {
    let h = mount(|s| s.entries = vec![entry("I", ""), entry("ı", "")]);
    let keys: Vec<String> = h
        .all_by_role("listitem")
        .iter()
        .map(|n| n.key().rsplit('/').next().unwrap_or_default().trim_start_matches("dict-item-").to_owned())
        .collect();
    assert_eq!(keys, vec!["i", "ı"]);
}
