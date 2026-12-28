//! port-of: main/services/subagents/subagent-model-verification.test.ts
//!
//! The retry/resume propagation case (#181-3) drives the tools crate's retry adapters and lives in
//! `rust/crates/aiden-subagent-tools/tests/parity/subagent_model_verification_retry.rs`.

use std::collections::HashMap;
use std::sync::Arc;

use aiden_core::FakeClock;
use aiden_subagents::authority_v2::{
    CreateSubagentAuthorityV2Input, SubagentBudgetV2, SubagentCapabilitySetV2, create_subagent_authority_v2,
};
use aiden_subagents::background_runtime::{
    AcceptBackgroundRunInput, BackgroundLifecycleHooks, BackgroundManagementAction, BackgroundManagementRequest,
    BackgroundSubagentLifecycleV2, MemoryBackgroundSubagentStore,
};
use aiden_subagents::feature_flag::SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG;
use aiden_subagents::model_selection::{
    SubagentModelCandidate, SubagentModelPolicy, SubagentModelRequest, SubagentModelRoleSetting,
    SubagentModelScopeSetting, SubagentModelSettings, SubagentResponseModelVerification, matches_model_scope_glob,
    parse_subagent_model_response_aliases_strict, parse_subagent_model_settings_strict, resolve_subagent_model_plan,
    subagent_model_tool_options, verify_subagent_response_model,
};
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentModelSelectionSource, SubagentRole, SubagentRunSnapshotV2,
    SubagentRunStateV2, SubagentRunUsageSummaryV2, merge_monotonic_subagent_run_usage, parse_subagent_run_snapshot_v2,
    project_subagent_run_snapshot_to_v1,
};
use serde_json::json;

/// ts: verifySubagentResponseModel accepts exact matches and exact aliases and fails closed on mismatch or missing model
#[test]
fn verify_subagent_response_model_accepts_exact_and_aliases_and_fails_closed() {
    let aliases =
        HashMap::from([("anthropic/claude-sonnet-4".to_owned(), vec!["claude-sonnet-4-20250514".to_owned()])]);
    assert_eq!(
        verify_subagent_response_model("anthropic", "claude-sonnet-4", Some("claude-sonnet-4"), None),
        SubagentResponseModelVerification::Ok
    );
    assert_eq!(
        verify_subagent_response_model("anthropic", "claude-sonnet-4", Some("anthropic/claude-sonnet-4"), None),
        SubagentResponseModelVerification::Ok
    );
    assert_eq!(
        verify_subagent_response_model("openrouter", "anthropic/claude-sonnet-4", Some("claude-sonnet-4"), None),
        SubagentResponseModelVerification::Ok
    );
    assert_eq!(
        verify_subagent_response_model(
            "anthropic",
            "claude-sonnet-4",
            Some("claude-sonnet-4-20250514"),
            Some(&aliases)
        ),
        SubagentResponseModelVerification::Ok
    );

    for bad in [
        Some("CLAUDE-SONNET-4"),
        Some("claude-sonnet-4-mini"),
        Some("claude-sonnet-*"),
        Some("gpt-4.1-mini"),
        Some(""),
        Some("   "),
        None,
    ] {
        let res = verify_subagent_response_model("anthropic", "claude-sonnet-4", bad, Some(&aliases));
        assert!(matches!(res, SubagentResponseModelVerification::Failed { .. }));
    }

    let injected_str = format!("bad\u{202e}\n\x07{}", "x".repeat(300));
    let SubagentResponseModelVerification::Failed { message, .. } =
        verify_subagent_response_model("anthropic", "claude-sonnet-4", Some(&injected_str), None)
    else {
        panic!("expected failure");
    };
    assert!(!message.contains('\n'));
    assert!(!message.contains('\r'));
    assert!(!message.contains('\x07'));
    assert!(!message.contains('\u{202e}'));
    assert!(message.chars().count() < 400);
}

/// ts: parseSubagentModelResponseAliasesStrict rejects wildcards, invalid keys, and prototype keys
#[test]
fn parse_response_aliases_strict_rejects_wildcards_invalid_keys_and_proto_keys() {
    let ok = parse_subagent_model_response_aliases_strict(&json!({
        "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"]
    }))
    .unwrap();
    assert_eq!(ok["anthropic/claude-sonnet-4"], vec!["claude-sonnet-4-20250514".to_owned()]);

    assert!(
        parse_subagent_model_response_aliases_strict(&json!({ "anthropic/claude-sonnet-4": ["claude-*"] }))
            .unwrap_err()
            .contains("wildcards")
    );
    assert!(
        parse_subagent_model_response_aliases_strict(&json!({ "no-slash": ["x"] }))
            .unwrap_err()
            .contains("provider/model")
    );
    assert!(
        parse_subagent_model_response_aliases_strict(&json!({ "__proto__": ["evil"] }))
            .unwrap_err()
            .contains("disallowed")
    );
}

// ----------------------------------------------------------------------------------------------
// runSubagentChild harness: the TS fake child (`createChild` whose `prompt` emits `message_end`).
// ----------------------------------------------------------------------------------------------

