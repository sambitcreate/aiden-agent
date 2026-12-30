//! port-of: renderer/shared/context-pressure.test.ts

use aiden_composer_core::context_pressure::{
    ChatContextPressure, context_pressure_percent, format_context_token_count, parse_chat_context_pressure,
    parse_chat_context_pressure_notification,
};
use aiden_json::{Value, json};

fn pressure_with(extra: Value) -> Value {
    let mut value = json!({
        "contextTokens": 82_000,
        "contextWindow": 128_000,
        "inputBudgetTokens": 96_000,
        "reservedTokens": 32_000,
        "percentOfWindow": 64,
        "percentOfUsableInput": 85,
        "shouldCompact": false,
        "messageTokens": 61_000,
        "staticTokens": 21_000,
        "compressibleHistoryMessages": 12,
        "source": "estimated",
        "computedAt": 1_789_000_000_000_i64
    });
    let object = value.as_object_mut().unwrap();
    for (key, field) in extra.as_object().unwrap().iter() {
        object.insert(key.as_str(), field.clone());
    }
    value
}

fn pressure() -> Value {
    pressure_with(json!({}))
}

fn typed(value: &Value) -> ChatContextPressure {
    aiden_json::from_value_ref(value).unwrap()
}

/// ts: a well-formed pressure payload round-trips
#[test]
fn a_well_formed_pressure_payload_round_trips() {
    let value = pressure_with(json!({
        "providerUsageTokens": 50_000,
        "addedAfterUsageAnchorTokens": 11_000,
        "source": "provider-anchored"
    }));
    assert_eq!(parse_chat_context_pressure(&value), Some(typed(&value)));
}

/// ts: malformed pressure payloads are rejected field by field
#[test]
fn malformed_pressure_payloads_are_rejected_field_by_field() {
    assert_eq!(parse_chat_context_pressure(&Value::Null), None);
    assert_eq!(parse_chat_context_pressure(&json!({})), None);
    for extra in [
        json!({"contextWindow": 0}),
        json!({"percentOfWindow": -1}),
        json!({"shouldCompact": "yes"}),
        json!({"source": "guessed"}),
        json!({"providerUsageTokens": -5}),
        json!({"compressibleHistoryMessages": 1.5}),
    ] {
        assert_eq!(parse_chat_context_pressure(&pressure_with(extra.clone())), None, "{extra:?}");
    }
}

/// ts: notifications require a chat id and accept stream-scoped or ambient shapes
#[test]
fn notifications_require_a_chat_id_and_accept_stream_scoped_or_ambient_shapes() {
    let ambient =
        parse_chat_context_pressure_notification(&json!({"chatId": "chat-1", "pressure": pressure()})).unwrap();
    assert_eq!(ambient.pressure.map(|p| p.context_tokens), Some(82_000.0));
    let cleared = parse_chat_context_pressure_notification(
        &json!({"chatId": "chat-1", "streamId": "stream-1", "pressure": null}),
    )
    .unwrap();
    assert_eq!(cleared.chat_id, "chat-1");
    assert_eq!(cleared.stream_id.as_deref(), Some("stream-1"));
    assert_eq!(cleared.pressure, None);
    assert_eq!(parse_chat_context_pressure_notification(&json!({"pressure": pressure()})), None);
    assert_eq!(
        parse_chat_context_pressure_notification(&json!({"chatId": "chat-1", "streamId": "", "pressure": pressure()})),
        None
    );
    assert_eq!(parse_chat_context_pressure_notification(&json!({"chatId": "chat-1", "pressure": {"bogus": 1}})), None);
}

/// ts: token formatting stays compact and approximate
#[test]
fn token_formatting_stays_compact_and_approximate() {
    assert_eq!(format_context_token_count(0.0), "0");
    assert_eq!(format_context_token_count(999.0), "999");
    assert_eq!(format_context_token_count(1_000.0), "1K");
    assert_eq!(format_context_token_count(25_900.0), "25.9K");
    assert_eq!(format_context_token_count(82_000.0), "82K");
    assert_eq!(format_context_token_count(1_000_000.0), "1M");
    assert_eq!(format_context_token_count(1_572_000.0), "1.6M");
    assert_eq!(format_context_token_count(-4.0), "0");
    // Rounding never produces "1000.0K" or a trailing ".0".
    assert_eq!(format_context_token_count(999_950.0), "1M");
    assert_eq!(format_context_token_count(99_960.0), "100K");
    assert_eq!(format_context_token_count(1_040.0), "1K");
}

/// ts: the meter reads usable-input pressure, not raw window occupancy
#[test]
fn the_meter_reads_usable_input_pressure_not_raw_window_occupancy() {
    // 82K of a 128K window reads 85% once the 32K reserve is accounted for.
    let parsed = parse_chat_context_pressure(&pressure()).unwrap();
    assert_eq!(context_pressure_percent(parsed.percent_of_usable_input), 85.0);
}

