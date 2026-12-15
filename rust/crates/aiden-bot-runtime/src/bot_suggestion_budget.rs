//! Shared rolling 24-hour budget on a Bot's own suggestions
//! (`main/services/bot-runtime/bot-suggestion-budget.ts`).

use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_bots::plans::model::bot_session_directory;
use aiden_fs::{WriteAtomic, WriteJson, write_json_atomic};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex as AsyncMutex;

/// Maximum suggestions per rolling window (`3` in `24h`).
pub const BOT_SUGGESTION_BUDGET_PER_WINDOW: usize = 3;
/// Rolling window duration in milliseconds (24 hours).
pub const BOT_SUGGESTION_BUDGET_WINDOW_MS: i64 = 24 * 60 * 60 * 1_000;

/// What the Bot's tool hears when the window is full.
pub const BOT_SUGGESTION_LIMIT_MESSAGE: &str = "You've reached today's limit on your own suggestions. Don't offer another routine, skill or lesson today; the person can add one themselves in your profile.";

/// Kind of suggestion counted against the shared budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotSuggestionKind {
    Routine,
    Skill,
    Lesson,
}

/// Options for [`BotSuggestionBudget::offer`].
#[derive(Debug, Default, Clone, Copy)]
pub struct BotSuggestionOfferOptions {
    /// When `true` (the person asked for it), runs even when the window is full, and still counts.
    pub always: bool,
}

/// Dependencies for [`BotSuggestionBudget`].
pub struct BotSuggestionBudgetDeps {
    /// Profile directory (`<profile>/bots/<dir>/suggestion-budget.json`).
    pub profile_dir: Arc<dyn Fn() -> PathBuf + Send + Sync>,
    /// Clock returning milliseconds since UNIX epoch.
    pub now: Arc<dyn Fn() -> i64 + Send + Sync>,
}

#[derive(Debug, Serialize, Deserialize)]
struct StoredSuggestionBudget {
    shown: Vec<i64>,
}

const FILE: &str = "suggestion-budget.json";

/// Shared per-Bot suggestion budget persisted under each Bot's session directory.
#[derive(Clone)]
pub struct BotSuggestionBudget {
    deps: Arc<BotSuggestionBudgetDeps>,
    locks: Arc<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>>,
}

impl BotSuggestionBudget {
    /// Construct a new [`BotSuggestionBudget`].
    pub fn new(deps: BotSuggestionBudgetDeps) -> Self {
        Self { deps: Arc::new(deps), locks: Arc::new(Mutex::new(HashMap::new())) }
    }

    fn file_of(&self, bot_id: &str) -> PathBuf {
        bot_session_directory(&(self.deps.profile_dir)(), bot_id).join(FILE)
    }

    fn bot_lock(&self, bot_id: &str) -> Arc<AsyncMutex<()>> {
        let mut map = self.locks.lock().unwrap_or_else(|e| e.into_inner());
        map.entry(bot_id.to_owned()).or_insert_with(|| Arc::new(AsyncMutex::new(()))).clone()
    }

    /// Load timestamps inside the rolling window. A timestamp after `now` (clock moved back) is
    /// clamped to `now` so it stays counted until the clock passes it plus a full window.
    fn load(&self, bot_id: &str) -> Vec<i64> {
        let now = (self.deps.now)();
        let since = now.saturating_sub(BOT_SUGGESTION_BUDGET_WINDOW_MS);
        let path = self.file_of(bot_id);
        let Ok(raw) = std::fs::read_to_string(&path) else {
            return Vec::new();
        };
        let Ok(parsed) = serde_json::from_str::<serde_json::Value>(&raw) else {
            return Vec::new();
        };
        let Some(arr) = parsed.get("shown").and_then(|v| v.as_array()) else {
            return Vec::new();
        };
        arr.iter()
            .filter_map(|v| v.as_i64().or_else(|| v.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)))
            .map(|at| at.min(now))
            .filter(|&at| at > since)
            .collect()
    }

    /// Run `offer` only while the Bot has a suggestion left (or `options.always` is `true`).
    /// Only counts when `offer` returns `true`.
    pub async fn offer<F, Fut>(
        &self,
        bot_id: &str,
        _kind: BotSuggestionKind,
        offer: F,
        options: BotSuggestionOfferOptions,
    ) -> Result<bool, String>
    where
        F: FnOnce() -> Fut,
        Fut: Future<Output = bool>,
    {
        let lock = self.bot_lock(bot_id);
        let _guard = lock.lock().await;
        let mut shown = self.load(bot_id);
        if shown.len() >= BOT_SUGGESTION_BUDGET_PER_WINDOW && !options.always {
            return Ok(false);
        }
        if !offer().await {
            return Ok(false);
        }
        shown.push((self.deps.now)());
        let file = self.file_of(bot_id);
        let payload = aiden_json::to_value(&StoredSuggestionBudget { shown }).map_err(|e| e.to_string())?;
        write_json_atomic(
            &file,
            &payload,
            WriteJson {
                write: WriteAtomic { mode: Some(0o600), mkdir_mode: Some(0o700), ..Default::default() },
                ..Default::default()
            },
        )
        .map_err(|e| e.to_string())?;
        Ok(true)
    }

    /// How many suggestions the Bot may still offer now.
    pub async fn remaining(&self, bot_id: &str) -> usize {
        BOT_SUGGESTION_BUDGET_PER_WINDOW.saturating_sub(self.load(bot_id).len())
    }
}

/// Construct a [`BotSuggestionBudget`].
pub fn create_bot_suggestion_budget(deps: BotSuggestionBudgetDeps) -> BotSuggestionBudget {
    BotSuggestionBudget::new(deps)
}