mod run_child {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use aiden_subagents::child_runtime::{
        AssembledChildTool, BoxFuture, ProductionChildToolsAssembly, SubagentBeforeToolCallDecision,
        SubagentBeforeToolCallFn, SubagentChildContentBlock, SubagentChildEvent, SubagentChildEventListener,
        SubagentChildMessage, SubagentChildMessageUsage, SubagentChildPromptOutcome, SubagentChildSession,
        SubagentChildSessionInput, SubagentChildSessionOptions, SubagentChildSessionPolicy, SubagentChildTelemetrySink,
        SubagentResponseModelVerificationPolicy,
    };
    use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult};
    use aiden_subagents::wire::SubagentContextModeV2;

    /// TS `assistantMessage(overrides)`.
    pub fn assistant_message(
        model: &str,
        stop_reason: &str,
        content: Vec<SubagentChildContentBlock>,
    ) -> SubagentChildMessage {
        SubagentChildMessage {
            role: "assistant".to_owned(),
            content,
            stop_reason: stop_reason.to_owned(),
            error_message: None,
            total_tokens: 3_350,
            timestamp: 1_000,
            model: Some(model.to_owned()),
            usage: Some(SubagentChildMessageUsage {
                input: 1_000,
                output: 250,
                cache_read: 2_000,
                cache_write: 100,
                cost_total: Some(0.007_725),
            }),
        }
    }

    pub struct Probe {
        pub tool_executed: AtomicBool,
        pub usage_recorded: AtomicUsize,
        pub cancelled_with: Mutex<Option<String>>,
        pub before_tool_decision: Mutex<Option<SubagentBeforeToolCallDecision>>,
    }

    struct Telemetry(Arc<Probe>);
    impl SubagentChildTelemetrySink for Telemetry {
        fn usage(&self, _total_tokens: u64) {
            self.0.usage_recorded.fetch_add(1, Ordering::SeqCst);
        }
    }

    pub enum Script {
        /// The mismatched tool-use turn, then an immediate `beforeToolCall` on the same tick.
        MismatchThenTool,
        /// One settled text turn answered by `model`.
        Text(String),
    }

    struct FakeChild {
        listeners: Mutex<Vec<SubagentChildEventListener>>,
        before_tool_call: Option<SubagentBeforeToolCallFn>,
        tools: Vec<AssembledChildTool>,
        probe: Arc<Probe>,
        script: Arc<Script>,
    }

    impl FakeChild {
        fn emit(&self, ev: SubagentChildEvent) {
            let ls = self.listeners.lock().unwrap().clone();
            for l in ls {
                l(ev.clone());
            }
        }
    }

    impl SubagentChildSession for FakeChild {
        fn subscribe(&self, listener: SubagentChildEventListener) {
            self.listeners.lock().unwrap().push(listener);
        }
        fn state_messages(&self) -> Vec<SubagentChildMessage> {
            Vec::new()
        }
        fn prompt<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn cancel(&self) {
            self.cancel_with_reason("cancelled");
        }
        fn cancel_with_reason(&self, reason: &str) {
            *self.probe.cancelled_with.lock().unwrap() = Some(reason.to_owned());
        }
        fn prompt_outcome<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<SubagentChildPromptOutcome, String>> {
            Box::pin(async move {
                match self.script.as_ref() {
                    Script::MismatchThenTool => {
                        let wrong = assistant_message(
                            "gpt-4o-mini-spoofed",
                            "toolUse",
                            vec![SubagentChildContentBlock::ToolCall {
                                id: "tc-1".to_owned(),
                                name: "read_file".to_owned(),
                                arguments: serde_json::json!({}),
                            }],
                        );
                        self.emit(SubagentChildEvent::MessageEnd { message: wrong });
                        let decision = match self.before_tool_call.as_ref() {
                            Some(cb) => cb("tc-1".to_owned(), "read_file".to_owned(), serde_json::json!({})).await,
                            None => None,
                        };
                        if !decision.as_ref().is_some_and(|d| d.block) {
                            let tool = self.tools.iter().find(|t| t.name == "read_file").expect("probe mounted");
                            drop(tool.invoke("tc-1", serde_json::json!({})).await);
                        }
                        *self.probe.before_tool_decision.lock().unwrap() = decision;
                        Ok(SubagentChildPromptOutcome::AppCancelled)
                    }
                    Script::Text(model) => {
                        let msg = assistant_message(
                            model,
                            "stop",
                            vec![SubagentChildContentBlock::Text {
                                text: "All clear.".to_owned(),
                                text_signature: None,
                            }],
                        );
                        self.emit(SubagentChildEvent::MessageEnd { message: msg });
                        Ok(SubagentChildPromptOutcome::Completed)
                    }
                }
            })
        }
    }

    /// TS `runSubagentChild({ runtime: makeRuntime("anthropic", "claude-sonnet-4"), ... })`.
    pub async fn run(
        label: &str,
        script: Script,
        response_model_verification: Option<SubagentResponseModelVerificationPolicy>,
    ) -> (SubagentTaskResult, Arc<Probe>) {
        let probe = Arc::new(Probe {
            tool_executed: AtomicBool::new(false),
            usage_recorded: AtomicUsize::new(0),
            cancelled_with: Mutex::new(None),
            before_tool_decision: Mutex::new(None),
        });
        let request: SubagentTaskRequest =
            serde_json::from_value(serde_json::json!({ "role": "scout", "label": label, "task": "Inspect repo" }))
                .unwrap();
        let script = Arc::new(script);
        let probe_for_tool = Arc::clone(&probe);
        let probe_for_child = Arc::clone(&probe);
        let probe_tool = AssembledChildTool {
            name: "read_file".to_owned(),
            label: "Read file".to_owned(),
            description: "Read file".to_owned(),
            parameters: serde_json::json!({ "type": "object", "properties": {} }),
            execute: Arc::new(move |_id, _args| {
                probe_for_tool.tool_executed.store(true, Ordering::SeqCst);
                Box::pin(async { Ok(aiden_agent_core::AgentToolResult::text("should never run")) })
            }),
        };
        let tools = Arc::new(Mutex::new(Some(vec![probe_tool])));
        let result = aiden_subagents::child_runtime::run_subagent_child_session(SubagentChildSessionInput {
            chat_id: "chat-1".to_owned(),
            generation_id: "gen-1".to_owned(),
            workspace_root: "/unused".to_owned(),
            permission: "ask".to_owned(),
            thinking_level: "off".to_owned(),
            context_mode: SubagentContextModeV2::Fresh,
            request,
            v2_authority: None,
            execute_nested: None,
            policy: SubagentChildSessionPolicy::default(),
            signal: None,
            cancel_reason: None,
            transcript: None,
            telemetry: Some(Arc::new(Telemetry(Arc::clone(&probe)))),
            prepare_workspace_write_approval: None,
            on_cleanup_failure: None,
            record_usage: None,
            now_ms: None,
            build_tools: Arc::new(move || {
                let tools = tools.lock().unwrap().take().unwrap_or_default();
                Box::pin(async move {
                    Ok(ProductionChildToolsAssembly {
                        tools,
                        outbound_approval_bindings: Vec::new(),
                        workspace_write_approval_bindings: Vec::new(),
                        mcp_mutation_approval_bindings: Vec::new(),
                        shell_approval_bindings: Vec::new(),
                    })
                })
            }),
            create_child: Arc::new(move |spec| {
                Arc::new(FakeChild {
                    listeners: Mutex::new(Vec::new()),
                    before_tool_call: spec.before_tool_call,
                    tools: spec.tools,
                    probe: Arc::clone(&probe_for_child),
                    script: Arc::clone(&script),
                })
            }),
            options: SubagentChildSessionOptions {
                response_model_verification,
                ..SubagentChildSessionOptions::default()
            },
        })
        .await
        .unwrap();
        (result, probe)
    }

    /// TS `makeRuntime("anthropic", "claude-sonnet-4")` with `responseModelVerification`.
    pub fn verification(aliases: Option<&[(&str, &[&str])]>) -> SubagentResponseModelVerificationPolicy {
        SubagentResponseModelVerificationPolicy {
            expected_provider_id: "anthropic".to_owned(),
            expected_model_id: "claude-sonnet-4".to_owned(),
            aliases: aliases.map(|list| {
                list.iter().map(|(k, v)| ((*k).to_owned(), v.iter().map(|s| (*s).to_owned()).collect())).collect()
            }),
        }
    }
}

