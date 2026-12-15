//! port-of: main/services/bot-messages/ledger.test.ts

use std::io::Write as _;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_bots::messages::ledger::{
    BotMessageDelivery, BotMessageDeliveryStatus, BotMessageEffect, BotMessageEffectKind, BotMessageLedger,
    BotMessageLedgerOptions, BotMessageReplayInput, BotMessageReserve, bot_message_replay_hash,
    create_bot_message_ledger,
};
use aiden_bots::messages::shared::{BotMessageOutcome, bot_message_request_id};
use aiden_core::{IdSource, SequentialIds};
use tempfile::TempDir;

const NOW: i64 = 1_793_707_200_000;

struct Fixture {
    _temp: TempDir,
    file: PathBuf,
    now: Arc<AtomicI64>,
    ids: SequentialIds,
}

impl Fixture {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let file = temp.path().join("bots").join("bot-messages.json");
        Self { _temp: temp, file, now: Arc::new(AtomicI64::new(NOW)), ids: SequentialIds::new(1, 0) }
    }

    fn current(&self) -> i64 {
        self.now.load(Ordering::SeqCst)
    }

    fn ledger(&self) -> Arc<dyn BotMessageLedger> {
        let file = self.file.clone();
        let now = Arc::clone(&self.now);
        create_bot_message_ledger(BotMessageLedgerOptions::new(
            move || file.clone(),
            move || now.load(Ordering::SeqCst),
        ))
    }

    fn clock(&mut self, ms: i64) {
        self.now.fetch_add(ms, Ordering::SeqCst);
    }

    fn row(&mut self, from: &str, to: &str) -> BotMessageDelivery {
        delivery_with(&self.ids, from, to, self.current())
    }
}

fn delivery_with(ids: &SequentialIds, from: &str, to: &str, now: i64) -> BotMessageDelivery {
    let id = ids.uuid();
    BotMessageDelivery {
        id: id.clone(),
        from_bot_id: from.to_owned(),
        to_bot_id: to.to_owned(),
        from_name: from.to_owned(),
        to_name: to.to_owned(),
        hop: 1,
        parent_delivery_id: None,
        child_delivery_id: None,
        target_request_id: bot_message_request_id(from, 1, &id),
        submission_id: None,
        created_at: now,
        deadline: now + 1_800_000,
        settled_at: None,
        status: BotMessageDeliveryStatus::Delivered,
        outcome: None,
        message: "hello".to_owned(),
        initial_answer: None,
        child_outcome: None,
        parent_fallback_outcome: None,
        child_reserved: None,
        replay_target: None,
        task_id: None,
        waiting: Vec::new(),
        effects: vec![BotMessageEffect {
            id: format!("{id}:target"),
            kind: BotMessageEffectKind::Target,
            bot_id: to.to_owned(),
            request_id: Some(bot_message_request_id(from, 1, &id)),
            text: Some("hello".to_owned()),
            data: None,
            submission_id: None,
            acknowledged_at: None,
        }],
    }
}

fn settle(ledger: &Arc<dyn BotMessageLedger>, now: i64, id: &str) -> Option<BotMessageDelivery> {
    ledger
        .update(id, &mut |row| {
            let mut next = row.clone();
            next.status = BotMessageDeliveryStatus::Answered;
            next.settled_at = Some(now);
            next.outcome = Some(BotMessageOutcome::Silent);
            next.effects = row
                .effects
                .iter()
                .map(|effect| BotMessageEffect { acknowledged_at: Some(now), ..effect.clone() })
                .collect();
            next
        })
        .expect("settle")
}

fn refused_reason(result: &BotMessageReserve) -> Option<&'static str> {
    match result {
        BotMessageReserve::Refused(hit) => Some(match hit.reason {
            aiden_bots::messages::ledger::BotMessageLimitReason::InFlight => "in_flight",
            aiden_bots::messages::ledger::BotMessageLimitReason::Burst => "burst",
            aiden_bots::messages::ledger::BotMessageLimitReason::PairDaily => "pair_daily",
            aiden_bots::messages::ledger::BotMessageLimitReason::OncePerTurn => "once_per_turn",
            aiden_bots::messages::ledger::BotMessageLimitReason::Capacity => "capacity",
        }),
        BotMessageReserve::Row { .. } => None,
    }
}

