//! port-of: renderer/lib/lifecycle-guard.test.ts

use aiden_shell_core::close_guard_prompt::{CloseGuardSources, CloseGuardSurface};
use aiden_shell_core::lifecycle_guard::{GuardPatch, LifecycleGuard};
use pretty_assertions::assert_eq;

const NOW: i64 = 1_000_000;

fn dirty(dirty: bool) -> GuardPatch {
    GuardPatch { dirty: Some(dirty), ..GuardPatch::default() }
}

fn labelled(label: &str) -> GuardPatch {
    GuardPatch { dirty: Some(true), label: Some(label.to_owned()), ..GuardPatch::default() }
}

fn dirty_editor() -> LifecycleGuard {
    let mut guard = LifecycleGuard::default();
    guard.set(CloseGuardSurface::Editor, dirty(true));
    guard
}

/// ts: an approval main armed in time lets exactly one unload through
#[test]
fn an_approval_armed_in_time_lets_exactly_one_unload_through() {
    let mut guard = dirty_editor();
    assert!(guard.arm(guard.revision(), NOW + 5_000, NOW + 8_000, NOW));
    assert!(guard.consume_approval(NOW));
    assert!(!guard.consume_approval(NOW));
}

/// ts: an arm call that runs after main stopped waiting installs no approval
#[test]
fn an_arm_call_that_runs_after_the_asker_stopped_waiting_installs_no_approval() {
    let mut guard = dirty_editor();
    let arm_by = 1_000;
    assert!(!guard.arm(guard.revision(), arm_by, arm_by + 3_000, arm_by + 1));
    // The person then declines the repeated confirmation; a later reload is still vetoed.
    assert!(guard.guarded());
    assert!(!guard.consume_approval(arm_by + 2));
}

/// ts: a declined action withdraws an approval its earlier arm call installed
#[test]
fn a_declined_action_withdraws_an_approval_its_earlier_arm_call_installed() {
    let mut guard = dirty_editor();
    assert!(guard.arm(guard.revision(), NOW + 5_000, NOW + 8_000, NOW));
    guard.clear_approval();
    assert!(guard.guarded());
    assert!(!guard.consume_approval(NOW));
}

/// ts: an approval nobody used expires instead of authorizing a later unload
#[test]
fn an_approval_nobody_used_expires_instead_of_authorizing_a_later_unload() {
    let mut guard = dirty_editor();
    assert!(guard.arm(guard.revision(), 5_000, 8_000, 4_000));
    assert!(!guard.consume_approval(8_001));
}

/// ts: an approval for an older guard revision is refused
#[test]
fn an_approval_for_an_older_guard_revision_is_refused() {
    let mut guard = dirty_editor();
    let stale = guard.revision();
    guard.set(CloseGuardSurface::Editor, GuardPatch { saving: Some(true), ..GuardPatch::default() });
    assert!(!guard.arm(stale, NOW + 5_000, NOW + 8_000, NOW));
    assert!(!guard.consume_approval(NOW));
}

/// ts: an unsaved image workflow is named as the dirty source, with its title
#[test]
fn an_unsaved_image_workflow_is_named_as_the_dirty_source_with_its_title() {
    let mut guard = LifecycleGuard::default();
    guard.set(CloseGuardSurface::Images, GuardPatch { saving: Some(false), ..labelled("Product shots") });
    assert!(guard.dirty() && !guard.saving());
    assert_eq!(
        guard.sources(),
        CloseGuardSources {
            dirty: vec![CloseGuardSurface::Images],
            saving: vec![],
            images_label: Some("Product shots".to_owned()),
        }
    );
    guard.set(CloseGuardSurface::Images, GuardPatch { saving: Some(false), ..dirty(false) });
    assert!(!guard.dirty() && !guard.saving());
    assert_eq!(guard.sources(), CloseGuardSources::default());
}

/// ts: the Files editor clearing its own state keeps an image workflow's unsaved changes guarded
#[test]
fn the_files_editor_clearing_its_own_state_keeps_an_image_workflows_unsaved_changes_guarded() {
    let mut guard = LifecycleGuard::default();
    guard.set(CloseGuardSurface::Images, labelled("Moodboard"));
    guard.set(CloseGuardSurface::Editor, dirty(true));
    assert_eq!(guard.sources().dirty, [CloseGuardSurface::Editor, CloseGuardSurface::Images]);
    // Switching workspace clears the editor's dirty and saving state only.
    guard.set(CloseGuardSurface::Editor, GuardPatch { saving: Some(false), ..dirty(false) });
    assert!(guard.guarded());
    assert_eq!(
        guard.sources(),
        CloseGuardSources {
            dirty: vec![CloseGuardSurface::Images],
            saving: vec![],
            images_label: Some("Moodboard".to_owned()),
        }
    );
    guard.set(CloseGuardSurface::Images, dirty(false));
    assert!(!guard.guarded());
}

/// ts: a change in one source invalidates an approval even while another keeps the guard dirty
#[test]
fn a_change_in_one_source_invalidates_an_approval_even_while_another_keeps_the_guard_dirty() {
    let mut guard = dirty_editor();
    assert!(guard.arm(guard.revision(), NOW + 5_000, NOW + 8_000, NOW));
    // The person approved discarding the file's edits; an image workflow then became unsaved.
    guard.set(CloseGuardSurface::Images, labelled("Later"));
    assert!(!guard.consume_approval(NOW));
}
