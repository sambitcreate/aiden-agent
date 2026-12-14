//! port-of: main/services/subagents/subagent-structured-output.test.ts
//! Parity tests for `main/services/subagents/subagent-structured-output.test.ts`.

use std::collections::HashMap;

use aiden_subagents::contracts::{ParseSubagentToolRequestOptions, parse_subagent_tool_request};
use aiden_subagents::feature_flag::{
    SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG, SUBAGENT_V2_FEATURE_FLAG, subagent_structured_output_enabled,
};
use aiden_subagents::run_store_v2::SubagentStructuredOutputStatus;
use aiden_subagents::structured_output::{
    SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES, SubagentStructuredOutputCollector, SubagentSubmitResultHooks,
    SubagentSubmitResultOutcome, redact_structured_output_value, validate_and_freeze_subagent_output_schema,
};

fn verdict_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["verdict", "issues"],
        "properties": {
            "verdict": { "type": "string", "enum": ["approve", "reject"] },
            "issues": { "type": "array", "items": { "$ref": "#/$defs/issue" } },
            "note": { "type": "string" }
        },
        "$defs": {
            "issue": {
                "type": "object",
                "additionalProperties": false,
                "required": ["file", "message"],
                "properties": { "file": { "type": "string" }, "message": { "type": "string" } }
            }
        }
    })
}

fn schema_error(schema: &serde_json::Value) -> String {
    validate_and_freeze_subagent_output_schema(schema).expect_err("schema must be rejected").to_lowercase()
}

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect()
}

