//! port-of: renderer/lib/chat-title-reveal.test.ts

use aiden_shell_core::title_reveal::{
    CHAT_TITLE_CHARACTER_DURATION_MS, CHAT_TITLE_FADE_OUT_MS, CHAT_TITLE_REVEAL_DURATION_MS,
    CHAT_TITLE_STAGGER_WINDOW_MS, ChatTitleRevealCharacter, create_chat_title_reveal,
};

/// ts: reveals generated titles character by character in source order
#[test]
fn reveals_in_source_order() {
    let reveal = create_chat_title_reveal("Fix sync");
    assert_eq!(reveal.iter().map(|c| c.value.as_str()).collect::<String>(), "Fix sync");
    assert_eq!(reveal[0].delay_ms, 0);
    for pair in reveal.windows(2) {
        assert!(pair[1].delay_ms > pair[0].delay_ms);
    }
}

/// ts: fades the old title for 200ms before a 500ms generated-title reveal
#[test]
fn fade_then_reveal_budget() {
    let reveal = create_chat_title_reveal("Investigate intermittent workspace reconnect failures");
    let final_delay = reveal.last().map_or(0, |c| c.delay_ms);
    assert_eq!(CHAT_TITLE_FADE_OUT_MS, 200);
    assert_eq!(CHAT_TITLE_REVEAL_DURATION_MS, 500);
    assert!(final_delay <= CHAT_TITLE_STAGGER_WINDOW_MS);
    assert!(final_delay + CHAT_TITLE_CHARACTER_DURATION_MS <= CHAT_TITLE_REVEAL_DURATION_MS);
}

/// ts: keeps a single character immediately visible after its short fade
#[test]
fn single_character_immediate() {
    assert_eq!(create_chat_title_reveal("A"), vec![ChatTitleRevealCharacter { value: "A".into(), delay_ms: 0 }]);
}
