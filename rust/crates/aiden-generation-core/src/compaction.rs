//! `renderer/shared/compaction.ts`: the compaction engine preference and per-model compaction
//! budgets.

use aiden_json::Value;
use aiden_shared::js::is_safe_integer;
use indexmap::IndexMap;

/// `CompactionEngine`: one automatic preference; commands may override it for one operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum CompactionEngine {
    /// `"llm"`.
    #[default]
    Llm,
    /// `"vcc"`.
    Vcc,
}

impl CompactionEngine {
    /// The wire value.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Llm => "llm",
            Self::Vcc => "vcc",
        }
    }

    /// The engine a wire value names, if any (case-sensitive).
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "llm" => Some(Self::Llm),
            "vcc" => Some(Self::Vcc),
            _ => None,
        }
    }
}

/// `isCompactionEngine(value)`.
pub fn is_compaction_engine(value: Option<&Value>) -> bool {
    value.and_then(Value::as_str).and_then(CompactionEngine::parse).is_some()
}

/// `compactionEngineFrom(value)`: missing and invalid preferences use the LLM.
pub fn compaction_engine_from(value: Option<&Value>) -> CompactionEngine {
    value.and_then(Value::as_str).and_then(CompactionEngine::parse).unwrap_or_default()
}

/// `compactionEngineLabel(engine)`.
pub fn compaction_engine_label(engine: CompactionEngine) -> &'static str {
    match engine {
        CompactionEngine::Vcc => "pi-vcc",
        CompactionEngine::Llm => "LLM",
    }
}

/// `DEFAULT_COMPACTION_RESERVE_TOKENS` (Pi's `DEFAULT_COMPACTION_SETTINGS`).
pub const DEFAULT_COMPACTION_RESERVE_TOKENS: f64 = 16_384.0;
/// `DEFAULT_COMPACTION_KEEP_RECENT_TOKENS`.
pub const DEFAULT_COMPACTION_KEEP_RECENT_TOKENS: f64 = 20_000.0;

/// `CompactionModelBudget`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct CompactionModelBudget {
    /// Tokens reserved for the request.
    pub reserve_tokens: Option<f64>,
    /// Recent tokens kept verbatim.
    pub keep_recent_tokens: Option<f64>,
}

/// `Required<CompactionModelBudget>`: a resolved, bounded pair.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ResolvedCompactionBudget {
    /// Tokens reserved for the request.
    pub reserve_tokens: f64,
    /// Recent tokens kept verbatim.
    pub keep_recent_tokens: f64,
}

/// `CompactionModelOverrides`: exact `provider/model` keys; overrides never follow similarly
/// named models. A parsed snapshot, independent of the input it came from.
pub type CompactionModelOverrides = IndexMap<String, CompactionModelBudget>;

/// The model a budget resolves for.
#[derive(Debug, Clone, PartialEq)]
pub struct CompactionModel<'a> {
    /// Provider id.
    pub provider: &'a str,
    /// Model id.
    pub id: &'a str,
    /// Context window in tokens.
    pub context_window: f64,
}

/// A rejected overrides object; the message is the one the TS module throws.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct CompactionBudgetError(pub &'static str);

/// `parseCompactionModelOverrides(value)`.
pub fn parse_compaction_model_overrides(value: &Value) -> Result<CompactionModelOverrides, CompactionBudgetError> {
    let object = value
        .as_object()
        .filter(|object| object.len() <= 256)
        .ok_or(CompactionBudgetError("Model compaction budgets must be an object with at most 256 models."))?;
    let mut out = CompactionModelOverrides::new();
    for (key, raw) in object.iter() {
        let units: Vec<u16> = key.encode_utf16().collect();
        let slash = units.iter().position(|unit| *unit == u16::from(b'/'));
        let bad_key = match slash {
            None | Some(0) => true,
            Some(index) => index == units.len() - 1,
        } || units.len() > 512
            || key.as_str() != aiden_shared::js::trim(key)
            || key.chars().any(|character| {
                let first_unit = character.encode_utf16(&mut [0; 2])[0];
                first_unit < 32 || first_unit == 127
            });
        if bad_key {
            return Err(CompactionBudgetError("Choose an exact provider/model for the compaction budget."));
        }
        let raw = raw.as_object().ok_or(CompactionBudgetError("Invalid model compaction budget."))?;
        let mut budget = CompactionModelBudget::default();
        for (field, tokens) in raw.iter() {
            let reserve = match field.as_str() {
                "reserveTokens" => true,
                "keepRecentTokens" => false,
                _ => return Err(CompactionBudgetError("Unknown compaction budget field.")),
            };
            let minimum = if reserve { 2.0 } else { 0.0 };
            let tokens = tokens
                .as_f64()
                .filter(|tokens| is_safe_integer(*tokens) && *tokens >= minimum && *tokens <= 10_000_000.0)
                .ok_or(CompactionBudgetError(
                    "Compaction token budgets must be whole numbers (reserve: 2–10000000; recent: 0–10000000).",
                ))?;
            if reserve {
                budget.reserve_tokens = Some(tokens);
            } else {
                budget.keep_recent_tokens = Some(tokens);
            }
        }
        out.insert(key.clone(), budget);
    }
    Ok(out)
}

/// `resolveCompactionModelBudget(overrides, model, engine)`: resolves and bounds a configured
/// pair without changing unconfigured defaults.
pub fn resolve_compaction_model_budget(
    overrides: Option<&CompactionModelOverrides>,
    model: &CompactionModel<'_>,
    engine: CompactionEngine,
) -> Option<ResolvedCompactionBudget> {
    let key = format!("{}/{}", model.provider, model.id);
    let configured = overrides?.get(&key)?;
    if configured.reserve_tokens.is_none() && configured.keep_recent_tokens.is_none() {
        return None;
    }
    let mut reserve = configured.reserve_tokens.unwrap_or(DEFAULT_COMPACTION_RESERVE_TOKENS);
    let mut keep_recent = configured.keep_recent_tokens.unwrap_or(DEFAULT_COMPACTION_KEEP_RECENT_TOKENS);
    if engine == CompactionEngine::Vcc
        || reserve >= model.context_window
        || keep_recent > model.context_window - reserve
    {
        reserve = reserve.min((model.context_window / 4.0).floor());
        keep_recent = keep_recent.min(((model.context_window - reserve) / 2.0).floor());
    }
    Some(ResolvedCompactionBudget { reserve_tokens: reserve, keep_recent_tokens: keep_recent })
}

/// `configuredCompactionReserveTokens`: the bounded reserve only when the person set
/// `reserveTokens` for the model.
pub fn configured_compaction_reserve_tokens(
    overrides: Option<&CompactionModelOverrides>,
    model: &CompactionModel<'_>,
    engine: CompactionEngine,
) -> Option<f64> {
    let key = format!("{}/{}", model.provider, model.id);
    overrides?.get(&key)?.reserve_tokens?;
    resolve_compaction_model_budget(overrides, model, engine).map(|budget| budget.reserve_tokens)
}
