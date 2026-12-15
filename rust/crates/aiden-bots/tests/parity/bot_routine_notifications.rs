//! port-of: main/services/bot-routine-notifications.test.ts

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicI64, Ordering};

use aiden_bots::delivery::{
    AlwaysNowGate, BotDeliveryAppendInput, BotDeliveryClass, BotDeliveryFunnel, BotDeliveryFunnelDeps,
    BotDeliveryInput, BotDeliveryLog, BotDeliveryRoutineTask, BotDeliveryRow,
};
use aiden_bots::routine_notifications::{
    BotNotificationFeed, BotNotificationFeedDeps, BotNotificationFeedOptions, BotRoutineNotificationList,
};
use serde_json::Value;
use tempfile::tempdir;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const NOW: i64 = 1_787_151_660_000; // 2026-08-19T15:01:00.000Z
const CREATED: i64 = 1_787_151_609_000; // 2026-08-19T15:00:09.000Z
const HOUR: i64 = 60 * 60 * 1_000;

fn base_row() -> BotDeliveryRow {
    BotDeliveryRow {
        bot_id: "bot_fixture_01".into(),
        class: BotDeliveryClass::RoutineResult,
        dedupe_key: "run_fixture_bot_01".into(),
        title: "Morning brief".into(),
        body: "Your first meeting is at 9:30 with Priya.".into(),
        routine_id: Some("task_fixture_routine_01".into()),
        request_id: Some("run_fixture_bot_01".into()),
        status: "succeeded".into(),
        created_at: CREATED,
        deliver_after: CREATED,
        ..BotDeliveryRow::default()
    }
}

struct Harness {
    _dir: tempfile::TempDir,
    profile: PathBuf,
    log: BotDeliveryLog,
    feed: BotNotificationFeed,
    clock: Arc<AtomicI64>,
}

impl Harness {
    fn new() -> Self {
        let dir = tempdir().unwrap();
        let profile = dir.path().to_path_buf();
        let p_c = profile.clone();
        let log = BotDeliveryLog::new(Arc::new(move || p_c.clone()), Arc::new(|| NOW));
        let clock = Arc::new(AtomicI64::new(NOW));
        let clk = clock.clone();
        let feed = BotNotificationFeed::new(BotNotificationFeedDeps {
            log: log.clone(),
            bot_name: Arc::new(|id| {
                Ok(Some(if id == "bot_fixture_01" { "Scout".into() } else { format!("Bot {id}") }))
            }),
            issue_kind: None,
            now: Arc::new(move || clk.load(Ordering::SeqCst)),
        });
        Self { _dir: dir, profile, log, feed, clock }
    }

    fn advance_to(&self, at: i64) {
        self.clock.store(at, Ordering::SeqCst);
    }
}

fn parse_iso_ms(s: &str) -> i64 {
    let dt = OffsetDateTime::parse(s, &Rfc3339).unwrap();
    (dt.unix_timestamp_nanos() / 1_000_000) as i64
}

/// ts: peer results join only the negotiated feed, retain root dedupe and respect quiet delivery
#[test]
fn peer_results_join_only_the_negotiated_feed_retain_root_dedupe_and_respect_quiet_delivery() {
    let h = Harness::new();
    let mut r1 = base_row();
    r1.class = BotDeliveryClass::PeerResult;
    r1.dedupe_key = "peer-root".into();
    r1.request_id = Some("peer-root".into());
    r1.routine_id = None;
    r1.status = "info".into();
    r1.title = format!("{}{}", "🗓".repeat(60), "X".repeat(80));
    r1.body = String::new();
    h.log.append(BotDeliveryAppendInput { row: r1, stamp_now: false }, None).unwrap();

    let mut r2 = base_row();
    r2.class = BotDeliveryClass::PeerResult;
    r2.dedupe_key = "peer-quiet".into();
    r2.request_id = Some("peer-quiet".into());
    r2.routine_id = None;
    r2.quiet = true;
    h.log.append(BotDeliveryAppendInput { row: r2, stamp_now: false }, None).unwrap();

    assert_eq!(h.feed.list(None, BotNotificationFeedOptions::default()).unwrap().notifications.len(), 0);
    assert_eq!(
        h.feed
            .list(None, BotNotificationFeedOptions { issues: true, ..Default::default() })
            .unwrap()
            .notifications
            .len(),
        0
    );
    let shown =
        h.feed.list(None, BotNotificationFeedOptions { peers: true, ..Default::default() }).unwrap().notifications;
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].id, "peer-root");
    assert_eq!(shown[0].kind.as_deref(), Some("peer"));
    assert_eq!(shown[0].routine_name.chars().count(), 120);
    assert_eq!(shown[0].preview, "Bot update ready.");
    assert!(shown[0].routine_id.is_none());
    assert!(shown[0].status.is_none());
}

