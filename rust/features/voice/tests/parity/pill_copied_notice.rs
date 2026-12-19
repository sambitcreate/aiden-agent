//! port-of: renderer/pill/pill-copied-notice.test.tsx

use aiden_feature_voice::pill::{DictationPillStage, DictationPillState, PILL_HEIGHT, PILL_WIDTH, dictation_pill_view};
use aiden_rune_test::Harness;
use aiden_voice::paste::DictationCopiedReason;
use rune::{Cx, El};

use crate::test_look;

fn view(s: &DictationPillState, _: &mut Cx<DictationPillState>) -> El {
    let (p, t) = test_look();
    dictation_pill_view(s, |_: &mut DictationPillState| {}, |_| {}, |_| {}, &p, &t)
}

fn mount(reason: Option<DictationCopiedReason>, message: Option<&str>) -> Harness<DictationPillState> {
    let stage = DictationPillStage::Copied { reason, message: message.map(str::to_owned) };
    let pill = DictationPillState { stage, ..DictationPillState::default() };
    let mut h = Harness::mount(pill, view, (PILL_WIDTH, PILL_HEIGHT), false);
    h.settle();
    h
}

/// `visibleText`: the words drawn, without what only assistive technology hears.
fn visible_text(h: &Harness<DictationPillState>) -> String {
    h.elements().iter().filter_map(|e| e.text.clone()).filter(|t| !t.is_empty()).collect::<Vec<_>>().join(" ")
}

/// ts: Secure Input copy explains why paste was blocked and what to do next
#[test]
fn secure_input_copy_explains_why_paste_was_blocked_and_what_to_do_next() {
    let h = mount(Some(DictationCopiedReason::SecureInput), Some("Transcript copied — press ⌘V to paste."));
    let text = visible_text(&h);
    assert!(text.contains("Secure Input blocked paste"), "{text}");
    assert!(text.contains("press ⌘V to paste"), "{text}");
    // Assistive technology hears the cause, not just the symptom.
    let heard = h.by_key("pill-copied-notice").and_then(|n| n.info.label).expect("the notice is named");
    let cause = heard.find("Secure Input is on").expect("the cause is heard");
    assert!(heard[cause..].contains("password field"), "{heard}");
    assert!(!text.contains("password field"), "the explanation is heard, not drawn: {text}");
}

/// ts: Secure Input copy still explains itself when the main process omits a message
#[test]
fn secure_input_copy_still_explains_itself_when_the_main_process_omits_a_message() {
    let text = visible_text(&mount(Some(DictationCopiedReason::SecureInput), None));
    assert!(text.contains("Secure Input blocked paste"), "{text}");
    assert!(text.contains("⌘V"), "{text}");
}

/// ts: other copy results keep their plain message without a Secure Input warning
#[test]
fn other_copy_results_keep_their_plain_message_without_a_secure_input_warning() {
    let accessibility = visible_text(&mount(Some(DictationCopiedReason::AccessibilityRequired), None));
    assert_eq!(accessibility, "Copied — allow Accessibility to paste");
    let message = "Copied — the original text field was no longer focused.";
    assert_eq!(visible_text(&mount(Some(DictationCopiedReason::PasteUnavailable), Some(message))), message);
    assert_eq!(visible_text(&mount(None, None)), "Copied to clipboard");
}

/// ts: unconfirmed delivery asks the user to inspect the field without pasting twice
#[test]
fn unconfirmed_delivery_asks_the_user_to_inspect_the_field_without_pasting_twice() {
    let message = "Check the field — transcript copied.";
    let text = visible_text(&mount(Some(DictationCopiedReason::PasteUnavailable), Some(message)));
    // Nothing beside the message: no ⌘V, no "press", no "blocked", no "couldn't paste".
    assert_eq!(text, message);
}
