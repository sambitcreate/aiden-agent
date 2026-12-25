//! port-of: main/services/bot-delivery/gate.test.ts

use std::sync::Arc;
use std::sync::atomic::{AtomicI64, AtomicUsize, Ordering};

use aiden_bots::bot_store::{BotStore, BotStoreOptions};
use aiden_bots::delivery::gate::{
    BotDeliveryDecision, BotDeliveryGateInput, counted_today, decide_bot_delivery, quiet_hours_end,
};
use aiden_bots::delivery::{
    BotDeliveryClass, BotDeliveryFunnel, BotDeliveryFunnelDeps, BotDeliveryInput, BotDeliveryLog, BotDeliveryOutcome,
    BotDeliveryRow, StoredBotDeliveryGate,
};
use aiden_bots::types::{
    BotCreateInput, BotInterruptions, BotQuietHours, BotUpdateInput, default_bot_interruptions, parse_bot_interruptions,
};
use aiden_json::json;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

const UTC: &str = "UTC";

fn parse_ms(at: &str) -> i64 {
    OffsetDateTime::parse(at, &Rfc3339).unwrap().unix_timestamp() * 1000
}

struct DecideOptions {
    class: BotDeliveryClass,
    sent_today: u32,
    settings: BotInterruptions,
    time_zone: String,
}

impl Default for DecideOptions {
    fn default() -> Self {
        Self {
            class: BotDeliveryClass::RoutineResult,
            sent_today: 0,
            settings: default_bot_interruptions(),
            time_zone: UTC.to_owned(),
        }
    }
}

fn decide(at: &str, options: DecideOptions) -> BotDeliveryDecision {
    decide_bot_delivery(&BotDeliveryGateInput {
        settings: &options.settings,
        class: options.class,
        bot_id: "bot-1",
        now: parse_ms(at),
        time_zone: &options.time_zone,
        sent_today: options.sent_today,
    })
}

/// ts: defers a routine result at 23:00 until 07:00 the next day
#[test]
fn defers_a_routine_result_at_2300_until_0700_the_next_day() {
    assert_eq!(
        decide("2026-10-27T23:00:00Z", DecideOptions::default()),
        BotDeliveryDecision::Defer { until: parse_ms("2026-10-28T07:00:00Z") }
    );
    assert_eq!(
        decide("2026-10-28T03:30:00Z", DecideOptions::default()),
        BotDeliveryDecision::Defer { until: parse_ms("2026-10-28T07:00:00Z") }
    );
    assert_eq!(decide("2026-10-28T07:00:00Z", DecideOptions::default()), BotDeliveryDecision::Now);
}

/// ts: quiet hours across the spring DST change still end at 07:00 local
#[test]
fn quiet_hours_across_the_spring_dst_change_still_end_at_0700_local() {
    let at = parse_ms("2027-03-14T06:00:00Z");
    let end = quiet_hours_end(&default_bot_interruptions(), at, "America/New_York");
    assert_eq!(end, parse_ms("2027-03-14T11:00:00Z"));
    let decision = decide(
        "2027-03-14T06:00:00Z",
        DecideOptions { time_zone: "America/New_York".to_owned(), ..Default::default() },
    );
    assert!(matches!(decision, BotDeliveryDecision::Defer { .. }));
}

/// ts: issues ignore the daily limit but wait out quiet hours
#[test]
fn issues_ignore_the_daily_limit_but_wait_out_quiet_hours() {
    assert_eq!(
        decide(
            "2026-10-27T12:00:00Z",
            DecideOptions { class: BotDeliveryClass::Issue, sent_today: 50, ..Default::default() }
        ),
        BotDeliveryDecision::Now
    );
    assert!(matches!(
        decide("2026-10-27T23:30:00Z", DecideOptions { class: BotDeliveryClass::Issue, ..Default::default() }),
        BotDeliveryDecision::Defer { .. }
    ));
}

