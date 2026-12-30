//! port-of: main/services/aiden-remote-bot-open-work.test.ts
//!
//! The routes run over the real Open work store and service in a temporary profile, as in TS.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_bots::open_work::{
    BotLinkedInput, BotLinkedWorkEvidence, BotLinkedWorkExecutionPort, BotLinkedWorkInspection,
    BotLinkedWorkStopOutcome, BotOpenWorkMutation, BotOpenWorkOrigin, BotOpenWorkService, BotOpenWorkServiceOptions,
    BotOpenWorkSource, BotOpenWorkStore, BotOpenWorkStoreOptions, parse_bot_open_work_mutation,
};
use aiden_json::{Value, json};
use aiden_remote_host::error::HostResult;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::bot::BOT_OPEN_WORK_CONTRACT_REVISION;
use aiden_remote_server::bots::{RemoteBotOpenWorkHost, RemoteBotsExtensions};
use aiden_remote_server::router::Router;
use pretty_assertions::assert_eq;

use crate::bots_fixture::{Barrier, LiveDevice, advertised, bare_router, call};
use crate::support::App;

const PATH: &str = "/bots/bot_test/open-work";
const ALL: [&str; 5] = ["server:read", "bot:read", "chat:read", "bot:write", "bot:open-work"];

fn open_work_fixture() -> Value {
    let text = aiden_testkit::repo_file("protocol/aiden-remote/v1/fixtures/bot-open-work.json");
    aiden_json::parse(&text).unwrap()
}

/// `{ inspect: "missing", stop: "not_running" }`, with the evidence a test supplies.
#[derive(Default)]
struct Execution {
    evidence: Option<Arc<AtomicUsize>>,
}

impl BotLinkedWorkExecutionPort for Execution {
    fn inspect(&self, _bot_id: &str, _input: BotLinkedInput<'_>) -> Result<BotLinkedWorkInspection, String> {
        Ok(BotLinkedWorkInspection::Missing)
    }
    fn stop(
        &self,
        _bot_id: &str,
        _input: BotLinkedInput<'_>,
        _intent_id: Option<&str>,
    ) -> Result<BotLinkedWorkStopOutcome, String> {
        Ok(BotLinkedWorkStopOutcome::NotRunning)
    }
    fn evidence(&self, _: &str, input: BotLinkedInput<'_>, _: &str) -> Result<Option<BotLinkedWorkEvidence>, String> {
        let Some(reads) = &self.evidence else { return Ok(None) };
        reads.fetch_add(1, Ordering::SeqCst);
        let first = input.submission_id == "10";
        Ok(Some(BotLinkedWorkEvidence {
            submission_id: input.submission_id.to_owned(),
            entry_id: if first { "11" } else { "21" }.to_owned(),
            text: if first { "\u{0001}".repeat(32_768) } else { "Another item's source".to_owned() },
            truncated: false,
            created_at: None,
        }))
    }
}

/// `portable(t)`.
fn portable(execution: Execution) -> (tempfile::TempDir, Arc<BotOpenWorkService>) {
    let root = tempfile::tempdir().unwrap();
    let profile: PathBuf = root.path().to_path_buf();
    let service = BotOpenWorkService::new(BotOpenWorkServiceOptions {
        store: Arc::new(BotOpenWorkStore::new(BotOpenWorkStoreOptions {
            profile_dir: Box::new(move || profile.clone()),
            bot_exists: Box::new(|_| Ok(true)),
            now: None,
            id: None,
            before_publish: None,
        })),
        peer: None,
        execution: Box::new(execution),
        publish: None,
    });
    (root, Arc::new(service))
}

fn host(port: Option<Arc<dyn RemoteBotOpenWorkHost>>, capabilities: &[&str], negotiated: bool) -> Router {
    let device = LiveDevice::new("device-open-work", capabilities);
    device.accepts_bot.store(negotiated, Ordering::SeqCst);
    bare_router(device, RemoteBotsExtensions { open_work: port, ..Default::default() })
}

fn mutation_id() -> String {
    uuid::Uuid::new_v4().to_string()
}

async fn post(router: &Router, body: &Value) -> Value {
    call(router, "POST", PATH, Some(body)).await.json().unwrap()
}

fn path<'a>(value: &'a Value, keys: &[&str]) -> &'a Value {
    keys.iter().fold(value, |value, key| match key.parse::<usize>() {
        Ok(index) => &value.as_array().unwrap()[index],
        Err(_) => value.get(key).unwrap_or(&Value::Null),
    })
}

