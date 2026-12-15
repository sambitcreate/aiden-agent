//! port-of: main/services/aiden-remote-bot-allowed.test.ts

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use aiden_approvals::rules::{
    BotGrantResult, MemoryRulesStore, ToolApprovalRuleBook, empty_tool_approval_rules_document,
};
use aiden_bot_runtime::bot_allow_list::{BotAllowList, BotAllowListDeps, BotAllowedEntry};
use aiden_bot_runtime::bot_approval_tallies::create_bot_approval_tallies;
use aiden_bot_runtime::bot_approvals::{BotApprovalsOptions, create_bot_approvals};
use aiden_json::{Value, json};
use aiden_remote_host::HostError;
use aiden_remote_host::error::HostResult;
use aiden_remote_host::util::BoxFut;
use aiden_remote_proto::ErrorCode;
use aiden_remote_server::bots::allowed::{AidenRemoteBotAllowList, BotAllowListSource, BotAllowedSourceEntry};
use aiden_shared::tool_approval_scope::{BotApprovalRuleTarget, BotApprovalSiteAction};
use pretty_assertions::assert_eq;

use crate::bots_fixture::Barrier;

const BOT: &str = "bot:00000000-0000-4000-8000-000000000057";
const OTHER: &str = "bot:00000000-0000-4000-8000-000000000058";
/// `Date.parse("2026-11-04T12:00:00Z")`.
const AT: i64 = 1_793_793_600_000;

/// The host's allow list as the Remote service reads it, with a capture the test can hold.
struct Allowed {
    list: BotAllowList,
    gate: Mutex<Option<Barrier>>,
}

impl BotAllowListSource for Allowed {
    fn list(&self, bot_id: &str) -> BoxFut<'_, HostResult<Vec<BotAllowedSourceEntry>>> {
        let bot_id = bot_id.to_owned();
        Box::pin(async move {
            let rows = self.list.list(Some(&bot_id)).await.map_err(|error| HostError::msg(error.message()))?;
            let gate = self.gate.lock().unwrap().take();
            if let Some(gate) = gate {
                gate.block().await;
            }
            let source = |row: BotAllowedEntry| BotAllowedSourceEntry {
                id: row.id,
                bot_id: row.bot_id,
                kind: row.kind,
                what: row.what,
                created_at: row.created_at,
                uses: row.uses,
                last_used_at: row.last_used_at,
            };
            Ok(rows.into_iter().map(source).collect())
        })
    }

    fn remove(&self, bot_id: &str, entry_id: &str) -> BoxFut<'_, HostResult<bool>> {
        let (bot_id, entry_id) = (bot_id.to_owned(), entry_id.to_owned());
        Box::pin(
            async move { self.list.remove(&bot_id, &entry_id).await.map_err(|error| HostError::msg(error.message())) },
        )
    }
}

struct Fixture {
    service: Arc<AidenRemoteBotAllowList>,
    allowed: Arc<Allowed>,
    rules: Arc<ToolApprovalRuleBook>,
    now: Arc<AtomicI64>,
    known: Arc<AtomicBool>,
    _tallies: tempfile::TempDir,
}

fn calendar(tool: usize) -> BotApprovalRuleTarget {
    BotApprovalRuleTarget::Connection { server_id: "private-server".to_owned(), tool: format!("private-tool-{tool}") }
}

