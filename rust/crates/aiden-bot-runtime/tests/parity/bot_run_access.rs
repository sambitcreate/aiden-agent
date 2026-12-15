//! port-of: main/services/bot-runtime/bot-run-access.test.ts

use std::collections::VecDeque;
use std::future::Future;
use std::os::unix::fs::MetadataExt as _;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::ToolUpdates;
use aiden_bot_runtime::bot_file_candidates::{BotFileCandidateInput, bot_file_candidates};
use aiden_bot_runtime::bot_run_access::{
    BotRunAccess, BotRunAccessCurrentCall, BotRunAccessGrant, BotRunAccessOwner, RunAccessIdentity, RunAccessOwner,
    bot_run_ended,
};
use aiden_bot_runtime::contracts::{BOT_RUN_ACCESS_MAX_AGE_MS, BotAccessTarget};
use aiden_bot_runtime::durable_harness::{
    DurableAgentConfig, DurableExtension, DurableHarness, DurableHarnessOptions, DurableModelProvider, DurableModelRef,
    DurableModelRequest, DurableRegistry, SqliteDurableStorage, SubmitInput, TOOL_RESULT_ENTRY_KIND, ToolReplay,
};
use aiden_bot_runtime::error::{BotError, BotSignal};
use aiden_bot_runtime::tool_adapter::{AdaptOptions, AdaptedAgentTool, AdaptedAgentToolResult, adapt_aiden_tool};
use aiden_bot_runtime::tools::{BotToolCall, BotToolCandidate, to_aiden_object};
use aiden_bots::file_tool_router::{BotFileToolAccess, BotFileToolLocation};
use aiden_pi_ai::types::{AssistantMessage, Content, StopReason, TextContent, ToolCall, Usage};
use serde_json::{Value, json};
use tokio::sync::Notify;

fn base_grant() -> BotRunAccessGrant {
    BotRunAccessGrant {
        request_ids: vec!["r1".to_owned()],
        target: BotAccessTarget::Folder,
        key: "/Taxes".to_owned(),
        root: "/Taxes".to_owned(),
        label: "Taxes".to_owned(),
        identity: Some(RunAccessIdentity { device: "1".to_owned(), inode: "2".to_owned() }),
        policy_revision: "rev1".to_owned(),
        access: BotFileToolAccess::Write,
        owner: RunAccessOwner { kind: "access".to_owned(), id: "wait1".to_owned() },
        expires_at: 9_000_000,
        granted_at: 1,
    }
}

fn ids(list: &[&str]) -> Vec<Option<String>> {
    list.iter().map(|s| Some((*s).to_owned())).collect()
}

struct FauxModels(Mutex<VecDeque<AssistantMessage>>);
impl DurableModelProvider for FauxModels {
    fn generate(
        &self,
        _request: DurableModelRequest,
        _signal: BotSignal,
    ) -> Pin<Box<dyn Future<Output = Result<AssistantMessage, String>> + Send>> {
        let msg = self.0.lock().unwrap().pop_front().unwrap_or_else(|| faux_text(""));
        Box::pin(async move { Ok(msg) })
    }
}

fn faux_msg(content: Vec<Content>, stop_reason: StopReason) -> AssistantMessage {
    AssistantMessage {
        content,
        api: "faux".to_owned(),
        provider: "faux".to_owned(),
        model: "faux".to_owned(),
        response_model: None,
        response_id: None,
        provider_thinking_level: None,
        thinking_level: None,
        diagnostics: None,
        usage: Usage::default(),
        stop_reason,
        deferred: None,
        error_message: None,
        raw_stop_reason: None,
        end_turn: None,
        timestamp: 0.0,
        duration_ms: None,
    }
}

fn faux_text(text: &str) -> AssistantMessage {
    faux_msg(vec![Content::Text(TextContent { text: text.to_owned(), text_signature: None })], StopReason::Stop)
}

fn faux_tool_call(id: &str, name: &str, args: Value) -> Content {
    let mut obj = aiden_json::Object::new();
    if let Some(map) = args.as_object() {
        for (k, v) in map {
            obj.insert(k.clone(), aiden_json::to_value(v).unwrap());
        }
    }
    Content::ToolCall(ToolCall {
        id: id.to_owned(),
        name: name.to_owned(),
        arguments: obj,
        thought_signature: None,
        namespace: None,
        arguments_error: None,
    })
}

