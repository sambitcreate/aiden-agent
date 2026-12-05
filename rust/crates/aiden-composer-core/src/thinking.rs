//! `renderer/lib/turn-thinking-level.ts`: which reasoning effort a turn asks for.

/// A family's saved per-model level and whether the current model uses it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedThinkingPreference<'a> {
    /// The family supports the current model.
    pub supported: bool,
    /// Its saved level (one of `GENERATION_THINKING_LEVELS`).
    pub level: &'a str,
}

/// The saved levels, by family.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SavedThinking<'a> {
    /// Google.
    pub google: SavedThinkingPreference<'a>,
    /// Codex.
    pub codex: SavedThinkingPreference<'a>,
    /// Anthropic.
    pub anthropic: SavedThinkingPreference<'a>,
    /// Any other provider.
    pub provider: SavedThinkingPreference<'a>,
}

/// `turnThinkingLevel`: the chat's own level wins, then the first supporting family's.
pub fn turn_thinking_level<'a>(selection: Option<&'a str>, saved: SavedThinking<'a>) -> Option<&'a str> {
    if let Some(level) = selection.filter(|l| !l.is_empty()) {
        return Some(level);
    }
    [saved.google, saved.codex, saved.anthropic, saved.provider].into_iter().find(|f| f.supported).map(|f| f.level)
}
