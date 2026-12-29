//! port-of: main/services/bot-runtime/bot-access-request-tool.test.ts

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::ToolUpdates;
use aiden_bot_runtime::bot_access_request_tool::{
    BotAccessRequestToolDeps, access_requests_fn, bot_access_request_candidate, bot_saved_location_for_call,
};
use aiden_bot_runtime::bot_access_requests::create_bot_access_requests;
use aiden_bot_runtime::bot_access_target::{BotAccessResolution, BotAccessTargetDeps, resolve_bot_access_target};
use aiden_bot_runtime::bot_run_access::BotRunAccess;
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::tools::{BotToolCall, to_aiden_object, to_serde};
use aiden_bots::issues::service::BotIssueRaise;
use serde_json::{Value, json};

/// ts: invalid params and private/root targets never raise an issue or a card
#[tokio::test]
async fn invalid_params_and_private_root_targets_never_raise_an_issue_or_a_card() {
    let temp = tempfile::tempdir().unwrap();
    let home = std::fs::canonicalize(temp.path()).unwrap();
    let private_root = home.join("Aiden");
    std::fs::create_dir_all(&private_root).unwrap();
    let requests = create_bot_access_requests();
    let raised: Arc<Mutex<Vec<BotIssueRaise>>> = Arc::new(Mutex::new(Vec::new()));
    let raised_sink = Arc::clone(&raised);
    let home_for_resolver = home.clone();
    let private_for_resolver = private_root.clone();
    let target_deps = BotAccessTargetDeps::new(
        move || home_for_resolver.clone(),
        move || vec![private_for_resolver.clone()],
        || Ok(Vec::new()),
    );
    let deps = BotAccessRequestToolDeps {
        requests: access_requests_fn(&requests),
        run_access: BotRunAccess::new(|| 1),
        resolve_target: Arc::new(move |path: String| {
            let deps = target_deps.clone();
            Box::pin(async move { resolve_bot_access_target(&path, &deps).await })
        }),
        current_locations: Arc::new(|| Box::pin(async { Ok(Vec::new()) })),
        bound_locations: Vec::new(),
        policy_revision: Arc::new(|_| Box::pin(async { Ok("rev1".to_owned()) })),
        raise_issue: Arc::new(move |issue| {
            raised_sink.lock().unwrap().push(issue);
            Box::pin(async { Ok(()) })
        }),
        resolve_issue: None,
        now: None,
        folder_offer: None,
    };
    let candidate = bot_access_request_candidate("ada", deps);
    let mut call = BotToolCall::new("call", BotSignal::new());
    call.run_request_ids = Some(Arc::new(|| Ok(vec![Some("r1".to_owned())])));
    for value in [
        json!({ "path": home.to_string_lossy(), "why": " " }),
        json!({ "path": home.to_string_lossy(), "why": "x".repeat(401) }),
        json!({ "path": home.to_string_lossy(), "why": "reason", "authorize": true }),
        json!({ "path": format!("/{}", "é".repeat(2048)), "why": "reason" }),
    ] {
        let tool = candidate.bind.as_ref().unwrap()(call.clone());
        let error =
            tool.execute("call", to_aiden_object(value), CancelSignal::new(), ToolUpdates::new()).await.unwrap_err();
        assert!(!error.0.is_empty());
    }
    let missing = home.join("missing");
    for target in [
        "/".to_owned(),
        "relative".to_owned(),
        private_root.to_string_lossy().into_owned(),
        missing.to_string_lossy().into_owned(),
    ] {
        let tool = candidate.bind.as_ref().unwrap()(call.clone());
        let result = tool
            .execute(
                "call",
                to_aiden_object(json!({ "path": target, "why": "reason" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true), "{target}");
        let _: Option<Value> = None;
    }
    assert!(raised.lock().unwrap().is_empty());
    assert!(requests.pending(None).is_empty());
    let _: Option<PathBuf> = None;
    let _: Option<BotAccessResolution> = None;
}

// ---------------------------------------------------------------------------
// Full request_access tool fixture and cases.
// ---------------------------------------------------------------------------

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use aiden_agent_core::tool::AgentTool;
use aiden_bot_runtime::bot_access_authorization::{
    BotAccessAuthorizer, BotAccessAuthorizerDeps, BotAccessFolderCommitted, create_bot_access_authorizer,
};
use aiden_bot_runtime::bot_access_requests::{
    BotAccessAnswerOutcome, BotAccessAuthorize, BotAccessSettle, answer_outcome_str,
};
use aiden_bot_runtime::bot_file_candidates::{BotFileCandidateInput, BotFileLocationResolver, bot_file_candidates};
use aiden_bot_runtime::bot_run_access::{
    BotRunAccessCurrentCall, BotRunAccessGrant, RunAccessIdentity, RunAccessOwner,
};
use aiden_bot_runtime::contracts::{BOT_ACCESS_REQUEST_MEMO, BotAccessChoice, BotAccessTarget};
use aiden_bot_runtime::error::{BotError, BotResult, now_ms};
use aiden_bot_runtime::tools::{BotToolCandidate, result_text};
use aiden_bots::file_tool_router::{BotFileToolAccess, BotFileToolLocation, PinnedWorkspaceRootIdentity};
use aiden_bots::issues::service::{
    BotIssueDeliveryFunnel, BotIssueDeliveryInput, BotIssueResumeResult, BotIssueService, BotIssueServiceActions,
    BotIssueServiceDeps,
};
use aiden_bots::issues::store::{BotIssueAction, BotIssueKind, BotIssueResolution, BotIssueStore};
use aiden_bots::plans::domain::ApprovedRoot;

const BOT: &str = "ada";

struct SentFunnel;

impl BotIssueDeliveryFunnel for SentFunnel {
    fn deliver(&self, _input: BotIssueDeliveryInput) -> Result<String, String> {
        Ok("sent".to_owned())
    }
}

fn issues_service(private_root: PathBuf) -> BotIssueService {
    BotIssueService::new(BotIssueServiceDeps {
        store: BotIssueStore::new(Arc::new(move || private_root.clone())),
        append_entry: Arc::new(|_, _, _| Ok(())),
        funnel: Arc::new(SentFunnel),
        actions: BotIssueServiceActions {
            allow_folder: None,
            resume_routine: Arc::new(|_, _| Ok(BotIssueResumeResult::Missing)),
            stop_run: Arc::new(|_| Ok(())),
            snooze_stall: Arc::new(|_| {}),
            open_settings: Arc::new(|_, _| {}),
        },
        now: Arc::new(now_ms),
        on_error: None,
    })
}

struct Fixture {
    _dir: tempfile::TempDir,
    home: PathBuf,
    root: PathBuf,
    bot_home: PathBuf,
    private_root: PathBuf,
    requests: aiden_bot_runtime::bot_access_requests::BotAccessRequests,
    run_access: aiden_bot_runtime::bot_run_access::BotRunAccess,
    issues: BotIssueService,
    raised: Arc<std::sync::Mutex<Vec<BotIssueRaise>>>,
    fixed: Arc<std::sync::Mutex<Vec<BotFileToolLocation>>>,
    revision: Arc<std::sync::Mutex<String>>,
    ids: Arc<std::sync::Mutex<Vec<Option<String>>>>,
    scoped: Arc<AtomicBool>,
    hold_after_answer: Arc<AtomicBool>,
    answer_held: Arc<AtomicBool>,
    memos: Arc<std::sync::Mutex<HashMap<String, Value>>>,
    candidate: BotToolCandidate,
    authorizer: BotAccessAuthorizer,
    file_candidates: Vec<BotToolCandidate>,
    next_id: Arc<std::sync::Mutex<u64>>,
    roots: Arc<std::sync::Mutex<Vec<ApprovedRoot>>>,
}

impl Fixture {
    fn new() -> Self {
        Self::with_folder_offer(None)
    }

    fn with_folder_offer(
        folder_offer: Option<
            Arc<
                dyn Fn(
                        &str,
                        &str,
                    )
                        -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<Option<u32>>> + Send>>
                    + Send
                    + Sync,
            >,
        >,
    ) -> Self {
        Self::with_options(folder_offer, None)
    }

    fn with_options(
        folder_offer: Option<
            Arc<
                dyn Fn(
                        &str,
                        &str,
                    )
                        -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<Option<u32>>> + Send>>
                    + Send
                    + Sync,
            >,
        >,
        folder_committed: Option<BotAccessFolderCommitted>,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = std::fs::canonicalize(dir.path()).unwrap();
        let root = home.join("Taxes");
        let bot_home = home.join("BotHome");
        let private_root = home.join("Private");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(&bot_home).unwrap();
        std::fs::create_dir_all(&private_root).unwrap();
        std::fs::write(root.join("report.txt"), "original").unwrap();
        let requests = create_bot_access_requests();
        let run_access = BotRunAccess::new(now_ms);
        let issues = issues_service(private_root.clone());
        let raised: Arc<std::sync::Mutex<Vec<BotIssueRaise>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let fixed: Arc<std::sync::Mutex<Vec<BotFileToolLocation>>> =
            Arc::new(std::sync::Mutex::new(vec![BotFileToolLocation {
                id: "home".to_owned(),
                label: "Bot folder".to_owned(),
                root: bot_home.clone(),
                expected_identity: None,
                access: None,
            }]));
        let bound_locations = fixed.lock().unwrap().clone();
        let revision = Arc::new(std::sync::Mutex::new("rev1".to_owned()));
        let ids: Arc<std::sync::Mutex<Vec<Option<String>>>> =
            Arc::new(std::sync::Mutex::new(vec![Some("r1".to_owned())]));
        let scoped = Arc::new(AtomicBool::new(true));
        let hold_after_answer = Arc::new(AtomicBool::new(false));
        let answer_held = Arc::new(AtomicBool::new(false));
        let roots: Arc<std::sync::Mutex<Vec<ApprovedRoot>>> = Arc::new(std::sync::Mutex::new(Vec::new()));
        let memos: Arc<std::sync::Mutex<HashMap<String, Value>>> = Arc::new(std::sync::Mutex::new(HashMap::new()));

        let home_target = home.clone();
        let private_target = private_root.clone();
        let roots_target = Arc::clone(&roots);
        let target_deps = BotAccessTargetDeps::new(
            move || home_target.clone(),
            move || vec![private_target.clone()],
            move || Ok(roots_target.lock().unwrap().clone()),
        );
        let target_deps = Arc::new(target_deps);
        let resolve_target_resolver = {
            let target_deps = Arc::clone(&target_deps);
            Arc::new(move |requested: String| {
                let target_deps = Arc::clone(&target_deps);
                Box::pin(async move { resolve_bot_access_target(&requested, &target_deps).await })
                    as std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<BotAccessResolution>> + Send>>
            })
        };

        let revision_for_policy = Arc::clone(&revision);
        let policy_revision: aiden_bot_runtime::bot_access_request_tool::BotPolicyRevisionFn = Arc::new(move |_| {
            let revision = revision_for_policy.lock().unwrap().clone();
            Box::pin(async move { Ok(revision) })
        });

        let scoped_for_current = Arc::clone(&scoped);
        let fixed_for_current = Arc::clone(&fixed);
        let current_locations: Arc<
            dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<Vec<BotFileToolLocation>>> + Send>>
                + Send
                + Sync,
        > = Arc::new(move || {
            let scoped = scoped_for_current.load(Ordering::SeqCst);
            let fixed = fixed_for_current.lock().unwrap().clone();
            Box::pin(async move {
                if !scoped {
                    return Err(BotError::new("access changed"));
                }
                Ok(fixed)
            })
        });

        let raised_for_raise = Arc::clone(&raised);
        let issues_for_raise = issues.clone();
        let raise_issue: Arc<
            dyn Fn(BotIssueRaise) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<()>> + Send>>
                + Send
                + Sync,
        > = Arc::new(move |input: BotIssueRaise| {
            raised_for_raise.lock().unwrap().push(input.clone());
            let result = issues_for_raise.raise(&input).map(|_| ()).map_err(BotError::new);
            Box::pin(async move { result })
        });
        let issues_for_resolve = issues.clone();
        let resolve_issue: Arc<
            dyn Fn(
                    &str,
                    &str,
                    BotIssueResolution,
                ) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<()>> + Send>>
                + Send
                + Sync,
        > = Arc::new(move |bot_id: &str, key: &str, resolution: BotIssueResolution| {
            let result = issues_for_resolve.resolve(bot_id, key, resolution).map(|_| ()).map_err(BotError::new);
            Box::pin(async move { result })
        });

        let requests_for_fn = requests.clone();
        let hold_flag = Arc::clone(&hold_after_answer);
        let held_flag = Arc::clone(&answer_held);
        let requests_fn: aiden_bot_runtime::bot_access_request_tool::BotAccessRequestFn = Arc::new(move |input| {
            let requests = requests_for_fn.clone();
            let hold = hold_flag.clone();
            let held = held_flag.clone();
            let signal = input.signal.clone();
            Box::pin(async move {
                let answer = requests.request(input).await;
                if hold.load(Ordering::SeqCst) {
                    held.store(true, Ordering::SeqCst);
                    if let Some(signal) = signal {
                        signal.cancelled().await;
                        return Err(BotError::Aborted(signal.reason_or("The access request was aborted.")));
                    }
                }
                answer
            })
        });

        let candidate = bot_access_request_candidate(
            BOT,
            BotAccessRequestToolDeps {
                requests: requests_fn,
                run_access: run_access.clone(),
                resolve_target: resolve_target_resolver.clone(),
                current_locations,
                bound_locations,
                policy_revision: Arc::clone(&policy_revision),
                raise_issue,
                resolve_issue: Some(resolve_issue),
                now: None,
                folder_offer,
            },
        );

        let authorizer = {
            let now_revision = Arc::clone(&revision);
            let now_scoped = Arc::clone(&scoped);
            let grant_revision = Arc::clone(&revision);
            let grant_scoped = Arc::clone(&scoped);
            let grant_roots = Arc::clone(&roots);
            let grant_fixed = Arc::clone(&fixed);
            let grant_run_access = run_access.clone();
            let resolve_for_auth = Arc::clone(&resolve_target_resolver);
            create_bot_access_authorizer(BotAccessAuthorizerDeps {
                now: Arc::new(now_ms),
                audience_id: "desktop".to_owned(),
                run_access: run_access.clone(),
                resolve_target: resolve_for_auth,
                revalidate: Arc::new(move |_, expected| {
                    let revision = Arc::clone(&now_revision);
                    let scoped = Arc::clone(&now_scoped);
                    Box::pin(async move {
                        if !scoped.load(Ordering::SeqCst) || *revision.lock().unwrap() != expected {
                            Err(aiden_bot_runtime::bot_access_requests::stale_error("policy changed"))
                        } else {
                            Ok(())
                        }
                    })
                }),
                grant_folder: Arc::new(move |input, owner| {
                    let revision = Arc::clone(&grant_revision);
                    let scoped = Arc::clone(&grant_scoped);
                    let roots = Arc::clone(&grant_roots);
                    let fixed = Arc::clone(&grant_fixed);
                    let run_access = grant_run_access.clone();
                    Box::pin(async move {
                        let _ = &run_access;
                        owner()?;
                        if !scoped.load(Ordering::SeqCst) || *revision.lock().unwrap() != input.expected_revision {
                            return Err(BotError::stale("policy changed"));
                        }
                        let root_id = input.root_id.clone().unwrap_or_else(|| "root_taxes".to_owned());
                        roots.lock().unwrap().push(ApprovedRoot {
                            id: root_id.clone(),
                            folder_path: input.folder_path.clone(),
                            device: None,
                            inode: None,
                        });
                        *revision.lock().unwrap() = "rev2".to_owned();
                        let mut current = fixed.lock().unwrap();
                        current.retain(|location| location.root != std::path::Path::new(&input.folder_path));
                        current.push(BotFileToolLocation {
                            id: root_id,
                            label: "Taxes".to_owned(),
                            root: PathBuf::from(&input.folder_path),
                            expected_identity: Some(PinnedWorkspaceRootIdentity {
                                device: input.expected_identity.device.clone(),
                                inode: input.expected_identity.inode.clone(),
                            }),
                            access: None,
                        });
                        Ok("rev2".to_owned())
                    })
                }),
                folder_committed,
                changed: Arc::new(|_| {}),
                capture_decision: None,
            })
        };

        let file_candidates = {
            let run_access_resolver = {
                let run_access = run_access.clone();
                let revision = Arc::clone(&revision);
                let resolver: BotFileLocationResolver = Arc::new(move |call: &BotToolCall| {
                    let run_access = run_access.clone();
                    let revision = revision.lock().unwrap().clone();
                    let ids = call.request_ids();
                    Box::pin(async move {
                        let ids = ids?;
                        Ok(run_access.location(BOT, &ids, &revision))
                    })
                });
                resolver
            };
            let saved_access_resolver: BotFileLocationResolver = {
                let run_access = run_access.clone();
                let policy = Arc::clone(&policy_revision);
                Arc::new(move |call: &BotToolCall| {
                    let run_access = run_access.clone();
                    let policy = Arc::clone(&policy);
                    let call = call.clone();
                    Box::pin(async move { bot_saved_location_for_call(BOT, &run_access, &policy, &call, None).await })
                })
            };
            let input = BotFileCandidateInput::new(false, Arc::new(|_| {}))
                .with_run_access(run_access_resolver)
                .with_saved_access(saved_access_resolver);
            let locations = vec![BotFileToolLocation {
                id: "home".to_owned(),
                label: "Bot folder".to_owned(),
                root: bot_home.clone(),
                expected_identity: None,
                access: None,
            }];
            bot_file_candidates(&locations, input).unwrap()
        };

        Self {
            _dir: dir,
            home,
            root,
            bot_home,
            private_root,
            requests,
            run_access,
            issues,
            raised,
            fixed,
            revision,
            ids,
            scoped,
            hold_after_answer,
            answer_held,
            memos,
            candidate,
            authorizer,
            file_candidates,
            next_id: Arc::new(std::sync::Mutex::new(0)),
            roots,
        }
    }

    fn call(&self, signal: BotSignal) -> BotToolCall {
        let ids = Arc::clone(&self.ids);
        let memos = Arc::clone(&self.memos);
        let memos_read = Arc::clone(&self.memos);
        let signal_check = signal.clone();
        let mut call = BotToolCall::new("call-1", signal);
        call.task_id = Some("task-1".to_owned());
        call.assert_run_active = Some(Arc::new(move || {
            let ids = ids.lock().unwrap();
            if ids.is_empty() {
                return Err(BotError::new("No active input"));
            }
            if signal_check.aborted() {
                return Err(BotError::Aborted(signal_check.reason_or("The operation was aborted.")));
            }
            Ok(())
        }));
        let ids = Arc::clone(&self.ids);
        call.run_request_ids = Some(Arc::new(move || Ok(ids.lock().unwrap().clone())));
        call.read_memo = Some(Arc::new(move |name| Ok(memos_read.lock().unwrap().get(name).cloned())));
        call.memo = Some(Arc::new(move |name, candidate| {
            let mut guard = memos.lock().unwrap();
            Ok(guard.entry(name.to_owned()).or_insert(candidate).clone())
        }));
        call
    }

    fn pending_id(&self) -> String {
        self.requests.pending(None)[0].wait_id.clone()
    }

    fn execute(
        &self,
        value: Value,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<aiden_agent_core::tool::AgentToolResult, aiden_agent_core::tool::ToolFailure>,
                > + Send
                + 'static,
        >,
    > {
        self.execute_with_signal(value, BotSignal::new())
    }

    fn execute_with_signal(
        &self,
        value: Value,
        signal: BotSignal,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<aiden_agent_core::tool::AgentToolResult, aiden_agent_core::tool::ToolFailure>,
                > + Send
                + 'static,
        >,
    > {
        let tool = self.candidate.bind_call(self.call(signal));
        Box::pin(async move {
            tool.execute("call-1", to_aiden_object(value), CancelSignal::new(), ToolUpdates::new()).await
        })
    }

    fn answer_with(
        &self,
        choice: BotAccessChoice,
        authorize: BotAccessAuthorize,
        settle: Option<BotAccessSettle>,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<BotAccessAnswerOutcome>> + Send + 'static>> {
        let requests = self.requests.clone();
        let id = self.pending_id();
        Box::pin(async move { requests.answer(BOT, &id, choice, authorize, settle).await })
    }

    fn answer(
        &self,
        choice: BotAccessChoice,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<BotAccessAnswerOutcome>> + Send + 'static>> {
        self.answer_with(choice, self.authorizer.clone(), None)
    }

    fn answer_ids(
        &self,
        wait_id: &str,
        choice: BotAccessChoice,
        authorize: BotAccessAuthorize,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<BotAccessAnswerOutcome>> + Send + 'static>> {
        let requests = self.requests.clone();
        let wait_id = wait_id.to_owned();
        Box::pin(async move { requests.answer(BOT, &wait_id, choice, authorize, None).await })
    }

    fn file_tool(&self, name: &str) -> Arc<dyn AgentTool> {
        self.file_candidates
            .iter()
            .find(|candidate| candidate.tool.name() == name)
            .unwrap_or_else(|| panic!("missing file tool {name}"))
            .bind_call(self.call(BotSignal::new()))
    }

    fn set_revision(&self, value: &str) {
        *self.revision.lock().unwrap() = value.to_owned();
    }

    fn set_ids(&self, value: &[&str]) {
        *self.ids.lock().unwrap() = value.iter().map(|id| Some((*id).to_owned())).collect();
    }

    fn set_scoped(&self, value: bool) {
        self.scoped.store(value, Ordering::SeqCst);
    }

    fn set_fixed(&self, value: Vec<BotFileToolLocation>) {
        *self.fixed.lock().unwrap() = value;
    }

    fn current_ids(&self) -> Vec<Option<String>> {
        self.ids.lock().unwrap().clone()
    }

    async fn saved_location_for(&self, ids: &[&str], revision: &str) -> BotResult<Option<BotFileToolLocation>> {
        let ids = ids.iter().map(|id| Some((*id).to_owned())).collect::<Vec<_>>();
        self.run_access
            .saved_location(
                BOT,
                &ids,
                revision,
                BotRunAccessCurrentCall { signal: BotSignal::new(), validate: Arc::new(|| Box::pin(async { Ok(()) })) },
            )
            .await
    }
}

fn outcome_of(result: &aiden_agent_core::tool::AgentToolResult) -> Option<String> {
    result
        .details
        .as_ref()
        .and_then(|details| to_serde(details).get("outcome").and_then(Value::as_str).map(str::to_owned))
}

fn details_of(result: &aiden_agent_core::tool::AgentToolResult) -> Value {
    result.details.as_ref().map(to_serde).unwrap_or(Value::Null)
}

use crate::support::wait_until;

/// ts: asks once, authorizes the attempt and the same run can change its folder
#[tokio::test]
async fn asks_once_authorizes_the_attempt_and_the_same_run_can_change_its_folder() {
    let app = Arc::new(Fixture::new());
    let result = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    let id = app.pending_id();
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Once).await.unwrap()), "answered");
    let result = result.await.unwrap().unwrap();
    assert_eq!(details_of(&result), json!({ "target": "folder", "label": "Taxes", "outcome": "once" }));
    app.file_tool("write_file")
        .execute(
            "write",
            to_aiden_object(json!({ "location": "run.access", "path": "report.txt", "content": "changed" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert_eq!(std::fs::read_to_string(app.root.join("report.txt")).unwrap(), "changed");
    let again = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&again).as_deref(), Some("already_allowed"));
    app.run_access.revoke_owner(BOT, RunAccessOwner { kind: "access".to_owned(), id });
    assert!(app.run_access.location(BOT, &app.current_ids(), "rev1").is_none());
    let memos = app.memos.lock().unwrap();
    let entry = memos.get("aiden.access-request").expect("memo");
    let keys: Vec<&str> = entry.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(keys, vec!["requestId"]);
    let _ = BOT_ACCESS_REQUEST_MEMO;
}

/// ts: Always uses the answer's validated publication revision without a second grant
#[tokio::test]
async fn always_uses_the_answers_validated_publication_revision_without_a_second_grant() {
    let app = Arc::new(Fixture::new());
    let result = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Always).await.unwrap()), "answered");
    let result = result.await.unwrap().unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("always"));
    assert_eq!(
        app.run_access.location(BOT, &[Some("r1".to_owned())], "rev2").map(|location| location.root),
        Some(app.root.clone())
    );
    assert_eq!(*app.revision.lock().unwrap(), "rev2");
}

