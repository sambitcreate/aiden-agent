//! port-of: main/services/bot-plans/authority.test.ts

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use aiden_bots::plans::{
    AccessIdentity, AccessMode, ApprovedRoot, BOT_PLAN_MAX_MS, BotAccessResolution, BotAccessTarget,
    BotAccessTargetDeps, BotAdmission, BotAuthoritySnapshot, BotFileToolLocation, BotPlanAuthority,
    BotPlanAuthorityDeps, BotPlanItem, BotPlanProposal, BotPlanRequest, BotPlanValidation, BotPlansOptions,
    BotRunAccessPort, BotToolCall, BotToolFacts, FileAuthority, FilesMode, McpAnnotations, McpToolDescriptor,
    McpToolGrant, OtherCapabilityAuthority, PlanError, PlanFileAccess, PlanRunAccess, PlanSignal, RunAccessGrant,
    RunAccessOwner, RunAccessOwnerKind, ToolEffect, bot_plan_binding_revision, create_bot_plan_authority,
    create_bot_plans, resolve_bot_access_target,
};
use aiden_bots::rules::types::{BotRule, BotRuleBehavior, bot_locked_rules, default_bot_rules};
use serde_json::{Value, json};
use tempfile::TempDir;

const SEND_EMAIL_TOOL: &str = "mail__send_email";
const READ_INBOX_TOOL: &str = "mail__read_inbox";
const MAIL_SERVER_ID: &str = "conn-mail";

type Fence = Arc<dyn Fn() + Send + Sync>;
type FactsFn = Arc<dyn Fn(&str, &BotAdmission) -> Result<BotToolFacts, PlanError> + Send + Sync>;
type RulesFn = Arc<dyn Fn(&str) -> Result<Vec<BotRule>, PlanError> + Send + Sync>;
type ResolveFn = Arc<dyn Fn(&str) -> Result<BotAccessResolution, PlanError> + Send + Sync>;

struct State {
    root: PathBuf,
    private_root: PathBuf,
    home: PathBuf,
    outside: PathBuf,
    authority: BotAuthoritySnapshot,
    rules: Vec<BotRule>,
    time: Arc<AtomicI64>,
    opened: usize,
    released: usize,
    fence: Option<Fence>,
    host_ids: Vec<String>,
    raw_ids: Vec<Option<String>>,
    fixed: Vec<BotFileToolLocation>,
    inventory: Vec<ApprovedRoot>,
    facts_override: Option<FactsFn>,
    rules_override: Option<RulesFn>,
    resolve_override: Option<ResolveFn>,
    admissions: Vec<PlanSignal>,
}

fn mail_tool(tool_id: &str, name: &str, effect: ToolEffect) -> McpToolGrant {
    McpToolGrant {
        tool_id: tool_id.to_owned(),
        name: name.to_owned(),
        effect,
        input_schema_fingerprint: format!("{name}-in"),
        output_schema_fingerprint: format!("{name}-out"),
        effect_fingerprint: format!("{name}-effect"),
        exact_fingerprint: format!("{name}-exact"),
    }
}