/// ts: runSubagentChild aborts synchronously on mismatched response model BEFORE any tool executes or usage records
#[tokio::test]
async fn run_subagent_child_aborts_synchronously_on_mismatched_response_model_before_tool_or_usage() {
    use aiden_subagents::contracts::SubagentTaskStatus;
    use std::sync::atomic::Ordering;
    // TS passes no explicit policy; verification is on by default (kill switch unset).
    let (result, probe) =
        run_child::run("Verify scout", run_child::Script::MismatchThenTool, Some(run_child::verification(None))).await;

    assert!(!probe.tool_executed.load(Ordering::SeqCst), "tool must never execute after response-model mismatch");
    assert_eq!(probe.usage_recorded.load(Ordering::SeqCst), 0, "mismatched turn must not record usage");
    let cancelled_with = probe.cancelled_with.lock().unwrap().clone().expect("child cancelled");
    assert!(cancelled_with.to_lowercase().contains("response model verification failed"));
    assert_eq!(probe.before_tool_decision.lock().unwrap().as_ref().map(|d| d.block), Some(true));
    assert_eq!(result.status, SubagentTaskStatus::Failed);
    assert!(result.warning.as_deref().unwrap_or("").to_lowercase().contains("response model verification failed"));
    assert_eq!(result.usage, None);
}

