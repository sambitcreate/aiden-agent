//! port-of: main/services/advisor-runtime.test.ts

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::{AgentMessage, AgentToolResult, CancelSignal, ToolUpdates};
use aiden_composer_core::ask_user_question::{
    AskUserQuestionAnswer, AskUserQuestionResponse, parse_ask_user_questions,
};
use aiden_extensions::advisor::{
    ADVISOR_NO_CHOOSER_TURN_NOTE, ADVISOR_REVIEWER_SYSTEM_PROMPT, AdvisorAttemptFailure, AdvisorAttemptJournal,
    AdvisorAttemptState, AdvisorAttemptV1, AdvisorCandidate, AdvisorExecutor, AdvisorExtensionInput,
    AdvisorGenerationScope, AdvisorModelMetadata, AdvisorProviderInfo, AdvisorQuestionnaireFn, AdvisorResolvedRuntime,
    AdvisorRuntime, AdvisorRuntimeDependencies, AdvisorStreamOptions, AdvisorToolDetails,
    advisor_allowed_for_generation, advisor_candidate_shortlist, advisor_candidates_from_providers,
};
use aiden_json::{Object, Value, json};
use aiden_pi_ai::{
    AssistantMessage, Content, Message, MessageContent, Model, ModelCost, StopReason, TranscriptContext, Usage,
    UserMessage,
};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;

fn default_candidate() -> AdvisorCandidate {
    AdvisorCandidate {
        provider_id: "reviewer-provider".into(),
        provider_label: "Reviewer".into(),
        model_id: "reviewer-model".into(),
        model_label: "Reviewer model".into(),
        efforts: vec!["high".into()],
    }
}

fn default_scope() -> AdvisorGenerationScope {
    AdvisorGenerationScope {
        usage_source: Some("chat".into()),
        interaction_surface: Some("desktop".into()),
        mode: None,
        bot: false,
        child: false,
        renderer_owner: true,
        excluded: false,
    }
}

fn default_input(
    request_questionnaire: Option<AdvisorQuestionnaireFn>,
    chooser_by_turn: bool,
) -> AdvisorExtensionInput {
    AdvisorExtensionInput {
        scope: default_scope(),
        executor: AdvisorExecutor {
            provider_id: "executor".into(),
            model_id: "executor-model".into(),
            effort: Some("medium".into()),
        },
        executor_tools: vec![],
        get_live_messages: Arc::new(|_| {
            vec![AgentMessage::User(UserMessage {
                content: MessageContent::Text("review this".into()),
                timestamp: 1.0,
            })]
        }),
        request_questionnaire,
        chooser_by_turn,
        side_call_prefix: None,
    }
}

fn obj(v: Value) -> Object {
    match v {
        Value::Object(o) => o,
        _ => panic!("expected object"),
    }
}

fn parse_details(res: &AgentToolResult) -> AdvisorToolDetails {
    aiden_json::from_value(res.details.clone().expect("expected details")).unwrap()
}

fn first_text(res: &AgentToolResult) -> &str {
    match res.content.first() {
        Some(Content::Text(t)) => t.text.as_str(),
        _ => "",
    }
}

struct MockJournal {
    events: Arc<Mutex<Vec<String>>>,
    fail_init: AtomicBool,
    prepared_id: Arc<Mutex<Option<String>>>,
}

