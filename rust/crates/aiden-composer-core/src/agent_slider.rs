//! `renderer/shared/agent-slider.ts`: the Agent Slider, 3 to 7 ordered stops, each naming the
//! model and reasoning effort for a chat's next turn. Pure: settings normalization, the
//! settings patch, provider remap, stop resolution and the first-run seed.

use std::collections::BTreeSet;
use std::hash::{BuildHasher, Hasher};
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_json::{Object, Value, json};
use aiden_protocol::chat_message_contract::{MAX_MODEL_ID_CHARS, MAX_PROVIDER_ID_CHARS};
use aiden_shared::bot_routine_thinking::BotRoutineThinkingLevel;
use aiden_shared::generation_thinking::is_generation_thinking_level;
use aiden_shared::js::trim;
use aiden_shared::model_visibility::is_model_hidden;
use regex::Regex;

/// Fewest stops.
pub const AGENT_SLIDER_MIN_STOPS: usize = 3;
/// Most stops.
pub const AGENT_SLIDER_MAX_STOPS: usize = 7;
/// Longest stop label, in code points after trimming.
pub const AGENT_SLIDER_LABEL_MAX: usize = 24;

/// `AgentSliderStop`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderStop {
    /// UI identity only.
    pub id: String,
    /// Trimmed label.
    pub label: String,
    /// Present together with `model`; both absent is a "Choose a model" stop.
    pub provider_id: Option<String>,
    /// The model.
    pub model: Option<String>,
    /// A `GenerationThinkingLevel`, when the stop pins one.
    pub thinking_level: Option<String>,
}

impl AgentSliderStop {
    /// Wire JSON.
    pub fn to_value(&self) -> Value {
        let mut value = json!({"id": self.id.as_str(), "label": self.label.as_str()});
        if let Some(object) = value.as_object_mut() {
            if let (Some(provider), Some(model)) = (&self.provider_id, &self.model) {
                object.insert("providerId", Value::from(provider.as_str()));
                object.insert("model", Value::from(model.as_str()));
            }
            if let Some(level) = &self.thinking_level {
                object.insert("thinkingLevel", Value::from(level.as_str()));
            }
        }
        value
    }
}

/// `AgentSliderSettings`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderSettings {
    /// Left to right.
    pub stops: Vec<AgentSliderStop>,
    /// The stop the reset control returns to.
    pub home_stop_id: String,
}

impl AgentSliderSettings {
    /// Wire JSON (`version: 1`).
    pub fn to_value(&self) -> Value {
        let stops: Vec<Value> = self.stops.iter().map(AgentSliderStop::to_value).collect();
        json!({"version": 1, "stops": Value::Array(stops), "homeStopId": self.home_stop_id.as_str()})
    }
}

/// A refused slider, settings patch or seed (the message is user-facing).
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{0}")]
pub struct AgentSliderError(pub String);

fn error<T>(message: impl Into<String>) -> Result<T, AgentSliderError> {
    Err(AgentSliderError(message.into()))
}

static STOP_ID: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_-]{1,64}$").ok());

fn valid_stop_id(id: &str) -> bool {
    STOP_ID.as_ref().is_some_and(|pattern| pattern.is_match(id))
}

/// C0/C1 controls, line and paragraph separators, and bidi embedding/isolate controls.
fn is_forbidden_label_code_point(c: char) -> bool {
    let code = u32::from(c);
    code < 0x20
        || (0x7f..=0x9f).contains(&code)
        || code == 0x2028
        || code == 0x2029
        || (0x202a..=0x202e).contains(&code)
        || (0x2066..=0x2069).contains(&code)
}

/// Why a stop label would be refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSliderLabelProblem {
    /// Nothing after trimming.
    Empty,
    /// Over [`AGENT_SLIDER_LABEL_MAX`] code points.
    TooLong,
    /// Control, separator or bidi characters.
    ControlCharacters,
}

/// `agentSliderLabelProblem`: `None` when the trimmed label is fine.
pub fn agent_slider_label_problem(value: &str) -> Option<AgentSliderLabelProblem> {
    let trimmed = trim(value);
    let count = trimmed.chars().count();
    if count == 0 {
        return Some(AgentSliderLabelProblem::Empty);
    }
    if count > AGENT_SLIDER_LABEL_MAX {
        return Some(AgentSliderLabelProblem::TooLong);
    }
    trimmed.chars().any(is_forbidden_label_code_point).then_some(AgentSliderLabelProblem::ControlCharacters)
}

fn js_len(value: &str) -> usize {
    value.encode_utf16().count()
}

fn valid_provider_id(value: &str) -> bool {
    !value.is_empty() && js_len(value) <= MAX_PROVIDER_ID_CHARS && trim(value) == value
}

fn valid_model(value: &str) -> bool {
    !trim(value).is_empty() && js_len(value) <= MAX_MODEL_ID_CHARS
}