/// ts: the feed serves the shared fixture's notification for a routine's visible reply
#[test]
fn the_feed_serves_the_shared_fixtures_notification_for_a_routines_visible_reply() {
    let fixture_path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../protocol/aiden-remote/v1/fixtures/contract.json");
    let raw: Value = serde_json::from_str(&std::fs::read_to_string(fixture_path).unwrap()).unwrap();
    let expected: BotRoutineNotificationList = serde_json::from_value(raw["botRoutineNotifications"].clone()).unwrap();

    let h = Harness::new();
    h.log.append(BotDeliveryAppendInput { row: base_row(), stamp_now: false }, None).unwrap();
    h.advance_to(NOW + 1);
    assert_eq!(h.feed.list(None, BotNotificationFeedOptions::default()).unwrap(), expected);
}

/// ts: lists due rows newest first, at most 100, after since
#[test]
fn lists_due_rows_newest_first_at_most_100_after_since() {
    let h = Harness::new();
    for i in 0..130 {
        let at = NOW - 200_000 + i * 1_000;
        let mut r = base_row();
        r.dedupe_key = format!("run-{i}");
        r.request_id = Some(format!("run-{i}"));
        r.created_at = at;
        r.deliver_after = at;
        h.log.append(BotDeliveryAppendInput { row: r, stamp_now: false }, None).unwrap();
    }
    let mut held = base_row();
    held.dedupe_key = "held".into();
    held.request_id = Some("held".into());
    held.created_at = NOW - 500;
    held.deliver_after = NOW + HOUR;
    h.log.append(BotDeliveryAppendInput { row: held, stamp_now: false }, None).unwrap();

    let all = h.feed.list(None, BotNotificationFeedOptions::default()).unwrap();
    assert_eq!(all.notifications.len(), 100);
    assert_eq!(all.notifications[0].id, "run-129");
    assert_eq!(all.notifications[99].id, "run-30");
    assert!(!all.notifications.iter().any(|n| n.id == "held"));

    let after = h.feed.list(Some(NOW - 200_000 + 50 * 1_000), BotNotificationFeedOptions::default()).unwrap();
    assert_eq!(after.notifications[0].id, "run-129");
    assert_eq!(after.notifications.len(), 79);
    assert_eq!(after.notifications.last().unwrap().id, "run-51");

    h.advance_to(NOW + HOUR);
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: h.log.clone(),
        gate: Arc::new(AlwaysNowGate),
        mac: Arc::new(|_| Ok(())),
        telegram: Arc::new(|_| Ok(())),
        now: Arc::new(|| NOW + HOUR),
        owns_peer_final: None,
        peer_publication: None,
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
    });
    let before_release = h.feed.list(Some(NOW), BotNotificationFeedOptions::default()).unwrap();
    assert!(before_release.notifications.is_empty());
    funnel.flush(NOW + HOUR).unwrap();
    h.advance_to(NOW + HOUR + 1);
    let after_release =
        h.feed.list(Some(parse_iso_ms(&before_release.now)), BotNotificationFeedOptions::default()).unwrap();
    assert_eq!(after_release.notifications.iter().map(|n| n.id.as_str()).collect::<Vec<_>>(), vec!["held"]);
    assert!(
        h.feed
            .list(Some(parse_iso_ms(&after_release.now)), BotNotificationFeedOptions::default())
            .unwrap()
            .notifications
            .is_empty()
    );
}