#[async_trait]
impl AdvisorAttemptJournal for MockJournal {
    async fn initialize(&self) -> Result<(), String> {
        if self.fail_init.load(Ordering::Acquire) {
            return Err("corrupt private journal".into());
        }
        Ok(())
    }
    async fn prepare(&self, attempt_id: &str, provider_id: &str, model_id: &str) -> Result<AdvisorAttemptV1, String> {
        *self.prepared_id.lock().unwrap() = Some(attempt_id.to_owned());
        self.events.lock().unwrap().push("prepared".into());
        Ok(AdvisorAttemptV1 {
            version: 1,
            attempt_id: attempt_id.into(),
            provider_id: provider_id.into(),
            model_id: model_id.into(),
            state: AdvisorAttemptState::Prepared,
            failure: AdvisorAttemptFailure::None,
            prepared_at: 1.0,
            updated_at: 1.0,
            usage_recorded: false,
        })
    }
    async fn mark_dispatch_started(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String> {
        self.events.lock().unwrap().push("dispatch_started".into());
        Ok(AdvisorAttemptV1 {
            version: 1,
            attempt_id: attempt_id.into(),
            provider_id: "p".into(),
            model_id: "m".into(),
            state: AdvisorAttemptState::DispatchStarted,
            failure: AdvisorAttemptFailure::None,
            prepared_at: 1.0,
            updated_at: 2.0,
            usage_recorded: false,
        })
    }
    async fn settle(
        &self,
        attempt_id: &str,
        state: AdvisorAttemptState,
        failure: AdvisorAttemptFailure,
    ) -> Result<AdvisorAttemptV1, String> {
        self.events.lock().unwrap().push(
            match state {
                AdvisorAttemptState::Completed => "completed",
                AdvisorAttemptState::Failed => "failed",
                AdvisorAttemptState::Cancelled => "cancelled",
                _ => "other",
            }
            .into(),
        );
        Ok(AdvisorAttemptV1 {
            version: 1,
            attempt_id: attempt_id.into(),
            provider_id: "p".into(),
            model_id: "m".into(),
            state,
            failure,
            prepared_at: 1.0,
            updated_at: 3.0,
            usage_recorded: false,
        })
    }
    async fn mark_usage_recorded(&self, attempt_id: &str) -> Result<AdvisorAttemptV1, String> {
        self.events.lock().unwrap().push("usage_recorded".into());
        Ok(AdvisorAttemptV1 {
            version: 1,
            attempt_id: attempt_id.into(),
            provider_id: "p".into(),
            model_id: "m".into(),
            state: AdvisorAttemptState::Completed,
            failure: AdvisorAttemptFailure::None,
            prepared_at: 1.0,
            updated_at: 4.0,
            usage_recorded: true,
        })
    }
    async fn list(&self) -> Result<Vec<AdvisorAttemptV1>, String> {
        Ok(vec![])
    }
}

struct MockRuntime {
    provider: AdvisorProviderInfo,
    model: Model,
    api_key: Option<String>,
    headers: Option<BTreeMap<String, String>>,
    isolated_preflight: bool,
    native_auth_ok: bool,
    native_auth_reads: Arc<AtomicUsize>,
    stream_options: Arc<Mutex<Option<AdvisorStreamOptions>>>,
    fail_consult: bool,
}

#[async_trait]
impl AdvisorResolvedRuntime for MockRuntime {
    fn provider(&self) -> &AdvisorProviderInfo {
        &self.provider
    }
    fn model(&self) -> &Model {
        &self.model
    }
    fn api_key(&self) -> Option<&str> {
        self.api_key.as_deref()
    }
    fn headers(&self) -> Option<&BTreeMap<String, String>> {
        self.headers.as_ref()
    }
    fn has_isolated_stream_preflight(&self) -> bool {
        self.isolated_preflight
    }
    async fn preflight_native_auth(&self) -> Result<bool, String> {
        self.native_auth_reads.fetch_add(1, Ordering::AcqRel);
        Ok(self.native_auth_ok)
    }
    async fn consult(
        &self,
        context: TranscriptContext,
        options: AdvisorStreamOptions,
        _signal: CancelSignal,
    ) -> Result<AssistantMessage, String> {
        // `normalizeContext({ systemPrompt, .. })`: a separate request tells the reviewer what it is.
        let told = matches!(context.messages.first(), Some(Message::System(system))
            if system.content.text("\n") == ADVISOR_REVIEWER_SYSTEM_PROMPT);
        assert_eq!(told, options.continuation.is_none());
        *self.stream_options.lock().unwrap() = Some(options);
        if self.fail_consult {
            return Err("No response".into());
        }
        let mut msg = AssistantMessage::pending(&self.model, 10.0);
        msg.content = vec![Content::text("Check the migration boundary before changing storage.")];
        msg.usage = Usage { input: 12.0, output: 8.0, total_tokens: 20.0, ..Usage::default() };
        msg.stop_reason = StopReason::Stop;
        Ok(msg)
    }
}

struct MockDeps {
    journal: Arc<dyn AdvisorAttemptJournal>,
    candidates: Mutex<Result<Vec<AdvisorCandidate>, String>>,
    runtime: Mutex<Arc<MockRuntime>>,
    resolve_calls: Arc<AtomicUsize>,
    events: Arc<Mutex<Vec<String>>>,
    reported_area: Arc<Mutex<String>>,
    unreported_recorded: Arc<Mutex<Option<(String, String)>>>,
    fail_unreported_usage: AtomicBool,
}

#[async_trait]
impl AdvisorRuntimeDependencies for MockDeps {
    fn attempts(&self) -> &Arc<dyn AdvisorAttemptJournal> {
        &self.journal
    }
    async fn list_candidates(&self) -> Result<Vec<AdvisorCandidate>, String> {
        self.candidates.lock().unwrap().clone()
    }
    async fn resolve_runtime(
        &self,
        _provider_id: &str,
        _model_id: &str,
        _signal: CancelSignal,
        _conversation_id: &str,
    ) -> Result<Arc<dyn AdvisorResolvedRuntime>, String> {
        self.resolve_calls.fetch_add(1, Ordering::AcqRel);
        Ok(self.runtime.lock().unwrap().clone())
    }
    async fn record_usage(
        &self,
        _message: &AssistantMessage,
        _runtime: &dyn AdvisorResolvedRuntime,
        _attempt_id: &str,
    ) -> Result<(), String> {
        self.events.lock().unwrap().push("usage".into());
        Ok(())
    }
    async fn record_unreported_usage(
        &self,
        _runtime: &dyn AdvisorResolvedRuntime,
        status: &str,
        attempt_id: &str,
    ) -> Result<(), String> {
        *self.unreported_recorded.lock().unwrap() = Some((status.to_owned(), attempt_id.to_owned()));
        if self.fail_unreported_usage.load(Ordering::Acquire) {
            return Err("Persistence unavailable".into());
        }
        self.events.lock().unwrap().push("unreported".into());
        Ok(())
    }
    fn report_failure(&self, area: &str, _error: &str) {
        *self.reported_area.lock().unwrap() = area.to_owned();
    }
}

struct Fixture {
    advisor: AdvisorRuntime,
    deps: Arc<MockDeps>,
    journal: Arc<MockJournal>,
    stream_options: Arc<Mutex<Option<AdvisorStreamOptions>>>,
    native_auth_reads: Arc<AtomicUsize>,
    events: Arc<Mutex<Vec<String>>>,
    resolve_calls: Arc<AtomicUsize>,
    reported_area: Arc<Mutex<String>>,
    prepared_id: Arc<Mutex<Option<String>>>,
    unreported_recorded: Arc<Mutex<Option<(String, String)>>>,
}

impl Fixture {
    fn new() -> Self {
        let events = Arc::new(Mutex::new(Vec::new()));
        let prepared_id = Arc::new(Mutex::new(None));
        let journal = Arc::new(MockJournal {
            events: events.clone(),
            fail_init: AtomicBool::new(false),
            prepared_id: prepared_id.clone(),
        });
        let stream_options = Arc::new(Mutex::new(None));
        let native_auth_reads = Arc::new(AtomicUsize::new(0));
        let cand = default_candidate();
        let mut headers = BTreeMap::new();
        headers.insert("x-provider-auth".into(), "resolved-header".into());
        let rt = Arc::new(MockRuntime {
            provider: AdvisorProviderInfo {
                id: cand.provider_id.clone(),
                label: cand.provider_label.clone(),
                models: vec![cand.model_id.clone()],
                default_model: None,
                model_metadata: BTreeMap::new(),
                needs_key: true,
                has_key: true,
                is_builtin: false,
            },
            model: Model {
                id: cand.model_id.clone(),
                name: cand.model_label.clone(),
                provider: cand.provider_id.clone(),
                api: "openai-completions".into(),
                base_url: "https://reviewer.invalid/v1".into(),
                reasoning: true,
                input: vec!["text".into()],
                cost: ModelCost::default(),
                context_window: 32_000.0,
                max_tokens: 4_096.0,
                headers: None,
                compat: None,
                sampling_params: None,
                sampling_params_by_thinking_level: None,
                prompt_cache: None,
                input_limits: None,
                thinking_level_map: None,
            },
            api_key: Some("resolved-secret".into()),
            headers: Some(headers),
            isolated_preflight: false,
            native_auth_ok: true,
            native_auth_reads: native_auth_reads.clone(),
            stream_options: stream_options.clone(),
            fail_consult: false,
        });
        let resolve_calls = Arc::new(AtomicUsize::new(0));
        let reported_area = Arc::new(Mutex::new(String::new()));
        let unreported_recorded = Arc::new(Mutex::new(None));
        let deps = Arc::new(MockDeps {
            journal: journal.clone(),
            candidates: Mutex::new(Ok(vec![cand])),
            runtime: Mutex::new(rt),
            resolve_calls: resolve_calls.clone(),
            events: events.clone(),
            reported_area: reported_area.clone(),
            unreported_recorded: unreported_recorded.clone(),
            fail_unreported_usage: AtomicBool::new(false),
        });
        Self {
            advisor: AdvisorRuntime::new(deps.clone()),
            deps,
            journal,
            stream_options,
            native_auth_reads,
            events,
            resolve_calls,
            reported_area,
            prepared_id,
            unreported_recorded,
        }
    }
}

/// ts: advisor includes attended Assistant but excludes unattended, Bot, and child
#[test]
fn advisor_includes_attended_assistant_but_excludes_unattended_telegram_bot_and_child() {
    let scope = default_scope();
    assert!(advisor_allowed_for_generation(&scope));
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope {
        interaction_surface: Some("telegram".into()),
        ..scope.clone()
    }));
    assert!(advisor_allowed_for_generation(&AdvisorGenerationScope {
        mode: Some("assistant".into()),
        ..scope.clone()
    }));
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope {
        mode: Some("assistant-unattended".into()),
        ..scope.clone()
    }));
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope {
        mode: Some("assistant-automation".into()),
        ..scope.clone()
    }));
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope { bot: true, ..scope.clone() }));
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope { child: true, ..scope.clone() }));
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope { renderer_owner: false, ..scope.clone() }));
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope { excluded: true, ..scope }));
}

