//! port-of: main/services/subagents/subagent-model-selection.test.ts

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_subagents::model_runtime::{
    SavedSubagentEffortFn, SubagentChildModelResolver, SubagentConnectedProvider, SubagentModelCost,
    SubagentModelResolverInput, SubagentModelRuntime, subagent_model_candidates_from_connected,
    subagent_model_runtime_facts,
};
use aiden_subagents::model_selection::{
    MAX_SUBAGENT_MODEL_CANDIDATES, SubagentModelCandidate, SubagentModelPolicy, SubagentModelRequest,
    SubagentModelRoleSetting, SubagentModelRuntimeFacts, SubagentModelSettings, finalize_subagent_model_with_policy,
    parse_subagent_model_settings, requestable_subagent_models, resolve_subagent_model_plan,
    subagent_model_tool_options,
};
use aiden_subagents::wire::{SubagentModelSelectionSource, SubagentRole};
use serde_json::json;
use tokio_util::sync::CancellationToken;

fn cand(provider: &str, model: &str) -> SubagentModelCandidate {
    SubagentModelCandidate {
        provider_id: provider.to_owned(),
        provider_label: provider.to_owned(),
        model_id: model.to_owned(),
        model_label: model.to_owned(),
    }
}

fn sonnet() -> SubagentModelCandidate {
    cand("anthropic", "claude-sonnet")
}
fn haiku() -> SubagentModelCandidate {
    cand("anthropic", "claude-haiku")
}
fn mini() -> SubagentModelCandidate {
    cand("openai", "gpt-mini")
}
fn opus() -> SubagentModelCandidate {
    cand("openai", "gpt-large")
}
fn local() -> SubagentModelCandidate {
    cand("ollama", "qwen")
}

fn make_policy(settings: Option<SubagentModelSettings>, overrides_allowed: bool) -> SubagentModelPolicy {
    SubagentModelPolicy {
        parent: sonnet(),
        parent_effort: "high".to_owned(),
        candidates: vec![sonnet(), haiku(), mini(), opus(), local()],
        overrides_allowed,
        settings,
        slider_models: Vec::new(),
    }
}

fn facts_for(key: &str) -> SubagentModelRuntimeFacts {
    match key {
        "anthropic/claude-sonnet" => SubagentModelRuntimeFacts {
            supported_efforts: vec!["off".into(), "low".into(), "medium".into(), "high".into(), "max".into()],
            default_effort: "medium".into(),
            local: false,
            cost_usd_per_m_output: Some(15.0),
            cost_usd_per_m_input: Some(3.0),
        },
        "anthropic/claude-haiku" => SubagentModelRuntimeFacts {
            supported_efforts: vec!["off".into(), "low".into(), "medium".into(), "high".into()],
            default_effort: "low".into(),
            local: false,
            cost_usd_per_m_output: Some(5.0),
            cost_usd_per_m_input: Some(1.0),
        },
        "openai/gpt-mini" => SubagentModelRuntimeFacts {
            supported_efforts: vec!["low".into(), "medium".into(), "high".into()],
            default_effort: "medium".into(),
            local: false,
            cost_usd_per_m_output: Some(2.0),
            cost_usd_per_m_input: Some(0.5),
        },
        "openai/gpt-large" => SubagentModelRuntimeFacts {
            supported_efforts: vec!["low".into(), "medium".into(), "high".into(), "xhigh".into()],
            default_effort: "medium".into(),
            local: false,
            cost_usd_per_m_output: Some(40.0),
            cost_usd_per_m_input: Some(10.0),
        },
        _ => SubagentModelRuntimeFacts {
            supported_efforts: vec!["off".into()],
            default_effort: "off".into(),
            local: true,
            cost_usd_per_m_output: None,
            cost_usd_per_m_input: None,
        },
    }
}

fn select(
    req: SubagentModelRequest,
    policy: &SubagentModelPolicy,
) -> Result<aiden_subagents::model_selection::SubagentModelSelection, String> {
    let plan = resolve_subagent_model_plan(policy, &req)?;
    let child_facts = facts_for(&plan.candidate.key());
    let parent_facts = facts_for(&policy.parent.key());
    finalize_subagent_model_with_policy(policy, &plan, &child_facts, Some(&parent_facts))
}