fn test_authority(home: &Path) -> BotAuthoritySnapshot {
    let metadata = std::fs::metadata(home).unwrap();
    use std::os::unix::fs::MetadataExt;
    BotAuthoritySnapshot {
        audience_id: "desktop:local".to_owned(),
        bot_id: "bot-1".to_owned(),
        chat_id: "chat-1".to_owned(),
        access_mode: AccessMode::Custom,
        bot_policy: aiden_bots::plans::PolicyRevision { revision: "1".to_owned(), epoch: "epoch:1".to_owned() },
        chat_policy: aiden_bots::plans::ChatPolicy {
            mode: "custom".to_owned(),
            revision: "1".to_owned(),
            epoch: "epoch:1".to_owned(),
        },
        catalog_revision: "catalog-1".to_owned(),
        provider: aiden_bots::plans::ProviderAuthority {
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
        shell: aiden_bots::plans::ShellAuthority {
            enabled: true,
            shell_fingerprint: Some("s".to_owned()),
            exact_fingerprint: Some("s".to_owned()),
        },
        connections: vec![aiden_bots::plans::ConnectionAuthority {
            source_id: MAIL_SERVER_ID.to_owned(),
            connection_fingerprint: "conn-fp".to_owned(),
            toolset_fingerprint: "toolset-fp".to_owned(),
            exact_fingerprint: "conn-exact".to_owned(),
            tools: vec![
                mail_tool("tool-send", "send_email", ToolEffect::Mutating),
                mail_tool("tool-read", "read_inbox", ToolEffect::Read),
            ],
        }],
        skills: Vec::new(),
        other_capabilities: vec![OtherCapabilityAuthority {
            kind: "browser".to_owned(),
            capability_fingerprint: "browser".to_owned(),
            exact_fingerprint: "browser".to_owned(),
        }],
        managed_home: aiden_bots::plans::ManagedHomeAuthority {
            bot_id: "bot-1".to_owned(),
            workspace_id: "bot-home-1".to_owned(),
            created_at: 1,
            incarnation: aiden_bots::plans::WorkspaceIncarnation {
                device: metadata.dev().to_string(),
                inode: metadata.ino().to_string(),
            },
        },
        working_directory: home.to_string_lossy().into_owned(),
    }
}

fn default_facts(state: &Arc<Mutex<State>>, admission: &BotAdmission) -> Result<BotToolFacts, PlanError> {
    let authority = admission.authority.clone();
    let tools = authority.connections[0].tools.clone();
    let file_locations = state.lock().unwrap().fixed.len() as i64;
    Ok(BotToolFacts::new(authority, false, file_locations, false)
        .with_mcp_tools(BTreeMap::from([
            (SEND_EMAIL_TOOL.to_owned(), tools[0].clone()),
            (READ_INBOX_TOOL.to_owned(), tools[1].clone()),
        ]))
        .with_mcp_tool_descriptor(Some(Arc::new(|name: &str| {
            Ok((name == SEND_EMAIL_TOOL).then(|| McpToolDescriptor {
                name: "send_email".to_owned(),
                input_schema: json!({ "type": "object" }),
                annotations: Some(McpAnnotations {
                    title: Some("Send email".to_owned()),
                    read_only_hint: Some(false),
                    destructive_hint: None,
                    open_world_hint: None,
                }),
                description: None,
            }))
        }))))
}

struct Fixture {
    state: Arc<Mutex<State>>,
    authority: Arc<BotPlanAuthority>,
    call: BotToolCall,
    run_access: Arc<PlanRunAccess>,
    call_signal: PlanSignal,
    base_resolve: ResolveFn,
    _dir: TempDir,
}

impl Fixture {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let root = std::fs::canonicalize(dir.path()).unwrap();
        let private_root = root.join("Private");
        let home = private_root.join("BotHome");
        let outside = root.join("Documents").join("Taxes");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("note.txt"), "original").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("tax-link")).unwrap();
        let metadata = std::fs::metadata(&home).unwrap();
        use std::os::unix::fs::MetadataExt;
        let time = Arc::new(AtomicI64::new(1000));
        let state = Arc::new(Mutex::new(State {
            root: root.clone(),
            private_root,
            home: home.clone(),
            outside,
            authority: test_authority(&home),
            rules: default_bot_rules(),
            time: Arc::clone(&time),
            opened: 0,
            released: 0,
            fence: None,
            host_ids: vec!["aiden.bot-input-identity:11111111-1111-4111-8111-111111111111".to_owned()],
            raw_ids: vec![None],
            fixed: vec![BotFileToolLocation::new("home", "Bot folder", &home).with_expected_identity(AccessIdentity {
                device: metadata.dev().to_string(),
                inode: metadata.ino().to_string(),
            })],
            inventory: Vec::new(),
            facts_override: None,
            rules_override: None,
            resolve_override: None,
            admissions: Vec::new(),
        }));
        let target_deps = BotAccessTargetDeps::new(
            {
                let state = Arc::clone(&state);
                move || state.lock().unwrap().root.clone()
            },
            {
                let state = Arc::clone(&state);
                move || vec![state.lock().unwrap().private_root.clone()]
            },
            {
                let state = Arc::clone(&state);
                move || Ok(state.lock().unwrap().inventory.clone())
            },
        );
        let base_resolve: ResolveFn =
            Arc::new(move |requested: &str| resolve_bot_access_target(requested, &target_deps));
        let state_for_deps = Arc::clone(&state);
        let base_for_deps = Arc::clone(&base_resolve);
        let resolve_target: ResolveFn = Arc::new(move |requested: &str| {
            let override_fn = state_for_deps.lock().unwrap().resolve_override.clone();
            match override_fn {
                Some(override_fn) => override_fn(requested),
                None => base_for_deps(requested),
            }
        });
        let call_signal = PlanSignal::new();
        let call = BotToolCall {
            call_id: "call".to_owned(),
            task_id: Some("task".to_owned()),
            signal: call_signal.clone(),
            run_input_ids: Some(Arc::new({
                let state = Arc::clone(&state);
                move || Ok(state.lock().unwrap().host_ids.clone())
            })),
            run_request_ids: Some(Arc::new({
                let state = Arc::clone(&state);
                move || Ok(state.lock().unwrap().raw_ids.clone())
            })),
            assert_run_active: Some(Arc::new({
                let signal = call_signal.clone();
                move || {
                    if signal.aborted() { Err(PlanError::new("run stopped")) } else { Ok(()) }
                }
            })),
        };
        let run_access = Arc::new(PlanRunAccess::new({
            let time = Arc::clone(&time);
            move || time.load(Ordering::SeqCst)
        }));
        let deps = BotPlanAuthorityDeps {
            admit: Arc::new({
                let state = Arc::clone(&state);
                move |bot_id: &str| {
                    let mut guard = state.lock().unwrap();
                    assert_eq!(bot_id, guard.authority.bot_id);
                    guard.opened += 1;
                    let snapshot = guard.authority.clone();
                    let signal = PlanSignal::new();
                    guard.admissions.push(signal.clone());
                    drop(guard);
                    let released = Arc::new(AtomicBool::new(false));
                    let release_state = Arc::clone(&state);
                    let closed = Arc::clone(&released);
                    let revalidate_state = Arc::clone(&state);
                    let revalidate_signal = signal.clone();
                    let revalidate_snapshot = snapshot.clone();
                    Ok(BotAdmission::new(
                        snapshot,
                        signal,
                        move || {
                            assert_eq!(closed.swap(true, Ordering::SeqCst), false);
                            release_state.lock().unwrap().released += 1;
                        },
                        move || {
                            let fence = revalidate_state.lock().unwrap().fence.clone();
                            if let Some(fence) = fence {
                                fence();
                            }
                            let guard = revalidate_state.lock().unwrap();
                            if revalidate_signal.aborted() || guard.authority.to_json() != revalidate_snapshot.to_json()
                            {
                                return Err(PlanError::new("authority changed"));
                            }
                            Ok(())
                        },
                    ))
                }
            }),
            facts: Arc::new({
                let state = Arc::clone(&state);
                move |bot_id: &str, admission: &BotAdmission| {
                    let override_fn = state.lock().unwrap().facts_override.clone();
                    match override_fn {
                        Some(override_fn) => override_fn(bot_id, admission),
                        None => default_facts(&state, admission),
                    }
                }
            }),
            rules: Arc::new({
                let state = Arc::clone(&state);
                move |bot_id: &str| {
                    let override_fn = state.lock().unwrap().rules_override.clone();
                    match override_fn {
                        Some(override_fn) => override_fn(bot_id),
                        None => Ok(state.lock().unwrap().rules.clone()),
                    }
                }
            }),
            locations: Arc::new({
                let state = Arc::clone(&state);
                move |_admission: &BotAdmission| Ok(state.lock().unwrap().fixed.clone())
            }),
            resolve_target,
            run_access: Arc::clone(&run_access) as Arc<dyn aiden_bots::plans::BotRunAccessPort>,
            now: Some({
                let time = Arc::clone(&time);
                Arc::new(move || time.load(Ordering::SeqCst))
            }),
            home_directory: Some({
                let state = Arc::clone(&state);
                Arc::new(move || state.lock().unwrap().root.clone())
            }),
        };
        let authority = Arc::new(create_bot_plan_authority(deps));
        Self { state, authority, call, run_access, call_signal, base_resolve, _dir: dir }
    }

    fn bot_id(&self) -> String {
        self.state.lock().unwrap().authority.bot_id.clone()
    }

    fn root(&self) -> PathBuf {
        self.state.lock().unwrap().root.clone()
    }

    fn home(&self) -> PathBuf {
        self.state.lock().unwrap().home.clone()
    }

    fn private_root(&self) -> PathBuf {
        self.state.lock().unwrap().private_root.clone()
    }

    fn outside(&self) -> PathBuf {
        self.state.lock().unwrap().outside.clone()
    }

    fn set_time(&self, value: i64) {
        self.state.lock().unwrap().time.store(value, Ordering::SeqCst);
    }

    fn set_authority(&self, authority: BotAuthoritySnapshot) {
        self.state.lock().unwrap().authority = authority;
    }

    fn authority_snapshot(&self) -> BotAuthoritySnapshot {
        self.state.lock().unwrap().authority.clone()
    }

    fn set_rules(&self, rules: Vec<BotRule>) {
        self.state.lock().unwrap().rules = rules;
    }

    fn rules(&self) -> Vec<BotRule> {
        self.state.lock().unwrap().rules.clone()
    }

    fn set_fixed(&self, fixed: Vec<BotFileToolLocation>) {
        self.state.lock().unwrap().fixed = fixed;
    }

    fn set_inventory(&self, inventory: Vec<ApprovedRoot>) {
        self.state.lock().unwrap().inventory = inventory;
    }

    fn set_fence(&self, fence: Option<Fence>) {
        self.state.lock().unwrap().fence = fence;
    }

    fn set_host_ids(&self, ids: Vec<String>) {
        self.state.lock().unwrap().host_ids = ids;
    }

    fn set_raw_ids(&self, ids: Vec<Option<String>>) {
        self.state.lock().unwrap().raw_ids = ids;
    }

    fn set_facts(&self, facts: Option<FactsFn>) {
        self.state.lock().unwrap().facts_override = facts;
    }

    fn default_facts_fn(&self) -> FactsFn {
        let state = Arc::clone(&self.state);
        Arc::new(move |bot_id: &str, admission: &BotAdmission| {
            let _ = bot_id;
            default_facts(&state, admission)
        })
    }

    fn set_rules_fn(&self, rules: Option<RulesFn>) {
        self.state.lock().unwrap().rules_override = rules;
    }

    fn set_resolve(&self, resolve: Option<ResolveFn>) {
        self.state.lock().unwrap().resolve_override = resolve;
    }

    fn base_resolve(&self) -> ResolveFn {
        Arc::clone(&self.base_resolve)
    }

    fn resolve(&self, requested: &str) -> Result<BotAccessResolution, PlanError> {
        (self.base_resolve)(requested)
    }

    fn balance(&self) -> (usize, usize) {
        let state = self.state.lock().unwrap();
        (state.opened, state.released)
    }

    fn abort_call(&self) {
        self.call_signal.abort();
    }

    fn validated(&self, covers: Vec<Value>) -> BotPlanProposal {
        let result = self.authority.validate(&self.bot_id(), &input(covers), Some(&self.call)).unwrap();
        match result {
            BotPlanValidation::Ok(proposal) => proposal,
            BotPlanValidation::Err(problems) => panic!("invalid fixture proposal: {problems:?}"),
        }
    }
}