fn read(path: &Path) -> String {
    std::fs::read_to_string(path).expect("read")
}

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().expect("parent")).expect("mkdir");
    let mut file = std::fs::File::create(path).expect("create");
    file.write_all(text.as_bytes()).expect("write");
}

/// ts: opposite direction quota admission at 29 is atomic across ledger instances
#[test]
fn opposite_direction_quota_admission_at_29_is_atomic_across_ledger_instances() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    for i in 0..29 {
        let row = if i % 2 == 1 { f.row("A", "B") } else { f.row("B", "A") };
        ledger.reserve(row.clone()).expect("reserve");
        settle(&ledger, f.current(), &row.id);
        f.clock(301_000);
    }
    let first = ledger.reserve(f.row("A", "B")).expect("reserve");
    let second = f.ledger().reserve(f.row("B", "A")).expect("reserve");
    let admitted = [&first, &second].iter().filter(|result| matches!(result, BotMessageReserve::Row { .. })).count();
    let refused = [&first, &second].iter().filter(|result| refused_reason(result) == Some("pair_daily")).count();
    assert_eq!(admitted, 1);
    assert_eq!(refused, 1);
    let mode = std::fs::metadata(&f.file).expect("stat").permissions().mode() & 0o777;
    assert_eq!(mode, 0o600);
}

/// ts: one child reservation and three in-flight slots are atomic
#[test]
fn one_child_reservation_and_three_in_flight_slots_are_atomic() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let parent = f.row("A", "B");
    ledger.reserve(parent.clone()).expect("reserve");
    let mut first_child = f.row("B", "C");
    first_child.hop = 2;
    first_child.parent_delivery_id = Some(parent.id.clone());
    let mut second_child = f.row("B", "D");
    second_child.hop = 2;
    second_child.parent_delivery_id = Some(parent.id.clone());
    let first = ledger.reserve(first_child).expect("reserve");
    let second = ledger.reserve(second_child).expect("reserve");
    let admitted = [&first, &second].iter().filter(|result| matches!(result, BotMessageReserve::Row { .. })).count();
    let refused = [&first, &second].iter().filter(|result| refused_reason(result) == Some("once_per_turn")).count();
    assert_eq!(admitted, 1);
    assert_eq!(refused, 1);
    ledger.reserve(f.row("A", "C")).expect("reserve");
    ledger.reserve(f.row("A", "D")).expect("reserve");
    assert_eq!(refused_reason(&ledger.reserve(f.row("A", "E")).expect("reserve")), Some("in_flight"));
}

/// ts: the twentieth send starts a durable ten-minute cooldown
#[test]
fn the_twentieth_send_starts_a_durable_ten_minute_cooldown() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    for i in 0..20 {
        let row = f.row("A", &format!("B{i}"));
        assert!(matches!(ledger.reserve(row.clone()).expect("reserve"), BotMessageReserve::Row { .. }));
        settle(&ledger, f.current(), &row.id);
    }
    f.clock(6 * 60_000);
    let refusal = f.ledger().reserve(f.row("A", "last")).expect("reserve");
    match refusal {
        BotMessageReserve::Refused(hit) => {
            assert_eq!(hit.reason, aiden_bots::messages::ledger::BotMessageLimitReason::Burst);
            assert_eq!(hit.retry_after, Some(4 * 60_000));
        }
        BotMessageReserve::Row { .. } => panic!("expected a burst refusal"),
    }
    f.clock(4 * 60_000);
    assert!(matches!(f.ledger().reserve(f.row("A", "last")).expect("reserve"), BotMessageReserve::Row { .. }));
}