fn req(role: SubagentRole, model: Option<&str>, effort: Option<&str>) -> SubagentModelRequest {
    SubagentModelRequest {
        role,
        custom_agent_name: None,
        model: model.map(str::to_owned),
        effort: effort.map(str::to_owned),
    }
}

/// ts: a child with no arguments or settings inherits the parent model and effort
#[test]
fn child_with_no_arguments_or_settings_inherits_parent_model_and_effort() {
    let pol = make_policy(None, true);
    let val = select(req(SubagentRole::Scout, None, None), &pol).unwrap();
    assert_eq!(val.provider_id, "anthropic");
    assert_eq!(val.model_id, "claude-sonnet");
    assert_eq!(val.effort, "high");
    assert_eq!(val.model_source, SubagentModelSelectionSource::Inherited);
    assert_eq!(val.effort_source, SubagentModelSelectionSource::Inherited);
}

/// ts: a requested model without an effort uses that model's default, not the parent's
#[test]
fn requested_model_without_effort_uses_that_models_default_not_parents() {
    let pol = make_policy(None, true);
    let val = select(req(SubagentRole::Scout, Some("anthropic/claude-haiku"), None), &pol).unwrap();
    assert_eq!(val.model_id, "claude-haiku");
    assert_eq!(val.effort, "low");
    assert_eq!(val.model_source, SubagentModelSelectionSource::Requested);
}

/// ts: a requested effort alone is validated against the inherited parent model
#[test]
fn requested_effort_alone_is_validated_against_inherited_parent_model() {
    let pol = make_policy(None, true);
    assert_eq!(select(req(SubagentRole::Scout, None, Some("max")), &pol).unwrap().effort, "max");
    let err = select(req(SubagentRole::Scout, Some("anthropic/claude-haiku"), Some("max")), &pol).unwrap_err();
    assert!(err.contains("not supported by anthropic/claude-haiku"));
    assert!(err.contains("Supported efforts: off, low, medium, high."));
}

/// ts: an unknown model is refused with the allowed list instead of falling back
#[test]
fn unknown_model_is_refused_with_allowed_list_instead_of_falling_back() {
    let pol = make_policy(None, true);
    let err = select(req(SubagentRole::Scout, Some("anthropic/claude-made-up"), None), &pol).unwrap_err();
    assert!(err.contains("not available for subagents"));
    assert!(err.contains("anthropic/claude-sonnet"));
    assert!(err.contains("openai/gpt-mini"));
}

/// ts: explicit arguments beat configured defaults, which beat the parent
#[test]
fn explicit_arguments_beat_configured_defaults_which_beat_parent() {
    let mut roles = HashMap::new();
    roles.insert(
        SubagentRole::Reviewer,
        SubagentModelRoleSetting {
            model: Some("anthropic/claude-haiku".into()),
            effort: Some("medium".into()),
            locked: false,
        },
    );
    let pol = make_policy(
        Some(SubagentModelSettings {
            default_model: Some("openai/gpt-mini".into()),
            allowed_models: Some(vec!["anthropic/claude-haiku".into(), "openai/gpt-mini".into()]),
            roles,
            ..Default::default()
        }),
        true,
    );
    assert_eq!(select(req(SubagentRole::Scout, None, None), &pol).unwrap().model_id, "gpt-mini");
    let rev = select(req(SubagentRole::Reviewer, None, None), &pol).unwrap();
    assert_eq!(rev.model_id, "claude-haiku");
    assert_eq!(rev.effort, "medium");
    assert_eq!(rev.model_source, SubagentModelSelectionSource::Configured);
    let explicit = select(req(SubagentRole::Reviewer, Some("anthropic/claude-sonnet"), None), &pol).unwrap();
    assert_eq!(explicit.model_id, "claude-sonnet");
    assert_eq!(explicit.effort, "high");
}