/// One stop. `strict_level` refuses an unknown thinking level; otherwise only the level drops.
fn parse_stop(value: &Value, strict_level: bool) -> Result<AgentSliderStop, AgentSliderError> {
    let Some(stop) = value.as_object() else {
        return error("Each slider stop must be an object.");
    };
    let Some(id) = stop.get("id").and_then(Value::as_str).filter(|id| valid_stop_id(id)) else {
        return error("A slider stop has an invalid id.");
    };
    let Some(label) =
        stop.get("label").and_then(Value::as_str).filter(|label| agent_slider_label_problem(label).is_none())
    else {
        return error(format!(
            "Slider stop names need 1 to {AGENT_SLIDER_LABEL_MAX} characters and no control characters."
        ));
    };
    let provider = stop.get("providerId");
    let model = stop.get("model");
    if provider.is_some() != model.is_some() {
        return error("A slider stop needs both a provider and a model, or neither.");
    }
    let assigned = match (provider, model) {
        (Some(provider), Some(model)) => {
            match (provider.as_str().filter(|p| valid_provider_id(p)), model.as_str().filter(|m| valid_model(m))) {
                (Some(provider), Some(model)) => Some((provider.to_owned(), model.to_owned())),
                _ => return error("A slider stop names an invalid provider or model."),
            }
        }
        _ => None,
    };
    let thinking_level = match stop.get("thinkingLevel") {
        None => None,
        Some(level) => match level.as_str().filter(|level| is_generation_thinking_level(level)) {
            Some(level) => Some(level.to_owned()),
            None if strict_level => return error("A slider stop has an invalid thinking level."),
            None => None,
        },
    };
    let (provider_id, model) = assigned.map_or((None, None), |(p, m)| (Some(p), Some(m)));
    Ok(AgentSliderStop { id: id.to_owned(), label: trim(label).to_owned(), provider_id, model, thinking_level })
}

fn middle_index(count: usize) -> usize {
    count.saturating_sub(1) / 2
}

fn version_one(object: &Object) -> bool {
    object.get("version").and_then(Value::as_f64) == Some(1.0)
}

/// Stored slider settings, fail-closed and lenient: malformed stops drop, repeated ids keep
/// their first stop, the list is cut to 7, fewer than 3 leaves no slider, and a stray home
/// moves to the middle stop.
pub fn normalize_agent_slider(value: &Value) -> Option<AgentSliderSettings> {
    let object = value.as_object()?;
    if !version_one(object) {
        return None;
    }
    let raw_stops = object.get("stops")?.as_array()?;
    let mut stops: Vec<AgentSliderStop> = Vec::new();
    let mut ids = BTreeSet::new();
    for raw in raw_stops {
        if stops.len() >= AGENT_SLIDER_MAX_STOPS {
            break;
        }
        let Ok(stop) = parse_stop(raw, false) else { continue };
        if !ids.insert(stop.id.clone()) {
            continue;
        }
        stops.push(stop);
    }
    if stops.len() < AGENT_SLIDER_MIN_STOPS {
        return None;
    }
    let home_stop_id = match object.get("homeStopId").and_then(Value::as_str) {
        Some(home) if ids.contains(home) => home.to_owned(),
        _ => stops.get(middle_index(stops.len()))?.id.clone(),
    };
    Some(AgentSliderSettings { stops, home_stop_id })
}

/// A whole slider sent from the renderer: anything malformed is refused, never repaired.
pub fn parse_agent_slider_patch(value: &Value) -> Result<AgentSliderSettings, AgentSliderError> {
    let Some(object) = value.as_object().filter(|object| version_one(object)) else {
        return error("Invalid Agent Slider settings.");
    };
    let Some(raw_stops) = object.get("stops").and_then(Value::as_array) else {
        return error("The Agent Slider needs a list of stops.");
    };
    if raw_stops.len() < AGENT_SLIDER_MIN_STOPS || raw_stops.len() > AGENT_SLIDER_MAX_STOPS {
        return error(format!("The Agent Slider holds {AGENT_SLIDER_MIN_STOPS} to {AGENT_SLIDER_MAX_STOPS} stops."));
    }
    let mut stops = Vec::with_capacity(raw_stops.len());
    let mut ids = BTreeSet::new();
    for raw in raw_stops {
        let stop = parse_stop(raw, true)?;
        if !ids.insert(stop.id.clone()) {
            return error("Two slider stops share an id.");
        }
        stops.push(stop);
    }
    match object.get("homeStopId").and_then(Value::as_str) {
        Some(home) if ids.contains(home) => Ok(AgentSliderSettings { stops, home_stop_id: home.to_owned() }),
        _ => error("The Agent Slider's home stop must be one of its stops."),
    }
}