/// ts: Whole Mac offers Allow once only
#[tokio::test]
async fn whole_mac_offers_allow_once_only() {
    let app = Arc::new(Fixture::new());
    let result = tokio::spawn(app.execute(json!({ "path": "whole_mac", "why": "Find the project" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    let pending = app.requests.pending(None);
    assert_eq!(pending[0].choices, vec![BotAccessChoice::NotNow, BotAccessChoice::Once]);
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Once).await.unwrap()), "answered");
    let result = result.await.unwrap().unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("once"));
    assert_eq!(
        app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").map(|location| location.root),
        Some(PathBuf::from("/"))
    );
}

/// ts: unattended routine, Telegram, Bot request/reply and joined runs raise issues without cards
#[tokio::test]
async fn unattended_routine_telegram_bot_request_reply_and_joined_runs_raise_issues_without_cards() {
    for request_ids in [
        vec!["routine:t1:1"],
        vec!["tg:1"],
        vec!["bot:ada:1:00112233-4455-4677-8899-aabbccddeeff"],
        vec!["botreply:00112233-4455-4677-8899-aabbccddeeff"],
        vec!["r1", "tg:1"],
    ] {
        let app = Arc::new(Fixture::new());
        app.set_ids(&request_ids);
        let result = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
        assert_eq!(outcome_of(&result).as_deref(), Some("asked_later"));
        assert!(app.requests.pending(None).is_empty());
        {
            let raised = app.raised.lock().unwrap();
            assert_eq!(raised.len(), 1);
            assert_eq!(raised[0].kind, BotIssueKind::AccessNeeded);
            assert_eq!(raised[0].actions, vec![BotIssueAction::DismissAccess, BotIssueAction::AllowFolder]);
            assert_eq!(raised[0].access.as_ref().unwrap().authorization.policy_revision, "rev1");
        }
        app.raised.lock().unwrap().clear();
        let result = app.execute(json!({ "path": "whole_mac", "why": "Need files" })).await.unwrap();
        assert_eq!(outcome_of(&result).as_deref(), Some("asked_later"));
        {
            let raised = app.raised.lock().unwrap();
            assert_eq!(
                raised[0].actions,
                vec![BotIssueAction::DismissAccess, BotIssueAction::OpenSettings { section: "access".to_owned() }]
            );
            assert_eq!(raised[0].access.as_ref().unwrap().folder_path, None);
        }
    }
}

