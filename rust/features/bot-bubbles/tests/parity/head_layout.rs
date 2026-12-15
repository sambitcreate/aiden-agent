//! port-of: renderer/bot-bubbles/head-layout.test.ts

use aiden_feature_bot_bubbles::head_layout::{
    BubbleArea, HeadMoveKey, HeadPosition, HeadSpot, MiniChatPlacement, PeekPlacement, StackInput, Velocity,
    close_target_centre, head_x, is_over_close_target, mini_chat_placement, move_head_with_key,
    move_stacked_head_with_key, peek_placement, place_head_in_stack, release_head, share_to_y, stack_heads, y_to_share,
};
use aiden_feature_bot_bubbles::shared::BotBubbleSide;

// A 1000x800 area: heads are 52px, 14px from the edges, so a right head's left
// edge is 934 and the lowest top edge is 734.
const AREA: BubbleArea = BubbleArea { width: 1000.0, height: 800.0 };

fn input(id: &str, side: BotBubbleSide, y: f64) -> StackInput {
    StackInput { id: id.to_owned(), side, y }
}

/// ts: heads sit 14px in from their side
#[test]
fn heads_sit_14px_in_from_their_side() {
    assert_eq!(head_x(BotBubbleSide::Left, AREA), 14.0);
    assert_eq!(head_x(BotBubbleSide::Right, AREA), 934.0);
}

/// ts: a saved share maps to the head's top edge over the area height less one head; the stack keeps the margins
#[test]
fn a_saved_share_maps_to_the_heads_top_edge_over_the_area_height_less_one_head_the_stack_keeps_the_margins() {
    assert_eq!(share_to_y(0.5, AREA), 374.0);
    assert_eq!(share_to_y(0.0, AREA), 0.0);
    assert_eq!(share_to_y(1.0, AREA), 748.0);
    let drawn = stack_heads(
        &[
            input("top", BotBubbleSide::Left, share_to_y(0.0, AREA)),
            input("bottom", BotBubbleSide::Right, share_to_y(1.0, AREA)),
        ],
        AREA,
    );
    assert_eq!(drawn["top"].y, 14.0, "the top margin holds at share 0");
    assert_eq!(drawn["bottom"].y, 734.0, "the bottom margin holds at share 1");
    assert_eq!(y_to_share(374.0, AREA), 0.5);
    assert_eq!(y_to_share(5000.0, AREA), 1.0);
    // The same share lands proportionally lower on a taller display.
    assert_eq!(share_to_y(0.5, BubbleArea { width: 1000.0, height: 1052.0 }), 500.0);
}

/// ts: heads on one side never overlap: a later head is pushed below with a 12px gap
#[test]
fn heads_on_one_side_never_overlap_a_later_head_is_pushed_below_with_a_12px_gap() {
    let placed = stack_heads(
        &[
            input("a", BotBubbleSide::Right, 100.0),
            input("b", BotBubbleSide::Right, 110.0),
            input("c", BotBubbleSide::Left, 110.0),
        ],
        AREA,
    );
    assert_eq!(placed["a"], HeadPosition { x: 934.0, y: 100.0 });
    assert_eq!(placed["b"], HeadPosition { x: 934.0, y: 164.0 });
    assert_eq!(placed["c"], HeadPosition { x: 14.0, y: 110.0 }, "the other side is a separate stack");
}

/// ts: a stack that runs past the bottom is pushed back up to fit
#[test]
fn a_stack_that_runs_past_the_bottom_is_pushed_back_up_to_fit() {
    let placed = stack_heads(
        &[
            input("a", BotBubbleSide::Right, 730.0),
            input("b", BotBubbleSide::Right, 730.0),
            input("c", BotBubbleSide::Right, 730.0),
        ],
        AREA,
    );
    assert_eq!([placed["a"].y, placed["b"].y, placed["c"].y], [606.0, 670.0, 734.0]);
}

/// ts: a release picks the side from where the head is headed, and a flick throws it
#[test]
fn a_release_picks_the_side_from_where_the_head_is_headed_and_a_flick_throws_it() {
    assert_eq!(
        release_head(HeadPosition { x: 600.0, y: 300.0 }, Velocity { x: 0.0, y: 0.0 }, AREA),
        HeadSpot { side: BotBubbleSide::Right, y: 300.0 }
    );
    assert_eq!(
        release_head(HeadPosition { x: 600.0, y: 300.0 }, Velocity { x: -1.0, y: 0.0 }, AREA),
        HeadSpot { side: BotBubbleSide::Left, y: 300.0 }
    );
    assert_eq!(
        release_head(HeadPosition { x: 100.0, y: 300.0 }, Velocity { x: 0.0, y: 0.5 }, AREA),
        HeadSpot { side: BotBubbleSide::Left, y: 360.0 }
    );
    assert_eq!(
        release_head(HeadPosition { x: 100.0, y: 780.0 }, Velocity { x: 0.0, y: 2.0 }, AREA),
        HeadSpot { side: BotBubbleSide::Left, y: 748.0 }
    );
}