/// ts: validates schemas via result-schema.ts, deep-freezes against caller mutation, rejects ReDoS/external refs/over-cost/hostile JS inputs, and enforces rollback flags
#[test]
fn validates_schemas_via_result_schema_deep_freezes_rejects_hostile_inputs_and_enforces_rollback_flags() {
    assert!(subagent_structured_output_enabled(&env(&[])));
    assert!(!subagent_structured_output_enabled(&env(&[(SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG, "0")])));
    assert!(!subagent_structured_output_enabled(&env(&[(SUBAGENT_V2_FEATURE_FLAG, "0")])));

    // Caller mutation after parseSubagentToolRequest must NOT swap the validated schema.
    let mut mutable_schema = verdict_schema();
    let parsed = parse_subagent_tool_request(
        &serde_json::json!({
            "tasks": [{ "role": "reviewer", "label": "Review diff", "task": "Audit the diff", "outputSchema": mutable_schema }]
        }),
        &ParseSubagentToolRequestOptions { env: Some(env(&[])), ..ParseSubagentToolRequestOptions::default() },
    )
    .expect("parse");
    let frozen_schema = parsed.tasks[0].output_schema.clone().expect("frozen schema");
    mutable_schema["required"] = serde_json::json!([]);
    assert_eq!(frozen_schema["required"], serde_json::json!(["verdict", "issues"]));

    // Reject regex keywords (`pattern`, `patternProperties`).
    assert!(
        schema_error(&serde_json::json!({
            "type": "object",
            "properties": { "id": { "type": "string", "pattern": "^(a+)+$" } }
        }))
        .contains("pattern")
    );
    assert!(
        schema_error(&serde_json::json!({ "type": "object", "patternProperties": { "^x-": { "type": "string" } } }))
            .contains("patternproperties")
    );

    // Reject external $ref and looping $ref.
    assert!(schema_error(&serde_json::json!({ "$ref": "https://evil.example/schema.json" })).contains("only refer to"));
    assert!(
        schema_error(&serde_json::json!({
            "$defs": { "a": { "$ref": "#/$defs/b" }, "b": { "$ref": "#/$defs/a" } },
            "$ref": "#/$defs/a"
        }))
        .contains("loop")
    );

    // Reject > 16 KiB schema and exponential anyOf x $defs cost bomb.
    assert!(
        schema_error(&serde_json::json!({ "type": "object", "description": "x".repeat(17 * 1024) }))
            .contains("larger than 16 kb")
    );
    let mut bomb_defs = serde_json::Map::new();
    bomb_defs.insert("d0".to_owned(), serde_json::json!({ "type": "string" }));
    for i in 1..=15 {
        let previous = format!("#/$defs/d{}", i - 1);
        bomb_defs.insert(format!("d{i}"), serde_json::json!({ "anyOf": [{ "$ref": previous }, { "$ref": previous }] }));
    }
    assert!(
        schema_error(&serde_json::json!({ "$defs": bomb_defs, "$ref": "#/$defs/d15" })).contains("too long to check")
    );

    // Hostile JS objects: cycles, getters, proxies and NaN/Infinity cannot be expressed in a
    // parsed `serde_json::Value` (the tool arguments arrive as JSON text), so only the
    // prototype key survives into Rust.
    let proto_key_schema: serde_json::Value =
        serde_json::from_str(r#"{"type":"object","__proto__":{"polluted":true}}"#).expect("json");
    assert!(schema_error(&proto_key_schema).contains("reserved property"));

    // Rollback env flag fails closed at parseSubagentToolRequest.
    let disabled = parse_subagent_tool_request(
        &serde_json::json!({
            "tasks": [{ "role": "scout", "label": "Scout", "task": "Inspect", "outputSchema": verdict_schema() }]
        }),
        &ParseSubagentToolRequestOptions {
            env: Some(env(&[(SUBAGENT_STRUCTURED_OUTPUT_FEATURE_FLAG, "0")])),
            ..ParseSubagentToolRequestOptions::default()
        },
    )
    .expect_err("rollback flag must fail closed");
    assert!(disabled.to_lowercase().contains("unavailable"));

    // Explicit allowStructuredOutput: false (e.g. Bots / depth-2) rejects fail-closed.
    let refused = parse_subagent_tool_request(
        &serde_json::json!({ "tasks": [{ "role": "scout", "label": "S", "task": "T", "outputSchema": verdict_schema() }] }),
        &ParseSubagentToolRequestOptions {
            allow_structured_output: false,
            env: Some(env(&[])),
            ..ParseSubagentToolRequestOptions::default()
        },
    )
    .expect_err("allowStructuredOutput false must fail closed");
    assert!(refused.to_lowercase().contains("unavailable"));
}

fn submit(collector: &mut SubagentStructuredOutputCollector, params: serde_json::Value) -> SubagentSubmitResultOutcome {
    collector.submit_params(&params, &SubagentSubmitResultHooks::default())
}

/// ts: hardens submit_result against hostile JS payloads, supports self-correction with newest-valid-wins, redacts nested secrets/keys/bidi, and enforces post-redaction 64 KiB cap
#[test]
fn hardens_submit_result_supports_self_correction_redacts_nested_secrets_and_enforces_post_redaction_cap() {
    let mut collector = SubagentStructuredOutputCollector::new(&serde_json::json!({
        "type": "object",
        "additionalProperties": true,
        "required": ["status", "data"],
        "properties": {
            "status": { "type": "string", "enum": ["ok", "fail"] },
            "data": { "type": "object" }
        }
    }))
    .expect("collector");

    // Reject extra top-level keys on submit_result params.
    let extra_key = submit(&mut collector, serde_json::json!({ "result": { "status": "ok", "data": {} }, "extra": 1 }));
    assert!(!extra_key.ok);
    assert_eq!(collector.status(), SubagentStructuredOutputStatus::Invalid);

    // Cycles, BigInt, functions, symbols, getters, proxies and NaN cannot exist in a parsed
    // `serde_json::Value` (tool arguments arrive as JSON text); prototype keys can.
    let proto_payload: serde_json::Value =
        serde_json::from_str(r#"{"status":"ok","data":{"__proto__":{"pwned":true},"constructor":"bad"}}"#)
            .expect("json");
    assert!(!submit(&mut collector, serde_json::json!({ "result": proto_payload })).ok);

    // Schema mismatch returns field-level error so child can self-correct.
    let mismatch = submit(&mut collector, serde_json::json!({ "result": { "status": "maybe", "data": {} } }));
    assert!(!mismatch.ok);
    assert!(mismatch.error.as_deref().unwrap_or("").to_lowercase().contains("status"));

    // Valid submission with nested credentials, secret-named key, PEM block, and bidi/NUL chars gets recursively redacted.
    let original_payload = serde_json::json!({
        "status": "ok",
        "data": {
            "api_key": "super-literal-secret-999",
            "nested": [{
                "note": "Bearer eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abc123def456",
                "token": "ghp_123456789012345678901234567890123456",
                "pem": "-----BEGIN PRIVATE KEY-----\nMIIEvQIBADANBgkqhkiG9w0BAQEFAASCBKcwggSjAgEAAoIBAQC\n-----END PRIVATE KEY-----",
                "bidi": "safe\u{202e}text\u{0}clean"
            }]
        }
    });
    let first_valid = submit(&mut collector, serde_json::json!({ "result": original_payload }));
    assert!(first_valid.ok);
    assert_eq!(collector.status(), SubagentStructuredOutputStatus::Validated);

    let redacted = collector.value().expect("value");
    assert_eq!(redacted["status"], "ok");
    assert_eq!(redacted["data"]["api_key"], "[REDACTED CREDENTIAL]");
    let redacted_json = redacted.to_string();
    for leaked in ["super-literal-secret", "eyJhbGci", "ghp_12345", "MIIEvQIB"] {
        assert!(!redacted_json.contains(leaked), "{leaked} leaked: {redacted_json}");
    }
    assert_eq!(redacted["data"]["nested"][0]["bidi"], "safetextclean");
    // Input object was not mutated.
    assert_eq!(original_payload["data"]["api_key"], "super-literal-secret-999");

    // Invalid later call must NOT wipe already-accepted valid result.
    assert!(!submit(&mut collector, serde_json::json!({ "result": { "status": "bad" } })).ok);
    assert_eq!(collector.status(), SubagentStructuredOutputStatus::Validated);

    // Newer valid call replaces earlier valid result (newest valid wins).
    let second_valid =
        submit(&mut collector, serde_json::json!({ "result": { "status": "fail", "data": { "reason": "updated" } } }));
    assert!(second_valid.ok);
    assert_eq!(collector.value(), Some(serde_json::json!({ "status": "fail", "data": { "reason": "updated" } })));

    // Reporting turn blocks submit_result even when payload is schema-valid.
    let reporting = || true;
    let during_report = collector.submit_params(
        &serde_json::json!({ "result": { "status": "ok", "data": { "forged": true } } }),
        &SubagentSubmitResultHooks { is_reporting_turn: Some(&reporting), signal: None },
    );
    assert!(!during_report.ok);
    assert!(during_report.error.as_deref().unwrap_or("").to_lowercase().contains("final text-only report turn"));
    assert_eq!(collector.value(), Some(serde_json::json!({ "status": "fail", "data": { "reason": "updated" } })));

    // Post-redaction 64 KiB cap rejects payloads that expand past 64 KiB after redaction.
    let mut cap_collector = SubagentStructuredOutputCollector::new(&serde_json::json!({
        "type": "object",
        "required": ["items"],
        "properties": { "items": { "type": "array", "items": { "type": "object" } } }
    }))
    .expect("cap collector");
    // Each {"api_key":"a"} is 15 bytes raw, expanding to {"api_key":"[REDACTED CREDENTIAL]"} (35 bytes) after redaction.
    let items: Vec<serde_json::Value> = (0..2_500).map(|_| serde_json::json!({ "api_key": "a" })).collect();
    assert!(serde_json::json!({ "items": items }).to_string().len() < SUBAGENT_STRUCTURED_OUTPUT_MAX_BYTES);
    let expanded = submit(&mut cap_collector, serde_json::json!({ "result": { "items": items } }));
    assert!(!expanded.ok);
    assert!(expanded.error.as_deref().unwrap_or("").to_lowercase().contains("64 kib"));

    // Direct redactStructuredOutputValue test on secret-containing keys.
    let safe_obj =
        redact_structured_output_value(&serde_json::json!({ "Bearer secret_token_12345": "value", "normal": "ok" }));
    assert_eq!(safe_obj["normal"], "ok");
    assert!(!safe_obj.to_string().contains("secret_token_12345"));
}

// ----------------------------------------------------------------------------------------------
// runSubagentChild harness: a scripted child session (TS `createChild` + `prompt: script`).
// ----------------------------------------------------------------------------------------------

mod run_child {
    use std::sync::{Arc, Mutex};

    use aiden_subagents::child_runtime::{
        AssembledChildTool, BoxFuture, ProductionChildToolsAssembly, SubagentBeforeToolCallFn, SubagentChildEvent,
        SubagentChildEventListener, SubagentChildMessage, SubagentChildPromptOutcome, SubagentChildSession,
        SubagentChildSessionInput, SubagentChildSessionOptions, SubagentChildSessionPolicy, SubagentPrepareNextTurnFn,
    };
    use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult};
    use aiden_subagents::wire::SubagentContextModeV2;

    pub struct ScriptCtx {
        pub tools: Vec<AssembledChildTool>,
        pub before_tool_call: Option<SubagentBeforeToolCallFn>,
        pub prepare_next_turn: Option<SubagentPrepareNextTurnFn>,
        listeners: Mutex<Vec<SubagentChildEventListener>>,
    }

    impl ScriptCtx {
        pub fn emit(&self, ev: SubagentChildEvent) {
            let ls = self.listeners.lock().unwrap().clone();
            for l in ls {
                l(ev.clone());
            }
        }
        pub fn tool(&self, name: &str) -> &AssembledChildTool {
            self.tools.iter().find(|t| t.name == name).expect("tool mounted")
        }
    }

    pub type Script = Arc<dyn Fn(Arc<ScriptCtx>) -> BoxFuture<'static, SubagentChildPromptOutcome> + Send + Sync>;

    struct ScriptSession {
        ctx: Arc<ScriptCtx>,
        script: Script,
    }

    impl SubagentChildSession for ScriptSession {
        fn subscribe(&self, listener: SubagentChildEventListener) {
            self.ctx.listeners.lock().unwrap().push(listener);
        }
        fn state_messages(&self) -> Vec<SubagentChildMessage> {
            Vec::new()
        }
        fn prompt<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async { Ok(()) })
        }
        fn cancel(&self) {}
        fn prompt_outcome<'a>(&'a self, _prompt: String) -> BoxFuture<'a, Result<SubagentChildPromptOutcome, String>> {
            let ctx = Arc::clone(&self.ctx);
            let script = Arc::clone(&self.script);
            Box::pin(async move { Ok(script(ctx).await) })
        }
    }

    pub struct Ran {
        pub result: SubagentTaskResult,
        pub observed_tools: Vec<String>,
        pub observed_system_prompt: String,
    }

    pub async fn run_with_script(
        output_schema: Option<serde_json::Value>,
        script: Script,
        max_turns: Option<u32>,
    ) -> Ran {
        let mut task = serde_json::json!({
            "role": "reviewer",
            "label": "Schema Reviewer",
            "task": "Audit and submit JSON",
        });
        if let Some(schema) = output_schema {
            task["outputSchema"] = schema;
        }
        let request: SubagentTaskRequest = serde_json::from_value(task).unwrap();
        let observed: Arc<Mutex<(Vec<String>, String)>> = Arc::new(Mutex::new((Vec::new(), String::new())));
        let obs = Arc::clone(&observed);
        let mut policy = SubagentChildSessionPolicy::default();
        if let Some(m) = max_turns {
            policy.max_turns = m;
        }
        let result = aiden_subagents::child_runtime::run_subagent_child_session(SubagentChildSessionInput {
            chat_id: "chat-so-1".to_owned(),
            generation_id: "gen-so-1".to_owned(),
            workspace_root: "/unused".to_owned(),
            permission: "full".to_owned(),
            thinking_level: "low".to_owned(),
            context_mode: SubagentContextModeV2::Fresh,
            request,
            v2_authority: None,
            execute_nested: None,
            policy,
            signal: None,
            cancel_reason: None,
            transcript: None,
            telemetry: None,
            prepare_workspace_write_approval: None,
            on_cleanup_failure: None,
            record_usage: None,
            now_ms: None,
            build_tools: Arc::new(|| {
                Box::pin(async {
                    Ok(ProductionChildToolsAssembly {
                        tools: Vec::new(),
                        outbound_approval_bindings: Vec::new(),
                        workspace_write_approval_bindings: Vec::new(),
                        mcp_mutation_approval_bindings: Vec::new(),
                        shell_approval_bindings: Vec::new(),
                    })
                })
            }),
            create_child: Arc::new(move |spec| {
                *obs.lock().unwrap() =
                    (spec.tools.iter().map(|t| t.name.clone()).collect(), spec.system_prompt.clone());
                Arc::new(ScriptSession {
                    ctx: Arc::new(ScriptCtx {
                        tools: spec.tools,
                        before_tool_call: spec.before_tool_call,
                        prepare_next_turn: spec.prepare_next_turn,
                        listeners: Mutex::new(Vec::new()),
                    }),
                    script: Arc::clone(&script),
                })
            }),
            options: SubagentChildSessionOptions::default(),
        })
        .await
        .unwrap();
        let (observed_tools, observed_system_prompt) = observed.lock().unwrap().clone();
        Ran { result, observed_tools, observed_system_prompt }
    }
}

