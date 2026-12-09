//! port-of: renderer/shared/generative-ui-bridge.test.ts

use aiden_genui_core::bridge::{
    GUEST_PROMPT_COOLDOWN_MS, GuestBridgeMessage, GuestPromptDecision, GuestPromptInput, GuestPromptRejectReason,
    MAX_GUEST_PROMPT_CHARS, MAX_INLINE_VISUAL_HEIGHT, MIN_INLINE_VISUAL_HEIGHT, admit_guest_prompt,
    clamp_inline_visual_height, parse_guest_bridge_message,
};
use aiden_genui_core::generative_ui::GENERATIVE_UI_ESCAPE_MESSAGE;
use aiden_json::{Value, json};

/// ts: bridge accepts the legacy escape string and typed messages only
#[test]
fn bridge_accepts_the_legacy_escape_string_and_typed_messages_only() {
    assert_eq!(
        parse_guest_bridge_message(&Value::from(GENERATIVE_UI_ESCAPE_MESSAGE)),
        Some(GuestBridgeMessage::Escape)
    );
    assert_eq!(
        parse_guest_bridge_message(&json!({ "type": "aiden:generative-ui:ready" })),
        Some(GuestBridgeMessage::Ready)
    );
    assert_eq!(parse_guest_bridge_message(&json!({ "type": "aiden:generative-ui:ready", "extra": 1 })), None);
    assert_eq!(
        parse_guest_bridge_message(&json!({ "type": "aiden:generative-ui:resize", "height": 412.6 })),
        Some(GuestBridgeMessage::Resize { height: 412.6 })
    );
    assert_eq!(
        parse_guest_bridge_message(&json!({ "type": "aiden:generative-ui:prompt", "text": "Drill into EMEA" })),
        Some(GuestBridgeMessage::Prompt { text: "Drill into EMEA".to_owned() })
    );
    for bad in [
        Value::Null,
        Value::from("aiden:generative-ui:resize"),
        json!({ "type": "aiden:generative-ui:resize" }),
        json!({ "type": "aiden:generative-ui:resize", "height": "400" }),
        json!({ "type": "aiden:generative-ui:resize", "height": 400, "extra": true }),
        json!({ "type": "aiden:generative-ui:prompt", "text": 42 }),
        json!({ "type": "aiden:generative-ui:theme", "vars": {} }),
        json!({ "type": "aiden:other" }),
    ] {
        assert_eq!(parse_guest_bridge_message(&bad), None, "{bad:?}");
    }
}

/// ts: inline visual height clamps hostile values into the visible range
#[test]
fn inline_visual_height_clamps_hostile_values_into_the_visible_range() {
    assert_eq!(clamp_inline_visual_height(f64::NAN), MIN_INLINE_VISUAL_HEIGHT);
    assert_eq!(clamp_inline_visual_height(-5.0), MIN_INLINE_VISUAL_HEIGHT);
    assert_eq!(clamp_inline_visual_height(f64::INFINITY), MAX_INLINE_VISUAL_HEIGHT);
    assert_eq!(clamp_inline_visual_height(1e9), MAX_INLINE_VISUAL_HEIGHT);
    assert_eq!(clamp_inline_visual_height(300.4), 301);
}

/// ts: a visual's follow-up only ever becomes a confirmation request, never a send
#[test]
fn a_visuals_follow_up_only_ever_becomes_a_confirmation_request_never_a_send() {
    assert_eq!(
        admit_guest_prompt(&GuestPromptInput { text: "Explain the spike", now: 10_000.0, last_accepted_at: None }),
        GuestPromptDecision::Confirm { text: "Explain the spike".to_owned() }
    );
    assert_eq!(
        admit_guest_prompt(&GuestPromptInput { text: "  trim me \n", now: 10_000.0, last_accepted_at: None }),
        GuestPromptDecision::Confirm { text: "trim me".to_owned() }
    );
    assert_eq!(
        admit_guest_prompt(&GuestPromptInput { text: "   ", now: 10_000.0, last_accepted_at: None }),
        GuestPromptDecision::Reject { reason: GuestPromptRejectReason::Empty }
    );
}

/// ts: follow-up text is bounded before trimming and requests are rate-limited per visual
#[test]
fn follow_up_text_is_bounded_before_trimming_and_requests_are_rate_limited_per_visual() {
    let exact = "x".repeat(MAX_GUEST_PROMPT_CHARS);
    assert!(matches!(
        admit_guest_prompt(&GuestPromptInput { text: &exact, now: 10_000.0, last_accepted_at: None }),
        GuestPromptDecision::Confirm { .. }
    ));
    let padded_over = format!("{}x", " ".repeat(MAX_GUEST_PROMPT_CHARS));
    assert_eq!(
        admit_guest_prompt(&GuestPromptInput { text: &padded_over, now: 10_000.0, last_accepted_at: None }),
        GuestPromptDecision::Reject { reason: GuestPromptRejectReason::TooLong }
    );
    assert_eq!(
        admit_guest_prompt(&GuestPromptInput {
            text: "Again",
            now: 10_000.0,
            last_accepted_at: Some(10_000.0 - GUEST_PROMPT_COOLDOWN_MS + 1.0),
        }),
        GuestPromptDecision::Reject { reason: GuestPromptRejectReason::Cooldown }
    );
    assert!(matches!(
        admit_guest_prompt(&GuestPromptInput {
            text: "Again",
            now: 10_000.0,
            last_accepted_at: Some(10_000.0 - GUEST_PROMPT_COOLDOWN_MS),
        }),
        GuestPromptDecision::Confirm { .. }
    ));
}
