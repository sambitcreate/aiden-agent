//! port-of: renderer/lib/use-presence.test.tsx

use aiden_ui::presence::{ExitAnimation, Presence};

fn anim(id: u32, end_ms: f64) -> ExitAnimation {
    ExitAnimation { id, end_ms, local_ms: 0.0 }
}

/// ts: a closing element stays mounted, marked exiting, until its exit animations settle
#[test]
fn a_closing_element_stays_mounted_marked_exiting_until_its_exit_animations_settle() {
    let exits = [anim(1, 10_000.0), anim(2, 10_000.0)];
    let mut p = Presence::new(true);
    p.set_present(false, &exits, false, 0.0);
    assert!(p.rendered());
    assert!(p.exiting());
    p.animation_finished(1);
    assert!(p.rendered(), "waits for every animation, not the first");
    p.animation_finished(2);
    assert!(!p.rendered());
}

/// ts: without a finite exit animation the element unmounts at once
#[test]
fn without_a_finite_exit_animation_the_element_unmounts_at_once() {
    let mut p = Presence::new(true);
    p.set_present(false, &[anim(1, f64::INFINITY)], false, 0.0);
    assert!(!p.rendered());
}

/// ts: Aiden's Reduce Motion skips the exit even while the system allows motion
#[test]
fn aidens_reduce_motion_skips_the_exit_even_while_the_system_allows_motion() {
    let reduced = aiden_theme::prefers_reduced_motion(Some(true), false);
    let mut p = Presence::new(true);
    p.set_present(false, &[anim(1, 10_000.0)], reduced, 0.0);
    assert!(!p.rendered());
}

/// ts: an exit that never finishes (a paused animation) still unmounts after its computed end
#[test]
fn an_exit_that_never_finishes_a_paused_animation_still_unmounts_after_its_computed_end() {
    let mut p = Presence::new(true);
    p.set_present(false, &[anim(1, 20.0)], false, 0.0);
    assert!(p.rendered());
    p.tick(120.0);
    assert!(!p.rendered());
}

/// ts: presenting again during the exit keeps the element and cancels the unmount
#[test]
fn presenting_again_during_the_exit_keeps_the_element_and_cancels_the_unmount() {
    let mut p = Presence::new(true);
    p.set_present(false, &[anim(1, 10_000.0)], false, 0.0);
    p.set_present(true, &[], false, 1.0);
    p.animation_finished(1);
    p.tick(20_000.0);
    assert!(p.rendered());
    assert!(!p.exiting(), "data-presence is visible");
}
