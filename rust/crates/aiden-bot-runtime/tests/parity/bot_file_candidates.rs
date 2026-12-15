//! port-of: main/services/bot-runtime/bot-file-candidates.test.ts

use std::collections::HashMap;
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::UNIX_EPOCH;

use aiden_agent_core::signal::CancelSignal;
use aiden_agent_core::tool::ToolUpdates;
use aiden_bot_runtime::bot_file_candidates::{BotFileCandidateInput, BotFileLocationResolver, bot_file_candidates};
use aiden_bot_runtime::bot_run_access::{BotRunAccess, BotRunAccessGrant, RunAccessIdentity, RunAccessOwner};
use aiden_bot_runtime::contracts::BotAccessTarget;
use aiden_bot_runtime::error::BotSignal;
use aiden_bot_runtime::tools::{BotToolCall, to_aiden_object};
use aiden_bots::file_tool_router::{BotFileToolAccess, BotFileToolLocation};
use serde_json::json;
use tempfile::tempdir;

const BOT: &str = "bot-1";

fn folder() -> PathBuf {
    let dir = tempdir().unwrap();
    let root = std::fs::canonicalize(dir.path()).unwrap();
    std::mem::forget(dir);
    root
}

fn call(request_ids: Vec<Option<String>>) -> BotToolCall {
    let mut call = BotToolCall::new("call", BotSignal::new());
    call.run_request_ids = Some(Arc::new(move || Ok(request_ids.clone())));
    call
}

async fn write(
    candidates: &[aiden_bot_runtime::tools::BotToolCandidate],
    request_ids: Vec<Option<String>>,
    file: &str,
) {
    let candidate = candidates.iter().find(|candidate| candidate.tool.name() == "write_file").unwrap();
    let tool = candidate.bind.as_ref().unwrap()(call(request_ids));
    let arguments = to_aiden_object(json!({ "path": file, "content": "out" }));
    tool.execute("w", arguments, CancelSignal::new(), ToolUpdates::new()).await.unwrap();
}

fn modified_ms(path: &Path) -> f64 {
    let modified = std::fs::metadata(path).unwrap().modified().unwrap().duration_since(UNIX_EPOCH).unwrap();
    modified.as_secs_f64() * 1000.0
}

/// ts: a routine run's file writes are journaled even though the registry built the attended tools
#[tokio::test]
async fn a_routine_runs_file_writes_are_journaled_even_though_the_registry_built_the_attended_tools() {
    let root = folder();
    let journal: Arc<Mutex<HashMap<PathBuf, (f64, u64)>>> = Arc::new(Mutex::new(HashMap::new()));
    let recorded = Arc::clone(&journal);
    let input = BotFileCandidateInput::new(
        false,
        Arc::new(move |written: &Path| {
            let metadata = std::fs::metadata(written).unwrap();
            let modified = metadata.modified().unwrap().duration_since(UNIX_EPOCH).unwrap();
            recorded.lock().unwrap().insert(written.to_path_buf(), (modified.as_secs_f64() * 1000.0, metadata.len()));
        }),
    );
    let locations = vec![BotFileToolLocation {
        id: "home".to_owned(),
        label: "Bot folder".to_owned(),
        root: root.clone(),
        expected_identity: None,
        access: None,
    }];
    let candidates = bot_file_candidates(&locations, input).unwrap();

    write(&candidates, vec![Some("routine:r1:event:e1".to_owned())], "report.md").await;
    write(&candidates, vec![Some("chat:1".to_owned())], "notes.md").await;
    write(&candidates, vec![Some("tg:7".to_owned())], "telegram.md").await;

    let report_path = root.join("report.md");
    assert_eq!(std::fs::read_to_string(&report_path).unwrap(), "out");
    let journal_values = journal.lock().unwrap();
    assert_eq!(journal_values.get(&report_path).copied(), Some((modified_ms(&report_path), 3)));
    assert!(!journal_values.contains_key(&root.join("notes.md")));
    assert!(!journal_values.contains_key(&root.join("telegram.md")));
    drop(journal_values);
    std::fs::remove_dir_all(&root).unwrap();
}

/// ts: bound file tools resolve only their calling run's late grant
#[tokio::test]
async fn bound_file_tools_resolve_only_their_calling_runs_late_grant() {
    let root = folder();
    let store = BotRunAccess::new(|| 1);
    let metadata = std::fs::metadata(&root).unwrap();
    let root_text = root.to_string_lossy().into_owned();
    store
        .grant(
            BOT,
            BotRunAccessGrant {
                request_ids: vec!["r1".to_owned()],
                target: BotAccessTarget::Folder,
                key: root_text.clone(),
                root: root_text.clone(),
                label: "Folder".to_owned(),
                identity: Some(RunAccessIdentity {
                    device: metadata.dev().to_string(),
                    inode: metadata.ino().to_string(),
                }),
                policy_revision: "rev1".to_owned(),
                access: BotFileToolAccess::Write,
                owner: RunAccessOwner { kind: "access".to_owned(), id: "wait".to_owned() },
                granted_at: 1,
                expires_at: 100,
            },
        )
        .unwrap();
    let resolver_store = store.clone();
    let resolver: BotFileLocationResolver = Arc::new(move |call: &BotToolCall| {
        let ids = call.request_ids();
        let store = resolver_store.clone();
        Box::pin(async move {
            let ids = ids?;
            Ok(store.location(BOT, &ids, "rev1"))
        })
    });
    let locations = vec![BotFileToolLocation {
        id: "home".to_owned(),
        label: "Bot folder".to_owned(),
        root: root.clone(),
        expected_identity: None,
        access: None,
    }];
    let input = BotFileCandidateInput::new(false, Arc::new(|_| {})).with_run_access(resolver);
    let candidates = bot_file_candidates(&locations, input).unwrap();
    let tool_candidate = candidates.iter().find(|candidate| candidate.tool.name() == "write_file").unwrap();
    let bind = tool_candidate.bind.as_ref().unwrap();
    let allowed = bind(call(vec![Some("r1".to_owned())]));
    allowed
        .execute(
            "w",
            to_aiden_object(json!({ "path": "yes.txt", "content": "yes", "location": "run.access" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap();
    let denied = bind(call(vec![Some("r2".to_owned())]));
    let error = denied
        .execute(
            "w",
            to_aiden_object(json!({ "path": "no.txt", "content": "no", "location": "run.access" })),
            CancelSignal::new(),
            ToolUpdates::new(),
        )
        .await
        .unwrap_err();
    assert!(error.0.contains("Ask with request_access first"), "{error}");
    assert_eq!(std::fs::read_to_string(root.join("yes.txt")).unwrap(), "yes");
    assert!(!root.join("no.txt").exists());
    std::fs::remove_dir_all(&root).unwrap();
}