/// ts: replay receipts survive display pruning and mismatched replay fails closed
#[test]
fn replay_receipts_survive_display_pruning_and_mismatched_replay_fails_closed() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let first = f.row("A", "B");
    ledger.reserve(first.clone()).expect("reserve");
    settle(&ledger, f.current(), &first.id);
    for i in 0..502 {
        let row = f.row(&format!("A{i}"), &format!("B{i}"));
        ledger.reserve(row.clone()).expect("reserve");
        settle(&ledger, f.current(), &row.id);
    }
    assert_eq!(ledger.get(&first.id).expect("get"), None);
    match f.ledger().reserve(first.clone()).expect("replay") {
        BotMessageReserve::Row { row, created } => {
            assert_eq!(row, first);
            assert!(!created);
        }
        BotMessageReserve::Refused(hit) => panic!("unexpected refusal {hit:?}"),
    }
    let mut changed = first.clone();
    changed.message = "changed".to_owned();
    let error = ledger.reserve(changed).expect_err("mismatched replay fails");
    assert!(error.to_string().contains("does not match"), "{error}");
    // The original pair's count remains even though its first display row was pruned.
    for _ in 0..29 {
        f.clock(301_000);
        let row = f.row("A", "B");
        assert!(matches!(f.ledger().reserve(row.clone()).expect("reserve"), BotMessageReserve::Row { .. }));
        settle(&ledger, f.current(), &row.id);
    }
    assert_eq!(refused_reason(&f.ledger().reserve(f.row("A", "B")).expect("reserve")), Some("pair_daily"));
}

/// ts: capacity never evicts unfinished work and corruption preserves the file
#[test]
fn capacity_never_evicts_unfinished_work_and_corruption_preserves_the_file() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    for i in 0..500 {
        ledger.reserve(f.row(&format!("A{i}"), &format!("B{i}"))).expect("reserve");
    }
    assert_eq!(refused_reason(&ledger.reserve(f.row("A", "B")).expect("reserve")), Some("capacity"));
    write(&f.file, "broken");
    let error = f.ledger().open().expect_err("corrupt ledger");
    assert!(error.to_string().contains("bookkeeping is unavailable"), "{error}");
}

/// ts: terminal compare-and-set retains pending effects and deletion fences writers
#[test]
fn terminal_compare_and_set_retains_pending_effects_and_deletion_fences_writers() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let row = f.row("A", "B");
    ledger.reserve(row.clone()).expect("reserve");
    for (status, outcome) in [
        (BotMessageDeliveryStatus::Answered, BotMessageOutcome::Silent),
        (BotMessageDeliveryStatus::Expired, BotMessageOutcome::Expired),
    ] {
        ledger
            .update(&row.id, &mut |current| {
                let mut next = current.clone();
                next.status = status;
                next.outcome = Some(outcome);
                next
            })
            .expect("update");
    }
    assert_eq!(ledger.get(&row.id).expect("get").expect("row").status, BotMessageDeliveryStatus::Answered);
    assert_eq!(ledger.open().expect("open").len(), 1);
    ledger.forget_bot("B").expect("forget");
    assert_eq!(ledger.get(&row.id).expect("get"), None);
    assert_eq!(ledger.update(&row.id, &mut |current| current.clone()).expect("update"), None);
    let error = ledger.reserve(row).expect_err("deleted bot");
    assert!(error.to_string().contains("no longer exists"), "{error}");
}

/// ts: unchanged transitions do not rewrite the ledger
#[test]
fn unchanged_transitions_do_not_rewrite_the_ledger() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let row = f.row("A", "B");
    ledger.reserve(row.clone()).expect("reserve");
    let before = std::fs::metadata(&f.file).expect("stat");
    ledger.update(&row.id, &mut |current| current.clone()).expect("update");
    let after = std::fs::metadata(&f.file).expect("stat");
    assert_eq!(after.ino(), before.ino());
    assert_eq!(after.modified().expect("mtime"), before.modified().expect("mtime"));
}

/// ts: corrupt ledger deletion preserves the file and rolls deferred purges forward after repair
#[test]
fn corrupt_ledger_deletion_preserves_the_file_and_rolls_deferred_purges_forward_after_repair() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let row = f.row("A", "B");
    ledger.reserve(row.clone()).expect("reserve");
    let good = read(&f.file);
    write(&f.file, "corrupt private bookkeeping");
    assert_eq!(ledger.forget_bot("B").expect("forget"), Vec::new());
    assert_eq!(read(&f.file), "corrupt private bookkeeping");
    let directory = f.file.parent().expect("parent").join(".bot-messages.json.pending-purges");
    let markers: Vec<PathBuf> =
        std::fs::read_dir(&directory).expect("markers").map(|entry| entry.expect("entry").path()).collect();
    assert_eq!(markers.len(), 1);
    let marker = &markers[0];
    let saved: aiden_json::Value = aiden_json::parse(&read(marker)).expect("marker json");
    assert_eq!(saved.as_str(), Some("B"));
    assert_eq!(std::fs::metadata(&directory).expect("stat").permissions().mode() & 0o777, 0o700);
    assert_eq!(std::fs::metadata(marker).expect("stat").permissions().mode() & 0o777, 0o600);
    let error = f.ledger().reserve(f.row("A", "B")).expect_err("damaged bookkeeping");
    assert!(error.to_string().contains("bookkeeping"), "{error}");
    write(&f.file, &good);
    assert_eq!(f.ledger().get(&row.id).expect("get"), None);
    let error = f.ledger().reserve(f.row("A", "B")).expect_err("purged bot");
    assert!(error.to_string().contains("no longer exists"), "{error}");
    let open = f.ledger().open().expect("open");
    assert_eq!(open.first().and_then(|row| row.outcome), Some(BotMessageOutcome::Failed));
}

