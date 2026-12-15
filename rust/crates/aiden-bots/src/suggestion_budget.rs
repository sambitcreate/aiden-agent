//! The shared budget on a Bot's own suggestions: `main/services/bot-runtime/bot-suggestion-budget.ts`.
//!
//! Routines, skills and lessons a Bot offers on its own count together, at most three in any
//! rolling 24 hours per Bot. One the person asked for (`always`) is never held back but still
//! counts.

use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Value, json};

use crate::issues::store::bot_session_directory;
use crate::json_file::{KeyedLocks, read_text, write_private_json};
use crate::routine_proposals::ProposalSuggestionBudgetPort;

/// Suggestions per window (`BOT_SUGGESTION_BUDGET.perWindow`).
pub const BOT_SUGGESTION_BUDGET_PER_WINDOW: usize = 3;
/// The rolling window (`BOT_SUGGESTION_BUDGET.windowMs`).
pub const BOT_SUGGESTION_BUDGET_WINDOW_MS: i64 = 24 * 60 * 60 * 1_000;
/// What the Bot's tool hears when the window is full (`BOT_SUGGESTION_LIMIT_MESSAGE`).
pub const BOT_SUGGESTION_LIMIT_MESSAGE: &str = "You've reached today's limit on your own suggestions. Don't offer another routine, skill or lesson today; the person can add one themselves in your profile.";
/// Stored filename.
pub const BOT_SUGGESTION_BUDGET_FILE: &str = "suggestion-budget.json";

/// Durable suggestion budget (`createBotSuggestionBudget`).
#[derive(Clone)]
pub struct BotSuggestionBudget {
    profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    now: Arc<dyn Fn() -> i64 + Send + Sync>,
    locks: Arc<KeyedLocks>,
}

impl BotSuggestionBudget {
    /// Create the budget over a profile directory and a clock (ms).
    pub fn new(profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>, now: Arc<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self { profile_dir, now, locks: Arc::new(KeyedLocks::default()) }
    }

    fn file_of(&self, bot_id: &str) -> Result<PathBuf, String> {
        Ok(bot_session_directory(&(self.profile_dir)(), bot_id)?.join(BOT_SUGGESTION_BUDGET_FILE))
    }

    /// When each counted suggestion was shown, inside the window only. A time after now (the clock
    /// was moved back) is read as now, so it never refills the budget.
    fn load(&self, bot_id: &str) -> Result<Vec<f64>, String> {
        let now = (self.now)() as f64;
        let since = now - BOT_SUGGESTION_BUDGET_WINDOW_MS as f64;
        // A missing or unreadable file starts a fresh window.
        let parsed =
            read_text(&self.file_of(bot_id)?).ok().flatten().and_then(|text| serde_json::from_str::<Value>(&text).ok());
        Ok(parsed
            .as_ref()
            .and_then(|value| value.get("shown"))
            .and_then(Value::as_array)
            .map(|shown| {
                shown.iter().filter_map(Value::as_f64).map(|at| at.min(now)).filter(|at| *at > since).collect()
            })
            .unwrap_or_default())
    }

    /// How many the Bot may still offer now.
    pub fn remaining(&self, bot_id: &str) -> Result<usize, String> {
        Ok(BOT_SUGGESTION_BUDGET_PER_WINDOW.saturating_sub(self.load(bot_id)?.len()))
    }
}

impl ProposalSuggestionBudgetPort for BotSuggestionBudget {
    fn offer(
        &self,
        bot_id: &str,
        _kind: &str,
        always: bool,
        show: &mut dyn FnMut() -> Result<bool, String>,
    ) -> Result<bool, String> {
        self.locks.with(bot_id, || {
            let shown = self.load(bot_id)?;
            if shown.len() >= BOT_SUGGESTION_BUDGET_PER_WINDOW && !always {
                return Ok(false);
            }
            if !show()? {
                return Ok(false);
            }
            let mut times: Vec<i64> = shown.into_iter().map(|at| at as i64).collect();
            times.push((self.now)());
            write_private_json(&self.file_of(bot_id)?, &json!({ "shown": times }))?;
            Ok(true)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicI64, Ordering};

    fn budget(dir: &std::path::Path, clock: &Arc<AtomicI64>) -> BotSuggestionBudget {
        let root = dir.to_path_buf();
        let clock = Arc::clone(clock);
        BotSuggestionBudget::new(Arc::new(move || root.clone()), Arc::new(move || clock.load(Ordering::SeqCst)))
    }

    /// Rust-only: three per window across kinds, kept over a restart, and `always` still counts.
    #[test]
    fn the_window_is_shared_durable_and_rolling() {
        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(AtomicI64::new(1_800_000_000_000));
        let first = budget(dir.path(), &clock);
        assert!(!first.offer("bot-a", "skill", false, &mut || Ok(false)).unwrap());
        assert_eq!(first.remaining("bot-a").unwrap(), 3);
        for kind in ["routine", "skill", "lesson"] {
            assert!(first.offer("bot-a", kind, false, &mut || Ok(true)).unwrap());
        }
        let reopened = budget(dir.path(), &clock);
        let mut called = false;
        let refused = reopened.offer("bot-a", "routine", false, &mut || {
            called = true;
            Ok(true)
        });
        assert!(!refused.unwrap() && !called);
        assert!(reopened.offer("bot-a", "routine", true, &mut || Ok(true)).unwrap());
        assert_eq!(reopened.remaining("bot-b").unwrap(), 3);
        // Moving the clock back never refills the budget.
        clock.fetch_sub(10 * BOT_SUGGESTION_BUDGET_WINDOW_MS, Ordering::SeqCst);
        assert_eq!(reopened.remaining("bot-a").unwrap(), 0);
        clock.fetch_add(11 * BOT_SUGGESTION_BUDGET_WINDOW_MS, Ordering::SeqCst);
        assert_eq!(reopened.remaining("bot-a").unwrap(), 3);
    }
}
