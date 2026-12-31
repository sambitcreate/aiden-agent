//! port-of: renderer/components/turn-deck.test.tsx

#![allow(clippy::expect_used, reason = "tests fail loudly")]

use aiden_rune_test::Harness;
use aiden_theme::ChatViewStyle;
use serde_json::json;

use super::*;
use crate::chat_find_bar::{CHAT_FIND_INPUT_KEY, CHAT_FIND_NEXT_KEY, CHAT_FIND_STATUS_KEY, match_highlight_key};
use crate::fakes::{FakeHost, solid_image};
use crate::host::InterruptedReply;

fn multi_turn_host() -> FakeHost {
    let mut host = FakeHost::new(
        "deck-chat",
        FakeHost::messages(json!([
            { "id": "u1", "role": "user", "content": "First prompt about alpha", "createdAt": 1 },
            {
                "id": "a1",
                "role": "assistant",
                "content": "Let me check app.rs.\n\nAlpha reply updated the app.",
                "createdAt": 2,
                "timeline": {
                    "version": 3,
                    "generationId": "g1",
                    "status": "completed",
                    "startedAt": 10,
                    "finishedAt": 40,
                    "steps": [{
                        "kind": "tool",
                        "id": "s1",
                        "order": 1,
                        "toolCallId": "tc1",
                        "toolName": "edit_file",
                        "label": "Edit file",
                        "status": "completed",
                        "startedAt": 10,
                        "updatedAt": 30,
                        "finishedAt": 30,
                        "contentOffset": 21,
                        "target": "src/app.rs",
                        "lineChanges": { "additions": 5, "deletions": 2 }
                    }]
                }
            },
            { "id": "u2", "role": "user", "content": "Second prompt about beta", "createdAt": 3 },
            { "id": "a2", "role": "assistant", "content": "Beta reply complete.", "createdAt": 4 },
            { "id": "u3", "role": "user", "content": "Third prompt about gamma", "createdAt": 5 },
            { "id": "a3", "role": "assistant", "content": "Gamma reply complete.", "createdAt": 6 }
        ])),
    );
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    crate::sync(&mut host);
    host
}

/// Rust-only: which turn is shown is told, not drawn: the line stood under the cards, over the composer.
#[test]
fn the_line_that_tells_the_turn_is_not_drawn() {
    let mut host = multi_turn_host();
    host.dark = true;
    let view = |s: &FakeHost, cx: &mut rune::Cx<FakeHost>| {
        rune::col().w_full().h_full().child(rune::col().w_full().h(600.0).child(crate::view(s, cx)))
    };
    let mut h = Harness::mount(host, view, (960.0, 640.0), true);
    assert_eq!(h.by_key("turn-deck-status").and_then(|line| line.info.text).as_deref(), Some("Turn 3 of 3"));
    assert!(h.is_blank([0.0, 604.0, 960.0, 32.0]));
}

