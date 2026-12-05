//! port-of: renderer/lib/reduced-motion.test.ts

use aiden_theme::prefers_reduced_motion;
use aiden_ui::presence::{ExitAnimation, Settle};

/// ts: Aiden's applied Reduce Motion decides, and the system stands in only before it is applied
#[test]
fn aidens_applied_reduce_motion_decides_and_the_system_stands_in_only_before_it_is_applied() {
    assert!(prefers_reduced_motion(None, true), "nothing applied yet: the system preference");
    assert!(!prefers_reduced_motion(Some(false), true), "an explicit Off wins over the system");
    assert!(prefers_reduced_motion(Some(true), false), "an explicit On wins over the system");
}

/// ts: script-driven motion follows the in-app setting, not the OS query
#[test]
fn script_driven_motion_follows_the_in_app_setting_not_the_os_query() {
    let exit = [ExitAnimation { id: 1, end_ms: 10_000.0, local_ms: 0.0 }];
    // The system asks for less motion, but the person turned Reduce Motion off in Aiden.
    let mut off = Settle::start(&exit, prefers_reduced_motion(Some(false), true), 0.0);
    assert!(!off.is_settled(), "the exit animation plays");
    off.finished(1);
    assert!(off.is_settled());
    // Turning it on in Aiden, with the system allowing motion, skips script animations at once.
    assert!(Settle::start(&exit, prefers_reduced_motion(Some(true), false), 0.0).is_settled());
    // And Motion collapses every token duration to 0 (instant animations).
    let m = aiden_ui::Motion::new(true);
    assert_eq!(m.small(), rune::Anim::INSTANT);
    assert_eq!(m.popup_scale(), 1.0);
}