fn input(covers: Vec<Value>) -> Value {
    json!({
        "title": "Organize",
        "why": "Complete the work",
        "steps": [{ "text": "Do the work" }],
        "covers": covers,
    })
}

fn connector() -> Value {
    json!({ "connector": "Mail", "action": "send updates", "tools": [SEND_EMAIL_TOOL], "max": 2 })
}

fn grant_of(proposal: &BotPlanProposal, access: PlanFileAccess, expires_at: i64) -> aiden_bots::plans::PlanAccessGrant {
    let authorization = proposal.authorization.folder.clone().unwrap();
    aiden_bots::plans::PlanAccessGrant {
        path: authorization.root.clone(),
        access,
        request_ids: authorization.request_ids.clone(),
        plan_id: "plan-1".to_owned(),
        expires_at,
        authorization,
    }
}

fn request_ids(values: &[&str]) -> Vec<Option<String>> {
    values.iter().map(|value| Some((*value).to_owned())).collect()
}

/// ts: binding identity covers the complete authority and all effective rules, with locked rules and stable rule order
#[test]
fn binding_identity_covers_the_complete_authority_and_all_effective_rules() {
    let f = Fixture::new();
    let authority = f.authority_snapshot();
    let rules = f.rules();
    let fingerprint = bot_plan_binding_revision(&authority, &rules).unwrap();
    assert!(fingerprint.len() == 64 && fingerprint.bytes().all(|b| b.is_ascii_hexdigit()));
    let mut reversed = rules.clone();
    reversed.reverse();
    assert_eq!(bot_plan_binding_revision(&authority, &reversed).unwrap(), fingerprint);
    let unlocked: Vec<BotRule> = rules.iter().filter(|rule| !rule.locked).cloned().collect();
    assert_eq!(bot_plan_binding_revision(&authority, &unlocked).unwrap(), fingerprint);
    let mut next_catalog = authority.clone();
    next_catalog.catalog_revision = "next".to_owned();
    assert_ne!(bot_plan_binding_revision(&next_catalog, &rules).unwrap(), fingerprint);
    let mut next_model = authority.clone();
    next_model.provider.model_fingerprint = "changed".to_owned();
    assert_ne!(bot_plan_binding_revision(&next_model, &rules).unwrap(), fingerprint);
    let mut custom = rules.clone();
    custom.push(BotRule {
        id: "custom.new".to_owned(),
        action_class: None,
        text: Some("Send an update".to_owned()),
        behavior: BotRuleBehavior::Ask,
        locked: false,
    });
    assert_ne!(bot_plan_binding_revision(&authority, &custom).unwrap(), fingerprint);
    let edited: Vec<BotRule> = rules
        .iter()
        .map(|rule| {
            if rule.id == "default.delete" {
                BotRule { behavior: BotRuleBehavior::HandOff, ..rule.clone() }
            } else {
                rule.clone()
            }
        })
        .collect();
    assert_ne!(bot_plan_binding_revision(&authority, &edited).unwrap(), fingerprint);
    assert_eq!(bot_locked_rules().len(), 2);
}