/// ts: Not now suppresses another card for the same run but does not affect a later run
#[tokio::test]
async fn not_now_suppresses_another_card_for_the_same_run_but_does_not_affect_a_later_run() {
    let app = Arc::new(Fixture::new());
    let first = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::NotNow).await.unwrap()), "answered");
    let first = first.await.unwrap().unwrap();
    assert_eq!(outcome_of(&first).as_deref(), Some("not_now"));
    let again = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&again).as_deref(), Some("declined_earlier"));
    assert!(app.requests.pending(None).is_empty());
    app.set_ids(&["r2"]);
    let next = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::NotNow).await.unwrap()), "answered");
    next.await.unwrap().unwrap();
}

/// ts: an unattended request for a long canonical path persists one bounded deduplicated issue
#[tokio::test]
async fn an_unattended_request_for_a_long_canonical_path_persists_one_bounded_deduplicated_issue() {
    let app = Arc::new(Fixture::new());
    let mut root = app.home.clone();
    for index in 0..6 {
        root = root.join(format!("nested-{index}-{}", "x".repeat(65)));
    }
    std::fs::create_dir_all(&root).unwrap();
    app.set_ids(&["routine:task:1"]);
    for _ in 0..2 {
        let result = app.execute(json!({ "path": root, "why": "Prepare a return" })).await.unwrap();
        assert_eq!(outcome_of(&result).as_deref(), Some("asked_later"));
    }
    assert_eq!(app.issues.list(BOT, true).unwrap().len(), 1);
    assert!(app.requests.pending(None).is_empty());
}