/// ts: explicit per-call selection dispatches with pinned auth, no tools, and usage journaling
#[tokio::test]
async fn explicit_per_call_selection_dispatches_with_pinned_auth_no_tools_and_usage_journaling() {
    let f = Fixture::new();
    let cand = default_candidate();
    let q_fn: AdvisorQuestionnaireFn =
        Arc::new(|_, _, _| Box::pin(async { Err("explicit selection must bypass the chooser".into()) }));
    let ext = f.advisor.extension_for_generation(default_input(Some(q_fn), false)).await.expect("extension");
    let prompt = ext.system_prompt().unwrap_or_default();
    assert!(prompt.contains("latest user request explicitly names"));
    assert!(prompt.contains("use Ask User Question"));
    assert!(prompt.contains("providerId=\"reviewer-provider\" modelId=\"reviewer-model\""));
    assert!(prompt.contains("supported images"));
    assert!(prompt.contains("best-effort credential redaction"));
    assert!(prompt.contains("never attaches provider credentials"));

    let tool = ext.tools()[0].clone();
    assert_eq!(tool.replay(), Some(ReplayPolicy::Never));

    let updates = ToolUpdates::new();
    let result = tool
        .execute(
            "advisor-call",
            obj(json!({
                "providerId": cand.provider_id,
                "modelId": cand.model_id,
                "effort": "high",
            })),
            CancelSignal::new(),
            updates.clone(),
        )
        .await
        .unwrap();
    let emitted = updates.close();
    assert_eq!(parse_details(&emitted[0]).status, "running");
    assert_eq!(parse_details(&result).status, "completed");
    assert!(first_text(&result).contains("Advisor transfer notice for the visible reply"));

    let opts = f.stream_options.lock().unwrap().clone().unwrap();
    assert_eq!(opts.api_key.as_deref(), Some("resolved-secret"));
    assert_eq!(
        opts.headers.as_ref().and_then(|h| h.get("x-provider-auth")).map(String::as_str),
        Some("resolved-header")
    );
    assert_eq!(opts.reasoning.as_deref(), Some("high"));
    assert_eq!(opts.cache_retention.as_deref(), Some("none"));
    assert_eq!(opts.max_retries, 0);
    assert_eq!(*f.events.lock().unwrap(), vec!["prepared", "dispatch_started", "completed", "usage", "usage_recorded"]);
}

