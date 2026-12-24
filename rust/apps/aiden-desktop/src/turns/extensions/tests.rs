use super::*;
use aiden_pi_ai::{Content, ToolCall};

fn tool_call(id: &str, name: &str) -> ToolCall {
    ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: Object::new(),
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    }
}

/// `getLiveMessages(toolCallId)`: the advisor reviews the transcript the call was issued
/// from, including the assistant message that issued it, and nothing for other tools.
#[tokio::test(flavor = "multi_thread")]
async fn advisor_calls_see_the_live_transcript_that_issued_them() {
    let observer = AdvisorLiveTranscript::default();
    let history = vec![AgentMessage::user_text("Review the migration plan", 1.0)];
    let mut issued = AssistantMessage::pending(&aiden_agent_core::unknown_model(), 2.0);
    issued.content = vec![Content::ToolCall(tool_call("call-advisor", ADVISOR_TOOL_NAME))];
    let context = aiden_agent_core::AgentContext { messages: history.clone(), tools: Vec::new() };
    for (call, args) in
        [(tool_call("call-read", "read"), Object::new()), (tool_call("call-advisor", ADVISOR_TOOL_NAME), Object::new())]
    {
        let result = observer
            .before_tool_call(aiden_agent_core::BeforeToolCallContext {
                assistant_message: &issued,
                tool_call: &call,
                args: &args,
                context: &context,
            })
            .await
            .expect("observer never fails");
        assert_eq!(result, None, "the observer never blocks a call");
    }
    let calls = lock(&observer.calls);
    assert!(!calls.contains_key("call-read"));
    let seen = calls.get("call-advisor").expect("advisor call recorded");
    assert_eq!(seen, &vec![history[0].clone(), AgentMessage::Assistant(issued.clone())]);
    drop(calls);
    assert!(observer.tools().is_empty() && observer.system_prompt().is_none(), "declares nothing");
}