fn fixture(rule_count: usize, folder_count: usize) -> Fixture {
    let (now, known) = (Arc::new(AtomicI64::new(AT)), Arc::new(AtomicBool::new(true)));
    let next_id = AtomicUsize::new(0);
    let (book_now, book_known) = (now.clone(), known.clone());
    let rules = Arc::new(ToolApprovalRuleBook::new(
        Arc::new(MemoryRulesStore::new(empty_tool_approval_rules_document())),
        Some(Arc::new(move || book_now.load(Ordering::SeqCst))),
        Some(Arc::new(move || format!("rule_{}", next_id.fetch_add(1, Ordering::SeqCst) + 1))),
        Some(Arc::new(move |_| book_known.load(Ordering::SeqCst))),
    ));
    for n in 0..rule_count {
        let target = if n == 1 {
            BotApprovalRuleTarget::Site { host: "amazon.com".to_owned(), action: BotApprovalSiteAction::Click }
        } else {
            calendar(n)
        };
        let label = if n == 0 { "Google Calendar · Create event".to_owned() } else { format!("Action {n}") };
        let granted = rules.grant_bot(BOT, &target, &label, &format!("private-decision-{n}"), None);
        assert!(matches!(granted.unwrap(), BotGrantResult::Published(_)));
    }
    let folders: Vec<BotAllowedEntry> = (0..folder_count)
        .map(|n| BotAllowedEntry {
            kind: "folder".to_owned(),
            id: format!("folder_root_{n}"),
            bot_id: BOT.to_owned(),
            what: format!("Folder · ~/Documents/Taxes {n}"),
            created_at: "2026-11-04T12:00:01.000Z".to_owned(),
            uses: 0,
            last_used_at: None,
        })
        .collect();
    let folders = Arc::new(Mutex::new(folders));
    let (listed, revoked) = (folders.clone(), folders);
    let dir = tempfile::tempdir().unwrap();
    let tallies = dir.path().to_path_buf();
    let list = BotAllowList::new(BotAllowListDeps {
        rules: rules.clone(),
        folder_entries: Arc::new(move |bot_id| {
            let rows = listed.lock().unwrap();
            let rows = rows.iter().filter(|row| bot_id.is_none_or(|id| row.bot_id == id)).cloned().collect();
            Box::pin(async move { Ok(rows) })
        }),
        revoke_folder: Arc::new(move |bot_id, source_id| {
            let mut rows = revoked.lock().unwrap();
            let before = rows.len();
            rows.retain(|row| row.bot_id != bot_id || row.id != format!("folder_{source_id}"));
            let removed = rows.len() != before;
            Box::pin(async move { Ok(removed) })
        }),
        tallies: create_bot_approval_tallies(move || tallies.clone(), None),
        approvals: Arc::new(create_bot_approvals(BotApprovalsOptions::new(|_| Ok(())))),
        bot_name: Arc::new(|_| Box::pin(async { Ok(Some("Ada".to_owned())) })),
        connection_name: Arc::new(|_| Box::pin(async { Ok(Some("Calendar".to_owned())) })),
        log: None,
    });
    let allowed = Arc::new(Allowed { list, gate: Mutex::default() });
    let (exists, clock) = (known.clone(), now.clone());
    let service = Arc::new(AidenRemoteBotAllowList::new(
        allowed.clone(),
        Arc::new(move |id: &str| {
            let exists = exists.load(Ordering::SeqCst) && (id == BOT || id == OTHER);
            Box::pin(async move { exists })
        }),
        Arc::new(move || clock.load(Ordering::SeqCst)),
    ));
    Fixture { service, allowed, rules, now, known, _tallies: dir }
}

fn entries(page: &Value) -> &Vec<Value> {
    page.get("entries").and_then(Value::as_array).unwrap()
}

fn text<'a>(row: &'a Value, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

fn cursor(page: &Value) -> Option<&str> {
    text(page, "nextCursor")
}

/// `assert.rejects(call, error(code, status))`.
#[track_caller]
fn refused(result: HostResult<Value>, code: ErrorCode, status: u16) {
    match result {
        Err(HostError::Service(error)) => assert_eq!((error.code, error.status), (code, status)),
        other => panic!("expected {code:?} {status}, got {other:?}"),
    }
}

