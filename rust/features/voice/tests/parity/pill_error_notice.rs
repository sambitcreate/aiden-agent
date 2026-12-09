//! port-of: renderer/pill/pill-error-notice.test.tsx

use aiden_feature_voice::pill::{DictationPillStage, DictationPillState, PILL_HEIGHT, PILL_WIDTH, dictation_pill_view};
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{has_text, test_look};

const LONG_REASON: &str = "The on-device model stopped responding while transcribing this recording. Aiden kept the audio so you can try again.";

struct Host {
    pill: DictationPillState,
    pressed: Vec<&'static str>,
}

fn view(s: &Host, _: &mut Cx<Host>) -> El {
    let (p, t) = test_look();
    dictation_pill_view(
        &s.pill,
        |_: &mut Host| {},
        |h: &mut Host| h.pressed.push("retry"),
        |h: &mut Host| h.pressed.push("dismiss"),
        &p,
        &t,
    )
}

fn mount(message: &str, saved_to_history: bool, retryable: bool) -> Harness<Host> {
    let pill = DictationPillState {
        stage: DictationPillStage::Error { message: message.into(), retryable },
        saved_to_history,
        ..DictationPillState::default()
    };
    let mut h = Harness::mount(Host { pill, pressed: Vec::new() }, view, (PILL_WIDTH, PILL_HEIGHT), false);
    h.settle();
    h
}

/// Whether any element draws `needle` as visible text (not only as an accessible name).
fn shows_text(h: &Harness<Host>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref() == Some(needle))
}

/// ts: a retryable failure offers Retry and Dismiss with the keys that also work
#[test]
fn a_retryable_failure_offers_retry_and_dismiss_with_the_keys_that_also_work() {
    let mut h = mount("The on-device model crashed.", true, true);
    assert!(shows_text(&h, "Saved to History"));
    let retry = h.by_role("button", "Retry").expect("Retry button");
    let dismiss = h.by_role("button", "Dismiss").expect("Dismiss button");
    // React draws both as icons (RotateCcw, X); "Retry" only slides out on hover or focus.
    assert!(!shows_text(&h, "Retry"), "Retry is an icon button");
    assert!(!shows_text(&h, "Dismiss"), "Dismiss is an icon button");
    // Rune has no `aria-keyshortcuts`; Enter and Escape are the pill window's keys (dictation.rs).
    h.click_node(&retry);
    h.settle();
    h.click_node(&dismiss);
    h.settle();
    assert_eq!(h.state().pressed, vec!["retry", "dismiss"]);
}

/// ts: a long reason the pill shortens stays whole for hover and assistive technology
#[test]
fn a_long_reason_the_pill_shortens_stays_whole_for_hover_and_assistive_technology() {
    let h = mount(LONG_REASON, true, true);
    // The visible text is the full reason (the line clamp shortens it), and the notice's
    // accessible name (`title`) holds all of it.
    assert!(shows_text(&h, LONG_REASON));
    let notice = h.elements().into_iter().find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("pill-error-notice")));
    assert_eq!(notice.and_then(|e| e.label), Some(LONG_REASON.to_owned()));
}

/// ts: a failure the pill can't re-run shows only its reason
#[test]
fn a_failure_the_pill_cant_re_run_shows_only_its_reason() {
    let h = mount("No speech detected.", false, false);
    assert!(has_text(&h, "No speech detected."));
    assert!(h.elements().iter().all(|e| e.role != "button"), "no buttons");
    assert!(!has_text(&h, "Saved to History"));
}

/// Rust-only (React's Retry: `group-hover:max-w-12` / `group-focus-visible:max-w-12` on its
/// "Retry" span): the label slides out while the pointer is over Retry or it has keyboard focus,
/// and goes again after, so the pill keeps its icon-only rest state.
#[test]
fn retrys_label_shows_while_it_is_hovered_or_focused() {
    struct RevealHost {
        pill: DictationPillState,
        hover: bool,
        focus: bool,
    }
    fn reveal_view(s: &RevealHost, _: &mut Cx<RevealHost>) -> El {
        let (p, t) = test_look();
        let mut pill = s.pill.clone();
        pill.retry_revealed = s.hover || s.focus;
        aiden_feature_voice::pill::dictation_pill_view_with_reveal(
            &pill,
            |_: &mut RevealHost| {},
            |_: &mut RevealHost| {},
            |_: &mut RevealHost| {},
            |s: &mut RevealHost, reveal| match reveal {
                aiden_feature_voice::pill::RetryReveal::Hover(on) => s.hover = on,
                aiden_feature_voice::pill::RetryReveal::Focus(on) => s.focus = on,
            },
            &p,
            &t,
        )
    }
    let pill = DictationPillState {
        stage: DictationPillStage::Error { message: "The on-device model crashed.".into(), retryable: true },
        ..DictationPillState::default()
    };
    let label = |h: &Harness<RevealHost>| h.elements().iter().any(|e| e.text.as_deref() == Some("Retry"));
    let mut h =
        Harness::mount(RevealHost { pill, hover: false, focus: false }, reveal_view, (PILL_WIDTH, PILL_HEIGHT), false);
    h.settle();
    assert!(!label(&h), "at rest Retry is its icon alone");

    let retry = h.by_role("button", "Retry").expect("Retry");
    let rest_w = retry.info.rect[2];
    assert!(h.hover("pill-retry"));
    h.settle();
    assert!(label(&h), "hovering Retry shows its label");
    let open_w = h.by_role("button", "Retry").expect("Retry").info.rect[2];
    assert!(open_w > rest_w, "Retry widens for its label: {rest_w} → {open_w}");

    h.rt.pointer_move(1.0, 1.0);
    h.rt.frame(0.0);
    h.settle();
    assert!(!label(&h), "the label goes when the pointer leaves");

    h.focus("pill-retry");
    h.settle();
    assert!(label(&h), "keyboard focus on Retry shows its label");
    #[allow(
        clippy::disallowed_methods,
        reason = "opt-in offscreen review snapshot, read only by this test; the view never reads env"
    )]
    let snap_dir = std::env::var_os("AIDEN_SNAP_DIR");
    if let Some(dir) = snap_dir {
        let _ = h.snap_to(std::path::Path::new(&dir).join("pill-retry-revealed.png"));
    }
}