fn assistant(text: &str) -> aiden_subagents::child_runtime::SubagentChildMessage {
    aiden_subagents::child_runtime::SubagentChildMessage::assistant_text(text)
}

fn details_ok(result: &aiden_agent_core::AgentToolResult) -> bool {
    match result.details.as_ref() {
        Some(aiden_json::Value::Object(o)) => matches!(o.get("ok"), Some(aiden_json::Value::Bool(true))),
        _ => panic!("submit_result details missing"),
    }
}

/// ts: mounts submit_result in runSubagentChild, supports self-correction, strips on reportingWarning, fails missing/invalid truthfully, and never upgrades cancelled runs
#[tokio::test]
async fn mounts_submit_result_in_run_subagent_child_self_corrects_strips_on_reporting_fails_truthfully_and_never_upgrades_cancelled()
 {
    use aiden_subagents::child_runtime::{SubagentChildEvent, SubagentChildPromptOutcome, SubagentNextTurnContext};
    use aiden_subagents::contracts::SubagentTaskStatus;
    use aiden_subagents::structured_output::{SUBMIT_RESULT_TOOL_NAME, subagent_output_schema_digest};
    use run_child::{ScriptCtx, run_with_script};
    use std::sync::Arc;

    // 1. Without outputSchema, submit_result is NOT mounted.
    let plain = run_with_script(
        None,
        Arc::new(|ctx: Arc<ScriptCtx>| {
            Box::pin(async move {
                ctx.emit(SubagentChildEvent::TurnStart);
                ctx.emit(SubagentChildEvent::MessageEnd { message: assistant("Plain summary.") });
                SubagentChildPromptOutcome::Completed
            })
        }),
        None,
    )
    .await;
    assert!(!plain.observed_tools.iter().any(|t| t == SUBMIT_RESULT_TOOL_NAME));
    assert_eq!(plain.result.status, SubagentTaskStatus::Completed);
    assert_eq!(plain.result.structured_output_status, None);

    // 2. With outputSchema: invalid first submit_result returns field error; second valid succeeds.
    let valid = run_with_script(
        Some(verdict_schema()),
        Arc::new(|ctx: Arc<ScriptCtx>| {
            Box::pin(async move {
                let submit_tool = ctx.tool(SUBMIT_RESULT_TOOL_NAME);
                ctx.emit(SubagentChildEvent::TurnStart);
                let bad = submit_tool
                    .invoke("call-1", serde_json::json!({ "result": { "verdict": "invalid_choice", "issues": [] } }))
                    .await
                    .unwrap();
                assert!(!details_ok(&bad));
                let good = submit_tool
                    .invoke(
                        "call-2",
                        serde_json::json!({
                            "result": { "verdict": "approve", "issues": [{ "file": "src/app.ts", "message": "Looks good" }] }
                        }),
                    )
                    .await
                    .unwrap();
                assert!(details_ok(&good));
                ctx.emit(SubagentChildEvent::MessageEnd { message: assistant("Verified and submitted.") });
                SubagentChildPromptOutcome::Completed
            })
        }),
        None,
    )
    .await;
    assert!(valid.observed_system_prompt.contains("submit_result"));
    assert_eq!(valid.result.status, SubagentTaskStatus::Completed);
    assert_eq!(valid.result.structured_output_status.as_deref(), Some("valid"));
    assert_eq!(
        valid.result.output_schema_digest.as_deref(),
        Some(subagent_output_schema_digest(&verdict_schema()).as_str())
    );
    assert_eq!(
        valid.result.structured_output,
        Some(
            serde_json::json!({ "verdict": "approve", "issues": [{ "file": "src/app.ts", "message": "Looks good" }] })
        )
    );

    // 3. Missing submit_result settles truthfully as status: "failed" with partial work.
    let missing = run_with_script(
        Some(verdict_schema()),
        Arc::new(|ctx: Arc<ScriptCtx>| {
            Box::pin(async move {
                ctx.emit(SubagentChildEvent::TurnStart);
                ctx.emit(SubagentChildEvent::MessageEnd {
                    message: assistant("Found one typo in README.md but forgot submit_result."),
                });
                SubagentChildPromptOutcome::Completed
            })
        }),
        None,
    )
    .await;
    assert_eq!(missing.result.status, SubagentTaskStatus::Failed);
    assert_eq!(missing.result.structured_output_status.as_deref(), Some("missing"));
    assert_eq!(missing.result.structured_output, None);
    assert!(missing.result.summary.contains("README.md"), "{}", missing.result.summary);
    assert!(missing.result.warning.as_deref().unwrap_or("").contains("submit_result"));

    // 4. Only invalid submit_result settles as status: "failed" + structuredOutputStatus: "invalid".
    let invalid_only = run_with_script(
        Some(verdict_schema()),
        Arc::new(|ctx: Arc<ScriptCtx>| {
            Box::pin(async move {
                let submit_tool = ctx.tool(SUBMIT_RESULT_TOOL_NAME);
                ctx.emit(SubagentChildEvent::TurnStart);
                drop(submit_tool.invoke("call-bad", serde_json::json!({ "result": { "verdict": "nope" } })).await);
                ctx.emit(SubagentChildEvent::MessageEnd { message: assistant("Could not satisfy schema.") });
                SubagentChildPromptOutcome::Completed
            })
        }),
        None,
    )
    .await;
    assert_eq!(invalid_only.result.status, SubagentTaskStatus::Failed);
    assert_eq!(invalid_only.result.structured_output_status.as_deref(), Some("invalid"));
    assert_eq!(invalid_only.result.structured_output, None);

    // 5. reportingWarning strips tools and refuses submit_result so turn-limit runs fail truthfully.
    let reporting = run_with_script(
        Some(verdict_schema()),
        Arc::new(|ctx: Arc<ScriptCtx>| {
            Box::pin(async move {
                let submit_tool = ctx.tool(SUBMIT_RESULT_TOOL_NAME);
                ctx.emit(SubagentChildEvent::TurnStart);
                // Hit maxTurns - 1 -> triggers reportingWarning!
                let prepare = ctx.prepare_next_turn.clone().expect("prepareNextTurn");
                let prepared =
                    prepare(SubagentNextTurnContext { tool_names: ctx.tools.iter().map(|t| t.name.clone()).collect() })
                        .await
                        .unwrap();
                assert_eq!(prepared.map(|p| p.tool_names), Some(Vec::<String>::new()));
                // Even if a stale model tries to call submit_result during reporting turn, both
                // beforeToolCall AND submit_result.execute block it.
                let before = ctx.before_tool_call.clone().expect("beforeToolCall");
                let gate = before(
                    "call-r".to_owned(),
                    SUBMIT_RESULT_TOOL_NAME.to_owned(),
                    serde_json::json!({ "result": { "verdict": "approve", "issues": [] } }),
                )
                .await;
                assert_eq!(gate.map(|g| g.block), Some(true));
                let direct_call = submit_tool
                    .invoke("call-r", serde_json::json!({ "result": { "verdict": "approve", "issues": [] } }))
                    .await
                    .unwrap();
                assert!(!details_ok(&direct_call));
                ctx.emit(SubagentChildEvent::MessageEnd { message: assistant("Ran out of turns.") });
                SubagentChildPromptOutcome::Completed
            })
        }),
        Some(2),
    )
    .await;
    assert_eq!(reporting.result.status, SubagentTaskStatus::Failed);
    assert_eq!(reporting.result.structured_output_status.as_deref(), Some("missing"));
    assert_eq!(reporting.result.structured_output, None);

    // 6. Cancelled/aborted child that called submit_result earlier NEVER upgrades to "completed".
    let cancelled_after_submit = run_with_script(
        Some(verdict_schema()),
        Arc::new(|ctx: Arc<ScriptCtx>| {
            Box::pin(async move {
                let submit_tool = ctx.tool(SUBMIT_RESULT_TOOL_NAME);
                ctx.emit(SubagentChildEvent::TurnStart);
                let ok = submit_tool
                    .invoke("call-1", serde_json::json!({ "result": { "verdict": "approve", "issues": [] } }))
                    .await
                    .unwrap();
                assert!(details_ok(&ok));
                SubagentChildPromptOutcome::AppCancelled
            })
        }),
        None,
    )
    .await;
    assert_eq!(cancelled_after_submit.result.status, SubagentTaskStatus::Interrupted);
    assert_eq!(cancelled_after_submit.result.structured_output, None);
    assert_eq!(
        cancelled_after_submit.result.output_schema_digest.as_deref(),
        Some(subagent_output_schema_digest(&verdict_schema()).as_str())
    );
}

