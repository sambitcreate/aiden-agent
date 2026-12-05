//! port-of: main/services/spending-core.test.ts
//!
//! TS pins `TZ=UTC`; the ledger here takes the UTC zone.

use aiden_generation_core::contracts::SpendingState;
use aiden_limits::spending::SpendingLimitsSettings;
use aiden_limits::spending_core::*;

use crate::support::{cents, json, utc, utc_zone};

fn now() -> f64 {
    utc(2026, 9, 26, 15, 0)
}

fn ledger() -> SpendingLedger {
    SpendingLedger::new(empty_spending_document(), utc_zone())
}

fn chat() -> SpendingOwner {
    SpendingOwner::chat("chat-1")
}

fn s() -> SpendingLimitsSettings {
    SpendingLimitsSettings::default()
}

/// ts: a chat stops after the request that crosses its limit, and Allow more adds the limit again
#[test]
fn a_chat_stops_after_the_crossing_request() {
    let mut ledger = ledger();
    let settings = SpendingLimitsSettings { chat_usd: Some(5.0), ..s() };
    ledger.record(&chat(), 3.9, &settings, now(), None);
    assert_eq!(ledger.status(ScopeKind::Chat, "chat-1", &settings, now()).unwrap().state, SpendingState::Under);
    assert_eq!(ledger.block(&chat(), &settings, now()), None);
    ledger.record(&chat(), 0.2, &settings, now(), None);
    assert_eq!(ledger.status(ScopeKind::Chat, "chat-1", &settings, now()).unwrap().state, SpendingState::Nearing);
    ledger.record(&chat(), 1.3, &settings, now(), None);
    let block = ledger.block(&chat(), &settings, now()).unwrap();
    assert_eq!((block.kind, block.allowed_usd, cents(block.spent_usd)), (SpendingBlockKind::Chat, 5.0, 5.4));
    assert_eq!(
        spending_block_message(&block, None),
        "This chat reached its $5.00 spending limit. Allow more to keep going."
    );

    let allowed = ledger.allow_more(ScopeKind::Chat, "chat-1", &settings, now()).unwrap();
    assert_eq!(allowed.extra_usd, 5.0);
    assert_eq!(allowed.state, SpendingState::Under);
    assert_eq!(ledger.block(&chat(), &settings, now()), None);
    assert_eq!(ledger.allow_more(ScopeKind::Chat, "chat-1", &settings, now()).unwrap().extra_usd, 5.0);
}

/// ts: without a limit nothing is shown or refused, and other chats are their own
#[test]
fn without_a_limit_nothing_is_shown_or_refused() {
    let mut ledger = ledger();
    ledger.record(&chat(), 50.0, &s(), now(), None);
    assert_eq!(ledger.status(ScopeKind::Chat, "chat-1", &s(), now()), None);
    assert_eq!(ledger.block(&chat(), &s(), now()), None);
    let ten = SpendingLimitsSettings { chat_usd: Some(10.0), ..s() };
    assert_eq!(ledger.block(&chat(), &ten, now()).unwrap().kind, SpendingBlockKind::Chat);
    assert_eq!(ledger.block(&SpendingOwner::chat("chat-2"), &ten, now()), None);
}

/// ts: a Bot's month starts over on the chosen day, and its own limit wins over the default
#[test]
fn a_bots_month_starts_over_on_the_chosen_day() {
    let zone = aiden_limits::zone::UTC;
    assert_eq!(
        spending_month(&zone, utc(2026, 9, 10, 0, 0), Some(15)),
        SpendingMonth { key: "2026-09-15".into(), start: utc(2026, 8, 15, 0, 0), end: utc(2026, 9, 15, 0, 0) }
    );
    assert_eq!(spending_month(&zone, utc(2026, 0, 3, 0, 0), Some(5)).key, "2025-12-05");
    assert_eq!(spending_month(&zone, utc(2026, 9, 1, 0, 0), None).key, "2026-10-01");

    let mut ledger = ledger();
    let settings = SpendingLimitsSettings { bot_month_usd: Some(20.0), month_start_day: Some(15), ..s() };
    let bot = SpendingOwner::bot("ada");
    ledger.record(&bot, 21.0, &settings, utc(2026, 9, 14, 23, 0), None);
    assert_eq!(ledger.block(&bot, &settings, utc(2026, 9, 14, 23, 0)).unwrap().kind, SpendingBlockKind::BotMonth);
    assert_eq!(ledger.block(&bot, &settings, utc(2026, 9, 15, 0, 0)), None);
    assert_eq!(ledger.status(ScopeKind::Bot, "ada", &settings, utc(2026, 9, 15, 0, 0)).unwrap().spent_usd, 0.0);

    ledger.record(&bot, 21.0, &settings, now(), None);
    ledger.set_bot_limit("ada", Some(Some(50.0)));
    assert_eq!(ledger.block(&bot, &settings, now()), None, "the Bot's own $50 applies");
    ledger.set_bot_limit("ada", Some(None));
    assert_eq!(ledger.status(ScopeKind::Bot, "ada", &settings, now()), None, "this Bot has no limit");
    ledger.set_bot_limit("ada", None);
    assert_eq!(ledger.block(&bot, &settings, now()).unwrap().allowed_usd, 20.0, "back to the default");
}

