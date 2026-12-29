//! Port of `renderer/shared/custom-model-options.ts`: explicit user overrides for a custom
//! connection's model, kept separate from rediscovered provider metadata.

use std::collections::BTreeMap;

use aiden_json::{Object, Value};
use aiden_shared::generation_thinking::{GENERATION_THINKING_LEVELS, is_generation_thinking_level};

use crate::PrefsError;
use crate::types::{Provider, ProviderModelMetadata};

/// `SamplingParamsByThinkingLevel`.
pub type SamplingParamsByThinkingLevel = Object;

/// `CustomModelOptions`: explicit user overrides, separate from rediscovered provider metadata.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct CustomModelOptions {
    /// `effortControl`.
    pub effort_control: Option<String>,
    /// `effortLevels`, in catalog order.
    pub effort_levels: Option<Vec<&'static str>>,
    /// `samplingParamsByThinkingLevel`.
    pub sampling_params_by_thinking_level: Option<SamplingParamsByThinkingLevel>,
    /// `vision`.
    pub vision: Option<bool>,
    /// `reasoning`.
    pub reasoning: Option<bool>,
    /// `toolCall`.
    pub tool_call: Option<bool>,
    /// `openWeights`.
    pub open_weights: Option<bool>,
    /// `video`.
    pub video: Option<bool>,
    /// `contextLength`.
    pub context_length: Option<f64>,
    /// `outputLimit`.
    pub output_limit: Option<f64>,
    /// `maxImages`.
    pub max_images: Option<f64>,
}

impl CustomModelOptions {
    /// The plain object `parseCustomModelOptions` returns, in its key order (what callers store as
    /// `modelMetadata[id].overrides`).
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        if let Some(control) = &self.effort_control {
            object.insert("effortControl", Value::from(control.as_str()));
        }
        if let Some(levels) = &self.effort_levels {
            object.insert("effortLevels", Value::Array(levels.iter().map(|l| Value::from(*l)).collect()));
        }
        if let Some(sampling) = &self.sampling_params_by_thinking_level {
            object.insert("samplingParamsByThinkingLevel", Value::Object(sampling.clone()));
        }
        for (key, flag) in [
            ("vision", self.vision),
            ("reasoning", self.reasoning),
            ("toolCall", self.tool_call),
            ("openWeights", self.open_weights),
            ("video", self.video),
        ] {
            if let Some(flag) = flag {
                object.insert(key, Value::Bool(flag));
            }
        }
        for (key, number) in
            [("contextLength", self.context_length), ("outputLimit", self.output_limit), ("maxImages", self.max_images)]
        {
            if let Some(number) = number {
                object.insert(key, Value::Number(number));
            }
        }
        Value::Object(object)
    }
}

fn safe_integer(value: f64) -> bool {
    value.is_finite() && value.trunc() == value && value.abs() <= 9_007_199_254_740_991.0
}

/// `parseSamplingParamsByThinkingLevel`: sampling only; metadata must not overwrite messages,
/// tools, model or auth.
pub fn parse_sampling_params_by_thinking_level(value: &Value) -> Result<SamplingParamsByThinkingLevel, PrefsError> {
    let invalid_all = || PrefsError::new("Invalid per-thinking-level sampling parameters.");
    let Some(entries) = value.as_object() else { return Err(invalid_all()) };
    const LEVELS: [&str; 7] = ["off", "minimal", "low", "medium", "high", "xhigh", "max"];
    const FIELDS: [&str; 8] = [
        "temperature",
        "top_p",
        "top_k",
        "min_p",
        "frequency_penalty",
        "presence_penalty",
        "repetition_penalty",
        "seed",
    ];
    let mut result = Object::new();
    for (level, parameters) in entries {
        if !LEVELS.contains(&level.as_str()) {
            return Err(PrefsError::new("Invalid sampling thinking level."));
        }
        let Some(parameters) = parameters.as_object() else {
            return Err(PrefsError::new("Invalid sampling thinking level."));
        };
        let mut parsed = Object::new();
        for (key, number) in parameters {
            let valid = FIELDS.contains(&key.as_str())
                && number.as_f64().is_some_and(|n| n.is_finite() && n.abs() <= 1_000_000.0);
            if !valid {
                return Err(PrefsError::new("Invalid sampling parameter."));
            }
            parsed.insert(key.clone(), number.clone());
        }
        result.insert(level.clone(), Value::Object(parsed));
    }
    Ok(result)
}

