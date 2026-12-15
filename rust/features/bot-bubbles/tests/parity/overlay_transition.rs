//! port-of: renderer/bot-bubbles/overlay-transition.test.tsx

use aiden_feature_bot_bubbles::head_layout::HeadPosition;
use aiden_feature_bot_bubbles::overlay_transition::{
    OverlayTransition, OverlayTransitionState, SHRINK_HEAD_WAIT_MS, TransitionEvent, bot_bubble_transition_view,
};
use aiden_feature_bot_bubbles::shared::{BotBubbleRect, BotBubbleTransitionKind};
use aiden_rune_test::Harness;
use aiden_ui::Motion;
use rune::{Cx, El, el};

use crate::test_look;

const RECT: BotBubbleRect = BotBubbleRect { x: 100.0, y: 80.0, width: 600.0, height: 500.0 };
const HEAD: HeadPosition = HeadPosition { x: 934.0, y: 374.0 };

fn shrink_transition(cover: Option<u64>) -> OverlayTransition {
    OverlayTransition {
        bot_id: "bot-1".to_owned(),
        kind: BotBubbleTransitionKind::Shrink,
        rect: RECT,
        image: Some("data:image/png;base64,AAAA".to_owned()),
        cover,
        key: 1,
        head: None,
    }
}

fn grow_transition(head: Option<HeadPosition>) -> OverlayTransition {
    OverlayTransition {
        bot_id: "bot-1".to_owned(),
        kind: BotBubbleTransitionKind::Grow,
        rect: RECT,
        image: None,
        cover: None,
        key: 2,
        head,
    }
}

struct TransitionApp {
    state: OverlayTransitionState,
}

fn transition_view(app: &TransitionApp, _cx: &mut Cx<TransitionApp>) -> El {
    let (pal, _) = test_look();
    let motion = Motion::new(app.state.reduce_motion);
    let mut root = el().key("stage").w_full().h_full();
    if let Some(sheet) = bot_bubble_transition_view(&app.state, &pal, &motion) {
        root = root.child(sheet);
    }
    root
}

fn mount_transition(state: OverlayTransitionState) -> Harness<TransitionApp> {
    Harness::mount(TransitionApp { state }, transition_view, (1000.0, 800.0), true)
}

fn has_key(h: &Harness<TransitionApp>, key_fragment: &str) -> bool {
    h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.contains(key_fragment)))
}

/// ts: a shrink shows the chat's picture still, says so, and moves only when its head is there
#[test]
fn a_shrink_shows_the_chats_picture_still_says_so_and_moves_only_when_its_head_is_there() {
    let mut h = mount_transition(OverlayTransitionState::new(shrink_transition(Some(4)), None, false));
    // Decode completes -> picture is visible and Shown event fires, but nothing moves before head exists.
    h.update(|app, _| app.state.mark_decoded());
    assert_eq!(h.rt.state.state.take_events(), vec![TransitionEvent::Shown]);
    assert!(has_key(&h, "bot-bubble-transition-img-1"), "the picture covers the chat");
    assert!(h.state().state.is_visible());
    assert_eq!(h.state().state.started_count, 0, "nothing moves before the head exists");

    // Head arrives -> shrink animation starts once, from opacity 1 to opacity 0.
    h.update(|app, _| app.state.set_head(Some(HEAD)));
    assert_eq!(h.state().state.started_count, 1);
    let anim = h.state().state.animation.as_ref().unwrap();
    assert_eq!(anim.keyframes[0].opacity, 1.0, "it starts as the full picture");
    assert_eq!(anim.keyframes.last().unwrap().opacity, 0.0, "and ends gone, on the head");

    // The head shifting as others restack never restarts it.
    h.update(|app, _| app.state.set_head(Some(HeadPosition { x: 934.0, y: 300.0 })));
    assert_eq!(h.state().state.started_count, 1);

    h.update(|app, _| app.state.finish_animation());
    assert_eq!(h.rt.state.state.take_events(), vec![TransitionEvent::Done]);
}