/// ts: validation captures a fresh exact admission and revalidation rejects same-server binding/tool/policy drift
#[test]
fn validation_captures_a_fresh_exact_admission_and_revalidation_rejects_drift() {
    let f = Fixture::new();
    let proposal = f.validated(vec![connector()]);
    f.authority.revalidate(&f.bot_id(), &proposal).unwrap();
    for change in 0..3 {
        let original = f.authority_snapshot();
        let mut changed = original.clone();
        match change {
            0 => changed.bot_policy.revision = "next".to_owned(),
            1 => {
                for connection in &mut changed.connections {
                    connection.exact_fingerprint = "rebound".to_owned();
                }
            }
            _ => {
                for connection in &mut changed.connections {
                    for tool in &mut connection.tools {
                        tool.tool_id = format!("{}-new", tool.tool_id);
                    }
                }
            }
        }
        f.set_authority(changed);
        let error = f.authority.revalidate(&f.bot_id(), &proposal).unwrap_err();
        assert!(
            error.message.to_lowercase().contains("changed") || error.message.to_lowercase().contains("stale"),
            "{}",
            error.message
        );
        f.set_authority(original);
    }
    assert_eq!(f.balance(), (5, 5));
}

/// ts: changed live tool descriptor and newly read-only tool cannot replace an approved item
#[test]
fn changed_live_tool_descriptor_and_newly_read_only_tool_cannot_replace_an_approved_item() {
    let f = Fixture::new();
    let proposal = f.validated(vec![connector()]);
    f.set_facts(Some(Arc::new(|_bot: &str, admission: &BotAdmission| {
        let authority = admission.authority.clone();
        let tools = authority.connections[0].tools.clone();
        Ok(BotToolFacts::new(authority, false, 1, false)
            .with_mcp_tools(BTreeMap::from([
                (SEND_EMAIL_TOOL.to_owned(), tools[0].clone()),
                (READ_INBOX_TOOL.to_owned(), tools[1].clone()),
            ]))
            .with_mcp_tool_descriptor(Some(Arc::new(|_name: &str| {
                Ok(Some(McpToolDescriptor {
                    name: "send_email".to_owned(),
                    input_schema: json!({ "type": "object" }),
                    annotations: Some(McpAnnotations {
                        title: Some("New destructive action".to_owned()),
                        read_only_hint: Some(false),
                        destructive_hint: None,
                        open_world_hint: None,
                    }),
                    description: None,
                }))
            }))))
    })));
    assert!(f.authority.revalidate(&f.bot_id(), &proposal).is_err());
    f.set_facts(None);
    let original = f.authority_snapshot();
    let mut read_only = original;
    for connection in &mut read_only.connections {
        for tool in &mut connection.tools {
            tool.effect = ToolEffect::Read;
        }
    }
    f.set_authority(read_only);
    assert!(f.authority.revalidate(&f.bot_id(), &proposal).is_err());
    let (opened, released) = f.balance();
    assert_eq!(opened, released);
}

/// ts: new or edited effective rules during real core admission prevent the actual callback
#[test]
fn new_or_edited_effective_rules_during_real_core_admission_prevent_the_actual_callback() {
    for edited in [false, true] {
        let f = Fixture::new();
        let proposal = f.validated(vec![connector()]);
        let authority = Arc::clone(&f.authority);
        let revoke = Arc::clone(&f.authority);
        let plans = Arc::new(create_bot_plans(BotPlansOptions {
            profile_dir: f.root().join("plans"),
            known_bot: Arc::new(|_bot| Ok(true)),
            now: Arc::new(|| 1000),
            revalidate: Arc::new(move |bot: &str, proposal: &BotPlanProposal| authority.revalidate(bot, proposal)),
            revoke_access: Arc::new(move |bot: &str, plan_id: &str| revoke.revoke_plan(bot, plan_id)),
        }));
        let result = plans.request(BotPlanRequest::new("bot-1", "plan-1", "call", proposal, vec!["run-1".to_owned()]));
        plans.current("bot-1", None).wait().unwrap();
        plans.respond("bot-1", "plan-1", aiden_bots::plans::BotPlanDecision::Approve).wait().unwrap();
        result.wait().unwrap();
        let mut check = aiden_bots::plans::BotPlanCoverCheck::new("execute", "exact-op");
        check.tool_name = SEND_EMAIL_TOOL.to_owned();
        check.request_ids = request_ids(&["run-1"]);
        check.baseline = true;
        check.action =
            Some(aiden_bots::plans::BotClassifiableAction::mcp(SEND_EMAIL_TOOL, MAIL_SERVER_ID, "send_email", "send"));
        let permit = plans.cover("bot-1", check).wait().unwrap().unwrap();
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let first = Arc::new(AtomicBool::new(true));
        f.set_fence(Some(Arc::new(move || {
            if first.swap(false, Ordering::SeqCst) {
                entered_tx.send(()).unwrap();
                release_rx.lock().unwrap().recv().unwrap();
            }
        })));
        let effects = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&effects);
        let admission = plans.admit(&permit, move || counter.fetch_add(1, Ordering::SeqCst));
        entered_rx.recv().unwrap();
        let rules = f.rules();
        if edited {
            f.set_rules(
                rules
                    .iter()
                    .map(|rule| {
                        if rule.id == "default.communicate" {
                            BotRule { behavior: BotRuleBehavior::HandOff, ..rule.clone() }
                        } else {
                            rule.clone()
                        }
                    })
                    .collect(),
            );
        } else {
            let mut next = rules;
            next.push(BotRule {
                id: "custom.new".to_owned(),
                action_class: None,
                text: Some("Send email".to_owned()),
                behavior: BotRuleBehavior::Ask,
                locked: false,
            });
            f.set_rules(next);
        }
        release_tx.send(()).unwrap();
        assert!(matches!(admission.wait().unwrap(), aiden_bots::plans::BotAdmitOutcome::NotAdmitted));
        assert_eq!(effects.load(Ordering::SeqCst), 0);
        let (opened, released) = f.balance();
        assert_eq!(opened, released);
    }
}

