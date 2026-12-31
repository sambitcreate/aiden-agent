//! port-of: renderer/components/context-meter.test.tsx

use aiden_composer_core::context_pressure::{
    ChatContextPressure, ContextPressureSource, PromptCacheMiss, PromptCacheWindow,
};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::format::{ContextMeterPhase, context_meter_phase};
use aiden_feature_composer::{
    ChatContextDetails, ContextPanelOptions, RecordedChatUsage, chat_context_panel, recorded_chat_usage,
};
use aiden_json::{Object, Value};
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::{Pal, Type};
use pretty_assertions::assert_eq;

use super::{mount, subtree_texts};

fn pressure() -> ChatContextPressure {
    ChatContextPressure {
        context_tokens: 40_000.0,
        context_window: 128_000.0,
        input_budget_tokens: 96_000.0,
        reserved_tokens: 32_000.0,
        percent_of_window: 31.25,
        percent_of_usable_input: 41.6,
        should_compact: false,
        compacted: None,
        message_tokens: 30_000.0,
        static_tokens: 10_000.0,
        provider_usage_tokens: None,
        added_after_usage_anchor_tokens: None,
        compressible_history_messages: 4.0,
        source: ContextPressureSource::Estimated,
        computed_at: 1_789_000_000_000.0,
        breakdown: None,
        prompt_cache: None,
        last_cache_miss: None,
    }
}

fn with(f: impl FnOnce(&mut ChatContextPressure)) -> ChatContextPressure {
    let mut p = pressure();
    f(&mut p);
    p
}

fn meter(pressure: Option<ChatContextPressure>) -> Harness<FakeComposerHost> {
    let mut host = FakeComposerHost::new();
    host.snap.has_messages = true;
    host.snap.show_context_meter = true;
    host.snap.context = pressure;
    mount(host)
}

/// ts: the runtime compaction rule outranks the presentation threshold
#[test]
fn the_runtime_compaction_rule_outranks_the_presentation_threshold() {
    assert_eq!(context_meter_phase(&pressure(), false, false), ContextMeterPhase::Normal);
    assert_eq!(
        context_meter_phase(&with(|p| p.percent_of_usable_input = 80.0), false, false),
        ContextMeterPhase::Approaching
    );
    assert_eq!(
        context_meter_phase(
            &with(|p| {
                p.percent_of_usable_input = 60.0;
                p.should_compact = true;
            }),
            false,
            false
        ),
        ContextMeterPhase::CompactionPending
    );
    assert_eq!(
        context_meter_phase(&with(|p| p.should_compact = true), false, true),
        ContextMeterPhase::CompactionPending
    );
    assert_eq!(context_meter_phase(&pressure(), false, true), ContextMeterPhase::Compacted);
    assert_eq!(context_meter_phase(&with(|p| p.should_compact = true), true, false), ContextMeterPhase::Compacting);
    // v0.75.0: a chat that goes on from a summary says so, after every warning.
    let compacted = |f: fn(&mut ChatContextPressure)| {
        let mut p = with(f);
        p.compacted = Some(true);
        p
    };
    assert_eq!(context_meter_phase(&compacted(|_| {}), false, false), ContextMeterPhase::Compacted);
    assert_eq!(
        context_meter_phase(&compacted(|p| p.percent_of_usable_input = 85.0), false, false),
        ContextMeterPhase::Approaching
    );
    assert_eq!(
        context_meter_phase(&compacted(|p| p.should_compact = true), false, false),
        ContextMeterPhase::CompactionPending
    );
    assert_eq!(context_meter_phase(&compacted(|_| {}), true, false), ContextMeterPhase::Compacting);
}

/// rust-only: v0.75.0 context-breakdown.test.tsx: ContextMeter popover shows the compacted new-chat
/// hint after both automatic and manual compaction
#[test]
fn the_popover_hints_at_a_new_chat_once_the_chat_was_compacted() {
    const HINT: &str = "For a new task, start a new chat so Aiden starts clean instead of from a summary.";
    let opened = |pressure: ChatContextPressure, recently: bool| {
        let mut host = FakeComposerHost::new();
        host.snap.has_messages = true;
        host.snap.show_context_meter = true;
        host.snap.recently_compacted = recently;
        host.snap.context = Some(pressure);
        let mut h = mount(host);
        assert!(h.click("context-meter"));
        h.settle();
        subtree_texts(&h, "context-meter-details").join(" ")
    };
    let said = format!("Context compacted. {HINT}");
    assert!(opened(with(|p| p.compacted = Some(true)), false).contains(&said));
    assert!(opened(pressure(), true).contains(&said));
    let approaching = opened(
        with(|p| {
            p.compacted = Some(true);
            p.percent_of_usable_input = 85.0;
        }),
        false,
    );
    let warning = format!("Approaching the limit. Aiden compacts before a request would cross it. {HINT}");
    assert!(approaching.contains(&warning), "{approaching}");
}

