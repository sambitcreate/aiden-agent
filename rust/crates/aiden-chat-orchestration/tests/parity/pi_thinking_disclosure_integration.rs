//! port-of: main/services/pi-thinking-disclosure.integration.test.ts

use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::projection::{Accumulated, Deployment, TurnStart};
use aiden_chat_orchestration::{reconcile_terminal_assistant_projection, should_expose_reasoning};
use aiden_generation_core::timeline::GenerationTimelineProjector;
use aiden_json::Value;
use aiden_pi_ai::faux::{faux_assistant_message, faux_text};
use aiden_pi_ai::{Content, StopReason, ThinkingContent};

fn canonical_message() -> aiden_pi_ai::AssistantMessage {
    faux_assistant_message(
        vec![
            Content::Thinking(ThinkingContent {
                thinking: "Readable model thought.".to_owned(),
                thinking_signature: None,
                redacted: None,
            }),
            Content::Thinking(ThinkingContent {
                thinking: "Opaque model state.".to_owned(),
                thinking_signature: None,
                redacted: Some(true),
            }),
            faux_text("Visible answer."),
        ],
        StopReason::Stop,
        0.0,
    )
}

/// ts: Pi thinking projection is provider-neutral while local visibility remains presentation-only
#[test]
fn pi_thinking_projection_is_provider_neutral_while_local_visibility_remains_presentation_only() {
    let message = canonical_message();
    let original = message.clone();
    for (_provider, deployment) in [
        ("anthropic", Deployment::Hosted),
        ("openai-codex", Deployment::Hosted),
        ("google-vertex", Deployment::Hosted),
        ("amazon-bedrock", Deployment::Hosted),
        ("custom-local", Deployment::Local),
    ] {
        let show_local = if deployment == Deployment::Local { None } else { Some(false) };
        let projection = reconcile_terminal_assistant_projection(
            &Accumulated::default(),
            TurnStart::default(),
            &message,
            should_expose_reasoning(deployment, show_local),
            false,
        );
        assert_eq!(projection.reasoning, "Readable model thought.");
        assert!(!projection.reasoning.contains("Opaque model state."));
    }

    let hidden = reconcile_terminal_assistant_projection(
        &Accumulated::default(),
        TurnStart::default(),
        &message,
        should_expose_reasoning(Deployment::Local, Some(false)),
        false,
    );
    assert_eq!(hidden.full, "Visible answer.");
    assert_eq!(hidden.reasoning, "");
    assert_eq!(message, original, "projection must not mutate private Pi content");
}

/// ts: hidden local reasoning still records the provider-neutral thinking duration
#[test]
fn hidden_local_reasoning_still_records_the_provider_neutral_thinking_duration() {
    let now = Arc::new(Mutex::new(1_000.0));
    let latest: Arc<Mutex<Option<Value>>> = Arc::default();
    let sink = latest.clone();
    let clock = now.clone();
    let mut timeline = GenerationTimelineProjector::new(
        "generation-1",
        Box::new(move |snapshot: &Value| *sink.lock().unwrap() = Some(snapshot.clone())),
        Box::new(move || *clock.lock().unwrap()),
    );

    timeline.thinking_started();
    *now.lock().unwrap() += 375.0;
    timeline.thinking_ended();

    let latest = latest.lock().unwrap().clone().unwrap();
    let thinking = latest
        .get("steps")
        .and_then(Value::as_array)
        .and_then(|steps| steps.iter().find(|s| s.get("kind").and_then(Value::as_str) == Some("thinking")))
        .cloned()
        .unwrap();
    assert_eq!(thinking.get("kind").and_then(Value::as_str), Some("thinking"));
    assert_eq!(thinking.get("durationMs").and_then(Value::as_f64), Some(375.0));
    assert!(!should_expose_reasoning(Deployment::Local, Some(false)));
}