/// ts: a locked role applies last and overrides explicit arguments with a visible warning
#[test]
fn locked_role_applies_last_and_overrides_explicit_arguments_with_visible_warning() {
    let mut roles = HashMap::new();
    roles.insert(
        SubagentRole::Implementer,
        SubagentModelRoleSetting { model: Some("openai/gpt-mini".into()), effort: Some("low".into()), locked: true },
    );
    let pol = make_policy(Some(SubagentModelSettings { roles, ..Default::default() }), true);
    let val = select(req(SubagentRole::Implementer, Some("anthropic/claude-haiku"), Some("high")), &pol).unwrap();
    assert_eq!(val.model_id, "gpt-mini");
    assert_eq!(val.effort, "low");
    assert_eq!(val.model_source, SubagentModelSelectionSource::RoleLocked);
    assert!(val.warnings.join(" ").contains("locked"));
}

/// ts: a lock-only role setting is kept and still ignores spawn arguments
#[test]
fn lock_only_role_setting_is_kept_and_still_ignores_spawn_arguments() {
    let settings = parse_subagent_model_settings(&json!({ "roles": { "implementer": { "locked": true } } })).unwrap();
    let mut lock_only = HashMap::new();
    lock_only.insert(SubagentRole::Implementer, SubagentModelRoleSetting { model: None, effort: None, locked: true });
    assert_eq!(settings, SubagentModelSettings { roles: lock_only, ..Default::default() });
    let pol = make_policy(Some(settings), true);
    let val = select(req(SubagentRole::Implementer, Some("openai/gpt-mini"), Some("low")), &pol).unwrap();
    assert_eq!(val.provider_id, "anthropic");
    assert_eq!(val.model_id, "claude-sonnet");
    assert_eq!(val.effort, "high");
    assert_eq!(val.model_source, SubagentModelSelectionSource::Inherited);
    assert_eq!(val.effort_source, SubagentModelSelectionSource::Inherited);
    assert!(val.warnings.join(" ").contains("locked by settings"));
}

/// ts: a disconnected configured model is reported and the parent is used
#[test]
fn disconnected_configured_model_is_reported_and_parent_is_used() {
    let pol = make_policy(
        Some(SubagentModelSettings { default_model: Some("gone/model".into()), ..Default::default() }),
        true,
    );
    let val = select(req(SubagentRole::Scout, None, None), &pol).unwrap();
    assert_eq!(val.model_id, "claude-sonnet");
    assert!(val.warnings.join(" ").contains("gone/model is not connected"));
}

/// ts: the effort ceiling refuses explicit picks and caps configured ones
#[test]
fn effort_ceiling_refuses_explicit_picks_and_caps_configured_ones() {
    let pol = make_policy(
        Some(SubagentModelSettings {
            max_effort: Some("medium".into()),
            default_effort: Some("high".into()),
            ..Default::default()
        }),
        true,
    );
    assert!(
        select(req(SubagentRole::Scout, None, Some("high")), &pol)
            .unwrap_err()
            .contains("exceeds the subagent effort ceiling (medium)")
    );
    assert_eq!(select(req(SubagentRole::Scout, Some("openai/gpt-mini"), None), &pol).unwrap().effort, "medium");
    let configured = select(req(SubagentRole::Scout, None, None), &pol).unwrap();
    assert_eq!(configured.effort, "medium");
    assert!(configured.warnings.join(" ").contains("ceiling"));
}

/// ts: an agent cannot pick a costlier hosted model unless settings allow it
#[test]
fn agent_cannot_pick_costlier_hosted_model_unless_settings_allow_it() {
    let settings = SubagentModelSettings {
        allowed_models: Some(vec!["openai/gpt-large".into(), "ollama/qwen".into(), "openai/gpt-mini".into()]),
        ..Default::default()
    };
    let pol = make_policy(Some(settings.clone()), true);
    assert!(
        select(req(SubagentRole::Scout, Some("openai/gpt-large"), None), &pol)
            .unwrap_err()
            .contains("costs more than the current model")
    );
    assert_eq!(select(req(SubagentRole::Scout, Some("openai/gpt-mini"), None), &pol).unwrap().model_id, "gpt-mini");
    assert_eq!(select(req(SubagentRole::Scout, Some("ollama/qwen"), None), &pol).unwrap().model_id, "qwen");
    let mut allowed = settings;
    allowed.allow_costlier_models = Some(true);
    assert_eq!(
        select(req(SubagentRole::Scout, Some("openai/gpt-large"), None), &make_policy(Some(allowed), true))
            .unwrap()
            .model_id,
        "gpt-large"
    );
}

