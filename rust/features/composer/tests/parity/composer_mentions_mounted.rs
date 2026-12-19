//! port-of: renderer/components/composer-mentions.test.tsx

use std::cell::RefCell;
use std::rc::Rc;

use aiden_composer_core::draft_store::{DraftStore, MemoryDraftStorage};
use aiden_composer_core::mentions::{MentionCandidate, mention_candidate};
use aiden_feature_composer::fake::{FakeComposerHost, SharedDraftStore, view};
use aiden_feature_composer::{COMPOSER_INPUT_KEY, MENTION_LIST_KEY, MentionFiles, WorkspaceEntry};
use aiden_rune_test::{Harness, Node};
use pretty_assertions::assert_eq;
use rune::Ime;

type H = Harness<FakeComposerHost>;

const COMPOSER: &str = "renderer/components/composer.tsx";
const PICKER: &str = "renderer/components/composer-mention-picker.tsx";

fn files() -> Vec<MentionCandidate> {
    [("renderer", "directory"), (COMPOSER, "file"), (PICKER, "file"), ("README.md", "file")]
        .into_iter()
        .filter_map(|(path, kind)| mention_candidate(path, kind))
        .collect()
}

fn workspace_host() -> FakeComposerHost {
    let mut host = FakeComposerHost::new().with_workspaces(vec![WorkspaceEntry::new("ws", "Repo", 1_000)], Some("ws"));
    host.workspace_files = files();
    host
}

fn mount(host: FakeComposerHost) -> H {
    let mut h = Harness::mount(host, view, (760.0, 720.0), false);
    h.settle();
    h.focus(COMPOSER_INPUT_KEY);
    h
}

/// Replaces the whole draft, as a change event on the textarea does.
fn type_draft(h: &mut H, value: &str) {
    h.press("mod+a");
    if value.is_empty() {
        h.press("Backspace");
    } else {
        h.type_text(value);
    }
    h.settle();
}

fn press(h: &mut H, key: &str) {
    h.press(key);
    h.settle();
}

fn picker_open(h: &H) -> bool {
    h.by_role("listbox", "Workspace files").is_some()
}

fn options(h: &H) -> Vec<Node> {
    h.all_by_role("option")
}

/// `relation` (`activeDescendant`, `controls`) of the node that has one, from the AccessKit tree.
fn relation(node: &serde_json::Value, relation_name: &str) -> Option<String> {
    let named = node.get(relation_name).map(|value| value.get(0).unwrap_or(value));
    if let Some(key) = named.and_then(|value| value.as_str()) {
        return Some(key.to_owned());
    }
    match node {
        serde_json::Value::Array(items) => items.iter().find_map(|item| relation(item, relation_name)),
        serde_json::Value::Object(fields) => fields.values().find_map(|item| relation(item, relation_name)),
        _ => None,
    }
}

/// The path of the row the message box points at.
fn active(h: &H) -> Option<String> {
    let option = relation(&h.a11y(), "activeDescendant")?;
    h.by_key(&option)?.name().map(str::to_owned)
}

fn chips(h: &H) -> Vec<String> {
    h.all_by_role("button")
        .iter()
        .filter_map(|button| button.name()?.strip_prefix("Remove mention ").map(str::to_owned))
        .collect()
}

fn sends(h: &H) -> Vec<String> {
    h.state().sent.iter().map(|(draft, _)| draft.text.clone()).collect()
}