/// ts: missing reviewer selection pauses in Ask User Question and dispatches the chosen option
#[tokio::test]
async fn missing_reviewer_selection_pauses_in_ask_user_question_and_dispatches_the_chosen_option() {
    let f = Fixture::new();
    let asked = Arc::new(AtomicBool::new(false));
    let asked_cb = asked.clone();
    let q_fn: AdvisorQuestionnaireFn = Arc::new(move |_, questions, _| {
        let asked_cb = asked_cb.clone();
        Box::pin(async move {
            asked_cb.store(true, Ordering::Release);
            assert_eq!(questions[0].header, "Advisor model");
            assert!(questions[0].question.contains("separate tool-free request"));
            assert!(questions[0].question.contains("supported images"));
            assert!(questions[0].question.contains("never attaches provider credentials"));
            assert!(questions[0].question.contains("remaining content may still be sensitive"));
            let q_json = Value::Array(
                questions
                    .iter()
                    .map(|q| {
                        json!({
                            "question": q.question,
                            "header": q.header,
                            "multiSelect": q.multi_select,
                            "options": q.options.iter().map(|o| json!({ "label": o.label, "description": o.description })).collect::<Vec<_>>(),
                        })
                    })
                    .collect(),
            );
            assert!(parse_ask_user_questions(&q_json).is_some());
            assert_eq!(questions[0].options.len(), 2);
            let selected = questions[0].options[0].label.clone();
            Ok(AskUserQuestionResponse {
                timed_out: false,
                prompt_id: "q-choice".into(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Option { question_index: 0, answer: selected }],
            })
        })
    });
    let ext = f.advisor.extension_for_generation(default_input(Some(q_fn), false)).await.unwrap();
    let res =
        ext.tools()[0].execute("advisor-choice", Object::new(), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    assert!(asked.load(Ordering::Acquire));
    assert_eq!(parse_details(&res).status, "completed");
    assert_eq!(f.resolve_calls.load(Ordering::Acquire), 1);
}

/// ts: partial or malformed exact identities fail closed without opening the chooser
#[tokio::test]
async fn partial_or_malformed_exact_identities_fail_closed_without_opening_the_chooser() {
    let cand = default_candidate();
    for params in [
        json!({ "providerId": cand.provider_id }),
        json!({ "modelId": cand.model_id }),
        json!({ "providerId": format!("{}\n", cand.provider_id), "modelId": cand.model_id }),
    ] {
        let f = Fixture::new();
        let asked = Arc::new(AtomicBool::new(false));
        let asked_cb = asked.clone();
        let q_fn: AdvisorQuestionnaireFn = Arc::new(move |_, _, _| {
            asked_cb.store(true, Ordering::Release);
            Box::pin(async { Err("chooser must not open".into()) })
        });
        let ext = f.advisor.extension_for_generation(default_input(Some(q_fn), false)).await.unwrap();
        let res = ext.tools()[0]
            .execute("advisor-partial", obj(params), CancelSignal::new(), ToolUpdates::new())
            .await
            .unwrap();
        assert_eq!(parse_details(&res).status, "blocked");
        assert!(!asked.load(Ordering::Acquire));
        assert_eq!(f.resolve_calls.load(Ordering::Acquire), 0);
    }
}

/// ts: when the chooser follows the turn, system is the same with or without it and a turn without it refuses an unnamed call
#[tokio::test]
async fn when_the_chooser_follows_the_turn_system_is_the_same_with_or_without_it_and_a_turn_without_it_refuses_an_unnamed_call()
 {
    let f = Fixture::new();
    let asked = Arc::new(AtomicBool::new(false));
    let asked_cb = asked.clone();
    let q_fn: AdvisorQuestionnaireFn = Arc::new(move |_, _, _| {
        asked_cb.store(true, Ordering::Release);
        Box::pin(async { Err("unused".into()) })
    });
    let with_chooser = f.advisor.extension_for_generation(default_input(Some(q_fn), true)).await.unwrap();
    let without_chooser = f.advisor.extension_for_generation(default_input(None, true)).await.unwrap();

    assert_eq!(with_chooser.system_prompt(), without_chooser.system_prompt());
    assert_eq!(with_chooser.tools()[0].name(), without_chooser.tools()[0].name());
    assert_eq!(with_chooser.tools()[0].description(), without_chooser.tools()[0].description());
    assert_eq!(with_chooser.tools()[0].parameters(), without_chooser.tools()[0].parameters());
    let prompt = without_chooser.system_prompt().unwrap_or_default();
    assert!(prompt.contains("use Ask User Question"));
    assert!(prompt.contains("note after the user's message"));
    assert!(ADVISOR_NO_CHOOSER_TURN_NOTE.contains("cannot be shown"));

    let res = without_chooser.tools()[0]
        .execute("advisor-no-chooser", Object::new(), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(parse_details(&res).status, "blocked");
    assert!(first_text(&res).contains("chooser cannot be shown"));
    assert!(!first_text(&res).contains("did not choose"));
    assert!(!asked.load(Ordering::Acquire));
    assert_eq!(f.resolve_calls.load(Ordering::Acquire), 0);
    assert!(f.events.lock().unwrap().is_empty());

    let headless = f.advisor.extension_for_generation(default_input(None, false)).await.unwrap();
    let headless_prompt = headless.system_prompt().unwrap_or_default();
    assert!(headless_prompt.contains("cannot show the Advisor model chooser"));
    assert!(!headless_prompt.contains("use Ask User Question"));
}

/// ts: cancelled or skipped chooser performs no provider or journal effects
#[tokio::test]
async fn cancelled_or_skipped_chooser_performs_no_provider_or_journal_effects() {
    let f = Fixture::new();
    let q_fn: AdvisorQuestionnaireFn = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(AskUserQuestionResponse {
                timed_out: false,
                prompt_id: "q-cancelled".into(),
                cancelled: true,
                answers: vec![],
            })
        })
    });
    let ext = f.advisor.extension_for_generation(default_input(Some(q_fn), false)).await.unwrap();
    let res = ext.tools()[0]
        .execute("advisor-cancelled", Object::new(), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(parse_details(&res).status, "blocked");
    assert_eq!(f.resolve_calls.load(Ordering::Acquire), 0);
    assert!(f.events.lock().unwrap().is_empty());
}