/// ts: bot and Assistant generations cannot change the child model or effort
#[test]
fn bot_and_assistant_generations_cannot_change_child_model_or_effort() {
    let pol = make_policy(
        Some(SubagentModelSettings { default_model: Some("openai/gpt-mini".into()), ..Default::default() }),
        false,
    );
    assert!(subagent_model_tool_options(&pol).is_none());
    assert_eq!(select(req(SubagentRole::Scout, None, None), &pol).unwrap().model_id, "claude-sonnet");
    let model_err = select(req(SubagentRole::Scout, Some("openai/gpt-mini"), None), &pol).unwrap_err();
    assert!(model_err.contains("overrides are not available"), "{model_err}");
    let effort_err = select(req(SubagentRole::Scout, None, Some("low")), &pol).unwrap_err();
    assert!(effort_err.contains("effort overrides are not available"), "{effort_err}");
}

/// ts: the listed set stays small, starts with the parent, and hides when only the parent is allowed
#[test]
fn listed_set_stays_small_starts_with_parent_and_hides_when_only_parent_is_allowed() {
    let mut many = vec![sonnet()];
    for i in 0..12 {
        many.push(cand(&format!("provider-{i}"), "model"));
    }
    let mut pol = make_policy(None, true);
    pol.candidates = many;
    let listed = requestable_subagent_models(&pol);
    assert_eq!(listed.len(), 6);
    assert_eq!(listed[0].key(), "anthropic/claude-sonnet");

    let mut parent_only = make_policy(None, true);
    parent_only.candidates = vec![sonnet()];
    assert!(subagent_model_tool_options(&parent_only).is_none());
    assert!(
        subagent_model_tool_options(&make_policy(
            Some(SubagentModelSettings { allowed_models: Some(Vec::new()), ..Default::default() }),
            true,
        ))
        .is_none()
    );
    let opts = subagent_model_tool_options(&make_policy(
        Some(SubagentModelSettings { max_effort: Some("medium".into()), ..Default::default() }),
        true,
    ))
    .unwrap();
    assert_eq!(opts.efforts, vec!["off".to_owned(), "low".to_owned(), "medium".to_owned()]);
}

/// ts: model settings parsing drops invalid fields instead of rejecting the whole object
#[test]
fn model_settings_parsing_drops_invalid_fields_instead_of_rejecting_whole_object() {
    let parsed = parse_subagent_model_settings(&json!({
        "defaultModel": "no-slash",
        "defaultEffort": "high",
        "maxEffort": "turbo",
        "allowedModels": ["openai/gpt-mini", 4, "openai/gpt-mini"],
        "roles": {
            "scout": { "model": "openai/gpt-mini", "locked": true },
            "implementer": { "locked": true },
            "wizard": { "model": "a/b" }
        }
    }))
    .unwrap();
    let mut roles = HashMap::new();
    roles.insert(
        SubagentRole::Scout,
        SubagentModelRoleSetting { model: Some("openai/gpt-mini".into()), effort: None, locked: true },
    );
    roles.insert(SubagentRole::Implementer, SubagentModelRoleSetting { model: None, effort: None, locked: true });
    assert_eq!(
        parsed,
        SubagentModelSettings {
            default_effort: Some("high".into()),
            allowed_models: Some(vec!["openai/gpt-mini".to_owned()]),
            roles,
            ..Default::default()
        }
    );
    assert!(parse_subagent_model_settings(&json!("nope")).is_none());
}

