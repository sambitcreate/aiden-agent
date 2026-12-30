//! port-of: main/services/skill-invocation-flow.integration.test.ts

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use aiden_chat_orchestration::admission::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnLease, PreparedSkillInvocation,
};
use aiden_chats::store::{AppendMeta, ChatStore, NewChat};
use aiden_generation_core::messages::{NoGrabbedElements, PiModelRef, chat_message_to_pi_message};
use aiden_json::{JsString, Object, Value, json};
use aiden_protocol::ChatMessage;
use aiden_shared::skill_provenance::{SkillInvocationError, SkillProvenanceV1};
use aiden_skills::core::{ConfiguredSkill, DiscoveredSkill, SkillSource, WorkspacePermission};

use aiden_skills::invocation::*;
use aiden_skills::registry::*;
use async_trait::async_trait;
use regex::Regex;

struct MutableDeps {
    candidates: Mutex<Vec<DiscoveredSkill>>,
    workspace: RegistryWorkspace,
}

#[async_trait]
impl SkillRegistryDependencies for MutableDeps {
    async fn get_workspace(&self, id: &str) -> Option<RegistryWorkspace> {
        (self.workspace.id == id).then(|| self.workspace.clone())
    }

    async fn list_configured(&self) -> Vec<ConfiguredSkill> {
        Vec::new()
    }

    async fn discover(&self, _workspace_root: Option<&str>) -> Vec<DiscoveredSkill> {
        self.candidates.lock().unwrap().clone()
    }

    fn now(&self) -> f64 {
        1.0
    }

    fn invocation_key(&self) -> &[u8] {
        &[19; 32]
    }
}

struct FlowCommit<'a> {
    registry: Arc<SkillRegistry>,
    store: &'a ChatStore,
    lease: &'a ChatTurnLease,
    chat_id: &'a str,
    workspace_id: &'a str,
    content: &'a str,
}

#[async_trait]
impl ResolveFreshSkill for FlowCommit<'_> {
    async fn resolve_fresh(
        &self,
        workspace_id: &str,
        invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        self.registry.resolve_fresh(workspace_id, invocation_id).await
    }
}

#[async_trait]
impl SkillAppendCommit for FlowCommit<'_> {
    type Output = Object;
    type Error = String;

    fn is_current(&self) -> bool {
        self.lease.is_active()
    }

    fn prepare_lease(&self, prepared: PreparedSkillInvocation) {
        self.lease.prepare_skill_invocation(prepared).unwrap();
    }

    async fn append(&self, prepared: PreparedSkillInvocation) -> Result<Object, String> {
        let message = json!({
            "id": prepared.user_message_id,
            "role": "user",
            "content": self.content,
            "createdAt": 1,
            "skill": {
                "version": 1,
                "name": prepared.provenance.name,
                "source": prepared.provenance.source,
            },
        });
        let current = || self.lease.is_active();
        self.store
            .append_message(
                self.chat_id,
                &message,
                AppendMeta {
                    expected_workspace_id: Some(self.workspace_id.to_owned()),
                    is_current: Some(&current),
                    ..Default::default()
                },
            )
            .map_err(|error| error.to_string())
    }
}

struct CommitDeps {
    registry: Arc<SkillRegistry>,
    appended: AtomicBool,
    current: bool,
}

#[async_trait]
impl ResolveFreshSkill for CommitDeps {
    async fn resolve_fresh(
        &self,
        workspace_id: &str,
        invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        self.registry.resolve_fresh(workspace_id, invocation_id).await
    }
}

#[async_trait]
impl SkillAppendCommit for CommitDeps {
    type Output = ();
    type Error = String;

    fn is_current(&self) -> bool {
        self.current
    }

    fn prepare_lease(&self, _prepared: PreparedSkillInvocation) {}

    async fn append(&self, _prepared: PreparedSkillInvocation) -> Result<(), String> {
        self.appended.store(true, Ordering::SeqCst);
        Ok(())
    }
}