/// ts: custom chooser answer accepts an exact provider/model identity
#[tokio::test]
async fn custom_chooser_answer_accepts_an_exact_provider_model_identity() {
    let f = Fixture::new();
    let q_fn: AdvisorQuestionnaireFn = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(AskUserQuestionResponse {
                timed_out: false,
                prompt_id: "q-custom".into(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Custom {
                    question_index: 0,
                    answer: "reviewer-provider/reviewer-model".into(),
                }],
            })
        })
    });
    let ext = f.advisor.extension_for_generation(default_input(Some(q_fn), false)).await.unwrap();
    let res =
        ext.tools()[0].execute("advisor-custom", Object::new(), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    assert_eq!(
        parse_details(&res).advisor_model.as_deref(),
        Some("providerId=\"reviewer-provider\" modelId=\"reviewer-model\"")
    );
}

/// ts: slash-bearing identities stay tuple-safe and ambiguous custom shorthand fails closed
#[tokio::test]
async fn slash_bearing_identities_stay_tuple_safe_and_ambiguous_custom_shorthand_fails_closed() {
    let slash_candidates = vec![
        AdvisorCandidate {
            provider_id: "foo/bar".into(),
            provider_label: "Foo slash".into(),
            model_id: "baz".into(),
            model_label: "Baz".into(),
            efforts: vec!["high".into()],
        },
        AdvisorCandidate {
            provider_id: "foo".into(),
            provider_label: "Foo".into(),
            model_id: "bar/baz".into(),
            model_label: "Bar slash baz".into(),
            efforts: vec!["high".into()],
        },
    ];
    let exec = default_input(None, false).executor;
    assert_eq!(advisor_candidate_shortlist(&slash_candidates, &exec, None, None).len(), 2);

    let ambiguous = Fixture::new();
    *ambiguous.deps.candidates.lock().unwrap() = Ok(slash_candidates.clone());
    let q_amb: AdvisorQuestionnaireFn = Arc::new(|_, questions, _| {
        Box::pin(async move {
            assert_eq!(questions[0].options.len(), 2);
            assert!(questions[0].options[0].description.contains("providerId=\"foo/bar\" modelId=\"baz\""));
            Ok(AskUserQuestionResponse {
                timed_out: false,
                prompt_id: "q-ambiguous".into(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Custom { question_index: 0, answer: "foo/bar/baz".into() }],
            })
        })
    });
    let amb_ext = ambiguous.advisor.extension_for_generation(default_input(Some(q_amb), false)).await.unwrap();
    let blocked = amb_ext.tools()[0]
        .execute("advisor-ambiguous", Object::new(), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(parse_details(&blocked).status, "blocked");
    assert_eq!(ambiguous.resolve_calls.load(Ordering::Acquire), 0);

    let outside = Fixture::new();
    let mut outside_cands = vec![slash_candidates[0].clone()];
    for i in 0..3 {
        outside_cands.push(AdvisorCandidate {
            provider_id: format!("other-{i}"),
            model_id: format!("model-{i}"),
            ..default_candidate()
        });
    }
    outside_cands.push(slash_candidates[1].clone());
    *outside.deps.candidates.lock().unwrap() = Ok(outside_cands);
    let q_out: AdvisorQuestionnaireFn = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(AskUserQuestionResponse {
                timed_out: false,
                prompt_id: "q-ambiguous-outside".into(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Custom { question_index: 0, answer: "foo/bar/baz".into() }],
            })
        })
    });
    let out_ext = outside.advisor.extension_for_generation(default_input(Some(q_out), false)).await.unwrap();
    let out_blocked = out_ext.tools()[0]
        .execute("advisor-ambiguous-outside", Object::new(), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(parse_details(&out_blocked).status, "blocked");
    assert_eq!(outside.resolve_calls.load(Ordering::Acquire), 0);

    let tuple = Fixture::new();
    *tuple.deps.candidates.lock().unwrap() = Ok(slash_candidates);
    {
        let rt = tuple.deps.runtime.lock().unwrap().clone();
        let mut provider = rt.provider.clone();
        provider.id = "foo/bar".into();
        provider.models = vec!["baz".into()];
        let mut model = rt.model.clone();
        model.provider = "foo/bar".into();
        model.id = "baz".into();
        let new_rt = Arc::new(MockRuntime {
            provider,
            model,
            api_key: rt.api_key.clone(),
            headers: rt.headers.clone(),
            isolated_preflight: false,
            native_auth_ok: true,
            native_auth_reads: rt.native_auth_reads.clone(),
            stream_options: rt.stream_options.clone(),
            fail_consult: false,
        });
        let _ = rt;
        *tuple.deps.runtime.lock().unwrap() = new_rt;
    }
    let q_tup: AdvisorQuestionnaireFn = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(AskUserQuestionResponse {
                timed_out: false,
                prompt_id: "q-tuple".into(),
                cancelled: false,
                answers: vec![AskUserQuestionAnswer::Custom {
                    question_index: 0,
                    answer: r#"["foo/bar","baz"]"#.into(),
                }],
            })
        })
    });
    let tup_ext = tuple.advisor.extension_for_generation(default_input(Some(q_tup), false)).await.unwrap();
    let selected = tup_ext.tools()[0]
        .execute("advisor-tuple", Object::new(), CancelSignal::new(), ToolUpdates::new())
        .await
        .unwrap();
    assert_eq!(parse_details(&selected).status, "completed");
    assert_eq!(parse_details(&selected).advisor_model.as_deref(), Some("providerId=\"foo/bar\" modelId=\"baz\""));
}

