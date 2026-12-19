//! Component tests of `ComposerDictationState` and the pill. Not a port: the TS composer-dictation cases are live (streaming) dictation, pending in the ledger.

use aiden_feature_voice::composer_dictation::{ComposerDictationPhase, ComposerDictationState, composer_mic_button};
use aiden_feature_voice::pill::{DictationPillStage, DictationPillState, PILL_HEIGHT, PILL_WIDTH, dictation_pill_view};
use aiden_rune_test::Harness;
use rune::{Cx, El, col, text};

use crate::{click_key, has_text, test_look};

#[derive(Default)]
struct ComposerHost {
    draft: String,
    caret: usize,
    dictation: ComposerDictationState,
}

fn view(s: &ComposerHost, _: &mut Cx<ComposerHost>) -> El {
    let (p, t) = test_look();
    col().child(text(s.draft.clone()).key("draft-value").font(t.regular).color(p.text)).child(composer_mic_button(
        &s.dictation,
        |h: &mut ComposerHost| {
            let d = h.draft.clone();
            let c = h.caret;
            h.dictation.start_recording(&d, c, c, Some("live-1".into()));
        },
        |h: &mut ComposerHost| {
            h.draft = h.dictation.stop_recording();
        },
        &p,
        &t,
    ))
}

#[test]
fn live_dictation_words_appear_at_caret_lock_textbox_and_final_text_replaces_them() {
    let host = ComposerHost { draft: "Fix the bug in login".into(), caret: 11, ..Default::default() };
    let mut h = Harness::mount(host, view, (800.0, 400.0), false);
    h.settle();

    assert_eq!(h.by_key("composer-mic").unwrap().info.label.as_deref(), Some("Start voice input"));
    click_key(&mut h, "composer-mic");
    assert_eq!(h.by_key("composer-mic-stop").unwrap().info.label.as_deref(), Some("Stop recording"));
    assert!(h.state().dictation.is_textbox_readonly());

    // Stream text lands at caret 11 ("Fix the bug")
    h.update(|s, _| {
        if let Some(preview) = s.dictation.apply_stream_text("live-1", "on", "safari") {
            s.draft = preview;
        }
    });
    h.settle();
    assert_eq!(h.state().draft, "Fix the bug on safari in login");
    assert!(h.state().dictation.is_textbox_readonly());

    // Stop recording keeps last live preview and still blocks Send / Enter
    click_key(&mut h, "composer-mic-stop");
    assert_eq!(h.state().dictation.phase, ComposerDictationPhase::Transcribing);
    assert!(h.state().dictation.is_textbox_readonly());
    assert!(h.state().dictation.blocks_send());
    assert_eq!(h.state().draft, "Fix the bug on safari in login");

    // Final transcription replaces live words once and unlocks draft
    h.update(|s, _| {
        let (final_draft, new_caret) = s.dictation.finish_transcription("on Safari");
        s.draft = final_draft;
        s.caret = new_caret;
    });
    h.settle();
    assert_eq!(h.state().draft, "Fix the bug on Safari in login");
    assert!(!h.state().dictation.is_textbox_readonly());
    assert!(!h.state().dictation.blocks_send());
}

#[test]
fn arrow_up_blocked_during_recording_and_transcribing_and_restored_after_empty_decode() {
    let mut state = ComposerDictationState::default();
    let mut draft = String::new();
    assert!(!state.blocks_arrow_up(&draft));

    state.start_recording(&draft, 0, 0, Some("live-1".into()));
    assert!(state.blocks_arrow_up(&draft), "empty preview still blocks ArrowUp");

    draft = state.apply_stream_text("live-1", "Keep these", "words").unwrap();
    assert_eq!(draft, "Keep these words");
    assert!(state.blocks_arrow_up(&draft));

    draft = state.stop_recording();
    assert!(state.blocks_arrow_up(&draft));

    // Empty decode settles and restores ArrowUp on empty draft
    let mut empty_state = ComposerDictationState::default();
    empty_state.start_recording("", 0, 0, Some("live-2".into()));
    let _ = empty_state.stop_recording();
    let (settled, _) = empty_state.finish_transcription("");
    assert_eq!(settled, "");
    assert!(!empty_state.blocks_arrow_up(&settled));
}

#[test]
fn the_pill_names_a_slow_model_load_only_while_it_transcribes() {
    let shown = |stage: DictationPillStage| {
        let pill = DictationPillState { stage, loading_model: true, ..DictationPillState::default() };
        let mut h = Harness::mount(
            pill,
            |pill: &DictationPillState, _| {
                let (p, t) = test_look();
                dictation_pill_view(pill, |_: &mut DictationPillState| {}, |_| {}, |_| {}, &p, &t)
            },
            (PILL_WIDTH, PILL_HEIGHT),
            false,
        );
        h.settle();
        h.elements().iter().any(|e| e.text.as_deref() == Some("Loading model…"))
    };
    assert!(shown(DictationPillStage::Transcribing));
    assert!(!shown(DictationPillStage::Cleaning));
}

#[test]
fn dictation_pill_renders_280x56_and_retry_dismiss_controls() {
    struct PillHost {
        pill: DictationPillState,
        events: Vec<&'static str>,
    }
    let host = PillHost {
        pill: DictationPillState {
            stage: DictationPillStage::Error { message: "Transcription failed".into(), retryable: true },
            ..DictationPillState::default()
        },
        events: Vec::new(),
    };
    let mut h = Harness::mount(
        host,
        |s: &PillHost, _| {
            let (p, t) = test_look();
            dictation_pill_view(
                &s.pill,
                |st: &mut PillHost| st.events.push("stop"),
                |st: &mut PillHost| st.events.push("retry"),
                |st: &mut PillHost| st.events.push("dismiss"),
                &p,
                &t,
            )
        },
        (PILL_WIDTH, PILL_HEIGHT),
        false,
    );
    h.settle();
    assert!(has_text(&h, "Transcription failed"));
    click_key(&mut h, "pill-retry");
    click_key(&mut h, "pill-dismiss");
    assert_eq!(h.state().events, vec!["retry", "dismiss"]);
}
