//! `renderer/shared/model-visibility.ts`: which models each provider hides in pickers.
//!
//! The document (`hiddenModelsByProvider` in settings) maps a provider id to a rule
//! `{ defaultVisibility: "shown" | "hidden", exceptions: string[], policyHidden?: true }`, or to
//! a legacy string array. Documents stay [`aiden_json::Object`]s so key order and unknown shapes
//! round-trip as the TS code writes them. Identities are compared as UTF-8; an id holding an
//! unpaired surrogate (never produced by a catalog) compares by its U+FFFD replacement.

use std::collections::HashMap;

use aiden_json::{JsString, Object, Value};
use thiserror::Error;

use crate::js::{length, locale_compare, trim, truthy};

/// `MAX_HIDDEN_MODEL_PROVIDERS`.
pub const MAX_HIDDEN_MODEL_PROVIDERS: usize = 128;
/// `MAX_HIDDEN_MODELS_PER_PROVIDER`: room for the largest built-in catalogs.
pub const MAX_HIDDEN_MODELS_PER_PROVIDER: usize = 2_048;
/// `MAX_HIDDEN_MODELS_TOTAL`.
pub const MAX_HIDDEN_MODELS_TOTAL: usize = 16_384;
/// `MAX_MODEL_IDENTITY_LENGTH`, in UTF-16 units.
pub const MAX_MODEL_IDENTITY_LENGTH: usize = 256;

/// The errors the TS functions throw.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Error)]
pub enum ModelVisibilityError {
    /// `"Invalid provider or model identity."`
    #[error("Invalid provider or model identity.")]
    InvalidProviderOrModel,
    /// `"Invalid provider identity."`
    #[error("Invalid provider identity.")]
    InvalidProvider,
    /// `"Too many hidden models."`
    #[error("Too many hidden models.")]
    TooManyHidden,
}

/// `ProviderModelVisibilityRule["defaultVisibility"]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DefaultVisibility {
    /// `"shown"`: exceptions are hidden.
    Shown,
    /// `"hidden"`: exceptions are shown.
    Hidden,
}

impl DefaultVisibility {
    fn as_str(self) -> &'static str {
        match self {
            Self::Shown => "shown",
            Self::Hidden => "hidden",
        }
    }
}

/// `ProviderModelVisibilityRule`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VisibilityRule {
    /// Whether models not in `exceptions` show.
    pub default_visibility: DefaultVisibility,
    /// Hidden ids when the default is shown; shown ids when it is hidden.
    pub exceptions: Vec<String>,
    /// System policy gate (Google transcription-only mode).
    pub policy_hidden: bool,
}

impl VisibilityRule {
    fn shown() -> Self {
        Self { default_visibility: DefaultVisibility::Shown, exceptions: Vec::new(), policy_hidden: false }
    }

    fn is_empty(&self) -> bool {
        self.default_visibility == DefaultVisibility::Shown && self.exceptions.is_empty() && !self.policy_hidden
    }

    /// The rule as its JSON document.
    pub fn to_value(&self) -> Value {
        let mut object = Object::new();
        object.insert("defaultVisibility", Value::from(self.default_visibility.as_str()));
        object.insert("exceptions", Value::Array(self.exceptions.iter().map(|id| Value::from(id.as_str())).collect()));
        if self.policy_hidden {
            object.insert("policyHidden", Value::Bool(true));
        }
        Value::Object(object)
    }

    /// Read a rule written by [`normalize_hidden_models_by_provider`].
    fn from_normalized(value: &Value) -> Self {
        let default_visibility = match value.get("defaultVisibility").and_then(Value::as_str) {
            Some("hidden") => DefaultVisibility::Hidden,
            _ => DefaultVisibility::Shown,
        };
        let exceptions = value
            .get("exceptions")
            .and_then(Value::as_array)
            .map(|ids| ids.iter().filter_map(Value::as_str).map(str::to_owned).collect())
            .unwrap_or_default();
        Self { default_visibility, exceptions, policy_hidden: value.get("policyHidden") == Some(&Value::Bool(true)) }
    }
}