/// `parseCustomModelOptions`. `None` stands for JavaScript's `undefined`.
pub fn parse_custom_model_options(value: Option<&Value>) -> Result<Option<CustomModelOptions>, PrefsError> {
    let Some(value) = value else { return Ok(None) };
    let Some(raw) = value.as_object() else {
        return Err(PrefsError::new("Invalid custom model options."));
    };
    let mut result = CustomModelOptions::default();
    if let Some(control) = raw.get("effortControl") {
        if !matches!(control.as_str(), Some("openai") | Some("glm")) {
            return Err(PrefsError::new("Invalid effort control format."));
        }
        result.effort_control = control.as_str().map(str::to_owned);
    }
    if let Some(levels) = raw.get("effortLevels") {
        let invalid = || PrefsError::new("Invalid supported effort levels.");
        let Some(levels) = levels.as_array().filter(|a| a.len() <= 6) else { return Err(invalid()) };
        let mut seen = Vec::with_capacity(levels.len());
        for level in levels {
            let Some(level) = level.as_str().filter(|l| is_generation_thinking_level(l)) else {
                return Err(invalid());
            };
            if seen.contains(&level) {
                return Err(invalid());
            }
            seen.push(level);
        }
        result.effort_levels = Some(GENERATION_THINKING_LEVELS.into_iter().filter(|l| seen.contains(l)).collect());
    }
    if let Some(sampling) = raw.get("samplingParamsByThinkingLevel") {
        result.sampling_params_by_thinking_level = Some(parse_sampling_params_by_thinking_level(sampling)?);
    }
    for key in ["vision", "reasoning", "toolCall", "openWeights", "video"] {
        let Some(raw_value) = raw.get(key) else { continue };
        let Some(boolean) = raw_value.as_bool() else {
            return Err(PrefsError::new(format!("Invalid {key} option.")));
        };
        match key {
            "vision" => result.vision = Some(boolean),
            "reasoning" => result.reasoning = Some(boolean),
            "toolCall" => result.tool_call = Some(boolean),
            "openWeights" => result.open_weights = Some(boolean),
            _ => result.video = Some(boolean),
        }
    }
    for key in ["contextLength", "outputLimit", "maxImages"] {
        let Some(raw_value) = raw.get(key) else { continue };
        let minimum = if key == "maxImages" { 0.0 } else { 1.0 };
        let valid = raw_value.as_f64().is_some_and(|n| safe_integer(n) && n >= minimum);
        if !valid {
            let kind = if key == "maxImages" { "non-negative" } else { "positive" };
            return Err(PrefsError::new(format!("Enter a whole {kind} number for {key}.")));
        }
        let number = raw_value.as_f64().unwrap_or_default();
        match key {
            "contextLength" => result.context_length = Some(number),
            "outputLimit" => result.output_limit = Some(number),
            _ => result.max_images = Some(number),
        }
    }
    if let (Some(context), Some(output)) = (result.context_length, result.output_limit)
        && output > context
    {
        return Err(PrefsError::new("Maximum output tokens cannot exceed the context length."));
    }
    Ok(Some(result))
}

/// `customModelThinkingLevels`: explicit server presets, independent of similarly named catalog
/// models.
pub fn custom_model_thinking_levels(options: Option<&CustomModelOptions>) -> Option<Vec<&'static str>> {
    let options = options?;
    if options.reasoning != Some(true) {
        return None;
    }
    // `!options.effortControl`: an empty string is falsy too.
    let control = options.effort_control.as_deref().filter(|c| !c.is_empty())?;
    if let Some(levels) = &options.effort_levels {
        let selected: Vec<&'static str> =
            GENERATION_THINKING_LEVELS.into_iter().filter(|l| levels.contains(l)).collect();
        return (!selected.is_empty()).then_some(selected);
    }
    match control {
        "glm" => Some(vec!["off", "low", "high", "max"]),
        "openai" => Some(vec!["off", "low", "medium", "high"]),
        _ => None,
    }
}

