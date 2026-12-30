//! The routines that run beside the chat, and what their reports count for.

use super::*;

/// A routine that runs now in its own conversation (`BotActiveRoutine`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotActiveRoutine {
    pub routine_id: String,
    pub name: String,
    pub submission_id: String,
    pub started_at: i64,
}

impl BotChatPaneState {
    /// The routines that run now, the oldest first.
    pub fn running_routines(&self) -> &[BotActiveRoutine] {
        self.snapshot.as_ref().map_or(&[], |snapshot| snapshot.active_routines.as_slice())
    }

    /// The routines that run now, and whether a Stop for each is on its way.
    pub fn stoppable_routines(&self) -> HashMap<String, bool> {
        let stopping = |id: &str| self.card_busy(&BotCard::RunningRoutine { routine_id: id.to_owned() }).is_some();
        self.running_routines().iter().map(|run| (run.routine_id.clone(), stopping(&run.routine_id))).collect()
    }

    /// The Bot's newest person-facing reply time (`botLastReplyAt`).
    pub fn bot_last_reply_at(&self) -> Option<i64> {
        self.entries().iter().rev().find_map(|entry| match entry {
            BotTranscriptEntry::Assistant { text, at, .. } if !text.trim().is_empty() => *at,
            BotTranscriptEntry::RoutineReport { report, .. } if !report.text.trim().is_empty() => report.at,
            _ => None,
        })
    }

    /// How the chat's own newest turn ended. A routine's report says nothing of that.
    pub fn last_turn_end(&self) -> Option<&'static str> {
        let of_a_turn = |entry: &&BotTranscriptEntry| !matches!(entry, BotTranscriptEntry::RoutineReport { .. });
        match self.entries().iter().rev().find(of_a_turn) {
            Some(BotTranscriptEntry::FailedTurn { .. }) => Some("failed"),
            Some(BotTranscriptEntry::Assistant { stop_reason: Some(reason), .. }) if reason == "aborted" => {
                Some("stopped")
            }
            Some(BotTranscriptEntry::ToolResult {
                status: crate::activity_steps::BotToolResultStatus::Stopped,
                ..
            }) => Some("stopped"),
            _ => None,
        }
    }
}