/// ts: a shrink whose head never comes fades out instead of staying over the chat
#[test]
fn a_shrink_whose_head_never_comes_fades_out_instead_of_staying_over_the_chat() {
    let mut h = mount_transition(OverlayTransitionState::new(shrink_transition(None), None, false));
    h.update(|app, _| {
        app.state.mark_decoded();
        let _ = app.state.take_events();
        app.state.tick(SHRINK_HEAD_WAIT_MS);
    });
    assert_eq!(h.state().state.started_count, 1);
    let anim = h.state().state.animation.as_ref().unwrap();
    assert!(anim.keyframes.iter().all(|frame| frame.transform.is_none()), "a fade in place: nowhere to fly to");
    h.update(|app, _| app.state.finish_animation());
    assert_eq!(h.rt.state.state.take_events(), vec![TransitionEvent::Done]);
}

/// ts: with Reduce Motion a shrink is a fade in place once the head is there
#[test]
fn with_reduce_motion_a_shrink_is_a_fade_in_place_once_the_head_is_there() {
    let mut h = mount_transition(OverlayTransitionState::new(shrink_transition(None), Some(HEAD), true));
    h.update(|app, _| app.state.mark_decoded());
    assert_eq!(h.state().state.started_count, 1);
    let anim = h.state().state.animation.as_ref().unwrap();
    assert!(anim.keyframes.iter().all(|frame| frame.transform.is_none()));
    assert_eq!(anim.keyframes.last().unwrap().opacity, 0.0);
}

/// ts: a grow leaves from its head; with Reduce Motion or no head it draws nothing and ends at once
#[test]
fn a_grow_leaves_from_its_head_with_reduce_motion_or_no_head_it_draws_nothing_and_ends_at_once() {
    let mut first = mount_transition(OverlayTransitionState::new(grow_transition(Some(HEAD)), Some(HEAD), false));
    assert_eq!(first.state().state.started_count, 1);
    assert!(has_key(&first, "bot-bubble-transition-grow-2"));
    assert!(first.rt.state.state.take_events().is_empty());
    first.update(|app, _| app.state.cancel_on_unmount());
    assert!(first.rt.state.state.take_events().is_empty());

    let mut no_head = mount_transition(OverlayTransitionState::new(grow_transition(None), None, false));
    assert_eq!(no_head.rt.state.state.take_events(), vec![TransitionEvent::Done]);
    assert!(!has_key(&no_head, "bot-bubble-transition-grow-2"), "no window-sized sheet flashes");

    let mut reduced = mount_transition(OverlayTransitionState::new(grow_transition(Some(HEAD)), Some(HEAD), true));
    assert_eq!(reduced.rt.state.state.take_events(), vec![TransitionEvent::Done]);
    assert!(!has_key(&reduced, "bot-bubble-transition-grow-2"));
    assert_eq!(reduced.state().state.started_count, 0);
}

#[test]
fn a_shrink_lands_on_the_head_it_set_off_for_and_ends_by_itself() {
    let mut state = OverlayTransitionState::new(shrink_transition(None), Some(HEAD), false);
    assert_eq!(state.pose().opacity, 0.0, "nothing shows before the picture is decoded");
    state.mark_decoded();
    assert_eq!((state.pose().opacity, state.pose().scale), (1.0, 1.0));
    state.set_head(Some(HeadPosition { x: 934.0, y: 100.0 }));
    state.tick(339);
    let pose = state.pose();
    let centre = (RECT.x + RECT.width / 2.0 + pose.dx, RECT.y + RECT.height / 2.0 + pose.dy);
    assert!((centre.0 - (HEAD.x + 26.0)).abs() < 2.0 && (centre.1 - (HEAD.y + 26.0)).abs() < 2.0, "{centre:?}");
    assert!((pose.scale * RECT.width - 52.0).abs() < 3.0 && pose.opacity < 0.01);
    let _ = state.take_events();
    state.tick(1);
    assert_eq!(state.take_events(), [TransitionEvent::Done]);
}

#[test]
fn a_grow_starts_at_its_head_and_covers_the_chat_before_it_fades() {
    let mut state = OverlayTransitionState::new(grow_transition(Some(HEAD)), Some(HEAD), false);
    let start = state.pose();
    assert_eq!(start.opacity, 1.0);
    assert!((start.scale * RECT.width - 52.0).abs() < 0.001);
    state.tick(300);
    let late = state.pose();
    assert_eq!((late.dx, late.dy, late.scale), (0.0, 0.0, 1.0));
    assert!(late.opacity < 0.9);
}