mod supervisor_projection {
    use std::sync::{Arc, Mutex};

    use aiden_subagents::acceptance::BoxFuture;
    use aiden_subagents::contracts::{
        MAX_SUBAGENT_TOOL_RESULT_CHARS, ParseSubagentToolRequestOptions, SubagentTaskResult, SubagentTaskStatus,
    };
    use aiden_subagents::event_projector::{
        RegisterSubagentRunInput, SubagentEventProjector, SubagentEventProjectorOptions,
    };
    use aiden_subagents::request_capabilities_v2::SubagentRequestableMcpInventoryV2;
    use aiden_subagents::structured_output::{SUBMIT_RESULT_TOOL_NAME, subagent_output_schema_digest};
    use aiden_subagents::subagent_tool::{SubagentToolDeclarationOptions, create_subagent_tool};
    use aiden_subagents::supervisor::{
        SubagentSupervisor, SubagentSupervisorConfig, SubagentTimeLimit, SupervisorChildInput, SupervisorHooks,
        SupervisorPolicy,
    };
    use aiden_subagents::wire::{SubagentExecutionModeV2, SubagentRole};
    use regex::Regex;
    use serde_json::json;

    use super::verdict_schema;

    struct Hooks(Arc<dyn Fn(&SupervisorChildInput) -> SubagentTaskResult + Send + Sync>);

