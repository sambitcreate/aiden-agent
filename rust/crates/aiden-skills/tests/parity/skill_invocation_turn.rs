//! port-of: main/services/skill-invocation-turn.test.ts

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Mutex};

use aiden_chat_orchestration::admission::{
    ChatTurnAdmission, ChatTurnAdmissionOptions, ChatTurnError, HandoffFailure, LeaseTimerId, LeaseTimers,
    PreparedSkillInvocation,
};
use aiden_json::json;
use aiden_protocol::ChatRole;
use aiden_shared::skill_provenance::{SkillInvocationError, SkillInvocationErrorCode, SkillProvenanceV1};
use aiden_skills::core::{SkillRegistryCandidate, SkillSource};
use aiden_skills::invocation::*;
use aiden_skills::registry::RegisteredSkill;
use async_trait::async_trait;
use regex::Regex;

fn skill(name: &str, instructions: &str, source: SkillSource) -> RegisteredSkill {
    let candidate =
        SkillRegistryCandidate::new(format!("configured:{name}"), name, "Review changes", instructions, source, true);
    RegisteredSkill {
        candidate,
        available: true,
        unavailable_reason: None,
        workspace_off: false,
        invocation_id: format!("sk1_{}", "a".repeat(43)),
        tool_key: "skill_review".to_owned(),
    }
}

fn default_skill() -> RegisteredSkill {
    skill("Review", "Inspect the diff carefully.", SkillSource::Configured)
}

static INVOCATION: LazyLock<String> = LazyLock::new(|| format!("sk1_{}", "a".repeat(43)));

fn input<'a>(content: &'a str, workspace: &'a str, message: &'a str) -> PrepareSkillInvocationForAppendInput<'a> {
    PrepareSkillInvocationForAppendInput {
        invocation_id: INVOCATION.as_str(),
        role: ChatRole::User,
        content,
        attachments: None,
        grabbed_elements: None,
        workspace_id: workspace,
        user_message_id: message,
    }
}

/// ts: Pi formatting is bounded, XML-safe, and returns safe provenance only
#[test]
fn pi_formatting_is_bounded_xml_safe_and_returns_safe_provenance_only() {
    let mut skill = skill("Review", "Inspect the diff carefully.", SkillSource::Configured);
    skill.candidate.name = "Review \">&".to_owned();
    skill.candidate.path = Some("/private/skill \">&/SKILL.md".to_owned());
    let prepared =
        format_prepared_skill_invocation(&skill, "Check the current patch.", "workspace-a", "message-a").unwrap();
    assert!(prepared.formatted_prompt.contains("name=\"Review &quot;&gt;&amp;\""), "{}", prepared.formatted_prompt);
    assert!(prepared.formatted_prompt.contains("location=\"/private/skill &quot;&gt;&amp;/SKILL.md\""));
    assert!(prepared.formatted_prompt.contains("Inspect the diff carefully."));
    assert!(prepared.formatted_prompt.contains("Check the current patch."));
    assert_eq!(prepared.provenance, SkillProvenanceV1 { name: "Review \">&".to_owned(), source: "configured" });
    let provenance = json!({
        "version": 1,
        "name": prepared.provenance.name,
        "source": prepared.provenance.source,
    });
    let serialized = aiden_json::to_string(&provenance);
    assert!(!Regex::new("private|instructions|invocationId").unwrap().is_match(&serialized));
}

/// ts: formatted invocations fail closed at the aggregate byte boundary
#[test]
fn formatted_invocations_fail_closed_at_the_aggregate_byte_boundary() {
    let error = format_prepared_skill_invocation(
        &skill("Review", &"x".repeat(aiden_skills::INSTRUCTION_BYTES), SkillSource::Configured),
        &"y".repeat(aiden_skills::FORMATTED_INVOCATION_BYTES),
        "workspace-a",
        "message-a",
    )
    .unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::InstructionsTooLarge);
}

