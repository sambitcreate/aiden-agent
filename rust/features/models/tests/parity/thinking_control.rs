//! port-of: renderer/components/thinking-control.test.tsx

use aiden_feature_models::Look;
use aiden_feature_models::thinking::{ThinkingProps, ThinkingUi, radio_key, thinking_control};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{a11y_node, field, states};

#[derive(Clone)]
struct Props {
    level: &'static str,
    levels: Vec<&'static str>,
    can_disable: bool,
    disabled: bool,
    reason: Option<&'static str>,
    provider: &'static str,
}

struct State {
    props: Props,
    ui: ThinkingUi,
    changes: Vec<&'static str>,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let look = Look::fallback(false);
    rune::row().fill(look.p.window_base).padding(40.0).child(thinking_control(
        ThinkingProps {
            key: "thinking",
            level: s.props.level,
            levels: &s.props.levels,
            can_disable: s.props.can_disable,
            disabled: s.props.disabled,
            disabled_reason: s.props.reason,
            provider_label: s.props.provider,
            on_change: |s: &mut State, l| s.changes.push(l),
            ui: |s: &mut State| &mut s.ui,
        },
        &s.ui,
        &look.p,
        &look.t,
    ))
}

fn mount(props: Props) -> Harness<State> {
    Harness::mount(State { props, ui: ThinkingUi::default(), changes: Vec::new() }, view, (300.0, 300.0), false)
}

fn props(level: &'static str, levels: &[&'static str]) -> Props {
    Props { level, levels: levels.to_vec(), can_disable: true, disabled: false, reason: None, provider: "Gemini" }
}

fn labels(h: &Harness<State>) -> Vec<String> {
    h.all_by_role("radio").iter().map(|n| n.name().unwrap_or_default().to_owned()).collect()
}

fn texts(h: &Harness<State>) -> Vec<String> {
    h.elements().into_iter().filter_map(|e| e.text).collect()
}

/// ts: renders an accessible four-step Gemini thinking control
#[test]
fn renders_an_accessible_four_step_gemini_thinking_control() {
    let mut h = mount(props("medium", &["off", "low", "medium", "high"]));
    assert!(h.by_role("radiogroup", "Gemini thinking level").is_some());
    assert_eq!(h.all_by_role("radio").len(), 4);
    let medium = radio_key("thinking", "medium");
    assert!(states(&h, &medium).iter().any(|s| s == "checked"));
    assert_eq!(h.by_key(&medium).unwrap().name(), Some("Thinking: medium effort"));
    // Only the chosen level is in the tab order: Tab from outside lands on it.
    h.press("Tab");
    assert!(h.focused().is_some_and(|k| k.ends_with(&medium)));
    for label in ["Off", "Low", "Med", "High"] {
        assert!(texts(&h).iter().any(|t| t == label), "{label}");
    }
    // At rest the other levels carry `pointer-events-none max-h-0` with `opacity-0`; their
    // `min-h-7` outranks `max-h-0` in CSS, so Chromium keeps each 28 px tall and transparent
    // (the React reference shows "Med" a row above the box). Hover raises them all.
    let low = h.by_key(&radio_key("thinking", "low")).unwrap();
    assert_eq!(low.info.rect[3], 28.0, "min-h-7 outranks max-h-0 at rest");
    assert_eq!(low.info.opacity, 0.0, "transparent at rest");
    assert!(h.by_key("thinking").is_some_and(|b| b.info.rect[2] == 72.0 && b.info.rect[3] == 32.0), "an h-8 w-18 box");
    h.hover(&medium);
    h.settle();
    let low = h.by_key(&radio_key("thinking", "low")).unwrap();
    assert_eq!(low.info.rect[3], 28.0, "group hover shows every level (min-h-7)");
    assert!(!states(&h, &medium).iter().any(|s| s == "disabled"), "no disabled look");
}

/// ts: keeps the active thinking option mounted and focusable while a change saves
#[test]
fn keeps_the_active_thinking_option_mounted_and_focusable_while_a_change_saves() {
    let mut h = mount(Props { disabled: true, ..props("high", &["low", "medium", "high"]) });
    let high = radio_key("thinking", "high");
    let node = a11y_node(&h, &high).unwrap();
    assert!(node.to_string().contains("disabled"), "aria-disabled: {node}");
    assert!(h.by_key(&high).unwrap().info.focusable, "not the disabled attribute");
    h.press("Tab");
    assert!(h.focused().is_some_and(|k| k.ends_with(&high)));
    assert!(states(&h, &high).iter().any(|s| s == "checked"));
    // While saving, keys change nothing.
    h.press("ArrowLeft");
    assert!(h.state().changes.is_empty());
}

/// ts: renders only distinct choices and identifies hidden minimum thinking
#[test]
fn renders_only_distinct_choices_and_identifies_hidden_minimum_thinking() {
    let h = mount(Props { can_disable: false, ..props("off", &["off", "low", "high"]) });
    assert_eq!(h.all_by_role("radio").len(), 3);
    assert!(labels(&h).iter().any(|l| l == "Thinking: hide model thoughts"));
    assert!(texts(&h).iter().any(|t| t == "Hide"));
    assert!(!texts(&h).iter().any(|t| t == "Med"));
}

/// ts: renders model-specific Codex effort levels without an off alias
#[test]
fn renders_model_specific_codex_effort_levels_without_an_off_alias() {
    let mut h = mount(Props { provider: "Codex", ..props("xhigh", &["low", "medium", "high", "xhigh", "max"]) });
    assert!(h.by_role("radiogroup", "Codex thinking level").is_some());
    assert_eq!(h.all_by_role("radio").len(), 5);
    let xhigh = radio_key("thinking", "xhigh");
    assert_eq!(h.by_key(&xhigh).unwrap().name(), Some("Thinking: xhigh effort"));
    assert!(states(&h, &xhigh).iter().any(|s| s == "checked"));
    assert!(texts(&h).iter().any(|t| t == "XHigh"));
    assert!(texts(&h).iter().any(|t| t == "Max"));
    assert!(!texts(&h).iter().any(|t| t == "Off"));
    // Arrow keys move the choice and focus, wrapping at the ends.
    h.focus(&xhigh);
    h.press("ArrowRight");
    assert_eq!(h.state().changes, vec!["max"]);
    assert!(h.focused().is_some_and(|k| k.ends_with(&radio_key("thinking", "max"))));
}

/// ts: a disabled thinking control names why it is unavailable, and only while disabled
#[test]
fn a_disabled_thinking_control_names_why_it_is_unavailable_and_only_while_disabled() {
    let reason = "Available after this response";
    let disabled = mount(Props { disabled: true, reason: Some(reason), ..props("medium", &["low", "medium", "high"]) });
    assert_eq!(field(&disabled, "thinking-group", "description").as_deref(), Some(reason));
    let medium = disabled.by_key(&radio_key("thinking", "medium")).unwrap();
    let _ = medium;
    let enabled = mount(Props { reason: Some(reason), ..props("medium", &["low", "medium", "high"]) });
    assert_eq!(field(&enabled, "thinking-group", "description"), None);
    assert!(!enabled.a11y().to_string().contains(reason));
}