/// The slider-related fields of a `settings:set` patch: `None` leaves the new-chat level
/// alone, `Some(None)` clears it (`null`), `Some(Some(level))` sets it. The slider itself
/// changes only through its own settings call.
pub fn parse_agent_slider_settings_patch(patch: &Object) -> Result<Option<Option<String>>, AgentSliderError> {
    if patch.get("agentSlider").is_some() {
        return error("The Agent Slider changes only through its own settings call.");
    }
    match patch.get("lastThinkingLevel") {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(None)),
        Some(level) => match level.as_str().filter(|level| is_generation_thinking_level(level)) {
            Some(level) => Ok(Some(Some(level.to_owned()))),
            None => error("Invalid thinking level."),
        },
    }
}

/// Re-home every stop on a renamed provider in the slider as stored, keeping every other
/// field and stop exactly as written. `None` when nothing matched (the value is unchanged).
pub fn remap_agent_slider_provider(stored: &Value, from_provider_id: &str, to_provider_id: &str) -> Option<Value> {
    let object = stored.as_object()?;
    let stops = object.get("stops")?.as_array()?;
    let mut changed = false;
    let remapped: Vec<Value> = stops
        .iter()
        .map(|stop| {
            let mut stop = stop.clone();
            if let Some(entry) = stop.as_object_mut()
                && entry.get("providerId").and_then(Value::as_str) == Some(from_provider_id)
            {
                changed = true;
                entry.insert("providerId", Value::from(to_provider_id));
            }
            stop
        })
        .collect();
    if !changed {
        return None;
    }
    let mut next = stored.clone();
    if let Some(entry) = next.as_object_mut() {
        entry.insert("stops", Value::Array(remapped));
    }
    Some(next)
}

/// A provider as a stop is checked against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderProvider {
    /// Provider id.
    pub id: String,
    /// Its models.
    pub models: Vec<String>,
    /// It needs a key.
    pub needs_key: bool,
    /// It has one.
    pub has_key: bool,
}

/// `AgentSliderInventory`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AgentSliderInventory {
    /// Configured providers.
    pub providers: Vec<AgentSliderProvider>,
    /// `HiddenModelsByProvider`.
    pub hidden_models_by_provider: Option<Value>,
}

/// Why a stop cannot run now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentSliderStopUnavailableReason {
    /// No model chosen.
    Unassigned,
    /// The provider was removed.
    ProviderMissing,
    /// The provider needs a key it lacks.
    NotSignedIn,
    /// The model is gone.
    ModelMissing,
    /// The model is hidden.
    Hidden,
}

/// A stop that can run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAgentSliderStop {
    /// Provider id.
    pub provider_id: String,
    /// Model.
    pub model: String,
    /// Pinned level.
    pub thinking_level: Option<String>,
}

/// Whether a stop can run now, or the first reason it cannot. Never substitutes a model.
pub fn resolve_agent_slider_stop(
    stop: &AgentSliderStop,
    inventory: &AgentSliderInventory,
) -> Result<ResolvedAgentSliderStop, AgentSliderStopUnavailableReason> {
    use AgentSliderStopUnavailableReason as Reason;
    let (Some(provider_id), Some(model)) =
        (stop.provider_id.as_deref().filter(|p| !p.is_empty()), stop.model.as_deref().filter(|m| !m.is_empty()))
    else {
        return Err(Reason::Unassigned);
    };
    let provider =
        inventory.providers.iter().find(|candidate| candidate.id == provider_id).ok_or(Reason::ProviderMissing)?;
    if provider.needs_key && !provider.has_key {
        return Err(Reason::NotSignedIn);
    }
    if !provider.models.iter().any(|candidate| candidate == model) {
        return Err(Reason::ModelMissing);
    }
    if is_model_hidden(inventory.hidden_models_by_provider.as_ref(), provider_id, model) {
        return Err(Reason::Hidden);
    }
    Ok(ResolvedAgentSliderStop {
        provider_id: provider_id.to_owned(),
        model: model.to_owned(),
        thinking_level: stop.thinking_level.clone(),
    })
}

/// `AgentSliderSelection`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderSelection {
    /// Provider id.
    pub provider_id: String,
    /// Model.
    pub model: String,
    /// Level (`None` and `null` are the same).
    pub thinking_level: Option<String>,
}

/// The first stop naming this provider, model and level (an absent level matches only an
/// absent level). `None` is Custom. Unassigned stops never match.
pub fn active_stop_index(slider: &AgentSliderSettings, selection: &AgentSliderSelection) -> Option<usize> {
    slider.stops.iter().position(|stop| {
        stop.provider_id.as_deref() == Some(selection.provider_id.as_str())
            && stop.model.as_deref() == Some(selection.model.as_str())
            && stop.thinking_level == selection.thinking_level
    })
}