/// ts: turn snapshots are exact, one-shot, and clear with their lease
#[test]
fn turn_snapshots_are_exact_one_shot_and_clear_with_their_lease() {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let prepared =
        format_prepared_skill_invocation(&default_skill(), "Review this change.", "workspace-a", "message-a").unwrap();
    let lease = admission.try_begin("chat-a", "turn-a", "owner-a", false).unwrap();
    lease.reserve_skill_preparation().unwrap();
    lease.prepare_skill_invocation(prepared.clone()).unwrap();
    lease.settle_async_work(false).unwrap();
    assert!(!admission.handoff("chat-a", "turn-b", "owner-a", |_, _| Ok::<(), ()>(())).unwrap());
    assert!(!admission.handoff("chat-a", "turn-a", "owner-b", |_, _| Ok::<(), ()>(())).unwrap());
    let received = Arc::new(Mutex::new(None));
    let capture = received.clone();
    assert!(
        admission
            .handoff("chat-a", "turn-a", "owner-a", move |invocation, _| {
                *capture.lock().unwrap() = invocation.cloned();
                Ok::<(), ()>(())
            })
            .unwrap()
    );
    assert_eq!(*received.lock().unwrap(), Some(prepared));
    assert!(!admission.handoff("chat-a", "turn-a", "owner-a", |_, _| Ok::<(), ()>(())).unwrap());
}

/// ts: a throwing handoff keeps the snapshot fail-closed until explicit release
#[test]
fn a_throwing_handoff_keeps_the_snapshot_fail_closed_until_explicit_release() {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions::default());
    let prepared =
        format_prepared_skill_invocation(&default_skill(), "Review this change.", "workspace-a", "message-a").unwrap();
    let lease = admission.try_begin("chat-a", "turn-a", "owner-a", false).unwrap();
    lease.reserve_skill_preparation().unwrap();
    lease.prepare_skill_invocation(prepared.clone()).unwrap();
    lease.settle_async_work(false).unwrap();
    let received = Arc::new(Mutex::new(None));
    let capture = received.clone();
    let result = admission.handoff("chat-a", "turn-a", "owner-a", move |invocation, _| {
        *capture.lock().unwrap() = invocation.cloned();
        Err::<(), String>("registration failed".to_owned())
    });
    assert!(matches!(result, Err(HandoffFailure::Registration(message)) if message == "registration failed"));
    assert_eq!(*received.lock().unwrap(), Some(prepared));
    assert!(lease.is_active());
    lease.release().unwrap();
    assert!(!lease.is_active());
    assert!(!admission.handoff("chat-a", "turn-a", "owner-a", |_, _| Ok::<(), ()>(())).unwrap());
}

/// ts: prepared prompt admission is process-bounded and restores budget after release
#[test]
fn prepared_prompt_admission_is_process_bounded_and_restores_budget_after_release() {
    let admission = ChatTurnAdmission::new(ChatTurnAdmissionOptions {
        max_prepared_turns: 1.0,
        max_prepared_bytes: 2.0 * 1024.0 * 1024.0,
        ..Default::default()
    });
    let first = admission.try_begin("chat-a", "turn-a", "owner-a", false).unwrap();
    let second = admission.try_begin("chat-b", "turn-b", "owner-b", false).unwrap();
    first.reserve_skill_preparation().unwrap();
    first
        .prepare_skill_invocation(
            format_prepared_skill_invocation(&default_skill(), "Review A.", "workspace-a", "message-a").unwrap(),
        )
        .unwrap();
    assert_eq!(second.reserve_skill_preparation(), Err(ChatTurnError::SkillCapacity));
    first.release().unwrap();
    assert_eq!(second.reserve_skill_preparation(), Err(ChatTurnError::SkillCapacity));
    first.settle_async_work(false).unwrap();
    second.reserve_skill_preparation().unwrap();
    second
        .prepare_skill_invocation(
            format_prepared_skill_invocation(&default_skill(), "Review B.", "workspace-a", "message-b").unwrap(),
        )
        .unwrap();
    second.release().unwrap();
    second.settle_async_work(false).unwrap();
}

