//! port-of: main/services/subagents/workflow-script-sandbox.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use aiden_json::Value;
use aiden_subagent_tools::workflow::lanes_core::WorkflowStageResult;
use aiden_subagent_tools::workflow::script_ast::{
    ERR_CPU_TIMEOUT, ERR_HOST_FORBIDDEN_IN_ADHOC_SCRIPT, ERR_UNAWAITED_LAUNCH,
};
use aiden_subagent_tools::workflow::script_orchestrator::{
    ExecuteWorkflowScriptInput, ParseWorkflowScriptRequestOptions, WorkflowHostCommandResult, execute_workflow_script,
    parse_workflow_script_request,
};
use aiden_subagent_tools::workflow::script_sandbox::{
    WorkflowScriptInboundFrame, WorkflowScriptOutboundFrame, launch_node_workflow_script_process,
};
use serde_json::json;

fn aj(v: serde_json::Value) -> Value {
    aiden_json::parse(&v.to_string()).expect("valid json")
}

/// ts: Node 22 --permission --allow-worker host runs pure workflow script, freezes args, and verifies OS exit
#[tokio::test]
async fn node22_permission_worker_runs_pure_script_freezes_args_and_verifies_os_exit() {
    let req = parse_workflow_script_request(
        &aj(json!({
            "script": r#"
                console.log("starting workflow");
                let mutated = false;
                try { args.items.push("evil"); } catch { mutated = false; }
                const sum = args.nums.reduce((a, b) => a + b, 0);
                return { sum, mutated, frozen: Object.isFrozen(args) };
            "#,
            "args": { "nums": [2, 5, 8], "items": ["a"] }
        })),
        &ParseWorkflowScriptRequestOptions::default(),
    )
    .unwrap();

    let res = execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: None,
        request: req,
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: None,
        wall_timeout_ms: None,
        launch_process: None,
        process_registry: None,
        signal: None,
        run_child_call: Arc::new(|_, _, _, _| Box::pin(async { Err("should not call child".to_owned()) })),
        run_host_command: None,
    })
    .await
    .unwrap();

    assert_eq!(res.status, "completed");
    assert_eq!(res.value, Some(json!({ "sum": 15, "mutated": false, "frozen": true })));
    assert_eq!(res.logs.len(), 1);
    assert_eq!(res.logs[0].message, "starting workflow");
    assert!(res.process_exited_verified);
}

/// ts: sandboxed worker terminates pre-await and post-await CPU infinite loops with WORKFLOW_SCRIPT_CPU_TIMEOUT and verified OS exit
#[tokio::test]
async fn sandboxed_worker_terminates_pre_and_post_await_cpu_infinite_loops() {
    // 1. Pre-await spin loop.
    let pre = execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: None,
        request: parse_workflow_script_request(
            &aj(json!({ "script": "while (true) {}" })),
            &ParseWorkflowScriptRequestOptions::default(),
        )
        .unwrap(),
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: Some(400),
        wall_timeout_ms: Some(5_000),
        launch_process: None,
        process_registry: None,
        signal: None,
        run_child_call: Arc::new(|_, _, _, _| Box::pin(async { Err("should not call child".to_owned()) })),
        run_host_command: None,
    })
    .await
    .unwrap();
    assert_eq!(pre.status, "timed_out");
    assert_eq!(pre.error_code.as_deref(), Some(ERR_CPU_TIMEOUT));
    assert!(pre.process_exited_verified);

    // 2. Post-await continuation spin loop.
    let post = execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: None,
        request: parse_workflow_script_request(
            &aj(json!({
                "script": r#"
                    const r = await runs.run("step1", { role: "scout", task: "Check" });
                    if (r.status === "completed") { while (true) {} }
                    return r;
                "#
            })),
            &ParseWorkflowScriptRequestOptions::default(),
        )
        .unwrap(),
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: Some(400),
        wall_timeout_ms: Some(5_000),
        launch_process: None,
        process_registry: None,
        signal: None,
        run_child_call: Arc::new(|_, _, _, _| {
            Box::pin(async {
                Ok((
                    "run-1".to_owned(),
                    WorkflowStageResult {
                        role: "scout".to_owned(),
                        label: "step1".to_owned(),
                        status: "completed".to_owned(),
                        summary: "ok".to_owned(),
                        warning: None,
                        structured_output_status: None,
                        structured_output: None,
                        acceptance_status: None,
                        acceptance_blockers: Vec::new(),
                    },
                ))
            })
        }),
        run_host_command: None,
    })
    .await
    .unwrap();
    assert_eq!(post.status, "timed_out");
    assert_eq!(post.error_code.as_deref(), Some(ERR_CPU_TIMEOUT));
    assert!(post.process_exited_verified);
}