/// ts: runSubagentChild accumulates numeric usage when response model matches or matches an exact alias, and respects kill switch
#[tokio::test]
async fn run_subagent_child_accumulates_usage_on_alias_match_and_respects_kill_switch() {
    use aiden_subagents::contracts::SubagentTaskStatus;
    use aiden_subagents::feature_flag::subagent_response_model_verify_enabled;

    let (alias_result, _) = run_child::run(
        "Usage scout",
        run_child::Script::Text("claude-sonnet-4-20250514".to_owned()),
        Some(run_child::verification(Some(&[("anthropic/claude-sonnet-4", &["claude-sonnet-4-20250514"])]))),
    )
    .await;
    assert_eq!(alias_result.status, SubagentTaskStatus::Completed);
    let usage = alias_result.usage.expect("usage accumulated");
    assert_eq!(
        (usage.input_tokens, usage.output_tokens, usage.cache_read_tokens, usage.cache_write_tokens, usage.turns),
        (1_000, 250, 2_000, 100, 1)
    );
    assert_eq!(usage.cost_usd, Some(0.007_725));

    // Kill switch AIDEN_SUBAGENT_RESPONSE_MODEL_VERIFY=0 disables verification when no explicit override is set.
    assert!(!subagent_response_model_verify_enabled(&HashMap::from([(
        SUBAGENT_RESPONSE_MODEL_VERIFY_FEATURE_FLAG.to_owned(),
        "0".to_owned()
    )])));
    // `{ enabled: false }`: the runner receives no active policy.
    let (disabled_result, _) =
        run_child::run("Usage scout", run_child::Script::Text("different-model".to_owned()), None).await;
    assert_eq!(disabled_result.status, SubagentTaskStatus::Completed);
}

/// ts: matchesModelScopeGlob is linear-time (no ReDoS) and treats regex metacharacters literally
#[test]
fn matches_model_scope_glob_is_linear_time_and_treats_regex_metacharacters_literally() {
    assert!(matches_model_scope_glob("anthropic/claude-*", "anthropic/claude-sonnet-4"));
    assert!(!matches_model_scope_glob("anthropic/claude-*", "openai/gpt-5"));
    assert!(!matches_model_scope_glob("openai/gpt-4.1", "openai/gpt-4x1"));
    assert!(matches_model_scope_glob("openai/gpt-4.1", "openai/gpt-4.1"));
    assert!(matches_model_scope_glob("a+b[0](x)*", "a+b[0](x)tail"));
    assert!(!matches_model_scope_glob("a+b[0](x)*", "aab0xtail"));

    let evil_pat = format!("{}b", "*a".repeat(80));
    let evil_val = format!("{}c", "a".repeat(400));
    let start = tokio::time::Instant::now();
    assert!(!matches_model_scope_glob(&evil_pat, &evil_val));
    assert!(start.elapsed().as_millis() < 50, "glob matcher must stay linear-time");
}