/// ts: a routine run has its own limit and also counts toward its Bot's month
#[test]
fn a_routine_run_has_its_own_limit() {
    let mut ledger = ledger();
    let settings = SpendingLimitsSettings { bot_month_usd: Some(10.0), routine_run_usd: Some(1.0), ..s() };
    let run1 = SpendingOwner::bot_run("ada", "routine:t1:100");
    let run2 = SpendingOwner::bot_run("ada", "routine:t1:200");
    ledger.record(&run1, 1.2, &settings, now(), None);
    assert_eq!(
        ledger.block(&run1, &settings, now()),
        Some(SpendingBlock { kind: SpendingBlockKind::Run, allowed_usd: 1.0, spent_usd: 1.2 })
    );
    assert!(
        spending_block_message(&ledger.block(&run1, &settings, now()).unwrap(), None)
            .ends_with("The next run starts fresh.")
    );
    assert_eq!(ledger.block(&run2, &settings, now()), None, "the next run starts fresh");
    assert_eq!(ledger.status(ScopeKind::Bot, "ada", &settings, now()).unwrap().spent_usd, 1.2);
    ledger.record(&run2, 9.0, &settings, now(), None);
    assert_eq!(ledger.block(&run2, &settings, now()).unwrap().kind, SpendingBlockKind::BotMonth);
    assert!(
        spending_block_message(&ledger.block(&run2, &settings, now()).unwrap(), Some("Ada"))
            .starts_with("Ada reached its $10.00 spending limit for this month.")
    );
}

/// ts: spend by Bot lists every Bot that spent this month, limit or not, most spent first
#[test]
fn spend_by_bot_lists_every_bot_that_spent_this_month() {
    let mut ledger = ledger();
    let settings = SpendingLimitsSettings { month_start_day: Some(15), ..s() };
    ledger.record(&SpendingOwner::bot("ada"), 30.0, &settings, utc(2026, 9, 14, 23, 0), None);
    ledger.record(&chat(), 7.0, &settings, now(), None);
    ledger.record(&SpendingOwner::bot("ada"), 1.5, &settings, now(), None);
    ledger.record(&SpendingOwner::bot_run("ada", "routine:t1:100"), 0.5, &settings, now(), None);
    ledger.record(&SpendingOwner::bot("grace"), 4.0, &settings, now(), None);
    ledger.set_bot_limit("grace", Some(Some(25.0)));
    ledger.record(&SpendingOwner::bot("idle"), 0.0, &settings, now(), None);

    let month = ledger.bot_month_spends(&settings, now());
    assert_eq!((month.period_start, month.period_end), (utc(2026, 9, 15, 0, 0), utc(2026, 10, 15, 0, 0)));
    let rows: Vec<(String, f64, Option<f64>)> =
        month.bots.iter().map(|b| (b.bot_id.clone(), cents(b.spent_usd), b.limit_usd)).collect();
    assert_eq!(rows, vec![("grace".into(), 4.0, Some(25.0)), ("ada".into(), 2.0, None)]);
    let with_default = SpendingLimitsSettings { bot_month_usd: Some(10.0), ..settings };
    let limits: Vec<(String, Option<f64>)> =
        ledger.bot_month_spends(&with_default, now()).bots.into_iter().map(|b| (b.bot_id, b.limit_usd)).collect();
    assert_eq!(limits, vec![("grace".into(), Some(25.0)), ("ada".into(), Some(10.0))]);
    assert!(ledger.bot_month_spends(&settings, utc(2026, 10, 16, 0, 0)).bots.is_empty());
}

/// ts: the saved document survives a reload and drops anything malformed
#[test]
fn the_saved_document_survives_a_reload() {
    let mut ledger = ledger();
    ledger.record(&chat(), 2.0, &s(), now(), None);
    ledger.record(&SpendingOwner::bot("ada"), 3.0, &s(), now(), None);
    ledger.set_bot_limit("ada", Some(Some(40.0)));
    let run = SpendingOwner::bot_run("ada", "routine:t1:100");
    ledger.record(&run, 1.2, &s(), now(), None);
    let text = ledger.snapshot().to_json();
    let reloaded = SpendingLedger::new(parse_spending_document(Some(&json(&text))), utc_zone());
    let five = SpendingLimitsSettings { chat_usd: Some(5.0), ..s() };
    assert_eq!(reloaded.status(ScopeKind::Chat, "chat-1", &five, now()).unwrap().spent_usd, 2.0);
    assert_eq!(reloaded.status(ScopeKind::Bot, "ada", &s(), now()).unwrap().limit_usd, 40.0);
    let one = SpendingLimitsSettings { routine_run_usd: Some(1.0), ..s() };
    assert_eq!(
        reloaded.block(&run, &one, now()),
        Some(SpendingBlock { kind: SpendingBlockKind::Run, allowed_usd: 1.0, spent_usd: 1.2 })
    );
    assert_eq!(reloaded.block(&SpendingOwner::bot_run("ada", "routine:t1:200"), &one, now()), None);

    let parsed = parse_spending_document(Some(&json(
        r#"{"version":1,"chats":{"__proto__":{"spentUsd":9},"ok":{"spentUsd":-4,"extraUsd":"x"}},"bots":{"bad":{"period":"October","spentUsd":1}},"botLimits":{"a":0,"b":null,"c":12.345},"runs":{"constructor":3,"routine:t1:1":"x","routine:t1:2":0.5}}"#,
    )));
    assert_eq!(
        parsed.to_json(),
        r#"{"version":1,"chats":{"ok":{"spentUsd":0,"extraUsd":0}},"bots":{},"botLimits":{"b":null,"c":12.35},"runs":{"routine:t1:2":0.5}}"#
    );
    assert!(parse_spending_document(Some(&json(r#"{"version":3,"chats":{"a":{"spentUsd":1}}}"#))).chats.is_empty());
}