/// ts: never lists silent, skipped or blocked runs
#[test]
fn never_lists_silent_skipped_or_blocked_runs() {
    let h = Harness::new();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: h.log.clone(),
        gate: Arc::new(AlwaysNowGate),
        mac: Arc::new(|_| Ok(())),
        telegram: Arc::new(|_| Ok(())),
        now: Arc::new(|| NOW),
        owns_peer_final: None,
        peer_publication: None,
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
    });
    // Quiet routine (notify: false) logs both success and failure but never alerts phones
    funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot_fixture_01".into(),
            class: BotDeliveryClass::RoutineResult,
            required_capability: None,
            dedupe_key: "routine:routine-2:quiet-ok".into(),
            title: "Inbox sweep".into(),
            body: "Three new emails.".into(),
            status: "succeeded".into(),
            routine_task: Some(BotDeliveryRoutineTask { id: "routine-2".into(), notify: false }),
            request_id: Some("routine:routine-2:quiet-ok".into()),
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();
    funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot_fixture_01".into(),
            class: BotDeliveryClass::RoutineResult,
            required_capability: None,
            dedupe_key: "routine:routine-2:quiet-failed".into(),
            title: "Inbox sweep".into(),
            body: "boom".into(),
            status: "failed".into(),
            routine_task: Some(BotDeliveryRoutineTask { id: "routine-2".into(), notify: false }),
            request_id: Some("routine:routine-2:quiet-failed".into()),
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();
    assert_eq!(h.log.due(None, NOW).unwrap().len(), 2);
    assert!(h.feed.list(None, BotNotificationFeedOptions::default()).unwrap().notifications.is_empty());

    funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot_fixture_01".into(),
            class: BotDeliveryClass::RoutineResult,
            required_capability: None,
            dedupe_key: "routine:routine-1:loud".into(),
            title: "Inbox sweep".into(),
            body: "Hello.".into(),
            status: "succeeded".into(),
            routine_task: Some(BotDeliveryRoutineTask { id: "routine-1".into(), notify: true }),
            request_id: Some("routine:routine-1:loud".into()),
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();
    h.advance_to(NOW + 1);
    assert_eq!(h.feed.list(None, BotNotificationFeedOptions::default()).unwrap().notifications.len(), 1);
}

/// ts: a failure is announced with the fixed line, never its error text
#[test]
fn a_failure_is_announced_with_the_fixed_line_never_its_error_text() {
    let h = Harness::new();
    let mut r = base_row();
    r.body = "Provider at /Users/sam/key.txt said 401 Unauthorized.".into();
    r.status = "failed".into();
    h.log.append(BotDeliveryAppendInput { row: r, stamp_now: false }, None).unwrap();
    let list = h.feed.list(None, BotNotificationFeedOptions::default()).unwrap();
    assert_eq!(list.notifications[0].status.as_deref(), Some("failed"));
    assert_eq!(list.notifications[0].preview, "I couldn't finish this routine.");
}

/// ts: previews are cut to 160 characters and never carry local paths or key-shaped secrets
#[test]
fn previews_are_cut_to_160_characters_and_never_carry_local_paths_or_key_shaped_secrets() {
    let h = Harness::new();
    let mut r = base_row();
    r.body = format!(
        "Saved the report to /Users/sam/Library/Aiden/report.md using sk-abcdefghijklmnop1234. {}",
        "More detail. ".repeat(30)
    );
    h.log.append(BotDeliveryAppendInput { row: r, stamp_now: false }, None).unwrap();
    let n = &h.feed.list(None, BotNotificationFeedOptions::default()).unwrap().notifications[0];
    assert!(!n.preview.contains("/Users"));
    assert!(!n.preview.contains("sk-abcdef"));
    assert!(n.preview.starts_with("Saved the report to [path] using [redacted]."));
    assert!(n.preview.chars().count() <= 160);
}

/// ts: other delivery classes stay out of the routine feed
#[test]
fn other_delivery_classes_stay_out_of_the_routine_feed() {
    let h = Harness::new();
    let mut iss = base_row();
    iss.class = BotDeliveryClass::Issue;
    iss.dedupe_key = "issue-1".into();
    iss.request_id = None;
    iss.title = "Needs a sign-in".into();
    h.log.append(BotDeliveryAppendInput { row: iss, stamp_now: false }, None).unwrap();
    h.log.append(BotDeliveryAppendInput { row: base_row(), stamp_now: false }, None).unwrap();
    assert_eq!(
        h.feed
            .list(None, BotNotificationFeedOptions::default())
            .unwrap()
            .notifications
            .iter()
            .map(|n| n.id.as_str())
            .collect::<Vec<_>>(),
        vec!["run_fixture_bot_01"]
    );
}