/// ts: ArrowUp and ArrowDown step turns only in chat focus, never in inputs or sidebars
#[test]
fn turn_deck_navigates_with_keyboard_rail_peeks_work_trace_and_outcome_review() {
    let mut h = Harness::mount(multi_turn_host(), |s, cx| crate::view(s, cx), (960.0, 640.0), false);
    assert!(h.by_key(TURN_DECK_KEY).is_some(), "Cards view mounts TurnDeck");
    assert!(h.by_key(TURN_SCRUBBER_RAIL_KEY).is_some(), "scrubber rail shown for 3 turns");
    // Starts on latest turn (index 2: Gamma).
    assert!(h.by_key("turn-card-turn-u3").is_some());
    assert!(h.by_key(TURN_PEEK_PREV_KEY).is_some());
    assert!(h.by_key(TURN_PEEK_NEXT_KEY).is_none());

    // Home jumps to turn 0 (Alpha).
    h.focus(TURN_DECK_KEY);
    h.press("Home");
    h.settle();
    assert!(h.by_key("turn-card-turn-u1").is_some(), "Home jumps to first turn");
    assert!(h.by_key(TURN_PEEK_PREV_KEY).is_none());
    assert!(h.by_key(TURN_PEEK_NEXT_KEY).is_some());

    // Work Trace popover is unmounted while closed, opens & moves focus on click, closes & restores focus on Escape.
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_none());
    let trace_btn = h.by_key(&work_trace_trigger_key("turn-u1")).expect("Inspect work trigger");
    h.click_node(&trace_btn);
    h.settle();
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_some(), "Work trace popover opens");
    assert_eq!(h.focused().as_deref(), Some(WORK_TRACE_POPOVER_KEY), "focus moves into Work trace popover");
    h.press("Escape");
    h.settle();
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_none(), "Escape closes Work trace popover");
    assert_eq!(
        h.focused().as_deref(),
        Some(work_trace_trigger_key("turn-u1").as_str()),
        "Escape returns focus to Inspect work trigger"
    );

    // OutcomeShelf diff pill opens Review focused on src/app.rs.
    let diff_pill = h.by_key("outcome-diff-turn-u1-0").expect("diff pill");
    h.click_node(&diff_pill);
    h.settle();
    assert_eq!(h.state().review_focus_requests, vec![(Some("src/app.rs".to_owned()), vec!["src/app.rs".to_owned()])]);

    // ArrowDown steps to turn 1 (Beta); End jumps to turn 2 (Gamma).
    h.focus(TURN_DECK_KEY);
    h.press("ArrowDown");
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "ArrowDown steps to turn 1");
    h.press("End");
    h.settle();
    assert!(h.by_key("turn-card-turn-u3").is_some(), "End jumps to latest turn");

    // Clicking scrubber dot 0 jumps back to turn 0.
    let dot0 = h.by_key(&turn_dot_key(0)).expect("dot 0");
    h.click_node(&dot0);
    h.settle();
    assert!(h.by_key("turn-card-turn-u1").is_some(), "dot click jumps to turn 0");
}

/// ts: TurnDeck mounts only the active turn card and steps magnetically on wheel & dot click
#[test]
fn turn_deck_wheel_steps_and_absorbs_trackpad_momentum() {
    let mut h = Harness::mount(multi_turn_host(), |s, cx| crate::view(s, cx), (960.0, 640.0), false);
    let deck = h.by_key(TURN_DECK_KEY).expect("deck");
    let [x, y, w, height] = deck.info.rect;
    let (cx, cy) = (x + w * 0.5, y + height * 0.5);

    // Flick up (positive Rune dy = scroll up) steps from turn 2 -> turn 1.
    h.update(|s, _| s.now = 1_000.0);
    h.rt.wheel_event(WheelEvent::new(0.0, 40.0).at(cx, cy));
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "upward flick steps to turn 1");

    // Immediate decaying momentum event 20ms later is absorbed (stays on turn 1).
    h.update(|s, _| s.now = 1_020.0);
    h.rt.wheel_event(WheelEvent::new(0.0, 25.0).at(cx, cy));
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "momentum tail absorbed");

    // After idle pause (>100ms), another upward flick steps to turn 0.
    h.update(|s, _| s.now = 1_200.0);
    h.rt.wheel_event(WheelEvent::new(0.0, 20.0).at(cx, cy));
    h.settle();
    assert!(h.by_key("turn-card-turn-u1").is_some(), "fresh flick steps to turn 0");
}

