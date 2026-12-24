//! port-of: renderer/components/settings/dictation-vocabulary-settings.test.tsx

use aiden_feature_voice::vocabulary::{DictationVocabularyState, dictation_vocabulary_view};
use aiden_rune_test::Harness;
use rune::{Cx, El, TextEdit};

use crate::{has_text, is_disabled, states, test_look};

/// The row over a settings store: each save lands.
#[derive(Default)]
struct Host {
    state: DictationVocabularyState,
    saved: Vec<Vec<String>>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    dictation_vocabulary_view(
        &s.state,
        |h: &mut Host| &mut h.state,
        |h: &mut Host, terms: Vec<String>| {
            h.saved.push(terms.clone());
            h.state.finish_save(terms, true);
        },
        &crate::motion(),
        &p,
        &t,
    )
}

fn mount(configure: impl FnOnce(&mut DictationVocabularyState)) -> Harness<Host> {
    let mut host = Host::default();
    configure(&mut host.state);
    let mut h = Harness::mount(host, view, (800.0, 600.0), false);
    h.settle();
    h
}

/// ts: an empty list explains itself and cannot add a blank word
#[test]
fn an_empty_list_explains_itself_and_cannot_add_a_blank_word() {
    let h = mount(|_| {});
    assert!(has_text(&h, "No custom words yet."));
    assert!(h.by_key("vocab-draft").is_some_and(|n| n.info.label.as_deref() == Some("Custom word")));
    assert!(is_disabled(&h, "vocab-add"));
}

/// ts: saved words are listed with a named remove action for each
#[test]
fn saved_words_are_listed_with_a_named_remove_action_for_each() {
    let mut h = mount(|s| s.terms = vec!["Aiden".into(), "Kubernetes".into()]);
    assert!(h.by_role("list", "Custom words").is_some());
    let items: Vec<String> =
        h.all_by_role("listitem").iter().map(|n| crate::text_content(&h, n.key()).unwrap_or_default()).collect();
    assert!(items[0].contains("Aiden") && items[1].contains("Kubernetes"), "{items:?}");
    let remove = h.by_role("button", "Remove Kubernetes").expect("Remove Kubernetes");
    h.click_node(&remove);
    h.settle();
    assert_eq!(h.state().saved, vec![vec!["Aiden".to_owned()]]);
}

/// ts: a rejected word is announced and tied to the input
#[test]
fn a_rejected_word_is_announced_and_tied_to_the_input() {
    let h = mount(|s| {
        s.draft = TextEdit::new("x");
        s.error = Some("Already in the list.".into());
    });
    let alert = h.by_key("vocab-error").expect("alert");
    assert_eq!(alert.info.role, "alert");
    assert_eq!(alert.info.text.as_deref(), Some("Already in the list."));
    assert!(states(&h, "vocab-draft").iter().any(|s| s == "invalid"), "{:?}", states(&h, "vocab-draft"));
}

/// ts: submitting the form adds the word without reloading the page
#[test]
fn submitting_the_form_adds_the_word_without_reloading_the_page() {
    let mut h = mount(|s| s.draft = TextEdit::new("Aiden"));
    h.focus("vocab-draft");
    h.press("Enter");
    h.settle();
    assert_eq!(h.state().saved, vec![vec!["Aiden".to_owned()]]);
    assert_eq!(h.state().state.terms, vec!["Aiden"]);
    assert!(h.state().state.draft.text.is_empty(), "a landed add clears the input");
}