fn adapt_candidate(candidate: BotToolCandidate) -> aiden_bot_runtime::durable_harness::DurableTool {
    let name = candidate.tool.name().to_owned();
    let description = candidate.tool.description().to_owned();
    let parameters = serde_json::to_value(candidate.tool.parameters()).unwrap_or_else(|_| json!({ "type": "object" }));
    let base = AdaptedAgentTool {
        name: name.clone(),
        description: description.clone(),
        parameters: parameters.clone(),
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(|_, _, _, _| Box::pin(async { Err("unbound".to_owned()) })),
    };
    let mut opts = AdaptOptions::new(ToolReplay::Safe);
    opts.bind = Some(Arc::new(move |api, signal| {
        let mut call = BotToolCall::new(api.call_id.clone(), signal);
        call.task_id = Some(api.task_id.to_string());
        let api_c = api.clone();
        call.run_request_ids = Some(Arc::new(move || Ok(api_c.run_request_ids())));
        let bound = match &candidate.bind {
            Some(bind) => bind(call),
            None => candidate.tool.clone(),
        };
        AdaptedAgentTool {
            name: name.clone(),
            description: description.clone(),
            parameters: parameters.clone(),
            execution_mode: None,
            prepare_arguments: None,
            execute: Arc::new(move |call_id, args, _sig, _on_update| {
                let bound = bound.clone();
                Box::pin(async move {
                    let res = bound
                        .execute(&call_id, to_aiden_object(args), CancelSignal::new(), ToolUpdates::new())
                        .await
                        .map_err(|e| e.to_string())?;
                    let content: Vec<Value> =
                        res.content.iter().map(|c| serde_json::to_value(c).unwrap_or(Value::Null)).collect();
                    Ok(AdaptedAgentToolResult {
                        content,
                        details: res.details.and_then(|d| serde_json::to_value(&d).ok()),
                        is_error: res.is_error.unwrap_or(false),
                        usage: None,
                        terminate: res.terminate.unwrap_or(false),
                    })
                })
            }),
        }
    }));
    adapt_aiden_tool(base, opts)
}

/// ts: a grant serves only its own run, matching policy, identity and lifetime
#[test]
fn a_grant_serves_only_its_own_run_matching_policy_identity_and_lifetime() {
    let now = Arc::new(AtomicI64::new(1));
    let now_c = Arc::clone(&now);
    let store = BotRunAccess::new(move || now_c.load(Ordering::SeqCst));
    store.grant("ada", base_grant()).unwrap();
    assert_eq!(store.location("ada", &ids(&["r1"]), "rev1").unwrap().root, std::path::PathBuf::from("/Taxes"));
    assert_eq!(store.location("ada", &ids(&["r1", "r2"]), "rev1").unwrap().access, Some(BotFileToolAccess::Write));
    let ident = store.location("ada", &ids(&["r1"]), "rev1").unwrap().expected_identity.unwrap();
    assert_eq!(ident.device, "1");
    assert_eq!(ident.inode, "2");
    assert!(store.location("ada", &ids(&["r3"]), "rev1").is_none());

    now.store(BOT_RUN_ACCESS_MAX_AGE_MS + 1, Ordering::SeqCst);
    assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none());

    now.store(1, Ordering::SeqCst);
    let mut short = base_grant();
    short.expires_at = 10;
    store.grant("ada", short).unwrap();
    now.store(10, Ordering::SeqCst);
    assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none());

    now.store(1, Ordering::SeqCst);
    store.grant("ada", base_grant()).unwrap();
    assert!(store.location("ada", &ids(&["r1"]), "rev2").is_none());
    assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none(), "policy change revokes rather than suspends");
}

/// ts: a run grant cannot omit a folder pin or claim a different target
#[test]
fn a_run_grant_cannot_omit_a_folder_pin_or_claim_a_different_target() {
    let store = BotRunAccess::new(|| 1);
    let mut bad1 = base_grant();
    bad1.identity = None;
    let mut bad2 = base_grant();
    bad2.key = "/Different".to_owned();
    let mut bad3 = base_grant();
    bad3.root = "relative".to_owned();
    let mut bad4 = base_grant();
    bad4.target = BotAccessTarget::WholeMac;
    let mut bad5 = base_grant();
    bad5.request_ids = vec![String::new()];
    for bad in [bad1, bad2, bad3, bad4, bad5] {
        let err = store.grant("ada", bad).unwrap_err();
        assert!(err.to_string().contains("exact target"), "got {err}");
    }
    assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none());
}

