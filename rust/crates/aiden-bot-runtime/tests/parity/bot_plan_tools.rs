//! port-of: main/services/bot-runtime/bot-plan-tools.test.ts

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Condvar, Mutex};
use std::time::Duration;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::{AgentTool, AgentToolResult, SpecTool, ToolFailure, ToolUpdates};
use aiden_bot_runtime::bot_extension::bot_script_may_call;
use aiden_bot_runtime::bot_file_candidates::{BotFileCandidateInput, BotFileLocationResolver, bot_file_candidates};
use aiden_bot_runtime::bot_plan_tools::{
    BOT_PLAN_MEMO, BotPlanToolBotTurns, BotPlanToolDeps, BotPlanToolPlansPort, plan_step_candidate, plan_tool_call,
    propose_plan_candidate,
};
use aiden_bot_runtime::durable_harness::{DurableModelProvider, SubmitInput, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::error::{BotError, BotResult, BotSignal, now_ms, random_uuid};
use aiden_bot_runtime::tools::{BotToolCall, BotToolCandidate, BotToolReplay, result_text, to_aiden_object};
use aiden_bots::file_tool_router::{
    BotFileToolAccess, BotFileToolLateLocation, BotFileToolLocation, BotFileToolRouterOptions,
    PinnedWorkspaceRootIdentity, build_bot_file_tools,
};
use aiden_bots::messages::approvals::BotApprovalRegistry;
use aiden_bots::messages::courier::{
    BotMessageCourier, BotMessageCourierDeps, BotMessageDeliveryInput, BotMessageTimer,
};
use aiden_bots::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffect, BotMessageEffectKind, BotMessageLedger,
    BotMessageLedgerOptions, create_bot_message_ledger,
};
use aiden_bots::messages::roster::BotRosterEntry;
use aiden_bots::messages::sessions::{
    BotMessageSessions, BotReplyWait, BotSendInput, BotSendResult, BotSessionError, BotSessionState, BotTaskWait,
};
use aiden_bots::messages::shared::{BotMessageTurnKind, bot_message_request_id, bot_message_turn_of};
use aiden_bots::plans::{
    AccessIdentity, AccessMode, BotAccessResolution, BotAccessTarget, BotAccessTargetDeps, BotAdmission,
    BotAuthoritySnapshot, BotClassifiableAction, BotFileToolLocation as PlanFileToolLocation, BotPlanAuthority,
    BotPlanAuthorityDeps, BotPlanCoverCheck, BotPlanDecision, BotPlanRequest, BotPlanRequestResult,
    BotPlanRespondOutcome, BotPlanStatus, BotPlanStepMark, BotPlanValidation, BotPlanValidationContext, BotPlanView,
    BotPlans, BotPlansOptions, BotRunAccessPort, ChatPolicy, FileAuthority, FilesMode, ManagedHomeAuthority,
    OtherCapabilityAuthority, PlanAccessGrant, PlanError, PlanFileAccess, PlanRunAccess, PlanScope, PlanSignal,
    PolicyRevision, ProviderAuthority, RunAccessGrant, RunAccessLocation, RunAccessOwner, RunAccessOwnerKind,
    ShellAuthority, WaitingAnnouncement, WorkspaceIncarnation, covered_by_bot_locations, create_bot_plan_authority,
    create_bot_plans, resolve_bot_access_target, validate_bot_plan_proposal,
};
use aiden_json::Object as AidenObject;
use serde_json::{Value, json};
use tokio::task::JoinHandle;

use crate::support::{
    FauxModels, faux_call, faux_config, faux_text, faux_tool_use, host_for, open_memory_harness, registry_with,
};

const BOT: &str = "ada";

fn input(covers: Value) -> Value {
    json!({
        "title": "Prepare a report",
        "why": "Organize the results",
        "steps": [{ "text": "Read the sources" }, { "text": "Write the report" }],
        "covers": covers
    })
}

fn default_input() -> Value {
    input(json!([{ "shell": "bot_home" }]))
}

fn text_of(result: &AgentToolResult) -> String {
    result_text(result)
}

fn plans_file(state: &FixtureState) -> PathBuf {
    aiden_bots::plans::bot_session_directory(&state.dir, BOT).join(aiden_bots::plans::BOT_PLANS_FILE)
}