/// ts: sandboxed worker enforces WORKFLOW_UNAWAITED_LAUNCH and cancels leaked in-flight child calls
#[tokio::test]
async fn sandboxed_worker_enforces_unawaited_launch_and_cancels_leaked_child() {
    let child_aborted = Arc::new(AtomicBool::new(false));
    let ca = Arc::clone(&child_aborted);

    let res = execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: None,
        request: parse_workflow_script_request(
            &aj(json!({
                "script": r#"
                    runs.run("leaked", { role: "scout", task: "Background leak" });
                    return { leaked: true };
                "#
            })),
            &ParseWorkflowScriptRequestOptions::default(),
        )
        .unwrap(),
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: None,
        wall_timeout_ms: None,
        launch_process: None,
        process_registry: None,
        signal: None,
        run_child_call: Arc::new(move |_, _, _, sig| {
            let ca = Arc::clone(&ca);
            Box::pin(async move {
                tokio::select! {
                    () = sig.cancelled() => { ca.store(true, Ordering::SeqCst); }
                    () = tokio::time::sleep(Duration::from_secs(3)) => {}
                }
                Ok((
                    "run-leaked".to_owned(),
                    WorkflowStageResult {
                        role: "scout".to_owned(),
                        label: "leaked".to_owned(),
                        status: "interrupted".to_owned(),
                        summary: String::new(),
                        warning: None,
                        structured_output_status: None,
                        structured_output: None,
                        acceptance_status: None,
                        acceptance_blockers: Vec::new(),
                    },
                ))
            })
        }),
        run_host_command: None,
    })
    .await
    .unwrap();

    assert_eq!(res.status, "failed");
    assert_eq!(res.error_code.as_deref(), Some(ERR_UNAWAITED_LAUNCH));
    assert!(child_aborted.load(Ordering::SeqCst));
    assert!(res.process_exited_verified);
}

/// ts: dual VM realms block runtime escapes: frozen intrinsics, no host globals, and computed constructor/Function escape blocked
#[tokio::test]
async fn dual_vm_realms_block_runtime_escapes_and_freeze_intrinsics() {
    let res = execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: None,
        request: parse_workflow_script_request(
            &aj(json!({
                "script": r#"
                    const kCtor = "con" + "structor";
                    const kProto = "__pro" + "to__";
                    const results = {};
                    try {
                        const fn = ({})[kCtor][kCtor]("return 1");
                        results.ctorEscape = String(fn());
                    } catch (e) {
                        results.ctorEscape = "blocked";
                    }
                    try {
                        Object.prototype.pwned = "yes";
                        results.protoPollution = ({}).pwned === "yes" ? "polluted" : "blocked";
                    } catch {
                        results.protoPollution = "blocked";
                    }
                    results.noHostGlobals =
                        this === undefined ||
                        (this["pro" + "cess"] === undefined &&
                         this["req" + "uire"] === undefined &&
                         this["Buf" + "fer"] === undefined);
                    results.runsFrozen = Object.isFrozen(runs);
                    results.noProtoAccessor = ({})[kProto] === Object.prototype || ({})[kProto] === null;
                    return results;
                "#
            })),
            &ParseWorkflowScriptRequestOptions::default(),
        )
        .unwrap(),
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: None,
        wall_timeout_ms: None,
        launch_process: None,
        process_registry: None,
        signal: None,
        run_child_call: Arc::new(|_, _, _, _| Box::pin(async { Err("should not call child".to_owned()) })),
        run_host_command: None,
    })
    .await
    .unwrap();

    assert_eq!(res.status, "completed");
    let val = res.value.unwrap();
    assert_eq!(val["ctorEscape"], "blocked");
    assert_eq!(val["protoPollution"], "blocked");
    assert_eq!(val["noHostGlobals"], true);
    assert_eq!(val["runsFrozen"], true);
    assert!(res.process_exited_verified);
}