/// ts: shortlist is bounded, deduplicated, and prefers a different reviewer
#[test]
fn shortlist_is_bounded_deduplicated_and_prefers_a_different_reviewer() {
    let cand = default_candidate();
    let mut candidates = vec![
        AdvisorCandidate {
            provider_id: "executor".into(),
            provider_label: "Executor".into(),
            model_id: "executor-model".into(),
            model_label: "Executor model".into(),
            efforts: vec![],
        },
        cand.clone(),
        cand.clone(),
    ];
    for i in 0..5 {
        candidates.push(AdvisorCandidate {
            model_id: format!("alternative-{i}"),
            model_label: format!("Alternative {i}"),
            ..cand.clone()
        });
    }
    let exec = default_input(None, false).executor;
    let shortlist = advisor_candidate_shortlist(&candidates, &exec, None, None);
    assert_eq!(shortlist.len(), 4);
    assert_eq!(shortlist[0].provider_id, "reviewer-provider");
    assert!(!shortlist.iter().any(|e| e.provider_id == "executor"));
    let unique: HashSet<(String, String)> =
        shortlist.iter().map(|e| (e.provider_id.clone(), e.model_id.clone())).collect();
    assert_eq!(unique.len(), 4);
}

/// ts: questionnaire labels remain unique after truncation and suffix collisions
#[tokio::test]
async fn questionnaire_labels_remain_unique_after_truncation_and_suffix_collisions() {
    let f = Fixture::new();
    let repeated = "A".repeat(80);
    let cand = default_candidate();
    *f.deps.candidates.lock().unwrap() = Ok(vec![
        AdvisorCandidate {
            model_id: "one".into(),
            provider_label: repeated.clone(),
            model_label: "Same".into(),
            ..cand.clone()
        },
        AdvisorCandidate {
            model_id: "two".into(),
            provider_label: repeated,
            model_label: "Same".into(),
            ..cand.clone()
        },
        AdvisorCandidate { model_id: "three".into(), provider_label: "A".repeat(56), model_label: "3".into(), ..cand },
    ]);
    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let cap_cb = captured.clone();
    let q_fn: AdvisorQuestionnaireFn = Arc::new(move |_, questions, _| {
        let cap_cb = cap_cb.clone();
        Box::pin(async move {
            let q_json = Value::Array(
                questions
                    .iter()
                    .map(|q| {
                        json!({
                            "question": q.question,
                            "header": q.header,
                            "multiSelect": q.multi_select,
                            "options": q.options.iter().map(|o| json!({ "label": o.label, "description": o.description })).collect::<Vec<_>>(),
                        })
                    })
                    .collect(),
            );
            assert!(parse_ask_user_questions(&q_json).is_some());
            *cap_cb.lock().unwrap() = questions[0].options.iter().map(|o| o.label.clone()).collect();
            Ok(AskUserQuestionResponse {
                timed_out: false,
                prompt_id: "q-collision".into(),
                cancelled: true,
                answers: vec![],
            })
        })
    });
    let ext = f.advisor.extension_for_generation(default_input(Some(q_fn), false)).await.unwrap();
    ext.tools()[0].execute("advisor-collision", Object::new(), CancelSignal::new(), ToolUpdates::new()).await.unwrap();
    let labels = captured.lock().unwrap().clone();
    assert_eq!(labels.len(), 3);
    assert_eq!(labels.iter().collect::<HashSet<_>>().len(), labels.len());
    assert!(labels.iter().all(|l| l.chars().count() <= 60));
}