async fn wait_until(mut predicate: impl FnMut() -> bool) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !predicate() {
        if tokio::time::Instant::now() > deadline {
            panic!("Timed out waiting for condition");
        }
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

#[derive(Clone)]
struct Gate {
    inner: Arc<(Mutex<bool>, Condvar)>,
}

impl Gate {
    fn new() -> Self {
        Self { inner: Arc::new((Mutex::new(false), Condvar::new())) }
    }

    fn open(&self) {
        let (lock, condvar) = &*self.inner;
        *lock.lock().unwrap_or_else(|e| e.into_inner()) = true;
        condvar.notify_all();
    }

    fn is_open(&self) -> bool {
        *self.inner.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn wait(&self) {
        let (lock, condvar) = &*self.inner;
        let mut open = lock.lock().unwrap_or_else(|e| e.into_inner());
        while !*open {
            open = condvar.wait(open).unwrap_or_else(|e| e.into_inner());
        }
    }

    async fn wait_async(&self) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !self.is_open() {
            if tokio::time::Instant::now() > deadline {
                panic!("Timed out waiting for gate");
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Checkpoint {
    AfterApproval,
    AfterFolderGrant,
}

type ValidateHandler = Arc<dyn Fn(&str, &Value, Option<&BotToolCall>) -> BotResult<BotPlanValidation> + Send + Sync>;
type BeforeGrant = Arc<dyn Fn() + Send + Sync>;
type OriginFn = Arc<dyn Fn(&[Option<String>]) -> Option<String> + Send + Sync>;
type AnnounceFn =
    Arc<dyn Fn(&str, &[Option<String>], &str, &str) -> BotResult<Option<WaitingAnnouncement>> + Send + Sync>;

struct FixtureState {
    dir: PathBuf,
    home: PathBuf,
    outside: PathBuf,
    private_root: PathBuf,
    clock: Arc<AtomicI64>,
    revision: Mutex<String>,
    live: AtomicBool,
    ids: Mutex<Vec<Option<String>>>,
    mapped: Mutex<Vec<String>>,
    controller: BotSignal,
    grants: AtomicUsize,
    validations: AtomicUsize,
    requests: AtomicUsize,
    memos: Mutex<HashMap<String, Value>>,
    plans: Mutex<Option<Arc<BotPlans>>>,
    run_access: Arc<PlanRunAccess>,
    validate_handler: Mutex<Option<ValidateHandler>>,
    bot_name: Mutex<String>,
    before_grant: Mutex<Option<BeforeGrant>>,
    origin_fn: Mutex<Option<OriginFn>>,
    announce_fn: Mutex<Option<AnnounceFn>>,
    authority: Mutex<Option<Arc<BotPlanAuthority>>>,
    production: bool,
    facts_snapshot: BotAuthoritySnapshot,
    checkpoint: Mutex<Option<Checkpoint>>,
    hold_enabled: AtomicBool,
    active_signal: Mutex<Option<PlanSignal>>,
    held_gate: Mutex<Option<Gate>>,
}

impl FixtureState {
    fn now(&self) -> i64 {
        self.clock.load(Ordering::SeqCst)
    }

    fn revision(&self) -> String {
        self.revision.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn plans_now(&self) -> Arc<BotPlans> {
        self.plans.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("fixture plans")
    }

    fn set_revision(&self, value: &str) {
        *self.revision.lock().unwrap_or_else(|e| e.into_inner()) = value.to_owned();
    }

    fn set_bot_name(&self, value: &str) {
        *self.bot_name.lock().unwrap_or_else(|e| e.into_inner()) = value.to_owned();
    }

    fn set_ids(&self, raw: Vec<Option<String>>) {
        let mapped = raw.iter().filter_map(|id| id.clone()).collect();
        self.set_ids_mapped(raw, mapped);
    }

    fn set_ids_mapped(&self, raw: Vec<Option<String>>, mapped: Vec<String>) {
        *self.ids.lock().unwrap_or_else(|e| e.into_inner()) = raw;
        *self.mapped.lock().unwrap_or_else(|e| e.into_inner()) = mapped;
    }

    fn set_ids_str(&self, ids: &[&str]) {
        self.set_ids(ids.iter().map(|id| Some((*id).to_owned())).collect());
    }

    fn mapped_snapshot(&self) -> Vec<String> {
        self.mapped.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_validate_handler(&self, handler: ValidateHandler) {
        *self.validate_handler.lock().unwrap_or_else(|e| e.into_inner()) = Some(handler);
    }

    fn validate_handler(&self) -> ValidateHandler {
        self.validate_handler.lock().unwrap_or_else(|e| e.into_inner()).clone().expect("validate handler")
    }

    fn validate(
        self: &Arc<Self>,
        bot_id: &str,
        input: &Value,
        call: Option<&BotToolCall>,
    ) -> BotResult<BotPlanValidation> {
        let handler = self
            .validate_handler
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .ok_or_else(|| BotError::new("The plan validation is unavailable."))?;
        handler(bot_id, input, call)
    }

    fn base_validate(
        self: &Arc<Self>,
        bot_id: &str,
        input: &Value,
        call: Option<&BotToolCall>,
    ) -> BotResult<BotPlanValidation> {
        self.validations.fetch_add(1, Ordering::SeqCst);
        let current = call.ok_or_else(|| BotError::new("the real candidate supplies its current call"))?;
        if self.production {
            let authority = self
                .authority
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .ok_or_else(|| BotError::new("The plan authority is unavailable."))?;
            let plan_call = plan_tool_call(current);
            return authority.validate(bot_id, input, Some(&plan_call)).map_err(BotError::from);
        }
        let current_ids = current.input_ids()?;
        let scoped =
            ScopedAccess { inner: Arc::new(FixtureAccessPort { state: Arc::clone(self) }), request_ids: current_ids };
        let facts = aiden_bots::plans::BotToolFacts::new(self.facts_snapshot.clone(), true, 1, false);
        let context = BotPlanValidationContext {
            bot_id: BOT.to_owned(),
            facts,
            policy_revision: self.revision(),
            binding_revision: "b1".to_owned(),
            rules: Vec::new(),
            access: Some(&scoped),
        };
        Ok(validate_bot_plan_proposal(input, &context))
    }

    fn should_hold(&self, checkpoint: Checkpoint) -> bool {
        self.hold_enabled.load(Ordering::SeqCst)
            && *self.checkpoint.lock().unwrap_or_else(|e| e.into_inner()) == Some(checkpoint)
    }

    fn hold_until_abort(&self) {
        if let Some(gate) = self.held_gate.lock().unwrap_or_else(|e| e.into_inner()).clone() {
            gate.open();
        }
        let signal = self.active_signal.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(signal) = signal {
            while !signal.aborted() {
                std::thread::yield_now();
            }
        }
    }

    fn call(self: &Arc<Self>) -> BotToolCall {
        let mut call = BotToolCall::new("provider-call-1", self.controller.clone());
        call.task_id = Some("host-task-1".to_owned());
        let active_state = Arc::clone(self);
        let active_controller = self.controller.clone();
        call.assert_run_active = Some(Arc::new(move || {
            let ids = active_state.ids.lock().unwrap_or_else(|e| e.into_inner());
            if !active_state.live.load(Ordering::SeqCst) || ids.is_empty() {
                return Err(BotError::new("The owning run ended"));
            }
            if active_controller.aborted() {
                return Err(BotError::Aborted(active_controller.reason_or("The operation was aborted.")));
            }
            Ok(())
        }));
        let request_state = Arc::clone(self);
        call.run_request_ids =
            Some(Arc::new(move || Ok(request_state.ids.lock().unwrap_or_else(|e| e.into_inner()).clone())));
        let input_state = Arc::clone(self);
        call.run_input_ids =
            Some(Arc::new(move || Ok(input_state.mapped.lock().unwrap_or_else(|e| e.into_inner()).clone())));
        let read_state = Arc::clone(self);
        call.read_memo = Some(Arc::new(move |name| {
            Ok(read_state.memos.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned())
        }));
        let memo_state = Arc::clone(self);
        call.memo = Some(Arc::new(move |name, candidate| {
            let mut memos = memo_state.memos.lock().unwrap_or_else(|e| e.into_inner());
            Ok(memos.entry(name.to_owned()).or_insert(candidate).clone())
        }));
        call
    }
}

struct Fixture {
    _temp: tempfile::TempDir,
    state: Arc<FixtureState>,
    deps: BotPlanToolDeps,
    candidate: BotToolCandidate,
    files: Vec<BotToolCandidate>,
}

fn resolve_target_for(dir: &Path, private_root: &Path, requested: &str) -> Result<BotAccessResolution, PlanError> {
    let home_dir = dir.to_path_buf();
    let private = private_root.to_path_buf();
    let deps = BotAccessTargetDeps::new(move || home_dir.clone(), move || vec![private.clone()], || Ok(Vec::new()));
    resolve_bot_access_target(requested, &deps)
}

fn fixture_snapshot(home: &Path) -> (BotAuthoritySnapshot, AccessIdentity) {
    use std::os::unix::fs::MetadataExt as _;
    let metadata = std::fs::metadata(home).unwrap();
    let incarnation = WorkspaceIncarnation { device: metadata.dev().to_string(), inode: metadata.ino().to_string() };
    let snapshot = BotAuthoritySnapshot {
        audience_id: "desktop:local".to_owned(),
        bot_id: BOT.to_owned(),
        chat_id: "chat-1".to_owned(),
        access_mode: AccessMode::Custom,
        bot_policy: PolicyRevision { revision: "1".to_owned(), epoch: "epoch:1".to_owned() },
        chat_policy: ChatPolicy { mode: "custom".to_owned(), revision: "1".to_owned(), epoch: "epoch:1".to_owned() },
        catalog_revision: "catalog-1".to_owned(),
        provider: ProviderAuthority {
            source_provider_id: "faux".to_owned(),
            source_model_id: "faux-model".to_owned(),
            connection_fingerprint: "p".to_owned(),
            provider_exact_fingerprint: "p".to_owned(),
            model_fingerprint: "m".to_owned(),
            model_exact_fingerprint: "m".to_owned(),
        },
        vision_provider: None,
        files: FileAuthority {
            mode: FilesMode::Scoped,
            bot_home: true,
            full_mac: None,
            approved_locations: Vec::new(),
        },
        shell: ShellAuthority {
            enabled: true,
            shell_fingerprint: Some("s".to_owned()),
            exact_fingerprint: Some("s".to_owned()),
        },
        connections: Vec::new(),
        skills: Vec::new(),
        other_capabilities: vec![OtherCapabilityAuthority {
            kind: "browser".to_owned(),
            capability_fingerprint: "browser".to_owned(),
            exact_fingerprint: "browser".to_owned(),
        }],
        managed_home: ManagedHomeAuthority {
            bot_id: BOT.to_owned(),
            workspace_id: "bot-home-1".to_owned(),
            created_at: 1,
            incarnation: WorkspaceIncarnation { device: incarnation.device.clone(), inode: incarnation.inode.clone() },
        },
        working_directory: home.to_string_lossy().into_owned(),
    };
    (snapshot, AccessIdentity { device: incarnation.device, inode: incarnation.inode })
}

fn make_plans(state: &Arc<FixtureState>) -> Arc<BotPlans> {
    let weak_revalidate = Arc::downgrade(state);
    let weak_revoke = Arc::downgrade(state);
    let clock = Arc::clone(&state.clock);
    let options = BotPlansOptions::new(
        state.dir.clone(),
        |_| -> Result<bool, PlanError> { Ok(true) },
        move |bot_id, proposal| {
            let Some(state) = weak_revalidate.upgrade() else {
                return Err(PlanError::new("The fixture is gone."));
            };
            if state.production {
                let authority = state
                    .authority
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone()
                    .ok_or_else(|| PlanError::new("The plan authority is unavailable."))?;
                authority.revalidate(bot_id, proposal)
            } else if proposal.authorization.policy_revision != state.revision() {
                Err(PlanError::new("Access changed"))
            } else {
                Ok(())
            }
        },
        move |bot_id, plan_id| {
            if let Some(state) = weak_revoke.upgrade() {
                revoke_plan_run_access(&state.run_access, bot_id, plan_id);
            }
        },
    )
    .with_now(move || clock.load(Ordering::SeqCst));
    Arc::new(create_bot_plans(options))
}

fn revoke_plan_run_access(run_access: &Arc<PlanRunAccess>, bot_id: &str, plan_id: &str) {
    BotRunAccessPort::revoke_owner(
        run_access.as_ref(),
        bot_id,
        RunAccessOwner { kind: RunAccessOwnerKind::Plan, id: plan_id.to_owned() },
    );
}

struct PlansProxy {
    state: Arc<FixtureState>,
}

impl BotPlanToolPlansPort for PlansProxy {
    fn request(&self, request: BotPlanRequest) -> BotResult<BotPlanRequestResult> {
        self.state.requests.fetch_add(1, Ordering::SeqCst);
        if let Some(signal) = &request.signal {
            *self.state.active_signal.lock().unwrap_or_else(|e| e.into_inner()) = Some(signal.clone());
        }
        let plans = self.state.plans_now();
        let answer = plans.request(request).wait().map_err(BotError::from)?;
        if self.state.should_hold(Checkpoint::AfterApproval) && matches!(answer, BotPlanRequestResult::Approved { .. })
        {
            self.state.hold_until_abort();
        }
        Ok(answer)
    }

    fn grant_fresh_access(
        &self,
        bot_id: &str,
        plan_id: &str,
        apply: Box<dyn FnOnce() -> Result<(), PlanError> + Send>,
    ) -> BotResult<bool> {
        let plans = self.state.plans_now();
        plans.grant_fresh_access(bot_id, plan_id, apply).wait().map_err(BotError::from)
    }

    fn respond(&self, bot_id: &str, plan_id: &str, decision: BotPlanDecision) -> BotResult<()> {
        let plans = self.state.plans_now();
        plans.respond(bot_id, plan_id, decision).wait().map(|_| ()).map_err(BotError::from)
    }

    fn mark_step(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        step: i64,
        status: BotPlanStepMark,
    ) -> BotResult<aiden_bots::plans::BotPlanStepOutcome> {
        let plans = self.state.plans_now();
        plans.mark_step(bot_id, request_ids, step, status).wait().map_err(BotError::from)
    }

    fn current(&self, bot_id: &str, plan_id: Option<&str>) -> BotResult<Option<BotPlanView>> {
        let plans = self.state.plans_now();
        let view = plans.current(bot_id, plan_id).wait().map_err(BotError::from)?;
        if self.state.should_hold(Checkpoint::AfterFolderGrant)
            && view.as_ref().is_some_and(|view| view.status == BotPlanStatus::Active)
        {
            self.state.hold_until_abort();
        }
        Ok(view)
    }
}

struct FixtureAccessPort {
    state: Arc<FixtureState>,
}

impl aiden_bots::plans::BotPlanAccessPort for FixtureAccessPort {
    fn scope_of(&self, _bot_id: &str, requested: &str, required: PlanFileAccess) -> PlanScope {
        let Ok(BotAccessResolution::Folder { root, device, inode, .. }) =
            resolve_target_for(&self.state.dir, &self.state.private_root, requested)
        else {
            return PlanScope::Invalid;
        };
        let fixed = vec![PlanFileToolLocation {
            id: "home".to_owned(),
            label: "Home".to_owned(),
            root: self.state.home.clone(),
            access: None,
            expected_identity: None,
        }];
        if covered_by_bot_locations(&root, &fixed, required) {
            return PlanScope::Inside;
        }
        PlanScope::Outside {
            authorization: json!({
                "policyRevision": self.state.revision(),
                "requestIds": self.state.mapped_snapshot(),
                "target": "folder",
                "root": root.to_string_lossy(),
                "identity": { "device": device, "inode": inode },
                "choices": ["not_now", "once"]
            }),
        }
    }

    fn allow_once(&self, bot_id: &str, grant: PlanAccessGrant) -> Result<(), PlanError> {
        let hook = self.state.before_grant.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let Some(hook) = hook {
            hook();
        }
        let target = resolve_target_for(&self.state.dir, &self.state.private_root, &grant.path)?;
        let BotAccessResolution::Folder { root, device, inode, .. } = target else {
            return Err(PlanError::new("The folder or task changed. Ask for access again."));
        };
        let identity = grant.authorization.identity.as_ref();
        if !self.state.live.load(Ordering::SeqCst)
            || self.state.revision() != grant.authorization.policy_revision
            || identity.is_none_or(|identity| identity.device != device || identity.inode != inode)
            || root != Path::new(&grant.path)
        {
            return Err(PlanError::new("The folder or task changed. Ask for access again."));
        }
        self.state.grants.fetch_add(1, Ordering::SeqCst);
        BotRunAccessPort::grant(
            self.state.run_access.as_ref(),
            bot_id,
            RunAccessGrant {
                request_ids: grant.request_ids,
                target: BotAccessTarget::Folder,
                key: grant.path.clone(),
                root: grant.path,
                label: "Outside".to_owned(),
                identity: identity.cloned(),
                policy_revision: self.state.revision(),
                access: grant.access,
                owner: RunAccessOwner { kind: RunAccessOwnerKind::Plan, id: grant.plan_id },
                granted_at: self.state.now(),
                expires_at: grant.expires_at,
            },
        )
    }

    fn revoke_plan(&self, bot_id: &str, plan_id: &str) {
        revoke_plan_run_access(&self.state.run_access, bot_id, plan_id);
    }
}

struct ScopedAccess {
    inner: Arc<FixtureAccessPort>,
    request_ids: Vec<String>,
}

impl aiden_bots::plans::BotPlanAccessPort for ScopedAccess {
    fn scope_of(&self, bot_id: &str, requested: &str, required: PlanFileAccess) -> PlanScope {
        match self.inner.scope_of(bot_id, requested, required) {
            PlanScope::Outside { authorization } => {
                let mut value = authorization;
                if let Some(object) = value.as_object_mut() {
                    object.insert("requestIds".to_owned(), json!(self.request_ids));
                }
                PlanScope::Outside { authorization: value }
            }
            other => other,
        }
    }

    fn allow_once(&self, bot_id: &str, grant: PlanAccessGrant) -> Result<(), PlanError> {
        self.inner.allow_once(bot_id, grant)
    }

    fn revoke_plan(&self, bot_id: &str, plan_id: &str) {
        self.inner.revoke_plan(bot_id, plan_id);
    }
}

struct CountingAccess {
    inner: Arc<dyn aiden_bots::plans::BotPlanAccessPort>,
    state: Arc<FixtureState>,
}

impl aiden_bots::plans::BotPlanAccessPort for CountingAccess {
    fn scope_of(&self, bot_id: &str, requested: &str, required: PlanFileAccess) -> PlanScope {
        self.inner.scope_of(bot_id, requested, required)
    }

    fn allow_once(&self, bot_id: &str, grant: PlanAccessGrant) -> Result<(), PlanError> {
        self.inner.allow_once(bot_id, grant)?;
        self.state.grants.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    fn revoke_plan(&self, bot_id: &str, plan_id: &str) {
        self.inner.revoke_plan(bot_id, plan_id);
    }
}

struct BotTurnsAdapter {
    state: Arc<FixtureState>,
}

impl BotPlanToolBotTurns for BotTurnsAdapter {
    fn origin_of(&self, request_ids: &[Option<String>]) -> Option<String> {
        let origin = self.state.origin_fn.lock().unwrap_or_else(|e| e.into_inner()).clone();
        origin.and_then(|origin| origin(request_ids))
    }

    fn announce_waiting(
        &self,
        bot_id: &str,
        request_ids: &[Option<String>],
        what: &str,
        wait_id: &str,
    ) -> BotResult<Option<WaitingAnnouncement>> {
        let announce = self.state.announce_fn.lock().unwrap_or_else(|e| e.into_inner()).clone();
        match announce {
            Some(announce) => announce(bot_id, request_ids, what, wait_id),
            None => Ok(None),
        }
    }
}

fn convert_run_location(location: RunAccessLocation) -> BotFileToolLocation {
    BotFileToolLocation {
        id: location.id,
        label: location.label,
        root: PathBuf::from(location.root),
        expected_identity: location
            .expected_identity
            .map(|identity| PinnedWorkspaceRootIdentity { device: identity.device, inode: identity.inode }),
        access: Some(match location.access {
            PlanFileAccess::Read => BotFileToolAccess::Read,
            PlanFileAccess::Write => BotFileToolAccess::Write,
        }),
    }
}

impl Fixture {
    fn new(use_production_authority: bool) -> Self {
        let temp = tempfile::tempdir().unwrap();
        let dir = std::fs::canonicalize(temp.path()).unwrap();
        let home = dir.join("Home");
        let outside = dir.join("Outside");
        let private_root = dir.join("Private");
        for folder in [&home, &outside, &private_root] {
            std::fs::create_dir_all(folder).unwrap();
        }
        std::fs::write(outside.join("report.txt"), "source").unwrap();
        let (facts_snapshot, home_identity) = fixture_snapshot(&home);
        let clock = Arc::new(AtomicI64::new(now_ms()));
        let run_access = Arc::new(PlanRunAccess::new({
            let clock = Arc::clone(&clock);
            move || clock.load(Ordering::SeqCst)
        }));
        let state = Arc::new(FixtureState {
            dir: dir.clone(),
            home: home.clone(),
            outside: outside.clone(),
            private_root: private_root.clone(),
            clock: Arc::clone(&clock),
            revision: Mutex::new("p1".to_owned()),
            live: AtomicBool::new(true),
            ids: Mutex::new(vec![Some("req-1".to_owned())]),
            mapped: Mutex::new(vec!["req-1".to_owned()]),
            controller: BotSignal::new(),
            grants: AtomicUsize::new(0),
            validations: AtomicUsize::new(0),
            requests: AtomicUsize::new(0),
            memos: Mutex::new(HashMap::new()),
            plans: Mutex::new(None),
            run_access,
            validate_handler: Mutex::new(None),
            bot_name: Mutex::new("Jester".to_owned()),
            before_grant: Mutex::new(None),
            origin_fn: Mutex::new(None),
            announce_fn: Mutex::new(None),
            authority: Mutex::new(None),
            production: use_production_authority,
            facts_snapshot: facts_snapshot.clone(),
            checkpoint: Mutex::new(None),
            hold_enabled: AtomicBool::new(false),
            active_signal: Mutex::new(None),
            held_gate: Mutex::new(None),
        });

        let weak_handler = Arc::downgrade(&state);
        state.set_validate_handler(Arc::new(move |bot_id, input, call| {
            let Some(state) = weak_handler.upgrade() else {
                return Err(BotError::new("The fixture is gone."));
            };
            state.base_validate(bot_id, input, call)
        }));

        if use_production_authority {
            let weak_admit = Arc::downgrade(&state);
            let weak_now = Arc::downgrade(&state);
            let home_for_locations = home.clone();
            let identity_for_locations = home_identity.clone();
            let dir_for_target = dir.clone();
            let private_for_target = private_root.clone();
            let dir_for_home = dir.clone();
            let run_access_port: Arc<dyn BotRunAccessPort> = state.run_access.clone();
            let authority = Arc::new(create_bot_plan_authority(BotPlanAuthorityDeps {
                admit: Arc::new(move |bot_id| {
                    assert_eq!(bot_id, BOT);
                    let state = weak_admit.upgrade().ok_or_else(|| PlanError::new("The fixture is gone."))?;
                    let mut snapshot = state.facts_snapshot.clone();
                    snapshot.bot_policy.revision = state.revision();
                    let admitted_revision = snapshot.bot_policy.revision.clone();
                    let signal = PlanSignal::new();
                    let release_signal = signal.clone();
                    let weak_recheck = Arc::downgrade(&state);
                    let revalidate = move || {
                        let Some(state) = weak_recheck.upgrade() else {
                            return Err(PlanError::new("Access changed"));
                        };
                        if state.revision() != admitted_revision {
                            Err(PlanError::new("Access changed"))
                        } else {
                            Ok(())
                        }
                    };
                    Ok(BotAdmission::new(snapshot, signal, move || release_signal.abort(), revalidate))
                }),
                facts: Arc::new(|_bot_id, admission| {
                    Ok(aiden_bots::plans::BotToolFacts::new(admission.authority.clone(), true, 1, false))
                }),
                rules: Arc::new(|_| Ok(Vec::new())),
                locations: Arc::new(move |_admission| {
                    Ok(vec![PlanFileToolLocation {
                        id: "home".to_owned(),
                        label: "Home".to_owned(),
                        root: home_for_locations.clone(),
                        access: None,
                        expected_identity: Some(identity_for_locations.clone()),
                    }])
                }),
                resolve_target: Arc::new(move |requested| {
                    resolve_target_for(&dir_for_target, &private_for_target, requested)
                }),
                run_access: run_access_port,
                now: Some(Arc::new(move || weak_now.upgrade().map(|state| state.now()).unwrap_or(0))),
                home_directory: Some(Arc::new(move || dir_for_home.clone())),
            }));
            *state.authority.lock().unwrap_or_else(|e| e.into_inner()) = Some(authority);
        }

        let plans = make_plans(&state);
        *state.plans.lock().unwrap_or_else(|e| e.into_inner()) = Some(plans);

        let access: Arc<dyn aiden_bots::plans::BotPlanAccessPort> = if use_production_authority {
            let inner =
                state.authority.lock().unwrap_or_else(|e| e.into_inner()).as_ref().expect("authority").access_port();
            Arc::new(CountingAccess { inner, state: Arc::clone(&state) })
        } else {
            Arc::new(FixtureAccessPort { state: Arc::clone(&state) })
        };

        let validate_state = Arc::clone(&state);
        let validate: Arc<dyn Fn(&str, &Value, Option<&BotToolCall>) -> BotResult<BotPlanValidation> + Send + Sync> =
            Arc::new(move |bot_id, input, call| validate_state.validate(bot_id, input, call));
        let bot_name_state = Arc::downgrade(&state);
        let bot_name: Arc<dyn Fn(&str) -> BotResult<Option<String>> + Send + Sync> = Arc::new(move |_| {
            Ok(Some(
                bot_name_state
                    .upgrade()
                    .map(|state| state.bot_name.lock().unwrap_or_else(|e| e.into_inner()).clone())
                    .unwrap_or_default(),
            ))
        });
        let now_state = Arc::downgrade(&state);
        let deps = BotPlanToolDeps {
            plans: Arc::new(PlansProxy { state: Arc::clone(&state) }),
            validate,
            access: Some(access),
            bot_turns: Some(Arc::new(BotTurnsAdapter { state: Arc::clone(&state) })),
            bot_name,
            now: Some(Arc::new(move || now_state.upgrade().map(|state| state.now()).unwrap_or(0))),
        };
        let candidate = propose_plan_candidate(BOT, deps.clone());

        let resolver_state = Arc::clone(&state);
        let resolver: BotFileLocationResolver = Arc::new(move |call: &BotToolCall| {
            let state = Arc::clone(&resolver_state);
            let ids = call.input_ids();
            Box::pin(async move {
                let ids = ids?;
                let revision = state.revision();
                let options: Vec<Option<String>> = ids.into_iter().map(Some).collect();
                Ok(state.run_access.location(BOT, &options, &revision).map(convert_run_location))
            })
        });
        let file_input = BotFileCandidateInput::new(false, Arc::new(|_| {})).with_run_access(resolver);
        let locations = vec![BotFileToolLocation {
            id: "home".to_owned(),
            label: "Home".to_owned(),
            root: home.clone(),
            expected_identity: None,
            access: None,
        }];
        let files = bot_file_candidates(&locations, file_input).unwrap();

        Self { _temp: temp, state, deps, candidate, files }
    }

    fn now(&self) -> i64 {
        self.state.now()
    }

    fn deps(&self) -> BotPlanToolDeps {
        self.deps.clone()
    }

    fn candidate(&self) -> BotToolCandidate {
        self.candidate.clone()
    }

    fn plans(&self) -> Arc<BotPlans> {
        self.state.plans_now()
    }

    fn call(&self) -> BotToolCall {
        self.state.call()
    }

    fn execute(&self, value: Value) -> JoinHandle<Result<AgentToolResult, ToolFailure>> {
        let candidate = self.candidate();
        let call = self.call();
        tokio::spawn(async move {
            let tool = candidate.bind_call(call);
            tool.execute("provider-call-1", to_aiden_object(value), CancelSignal::new(), ToolUpdates::new()).await
        })
    }

    fn pending_now(&self) -> Option<BotPlanView> {
        self.plans().current(BOT, None).wait().unwrap().filter(|view| view.status == BotPlanStatus::Pending)
    }

    async fn wait_pending(&self) -> BotPlanView {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            if let Some(view) = self.pending_now() {
                return view;
            }
            if tokio::time::Instant::now() > deadline {
                panic!("Timed out waiting for the plan card");
            }
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    async fn approve(&self) -> String {
        let plan = self.wait_pending().await;
        let outcome = self.plans().respond(BOT, &plan.plan_id, BotPlanDecision::Approve).wait().unwrap();
        assert_eq!(outcome, BotPlanRespondOutcome::Done);
        plan.plan_id
    }

    fn file_tool(&self, name: &str) -> Arc<dyn AgentTool> {
        let candidate = self
            .files
            .iter()
            .find(|candidate| candidate.tool.name() == name)
            .unwrap_or_else(|| panic!("missing file tool {name}"));
        candidate.bind_call(self.call())
    }

    fn outside_string(&self) -> String {
        self.state.outside.to_string_lossy().into_owned()
    }

    fn set_ids_str(&self, ids: &[&str]) {
        self.state.set_ids_str(ids);
    }

    fn set_ids_raw(&self, raw: Vec<Option<String>>) {
        self.state.set_ids(raw);
    }

    fn set_ids_mapped(&self, raw: Vec<Option<String>>, mapped: Vec<String>) {
        self.state.set_ids_mapped(raw, mapped);
    }

    fn mapped_snapshot(&self) -> Vec<String> {
        self.state.mapped_snapshot()
    }

    fn set_revision(&self, value: &str) {
        self.state.set_revision(value);
    }

    fn set_bot_name(&self, value: &str) {
        self.state.set_bot_name(value);
    }

    fn counts(&self) -> (usize, usize, usize) {
        (
            self.state.grants.load(Ordering::SeqCst),
            self.state.validations.load(Ordering::SeqCst),
            self.state.requests.load(Ordering::SeqCst),
        )
    }

    fn end(&self) {
        self.state.live.store(false, Ordering::SeqCst);
    }

    fn abort(&self, reason: &str) {
        self.state.controller.abort(reason);
    }

    fn set_before_grant(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.state.before_grant.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(hook));
    }

    fn set_announce(&self, announce: AnnounceFn) {
        *self.state.announce_fn.lock().unwrap_or_else(|e| e.into_inner()) = Some(announce);
    }

    fn set_validate_override(&self, handler: ValidateHandler) {
        self.state.set_validate_handler(handler);
    }

    fn validate_handler(&self) -> ValidateHandler {
        self.state.validate_handler()
    }

    fn memos_contains(&self, key: &str) -> bool {
        self.state.memos.lock().unwrap_or_else(|e| e.into_inner()).contains_key(key)
    }

    fn restart(&self) {
        let plans = make_plans(&self.state);
        *self.state.plans.lock().unwrap_or_else(|e| e.into_inner()) = Some(plans);
        BotRunAccessPort::clear_all(self.state.run_access.as_ref());
        *self.state.active_signal.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }

    fn run_access_location(&self, request_ids: &[String], revision: &str) -> Option<RunAccessLocation> {
        let options: Vec<Option<String>> = request_ids.iter().cloned().map(Some).collect();
        BotRunAccessPort::location(self.state.run_access.as_ref(), BOT, &options, revision)
    }

    fn grant_independent_owner(&self) {
        use std::os::unix::fs::MetadataExt as _;
        let stat = std::fs::metadata(&self.state.outside).unwrap();
        let root = self.outside_string();
        BotRunAccessPort::grant(
            self.state.run_access.as_ref(),
            BOT,
            RunAccessGrant {
                request_ids: vec!["other-run".to_owned()],
                target: BotAccessTarget::Folder,
                key: root.clone(),
                root,
                label: "Other owner".to_owned(),
                identity: Some(AccessIdentity { device: stat.dev().to_string(), inode: stat.ino().to_string() }),
                policy_revision: "p1".to_owned(),
                access: PlanFileAccess::Write,
                owner: RunAccessOwner { kind: RunAccessOwnerKind::Access, id: "independent".to_owned() },
                granted_at: self.state.now(),
                expires_at: self.state.now() + 60_000,
            },
        )
        .unwrap();
    }

    fn set_hold(&self, checkpoint: Option<Checkpoint>) {
        *self.state.checkpoint.lock().unwrap_or_else(|e| e.into_inner()) = checkpoint;
        self.state.hold_enabled.store(checkpoint.is_some(), Ordering::SeqCst);
    }

    fn set_held_gate(&self, gate: Gate) {
        *self.state.held_gate.lock().unwrap_or_else(|e| e.into_inner()) = Some(gate);
    }
}

fn fixture(use_production_authority: bool) -> Fixture {
    Fixture::new(use_production_authority)
}

fn browser_check(request_ids: &[String]) -> BotPlanCoverCheck {
    let execution_id = random_uuid();
    BotPlanCoverCheck {
        execution_id: json!(execution_id),
        operation_fingerprint: json!(execution_id),
        tool_name: "browser_click".to_owned(),
        request_ids: request_ids.iter().cloned().map(Some).collect(),
        action: Some(BotClassifiableAction::browser("browser_click", "https://example.com/report")),
        baseline: true,
        rules: Vec::new(),
    }
}

struct PendingOtherPlan {
    waiting: aiden_bots::plans::Task<BotPlanRequestResult>,
    plan_id: String,
}

fn pending_other_plan(f: &Fixture, plan_id: &str) -> PendingOtherPlan {
    let memo = f.state.memos.lock().unwrap_or_else(|e| e.into_inner()).get(BOT_PLAN_MEMO).cloned().expect("plan memo");
    let proposal: aiden_bots::plans::BotPlanProposal =
        serde_json::from_value(memo.get("proposal").cloned().expect("proposal")).unwrap();
    let request_ids: Vec<String> = memo
        .get("requestIds")
        .and_then(Value::as_array)
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let mut request = BotPlanRequest::new(BOT, plan_id, "other-call", proposal, request_ids);
    request.signal = None;
    let waiting = f.plans().request(request);
    let current = f.plans().current(BOT, None).wait().unwrap().expect("current plan");
    assert_eq!(current.plan_id, plan_id);
    PendingOtherPlan { waiting, plan_id: plan_id.to_owned() }
}

fn step_tool(plans: Arc<dyn BotPlanToolPlansPort>, call: BotToolCall) -> Arc<dyn AgentTool> {
    let deps = BotPlanToolDeps {
        plans,
        validate: Arc::new(|_, _, _| Ok(BotPlanValidation::Err(vec!["unused".to_owned()]))),
        access: None,
        bot_turns: None,
        bot_name: Arc::new(|_| Ok(Some("Jester".to_owned()))),
        now: None,
    };
    plan_step_candidate(BOT, deps).bind_call(call)
}

/// ts: invalid proposals report all problems without a plan card
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn invalid_proposals_report_all_problems_without_a_plan_card() {
    let f = fixture(false);
    let value = input(json!([
        { "rule": "locked.money" },
        { "connector": "Absent", "action": "send", "tools": ["missing"] }
    ]));
    let error = f.execute(value).await.unwrap().unwrap_err();
    let message = error.0.to_lowercase();
    assert!(message.contains("money") && message.contains("isn't a granted"), "{}", error.0);
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    assert_eq!(f.counts().2, 0);
}

/// ts: approval replay preserves original immutable proposal, IDs and attribution after steers and restart
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approval_replay_preserves_original_immutable_proposal_ids_and_attribution_after_steers_and_restart() {
    let f = fixture(false);
    let execution = f.execute(default_input());
    let plan_id = f.approve().await;
    let approved = text_of(&execution.await.unwrap().unwrap());
    assert!(approved.contains("The person approved “Prepare a report”"), "{approved}");
    f.set_ids_str(&["req-1", "steer-2"]);
    f.set_bot_name("Renamed Bot");
    f.set_revision("p2");
    let replay = text_of(&f.execute(default_input()).await.unwrap().unwrap());
    assert!(replay.contains("The person approved"), "{replay}");
    assert_eq!(f.counts().1, 1, "replay uses the captured snapshot rather than validating a replacement");
    let stored: Value = serde_json::from_str(&std::fs::read_to_string(plans_file(&f.state)).unwrap()).unwrap();
    assert_eq!(stored["plans"][0]["requestIds"], json!(["req-1"]));
    assert_eq!(stored["plans"][0]["proposal"]["authorization"]["policyRevision"], json!("p1"));
    let mut changed = default_input();
    changed["title"] = json!("Changed task");
    let error = f.execute(changed).await.unwrap().unwrap_err();
    let lower = error.0.to_lowercase();
    assert!(lower.contains("replay") || lower.contains("changed"), "{}", error.0);
    f.restart();
    let after_restart = text_of(&f.execute(default_input()).await.unwrap().unwrap());
    assert!(after_restart.contains("The person approved"), "{after_restart}");
    let _ = f.plans().respond(BOT, &plan_id, BotPlanDecision::Stop).wait().unwrap();
    let ended = text_of(&f.execute(default_input()).await.unwrap().unwrap());
    assert_eq!(ended, "This plan has ended. Ask again for a new task.");
    assert_eq!(f.plans().current(BOT, None).wait().unwrap().map(|view| view.status), Some(BotPlanStatus::Stopped));
    assert!(f.memos_contains(BOT_PLAN_MEMO));
}

/// ts: concurrent executions of one durable identity cannot attach changed arguments to the winning proposal
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_executions_of_one_durable_identity_cannot_attach_changed_arguments_to_the_winning_proposal() {
    let f = fixture(false);
    let arrived = Gate::new();
    let release = Gate::new();
    let barrier = Arc::new(Barrier::new(2));
    let arrivals = Arc::new(AtomicUsize::new(0));
    let original = f.validate_handler();
    let wrapper = {
        let arrived = arrived.clone();
        let release = release.clone();
        let arrivals = Arc::clone(&arrivals);
        Arc::new(move |bot: &str, input: &Value, call: Option<&BotToolCall>| {
            let proposal = original(bot, input, call)?;
            if arrivals.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
                arrived.open();
            }
            barrier.wait();
            release.wait();
            Ok(proposal)
        })
    };
    f.set_validate_override(wrapper);
    let first = f.execute(default_input());
    let mut changed_input = default_input();
    changed_input["title"] = json!("A different task");
    let changed = f.execute(changed_input);
    arrived.wait_async().await;
    release.open();
    let _plan_id = f.approve().await;
    let results = [first.await.unwrap(), changed.await.unwrap()];
    assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
    let refused = results.iter().find_map(|result| result.as_ref().err()).expect("one refusal");
    let lower = refused.0.to_lowercase();
    assert!(
        (lower.contains("replay") && lower.contains("changed")) || lower.contains("identity changed"),
        "{}",
        refused.0
    );
    assert_eq!(f.counts().2, 1, "changed arguments are rejected before a second waiter attaches");
}

/// ts: fresh ${mode} folder grant uses the real B router and cannot be recreated by replay
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn fresh_mode_folder_grant_uses_the_real_b_router_and_cannot_be_recreated_by_replay() {
    for mode in ["read", "write"] {
        let f = fixture(false);
        let value = input(json!([{ "files": f.outside_string(), "action": mode }]));
        let execution = f.execute(value.clone());
        let plan_id = f.approve().await;
        let approved = text_of(&execution.await.unwrap().unwrap());
        assert!(approved.contains("approved"), "{approved}");
        let read_tool = f.file_tool("read_file");
        let read = read_tool
            .execute(
                "read",
                to_aiden_object(json!({ "location": "run.access", "path": "report.txt" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            )
            .await
            .unwrap();
        assert!(text_of(&read).contains("source"), "{}", text_of(&read));
        if mode == "read" {
            for (name, arguments) in [
                ("write_file", json!({ "location": "run.access", "path": "report.txt", "content": "changed" })),
                (
                    "edit_file",
                    json!({ "location": "run.access", "path": "report.txt", "old_text": "source", "new_text": "changed" }),
                ),
            ] {
                let tool = f.file_tool(name);
                let error = tool
                    .execute("write", to_aiden_object(arguments), CancelSignal::new(), ToolUpdates::new())
                    .await
                    .unwrap_err();
                assert!(error.0.contains("allows reading this folder only"), "{name}: {}", error.0);
            }
            assert_eq!(std::fs::read_to_string(f.state.outside.join("report.txt")).unwrap(), "source");
        } else {
            let tool = f.file_tool("write_file");
            tool.execute(
                "write",
                to_aiden_object(json!({ "location": "run.access", "path": "report.txt", "content": "changed" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            )
            .await
            .unwrap();
            assert_eq!(std::fs::read_to_string(f.state.outside.join("report.txt")).unwrap(), "changed");
        }
        let _ = f.execute(value.clone()).await.unwrap().unwrap();
        assert_eq!(f.counts().0, 1);
        f.restart();
        let recovered = text_of(&f.execute(value.clone()).await.unwrap().unwrap());
        assert!(recovered.contains("request_access"), "{recovered}");
        let read_tool = f.file_tool("read_file");
        let error = read_tool
            .execute(
                "read-again",
                to_aiden_object(json!({ "location": "run.access", "path": "report.txt" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            )
            .await
            .unwrap_err();
        let lower = error.0.to_lowercase();
        assert!(
            lower.contains("not available")
                || lower.contains("not allowed")
                || (lower.contains("not") && lower.contains("allowed"))
                || lower.contains("unknown")
                || lower.contains("unavailable"),
            "{}",
            error.0
        );
        assert_eq!(f.counts().0, 1);
        let _ = f.plans().respond(BOT, &plan_id, BotPlanDecision::Stop).wait().unwrap();
    }
}

/// ts: Not now returns the planned text and creates no active authority
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn not_now_returns_the_planned_text_and_creates_no_active_authority() {
    let f = fixture(false);
    let execution = f.execute(default_input());
    let pending = f.wait_pending().await;
    let outcome = f.plans().respond(BOT, &pending.plan_id, BotPlanDecision::NotNow).wait().unwrap();
    assert_eq!(outcome, BotPlanRespondOutcome::Done);
    let text = text_of(&execution.await.unwrap().unwrap());
    assert_eq!(text, "The person said Not now to “Prepare a report”. Don't start it. Ask what they'd like instead.");
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
}

/// ts: aborting a pending plan withdraws its waiter and refuses a late approval
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn aborting_a_pending_plan_withdraws_its_waiter_and_refuses_a_late_approval() {
    let f = fixture(false);
    let execution = f.execute(default_input());
    let pending = f.wait_pending().await;
    f.abort("The person stopped this run");
    let error = execution.await.unwrap().unwrap_err();
    assert!(error.0.contains("person stopped this run"), "{}", error.0);
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    assert_eq!(
        f.plans().respond(BOT, &pending.plan_id, BotPlanDecision::Approve).wait().unwrap(),
        BotPlanRespondOutcome::NotWaiting
    );
    assert_eq!(f.counts().0, 0);
}

/// ts: plan_step is idempotent, binds current mapped inputs and maps every outcome
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn plan_step_is_idempotent_binds_current_mapped_inputs_and_maps_every_outcome() {
    let f = fixture(false);
    let execution = f.execute(default_input());
    let _ = f.approve().await;
    let _ = execution.await.unwrap().unwrap();
    let tool = step_tool(Arc::new(PlansProxy { state: Arc::clone(&f.state) }), f.call());
    let run_step = |arguments: Value| {
        let tool = Arc::clone(&tool);
        async move { tool.execute("step", to_aiden_object(arguments), CancelSignal::new(), ToolUpdates::new()).await }
    };
    assert_eq!(text_of(&run_step(json!({ "step": 3, "status": "done" })).await.unwrap()), "This plan has no step 3.");
    assert_eq!(text_of(&run_step(json!({ "step": 1, "status": "done" })).await.unwrap()), "Step 1 marked done.");
    assert_eq!(text_of(&run_step(json!({ "step": 1, "status": "done" })).await.unwrap()), "Step 1 marked done.");
    assert_eq!(
        text_of(&run_step(json!({ "step": 1, "status": "skipped" })).await.unwrap()),
        "Step 1 was already marked done."
    );
    f.set_ids_str(&["req-1", "joined"]);
    assert_eq!(
        text_of(&run_step(json!({ "step": 2, "status": "skipped" })).await.unwrap()),
        "All steps are marked; the plan has ended."
    );
    assert_eq!(
        text_of(&run_step(json!({ "step": 2, "status": "skipped" })).await.unwrap()),
        "All steps are marked; the plan has ended."
    );
    assert_eq!(
        text_of(&run_step(json!({ "step": 1, "status": "skipped" })).await.unwrap()),
        "No approved plan is running in this turn."
    );
    let error = run_step(json!({ "step": 0, "status": "done" })).await.unwrap_err();
    let lower = error.0.to_lowercase();
    assert!(lower.contains("step") || lower.contains('1') || lower.contains("10"), "{}", error.0);
}

/// ts: empty, reply, unattended, malformed Bot and missing delivery-port ingress creates no waiter
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn empty_reply_unattended_malformed_bot_and_missing_delivery_port_ingress_creates_no_waiter() {
    let f = fixture(false);
    let cases: Vec<Vec<Option<String>>> = vec![
        vec![],
        vec![Some("routine:r".to_owned())],
        vec![Some("tg:1".to_owned())],
        vec![Some("intro:ada".to_owned())],
        vec![Some(format!("botreply:{}", random_uuid()))],
        vec![Some("bot:j:1:bad".to_owned())],
        vec![Some(bot_message_request_id("j", 1, &random_uuid()))],
        vec![Some("person".to_owned()), Some("routine:r".to_owned())],
    ];
    for ids in cases {
        f.set_ids_raw(ids);
        let result = f.execute(default_input()).await.unwrap();
        let error = result.unwrap_err();
        let lower = error.0.to_lowercase();
        assert!(
            lower.contains("turn")
                || lower.contains("delivery")
                || lower.contains("available")
                || lower.contains("owning")
                || lower.contains("input"),
            "{}",
            error.0
        );
        assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    }
    f.set_ids_mapped(vec![None], vec![format!("input:{}", random_uuid())]);
    let execution = f.execute(default_input());
    let _ = f.approve().await;
    let text = text_of(&execution.await.unwrap().unwrap());
    assert!(text.contains("approved"), "{text}");
}

/// ts: abort or lost current run after approval prevents success and fresh folder access
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn abort_or_lost_current_run_after_approval_prevents_success_and_fresh_folder_access() {
    let f = fixture(false);
    let value = input(json!([{ "files": f.outside_string(), "action": "write" }]));
    let entered = Gate::new();
    let release = Gate::new();
    {
        let entered = entered.clone();
        let release = release.clone();
        f.set_before_grant(move || {
            entered.open();
            release.wait();
        });
    }
    let execution = f.execute(value);
    let id = f.approve().await;
    entered.wait_async().await;
    f.end();
    f.abort("Stopped");
    release.open();
    let error = execution.await.unwrap().unwrap_err();
    let lower = error.0.to_lowercase();
    assert!(lower.contains("stopped") || lower.contains("changed") || lower.contains("ended"), "{}", error.0);
    assert!(f.run_access_location(&["req-1".to_owned()], "p1").is_none());
    assert_ne!(f.plans().current(BOT, None).wait().unwrap().map(|view| view.status), Some(BotPlanStatus::Active));
    assert_eq!(
        f.plans().respond(BOT, &id, BotPlanDecision::Approve).wait().unwrap(),
        BotPlanRespondOutcome::NotWaiting
    );
}

/// ts: Stop queued during a fresh grant wins the final result and revokes only that owner
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn stop_queued_during_a_fresh_grant_wins_the_final_result_and_revokes_only_that_owner() {
    let f = fixture(false);
    let entered = Gate::new();
    let release = Gate::new();
    {
        let entered = entered.clone();
        let release = release.clone();
        f.set_before_grant(move || {
            entered.open();
            release.wait();
        });
    }
    let execution = f.execute(input(json!([{ "files": f.outside_string(), "action": "read" }])));
    let id = f.approve().await;
    entered.wait_async().await;
    let stopped = f.plans().respond(BOT, &id, BotPlanDecision::Stop);
    release.open();
    assert_eq!(stopped.wait().unwrap(), BotPlanRespondOutcome::Done);
    let text = text_of(&execution.await.unwrap().unwrap());
    assert_eq!(text, "This plan has ended. Ask again for a new task.");
    assert!(f.run_access_location(&["req-1".to_owned()], "p1").is_none());
}

struct TimerEntry {
    at: i64,
    callback: Option<Box<dyn FnOnce() + Send>>,
    cancelled: Arc<AtomicBool>,
}

struct TestTimers {
    entries: Mutex<Vec<TimerEntry>>,
}

impl TestTimers {
    fn new() -> Arc<Self> {
        Arc::new(Self { entries: Mutex::new(Vec::new()) })
    }

    fn set(&self, now: i64, callback: Box<dyn FnOnce() + Send>, delay: i64) -> BotMessageTimer {
        let cancelled = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&cancelled);
        self.entries.lock().unwrap_or_else(|e| e.into_inner()).push(TimerEntry {
            at: now + delay.max(0),
            callback: Some(callback),
            cancelled,
        });
        Box::new(move || flag.store(true, Ordering::SeqCst))
    }

    fn tick(&self, now: i64) {
        loop {
            let due: Vec<Box<dyn FnOnce() + Send>> = {
                let mut entries = self.entries.lock().unwrap_or_else(|e| e.into_inner());
                let mut due = Vec::new();
                for entry in entries.iter_mut() {
                    if !entry.cancelled.load(Ordering::SeqCst)
                        && entry.at <= now
                        && let Some(callback) = entry.callback.take()
                    {
                        due.push(callback);
                    }
                }
                entries.retain(|entry| entry.callback.is_some() && !entry.cancelled.load(Ordering::SeqCst));
                due
            };
            if due.is_empty() {
                break;
            }
            for callback in due {
                callback();
            }
        }
    }
}

struct CourierSessions {
    notices: Arc<Mutex<Vec<Value>>>,
}

impl BotMessageSessions for CourierSessions {
    fn ready(&self) -> bool {
        true
    }

    fn send(&self, _bot_id: &str, _input: &BotSendInput) -> Result<BotSendResult, BotSessionError> {
        Err(BotSessionError { message: "No model or session starts in this test".to_owned(), reason: None, name: None })
    }

    fn state(&self, _bot_id: &str) -> BotSessionState {
        BotSessionState::Idle
    }

    fn submission_for_request(&self, _bot_id: &str, _request_id: &str) -> Option<String> {
        Some("existing-submission".to_owned())
    }

    fn await_reply(&self, _bot_id: &str, _submission_id: &str, _done: BotReplyWait) -> Box<dyn FnOnce() + Send> {
        Box::new(|| {})
    }

    fn mark_silent(&self, _bot_id: &str, _submission_id: &str) {}

    fn append_entry(&self, _bot_id: &str, _kind: &str, data: aiden_json::Value) -> Result<(), String> {
        self.notices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(aiden_json::from_value_ref(&data).unwrap_or(Value::Null));
        Ok(())
    }

    fn await_message_task_settlement(
        &self,
        _bot_id: &str,
        _task_id: &str,
        _done: BotTaskWait,
    ) -> Option<Box<dyn FnOnce() + Send>> {
        None
    }
}

struct CourierPort {
    ledger: Arc<dyn BotMessageLedger>,
    delivery_id: String,
    notices: Arc<Mutex<Vec<Value>>>,
    #[allow(dead_code)]
    notifications: Arc<Mutex<Vec<BotMessageDeliveryInput>>>,
    reads: Arc<AtomicUsize>,
    courier: Arc<BotMessageCourier>,
    timers: Arc<TestTimers>,
}

impl CourierPort {
    fn dispose(&self) {
        self.courier.dispose();
    }

    fn reads(&self) -> usize {
        self.reads.load(Ordering::SeqCst)
    }

    fn waiting_notices(&self) -> usize {
        self.notices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .filter(|notice| notice.get("outcome").and_then(Value::as_str) == Some("waiting_approval"))
            .count()
    }

    fn waiting_len(&self) -> usize {
        self.ledger.get(&self.delivery_id).unwrap().map(|row| row.waiting.len()).unwrap_or(0)
    }
}

fn courier_port(f: &Fixture, deadline: i64) -> CourierPort {
    let delivery_id = random_uuid();
    let request_id = bot_message_request_id("jester", 1, &delivery_id);
    let ledger_file = f.state.dir.join("messages.json");
    let state_for_ledger = Arc::clone(&f.state);
    let ledger = create_bot_message_ledger(BotMessageLedgerOptions::new(
        move || ledger_file.clone(),
        move || state_for_ledger.now(),
    ));
    let now = f.now();
    let _ = ledger
        .reserve(BotMessageDelivery {
            id: delivery_id.clone(),
            from_bot_id: "jester".to_owned(),
            to_bot_id: BOT.to_owned(),
            hop: 1,
            parent_delivery_id: None,
            child_delivery_id: None,
            target_request_id: request_id.clone(),
            submission_id: None,
            created_at: now,
            deadline,
            settled_at: None,
            status: BotMessageDeliveryStatus::Delivered,
            outcome: None,
            message: "Help".to_owned(),
            from_name: "Jester".to_owned(),
            to_name: "Ada".to_owned(),
            initial_answer: None,
            child_outcome: None,
            parent_fallback_outcome: None,
            child_reserved: None,
            replay_target: None,
            task_id: None,
            waiting: Vec::new(),
            effects: vec![BotMessageEffect {
                id: format!("{delivery_id}:target"),
                kind: BotMessageEffectKind::Target,
                bot_id: BOT.to_owned(),
                request_id: Some(request_id.clone()),
                text: Some("Help".to_owned()),
                data: None,
                submission_id: None,
                acknowledged_at: None,
            }],
        })
        .unwrap();
    let notices: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let notifications: Arc<Mutex<Vec<BotMessageDeliveryInput>>> = Arc::new(Mutex::new(Vec::new()));
    let timers = TestTimers::new();
    let sessions = Arc::new(CourierSessions { notices: Arc::clone(&notices) });
    let approvals = Arc::new(BotApprovalRegistry::new());
    let roster = Arc::new(move || -> Result<Vec<BotRosterEntry>, String> {
        Ok(vec![
            BotRosterEntry {
                id: BOT.to_owned(),
                name: BOT.to_owned(),
                purpose: "Help".to_owned(),
                accepts_messages: true,
                sends_messages: true,
                unavailable: None,
            },
            BotRosterEntry {
                id: "jester".to_owned(),
                name: "jester".to_owned(),
                purpose: "Help".to_owned(),
                accepts_messages: true,
                sends_messages: true,
                unavailable: None,
            },
        ])
    });
    let state_for_now = Arc::clone(&f.state);
    let now_fn: Arc<dyn Fn() -> i64 + Send + Sync> = Arc::new(move || state_for_now.now());
    let timer_now = Arc::clone(&now_fn);
    let timer_wheel = Arc::clone(&timers);
    let deliver_notifications = Arc::clone(&notifications);
    let courier = Arc::new(BotMessageCourier::new(BotMessageCourierDeps {
        ledger: Arc::clone(&ledger),
        sessions,
        roster,
        bot_exists: None,
        enabled: Arc::new(|| true),
        approvals,
        on_state_change: Arc::new(|_listener| Box::new(|| {}) as Box<dyn FnOnce() + Send>),
        deliver: Some(Arc::new(move |input: BotMessageDeliveryInput| -> Result<(), String> {
            deliver_notifications.lock().unwrap_or_else(|e| e.into_inner()).push(input);
            Ok(())
        })),
        now: Arc::clone(&now_fn),
        set_timer: Arc::new(move |callback: Box<dyn FnOnce() + Send>, ms: i64| -> BotMessageTimer {
            timer_wheel.set(timer_now(), callback, ms)
        }),
        report: None,
    }));
    let origin: OriginFn = Arc::new(|ids| {
        ids.iter().find_map(|id| match bot_message_turn_of(id.as_deref()) {
            BotMessageTurnKind::Message { from_bot_id, .. } => Some(from_bot_id),
            _ => None,
        })
    });
    *f.state.origin_fn.lock().unwrap_or_else(|e| e.into_inner()) = Some(origin);
    let reads = Arc::new(AtomicUsize::new(0));
    let courier_for_announce = Arc::clone(&courier);
    let reads_for_announce = Arc::clone(&reads);
    let announce: AnnounceFn = Arc::new(move |bot_id, ids, what, wait_id| {
        reads_for_announce.fetch_add(1, Ordering::SeqCst);
        match courier_for_announce.announce_waiting(bot_id, ids, what, wait_id) {
            Ok(Some(window)) => Ok(Some(WaitingAnnouncement { deadline: window.deadline, expired: window.expired })),
            Ok(None) => Ok(None),
            Err(error) => Err(BotError::new(error)),
        }
    });
    *f.state.announce_fn.lock().unwrap_or_else(|e| e.into_inner()) = Some(announce);
    f.set_ids_str(&[&request_id]);
    CourierPort { ledger, delivery_id, notices, notifications, reads, courier, timers }
}

/// ts: real A ledger/courier rereads replay deadlines and deduplicates the waiting notification
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_a_ledger_courier_rereads_replay_deadlines_and_deduplicates_the_waiting_notification() {
    let f = fixture(false);
    let deadline = f.now() + 1_000;
    let a = courier_port(&f, deadline);
    let execution = f.execute(default_input());
    wait_until(|| f.pending_now().is_some()).await;
    let replay = f.execute(default_input());
    let wait_deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        a.timers.tick(f.now());
        if a.reads() == 2 && a.waiting_notices() == 1 {
            break;
        }
        if tokio::time::Instant::now() > wait_deadline {
            panic!("Timed out waiting for the durable I/O boundary");
        }
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    f.state.clock.fetch_add(60_000, Ordering::SeqCst);
    a.timers.tick(f.now());
    let text = text_of(&execution.await.unwrap().unwrap());
    assert_eq!(text, "Nobody approved “Prepare a report” in time, so it didn't start.");
    let replay_text = text_of(&replay.await.unwrap().unwrap());
    let lower = replay_text.to_lowercase();
    assert!(lower.contains("in time") || lower.contains("ended"), "{replay_text}");
    assert_eq!(a.waiting_len(), 1);
    assert_eq!(a.reads(), 2);
    assert_eq!(a.waiting_notices(), 1);
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    let third = text_of(&f.execute(default_input()).await.unwrap().unwrap());
    assert_eq!(third, "Nobody approved “Prepare a report” in time, so it didn't start.");
    assert_eq!(a.reads(), 3);
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    a.dispose();
}

/// ts: an outside-folder plan cannot expose private files through a broad home grant
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_outside_folder_plan_cannot_expose_private_files_through_a_broad_home_grant() {
    let f = fixture(false);
    std::fs::write(f.state.private_root.join("token.txt"), "private-canary").unwrap();
    let private = f.state.private_root.to_string_lossy().into_owned();
    let error = f.execute(input(json!([{ "files": private, "action": "read" }]))).await.unwrap().unwrap_err();
    assert!(error.0.contains("isn't a folder this Bot can use"), "{}", error.0);
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    let execution = f.execute(input(json!([{ "files": f.state.dir.to_string_lossy(), "action": "read" }])));
    let _ = f.approve().await;
    let _ = execution.await.unwrap().unwrap();
    let private_for_tools = Arc::new(f.state.private_root.clone());
    let state_for_tools = Arc::clone(&f.state);
    let late = BotFileToolLateLocation {
        id: "run.access".to_owned(),
        label: "Task folder".to_owned(),
        resolve: Arc::new(move || {
            let ids: Vec<Option<String>> = state_for_tools.mapped_snapshot().into_iter().map(Some).collect();
            let revision = state_for_tools.revision();
            Ok(state_for_tools.run_access.location(BOT, &ids, &revision).map(convert_run_location))
        }),
    };
    let specs = build_bot_file_tools(BotFileToolRouterOptions {
        default_location: BotFileToolLocation {
            id: "home".to_owned(),
            label: "Home".to_owned(),
            root: f.state.home.clone(),
            expected_identity: None,
            access: None,
        },
        additional_locations: Vec::new(),
        late_location: Some(late),
        late_locations: Vec::new(),
        protected_roots: None,
        temporary_private_roots: Some(Arc::new(move || vec![(*private_for_tools).clone()])),
        on_write: None,
    })
    .unwrap();
    let read_spec = specs.into_iter().find(|spec| spec.name == "read_file").unwrap();
    let read = SpecTool(read_spec);
    let error = read
        .execute(
            "private",
            to_aiden_object(json!({ "location": "run.access", "path": "Private/token.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(error.0.contains("private Bot session, memory and settings files"), "{}", error.0);
    assert_eq!(std::fs::read_to_string(f.state.private_root.join("token.txt")).unwrap(), "private-canary");
}

/// ts: finishing every step revokes the plan's router access while preserving another owner's grant
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn finishing_every_step_revokes_the_plans_router_access_while_preserving_another_owners_grant() {
    let f = fixture(false);
    let execution = f.execute(input(json!([{ "files": f.outside_string(), "action": "read" }])));
    let _ = f.approve().await;
    let _ = execution.await.unwrap().unwrap();
    f.grant_independent_owner();
    let step = step_tool(Arc::new(PlansProxy { state: Arc::clone(&f.state) }), f.call());
    step.execute(
        "step-1",
        to_aiden_object(json!({ "step": 1, "status": "done" })),
        CancelSignal::new(),
        ToolUpdates::new(),
    )
    .await
    .unwrap();
    let done = step
        .execute(
            "step-2",
            to_aiden_object(json!({ "step": 2, "status": "done" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(text_of(&done), "All steps are marked; the plan has ended.");
    let read_tool = f.file_tool("read_file");
    let error = read_tool
        .execute(
            "read",
            to_aiden_object(json!({ "location": "run.access", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(error.0.contains("Ask with request_access first"), "{}", error.0);
    f.set_ids_str(&["other-run"]);
    let read_tool = f.file_tool("read_file");
    let read = read_tool
        .execute(
            "read",
            to_aiden_object(json!({ "location": "run.access", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert!(text_of(&read).contains("source"), "{}", text_of(&read));
}

/// ts: a pinned folder replacement after approval fails the fresh grant and ends the plan
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_pinned_folder_replacement_after_approval_fails_the_fresh_grant_and_ends_the_plan() {
    let f = fixture(false);
    let outside = f.state.outside.clone();
    let old = PathBuf::from(format!("{}-old", outside.to_string_lossy()));
    f.set_before_grant(move || {
        std::fs::rename(&outside, &old).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("report.txt"), "replacement").unwrap();
    });
    let execution = f.execute(input(json!([{ "files": f.outside_string(), "action": "write" }])));
    let _ = f.approve().await;
    let error = execution.await.unwrap().unwrap_err();
    assert!(error.0.contains("outside-folder access changed") && error.0.contains("request_access"), "{}", error.0);
    assert_eq!(f.counts().0, 0);
    assert!(f.run_access_location(&["req-1".to_owned()], "p1").is_none());
    assert_eq!(f.plans().current(BOT, None).wait().unwrap().map(|view| view.status), Some(BotPlanStatus::Stopped));
    assert_eq!(std::fs::read_to_string(f.state.outside.join("report.txt")).unwrap(), "replacement");
}

/// ts: missing authoritative A delivery fails closed even when the claimed ID parses
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn missing_authoritative_a_delivery_fails_closed_even_when_the_claimed_id_parses() {
    let f = fixture(false);
    let deadline = f.now() + 60_000;
    let a = courier_port(&f, deadline);
    let claimed = bot_message_request_id("jester", 1, &random_uuid());
    f.set_ids_str(&[&claimed]);
    let result = f.execute(default_input()).await.unwrap().unwrap();
    let text = text_of(&result);
    let lower = text.to_lowercase();
    assert!(lower.contains("delivery") || lower.contains("unavailable"), "{text}");
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    assert_eq!(a.waiting_len(), 0);
    a.dispose();
}

/// ts: an approved Bot plan stores A's original expiry and an expired replay reports ended
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approved_bot_plan_stores_as_original_expiry_and_an_expired_replay_reports_ended() {
    let f = fixture(false);
    let deadline = f.now() + 60_000;
    let a = courier_port(&f, deadline);
    let value = input(json!([{ "files": f.outside_string(), "action": "read" }]));
    let execution = f.execute(value.clone());
    let id = f.approve().await;
    let approved = text_of(&execution.await.unwrap().unwrap());
    assert!(!approved.contains("next 60 minutes"), "a 30-minute Bot delivery cannot promise an hour: {approved}");
    assert_eq!(f.plans().current(BOT, None).wait().unwrap().and_then(|view| view.expires_at), Some(deadline));
    let stored: Value = serde_json::from_str(&std::fs::read_to_string(plans_file(&f.state)).unwrap()).unwrap();
    assert_eq!(stored["plans"][0]["deadline"], json!(deadline));
    assert_eq!(stored["plans"][0]["from"], json!("Jester"));
    let request_id = bot_message_request_id("jester", 1, &a.delivery_id);
    f.set_ids_str(&[&request_id, "joined-person"]);
    f.set_bot_name("Jester renamed");
    let replay = text_of(&f.execute(value.clone()).await.unwrap().unwrap());
    assert!(replay.contains("approved"), "{replay}");
    let replayed: Value = serde_json::from_str(&std::fs::read_to_string(plans_file(&f.state)).unwrap()).unwrap();
    assert_eq!(replayed["plans"][0]["requestIds"], json!([request_id]));
    assert_eq!(replayed["plans"][0]["from"], json!("Jester"));
    let _ = f.plans().respond(BOT, &id, BotPlanDecision::Stop).wait().unwrap();
    a.ledger
        .update(&a.delivery_id, &mut |row| {
            let mut next = row.clone();
            next.status = BotMessageDeliveryStatus::Expired;
            next
        })
        .unwrap();
    let ended = text_of(&f.execute(value.clone()).await.unwrap().unwrap());
    assert_eq!(ended, "This plan has ended. Ask again for a new task.");
    assert_eq!(f.counts().0, 1);
    a.dispose();
}

/// ts: replay rejects a changed authoritative deadline instead of renewing its original owner
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn replay_rejects_a_changed_authoritative_deadline_instead_of_renewing_its_original_owner() {
    let f = fixture(false);
    let deadline = f.now() + 60_000;
    let a = courier_port(&f, deadline);
    let execution = f.execute(default_input());
    let _ = f.approve().await;
    let _ = execution.await.unwrap().unwrap();
    a.ledger
        .update(&a.delivery_id, &mut |row| {
            let mut next = row.clone();
            next.deadline = deadline + 10_000;
            next
        })
        .unwrap();
    let replay = text_of(&f.execute(default_input()).await.unwrap().unwrap());
    assert!(replay.contains("deadline changed"), "{replay}");
    let view = f.plans().current(BOT, None).wait().unwrap().unwrap();
    assert_eq!(view.expires_at, Some(deadline));
    assert_eq!(view.status, BotPlanStatus::Stopped);
    a.dispose();
}

/// ts: an approved plan replay remains approved while another plan card is pending
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_approved_plan_replay_remains_approved_while_another_plan_card_is_pending() {
    let f = fixture(false);
    let value = input(json!([
        { "files": f.outside_string(), "action": "read" },
        { "site": "example.com", "action": "browse" }
    ]));
    let execution = f.execute(value.clone());
    let plan_id = f.approve().await;
    let _ = execution.await.unwrap().unwrap();
    let other = pending_other_plan(&f, "other-plan");
    assert_eq!(f.plans().current(BOT, None).wait().unwrap().map(|view| view.status), Some(BotPlanStatus::Pending));
    assert_eq!(
        f.plans().current(BOT, Some(&plan_id)).wait().unwrap().map(|view| view.status),
        Some(BotPlanStatus::Active)
    );
    let replay = text_of(&f.execute(value.clone()).await.unwrap().unwrap());
    assert!(replay.contains("The person approved"), "{replay}");
    assert_eq!(f.counts().0, 1, "replay cannot reinstall the folder");
    let ids = f.mapped_snapshot();
    assert!(f.plans().cover(BOT, browser_check(&ids)).wait().unwrap().is_some());
    let _ = f.plans().respond(BOT, &plan_id, BotPlanDecision::Stop).wait().unwrap();
    let current = f.plans().current(BOT, None).wait().unwrap().unwrap();
    assert_eq!(current.plan_id, other.plan_id);
    assert_eq!(current.status, BotPlanStatus::Pending);
    let _ = f.plans().respond(BOT, &other.plan_id, BotPlanDecision::NotNow).wait().unwrap();
    assert_eq!(other.waiting.wait().unwrap(), BotPlanRequestResult::Declined);
}

/// ts: approved replay with ${loss} A authority stops only its owner and removes coverage and folder access
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn approved_replay_with_loss_a_authority_stops_only_its_owner_and_removes_coverage_and_folder_access() {
    for loss in ["expired", "throws", "missing", "changed"] {
        let f = fixture(false);
        let deadline = f.now() + 60_000;
        let a = courier_port(&f, deadline);
        let value = input(json!([
            { "files": f.outside_string(), "action": "read" },
            { "site": "example.com", "action": "browse" }
        ]));
        let execution = f.execute(value.clone());
        let plan_id = f.approve().await;
        let _ = execution.await.unwrap().unwrap();
        let ids = f.mapped_snapshot();
        assert!(f.run_access_location(&ids, "p1").is_some());
        let permit = f.plans().cover(BOT, browser_check(&ids)).wait().unwrap().expect("covered");
        let other = pending_other_plan(&f, "other-plan");
        let loss_owned = loss.to_owned();
        let announce: AnnounceFn = Arc::new(move |_bot, _ids, _what, _wait| match loss_owned.as_str() {
            "throws" => Err(BotError::new("A row unavailable")),
            "missing" => Ok(None),
            "expired" => Ok(Some(WaitingAnnouncement { deadline, expired: true })),
            "changed" => Ok(Some(WaitingAnnouncement { deadline: deadline + 10_000, expired: false })),
            _ => unreachable!(),
        });
        f.set_announce(announce);
        let replay = text_of(&f.execute(value.clone()).await.unwrap().unwrap());
        let lower = replay.to_lowercase();
        match loss {
            "expired" => assert!(lower.contains("plan has ended"), "{replay}"),
            "changed" => assert!(lower.contains("deadline changed"), "{replay}"),
            _ => assert!(lower.contains("delivery is unavailable"), "{replay}"),
        }
        assert!(!lower.contains("nobody approved"), "{replay}");
        assert_eq!(
            f.plans().current(BOT, Some(&plan_id)).wait().unwrap().map(|view| view.status),
            Some(BotPlanStatus::Stopped)
        );
        assert!(f.plans().cover(BOT, browser_check(&ids)).wait().unwrap().is_none());
        let started = Arc::new(AtomicBool::new(false));
        let started_for = Arc::clone(&started);
        let admit = f
            .plans()
            .admit(&permit, move || {
                started_for.store(true, Ordering::SeqCst);
                "started".to_owned()
            })
            .wait()
            .unwrap();
        assert!(matches!(admit, aiden_bots::plans::BotAdmitOutcome::NotAdmitted));
        assert!(!started.load(Ordering::SeqCst), "an already issued permit cannot survive authority loss");
        assert!(f.run_access_location(&ids, "p1").is_none());
        assert_eq!(f.counts().0, 1);
        let current = f.plans().current(BOT, None).wait().unwrap().unwrap();
        assert_eq!(current.plan_id, other.plan_id);
        assert_eq!(current.status, BotPlanStatus::Pending, "stopping P1 never dismisses P2");
        let _ = f.plans().respond(BOT, &other.plan_id, BotPlanDecision::NotNow).wait().unwrap();
        assert_eq!(other.waiting.wait().unwrap(), BotPlanRequestResult::Declined);
        a.dispose();
    }
}

/// ts: authority loss on an ended replay never stops a different active plan
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn authority_loss_on_an_ended_replay_never_stops_a_different_active_plan() {
    let f = fixture(false);
    let deadline = f.now() + 60_000;
    let a = courier_port(&f, deadline);
    let execution = f.execute(default_input());
    let plan_id = f.approve().await;
    let _ = execution.await.unwrap().unwrap();
    let other = pending_other_plan(&f, "other-plan");
    let _ = f.plans().respond(BOT, &other.plan_id, BotPlanDecision::Approve).wait().unwrap();
    let _ = other.waiting.wait().unwrap();
    let announce: AnnounceFn =
        Arc::new(move |_bot, _ids, _what, _wait| Ok(Some(WaitingAnnouncement { deadline, expired: true })));
    f.set_announce(announce);
    let ended = text_of(&f.execute(default_input()).await.unwrap().unwrap());
    assert_eq!(ended, "This plan has ended. Ask again for a new task.");
    assert_eq!(
        f.plans().current(BOT, Some(&plan_id)).wait().unwrap().map(|view| view.status),
        Some(BotPlanStatus::Finished)
    );
    let current = f.plans().current(BOT, None).wait().unwrap().unwrap();
    assert_eq!(current.plan_id, other.plan_id);
    assert_eq!(current.status, BotPlanStatus::Active);
    a.dispose();
}

/// ts: a skipped step cannot be reported as changed to done
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_skipped_step_cannot_be_reported_as_changed_to_done() {
    let f = fixture(false);
    let execution = f.execute(default_input());
    let _ = f.approve().await;
    let _ = execution.await.unwrap().unwrap();
    let tool = step_tool(Arc::new(PlansProxy { state: Arc::clone(&f.state) }), f.call());
    let skipped = tool
        .execute(
            "skip",
            to_aiden_object(json!({ "step": 1, "status": "skipped" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(text_of(&skipped), "Step 1 marked skipped.");
    let conflict = tool
        .execute(
            "conflict",
            to_aiden_object(json!({ "step": 1, "status": "done" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(text_of(&conflict), "Step 1 was already marked skipped.");
}

struct SimpleTool {
    name: String,
    parameters: aiden_json::Value,
    codemode: Option<bool>,
}

impl SimpleTool {
    fn create(name: &str, codemode: Option<bool>) -> Arc<dyn AgentTool> {
        Arc::new(Self {
            name: name.to_owned(),
            parameters: aiden_json::to_value(&json!({
                "type": "object",
                "properties": { "text": { "type": "string" } }
            }))
            .unwrap(),
            codemode,
        })
    }
}

#[async_trait::async_trait]
impl AgentTool for SimpleTool {
    fn name(&self) -> &str {
        &self.name
    }
    fn description(&self) -> &str {
        "Test tool"
    }
    fn parameters(&self) -> &aiden_json::Value {
        &self.parameters
    }
    fn codemode(&self) -> Option<bool> {
        self.codemode
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        arguments: AidenObject,
        _signal: CancelSignal,
        _updates: ToolUpdates,
    ) -> Result<AgentToolResult, ToolFailure> {
        let text = arguments.get("text").and_then(|value| value.as_str()).unwrap_or("");
        Ok(AgentToolResult::text(format!("ran {text}")))
    }
}

struct PlanCodemodeHost {
    tools: Vec<Arc<dyn AgentTool>>,
}

impl aiden_agent_runtime::codemode::PiCodemodeHost for PlanCodemodeHost {
    fn tools(&self) -> Vec<Arc<dyn AgentTool>> {
        self.tools.clone()
    }

    fn execute_tool(
        &self,
        _parent_tool_call_id: String,
        name: String,
        _args: aiden_json::Value,
        _signal: CancelSignal,
    ) -> aiden_agent_runtime::codemode::CodemodeExecuteFuture {
        let tools = self.tools.clone();
        Box::pin(async move {
            let message = match bot_script_may_call(&name) {
                Err(message) => message,
                Ok(()) => match tools.iter().find(|tool| tool.name() == name) {
                    Some(tool) => {
                        match tool.execute("nested", AidenObject::new(), CancelSignal::new(), ToolUpdates::new()).await
                        {
                            Ok(result) => {
                                return aiden_agent_runtime::codemode::CodemodeToolOutcome { result, is_error: false };
                            }
                            Err(error) => error.0,
                        }
                    }
                    None => format!("Unknown tool: {name}"),
                },
            };
            aiden_agent_runtime::codemode::CodemodeToolOutcome {
                result: AgentToolResult::text(message),
                is_error: true,
            }
        })
    }
}

/// ts: both plan tools are model-only in the real codemode registry
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn both_plan_tools_are_model_only_in_the_real_codemode_registry() {
    let f = fixture(false);
    let propose = f.candidate();
    let step = plan_step_candidate(BOT, f.deps());
    let web_tool = SimpleTool::create("web_search", Some(true));
    let web_candidate = BotToolCandidate::new(Arc::clone(&web_tool), Some(BotToolReplay::Safe));
    let codemode_tool = aiden_agent_runtime::codemode::create_pi_codemode_tool(Arc::new(PlanCodemodeHost {
        tools: vec![Arc::clone(&propose.tool), Arc::clone(&step.tool), Arc::clone(&web_tool)],
    }));
    let codemode_candidate = BotToolCandidate::new(codemode_tool, Some(BotToolReplay::Safe));
    let script = "for (const name of ['propose_plan','plan_step']) { try { text(await tools[name]({step:1,status:'done'})); } catch (error) { text(name + ': ' + error.message); } }";
    let faux = FauxModels::new(vec![
        faux_tool_use(vec![faux_call("call-code", "codemode", json!({ "code": script }))]),
        faux_text("done"),
    ]);
    let (harness, root) =
        open_memory_harness(faux, registry_with(vec![propose, step, web_candidate, codemode_candidate]));
    let handle = root.submit(SubmitInput::input("try").with_request_id("person")).await.unwrap();
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let result = entries.iter().find(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND).expect("codemode result");
    let text = serde_json::to_string(&result.model).unwrap().to_lowercase();
    for name in ["propose_plan", "plan_step"] {
        let marker = format!("{name}:");
        let index = text.find(&marker).unwrap_or_else(|| panic!("missing {name} in {text}"));
        let rest = &text[index + marker.len()..];
        assert!(
            rest.contains("not") || rest.contains("unknown") || rest.contains("function"),
            "missing refusal for {name}: {text}"
        );
    }
    assert_eq!(f.plans().current(BOT, None).wait().unwrap(), None);
    assert_eq!(f.counts().1, 0);
    harness.close().await.unwrap();
}

/// ts: real durable restart ${checkpoint} before result commit replays approval without another card
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_durable_restart_checkpoint_before_result_commit_replays_approval_without_another_card() {
    for checkpoint in ["after approval", "after folder grant"] {
        let f = fixture(true);
        let held = Gate::new();
        f.set_hold(Some(if checkpoint == "after approval" {
            Checkpoint::AfterApproval
        } else {
            Checkpoint::AfterFolderGrant
        }));
        f.set_held_gate(held.clone());
        let proposal_input = if checkpoint == "after folder grant" {
            input(json!([{ "files": f.outside_string(), "action": "read" }]))
        } else {
            default_input()
        };
        let before_faux: Arc<dyn DurableModelProvider> =
            FauxModels::new(vec![faux_tool_use(vec![faux_call("call-propose", "propose_plan", proposal_input)])]);
        let before_candidate = f.candidate();
        let before_host =
            host_for(&f.state.dir, before_faux, Arc::new(move |_| registry_with(vec![before_candidate.clone()])), None);
        let before = before_host.open(BOT).await.unwrap();
        before.conversation.configure(faux_config()).unwrap();
        let submission = before.conversation.submit(SubmitInput::input("go")).await.unwrap();
        let submission_id = submission.record.id;
        let _plan_id = f.approve().await;
        held.wait_async().await;
        assert_eq!(f.counts().0, if checkpoint == "after folder grant" { 1 } else { 0 });
        let committed_before = before
            .conversation
            .context(None)
            .unwrap()
            .entries
            .iter()
            .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
            .count();
        assert_eq!(committed_before, 0);
        before_host.shutdown().await.unwrap();
        f.restart();
        f.set_hold(None);
        drop(held);
        let after_faux: Arc<dyn DurableModelProvider> = FauxModels::new(vec![faux_text("resumed")]);
        let after_candidate = f.candidate();
        let after_host =
            host_for(&f.state.dir, after_faux, Arc::new(move |_| registry_with(vec![after_candidate.clone()])), None);
        let after = after_host.open(BOT).await.unwrap();
        let resumed = after.conversation.resume(submission_id).await.unwrap().expect("resumable submission");
        assert_eq!(resumed.wait().await.unwrap().status, "done");
        let results: Vec<Value> = after
            .conversation
            .context(None)
            .unwrap()
            .entries
            .into_iter()
            .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
            .map(|entry| json!(entry.model))
            .collect();
        assert_eq!(results.len(), 1);
        let result_text = serde_json::to_string(&results[0]).unwrap();
        assert!(result_text.contains("The person approved"), "{result_text}");
        assert_ne!(f.plans().current(BOT, None).wait().unwrap().map(|view| view.status), Some(BotPlanStatus::Pending));
        assert_eq!(f.counts().1, 1, "recovery never validates a replacement proposal under the old plan ID");
        assert_eq!(f.counts().2, 2);
        assert_eq!(
            f.counts().0,
            if checkpoint == "after folder grant" { 1 } else { 0 },
            "recovery never repeats a fresh grant"
        );
        if checkpoint == "after folder grant" {
            assert!(result_text.contains("request_access"), "{result_text}");
            let stored: Value = serde_json::from_str(&std::fs::read_to_string(plans_file(&f.state)).unwrap()).unwrap();
            let ids: Vec<String> = stored["plans"][0]["requestIds"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
            assert!(f.run_access_location(&ids, "p1").is_none());
        }
        after_host.shutdown().await.unwrap();
    }
}

/// ts: durable mixed tool round ${final ? "ends coverage before work after a final mark" : "marks a non-final step without a spurious ordinary card"}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn durable_mixed_tool_round_ends_coverage_before_work_after_a_final_mark_or_marks_non_final_without_card() {
    use aiden_bot_runtime::bot_approvals::BotApprovalRequirement;
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};
    use aiden_bot_runtime::tools::BotLiveApproval;

    const SEND_EMAIL_TOOL: &str = "mcp__mail__send_email";
    const MAIL_SERVER_ID: &str = "mail";

    struct LocalCountingTool {
        name: String,
        executions: Arc<AtomicUsize>,
        params: aiden_json::Value,
    }
    #[async_trait::async_trait]
    impl AgentTool for LocalCountingTool {
        fn name(&self) -> &str {
            &self.name
        }
        fn label(&self) -> &str {
            &self.name
        }
        fn description(&self) -> &str {
            "Send email"
        }
        fn parameters(&self) -> &aiden_json::Value {
            &self.params
        }
        async fn execute(
            &self,
            _tool_call_id: &str,
            _arguments: aiden_json::Object,
            _cancel: CancelSignal,
            _updates: ToolUpdates,
        ) -> Result<AgentToolResult, ToolFailure> {
            self.executions.fetch_add(1, Ordering::SeqCst);
            Ok(aiden_bot_runtime::tools::text_result("sent"))
        }
    }

    for final_step in [false, true] {
        let f = fixture(false);
        let steps = if final_step {
            vec!["Send reports".to_owned()]
        } else {
            vec!["Read reports".to_owned(), "Send reports".to_owned()]
        };
        let mut proposal = aiden_bots::plans::BotPlanProposal {
            title: "Send reports".to_owned(),
            why: "Finish the task".to_owned(),
            steps,
            items: vec![aiden_bots::plans::BotPlanItem::Connector {
                id: "i1".to_owned(),
                app: "Mail".to_owned(),
                action: "send mail".to_owned(),
                max: 10,
                tools: vec![aiden_bots::plans::BotPlanTool {
                    model_name: SEND_EMAIL_TOOL.to_owned(),
                    server_id: MAIL_SERVER_ID.to_owned(),
                    remote_name: "send_email".to_owned(),
                    title: "Send mail".to_owned(),
                }],
            }],
            authorization: aiden_bots::plans::BotPlanAuthorization {
                policy_revision: f.state.revision(),
                binding_revision: "binding-1".to_owned(),
                rules: Vec::new(),
                folder: None,
                proposal_fingerprint: String::new(),
            },
        };
        proposal.authorization.proposal_fingerprint = aiden_bots::plans::bot_plan_proposal_fingerprint(&proposal);
        let plans = f.plans();
        let waiting =
            plans.request(BotPlanRequest::new(BOT, "round-plan", "proposal", proposal, vec!["person".to_owned()]));
        let _ = plans.current(BOT, None).wait().unwrap();
        plans.respond(BOT, "round-plan", BotPlanDecision::Approve).wait().unwrap();
        let _ = waiting.wait().unwrap();

        let executions = Arc::new(AtomicUsize::new(0));
        let send_tool = Arc::new(LocalCountingTool {
            name: SEND_EMAIL_TOOL.to_owned(),
            executions: Arc::clone(&executions),
            params: aiden_bot_runtime::tools::to_aiden(&json!({ "type": "object", "properties": {} })),
        });
        let step_cand = plan_step_candidate(BOT, f.deps());
        let approvals = Arc::new(Mutex::new(Vec::<String>::new()));
        let approvals_c = Arc::clone(&approvals);
        let plans_cover = Arc::clone(&plans);
        let registry = registry_with(vec![step_cand, BotToolCandidate::new(send_tool, None).mcp()]);
        install_bot_extension(
            &registry,
            BotExtensionConfig {
                bot_id: BOT.to_owned(),
                bot_name: None,
                check_policy: crate::support::admit_every_call(),
                now: None,
                unattended: false,
                disclose_browser_tools: false,
                rules: Arc::new(|| Ok(Vec::new())),
                live_approval: Arc::new(|tool_name, _check| {
                    Box::pin(async move {
                        if tool_name == SEND_EMAIL_TOOL {
                            Ok(Some(BotLiveApproval {
                                approval: Some(BotApprovalRequirement {
                                    summary: "Send mail".to_owned(),
                                    on_allow: None,
                                    remember: None,
                                    requirements: None,
                                    auto_would_judge: false,
                                }),
                                ..Default::default()
                            }))
                        } else {
                            Ok(None)
                        }
                    })
                }),
                plan_cover: Some(Arc::new(move |tool_name, _args, req_ids| {
                    let plans = Arc::clone(&plans_cover);
                    Box::pin(async move {
                        if tool_name != SEND_EMAIL_TOOL {
                            return Ok(false);
                        }
                        let exec_id = random_uuid();
                        let check = BotPlanCoverCheck {
                            execution_id: json!(exec_id),
                            operation_fingerprint: json!(exec_id),
                            tool_name,
                            request_ids: req_ids,
                            action: Some(BotClassifiableAction::mcp(
                                "mail__send_email",
                                MAIL_SERVER_ID,
                                "send_email",
                                "Mail",
                            )),
                            baseline: true,
                            rules: Vec::new(),
                        };
                        let permit = plans.cover(BOT, check).wait().map_err(|e| e.to_string())?;
                        if let Some(permit) = permit {
                            let res =
                                plans.admit(&permit, || Ok::<(), PlanError>(())).wait().map_err(|e| e.to_string())?;
                            Ok(matches!(res, aiden_bots::plans::BotAdmitOutcome::Admitted { .. }))
                        } else {
                            Ok(false)
                        }
                    })
                })),
                approve: Some(Arc::new(move |prompt| {
                    let approvals = Arc::clone(&approvals_c);
                    Box::pin(async move {
                        approvals.lock().unwrap().push(prompt.summary.clone());
                        Ok(crate::support::person_answers(
                            &prompt,
                            aiden_bot_runtime::bot_approval_tallies::BotApprovalAnswer::Deny,
                        ))
                    })
                })),
                request_handoff: None,
                system_sections: None,
                memory_section: None,
                prompt_tail: None,
            },
        );
        let work = faux_call("work", SEND_EMAIL_TOOL, json!({ "text": "report" }));
        let mark = faux_call("mark", "plan_step", json!({ "step": 1, "status": "done" }));
        let round_calls = if final_step { vec![mark, work] } else { vec![work, mark] };
        let models = FauxModels::new(vec![faux_tool_use(round_calls), faux_text("done")]);
        let (harness, root) = open_memory_harness(models, registry);
        root.submit(SubmitInput::input("Send reports").with_request_id("person")).await.unwrap().wait().await.unwrap();
        assert_eq!(approvals.lock().unwrap().len(), if final_step { 1 } else { 0 });
        assert_eq!(executions.load(Ordering::SeqCst), if final_step { 0 } else { 1 });
        let view = plans.current(BOT, None).wait().unwrap().expect("plan view");
        assert_eq!(view.status, if final_step { BotPlanStatus::Finished } else { BotPlanStatus::Active });
        assert_eq!(view.steps[0].status, aiden_bots::plans::BotPlanStepStatus::Done);
        harness.close().await.unwrap();
        let _ = plans.end_runs(BOT, aiden_bots::plans::BotPlanEndReason::Finished).wait();
    }
}

/// ts: real unnamed durable run commits its ${mode} grant, joined steer keeps it, queued run cannot inherit it
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_unnamed_durable_run_commits_its_grant_joined_steer_keeps_it_queued_run_cannot_inherit_it() {
    for mode in ["read", "write"] {
        let f = fixture(true);
        let proposal_input = input(json!([{ "files": f.outside_string(), "action": mode }]));
        let step_cand = plan_step_candidate(BOT, f.deps());
        let mut all_cands = vec![f.candidate(), step_cand];
        all_cands.extend(f.files.clone());
        let registry = registry_with(all_cands);
        let models = FauxModels::new(vec![
            faux_tool_use(vec![faux_call("p1", "propose_plan", proposal_input)]),
            faux_tool_use(vec![
                faux_call("r1", "read_file", json!({ "location": "run.access", "path": "report.txt" })),
                faux_call(
                    "w1",
                    "write_file",
                    json!({ "location": "run.access", "path": "report.txt", "content": "updated" }),
                ),
            ]),
            faux_tool_use(vec![faux_call("s1", "plan_step", json!({ "step": 1, "status": "done" }))]),
            faux_text("first done"),
            faux_tool_use(vec![faux_call(
                "r2",
                "read_file",
                json!({ "location": "run.access", "path": "report.txt" }),
            )]),
            faux_tool_use(vec![faux_call("s2", "plan_step", json!({ "step": 2, "status": "done" }))]),
            faux_text("queued done"),
        ]);
        let (harness, root) = open_memory_harness(models, registry);
        let first = root.submit(SubmitInput::input("Prepare the report")).await.unwrap();
        for _ in 0..200 {
            if f.plans().current(BOT, None).wait().unwrap().is_some_and(|p| p.status == BotPlanStatus::Pending) {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let joined = root
            .submit(SubmitInput::input("Also explain it").with_request_id("joined-steer").with_when_busy("steer"))
            .await
            .unwrap();
        let queued = root.submit(SubmitInput::input("A new task").with_when_busy("followUp")).await.unwrap();
        let _ = f.approve().await;
        assert_eq!(first.wait().await.unwrap().status, "done");
        assert_eq!(joined.wait().await.unwrap().status, "done");
        assert_eq!(queued.wait().await.unwrap().status, "done");
        let results: Vec<String> = root
            .context(None)
            .unwrap()
            .entries
            .into_iter()
            .filter(|e| e.kind == TOOL_RESULT_ENTRY_KIND)
            .map(|e| serde_json::to_string(&e.model).unwrap())
            .collect();
        assert_eq!(
            results.iter().filter(|r| r.contains("source")).count(),
            1,
            "the nested read uses its current call after propose_plan has committed"
        );
        assert_eq!(
            results.iter().filter(|r| r.contains("Ask with request_access first")).count(),
            1,
            "a fresh unnamed run has a new host input identity"
        );
        assert_eq!(results.iter().filter(|r| r.contains("No approved plan is running in this turn")).count(), 1);
        assert!(results.iter().any(|r| r.contains("Step 1 marked done")));
        assert_eq!(
            std::fs::read_to_string(f.state.outside.join("report.txt")).unwrap(),
            if mode == "read" { "source" } else { "updated" }
        );
        if mode == "read" {
            assert!(results.iter().any(|r| r.contains("allows reading this folder only")));
        }
        let stored: Value = serde_json::from_str(&std::fs::read_to_string(plans_file(&f.state)).unwrap()).unwrap();
        let ids = stored["plans"][0]["requestIds"].as_array().unwrap();
        assert_eq!(ids.len(), 1, "later steer IDs do not rewrite the original approval identity");
        let id0 = ids[0].as_str().unwrap();
        assert!(id0.starts_with("input:") && id0.len() == 6 + 36, "expected input:<uuid>, got {id0}");
        harness.close().await.unwrap();
    }
}

/// ts: real runtime ${provenance} Bot metadata governs plan ingress
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn real_runtime_bot_metadata_governs_plan_ingress() {
    use aiden_bot_runtime::bot_extension::{BotExtensionConfig, install_bot_extension};

    for provenance in ["absent", "wrong_sender", "valid"] {
        let f = fixture(true);
        let deadline = f.state.now() + 60_000;
        let a = courier_port(&f, deadline);
        let request_id = bot_message_request_id("jester", 1, &a.delivery_id);
        let registry = registry_with(vec![f.candidate()]);
        install_bot_extension(
            &registry,
            BotExtensionConfig {
                bot_id: BOT.to_owned(),
                bot_name: None,
                check_policy: crate::support::admit_every_call(),
                now: None,
                unattended: false,
                disclose_browser_tools: false,
                rules: Arc::new(|| Ok(Vec::new())),
                live_approval: Arc::new(|_, _| Box::pin(async { Ok(None) })),
                plan_cover: None,
                approve: None,
                request_handoff: None,
                system_sections: None,
                memory_section: None,
                prompt_tail: None,
            },
        );
        let models = FauxModels::new(vec![
            faux_tool_use(vec![faux_call("p1", "propose_plan", default_input())]),
            faux_text("done"),
        ]);
        let (harness, root) = open_memory_harness(models.clone(), registry);
        let mut submit = SubmitInput::input("Bot request").with_request_id(&request_id);
        if provenance != "absent" {
            submit = submit.with_entry(
                "aiden.bot-message-input",
                Some(json!({
                    "kind": "request",
                    "botId": if provenance == "wrong_sender" { "impostor" } else { "jester" },
                    "botName": "Jester",
                    "deliveryId": a.delivery_id,
                    "text": "Help",
                    "deadline": deadline,
                })),
            );
        }
        let submitted = root.submit(submit).await.unwrap();
        if provenance == "valid" {
            let _ = f.approve().await;
        }
        let status = submitted.wait().await.unwrap().status;
        assert_eq!(status, if provenance == "valid" { "done" } else { "unanswered" }, "provenance={provenance}");
        let results: Vec<Value> = root
            .context(None)
            .unwrap()
            .entries
            .into_iter()
            .filter(|e| e.kind == TOOL_RESULT_ENTRY_KIND)
            .map(|e| json!(e.model))
            .collect();
        if provenance == "valid" {
            let text = serde_json::to_string(&results).unwrap();
            assert!(text.contains("The person approved"), "{text}");
            assert_eq!(a.ledger.get(&a.delivery_id).unwrap().unwrap().waiting.len(), 1);
        } else {
            assert_eq!(f.counts().1, 0);
            assert_eq!(models.calls(), 0, "untrusted Bot metadata cannot reach generation");
            assert!(f.plans().current(BOT, None).wait().unwrap().is_none());
        }
        harness.close().await.unwrap();
    }
}