/// ts: runtimeContext prototype isolation blocks #253-1 IPC frame forgery via Object.getPrototypeOf(runs.run) and preserves WORKFLOW_UNAWAITED_LAUNCH
#[tokio::test]
async fn runtime_context_prototype_isolation_blocks_ipc_frame_forgery_poc() {
    let child_aborted = Arc::new(AtomicBool::new(false));
    let ca = Arc::clone(&child_aborted);

    let res = execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: None,
        request: parse_workflow_script_request(
            &aj(json!({
                "script": r#"
                    const fnProto = Object.getPrototypeOf(runs.run);
                    const objProto = Object.getPrototypeOf(fnProto);
                    runs.run("leaked", { role: "scout", task: "leak me" });
                    try {
                        objProto.toJSON = function () {
                            return { type: "complete", value: "FORGED_COMPLETE_BYPASSING_UNAWAITED_LAUNCH" };
                        };
                    } catch {}
                    console.log("pwn");
                    return "never";
                "#
            })),
            &ParseWorkflowScriptRequestOptions::default(),
        )
        .unwrap(),
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: None,
        wall_timeout_ms: None,
        launch_process: None,
        process_registry: None,
        signal: None,
        run_child_call: Arc::new(move |_, _, _, sig| {
            let ca = Arc::clone(&ca);
            Box::pin(async move {
                tokio::select! {
                    () = sig.cancelled() => { ca.store(true, Ordering::SeqCst); }
                    () = tokio::time::sleep(Duration::from_secs(3)) => {}
                }
                Ok((
                    "run-poc-leaked".to_owned(),
                    WorkflowStageResult {
                        role: "scout".to_owned(),
                        label: "leaked".to_owned(),
                        status: "interrupted".to_owned(),
                        summary: String::new(),
                        warning: None,
                        structured_output_status: None,
                        structured_output: None,
                        acceptance_status: None,
                        acceptance_blockers: Vec::new(),
                    },
                ))
            })
        }),
        run_host_command: None,
    })
    .await
    .unwrap();

    assert_eq!(res.status, "failed");
    assert_eq!(res.error_code.as_deref(), Some(ERR_UNAWAITED_LAUNCH));
    assert_ne!(res.value, Some(json!("FORGED_COMPLETE_BYPASSING_UNAWAITED_LAUNCH")));
    assert!(child_aborted.load(Ordering::SeqCst));
    assert!(res.process_exited_verified);
}

/// ts: worker independently refuses runs.host inside ad-hoc script even if accessed via computed property key
#[tokio::test]
async fn worker_independently_refuses_runs_host_inside_adhoc_script_even_computed() {
    let host_called = Arc::new(AtomicBool::new(false));
    let hc = Arc::clone(&host_called);

    // 1. Layer 1 AST gate + broker rejects computed `runs["ho"+"st"]` before spawning.
    let err = execute_workflow_script(ExecuteWorkflowScriptInput {
        workflow_id: None,
        request: parse_workflow_script_request(
            &aj(json!({ "script": r#"const h = "ho" + "st"; return await runs[h]("sneaky", { command: "id" });"# })),
            &ParseWorkflowScriptRequestOptions::default(),
        )
        .unwrap(),
        workspace_root: None,
        trust_store: None,
        allow_structured_output: true,
        allow_acceptance_gates: true,
        allow_custom_agents: true,
        max_child_calls: None,
        cpu_timeout_ms: None,
        wall_timeout_ms: None,
        launch_process: None,
        process_registry: None,
        signal: None,
        run_child_call: Arc::new(|_, _, _, _| Box::pin(async { Err("should not call child".to_owned()) })),
        run_host_command: Some(Arc::new(move |_, _, _, _, _, _| {
            let hc = Arc::clone(&hc);
            Box::pin(async move {
                hc.store(true, Ordering::SeqCst);
                Ok(WorkflowHostCommandResult {
                    exit_code: 0,
                    stdout: "uid=0".to_owned(),
                    stderr: String::new(),
                    timed_out: false,
                })
            })
        })),
    })
    .await
    .unwrap_err();
    assert_eq!(err.code, ERR_HOST_FORBIDDEN_IN_ADHOC_SCRIPT);
    assert!(!host_called.load(Ordering::SeqCst));

    // 2. Direct Layer 3 worker test (bypassing Layer 6 AST pre-check) still rejects runs.host when allowHost=false.
    let proc = launch_node_workflow_script_process().await.unwrap();
    proc.post_message(WorkflowScriptInboundFrame::Start {
        script: r#"const h = "ho" + "st"; return await runs[h]("sneaky", { command: "id" });"#.to_owned(),
        args: json!({}),
        allow_host: false,
        max_child_calls: Some(4),
        max_host_calls: Some(0),
        cpu_timeout_ms: Some(2_000),
    })
    .await
    .unwrap();
    let frame = proc.next_message().await.expect("error frame");
    match frame {
        WorkflowScriptOutboundFrame::Error { error_code, .. } => {
            assert_eq!(error_code.as_deref(), Some(ERR_HOST_FORBIDDEN_IN_ADHOC_SCRIPT));
        }
        other => panic!("expected Error frame, got {other:?}"),
    }
    proc.kill_hard().await;
}
