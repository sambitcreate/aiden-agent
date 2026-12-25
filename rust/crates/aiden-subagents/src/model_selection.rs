//! Per-child model & reasoning-effort policy and strict response-model ID verification
//! (`subagent-model-selection.ts` and `subagent-model-verification.ts`).

use std::collections::{HashMap, HashSet};

use crate::eligibility::can_dispatch_subagent_model;
use crate::safe_text::sanitize_subagent_text;
use crate::wire::{SubagentModelSelectionSource, SubagentRole};

mod refusals;

pub const MAX_SUBAGENT_MODEL_CHOICES: usize = 6;
pub const MAX_SUBAGENT_MODEL_CANDIDATES: usize = 128;
pub const MAX_MODEL_SCOPE_PATTERNS: usize = 64;
pub const MAX_ALLOWED_MODELS: usize = 128;
pub const MAX_CUSTOM_AGENT_MODEL_OVERRIDES: usize = 64;
pub const MAX_MODEL_RESPONSE_ALIAS_KEYS: usize = 64;
pub const MAX_MODEL_RESPONSE_ALIASES_PER_KEY: usize = 16;
pub const MAX_MODEL_RESPONSE_ID_CHARS: usize = 320;
pub const MAX_VERIFICATION_DISPLAY_ID_CHARS: usize = 160;
pub const MODEL_SCOPE_INHERIT_TOKEN: &str = "inherit";
pub const MODEL_SCOPE_SLIDER_TOKEN: &str = "slider";

/// `GENERATION_THINKING_LEVELS` (`renderer/shared/generation-thinking.ts`), in order.
pub const GENERATION_THINKING_LEVELS: &[&str] = &aiden_shared::generation_thinking::GENERATION_THINKING_LEVELS;
const FORBIDDEN_KEYS: &[&str] = &["__proto__", "constructor", "prototype"];

fn has_control_or_format(s: &str) -> bool {
    s.chars().any(|c| {
        let cp = c as u32;
        c.is_control()
            || matches!(
                cp,
                0x061c | 0x200b..=0x200f | 0x2028..=0x202e | 0x2060..=0x2069 | 0xfeff
            )
    })
}

pub fn is_generation_thinking_level(value: &str) -> bool {
    GENERATION_THINKING_LEVELS.contains(&value)
}

fn effort_rank(level: &str) -> Option<usize> {
    GENERATION_THINKING_LEVELS.iter().position(|&l| l == level)
}

pub fn is_subagent_model_key(value: &str) -> bool {
    if value.len() < 3
        || value.len() > MAX_MODEL_RESPONSE_ID_CHARS
        || value.trim() != value
        || has_control_or_format(value)
        || FORBIDDEN_KEYS.contains(&value)
    {
        return false;
    }
    match value.find('/') {
        Some(idx) => idx > 0 && idx + 1 < value.len(),
        None => false,
    }
}

pub fn is_valid_model_scope_pattern(value: &str) -> bool {
    if value == MODEL_SCOPE_INHERIT_TOKEN || value == MODEL_SCOPE_SLIDER_TOKEN {
        return true;
    }
    !value.is_empty()
        && value.len() <= MAX_MODEL_RESPONSE_ID_CHARS
        && value.trim() == value
        && !has_control_or_format(value)
        && !value.contains('?')
        && !value.contains('[')
        && !value.contains(']')
}