/// ts: @ at a word boundary opens a ranked file listbox the textarea owns, with the match marked
#[test]
fn at_a_word_boundary_opens_a_ranked_file_listbox_the_textarea_owns_with_the_match_marked() {
    let mut h = mount(workspace_host());
    type_draft(&mut h, "mail me@comp");
    assert!(!picker_open(&h), "an @ inside a word is not a mention");
    assert_eq!(h.state().mention_file_reads.get(), 0, "files are not listed until a mention starts");

    type_draft(&mut h, "look at @comp");
    assert!(picker_open(&h));
    let paths: Vec<String> = options(&h).iter().filter_map(|o| o.name().map(str::to_owned)).collect();
    assert_eq!(paths, [COMPOSER, PICKER], "best match first");
    assert!(relation(&h.a11y(), "controls").is_some_and(|key| key.ends_with(MENTION_LIST_KEY)));
    assert_eq!(active(&h).as_deref(), Some(COMPOSER));
    assert!(options(&h)[0].info.item_selected);
    let marks: Vec<String> =
        h.elements().into_iter().filter(|e| e.role == "mark" && !e.inert).filter_map(|e| e.text).collect();
    assert!(marks.iter().any(|mark| mark == "comp"), "marked {marks:?}");
}

/// ts: arrows move the active file, Enter picks it into one chip and takes the typed @query out
#[test]
fn arrows_move_the_active_file_enter_picks_it_into_one_chip_and_takes_the_typed_query_out() {
    let mut h = mount(workspace_host());
    type_draft(&mut h, "look at @comp");
    press(&mut h, "ArrowDown");
    assert_eq!(active(&h).as_deref(), Some(PICKER));

    press(&mut h, "Enter");
    assert_eq!(h.state().draft(), "look at ");
    assert_eq!(chips(&h), [PICKER]);
    assert!(!picker_open(&h), "the picker closes after a pick");
    assert!(sends(&h).is_empty(), "Enter on the picker never sends");
}

/// ts: one Backspace at the start of the text deletes the whole chip and nothing else
#[test]
fn one_backspace_at_the_start_of_the_text_deletes_the_whole_chip_and_nothing_else() {
    let mut h = mount(workspace_host());
    type_draft(&mut h, "@READ");
    press(&mut h, "Tab");
    type_draft(&mut h, "@rend");
    press(&mut h, "Enter");
    assert_eq!(chips(&h), ["README.md", "renderer"]);
    type_draft(&mut h, "explain");
    h.update(|s, _| s.state.edit.set_caret(0));

    press(&mut h, "Backspace");
    assert_eq!(chips(&h), ["README.md"], "the last chip goes, in one press");
    assert_eq!(h.state().draft(), "explain");
    h.update(|s, _| s.state.edit.set_caret(3));
    press(&mut h, "Backspace");
    assert_eq!(chips(&h), ["README.md"], "Backspace inside the text leaves the chips alone");
}

/// ts: send writes the chips first as @path, a folder with a slash, then clears them
#[test]
fn send_writes_the_chips_first_as_path_a_folder_with_a_slash_then_clears_them() {
    let mut h = mount(workspace_host());
    type_draft(&mut h, "@rend");
    press(&mut h, "Enter");
    type_draft(&mut h, "@READ");
    press(&mut h, "Enter");
    type_draft(&mut h, "what changed?");
    press(&mut h, "Enter");

    assert_eq!(sends(&h), ["@renderer/ @README.md what changed?"]);
    assert!(chips(&h).is_empty());
}

/// ts: a failed send gives the chips back as chips, the picker stays closed, and a retry sends the same text
#[test]
fn a_failed_send_gives_the_chips_back_as_chips_the_picker_stays_closed_and_a_retry_sends_the_same_text() {
    let store: SharedDraftStore = Rc::new(RefCell::new(DraftStore::new(MemoryDraftStorage::default())));
    let mut h = mount(workspace_host().with_draft_store(Rc::clone(&store), None));
    let chat_id = h.state().snap.chat_id.clone();
    type_draft(&mut h, "@READ");
    press(&mut h, "Enter");
    type_draft(&mut h, "x");
    h.update(|s, _| s.fail_next_send = Some("offline".to_owned()));
    press(&mut h, "Enter");

    assert_eq!(h.state().draft(), "x");
    assert_eq!(chips(&h), ["README.md"]);
    assert!(!picker_open(&h), "the restored draft does not reopen the picker");
    // A relaunch has only the stored text, so the unresolved send keeps its mentions as `@path`.
    store.borrow_mut().flush_all();
    assert_eq!(store.borrow().load(&chat_id).unresolved_text.as_deref(), Some("@README.md x"));

    let failed = sends(&h);
    press(&mut h, "Enter");
    assert_eq!(sends(&h).last().map(String::as_str), Some("@README.md x"), "the retry sends exactly what failed");
    assert!(failed.iter().all(|text| text == "@README.md x"), "{failed:?}");
    assert!(chips(&h).is_empty());
}