/// rust-only: the saved scope, named helpers, aliases and resume choice are read too, without what
/// is invalid in them (`parseSubagentModelSettings`, subagent-model-selection.ts:299-355)
#[test]
fn model_settings_parsing_reads_the_scope_the_named_helpers_the_aliases_and_the_resume_choice() {
    let parsed = parse_subagent_model_settings(&json!({
        "autoResumeOnReopen": false,
        "modelScope": { "mode": "selected", "patterns": ["inherit", "a?b", "inherit", "openai/*", 4], "strict": true },
        "customAgents": {
            "release-notes": { "model": "openai/gpt-mini", "effort": "turbo" },
            "empty": { "model": "no-slash" },
            "constructor": { "locked": true }
        },
        "modelResponseAliases": {
            "openai/gpt-mini": ["gpt-mini-2026", "gpt-mini-2026", "gpt-*"],
            "no-slash": ["gpt-mini-2026"]
        }
    }))
    .unwrap();
    let release_notes = SubagentModelRoleSetting { model: Some("openai/gpt-mini".into()), effort: None, locked: false };
    assert_eq!(
        parsed,
        SubagentModelSettings {
            auto_resume_on_reopen: Some(false),
            model_scope: Some(aiden_subagents::model_selection::SubagentModelScopeSetting {
                mode: "selected".into(),
                patterns: vec!["inherit".into(), "openai/*".into()],
                strict: true,
            }),
            custom_agents: HashMap::from([("release-notes".to_owned(), release_notes)]),
            model_response_aliases: Some(HashMap::from([(
                "openai/gpt-mini".to_owned(),
                vec!["gpt-mini-2026".to_owned()],
            )])),
            ..Default::default()
        }
    );
    assert!(parse_subagent_model_settings(&json!({ "modelScope": { "mode": "some" } })).is_none(), "nothing valid");
}

/// TS `runtime(providerId, modelId, reasoning, deployment?)`.
fn runtime(provider_id: &str, model_id: &str, reasoning: bool, deployment: Option<&str>) -> Arc<SubagentModelRuntime> {
    Arc::new(SubagentModelRuntime {
        provider_id: provider_id.to_owned(),
        deployment: deployment.map(str::to_owned),
        base_url: None,
        model_id: model_id.to_owned(),
        reasoning,
        thinking_level_map: None,
        cost: Some(SubagentModelCost { input: 1.0, output: 2.0 }),
        context_window: None,
    })
}

fn connected(id: &str, label: &str, models: &[&str], default_model: &str) -> SubagentConnectedProvider {
    SubagentConnectedProvider {
        id: id.to_owned(),
        label: label.to_owned(),
        needs_key: true,
        has_key: true,
        models: models.iter().map(|m| (*m).to_owned()).collect(),
        default_model: Some(default_model.to_owned()),
        model_metadata: Default::default(),
    }
}

fn no_saved_effort() -> SavedSubagentEffortFn {
    Arc::new(|_, _| None)
}

/// ts: runtime facts expose only the efforts Pi would send unchanged
#[test]
fn runtime_facts_expose_only_efforts_pi_would_send_unchanged() {
    let plain = subagent_model_runtime_facts(&runtime("custom", "plain", false, None), None);
    assert_eq!(plain.supported_efforts, vec!["off".to_owned()]);
    assert_eq!(plain.default_effort, "off");
    let local = subagent_model_runtime_facts(&runtime("custom", "plain", false, Some("local")), None);
    assert!(local.local);
}

/// ts: the child resolver resolves each distinct model once and reuses the parent runtime by identity
#[tokio::test]
async fn child_resolver_resolves_each_distinct_model_once_and_reuses_parent_runtime() {
    let parent_runtime = runtime("anthropic", "claude-sonnet", false, None);
    let resolved = Arc::new(Mutex::new(Vec::<String>::new()));
    let log = Arc::clone(&resolved);
    let mut pol =
        make_policy(Some(SubagentModelSettings { allow_costlier_models: Some(true), ..Default::default() }), true);
    pol.parent_effort = "off".to_owned();
    let resolve = SubagentChildModelResolver::new(SubagentModelResolverInput {
        policy: pol,
        parent_runtime: Arc::clone(&parent_runtime),
        saved_effort: no_saved_effort(),
        resolve_runtime: Arc::new(move |provider_id: String, model_id: String, _signal| {
            log.lock().unwrap().push(format!("{provider_id}/{model_id}"));
            Box::pin(async move { Ok(runtime(&provider_id, &model_id, false, None)) })
        }),
    });
    let signal = CancellationToken::new();
    let inherited = resolve.resolve(&req(SubagentRole::Scout, None, None), &signal).await.unwrap();
    assert!(Arc::ptr_eq(&inherited.runtime, &parent_runtime));
    let first = resolve.resolve(&req(SubagentRole::Scout, Some("openai/gpt-mini"), None), &signal).await.unwrap();
    let second = resolve.resolve(&req(SubagentRole::Planner, Some("openai/gpt-mini"), None), &signal).await.unwrap();
    assert!(Arc::ptr_eq(&first.runtime, &second.runtime));
    assert_eq!(*resolved.lock().unwrap(), vec!["openai/gpt-mini".to_owned()]);
    let err =
        resolve.resolve(&req(SubagentRole::Scout, Some("openai/gpt-mini"), Some("high")), &signal).await.unwrap_err();
    assert!(err.contains("Supported efforts: off"), "{err}");
}