/// B1 + M2: a long overflowing reply inside a 2-card chat scrolls by wheel and keyboard before
/// stepping cards at its edges, and scrolling down on the last card never locks wheel input.
#[test]
fn turn_deck_long_reply_scrolls_by_wheel_and_keyboard_before_stepping_cards() {
    let long_body = (0..60)
        .map(|i| format!("Long reply paragraph {i}: detailed explanation line."))
        .collect::<Vec<_>>()
        .join("\n\n");
    let mut host = FakeHost::new(
        "long-deck",
        FakeHost::messages(json!([
            { "id": "u1", "role": "user", "content": "First prompt", "createdAt": 1 },
            { "id": "a1", "role": "assistant", "content": long_body, "createdAt": 2 },
            { "id": "u2", "role": "user", "content": "Second prompt", "createdAt": 3 },
            { "id": "a2", "role": "assistant", "content": long_body, "createdAt": 4 }
        ])),
    );
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    crate::sync(&mut host);

    let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (800.0, 420.0), false);
    h.advance(50.0);
    let initial = h.state().ui.turn_deck.stage_scroll.get().expect("stage scroll recorded");
    assert!(initial.max[1] > 200.0, "reply overflows deck stage: {initial:?}");

    // On the last card (turn-u2), wheel down (negative Rune dy) scrolls the long reply instead of locking out scrolling.
    let stage = h.by_key(TURN_DECK_STAGE_KEY).expect("stage");
    let [x, y, w, height] = stage.info.rect;
    let (cx, cy) = (x + w * 0.5, y + height * 0.5);
    h.update(|s, _| s.now = 1_000.0);
    h.rt.wheel_event(WheelEvent::new(0.0, -80.0).at(cx, cy));
    h.advance(50.0);
    let after_w1 = h.state().ui.turn_deck.stage_scroll.get().expect("scroll after w1");
    assert!(after_w1.offset[1] > initial.offset[1], "wheel down scrolls long reply: {after_w1:?}");
    assert!(h.by_key("turn-card-turn-u2").is_some(), "stays on turn-u2 while scrolling");

    // A second wheel event 20ms later continues scrolling (not swallowed by momentum lock).
    h.update(|s, _| s.now = 1_020.0);
    h.rt.wheel_event(WheelEvent::new(0.0, -80.0).at(cx, cy));
    h.advance(50.0);
    let after_w2 = h.state().ui.turn_deck.stage_scroll.get().expect("scroll after w2");
    assert!(after_w2.offset[1] > after_w1.offset[1], "continued wheel scrolls further: {after_w2:?}");

    // Keyboard ArrowDown / PageDown scrolls the long card; ArrowUp scrolls back before stepping.
    h.focus(TURN_DECK_KEY);
    h.press("PageDown");
    h.advance(50.0);
    let after_pgdn = h.state().ui.turn_deck.stage_scroll.get().expect("scroll after pgdn");
    assert!(after_pgdn.offset[1] > after_w2.offset[1], "PageDown scrolls long card: {after_pgdn:?}");
    assert!(h.by_key("turn-card-turn-u2").is_some(), "PageDown does not prematurely leave card");

    // Jump to turn 0 (which starts at offset 0) and press ArrowDown: scrolls turn 0 instead of jumping to turn 1.
    h.press("Home");
    h.advance(50.0);
    assert!(h.by_key("turn-card-turn-u1").is_some(), "Home jumps to turn 0");
    h.press("ArrowDown");
    h.advance(50.0);
    let after_down = h.state().ui.turn_deck.stage_scroll.get().expect("scroll on turn 0");
    assert!(h.by_key("turn-card-turn-u1").is_some(), "ArrowDown scrolls overflowing turn 0 first");
    assert!(after_down.offset[1] > 1.0, "ArrowDown moved scroll offset: {after_down:?}");

    // Scroll back to top of turn 0 with ArrowUp, then scroll to bottom and ArrowDown steps to turn 1.
    h.update(|_, tx| tx.scroll_to_y(TURN_DECK_STAGE_KEY, after_down.max[1]));
    h.advance(50.0);
    h.press("ArrowDown");
    h.advance(50.0);
    assert!(h.by_key("turn-card-turn-u2").is_some(), "ArrowDown at bottom edge steps to next card");
}

/// B2: failed turns, interrupted replies, generation errors, notices, and hook-blocked callouts
/// remain visible and actionable in Cards mode.
#[test]
fn turn_deck_renders_failed_turn_interrupted_callout_notices_and_retry_actions() {
    let mut host = FakeHost::new(
        "failed-deck",
        FakeHost::messages(json!([
            {
                "id": "u1",
                "role": "user",
                "content": "Run deploy",
                "createdAt": 1,
                "hookBlocked": { "reason": "Blocked by pre-send policy" }
            },
            {
                "id": "a1",
                "role": "assistant",
                "content": "",
                "createdAt": 2,
                "providerFailure": {
                    "version": 1,
                    "category": "rate_limit",
                    "attempts": 1,
                    "retryExhausted": false
                }
            }
        ])),
    );
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    host.snapshot.interrupted = Some(InterruptedReply { busy: false, approval_summaries: vec!["Run deploy".into()] });
    host.snapshot.error = Some("Background generation failed.".into());
    host.snapshot.failure_actions =
        Some(crate::host::FailureActions { message_id: "a1".into(), busy: false, switch_model: true });
    crate::sync(&mut host);

    let h = Harness::mount(host, |s, cx| crate::view(s, cx), (960.0, 640.0), false);
    assert!(h.by_key("message:u1-hook-blocked").is_some(), "hook-blocked callout rendered");
    assert!(h.by_key("message:a1-failure").is_some(), "provider failure callout rendered on empty failed reply");
    assert!(h.by_role("button", "Try again").is_some(), "Try again action rendered");
    assert!(h.by_role("button", "Switch model").is_some(), "Switch model action rendered");
    assert!(h.by_key("interrupted-reply").is_some(), "interrupted reply callout rendered");
    assert!(h.by_key("generation-error").is_some(), "generation error callout rendered");
}