/// ts: a suppressed row is kept but never reaches the feed
#[test]
fn a_suppressed_row_is_kept_but_never_reaches_the_feed() {
    let h = Harness::new();
    let mut r = base_row();
    r.suppressed = true;
    h.log.append(BotDeliveryAppendInput { row: r, stamp_now: false }, None).unwrap();
    assert!(h.log.find("bot_fixture_01", "run_fixture_bot_01").unwrap().unwrap().suppressed);
    assert!(h.feed.list(None, BotNotificationFeedOptions::default()).unwrap().notifications.is_empty());
}

/// ts: a bot:issues reader also gets the Bot's issue cards, with no routine fields
#[test]
fn a_bot_issues_reader_also_gets_the_bots_issue_cards_with_no_routine_fields() {
    let h = Harness::new();
    let mut iss = base_row();
    iss.class = BotDeliveryClass::Issue;
    iss.dedupe_key = "issue:issue_card_1".into();
    iss.request_id = None;
    iss.routine_id = None;
    iss.title = "Gmail needs reconnecting".into();
    iss.body = "The morning check couldn't reach Gmail. Reconnect it, and the briefing can run again.".into();
    iss.status = "info".into();
    iss.created_at = 1_787_151_630_000;
    iss.deliver_after = 1_787_151_630_000;
    let (row, _) = h.log.append(BotDeliveryAppendInput { row: iss, stamp_now: false }, None).unwrap();
    h.log.append(BotDeliveryAppendInput { row: base_row(), stamp_now: false }, None).unwrap();

    assert_eq!(
        h.feed
            .list(None, BotNotificationFeedOptions::default())
            .unwrap()
            .notifications
            .iter()
            .map(|n| n.id.as_str())
            .collect::<Vec<_>>(),
        vec!["run_fixture_bot_01"]
    );
    let with_issues = h.feed.list(None, BotNotificationFeedOptions { issues: true, ..Default::default() }).unwrap();
    assert_eq!(
        with_issues.notifications.iter().map(|n| n.kind.as_deref().unwrap_or("routine")).collect::<Vec<_>>(),
        vec!["issue", "routine"]
    );
    let card = &with_issues.notifications[0];
    assert_eq!(card.id, row.id);
    assert_eq!(card.kind.as_deref(), Some("issue"));
    assert_eq!(card.routine_name, "Gmail needs reconnecting");
    assert!(card.routine_id.is_none());
    assert!(card.status.is_none());
}

/// ts: bot_message rows reach only messaging holders as bounded redacted message notifications
#[test]
fn bot_message_rows_reach_only_messaging_holders_as_bounded_redacted_message_notifications() {
    let h = Harness::new();
    let mut m = base_row();
    m.class = BotDeliveryClass::BotMessage;
    m.dedupe_key = "msg".into();
    m.request_id = Some("delivery-msg".into());
    m.routine_id = None;
    m.title = "COS replied".into();
    m.body = format!("Saved answer at /Users/sam/private.txt {}", "answer ".repeat(100));
    h.log.append(BotDeliveryAppendInput { row: m, stamp_now: false }, None).unwrap();
    assert!(h.feed.list(None, BotNotificationFeedOptions::default()).unwrap().notifications.is_empty());
    assert!(
        h.feed
            .list(None, BotNotificationFeedOptions { issues: true, ..Default::default() })
            .unwrap()
            .notifications
            .is_empty()
    );
    let rows =
        h.feed.list(None, BotNotificationFeedOptions { messaging: true, ..Default::default() }).unwrap().notifications;
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind.as_deref(), Some("message"));
    assert_eq!(rows[0].routine_name, "COS replied");
    assert!(rows[0].routine_id.is_none());
    assert!(rows[0].status.is_none());
    assert!(rows[0].preview.chars().count() <= 160);
    assert!(!rows[0].preview.contains("/Users/sam"));
}

/// ts: Bot status notifications do not repeat the status as both title and body
#[test]
fn bot_status_notifications_do_not_repeat_the_status_as_both_title_and_body() {
    let h = Harness::new();
    let mut m = base_row();
    m.class = BotDeliveryClass::BotMessage;
    m.dedupe_key = "status".into();
    m.routine_id = None;
    m.title = "COS couldn't answer.".into();
    m.body = "COS couldn't answer.".into();
    h.log.append(BotDeliveryAppendInput { row: m, stamp_now: false }, None).unwrap();
    let rows =
        h.feed.list(None, BotNotificationFeedOptions { messaging: true, ..Default::default() }).unwrap().notifications;
    assert_eq!(rows[0].routine_name, "Bot message");
    assert_eq!(rows[0].preview, "COS couldn't answer.");
}