/// ts: owners, cloned snapshots, replacement and clearBot cannot revive authority
#[test]
fn owners_cloned_snapshots_replacement_and_clear_bot_cannot_revive_authority() {
    let store = BotRunAccess::new(|| 1);
    let mut mutable = base_grant();
    store.grant("ada", mutable.clone()).unwrap();
    mutable.request_ids.push("r3".to_owned());
    mutable.identity.as_mut().unwrap().inode = "99".to_owned();
    assert!(store.location("ada", &ids(&["r3"]), "rev1").is_none());
    assert_eq!(store.location("ada", &ids(&["r1"]), "rev1").unwrap().expected_identity.unwrap().inode, "2");

    let mut plan_grant = base_grant();
    plan_grant.owner = RunAccessOwner { kind: "plan".to_owned(), id: "plan1".to_owned() };
    plan_grant.access = BotFileToolAccess::Read;
    store.grant("ada", plan_grant).unwrap();
    let mut wait2 = base_grant();
    wait2.owner = RunAccessOwner { kind: "access".to_owned(), id: "wait2".to_owned() };
    store.grant("ada", wait2).unwrap();
    store.revoke_owner("ada", RunAccessOwner { kind: "plan".to_owned(), id: "plan1".to_owned() });
    assert_eq!(store.location("ada", &ids(&["r1"]), "rev1").unwrap().access, Some(BotFileToolAccess::Write));

    store.decline("ada", &["r1".to_owned()], "/Other");
    assert!(store.declined("ada", &ids(&["r1", "r2"]), "/Other"));
    assert!(!store.declined("ada", &ids(&["r3"]), "/Other"));
    store.clear_bot("ada");
    assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none());
    assert!(!store.declined("ada", &ids(&["r1"]), "/Other"));
}

/// ts: only terminal states end the run
#[test]
fn only_terminal_states_end_the_run() {
    assert!(bot_run_ended("idle", false));
    assert!(!bot_run_ended("running", false));
    assert!(!bot_run_ended("interrupted", false));
    assert!(!bot_run_ended("paused", true));
    assert!(bot_run_ended("paused", false));
}