/// ts: renders nothing until main supplies a projection
#[test]
fn renders_nothing_until_main_supplies_a_projection() {
    let h = meter(None);
    assert!(h.by_key("context-meter").is_none());
}

/// ts: the breakdown announces each label as the term and its token count as the value
#[test]
fn the_breakdown_announces_each_label_as_the_term_and_its_count_as_the_value() {
    let mut h = meter(Some(with(|p| p.added_after_usage_anchor_tokens = Some(2_000.0))));
    assert!(h.click("context-meter"));
    h.settle();
    assert!(h.by_role("dialog", "Context usage").is_some());
    let terms: Vec<_> = h
        .all_by_role("listitem")
        .iter()
        .filter(|n| n.key().contains("context-term-"))
        .map(|n| subtree_texts(&h, n.key()))
        .collect();
    let names: Vec<&str> = terms.iter().map(|t| t[0].as_str()).collect();
    assert_eq!(names, ["conversation", "system + tools", "recent work", "reserved", "model context"]);
    for pair in &terms {
        assert!(pair[1].chars().any(|c| c.is_ascii_digit()), "{pair:?}");
    }
}

/// ts: the trigger reports usable-input pressure without clamping
#[test]
fn the_trigger_reports_usable_input_pressure_without_clamping() {
    let healthy = meter(Some(pressure()));
    assert!(healthy.by_role("button", "Context usage, 42 percent").is_some());
    assert_eq!(healthy.by_key("context-meter-percent").and_then(|n| n.info.text), Some("42%".to_owned()));

    let over = meter(Some(with(|p| {
        p.percent_of_usable_input = 131.4;
        p.should_compact = true;
    })));
    assert!(over.by_role("button", "Context usage, 131 percent, will compact before the next request").is_some());
    let percent = over.by_key("context-meter-percent").expect("the percent");
    assert_eq!(percent.info.text.as_deref(), Some("131%"));
    assert_eq!(percent.info.text_color, Some(Pal::fallback(Scheme::Light).support[2].fill), "text-support-warning");
}

fn assistant_msg(
    id: &str,
    content: &str,
    created_at: f64,
    usage: Option<(u64, u64, u64, u64, u64, u64)>,
) -> ChatMessage {
    let turn_stats = usage.map(|(input, output, cache_read, cache_write, total, requests)| {
        let mut u = Object::new();
        u.insert("input", Value::Number(input as f64));
        u.insert("output", Value::Number(output as f64));
        u.insert("cacheRead", Value::Number(cache_read as f64));
        u.insert("cacheWrite", Value::Number(cache_write as f64));
        u.insert("total", Value::Number(total as f64));
        u.insert("requests", Value::Number(requests as f64));
        let mut stats = Object::new();
        stats.insert("version", Value::Number(1.0));
        stats.insert("startedAt", Value::Number(10.0));
        stats.insert("finishedAt", Value::Number(20.0));
        stats.insert("usage", Value::Object(u));
        Value::Object(stats)
    });
    ChatMessage {
        id: id.to_owned(),
        role: ChatRole::Assistant,
        content: content.to_owned().into(),
        created_at,
        model: None,
        reasoning: None,
        provider_failure: None,
        attachments: None,
        skill: None,
        hook_blocked: None,
        timeline: None,
        turn_stats,
        extra: Default::default(),
    }
}

fn render_panel(details: ChatContextDetails) -> (Harness<ChatContextDetails>, String) {
    let h = Harness::mount(
        details,
        |s, _| {
            let p = Pal::fallback(Scheme::Light);
            let t = Type::at(14.0, 12.0);
            let options = ContextPanelOptions::<ChatContextDetails> {
                width: 720.0,
                now_ms: None,
                deferred_open: false,
                on_toggle_deferred: None,
                date_time: |at| format!("11/24/2025, 10:00:{at:02} AM"),
            };
            chat_context_panel(Some(s), &options, &p, &t)
        },
        (720.0, 800.0),
        false,
    );
    let text = subtree_texts(&h, "chat-context-panel").join(" ");
    (h, text)
}

/// ts: context details aggregate durable turn totals once without inventing unavailable usage
#[test]
fn context_details_aggregate_durable_turn_totals_once_without_inventing_unavailable_usage() {
    let turn = assistant_msg("a", "done", 20.0, Some((100, 20, 500, 40, 660, 3)));
    let legacy = assistant_msg("old", "legacy", 1.0, None);
    let messages = vec![turn.clone(), turn, legacy];
    assert_eq!(
        recorded_chat_usage(&messages),
        RecordedChatUsage {
            input: 100,
            output: 20,
            cache_read: 500,
            cache_write: 40,
            total: 660,
            requests: 3,
            turns: 1,
            assistant_messages: 2,
            user_messages: 0,
        }
    );
    let (_h, text) = render_panel(ChatContextDetails {
        chat_title: "Test".to_owned(),
        created_at: 1.0,
        updated_at: 20.0,
        messages,
        provider_id: None,
        provider_label: "Local".to_owned(),
        model_id: None,
        model_label: "Model".to_owned(),
        pressure: Some(pressure()),
        compacting: false,
    });
    assert!(text.contains("Reported by 1 of 2 saved assistant turns"), "{text}");
    assert!(text.contains("Total cost Unavailable"), "{text}");
    assert!(!text.contains("$0.00"), "{text}");
    assert!(text.contains("42% used"), "{text}");
    assert!(text.contains("~40K of 96K usable"), "{text}");
    assert!(text.contains("78% from cache"), "{text}");
}

