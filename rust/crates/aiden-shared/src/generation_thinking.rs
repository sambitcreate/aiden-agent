//! `renderer/shared/generation-thinking.ts`: reasoning effort levels.

/// `GENERATION_THINKING_LEVELS`, in order.
pub const GENERATION_THINKING_LEVELS: [&str; 6] = ["off", "low", "medium", "high", "xhigh", "max"];

/// `isGenerationThinkingLevel`.
pub fn is_generation_thinking_level(value: &str) -> bool {
    GENERATION_THINKING_LEVELS.contains(&value)
}