fn breakdown() -> Value {
    json!({
        "categories": [
            {"id": "system-prompt", "tokens": 9_000},
            {"id": "builtin-tools", "tokens": 8_000},
            {"id": "mcp-tools", "tokens": 3_000},
            {"id": "skills", "tokens": 1_000}
        ],
        "deferred": [{
            "id": "mcp-tools",
            "tokens": 4_500,
            "count": 3,
            "servers": [
                {"name": "figma", "count": 2, "tokens": 3_000},
                {"name": "linear", "count": 1, "tokens": 1_500}
            ]
        }]
    })
}

fn categories(items: Vec<Value>) -> Value {
    let mut value = breakdown();
    value.as_object_mut().unwrap().insert("categories", Value::Array(items));
    value
}

fn base_categories() -> Vec<Value> {
    breakdown().get("categories").unwrap().as_array().unwrap().clone()
}

fn deferred_with(key: &str, field: Value) -> Value {
    let mut value = breakdown();
    let deferred = value.as_object_mut().unwrap().get_mut("deferred").unwrap();
    deferred.as_array_mut().unwrap()[0].as_object_mut().unwrap().insert(key, field);
    value
}

/// ts: a breakdown that adds up to staticTokens round-trips
#[test]
fn a_breakdown_that_adds_up_to_static_tokens_round_trips() {
    let value = pressure_with(json!({"breakdown": breakdown()}));
    assert_eq!(parse_chat_context_pressure(&value), Some(typed(&value)));
}

/// ts: a malformed breakdown is dropped while the rest of the pressure survives
#[test]
fn a_malformed_breakdown_is_dropped_while_the_rest_of_the_pressure_survives() {
    let rest = base_categories()[1..].to_vec();
    let with = |mut items: Vec<Value>, extra: Value| {
        items.push(extra);
        categories(items)
    };
    let malformed = vec![
        with(rest.clone(), json!({"id": "messages", "tokens": 9_000})),
        categories(vec![
            json!({"id": "system-prompt", "tokens": 30_000}),
            json!({"id": "builtin-tools", "tokens": -9_000}),
        ]),
        // Sums to 20_000, one short of staticTokens.
        with(rest.clone(), json!({"id": "system-prompt", "tokens": 8_000})),
        // A zero row is never sent; one would read as an empty MCP slice.
        with(base_categories(), json!({"id": "memory", "tokens": 0})),
        with(base_categories()[..3].to_vec(), json!({"id": "mcp-tools", "tokens": 1_000})),
        // Deferred servers must account for the deferred total.
        deferred_with("count", json!(4)),
        deferred_with("servers", json!([{"name": "", "count": 3, "tokens": 4_500}])),
        json!({"categories": base_categories()}),
        json!("breakdown"),
    ];
    for value in malformed {
        let parsed = parse_chat_context_pressure(&pressure_with(json!({"breakdown": value.clone()})));
        let parsed = parsed.unwrap_or_else(|| panic!("{value:?}"));
        assert_eq!(parsed.breakdown, None, "{value:?}");
        assert_eq!(parsed.percent_of_usable_input, 85.0);
        assert_eq!(parsed.static_tokens, 21_000.0);
    }
}

/// ts: a pressure without a breakdown still parses
#[test]
fn a_pressure_without_a_breakdown_still_parses() {
    let parsed = parse_chat_context_pressure(&pressure()).unwrap();
    assert_eq!(parsed.breakdown, None);
    assert!(aiden_json::to_value(&parsed).unwrap().get("breakdown").is_none());
}

/// ts: a prompt cache window survives parsing, and a malformed one is dropped without losing the projection
#[test]
fn a_prompt_cache_window_survives_parsing_and_a_malformed_one_is_dropped_without_losing_the_projection() {
    let prompt_cache = json!({"ttlMs": 300_000, "lastRequestAt": 1_700_000_000_000_i64});
    let parsed = parse_chat_context_pressure(&pressure_with(json!({"promptCache": prompt_cache.clone()}))).unwrap();
    assert_eq!(aiden_json::to_value(&parsed.prompt_cache).unwrap(), prompt_cache);
    for bad in [
        json!({"ttlMs": 0, "lastRequestAt": 1}),
        json!({"ttlMs": -5, "lastRequestAt": 1}),
        json!({"ttlMs": 300_000}),
        json!("5m"),
    ] {
        let parsed = parse_chat_context_pressure(&pressure_with(json!({"promptCache": bad}))).unwrap();
        assert_eq!(parsed.prompt_cache, None);
    }
}

/// rust-only: v0.75.0 context-pressure.test.ts: optional compacted boolean round-trips, stays
/// backward-compatible when absent, and rejects non-booleans
#[test]
fn optional_compacted_boolean_round_trips_and_rejects_non_booleans() {
    let without = parse_chat_context_pressure(&pressure()).unwrap();
    assert!(aiden_json::to_value(&without).unwrap().get("compacted").is_none());
    for flag in [true, false] {
        let parsed = parse_chat_context_pressure(&pressure_with(json!({ "compacted": flag }))).unwrap();
        assert_eq!(parsed.compacted, Some(flag));
        assert_eq!(aiden_json::to_value(&parsed).unwrap().get("compacted"), Some(&Value::from(flag)));
    }
    for bad in [json!({ "compacted": "true" }), json!({ "compacted": 1 })] {
        assert_eq!(parse_chat_context_pressure(&pressure_with(bad)), None);
    }
}