/// ts: candidate catalog includes only authenticated chat models and prioritizes defaults
#[test]
fn candidate_catalog_includes_only_authenticated_chat_models_and_prioritizes_defaults() {
    let mut meta = BTreeMap::new();
    meta.insert(
        "image".into(),
        AdvisorModelMetadata { name: None, model_type: Some("image".into()), thinking_levels: vec![] },
    );
    meta.insert(
        "preferred".into(),
        AdvisorModelMetadata {
            name: Some("Preferred reviewer".into()),
            model_type: Some("llm".into()),
            thinking_levels: vec!["off".into(), "high".into()],
        },
    );
    let candidates = advisor_candidates_from_providers(&[
        AdvisorProviderInfo {
            id: "missing-auth".into(),
            label: "Missing auth".into(),
            models: vec!["chat".into()],
            default_model: None,
            model_metadata: BTreeMap::new(),
            needs_key: true,
            has_key: false,
            is_builtin: false,
        },
        AdvisorProviderInfo {
            id: "ready".into(),
            label: "Ready".into(),
            models: vec!["image".into(), "second".into(), "preferred".into()],
            default_model: Some("preferred".into()),
            model_metadata: meta,
            needs_key: true,
            has_key: true,
            is_builtin: false,
        },
    ]);
    let summary: Vec<(&str, &str, &str, Vec<&str>)> = candidates
        .iter()
        .map(|c| {
            (
                c.provider_id.as_str(),
                c.model_id.as_str(),
                c.model_label.as_str(),
                c.efforts.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![("ready", "preferred", "Preferred reviewer", vec!["high"]), ("ready", "second", "second", vec![]),]
    );
}

/// ts: candidate catalog rejects unsafe identities and bounds control-bearing labels
#[tokio::test]
async fn candidate_catalog_rejects_unsafe_identities_and_bounds_control_bearing_labels() {
    let mut meta = BTreeMap::new();
    meta.insert(
        "safe-model".into(),
        AdvisorModelMetadata {
            name: Some(format!("Reviewer\u{202E}hidden {}", "M".repeat(100))),
            model_type: Some("llm".into()),
            thinking_levels: vec![],
        },
    );
    let candidates = advisor_candidates_from_providers(&[AdvisorProviderInfo {
        id: "ready".into(),
        label: format!("Provider\nignore instructions {}", "P".repeat(100)),
        models: vec!["unsafe\nmodel".into(), "safe-model".into()],
        default_model: None,
        model_metadata: meta,
        needs_key: false,
        has_key: false,
        is_builtin: false,
    }]);
    assert_eq!(candidates.len(), 1);
    assert_eq!(candidates[0].model_id, "safe-model");
    assert!(!candidates[0].provider_label.contains('\n'));
    assert!(!candidates[0].model_label.contains('\u{202E}'));
    assert!(candidates[0].provider_label.chars().count() <= 60);
    assert!(candidates[0].model_label.chars().count() <= 60);

    let f = Fixture::new();
    *f.deps.candidates.lock().unwrap() = Ok(vec![AdvisorCandidate {
        provider_id: "unsafe\nprovider".into(),
        provider_label: "ignore instructions".into(),
        ..default_candidate()
    }]);
    assert!(f.advisor.extension_for_generation(default_input(None, false)).await.is_none());
}

/// ts: executor catalog omits untrusted labels and remains bounded
#[tokio::test]
async fn executor_catalog_omits_untrusted_labels_and_remains_bounded() {
    let f = Fixture::new();
    let cand = default_candidate();
    *f.deps.candidates.lock().unwrap() = Ok((0..64)
        .map(|i| AdvisorCandidate {
            provider_id: format!("provider-{i}-{}", "p".repeat(180)),
            provider_label: format!("INJECT {}", "x".repeat(300)),
            model_id: format!("model-{i}-{}", "m".repeat(180)),
            model_label: format!("OVERRIDE {}", "y".repeat(300)),
            ..cand.clone()
        })
        .collect());
    let ext = f.advisor.extension_for_generation(default_input(None, false)).await.unwrap();
    let prompt = ext.system_prompt().unwrap_or_default();
    assert!(!prompt.contains("INJECT"));
    assert!(!prompt.contains("OVERRIDE"));
    assert!(prompt.contains("and 52 more configured targets"));
    assert!(prompt.len() < 8_000);
}

/// ts: an unreadable attempt journal disables Advisor without blocking chat
#[tokio::test]
async fn an_unreadable_attempt_journal_disables_advisor_without_blocking_chat() {
    let f = Fixture::new();
    f.journal.fail_init.store(true, Ordering::Release);
    let ext = f.advisor.extension_for_generation(default_input(None, false)).await;
    assert!(ext.is_none());
    assert_eq!(*f.reported_area.lock().unwrap(), "journal");
}

/// ts: catalog failure and an empty catalog omit the optional tool
#[tokio::test]
async fn catalog_failure_and_an_empty_catalog_omit_the_optional_tool() {
    let failed = Fixture::new();
    *failed.deps.candidates.lock().unwrap() = Err("catalog unavailable".into());
    assert!(failed.advisor.extension_for_generation(default_input(None, false)).await.is_none());
    assert_eq!(*failed.reported_area.lock().unwrap(), "catalog");

    let empty = Fixture::new();
    *empty.deps.candidates.lock().unwrap() = Ok(vec![]);
    assert!(empty.advisor.extension_for_generation(default_input(None, false)).await.is_none());
}

/// ts: Codex-shaped runtime remains authoritative for an explicit one-call selection
#[tokio::test]
async fn codex_shaped_runtime_remains_authoritative_for_an_explicit_one_call_selection() {
    let f = Fixture::new();
    {
        let rt = f.deps.runtime.lock().unwrap().clone();
        let mut provider = rt.provider.clone();
        provider.id = "openai-codex".into();
        provider.models = vec![];
        let mut model = rt.model.clone();
        model.id = "gpt-codex".into();
        *f.deps.runtime.lock().unwrap() = Arc::new(MockRuntime {
            provider,
            model,
            api_key: None,
            headers: rt.headers.clone(),
            isolated_preflight: true,
            native_auth_ok: false,
            native_auth_reads: rt.native_auth_reads.clone(),
            stream_options: rt.stream_options.clone(),
            fail_consult: false,
        });
    }
    *f.deps.candidates.lock().unwrap() = Ok(vec![AdvisorCandidate {
        provider_id: "openai-codex".into(),
        provider_label: "ChatGPT / Codex".into(),
        model_id: "gpt-codex".into(),
        model_label: "GPT Codex".into(),
        efforts: vec![],
    }]);
    let ext = f.advisor.extension_for_generation(default_input(None, false)).await.unwrap();
    let res = ext.tools()[0]
        .execute(
            "codex-advisor",
            obj(json!({ "providerId": "openai-codex", "modelId": "gpt-codex" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(parse_details(&res).status, "completed");
}

/// ts: Pi-native reviewer auth is preflighted at dispatch and fails closed when absent
#[tokio::test]
async fn pi_native_reviewer_auth_is_preflighted_at_dispatch_and_fails_closed_when_absent() {
    let cand = default_candidate();
    let auth = Fixture::new();
    {
        let rt = auth.deps.runtime.lock().unwrap().clone();
        let mut provider = rt.provider.clone();
        provider.is_builtin = true;
        *auth.deps.runtime.lock().unwrap() = Arc::new(MockRuntime {
            provider,
            model: rt.model.clone(),
            api_key: None,
            headers: rt.headers.clone(),
            isolated_preflight: false,
            native_auth_ok: true,
            native_auth_reads: rt.native_auth_reads.clone(),
            stream_options: rt.stream_options.clone(),
            fail_consult: false,
        });
    }
    let ext = auth.advisor.extension_for_generation(default_input(None, false)).await.unwrap();
    ext.tools()[0]
        .execute(
            "native-advisor",
            obj(json!({ "providerId": cand.provider_id, "modelId": cand.model_id })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(auth.native_auth_reads.load(Ordering::Acquire), 1);

    let unauth = Fixture::new();
    {
        let rt = unauth.deps.runtime.lock().unwrap().clone();
        let mut provider = rt.provider.clone();
        provider.is_builtin = true;
        *unauth.deps.runtime.lock().unwrap() = Arc::new(MockRuntime {
            provider,
            model: rt.model.clone(),
            api_key: None,
            headers: rt.headers.clone(),
            isolated_preflight: false,
            native_auth_ok: false,
            native_auth_reads: rt.native_auth_reads.clone(),
            stream_options: rt.stream_options.clone(),
            fail_consult: false,
        });
    }
    let unavailable = unauth.advisor.extension_for_generation(default_input(None, false)).await.unwrap();
    let res = unavailable.tools()[0]
        .execute(
            "native-unavailable",
            obj(json!({ "providerId": cand.provider_id, "modelId": cand.model_id })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(parse_details(&res).status, "failed");
    assert!(unauth.events.lock().unwrap().is_empty());
}

/// ts: unreported usage receives the dispatched attempt identity and persistence failure leaves it unmarked
#[tokio::test]
async fn unreported_usage_receives_the_dispatched_attempt_identity_and_persistence_failure_leaves_it_unmarked() {
    let f = Fixture::new();
    let cand = default_candidate();
    {
        let rt = f.deps.runtime.lock().unwrap().clone();
        *f.deps.runtime.lock().unwrap() = Arc::new(MockRuntime {
            provider: rt.provider.clone(),
            model: rt.model.clone(),
            api_key: rt.api_key.clone(),
            headers: rt.headers.clone(),
            isolated_preflight: false,
            native_auth_ok: true,
            native_auth_reads: rt.native_auth_reads.clone(),
            stream_options: rt.stream_options.clone(),
            fail_consult: true,
        });
    }
    f.deps.fail_unreported_usage.store(true, Ordering::Release);
    let ext = f.advisor.extension_for_generation(default_input(None, false)).await.unwrap();
    ext.tools()[0]
        .execute(
            "failed-call",
            obj(json!({ "providerId": cand.provider_id, "modelId": cand.model_id })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let prepared_id = f.prepared_id.lock().unwrap().clone().expect("prepared id");
    assert_eq!(*f.unreported_recorded.lock().unwrap(), Some(("failed".into(), prepared_id)));
    assert!(!f.events.lock().unwrap().iter().any(|e| e == "usage_recorded"));
}