/// Linear-time iterative `*`-only glob matcher (zero regex, zero backtracking).
pub fn matches_model_scope_glob(pattern: &str, candidate_key: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let s: Vec<char> = candidate_key.chars().collect();
    let (mut pi, mut si) = (0usize, 0usize);
    let mut star_idx: Option<usize> = None;
    let mut match_idx = 0usize;
    while si < s.len() {
        if pi < p.len() && p[pi] == s[si] {
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star_idx = Some(pi);
            match_idx = si;
            pi += 1;
        } else if let Some(st) = star_idx {
            pi = st + 1;
            match_idx += 1;
            si = match_idx;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

pub fn is_valid_response_alias_value(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_MODEL_RESPONSE_ID_CHARS
        && value.trim() == value
        && !value.contains('*')
        && !has_control_or_format(value)
}

/// Strict parser for `modelResponseAliases` (`parseSubagentModelResponseAliasesStrict`).
pub fn parse_subagent_model_response_aliases_strict(
    value: &serde_json::Value,
) -> Result<HashMap<String, Vec<String>>, String> {
    let Some(obj) = value.as_object() else {
        return Err("modelResponseAliases must be a plain object.".to_owned());
    };
    if obj.len() > MAX_MODEL_RESPONSE_ALIAS_KEYS {
        return Err(format!("modelResponseAliases supports at most {MAX_MODEL_RESPONSE_ALIAS_KEYS} model keys."));
    }
    let mut out = HashMap::new();
    for (key, raw_aliases) in obj {
        if FORBIDDEN_KEYS.contains(&key.as_str()) {
            return Err("modelResponseAliases contains a disallowed key.".to_owned());
        }
        if !is_subagent_model_key(key) {
            return Err("modelResponseAliases contains an invalid provider/model key.".to_owned());
        }
        let Some(arr) = raw_aliases.as_array() else {
            return Err(format!("modelResponseAliases[\"{key}\"] must be a list of response model IDs."));
        };
        if arr.is_empty() || arr.len() > MAX_MODEL_RESPONSE_ALIASES_PER_KEY {
            return Err(format!(
                "modelResponseAliases[\"{key}\"] must contain 1..{MAX_MODEL_RESPONSE_ALIASES_PER_KEY} IDs."
            ));
        }
        let mut deduped = Vec::new();
        let mut seen = HashSet::new();
        for item in arr {
            let Some(alias) = item.as_str() else {
                return Err(format!("modelResponseAliases[\"{key}\"] contains an invalid response model ID."));
            };
            if alias.contains('*') {
                return Err(format!(
                    "modelResponseAliases[\"{key}\"] must use exact response model IDs without wildcards."
                ));
            }
            if !is_valid_response_alias_value(alias) {
                return Err(format!("modelResponseAliases[\"{key}\"] contains an invalid response model ID."));
            }
            if seen.insert(alias.to_owned()) {
                deduped.push(alias.to_owned());
            }
        }
        out.insert(key.clone(), deduped);
    }
    Ok(out)
}

pub fn sanitize_verification_model_display(value: Option<&str>) -> String {
    let Some(raw) = value else {
        return "(missing)".to_owned();
    };
    let cleaned = sanitize_subagent_text(raw).split_whitespace().collect::<Vec<_>>().join(" ");
    if cleaned.is_empty() {
        return "(empty)".to_owned();
    }
    if cleaned.chars().count() <= MAX_VERIFICATION_DISPLAY_ID_CHARS {
        cleaned
    } else {
        let mut prefix: String = cleaned.chars().take(MAX_VERIFICATION_DISPLAY_ID_CHARS - 1).collect();
        prefix.push('…');
        prefix
    }
}

/// Result of `verify_subagent_response_model`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SubagentResponseModelVerification {
    Ok,
    Failed { expected: String, observed: String, message: String },
}

/// Strict case-sensitive response-model verification (`verifySubagentResponseModel`).
pub fn verify_subagent_response_model(
    expected_provider_id: &str,
    expected_model_id: &str,
    observed_model: Option<&str>,
    aliases: Option<&HashMap<String, Vec<String>>>,
) -> SubagentResponseModelVerification {
    let expected_key = format!("{expected_provider_id}/{expected_model_id}");
    let expected_display = sanitize_verification_model_display(Some(&expected_key));
    let Some(raw_obs) = observed_model.map(str::trim).filter(|s| !s.is_empty()) else {
        let observed_display = sanitize_verification_model_display(observed_model);
        return SubagentResponseModelVerification::Failed {
            expected: expected_display.clone(),
            observed: observed_display.clone(),
            message: format!(
                "Subagent response model verification failed: expected {expected_display}, but provider returned {observed_display}."
            ),
        };
    };
    let mut allowed = HashSet::new();
    allowed.insert(expected_model_id.to_owned());
    allowed.insert(expected_key.clone());
    if let Some(slash) = expected_model_id.rfind('/')
        && slash > 0
        && slash + 1 < expected_model_id.len()
    {
        allowed.insert(expected_model_id[slash + 1..].to_owned());
    }
    if let Some(map) = aliases
        && let Some(list) = map.get(&expected_key)
    {
        for a in list {
            if !a.is_empty() {
                allowed.insert(a.clone());
            }
        }
    }
    if allowed.contains(raw_obs) {
        return SubagentResponseModelVerification::Ok;
    }
    let observed_display = sanitize_verification_model_display(Some(raw_obs));
    SubagentResponseModelVerification::Failed {
        expected: expected_display.clone(),
        observed: observed_display.clone(),
        message: format!(
            "Subagent response model verification failed: expected {expected_display}, but provider returned {observed_display}."
        ),
    }
}

/// Candidate model connected in the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentModelCandidate {
    pub provider_id: String,
    pub provider_label: String,
    pub model_id: String,
    pub model_label: String,
}

impl SubagentModelCandidate {
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider_id, self.model_id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentModelRoleSetting {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub locked: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentModelScopeSetting {
    pub mode: String, // "all" | "selected"
    pub patterns: Vec<String>,
    pub strict: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SubagentModelSettings {
    pub default_model: Option<String>,
    pub default_effort: Option<String>,
    pub max_effort: Option<String>,
    pub allow_costlier_models: Option<bool>,
    pub allowed_models: Option<Vec<String>>,
    pub model_scope: Option<SubagentModelScopeSetting>,
    pub verify_response_model: Option<bool>,
    pub auto_resume_on_reopen: Option<bool>,
    pub model_response_aliases: Option<HashMap<String, Vec<String>>>,
    pub roles: HashMap<SubagentRole, SubagentModelRoleSetting>,
    pub custom_agents: HashMap<String, SubagentModelRoleSetting>,
}

#[derive(Debug, Clone)]
pub struct SubagentModelPolicy {
    pub parent: SubagentModelCandidate,
    pub parent_effort: String,
    pub candidates: Vec<SubagentModelCandidate>,
    pub overrides_allowed: bool,
    pub settings: Option<SubagentModelSettings>,
    pub slider_models: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SubagentModelRequest {
    pub role: SubagentRole,
    pub custom_agent_name: Option<String>,
    pub model: Option<String>,
    pub effort: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentModelPlan {
    pub candidate: SubagentModelCandidate,
    pub model_source: SubagentModelSelectionSource,
    pub effort: Option<String>,
    pub effort_source: SubagentModelSelectionSource,
    pub strict_effort: bool,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SubagentModelRuntimeFacts {
    pub supported_efforts: Vec<String>,
    pub default_effort: String,
    pub local: bool,
    /// `cost.output`: USD per million output tokens; zero or absent means unknown or free.
    pub cost_usd_per_m_output: Option<f64>,
    /// `cost.input`: USD per million input tokens; zero or absent means unknown or free.
    pub cost_usd_per_m_input: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubagentModelSelection {
    pub provider_id: String,
    pub provider_label: String,
    pub model_id: String,
    pub model_label: String,
    pub effort: String,
    pub model_source: SubagentModelSelectionSource,
    pub effort_source: SubagentModelSelectionSource,
    pub warnings: Vec<String>,
}

/// `matchesModelScope`.
fn matches_model_scope(
    scope: &SubagentModelScopeSetting,
    candidate_key: &str,
    inherit_key: &str,
    slider_keys: &HashSet<String>,
) -> bool {
    if scope.mode != "selected" {
        return true;
    }
    scope.patterns.iter().any(|pattern| {
        if pattern == MODEL_SCOPE_INHERIT_TOKEN {
            candidate_key == inherit_key
        } else if pattern == MODEL_SCOPE_SLIDER_TOKEN {
            slider_keys.contains(candidate_key)
        } else {
            matches_model_scope_glob(pattern, candidate_key)
        }
    })
}

fn slider_key_set(policy: &SubagentModelPolicy) -> HashSet<String> {
    policy.slider_models.iter().filter(|k| is_subagent_model_key(k)).cloned().collect()
}

fn available_list(models: &[SubagentModelCandidate]) -> String {
    models.iter().map(SubagentModelCandidate::key).collect::<Vec<_>>().join(", ")
}

/// Resolves which candidate model and reasoning effort plan a child should use
/// (`planSubagentModel` with the root response as `inheritFrom`).
pub fn resolve_subagent_model_plan(
    policy: &SubagentModelPolicy,
    request: &SubagentModelRequest,
) -> Result<SubagentModelPlan, String> {
    plan_subagent_model(policy, request, None)
}

/// `planSubagentModel(policy, request, inheritFrom)`: phase one picks the model. Precedence:
/// explicit spawn argument, then the configured custom-agent override / role / global default,
/// then the parent; a locked role applies last. Under `modelScope.strict`, every effective
/// selection (including inherited, configured, locked, and custom-agent) must match `modelScope`
/// or fail closed. A depth-2 child passes its depth-1 parent's model and effort as `inherit_from`.
pub fn plan_subagent_model(
    policy: &SubagentModelPolicy,
    request: &SubagentModelRequest,
    inherit_from: Option<(&SubagentModelCandidate, &str)>,
) -> Result<SubagentModelPlan, String> {
    let (inherit_candidate, inherit_effort) = inherit_from.unwrap_or((&policy.parent, policy.parent_effort.as_str()));
    let requestable = requestable_subagent_models(policy);
    let mut warnings: Vec<String> = Vec::new();
    let parent_key = inherit_candidate.key();
    let mut connected: HashMap<String, SubagentModelCandidate> = HashMap::new();
    connected.insert(policy.parent.key(), policy.parent.clone());
    connected.insert(parent_key.clone(), inherit_candidate.clone());
    for candidate in policy.candidates.iter().filter(|c| can_dispatch_subagent_model(&c.provider_id)) {
        connected.insert(candidate.key(), candidate.clone());
    }
    let slider_keys = slider_key_set(policy);
    let scope =
        if policy.overrides_allowed { policy.settings.as_ref().and_then(|s| s.model_scope.as_ref()) } else { None };
    let scope_strict = scope.is_some_and(|sc| sc.mode == "selected" && sc.strict);

    let custom_override = if policy.overrides_allowed {
        request
            .custom_agent_name
            .as_deref()
            .and_then(|name| policy.settings.as_ref().and_then(|s| s.custom_agents.get(name)))
    } else {
        None
    };
    let role_override =
        if policy.overrides_allowed { policy.settings.as_ref().and_then(|s| s.roles.get(&request.role)) } else { None };
    let role: Option<SubagentModelRoleSetting> =
        (custom_override.is_some() || role_override.is_some()).then(|| SubagentModelRoleSetting {
            model: custom_override
                .and_then(|c| c.model.clone())
                .or_else(|| role_override.and_then(|r| r.model.clone())),
            effort: custom_override
                .and_then(|c| c.effort.clone())
                .or_else(|| role_override.and_then(|r| r.effort.clone())),
            locked: custom_override.is_some_and(|c| c.locked) || role_override.is_some_and(|r| r.locked),
        });
    let role_label = match (custom_override, request.custom_agent_name.as_deref()) {
        (Some(_), Some(name)) => format!("custom agent \"{name}\""),
        _ => request.role.as_str().to_owned(),
    };
    let locked = role.as_ref().is_some_and(|r| r.locked);

    if let Some(model) = request.model.as_deref()
        && !locked
        && !requestable.iter().any(|c| c.key() == model)
    {
        return Err(if requestable.is_empty() {
            "No connected models match the configured subagent model scope.".to_owned()
        } else if requestable.len() < 2 && requestable[0].key() == policy.parent.key() {
            "Subagent model overrides are not available for this response; omit model to use the current model."
                .to_owned()
        } else {
            format!("Model {model} is not available for subagents. Available models: {}.", available_list(&requestable))
        });
    }
    if request.effort.is_some() && !policy.overrides_allowed {
        return Err(
            "Subagent effort overrides are not available for this response; omit effort to use the current setting."
                .to_owned(),
        );
    }
    if let Some(effort) = request.effort.as_deref()
        && !locked
    {
        if !is_generation_thinking_level(effort) {
            return Err(format!("Unsupported subagent effort level \"{effort}\"."));
        }
        if let Some(ceiling) = policy.settings.as_ref().and_then(|s| s.max_effort.as_deref())
            && effort_rank(effort) > effort_rank(ceiling)
        {
            return Err(format!("Effort {effort} exceeds the subagent effort ceiling ({ceiling})."));
        }
    }

    let configured = |key: Option<&str>, label: &str, warnings: &mut Vec<String>| -> Option<SubagentModelCandidate> {
        let key = key?;
        let candidate = connected.get(key).cloned();
        if candidate.is_none() {
            let provider = key.split('/').next().unwrap_or("");
            let reason =
                if can_dispatch_subagent_model(provider) { "is not connected" } else { "cannot run as a subagent" };
            warnings.push(format!("{label} model {key} {reason}; using the current model."));
        }
        candidate
    };

    let mut candidate = inherit_candidate.clone();
    let mut model_source = SubagentModelSelectionSource::Inherited;
    let mut effort: Option<String> = None;
    let mut effort_source = SubagentModelSelectionSource::Inherited;
    let mut strict_effort = false;

    if locked {
        let role = role.as_ref();
        if let Some(locked_model) =
            configured(role.and_then(|r| r.model.as_deref()), &format!("Locked {role_label}"), &mut warnings)
        {
            candidate = locked_model;
            model_source = SubagentModelSelectionSource::RoleLocked;
        }
        if let Some(role_effort) = role.and_then(|r| r.effort.clone()) {
            effort = Some(role_effort);
            effort_source = SubagentModelSelectionSource::RoleLocked;
        }
        if request.model.is_some() || request.effort.is_some() {
            warnings
                .push(format!("The {role_label} role is locked by settings; requested model and effort were ignored."));
        }
    } else {
        let explicit =
            request.model.as_deref().and_then(|model| requestable.iter().find(|c| c.key() == model)).cloned();
        let configured_model = if policy.overrides_allowed {
            let role_model = role.as_ref().and_then(|r| r.model.as_deref());
            configured(role_model, &format!("Configured {role_label}"), &mut warnings).or_else(|| {
                if role_model.is_none() {
                    configured(
                        policy.settings.as_ref().and_then(|s| s.default_model.as_deref()),
                        "Configured default",
                        &mut warnings,
                    )
                } else {
                    None
                }
            })
        } else {
            None
        };
        if let Some(explicit) = explicit {
            candidate = explicit;
            model_source = SubagentModelSelectionSource::Requested;
        } else if let Some(configured_model) = configured_model {
            candidate = configured_model;
            model_source = SubagentModelSelectionSource::Configured;
        }
        let configured_effort = if policy.overrides_allowed {
            role.as_ref()
                .and_then(|r| r.effort.clone())
                .or_else(|| policy.settings.as_ref().and_then(|s| s.default_effort.clone()))
        } else {
            None
        };
        if let Some(requested) = request.effort.clone() {
            effort = Some(requested);
            effort_source = SubagentModelSelectionSource::Requested;
            strict_effort = true;
        } else if let Some(configured_effort) = configured_effort
            && model_source != SubagentModelSelectionSource::Requested
        {
            effort = Some(configured_effort);
            effort_source = SubagentModelSelectionSource::Configured;
        }
    }

    if scope_strict && let Some(scope) = scope {
        let chosen_key = candidate.key();
        if !matches_model_scope(scope, &chosen_key, &parent_key, &slider_keys) {
            return Err(format!(
                "Model {chosen_key} is outside the strict subagent model scope. Update Settings → Subagents → Models & Scope or allow \"inherit\"."
            ));
        }
    }

    if effort.is_none() && candidate.key() == parent_key {
        effort = Some(inherit_effort.to_owned());
        effort_source = SubagentModelSelectionSource::Inherited;
    } else if effort.is_none() {
        // A different model starts from its own default, never the parent's effort.
        effort_source = model_source;
    }
    Ok(SubagentModelPlan { candidate, model_source, effort, effort_source, strict_effort, warnings })
}

/// `isCostlier`.
fn is_costlier(child: &SubagentModelRuntimeFacts, parent: Option<&SubagentModelRuntimeFacts>) -> bool {
    let cost = |f: &SubagentModelRuntimeFacts| -> Option<(f64, f64)> {
        match (f.cost_usd_per_m_input, f.cost_usd_per_m_output) {
            (None, None) => None,
            (input, output) => Some((input.unwrap_or(0.0), output.unwrap_or(0.0))),
        }
    };
    let Some((child_in, child_out)) = cost(child).filter(|(i, o)| !(*i <= 0.0 && *o <= 0.0)) else {
        return false;
    };
    let Some((parent_in, parent_out)) = parent.and_then(cost).filter(|(i, o)| !(*i <= 0.0 && *o <= 0.0)) else {
        return true;
    };
    child_in > parent_in || child_out > parent_out
}

/// `finalizeSubagentModel`: phase two validates the effort against the chosen model's resolved
/// runtime and applies the effort ceiling and the no-costlier-than-parent guard.
pub fn finalize_subagent_model_with_policy(
    policy: &SubagentModelPolicy,
    plan: &SubagentModelPlan,
    facts: &SubagentModelRuntimeFacts,
    parent_facts: Option<&SubagentModelRuntimeFacts>,
) -> Result<SubagentModelSelection, String> {
    if plan.model_source == SubagentModelSelectionSource::Requested
        && policy.settings.as_ref().and_then(|s| s.allow_costlier_models) != Some(true)
        && !facts.local
        && is_costlier(facts, parent_facts)
    {
        return Err(format!(
            "Model {} costs more than the current model. Choose the current model or a cheaper one, or allow costlier subagent models in settings.",
            plan.candidate.key()
        ));
    }
    let max_effort = policy.settings.as_ref().and_then(|s| s.max_effort.as_deref());
    finalize_subagent_model_selection(plan, facts, max_effort)
}

/// The effort half of `finalizeSubagentModel`: the chosen runtime's supported efforts, then the
/// optional `maxEffort` ceiling.
pub fn finalize_subagent_model_selection(
    plan: &SubagentModelPlan,
    facts: &SubagentModelRuntimeFacts,
    max_effort: Option<&str>,
) -> Result<SubagentModelSelection, String> {
    let mut warnings = plan.warnings.clone();
    let label = plan.candidate.key();
    let within_ceiling = |level: &str| max_effort.is_none_or(|ceiling| effort_rank(level) <= effort_rank(ceiling));
    let mut effort = plan.effort.clone().unwrap_or_else(|| facts.default_effort.clone());
    if !facts.supported_efforts.contains(&effort) {
        if plan.strict_effort {
            let supported = facts.supported_efforts.join(", ");
            return Err(format!(
                "Effort {effort} is not supported by {label}. Supported efforts: {}.",
                if supported.is_empty() { "none" } else { supported.as_str() }
            ));
        }
        warnings.push(format!("Effort {effort} is not supported by {label}; using {}.", facts.default_effort));
        effort = facts.default_effort.clone();
    }
    if !within_ceiling(&effort) {
        let capped = facts
            .supported_efforts
            .iter()
            .filter(|level| within_ceiling(level))
            .max_by_key(|level| effort_rank(level))
            .cloned();
        let Some(capped) = capped else {
            return Err(format!(
                "{label} has no effort within the subagent ceiling ({}).",
                max_effort.unwrap_or_default()
            ));
        };
        warnings.push(format!("Effort {effort} exceeds the subagent ceiling; using {capped}."));
        effort = capped;
    }
    Ok(SubagentModelSelection {
        provider_id: plan.candidate.provider_id.clone(),
        provider_label: plan.candidate.provider_label.clone(),
        model_id: plan.candidate.model_id.clone(),
        model_label: plan.candidate.model_label.clone(),
        effort,
        model_source: plan.model_source,
        effort_source: plan.effort_source,
        warnings,
    })
}

/// Leniently parses persisted `SubagentModelSettings`, dropping invalid fields instead of rejecting
/// the whole object (`parseSubagentModelSettings`).
pub fn parse_subagent_model_settings(value: &serde_json::Value) -> Option<SubagentModelSettings> {
    let obj = value.as_object()?;
    let mut out = SubagentModelSettings::default();
    if let Some(s) = obj.get("defaultModel").and_then(serde_json::Value::as_str)
        && is_subagent_model_key(s)
    {
        out.default_model = Some(s.to_owned());
    }
    if let Some(s) = obj.get("defaultEffort").and_then(serde_json::Value::as_str)
        && is_generation_thinking_level(s)
    {
        out.default_effort = Some(s.to_owned());
    }
    if let Some(s) = obj.get("maxEffort").and_then(serde_json::Value::as_str)
        && is_generation_thinking_level(s)
    {
        out.max_effort = Some(s.to_owned());
    }
    if let Some(b) = obj.get("allowCostlierModels").and_then(serde_json::Value::as_bool) {
        out.allow_costlier_models = Some(b);
    }
    if let Some(b) = obj.get("verifyResponseModel").and_then(serde_json::Value::as_bool) {
        out.verify_response_model = Some(b);
    }
    if let Some(arr) = obj.get("allowedModels").and_then(serde_json::Value::as_array) {
        let mut seen = HashSet::new();
        let mut deduped = Vec::new();
        for item in arr {
            if let Some(s) = item.as_str()
                && is_subagent_model_key(s)
                && seen.insert(s.to_owned())
                && deduped.len() < MAX_ALLOWED_MODELS
            {
                deduped.push(s.to_owned());
            }
        }
        out.allowed_models = Some(deduped);
    }
    if let Some(roles_obj) = obj.get("roles").and_then(serde_json::Value::as_object) {
        for (rk, rv) in roles_obj {
            let role = match rk.as_str() {
                "scout" => SubagentRole::Scout,
                "planner" => SubagentRole::Planner,
                "reviewer" => SubagentRole::Reviewer,
                "implementer" => SubagentRole::Implementer,
                _ => continue,
            };
            if let Some(setting) = parse_role_setting_lenient(rv) {
                out.roles.insert(role, setting);
            }
        }
    }
    if let Some(agents) = obj.get("customAgents").and_then(serde_json::Value::as_object) {
        out.custom_agents = agents
            .iter()
            .filter(|(name, _)| crate::custom_agents::is_valid_custom_agent_name(name))
            .filter(|(name, _)| !FORBIDDEN_KEYS.contains(&name.as_str()))
            .filter_map(|(name, raw)| Some((name.clone(), parse_role_setting_lenient(raw)?)))
            .take(MAX_CUSTOM_AGENT_MODEL_OVERRIDES)
            .collect();
    }
    out.model_scope = obj.get("modelScope").and_then(parse_model_scope_lenient);
    out.auto_resume_on_reopen = obj.get("autoResumeOnReopen").and_then(serde_json::Value::as_bool);
    out.model_response_aliases = obj.get("modelResponseAliases").and_then(parse_response_aliases_lenient);
    (out != SubagentModelSettings::default()).then_some(out)
}

/// `parseRoleSettingLenient`.
fn parse_role_setting_lenient(raw: &serde_json::Value) -> Option<SubagentModelRoleSetting> {
    let raw = raw.as_object()?;
    let text = |key: &str, valid: fn(&str) -> bool| {
        raw.get(key).and_then(serde_json::Value::as_str).filter(|value| valid(value)).map(str::to_owned)
    };
    let setting = SubagentModelRoleSetting {
        model: text("model", is_subagent_model_key),
        effort: text("effort", is_generation_thinking_level),
        locked: raw.get("locked").and_then(serde_json::Value::as_bool).unwrap_or(false),
    };
    (setting.model.is_some() || setting.effort.is_some() || setting.locked).then_some(setting)
}

/// The first `max` valid values, each once.
fn distinct_texts(values: &[serde_json::Value], valid: fn(&str) -> bool, max: usize) -> Vec<String> {
    let mut seen = HashSet::new();
    let valid = values.iter().filter_map(serde_json::Value::as_str).filter(|value| valid(value));
    valid.filter(|value| seen.insert(*value)).take(max).map(str::to_owned).collect()
}

/// `parseModelScopeLenient`.
fn parse_model_scope_lenient(raw: &serde_json::Value) -> Option<SubagentModelScopeSetting> {
    let raw = raw.as_object()?;
    let mode =
        raw.get("mode").and_then(serde_json::Value::as_str).filter(|mode| matches!(*mode, "all" | "selected"))?;
    let patterns = raw.get("patterns").and_then(serde_json::Value::as_array);
    Some(SubagentModelScopeSetting {
        mode: mode.to_owned(),
        patterns: patterns
            .map(|patterns| distinct_texts(patterns, is_valid_model_scope_pattern, MAX_MODEL_SCOPE_PATTERNS))
            .unwrap_or_default(),
        strict: raw.get("strict").and_then(serde_json::Value::as_bool).unwrap_or(false),
    })
}

/// `parseSubagentModelResponseAliasesLenient`.
fn parse_response_aliases_lenient(raw: &serde_json::Value) -> Option<HashMap<String, Vec<String>>> {
    let aliases: HashMap<String, Vec<String>> = raw
        .as_object()?
        .iter()
        .filter(|(key, _)| !FORBIDDEN_KEYS.contains(&key.as_str()) && is_subagent_model_key(key))
        .filter_map(|(key, raw)| {
            let ids =
                distinct_texts(raw.as_array()?, is_valid_response_alias_value, MAX_MODEL_RESPONSE_ALIASES_PER_KEY);
            (!ids.is_empty()).then(|| (key.clone(), ids))
        })
        .take(MAX_MODEL_RESPONSE_ALIAS_KEYS)
        .collect();
    (!aliases.is_empty()).then_some(aliases)
}

/// Strictly validates C3 `SubagentModelSettings` (`parseSubagentModelSettingsStrict`).
pub fn parse_subagent_model_settings_strict(value: &serde_json::Value) -> Result<SubagentModelSettings, String> {
    let Some(obj) = value.as_object() else {
        return Err("Subagent model settings must be a plain object.".to_owned());
    };
    const ALLOWED_KEYS: &[&str] = &[
        "defaultModel",
        "defaultEffort",
        "maxEffort",
        "allowCostlierModels",
        "allowedModels",
        "roles",
        "customAgents",
        "modelScope",
        "verifyResponseModel",
        "autoResumeOnReopen",
        "modelResponseAliases",
    ];
    for k in obj.keys() {
        if !ALLOWED_KEYS.contains(&k.as_str()) {
            return Err(format!("Subagent model settings contain unknown keys: \"{k}\"."));
        }
    }
    let mut out = parse_subagent_model_settings(value).unwrap_or_default();
    refusals::refuse_dropped(obj, &out)?;
    if let Some(scope_val) = obj.get("modelScope") {
        let Some(so) = scope_val.as_object() else {
            return Err("modelScope must be an object.".to_owned());
        };
        let mode = so.get("mode").and_then(serde_json::Value::as_str).unwrap_or("");
        if mode != "all" && mode != "selected" {
            return Err(format!("Invalid modelScope.mode \"{mode}\"."));
        }
        let mut patterns = Vec::new();
        if let Some(arr) = so.get("patterns").and_then(serde_json::Value::as_array) {
            if arr.len() > MAX_MODEL_SCOPE_PATTERNS {
                return Err("modelScope.patterns exceeds maximum.".to_owned());
            }
            for p in arr {
                let Some(ps) = p.as_str() else {
                    return Err("Invalid modelScope pattern.".to_owned());
                };
                if !is_valid_model_scope_pattern(ps) {
                    return Err(format!("Invalid modelScope pattern \"{ps}\"."));
                }
                patterns.push(ps.to_owned());
            }
        }
        let strict = so.get("strict").and_then(serde_json::Value::as_bool).unwrap_or(false);
        out.model_scope = Some(SubagentModelScopeSetting { mode: mode.to_owned(), patterns, strict });
    }
    if let Some(ca_val) = obj.get("customAgents") {
        let Some(cao) = ca_val.as_object() else {
            return Err("customAgents must be an object.".to_owned());
        };
        if cao.len() > MAX_CUSTOM_AGENT_MODEL_OVERRIDES {
            return Err("customAgents exceeds maximum.".to_owned());
        }
        for (name, v) in cao {
            if !crate::custom_agents::is_valid_custom_agent_name(name) {
                return Err(format!("Invalid custom agent name \"{name}\"."));
            }
            let Some(ro) = v.as_object() else {
                return Err(format!("Invalid custom agent entry \"{name}\"."));
            };
            let model = ro.get("model").and_then(serde_json::Value::as_str).map(str::to_owned);
            let effort = ro.get("effort").and_then(serde_json::Value::as_str).map(str::to_owned);
            let locked = ro.get("locked").and_then(serde_json::Value::as_bool).unwrap_or(false);
            out.custom_agents.insert(name.clone(), SubagentModelRoleSetting { model, effort, locked });
        }
    }
    if let Some(aliases_val) = obj.get("modelResponseAliases") {
        out.model_response_aliases = Some(parse_subagent_model_response_aliases_strict(aliases_val)?);
    }
    Ok(out)
}

/// `requestableSubagentModels`: the exact models an agent may request: parent first (unless
/// excluded by strict `modelScope`), bounded, never unconnected.
pub fn requestable_subagent_models(policy: &SubagentModelPolicy) -> Vec<SubagentModelCandidate> {
    let parent_key = policy.parent.key();
    if !policy.overrides_allowed {
        return vec![policy.parent.clone()];
    }
    let dispatchable = || policy.candidates.iter().filter(|c| can_dispatch_subagent_model(&c.provider_id));
    let by_key: HashMap<String, &SubagentModelCandidate> = dispatchable().map(|c| (c.key(), c)).collect();
    let slider_keys = slider_key_set(policy);
    let scope = policy.settings.as_ref().and_then(|s| s.model_scope.as_ref());

    let mut ordered: Vec<SubagentModelCandidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |candidate: Option<&SubagentModelCandidate>, ordered: &mut Vec<SubagentModelCandidate>| {
        let Some(candidate) = candidate else { return };
        if ordered.len() >= MAX_SUBAGENT_MODEL_CHOICES {
            return;
        }
        if seen.insert(candidate.key()) {
            ordered.push(candidate.clone());
        }
    };

    if let Some(scope) = scope.filter(|sc| sc.mode == "selected") {
        if !scope.strict || matches_model_scope(scope, &parent_key, &parent_key, &slider_keys) {
            add(Some(&policy.parent), &mut ordered);
        }
        // Prefer exact keys & slider models first, then remaining glob matches in candidate order.
        for pattern in &scope.patterns {
            if pattern == MODEL_SCOPE_INHERIT_TOKEN {
                add(Some(&policy.parent), &mut ordered);
            } else if pattern == MODEL_SCOPE_SLIDER_TOKEN {
                for slider_key in policy.slider_models.iter().filter(|k| slider_keys.contains(*k)) {
                    add(by_key.get(slider_key).copied(), &mut ordered);
                }
            } else if !pattern.contains('*') {
                add(by_key.get(pattern).copied(), &mut ordered);
            }
        }
        for candidate in dispatchable().filter(|c| matches_model_scope(scope, &c.key(), &parent_key, &slider_keys)) {
            add(Some(candidate), &mut ordered);
        }
        return ordered;
    }

    add(Some(&policy.parent), &mut ordered);
    if let Some(allowed) = policy.settings.as_ref().and_then(|s| s.allowed_models.as_ref()) {
        for key in allowed {
            add(by_key.get(key).copied(), &mut ordered);
        }
        return ordered;
    }
    // Without an allowlist, take models round-robin by provider (parent's provider first), in
    // discovery order, which lists each provider default first.
    let mut queues: Vec<(String, std::collections::VecDeque<&SubagentModelCandidate>)> =
        vec![(policy.parent.provider_id.clone(), std::collections::VecDeque::new())];
    for candidate in dispatchable() {
        match queues.iter_mut().find(|(id, _)| *id == candidate.provider_id) {
            Some((_, queue)) => queue.push_back(candidate),
            None => queues.push((candidate.provider_id.clone(), std::collections::VecDeque::from([candidate]))),
        }
    }
    while ordered.len() < MAX_SUBAGENT_MODEL_CHOICES && queues.iter().any(|(_, q)| !q.is_empty()) {
        for (_, queue) in &mut queues {
            add(queue.pop_front(), &mut ordered);
        }
    }
    ordered
}

/// `subagentModelToolOptions`: `None` when only the parent model is allowed, so the schema hides
/// both fields.
pub fn subagent_model_tool_options(
    policy: &SubagentModelPolicy,
) -> Option<crate::subagent_tool::SubagentModelToolOptions> {
    let models = requestable_subagent_models(policy);
    if models.is_empty() || (models.len() == 1 && models[0].key() == policy.parent.key()) {
        return None;
    }
    let ceiling = policy.settings.as_ref().and_then(|s| s.max_effort.as_deref());
    let efforts: Vec<String> = GENERATION_THINKING_LEVELS
        .iter()
        .filter(|level| ceiling.is_none_or(|c| effort_rank(level) <= effort_rank(c)))
        .map(|level| (*level).to_owned())
        .collect();
    let choices = models
        .into_iter()
        .map(|m| crate::subagent_tool::SubagentModelChoice {
            provider_id: m.provider_id,
            provider_label: m.provider_label,
            model_id: m.model_id,
            model_label: m.model_label,
        })
        .collect();
    Some(crate::subagent_tool::SubagentModelToolOptions { models: choices, efforts })
}

/// Provider catalog entry input to `subagent_model_candidates_from_settings`.
#[derive(Debug, Clone)]
pub struct SubagentProviderCatalogEntry {
    pub id: String,
    pub label: String,
    pub models: Vec<String>,
    pub default_model: Option<String>,
}

/// Discovers up to `MAX_SUBAGENT_MODEL_CANDIDATES` (128) non-ACP candidates from connected provider
/// catalogs without letting a large earlier catalog erase later providers, allowlisted models, or
/// locked role models (`subagentModelCandidatesFromSettings` with no Agent Slider models). Every
/// entry counts as connected; [`crate::model_runtime::subagent_model_candidates_from_connected`]
/// takes the key state, model metadata, and slider models.
pub fn subagent_model_candidates_from_settings(
    providers: &[SubagentProviderCatalogEntry],
    settings: Option<&SubagentModelSettings>,
) -> Vec<SubagentModelCandidate> {
    let connected: Vec<crate::model_runtime::SubagentConnectedProvider> = providers
        .iter()
        .map(|p| crate::model_runtime::SubagentConnectedProvider {
            id: p.id.clone(),
            label: p.label.clone(),
            needs_key: false,
            has_key: true,
            models: p.models.clone(),
            default_model: p.default_model.clone(),
            model_metadata: std::collections::BTreeMap::new(),
        })
        .collect();
    crate::model_runtime::subagent_model_candidates_from_connected(&connected, settings, &[])
}
