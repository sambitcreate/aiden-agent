//! port-of: renderer/shared/compaction.test.ts

use aiden_generation_core::compaction::{
    CompactionEngine, CompactionModel, ResolvedCompactionBudget, compaction_engine_from, is_compaction_engine,
    parse_compaction_model_overrides, resolve_compaction_model_budget,
};
use aiden_json::{Value, json};
use aiden_slash::catalog::{
    DraftPolicy, SLASH_COMMANDS, SessionSlashAction, SlashCommandAction, SlashCommandAvailability,
    SlashCommandDefinition,
};
use aiden_slash::core::{SlashResult, SlashSessionKind, rank_slash_results};

fn model<'a>(provider: &'a str, id: &'a str, context_window: f64) -> CompactionModel<'a> {
    CompactionModel { provider, id, context_window }
}

fn budget(reserve_tokens: f64, keep_recent_tokens: f64) -> Option<ResolvedCompactionBudget> {
    Some(ResolvedCompactionBudget { reserve_tokens, keep_recent_tokens })
}

/// The engine a compact command hands `compactChat` (`executeSlashCommandAction` routes a
/// session `compact` action's engine through unchanged).
fn compact_engine(command: &SlashCommandDefinition) -> Option<&'static str> {
    match command.action {
        SlashCommandAction::Session { action: SessionSlashAction::Compact, engine } => engine,
        other => panic!("{} is not a compact command: {other:?}", command.name),
    }
}

/// ts: missing and invalid preferences use LLM; commands override once
#[test]
fn missing_and_invalid_preferences_use_llm_commands_override_once() {
    for value in [None, Some(Value::Null), Some(json!("unknown")), Some(json!(1)), Some(json!({}))] {
        assert_eq!(compaction_engine_from(value.as_ref()), CompactionEngine::Llm);
    }
    assert_eq!(compaction_engine_from(Some(&json!("vcc"))), CompactionEngine::Vcc);
    assert!(!is_compaction_engine(Some(&json!("VCC"))));
    for (name, engine) in [("compact", None), ("compact-LLM", Some("llm")), ("compact-VCC", Some("vcc"))] {
        let command = SLASH_COMMANDS.iter().find(|candidate| candidate.name == name).unwrap();
        assert_eq!(command.draft_policy, DraftPolicy::Preserve);
        assert_eq!(command.availability, SlashCommandAvailability::IdleChatSession);
        let received = compact_engine(command);
        assert_eq!(received, engine);
        // The one-shot override is itself a valid engine, so it never falls back to the preference.
        if let Some(engine) = received {
            assert!(is_compaction_engine(Some(&json!(engine))));
        }
    }
}

/// ts: engine commands are found case-insensitively
#[test]
fn engine_commands_are_found_case_insensitively() {
    for query in ["compact-vcc", "COMPACT-VCC", "compact-VcC"] {
        let ranked = rank_slash_results(query, &[], SlashSessionKind::Command, &SLASH_COMMANDS).unwrap();
        match ranked.results.first() {
            Some(SlashResult::Command { command, .. }) => assert_eq!(command.name, "compact-VCC"),
            other => panic!("expected a command, got {other:?}"),
        }
    }
}

/// ts: model budgets validate and snapshot exact model identities
#[test]
fn model_budgets_validate_and_snapshot_exact_model_identities() {
    let mut input = json!({ "provider/model/v2": { "reserveTokens": 8_000, "keepRecentTokens": 0 } });
    let overrides = parse_compaction_model_overrides(&input).unwrap();
    if let Some(entry) =
        input.as_object_mut().and_then(|object| object.get_mut("provider/model/v2")).and_then(Value::as_object_mut)
    {
        entry.insert("reserveTokens", json!(500));
    }
    assert_eq!(overrides["provider/model/v2"].reserve_tokens, Some(8_000.0));
    assert_eq!(
        resolve_compaction_model_budget(
            Some(&overrides),
            &model("other", "model/v2", 128_000.0),
            CompactionEngine::Llm
        ),
        None
    );
    assert_eq!(
        resolve_compaction_model_budget(
            Some(&overrides),
            &model("provider", "model/v2", 128_000.0),
            CompactionEngine::Llm
        ),
        budget(8_000.0, 0.0)
    );
    let invalid = [
        Value::Null,
        json!([]),
        json!({ "model": {} }),
        json!({ "provider/model": { "reserveTokens": 1 } }),
        json!({ "provider/model": { "keepRecentTokens": -1 } }),
        json!({ "provider/model": { "reserveTokens": 1.5 } }),
        // `Infinity` has no JSON form; a non-finite number is the same case.
        Value::Object(
            [(
                "provider/model".to_owned(),
                Value::Object([("reserveTokens".to_owned(), Value::Number(f64::INFINITY))].into_iter().collect()),
            )]
            .into_iter()
            .collect(),
        ),
        json!({ "provider/model": { "enabled": false } }),
    ];
    for value in invalid {
        assert!(parse_compaction_model_overrides(&value).is_err(), "{}", aiden_json::to_string(&value));
    }
}

/// ts: partial model budgets inherit defaults and bound impossible model windows
#[test]
fn partial_model_budgets_inherit_defaults_and_bound_impossible_model_windows() {
    let empty = parse_compaction_model_overrides(&json!({ "p/m": {} })).unwrap();
    assert_eq!(resolve_compaction_model_budget(Some(&empty), &model("p", "m", 128_000.0), CompactionEngine::Llm), None);
    let overrides = parse_compaction_model_overrides(&json!({ "p/m": { "reserveTokens": 64_000 } })).unwrap();
    assert_eq!(
        resolve_compaction_model_budget(Some(&overrides), &model("p", "m", 128_000.0), CompactionEngine::Llm),
        budget(64_000.0, 20_000.0)
    );
    assert_eq!(
        resolve_compaction_model_budget(Some(&overrides), &model("p", "m", 8_000.0), CompactionEngine::Llm),
        budget(2_000.0, 3_000.0)
    );
    assert_eq!(
        resolve_compaction_model_budget(Some(&overrides), &model("p", "m", 128_000.0), CompactionEngine::Vcc),
        budget(32_000.0, 20_000.0)
    );
}