/// ts: Open work opt-in is advertised only with complete ports; task contents require chat visibility
#[tokio::test]
async fn open_work_opt_in_is_advertised_only_with_complete_ports_task_contents_require_chat_visibility() {
    assert_eq!(
        Some(f64::from(BOT_OPEN_WORK_CONTRACT_REVISION)),
        open_work_fixture().get("contractRevision").and_then(Value::as_f64)
    );
    let (_root, service) = portable(Execution::default());
    let service: Arc<dyn RemoteBotOpenWorkHost> = Arc::new(service);
    for (port, negotiated, expected) in
        [(Some(service.clone()), true, true), (None, true, false), (Some(service.clone()), false, false)]
    {
        let router = host(port, &ALL, negotiated);
        assert_eq!(advertised(&router).await.contains("bot:open-work"), expected);
    }
    let hidden = host(Some(service), &["bot:read", "bot:write", "bot:open-work"], true);
    assert_eq!(call(&hidden, "GET", PATH, None).await.status, 403);
    let absent = host(None, &ALL, true);
    assert_eq!(call(&absent, "GET", PATH, None).await.status, 404);
}

/// ts: actual HTTP edits return current state on stale revisions, preserve Undo and reject forged provenance
#[tokio::test]
async fn actual_http_edits_return_current_state_on_stale_revisions_preserve_undo_and_reject_forged_provenance() {
    let (_root, service) = portable(Execution::default());
    let router = host(Some(Arc::new(service)), &ALL, true);
    let snapshot = call(&router, "GET", PATH, None).await.json().unwrap();
    let mut add = json!({
        "action": "add", "mutationId": mutation_id(), "expectedRevision": snapshot.get("revision").unwrap().clone(),
        "title": "Review the brief",
    });
    let added = post(&router, &add).await;
    assert_eq!(added.get("ok"), Some(&Value::from(true)), "{added:?}");
    assert_eq!(path(&added, &["snapshot", "items"]).as_array().unwrap().len(), 1);
    let current = path(&added, &["snapshot", "items", "0"]);
    let (id, revision) = (current.get("id").unwrap().clone(), current.get("revision").unwrap().clone());

    let changed = post(
        &router,
        &json!({
            "action": "edit", "mutationId": mutation_id(), "id": id.clone(), "expectedRevision": revision.clone(),
            "patch": {"state": "waiting", "waitingReason": "Waiting for an answer"},
        }),
    )
    .await;
    assert_eq!(changed.get("ok"), Some(&Value::from(true)), "{changed:?}");
    assert_eq!(path(&changed, &["snapshot", "items", "0", "state"]).as_str(), Some("waiting"));

    let stale = post(
        &router,
        &json!({"action": "dismiss", "mutationId": mutation_id(), "id": id.clone(), "expectedRevision": revision}),
    )
    .await;
    assert_eq!(stale.get("ok"), Some(&Value::from(false)));
    assert_eq!(stale.get("code").and_then(Value::as_str), Some("stale"));
    assert_eq!(path(&stale, &["snapshot", "items", "0", "state"]).as_str(), Some("waiting"));

    add.as_object_mut().unwrap().insert("source", json!({"entryId": "999"}));
    assert_eq!(call(&router, "POST", PATH, Some(&add)).await.status, 400);
    let evidence = format!("{PATH}/{}/evidence/source", id.as_str().unwrap());
    assert_eq!(call(&router, "GET", &evidence, None).await.status, 404);

    let undone = post(
        &router,
        &json!({
            "action": "undo", "mutationId": mutation_id(),
            "undoOf": path(&changed, &["undo", "mutationId"]).clone(),
            "expectedRevision": path(&changed, &["undo", "expectedRevision"]).clone(),
        }),
    )
    .await;
    assert_eq!(undone.get("ok"), Some(&Value::from(true)), "{undone:?}");
    assert_eq!(path(&undone, &["snapshot", "items", "0", "state"]).as_str(), Some("open"));
}

/// `{ ...service, mutateByPerson }`: the first accepted change is committed, then held.
struct HeldAnswer {
    service: Arc<BotOpenWorkService>,
    held: Mutex<Option<Barrier>>,
}

impl RemoteBotOpenWorkHost for HeldAnswer {
    fn snapshot<'a>(&'a self, bot_id: &'a str) -> BoxFut<'a, HostResult<Value>> {
        RemoteBotOpenWorkHost::snapshot(&self.service, bot_id)
    }
    fn mutate_by_person<'a>(&'a self, bot_id: &'a str, mutation: &'a Value) -> BoxFut<'a, HostResult<Value>> {
        Box::pin(async move {
            let result = RemoteBotOpenWorkHost::mutate_by_person(&self.service, bot_id, mutation).await;
            let held = self.held.lock().unwrap().take();
            if let Some(held) = held {
                held.block().await;
            }
            result
        })
    }
    fn evidence<'a>(
        &'a self,
        bot_id: &'a str,
        item_id: &'a str,
        kind: &'a str,
    ) -> BoxFut<'a, HostResult<Option<Value>>> {
        RemoteBotOpenWorkHost::evidence(&self.service, bot_id, item_id, kind)
    }
}

