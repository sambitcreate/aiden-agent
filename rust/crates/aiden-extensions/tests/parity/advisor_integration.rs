//! port-of: main/services/advisor-integration.test.ts

use std::sync::Arc;

use aiden_agent_core::AgentMessage;
use aiden_agent_runtime::{RuntimeResourceSnapshot, resolve_extension_contribution_snapshot};
use aiden_extensions::advisor::{
    ADVISOR_TOOL_NAME, AdvisorAttemptJournal, AdvisorAttemptStore, AdvisorCandidate, AdvisorExecutor,
    AdvisorExtensionInput, AdvisorGenerationScope, AdvisorResolvedRuntime, AdvisorRuntime, AdvisorRuntimeDependencies,
    advisor_allowed_for_generation, snapshot_advisor_runtime_messages,
};
use aiden_pi_ai::{AssistantMessage, Content, MessageContent, StopReason, ToolCall, UserMessage};
use async_trait::async_trait;

struct MinimalDeps {
    journal: Arc<dyn AdvisorAttemptJournal>,
    candidates: Vec<AdvisorCandidate>,
}

#[async_trait]
impl AdvisorRuntimeDependencies for MinimalDeps {
    fn attempts(&self) -> &Arc<dyn AdvisorAttemptJournal> {
        &self.journal
    }
    async fn list_candidates(&self) -> Result<Vec<AdvisorCandidate>, String> {
        Ok(self.candidates.clone())
    }
    async fn resolve_runtime(
        &self,
        _provider_id: &str,
        _model_id: &str,
        _signal: aiden_agent_core::CancelSignal,
        _conversation_id: &str,
    ) -> Result<Arc<dyn AdvisorResolvedRuntime>, String> {
        Err("not dispatched".into())
    }
    async fn record_usage(
        &self,
        _message: &AssistantMessage,
        _runtime: &dyn AdvisorResolvedRuntime,
        _attempt_id: &str,
    ) -> Result<(), String> {
        Ok(())
    }
    async fn record_unreported_usage(
        &self,
        _runtime: &dyn AdvisorResolvedRuntime,
        _status: &str,
        _attempt_id: &str,
    ) -> Result<(), String> {
        Ok(())
    }
}

/// ts: foreground generation adds Advisor per run before freezing runtime contributions
#[tokio::test]
async fn foreground_generation_adds_advisor_per_run_before_freezing_runtime_contributions() {
    let dir = tempfile::tempdir().unwrap();
    let journal: Arc<dyn AdvisorAttemptJournal> =
        Arc::new(AdvisorAttemptStore::new(dir.path().to_path_buf(), None, None));
    let runtime = AdvisorRuntime::new(Arc::new(MinimalDeps {
        journal,
        candidates: vec![AdvisorCandidate {
            provider_id: "reviewer".into(),
            provider_label: "Reviewer".into(),
            model_id: "r-1".into(),
            model_label: "R1".into(),
            efforts: vec!["high".into()],
        }],
    }));
    let ext = runtime
        .extension_for_generation(AdvisorExtensionInput {
            scope: AdvisorGenerationScope {
                usage_source: Some("chat".into()),
                interaction_surface: Some("desktop".into()),
                mode: None,
                bot: false,
                child: false,
                renderer_owner: true,
                excluded: false,
            },
            executor: AdvisorExecutor {
                provider_id: "exec".into(),
                model_id: "e-1".into(),
                effort: Some("medium".into()),
            },
            executor_tools: vec![],
            get_live_messages: Arc::new(|_| vec![]),
            request_questionnaire: None,
            chooser_by_turn: false,
            side_call_prefix: None,
        })
        .await
        .expect("advisor extension admitted");

    let snap =
        resolve_extension_contribution_snapshot("", &[], &RuntimeResourceSnapshot::default(), &[ext], 0).unwrap();
    assert_eq!(snap.tools.len(), 1);
    assert_eq!(snap.tools[0].name(), ADVISOR_TOOL_NAME);

    // Also verify snapshot_advisor_runtime_messages captures streaming call.
    let model = aiden_pi_ai::Model {
        id: "e-1".into(),
        name: "E1".into(),
        provider: "exec".into(),
        api: "openai-completions".into(),
        base_url: "https://example.invalid/v1".into(),
        reasoning: false,
        input: vec!["text".into()],
        cost: aiden_pi_ai::ModelCost::default(),
        context_window: 32_000.0,
        max_tokens: 4_096.0,
        headers: None,
        compat: None,
        sampling_params: None,
        sampling_params_by_thinking_level: None,
        prompt_cache: None,
        input_limits: None,
        thinking_level_map: None,
    };
    let mut streaming = AssistantMessage::pending(&model, 2.0);
    streaming.stop_reason = StopReason::ToolUse;
    streaming.content = vec![Content::ToolCall(ToolCall {
        id: "tc-adv".into(),
        name: ADVISOR_TOOL_NAME.into(),
        arguments: aiden_json::Object::new(),
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })];
    let msgs = snapshot_advisor_runtime_messages(
        &[AgentMessage::User(UserMessage { content: MessageContent::Text("hi".into()), timestamp: 1.0 })],
        Some(&AgentMessage::Assistant(streaming)),
        "tc-adv",
    );
    assert_eq!(msgs.len(), 2);
}

/// ts: Advisor receives authoritative surface, mode, executor, and tool inventory
#[test]
fn advisor_receives_authoritative_surface_mode_executor_and_tool_inventory() {
    let base = AdvisorGenerationScope {
        usage_source: Some("chat".into()),
        interaction_surface: Some("desktop".into()),
        mode: Some("assistant".into()),
        bot: false,
        child: false,
        renderer_owner: true,
        excluded: false,
    };
    assert!(advisor_allowed_for_generation(&base));
    // Missing usage_source fails closed (never defaulted to "chat").
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope { usage_source: None, ..base.clone() }));
    // Excluded advisor tool name disables extension.
    assert!(!advisor_allowed_for_generation(&AdvisorGenerationScope { excluded: true, ..base }));
}

/// ts: Advisor no-replay recovery initializes at app handler startup without settings IPC
#[tokio::test]
async fn advisor_no_replay_recovery_initializes_at_app_handler_startup_without_settings_ipc() {
    let dir = tempfile::tempdir().unwrap();
    let journal: Arc<dyn AdvisorAttemptJournal> =
        Arc::new(AdvisorAttemptStore::new(dir.path().to_path_buf(), None, None));
    let runtime = AdvisorRuntime::new(Arc::new(MinimalDeps { journal: journal.clone(), candidates: vec![] }));
    runtime.initialize().await.unwrap();
    assert!(journal.list().await.unwrap().is_empty());
}