fn valid_identity_str(value: &str) -> bool {
    let units = value.encode_utf16().count();
    units > 0 && units <= MAX_MODEL_IDENTITY_LENGTH && trim(value) == value
}

fn valid_identity(value: &Value) -> Option<&str> {
    let s: &JsString = value.as_js_string()?;
    let units = length(s);
    (units > 0 && units <= MAX_MODEL_IDENTITY_LENGTH && trim(s.as_str()) == s.as_str()).then_some(s.as_str())
}

/// `[...new Set(ids)]`: first occurrence wins.
fn dedupe<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if !out.iter().any(|seen| seen == id) {
            out.push(id.to_owned());
        }
    }
    out
}

fn normalized_exceptions(value: Option<&Value>, remaining: usize) -> Vec<String> {
    let Some(items) = value.and_then(Value::as_array) else { return Vec::new() };
    let mut ids = dedupe(items.iter().filter_map(valid_identity));
    ids.sort_by(|a, b| locale_compare(a, b));
    ids.truncate(MAX_HIDDEN_MODELS_PER_PROVIDER.min(remaining));
    ids
}

/// `normalizeHiddenModelsByProvider`: the canonical document, legacy string arrays migrated;
/// `None` when nothing is hidden.
pub fn normalize_hidden_models_by_provider(value: Option<&Value>) -> Option<Object> {
    let entries = value?.as_object()?;
    let mut result = Object::new();
    let mut total = 0usize;
    for (provider_id, raw_rule) in entries {
        if result.len() >= MAX_HIDDEN_MODEL_PROVIDERS {
            break;
        }
        if !valid_identity_str(provider_id) {
            continue;
        }
        let (default_visibility, policy_hidden, raw_exceptions) = match raw_rule {
            Value::Array(items) => {
                let legacy: Vec<&Value> = items.iter().filter(|v| valid_identity(v).is_some()).collect();
                let wildcard = legacy.iter().any(|v| v.as_str() == Some("*"));
                let google = provider_id == "google";
                let default_visibility =
                    if wildcard && !google { DefaultVisibility::Hidden } else { DefaultVisibility::Shown };
                let exceptions = if wildcard && !google {
                    Vec::new()
                } else {
                    legacy.into_iter().filter(|v| v.as_str() != Some("*")).cloned().collect()
                };
                (default_visibility, wildcard && google, Some(Value::Array(exceptions)))
            }
            Value::Object(candidate) => {
                let default_visibility = match candidate.get("defaultVisibility").and_then(Value::as_str) {
                    Some("shown") => DefaultVisibility::Shown,
                    Some("hidden") => DefaultVisibility::Hidden,
                    _ => continue,
                };
                let policy_hidden = candidate.get("policyHidden") == Some(&Value::Bool(true));
                (default_visibility, policy_hidden, candidate.get("exceptions").cloned())
            }
            _ => continue,
        };
        let exceptions = normalized_exceptions(raw_exceptions.as_ref(), MAX_HIDDEN_MODELS_TOTAL - total);
        let rule = VisibilityRule { default_visibility, exceptions, policy_hidden };
        if rule.is_empty() {
            continue;
        }
        total += rule.exceptions.len();
        result.insert(provider_id.clone(), rule.to_value());
        if total >= MAX_HIDDEN_MODELS_TOTAL {
            break;
        }
    }
    (!result.is_empty()).then_some(result)
}

fn normalize_object(object: Object) -> Option<Object> {
    normalize_hidden_models_by_provider(Some(&Value::Object(object)))
}

fn normalized_rule(current: Option<&Object>, provider_id: &str) -> VisibilityRule {
    current
        .and_then(|rules| rules.get(provider_id))
        .map(VisibilityRule::from_normalized)
        .unwrap_or_else(VisibilityRule::shown)
}

