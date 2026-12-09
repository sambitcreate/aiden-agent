//! port-of: main/services/local-speech-model-state.test.ts

use aiden_voice::local_speech::model_state::{LocalSpeechModelLifecycle, LocalSpeechModelState, LocalSpeechStateEvent};

fn seen(model: &LocalSpeechModelState) -> Vec<String> {
    model
        .events()
        .iter()
        .map(|e| {
            let tag = match &e.state {
                LocalSpeechModelLifecycle::Loading => "loading",
                LocalSpeechModelLifecycle::Ready => "ready",
                LocalSpeechModelLifecycle::Unloaded => "unloaded",
                LocalSpeechModelLifecycle::Failed(_) => "failed",
            };
            format!("{}:{tag}", e.model_id)
        })
        .collect()
}

/// ts: a cold load reports loading then ready, and a warm request reports nothing
#[test]
fn cold_load_reports_loading_then_ready_and_warm_request_reports_nothing() {
    let mut model = LocalSpeechModelState::new();
    let mut cold = model.request("parakeet");
    cold.announce_load(&mut model);
    cold.succeed(&mut model);
    let mut warm = model.request("parakeet");
    warm.announce_load(&mut model);
    warm.succeed(&mut model);
    assert_eq!(seen(&model), vec!["parakeet:loading", "parakeet:ready"]);
    assert_eq!(model.loaded(), Some("parakeet"));
}

/// ts: a user cancel during a load never reports a failure
#[test]
fn user_cancel_during_load_never_reports_failure() {
    let mut model = LocalSpeechModelState::new();
    let mut req = model.request("parakeet");
    req.announce_load(&mut model);
    model.mark_unloaded();
    req.fail(&mut model, "On-device transcription process closed.", true);
    assert_eq!(seen(&model), vec!["parakeet:loading", "parakeet:unloaded"]);
    assert!(!model.events().iter().any(|e| matches!(e.state, LocalSpeechModelLifecycle::Failed(_))));
}

/// ts: a real load failure is reported with its message
#[test]
fn real_load_failure_is_reported_with_its_message() {
    let mut model = LocalSpeechModelState::new();
    let mut req = model.request("parakeet");
    req.announce_load(&mut model);
    req.fail(&mut model, "bad model", false);
    assert_eq!(
        model.events().last().unwrap(),
        &LocalSpeechStateEvent {
            model_id: "parakeet".into(),
            state: LocalSpeechModelLifecycle::Failed("bad model".into())
        }
    );
    assert_eq!(model.loaded(), None);
}

/// ts: a crash on an already-loaded model reports unloaded, then a fresh load for the retry
#[test]
fn crash_on_already_loaded_model_reports_unloaded_then_fresh_load_for_retry() {
    let mut model = LocalSpeechModelState::new();
    let mut warm = model.request("parakeet");
    warm.announce_load(&mut model);
    warm.succeed(&mut model);

    let mut req = model.request("parakeet");
    // Attempt 1 crashes -> mark_unloaded; attempt 2 reloads and succeeds.
    req.announce_load(&mut model);
    model.mark_unloaded();
    req.announce_load(&mut model);
    req.succeed(&mut model);
    assert_eq!(
        seen(&model),
        vec!["parakeet:loading", "parakeet:ready", "parakeet:unloaded", "parakeet:loading", "parakeet:ready"]
    );
}

/// ts: a crash during the first load does not repeat the loading notice
#[test]
fn crash_during_first_load_does_not_repeat_loading_notice() {
    let mut model = LocalSpeechModelState::new();
    let mut req = model.request("parakeet");
    req.announce_load(&mut model);
    model.mark_unloaded();
    req.announce_load(&mut model);
    req.succeed(&mut model);
    assert_eq!(seen(&model), vec!["parakeet:loading", "parakeet:ready"]);
}

/// ts: unloading with nothing loaded stays silent
#[test]
fn unloading_with_nothing_loaded_stays_silent() {
    let mut model = LocalSpeechModelState::new();
    model.mark_unloaded();
    assert!(seen(&model).is_empty());
}
