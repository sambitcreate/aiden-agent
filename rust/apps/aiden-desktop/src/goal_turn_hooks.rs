//! The desktop's `goalTurnHooks()` (`main/services/goal/goal-turn-hooks.ts`).
//!
//! NOTE S-final2: the hooks are installed by [`crate::turns::goal_engine::GoalEngine::new`] and
//! read the live `aiden-goals` loop of the profile that owns the chat (kickoff once, the
//! reminder, the round's objective, deletes, access changes, move refusals, notice rounds,
//! window-wanted refusals and `propose_goal`). This module keeps the old entry point.

/// Installs the desktop's goal turn hooks: a profile's [`crate::turns::goals::GoalsState`]
/// installs them when it opens, so this is a no-op kept for callers.
pub fn install() {}