fn write_rule(current: Option<Object>, provider_id: &str, rule: &VisibilityRule) -> Option<Object> {
    let mut candidate = current.and_then(normalize_object).unwrap_or_default();
    if rule.is_empty() {
        candidate.remove(provider_id);
    } else {
        candidate.insert(provider_id, rule.to_value());
    }
    normalize_object(candidate)
}

/// `isModelHidden` over a stored (possibly legacy, possibly unnormalized) document. A rule of
/// another shape counts as hiding nothing beyond its `policyHidden` flag.
pub fn is_model_hidden(hidden: Option<&Value>, provider_id: &str, model_id: &str) -> bool {
    let rule = hidden.and_then(|h| h.as_object()).and_then(|rules| rules.get(provider_id));
    if !truthy(rule) {
        return false;
    }
    let Some(rule) = rule else { return false };
    if let Value::Array(items) = rule {
        return items.iter().any(|v| v.as_str() == Some("*") || v.as_str() == Some(model_id));
    }
    if truthy(rule.get("policyHidden")) {
        return true;
    }
    let exception = rule
        .get("exceptions")
        .and_then(Value::as_array)
        .is_some_and(|ids| ids.iter().any(|v| v.as_str() == Some(model_id)));
    if rule.get("defaultVisibility").and_then(Value::as_str) == Some("hidden") { !exception } else { exception }
}

/// `firstVisibleModelForProvider`: a default for new work that never picks a hidden model.
pub fn first_visible_model_for_provider<'a>(
    hidden: Option<&Value>,
    provider_id: &str,
    model_ids: &'a [String],
    preferred_model_ids: &[Option<&str>],
) -> Option<&'a str> {
    let visible: Vec<&'a str> =
        model_ids.iter().map(String::as_str).filter(|id| !is_model_hidden(hidden, provider_id, id)).collect();
    preferred_model_ids
        .iter()
        .flatten()
        .find_map(|preferred| visible.iter().copied().find(|id| !preferred.is_empty() && id == preferred))
        .or_else(|| visible.first().copied())
}

/// `withModelVisibility`: show or hide one model.
pub fn with_model_visibility(
    current: Option<&Value>,
    provider_id: &str,
    model_id: &str,
    hidden: bool,
) -> Result<Option<Object>, ModelVisibilityError> {
    if !valid_identity_str(provider_id) || !valid_identity_str(model_id) || model_id == "*" {
        return Err(ModelVisibilityError::InvalidProviderOrModel);
    }
    let normalized = normalize_hidden_models_by_provider(current);
    let mut rule = normalized_rule(normalized.as_ref(), provider_id);
    let should_be_exception = if rule.default_visibility == DefaultVisibility::Hidden { !hidden } else { hidden };
    let mut exceptions = dedupe(rule.exceptions.iter().map(String::as_str));
    if should_be_exception {
        if !exceptions.iter().any(|id| id == model_id) {
            exceptions.push(model_id.to_owned());
        }
    } else {
        exceptions.retain(|id| id != model_id);
    }
    rule.exceptions = exceptions;
    Ok(write_rule(normalized, provider_id, &rule))
}

fn exceptions_outside(rules: Option<&Object>, provider_id: &str) -> usize {
    rules
        .map(|rules| {
            rules
                .iter()
                .filter(|(id, _)| id.as_str() != provider_id)
                .map(|(_, rule)| rule.get("exceptions").and_then(Value::as_array).map_or(0, Vec::len))
                .sum()
        })
        .unwrap_or(0)
}

