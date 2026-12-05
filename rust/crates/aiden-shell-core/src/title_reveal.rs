//! Generated chat title reveal timing (TS `renderer/lib/chat-title-reveal.ts`).

/// Old title fade-out.
pub const CHAT_TITLE_FADE_OUT_MS: u32 = 200;
/// Per-character fade-in.
pub const CHAT_TITLE_CHARACTER_DURATION_MS: u32 = 160;
/// Window the character delays spread over.
pub const CHAT_TITLE_STAGGER_WINDOW_MS: u32 = 340;
/// Largest step between characters.
pub const CHAT_TITLE_MAX_STAGGER_MS: u32 = 40;
/// Whole reveal.
pub const CHAT_TITLE_REVEAL_DURATION_MS: u32 = CHAT_TITLE_STAGGER_WINDOW_MS + CHAT_TITLE_CHARACTER_DURATION_MS;

/// TS `ChatTitleRevealEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTitleRevealEvent {
    /// The chat.
    pub chat_id: String,
    /// Title version.
    pub version: u64,
    /// The title being replaced.
    pub previous_title: String,
}

/// One character of the reveal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatTitleRevealCharacter {
    /// The character (a code point, as `Array.from` splits).
    pub value: String,
    /// Delay before it fades in.
    pub delay_ms: u32,
}

/// TS `createChatTitleReveal`: the sweep stays quick even for long titles.
#[must_use]
pub fn create_chat_title_reveal(title: &str) -> Vec<ChatTitleRevealCharacter> {
    let characters: Vec<char> = title.chars().collect();
    let step = if characters.len() > 1 {
        f64::from(CHAT_TITLE_MAX_STAGGER_MS)
            .min(f64::from(CHAT_TITLE_STAGGER_WINDOW_MS) / (characters.len() - 1) as f64)
    } else {
        0.0
    };
    characters
        .into_iter()
        .enumerate()
        .map(|(index, value)| ChatTitleRevealCharacter {
            value: value.to_string(),
            delay_ms: aiden_json::js_round(index as f64 * step) as u32,
        })
        .collect()
}