/// ts: an abandoned prepared turn expires and releases its prompt budget
#[test]
fn an_abandoned_prepared_turn_expires_and_releases_its_prompt_budget() {
    let timers = MockTimers::new();
    let admission = ChatTurnAdmission::with_timers(
        ChatTurnAdmissionOptions {
            lease_ttl_ms: 15.0,
            max_prepared_turns: 1.0,
            max_prepared_bytes: 2.0 * 1024.0 * 1024.0,
            ..Default::default()
        },
        timers.clone(),
    );
    let abandoned = admission.try_begin("chat-a", "turn-a", "owner-a", false).unwrap();
    abandoned.reserve_skill_preparation().unwrap();
    abandoned
        .prepare_skill_invocation(
            format_prepared_skill_invocation(&default_skill(), "Review A.", "workspace-a", "message-a").unwrap(),
        )
        .unwrap();
    timers.tick(15.0);
    assert!(!abandoned.is_active());
    let next = admission.try_begin("chat-b", "turn-b", "owner-b", false).unwrap();
    assert_eq!(next.reserve_skill_preparation(), Err(ChatTurnError::SkillCapacity));
    abandoned.settle_async_work(false).unwrap();
    next.reserve_skill_preparation().unwrap();
    next.prepare_skill_invocation(
        format_prepared_skill_invocation(&default_skill(), "Review B.", "workspace-a", "message-b").unwrap(),
    )
    .unwrap();
    next.release().unwrap();
    next.settle_async_work(false).unwrap();
}

/// A manual clock for lease expiry (the TS test waits 50 ms; CI takes no wall time).
type TimerRow = (LeaseTimerId, f64, Option<Box<dyn FnOnce() + Send + Sync>>);

struct MockTimers {
    now: Mutex<f64>,
    next: std::sync::atomic::AtomicU64,
    timers: Mutex<Vec<TimerRow>>,
}

impl MockTimers {
    fn new() -> Arc<Self> {
        Arc::new(Self { now: Mutex::new(0.0), next: Default::default(), timers: Mutex::new(Vec::new()) })
    }

    fn tick(&self, milliseconds: f64) {
        let now = {
            let mut now = self.now.lock().unwrap();
            *now += milliseconds;
            *now
        };
        let due: Vec<_> = {
            let mut timers = self.timers.lock().unwrap();
            let mut due = Vec::new();
            for (id, at, callback) in timers.iter_mut() {
                if *at <= now {
                    due.push((*id, callback.take()));
                }
            }
            due
        };
        for (id, callback) in due {
            self.timers.lock().unwrap().retain(|(timer, _, _)| *timer != id);
            if let Some(callback) = callback {
                callback();
            }
        }
    }
}

impl LeaseTimers for MockTimers {
    fn schedule(&self, delay_ms: f64, callback: Box<dyn FnOnce() + Send + Sync>) -> LeaseTimerId {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let due = *self.now.lock().unwrap() + delay_ms;
        self.timers.lock().unwrap().push((id, due, Some(callback)));
        id
    }

    fn cancel(&self, id: LeaseTimerId) {
        self.timers.lock().unwrap().retain(|(timer, _, _)| *timer != id);
    }
}

struct CountingResolver {
    resolutions: AtomicUsize,
}

#[async_trait]
impl ResolveFreshSkill for CountingResolver {
    async fn resolve_fresh(
        &self,
        _workspace_id: &str,
        _invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        self.resolutions.fetch_add(1, Ordering::SeqCst);
        Ok(default_skill())
    }
}

/// ts: raw message bounds run before whitespace normalization or fresh resolution
#[test]
fn raw_message_bounds_run_before_whitespace_normalization_or_fresh_resolution() {
    let resolver = CountingResolver { resolutions: AtomicUsize::new(0) };
    let content = " ".repeat(aiden_skills::FORMATTED_INVOCATION_BYTES + 1);
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let error = runtime
        .block_on(prepare_skill_invocation_for_append(&input(&content, "workspace-a", "message-a"), &resolver))
        .unwrap_err();
    assert_eq!(error.code, SkillInvocationErrorCode::InstructionsTooLarge);
    assert_eq!(resolver.resolutions.load(Ordering::SeqCst), 0);
}