/// ts: cumulative usage past a billion tokens reads in billions
#[test]
fn cumulative_usage_past_a_billion_tokens_reads_in_billions() {
    let turn = assistant_msg("a", "done", 20.0, Some((90_000_000, 10_000_000, 1_100_000_000, 0, 1_200_000_000, 900)));
    let (h, text) = render_panel(ChatContextDetails {
        chat_title: "Long".to_owned(),
        created_at: 1.0,
        updated_at: 20.0,
        messages: vec![turn],
        provider_id: None,
        provider_label: "Local".to_owned(),
        model_id: None,
        model_label: "Model".to_owned(),
        pressure: None,
        compacting: false,
    });
    assert_eq!(h.by_key("context-usage-total").and_then(|n| n.info.text).as_deref(), Some("1.2B"));
    assert!(text.contains("92% from cache"), "{text}");
}

/// ts: a chat that read nothing from its cache shows 0% and names the last miss, but a provider with no cache shows no figure
#[test]
fn a_chat_that_read_nothing_from_its_cache_shows_0_percent_and_names_the_last_miss() {
    let turn = assistant_msg("a", "done", 20.0, Some((9_000, 300, 0, 0, 9_300, 2)));
    let render = |f: fn(&mut ChatContextPressure)| {
        let (_h, text) = render_panel(ChatContextDetails {
            chat_title: "Cold".to_owned(),
            created_at: 1.0,
            updated_at: 20.0,
            messages: vec![turn.clone()],
            provider_id: None,
            provider_label: "Local".to_owned(),
            model_id: None,
            model_label: "Model".to_owned(),
            pressure: Some(with(f)),
            compacting: false,
        });
        text
    };
    let missed = render(|p| p.last_cache_miss = Some(PromptCacheMiss { source: "tools".to_owned(), at: 19.0 }));
    assert!(missed.contains("0% from cache"), "{missed}");
    assert!(missed.contains("Cache missed: tools changed"), "{missed}");
    let sys = render(|p| {
        p.last_cache_miss = Some(PromptCacheMiss { source: "system:agents-instructions".to_owned(), at: 19.0 });
    });
    assert!(sys.contains("Cache missed: system prompt changed"), "{sys}");
    let plain = render(|_| {});
    assert!(!plain.contains("Cache missed"), "{plain}");
    let documented = render(|p| p.prompt_cache = Some(PromptCacheWindow { ttl_ms: 300_000.0, last_request_at: 19.0 }));
    assert!(documented.contains("0% from cache"), "{documented}");
    assert!(!plain.contains("from cache"), "{plain}");
    assert!(plain.contains("9.3K"), "the usage itself still renders: {plain}");
}

/// ts: a chat whose provider never reported usage says so once instead of a column of Unavailable
#[test]
fn a_chat_whose_provider_never_reported_usage_says_so_once_instead_of_a_column_of_unavailable() {
    let legacy = assistant_msg("old", "local reply", 1.0, None);
    let (_h, text) = render_panel(ChatContextDetails {
        chat_title: "Test".to_owned(),
        created_at: 1.0,
        updated_at: 20.0,
        messages: vec![legacy],
        provider_id: None,
        provider_label: "Ollama".to_owned(),
        model_id: None,
        model_label: "llama3.2".to_owned(),
        pressure: Some(pressure()),
        compacting: false,
    });
    assert!(text.contains("hasn't reported token usage"), "{text}");
    assert!(!text.contains("Unavailable"), "{text}");
}

/// ts: the Session panel's provider chip wears the provider's mark and its model chip the model's own
#[test]
fn the_session_panels_provider_chip_wears_the_providers_mark_and_its_model_chip_the_models_own() {
    let (h, _text) = render_panel(ChatContextDetails {
        chat_title: "Test".to_owned(),
        created_at: 1.0,
        updated_at: 20.0,
        messages: Vec::new(),
        provider_id: Some("anthropic".to_owned()),
        provider_label: "Anthropic".to_owned(),
        model_id: Some("claude-opus-4-1".to_owned()),
        model_label: "Claude Opus 4.1".to_owned(),
        pressure: None,
        compacting: false,
    });
    assert_eq!(
        h.by_key("context-session-provider-chip-icon").and_then(|n| n.info.description).as_deref(),
        Some("anthropic")
    );
    assert_eq!(h.by_key("context-session-model-chip-icon").and_then(|n| n.info.description).as_deref(), Some("claude"));
}