/// ts: suppresses the sixth routine result of the day with one digest key per day
#[test]
fn suppresses_the_sixth_routine_result_of_the_day_with_one_digest_key_per_day() {
    assert_eq!(
        decide("2026-10-27T12:00:00Z", DecideOptions { sent_today: 4, ..Default::default() }),
        BotDeliveryDecision::Now
    );
    assert_eq!(
        decide("2026-10-27T12:00:00Z", DecideOptions { sent_today: 5, ..Default::default() }),
        BotDeliveryDecision::Suppress { reason: "daily_limit", digest_key: "digest:limit:2026-10-27".to_owned() }
    );
}

/// ts: a digest always goes out
#[test]
fn a_digest_always_goes_out() {
    assert_eq!(
        decide(
            "2026-10-27T23:30:00Z",
            DecideOptions { class: BotDeliveryClass::Digest, sent_today: 99, ..Default::default() }
        ),
        BotDeliveryDecision::Now
    );
}

/// ts: quietHours.enabled false never defers
#[test]
fn quiet_hours_enabled_false_never_defers() {
    let mut settings = default_bot_interruptions();
    settings.quiet_hours.enabled = false;
    assert_eq!(
        decide("2026-10-27T23:30:00Z", DecideOptions { settings, ..Default::default() }),
        BotDeliveryDecision::Now
    );
}

/// ts: start equal to end means no quiet hours
#[test]
fn start_equal_to_end_means_no_quiet_hours() {
    let mut settings = default_bot_interruptions();
    settings.quiet_hours.start = "09:00".to_owned();
    settings.quiet_hours.end = "09:00".to_owned();
    assert_eq!(
        decide("2026-10-27T09:30:00Z", DecideOptions { settings, ..Default::default() }),
        BotDeliveryDecision::Now
    );
}

/// ts: a daytime window that does not cross midnight
#[test]
fn a_daytime_window_that_does_not_cross_midnight() {
    let mut settings = default_bot_interruptions();
    settings.quiet_hours = BotQuietHours { enabled: true, start: "12:00".to_owned(), end: "14:00".to_owned() };
    assert_eq!(
        decide("2026-10-27T13:00:00Z", DecideOptions { settings: settings.clone(), ..Default::default() }),
        BotDeliveryDecision::Defer { until: parse_ms("2026-10-27T14:00:00Z") }
    );
    assert_eq!(
        decide("2026-10-27T15:00:00Z", DecideOptions { settings, ..Default::default() }),
        BotDeliveryDecision::Now
    );
}

/// ts: parseBotInterruptions rejects 24:00, dailyLimit 21 and extra keys
#[test]
fn parse_bot_interruptions_rejects_2400_daily_limit_21_and_extra_keys() {
    let valid = json!({"quietHours": {"enabled": true, "start": "22:00", "end": "07:00"}, "dailyLimit": 5});
    assert_eq!(
        parse_bot_interruptions(&valid).unwrap(),
        BotInterruptions {
            quiet_hours: BotQuietHours { enabled: true, start: "22:00".to_owned(), end: "07:00".to_owned() },
            daily_limit: 5
        }
    );
    assert!(
        parse_bot_interruptions(
            &json!({"quietHours": {"enabled": true, "start": "22:00", "end": "24:00"}, "dailyLimit": 5})
        )
        .is_err()
    );
    assert!(
        parse_bot_interruptions(
            &json!({"quietHours": {"enabled": true, "start": "22:00", "end": "07:00"}, "dailyLimit": 21})
        )
        .is_err()
    );
    assert!(
        parse_bot_interruptions(
            &json!({"quietHours": {"enabled": true, "start": "22:00", "end": "07:00"}, "dailyLimit": 5, "extra": true})
        )
        .is_err()
    );
    assert!(
        parse_bot_interruptions(
            &json!({"quietHours": {"enabled": true, "start": "22:00", "end": "07:00"}, "dailyLimit": 1.5})
        )
        .is_err()
    );
}