/// ts: an explicit skill never downgrades to an ordinary message without a workspace
#[test]
fn an_explicit_skill_never_downgrades_to_an_ordinary_message_without_a_workspace() {
    assert_eq!(require_skill_invocation_workspace(Some("workspace-a")).unwrap(), "workspace-a");
    for workspace in [None, Some("")] {
        let error = require_skill_invocation_workspace(workspace).unwrap_err();
        assert_eq!(error.code, SkillInvocationErrorCode::WorkspaceChanged);
    }
}

/// ts: user formatting refuses model-only skills and permits explicitly requested user-only bodies
#[test]
fn user_formatting_refuses_model_only_skills_and_permits_explicitly_requested_user_only_bodies() {
    let mut model_only = default_skill();
    model_only.candidate.user_invocable = Some(false);
    let error = format_prepared_skill_invocation(&model_only, "", "one", "message").unwrap_err();
    assert!(Regex::new("does not allow user invocation").unwrap().is_match(&error.message));
    let mut user_only = default_skill();
    user_only.candidate.model_invocable = Some(false);
    let prepared = format_prepared_skill_invocation(&user_only, "", "one", "message").unwrap();
    assert!(prepared.formatted_prompt.contains("Inspect the diff carefully"));
}

#[derive(Default)]
struct Recorder(Mutex<Vec<SkillUsedEvent>>);

impl SkillAnalytics for Recorder {
    fn report_skill_used(&self, event: &SkillUsedEvent) {
        self.0.lock().unwrap().push(event.clone());
    }
}

struct Commit {
    skill: RegisteredSkill,
    fail: bool,
}

#[async_trait]
impl ResolveFreshSkill for Commit {
    async fn resolve_fresh(
        &self,
        _workspace_id: &str,
        _invocation_id: &str,
    ) -> Result<RegisteredSkill, SkillInvocationError> {
        Ok(self.skill.clone())
    }
}

#[async_trait]
impl SkillAppendCommit for Commit {
    type Output = ();
    type Error = String;

    fn is_current(&self) -> bool {
        true
    }

    fn prepare_lease(&self, _prepared: PreparedSkillInvocation) {}

    async fn append(&self, _prepared: PreparedSkillInvocation) -> Result<(), String> {
        if self.fail { Err("append failed".to_owned()) } else { Ok(()) }
    }
}

/// ts: a skill counts once after its message is saved, and only a bundled skill's name is sent
#[test]
fn a_skill_counts_once_after_its_message_is_saved_and_only_a_bundled_skills_name_is_sent() {
    let recorder = Recorder::default();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let failing = Commit { skill: default_skill(), fail: true };
    let result = runtime.block_on(commit_skill_invocation_for_append(
        &input("Run it", "workspace-a", "message-a"),
        &failing,
        &recorder,
    ));
    assert!(matches!(result, Err(SkillCommitError::Append(message)) if message == "append failed"));
    assert_eq!(*recorder.0.lock().unwrap(), Vec::new());

    let private = Commit { skill: skill("My Private Skill", "body", SkillSource::Configured), fail: false };
    runtime
        .block_on(commit_skill_invocation_for_append(&input("Run it", "workspace-a", "message-a"), &private, &recorder))
        .unwrap();
    let builtin = Commit { skill: skill("Frontend-Design", "body", SkillSource::Builtin), fail: false };
    runtime
        .block_on(commit_skill_invocation_for_append(&input("Run it", "workspace-a", "message-a"), &builtin, &recorder))
        .unwrap();
    assert_eq!(
        *recorder.0.lock().unwrap(),
        vec![
            SkillUsedEvent { source: "user", skill_id: None },
            SkillUsedEvent { source: "builtin", skill_id: Some("frontend-design".to_owned()) },
        ]
    );
}