/// M1: image-only replies render their image attachments, and settled tools-only replies keep
/// the Inspect work trigger even when final prose is empty.
#[test]
fn turn_deck_renders_image_only_reply_and_tools_only_inspect_work_trigger() {
    let mut host = FakeHost::new(
        "media-and-tools",
        FakeHost::messages(json!([
            { "id": "u1", "role": "user", "content": "Make an image", "createdAt": 1 },
            {
                "id": "a1",
                "role": "assistant",
                "content": "",
                "createdAt": 2,
                "attachments": [{
                    "id": "img-only-1",
                    "kind": "image",
                    "name": "diagram.png",
                    "mimeType": "image/png",
                    "size": 1024
                }]
            },
            { "id": "u2", "role": "user", "content": "Run checks", "createdAt": 3 },
            {
                "id": "a2",
                "role": "assistant",
                "content": "",
                "createdAt": 4,
                "timeline": {
                    "version": 3,
                    "generationId": "g2",
                    "status": "completed",
                    "startedAt": 10,
                    "finishedAt": 40,
                    "steps": [{
                        "kind": "tool",
                        "id": "s2",
                        "order": 1,
                        "toolCallId": "tc2",
                        "toolName": "run_command",
                        "label": "Run command",
                        "status": "completed",
                        "startedAt": 10,
                        "updatedAt": 30,
                        "finishedAt": 30,
                        "detail": "cargo test"
                    }]
                }
            }
        ])),
    );
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    host.images.insert("img-only-1".into(), Some(solid_image(4, 4)));
    crate::sync(&mut host);

    let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (960.0, 640.0), false);
    // Latest card is tools-only reply (turn-u2): Inspect work trigger must be present.
    assert!(
        h.by_key(&work_trace_trigger_key("turn-u2")).is_some(),
        "settled tools-only reply shows Inspect work trigger"
    );

    // Jump to turn 0 (image-only reply): image attachment must render even with empty text.
    h.focus(TURN_DECK_KEY);
    h.press("Home");
    h.settle();
    assert!(h.by_key("turn-card-turn-u1").is_some());
    assert!(h.by_key("message:a1-attachments").is_some(), "image-only reply renders its attachments block");
}

/// ts: sending a new prompt auto-snaps from tail to the new turn card
/// M3: starting a new live run while viewing an older card automatically jumps to the live card.
#[test]
fn turn_deck_jumps_to_live_card_when_new_run_starts_from_older_card() {
    let mut h = Harness::mount(multi_turn_host(), |s, cx| crate::view(s, cx), (960.0, 640.0), false);
    h.focus(TURN_DECK_KEY);
    h.press("Home");
    h.settle();
    assert!(h.by_key("turn-card-turn-u1").is_some(), "reader is viewing older turn 0");

    // User sends a new prompt and a live run begins.
    h.update(|s, tx| {
        s.snapshot.messages.push(
            serde_json::from_value(json!({
                "id": "u4",
                "role": "user",
                "content": "Fourth prompt",
                "createdAt": 7
            }))
            .expect("valid msg"),
        );
        s.snapshot.streaming_text = Some("Streaming answer…".into());
        crate::sync_with_tx(s, Some(tx));
    });
    h.advance(50.0);
    assert!(h.by_key("turn-card-turn-u4").is_some(), "new run jumps reader from older card to live card");
}