/// ts: real harness shares access with a joined steer but excludes queued and later runs and restart
#[tokio::test]
async fn real_harness_shares_access_with_a_joined_steer_but_excludes_queued_and_later_runs_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let temp = std::fs::canonicalize(dir.path()).unwrap();
    std::fs::write(temp.join("note.txt"), "readable").unwrap();

    let store = BotRunAccess::new(|| 1);
    let entered = Arc::new(AtomicBool::new(false));
    let gate = Arc::new(Notify::new());
    let observed: Arc<Mutex<Vec<(Vec<Option<String>>, bool)>>> = Arc::new(Mutex::new(Vec::new()));

    let entered_c = Arc::clone(&entered);
    let gate_c = Arc::clone(&gate);
    let hold_tool = AdaptedAgentTool {
        name: "hold".to_owned(),
        description: "hold".to_owned(),
        parameters: json!({ "type": "object", "properties": { "text": { "type": "string" } } }),
        execution_mode: None,
        prepare_arguments: None,
        execute: Arc::new(move |_, _, _, _| {
            let entered_c = Arc::clone(&entered_c);
            let gate_c = Arc::clone(&gate_c);
            Box::pin(async move {
                entered_c.store(true, Ordering::SeqCst);
                gate_c.notified().await;
                Ok(AdaptedAgentToolResult::text("done"))
            })
        }),
    };

    let store_c = store.clone();
    let obs_c = Arc::clone(&observed);
    let mut input = BotFileCandidateInput::new(false, Arc::new(|_| {}));
    input.run_access = Some(Arc::new(move |call| {
        let store_c = store_c.clone();
        let obs_c = Arc::clone(&obs_c);
        let req_ids = call.run_request_ids.as_ref().and_then(|f| f().ok()).unwrap_or_default();
        let loc = store_c.location("ada", &req_ids, "rev1");
        obs_c.lock().unwrap().push((req_ids, loc.is_some()));
        Box::pin(async move { Ok(loc) })
    }));
    let files = bot_file_candidates(
        &[BotFileToolLocation {
            id: "home".to_owned(),
            label: "Bot folder".to_owned(),
            root: temp.clone(),
            access: Some(BotFileToolAccess::Write),
            expected_identity: None,
        }],
        input,
    )
    .unwrap();

    let read_step = || {
        faux_msg(
            vec![faux_tool_call("c-read", "read_file", json!({ "path": "note.txt", "location": "run.access" }))],
            StopReason::ToolUse,
        )
    };
    let faux = Arc::new(FauxModels(Mutex::new(VecDeque::from(vec![
        faux_msg(vec![faux_tool_call("c-hold", "hold", json!({ "text": "wait" }))], StopReason::ToolUse),
        read_step(),
        faux_text("first done"),
        read_step(),
        faux_text("queue done"),
        read_step(),
        faux_text("later done"),
    ]))));
    let registry = DurableRegistry::new();
    let mut tools = vec![adapt_aiden_tool(hold_tool, AdaptOptions::new(ToolReplay::Safe))];
    tools.extend(files.into_iter().map(adapt_candidate));
    registry.install(DurableExtension { name: "run-access-test".to_owned(), tools });

    let harness =
        DurableHarness::open(SqliteDurableStorage::open_memory().unwrap(), DurableHarnessOptions::new(faux, registry));
    let root = harness
        .root(DurableAgentConfig {
            model: Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux".to_owned() }),
            system_prompt: None,
        })
        .unwrap();

    let first = root.submit(SubmitInput::input("start").with_request_id("r1")).await.unwrap();
    for _ in 0..200 {
        if entered.load(Ordering::SeqCst) {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    assert!(entered.load(Ordering::SeqCst));
    let meta = std::fs::metadata(&temp).unwrap();
    let mut g = base_grant();
    g.root = temp.to_string_lossy().into_owned();
    g.key = temp.to_string_lossy().into_owned();
    g.identity = Some(RunAccessIdentity { device: meta.dev().to_string(), inode: meta.ino().to_string() });
    store.grant("ada", g).unwrap();

    let _steer =
        root.submit(SubmitInput::input("join").with_request_id("steer").with_when_busy("steer")).await.unwrap();
    let queued =
        root.submit(SubmitInput::input("next").with_request_id("queued").with_when_busy("followUp")).await.unwrap();
    gate.notify_waiters();
    first.wait().await.unwrap();
    queued.wait().await.unwrap();
    root.submit(SubmitInput::input("later").with_request_id("later")).await.unwrap().wait().await.unwrap();

    let obs = observed.lock().unwrap().clone();
    assert_eq!(obs.len(), 3);
    assert!(obs[0].0.contains(&Some("r1".to_owned())) && obs[0].0.contains(&Some("steer".to_owned())));
    assert!(!obs[0].0.contains(&Some("queued".to_owned())));
    assert!(obs[0].1);
    assert!(!obs[1].1);
    assert_eq!(obs[1].0, vec![Some("queued".to_owned())]);
    assert_eq!(obs[2], (vec![Some("later".to_owned())], false));

    store.clear_all();
    harness.close().await.unwrap();
    assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none());
    assert!(BotRunAccess::new(|| 1).location("ada", &ids(&["r1"]), "rev1").is_none());
}