/// ts: the × target sits centred 92px above the bottom and pulls a head within 84px
#[test]
fn the_close_target_sits_centred_92px_above_the_bottom_and_pulls_a_head_within_84px() {
    assert_eq!(close_target_centre(AREA), HeadPosition { x: 500.0, y: 708.0 });
    assert!(is_over_close_target(HeadPosition { x: 474.0, y: 682.0 }, AREA), "centred on the target");
    assert!(is_over_close_target(HeadPosition { x: 474.0, y: 598.0 }, AREA), "84px above it");
    assert!(!is_over_close_target(HeadPosition { x: 474.0, y: 597.0 }, AREA), "85px above it");
}

/// ts: arrow keys switch sides or move a head 40px, never past the margins
#[test]
fn arrow_keys_switch_sides_or_move_a_head_40px_never_past_the_margins() {
    assert_eq!(
        move_head_with_key(HeadSpot { side: BotBubbleSide::Right, y: 300.0 }, HeadMoveKey::ArrowLeft, AREA),
        HeadSpot { side: BotBubbleSide::Left, y: 300.0 }
    );
    assert_eq!(
        move_head_with_key(HeadSpot { side: BotBubbleSide::Left, y: 300.0 }, HeadMoveKey::ArrowRight, AREA),
        HeadSpot { side: BotBubbleSide::Right, y: 300.0 }
    );
    assert_eq!(
        move_head_with_key(HeadSpot { side: BotBubbleSide::Right, y: 300.0 }, HeadMoveKey::ArrowDown, AREA),
        HeadSpot { side: BotBubbleSide::Right, y: 340.0 }
    );
    assert_eq!(
        move_head_with_key(HeadSpot { side: BotBubbleSide::Right, y: 30.0 }, HeadMoveKey::ArrowUp, AREA),
        HeadSpot { side: BotBubbleSide::Right, y: 14.0 }
    );
    assert_eq!(
        move_head_with_key(HeadSpot { side: BotBubbleSide::Right, y: 720.0 }, HeadMoveKey::ArrowDown, AREA),
        HeadSpot { side: BotBubbleSide::Right, y: 734.0 }
    );
}

/// ts: the mini chat opens beside a right head, toward the middle, with its pointer on the head's centre
#[test]
fn the_mini_chat_opens_beside_a_right_head_toward_the_middle_with_its_pointer_on_the_heads_centre() {
    assert_eq!(
        mini_chat_placement(HeadPosition { x: 934.0, y: 300.0 }, BotBubbleSide::Right, AREA),
        MiniChatPlacement {
            x: 580.0,
            y: 272.0,
            width: 340.0,
            height: 440.0,
            caret_side: BotBubbleSide::Right,
            caret_y: 54.0,
        }
    );
}

/// ts: a mini chat near the bottom stays inside the area and its pointer still finds the head
#[test]
fn a_mini_chat_near_the_bottom_stays_inside_the_area_and_its_pointer_still_finds_the_head() {
    let placement = mini_chat_placement(HeadPosition { x: 934.0, y: 700.0 }, BotBubbleSide::Right, AREA);
    assert_eq!(placement.y, 346.0, "800 - 14 - 440");
    assert_eq!(placement.caret_y, 380.0, "the head's centre (726) less the chat's top");
}

/// ts: in a small area the mini chat shrinks to fit beside a left head
#[test]
fn in_a_small_area_the_mini_chat_shrinks_to_fit_beside_a_left_head() {
    assert_eq!(
        mini_chat_placement(
            HeadPosition { x: 14.0, y: 14.0 },
            BotBubbleSide::Left,
            BubbleArea { width: 400.0, height: 300.0 }
        ),
        MiniChatPlacement {
            x: 80.0,
            y: 14.0,
            width: 306.0,
            height: 272.0,
            caret_side: BotBubbleSide::Left,
            caret_y: 26.0,
        }
    );
}

/// ts: the peek sits 10px inside a head, centred on it, at most 230px wide
#[test]
fn the_peek_sits_10px_inside_a_head_centred_on_it_at_most_230px_wide() {
    assert_eq!(
        peek_placement(HeadPosition { x: 934.0, y: 300.0 }, BotBubbleSide::Right, AREA),
        PeekPlacement { side: BotBubbleSide::Right, x: 924.0, y: 326.0, max_width: 230.0 }
    );
    assert_eq!(
        peek_placement(
            HeadPosition { x: 14.0, y: 14.0 },
            BotBubbleSide::Left,
            BubbleArea { width: 200.0, height: 300.0 }
        ),
        PeekPlacement { side: BotBubbleSide::Left, x: 76.0, y: 40.0, max_width: 110.0 }
    );
}