    impl SupervisorHooks for Hooks {
        fn run_child<'a>(&'a self, input: SupervisorChildInput) -> BoxFuture<'a, Result<SubagentTaskResult, String>> {
            let out = (self.0)(&input);
            Box::pin(async move { Ok(out) })
        }
    }

    fn config(generation_id: &str, chat_id: &str, workspace_id: &str) -> SubagentSupervisorConfig {
        SubagentSupervisorConfig {
            generation_id: generation_id.to_owned(),
            chat_id: chat_id.to_owned(),
            workspace_id: workspace_id.to_owned(),
            provider_id: "test-provider".to_owned(),
            model_id: "test-model".to_owned(),
            thinking_level: "low".to_owned(),
            default_execution: SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        }
    }

    fn result(input: &SupervisorChildInput, summary: String, output: serde_json::Value) -> SubagentTaskResult {
        SubagentTaskResult {
            role: input.request.role,
            label: input.request.label.clone(),
            status: SubagentTaskStatus::Completed,
            summary,
            summary_truncated: None,
            warning: None,
            structured_output: Some(output),
            structured_output_status: Some("valid".to_owned()),
            structured_output_source: None,
            output_schema_digest: Some(subagent_output_schema_digest(&verdict_schema())),
            acceptance_status: None,
            acceptance_blockers: None,
            lsp_blocker_count: None,
            lsp_blockers: None,
            usage: None,
            watchdog_status: None,
            changed_files: None,
        }
    }

    /// ts: projects fenced JSON under SECURITY BOUNDARY with fair budgeting, rejects Bot/depth-2 outputSchema, and keeps prompt declarations cache-stable
    #[tokio::test]
    async fn projects_fenced_json_under_security_boundary_rejects_bot_output_schema_and_keeps_declarations_stable() {
        // Tool declaration prompt-cache stability: default omits outputSchema; static flag declares it.
        let exec = Arc::new(|_| {
            Box::pin(async { Ok("ok".to_owned()) })
                as std::pin::Pin<Box<dyn std::future::Future<Output = Result<String, String>> + Send>>
        });
        let inventory = |server: &str, tool: &str| {
            vec![SubagentRequestableMcpInventoryV2 { server_id: server.to_owned(), tools: vec![tool.to_owned()] }]
        };
        let default_a = create_subagent_tool(
            exec.clone(),
            inventory("a", "read"),
            false,
            Vec::new(),
            false,
            false,
            None,
            SubagentToolDeclarationOptions::default(),
        );
        let default_b = create_subagent_tool(
            exec.clone(),
            inventory("b", "write"),
            false,
            Vec::new(),
            false,
            false,
            None,
            SubagentToolDeclarationOptions::default(),
        );
        assert_eq!(default_a.description, default_b.description);
        assert_eq!(default_a.parameters, default_b.parameters);
        assert!(default_a.parameters["properties"]["tasks"]["items"]["properties"].get("outputSchema").is_none());

        let structured_tool = create_subagent_tool(
            exec,
            Vec::new(),
            false,
            Vec::new(),
            false,
            false,
            None,
            SubagentToolDeclarationOptions { structured_output_declared: true, ..Default::default() },
        );
        assert!(structured_tool.parameters["properties"]["tasks"]["items"]["properties"].get("outputSchema").is_some());
        assert!(structured_tool.description.contains("outputSchema"));

        // Bot supervisor refuses outputSchema fail-closed.
        let bot_supervisor = SubagentSupervisor::new(
            config("gen-bot-1", "chat-bot-1", "ws-bot-1"),
            Arc::new(Hooks(Arc::new(|_| panic!("should not run")))),
        )
        .with_time_limit(SubagentTimeLimit::Bot);
        let refused = bot_supervisor
            .execute_input(
                &json!({ "tasks": [{ "role": "scout", "label": "Bot Scout", "task": "Check", "outputSchema": verdict_schema() }] }),
                ParseSubagentToolRequestOptions::default(),
            )
            .await
            .expect_err("bot outputSchema refused");
        assert!(refused.to_lowercase().contains("unavailable"), "{refused}");

        // Foreground supervisor formats fenced verified JSON under SECURITY BOUNDARY within the fair
        // budget without clipping valid JSON mid-object.
        let big_payload = json!({
            "verdict": "approve",
            "issues": (0..120).map(|i| json!({ "file": format!("src/module-{i}.ts"), "message": "x".repeat(250) })).collect::<Vec<_>>()
        });
        let supervisor = SubagentSupervisor::new(
            config("gen-fg-so-1", "chat-fg-so-1", "ws-fg-so-1"),
            Arc::new(Hooks(Arc::new(move |input| {
                if input.request.label == "Small JSON" {
                    result(input, "Long prose ".repeat(900), json!({ "verdict": "approve", "issues": [] }))
                } else {
                    result(input, "Oversized JSON summary.".to_owned(), big_payload.clone())
                }
            }))),
        );
        let output = supervisor
            .execute_input(
                &json!({ "tasks": [
                    { "role": "reviewer", "label": "Small JSON", "task": "Review 1", "outputSchema": verdict_schema() },
                    { "role": "reviewer", "label": "Huge JSON", "task": "Review 2", "outputSchema": verdict_schema() }
                ] }),
                ParseSubagentToolRequestOptions::default(),
            )
            .await
            .unwrap();
        assert!(output.encode_utf16().count() <= MAX_SUBAGENT_TOOL_RESULT_CHARS);
        assert!(output.starts_with("SECURITY BOUNDARY:"));
        assert!(output.contains("Structured Output: valid"));
        // Small JSON survived completely intact inside fenceAsData despite huge prose summary.
        assert!(Regex::new(r#""verdict":\s*"approve""#).unwrap().is_match(&output));
        assert!(Regex::new(r#""issues":\s*\[\]"#).unwrap().is_match(&output));
        // Huge >24k JSON was omitted cleanly rather than sliced mid-JSON.
        assert!(output.contains("omitted rather than truncated mid-JSON"));

        // Event projector maps submit_result cleanly and never leaks schema/payload into snapshot.
        let snapshots: Arc<Mutex<Vec<serde_json::Value>>> = Arc::default();
        let sink = Arc::clone(&snapshots);
        let projector = SubagentEventProjector::new(SubagentEventProjectorOptions {
            generation_id: "gen-proj-1".to_owned(),
            chat_id: "chat-proj-1".to_owned(),
            workspace_id: "ws-proj-1".to_owned(),
            persist: None,
            publish: Some(Arc::new(move |snaps| {
                for snap in snaps {
                    sink.lock().unwrap().push(serde_json::to_value(snap).unwrap());
                }
            })),
            publish_context_usage: None,
            now: Some(Arc::new(|| 1_000)),
        });
        projector
            .register(RegisterSubagentRunInput {
                run_id: "run-p-1".to_owned(),
                group_id: "g-1".to_owned(),
                generation_id: "gen-proj-1".to_owned(),
                child_id: "c-1".to_owned(),
                chat_id: "chat-proj-1".to_owned(),
                workspace_id: "ws-proj-1".to_owned(),
                role: SubagentRole::Reviewer,
                label: "Reviewer".to_owned(),
                task: "Inspect".to_owned(),
                model_id: "gpt-4.1-mini".to_owned(),
                model_selection_source: None,
                context_window: None,
            })
            .unwrap();
        projector.mark_running("run-p-1");
        let latest = projector.record_tool_start("run-p-1", SUBMIT_RESULT_TOOL_NAME).expect("snapshot");
        projector.flush().await;
        assert_eq!(latest.activity.as_deref(), Some("Submitting structured result"));
        let all = serde_json::to_string(&*snapshots.lock().unwrap()).unwrap()
            + &serde_json::to_string(&serde_json::to_value(&latest).unwrap()).unwrap();
        assert!(!Regex::new(r"\$defs|outputSchema").unwrap().is_match(&all));
    }
}

/// The background runtime (`createBackgroundSubagentRuntimeV2`) these cases drive: the real
/// lifecycle + coordinator, with a `runChild` whose settled result becomes the terminal outcome
/// through the production `background_outcome_from_task_result` (TS `outcomeFromTaskResult`), as
/// the desktop background driver does.
mod background_runtime_support {
    use std::sync::{Arc, Mutex};

    use aiden_subagents::authority_v2::{
        CreateSubagentAuthorityV2Input, SubagentAuthorityV2, SubagentBudgetV2, SubagentCapabilitySetV2,
        create_subagent_authority_v2,
    };
    use aiden_subagents::background_runtime::{
        AcceptBackgroundRunInput, BackgroundChildCompletion, BackgroundChildDriver, BackgroundLifecycleHooks,
        BackgroundManifestMetadata, BackgroundSubagentCoordinatorV2, BackgroundSubagentLifecycleV2, BoxFuture,
        MemoryBackgroundSubagentStore, background_outcome_from_task_result,
    };
    use aiden_subagents::contracts::SubagentTaskResult;
    use aiden_subagents::run_store_v2::BackgroundSubagentRunV2;
    use aiden_subagents::wire::{
        SubagentContextModeV2, SubagentExecutionModeV2, SubagentRole, SubagentRunSnapshotV2, SubagentRunStateV2,
    };

    pub fn make_authority(run_id: &str, capabilities: Option<SubagentCapabilitySetV2>) -> SubagentAuthorityV2 {
        create_subagent_authority_v2(CreateSubagentAuthorityV2Input {
            grant_id: format!("grant-{run_id}"),
            tree_root_id: run_id.to_owned(),
            run_id: run_id.to_owned(),
            parent_run_id: None,
            depth: 1,
            authority_revision: 1,
            generation_id: "gen-1".to_owned(),
            chat_id: "chat-1".to_owned(),
            workspace_id: "ws-1".to_owned(),
            workspace_revision: "ws-rev-1".to_owned(),
            owner_document_id: "doc-1".to_owned(),
            provider_fingerprint: "prov-fp".to_owned(),
            model_fingerprint: "model-fp".to_owned(),
            context_revision: "ctx-1".to_owned(),
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            thinking_level: "low".to_owned(),
            capabilities: capabilities.unwrap_or(SubagentCapabilitySetV2 {
                workspace_read: true,
                workspace_write: false,
                shell: false,
                web: false,
                delegation: false,
                mcp: Vec::new(),
            }),
            budgets: SubagentBudgetV2 {
                deadline_ms: 60_000,
                max_turns: 24,
                max_tool_calls: 32,
                max_output_chars: 32_000,
                max_tokens: 128_000,
                max_launches: 8,
                max_depth: 1,
                max_active: 4,
                max_queued: 8,
                max_network_operations: 4,
            },
            expires_at: i64::MAX / 2,
        })
        .expect("authority")
    }

    pub fn make_snapshot(authority: &SubagentAuthorityV2, group_id: &str, label: &str) -> SubagentRunSnapshotV2 {
        SubagentRunSnapshotV2 {
            version: 2,
            run_id: authority.run_id.clone(),
            group_id: group_id.to_owned(),
            generation_id: authority.generation_id.clone(),
            child_id: format!("child-{}", authority.run_id),
            chat_id: authority.chat_id.clone(),
            workspace_id: authority.workspace_id.clone(),
            revision: 1,
            role: SubagentRole::Reviewer,
            label: label.to_owned(),
            task_preview: "Audit".to_owned(),
            state: SubagentRunStateV2::Queued,
            activity: Some("Queued".to_owned()),
            started_at: 1_000,
            updated_at: 1_000,
            finished_at: None,
            model_id: "gpt-4.1-mini".to_owned(),
            provider_id: None,
            thinking_level: None,
            model_selection: None,
            turns: 0,
            tools: 0,
            tokens: 0,
            milestones: Some(Vec::new()),
            projection_notices: None,
            latest_text: None,
            terminal_markdown: None,
            error: None,
            warnings: Vec::new(),
            parent_run_id: None,
            retry_of_run_id: None,
            depth: 1,
            execution: SubagentExecutionModeV2::Background,
            context: SubagentContextModeV2::Fresh,
            authority_revision: 1,
            worktree_summary: None,
            acceptance_status: None,
            watchdog_status: None,
            agent_name: None,
            usage: None,
            workflow: None,
            can_resume_workflow: None,
        }
    }

    /// TS `runChild` returning a fixed `SubagentTaskResult`.
    pub struct ResultDriver(pub Mutex<Option<SubagentTaskResult>>);

    impl BackgroundChildDriver for ResultDriver {
        fn create_child(&self, _run: &BackgroundSubagentRunV2) -> Result<(), String> {
            Ok(())
        }
        fn start_child<'a>(
            &'a self,
            _run: BackgroundSubagentRunV2,
            _full_task: String,
            _safe_boundary: Arc<dyn Fn() -> BoxFuture<'static, ()> + Send + Sync>,
        ) -> BoxFuture<'a, Result<BackgroundChildCompletion, String>> {
            let result = self.0.lock().unwrap().take().expect("child runs once");
            Box::pin(async move { Ok(background_outcome_from_task_result(&result)) })
        }
        fn deliver_steer(&self, _run_id: &str, _instruction: &str) {}
        fn stop_child(&self, _run_id: &str, _reason: &str) {}
    }

    /// Launches one background run whose child settles with `result`; returns the stored run.
    pub async fn run_to_terminal(
        authority: SubagentAuthorityV2,
        group_id: &str,
        label: &str,
        output_schema_digest: &str,
        result: SubagentTaskResult,
    ) -> BackgroundSubagentRunV2 {
        let lifecycle = Arc::new(BackgroundSubagentLifecycleV2::new(
            Arc::new(MemoryBackgroundSubagentStore::new()),
            BackgroundLifecycleHooks::default(),
            None,
        ));
        let coordinator = BackgroundSubagentCoordinatorV2::new(
            Arc::clone(&lifecycle),
            Arc::new(ResultDriver(Mutex::new(Some(result)))),
        );
        let run_id = authority.run_id.clone();
        coordinator
            .launch_with_manifest(
                AcceptBackgroundRunInput {
                    snapshot: make_snapshot(&authority, group_id, label),
                    authority,
                    task: "Audit secrets".to_owned(),
                    group_id: Some(group_id.to_owned()),
                    resumed_from_run_id: None,
                },
                BackgroundManifestMetadata {
                    output_schema_digest: Some(output_schema_digest.to_owned()),
                    ..BackgroundManifestMetadata::default()
                },
            )
            .await
            .expect("launch");
        assert!(coordinator.wait_for_idle(10_000).await, "background run settles");
        let run = lifecycle.get(&run_id).await.unwrap().expect("run");
        coordinator.shutdown().await.unwrap();
        run
    }
}

/// ts: preserves parseable redacted JSON in background reports/notices, redacts nested secret containers, and keeps budgets and omission notes intact
#[tokio::test]
async fn preserves_parseable_redacted_json_in_background_reports_and_notices_redacts_secret_containers_and_keeps_budgets()
 {
    use aiden_subagents::background_runtime::{build_subagent_notice_text, project_background_terminal_report_v2};
    use aiden_subagents::contracts::{
        MAX_SUBAGENT_TOOL_RESULT_CHARS, ParseSubagentToolRequestOptions, SubagentTaskResult, SubagentTaskStatus,
    };
    use aiden_subagents::safe_text::{sanitize_subagent_snapshot_text, sanitize_subagent_text};
    use aiden_subagents::structured_output::{format_background_structured_report, subagent_output_schema_digest};
    use aiden_subagents::wire::{SubagentRole, SubagentRunStateV2};
    use regex::Regex;
    use serde_json::json;

    // 1. Secret-named keys holding strings, arrays, nested objects, and inline secret assignments
    // survive collector -> background runtime -> projectBackgroundTerminalReportV2 ->
    // buildSubagentNoticeText as valid parseable JSON with every secret redacted.
    let audit_schema = validate_and_freeze_subagent_output_schema(&json!({
        "type": "object",
        "properties": {
            "secret": { "type": "string" },
            "token": { "type": "string" },
            "verdict": { "type": "string" },
            "summary": { "type": "string" },
            "api_key": { "type": "array", "items": { "type": "string" } },
            "credentials": {
                "type": "object",
                "properties": {
                    "primary": { "type": "string" },
                    "nested": {
                        "type": "object",
                        "properties": { "secondary": { "type": "string" } },
                        "required": ["secondary"],
                        "additionalProperties": false
                    },
                    "count": { "type": "integer" }
                },
                "required": ["primary", "nested", "count"],
                "additionalProperties": false
            }
        },
        "required": ["secret", "token", "verdict", "summary", "api_key", "credentials"],
        "additionalProperties": false
    }))
    .expect("audit schema");
    let mut collector = SubagentStructuredOutputCollector::new(&audit_schema.schema).expect("collector");
    let submit_outcome = collector.submit_params(
        &json!({ "result": {
            "secret": "sk-ant-12345678901234567890123456",
            "token": "plain-status",
            "verdict": "approve",
            "summary": "ok; token=my-secret-value-123456",
            "api_key": ["live-secret-987654321"],
            "credentials": {
                "primary": "live-secret-987654321",
                "nested": { "secondary": "another-secret-value-999" },
                "count": 2
            }
        } }),
        &SubagentSubmitResultHooks::default(),
    );
    assert!(submit_outcome.ok, "{:?}", submit_outcome.error);
    assert!(collector.result().is_some());

    let child_result = SubagentTaskResult {
        role: SubagentRole::Reviewer,
        label: "Redaction Reviewer".to_owned(),
        status: SubagentTaskStatus::Completed,
        summary: "Audit completed cleanly.".to_owned(),
        summary_truncated: None,
        warning: None,
        structured_output: collector.result().cloned(),
        structured_output_status: Some("valid".to_owned()),
        structured_output_source: None,
        output_schema_digest: Some(audit_schema.digest.clone()),
        acceptance_status: None,
        acceptance_blockers: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        usage: None,
        watchdog_status: None,
        changed_files: None,
    };
    let completed = background_runtime_support::run_to_terminal(
        background_runtime_support::make_authority("run-bg-redact-1", None),
        "group-bg-redact",
        "Redaction Reviewer",
        &audit_schema.digest,
        child_result,
    )
    .await;
    assert_eq!(completed.snapshot.state, SubagentRunStateV2::Completed);
    let report = completed.terminal_report.clone().expect("terminal report");
    let leaks = Regex::new(
        r"sk-ant-123456|plain-status|my-secret-value-123456|live-secret-987654321|another-secret-value-999|REDACTED ENCODED TEXT",
    )
    .unwrap();
    assert!(!leaks.is_match(&report), "{report}");
    let report_json = Regex::new(r"Verified structured output \(JSON\):\n([^\n]+)$").unwrap();
    let report_json_text = report_json
        .captures(&report)
        .and_then(|c| c.get(1))
        .unwrap_or_else(|| panic!("Expected intact JSON in terminalReport: {report}"))
        .as_str()
        .to_owned();
    let parsed_report: serde_json::Value = serde_json::from_str(&report_json_text).expect("parseable report JSON");
    assert_eq!(parsed_report["verdict"], "approve");
    assert_eq!(parsed_report["secret"], "[REDACTED CREDENTIAL]");
    assert_eq!(parsed_report["token"], "[REDACTED CREDENTIAL]");
    assert_eq!(parsed_report["api_key"], json!(["[REDACTED CREDENTIAL]"]));
    assert_eq!(parsed_report["credentials"]["primary"], "[REDACTED CREDENTIAL]");
    assert_eq!(parsed_report["credentials"]["nested"]["secondary"], "[REDACTED CREDENTIAL]");
    assert_eq!(parsed_report["credentials"]["count"], 2);
    assert!(!parsed_report["summary"].as_str().unwrap().contains("my-secret-value-123456"));

    let notice_text = build_subagent_notice_text("group-bg-redact", std::slice::from_ref(&completed), &[]);
    assert!(!leaks.is_match(&notice_text), "{notice_text}");
    let notice_json = Regex::new(r"Verified structured output \(JSON\):\n([^\n]+)").unwrap();
    let notice_json_text = notice_json
        .captures(&notice_text)
        .and_then(|c| c.get(1))
        .unwrap_or_else(|| panic!("Expected intact JSON in noticeText: {notice_text}"))
        .as_str()
        .to_owned();
    let parsed_notice: serde_json::Value = serde_json::from_str(&notice_json_text).expect("parseable notice JSON");
    assert_eq!(parsed_notice, parsed_report);

    // 2. Negative security tests: sibling secrets and non-exact placeholders are NEVER bypassed.
    let sibling_leak = r#"{"secret":"[REDACTED CREDENTIAL]","api_key":"sk-ant-real-12345678901234567890"}"#;
    assert!(!sanitize_subagent_text(sibling_leak).contains("sk-ant-real-12345678901234567890"));
    assert!(!sanitize_subagent_snapshot_text(sibling_leak).contains("sk-ant-real-12345678901234567890"));

    let tail_leak = r#"{"secret":"[REDACTED CREDENTIAL] leaked-secret-tail","verdict":"approve"}"#;
    assert!(!sanitize_subagent_text(tail_leak).contains("leaked-secret-tail"));
    assert!(!sanitize_subagent_snapshot_text(tail_leak).contains("leaked-secret-tail"));

    let mixed_array_leak = r#"{"api_key":["[REDACTED CREDENTIAL]","live-secret-987654321"],"verdict":"approve"}"#;
    assert!(!sanitize_subagent_text(mixed_array_leak).contains("live-secret-987654321"));
    assert!(!sanitize_subagent_snapshot_text(mixed_array_leak).contains("live-secret-987654321"));

    let secret_key_inside_object =
        r#"{"credentials":{"sk-ant-api03-secretvalue1234567890abcdef":"[REDACTED CREDENTIAL]"},"verdict":"approve"}"#;
    assert!(!sanitize_subagent_text(secret_key_inside_object).contains("sk-ant-api03-secretvalue1234567890abcdef"));
    assert!(
        !sanitize_subagent_snapshot_text(secret_key_inside_object).contains("sk-ant-api03-secretvalue1234567890abcdef")
    );

    let bypass_repros: [(&str, &str); 8] = [
        (r#"token: "[REDACTED]" my-real-secret-value-12345"#, "my-real-secret-value-12345"),
        (r#""token": "[REDACTED]" my-real-secret-value-12345"#, "my-real-secret-value-12345"),
        (r#"secret: {"a":"[REDACTED]"} real-secret-after-object"#, "real-secret-after-object"),
        (r#"DATABASE_URL="[REDACTED]" my-real-db-password-12345"#, "my-real-db-password-12345"),
        (r#"API_KEY="[REDACTED]" super-secret-key-99999"#, "super-secret-key-99999"),
        (r#"{"password":{"pin":847291}}"#, "847291"),
        (r#"password: {"pin": 847291}"#, "847291"),
        (r#"{"token":{"a":12345678901234567890}}"#, "12345678901234567890"),
    ];
    for (sample, forbidden) in bypass_repros {
        assert!(!sanitize_subagent_text(sample).contains(forbidden), "sanitizeSubagentText leaked secret for {sample}");
        assert!(
            !sanitize_subagent_snapshot_text(sample).contains(forbidden),
            "sanitizeSubagentSnapshotText leaked secret for {sample}"
        );
    }
    assert!(
        !Regex::new("123456|654321")
            .unwrap()
            .is_match(&sanitize_subagent_snapshot_text(r#"{"recovery_codes":[123456,654321]}"#))
    );

    // 3. Expanding redactions in summary never push formatted background report over 8,000 chars
    // or clip JSON.
    let expanding_payload = json!({ "verdict": "approve", "summary": "x".repeat(7_912) });
    let formatted = format_background_structured_report("api_key=1234\n/a/0\n/a/1", &expanding_payload, 8_000);
    assert!(formatted.report.encode_utf16().count() <= 8_000);
    let (projected, projected_truncated) = project_background_terminal_report_v2(&formatted.report);
    let projected = projected.expect("projected terminal report");
    assert!(projected.encode_utf16().count() <= 8_000);
    assert!(!projected_truncated);
    let projected_json = report_json
        .captures(&projected)
        .and_then(|c| c.get(1))
        .unwrap_or_else(|| panic!("Expected unclipped JSON after projection: {projected}"))
        .as_str()
        .to_owned();
    let parsed_projected: serde_json::Value = serde_json::from_str(&projected_json).expect("parseable");
    assert_eq!(parsed_projected["verdict"], "approve");
    assert_eq!(parsed_projected["summary"].as_str().unwrap().len(), 7_912);

    // 4. Foreground supervisor preserves omissionNote even when summary alone exceeds the task budget.
    use aiden_subagents::supervisor::{
        SubagentSupervisor, SubagentSupervisorConfig, SupervisorChildInput, SupervisorHooks, SupervisorPolicy,
    };
    struct OmissionHooks;
    impl SupervisorHooks for OmissionHooks {
        fn run_child<'a>(
            &'a self,
            input: SupervisorChildInput,
        ) -> aiden_subagents::acceptance::BoxFuture<'a, Result<SubagentTaskResult, String>> {
            let issues: Vec<serde_json::Value> = (0..180)
                .map(|index| json!({ "file": format!("src/mod-{index}.ts"), "message": "detailed finding ".repeat(6) }))
                .collect();
            let result = SubagentTaskResult {
                role: input.request.role,
                label: input.request.label.clone(),
                status: SubagentTaskStatus::Completed,
                summary: "S".repeat(8_000),
                summary_truncated: None,
                warning: None,
                structured_output: Some(json!({ "verdict": "approve", "issues": issues })),
                structured_output_status: Some("valid".to_owned()),
                structured_output_source: None,
                output_schema_digest: Some(subagent_output_schema_digest(&verdict_schema())),
                acceptance_status: None,
                acceptance_blockers: None,
                lsp_blocker_count: None,
                lsp_blockers: None,
                usage: None,
                watchdog_status: None,
                changed_files: None,
            };
            Box::pin(async move { Ok(result) })
        }
    }
    let supervisor = SubagentSupervisor::new(
        SubagentSupervisorConfig {
            generation_id: "gen-fg-omission-1".to_owned(),
            chat_id: "chat-fg-omission-1".to_owned(),
            workspace_id: "ws-fg-omission-1".to_owned(),
            provider_id: "test-provider".to_owned(),
            model_id: "test-model".to_owned(),
            thinking_level: "low".to_owned(),
            default_execution: aiden_subagents::wire::SubagentExecutionModeV2::Foreground,
            policy: SupervisorPolicy::default(),
            clock: None,
            now_f64: None,
            uuid_fn: None,
            projector: None,
            health_metrics: None,
            on_live_snapshots: None,
            on_live_transcript: None,
        },
        std::sync::Arc::new(OmissionHooks),
    );
    let tasks: Vec<serde_json::Value> = (1..=4)
        .map(|index| {
            json!({ "role": "reviewer", "label": format!("Reviewer {index}"), "task": format!("Review shard {index}"), "outputSchema": verdict_schema() })
        })
        .collect();
    let batch = supervisor
        .execute_input(&json!({ "tasks": tasks }), ParseSubagentToolRequestOptions::default())
        .await
        .expect("batch");
    assert!(batch.encode_utf16().count() <= MAX_SUBAGENT_TOOL_RESULT_CHARS);
    let omission_matches = batch.matches("omitted rather than truncated mid-JSON").count();
    assert_eq!(omission_matches, 4, "Expected all 4 tasks to preserve omissionNote, got {omission_matches}");
}

/// ts: persists digest-only metadata in V2 manifests (foreground & background), keeps legacy manifests readable, and propagates through notices, detach, and retry/resume fail-closed
///
/// The retry/resume adapter and foreground -> background detach halves run in the tools crate
/// (`aiden-subagent-tools` parity `subagent_structured_output_runtime.rs`), where those adapters live.
#[tokio::test]
async fn persists_digest_only_metadata_in_v2_manifests_keeps_legacy_manifests_readable_and_propagates_through_notices()
{
    use std::sync::{Arc, Mutex};

    use aiden_core::FakeClock;
    use aiden_subagents::authority_v2::SubagentCapabilitySetV2;
    use aiden_subagents::background_runtime::{build_subagent_notice_card, build_subagent_notice_text};
    use aiden_subagents::contracts::{SubagentTaskRequest, SubagentTaskResult, SubagentTaskStatus};
    use aiden_subagents::foreground_persistence::{
        ForegroundModelMeta, ForegroundPersistenceConfig, ForegroundSubagentPersistenceV2, ForegroundWorkspaceMeta,
        PrepareForegroundRunInput,
    };
    use aiden_subagents::run_store_v2::{
        SubagentManifestProvenanceV2, SubagentPrivateRunManifestV2, SubagentRunStoreSelection,
        parse_mutable_subagent_private_run_manifest_v2,
    };
    use aiden_subagents::structured_output::{format_background_structured_report, subagent_output_schema_digest};
    use aiden_subagents::wire::{
        SubagentContextModeV2, SubagentRole, SubagentRunSnapshot, SubagentRunSnapshotV1, SubagentRunState,
    };
    use serde_json::json;

    // 1. V2 manifest parser backward compatibility + strict validation.
    let legacy_authority = background_runtime_support::make_authority("run-legacy-1", None);
    let legacy_manifest = json!({
        "version": 2,
        "provenance": "v2_native",
        "runId": "run-legacy-1",
        "generationId": "gen-1",
        "childId": "child-1",
        "chatId": "chat-1",
        "workspaceId": "ws-1",
        "task": "Inspect code",
        "reusableAuthority": false,
        "authority": serde_json::to_value(&legacy_authority).unwrap(),
    });
    assert!(parse_mutable_subagent_private_run_manifest_v2(&legacy_manifest).is_some());
    // Status without digest must fail closed.
    let mut status_only = legacy_manifest.clone();
    status_only["structuredOutputStatus"] = json!("valid");
    assert!(parse_mutable_subagent_private_run_manifest_v2(&status_only).is_none());
    // Valid digest + status parses cleanly.
    let digest = subagent_output_schema_digest(&verdict_schema());
    let mut with_digest_value = legacy_manifest.clone();
    with_digest_value["outputSchemaDigest"] = json!(digest);
    with_digest_value["structuredOutputStatus"] = json!("valid");
    let with_digest = parse_mutable_subagent_private_run_manifest_v2(&with_digest_value).expect("digest manifest");
    assert_eq!(with_digest.provenance, SubagentManifestProvenanceV2::V2Native);
    assert_eq!(with_digest.output_schema_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(with_digest.structured_output_status, Some(SubagentStructuredOutputStatus::Validated));

    // 2. Foreground persistence stores ONLY digest + status in the private manifest, never the
    // raw schema or the structured JSON payload.
    let writes: Arc<Mutex<Vec<(SubagentRunSnapshot, Option<SubagentPrivateRunManifestV2>)>>> =
        Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&writes);
    let fg = ForegroundSubagentPersistenceV2::new(ForegroundPersistenceConfig {
        selection: SubagentRunStoreSelection::V2,
        generation_id: "gen-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace: ForegroundWorkspaceMeta {
            id: "ws-1".to_owned(),
            folder_path: "/private/workspace".to_owned(),
            permission: "full".to_owned(),
            updated_at: 1,
        },
        parent_model: ForegroundModelMeta {
            provider_id: "openai".to_owned(),
            model_id: "gpt-4.1-mini".to_owned(),
            context_window: Some(128_000),
            thinking_level: "low".to_owned(),
        },
        owner_document_id: "doc-1".to_owned(),
        permission: "full".to_owned(),
        generation_permission: None,
        write_enabled: false,
        shell_enabled: false,
        shell_binary_available: false,
        web_enabled: false,
        mcp_mutations_enabled: false,
        mcp_mutation_host_available: false,
        has_approval_callback: true,
        mcp_inventory: Vec::new(),
        control: None,
        clock: Some(Arc::new(FakeClock::new(100))),
        on_upsert: Some(Arc::new(move |snapshot, manifest| sink.lock().unwrap().push((snapshot, manifest)))),
    });
    fg.prepare_run(PrepareForegroundRunInput {
        run_id: "run-fg-manifest".to_owned(),
        group_id: "g-1".to_owned(),
        child_id: "c-1".to_owned(),
        task: SubagentTaskRequest {
            previous_run_id: None,
            role: SubagentRole::Reviewer,
            label: "FG Reviewer".to_owned(),
            task: "Check".to_owned(),
            max_turns: None,
            capabilities: None,
            model: None,
            effort: None,
            worktree: None,
            output_schema: Some(verdict_schema()),
            acceptance: None,
            agent: None,
        },
        requested_capabilities: None,
        context_mode: SubagentContextModeV2::Fresh,
        context_revision: "ctx-1".to_owned(),
        deadline_ms: 60_000,
        child_model_override: None,
    })
    .await
    .expect("prepare");
    let fg_snapshot = |state: SubagentRunState, revision: u64, updated_at: i64| SubagentRunSnapshotV1 {
        version: 1,
        run_id: "run-fg-manifest".to_owned(),
        group_id: "g-1".to_owned(),
        generation_id: "gen-1".to_owned(),
        child_id: "c-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        workspace_id: "ws-1".to_owned(),
        revision,
        role: SubagentRole::Reviewer,
        label: "FG Reviewer".to_owned(),
        task_preview: "Check".to_owned(),
        state,
        activity: Some(if state == SubagentRunState::Running { "Running" } else { "Completed" }.to_owned()),
        started_at: 100,
        updated_at,
        finished_at: (state != SubagentRunState::Running).then_some(updated_at),
        model_id: "gpt-4.1-mini".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: u32::from(state != SubagentRunState::Running),
        tools: u32::from(state != SubagentRunState::Running),
        tokens: if state == SubagentRunState::Running { 0 } else { 20 },
        latest_text: None,
        milestones: None,
        terminal_markdown: None,
        error: None,
        warnings: Vec::new(),
        projection_notices: None,
    };
    fg.upsert(&fg_snapshot(SubagentRunState::Running, 1, 100)).await.expect("running upsert");
    let fg_result = SubagentTaskResult {
        role: SubagentRole::Reviewer,
        label: "FG Reviewer".to_owned(),
        status: SubagentTaskStatus::Completed,
        summary: "Done.".to_owned(),
        summary_truncated: None,
        warning: None,
        structured_output: Some(
            json!({ "verdict": "approve", "issues": [], "note": "SECRET_PAYLOAD_NEVER_PERSISTED" }),
        ),
        structured_output_status: Some("valid".to_owned()),
        structured_output_source: None,
        output_schema_digest: Some(digest.clone()),
        acceptance_status: None,
        acceptance_blockers: None,
        lsp_blocker_count: None,
        lsp_blockers: None,
        usage: None,
        watchdog_status: None,
        changed_files: None,
    };
    fg.complete("run-fg-manifest", Some(&fg_result));
    fg.upsert(&fg_snapshot(SubagentRunState::Completed, 2, 200)).await.expect("terminal upsert");
    let (running_manifest, terminal_manifest) = {
        let guard = writes.lock().unwrap();
        assert_eq!(guard.len(), 2);
        (guard[0].1.clone().expect("running manifest"), guard[1].1.clone().expect("terminal manifest"))
    };
    // The status lands only on the terminal write.
    assert_eq!(running_manifest.output_schema_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(running_manifest.structured_output_status, None);
    assert_eq!(terminal_manifest.output_schema_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(terminal_manifest.structured_output_status, Some(SubagentStructuredOutputStatus::Validated));
    let persisted_raw = serde_json::to_string(&terminal_manifest).unwrap();
    let persisted: serde_json::Value = serde_json::from_str(&persisted_raw).unwrap();
    assert_eq!(persisted["outputSchemaDigest"], json!(digest));
    assert_eq!(persisted["structuredOutputStatus"], json!("valid"));
    assert!(!persisted_raw.contains("SECRET_PAYLOAD_NEVER_PERSISTED") && !persisted_raw.contains("$defs"));
    assert!(parse_mutable_subagent_private_run_manifest_v2(&persisted).is_some(), "{persisted_raw}");

    // 3. Background runtime persists digest + structuredOutputStatus, formats valid JSON cleanly,
    // and preserves web/MCP outside taint on notices.
    let bg_authority = background_runtime_support::make_authority(
        "run-bg-so-1",
        Some(SubagentCapabilitySetV2 {
            workspace_read: true,
            workspace_write: false,
            shell: false,
            web: true,
            delegation: false,
            mcp: Vec::new(),
        }),
    );
    let completed_bg = background_runtime_support::run_to_terminal(
        bg_authority,
        "group-bg-so",
        "Schema Reviewer",
        &digest,
        SubagentTaskResult {
            role: SubagentRole::Reviewer,
            label: "Schema Reviewer".to_owned(),
            status: SubagentTaskStatus::Completed,
            summary: "Audit finished cleanly.".to_owned(),
            summary_truncated: None,
            warning: None,
            structured_output: Some(json!({
                "verdict": "approve",
                "issues": [{ "file": "src/index.ts", "message": "No defects" }],
            })),
            structured_output_status: Some("valid".to_owned()),
            structured_output_source: None,
            output_schema_digest: Some(digest.clone()),
            acceptance_status: None,
            acceptance_blockers: None,
            lsp_blocker_count: None,
            lsp_blockers: None,
            usage: None,
            watchdog_status: None,
            changed_files: None,
        },
    )
    .await;
    assert_eq!(completed_bg.manifest.output_schema_digest.as_deref(), Some(digest.as_str()));
    assert_eq!(completed_bg.structured_output_status, Some(SubagentStructuredOutputStatus::Validated));
    assert!(completed_bg.terminal_report.as_deref().unwrap_or("").contains(r#""verdict":"approve""#));
    let snapshot_json = serde_json::to_string(&completed_bg.snapshot).unwrap();
    assert!(
        !["$defs", "outputSchema", "verdict"].iter().any(|needle| snapshot_json.contains(needle)),
        "{snapshot_json}"
    );

    // Notice preserves outside: true taint (web capability) and fenced structured JSON.
    let (_tone, _title, _summary, outside) = build_subagent_notice_card(std::slice::from_ref(&completed_bg), &[]);
    assert!(outside);
    let notice_text = build_subagent_notice_text("group-bg-so", std::slice::from_ref(&completed_bg), &[]);
    assert!(notice_text.contains("Structured output: valid."), "{notice_text}");
    assert!(notice_text.contains(r#""verdict":"approve""#), "{notice_text}");

    // formatBackgroundStructuredReport omits cleanly rather than slicing >8k JSON mid-object.
    let issues: Vec<serde_json::Value> =
        (0..200).map(|i| json!({ "file": format!("f{i}.ts"), "message": "m".repeat(60) })).collect();
    let oversized =
        format_background_structured_report("Summary.", &json!({ "verdict": "approve", "issues": issues }), 8_000);
    assert!(oversized.report_truncated);
    assert!(oversized.report.encode_utf16().count() <= 8_000);
    assert!(oversized.report.contains("omitted rather than truncated mid-JSON"));
}