/// ts: read grants block real direct and nested codemode mutations while reads and write grants work
#[tokio::test]
async fn read_grants_block_real_direct_and_nested_codemode_mutations_while_reads_and_write_grants_work() {
    let dir = tempfile::tempdir().unwrap();
    let temp = std::fs::canonicalize(dir.path()).unwrap();
    let meta = std::fs::metadata(&temp).unwrap();

    for access in [BotFileToolAccess::Read, BotFileToolAccess::Write] {
        for operation in ["read_file", "write_file", "edit_file"] {
            std::fs::write(temp.join("note.txt"), "original").unwrap();
            let store = BotRunAccess::new(|| 1);
            let mut g = base_grant();
            g.root = temp.to_string_lossy().into_owned();
            g.key = temp.to_string_lossy().into_owned();
            g.access = access;
            g.identity = Some(RunAccessIdentity { device: meta.dev().to_string(), inode: meta.ino().to_string() });
            store.grant("ada", g).unwrap();

            let params = match operation {
                "write_file" => json!({ "path": "note.txt", "location": "run.access", "content": "changed" }),
                "edit_file" => {
                    json!({ "path": "note.txt", "location": "run.access", "old_string": "original", "new_string": "changed" })
                }
                _ => json!({ "path": "note.txt", "location": "run.access" }),
            };
            let store_c = store.clone();
            let mut input = BotFileCandidateInput::new(false, Arc::new(|_| {}));
            input.run_access = Some(Arc::new(move |call| {
                let store_c = store_c.clone();
                let req_ids = call.run_request_ids.as_ref().and_then(|f| f().ok()).unwrap_or_default();
                let loc = store_c.location("ada", &req_ids, "rev1");
                Box::pin(async move { Ok(loc) })
            }));
            let candidates = bot_file_candidates(
                &[BotFileToolLocation {
                    id: "home".to_owned(),
                    label: "Bot folder".to_owned(),
                    root: temp.clone(),
                    access: Some(BotFileToolAccess::Write),
                    expected_identity: None,
                }],
                input,
            )
            .unwrap();
            let faux = Arc::new(FauxModels(Mutex::new(VecDeque::from(vec![
                faux_msg(vec![faux_tool_call("c1", operation, params)], StopReason::ToolUse),
                faux_text("done"),
            ]))));
            let registry = DurableRegistry::new();
            registry.install(DurableExtension {
                name: "file-test".to_owned(),
                tools: candidates.into_iter().map(adapt_candidate).collect(),
            });
            let harness = DurableHarness::open(
                SqliteDurableStorage::open_memory().unwrap(),
                DurableHarnessOptions::new(faux, registry),
            );
            let root = harness
                .root(DurableAgentConfig {
                    model: Some(DurableModelRef { provider: "faux".to_owned(), model_id: "faux".to_owned() }),
                    system_prompt: None,
                })
                .unwrap();
            root.submit(SubmitInput::input("do it").with_request_id("r1")).await.unwrap().wait().await.unwrap();
            let results: Vec<Value> = root
                .context(None)
                .unwrap()
                .entries
                .into_iter()
                .filter(|e| e.kind == TOOL_RESULT_ENTRY_KIND)
                .flat_map(|e| e.model)
                .collect();
            let serialized = serde_json::to_string(&results).unwrap();
            if access == BotFileToolAccess::Read && operation != "read_file" {
                assert!(serialized.contains("reading this folder only"), "got {serialized}");
            }
            if operation == "read_file" {
                assert!(serialized.contains("original"), "got {serialized}");
            }
            let expected_content =
                if access == BotFileToolAccess::Write && operation != "read_file" { "changed" } else { "original" };
            assert_eq!(std::fs::read_to_string(temp.join("note.txt")).unwrap(), expected_content);
            harness.close().await.unwrap();
        }
    }
}

/// ts: saved publication slot survives Once replacement and revokes only its real owner
#[tokio::test]
async fn saved_publication_slot_survives_once_replacement_and_revokes_only_its_real_owner() {
    let store = BotRunAccess::new(|| 1);
    let signal = BotSignal::new();
    let current = BotRunAccessCurrentCall { signal: signal.clone(), validate: Arc::new(|| Box::pin(async { Ok(()) })) };
    let mut published = base_grant();
    published.policy_revision = "published".to_owned();
    published.expires_at = 100;
    store
        .record_publication("ada", published.clone(), BotRunAccessOwner { signal: signal.clone(), deadline: 100 })
        .unwrap();

    let mut other = published.clone();
    other.key = "/Other".to_owned();
    other.root = "/Other".to_owned();
    other.owner = RunAccessOwner { kind: "plan".to_owned(), id: "plan".to_owned() };
    other.access = BotFileToolAccess::Read;
    store.grant("ada", other).unwrap();
    assert_eq!(store.location("ada", &ids(&["r1"]), "published").unwrap().root, std::path::PathBuf::from("/Other"));
    assert_eq!(
        store.saved_location("ada", &ids(&["r1"]), "published", current.clone()).await.unwrap().unwrap().root,
        std::path::PathBuf::from("/Taxes")
    );

    store.revoke_owner("ada", RunAccessOwner { kind: "plan".to_owned(), id: "plan".to_owned() });
    assert!(store.location("ada", &ids(&["r1"]), "published").is_none());
    assert_eq!(
        store.saved_location("ada", &ids(&["r1"]), "published", current.clone()).await.unwrap().unwrap().root,
        std::path::PathBuf::from("/Taxes")
    );

    let mut once = published.clone();
    once.key = "/Once".to_owned();
    once.root = "/Once".to_owned();
    once.owner = RunAccessOwner { kind: "access".to_owned(), id: "once".to_owned() };
    store.grant("ada", once).unwrap();
    store.revoke_owner("ada", published.owner);
    assert!(store.saved_location("ada", &ids(&["r1"]), "published", current).await.unwrap().is_none());
    assert_eq!(store.location("ada", &ids(&["r1"]), "published").unwrap().root, std::path::PathBuf::from("/Once"));
}

