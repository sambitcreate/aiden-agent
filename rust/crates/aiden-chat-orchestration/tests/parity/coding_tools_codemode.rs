//! port-of: main/services/coding-tools.test.ts

use std::sync::{Arc, Mutex};

use aiden_agent_core::{
    AgentContext, AgentHooks, AgentTool, CancelSignal, NoHooks, RunToolCallOptions, SpecTool, ToolFailure, ToolUpdates,
    run_tool_call,
};
use aiden_agent_runtime::codemode::{
    CodemodeExecuteFuture, CodemodeToolOutcome, PiCodemodeHost, create_pi_codemode_tool,
};
use aiden_agent_runtime::tool_loop_guard::advance_attended_tool_error_state;
use aiden_core::FakeClock;
use aiden_json::{Object, Value};
use aiden_pi_ai::{AssistantMessage, Content, StopReason, ToolCall, Usage};
use aiden_tools::coding::{CodingToolsOptions, build_coding_tools};

struct CodingCodemodeHost {
    tools: Vec<Arc<dyn AgentTool>>,
    outcomes: Arc<Mutex<Vec<bool>>>,
}

impl PiCodemodeHost for CodingCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools.clone()
    }

    fn execute_tool(
        &self,
        _parent_tool_call_id: String,
        name: String,
        args: Value,
        signal: CancelSignal,
    ) -> CodemodeExecuteFuture {
        let tools = self.tools.clone();
        let outcomes = Arc::clone(&self.outcomes);
        Box::pin(async move {
            let call = ToolCall {
                id: "nested".to_owned(),
                name,
                arguments: args.as_object().cloned().unwrap_or_default(),
                thought_signature: None,
                namespace: None,
                arguments_error: None,
            };
            let assistant = AssistantMessage {
                content: vec![Content::text("Run the fixture command")],
                api: "faux".to_owned(),
                provider: "faux".to_owned(),
                model: "faux".to_owned(),
                response_model: None,
                response_id: None,
                provider_thinking_level: None,
                thinking_level: None,
                diagnostics: None,
                usage: Usage::default(),
                stop_reason: StopReason::ToolUse,
                deferred: None,
                error_message: None,
                raw_stop_reason: None,
                end_turn: None,
                timestamp: 0.0,
                duration_ms: None,
            };
            let ctx = AgentContext { messages: Vec::new(), tools: tools.clone() };
            let hooks = NoHooks;
            let clock = FakeClock::new(0);
            let outcome = run_tool_call(
                &call,
                RunToolCallOptions {
                    tools: Some(&tools),
                    assistant_message: &assistant,
                    context: &ctx,
                    signal: &signal,
                    hooks: &hooks as &dyn AgentHooks,
                    clock: &clock,
                },
            )
            .await;
            outcomes.lock().unwrap().push(outcome.is_error);
            CodemodeToolOutcome { result: outcome.result, is_error: outcome.is_error }
        })
    }
}