/// ts: Up and Down on a stacked head step past its neighbour instead of sticking behind it
#[test]
fn up_and_down_on_a_stacked_head_step_past_its_neighbour_instead_of_sticking_behind_it() {
    let heads = vec![input("a", BotBubbleSide::Right, 100.0), input("b", BotBubbleSide::Right, 110.0)];
    let up = move_stacked_head_with_key(&heads, "b", HeadMoveKey::ArrowUp, AREA).unwrap();
    assert_eq!(up, HeadSpot { side: BotBubbleSide::Right, y: 36.0 });
    let swapped = stack_heads(&[heads[0].clone(), input("b", up.side, up.y)], AREA);
    assert_eq!([swapped["b"].y, swapped["a"].y], [36.0, 100.0]);
    assert_eq!(
        move_stacked_head_with_key(&heads, "a", HeadMoveKey::ArrowDown, AREA),
        Some(HeadSpot { side: BotBubbleSide::Right, y: 228.0 })
    );
    assert_eq!(
        move_stacked_head_with_key(&[input("c", BotBubbleSide::Left, 300.0)], "c", HeadMoveKey::ArrowUp, AREA),
        Some(HeadSpot { side: BotBubbleSide::Left, y: 260.0 })
    );
}

/// ts: at the top margin, Up still moves a head ahead of the one above it
#[test]
fn at_the_top_margin_up_still_moves_a_head_ahead_of_the_one_above_it() {
    let heads = vec![input("a", BotBubbleSide::Right, 14.0), input("b", BotBubbleSide::Right, 30.0)];
    let up = move_stacked_head_with_key(&heads, "b", HeadMoveKey::ArrowUp, AREA).unwrap();
    let placed = stack_heads(&[heads[0].clone(), input("b", up.side, up.y)], AREA);
    assert_eq!([placed["b"].y, placed["a"].y], [14.0, 78.0]);
}

fn round_trip(heads: Vec<StackInput>) -> Vec<StackInput> {
    heads.into_iter().map(|head| StackInput { y: share_to_y(y_to_share(head.y, AREA), AREA), ..head }).collect()
}

fn drawn_order(heads: &[StackInput]) -> Vec<String> {
    let drawn = stack_heads(heads, AREA);
    let mut entries: Vec<(String, HeadPosition)> = drawn.into_iter().collect();
    entries.sort_by(|a, b| a.1.y.total_cmp(&b.1.y));
    entries.into_iter().map(|(id, at)| format!("{id}@{}", at.y)).collect()
}

/// ts: a head moved above a neighbour on the top margin stays above it once saved
#[test]
fn a_head_moved_above_a_neighbour_on_the_top_margin_stays_above_it_once_saved() {
    let mut heads = vec![input("a", BotBubbleSide::Right, 14.0), input("b", BotBubbleSide::Right, 30.0)];
    let up = move_stacked_head_with_key(&heads, "b", HeadMoveKey::ArrowUp, AREA).unwrap();
    heads = round_trip(vec![heads[0].clone(), input("b", up.side, up.y)]);
    assert_eq!(drawn_order(&heads), ["b@14", "a@78"]);

    heads.push(input("c", BotBubbleSide::Right, 300.0));
    let press_up = |heads: &mut Vec<StackInput>| {
        let next = move_stacked_head_with_key(heads, "c", HeadMoveKey::ArrowUp, AREA).unwrap();
        let updated: Vec<StackInput> =
            heads.iter().map(|h| if h.id == "c" { input("c", next.side, next.y) } else { h.clone() }).collect();
        *heads = round_trip(updated);
    };
    for _ in 0..4 {
        press_up(&mut heads);
    }
    assert_eq!(drawn_order(&heads), ["b@14", "c@78", "a@142"]);
    press_up(&mut heads);
    assert_eq!(drawn_order(&heads), ["c@14", "b@78", "a@142"]);
}

/// ts: a head moved below a neighbour on the bottom margin stays below it once saved
#[test]
fn a_head_moved_below_a_neighbour_on_the_bottom_margin_stays_below_it_once_saved() {
    let mut heads = vec![input("a", BotBubbleSide::Left, 734.0), input("b", BotBubbleSide::Left, 700.0)];
    assert_eq!(drawn_order(&heads), ["b@670", "a@734"]);
    let down = move_stacked_head_with_key(&heads, "b", HeadMoveKey::ArrowDown, AREA).unwrap();
    heads = round_trip(vec![heads[0].clone(), input("b", down.side, down.y)]);
    assert_eq!(drawn_order(&heads), ["a@670", "b@734"]);
}

/// ts: heads dropped one after another past the top edge stack newest first, and keep that order once saved
#[test]
fn heads_dropped_one_after_another_past_the_top_edge_stack_newest_first_and_keep_that_order_once_saved() {
    let mut heads = vec![input("a", BotBubbleSide::Right, 400.0), input("b", BotBubbleSide::Right, 500.0)];
    for id in ["a", "b"] {
        let spot = place_head_in_stack(
            &heads,
            id,
            release_head(HeadPosition { x: 934.0, y: -40.0 }, Velocity { x: 0.0, y: 0.0 }, AREA),
            AREA,
        );
        let updated: Vec<StackInput> =
            heads.iter().map(|h| if h.id == id { input(id, spot.side, spot.y) } else { h.clone() }).collect();
        heads = round_trip(updated);
    }
    assert_eq!(drawn_order(&heads), ["b@14", "a@78"]);
    assert_eq!(
        place_head_in_stack(&heads, "a", HeadSpot { side: BotBubbleSide::Right, y: 300.0 }, AREA),
        HeadSpot { side: BotBubbleSide::Right, y: 300.0 }
    );
}