/// `mergeDiscoveredModelMetadata`: a discovery refresh keeps the user's overrides and manual
/// entries for ids it rediscovered.
pub fn merge_discovered_model_metadata(
    discovered: BTreeMap<String, ProviderModelMetadata>,
    previous: &BTreeMap<String, ProviderModelMetadata>,
) -> BTreeMap<String, ProviderModelMetadata> {
    discovered
        .into_iter()
        .map(|(id, mut metadata)| {
            if let Some(previous) = previous.get(&id) {
                if previous.overrides.is_some() {
                    metadata.overrides = previous.overrides.clone();
                }
                if previous.manually_added == Some(true) {
                    metadata.manually_added = Some(true);
                }
            }
            (id, metadata)
        })
        .collect()
}

/// One message's attachments, as the image gate sees them (`{ role, attachments? }`).
#[derive(Debug, Clone, PartialEq)]
pub struct ImageLimitMessage {
    /// `role`.
    pub role: String,
    /// `attachments[].kind`, in order.
    pub attachment_kinds: Vec<String>,
}

/// `modelMetadata[model].overrides.maxImages`; `None` when it is not set or the options are invalid.
pub fn stored_max_images(provider: &Provider, model_id: &str) -> Option<f64> {
    let overrides = provider.metadata(model_id)?.overrides.as_ref()?;
    parse_custom_model_options(Some(overrides)).ok()??.max_images
}

/// `modelMetadata[model].overrides.toolCall === false`: the person turned Tool calling off for the model.
pub fn stored_tool_calling_off(provider: &Provider, model_id: &str) -> bool {
    provider
        .metadata(model_id)
        .and_then(|metadata| metadata.overrides.as_ref())
        .and_then(|overrides| overrides.get("toolCall"))
        .and_then(Value::as_bool)
        == Some(false)
}

/// `assertCustomModelImageLimit`: enforced in the shared generation path, including
/// native-client requests. `fallback_max_images` applies when the options set no limit.
pub fn assert_custom_model_image_limit(
    options: Option<&CustomModelOptions>,
    messages: &[ImageLimitMessage],
    fallback_max_images: Option<f64>,
) -> Result<(), PrefsError> {
    let Some(max_images) = options.and_then(|o| o.max_images).or(fallback_max_images) else { return Ok(()) };
    let exceeded = messages.iter().any(|message| {
        message.role == "user"
            && message.attachment_kinds.iter().filter(|kind| *kind == "image").count() as f64 > max_images
    });
    if exceeded {
        return Err(PrefsError::new(format!(
            "This model supports at most {} images per message. Remove images or choose another model.",
            aiden_json::js_number_to_string(max_images)
        )));
    }
    Ok(())
}

/// `applyCustomModelToolPolicy`: filter the final composed snapshot, including tools contributed
/// by extensions.
pub fn apply_custom_model_tool_policy(snapshot: &Object, options: Option<&CustomModelOptions>) -> Object {
    if options.and_then(|o| o.tool_call) != Some(false) {
        return snapshot.clone();
    }
    let mut snapshot = snapshot.clone();
    snapshot.insert("tools", Value::Array(Vec::new()));
    snapshot
}

/// `prepareCustomModelToolContext`: deferred discovery must respect the same policy as the
/// initial tool snapshot.
pub fn prepare_custom_model_tool_context<T>(
    context: T,
    prepare: Option<&mut dyn FnMut(T) -> T>,
    options: Option<&CustomModelOptions>,
) -> T {
    match prepare {
        Some(prepare) if options.and_then(|o| o.tool_call) != Some(false) => prepare(context),
        _ => context,
    }
}