/// M4: Find in Cards mode counts only card-visible text, highlights the exact active match inside
/// an assistant reply, and jumps across cards on Next.
#[test]
fn turn_deck_find_counts_card_visible_text_highlights_exact_reply_match_and_jumps_cards() {
    let mut host = FakeHost::new(
        "find-deck",
        FakeHost::messages(json!([
            { "id": "u1", "role": "user", "content": "Ask about needle-token here", "createdAt": 1 },
            {
                "id": "a1",
                "role": "assistant",
                "content": "First card reply mentions needle-token once.",
                "createdAt": 2,
                "reasoning": "Hidden trace mentions needle-token secretly."
            },
            { "id": "u2", "role": "user", "content": "Second prompt", "createdAt": 3 },
            { "id": "a2", "role": "assistant", "content": "Second card reply:\n\n```\nneedle-token\n```", "createdAt": 4 }
        ])),
    );
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    crate::sync(&mut host);

    let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (960.0, 640.0), false);
    h.update(|s, tx| s.ui.find.open(tx));
    h.settle();
    h.focus(CHAT_FIND_INPUT_KEY);
    h.type_text("needle-token");
    h.settle();

    // 3 visible matches (u1, a1, a2) — hidden reasoning trace is NOT counted while popover is closed.
    assert_eq!(
        h.by_key(CHAT_FIND_STATUS_KEY).and_then(|n| n.info.text).as_deref(),
        Some("1 of 3"),
        "counts exact card-visible matches"
    );
    let rows: Vec<(String, usize, usize)> =
        h.state().ui.find.rows.iter().map(|r| (r.row_key.clone(), r.start, r.count)).collect();
    assert_eq!(
        rows,
        vec![("turn-u1".to_owned(), 0, 2), ("turn-u2".to_owned(), 2, 1)],
        "Find indexes cards by card id with exact match ranges"
    );
    assert!(h.by_key("turn-card-turn-u1").is_some(), "Find jumps to card 0 for match 0");
    assert!(h.by_key(&match_highlight_key(0)).is_some(), "match 0 highlighted in prompt");

    // Step to match 1 (inside card 0's assistant reply): stays on turn-u1 and highlights index 1.
    let next = h.by_key(CHAT_FIND_NEXT_KEY).expect("next");
    h.click_node(&next);
    h.settle();
    assert_eq!(h.by_key(CHAT_FIND_STATUS_KEY).and_then(|n| n.info.text).as_deref(), Some("2 of 3"));
    assert!(h.by_key("turn-card-turn-u1").is_some(), "match 1 stays on card 0");
    assert_eq!(h.state().ui.find.current, 1);

    // Step to match 2 (in card 1's assistant reply): jumps to turn-u2 at global index 2.
    let next = h.by_key(CHAT_FIND_NEXT_KEY).expect("next");
    h.click_node(&next);
    h.settle();
    assert_eq!(h.by_key(CHAT_FIND_STATUS_KEY).and_then(|n| n.info.text).as_deref(), Some("3 of 3"));
    assert!(h.by_key("turn-card-turn-u2").is_some(), "Find jumps to card 1 for match 2");
    assert_eq!(h.state().ui.find.current, 2);
    assert_eq!(h.state().ui.find.row_start("turn-u2"), Some(2));
    assert!(
        h.by_key(&match_highlight_key(2)).is_some(),
        "reply match highlighted at exact global index 2 (not renumbered to 0)"
    );
    assert!(h.by_key(&match_highlight_key(0)).is_none(), "card 1 reply match must not be renumbered to 0");
}