/// ts: independent write authority needs no card; a read grant needs a separate write approval and survives Not now
#[tokio::test]
async fn independent_write_authority_needs_no_card_a_read_grant_needs_a_separate_write_approval_and_survives_not_now() {
    for choice in [BotAccessChoice::Once, BotAccessChoice::NotNow] {
        let app = Arc::new(Fixture::new());
        let stat = std::fs::metadata(&app.root).unwrap();
        let now = now_ms();
        app.run_access
            .grant(
                BOT,
                BotRunAccessGrant {
                    request_ids: vec!["r1".to_owned()],
                    target: BotAccessTarget::Folder,
                    key: app.root.to_string_lossy().into_owned(),
                    root: app.root.to_string_lossy().into_owned(),
                    label: "Taxes".to_owned(),
                    identity: Some(RunAccessIdentity { device: stat.dev().to_string(), inode: stat.ino().to_string() }),
                    policy_revision: "rev1".to_owned(),
                    access: BotFileToolAccess::Read,
                    owner: RunAccessOwner { kind: "plan".to_owned(), id: "plan-1".to_owned() },
                    granted_at: now,
                    expires_at: now + 60_000,
                },
            )
            .unwrap();
        let waiting = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
        wait_until(|| !app.requests.pending(None).is_empty()).await;
        assert_eq!(
            app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").and_then(|location| location.access),
            Some(BotFileToolAccess::Read)
        );
        let error = app
            .file_tool("write_file")
            .execute(
                "w",
                to_aiden_object(json!({ "location": "run.access", "path": "report.txt", "content": "changed" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            )
            .await
            .unwrap_err();
        assert!(error.0.contains("reading this folder only"), "{}", error.0);
        assert_eq!(answer_outcome_str(app.answer(choice).await.unwrap()), "answered");
        waiting.await.unwrap().unwrap();
        let read = app
            .file_tool("read_file")
            .execute(
                "r",
                to_aiden_object(json!({ "location": "run.access", "path": "report.txt" })),
                CancelSignal::new(),
                ToolUpdates::new(),
            )
            .await
            .unwrap();
        assert!(result_text(&read).contains("original"), "{}", result_text(&read));
        if choice == BotAccessChoice::Once {
            app.run_access.revoke_owner(BOT, RunAccessOwner { kind: "plan".to_owned(), id: "plan-1".to_owned() });
            app.file_tool("write_file")
                .execute(
                    "w",
                    to_aiden_object(json!({ "location": "run.access", "path": "report.txt", "content": "changed" })),
                    CancelSignal::new(),
                    ToolUpdates::new(),
                )
                .await
                .unwrap();
            assert_eq!(std::fs::read_to_string(app.root.join("report.txt")).unwrap(), "changed");
        } else {
            assert_eq!(
                app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").and_then(|location| location.access),
                Some(BotFileToolAccess::Read)
            );
            let error = app
                .file_tool("edit_file")
                .execute(
                    "e",
                    to_aiden_object(json!({
                        "location": "run.access",
                        "path": "report.txt",
                        "old_string": "original",
                        "new_string": "changed",
                    })),
                    CancelSignal::new(),
                    ToolUpdates::new(),
                )
                .await
                .unwrap_err();
            assert!(error.0.contains("reading this folder only"), "{}", error.0);
        }
    }
    let app = Arc::new(Fixture::new());
    app.set_fixed(vec![BotFileToolLocation {
        id: "taxes".to_owned(),
        label: "Taxes".to_owned(),
        root: app.root.clone(),
        expected_identity: None,
        access: None,
    }]);
    let result = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("already_allowed"));
    assert!(app.requests.pending(None).is_empty());
}

/// ts: known stale policy or inode withdraws without declining and a new attempt can approve
#[tokio::test]
async fn known_stale_policy_or_inode_withdraws_without_declining_and_a_new_attempt_can_approve() {
    for race in ["policy", "inode", "off", "unattended"] {
        for choice in [BotAccessChoice::Once, BotAccessChoice::Always, BotAccessChoice::NotNow] {
            let app = Arc::new(Fixture::new());
            let waiting = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
            wait_until(|| !app.requests.pending(None).is_empty()).await;
            let old_id = app.pending_id();
            match race {
                "policy" => app.set_revision("rev-changed"),
                "inode" => {
                    let old = app.root.with_file_name("Taxes-old");
                    std::fs::rename(&app.root, &old).unwrap();
                    std::fs::create_dir(&app.root).unwrap();
                }
                "off" => app.set_scoped(false),
                "unattended" => app.set_ids(&["r1", "routine:task:1"]),
                _ => {}
            }
            let error = app.answer(choice).await.unwrap_err();
            assert!(error.is_stale(), "{race} {choice:?}: {}", error.message());
            let outcome = waiting.await.unwrap().unwrap();
            assert_eq!(outcome_of(&outcome).as_deref(), Some("access_changed"));
            assert!(app.requests.pending(None).is_empty());
            assert!(!app.run_access.declined(BOT, &[Some("r1".to_owned())], &app.root.to_string_lossy()));
            assert!(app.run_access.location(BOT, &[Some("r1".to_owned())], &app.revision.lock().unwrap()).is_none());
            app.set_scoped(true);
            app.set_ids(&["r1"]);
            let fresh = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
            wait_until(|| !app.requests.pending(None).is_empty()).await;
            assert_ne!(app.pending_id(), old_id);
            assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Once).await.unwrap()), "answered");
            fresh.await.unwrap().unwrap();
            assert_eq!(
                app.run_access.location(BOT, &[Some("r1".to_owned())], &app.revision.lock().unwrap()).map(|l| l.root),
                Some(app.root.clone())
            );
        }
    }
}