/// A rule hiding exactly `model_ids` (later models show), or `None` past the ceilings.
fn hidden_list_rule<'a>(
    rules: Option<&Object>,
    provider_id: &str,
    model_ids: impl IntoIterator<Item = &'a str>,
    policy_hidden: bool,
) -> Option<VisibilityRule> {
    let exceptions = dedupe(model_ids.into_iter().filter(|id| valid_identity_str(id) && *id != "*"));
    if exceptions.len() > MAX_HIDDEN_MODELS_PER_PROVIDER
        || exceptions.len() + exceptions_outside(rules, provider_id) > MAX_HIDDEN_MODELS_TOTAL
    {
        return None;
    }
    Some(VisibilityRule { default_visibility: DefaultVisibility::Shown, exceptions, policy_hidden })
}

/// `hideAllProviderModels`: hide every model the provider lists now; later models start shown.
/// A catalog too large to list falls back to hiding by default.
pub fn hide_all_provider_models(
    current: Option<&Value>,
    provider_id: &str,
    model_ids: &[String],
) -> Result<Option<Object>, ModelVisibilityError> {
    if !valid_identity_str(provider_id) {
        return Err(ModelVisibilityError::InvalidProvider);
    }
    let normalized = normalize_hidden_models_by_provider(current);
    let rule = normalized_rule(normalized.as_ref(), provider_id);
    let next =
        hidden_list_rule(normalized.as_ref(), provider_id, model_ids.iter().map(String::as_str), rule.policy_hidden)
            .unwrap_or(VisibilityRule {
                default_visibility: DefaultVisibility::Hidden,
                exceptions: Vec::new(),
                policy_hidden: rule.policy_hidden,
            });
    Ok(write_rule(normalized, provider_id, &next))
}

/// `replaceHiddenModels`: hide exactly the listed models of each given provider; other providers
/// keep their rules.
pub fn replace_hidden_models(current: Option<&Value>, hidden: &Object) -> Result<Option<Object>, ModelVisibilityError> {
    let mut next = normalize_hidden_models_by_provider(current);
    for (provider_id, models) in hidden {
        if !valid_identity_str(provider_id) {
            return Err(ModelVisibilityError::InvalidProvider);
        }
        let policy_hidden = normalized_rule(next.as_ref(), provider_id).policy_hidden;
        let ids = models.as_array().into_iter().flatten().filter_map(Value::as_str);
        let rule = hidden_list_rule(next.as_ref(), provider_id, ids, policy_hidden)
            .ok_or(ModelVisibilityError::TooManyHidden)?;
        next = write_rule(next, provider_id, &rule);
    }
    Ok(next)
}

/// `revealFutureProviderModels`: turn each hidden-by-default rule into the list of models it
/// hides today. Providers missing from the map, with no models yet, or too large keep their
/// rule. `None` when nothing changes.
pub fn reveal_future_provider_models(
    current: Option<&Value>,
    models_by_provider: &HashMap<String, Vec<String>>,
) -> Option<Object> {
    let mut next = normalize_hidden_models_by_provider(current);
    let snapshot: Vec<(String, VisibilityRule)> = next
        .as_ref()
        .map(|rules| rules.iter().map(|(id, rule)| (id.clone(), VisibilityRule::from_normalized(rule))).collect())
        .unwrap_or_default();
    let mut changed = false;
    for (provider_id, rule) in snapshot {
        let Some(models) = models_by_provider.get(&provider_id).filter(|models| !models.is_empty()) else { continue };
        if rule.default_visibility != DefaultVisibility::Hidden {
            continue;
        }
        let hidden_now =
            models.iter().map(String::as_str).filter(|id| !rule.exceptions.iter().any(|shown| shown == id));
        let Some(listed) = hidden_list_rule(next.as_ref(), &provider_id, hidden_now, rule.policy_hidden) else {
            continue;
        };
        next = write_rule(next, &provider_id, &listed);
        changed = true;
    }
    if changed { next } else { None }
}

/// `hidesFutureModels`: true while any provider still hides models it adds later.
pub fn hides_future_models(current: Option<&Value>) -> bool {
    normalize_hidden_models_by_provider(current).is_some_and(|rules| {
        rules.values().any(|rule| rule.get("defaultVisibility").and_then(Value::as_str) == Some("hidden"))
    })
}

