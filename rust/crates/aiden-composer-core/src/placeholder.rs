//! `renderer/lib/composer-placeholder.ts`: the composer's placeholder and readiness copy.

/// Rotating prompts for an empty chat.
pub const NEW_CHAT_COMPOSER_PLACEHOLDERS: [&str; 10] = [
    "Let’s build…",
    "Let’s work on…",
    "My next idea is…",
    "Help me create…",
    "I want to explore…",
    "Can you help me…",
    "Let’s figure out…",
    "I’m ready to make…",
    "I want to improve…",
    "Let’s get started with…",
];
/// An active conversation.
pub const FOLLOW_UP_COMPOSER_PLACEHOLDER: &str = "Follow up";
/// After the person denies an approval.
pub const DENIED_APPROVAL_COMPOSER_PLACEHOLDER: &str = "Tell Aiden what to do instead";
/// No chat model is chosen.
pub const UNAVAILABLE_COMPOSER_PLACEHOLDER: &str = "Choose a chat model to start";
/// A response is still running elsewhere.
pub const BACKGROUND_RESPONSE_READINESS_MESSAGE: &str = "Response continues in the background…";
/// Placeholder while a background response runs.
pub const BACKGROUND_RESPONSE_COMPOSER_PLACEHOLDER: &str = "Waiting for the response…";
/// Any other blocked state.
pub const READINESS_COMPOSER_PLACEHOLDER: &str = "Can’t send yet";
/// A blocking state that settles on its own.
pub const PENDING_COMPOSER_PLACEHOLDER: &str = "One moment…";

/// `ComposerPlaceholderInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlaceholderInput<'a> {
    /// The composer can send.
    pub ready: bool,
    /// Why it cannot.
    pub readiness_message: Option<&'a str>,
    /// The chat has messages.
    pub has_messages: bool,
    /// The chat id (picks a stable prompt).
    pub chat_id: &'a str,
}

fn prompt_index_for_chat(chat_id: &str) -> usize {
    let hash = chat_id.encode_utf16().fold(0u32, |hash, unit| hash.wrapping_mul(31).wrapping_add(u32::from(unit)));
    hash as usize % NEW_CHAT_COMPOSER_PLACEHOLDERS.len()
}

/// `composerPlaceholder`.
pub fn composer_placeholder(input: PlaceholderInput<'_>) -> &'static str {
    if !input.ready {
        return match input.readiness_message.filter(|m| !m.is_empty()) {
            None => UNAVAILABLE_COMPOSER_PLACEHOLDER,
            Some(BACKGROUND_RESPONSE_READINESS_MESSAGE) => BACKGROUND_RESPONSE_COMPOSER_PLACEHOLDER,
            Some(message) if crate::text::trim(message).ends_with('…') => PENDING_COMPOSER_PLACEHOLDER,
            Some(_) => READINESS_COMPOSER_PLACEHOLDER,
        };
    }
    if input.has_messages {
        return FOLLOW_UP_COMPOSER_PLACEHOLDER;
    }
    NEW_CHAT_COMPOSER_PLACEHOLDERS[prompt_index_for_chat(input.chat_id)]
}

/// `ChatReadinessInput`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ChatReadinessInput {
    /// The chat is loading.
    pub loading: bool,
    /// It failed to load.
    pub failed: bool,
    /// It no longer exists.
    pub missing: bool,
    /// A message save is in an unknown state.
    pub append_reconciliation_required: bool,
    /// A response is running without a visible projection.
    pub draining_without_projection: bool,
}

/// `chatReadinessMessage`.
pub fn chat_readiness_message(input: ChatReadinessInput) -> Option<&'static str> {
    if input.loading {
        return Some("Loading chat…");
    }
    if input.failed {
        return Some("This chat could not be loaded. Try again.");
    }
    if input.missing {
        return Some("This chat is no longer available. Start a new agent.");
    }
    if input.append_reconciliation_required {
        return Some("Message save status is unknown. Reload Aiden before sending another message.");
    }
    input.draining_without_projection.then_some(BACKGROUND_RESPONSE_READINESS_MESSAGE)
}