/// ts: access issue alerts need access capability while ordinary and missing historical issues keep their behavior
#[test]
fn access_issue_alerts_need_access_capability_while_ordinary_and_missing_historical_issues_keep_their_behavior() {
    let h = Harness::new();
    let kinds = HashMap::from([
        ("access_1".to_owned(), "access_needed".to_owned()),
        ("ordinary_1".to_owned(), "run_stalled".to_owned()),
    ]);
    let feed = BotNotificationFeed::new(BotNotificationFeedDeps {
        log: h.log.clone(),
        bot_name: Arc::new(|_| Ok(Some("Scout".into()))),
        issue_kind: Some(Arc::new(move |_, id| Ok(kinds.get(id).cloned()))),
        now: Arc::new(|| NOW),
    });
    for id in ["access_1", "ordinary_1", "historical_1"] {
        let mut r = base_row();
        r.class = BotDeliveryClass::Issue;
        r.dedupe_key = format!("issue:{id}");
        r.request_id = Some(id.into());
        h.log.append(BotDeliveryAppendInput { row: r, stamp_now: false }, None).unwrap();
    }
    let mut legacy: Vec<String> = feed
        .list(None, BotNotificationFeedOptions { issues: true, ..Default::default() })
        .unwrap()
        .notifications
        .into_iter()
        .map(|n| n.id)
        .collect();
    legacy.sort();
    assert_eq!(legacy, vec!["historical_1", "ordinary_1"]);
    let mut full: Vec<String> = feed
        .list(None, BotNotificationFeedOptions { issues: true, access_requests: true, ..Default::default() })
        .unwrap()
        .notifications
        .into_iter()
        .map(|n| n.id)
        .collect();
    full.sort();
    assert_eq!(full, vec!["access_1", "historical_1", "ordinary_1"]);
    assert!(
        feed.list(None, BotNotificationFeedOptions { access_requests: true, ..Default::default() })
            .unwrap()
            .notifications
            .is_empty()
    );
}

/// ts: persisted access issue audience survives restart and pruning of the issue record
#[test]
fn persisted_access_issue_audience_survives_restart_and_pruning_of_the_issue_record() {
    let h = Harness::new();
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log: h.log.clone(),
        gate: Arc::new(AlwaysNowGate),
        mac: Arc::new(|_| Ok(())),
        telegram: Arc::new(|_| Ok(())),
        now: Arc::new(|| NOW),
        owns_peer_final: None,
        peer_publication: None,
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
    });
    funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot_fixture_01".into(),
            class: BotDeliveryClass::Issue,
            required_capability: Some("bot:access-requests".into()),
            dedupe_key: "issue:retained_access".into(),
            title: "Allow Reports".into(),
            body: "Prepare the report.".into(),
            status: "info".into(),
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();
    funnel
        .deliver(&BotDeliveryInput {
            bot_id: "bot_fixture_01".into(),
            class: BotDeliveryClass::Issue,
            required_capability: None,
            dedupe_key: "issue:ordinary".into(),
            title: "Run stalled".into(),
            body: "Check the run.".into(),
            status: "info".into(),
            routine_task: None,
            request_id: None,
            chat_id: None,
            quiet: None,
            publication: None,
        })
        .unwrap();

    let p = h.profile.clone();
    let reloaded = BotDeliveryLog::new(Arc::new(move || p.clone()), Arc::new(|| NOW));
    assert_eq!(
        reloaded.find("bot_fixture_01", "issue:retained_access").unwrap().unwrap().required_capability.as_deref(),
        Some("bot:access-requests")
    );
    let feed = BotNotificationFeed::new(BotNotificationFeedDeps {
        log: reloaded,
        bot_name: Arc::new(|_| Ok(Some("Scout".into()))),
        issue_kind: Some(Arc::new(|_, _| Ok(None))),
        now: Arc::new(|| NOW + 1),
    });
    let legacy = feed.list(None, BotNotificationFeedOptions { issues: true, ..Default::default() }).unwrap();
    assert_eq!(legacy.notifications.iter().map(|n| n.routine_name.as_str()).collect::<Vec<_>>(), vec!["Run stalled"]);
    let holder = feed
        .list(None, BotNotificationFeedOptions { issues: true, access_requests: true, ..Default::default() })
        .unwrap();
    let mut names: Vec<String> = holder.notifications.iter().map(|n| n.routine_name.clone()).collect();
    names.sort();
    assert_eq!(names, vec!["Allow Reports", "Run stalled"]);
    assert!(!serde_json::to_string(&holder).unwrap().contains("requiredCapability"));
}