/// `withProviderPolicyHidden`.
pub fn with_provider_policy_hidden(
    current: Option<&Value>,
    provider_id: &str,
    policy_hidden: bool,
) -> Result<Option<Object>, ModelVisibilityError> {
    if !valid_identity_str(provider_id) {
        return Err(ModelVisibilityError::InvalidProvider);
    }
    let normalized = normalize_hidden_models_by_provider(current);
    let rule = VisibilityRule { policy_hidden, ..normalized_rule(normalized.as_ref(), provider_id) };
    Ok(write_rule(normalized, provider_id, &rule))
}

/// `withoutProviderVisibility`: remove every record of a deleted provider.
pub fn without_provider_visibility(current: Option<&Value>, provider_id: &str) -> Option<Object> {
    let mut next = normalize_hidden_models_by_provider(current)?;
    if next.remove(provider_id).is_none() {
        return Some(next);
    }
    normalize_object(next)
}

fn union_rules(left: &VisibilityRule, right: &VisibilityRule) -> VisibilityRule {
    let left_ids = dedupe(left.exceptions.iter().map(String::as_str));
    let right_ids = dedupe(right.exceptions.iter().map(String::as_str));
    let (default_visibility, exceptions) = match (left.default_visibility, right.default_visibility) {
        (DefaultVisibility::Shown, DefaultVisibility::Shown) => {
            (DefaultVisibility::Shown, dedupe(left_ids.iter().chain(&right_ids).map(String::as_str)))
        }
        (DefaultVisibility::Hidden, DefaultVisibility::Hidden) => {
            (DefaultVisibility::Hidden, left_ids.iter().filter(|id| right_ids.contains(id)).cloned().collect())
        }
        _ => {
            let (hidden_default, shown_default) =
                if left.default_visibility == DefaultVisibility::Hidden { (left, right) } else { (right, left) };
            let exceptions =
                hidden_default.exceptions.iter().filter(|id| !shown_default.exceptions.contains(id)).cloned().collect();
            (DefaultVisibility::Hidden, exceptions)
        }
    };
    VisibilityRule { default_visibility, exceptions, policy_hidden: left.policy_hidden || right.policy_hidden }
}

/// `remapHiddenModelProvider`: move a provider's rule to a new id, merging with any rule there.
pub fn remap_hidden_model_provider(current: Option<&Value>, source: &str, target: &str) -> Option<Object> {
    let mut next = normalize_hidden_models_by_provider(current)?;
    if source == target {
        return Some(next);
    }
    let Some(source_rule) = next.get(source).map(VisibilityRule::from_normalized) else { return Some(next) };
    let merged = match next.get(target) {
        Some(target_rule) => union_rules(&source_rule, &VisibilityRule::from_normalized(target_rule)),
        None => source_rule,
    };
    next.insert(target, merged.to_value());
    next.remove(source);
    normalize_object(next)
}

#[cfg(test)]
mod tests {
    use super::*;
    use aiden_json::{parse, to_string};

    fn doc(json: &str) -> Value {
        parse(json).unwrap_or(Value::Null)
    }

    fn text(object: Option<Object>) -> String {
        object.map_or_else(|| "undefined".to_owned(), |o| to_string(&Value::Object(o)))
    }