/// ts: a transient current-call validation failure preserves the live saved publication for retry
#[tokio::test]
async fn a_transient_current_call_validation_failure_preserves_the_live_saved_publication_for_retry() {
    let store = BotRunAccess::new(|| 1);
    let owner = BotSignal::new();
    let mut g = base_grant();
    g.expires_at = 100;
    store.record_publication("ada", g, BotRunAccessOwner { signal: owner.clone(), deadline: 100 }).unwrap();

    let failing = BotRunAccessCurrentCall {
        signal: BotSignal::new(),
        validate: Arc::new(|| Box::pin(async { Err(BotError::new("policy store temporarily unreadable")) })),
    };
    assert!(store.saved_location("ada", &ids(&["r1"]), "rev1", failing).await.is_err());

    let ok_call =
        BotRunAccessCurrentCall { signal: BotSignal::new(), validate: Arc::new(|| Box::pin(async { Ok(()) })) };
    assert_eq!(
        store.saved_location("ada", &ids(&["r1"]), "rev1", ok_call.clone()).await.unwrap().unwrap().root,
        std::path::PathBuf::from("/Taxes")
    );

    owner.abort("ended");
    assert!(store.saved_location("ada", &ids(&["r1"]), "rev1", ok_call).await.unwrap().is_none());
}

/// ts: only a genuine stale validation permanently revokes a saved publication
#[tokio::test]
async fn only_a_genuine_stale_validation_permanently_revokes_a_saved_publication() {
    for classified in [true, false] {
        let store = BotRunAccess::new(|| 1);
        let mut g = base_grant();
        g.expires_at = 100;
        store.record_publication("ada", g, BotRunAccessOwner { signal: BotSignal::new(), deadline: 100 }).unwrap();
        let call = BotRunAccessCurrentCall {
            signal: BotSignal::new(),
            validate: Arc::new(move || {
                Box::pin(async move {
                    if classified {
                        Err(BotError::Stale("owning input changed".to_owned()))
                    } else {
                        Err(BotError::new("temporary validation failure"))
                    }
                })
            }),
        };
        let first = store.saved_location("ada", &ids(&["r1"]), "rev1", call).await;
        if classified {
            assert!(first.unwrap().is_none());
        } else {
            assert!(first.is_err());
        }
        let ok_call =
            BotRunAccessCurrentCall { signal: BotSignal::new(), validate: Arc::new(|| Box::pin(async { Ok(()) })) };
        let retry = store.saved_location("ada", &ids(&["r1"]), "rev1", ok_call).await.unwrap();
        assert_eq!(retry.map(|l| l.root), if classified { None } else { Some(std::path::PathBuf::from("/Taxes")) });
    }
}

