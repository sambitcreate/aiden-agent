//! The thinking-level labels and clamp of `renderer/shared/bot-routine-models.ts`. The rest of
//! that module (routine model settings and their parsers) belongs to the Bots package.

/// `BotRoutineThinkingLevel`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum BotRoutineThinkingLevel {
    /// `"off"`.
    Off,
    /// `"minimal"`.
    Minimal,
    /// `"low"`.
    Low,
    /// `"medium"`.
    Medium,
    /// `"high"`.
    High,
    /// `"xhigh"`.
    Xhigh,
    /// `"max"`.
    Max,
}

/// `BOT_ROUTINE_THINKING_LEVELS`, in order.
pub const BOT_ROUTINE_THINKING_LEVELS: [BotRoutineThinkingLevel; 7] = [
    BotRoutineThinkingLevel::Off,
    BotRoutineThinkingLevel::Minimal,
    BotRoutineThinkingLevel::Low,
    BotRoutineThinkingLevel::Medium,
    BotRoutineThinkingLevel::High,
    BotRoutineThinkingLevel::Xhigh,
    BotRoutineThinkingLevel::Max,
];

impl BotRoutineThinkingLevel {
    /// The wire name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Minimal => "minimal",
            Self::Low => "low",
            Self::Medium => "medium",
            Self::High => "high",
            Self::Xhigh => "xhigh",
            Self::Max => "max",
        }
    }

    /// Parse a wire name.
    pub fn parse(value: &str) -> Option<Self> {
        BOT_ROUTINE_THINKING_LEVELS.into_iter().find(|level| level.as_str() == value)
    }

    /// `BOT_THINKING_LEVEL_LABELS[level]`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Off => "Off",
            Self::Minimal => "Minimal",
            Self::Low => "Low",
            Self::Medium => "Medium",
            Self::High => "High",
            Self::Xhigh => "Extra high",
            Self::Max => "Maximum",
        }
    }
}

/// `effectiveBotThinkingLevel`: the request when supported, otherwise the next supported level
/// above it, then the nearest below. Matches the host's clamp.
pub fn effective_bot_thinking_level(
    supported: &[BotRoutineThinkingLevel],
    requested: BotRoutineThinkingLevel,
) -> Option<BotRoutineThinkingLevel> {
    if supported.contains(&requested) {
        return Some(requested);
    }
    let index = BOT_ROUTINE_THINKING_LEVELS.iter().position(|level| *level == requested).unwrap_or(0);
    BOT_ROUTINE_THINKING_LEVELS[index + 1..]
        .iter()
        .find(|level| supported.contains(level))
        .or_else(|| BOT_ROUTINE_THINKING_LEVELS[..index].iter().rev().find(|level| supported.contains(level)))
        .copied()
}

#[cfg(test)]
mod tests {
    use super::BotRoutineThinkingLevel::{High, Low, Max, Medium, Minimal, Off};
    use super::*;

    #[test]
    fn effective_level_prefers_the_next_level_up_then_the_nearest_below() {
        assert_eq!(effective_bot_thinking_level(&[Low, High], Medium), Some(High));
        assert_eq!(effective_bot_thinking_level(&[Off, Low], Max), Some(Low));
        assert_eq!(effective_bot_thinking_level(&[Minimal], Minimal), Some(Minimal));
        assert_eq!(effective_bot_thinking_level(&[], Off), None);
        assert_eq!(BotRoutineThinkingLevel::parse("xhigh").map(BotRoutineThinkingLevel::label), Some("Extra high"));
        assert_eq!(BotRoutineThinkingLevel::parse("Max"), None);
    }
}