    #[test]
    fn normalizes_legacy_arrays_and_sorts_exceptions() {
        let legacy =
            doc(r#"{"openai":["gpt-5"," bad","gpt-4o","gpt-5"],"anthropic":["*"],"google":["*","gemini"],"empty":[]}"#);
        assert_eq!(
            text(normalize_hidden_models_by_provider(Some(&legacy))),
            r#"{"openai":{"defaultVisibility":"shown","exceptions":["gpt-4o","gpt-5"]},"anthropic":{"defaultVisibility":"hidden","exceptions":[]},"google":{"defaultVisibility":"shown","exceptions":["gemini"],"policyHidden":true}}"#
        );
        assert!(is_model_hidden(Some(&legacy), "anthropic", "claude"));
        assert!(!is_model_hidden(Some(&legacy), "empty", "x"));
        assert_eq!(normalize_hidden_models_by_provider(Some(&doc(r#"{"x":{"defaultVisibility":"maybe"}}"#))), None);
    }

    #[test]
    fn toggling_a_model_adds_and_removes_exceptions() {
        let hidden = with_model_visibility(None, "openai", "gpt-5", true).ok().flatten().map(Value::Object);
        assert!(is_model_hidden(hidden.as_ref(), "openai", "gpt-5"));
        let shown = with_model_visibility(hidden.as_ref(), "openai", "gpt-5", false).ok().flatten();
        assert_eq!(shown, None);
        assert_eq!(with_model_visibility(None, "openai", "*", true), Err(ModelVisibilityError::InvalidProviderOrModel));
    }

    #[test]
    fn hide_all_lists_current_models_and_reveal_future_converts_hidden_defaults() {
        let models = vec!["b".to_owned(), "a".to_owned()];
        let all = hide_all_provider_models(None, "p", &models).ok().flatten();
        assert_eq!(text(all), r#"{"p":{"defaultVisibility":"shown","exceptions":["a","b"]}}"#);

        let legacy = doc(r#"{"p":{"defaultVisibility":"hidden","exceptions":["a"]}}"#);
        assert!(hides_future_models(Some(&legacy)));
        let mut by_provider = HashMap::new();
        by_provider.insert("p".to_owned(), vec!["a".to_owned(), "b".to_owned(), "c".to_owned()]);
        let revealed = reveal_future_provider_models(Some(&legacy), &by_provider);
        assert_eq!(text(revealed), r#"{"p":{"defaultVisibility":"shown","exceptions":["b","c"]}}"#);
        assert_eq!(reveal_future_provider_models(Some(&legacy), &HashMap::new()), None);
    }

    #[test]
    fn replacing_hidden_models_keeps_other_providers_and_refuses_too_many() {
        let current = doc(r#"{"a":["one"],"b":["two"]}"#);
        let wanted = doc(r#"{"a":["three","*"]}"#);
        let next = replace_hidden_models(Some(&current), wanted.as_object().expect("object")).expect("replaced");
        let next = Value::Object(next.expect("rules"));
        assert!(is_model_hidden(Some(&next), "a", "three"));
        assert!(!is_model_hidden(Some(&next), "a", "one"));
        assert!(!is_model_hidden(Some(&next), "a", "a-later-model"));
        assert!(is_model_hidden(Some(&next), "b", "two"));

        let many: Vec<Value> = (0..5_000).map(|n| Value::from(format!("m{n}"))).collect();
        let mut wanted = Object::new();
        wanted.insert("a", Value::from(many));
        assert_eq!(replace_hidden_models(None, &wanted), Err(ModelVisibilityError::TooManyHidden));
    }

    #[test]
    fn remap_merges_rules_and_policy_flags() {
        let current = doc(
            r#"{"old":{"defaultVisibility":"hidden","exceptions":["a","b"]},"new":{"defaultVisibility":"shown","exceptions":["b"],"policyHidden":true}}"#,
        );
        assert_eq!(
            text(remap_hidden_model_provider(Some(&current), "old", "new")),
            r#"{"new":{"defaultVisibility":"hidden","exceptions":["a"],"policyHidden":true}}"#
        );
        assert_eq!(
            text(without_provider_visibility(Some(&current), "new")),
            r#"{"old":{"defaultVisibility":"hidden","exceptions":["a","b"]}}"#
        );
        let models = vec!["m1".to_owned(), "m2".to_owned()];
        assert_eq!(first_visible_model_for_provider(Some(&current), "old", &models, &[Some("m2")]), None);
        assert_eq!(first_visible_model_for_provider(None, "old", &models, &[None, Some("m2")]), Some("m2"));
    }
}
