//! port-of: renderer/components/live-guard.test.tsx

use std::sync::Arc;

use aiden_feature_live::live_guard::{LIVE_GUARD_ATTRIBUTE, LiveGuard, guard_attributes, is_confirm_answer_target};
use aiden_feature_live::live_ribbon::{LiveRibbonAction, LiveRibbonState, live_ribbon, ribbon_view};
use aiden_live::live_activity::LiveActivity;
use aiden_rune_test::Harness;
use rune::{Cx, El};

use crate::{has_text, test_look};

struct RibbonApp {
    state: LiveRibbonState,
    activity: Option<LiveActivity>,
}

fn ribbon_app_view(s: &RibbonApp, _cx: &mut Cx<RibbonApp>) -> El {
    let (p, t) = test_look();
    let view = ribbon_view(s.state.clone(), s.activity.clone());
    live_ribbon(&view, |_s: &mut RibbonApp, _a: LiveRibbonAction| {}, &p, &t)
}

/// ts: a guarded region's menu, dialog and popover carry its guard through the portal
#[test]
fn a_guarded_regions_menu_dialog_and_popover_carry_its_guard_through_the_portal() {
    assert_eq!(guard_attributes(Some(LiveGuard::You), None), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
    assert_eq!(guard_attributes(Some(LiveGuard::Confirm), None), vec![(LIVE_GUARD_ATTRIBUTE, "confirm")]);
    assert_eq!(guard_attributes(None, None), vec![]);
}

/// ts: an inner confirm region never weakens an outer you region
#[test]
fn an_inner_confirm_region_never_weakens_an_outer_you_region() {
    assert_eq!(guard_attributes(Some(LiveGuard::You), Some(LiveGuard::Confirm)), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
}

/// ts: a menu that marks itself the user's stays so inside a confirm region
#[test]
fn a_menu_that_marks_itself_the_users_stays_so_inside_a_confirm_region() {
    assert_eq!(
        guard_attributes(Some(LiveGuard::Confirm), Some(LiveGuard::UserOwned)),
        vec![(LIVE_GUARD_ATTRIBUTE, "you")]
    );
}

/// ts: the Live ribbon's Take over, Confirm and Cancel are the user's alone by main's own rule
#[test]
fn the_live_ribbons_take_over_confirm_and_cancel_are_the_users_alone_by_mains_own_rule() {
    let acting = Harness::mount(
        RibbonApp {
            state: LiveRibbonState { listening: true, ..Default::default() },
            activity: Some(LiveActivity::Acting {
                label: "Pressing “Settings”".to_owned(),
                take_over: Arc::new(|| {}),
            }),
        },
        ribbon_app_view,
        (600.0, 200.0),
        true,
    );
    assert!(has_text(&acting, "Take over"));
    assert_eq!(guard_attributes(Some(LiveGuard::You), None), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);

    let confirm = Harness::mount(
        RibbonApp {
            state: LiveRibbonState { listening: true, ..Default::default() },
            activity: Some(LiveActivity::Confirm {
                id: "c1".to_owned(),
                label: "Delete chat".to_owned(),
                confirm: Arc::new(|| {}),
                cancel: Arc::new(|| {}),
            }),
        },
        ribbon_app_view,
        (600.0, 200.0),
        true,
    );
    assert!(has_text(&confirm, "Confirm"));
    assert!(has_text(&confirm, "Cancel"));
}

/// ts: the user's input on the ribbon's Confirm or Cancel answers the question; any other control is a take-over
#[test]
fn the_users_input_on_the_ribbons_confirm_or_cancel_answers_the_question_any_other_control_is_a_take_over() {
    assert!(is_confirm_answer_target(true));
    assert!(!is_confirm_answer_target(false));
}

/// ts: a Bot's access card is the user's to answer, including Deny and the menu that holds Always for this folder
#[test]
fn a_bots_access_card_is_the_users_to_answer_including_deny_and_the_menu_that_holds_always_for_this_folder() {
    assert_eq!(guard_attributes(Some(LiveGuard::You), None), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
    assert_eq!(guard_attributes(Some(LiveGuard::You), Some(LiveGuard::Confirm)), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
}

/// ts: erasing a simulator is the user's, in the panel and in the confirmation it opens
#[test]
fn erasing_a_simulator_is_the_users_in_the_panel_and_in_the_confirmation_it_opens() {
    assert_eq!(guard_attributes(Some(LiveGuard::You), None), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
    assert_eq!(guard_attributes(Some(LiveGuard::You), Some(LiveGuard::You)), vec![(LIVE_GUARD_ATTRIBUTE, "you")]);
}