/// ts: Remote allowed maps real rules and folders without private targets and removes replay-safely
#[tokio::test]
async fn remote_allowed_maps_real_rules_and_folders_without_private_targets_and_removes_replay_safely() {
    let f = fixture(2, 1);
    f.rules.record_bot_use(BOT, "rule_1").unwrap();
    let page = f.service.list("phone", BOT, None).await.unwrap();
    let rows = entries(&page);
    let whats: Vec<&str> = rows.iter().filter_map(|row| text(row, "what")).collect();
    assert_eq!(whats, ["Folder · ~/Documents/Taxes 0", "Google Calendar · Create event", "Click on amazon.com"]);
    let folder = json!({
        "id": "folder_root_0", "kind": "folder", "what": "Folder · ~/Documents/Taxes 0",
        "addedAt": "2026-11-04T12:00:01.000Z",
    });
    assert_eq!(rows[0], folder);
    assert_eq!(text(&rows[1], "kind"), Some("rule"));
    assert_eq!(rows[1].get("uses").and_then(Value::as_f64), Some(1.0));
    assert_eq!(text(&rows[1], "lastUsedAt"), Some("2026-11-04T12:00:00.000Z"));
    let wire = aiden_json::to_string(&page);
    for secret in ["private-server", "private-tool", "private-decision", "target", "authorizationFingerprint"] {
        assert!(!wire.contains(secret), "{secret}");
    }
    let removed = f.service.remove("phone", BOT, "rule_1").await.unwrap();
    assert_eq!(f.service.remove("phone", BOT, "rule_1").await.unwrap(), removed);
    assert!(!entries(&removed).iter().any(|row| text(row, "id") == Some("rule_1")));
    let replayed = f.rules.grant_bot(BOT, &calendar(0), "Changed", "private-decision-0", None).unwrap();
    assert!(matches!(replayed, BotGrantResult::Revoked));
    f.service.remove("phone", BOT, "folder_root_0").await.unwrap();
    assert_eq!(entries(&f.service.list("phone", BOT, None).await.unwrap()).len(), 1);
    f.known.store(false, Ordering::SeqCst);
    refused(f.service.list("phone", BOT, None).await, ErrorCode::NotFound, 404);
}

/// ts: fifty rules plus folders page one immutable device-and-Bot snapshot without omissions
#[tokio::test]
async fn fifty_rules_plus_folders_page_one_immutable_device_and_bot_snapshot_without_omissions() {
    let f = fixture(50, 3);
    let first = f.service.list("phone", BOT, None).await.unwrap();
    assert_eq!(entries(&first).len(), 50);
    assert!(cursor(&first).is_some());
    f.rules.record_bot_use(BOT, "rule_50").unwrap();
    let second = f.service.list("phone", BOT, cursor(&first)).await.unwrap();
    assert_eq!(entries(&second).len(), 3);
    assert_eq!(cursor(&second), None);
    let all: Vec<&Value> = entries(&first).iter().chain(entries(&second)).collect();
    assert_eq!(all.iter().filter_map(|row| text(row, "id")).collect::<HashSet<_>>().len(), 53);
    assert_eq!(all.iter().filter(|row| text(row, "kind") == Some("folder")).count(), 3);
    assert_eq!(f.service.list("phone", BOT, cursor(&first)).await.unwrap(), second);
    refused(f.service.list("another-phone", BOT, cursor(&first)).await, ErrorCode::InvalidRequest, 400);
    refused(f.service.list("phone", OTHER, cursor(&first)).await, ErrorCode::InvalidRequest, 400);
    let fresh = f.service.remove("phone", BOT, "rule_1").await.unwrap();
    assert_eq!(entries(&fresh).len(), 50);
    refused(f.service.list("phone", BOT, cursor(&first)).await, ErrorCode::InvalidRequest, 400);
    assert!(cursor(&fresh).is_some());
    f.service.remove("phone", BOT, "missing").await.unwrap();
    refused(f.service.list("phone", BOT, cursor(&fresh)).await, ErrorCode::InvalidRequest, 400);
}

/// ts: cursors expire, obey per-device and global capacity, and recheck live Bot existence
#[tokio::test]
async fn cursors_expire_obey_per_device_and_global_capacity_and_recheck_live_bot_existence() {
    let f = fixture(50, 1);
    let first = f.service.list("phone", BOT, None).await.unwrap();
    for _ in 0..4 {
        f.service.list("phone", BOT, None).await.unwrap();
    }
    refused(f.service.list("phone", BOT, cursor(&first)).await, ErrorCode::InvalidRequest, 400);
    let older = f.service.list("older-device", BOT, None).await.unwrap();
    for n in 0..64 {
        f.service.list(&format!("device-{n}"), BOT, None).await.unwrap();
    }
    refused(f.service.list("older-device", BOT, cursor(&older)).await, ErrorCode::InvalidRequest, 400);
    let timed = f.service.list("phone", BOT, None).await.unwrap();
    f.now.fetch_add(120_000, Ordering::SeqCst);
    refused(f.service.list("phone", BOT, cursor(&timed)).await, ErrorCode::InvalidRequest, 400);
    let live = f.service.list("phone", BOT, None).await.unwrap();
    f.known.store(false, Ordering::SeqCst);
    refused(f.service.list("phone", BOT, cursor(&live)).await, ErrorCode::NotFound, 404);
}

