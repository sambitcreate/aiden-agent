//! The saved compaction preferences one turn runs with: `llm-client.ts` reads `compactionEngine`
//! and `compactionModelOverrides` when a turn is prepared, then derives the coordinator's budgets
//! and the request's input reserve from them.

use aiden_compaction::{CompactionSettings, DEFAULT_COMPACTION_SETTINGS};
use aiden_generation_core::compaction::{
    CompactionEngine, CompactionModel, CompactionModelOverrides, compaction_engine_from,
    configured_compaction_reserve_tokens, parse_compaction_model_overrides, resolve_compaction_model_budget,
};
use aiden_json::Object;
use aiden_pi_ai::Model;

/// `settings.compactionEngine` and `settings.compactionModelOverrides`. The default is the LLM
/// engine with no configured budgets.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct TurnCompactionPreferences {
    /// The automatic engine.
    pub engine: CompactionEngine,
    /// Per-model budgets.
    pub model_overrides: Option<CompactionModelOverrides>,
}

fn compaction_model(model: &Model) -> CompactionModel<'_> {
    CompactionModel { provider: &model.provider, id: &model.id, context_window: model.context_window }
}

impl TurnCompactionPreferences {
    /// Reads the saved app settings as `getCompactionSettings()` does: an unknown engine is the
    /// LLM, and stored budgets that do not parse count as unconfigured, so they never stop a turn.
    pub fn from_settings(settings: &Object) -> Self {
        Self {
            engine: compaction_engine_from(settings.get("compactionEngine")),
            model_overrides: settings
                .get("compactionModelOverrides")
                .and_then(|overrides| parse_compaction_model_overrides(overrides).ok()),
        }
    }

    /// `{ ...DEFAULT_COMPACTION_SETTINGS, ...compactionBudget }` for `model`.
    pub fn settings(&self, model: &Model) -> CompactionSettings {
        resolve_compaction_model_budget(self.model_overrides.as_ref(), &compaction_model(model), self.engine).map_or(
            DEFAULT_COMPACTION_SETTINGS,
            |budget| CompactionSettings {
                reserve_tokens: budget.reserve_tokens,
                keep_recent_tokens: budget.keep_recent_tokens,
                ..DEFAULT_COMPACTION_SETTINGS
            },
        )
    }

    /// `compactionInputReserveTokens`: `None` unless the person set this model's reserve, which
    /// keeps the reserve derived from the model's window.
    pub fn input_reserve_tokens(&self, model: &Model) -> Option<f64> {
        configured_compaction_reserve_tokens(self.model_overrides.as_ref(), &compaction_model(model), self.engine)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::json;

    fn model(provider: &str, id: &str, context_window: f64) -> Model {
        Model { provider: provider.to_owned(), id: id.to_owned(), context_window, ..Model::default() }
    }

    #[test]
    fn from_settings_parses_valid_and_falls_back_on_invalid() {
        let empty = TurnCompactionPreferences::from_settings(&Object::new());
        assert_eq!(empty.engine, CompactionEngine::Llm);
        assert_eq!(empty.model_overrides, None);

        let valid_obj = json!({
            "compactionEngine": "vcc",
            "compactionModelOverrides": {
                "openai/gpt-5": { "reserveTokens": 8_000, "keepRecentTokens": 4_000 }
            }
        });
        let valid = TurnCompactionPreferences::from_settings(valid_obj.as_object().expect("object"));
        assert_eq!(valid.engine, CompactionEngine::Vcc);
        assert!(valid.model_overrides.is_some());

        let broken_obj = json!({
            "compactionEngine": "bogus",
            "compactionModelOverrides": { "openai/gpt-5": { "reserveTokens": 0 } }
        });
        let broken = TurnCompactionPreferences::from_settings(broken_obj.as_object().expect("object"));
        assert_eq!(broken.engine, CompactionEngine::Llm);
        assert_eq!(broken.model_overrides, None);
    }

    #[test]
    fn settings_and_input_reserve_match_ts_override_semantics() {
        let m = model("openai", "gpt-5", 10_000.0);

        // keepRecentTokens alone leaves input_reserve_tokens as None (never substitutes 16 384).
        let keep_only_obj = json!({
            "compactionModelOverrides": { "openai/gpt-5": { "keepRecentTokens": 2_000 } }
        });
        let keep_only = TurnCompactionPreferences::from_settings(keep_only_obj.as_object().expect("object"));
        assert_eq!(keep_only.input_reserve_tokens(&m), None);
        // Reserve defaults to 16 384 >= 10 000 window, so resolveCompactionModelBudget clamps it.
        let resolved = keep_only.settings(&m);
        assert_eq!(resolved.reserve_tokens, 2_500.0);
        assert_eq!(resolved.keep_recent_tokens, 2_000.0);

        // reserveTokens set on LLM (unclamped) vs VCC (clamped to window / 4 = 2 500).
        let reserve_obj = json!({
            "compactionModelOverrides": {
                "openai/gpt-5": { "reserveTokens": 6_000, "keepRecentTokens": 1_000 }
            }
        });
        let llm_prefs = TurnCompactionPreferences::from_settings(reserve_obj.as_object().expect("object"));
        assert_eq!(llm_prefs.input_reserve_tokens(&m), Some(6_000.0));
        assert_eq!(llm_prefs.settings(&m).reserve_tokens, 6_000.0);
        assert_eq!(llm_prefs.settings(&m).keep_recent_tokens, 1_000.0);

        let vcc_obj = json!({
            "compactionEngine": "vcc",
            "compactionModelOverrides": {
                "openai/gpt-5": { "reserveTokens": 6_000, "keepRecentTokens": 1_000 }
            }
        });
        let vcc_prefs = TurnCompactionPreferences::from_settings(vcc_obj.as_object().expect("object"));
        assert_eq!(vcc_prefs.input_reserve_tokens(&m), Some(2_500.0));
        assert_eq!(vcc_prefs.settings(&m).reserve_tokens, 2_500.0);
        assert_eq!(vcc_prefs.settings(&m).keep_recent_tokens, 1_000.0);
    }
}