/// ts: ACP models cannot be offered, requested, or selected by saved child defaults
#[test]
fn acp_models_cannot_be_offered_requested_or_selected_by_saved_child_defaults() {
    let providers = vec![
        connected("openai", "OpenAI", &["gpt-mini"], "gpt-mini"),
        connected("antigravity", "Antigravity", &["gemini-3-flash"], "gemini-3-flash"),
    ];
    let acp_key = "antigravity/gemini-3-flash";
    let mut roles = HashMap::new();
    roles.insert(
        SubagentRole::Planner,
        SubagentModelRoleSetting { model: Some(acp_key.into()), effort: None, locked: true },
    );
    let settings = SubagentModelSettings {
        default_model: Some(acp_key.into()),
        allowed_models: Some(vec![acp_key.into()]),
        roles,
        ..Default::default()
    };
    let candidates = subagent_model_candidates_from_connected(&providers, Some(&settings), &[]);
    assert_eq!(candidates.iter().map(SubagentModelCandidate::key).collect::<Vec<_>>(), vec!["openai/gpt-mini"]);

    let current = SubagentModelPolicy {
        parent: mini(),
        parent_effort: "off".into(),
        candidates: candidates.clone(),
        overrides_allowed: true,
        settings: Some(settings),
        slider_models: Vec::new(),
    };
    assert_eq!(
        requestable_subagent_models(&current).iter().map(SubagentModelCandidate::key).collect::<Vec<_>>(),
        vec!["openai/gpt-mini"]
    );
    let mut stale_candidates = candidates;
    stale_candidates.push(SubagentModelCandidate {
        provider_id: "antigravity".into(),
        provider_label: "Antigravity".into(),
        model_id: "gemini-3-flash".into(),
        model_label: "Gemini 3 Flash".into(),
    });
    let stale_policy = SubagentModelPolicy { candidates: stale_candidates, ..current.clone() };
    assert_eq!(
        requestable_subagent_models(&stale_policy).iter().map(SubagentModelCandidate::key).collect::<Vec<_>>(),
        vec!["openai/gpt-mini"]
    );
    let req_err = resolve_subagent_model_plan(&current, &req(SubagentRole::Scout, Some(acp_key), None)).unwrap_err();
    assert!(req_err.contains("overrides are not available"), "{req_err}");
    let stale_default = resolve_subagent_model_plan(&stale_policy, &req(SubagentRole::Scout, None, None)).unwrap();
    assert_eq!(stale_default.candidate.key(), "openai/gpt-mini");

    for role in [SubagentRole::Scout, SubagentRole::Planner] {
        let plan = resolve_subagent_model_plan(&current, &req(role, None, None)).unwrap();
        assert_eq!(plan.candidate.key(), "openai/gpt-mini");
        assert!(plan.warnings.join(" ").contains("cannot run as a subagent"));
    }
}

/// ts: child resolution rejects an ACP runtime before child dispatch
#[tokio::test]
async fn child_resolution_rejects_acp_runtime_before_child_dispatch() {
    let resolve = SubagentChildModelResolver::new(SubagentModelResolverInput {
        policy: SubagentModelPolicy {
            parent: mini(),
            parent_effort: "off".into(),
            candidates: vec![mini(), haiku()],
            overrides_allowed: true,
            settings: Some(SubagentModelSettings {
                allowed_models: Some(vec!["anthropic/claude-haiku".into()]),
                ..Default::default()
            }),
            slider_models: Vec::new(),
        },
        parent_runtime: runtime("openai", "gpt-mini", false, None),
        saved_effort: no_saved_effort(),
        resolve_runtime: Arc::new(|_, _, _| {
            Box::pin(async { Ok(runtime("antigravity", "gemini-3-flash", false, None)) })
        }),
    });
    let err = resolve
        .resolve(&req(SubagentRole::Scout, Some("anthropic/claude-haiku"), None), &CancellationToken::new())
        .await
        .unwrap_err();
    assert!(err.contains("Subagents are not available for agent-backed providers"), "{err}");
}

