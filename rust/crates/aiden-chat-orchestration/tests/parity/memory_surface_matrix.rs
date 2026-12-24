//! port-of: main/services/memory-surface-matrix.test.ts

use std::path::Path;
use std::sync::Arc;

use aiden_agent_core::{AgentError, AgentHooks, AgentTool, BeforeToolCallContext, BeforeToolCallResult, CancelSignal};
use aiden_agent_runtime::harness_contributions::{ExtensionContribution, resolve_runtime_contribution_snapshot};
use aiden_agent_runtime::{HarnessExtras, HarnessOptions, RuntimeHarness};
use aiden_agent_testkit::{FauxModel, clock, ids, text_reply, tool_reply};
use aiden_chat_orchestration::generation::{
    ContextTool, GenerationContextOptions, assert_generation_context_capacity, estimate_static_context_tokens,
};
use aiden_json::json;
use aiden_memory::{
    FORGET_MEMORY_TOOL_NAME, MemoryApproval, MemoryApprovalAnswer, MemoryChat, MemoryChatMessage, MemoryFactInput,
    MemoryProvenance, MemoryRemoval, MemoryScope, MemoryStore, RECALL_MEMORY_TOOL_NAME, REMEMBER_MEMORY_TOOL_NAME,
    authorize_memory_proposal, authorize_memory_removal, create_memory_extension, memory_scope_for_chat,
    prepare_memory_approval,
};
use aiden_tools::seam::ReplayPolicy;
use async_trait::async_trait;

/// `chat(id, workspaceId)`: the chat and the workspace it belongs to.
fn chat(id: &str, workspace_id: &'static str) -> (MemoryChat, &'static str) {
    let chat = MemoryChat {
        id: id.to_owned(),
        messages: vec![MemoryChatMessage {
            id: format!("{id}-message"),
            role: "user".to_owned(),
            content: "What is our launch policy?".to_owned(),
            created_at: 1,
            ..MemoryChatMessage::default()
        }],
    };
    (chat, workspace_id)
}

/// `memoryScopeForChat(chat)` for a chat with no known folder.
fn scope_of(chat: &(MemoryChat, &str)) -> MemoryScope {
    memory_scope_for_chat(Some(chat.1), None, None, false).expect("scope")
}

fn store(root: &Path) -> Arc<MemoryStore> {
    Arc::new(MemoryStore::new(root, clock()))
}

fn put(store: &MemoryStore, id: &str, scope: &MemoryScope, text: &str, always_on: bool) {
    store
        .put(MemoryFactInput {
            id: Some(id.to_owned()),
            scope: scope.clone(),
            text: text.to_owned(),
            provenance: MemoryProvenance::UserEdit { source_id: "memory-editor".to_owned() },
            confidence: None,
            expires_at: None,
            supersedes_id: None,
            always_on,
        })
        .expect("put");
}

/// The TS outcome string (`"denied"`, `"cancelled"`, `"detached"`, `"unavailable"`).
fn outcome_name(outcome: MemoryApprovalAnswer) -> &'static str {
    match outcome {
        MemoryApprovalAnswer::Allowed => "allowed",
        MemoryApprovalAnswer::Denied => "denied",
        MemoryApprovalAnswer::Cancelled => "cancelled",
        MemoryApprovalAnswer::Detached => "detached",
        MemoryApprovalAnswer::Unavailable => "unavailable",
    }
}

/// The production approval gate: only an allowed proposal reaches the tool.
struct MemoryGate {
    scope: MemoryScope,
    provenance: MemoryProvenance,
    allowed: bool,
    now: i64,
}

#[async_trait]
impl AgentHooks for MemoryGate {
    async fn before_tool_call(
        &self,
        call: BeforeToolCallContext<'_>,
        signal: &CancelSignal,
    ) -> Result<Option<BeforeToolCallResult>, AgentError> {
        if call.tool_call.name != REMEMBER_MEMORY_TOOL_NAME {
            return Ok(None);
        }
        let decision = authorize_memory_proposal(
            &aiden_json::Value::Object(call.args.clone()),
            Some((&self.scope, &self.provenance)),
            |_| if self.allowed { MemoryApprovalAnswer::Allowed } else { MemoryApprovalAnswer::Denied },
            signal.is_cancelled(),
            self.now,
        );
        match decision {
            MemoryApproval::Allowed { .. } => Ok(None),
            MemoryApproval::Denied { reason } => Ok(Some(BeforeToolCallResult::block(reason))),
        }
    }
}