/// ts: damaged purge markers preserve evidence without blocking durable concurrent deletions
#[test]
fn damaged_purge_markers_preserve_evidence_without_blocking_durable_concurrent_deletions() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let prior = f.row("A", "B");
    let next = f.row("C", "D");
    let same = f.row("E", "B");
    let kept = f.row("F", "G");
    for row in [&prior, &next, &same, &kept] {
        ledger.reserve(row.clone()).expect("reserve");
    }
    let good = read(&f.file);
    write(&f.file, "damaged main ledger");
    ledger.forget_bot("B").expect("forget");
    write(&f.file, &good);
    let directory = f.file.parent().expect("parent").join(".bot-messages.json.pending-purges");
    let first_marker = std::fs::read_dir(&directory)
        .expect("markers")
        .map(|entry| entry.expect("entry").path())
        .next()
        .expect("marker");
    let saved = read(&first_marker);
    write(&first_marker, "{damaged purge intent");

    // A repeated deletion must also preserve its own damaged earlier marker.
    let d_removed = ledger.forget_bot("D").expect("forget D");
    let b_removed = f.ledger().forget_bot("B").expect("forget B");
    assert_eq!(d_removed, Vec::new());
    assert_eq!(b_removed, Vec::new());
    assert_eq!(read(&first_marker), "{damaged purge intent");
    assert_eq!(read(&f.file), good, "unreadable bookkeeping never partially rewrites the ledger");
    let markers: Vec<PathBuf> =
        std::fs::read_dir(&directory).expect("markers").map(|entry| entry.expect("entry").path()).collect();
    assert_eq!(markers.len(), 3);
    for marker in &markers {
        assert_eq!(std::fs::metadata(marker).expect("stat").permissions().mode() & 0o777, 0o600);
    }
    let d_hash = {
        use sha2::{Digest, Sha256};
        let mut out = String::new();
        for byte in Sha256::digest(b"D") {
            use std::fmt::Write as _;
            let _ = write!(out, "{byte:02x}");
        }
        out
    };
    assert!(
        markers.iter().any(|marker| {
            marker.file_name().map(|name| name.to_string_lossy().starts_with(&d_hash)).unwrap_or(false)
        })
    );

    // A fresh process has none of this module's in-memory tombstones.
    check_restart(&f, &prior, &next, &same, &kept, false);
    write(&first_marker, &saved);
    check_restart(&f, &prior, &next, &same, &kept, true);
}

fn check_restart(
    f: &Fixture,
    prior: &BotMessageDelivery,
    next: &BotMessageDelivery,
    same: &BotMessageDelivery,
    kept: &BotMessageDelivery,
    repaired: bool,
) {
    let ledger = f.ledger();
    if !repaired {
        assert!(ledger.open().is_err());
        assert!(ledger.reserve(prior.clone()).is_err());
        assert!(ledger.receipt(&next.id).is_err());
        return;
    }
    for row in [prior, next, same] {
        assert_eq!(ledger.get(&row.id).expect("get"), None);
        assert_eq!(ledger.receipt(&row.id).expect("receipt"), None);
        let error = ledger.reserve(row.clone()).expect_err("purged bot");
        assert!(error.to_string().contains("no longer exists"), "{error}");
    }
    assert_eq!(ledger.get(&kept.id).expect("get").expect("kept row").id, kept.id);
}

