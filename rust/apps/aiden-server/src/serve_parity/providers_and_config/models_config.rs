//! What Pi 1.10.0, the version main pins, accepts in `models.json` (`pi-coding-agent`
//! `core/model-config.ts`, `pi-ai` `providers/{compat,model}-schema.ts`, and the structural checks
//! of `core/provider-composer.ts`). A file Pi refuses stops every provider in it, so an import is
//! checked before anything is written.
//!
//! Every problem names the field, never its value: a models.json holds API keys.

use serde_json::{Map, Value};

/// The shape one field may have. Fields Pi does not know are allowed, as in Pi's schema.
enum Shape {
    /// Any string.
    Text,
    /// A string with at least one character.
    Name,
    /// `true` or `false`.
    Flag,
    /// Any number.
    Number,
    /// A number above zero.
    Positive,
    /// A whole number from 1 to the given limit.
    Whole(f64),
    /// Any object.
    AnyObject,
    /// A string from this list.
    OneOf(&'static [&'static str]),
    /// The value may also be null.
    OrNull(&'static Shape),
    /// Either shape.
    Either(&'static Shape, &'static Shape),
    /// An array of one shape.
    List(&'static Shape),
    /// An array of one shape with at most this many items.
    ShortList(usize, &'static Shape),
    /// An object whose values all have one shape.
    Record(&'static Shape),
    /// An object with these known fields.
    Fields(&'static [Field]),
}

/// One known field of an object.
struct Field {
    name: &'static str,
    required: bool,
    shape: Shape,
}

const fn optional(name: &'static str, shape: Shape) -> Field {
    Field { name, required: false, shape }
}

const fn required(name: &'static str, shape: Shape) -> Field {
    Field { name, required: true, shape }
}

const TEXT_LIST: Shape = Shape::List(&Shape::Text);
const NUMBER_OR_TEXT: Shape = Shape::Either(&Shape::Number, &Shape::Text);
const NUMBER_OR_PERCENTILES: Shape = Shape::Either(
    &Shape::Number,
    &Shape::Fields(&[
        optional("p50", Shape::Number),
        optional("p75", Shape::Number),
        optional("p90", Shape::Number),
        optional("p99", Shape::Number),
    ]),
);

const COST_TIERS: Shape = Shape::List(&Shape::Fields(&[
    required("inputTokensAbove", Shape::Number),
    required("input", Shape::Number),
    required("output", Shape::Number),
    required("cacheRead", Shape::Number),
    required("cacheWrite", Shape::Number),
]));

const COST: Shape = Shape::Fields(&[
    required("input", Shape::Number),
    required("output", Shape::Number),
    required("cacheRead", Shape::Number),
    required("cacheWrite", Shape::Number),
    optional("imageOutput", Shape::Number),
    optional("tiers", COST_TIERS),
]);

const PARTIAL_COST: Shape = Shape::Fields(&[
    optional("input", Shape::Number),
    optional("output", Shape::Number),
    optional("cacheRead", Shape::Number),
    optional("cacheWrite", Shape::Number),
    optional("imageOutput", Shape::Number),
    optional("tiers", COST_TIERS),
]);

const PROMPT_CACHE: Shape = Shape::Fields(&[optional("short", Shape::Positive), optional("long", Shape::Positive)]);

const INPUT: Shape = Shape::List(&Shape::OneOf(&["text", "image"]));

const INPUT_LIMITS: Shape = Shape::Fields(&[
    optional("maxRequestBytes", Shape::Whole(f64::INFINITY)),
    optional(
        "images",
        Shape::Fields(&[
            optional(
                "resize",
                Shape::Fields(&[
                    optional("maxWidth", Shape::Whole(f64::INFINITY)),
                    optional("maxHeight", Shape::Whole(f64::INFINITY)),
                    optional("maxBytes", Shape::Whole(f64::INFINITY)),
                    optional("jpegQuality", Shape::Whole(100.0)),
                ]),
            ),
            optional("maxPerMessage", Shape::Whole(f64::INFINITY)),
            optional("maxPerRequest", Shape::Whole(f64::INFINITY)),
        ]),
    ),
]);

const THINKING_LEVELS: Shape = Shape::Fields(&[
    optional("off", Shape::OrNull(&Shape::Text)),
    optional("minimal", Shape::OrNull(&Shape::Text)),
    optional("low", Shape::OrNull(&Shape::Text)),
    optional("medium", Shape::OrNull(&Shape::Text)),
    optional("high", Shape::OrNull(&Shape::Text)),
    optional("xhigh", Shape::OrNull(&Shape::Text)),
    optional("max", Shape::OrNull(&Shape::Text)),
]);

const SAMPLING_BY_LEVEL: Shape = Shape::Fields(&[
    optional("off", Shape::AnyObject),
    optional("minimal", Shape::AnyObject),
    optional("low", Shape::AnyObject),
    optional("medium", Shape::AnyObject),
    optional("high", Shape::AnyObject),
    optional("xhigh", Shape::AnyObject),
    optional("max", Shape::AnyObject),
]);

/// Values added to `chat_template_kwargs`: a scalar, or `{ "$var": … }`.
const TEMPLATE_ARGS: Shape = Shape::Record(&Shape::OrNull(&Shape::Either(
    &NUMBER_OR_TEXT,
    &Shape::Either(
        &Shape::Flag,
        &Shape::Fields(&[
            required("$var", Shape::OneOf(&["thinking.enabled", "thinking.effort", "thinking.budget"])),
            optional("omitWhenOff", Shape::Flag),
        ]),
    ),
)));

const OPENROUTER_ROUTING: Shape = Shape::Fields(&[
    optional("allow_fallbacks", Shape::Flag),
    optional("require_parameters", Shape::Flag),
    optional("data_collection", Shape::OneOf(&["deny", "allow"])),
    optional("zdr", Shape::Flag),
    optional("enforce_distillable_text", Shape::Flag),
    optional("order", TEXT_LIST),
    optional("only", TEXT_LIST),
    optional("ignore", TEXT_LIST),
    optional("quantizations", TEXT_LIST),
    optional(
        "sort",
        Shape::Either(
            &Shape::Text,
            &Shape::Fields(&[optional("by", Shape::Text), optional("partition", Shape::OrNull(&Shape::Text))]),
        ),
    ),
    optional(
        "max_price",
        Shape::Fields(&[
            optional("prompt", NUMBER_OR_TEXT),
            optional("completion", NUMBER_OR_TEXT),
            optional("image", NUMBER_OR_TEXT),
            optional("audio", NUMBER_OR_TEXT),
            optional("request", NUMBER_OR_TEXT),
        ]),
    ),
    optional("preferred_min_throughput", NUMBER_OR_PERCENTILES),
    optional("preferred_max_latency", NUMBER_OR_PERCENTILES),
]);

const THINKING_FORMATS: Shape = Shape::OneOf(&[
    "openai",
    "openrouter",
    "deepseek",
    "ant-ling",
    "together",
    "baseten",
    "zai",
    "qwen",
    "chat-template",
    "qwen-chat-template",
    "string-thinking",
]);

/// Compatibility switches of every API in one set, as `ProviderCompatSchema` has them. A switch Pi
/// does not know passes; a value it does not know stops the whole file.
const COMPAT: Shape = Shape::Fields(&[
    optional("supportsStore", Shape::Flag),
    optional("supportsDeveloperRole", Shape::Flag),
    optional("supportsReasoningEffort", Shape::Flag),
    optional("supportsUsageInStreaming", Shape::Flag),
    optional("supportsFinishReason", Shape::Flag),
    optional("maxTokensField", Shape::OneOf(&["max_completion_tokens", "max_tokens"])),
    optional("requiresToolResultName", Shape::Flag),
    optional("requiresAssistantAfterToolResult", Shape::Flag),
    optional("requiresNonNullAssistantContent", Shape::Flag),
    optional("requiresToolsWithToolHistory", Shape::Flag),
    optional("requiresThinkingAsText", Shape::Flag),
    optional("requiresReasoningContentOnAssistantMessages", Shape::Flag),
    optional("thinkingFormat", THINKING_FORMATS),
    optional("chatTemplateKwargs", TEMPLATE_ARGS),
    optional("chatTemplateArgs", TEMPLATE_ARGS),
    optional("openRouterRouting", OPENROUTER_ROUTING),
    optional("vercelGatewayRouting", Shape::Fields(&[optional("only", TEXT_LIST), optional("order", TEXT_LIST)])),
    optional("zaiToolStream", Shape::Flag),
    optional(
        "thinkingTokenBudgetField",
        Shape::OneOf(&["thinking_token_budget", "thinking_budget", "thinking_budget_tokens"]),
    ),
    optional("supportsThinkingTokenBudget", Shape::Flag),
    optional("supportsOpenAIGrammarTools", Shape::Flag),
    optional("supportsMidConvoSystemMessages", Shape::Flag),
    optional("supportsMidConvoToolAdditions", Shape::Flag),
    optional("supportsStrictMode", Shape::Flag),
    optional("cacheControlFormat", Shape::OneOf(&["anthropic"])),
    optional("sendSessionAffinityHeaders", Shape::Flag),
    optional("sessionAffinityFormat", Shape::OneOf(&["openai", "openai-nosession", "openrouter"])),
    optional("promptCacheKeyMode", Shape::OneOf(&["auto", "enabled", "disabled"])),
    optional("supportsLongCacheRetention", Shape::Flag),
    optional("vllmPriority", Shape::Number),
    optional("supportsAdditionalTools", Shape::Flag),
    optional("supportsToolSearch", Shape::Flag),
    optional("supportsExplicitPromptCacheMode", Shape::Flag),
    optional("supportsMidConvoEffort", Shape::Flag),
    optional("supportsMaxOutputTokens", Shape::Flag),
    optional("supportsEagerToolInputStreaming", Shape::Flag),
    optional("supportsCacheControlOnTools", Shape::Flag),
    optional("supportsTemperature", Shape::Flag),
    optional("forceAdaptiveThinking", Shape::Flag),
    optional("allowEmptySignature", Shape::Flag),
    optional("supportsStrictTools", Shape::Flag),
    optional("supportsMidConvoToolChanges", Shape::Flag),
    optional("supportsMessageThreads", Shape::Flag),
    optional("supportsReasoningReplay", Shape::Flag),
    optional(
        "allowedFallbackModels",
        Shape::ShortList(
            3,
            &Shape::Fields(&[
                required("provider", Shape::Name),
                required("model", Shape::Name),
                required("cost", COST),
            ]),
        ),
    ),
    optional("imageInput", Shape::OneOf(&["assets", "images", "state-image-urls"])),
    optional("sendImageOptInHeader", Shape::Flag),
]);

const MODEL: Shape = Shape::Fields(&[
    required("id", Shape::Name),
    optional("name", Shape::Name),
    optional("api", Shape::Name),
    optional("baseUrl", Shape::Name),
    optional("reasoning", Shape::Flag),
    optional("thinkingLevelMap", THINKING_LEVELS),
    optional("input", INPUT),
    optional("inputLimits", INPUT_LIMITS),
    optional("cost", COST),
    optional("promptCache", PROMPT_CACHE),
    optional("contextWindow", Shape::Positive),
    optional("maxTokens", Shape::Positive),
    optional("samplingParams", Shape::AnyObject),
    optional("samplingParamsByThinkingLevel", SAMPLING_BY_LEVEL),
    optional("headers", Shape::Record(&Shape::Text)),
    optional("compat", COMPAT),
]);

const MODEL_OVERRIDE: Shape = Shape::Fields(&[
    optional("name", Shape::Name),
    optional("reasoning", Shape::Flag),
    optional("thinkingLevelMap", THINKING_LEVELS),
    optional("input", INPUT),
    optional("inputLimits", INPUT_LIMITS),
    optional("cost", PARTIAL_COST),
    optional("promptCache", PROMPT_CACHE),
    optional("contextWindow", Shape::Positive),
    optional("maxTokens", Shape::Positive),
    optional("samplingParams", Shape::AnyObject),
    optional("samplingParamsByThinkingLevel", SAMPLING_BY_LEVEL),
    optional("headers", Shape::Record(&Shape::Text)),
    optional("compat", COMPAT),
]);

const PROVIDER: Shape = Shape::Fields(&[
    optional("name", Shape::Name),
    optional("baseUrl", Shape::Name),
    optional("apiKey", Shape::Name),
    optional("api", Shape::Name),
    optional("oauth", Shape::OneOf(&["radius"])),
    optional("headers", Shape::Record(&Shape::Text)),
    optional("compat", COMPAT),
    optional("authHeader", Shape::Flag),
    optional("models", Shape::List(&MODEL)),
    optional("modelOverrides", Shape::Record(&MODEL_OVERRIDE)),
]);

static MODELS_CONFIG: Shape =
    Shape::Fields(&[optional("$schema", Shape::Text), required("providers", Shape::Record(&PROVIDER))]);

/// Adds one line per problem of `value`, naming the field at `path`.
fn problems(shape: &Shape, value: &Value, path: &str, found: &mut Vec<String>) {
    let mut expect = |ok: bool, what: &str| {
        if !ok {
            found.push(format!("{path}: must be {what}"));
        }
    };
    match shape {
        Shape::Text => expect(value.is_string(), "string"),
        Shape::Name => expect(value.as_str().is_some_and(|text| !text.is_empty()), "a non-empty string"),
        Shape::Flag => expect(value.is_boolean(), "boolean"),
        Shape::Number => expect(value.is_number(), "number"),
        Shape::Positive => expect(value.as_f64().is_some_and(|number| number > 0.0), "a number above 0"),
        Shape::Whole(limit) => {
            let whole = value.as_f64().is_some_and(|n| n.fract() == 0.0 && n >= 1.0 && n <= *limit);
            expect(whole, "a whole number in range");
        }
        Shape::AnyObject => expect(value.is_object(), "object"),
        Shape::OneOf(choices) => {
            let known = value.as_str().is_some_and(|text| choices.contains(&text));
            expect(known, &format!("one of {}", choices.join(", ")));
        }
        Shape::OrNull(inner) => {
            if !value.is_null() {
                problems(inner, value, path, found);
            }
        }
        Shape::Either(left, right) => {
            let mut left_problems = Vec::new();
            problems(left, value, path, &mut left_problems);
            if !left_problems.is_empty() {
                let mut right_problems = Vec::new();
                problems(right, value, path, &mut right_problems);
                if !right_problems.is_empty() {
                    found.push(format!("{path}: has the wrong type"));
                }
            }
        }
        Shape::List(inner) => match value.as_array() {
            Some(items) => {
                for (index, item) in items.iter().enumerate() {
                    problems(inner, item, &format!("{path}.{index}"), found);
                }
            }
            None => expect(false, "array"),
        },
        Shape::ShortList(most, inner) => {
            expect(value.as_array().is_none_or(|items| items.len() <= *most), &format!("at most {most} items"));
            problems(&Shape::List(inner), value, path, found);
        }
        Shape::Record(inner) => match value.as_object() {
            Some(map) => {
                for (key, item) in map {
                    problems(inner, item, &join(path, key), found);
                }
            }
            None => expect(false, "object"),
        },
        Shape::Fields(fields) => match value.as_object() {
            Some(map) => {
                for field in *fields {
                    match map.get(field.name) {
                        Some(item) => problems(&field.shape, item, &join(path, field.name), found),
                        None if field.required => found.push(format!("{}: is required", join(path, field.name))),
                        None => {}
                    }
                }
            }
            None => expect(false, "object"),
        },
    }
}

fn join(path: &str, key: &str) -> String {
    if path == "root" { key.to_owned() } else { format!("{path}.{key}") }
}

fn text<'a>(map: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    map.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

fn filled(map: &Map<String, Value>, key: &str) -> bool {
    map.get(key).is_some_and(|value| match value {
        Value::Array(items) => !items.is_empty(),
        Value::Object(items) => key != "modelOverrides" || !items.is_empty(),
        other => !other.is_null(),
    })
}

/// `applyModelsJson` + `modelFromJson`: what Pi needs before it can offer a provider's models.
fn composition_problem(id: &str, provider: &Map<String, Value>) -> Option<String> {
    if provider.contains_key("oauth") && text(provider, "baseUrl").is_none() {
        return Some(format!("Provider {id}: \"baseUrl\" is required when \"oauth\" is set."));
    }
    let says_something = ["models", "baseUrl", "headers", "compat", "modelOverrides", "apiKey", "oauth", "authHeader"]
        .iter()
        .any(|key| filled(provider, key));
    if !says_something {
        return Some(format!(
            "Provider {id}: must specify \"baseUrl\", \"headers\", \"compat\", \"modelOverrides\", or \"models\"."
        ));
    }
    // A provider Pi ships lends its own models' api and address to an entry that names neither.
    let built_in = aiden_pi_ai::catalog::provider(id).is_some();
    if built_in {
        return None;
    }
    // The models taken so far, as (id, api, address): a later one without its own api or address
    // borrows them (`findModelDefaults`).
    let mut taken: Vec<(&str, &str, &str)> = Vec::new();
    for model in provider.get("models").and_then(Value::as_array)?.iter().filter_map(Value::as_object) {
        let model_id = text(model, "id").unwrap_or_default();
        let api = text(model, "api").or_else(|| text(provider, "api"));
        let same = taken.iter().position(|earlier| earlier.0 == model_id);
        let lender = same
            .or_else(|| taken.iter().position(|earlier| Some(earlier.1) == api))
            .or_else(|| taken.iter().position(|earlier| earlier.1 == "openai-completions"))
            .map(|index| taken[index])
            .or_else(|| taken.first().copied());
        let Some(api) = api.or(lender.map(|lender| lender.1)) else {
            return Some(format!(
                "Provider {id}, model {model_id}: no \"api\" specified. Set at provider or model level."
            ));
        };
        let base_url = text(model, "baseUrl").or_else(|| text(provider, "baseUrl")).or(lender.map(|lender| lender.2));
        let Some(base_url) = base_url else {
            return Some(format!("Provider {id}: \"baseUrl\" is required when defining custom models."));
        };
        match same {
            Some(index) => taken[index] = (model_id, api, base_url),
            None => taken.push((model_id, api, base_url)),
        }
    }
    None
}

/// Refuses a models.json that Pi would refuse to load.
///
/// # Errors
/// Lists every field with a wrong type, or every provider Pi could not build.
pub(super) fn check_models_config(document: &Value) -> Result<(), String> {
    let mut found = Vec::new();
    problems(&MODELS_CONFIG, document, "root", &mut found);
    if !found.is_empty() {
        let lines: Vec<String> = found.iter().map(|problem| format!("  - {problem}")).collect();
        return Err(format!("Invalid models.json schema:\n{}", lines.join("\n")));
    }
    let composed: Vec<String> = document
        .get("providers")
        .and_then(Value::as_object)
        .into_iter()
        .flatten()
        .filter_map(|(id, provider)| {
            composition_problem(id, provider.as_object()?).map(|problem| format!("Provider \"{id}\": {problem}"))
        })
        .collect();
    if composed.is_empty() { Ok(()) } else { Err(composed.join("\n\n")) }
}