/// ts: saved slot rejects stale policy, changed owner, postawait abort, expiration, restart and lifecycle clear
#[tokio::test]
async fn saved_slot_rejects_stale_policy_changed_owner_postawait_abort_expiration_restart_and_lifecycle_clear() {
    for reason in ["policy", "owner", "abort", "original_abort", "expiry", "clearBot", "clearAll", "restart"] {
        let now = Arc::new(AtomicI64::new(1));
        let now_c = Arc::clone(&now);
        let store = BotRunAccess::new(move || now_c.load(Ordering::SeqCst));
        let original = BotSignal::new();
        let current = BotSignal::new();
        let mut published = base_grant();
        published.expires_at = 100;
        store.grant("ada", published.clone()).unwrap();
        store
            .record_publication("ada", published, BotRunAccessOwner { signal: original.clone(), deadline: 10 })
            .unwrap();

        let ok_call =
            BotRunAccessCurrentCall { signal: current.clone(), validate: Arc::new(|| Box::pin(async { Ok(()) })) };
        assert_eq!(store.saved_location("ada", &ids(&["r1"]), "rev1", ok_call).await.unwrap().unwrap().id, "run.saved");
        let must_not_run = BotRunAccessCurrentCall {
            signal: current.clone(),
            validate: Arc::new(|| Box::pin(async { panic!("must not query old owner for another run") })),
        };
        assert!(store.saved_location("ada", &ids(&["queued"]), "rev1", must_not_run).await.unwrap().is_none());

        if reason == "expiry" {
            now.store(10, Ordering::SeqCst);
        }
        if reason == "original_abort" {
            original.abort("ended");
        }
        if reason == "clearBot" {
            store.clear_bot("ada");
        }
        if reason == "clearAll" {
            store.clear_all();
        }
        let actual: BotRunAccess = if reason == "restart" {
            let now_r = Arc::clone(&now);
            BotRunAccess::new(move || now_r.load(Ordering::SeqCst))
        } else {
            store.clone()
        };
        let orig_c = original.clone();
        let curr_c = current.clone();
        let check_call = BotRunAccessCurrentCall {
            signal: current.clone(),
            validate: Arc::new(move || {
                let orig_c = orig_c.clone();
                let curr_c = curr_c.clone();
                Box::pin(async move {
                    if reason == "owner" {
                        orig_c.abort("ended");
                        return Err(BotError::Stale("owning task ended".to_owned()));
                    }
                    if reason == "abort" {
                        curr_c.abort("aborted");
                    }
                    Ok(())
                })
            }),
        };
        let rev = if reason == "policy" { "rev2" } else { "rev1" };
        let resolved = actual.saved_location("ada", &ids(&["r1"]), rev, check_call).await.unwrap();
        assert!(resolved.is_none(), "{reason}");
        let fresh_ok =
            BotRunAccessCurrentCall { signal: BotSignal::new(), validate: Arc::new(|| Box::pin(async { Ok(()) })) };
        assert!(actual.saved_location("ada", &ids(&["r1"]), "rev1", fresh_ok).await.unwrap().is_none(), "{reason}");
        if reason == "clearBot" || reason == "clearAll" {
            assert!(store.location("ada", &ids(&["r1"]), "rev1").is_none());
        }
    }
}

/// ts: plan-owned unattended grants still require their own Bot, joined input, current policy and deadline
#[test]
fn plan_owned_unattended_grants_still_require_their_own_bot_joined_input_current_policy_and_deadline() {
    let now = Arc::new(AtomicI64::new(1));
    let now_c = Arc::clone(&now);
    let store = BotRunAccess::new(move || now_c.load(Ordering::SeqCst));
    let mut plan = base_grant();
    plan.request_ids = vec!["bot:approved:1".to_owned()];
    plan.owner = RunAccessOwner { kind: "plan".to_owned(), id: "plan1".to_owned() };
    plan.expires_at = 10;
    store.grant("ada", plan.clone()).unwrap();
    assert_eq!(
        store.location("ada", &ids(&["bot:approved:1", "routine:joined:1"]), "rev1").unwrap().root,
        std::path::PathBuf::from("/Taxes")
    );
    assert!(store.location("other", &ids(&["bot:approved:1"]), "rev1").is_none());
    assert!(store.location("ada", &ids(&["bot:other:1"]), "rev1").is_none());
    now.store(10, Ordering::SeqCst);
    assert!(store.location("ada", &ids(&["bot:approved:1"]), "rev1").is_none());
    now.store(1, Ordering::SeqCst);
    store.grant("ada", plan).unwrap();
    assert!(store.location("ada", &ids(&["bot:approved:1"]), "rev2").is_none());
    assert!(store.location("ada", &ids(&["bot:approved:1"]), "rev1").is_none());
}