/// ts: HTTP disconnect after an accepted Add preserves its exact replay identity and does not duplicate it
#[tokio::test]
async fn http_disconnect_after_an_accepted_add_preserves_its_exact_replay_identity_and_does_not_duplicate_it() {
    let (_root, service) = portable(Execution::default());
    let held = Barrier::default();
    let port = HeldAnswer { service: service.clone(), held: Mutex::new(Some(held.clone())) };
    let router = Arc::new(host(Some(Arc::new(port)), &ALL, true));
    let before = service.snapshot("bot_test").await.unwrap();
    let add = json!({
        "action": "add", "mutationId": mutation_id(), "expectedRevision": before.get("revision").unwrap().clone(),
        "title": "Keep one durable record",
    });
    let aborted = Arc::new(AtomicBool::new(false));
    let gone = aborted.clone();
    let request = App::authed("POST", PATH).json(&add).with_aborted(Arc::new(move || gone.load(Ordering::SeqCst)));
    let sender = router.clone();
    // The server runs a handler on its own task, so a disconnect never cancels it.
    let response = tokio::spawn(async move { sender.handle(request).await });
    held.entered().await;
    aborted.store(true, Ordering::SeqCst);
    held.release();
    response.await.unwrap();

    let replay = post(&router, &add).await;
    assert_eq!(replay.get("ok"), Some(&Value::from(true)), "{replay:?}");
    assert_eq!(replay.get("replayed"), Some(&Value::from(true)));
    assert_eq!(path(&replay, &["snapshot", "items"]).as_array().unwrap().len(), 1);
    assert_eq!(replay.get("mutationId"), add.get("mutationId"));
}

fn add_command(revision: &str, title: &str) -> BotOpenWorkMutation {
    parse_bot_open_work_mutation(&serde_json::json!({
        "action": "add", "mutationId": mutation_id(), "expectedRevision": revision, "title": title,
    }))
    .unwrap()
}

/// ts: evidence resolves the selected item's host-owned source and transports the full escaped text boundary
#[tokio::test]
async fn evidence_resolves_the_selected_items_host_owned_source_and_transports_the_full_escaped_text_boundary() {
    let reads = Arc::new(AtomicUsize::new(0));
    let (_root, service) = portable(Execution { evidence: Some(reads.clone()) });
    let mut ids = Vec::new();
    for (title, submission_id, entry_id) in [("Task A", "10", "11"), ("Task B", "20", "21")] {
        let before = service.tool_snapshot("bot_test").unwrap();
        let source: BotOpenWorkSource = serde_json::from_value(
            serde_json::json!({"kind": "person", "submissionId": submission_id, "entryId": entry_id}),
        )
        .unwrap();
        let origin = BotOpenWorkOrigin { request_id: format!("person-{submission_id}"), source };
        let result = service.mutate_by_bot("bot_test", add_command(&before.revision, title), origin).unwrap();
        let result = serde_json::to_value(&result).unwrap();
        assert_eq!(result["ok"], true, "{result}");
        ids.push(result["itemId"].as_str().unwrap().to_owned());
    }
    let router = host(Some(Arc::new(service)), &ALL, true);
    let source = format!("{PATH}/{}/evidence/source", ids[0]);
    let reply = call(&router, "GET", &source, None).await;
    assert_eq!(reply.status, 200);
    let evidence = reply.json().unwrap();
    let field = |key: &str| evidence.get(key).and_then(Value::as_str).unwrap_or_default().to_owned();
    assert_eq!(field("itemId"), ids[0]);
    assert_eq!(field("submissionId"), "10");
    assert_eq!(field("entryId"), "11");
    assert_eq!(field("text"), "\u{0001}".repeat(32_768));
    assert_eq!(evidence.get("truncated"), Some(&Value::from(false)));
    assert!(aiden_json::to_string(&evidence).len() < 256 * 1024);

    let before = reads.load(Ordering::SeqCst);
    assert_eq!(call(&router, "GET", &format!("{source}?entryId=21"), None).await.status, 400);
    assert_eq!(call(&router, "GET", &format!("{PATH}/unknown-item/evidence/source"), None).await.status, 404);
    assert_eq!(reads.load(Ordering::SeqCst), before, "caller IDs cannot select another item’s source entry");
}

/// ts: normative Open work and evidence fixtures satisfy the closed OpenAPI contracts
#[test]
fn normative_open_work_and_evidence_fixtures_satisfy_the_closed_openapi_contracts() {
    let fixture = open_work_fixture();
    let spec: serde_json::Value =
        serde_json::from_str(&aiden_testkit::repo_file("protocol/aiden-remote/v1/openapi.json")).unwrap();
    for (key, name) in [
        ("snapshot", "BotOpenWorkSnapshot"),
        ("item", "BotOpenWorkItem"),
        ("result", "BotOpenWorkResult"),
        ("stale", "BotOpenWorkResult"),
        ("evidenceSource", "BotOpenWorkEvidence"),
        ("evidenceResult", "BotOpenWorkEvidence"),
    ] {
        let root = serde_json::json!({ "$ref": format!("#/components/schemas/{name}"), "components": spec["components"].clone() });
        let validator = jsonschema::validator_for(&root).unwrap();
        let val: serde_json::Value = serde_json::from_str(&aiden_json::to_string(fixture.get(key).unwrap())).unwrap();
        assert!(validator.is_valid(&val), "{key} failed {name}");
    }
}