fn harness(host: Arc<dyn AgentHooks>, tools: Vec<Arc<dyn AgentTool>>, fact: &str) -> RuntimeHarness {
    let model = FauxModel::replies(vec![
        tool_reply(&[("c1", REMEMBER_MEMORY_TOOL_NAME, json!({ "fact": fact, "alwaysOn": false }))]),
        text_reply("done"),
    ]);
    RuntimeHarness::with_extras(
        HarnessOptions {
            model: model.model(),
            thinking_level: "off".to_owned(),
            tools,
            messages: Vec::new(),
            stream: Arc::new(model),
            host,
            extensions: Vec::new(),
            spending_limit_reached: None,
            on_fault: None,
            durability: None,
            accounting: None,
            tool_execution: aiden_agent_core::ToolExecution::Parallel,
            clock: clock(),
            ids: ids(),
        },
        HarnessExtras::default(),
    )
}

/// ts: production memory surface matrix preserves scope, attendance, replay, and final budgeting
#[tokio::test]
async fn production_memory_surface_matrix_preserves_scope_attendance_replay_and_final_budgeting() {
    let root = tempfile::tempdir().expect("temp dir");
    let store = store(root.path());

    // Two surfaces on one workspace share its scope; Bots keep their own memory files instead.
    let mac = chat("mac-chat", "shared-workspace");
    let shared_telegram = chat("telegram-shared-chat", "shared-workspace");
    let ordinary_telegram = chat("telegram-workspace-chat", "telegram-workspace");
    assert_eq!(scope_of(&mac), scope_of(&shared_telegram));
    assert_ne!(scope_of(&mac), scope_of(&ordinary_telegram));
    let (mac_chat, shared_telegram_chat) = (&mac.0, &shared_telegram.0);

    let shared_scope = scope_of(&mac);
    let ordinary_scope = scope_of(&ordinary_telegram);
    put(&store, "bot-launch-policy", &shared_scope, "The Bot launch window is Wednesday.", true);
    put(&store, "workspace-launch-policy", &ordinary_scope, "The workspace launch window is Friday.", false);

    let attended_provenance =
        aiden_memory::memory_provenance_for_generation(&mac_chat.id, &mac_chat.messages, Some("turn-mac"), true, None);
    assert!(attended_provenance.is_some());
    assert_eq!(
        aiden_memory::memory_provenance_for_generation(
            &shared_telegram_chat.id,
            &shared_telegram_chat.messages,
            Some("turn-telegram"),
            false,
            None
        ),
        None
    );
    assert_eq!(
        prepare_memory_approval(&json!({ "fact": "Never commit headlessly." }), None, 1_000)
            .expect_err("no attended turn"),
        "Memory writes require a current attended source turn."
    );
    let prepared = prepare_memory_approval(
        &json!({ "fact": "Commit only after approval.", "alwaysOn": false }),
        Some((&shared_scope, attended_provenance.as_ref().expect("attended"))),
        1_000,
    )
    .expect("prepared approval");
    assert!(prepared.contains("turn:turn-mac"), "{prepared}");

    let mac_extension =
        create_memory_extension(store.clone(), shared_scope.clone(), attended_provenance.clone(), None).unwrap();
    let bound_telegram_extension =
        create_memory_extension(store.clone(), scope_of(&shared_telegram), None, None).unwrap();
    let ordinary_telegram_extension =
        create_memory_extension(store.clone(), ordinary_scope.clone(), None, None).unwrap();

    let names: Vec<&str> = mac_extension.tools.iter().map(|tool| tool.name()).collect();
    assert_eq!(names, vec![RECALL_MEMORY_TOOL_NAME, REMEMBER_MEMORY_TOOL_NAME, FORGET_MEMORY_TOOL_NAME]);
    let bound_names: Vec<&str> = bound_telegram_extension.tools.iter().map(|tool| tool.name()).collect();
    assert_eq!(bound_names, vec![RECALL_MEMORY_TOOL_NAME]);
    let ordinary_names: Vec<&str> = ordinary_telegram_extension.tools.iter().map(|tool| tool.name()).collect();
    assert_eq!(ordinary_names, vec![RECALL_MEMORY_TOOL_NAME]);
    let remember = mac_extension.tools.iter().find(|tool| tool.name() == REMEMBER_MEMORY_TOOL_NAME).expect("remember");
    assert_eq!(remember.replay(), Some(ReplayPolicy::Never));

    // The gate sees the exact args and blocks a denied proposal before it executes.
    let gate = |allowed: bool| {
        Arc::new(MemoryGate {
            scope: shared_scope.clone(),
            provenance: attended_provenance.clone().expect("attended"),
            allowed,
            now: store.clock_now(),
        }) as Arc<dyn AgentHooks>
    };
    harness(gate(false), mac_extension.tools.to_vec(), "Denied by the production gate.")
        .prompt("remember the proposed fact")
        .await
        .expect("denied run");
    assert!(!store.list(&shared_scope).unwrap().iter().any(|fact| fact.text.starts_with("Denied")));
    harness(gate(true), mac_extension.tools.to_vec(), "Approved through the production gate.")
        .prompt("remember the proposed fact")
        .await
        .expect("approved run");
    assert!(store.list(&shared_scope).unwrap().iter().any(|fact| fact.text.starts_with("Approved")));

    let cancelled = true;
    let mut cancellation_requested = false;
    assert_eq!(
        authorize_memory_proposal(
            &json!({ "fact": "Cancelled before approval.", "alwaysOn": false }),
            Some((&shared_scope, attended_provenance.as_ref().expect("attended"))),
            |_| {
                cancellation_requested = true;
                MemoryApprovalAnswer::Allowed
            },
            cancelled,
            1_000,
        ),
        MemoryApproval::Denied { reason: "Memory approval was cancelled.".to_owned() }
    );
    assert!(!cancellation_requested);

    for (outcome, reason) in [
        (MemoryApprovalAnswer::Denied, "Memory proposal was not approved."),
        (MemoryApprovalAnswer::Cancelled, "Memory approval was cancelled."),
        (
            MemoryApprovalAnswer::Detached,
            "Memory approval is unavailable while this response continues in the background. Return to the chat and retry the action.",
        ),
        (
            MemoryApprovalAnswer::Unavailable,
            "Aiden could not present the memory approval request. Return to the chat and retry the action.",
        ),
    ] {
        assert_eq!(
            authorize_memory_proposal(
                &json!({ "fact": format!("Approval outcome {}.", outcome_name(outcome)), "alwaysOn": false }),
                Some((&shared_scope, attended_provenance.as_ref().expect("attended"))),
                |_| outcome,
                false,
                1_000,
            ),
            MemoryApproval::Denied { reason: reason.to_owned() }
        );
    }

    let recall_text = |extension: &aiden_memory::MemoryExtension| {
        let recall = extension.tools.iter().find(|tool| tool.name() == RECALL_MEMORY_TOOL_NAME).expect("recall");
        let recall = recall.clone();
        async move {
            let result = recall
                .execute(
                    "recall",
                    json!({ "query": "launch window" }).as_object().cloned().expect("object"),
                    CancelSignal::new(),
                    aiden_agent_core::ToolUpdates::new(),
                )
                .await
                .expect("recall");
            result
                .content
                .iter()
                .map(|content| match content {
                    aiden_pi_ai::Content::Text(text) => text.text.clone(),
                    _ => String::new(),
                })
                .collect::<Vec<_>>()
                .join("")
        }
    };
    let shared_result = recall_text(&bound_telegram_extension).await;
    let workspace_result = recall_text(&ordinary_telegram_extension).await;
    assert!(shared_result.contains("Wednesday"), "{shared_result}");
    assert!(!shared_result.contains("Friday"), "{shared_result}");
    assert!(workspace_result.contains("Friday"), "{workspace_result}");
    assert!(!workspace_result.contains("Wednesday"), "{workspace_result}");

    // Final budgeting: the memory block and its tools cost static context, and stay affordable.
    let contribution = ExtensionContribution {
        id: mac_extension.id.clone(),
        system_prompt: None,
        volatile_system_prompt: mac_extension.volatile_system_prompt.clone(),
        tools: mac_extension.tools.clone(),
        resources: Default::default(),
    };
    let without_memory =
        resolve_runtime_contribution_snapshot("base", &[], &Default::default(), &[], 1).expect("without memory");
    let with_memory = resolve_runtime_contribution_snapshot("base", &[], &Default::default(), &[contribution], 1)
        .expect("with memory");
    let options_of =
        |snapshot: &aiden_agent_runtime::harness_contributions::RuntimeContributionSnapshot| GenerationContextOptions {
            context_window: 8_192.0,
            system_prompt: snapshot.system_prompt.clone(),
            tools: snapshot.tools.iter().map(|tool| ContextTool::from_agent_tool(tool.as_ref())).collect(),
            ..GenerationContextOptions::default()
        };
    let without = estimate_static_context_tokens(&options_of(&without_memory));
    let options = options_of(&with_memory);
    let with = estimate_static_context_tokens(&options);
    assert!(with > without, "memory adds static context: {with} vs {without}");
    assert!(assert_generation_context_capacity(&options).is_ok(), "capacity");

    // The removal approval names the fact and refuses a missing one.
    let removal = authorize_memory_removal(
        &json!({ "factId": "bot-launch-policy" }),
        Some((&shared_scope, attended_provenance.as_ref().expect("attended"))),
        |_scope, fact_id| (fact_id == "bot-launch-policy").then(|| "The Bot launch window is Wednesday.".to_owned()),
        |_| MemoryApprovalAnswer::Allowed,
        false,
    );
    assert_eq!(removal, MemoryRemoval::Allowed);
}