const SLIDER_STOP_NUMBERS: [&str; 7] = ["1", "2", "3", "4", "5", "6", "7"];

/// `analyticsSliderStop`: the stop a chat sits on, 1-based, and how many stops there are. Never a
/// label, model or provider. `None` when the slider is absent or unreadable.
pub fn analytics_slider_stop(slider: &Value, selection: &AgentSliderSelection) -> Option<aiden_json::Object> {
    let normalized = normalize_agent_slider(slider)?;
    let index = active_stop_index(&normalized, selection);
    let mut props = aiden_json::Object::new();
    props.insert(
        "slider_stop",
        Value::from(match index {
            None => "custom",
            Some(index) => SLIDER_STOP_NUMBERS.get(index).copied().unwrap_or("custom"),
        }),
    );
    props.insert("slider_stop_count", Value::from(normalized.stops.len() as f64));
    Some(props)
}

static STOP_ID_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A fresh "stop_" + 8 hex id (UI identity only; not a security token).
pub fn random_stop_id() -> String {
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    // `RandomState` is seeded from the OS per process; the counter keeps ids distinct.
    hasher.write_u64(STOP_ID_COUNTER.fetch_add(1, Ordering::Relaxed));
    format!("stop_{:08x}", hasher.finish() as u32)
}

/// The model the first-run slider is built around.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentSliderSeedSelection {
    /// Provider id (empty when none).
    pub provider_id: String,
    /// Model (empty when none).
    pub model: String,
    /// Current level.
    pub thinking_level: Option<String>,
}

fn level_label(level: &str) -> String {
    BotRoutineThinkingLevel::parse(level).map_or_else(|| level.to_owned(), |level| level.label().to_owned())
}

/// The first-run slider. A model with 3 or more levels gets its own effort ladder with home on
/// the current level (else the middle); any other model sits in the middle, as home, between
/// two "Choose a model" stops. `make_id` is [`random_stop_id`] in the app.
pub fn seed_agent_slider(
    selection: &AgentSliderSeedSelection,
    levels: &[&str],
    mut make_id: impl FnMut() -> String,
) -> Result<AgentSliderSettings, AgentSliderError> {
    let mut used = BTreeSet::new();
    let mut next_id = || -> Result<String, AgentSliderError> {
        for _ in 0..16 {
            let id = make_id();
            if valid_stop_id(&id) && used.insert(id.clone()) {
                return Ok(id);
            }
        }
        error("Could not create a unique slider stop id.")
    };
    let assigned = (!selection.provider_id.is_empty() && !selection.model.is_empty())
        .then(|| (selection.provider_id.clone(), selection.model.clone()));
    let mut ladder: Vec<&str> = Vec::new();
    for level in levels.iter().copied().filter(|level| is_generation_thinking_level(level)) {
        if !ladder.contains(&level) {
            ladder.push(level);
        }
    }
    let current = selection.thinking_level.as_deref();
    if let Some((provider_id, model)) = assigned.clone().filter(|_| ladder.len() >= AGENT_SLIDER_MIN_STOPS) {
        let mut kept: Vec<&str> = ladder.iter().copied().take(AGENT_SLIDER_MAX_STOPS).collect();
        if let Some(current) = current
            && ladder.contains(&current)
            && !kept.contains(&current)
        {
            kept.truncate(AGENT_SLIDER_MAX_STOPS - 1);
            kept.push(current);
        }
        let mut stops = Vec::with_capacity(kept.len());
        for level in kept {
            stops.push(AgentSliderStop {
                id: next_id()?,
                label: level_label(level),
                provider_id: Some(provider_id.clone()),
                model: Some(model.clone()),
                thinking_level: Some(level.to_owned()),
            });
        }
        let home = stops
            .iter()
            .find(|stop| stop.thinking_level.as_deref() == current && current.is_some())
            .or_else(|| stops.get(middle_index(stops.len())))
            .map(|stop| stop.id.clone())
            .unwrap_or_default();
        return Ok(AgentSliderSettings { stops, home_stop_id: home });
    }
    let fast_id = next_id()?;
    let (provider_id, model) = assigned.clone().map_or((None, None), |(p, m)| (Some(p), Some(m)));
    let balanced = AgentSliderStop {
        id: next_id()?,
        label: "Balanced".into(),
        thinking_level: if assigned.is_some() {
            selection.thinking_level.clone().filter(|l| !l.is_empty())
        } else {
            None
        },
        provider_id,
        model,
    };
    let smart_id = next_id()?;
    let home_stop_id = balanced.id.clone();
    let plain = |id: String, label: &str| AgentSliderStop {
        id,
        label: label.into(),
        provider_id: None,
        model: None,
        thinking_level: None,
    };
    Ok(AgentSliderSettings { stops: vec![plain(fast_id, "Fast"), balanced, plain(smart_id, "Smart")], home_stop_id })
}