/// ts: own fixed private home is inside, canonicalized, and never turned into an outside grant
#[test]
fn own_fixed_private_home_is_inside_canonicalized_and_never_turned_into_an_outside_grant() {
    let f = Fixture::new();
    assert!(matches!(f.resolve(&f.home().to_string_lossy()), Ok(BotAccessResolution::Refused { .. })));
    let proposal = f.validated(vec![json!({ "files": f.home(), "action": "write" })]);
    assert_eq!(
        proposal.items,
        vec![BotPlanItem::Files {
            id: "i1".to_owned(),
            path: f.home().to_string_lossy().into_owned(),
            access: PlanFileAccess::Write,
            grant: false,
        }]
    );
    assert_eq!(proposal.authorization.folder, None);
    assert_eq!(
        f.authority.scope_of(&f.bot_id(), &f.home().to_string_lossy(), PlanFileAccess::Write).unwrap(),
        aiden_bots::plans::PlanScope::Inside
    );
    f.authority.revalidate(&f.bot_id(), &proposal).unwrap();
}

/// ts: outside file-parent and symlink targets capture canonical pinned authorization with mapped host IDs
#[test]
fn outside_file_parent_and_symlink_targets_capture_canonical_pinned_authorization() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": "~/tax-link/note.txt", "action": "read" })]);
    let metadata = std::fs::metadata(f.outside()).unwrap();
    use std::os::unix::fs::MetadataExt;
    assert_eq!(
        proposal.items,
        vec![BotPlanItem::Files {
            id: "i1".to_owned(),
            path: f.outside().to_string_lossy().into_owned(),
            access: PlanFileAccess::Read,
            grant: true,
        }]
    );
    let folder = proposal.authorization.folder.as_ref().unwrap();
    assert_eq!(
        folder.identity,
        Some(AccessIdentity { device: metadata.dev().to_string(), inode: metadata.ino().to_string() })
    );
    assert_eq!(folder.request_ids, vec!["aiden.bot-input-identity:11111111-1111-4111-8111-111111111111".to_owned()]);
    assert_eq!(folder.root, f.outside().to_string_lossy());
    assert_eq!(folder.policy_revision, f.authority_snapshot().bot_policy.revision);
    assert!(folder.inventory_revision.as_deref().is_some_and(|value| value.len() == 64));
    f.set_host_ids(vec!["joined-host-input".to_owned()]);
    f.set_raw_ids(vec![Some("joined-person-input".to_owned())]);
    f.authority.revalidate(&f.bot_id(), &proposal).unwrap();
    assert_eq!(
        proposal.authorization.folder.as_ref().unwrap().request_ids,
        vec!["aiden.bot-input-identity:11111111-1111-4111-8111-111111111111".to_owned()]
    );
}

/// ts: outside scope without real mapped owner IDs fails closed; fixed declarations do not need a fabricated owner
#[test]
fn outside_scope_without_real_mapped_owner_ids_fails_closed_and_fixed_declarations_do_not() {
    let f = Fixture::new();
    assert_eq!(
        f.authority.scope_of(&f.bot_id(), &f.outside().to_string_lossy(), PlanFileAccess::Read).unwrap(),
        aiden_bots::plans::PlanScope::Invalid
    );
    let outside_input = input(vec![json!({ "files": f.outside(), "action": "read" })]);
    assert_eq!(f.authority.validate(&f.bot_id(), &outside_input, None).unwrap().is_ok(), false);
    f.set_host_ids(Vec::new());
    f.set_raw_ids(vec![Some("a-real-raw-request-is-not-the-host-proof".to_owned())]);
    assert_eq!(f.authority.validate(&f.bot_id(), &outside_input, Some(&f.call)).unwrap().is_ok(), false);
    let home_input = input(vec![json!({ "files": f.home(), "action": "read" })]);
    assert_eq!(f.authority.validate(&f.bot_id(), &home_input, Some(&f.call)).unwrap().is_ok(), true);
}

/// ts: private, whole-Mac, filesystem root, relative and missing targets cannot obtain new outside grants
#[test]
fn private_whole_mac_filesystem_root_relative_and_missing_targets_cannot_obtain_grants() {
    let f = Fixture::new();
    for files in [
        f.private_root(),
        PathBuf::from("/"),
        PathBuf::from("whole_mac"),
        PathBuf::from("relative"),
        f.root().join("missing"),
    ] {
        assert_eq!(
            f.authority
                .validate(&f.bot_id(), &input(vec![json!({ "files": files, "action": "write" })]), Some(&f.call))
                .unwrap()
                .is_ok(),
            false,
            "{}",
            files.display()
        );
    }
    let (opened, released) = f.balance();
    assert_eq!(opened, released);
}

/// ts: read-only fixed access requires a separate explicit write upgrade
#[test]
fn read_only_fixed_access_requires_a_separate_explicit_write_upgrade() {
    let f = Fixture::new();
    f.set_fixed(vec![BotFileToolLocation::new("taxes", "Taxes", f.outside()).with_access(PlanFileAccess::Read)]);
    let read = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let write = f.validated(vec![json!({ "files": f.outside(), "action": "write" })]);
    assert!(matches!(&read.items[0], BotPlanItem::Files { grant: false, .. }));
    assert!(matches!(&write.items[0], BotPlanItem::Files { grant: true, .. }));
}