/// N1: Find in Cards mode targets `TURN_DECK_STAGE_KEY` after switching cards so matches near
/// the end of a long overflowing card scroll into view on initial search, Next, and Previous.
#[test]
fn turn_deck_find_scrolls_to_matches_near_end_of_long_card() {
    let filler: String = (0..55).map(|i| format!("Paragraph line {i} filling the turn card vertically.\n\n")).collect();
    let long_a1 =
        format!("Top intro mention:\n\n```\nlong-needle\n```\n\n{filler}Bottom coda:\n\n```\nlong-needle\n```");
    let long_a2 = format!("{filler}Second card bottom coda:\n\n```\nlong-needle\n```");
    let mut host = FakeHost::new(
        "find-long-deck",
        FakeHost::messages(json!([
            { "id": "u1", "role": "user", "content": "First long question", "createdAt": 1 },
            { "id": "a1", "role": "assistant", "content": long_a1, "createdAt": 2 },
            { "id": "u2", "role": "user", "content": "Second long question", "createdAt": 3 },
            { "id": "a2", "role": "assistant", "content": long_a2, "createdAt": 4 }
        ])),
    );
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    crate::sync(&mut host);

    let viewport_h = 420.0;
    let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (960.0, viewport_h), false);
    h.update(|s, tx| s.ui.find.open(tx));
    h.settle();
    h.focus(CHAT_FIND_INPUT_KEY);
    h.type_text("long-needle");
    h.settle();

    assert_eq!(h.by_key(CHAT_FIND_STATUS_KEY).and_then(|n| n.info.text).as_deref(), Some("1 of 3"));
    assert!(h.by_key("turn-card-turn-u1").is_some(), "initial query jumps to card 0");
    let m0_rect = h.by_key(&match_highlight_key(0)).expect("match 0 mounted").info.rect;
    assert!(m0_rect[1] >= 0.0 && m0_rect[1] + m0_rect[3] <= viewport_h, "match 0 visible: {m0_rect:?}");

    // Step Next within card 0 to match 1 near the very bottom of the long reply: stage MUST scroll down.
    let next = h.by_key(CHAT_FIND_NEXT_KEY).expect("next");
    h.click_node(&next);
    h.settle();
    assert_eq!(h.by_key(CHAT_FIND_STATUS_KEY).and_then(|n| n.info.text).as_deref(), Some("2 of 3"));
    assert!(h.by_key("turn-card-turn-u1").is_some(), "match 1 remains on card 0");
    let pos_card0_bottom = h.state().ui.turn_deck.stage_scroll.get().expect("stage scroll reported");
    assert!(
        pos_card0_bottom.offset[1] > 100.0,
        "Find Next must scroll TURN_DECK_STAGE_KEY down to bottom match, got {pos_card0_bottom:?}"
    );
    let m1_rect = h.by_key(&match_highlight_key(1)).expect("match 1 mounted").info.rect;
    assert!(
        m1_rect[1] >= 0.0 && m1_rect[1] + m1_rect[3] <= viewport_h,
        "match 1 near end of long card must be scrolled into viewport: {m1_rect:?}"
    );

    // Step Next across to card 1's match 2 (also near the bottom of a long card): card changes AND scrolls.
    let next = h.by_key(CHAT_FIND_NEXT_KEY).expect("next");
    h.click_node(&next);
    h.settle();
    assert_eq!(h.by_key(CHAT_FIND_STATUS_KEY).and_then(|n| n.info.text).as_deref(), Some("3 of 3"));
    assert!(h.by_key("turn-card-turn-u2").is_some(), "match 2 switches to card 1");
    let pos_card1_bottom = h.state().ui.turn_deck.stage_scroll.get().expect("card 1 stage scroll reported");
    assert!(
        pos_card1_bottom.offset[1] > 100.0,
        "Cross-card Find Next must scroll new long card to bottom match, got {pos_card1_bottom:?}"
    );
    let m2_rect = h.by_key(&match_highlight_key(2)).expect("match 2 mounted").info.rect;
    assert!(
        m2_rect[1] >= 0.0 && m2_rect[1] + m2_rect[3] <= viewport_h,
        "match 2 near end of card 1 must be scrolled into viewport: {m2_rect:?}"
    );
}

