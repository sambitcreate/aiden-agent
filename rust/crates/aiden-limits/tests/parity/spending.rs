//! port-of: renderer/shared/spending.test.ts

use aiden_generation_core::contracts::{SpendingState, SpendingStatusView, UsageOwner};
use aiden_limits::spending::*;

use crate::support::json;

fn chat() -> SpendingStatusView {
    SpendingStatusView {
        owner: UsageOwner::Chat("chat-1".into()),
        period: "chat".into(),
        limit_usd: 5.0,
        extra_usd: 0.0,
        spent_usd: 4.1,
        state: SpendingState::Nearing,
        period_start: None,
        period_end: None,
    }
}

/// ts: a setting outside its bounds turns every limit off rather than guessing
#[test]
fn a_setting_outside_its_bounds_turns_every_limit_off() {
    assert_eq!(
        parse_spending_limits_settings(&json(r#"{"chatUsd":5,"botMonthUsd":20.004,"monthStartDay":15}"#)),
        Some(SpendingLimitsSettings {
            chat_usd: Some(5.0),
            bot_month_usd: Some(20.0),
            routine_run_usd: None,
            month_start_day: Some(15)
        })
    );
    assert_eq!(parse_spending_limits_settings(&json("{}")), Some(SpendingLimitsSettings::default()));
    for bad in [
        r#"{"chatUsd":0}"#,
        r#"{"chatUsd":-1}"#,
        r#"{"routineRunUsd":1e9}"#,
        r#"{"monthStartDay":29}"#,
        r#"{"chatUsd":5,"extra":1}"#,
        "null",
        "[]",
    ] {
        assert_eq!(parse_spending_limits_settings(&json(bad)), None, "{bad}");
    }
}

/// ts: a chat is nearing from 80% of what it may spend and reached at it
#[test]
fn a_chat_is_nearing_from_80_percent() {
    assert_eq!(spending_state(3.99, 5.0), SpendingState::Under);
    assert_eq!(spending_state(4.0, 5.0), SpendingState::Nearing);
    assert_eq!(spending_state(5.0, 5.0), SpendingState::Reached);
    assert_eq!(spending_state(5.4, 10.0), SpendingState::Under, "after Allow more the allowance is the limit twice");
}

/// ts: the notice names the chat or Bot, the amounts and the month
#[test]
fn the_notice_names_the_chat_or_bot() {
    assert_eq!(spending_notice(&SpendingStatusView { state: SpendingState::Under, ..chat() }, None), None);
    assert_eq!(spending_notice(&chat(), None).unwrap().title, "This chat has used $4.10 of its $5.00 limit.");
    let bot = spending_notice(
        &SpendingStatusView {
            owner: UsageOwner::Bot("ada".into()),
            period: "month".into(),
            limit_usd: 20.0,
            extra_usd: 20.0,
            spent_usd: 41.5,
            state: SpendingState::Reached,
            ..chat()
        },
        Some("Ada"),
    )
    .unwrap();
    assert_eq!(bot.title, "Ada reached its $40.00 spending limit this month.");
    assert_eq!(bot.body, "It has spent $41.50. Allow $20.00 more to keep going, or change the limit in Settings.");
    assert_eq!(bot.allow_more_label, "Allow $20.00 more");
    let unnamed = spending_notice(
        &SpendingStatusView { owner: UsageOwner::Bot("chat-1".into()), period: "month".into(), ..chat() },
        Some(" "),
    )
    .unwrap();
    assert!(unnamed.title.starts_with("This Bot "));
}

/// ts: amounts read as dollars and days as ordinals
#[test]
fn amounts_read_as_dollars_and_days_as_ordinals() {
    assert_eq!(format_usd(1250.0), "$1,250.00");
    assert_eq!(format_usd(0.004), "less than $0.01");
    assert_eq!(format_usd(0.0), "$0.00");
    let days: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 28].into_iter().map(ordinal_day).collect();
    assert_eq!(days, ["1st", "2nd", "3rd", "4th", "11th", "12th", "13th", "21st", "22nd", "28th"]);
}

/// ts: a status from main is read strictly
#[test]
fn a_status_from_main_is_read_strictly() {
    let value = spending_status_to_value(&chat());
    assert_eq!(parse_spending_status_view(&value), Some(chat()));
    let with = |key: &str, v: aiden_json::Value| {
        let mut o = value.as_object().unwrap().clone();
        o.insert(key, v);
        aiden_json::Value::Object(o)
    };
    assert_eq!(parse_spending_status_view(&with("state", "over".into())), None);
    assert_eq!(parse_spending_status_view(&with("limitUsd", 0.0.into())), None);
    assert_eq!(parse_spending_status_view(&with("ownerId", "".into())), None);
    assert_eq!(parse_spending_status_view(&with("periodEnd", 1.5.into())), None);
}

/// ts: only a hosted provider with a stored API key bills by the request
#[test]
fn only_a_hosted_provider_with_a_stored_api_key_bills() {
    let hosted = SpendingProviderFields {
        id: "openai".into(),
        base_url: Some("https://api.openai.com/v1".into()),
        has_key: Some(true),
        ..SpendingProviderFields::default()
    };
    assert!(metered_provider_connected(std::slice::from_ref(&hosted)));
    assert!(
        !metered_provider_connected(&[SpendingProviderFields {
            credential_type: Some("oauth".into()),
            ..hosted.clone()
        }]),
        "a sign-in is $0"
    );
    assert!(
        !metered_provider_connected(&[SpendingProviderFields { has_key: Some(false), ..hosted.clone() }]),
        "no key, nothing to bill"
    );
    assert!(
        !metered_provider_connected(&[SpendingProviderFields { deployment: Some("local".into()), ..hosted.clone() }]),
        "marked as running on this Mac"
    );
    assert!(!metered_provider_connected(&[SpendingProviderFields {
        base_url: Some("http://localhost:1234/v1".into()),
        ..hosted.clone()
    }]));
    assert!(
        !metered_provider_connected(&[SpendingProviderFields { id: "antigravity".into(), ..hosted.clone() }]),
        "an agent harness bills its own way"
    );
    assert!(!metered_provider_connected(&[]));
}