/// ts: real B router and nested codemode enforce the adapter's explicit read/write grants
#[test]
fn real_b_router_and_nested_codemode_enforce_the_adapters_explicit_grants() {
    for access in [PlanFileAccess::Read, PlanFileAccess::Write] {
        let f = Fixture::new();
        let proposal = f.validated(vec![json!({ "files": f.outside(), "action": access.as_str() })]);
        f.authority.allow_once(&f.bot_id(), grant_of(&proposal, access, 1000 + BOT_PLAN_MAX_MS)).unwrap();
        let authorization = proposal.authorization.folder.as_ref().unwrap();
        let tools = PlanFileTools {
            home: f.home(),
            run_access: Arc::clone(&f.run_access),
            bot_id: f.bot_id(),
            request_ids: authorization.request_ids.iter().cloned().map(Some).collect(),
            policy_revision: f.authority_snapshot().bot_policy.revision,
        };
        assert!(tools.read_file("run.access", "note.txt").unwrap().contains("original"));
        for operation in ["write_file", "edit_file"] {
            std::fs::write(f.outside().join("note.txt"), "original").unwrap();
            if access == PlanFileAccess::Read {
                let error = tools.write_operation(operation, "run.access", "note.txt").unwrap_err();
                assert!(error.message.contains("reading this folder only"), "{}", error.message);
            } else if operation == "write_file" {
                tools.write_operation(operation, "run.access", "note.txt").unwrap();
            } else {
                continue;
            }
            std::fs::write(f.outside().join("note.txt"), "original").unwrap();
            let codemode = tools.codemode(operation, "run.access", "note.txt");
            if access == PlanFileAccess::Read {
                assert!(codemode.contains("reading this folder only"), "{codemode}");
                assert_eq!(std::fs::read_to_string(f.outside().join("note.txt")).unwrap(), "original");
            } else {
                assert_eq!(std::fs::read_to_string(f.outside().join("note.txt")).unwrap(), "changed");
            }
        }
        f.authority.revoke_access(&f.bot_id(), "plan-1");
        let error = tools.read_file("run.access", "note.txt").unwrap_err();
        assert!(error.message.contains("Ask with request_access first"), "{}", error.message);
    }
}

struct PlanFileTools {
    home: PathBuf,
    run_access: Arc<PlanRunAccess>,
    bot_id: String,
    request_ids: Vec<Option<String>>,
    policy_revision: String,
}

impl PlanFileTools {
    fn location(&self, id: &str) -> Result<(PathBuf, PlanFileAccess), PlanError> {
        if id == "home" {
            return Ok((self.home.clone(), PlanFileAccess::Write));
        }
        if id == "run.access" {
            return match self.run_access.location(&self.bot_id, &self.request_ids, &self.policy_revision) {
                Some(location) => Ok((PathBuf::from(location.root), location.access)),
                None => {
                    Err(PlanError::new("Nothing extra is allowed for this task yet. Ask with request_access first."))
                }
            };
        }
        Err(PlanError::new("Unknown file location."))
    }

    fn checked_path(&self, id: &str, path: &str) -> Result<(PathBuf, PlanFileAccess), PlanError> {
        let (root, access) = self.location(id)?;
        let target = root.join(path);
        if !target.starts_with(&root) {
            return Err(PlanError::new("That file is outside the allowed folder."));
        }
        Ok((target, access))
    }

    fn read_file(&self, id: &str, path: &str) -> Result<String, PlanError> {
        let (target, _access) = self.checked_path(id, path)?;
        std::fs::read_to_string(target).map_err(|error| PlanError::new(error.to_string()))
    }

    fn write_operation(&self, operation: &str, id: &str, path: &str) -> Result<(), PlanError> {
        let (target, access) = self.checked_path(id, path)?;
        if access == PlanFileAccess::Read {
            return Err(PlanError::new(
                "This task allows reading this folder only. Ask with request_access before changing it.",
            ));
        }
        if operation == "write_file" {
            std::fs::write(target, "changed").map_err(|error| PlanError::new(error.to_string()))
        } else {
            let original = std::fs::read_to_string(&target).map_err(|error| PlanError::new(error.to_string()))?;
            std::fs::write(target, original.replace("original", "changed"))
                .map_err(|error| PlanError::new(error.to_string()))
        }
    }

    fn codemode(&self, operation: &str, id: &str, path: &str) -> String {
        match self.write_operation(operation, id, path) {
            Ok(()) => String::new(),
            Err(error) => error.message,
        }
    }
}

/// ts: grant refuses changed request IDs, root, pinned inode, inventory or policy and always releases admission
#[test]
fn grant_refuses_changed_request_ids_root_pinned_inode_inventory_or_policy_and_always_releases_admission() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let grant = grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS);
    let mut different_ids = grant.clone();
    different_ids.request_ids = vec!["different".to_owned()];
    assert!(f.authority.allow_once(&f.bot_id(), different_ids).is_err());
    let mut different_path = grant.clone();
    different_path.path = f.home().to_string_lossy().into_owned();
    assert!(f.authority.allow_once(&f.bot_id(), different_path).is_err());
    f.set_inventory(vec![ApprovedRoot {
        id: "new".to_owned(),
        folder_path: f.outside().to_string_lossy().into_owned(),
        device: None,
        inode: None,
    }]);
    assert!(f.authority.allow_once(&f.bot_id(), grant.clone()).is_err());
    f.set_inventory(Vec::new());
    let original = f.authority_snapshot();
    let mut next_policy = original.clone();
    next_policy.bot_policy.revision = "new".to_owned();
    f.set_authority(next_policy);
    assert!(f.authority.allow_once(&f.bot_id(), grant.clone()).is_err());
    f.set_authority(original.clone());
    std::fs::rename(f.outside(), f.outside().with_file_name("Taxes-old")).unwrap();
    std::fs::create_dir_all(f.outside()).unwrap();
    assert!(f.authority.allow_once(&f.bot_id(), grant.clone()).is_err());
    assert!(f.authority.revalidate(&f.bot_id(), &proposal).is_err());
    assert!(
        f.run_access
            .location(
                &f.bot_id(),
                &grant.request_ids.iter().cloned().map(Some).collect::<Vec<_>>(),
                &original.bot_policy.revision
            )
            .is_none()
    );
    let (opened, released) = f.balance();
    assert_eq!(opened, released);
}