/// ts: arbitrary fresh fixed authority is future-only for tools bound earlier
#[tokio::test]
async fn arbitrary_fresh_fixed_authority_is_future_only_for_tools_bound_earlier() {
    let app = Arc::new(Fixture::new());
    let read = app.file_tool("read_file");
    app.set_revision("saved-policy");
    app.set_fixed(vec![BotFileToolLocation {
        id: "new-fixed-root".to_owned(),
        label: "Taxes".to_owned(),
        root: app.root.clone(),
        expected_identity: None,
        access: None,
    }]);
    let result = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("already_allowed"));
    assert!(result_text(&result).contains("new task"), "{}", result_text(&result));
    let error = read
        .execute(
            "read",
            to_aiden_object(json!({ "location": "run.saved", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(error.0.contains("Ask with request_access first"), "{}", error.0);
    assert!(app.run_access.location(BOT, &[Some("r1".to_owned())], "saved-policy").is_none());
    assert!(app.saved_location_for(&["r1"], "saved-policy").await.unwrap().is_none());
    assert!(app.requests.pending(None).is_empty());
}

/// ts: person-approved fixed access settles the matching unattended issue without reviving its old run
#[tokio::test]
async fn person_approved_fixed_access_settles_the_matching_unattended_issue_without_reviving_its_old_run() {
    let app = Arc::new(Fixture::new());
    app.set_ids(&["routine:t1:1"]);
    let first = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&first).as_deref(), Some("asked_later"));
    let old = app.issues.list(BOT, true).unwrap().remove(0);
    app.set_revision("saved-policy");
    app.set_fixed(vec![BotFileToolLocation {
        id: "taxes".to_owned(),
        label: "Taxes".to_owned(),
        root: app.root.clone(),
        expected_identity: None,
        access: None,
    }]);
    app.set_ids(&["r2"]);
    let result = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("already_allowed"));
    assert!(app.issues.list(BOT, true).unwrap().is_empty());
    let settled = app.issues.list(BOT, false).unwrap().into_iter().find(|issue| issue.id == old.id).unwrap();
    assert_eq!(settled.resolution, Some(BotIssueResolution::Fixed));
    assert!(app.run_access.location(BOT, &[Some("routine:t1:1".to_owned())], "saved-policy").is_none());
    assert!(app.run_access.location(BOT, &[Some("r2".to_owned())], "saved-policy").is_none());
    assert!(app.saved_location_for(&["r2"], "saved-policy").await.unwrap().is_none());
}

/// ts: a newly fixed unattended folder stays future-only in the original task
#[tokio::test]
async fn a_newly_fixed_unattended_folder_stays_future_only_in_the_original_task() {
    let app = Arc::new(Fixture::new());
    app.set_ids(&["routine:t1:1"]);
    let first = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&first).as_deref(), Some("asked_later"));
    app.set_revision("saved-policy");
    app.set_fixed(vec![BotFileToolLocation {
        id: "taxes".to_owned(),
        label: "Taxes".to_owned(),
        root: app.root.clone(),
        expected_identity: None,
        access: None,
    }]);
    let result = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert!(app.run_access.location(BOT, &[Some("routine:t1:1".to_owned())], "saved-policy").is_none());
    let text = result_text(&result);
    assert!(text.contains("next task") || text.contains("future tasks"), "{text}");
    assert!(app.requests.pending(None).is_empty());
}