/// ts: the production skill turn commits safe provenance and injects private instructions once
#[test]
fn the_production_skill_turn_commits_safe_provenance_and_injects_private_instructions_once() {
    let directory = tempfile::Builder::new().prefix("aiden-skill-flow-").tempdir().unwrap();
    let workspace = RegistryWorkspace {
        id: "workspace-a".to_owned(),
        folder_path: Some("/trusted/workspace-a".to_owned()),
        permission: WorkspacePermission::Ask,
        disabled_skills: Vec::new(),
    };
    let secret = "PRIVATE_SKILL_INSTRUCTIONS_9b27";
    let private_path = "/trusted/workspace-a/.agents/review/SKILL.md";
    let discovered = DiscoveredSkill {
        id: format!("workspace:{private_path}"),
        name: "Review".to_owned(),
        description: "Review a change".to_owned(),
        instructions: secret.to_owned(),
        model_invocable: None,
        user_invocable: None,
        source: SkillSource::Workspace,
        path: private_path.to_owned(),
    };
    let deps = Arc::new(MutableDeps { candidates: Mutex::new(vec![discovered]), workspace: workspace.clone() });
    let registry = Arc::new(SkillRegistry::new(deps.clone()).unwrap());
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let snapshot = runtime.block_on(registry.snapshot(&workspace.id)).unwrap();
    let invocation = snapshot.catalog.iter().find(|entry| entry.available).unwrap().clone();

    let store = ChatStore::new(directory.path(), Default::default());
    let chat = store.create(NewChat { workspace_id: Some(workspace.id.clone()), ..Default::default() }).unwrap();
    let chat_id = chat.get("id").and_then(Value::as_str).unwrap().to_owned();
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let lease = admission.try_begin(&chat_id, "turn-a", "owner-a", false).unwrap();
    lease.reserve_skill_preparation().unwrap();
    let content = "Check this patch.";
    let commit = FlowCommit {
        registry: registry.clone(),
        store: &store,
        lease: &lease,
        chat_id: &chat_id,
        workspace_id: &workspace.id,
        content,
    };
    let committed = runtime
        .block_on(commit_skill_invocation_for_append(
            &PrepareSkillInvocationForAppendInput {
                invocation_id: &invocation.invocation_id,
                role: aiden_protocol::ChatRole::User,
                content,
                attachments: None,
                grabbed_elements: None,
                workspace_id: &workspace.id,
                user_message_id: "message-a",
            },
            &commit,
            &NoSkillAnalytics,
        ))
        .unwrap();
    let messages = committed.get("messages").and_then(Value::as_array).unwrap();
    let current_user = messages.last().unwrap().clone();
    assert_eq!(current_user.get("id").and_then(Value::as_str), Some("message-a"));
    assert_eq!(current_user.get("skill"), Some(&json!({ "version": 1, "name": "Review", "source": "workspace" })));

    let persisted = std::fs::read_to_string(directory.path().join(format!("{chat_id}.json"))).unwrap();
    let forbidden = Regex::new(&format!("{secret}|{private_path}|invocationId")).unwrap();
    assert!(!forbidden.is_match(&persisted), "the journal must not carry skill instructions or paths");
    let persisted_chat: Value = aiden_json::parse(&persisted).unwrap();
    assert_eq!(
        persisted_chat.get("messages").and_then(Value::as_array).unwrap()[0].get("skill"),
        Some(&json!({ "version": 1, "name": "Review", "source": "workspace" }))
    );

    lease.settle_async_work(false).unwrap();
    let handed_off = Arc::new(Mutex::new(None));
    let capture = handed_off.clone();
    assert!(
        admission
            .handoff(&chat_id, "turn-a", "owner-a", move |invocation, _| {
                *capture.lock().unwrap() = invocation.cloned();
                Ok::<(), ()>(())
            })
            .unwrap()
    );
    let prepared = handed_off.lock().unwrap().clone().unwrap();
    let provenance: SkillProvenanceV1 = aiden_shared::skill_provenance::parse_skill_provenance_v1(
        &current_user.get("skill").cloned().unwrap_or(Value::Null),
    )
    .unwrap();
    let current =
        CurrentUserMessage { id: current_user.get("id").and_then(Value::as_str).unwrap(), skill: Some(&provenance) };
    let prompt = prepared_skill_prompt_for_current_turn(&prepared, &workspace.id, Some(&current), None).unwrap();
    let model = PiModelRef {
        id: "test-model".to_owned(),
        api: "openai-completions".to_owned(),
        provider: "test-provider".to_owned(),
    };
    let chat_message: ChatMessage = aiden_json::from_value(current_user.clone()).unwrap();
    let current_pi = chat_message_to_pi_message(
        &chat_message,
        &model,
        false,
        false,
        Some(&JsString::from(prompt)),
        &NoGrabbedElements,
    );
    let serialized = aiden_json::to_string(&current_pi);
    assert!(Regex::new(secret).unwrap().is_match(&serialized));
    assert!(serialized.contains("Check this patch."));
    let without_prompt = aiden_json::to_string(&chat_message_to_pi_message(
        &chat_message,
        &model,
        false,
        false,
        None,
        &NoGrabbedElements,
    ));
    assert!(!Regex::new(secret).unwrap().is_match(&without_prompt));
    assert!(!admission.handoff(&chat_id, "turn-a", "owner-a", |_, _| Ok::<(), ()>(())).unwrap());

    deps.candidates.lock().unwrap()[0].instructions = "Changed private instructions.".to_owned();
    let message_count = store.get(&chat_id).unwrap().unwrap().get("messages").and_then(Value::as_array).unwrap().len();
    let stale = CommitDeps { registry: registry.clone(), appended: AtomicBool::new(false), current: true };
    let error = runtime
        .block_on(commit_skill_invocation_for_append(
            &PrepareSkillInvocationForAppendInput {
                invocation_id: &invocation.invocation_id,
                role: aiden_protocol::ChatRole::User,
                content: "Try the stale reference.",
                attachments: None,
                grabbed_elements: None,
                workspace_id: &workspace.id,
                user_message_id: "message-stale",
            },
            &stale,
            &NoSkillAnalytics,
        ))
        .unwrap_err();
    match error {
        SkillCommitError::Skill(error) => assert!(Regex::new("expired or changed").unwrap().is_match(&error.message)),
        SkillCommitError::Append(error) => panic!("unexpected append error: {error}"),
    }
    assert!(!stale.appended.load(Ordering::SeqCst));
    assert_eq!(
        store.get(&chat_id).unwrap().unwrap().get("messages").and_then(Value::as_array).unwrap().len(),
        message_count
    );
}