/// ts: planSubagentModel enforces modelScope (globs, inherit, slider, strict), customAgents overrides, and overridesAllowed immunity
#[test]
fn plan_subagent_model_enforces_model_scope_custom_agents_and_overrides_allowed_immunity() {
    let candidates = vec![
        SubagentModelCandidate {
            provider_id: "anthropic".into(),
            provider_label: "Anthropic".into(),
            model_id: "claude-sonnet-4".into(),
            model_label: "Claude Sonnet 4".into(),
        },
        SubagentModelCandidate {
            provider_id: "anthropic".into(),
            provider_label: "Anthropic".into(),
            model_id: "claude-haiku-4".into(),
            model_label: "Claude Haiku 4".into(),
        },
        SubagentModelCandidate {
            provider_id: "openai".into(),
            provider_label: "OpenAI".into(),
            model_id: "gpt-4.1-mini".into(),
            model_label: "GPT-4.1 Mini".into(),
        },
    ];
    let base = SubagentModelPolicy {
        parent: candidates[0].clone(),
        parent_effort: "medium".into(),
        candidates: candidates.clone(),
        overrides_allowed: true,
        settings: None,
        slider_models: vec!["openai/gpt-4.1-mini".into()],
    };

    // Custom agent override beats role/global default.
    let mut pol = base.clone();
    pol.settings = Some(SubagentModelSettings {
        default_model: Some("anthropic/claude-haiku-4".into()),
        roles: HashMap::from([(
            SubagentRole::Reviewer,
            SubagentModelRoleSetting { model: Some("anthropic/claude-haiku-4".into()), effort: None, locked: false },
        )]),
        custom_agents: HashMap::from([(
            "security-auditor".into(),
            SubagentModelRoleSetting {
                model: Some("openai/gpt-4.1-mini".into()),
                effort: Some("high".into()),
                locked: true,
            },
        )]),
        ..Default::default()
    });
    let custom_selected = resolve_subagent_model_plan(
        &pol,
        &SubagentModelRequest {
            role: SubagentRole::Reviewer,
            custom_agent_name: Some("security-auditor".into()),
            model: None,
            effort: None,
        },
    )
    .unwrap();
    assert_eq!(custom_selected.candidate.model_id, "gpt-4.1-mini");
    assert_eq!(custom_selected.effort.as_deref(), Some("high"));

    // Locked custom agent ignores parent override and stays on its locked model.
    let mut pol_locked = base.clone();
    pol_locked.settings = Some(SubagentModelSettings {
        custom_agents: HashMap::from([(
            "security-auditor".into(),
            SubagentModelRoleSetting { model: Some("openai/gpt-4.1-mini".into()), effort: None, locked: true },
        )]),
        ..Default::default()
    });
    let locked_ignored = resolve_subagent_model_plan(
        &pol_locked,
        &SubagentModelRequest {
            role: SubagentRole::Reviewer,
            custom_agent_name: Some("security-auditor".into()),
            model: Some("anthropic/claude-haiku-4".into()),
            effort: None,
        },
    )
    .unwrap();
    assert_eq!(locked_ignored.candidate.model_id, "gpt-4.1-mini");
    assert_eq!(locked_ignored.model_source, SubagentModelSelectionSource::RoleLocked);

    // Effort-only custom agent override preserves locked base role (#180-3).
    let mut pol_lock = base.clone();
    pol_lock.settings = Some(SubagentModelSettings {
        roles: HashMap::from([(
            SubagentRole::Implementer,
            SubagentModelRoleSetting { model: Some("anthropic/claude-haiku-4".into()), effort: None, locked: true },
        )]),
        custom_agents: HashMap::from([(
            "my-impl".into(),
            SubagentModelRoleSetting { model: None, effort: Some("low".into()), locked: false },
        )]),
        ..Default::default()
    });
    let preserved = resolve_subagent_model_plan(
        &pol_lock,
        &SubagentModelRequest {
            role: SubagentRole::Implementer,
            custom_agent_name: Some("my-impl".into()),
            model: Some("anthropic/claude-sonnet-4".into()),
            effort: None,
        },
    )
    .unwrap();
    assert_eq!(preserved.candidate.model_id, "claude-haiku-4");
    assert_eq!(preserved.effort.as_deref(), Some("low"));
    assert_eq!(preserved.model_source, SubagentModelSelectionSource::RoleLocked);

    // "slider" token allows sliderModels.
    let mut pol_slider = base.clone();
    pol_slider.settings = Some(SubagentModelSettings {
        model_scope: Some(SubagentModelScopeSetting {
            mode: "selected".into(),
            patterns: vec!["slider".into()],
            strict: true,
        }),
        ..Default::default()
    });
    assert_eq!(
        resolve_subagent_model_plan(
            &pol_slider,
            &SubagentModelRequest {
                role: SubagentRole::Scout,
                custom_agent_name: None,
                model: Some("openai/gpt-4.1-mini".into()),
                effort: None,
            },
        )
        .unwrap()
        .candidate
        .model_id,
        "gpt-4.1-mini"
    );

    // strict: true fails closed even on inherit if parent not in scope.
    let mut pol_strict = base.clone();
    pol_strict.settings = Some(SubagentModelSettings {
        model_scope: Some(SubagentModelScopeSetting {
            mode: "selected".into(),
            patterns: vec!["openai/*".into()],
            strict: true,
        }),
        ..Default::default()
    });
    let strict_inherited = resolve_subagent_model_plan(
        &pol_strict,
        &SubagentModelRequest { role: SubagentRole::Scout, custom_agent_name: None, model: None, effort: None },
    );
    let Err(strict_error) = strict_inherited else {
        panic!("strict scope must refuse the out-of-scope parent model");
    };
    let lowered = strict_error.to_lowercase();
    assert!(lowered.contains("strict") || lowered.contains("scope") || lowered.contains("allowed"), "{strict_error}");

    // Adding "inherit" allows the inherited parent model even in strict mode.
    let mut pol_inherit = base.clone();
    pol_inherit.settings = Some(SubagentModelSettings {
        model_scope: Some(SubagentModelScopeSetting {
            mode: "selected".into(),
            patterns: vec!["openai/*".into(), "inherit".into()],
            strict: true,
        }),
        ..Default::default()
    });
    assert_eq!(
        resolve_subagent_model_plan(
            &pol_inherit,
            &SubagentModelRequest { role: SubagentRole::Scout, custom_agent_name: None, model: None, effort: None },
        )
        .unwrap()
        .candidate
        .model_id,
        "claude-sonnet-4"
    );

    // overridesAllowed: false remains immune.
    let mut pol_bot = base;
    pol_bot.overrides_allowed = false;
    pol_bot.settings = Some(SubagentModelSettings {
        model_scope: Some(SubagentModelScopeSetting {
            mode: "selected".into(),
            patterns: vec!["openai/*".into()],
            strict: true,
        }),
        custom_agents: HashMap::from([(
            "security-auditor".into(),
            SubagentModelRoleSetting { model: Some("openai/gpt-4.1-mini".into()), effort: None, locked: false },
        )]),
        ..Default::default()
    });
    assert_eq!(
        resolve_subagent_model_plan(
            &pol_bot,
            &SubagentModelRequest {
                role: SubagentRole::Reviewer,
                custom_agent_name: Some("security-auditor".into()),
                model: None,
                effort: None,
            },
        )
        .unwrap()
        .candidate
        .model_id,
        "claude-sonnet-4"
    );
}