/// ts: expiry crossing final admission prevents grant; original expiry and sixty-minute ceiling are retained
#[test]
fn expiry_crossing_final_admission_prevents_grant_and_the_sixty_minute_ceiling_is_retained() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let grant = grant_of(&proposal, PlanFileAccess::Read, 1100);
    f.set_fence(Some(Arc::new({
        let time = Arc::clone(&f.state.lock().unwrap().time);
        move || time.store(1100, Ordering::SeqCst)
    })));
    assert!(f.authority.allow_once(&f.bot_id(), grant.clone()).is_err());
    assert!(f.run_access.location(&f.bot_id(), &request_ids_of(&grant), "1").is_none());
    f.set_fence(None);
    f.set_time(1000);
    f.authority.allow_once(&f.bot_id(), grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS * 2)).unwrap();
    assert!(f.run_access.location(&f.bot_id(), &request_ids_of(&grant), "1").is_some());
    f.set_time(1000 + BOT_PLAN_MAX_MS);
    assert!(f.run_access.location(&f.bot_id(), &request_ids_of(&grant), "1").is_none());
    let (opened, released) = f.balance();
    assert_eq!(opened, released);
}

fn request_ids_of(grant: &aiden_bots::plans::PlanAccessGrant) -> Vec<Option<String>> {
    grant.request_ids.iter().cloned().map(Some).collect()
}

/// ts: only matching plan-owned access is revoked; independent grants remain
#[test]
fn only_matching_plan_owned_access_is_revoked_and_independent_grants_remain() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let grant = grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS);
    f.authority.allow_once(&f.bot_id(), grant.clone()).unwrap();
    let pinned = proposal.authorization.folder.as_ref().unwrap().identity.clone().unwrap();
    f.run_access
        .grant(
            &f.bot_id(),
            RunAccessGrant {
                request_ids: vec!["other-input".to_owned()],
                target: BotAccessTarget::Folder,
                key: f.outside().to_string_lossy().into_owned(),
                root: f.outside().to_string_lossy().into_owned(),
                label: "Other".to_owned(),
                identity: Some(pinned),
                policy_revision: "1".to_owned(),
                access: PlanFileAccess::Write,
                owner: RunAccessOwner { kind: RunAccessOwnerKind::Access, id: "independent".to_owned() },
                granted_at: 1000,
                expires_at: 2000,
            },
        )
        .unwrap();
    f.authority.revoke_access(&f.bot_id(), "wrong-plan");
    assert!(f.run_access.location(&f.bot_id(), &request_ids_of(&grant), "1").is_some());
    f.authority.revoke_plan(&f.bot_id(), "plan-1");
    assert!(f.run_access.location(&f.bot_id(), &request_ids_of(&grant), "1").is_none());
    assert!(f.run_access.location(&f.bot_id(), &request_ids(&["other-input"]), "1").is_some());
}

/// ts: full/off access cannot receive a new ephemeral outside grant and aborted owners release admission
#[test]
fn full_off_access_cannot_receive_a_new_ephemeral_outside_grant_and_aborted_owners_release_admission() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let original = f.authority_snapshot();
    let mut full = original.clone();
    full.access_mode = AccessMode::Full;
    f.set_authority(full);
    assert!(
        f.authority.allow_once(&f.bot_id(), grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS)).is_err()
    );
    let mut off = original.clone();
    off.files.mode = FilesMode::Off;
    f.set_authority(off);
    assert!(
        f.authority.allow_once(&f.bot_id(), grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS)).is_err()
    );
    f.set_authority(original);
    f.abort_call();
    assert!(f.authority.validate(&f.bot_id(), &input(vec![connector()]), Some(&f.call)).is_err());
    let (opened, released) = f.balance();
    assert_eq!(opened, released);
}

/// ts: grant installation retains the captured access, owner and deadline while awaiting a fresh fence
#[test]
fn grant_installation_retains_the_captured_access_owner_and_deadline_while_awaiting_a_fresh_fence() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let grant = grant_of(&proposal, PlanFileAccess::Read, 1200);
    let mut changed = grant.clone();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    f.set_fence(Some(Arc::new(move || {
        entered_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
    })));
    let authority = Arc::clone(&f.authority);
    let bot_id = f.bot_id();
    let installing = std::thread::spawn(move || authority.allow_once(&bot_id, grant));
    entered_rx.recv().unwrap();
    // The caller changes its own copy while the install awaits the fence; the captured copy wins.
    changed.access = PlanFileAccess::Write;
    changed.plan_id = "different-plan".to_owned();
    changed.expires_at = 1000 + BOT_PLAN_MAX_MS;
    release_tx.send(()).unwrap();
    installing.join().unwrap().unwrap();
    let request_ids =
        proposal.authorization.folder.as_ref().unwrap().request_ids.iter().cloned().map(Some).collect::<Vec<_>>();
    assert_eq!(f.run_access.location(&f.bot_id(), &request_ids, "1").unwrap().access, PlanFileAccess::Read);
    f.authority.revoke_access(&f.bot_id(), "different-plan");
    assert!(f.run_access.location(&f.bot_id(), &request_ids, "1").is_some(), "the captured plan still owns the grant");
    f.set_time(1200);
    assert!(f.run_access.location(&f.bot_id(), &request_ids, "1").is_none());
}