/// An advisor call after a call that finished earlier in the same reply sees that call's
/// result, as TS's live agent state does (the Rust loop adds a batch's results after it).
#[tokio::test(flavor = "multi_thread")]
async fn advisor_calls_see_earlier_results_from_the_same_reply() {
    let observer = AdvisorLiveTranscript::default();
    let history = vec![AgentMessage::user_text("Review the migration plan", 1.0)];
    let mut issued = AssistantMessage::pending(&aiden_agent_core::unknown_model(), 2.0);
    let read = tool_call("call-read", "read");
    let advisor = tool_call("call-advisor", ADVISOR_TOOL_NAME);
    issued.content = vec![Content::ToolCall(read.clone()), Content::ToolCall(advisor.clone())];
    let context = aiden_agent_core::AgentContext { messages: history.clone(), tools: Vec::new() };
    let args = Object::new();
    // An unrelated earlier reply's result is not this reply's.
    let stale = tool_call("call-other", "read");
    let output = aiden_agent_core::AgentToolResult::text("plan.md: step 1");
    for finished in [&stale, &read] {
        observer
            .after_tool_call(aiden_agent_core::AfterToolCallContext {
                assistant_message: &issued,
                tool_call: finished,
                args: &args,
                result: &output,
                is_error: false,
                context: &context,
            })
            .await
            .expect("observer never fails");
    }
    observer
        .before_tool_call(aiden_agent_core::BeforeToolCallContext {
            assistant_message: &issued,
            tool_call: &advisor,
            args: &args,
            context: &context,
        })
        .await
        .expect("observer never fails");
    let calls = lock(&observer.calls);
    let seen = calls.get("call-advisor").expect("advisor call recorded");
    assert_eq!(seen.len(), 3, "history, the issuing reply, and the read result");
    assert_eq!(seen[1], AgentMessage::Assistant(issued.clone()));
    match &seen[2] {
        AgentMessage::ToolResult(result) => {
            assert_eq!(result.tool_call_id, "call-read");
            assert_eq!(result.content, output.content);
        }
        other => panic!("expected the read result, got {other:?}"),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn desktop_advisor_deps_records_completed_and_unreported_usage() {
    let dir = tempfile::TempDir::new().unwrap();
    let clock: Arc<dyn Clock> = Arc::new(aiden_core::FakeClock::new(1_700_000_000_000));
    let ids: Arc<dyn aiden_core::IdSource> = Arc::new(aiden_core::SequentialIds::new(1, 1));
    let user_data = dir.path().join("userData");
    let config_dir = dir.path().join("aiden");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&user_data).unwrap();
    std::fs::create_dir_all(&config_dir).unwrap();
    std::fs::create_dir_all(&home).unwrap();
    let stores = Arc::new(PortableConfigStores::new(
        aiden_config::ConfigRoots { portable: config_dir, user_data: user_data.clone(), home },
        aiden_config::StoreHooks {
            clock: Some(clock.clone()),
            ids: Some(ids.clone()),
            ..aiden_config::StoreHooks::default()
        },
    ));
    let limits = crate::turns::limits::Limits::open(&user_data, stores, clock.clone(), ids);
    let attempt_store: Arc<dyn AdvisorAttemptJournal> =
        Arc::new(AdvisorAttemptStore::new(user_data.join("rust-runs"), None, None));
    let deps = DesktopAdvisorDeps {
        attempts: attempt_store,
        providers: ProviderBook::default(),
        runtime: Arc::new(Mutex::new(None)),
        usage: Arc::clone(&limits.usage),
    };
    struct DummyResolved {
        provider: AdvisorProviderInfo,
        model: Model,
    }
    #[async_trait]
    impl AdvisorResolvedRuntime for DummyResolved {
        fn provider(&self) -> &AdvisorProviderInfo {
            &self.provider
        }
        fn model(&self) -> &Model {
            &self.model
        }
        fn api_key(&self) -> Option<&str> {
            None
        }
        fn headers(&self) -> Option<&BTreeMap<String, String>> {
            None
        }
        async fn consult(
            &self,
            _context: TranscriptContext,
            _options: AdvisorStreamOptions,
            _signal: CancelSignal,
        ) -> Result<AssistantMessage, String> {
            unreachable!()
        }
    }
    let mut model = aiden_agent_core::unknown_model();
    model.id = "reviewer-1".to_owned();
    model.name = "Reviewer One".to_owned();
    let resolved = DummyResolved {
        provider: AdvisorProviderInfo {
            id: "openai".to_owned(),
            label: "OpenAI".to_owned(),
            ..AdvisorProviderInfo::default()
        },
        model: model.clone(),
    };
    let mut msg = AssistantMessage::pending(&model, 1_700_000_001_000.0);
    msg.stop_reason = aiden_pi_ai::StopReason::Stop;
    msg.usage.input = 100.0;
    msg.usage.output = 40.0;
    msg.usage.total_tokens = 140.0;
    msg.usage.cost.total = 0.025;

    deps.record_usage(&msg, &resolved, "attempt-1").await.expect("record completed advisor usage");
    deps.record_unreported_usage(&resolved, "failed", "attempt-2").await.expect("record failed advisor usage");
    deps.record_unreported_usage(&resolved, "cancelled", "attempt-3").await.expect("record cancelled advisor usage");

    let raw = std::fs::read_to_string(user_data.join("usage.json")).expect("read usage.json");
    let doc = aiden_json::parse(&raw).expect("parse usage.json");
    let buckets = doc.get("buckets").and_then(Value::as_array).expect("buckets");
    let advisor_buckets: Vec<&Value> =
        buckets.iter().filter(|b| b.get("source").and_then(Value::as_str) == Some("advisor")).collect();
    assert!(!advisor_buckets.is_empty(), "expected advisor buckets in usage.json");
    let total_requests: f64 = advisor_buckets.iter().filter_map(|b| b.get("requests").and_then(Value::as_f64)).sum();
    assert_eq!(total_requests, 3.0);
    let failed: f64 = advisor_buckets.iter().filter_map(|b| b.get("failedRequests").and_then(Value::as_f64)).sum();
    let cancelled: f64 =
        advisor_buckets.iter().filter_map(|b| b.get("cancelledRequests").and_then(Value::as_f64)).sum();
    assert_eq!(failed, 1.0);
    assert_eq!(cancelled, 1.0);
}
