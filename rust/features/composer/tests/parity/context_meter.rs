//! port-of: renderer/components/context-meter.test.tsx

use aiden_composer_core::context_pressure::{ChatContextPressure, ContextPressureSource};
use aiden_feature_composer::fake::FakeComposerHost;
use aiden_feature_composer::format::{ContextMeterPhase, context_meter_phase};
use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::Pal;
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