/// ts: capture and remove serialize so a delayed capture cannot resurrect an invalidated cursor
#[tokio::test]
async fn capture_and_remove_serialize_so_a_delayed_capture_cannot_resurrect_an_invalidated_cursor() {
    let f = fixture(50, 3);
    let gate = Barrier::default();
    *f.allowed.gate.lock().unwrap() = Some(gate.clone());
    let capture = f.service.clone();
    let page = tokio::spawn(async move { capture.list("phone", BOT, None).await });
    gate.entered().await;
    let remover = f.service.clone();
    let removed = tokio::spawn(async move { remover.remove("phone", BOT, "rule_1").await });
    // The removal reaches the Bot's lane while the capture still holds it.
    tokio::task::yield_now().await;
    assert!(!removed.is_finished());
    gate.release();
    let captured = page.await.unwrap().unwrap();
    removed.await.unwrap().unwrap();
    assert!(cursor(&captured).is_some());
    refused(f.service.list("phone", BOT, cursor(&captured)).await, ErrorCode::InvalidRequest, 400);
}

/// The TS `{ list: async () => entries, remove: async () => false }`.
struct Rows(Mutex<Vec<BotAllowedSourceEntry>>);

impl BotAllowListSource for Rows {
    fn list(&self, _: &str) -> BoxFut<'_, HostResult<Vec<BotAllowedSourceEntry>>> {
        let rows = self.0.lock().unwrap().clone();
        Box::pin(async move { Ok(rows) })
    }

    fn remove(&self, _: &str, _: &str) -> BoxFut<'_, HostResult<bool>> {
        Box::pin(async { Ok(false) })
    }
}

/// ts: complete oversized views are refused and aggregate byte capacity evicts whole snapshots
#[tokio::test]
async fn complete_oversized_views_are_refused_and_aggregate_byte_capacity_evicts_whole_snapshots() {
    let rows = |count: usize| -> Vec<BotAllowedSourceEntry> {
        let row = |n| BotAllowedSourceEntry {
            id: format!("folder_{n}"),
            bot_id: BOT.to_owned(),
            kind: "folder".to_owned(),
            what: "😀".repeat(200),
            created_at: "2026-11-04T12:00:00.000Z".to_owned(),
            uses: 0,
            last_used_at: None,
        };
        (0..count).map(row).collect()
    };
    let source = Arc::new(Rows(Mutex::new(rows(12_000))));
    let exists: aiden_remote_server::bots::allowed::BotExistsFn = Arc::new(|_| Box::pin(async { true }));
    let service = AidenRemoteBotAllowList::new(source.clone(), exists, Arc::new(|| AT));
    refused(service.list("phone", BOT, None).await, ErrorCode::PayloadTooLarge, 413);
    *source.0.lock().unwrap() = rows(2_000);
    let first = service.list("phone-0", BOT, None).await.unwrap();
    assert!(cursor(&first).is_some());
    for n in 1..=4 {
        service.list(&format!("phone-{n}"), BOT, None).await.unwrap();
    }
    refused(service.list("phone-0", BOT, cursor(&first)).await, ErrorCode::InvalidRequest, 400);
}

/// ts: all rules and folders can be removed; other devices retain only their historical display snapshot
#[tokio::test]
async fn all_rules_and_folders_can_be_removed_other_devices_retain_only_their_historical_display_snapshot() {
    let f = fixture(50, 3);
    let first = f.service.list("phone", BOT, None).await.unwrap();
    let peer = f.service.list("peer", BOT, None).await.unwrap();
    let second = f.service.list("phone", BOT, cursor(&first)).await.unwrap();
    let all: Vec<&str> = entries(&first).iter().chain(entries(&second)).filter_map(|row| text(row, "id")).collect();
    f.service.remove("phone", BOT, all[0]).await.unwrap();
    assert_eq!(entries(&f.service.list("peer", BOT, cursor(&peer)).await.unwrap()).len(), 3);
    for id in &all[1..] {
        f.service.remove("phone", BOT, id).await.unwrap();
    }
    assert_eq!(f.service.list("phone", BOT, None).await.unwrap(), json!({ "botId": BOT, "entries": [] }));
    assert!(f.rules.list_bot(Some(BOT)).unwrap().is_empty());
}