/// ts: mixed delivery classes honor independent peer, messaging and access-request audiences
#[test]
fn mixed_delivery_classes_honor_independent_peer_messaging_and_access_request_audiences() {
    let h = Harness::new();
    let cursor = NOW - 1_000;
    let items = [
        (BotDeliveryClass::RoutineResult, "routine", Some("routine"), Some("task_1"), None, false),
        (BotDeliveryClass::PeerResult, "peer", Some("peer"), None, None, false),
        (BotDeliveryClass::BotMessage, "message", Some("message"), None, None, false),
        (BotDeliveryClass::Issue, "issue:ordinary", Some("ordinary"), None, None, false),
        (BotDeliveryClass::Issue, "issue:access", Some("access"), None, Some("bot:access-requests"), false),
        (BotDeliveryClass::PeerResult, "quiet-peer", Some("quiet-peer"), None, None, true),
        (BotDeliveryClass::BotMessage, "quiet-message", Some("quiet-message"), None, None, true),
    ];
    for (idx, (class, key, req, rid, cap, quiet)) in items.into_iter().enumerate() {
        let at = cursor + 1 + idx as i64;
        let mut r = base_row();
        r.class = class;
        r.dedupe_key = key.into();
        r.request_id = req.map(str::to_owned);
        r.routine_id = rid.map(str::to_owned);
        r.required_capability = cap.map(str::to_owned);
        r.quiet = quiet;
        r.created_at = at;
        r.deliver_after = at;
        h.log.append(BotDeliveryAppendInput { row: r, stamp_now: false }, None).unwrap();
    }
    let ids = |opts: BotNotificationFeedOptions| -> Vec<String> {
        let mut v: Vec<String> =
            h.feed.list(Some(cursor), opts).unwrap().notifications.into_iter().map(|n| n.id).collect();
        v.sort();
        v
    };
    assert_eq!(ids(BotNotificationFeedOptions::default()), vec!["routine"]);
    assert_eq!(ids(BotNotificationFeedOptions { peers: true, ..Default::default() }), vec!["peer", "routine"]);
    assert_eq!(ids(BotNotificationFeedOptions { messaging: true, ..Default::default() }), vec!["message", "routine"]);
    assert_eq!(ids(BotNotificationFeedOptions { issues: true, ..Default::default() }), vec!["ordinary", "routine"]);
    assert_eq!(ids(BotNotificationFeedOptions { access_requests: true, ..Default::default() }), vec!["routine"]);
    assert_eq!(
        ids(BotNotificationFeedOptions { issues: true, access_requests: true, ..Default::default() }),
        vec!["access", "ordinary", "routine"]
    );
    let all_opts = BotNotificationFeedOptions { peers: true, messaging: true, issues: true, access_requests: true };
    let full = h.feed.list(Some(cursor), all_opts).unwrap().notifications;
    let mut full_ids: Vec<String> = full.iter().map(|n| n.id.clone()).collect();
    full_ids.sort();
    assert_eq!(full_ids, vec!["access", "message", "ordinary", "peer", "routine"]);
    assert_eq!(full_ids.iter().collect::<HashSet<_>>().len(), 5);
    assert!(h.feed.list(Some(NOW), all_opts).unwrap().notifications.is_empty());
}

/// Rust-only: a phone preview hides every path and token shape the desktop hides
/// (`redactRemoteText`, expected values from the TypeScript)
#[test]
fn previews_hide_every_path_and_token_shape() {
    use aiden_bots::routine_notifications::redact_remote_text;
    let shown = |text: &str| redact_remote_text(text, 400);
    assert_eq!(shown("Saved to file:///Users/ana/notes.md, done"), "Saved to [path] done");
    assert_eq!(shown("(/var/log/app.log) and /Volumes/Disk/x and /tmp/y"), "([path]) and [path] and [path]");
    assert_eq!(shown("See C:\\\\Users\\ana\\x.txt"), "See [path]");
    assert_eq!(shown("密钥AIzaSyA1234567890abcdef and ghp_abcdefghijkl1234"), "密钥[redacted] and [redacted]");
    assert_eq!(redact_remote_text("  one\ntwo three  ", 8), "one\ntwo");
}