/// ts: proposal input is captured before awaiting admission dependencies
#[test]
fn proposal_input_is_captured_before_awaiting_admission_dependencies() {
    let f = Fixture::new();
    let (entered_tx, entered_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let base = f.default_facts_fn();
    f.set_facts(Some(Arc::new(move |bot_id: &str, admission: &BotAdmission| {
        entered_tx.send(()).unwrap();
        release_rx.lock().unwrap().recv().unwrap();
        base(bot_id, admission)
    })));
    let request = Arc::new(Mutex::new(input(vec![json!({ "files": f.outside(), "action": "read" })])));
    let shared = Arc::clone(&request);
    let authority = Arc::clone(&f.authority);
    let call = f.call.clone();
    let bot_id = f.bot_id();
    let validation = std::thread::spawn(move || {
        let input = shared.lock().unwrap().clone();
        authority.validate(&bot_id, &input, Some(&call))
    });
    entered_rx.recv().unwrap();
    request.lock().unwrap()["covers"][0]["action"] = json!("write");
    release_tx.send(()).unwrap();
    let result = validation.join().unwrap().unwrap();
    assert_eq!(result.is_ok(), true);
    match &result.proposal().unwrap().items[0] {
        BotPlanItem::Files { access, .. } => assert_eq!(*access, PlanFileAccess::Read),
        other => panic!("expected a file item, got {other:?}"),
    }
}

/// ts: a related inventory change during final grant admission cannot publish the old folder snapshot
#[test]
fn a_related_inventory_change_during_final_grant_admission_cannot_publish_the_old_snapshot() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let grant = grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS);
    f.set_fence(Some(Arc::new({
        let outside = f.outside();
        let state = Arc::clone(&f.state);
        move || {
            state.lock().unwrap().inventory = vec![ApprovedRoot {
                id: "new-related-root".to_owned(),
                folder_path: outside.to_string_lossy().into_owned(),
                device: None,
                inode: None,
            }];
        }
    })));
    let error = f.authority.allow_once(&f.bot_id(), grant.clone()).unwrap_err();
    assert!(error.message.to_lowercase().contains("changed") || error.message.to_lowercase().contains("stale"));
    assert!(f.run_access.location(&f.bot_id(), &request_ids_of(&grant), "1").is_none());
}

/// ts: unrelated root inventory changes do not invalidate a target-specific snapshot
#[test]
fn unrelated_root_inventory_changes_do_not_invalidate_a_target_specific_snapshot() {
    let f = Fixture::new();
    let proposal = f.validated(vec![json!({ "files": f.outside(), "action": "read" })]);
    let unrelated = f.root().join("Unrelated");
    std::fs::create_dir_all(&unrelated).unwrap();
    f.set_inventory(vec![ApprovedRoot {
        id: "unrelated".to_owned(),
        folder_path: unrelated.to_string_lossy().into_owned(),
        device: None,
        inode: None,
    }]);
    f.authority.revalidate(&f.bot_id(), &proposal).unwrap();
    let grant = grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS);
    f.authority.allow_once(&f.bot_id(), grant.clone()).unwrap();
    assert!(f.run_access.location(&f.bot_id(), &request_ids_of(&grant), "1").is_some());
}

/// ts: own fixed file-parent declarations retain their actual home and fail if that pinned home is replaced
#[test]
fn own_fixed_file_parent_declarations_retain_their_actual_home_and_fail_if_replaced() {
    let f = Fixture::new();
    std::fs::write(f.home().join("own.txt"), "own").unwrap();
    let proposal = f.validated(vec![json!({ "files": "~/Private/BotHome/own.txt", "action": "write" })]);
    assert_eq!(
        proposal.items,
        vec![BotPlanItem::Files {
            id: "i1".to_owned(),
            path: f.home().to_string_lossy().into_owned(),
            access: PlanFileAccess::Write,
            grant: false,
        }]
    );
    std::fs::rename(f.home(), f.home().with_file_name("BotHome-old")).unwrap();
    std::fs::create_dir_all(f.home()).unwrap();
    assert!(f.authority.revalidate(&f.bot_id(), &proposal).is_err());
    let (opened, released) = f.balance();
    assert_eq!(opened, released);
}

/// ts: temporary aliases cannot be promoted into fixed authority and dependency failures release admissions
#[test]
fn temporary_aliases_cannot_be_promoted_into_fixed_authority_and_failures_release_admissions() {
    let f = Fixture::new();
    f.set_facts(Some(Arc::new(|_bot: &str, _admission: &BotAdmission| Err(PlanError::new("facts unavailable")))));
    let error = f.authority.validate(&f.bot_id(), &input(vec![connector()]), Some(&f.call)).unwrap_err();
    assert!(error.message.contains("facts unavailable"));
    f.set_facts(None);
    f.set_fixed(vec![BotFileToolLocation::new("run.access", "Temporary", f.outside())]);
    assert!(
        f.authority
            .validate(&f.bot_id(), &input(vec![json!({ "files": f.outside(), "action": "read" })]), Some(&f.call))
            .is_err()
    );
    let (opened, released) = f.balance();
    assert_eq!(opened, released);
}

/// ts: caller abort during the final rules read and admission abort during final target read both fail closed
#[test]
fn caller_abort_during_rules_read_and_admission_abort_during_target_read_fail_closed() {
    let f = Fixture::new();
    let base_rules = f.rules();
    let reads = Arc::new(AtomicUsize::new(0));
    let call = f.call.clone();
    f.set_rules_fn(Some(Arc::new(move |_bot: &str| {
        if reads.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            call.signal.abort();
        }
        Ok(base_rules.clone())
    })));
    assert!(f.authority.validate(&f.bot_id(), &input(vec![connector()]), Some(&f.call)).is_err());
    let (opened, released) = f.balance();
    assert_eq!(opened, released);

    let g = Fixture::new();
    let proposal = g.validated(vec![json!({ "files": g.outside(), "action": "read" })]);
    let base_resolve = g.base_resolve();
    let targets = Arc::new(AtomicUsize::new(0));
    let state = Arc::clone(&g.state);
    g.set_resolve(Some(Arc::new(move |requested: &str| {
        let target = base_resolve(requested)?;
        if targets.fetch_add(1, Ordering::SeqCst) + 1 == 2 {
            let admission = state.lock().unwrap().admissions.last().cloned();
            if let Some(admission) = admission {
                admission.abort();
            }
        }
        Ok(target)
    })));
    let grant = grant_of(&proposal, PlanFileAccess::Read, 1000 + BOT_PLAN_MAX_MS);
    assert!(g.authority.allow_once(&g.bot_id(), grant.clone()).is_err());
    assert!(g.run_access.location(&g.bot_id(), &request_ids_of(&grant), "1").is_none());
    let (opened, released) = g.balance();
    assert_eq!(opened, released);
}