/// ts: a large earlier catalog does not erase a later provider or its allowlisted model
#[test]
fn large_earlier_catalog_does_not_erase_later_provider_or_allowlisted_model() {
    let first_models: Vec<String> = (0..150).map(|i| format!("catalog-{i}")).collect();
    let late_key = "second/late-default";
    let first_refs: Vec<&str> = first_models.iter().map(String::as_str).collect();
    let providers = vec![
        connected("first", "First", &first_refs, "catalog-0"),
        connected("second", "Second", &["late-default"], "late-default"),
    ];
    let discovered = subagent_model_candidates_from_connected(&providers, None, &[]);
    assert!(discovered.len() <= MAX_SUBAGENT_MODEL_CANDIDATES);
    assert!(discovered.iter().any(|c| c.key() == late_key));
    assert!(discovered.iter().any(|c| c.provider_id == "first"));

    let buried_key = "first/catalog-149";
    let settings =
        SubagentModelSettings { allowed_models: Some(vec![late_key.into(), buried_key.into()]), ..Default::default() };
    let with_allow = subagent_model_candidates_from_connected(&providers, Some(&settings), &[]);
    assert!(with_allow.iter().any(|c| c.key() == late_key));
    assert!(with_allow.iter().any(|c| c.key() == buried_key));
    let listed = requestable_subagent_models(&SubagentModelPolicy {
        parent: cand("first", "catalog-0"),
        parent_effort: "high".into(),
        candidates: with_allow.clone(),
        overrides_allowed: true,
        settings: Some(settings),
        slider_models: Vec::new(),
    });
    assert_eq!(
        listed.iter().map(SubagentModelCandidate::key).collect::<Vec<_>>(),
        vec!["first/catalog-0", late_key, buried_key]
    );
    let planned = resolve_subagent_model_plan(
        &SubagentModelPolicy {
            parent: cand("first", "catalog-0"),
            parent_effort: "high".into(),
            candidates: with_allow,
            overrides_allowed: true,
            settings: Some(SubagentModelSettings { default_model: Some(late_key.into()), ..Default::default() }),
            slider_models: Vec::new(),
        },
        &req(SubagentRole::Scout, None, None),
    )
    .unwrap();
    assert_eq!(planned.candidate.provider_id, "second");
}

/// ts: a full allowlist does not drop a connected locked role model
#[test]
fn full_allowlist_does_not_drop_connected_locked_role_model() {
    let first_models: Vec<String> = (0..128).map(|i| format!("model-{i}")).collect();
    let role_key = "second/role-model";
    let mut roles = HashMap::new();
    roles.insert(
        SubagentRole::Implementer,
        SubagentModelRoleSetting { model: Some(role_key.into()), effort: None, locked: true },
    );
    let settings = SubagentModelSettings {
        allowed_models: Some(first_models.iter().map(|m| format!("first/{m}")).collect()),
        roles,
        ..Default::default()
    };
    let first_refs: Vec<&str> = first_models.iter().map(String::as_str).collect();
    let providers = vec![
        connected("first", "First", &first_refs, "model-0"),
        connected("second", "Second", &["role-model"], "role-model"),
    ];
    let candidates = subagent_model_candidates_from_connected(&providers, Some(&settings), &[]);
    assert!(candidates.iter().any(|c| c.key() == role_key));
    let planned = resolve_subagent_model_plan(
        &SubagentModelPolicy {
            parent: cand("first", "model-0"),
            parent_effort: "high".into(),
            candidates,
            overrides_allowed: true,
            settings: Some(settings),
            slider_models: Vec::new(),
        },
        &req(SubagentRole::Implementer, Some("first/model-1"), None),
    )
    .unwrap();
    assert_eq!(planned.model_source, SubagentModelSelectionSource::RoleLocked);
    assert_eq!(planned.candidate.key(), role_key);
    assert!(!planned.warnings.iter().any(|w| w.contains("not connected")));
}