/// ts: parseSubagentModelSettingsStrict validates C3 schema strictly
#[test]
fn parse_subagent_model_settings_strict_validates_c3_schema() {
    let valid = parse_subagent_model_settings_strict(&json!({
        "defaultModel": "anthropic/claude-haiku-4",
        "defaultEffort": "low",
        "allowCostlierModels": true,
        "roles": { "scout": { "model": "anthropic/claude-haiku-4", "locked": true } },
        "customAgents": { "security-auditor": { "model": "openai/gpt-4.1-mini", "effort": "high" } },
        "modelScope": { "mode": "selected", "patterns": ["anthropic/claude-*", "inherit", "slider"], "strict": true },
        "verifyResponseModel": false,
        "modelResponseAliases": { "anthropic/claude-sonnet-4": ["claude-sonnet-4-20250514"] }
    }))
    .unwrap();
    assert_eq!(valid.model_scope.as_ref().map(|s| s.strict), Some(true));
    assert_eq!(valid.verify_response_model, Some(false));
    assert_eq!(valid.custom_agents["security-auditor"].model.as_deref(), Some("openai/gpt-4.1-mini"));

    assert!(parse_subagent_model_settings_strict(&json!({ "unknownKey": 1 })).unwrap_err().contains("unknown keys"));
    assert!(
        parse_subagent_model_settings_strict(&json!({ "modelScope": { "mode": "bogus" } }))
            .unwrap_err()
            .contains("modelScope.mode")
    );
    assert!(
        parse_subagent_model_settings_strict(&json!({ "customAgents": { "../evil": { "model": "a/b" } } }))
            .unwrap_err()
            .contains("Invalid custom agent")
    );
}

/// rust-only: what the lenient reader drops is refused on saving
/// (main/services/subagents/subagent-model-selection.ts:205-246, 389-478)
#[test]
fn saving_refuses_each_invalid_model_setting() {
    for (settings, reason) in [
        (json!({ "defaultModel": "haiku" }), "Invalid defaultModel key."),
        (json!({ "defaultEffort": "huge" }), "Invalid defaultEffort level."),
        (json!({ "maxEffort": null }), "Invalid maxEffort level."),
        (json!({ "allowCostlierModels": 1 }), "allowCostlierModels must be a boolean."),
        (json!({ "verifyResponseModel": "no" }), "verifyResponseModel must be a boolean."),
        (json!({ "autoResumeOnReopen": "no" }), "autoResumeOnReopen must be a boolean."),
        (json!({ "allowedModels": ["a/b", "b"] }), "allowedModels contains an invalid provider/model key."),
        (json!({ "allowedModels": vec!["a/b"; 129] }), "allowedModels must contain at most 128 keys."),
        (json!({ "roles": [] }), "subagentModels.roles must be a plain object."),
        (json!({ "roles": { "boss": {} } }), "Unknown subagent role \"boss\"."),
        (json!({ "roles": { "scout": { "model": "b" } } }), "Invalid model key for role \"scout\"."),
        (json!({ "roles": { "scout": { "effort": 3 } } }), "Invalid effort level for role \"scout\"."),
        (json!({ "roles": { "scout": { "locked": 1 } } }), "Invalid locked flag for role \"scout\"."),
        (
            json!({ "customAgents": { "tester": { "tools": [] } } }),
            "Subagent model setting for custom agent \"tester\" contains unknown keys.",
        ),
    ] {
        assert_eq!(parse_subagent_model_settings_strict(&settings).unwrap_err(), reason);
    }
}

