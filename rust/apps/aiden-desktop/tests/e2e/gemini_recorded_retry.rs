//! port-of: renderer/lib/gemini-recorded-retry.test.ts

use std::sync::Arc;

use aiden_feature_voice::pill::DictationPillStage;

use crate::voice_dictation::{FocusedField, gemini_voice_app};

/// ts: both voice surfaces ask before constructing a recorded Gemini retry
#[test]
fn both_voice_surfaces_ask_before_a_recorded_retry() {
    let (mut app, live, uploads) = gemini_voice_app("from the recording");
    live.refuse();
    let uploaded = || *uploads.lock().unwrap();

    // The composer.
    app.click_button("Start voice input");
    app.wait_until("the mic records", |a| a.button("Stop recording").is_some());
    for _ in 0..20 {
        app.pump();
    }
    app.click_button("Stop recording");
    app.wait_until("the composer asks", |a| a.role("dialog", "Retry Gemini transcription?").is_some());
    assert_eq!(uploaded(), 0);
    app.click_button("Retry with recording");
    // The mic has this name while it transcribes too; it takes the focus again once it is done.
    app.wait_until("the dictation ends", |a| a.button("Start voice input").is_some_and(|b| b.info.focusable));
    assert_eq!(uploaded(), 1);

    // The pill.
    let field = FocusedField::default();
    let pasted = Arc::clone(&field.0);
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field.clone())));
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.advance_clock(1_000);
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    app.wait_until("the pill asks", |a| {
        matches!(&a.state().dictation_pill.stage, DictationPillStage::Error { message, retryable: true }
            if message == "Retry saved audio? May cost more.")
    });
    assert_eq!(uploaded(), 1);
    app.h.update(|s, _| aiden_desktop::dictation::retry(s));
    app.wait_until("the recording's words are pasted", |_| *pasted.lock().unwrap() == ["from the recording"]);
    assert_eq!(uploaded(), 2);
}