/// ts: rows sent inside one away digest count as one notification
#[test]
fn rows_sent_inside_one_away_digest_count_as_one_notification() {
    let day = parse_ms("2026-10-27T00:00:00Z");
    let row = |id: &str, covered_by: Option<&str>, suppressed: bool| BotDeliveryRow {
        id: id.to_owned(),
        bot_id: "b".to_owned(),
        class: BotDeliveryClass::RoutineResult,
        dedupe_key: id.to_owned(),
        title: "t".to_owned(),
        body: "b".to_owned(),
        status: "succeeded".to_owned(),
        created_at: day + 1,
        deliver_after: day + 7 * 3_600_000,
        released_at: Some(day + 7 * 3_600_000),
        covered_by: covered_by.map(str::to_owned),
        suppressed,
        ..Default::default()
    };
    let rows = vec![
        row("a", Some("d1"), false),
        row("b", Some("d1"), false),
        row("c", Some("d1"), false),
        row("e", None, false),
        row("s", None, true),
    ];
    assert_eq!(counted_today(&rows, day, day + 12 * 3_600_000), 2);
}

/// rust-only: a message held overnight waits on when the Bot's quiet hours were made longer meanwhile
/// (`reviewHeld` and `quietUntil` of `createBotDeliveryGate`, gate.ts:147-156).
#[test]
fn a_held_message_waits_for_quiet_hours_that_were_made_longer_meanwhile() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().to_path_buf();
    let bots = Arc::new(BotStore::new(BotStoreOptions::new(move || root.clone())));
    let bot = bots.create(&BotCreateInput::new("Scout", "Watch the release.")).unwrap();
    let now = Arc::new(AtomicI64::new(parse_ms("2026-10-27T23:00:00Z")));
    let clock: Arc<dyn Fn() -> i64 + Send + Sync> = {
        let now = Arc::clone(&now);
        Arc::new(move || now.load(Ordering::SeqCst))
    };
    let root = dir.path().to_path_buf();
    let log = BotDeliveryLog::new(Arc::new(move || root.clone()), Arc::clone(&clock));
    let shown = Arc::new(AtomicUsize::new(0));
    let banners = Arc::clone(&shown);
    let gate = StoredBotDeliveryGate { bots: Arc::clone(&bots), log: log.clone(), time_zone: || UTC.to_owned() };
    let funnel = BotDeliveryFunnel::new(BotDeliveryFunnelDeps {
        log,
        gate: Arc::new(gate),
        mac: Arc::new(move |_| {
            banners.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }),
        now: clock,
        owns_peer_final: None,
        peer_publication: None,
        peer_settled: None,
        peer_pending: None,
        bot_name: None,
        in_front: None,
        push: None,
    });
    let held = BotDeliveryInput {
        bot_id: bot.id.clone(),
        class: BotDeliveryClass::RoutineResult,
        required_capability: None,
        dedupe_key: "run-1".to_owned(),
        title: "Morning brief".to_owned(),
        body: "Two updates.".to_owned(),
        status: "succeeded".to_owned(),
        routine_task: None,
        request_id: None,
        chat_id: None,
        quiet: None,
        publication: None,
    };
    assert_eq!(funnel.deliver(&held).unwrap(), BotDeliveryOutcome::Deferred);
    let quiet_hours = BotQuietHours { enabled: true, start: "22:00".to_owned(), end: "09:00".to_owned() };
    bots.update(&BotUpdateInput {
        id: bot.id,
        expected_revision: bot.revision,
        name: bot.name,
        description: bot.description,
        instructions: bot.instructions,
        avatar: bot.avatar,
        chat_activity: None,
        interruptions: Some(BotInterruptions { quiet_hours, daily_limit: 5 }),
        self_wake_ups: None,
        accepts_bot_messages: None,
        messages_other_bots: None,
        thinking_level: None,
    })
    .unwrap();

    let nine = parse_ms("2026-10-28T09:00:00Z");
    now.store(parse_ms("2026-10-28T07:30:00Z"), Ordering::SeqCst);
    assert_eq!(funnel.flush(now.load(Ordering::SeqCst)).unwrap(), Some(nine));
    assert_eq!(shown.load(Ordering::SeqCst), 0);
    now.store(nine, Ordering::SeqCst);
    assert_eq!(funnel.flush(nine).unwrap(), None);
    assert_eq!(shown.load(Ordering::SeqCst), 1);
}
