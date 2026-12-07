//! Settings → Context & Limits (`limits-settings.tsx`, `compaction-budget-settings.tsx`).
//!
//! The page is [`aiden_feature_settings::limits::page`] over the desktop `SettingsHost`
//! (`hosts/settings.rs`: providers, `settings:set`, `settings:setCompactionModelBudget`); its UI
//! state lives in `App.settings_ui.limits`. The keys stay re-exported here for the e2e suites.

pub use aiden_feature_settings::limits::{
    BOT_MONTH_LIMIT_KEY, BUDGET_MODEL_KEY, BUDGET_RECENT_KEY, BUDGET_RESERVED_KEY, BUDGETS_KEY, CACHE_HOUR_KEY,
    CACHE_WARMING_KEY, CHAT_LIMIT_KEY, MONTH_START_DAY_KEY, PAGE_KEY, ROUTINE_RUN_LIMIT_KEY, WAIT_HOURS_KEY,
};