/// ts: redundant fixed access preserves the person's distinct Once folder
#[tokio::test]
async fn redundant_fixed_access_preserves_the_persons_distinct_once_folder() {
    let app = Arc::new(Fixture::new());
    app.set_fixed(vec![BotFileToolLocation {
        id: "taxes".to_owned(),
        label: "Taxes".to_owned(),
        root: app.root.clone(),
        expected_identity: None,
        access: None,
    }]);
    let other = app.home.join("Other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("other.txt"), "still temporary").unwrap();
    let waiting = tokio::spawn(app.execute(json!({ "path": other, "why": "Use another folder" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Once).await.unwrap()), "answered");
    waiting.await.unwrap().unwrap();
    assert_eq!(
        app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").map(|location| location.root),
        Some(other.clone())
    );
    let result = app.execute(json!({ "path": app.root, "why": "Prepare a return" })).await.unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("already_allowed"));
    assert_eq!(
        app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").map(|location| location.root),
        Some(other)
    );
    let read = app
        .file_tool("read_file")
        .execute(
            "read-other",
            to_aiden_object(json!({ "location": "run.access", "path": "other.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert!(result_text(&read).contains("still temporary"));
}

/// ts: historical publication acknowledgement is not a new decline or a claim that access still exists
#[tokio::test]
async fn historical_publication_acknowledgement_is_not_a_new_decline_or_a_claim_that_access_still_exists() {
    let app = Arc::new(Fixture::new());
    let waiting = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    let id = app.pending_id();
    let authorize: BotAccessAuthorize = Arc::new(|_, _| {
        Box::pin(async {
            Ok(Some(aiden_bot_runtime::bot_access_requests::BotAccessAuthorizationReceipt {
                saved_for_future: Some(true),
                ..Default::default()
            }))
        })
    });
    let requests = app.requests.clone();
    let outcome = requests.answer(BOT, &id, BotAccessChoice::NotNow, authorize, None).await.unwrap();
    assert_eq!(answer_outcome_str(outcome), "saved_for_future");
    let result = waiting.await.unwrap().unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("always"));
    let text = result_text(&result);
    assert!(
        text.contains("records that earlier approval")
            && text.contains("does not grant temporary access or restore removed access"),
        "{text}"
    );
    assert!(!app.run_access.declined(BOT, &[Some("r1".to_owned())], &app.root.to_string_lossy()));
    assert!(app.saved_location_for(&["r1"], "rev1").await.unwrap().is_none());
}

/// ts: a bound saved-file read retries a transient inner policy read without asking again
#[tokio::test]
async fn a_bound_saved_file_read_retries_a_transient_inner_policy_read_without_asking_again() {
    let app = Arc::new(Fixture::new());
    let waiting = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Always).await.unwrap()), "answered");
    waiting.await.unwrap().unwrap();
    let reads = Arc::new(AtomicUsize::new(0));
    let revision = Arc::clone(&app.revision);
    let policy: aiden_bot_runtime::bot_access_request_tool::BotPolicyRevisionFn = Arc::new(move |_| {
        let reads = Arc::clone(&reads);
        let read_number = reads.fetch_add(1, Ordering::SeqCst) + 1;
        if read_number == 2 {
            return Box::pin(async { Err(BotError::new("policy store temporarily unreadable")) });
        }
        let revision = revision.lock().unwrap().clone();
        Box::pin(async move { Ok(revision) })
    });
    let run_access = app.run_access.clone();
    let saved_policy = Arc::clone(&policy);
    let candidates = bot_file_candidates(
        &[BotFileToolLocation {
            id: "home".to_owned(),
            label: "Bot folder".to_owned(),
            root: app.bot_home.clone(),
            expected_identity: None,
            access: None,
        }],
        BotFileCandidateInput::new(false, Arc::new(|_| {})).with_saved_access(Arc::new(move |call: &BotToolCall| {
            let run_access = run_access.clone();
            let policy = Arc::clone(&saved_policy);
            let call = call.clone();
            Box::pin(async move { bot_saved_location_for_call(BOT, &run_access, &policy, &call, None).await })
        })),
    )
    .unwrap();
    let mut call = BotToolCall::new("saved-read", BotSignal::new());
    call.run_request_ids = Some(Arc::new(|| Ok(vec![Some("r1".to_owned())])));
    call.assert_run_active = Some(Arc::new(|| Ok(())));
    let read = candidates.iter().find(|candidate| candidate.tool.name() == "read_file").unwrap().bind_call(call);
    let error = read
        .execute(
            "first",
            to_aiden_object(json!({ "location": "run.saved", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(error.0.contains("policy store temporarily unreadable"), "{}", error.0);
    let result = read
        .execute(
            "retry",
            to_aiden_object(json!({ "location": "run.saved", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert!(result_text(&result).contains("original"));
    assert!(app.requests.pending(None).is_empty(), "the retry uses the original publication, not another consent card");
}

/// ts: current file-call validation refuses a formerly attended publication after unattended input joins
#[tokio::test]
async fn current_file_call_validation_refuses_a_formerly_attended_publication_after_unattended_input_joins() {
    let app = Arc::new(Fixture::new());
    let waiting = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Always).await.unwrap()), "answered");
    waiting.await.unwrap().unwrap();
    let read = app.file_tool("read_file");
    let own = read
        .execute(
            "own",
            to_aiden_object(json!({ "location": "run.saved", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert!(result_text(&own).contains("original"));
    app.set_ids(&["r1", "routine:joined:1"]);
    let error = read
        .execute(
            "unattended",
            to_aiden_object(json!({ "location": "run.saved", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(error.0.contains("Ask with request_access first"), "{}", error.0);
}

/// ts: an originally bound fixed ID stays usable only while that exact location remains authorized
#[tokio::test]
async fn an_originally_bound_fixed_id_stays_usable_only_while_that_exact_location_remains_authorized() {
    let app = Arc::new(Fixture::new());
    std::fs::write(app.bot_home.join("own.txt"), "own fixed").unwrap();
    let result = app.execute(json!({ "path": app.bot_home, "why": "Use my folder" })).await.unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("already_allowed"));
    assert!(result_text(&result).contains("home"), "{}", result_text(&result));
    let read = app
        .file_tool("read_file")
        .execute(
            "fixed",
            to_aiden_object(json!({ "location": "home", "path": "own.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert!(result_text(&read).contains("own fixed"));
    assert!(app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").is_none());
    app.set_fixed(Vec::new());
    let stale = tokio::spawn(app.execute(json!({ "path": app.bot_home, "why": "Use my folder again" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::NotNow).await.unwrap()), "answered");
    let stale = stale.await.unwrap().unwrap();
    assert_eq!(outcome_of(&stale).as_deref(), Some("not_now"), "an old bound ID alone cannot prove current access");
}

/// ts: unreadable history after publication withdraws a Not now tap without decline or false tool claims
#[tokio::test]
async fn unreadable_history_after_publication_withdraws_a_not_now_tap_without_decline_or_false_tool_claims() {
    let app = Arc::new(Fixture::new());
    let revision = Arc::new(std::sync::Mutex::new("rev1".to_owned()));
    let readable = Arc::new(AtomicBool::new(true));
    let records: Arc<std::sync::Mutex<Vec<aiden_bots::folder_grant_journal::BotFolderGrantRecord>>> =
        Arc::new(std::sync::Mutex::new(Vec::new()));
    let publications = Arc::new(AtomicUsize::new(0));
    let readable_committed = Arc::clone(&readable);
    let records_committed = Arc::clone(&records);
    let folder_committed: BotAccessFolderCommitted = Arc::new(move |bot_id, operation_id| {
        let readable = Arc::clone(&readable_committed);
        let records = Arc::clone(&records_committed);
        Box::pin(async move {
            if !readable.load(Ordering::SeqCst) {
                return Err(BotError::JournalRead("journal could not be read".to_owned()));
            }
            Ok(records.lock().unwrap().iter().any(|record| {
                record.state == "committed"
                    && record.input.bot_id == bot_id
                    && record.input.operation_id == operation_id
            }))
        })
    });
    let revision_revalidate = Arc::clone(&revision);
    let loads = Arc::new(AtomicUsize::new(0));
    let loads_owner = Arc::clone(&loads);
    let mut prompt = app.requests.pending(None);
    let _ = &mut prompt;
    let home = app.home.clone();
    let private_root = app.private_root.clone();
    let records_grant = Arc::clone(&records);
    let readable_grant = Arc::clone(&readable);
    let revision_grant = Arc::clone(&revision);
    let publications_c = Arc::clone(&publications);
    let authorize = create_bot_access_authorizer(BotAccessAuthorizerDeps {
        now: Arc::new(now_ms),
        audience_id: "desktop".to_owned(),
        run_access: app.run_access.clone(),
        capture_decision: None,
        revalidate: Arc::new(move |_, expected| {
            let revision = Arc::clone(&revision_revalidate);
            let loads = Arc::clone(&loads_owner);
            Box::pin(async move {
                loads.fetch_add(1, Ordering::SeqCst);
                if *revision.lock().unwrap() != expected {
                    Err(aiden_bot_runtime::bot_access_requests::stale_error("policy changed after publication"))
                } else {
                    Ok(())
                }
            })
        }),
        resolve_target: Arc::new(move |requested| {
            let home = home.clone();
            let private_root = private_root.clone();
            Box::pin(async move {
                let deps =
                    BotAccessTargetDeps::new(move || home.clone(), move || vec![private_root.clone()], || Ok(vec![]));
                resolve_bot_access_target(&requested, &deps).await
            })
        }),
        grant_folder: Arc::new(move |input, owner| {
            let records = Arc::clone(&records_grant);
            let readable = Arc::clone(&readable_grant);
            let revision = Arc::clone(&revision_grant);
            let publications = Arc::clone(&publications_c);
            Box::pin(async move {
                owner()?;
                publications.fetch_add(1, Ordering::SeqCst);
                records.lock().unwrap().push(aiden_bots::folder_grant_journal::BotFolderGrantRecord {
                    input,
                    root_id: "taxes".to_owned(),
                    owns_root: true,
                    state: "committed".to_owned(),
                    option_id: Some("option".to_owned()),
                    result_revision: Some("rev2".to_owned()),
                });
                *revision.lock().unwrap() = "rev2".to_owned();
                readable.store(false, Ordering::SeqCst);
                Err(BotError::new("publication receipt unavailable"))
            })
        }),
        folder_committed: Some(folder_committed),
        changed: Arc::new(|_| {}),
    });
    let waiting = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    let id = app.pending_id();
    let error = app.requests.answer(BOT, &id, BotAccessChoice::Always, authorize.clone(), None).await.unwrap_err();
    assert!(error.message().contains("journal could not be read"), "{}", error.message());
    assert_eq!(app.requests.pending(None)[0].wait_id, id);
    let error = app.requests.answer(BOT, &id, BotAccessChoice::NotNow, authorize, None).await.unwrap_err();
    assert!(error.is_stale());
    let result = waiting.await.unwrap().unwrap();
    assert_eq!(outcome_of(&result).as_deref(), Some("access_changed"));
    let text = result_text(&result).to_ascii_lowercase();
    assert!(!text.contains("nothing was allowed or declined"), "{text}");
    assert!(app.requests.pending(None).is_empty());
    assert!(!app.run_access.declined(BOT, &[Some("r1".to_owned())], &app.root.to_string_lossy()));
    assert!(app.run_access.location(BOT, &[Some("r1".to_owned())], "rev2").is_none());
    assert!(app.saved_location_for(&["r1"], "rev2").await.unwrap().is_none());
    readable.store(true, Ordering::SeqCst);
    assert_eq!(records.lock().unwrap()[0].state, "committed");
    assert_eq!(publications.load(Ordering::SeqCst), 1);
    let _ = (&app.roots, &app.private_root, &app.next_id);
}

/// ts: person Allow once ${target} refuses bound file calls after ${joined} joins
#[tokio::test]
async fn person_allow_once_target_refuses_bound_file_calls_after_joined_joins() {
    for target in ["folder", "whole_mac"] {
        for joined in ["routine:joined:1", "bot:joined:1", "botreply:joined:1", "tg:joined:1"] {
            let app = Arc::new(Fixture::new());
            let read = app.file_tool("read_file");
            let path = if target == "whole_mac" { "whole_mac" } else { app.root.to_str().unwrap() };
            let waiting = tokio::spawn(app.execute(json!({ "path": path, "why": "Read my report" })));
            wait_until(|| !app.requests.pending(None).is_empty()).await;
            assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Once).await.unwrap()), "answered");
            waiting.await.unwrap().unwrap();
            let mut file = json!({ "location": "run.access", "path": "report.txt" });
            if target == "whole_mac" {
                file["path"] = json!(app.root.join("report.txt").to_string_lossy().trim_start_matches('/'));
            }
            app.set_ids(&["r1", "person-steer"]);
            let result = read
                .execute("person", to_aiden_object(file.clone()), CancelSignal::new(), ToolUpdates::new())
                .await
                .unwrap();
            assert!(result_text(&result).contains("original"));
            app.set_ids(&["r1", joined]);
            let error = read
                .execute("unattended", to_aiden_object(file), CancelSignal::new(), ToolUpdates::new())
                .await
                .unwrap_err();
            assert!(error.0.contains("Ask with request_access first"), "{target} {joined}: {}", error.0);
        }
    }
}

/// ts: a person-approved plan-owned grant remains usable by a bound Bot-input file call
#[tokio::test]
async fn a_person_approved_plan_owned_grant_remains_usable_by_a_bound_bot_input_file_call() {
    let app = Arc::new(Fixture::new());
    let stat = std::fs::metadata(&app.root).unwrap();
    app.set_ids(&["bot:approved-plan:1"]);
    let now = now_ms();
    app.run_access
        .grant(
            BOT,
            BotRunAccessGrant {
                request_ids: vec!["bot:approved-plan:1".to_owned()],
                target: BotAccessTarget::Folder,
                key: app.root.to_string_lossy().into_owned(),
                root: app.root.to_string_lossy().into_owned(),
                label: "Taxes".to_owned(),
                identity: Some(RunAccessIdentity { device: stat.dev().to_string(), inode: stat.ino().to_string() }),
                policy_revision: "rev1".to_owned(),
                access: BotFileToolAccess::Read,
                owner: RunAccessOwner { kind: "plan".to_owned(), id: "approved-plan".to_owned() },
                granted_at: now,
                expires_at: now + 60_000,
            },
        )
        .unwrap();
    let read = app
        .file_tool("read_file")
        .execute(
            "plan",
            to_aiden_object(json!({ "location": "run.access", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    assert!(result_text(&read).contains("original"));
    let write_err = app
        .file_tool("write_file")
        .execute(
            "plan-write",
            to_aiden_object(json!({ "location": "run.access", "path": "report.txt", "content": "changed" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(write_err.0.to_ascii_lowercase().contains("allows reading this folder only"), "{}", write_err.0);
    app.run_access.revoke_owner(BOT, RunAccessOwner { kind: "plan".to_owned(), id: "approved-plan".to_owned() });
    let revoked = app
        .file_tool("read_file")
        .execute(
            "revoked",
            to_aiden_object(json!({ "location": "run.access", "path": "report.txt" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(revoked.0.contains("Ask with request_access first"), "{}", revoked.0);
}

/// ts: the real request tool settles ${choice} under ${failure} history failure with the correct decline state
#[tokio::test]
async fn the_real_request_tool_settles_choice_under_failure_history_failure_with_the_correct_decline_state() {
    for failure in ["EIO", "schema"] {
        for choice in [BotAccessChoice::Once, BotAccessChoice::NotNow] {
            let failure_s = failure.to_owned();
            let folder_committed: BotAccessFolderCommitted = Arc::new(move |_, _| {
                let failure = failure_s.clone();
                Box::pin(async move {
                    if failure == "EIO" {
                        Err(BotError::JournalRead("disk unavailable".to_owned()))
                    } else {
                        Err(BotError::JournalRepair("bad schema".to_owned()))
                    }
                })
            });
            let app = Arc::new(Fixture::with_options(None, Some(folder_committed)));
            let waiting = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
            wait_until(|| !app.requests.pending(None).is_empty()).await;
            assert_eq!(answer_outcome_str(app.answer(choice).await.unwrap()), "answered");
            let result = waiting.await.unwrap().unwrap();
            assert_eq!(
                outcome_of(&result).as_deref(),
                Some(if choice == BotAccessChoice::Once { "once" } else { "not_now" })
            );
            assert_eq!(
                app.run_access.declined(BOT, &[Some("r1".to_owned())], &app.root.to_string_lossy()),
                choice == BotAccessChoice::NotNow
            );
            assert_eq!(
                app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").map(|location| location.root),
                (choice == BotAccessChoice::Once).then(|| app.root.clone())
            );
            assert!(app.requests.pending(None).is_empty());
        }
    }
}

/// ts: D: an eligible fourth folder card copies the count and its private receipt hint reaches only tool output
#[tokio::test]
async fn d_an_eligible_fourth_folder_card_copies_the_count_and_its_private_receipt_hint_reaches_only_tool_output() {
    let offer: Arc<
        dyn Fn(&str, &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<Option<u32>>> + Send>>
            + Send
            + Sync,
    > = Arc::new(|_, _| Box::pin(async { Ok(Some(3)) }));
    let app = Arc::new(Fixture::with_folder_offer(Some(offer)));
    let result = tokio::spawn(app.execute(json!({ "path": app.root, "why": "Prepare a return" })));
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    let pending = app.requests.pending(None);
    assert_eq!(pending[0].approval_count, Some(3));
    assert!(!pending[0].to_value().as_object().unwrap().contains_key("authorizationFingerprint"));
    let settle: BotAccessSettle = Arc::new(|_, _, _| {
        Box::pin(async {
            Ok(Some(aiden_bot_runtime::bot_access_requests::BotAccessAuthorizationReceipt {
                hint: Some("Aiden note: folder hint".to_owned()),
                ..Default::default()
            }))
        })
    });
    assert_eq!(
        answer_outcome_str(app.answer_with(BotAccessChoice::Once, app.authorizer.clone(), Some(settle)).await.unwrap()),
        "answered"
    );
    let result = result.await.unwrap().unwrap();
    assert_eq!(details_of(&result), json!({ "target": "folder", "label": "Taxes", "outcome": "once" }));
    let hint_parts = result
        .content
        .iter()
        .filter(|part| match part {
            aiden_pi_ai::Content::Text(text) => text.text.contains("Aiden note: folder hint"),
            _ => false,
        })
        .count();
    assert_eq!(hint_parts, 1);
}

/// ts: D: Home and Whole Mac never query a folder offer or display a repeat-approval count
#[tokio::test]
async fn d_home_and_whole_mac_never_query_a_folder_offer_or_display_a_repeat_approval_count() {
    let offers = Arc::new(AtomicUsize::new(0));
    let offers_c = Arc::clone(&offers);
    let offer: Arc<
        dyn Fn(&str, &str) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<Option<u32>>> + Send>>
            + Send
            + Sync,
    > = Arc::new(move |_, _| {
        offers_c.fetch_add(1, Ordering::SeqCst);
        Box::pin(async { Ok(Some(3)) })
    });
    let app = Arc::new(Fixture::with_folder_offer(Some(offer)));
    for requested in [app.home.to_string_lossy().into_owned(), "whole_mac".to_owned()] {
        let result = tokio::spawn(app.execute(json!({ "path": requested, "why": "Read this" })));
        wait_until(|| !app.requests.pending(None).is_empty()).await;
        let card = app.requests.pending(None).remove(0);
        assert_eq!(card.approval_count, None);
        assert_eq!(card.choices, vec![BotAccessChoice::NotNow, BotAccessChoice::Once]);
        assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::NotNow).await.unwrap()), "answered");
        result.await.unwrap().unwrap();
    }
    assert_eq!(offers.load(Ordering::SeqCst), 0);
}

use aiden_agent_core::tool::{AgentToolResult, SpecTool};
use aiden_bot_runtime::bot_extension::bot_script_may_call;
use aiden_bot_runtime::durable_harness::{SubmitInput, TOOL_RESULT_ENTRY_KIND};
use aiden_bot_runtime::tools::BotToolReplay;
use aiden_bots::file_tool_router::{BotFileToolRouterOptions, build_bot_file_tools};

use crate::support::{
    FauxModels, faux_call, faux_config, faux_text, faux_tool_use, host_for, no_authorize, open_memory_harness,
    registry_with,
};

fn submission_status(
    conversation: &aiden_bot_runtime::durable_harness::DurableConversation,
    request_id: &str,
) -> String {
    conversation.submission_by_request(request_id).unwrap().map(|record| record.status).unwrap_or_default()
}

/// ts: real harness cannot call request_access from nested codemode
#[tokio::test]
async fn real_harness_cannot_call_request_access_from_nested_codemode() {
    struct TestCodemodeHost {
        tools: Vec<Arc<dyn AgentTool>>,
    }
    impl aiden_agent_runtime::codemode::PiCodemodeHost for TestCodemodeHost {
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
            Box::pin(async move {
                let message = bot_script_may_call(&name).err().unwrap_or_else(|| format!("Unknown tool: {name}"));
                aiden_agent_runtime::codemode::CodemodeToolOutcome {
                    result: AgentToolResult::text(message),
                    is_error: true,
                }
            })
        }
    }
    let app = Arc::new(Fixture::new());
    let specs = build_bot_file_tools(BotFileToolRouterOptions {
        default_location: BotFileToolLocation {
            id: "home".to_owned(),
            label: "Bot folder".to_owned(),
            root: app.bot_home.clone(),
            expected_identity: None,
            access: None,
        },
        additional_locations: Vec::new(),
        late_location: None,
        late_locations: Vec::new(),
        protected_roots: None,
        temporary_private_roots: None,
        on_write: None,
        reads: aiden_tools::foreground::ReadScope::default(),
    })
    .unwrap();
    let read: Arc<dyn AgentTool> = Arc::new(SpecTool(specs[0].clone()));
    let scriptable: Vec<Arc<dyn AgentTool>> = vec![Arc::clone(&read)]
        .into_iter()
        .filter(|tool| bot_script_may_call(tool.name()).is_ok())
        .filter(|tool| aiden_agent_runtime::codemode::is_pi_codemode_callable(tool.as_ref()))
        .collect();
    let codemode =
        aiden_agent_runtime::codemode::create_pi_codemode_tool(Arc::new(TestCodemodeHost { tools: scriptable }));
    let codemode_candidate = BotToolCandidate::new(codemode, Some(BotToolReplay::Safe));
    let read_candidate = BotToolCandidate::new(read, Some(BotToolReplay::Safe));
    let faux = FauxModels::new(vec![
        faux_tool_use(vec![faux_call(
            "call-code",
            "codemode",
            json!({ "code": format!("return await tools.request_access({});", json!({ "path": app.root, "why": "reason" })) }),
        )]),
        faux_text("done"),
    ]);
    let (harness, root) =
        open_memory_harness(faux, registry_with(vec![app.candidate.clone(), read_candidate, codemode_candidate]));
    let handle = root.submit(SubmitInput::input("try").with_request_id("r1")).await.unwrap();
    assert_eq!(handle.wait().await.unwrap().status, "done");
    let entries = root.context(None).unwrap().entries;
    let result = entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .find(|message| message.get("toolName").and_then(Value::as_str) == Some("codemode"))
        .expect("codemode result");
    let text = serde_json::to_string(&result).unwrap().to_ascii_lowercase();
    assert!(
        (text.contains("request_access")
            && (text.contains("not") || text.contains("unknown") || text.contains("function")))
            || ((text.contains("not") || text.contains("unknown")) && text.contains("request_access")),
        "{text}"
    );
    assert!(app.requests.pending(None).is_empty());
    assert!(app.raised.lock().unwrap().is_empty());
    harness.close().await.unwrap();
}

/// ts: Allow once then quit before durable result commit requires a fresh decision on real Resume
#[tokio::test]
async fn allow_once_then_quit_before_durable_result_commit_requires_a_fresh_decision_on_real_resume() {
    let app = Arc::new(Fixture::new());
    let profile = app.home.join("profile");
    let candidate = app.candidate.clone();
    let before_faux = FauxModels::new(vec![faux_tool_use(vec![faux_call(
        "call-request",
        "request_access",
        json!({ "path": app.root, "why": "reason" }),
    )])]);
    let before_host = host_for(&profile, before_faux, Arc::new(move |_| registry_with(vec![candidate.clone()])), None);
    let before = before_host.open(BOT).await.unwrap();
    before.conversation.configure(faux_config()).unwrap();
    app.hold_after_answer.store(true, Ordering::SeqCst);
    before.conversation.submit(SubmitInput::input("request").with_request_id("r1")).await.unwrap();
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    let old_id = app.pending_id();
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Once).await.unwrap()), "answered");
    wait_until(|| app.answer_held.load(Ordering::SeqCst)).await;
    assert_eq!(
        app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").map(|location| location.root),
        Some(app.root.clone())
    );
    before_host.shutdown().await.unwrap();
    app.run_access.clear_all();
    app.hold_after_answer.store(false, Ordering::SeqCst);
    assert!(app.requests.pending(None).is_empty());
    let candidate = app.candidate.clone();
    let after_faux = FauxModels::new(vec![faux_text("done")]);
    let after_host = host_for(&profile, after_faux, Arc::new(move |_| registry_with(vec![candidate.clone()])), None);
    let after = after_host.open(BOT).await.unwrap();
    let inspection = after.harness.inspect().unwrap();
    assert_eq!(inspection.interrupted_submissions.len(), 1);
    after.harness.resume().await.unwrap();
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    let id = app.pending_id();
    assert_ne!(id, old_id);
    assert_eq!(
        answer_outcome_str(app.answer_ids(&old_id, BotAccessChoice::Once, no_authorize()).await.unwrap()),
        "not_waiting"
    );
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::NotNow).await.unwrap()), "answered");
    wait_until(|| submission_status(&after.conversation, "r1") == "done").await;
    assert!(app.run_access.location(BOT, &[Some("r1".to_owned())], "rev1").is_none());
    after_host.shutdown().await.unwrap();
}

/// ts: real harness keeps own Always A reachable after its task settles and Once B, without queued inheritance
#[tokio::test]
async fn real_harness_keeps_own_always_a_reachable_after_its_task_settles_and_once_b_without_queued_inheritance() {
    let app = Arc::new(Fixture::new());
    let other = app.home.join("Other");
    std::fs::create_dir(&other).unwrap();
    std::fs::write(other.join("b.txt"), "temporary B").unwrap();
    let step = |id: &str, name: &str, args: Value| faux_tool_use(vec![faux_call(id, name, args)]);
    let faux = FauxModels::new(vec![
        step("call-1", "request_access", json!({ "path": app.root, "why": "Always A" })),
        step("call-2", "request_access", json!({ "path": other, "why": "Once B" })),
        step("call-3", "request_access", json!({ "path": app.root, "why": "Use A again" })),
        step("call-4", "read_file", json!({ "location": "run.saved", "path": "report.txt" })),
        step("call-5", "read_file", json!({ "location": "run.access", "path": "b.txt" })),
        faux_text("first done"),
        step("call-7", "read_file", json!({ "location": "run.saved", "path": "report.txt" })),
        step("call-8", "read_file", json!({ "location": "run.access", "path": "b.txt" })),
        faux_text("queued done"),
    ]);
    let mut tools = vec![app.candidate.clone()];
    tools.extend(app.file_candidates.iter().map(|candidate| {
        let mut candidate = candidate.clone();
        candidate.replay = Some(BotToolReplay::Safe);
        candidate
    }));
    let (harness, root) = open_memory_harness(faux, registry_with(tools));
    let first = root.submit(SubmitInput::input("work").with_request_id("r1")).await.unwrap();
    wait_until(|| !app.requests.pending(None).is_empty()).await;
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Always).await.unwrap()), "answered");
    wait_until(|| app.requests.pending(None).first().is_some_and(|card| card.label == "Other")).await;
    let earlier: Vec<String> = root
        .context(None)
        .unwrap()
        .entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .map(|model| serde_json::to_string(&model).unwrap())
        .collect();
    assert!(
        earlier.iter().any(|text| text.contains("It stays allowed from your next task")),
        "the original request_access task committed before the later calls"
    );
    let queued =
        root.submit(SubmitInput::input("next").with_request_id("queued").with_when_busy("followUp")).await.unwrap();
    assert_eq!(answer_outcome_str(app.answer(BotAccessChoice::Once).await.unwrap()), "answered");
    assert_eq!(first.wait().await.unwrap().status, "done");
    assert_eq!(queued.wait().await.unwrap().status, "done");
    let results: Vec<String> = root
        .context(None)
        .unwrap()
        .entries
        .iter()
        .filter(|entry| entry.kind == TOOL_RESULT_ENTRY_KIND)
        .filter_map(|entry| entry.model.first().cloned())
        .map(|model| serde_json::to_string(&model).unwrap())
        .collect();
    assert_eq!(
        results.iter().filter(|result| result.contains("original")).count(),
        1,
        "saved A is read once only by its owning run: {results:?}"
    );
    assert_eq!(
        results.iter().filter(|result| result.contains("temporary B")).count(),
        1,
        "Once B remains usable independently"
    );
    assert_eq!(
        results.iter().filter(|result| result.contains("Ask with request_access first")).count(),
        2,
        "neither alias transfers to queued work"
    );
    assert!(
        results.iter().any(|result| result.contains("run.saved") && result.contains("run.access")),
        "request names the usable saved alias and preserves Once"
    );
    assert!(app.requests.pending(None).is_empty());
    app.run_access.clear_all();
    harness.close().await.unwrap();
}