/// N2: scrolling an open long Work trace on a middle card (by wheel or Arrow/Page keys) scrolls
/// the trace first without changing the active card or closing the Work trace.
#[test]
fn turn_deck_open_work_trace_scrolls_on_middle_card_without_stepping_or_closing() {
    let steps: Vec<_> = (0..22)
        .map(|i| {
            json!({
                "kind": "tool",
                "id": format!("step-{i}"),
                "order": i + 1,
                "toolCallId": format!("tc-{i}"),
                "toolName": "read_file",
                "label": format!("Read file {i}"),
                "status": "completed",
                "startedAt": 10 + i * 2,
                "updatedAt": 11 + i * 2,
                "finishedAt": 11 + i * 2,
                "detail": format!("src/module_{i}/implementation_details.rs")
            })
        })
        .collect();
    let long_reasoning: String =
        (0..24).map(|i| format!("Reasoning step {i}: verifying module boundaries and layout invariants.\n")).collect();
    let mut host = FakeHost::new(
        "middle-trace-deck",
        FakeHost::messages(json!([
            { "id": "u1", "role": "user", "content": "First prompt", "createdAt": 1 },
            { "id": "a1", "role": "assistant", "content": "First reply", "createdAt": 2 },
            { "id": "u2", "role": "user", "content": "Middle prompt", "createdAt": 3 },
            {
                "id": "a2",
                "role": "assistant",
                "content": "Middle reply summary.",
                "createdAt": 4,
                "reasoning": long_reasoning,
                "timeline": {
                    "version": 3,
                    "generationId": "g-mid",
                    "status": "completed",
                    "startedAt": 10,
                    "finishedAt": 90,
                    "steps": steps
                }
            },
            { "id": "u3", "role": "user", "content": "Last prompt", "createdAt": 5 },
            { "id": "a3", "role": "assistant", "content": "Last reply", "createdAt": 6 }
        ])),
    );
    host.reduced = true;
    host.chat_view_style = ChatViewStyle::Cards;
    crate::sync(&mut host);

    let mut h = Harness::mount(host, |s, cx| crate::view(s, cx), (960.0, 720.0), false);
    // Navigate to middle card (turn 1: turn-u2).
    h.focus(TURN_DECK_KEY);
    h.press("ArrowUp");
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "active card is middle turn-u2");

    // Open Work trace on the middle card.
    let inspect = h.by_key(&work_trace_trigger_key("turn-u2")).expect("Inspect work button");
    h.click_node(&inspect);
    h.settle();
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_some(), "Work trace popover opens");
    let trace_pos_0 = h.state().ui.turn_deck.trace_scroll.get().expect("trace scroll reported");
    assert!(trace_pos_0.max[1] > 100.0, "Work trace must overflow 384pt max_h: {trace_pos_0:?}");

    // 1. Wheel DOWN over the open Work trace on the middle card: trace scrolls down, card stays
    // on turn-u2, and the trace stays open.
    h.update(|s, _| s.now = 1_000.0);
    assert!(h.wheel(WORK_TRACE_POPOVER_KEY, -90.0), "wheel down targets open Work trace");
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "wheel down in trace must NOT step to turn-u3");
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_some(), "wheel down in trace must NOT close Work trace");
    let trace_pos_1 = h.state().ui.turn_deck.trace_scroll.get().expect("trace scroll after wheel down");
    assert!(trace_pos_1.offset[1] > 0.0, "wheel down must scroll Work trace: {trace_pos_1:?}");

    // 2. Wheel UP over the open Work trace: trace scrolls up, card stays on turn-u2, trace stays open.
    h.update(|s, _| s.now = 1_600.0);
    assert!(h.wheel(WORK_TRACE_POPOVER_KEY, 40.0), "wheel up targets open Work trace");
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "wheel up in trace must NOT step to turn-u1");
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_some(), "wheel up in trace must NOT close Work trace");
    let trace_pos_2 = h.state().ui.turn_deck.trace_scroll.get().expect("trace scroll after wheel up");
    assert!(trace_pos_2.offset[1] < trace_pos_1.offset[1], "wheel up must scroll Work trace back up");

    // 3. Keyboard ArrowDown / PageDown while Work trace is open (focused in trace dialog):
    // scrolls trace further down without stepping card or closing trace.
    h.focus(WORK_TRACE_POPOVER_KEY);
    h.press("PageDown");
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "PageDown in trace must NOT step to turn-u3");
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_some(), "PageDown in trace must NOT close Work trace");
    let trace_pos_3 = h.state().ui.turn_deck.trace_scroll.get().expect("trace scroll after PageDown");
    assert!(trace_pos_3.offset[1] > trace_pos_2.offset[1], "PageDown must advance trace scroll");

    // 4. Keyboard ArrowUp even when focus is on TURN_DECK_KEY: still scrolls trace first!
    h.focus(TURN_DECK_KEY);
    h.press("ArrowUp");
    h.settle();
    assert!(h.by_key("turn-card-turn-u2").is_some(), "ArrowUp with open trace must NOT step to turn-u1");
    assert!(h.by_key(WORK_TRACE_POPOVER_KEY).is_some(), "ArrowUp with open trace must NOT close Work trace");
    let trace_pos_4 = h.state().ui.turn_deck.trace_scroll.get().expect("trace scroll after ArrowUp");
    assert!(trace_pos_4.offset[1] < trace_pos_3.offset[1], "ArrowUp must scroll Work trace up first");
}