/// ts: run_command reports real exit failures through Pi and codemode without re-executing effects
#[tokio::test]
async fn run_command_reports_real_exit_failures_through_pi_and_codemode_without_re_executing_effects() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    std::fs::write(
        root.join("failure.cjs"),
        r#"require("node:fs").appendFileSync("attempts", "x"); process.stdout.write("progress\n".repeat(7000) + "FINAL_ASSERTION_FAILED\n"); process.exitCode = 7;"#,
    )
    .unwrap();
    let env = vec![(
        "PATH".to_owned(),
        aiden_core::EnvSnapshot::capture_all()
            .get("PATH")
            .map(str::to_owned)
            .unwrap_or_else(|| "/usr/bin:/bin:/usr/local/bin:/opt/homebrew/bin".to_owned()),
    )];
    let specs = build_coding_tools(root, CodingToolsOptions::new(env, Arc::new(FakeClock::new(0))));
    let tools: Vec<Arc<dyn AgentTool>> =
        specs.into_iter().map(|s| Arc::new(SpecTool(s)) as Arc<dyn AgentTool>).collect();
    let run_command = tools.iter().find(|t| t.name() == "run_command").unwrap().clone();
    let outcomes = Arc::new(Mutex::new(Vec::new()));
    let codemode = create_pi_codemode_tool(Arc::new(CodingCodemodeHost {
        tools: vec![run_command.clone()],
        outcomes: Arc::clone(&outcomes),
    }));

    let mut args = Object::new();
    args.insert(
        "code",
        Value::from(
            r#"const r = await tools.run_command({command:"node failure.cjs", description:"Runs the failing fixture"}); text({isError:r.isError, text:r.content[0].text});"#,
        ),
    );
    let first = codemode.execute("parent", args, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    let first_text = first.first_text().unwrap_or_default();
    let returned = aiden_json::parse(first_text).unwrap();
    assert_eq!(returned.get("isError"), Some(&Value::Bool(true)));
    let text = returned.get("text").and_then(Value::as_str).unwrap();
    assert!(text.starts_with("Command exited with error (code 7)."), "got: {text}");
    assert!(
        text.contains("characters omitted from the middle; no retained output available"),
        "expected truncation note, got: {text}"
    );
    assert!(text.trim_end().ends_with("FINAL_ASSERTION_FAILED"), "failing tail must survive truncation");
    assert!(text.encode_utf16().count() <= 20_000);
    assert_eq!(first.is_error, Some(false));
    assert_eq!(*outcomes.lock().unwrap(), vec![true]);
    assert_eq!(std::fs::read_to_string(root.join("attempts")).unwrap(), "x");

    let first_err = aiden_agent_core::AgentToolResultMessage {
        tool_call_id: "nested".to_owned(),
        tool_name: "run_command".to_owned(),
        content: vec![Content::text(text)],
        details: None,
        is_error: true,
        timestamp: 0.0,
        duration_ms: None,
        usage: None,
    };
    let first_guard = advance_attended_tool_error_state(None, &[first_err], &[]);
    assert!(!first_guard.should_stop);

    let mut retry_args = Object::new();
    retry_args.insert("command", Value::from("node failure.cjs"));
    retry_args.insert("description", Value::from("Retry failing fixture"));
    let retry_outcome = run_command.execute("retry", retry_args, CancelSignal::new(), ToolUpdates::new()).await;
    let (retry_is_error, retry_content) = match retry_outcome {
        Ok(res) => (res.is_error == Some(true), res.content),
        Err(ToolFailure(msg)) => (true, vec![Content::text(msg)]),
    };
    assert!(retry_is_error);
    let retry_msg = aiden_agent_core::AgentToolResultMessage {
        tool_call_id: "retry".to_owned(),
        tool_name: "run_command".to_owned(),
        content: retry_content,
        details: None,
        is_error: retry_is_error,
        timestamp: 0.0,
        duration_ms: None,
        usage: None,
    };
    assert!(advance_attended_tool_error_state(Some(&first_guard), &[retry_msg], &[]).should_stop);
    assert_eq!(std::fs::read_to_string(root.join("attempts")).unwrap(), "xx");

    let mut ok_args = Object::new();
    ok_args.insert("command", Value::from(r#"node -e 'process.stdout.write("ok")'"#));
    ok_args.insert("description", Value::from("Run ok command"));
    let success = run_command.execute("success", ok_args, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    assert_ne!(success.is_error, Some(true));
    assert_eq!(success.first_text(), Some("ok"));
    let ok_msg = aiden_agent_core::AgentToolResultMessage {
        tool_call_id: "success".to_owned(),
        tool_name: "run_command".to_owned(),
        content: success.content.clone(),
        details: None,
        is_error: false,
        timestamp: 0.0,
        duration_ms: None,
        usage: None,
    };
    assert_eq!(advance_attended_tool_error_state(Some(&first_guard), &[ok_msg], &[]).total_failures, 1);
}
