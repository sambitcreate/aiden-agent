//! port-of: renderer/lib/turn-thinking-level.test.ts

use aiden_composer_core::thinking::{SavedThinking, SavedThinkingPreference, turn_thinking_level};

fn off(level: &str) -> SavedThinkingPreference<'_> {
    SavedThinkingPreference { supported: false, level }
}

fn on(level: &str) -> SavedThinkingPreference<'_> {
    SavedThinkingPreference { supported: true, level }
}

/// ts: a chat's own level is sent over the model's saved level
#[test]
fn a_chat_s_own_level_is_sent_over_the_model_s_saved_level() {
    let saved = SavedThinking { google: off("low"), codex: off("low"), anthropic: on("medium"), provider: off("low") };
    assert_eq!(turn_thinking_level(Some("max"), saved), Some("max"));
    assert_eq!(turn_thinking_level(None, saved), Some("medium"), "a cleared level falls back to the saved one");
}

/// ts: without a chat level the first family that supports the model supplies its saved level
#[test]
fn without_a_chat_level_the_first_family_that_supports_the_model_supplies_its_saved_level() {
    assert_eq!(
        turn_thinking_level(
            None,
            SavedThinking { google: on("high"), codex: on("low"), anthropic: on("medium"), provider: on("off") }
        ),
        Some("high")
    );
    assert_eq!(
        turn_thinking_level(
            None,
            SavedThinking { google: off("high"), codex: on("xhigh"), anthropic: on("medium"), provider: on("off") }
        ),
        Some("xhigh")
    );
    assert_eq!(
        turn_thinking_level(
            None,
            SavedThinking { google: off("high"), codex: off("low"), anthropic: off("medium"), provider: on("low") }
        ),
        Some("low")
    );
}

/// ts: a model no family supports sends no level unless the chat chose one
#[test]
fn a_model_no_family_supports_sends_no_level_unless_the_chat_chose_one() {
    let none = SavedThinking { google: off("high"), codex: off("low"), anthropic: off("medium"), provider: off("low") };
    assert_eq!(turn_thinking_level(None, none), None);
    assert_eq!(turn_thinking_level(Some("high"), none), Some("high"), "main clamps a level the model cannot use");
}