/// ts: a /btw or /visualize prompt keeps @ as text, with no picker
#[test]
fn a_btw_or_visualize_prompt_keeps_at_as_text_with_no_picker() {
    let mut host = workspace_host();
    host.supports_argument_slash_commands = true;
    let mut h = mount(host);
    for prompt in ["/btw what is @READ", "/visualize @READ"] {
        type_draft(&mut h, prompt);
        assert_eq!(h.state().draft(), prompt);
        assert!(!picker_open(&h), "{prompt}");
    }
    assert_eq!(h.state().mention_file_reads.get(), 0);
}

/// ts: Enter waits while the files load instead of sending the typed @query
#[test]
fn enter_waits_while_the_files_load_instead_of_sending_the_typed_query() {
    let mut host = workspace_host();
    host.mention_files = Some(MentionFiles::Loading);
    let mut h = mount(host);
    type_draft(&mut h, "@READ");
    assert!(picker_open(&h));
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Loading files…")));

    press(&mut h, "Enter");
    assert!(sends(&h).is_empty(), "nothing is sent while loading");
    assert_eq!(h.state().draft(), "@READ");

    h.update(|s, _| s.mention_files = None);
    h.settle();
    press(&mut h, "Enter");
    assert_eq!(chips(&h), ["README.md"], "once loaded, Enter picks");
}

/// ts: Escape closes the picker without editing; typing on stays closed until the @ is retyped
#[test]
fn escape_closes_the_picker_without_editing_typing_on_stays_closed_until_the_at_is_retyped() {
    let mut h = mount(workspace_host());
    type_draft(&mut h, "@comp");
    assert!(picker_open(&h));
    press(&mut h, "Escape");
    assert!(!picker_open(&h), "Escape closes the picker");
    assert_eq!(h.state().draft(), "@comp", "Escape keeps the text");
    h.type_text("o");
    h.settle();
    assert_eq!(h.state().draft(), "@compo");
    assert!(!picker_open(&h), "the dismissed mention stays closed");

    type_draft(&mut h, "");
    type_draft(&mut h, "@");
    assert!(picker_open(&h), "a new @ opens it again");
}

/// ts: keys an input method is composing never move or pick
#[test]
fn keys_an_input_method_is_composing_never_move_or_pick() {
    let mut h = mount(workspace_host());
    type_draft(&mut h, "@comp");
    assert_eq!(active(&h).as_deref(), Some(COMPOSER));
    h.rt.ime(Ime::Preedit("o".to_owned(), Some((0, 1)), Vec::new()));
    h.settle();
    press(&mut h, "ArrowDown");
    press(&mut h, "Enter");
    h.rt.ime(Ime::Preedit(String::new(), None, Vec::new()));
    h.rt.ime(Ime::Disabled);
    h.settle();

    assert_eq!(active(&h).as_deref(), Some(COMPOSER), "the active row did not move");
    assert!(chips(&h).is_empty());
    assert!(sends(&h).is_empty());
    assert_eq!(h.state().draft(), "@comp");
}

/// ts: a workspace without folder access offers no mentions
#[test]
fn a_workspace_without_folder_access_offers_no_mentions() {
    let mut host = workspace_host();
    host.has_folder_access = false;
    let mut h = mount(host);
    type_draft(&mut h, "@comp");
    assert!(!picker_open(&h));
    assert_eq!(h.state().mention_file_reads.get(), 0);
}