/// ts: SubagentRunUsageSummaryV2 rejects malformed numbers/extra keys, progresses monotonically, and strips on V1 adaptation
#[test]
fn usage_summary_v2_rejects_malformed_progresses_monotonically_and_strips_on_v1() {
    use aiden_subagents::wire::{
        accumulate_subagent_run_usage, parse_subagent_run_usage_summary_v2,
        subagent_run_usage_delta_from_assistant_message, subagent_run_usage_progresses,
    };
    assert_eq!(
        parse_subagent_run_usage_summary_v2(&json!({
            "inputTokens": 100,
            "outputTokens": 50,
            "cacheReadTokens": 20,
            "cacheWriteTokens": 10,
            "turns": 1,
            "estimatedCostUsd": 0.004,
        }))
        .map(|u| u.turns),
        Some(1)
    );

    // `Number.NaN` / `Infinity` have no JSON form; serde_json encodes them as `null` (not a number).
    for bad in [
        json!({ "inputTokens": -1, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "turns": 0, "estimatedCostUsd": 0 }),
        json!({ "inputTokens": 1.5, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "turns": 0, "estimatedCostUsd": 0 }),
        json!({ "inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "turns": 0, "estimatedCostUsd": f64::NAN }),
        json!({ "inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "turns": 0, "estimatedCostUsd": f64::INFINITY }),
        json!({ "inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "turns": 0, "estimatedCostUsd": -0.0 }),
        json!({ "inputTokens": 0, "outputTokens": 0, "cacheReadTokens": 0, "cacheWriteTokens": 0, "turns": 0, "estimatedCostUsd": 0, "extra": 1 }),
    ] {
        assert_eq!(parse_subagent_run_usage_summary_v2(&bad), None, "{bad}");
    }

    // TS `assistantMessage()` usage.
    let delta = subagent_run_usage_delta_from_assistant_message(&json!({
        "role": "assistant",
        "model": "claude-sonnet-4",
        "usage": {
            "input": 1_000, "output": 250, "cacheRead": 2_000, "cacheWrite": 100, "totalTokens": 3_350,
            "cost": { "input": 0.003, "output": 0.00375, "cacheRead": 0.0006, "cacheWrite": 0.000375, "total": 0.007725 }
        }
    }))
    .unwrap();
    let first = accumulate_subagent_run_usage(None, delta);
    let second = accumulate_subagent_run_usage(Some(&first), delta);
    assert_eq!(second.input_tokens, first.input_tokens * 2);
    assert_eq!(second.turns, 2);
    assert!(subagent_run_usage_progresses(Some(&first), Some(&second)));
    assert!(!subagent_run_usage_progresses(Some(&second), Some(&first)));

    let v2_snap = parse_subagent_run_snapshot_v2(&json!({
        "version": 2,
        "runId": "run-usage-1",
        "groupId": "group-1",
        "generationId": "gen-1",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "childId": "child-1",
        "depth": 1,
        "execution": "background",
        "context": "fresh",
        "authorityRevision": 1,
        "role": "scout",
        "label": "Usage check",
        "taskPreview": "Check usage",
        "state": "completed",
        "revision": 2,
        "startedAt": 1_000,
        "updatedAt": 2_000,
        "finishedAt": 2_000,
        "modelId": "claude-sonnet-4",
        "turns": 1,
        "tools": 0,
        "tokens": 3_350,
        "warnings": [],
        "usage": {
            "inputTokens": first.input_tokens,
            "outputTokens": first.output_tokens,
            "cacheReadTokens": first.cache_read_tokens,
            "cacheWriteTokens": first.cache_write_tokens,
            "turns": first.turns,
            "estimatedCostUsd": first.cost_usd
        }
    }))
    .unwrap();
    assert!(v2_snap.usage.is_some());
    let v1_snap = project_subagent_run_snapshot_to_v1(&v2_snap);
    let v1_json = serde_json::to_value(&v1_snap).unwrap();
    assert!(v1_json.get("usage").is_none());
}

/// ts: subagentModelToolOptions exposes model choice when strict modelScope allows a single non-parent model (#181-2)
#[test]
fn subagent_model_tool_options_exposes_single_non_parent_model_under_strict_scope() {
    let haiku = SubagentModelCandidate {
        provider_id: "anthropic".into(),
        provider_label: "Anthropic".into(),
        model_id: "claude-haiku-4".into(),
        model_label: "Claude Haiku 4".into(),
    };
    let parent = SubagentModelCandidate {
        provider_id: "openai".into(),
        provider_label: "OpenAI".into(),
        model_id: "gpt-5".into(),
        model_label: "GPT-5".into(),
    };
    let strict_single = subagent_model_tool_options(&SubagentModelPolicy {
        parent: parent.clone(),
        parent_effort: "medium".into(),
        candidates: vec![haiku],
        overrides_allowed: true,
        settings: Some(SubagentModelSettings {
            model_scope: Some(SubagentModelScopeSetting {
                mode: "selected".into(),
                patterns: vec!["anthropic/claude-haiku-4".into()],
                strict: true,
            }),
            ..Default::default()
        }),
        slider_models: Vec::new(),
    })
    .unwrap();
    assert_eq!(strict_single.models.iter().map(|m| m.key()).collect::<Vec<_>>(), vec!["anthropic/claude-haiku-4"]);

    assert!(
        subagent_model_tool_options(&SubagentModelPolicy {
            parent,
            parent_effort: "medium".into(),
            candidates: Vec::new(),
            overrides_allowed: true,
            settings: Some(SubagentModelSettings {
                model_scope: Some(SubagentModelScopeSetting {
                    mode: "selected".into(),
                    patterns: vec!["inherit".into()],
                    strict: true,
                }),
                ..Default::default()
            }),
            slider_models: Vec::new(),
        })
        .is_none()
    );
}

/// ts: BackgroundSubagentLifecycleV2.complete merges usage monotonically over prior snapshot usage (#181-4)
#[tokio::test]
async fn background_lifecycle_complete_merges_usage_monotonically_over_prior_snapshot_usage() {
    let store = Arc::new(MemoryBackgroundSubagentStore::new());
    let lc = BackgroundSubagentLifecycleV2::new(
        store,
        BackgroundLifecycleHooks::default(),
        Some(Arc::new(FakeClock::new(1_000))),
    );
    let auth = create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
        grant_id: "grant-mono-1".into(),
        tree_root_id: "run-mono-1".into(),
        run_id: "run-mono-1".into(),
        parent_run_id: None,
        depth: 1,
        authority_revision: 1,
        generation_id: "gen-mono-1".into(),
        chat_id: "chat-mono-1".into(),
        workspace_id: "ws-mono-1".into(),
        workspace_revision: "a".repeat(64),
        owner_document_id: "doc-1".into(),
        provider_fingerprint: "b".repeat(64),
        model_fingerprint: "c".repeat(64),
        context_revision: "d".repeat(64),
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        thinking_level: "off".into(),
        capabilities: SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: false,
            delegation: false,
            mcp: Vec::new(),
        },
        budgets: SubagentBudgetV2 {
            max_launches: 4,
            max_depth: 2,
            max_active: 2,
            max_queued: 4,
            max_turns: 8,
            max_tool_calls: 24,
            max_output_chars: 32_000,
            max_tokens: 100_000,
            max_network_operations: 1,
            deadline_ms: 60_000,
        },
        expires_at: 99_000_000_000_000,
    })
    .unwrap();
    let initial_usage = SubagentRunUsageSummaryV2 {
        input_tokens: 3_000,
        output_tokens: 1_000,
        cache_read_tokens: 1_000,
        cache_write_tokens: 0,
        total_tokens: 5_000,
        turns: 2,
        cost_usd: Some(0.05),
    };
    let snap = SubagentRunSnapshotV2 {
        version: 2,
        run_id: "run-mono-1".into(),
        group_id: "group-mono-1".into(),
        generation_id: "gen-mono-1".into(),
        chat_id: "chat-mono-1".into(),
        workspace_id: "ws-mono-1".into(),
        child_id: "child-mono-1".into(),
        depth: 1,
        execution: SubagentExecutionModeV2::Background,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        role: SubagentRole::Scout,
        label: "Mono usage".into(),
        task_preview: "Check usage monotonicity".into(),
        state: SubagentRunStateV2::Queued,
        activity: Some("Queued".into()),
        revision: 1,
        started_at: 1_000,
        updated_at: 1_000,
        finished_at: None,
        model_id: "claude-sonnet-4".into(),
        provider_id: Some("anthropic".into()),
        thinking_level: Some("high".into()),
        model_selection: None,
        turns: 2,
        tools: 0,
        tokens: 5_000,
        milestones: None,
        projection_notices: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        parent_run_id: None,
        retry_of_run_id: None,
        worktree_summary: None,
        acceptance_status: None,
        watchdog_status: None,
        agent_name: None,
        usage: Some(initial_usage.clone()),
        workflow: None,
        can_resume_workflow: None,
    };
    lc.accept(AcceptBackgroundRunInput {
        authority: auth,
        snapshot: snap,
        task: "Check usage monotonicity".into(),
        group_id: None,
        resumed_from_run_id: None,
    })
    .await
    .unwrap();
    let proof = |rev: u64| BackgroundManagementRequest {
        action: BackgroundManagementAction::Status,
        run_id: "run-mono-1".into(),
        chat_id: "chat-mono-1".into(),
        workspace_id: "ws-mono-1".into(),
        owner_document_id: None,
        authority_revision: 1,
        expected_revision: rev,
        timeout_ms: None,
        instruction: None,
    };
    let st = lc.transition(&proof(1), SubagentRunStateV2::Starting, "Starting").await.unwrap();
    let run = lc.transition(&proof(st.snapshot.revision), SubagentRunStateV2::Running, "Running").await.unwrap();
    let done = lc.complete(&proof(run.snapshot.revision), SubagentRunStateV2::Completed, Some("Done")).await.unwrap();
    let merged = merge_monotonic_subagent_run_usage(
        done.snapshot.usage.as_ref(),
        Some(&SubagentRunUsageSummaryV2 {
            input_tokens: 1_000,
            output_tokens: 1_500,
            cache_read_tokens: 500,
            cache_write_tokens: 200,
            total_tokens: 3_200,
            turns: 1,
            cost_usd: None,
        }),
    )
    .unwrap();
    assert_eq!(merged.input_tokens, 3_000);
    assert_eq!(merged.output_tokens, 1_500);
    assert_eq!(merged.cache_read_tokens, 1_000);
    assert_eq!(merged.cache_write_tokens, 200);
    assert_eq!(merged.turns, 2);
    assert_eq!(merged.cost_usd, Some(0.05));
    assert_eq!(
        merge_monotonic_subagent_run_usage(
            Some(&initial_usage),
            Some(&SubagentRunUsageSummaryV2 {
                input_tokens: 10,
                output_tokens: 20,
                cache_read_tokens: 0,
                cache_write_tokens: 0,
                total_tokens: 30,
                turns: 1,
                cost_usd: None,
            }),
        )
        .unwrap(),
        initial_usage
    );
}