/// ts: receipts keep hashed replay identity without private messages and collect independently from display rows
#[test]
fn receipts_keep_hashed_replay_identity_without_private_messages_and_collect_independently() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let mut row = f.row("A", "B");
    row.message = "Private receipt text".to_owned();
    row.task_id = Some("41".to_owned());
    row.effects[0].text = Some(row.message.clone());
    ledger.reserve(row.clone()).expect("reserve");
    let receipt = ledger.receipt(&row.id).expect("receipt").expect("receipt");
    assert_eq!(receipt.task_id.as_deref(), Some("41"));
    assert!(!serde_json::to_string(&receipt).expect("json").contains(&row.message));
    ledger.collect_receipt(&row.id, "wrong-task").expect("collect");
    assert!(ledger.receipt(&row.id).expect("receipt").is_some());
    ledger.collect_receipt(&row.id, "41").expect("collect");
    assert_eq!(ledger.receipt(&row.id).expect("receipt"), None);
    assert_eq!(ledger.get(&row.id).expect("get").expect("row").message, row.message);
}

/// ts: replay hashes keep the same Unicode identity across English and Turkish processes
#[test]
fn replay_hashes_keep_the_same_unicode_identity_across_english_and_turkish_processes() {
    // 'Iİ' has the locale-independent fold 'ii' followed by COMBINING DOT ABOVE.
    let expected = "257d2d04f84629f77c6248fd9b9c24e9165a79ad4b9dc9d795327c2c8623df41";
    let hash = bot_message_replay_hash(&BotMessageReplayInput {
        from_bot_id: "A".to_owned(),
        target: "Iİ".to_owned(),
        message: "hello".to_owned(),
        hop: 1,
        parent_delivery_id: None,
    });
    assert_eq!(hash, expected);
    let other = bot_message_replay_hash(&BotMessageReplayInput {
        from_bot_id: "A".to_owned(),
        target: "ii\u{307}".to_owned(),
        message: "hello".to_owned(),
        hop: 1,
        parent_delivery_id: None,
    });
    assert_eq!(other, expected);
}

/// Rust-only: the daily pair limit counts this computer's calendar day, not UTC's
#[test]
fn the_daily_pair_limit_counts_the_local_calendar_day() {
    let mut f = Fixture::new();
    // 02:00 UTC is still the evening before in New York.
    f.now.store(1_793_757_600_000, Ordering::SeqCst);
    let file = f.file.clone();
    let now = Arc::clone(&f.now);
    let ledger = create_bot_message_ledger(
        BotMessageLedgerOptions::new(move || file.clone(), move || now.load(Ordering::SeqCst))
            .with_time_zone(|| "America/New_York".to_owned()),
    );
    let row = f.row("a", "b");
    ledger.reserve(row).expect("reserve");
    let book: serde_json::Value = serde_json::from_str(&read(&f.file)).expect("book");
    assert_eq!(book["counters"]["pairs"][0]["day"], "2026-11-03");
}

/// Rust-only: display retention keeps a settled row while the message that asked for it is still open
#[test]
fn display_retention_keeps_a_settled_child_while_its_parent_is_open() {
    let mut f = Fixture::new();
    let ledger = f.ledger();
    let parent = f.row("a", "b");
    let mut child = f.row("b", "c");
    child.hop = 2;
    child.parent_delivery_id = Some(parent.id.clone());
    ledger.reserve(parent.clone()).expect("parent");
    ledger.reserve(child.clone()).expect("child");
    settle(&ledger, f.current(), &child.id);
    let mut book: serde_json::Value = serde_json::from_str(&read(&f.file)).expect("book");
    let rows = book["rows"].as_array_mut().expect("rows");
    let settled = rows[1].clone();
    for index in 0..498 {
        let mut row = settled.clone();
        row["id"] = serde_json::json!(format!("settled-{index}"));
        row["fromBotId"] = serde_json::json!("x");
        row["parentDeliveryId"] = serde_json::Value::Null;
        row.as_object_mut().expect("row").remove("parentDeliveryId");
        rows.push(row);
    }
    write(&f.file, &book.to_string());
    let next = f.row("d", "e");
    ledger.reserve(next).expect("next");
    assert!(ledger.get(&child.id).expect("get").is_some(), "the open parent still points at it");
    assert!(ledger.get("settled-0").expect("get").is_none(), "the oldest unrelated row made room");
}
