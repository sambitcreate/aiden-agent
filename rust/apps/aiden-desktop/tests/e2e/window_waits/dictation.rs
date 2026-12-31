//! Dictation: the transcript is on its way into the focused app, which has not taken it yet.

use std::sync::Arc;

use aiden_desktop::dictation::DictationPaster;
use aiden_e2e::{AppHarness, Options};
use aiden_feature_voice::pill::DictationPillStage;
use aiden_voice::paste::{PasteDeliveryResult, PasteOutcome};

use super::Held;
use crate::voice_dictation as voice;

struct SlowField(Arc<Held>);

impl DictationPaster for SlowField {
    fn deliver(&self, _text: &str, _clipboard: &mut Vec<String>) -> PasteDeliveryResult {
        self.0.answer();
        PasteDeliveryResult { outcome: PasteOutcome::Pasted, reason: None, message: None }
    }
}

#[test]
fn the_window_goes_on_while_a_dictation_is_pasted() {
    aiden_desktop::providers::services::install_memory_keyring_for_test();
    let (base_url, _seen) = voice::transcription_server("hello aiden");
    let mut app = AppHarness::launch(Options::default().with_env("OPENAI_API_KEY", "sk-test-voice"));
    app.finish_lm_studio_onboarding();
    voice::route_openai_to(&mut app, &base_url);
    voice::patch_settings(
        &mut app,
        aiden_json::json!({ "voiceProvider": "openai", "voiceModel": "gpt-4o-mini-transcribe" }),
    );
    let held = Arc::new(Held::default());
    held.hold();
    let field = SlowField(Arc::clone(&held));
    app.h.update(move |s, _| s.dictation.set_paster(Box::new(field)));

    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    (0..40).for_each(|_| app.pump());
    app.h.update(|s, _| aiden_desktop::dictation::toggle(s));
    held.window_goes_on(&mut app, "pasting a dictation", |app| {
        app.wait_until("the paste to start", |_| held.asked() || held.gave_up());
        app.pump();
    });
    held.window_goes_on(&mut app, "another click during the paste", |app| app.click_button("Settings"));
    assert!(!matches!(app.state().dictation_pill.stage, DictationPillStage::Done { .. }), "not pasted yet");
    held.let_go();
    app.wait_until(
        "the pill reports the paste",
        |a| matches!(&a.state().dictation_pill.stage, DictationPillStage::Done { label } if label == "Pasted"),
    );
}
