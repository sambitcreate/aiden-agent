//! port-of: renderer/bot-bubbles/bot-bubble-heads.test.tsx

use aiden_feature_bot_bubbles::head_layout::BubbleArea;
use aiden_feature_bot_bubbles::head_status::{
    BotLiveSnapshotData, BotLiveSummaryData, BotSessionKind, BotTranscriptEntry, PeerDirection, PeerMessageKind,
    bot_transcript_preview,
};
use aiden_feature_bot_bubbles::heads::{
    BotApprovalPromptData, BotBubbleHeadCommand, BotBubbleHeadsState, BotBubbleUiAction, BotHeadData, BotPhotoData,
    BubbleFocusTarget, BubbleHeadsHost, HEAD_PHOTO_WAIT_MS, HitSurface, MINI_CHAT_EXIT_FALLBACK_MS, PEEK_DELAY_MS,
    bot_bubble_heads_view_with,
};
use aiden_feature_bot_bubbles::shared::{BotBubble, BotBubbleHost, BotBubblePlacement, BotBubbleSide};
use aiden_rune_test::Harness;
use aiden_ui::Motion;
use rune::{Cx, El, TextEdit};

use crate::test_look;

const AREA: BubbleArea = BubbleArea { width: 1000.0, height: 800.0 };

fn penny() -> BotBubble {
    BotBubble {
        bot_id: "bot-1".to_owned(),
        placement: BotBubblePlacement { side: BotBubbleSide::Right, y: 0.5, display_id: None },
    }
}

fn penny_data() -> BotHeadData {
    BotHeadData {
        name: Some("Penny".to_owned()),
        loading: false,
        snapshot: Some(BotLiveSnapshotData::default()),
        summary: Some(BotLiveSummaryData { bot_id: "bot-1".to_owned(), ..Default::default() }),
        pending_approvals: Vec::new(),
        latest_photo: Some(None),
        held_photo: None,
        photo_waited_out: false,
        ..Default::default()
    }
}

struct HeadsApp {
    state: BotBubbleHeadsState,
}

fn on_ui_action(app: &mut HeadsApp, action: BotBubbleUiAction) {
    app.state.apply(action);
}

fn composer(app: &mut HeadsApp) -> &mut TextEdit {
    app.state.composer_edit_mut()
}

fn heads_app_view(app: &HeadsApp, _cx: &mut Cx<HeadsApp>) -> El {
    let (pal, typo) = test_look();
    let motion = Motion::new(false);
    let host = BubbleHeadsHost { composer: Some(composer), ..BubbleHeadsHost::new(on_ui_action) };
    bot_bubble_heads_view_with(&app.state, &host, &pal, &typo, &motion)
}

fn mount_heads(state: BotBubbleHeadsState) -> Harness<HeadsApp> {
    Harness::mount(HeadsApp { state }, heads_app_view, (1000.0, 800.0), true)
}

fn has_key(h: &Harness<HeadsApp>, key_fragment: &str) -> bool {
    h.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.contains(key_fragment)))
}

fn head_button_label(h: &Harness<HeadsApp>) -> Option<String> {
    h.elements()
        .iter()
        .find(|e| e.role == "button" && e.key.as_deref().is_some_and(|k| k.contains("bot-bubble-head-bot-1")))
        .and_then(|e| e.label.clone())
}

fn is_uuid_v4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    if parts.len() != 5 {
        return false;
    }
    let lengths = [8, 4, 4, 4, 12];
    parts.iter().zip(lengths).all(|(p, len)| p.len() == len && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// ts: a closed head says how many replies are unread and that the Bot needs you
#[test]
fn a_closed_head_says_how_many_replies_are_unread_and_that_the_bot_needs_you() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_seen_up_to("bot-1", 100);
    let mut data = penny_data();
    data.snapshot = Some(BotLiveSnapshotData {
        entries: vec![
            BotTranscriptEntry::Assistant { id: "a1".into(), text: "Seen already.".into(), at: Some(90) },
            BotTranscriptEntry::User { id: "u1".into(), text: "Anything new?".into(), image_count: 0, at: Some(110) },
            BotTranscriptEntry::Assistant { id: "a2".into(), text: "Two flights found.".into(), at: Some(120) },
            BotTranscriptEntry::Assistant { id: "a3".into(), text: "Which one should I book?".into(), at: Some(130) },
        ],
        ..Default::default()
    });
    data.summary = Some(BotLiveSummaryData {
        bot_id: "bot-1".into(),
        needs_you: true,
        last_reply_at: Some(130),
        ..Default::default()
    });
    state.set_bot_data("bot-1", data);
    let h = mount_heads(state);
    assert_eq!(head_button_label(&h).as_deref(), Some("Penny, 2 unread, needs you. Enter opens, Delete closes."));
}

/// ts: a working head's drawn face is a live avatar in the thinking pose
#[test]
fn a_working_heads_drawn_face_is_a_live_avatar_in_the_thinking_pose() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    let mut data = penny_data();
    data.snapshot = Some(BotLiveSnapshotData { state: BotSessionKind::Running, ..Default::default() });
    data.summary =
        Some(BotLiveSummaryData { bot_id: "bot-1".into(), state: BotSessionKind::Running, ..Default::default() });
    state.set_bot_data("bot-1", data);
    let h = mount_heads(state);
    assert!(head_button_label(&h).unwrap().starts_with("Penny, working."));
    assert!(has_key(&h, "bot-bubble-face-bot-1-thinking"));
    assert!(has_key(&h, "bot-bubble-ring-bot-1-running"));
}

/// ts: an idle head's drawn face is a still idle sprite
#[test]
fn an_idle_heads_drawn_face_is_a_still_idle_sprite() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let h = mount_heads(state);
    assert!(head_button_label(&h).unwrap().starts_with("Penny. Enter opens"));
    assert!(has_key(&h, "bot-bubble-face-bot-1-idle"));
    assert!(!has_key(&h, "bot-bubble-face-bot-1-thinking"));
}

/// ts: a head inside the Aiden window counts unread replies from the summary without subscribing to the chat
#[test]
fn a_head_inside_the_aiden_window_counts_unread_replies_from_the_summary_without_subscribing_to_the_chat() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Window);
    state.set_seen_up_to("bot-1", 100);
    let mut data = penny_data();
    data.summary = Some(BotLiveSummaryData {
        bot_id: "bot-1".into(),
        last_reply_at: Some(130),
        recent_reply_at: Some(vec![130, 120, 90]),
        ..Default::default()
    });
    state.set_bot_data("bot-1", data);
    let cmds = state.take_commands();
    let h = mount_heads(state);
    assert_eq!(head_button_label(&h).as_deref(), Some("Penny, 2 unread. Enter opens, Delete closes."));
    assert!(
        !cmds.iter().any(|c| matches!(c, BotBubbleHeadCommand::SubscribeLive { .. })),
        "the Aiden window never marks the chat as on screen"
    );
}

/// rust-only: main has no test for a routine's report on a bubble (v0.75.0, #1204)
#[test]
fn a_routines_report_is_an_unread_reply_and_the_line_beside_the_head() {
    let entries = vec![
        BotTranscriptEntry::Assistant { id: "a1".into(), text: "Seen already.".into(), at: Some(90) },
        BotTranscriptEntry::RoutineReport {
            id: "r1".into(),
            text: "Morning brief: All checks\npassed.".into(),
            at: Some(120),
        },
    ];
    assert_eq!(bot_transcript_preview(&entries).as_deref(), Some("Morning brief: All checks passed."));
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_seen_up_to("bot-1", 100);
    let mut data = penny_data();
    data.snapshot = Some(BotLiveSnapshotData { entries, ..Default::default() });
    state.set_bot_data("bot-1", data);
    let h = mount_heads(state);
    assert_eq!(head_button_label(&h).as_deref(), Some("Penny, 1 unread. Enter opens, Delete closes."));
}

/// ts: a floating head counts a delegated turn as one reply, as the in-window head does
#[test]
fn a_floating_head_counts_a_delegated_turn_as_one_reply_as_the_in_window_head_does() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_seen_up_to("bot-1", 5);
    let mut data = penny_data();
    data.snapshot = Some(BotLiveSnapshotData {
        entries: vec![
            BotTranscriptEntry::User {
                id: "person".into(),
                text: "Please check the calendar".into(),
                image_count: 0,
                at: Some(10),
            },
            BotTranscriptEntry::Assistant {
                id: "ack".into(),
                text: "I will ask the calendar Bot".into(),
                at: Some(20),
            },
            BotTranscriptEntry::Peer {
                id: "sent".into(),
                exchange_id: "exchange".into(),
                direction: PeerDirection::Sent,
                peer_bot_id: "B".into(),
                peer_name: "Calendar".into(),
                message_kind: PeerMessageKind::Request,
                is_final: false,
                at: Some(25),
            },
            BotTranscriptEntry::Assistant { id: "waiting".into(), text: "Waiting for Calendar".into(), at: Some(30) },
            BotTranscriptEntry::Peer {
                id: "received".into(),
                exchange_id: "exchange".into(),
                direction: PeerDirection::Received,
                peer_bot_id: "B".into(),
                peer_name: "Calendar".into(),
                message_kind: PeerMessageKind::Result,
                is_final: false,
                at: Some(40),
            },
            BotTranscriptEntry::Assistant {
                id: "answer".into(),
                text: "Your meeting starts at 3pm".into(),
                at: Some(50),
            },
            BotTranscriptEntry::Peer {
                id: "sealed".into(),
                exchange_id: "exchange".into(),
                direction: PeerDirection::Received,
                peer_bot_id: "B".into(),
                peer_name: "Calendar".into(),
                message_kind: PeerMessageKind::Result,
                is_final: true,
                at: Some(60),
            },
        ],
        ..Default::default()
    });
    data.summary = Some(BotLiveSummaryData {
        bot_id: "bot-1".into(),
        last_reply_at: Some(60),
        recent_reply_at: Some(vec![60]),
        ..Default::default()
    });
    state.set_bot_data("bot-1", data);
    let h = mount_heads(state);
    assert_eq!(head_button_label(&h).as_deref(), Some("Penny, 1 unread. Enter opens, Delete closes."));
}

/// ts: Delete on a focused head closes its bubble
#[test]
fn delete_on_a_focused_head_closes_its_bubble() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    state.on_head_key_down("bot-1", "Delete");
    let cmds = state.take_commands();
    assert!(cmds.contains(&BotBubbleHeadCommand::Close { bot_id: "bot-1".into() }));
}

/// ts: dropping a dragged head on the × closes its bubble instead of moving it
#[test]
fn dropping_a_dragged_head_on_the_close_target_closes_its_bubble_instead_of_moving_it() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    let mut h = mount_heads(state);
    h.update(|app, _| {
        app.state.on_head_pointer_down("bot-1", 0, 1, 960.0, 400.0, 0.0);
        app.state.on_head_pointer_move(1, 900.0, 450.0, 16.0);
    });
    assert!(has_key(&h, "bot-bubble-close-target"), "the × target rises while dragging");
    h.update(|app, _| {
        app.state.on_head_pointer_move(1, 526.0, 734.0, 32.0);
        app.state.on_head_pointer_up("bot-1", 1, 526.0, 734.0, 48.0);
    });
    let cmds = h.rt.state.state.take_commands();
    assert!(cmds.contains(&BotBubbleHeadCommand::Close { bot_id: "bot-1".into() }));
    assert!(!cmds.iter().any(|c| matches!(c, BotBubbleHeadCommand::Move { .. })));
}

/// ts: a head dropped on the left half snaps to the left side
#[test]
fn a_head_dropped_on_the_left_half_snaps_to_the_left_side() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    state.on_head_pointer_down("bot-1", 0, 2, 960.0, 400.0, 0.0);
    state.on_head_pointer_move(2, 600.0, 300.0, 16.0);
    state.on_head_pointer_move(2, 200.0, 300.0, 32.0);
    state.on_head_pointer_up("bot-1", 2, 200.0, 300.0, 48.0);
    let cmds = state.take_commands();
    let moved = cmds
        .iter()
        .find_map(|c| match c {
            BotBubbleHeadCommand::Move { bot_id, placement } => Some((bot_id, placement)),
            _ => None,
        })
        .expect("move command emitted");
    assert_eq!(moved.0, "bot-1");
    assert_eq!(moved.1.side, BotBubbleSide::Left);
    assert_eq!(moved.1.display_id, None);
}

/// ts: an approval answered in the mini chat reaches the Bot by its wait id
#[test]
fn an_approval_answered_in_the_mini_chat_reaches_the_bot_by_its_wait_id() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    let mut data = penny_data();
    data.pending_approvals.push(BotApprovalPromptData {
        bot_id: "bot-1".into(),
        wait_id: "wait-9".into(),
        tool_call_id: "call-9".into(),
        tool_name: "send_email".into(),
        summary: "Email the itinerary to Sam.".into(),
    });
    state.set_bot_data("bot-1", data);
    let _ = state.take_commands();
    let mut h = mount_heads(state);
    assert!(h.by_role("region", "Penny chat").is_some());
    assert!(h.by_role("region", "Request from Penny: Review before Send email").is_some());
    let allow_btn = h.by_role("button", "Allow once").expect("Allow once button");
    h.click_node(&allow_btn);
    let cmds = h.rt.state.state.take_commands();
    assert!(cmds.contains(&BotBubbleHeadCommand::Approve { wait_id: "wait-9".into(), decision: "allow".into() }));
}

/// ts: sending from the mini chat sends the words to the Bot under a fresh request id
#[test]
fn sending_from_the_mini_chat_sends_the_words_to_the_bot_under_a_fresh_request_id() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    let mut h = mount_heads(state);
    assert!(h.by_role("textbox", "Message Penny").is_some());
    h.update(|app, _| {
        app.state.set_draft("bot-1", "Book the 9am one".into());
        app.state.submit_mini_chat("bot-1");
    });
    let cmds = h.rt.state.state.take_commands();
    let sent = cmds
        .iter()
        .find_map(|c| match c {
            BotBubbleHeadCommand::Send { bot_id, text, request_id, .. } => {
                Some((bot_id.as_str(), text.as_str(), request_id.as_str()))
            }
            _ => None,
        })
        .expect("send command emitted");
    assert_eq!(sent.0, "bot-1");
    assert_eq!(sent.1, "Book the 9am one");
    assert!(is_uuid_v4(sent.2), "request_id must be UUID v4: {}", sent.2);
    assert_eq!(h.state().state.draft("bot-1"), "", "the composer empties once sent");
}

/// ts: opening the mini chat marks the Bot's replies seen, and Shrink tucks it away
#[test]
fn opening_the_mini_chat_marks_the_bots_replies_seen_and_shrink_tucks_it_away() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_seen_up_to("bot-1", 100);
    let mut data = penny_data();
    data.snapshot = Some(BotLiveSnapshotData {
        entries: vec![BotTranscriptEntry::Assistant { id: "a2".into(), text: "Done.".into(), at: Some(150) }],
        ..Default::default()
    });
    state.set_bot_data("bot-1", data);
    assert_eq!(state.seen_reply_at.get("bot-1"), Some(&150));
    let _ = state.take_commands();
    let mut h = mount_heads(state);
    assert!(h.by_role("region", "Penny chat").is_some());
    assert!(head_button_label(&h).unwrap().starts_with("Penny. Enter opens"));
    let shrink_btn = h.by_role("button", "Shrink").expect("Shrink button");
    h.click_node(&shrink_btn);
    let cmds = h.rt.state.state.take_commands();
    assert!(cmds.contains(&BotBubbleHeadCommand::Open { bot_id: None, if_open: None }));
}

/// ts: the layer tells its host it is not interactive when it mounts, and not interactive or dragging when it goes
#[test]
fn the_layer_tells_its_host_it_is_not_interactive_when_it_mounts_and_not_interactive_or_dragging_when_it_goes() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mount_cmds = state.take_commands();
    let interactive: Vec<bool> = mount_cmds
        .iter()
        .filter_map(|c| match c {
            BotBubbleHeadCommand::InteractiveChanged(v) => Some(*v),
            _ => None,
        })
        .collect();
    assert_eq!(interactive, [false]);
    state.unmount();
    let unmount_cmds = state.take_commands();
    assert!(unmount_cmds.contains(&BotBubbleHeadCommand::InteractiveChanged(false)));
    assert!(unmount_cmds.contains(&BotBubbleHeadCommand::DraggingChanged(false)));
}

/// ts: opening a mini chat puts the cursor in its message box, and closing it gives focus back to the head
#[test]
fn opening_a_mini_chat_puts_the_cursor_in_its_message_box_and_closing_it_gives_focus_back_to_the_head() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    assert_eq!(state.focus, BubbleFocusTarget::Composer("bot-1".into()));
    state.set_open_bot_id(None);
    assert_eq!(state.focus, BubbleFocusTarget::Head("bot-1".into()));
}

/// ts: a click in a dialog opened from the chat (an image's full view) doesn't tuck the chat away
#[test]
fn a_click_in_a_dialog_opened_from_the_chat_doesnt_tuck_the_chat_away() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    state.on_document_pointer_down(HitSurface::Dialog);
    assert!(!state.take_commands().iter().any(|c| matches!(c, BotBubbleHeadCommand::Open { .. })));
    state.on_document_pointer_down(HitSurface::Empty);
    assert!(
        state.take_commands().contains(&BotBubbleHeadCommand::Open { bot_id: None, if_open: Some("bot-1".into()) })
    );
}

/// ts: a head closed elsewhere mid-drag ends the drag: the × goes and the overlay passes clicks through again
#[test]
fn a_head_closed_elsewhere_mid_drag_ends_the_drag_the_close_target_goes_and_the_overlay_passes_clicks_through_again() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    let mut h = mount_heads(state);
    h.update(|app, _| {
        app.state.on_head_pointer_down("bot-1", 0, 5, 960.0, 400.0, 0.0);
        app.state.on_head_pointer_move(5, 900.0, 450.0, 16.0);
    });
    assert!(has_key(&h, "bot-bubble-close-target"));
    let cmds = h.rt.state.state.take_commands();
    assert!(cmds.contains(&BotBubbleHeadCommand::DraggingChanged(true)));

    h.update(|app, _| app.state.update_bubbles(Vec::new()));
    assert!(!has_key(&h, "bot-bubble-close-target"));
    let cmds = h.rt.state.state.take_commands();
    assert!(cmds.contains(&BotBubbleHeadCommand::DraggingChanged(false)));
    assert!(cmds.contains(&BotBubbleHeadCommand::InteractiveChanged(false)));

    h.update(|app, _| app.state.on_document_pointer_move(HitSurface::Empty));
    assert!(!h.state().state.interactive, "moving over empty overlay keeps it click-through");
}

/// ts: while a head's menu is open, the whole overlay takes clicks; once it closes, empty space passes them through
#[test]
fn while_a_heads_menu_is_open_the_whole_overlay_takes_clicks_once_it_closes_empty_space_passes_them_through() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mut h = mount_heads(state);

    h.update(|app, _| app.state.on_document_pointer_move(HitSurface::BubbleHit));
    assert!(h.state().state.interactive, "over a head the overlay takes clicks");
    h.update(|app, _| app.state.on_document_pointer_move(HitSurface::Empty));
    assert!(!h.state().state.interactive, "empty overlay is click-through");

    h.update(|app, _| app.state.open_context_menu("bot-1"));
    assert!(h.elements().iter().any(|e| e.role == "menu"));
    h.update(|app, _| app.state.on_document_pointer_move(HitSurface::Empty));
    assert!(h.state().state.interactive, "beside an open menu the overlay still takes clicks");

    h.update(|app, _| app.state.close_context_menu());
    assert!(!h.elements().iter().any(|e| e.role == "menu"));
    h.update(|app, _| app.state.on_document_pointer_move(HitSurface::Empty));
    assert!(!h.state().state.interactive, "with the menu closed, empty overlay is click-through again");
}

/// ts: losing pointer capture mid-drag ends the drag without moving the head
#[test]
fn losing_pointer_capture_mid_drag_ends_the_drag_without_moving_the_head() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    let mut h = mount_heads(state);
    h.update(|app, _| {
        app.state.on_head_pointer_down("bot-1", 0, 6, 960.0, 400.0, 0.0);
        app.state.on_head_pointer_move(6, 700.0, 300.0, 16.0);
    });
    assert!(has_key(&h, "bot-bubble-close-target"));
    h.update(|app, _| app.state.on_head_pointer_cancel());
    assert!(!has_key(&h, "bot-bubble-close-target"));
    assert!(!h.rt.state.state.take_commands().iter().any(|c| matches!(c, BotBubbleHeadCommand::Move { .. })));
}

/// ts: dragging the head of an open chat keeps a half-written message
#[test]
fn dragging_the_head_of_an_open_chat_keeps_a_half_written_message() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    let mut h = mount_heads(state);
    h.update(|app, _| {
        app.state.set_draft("bot-1", "Half a thought".into());
        app.state.on_head_pointer_down("bot-1", 0, 7, 960.0, 400.0, 0.0);
        app.state.on_head_pointer_move(7, 940.0, 300.0, 16.0);
    });
    assert!(h.by_role("region", "Penny chat").is_none(), "the chat steps aside while its head moves");

    h.update(|app, _| {
        app.state.on_head_pointer_move(7, 950.0, 250.0, 32.0);
        app.state.on_head_pointer_up("bot-1", 7, 950.0, 250.0, 48.0);
    });
    assert!(h.rt.state.state.take_commands().iter().any(|c| matches!(c, BotBubbleHeadCommand::Move { .. })));
    assert!(h.by_role("region", "Penny chat").is_some());
    assert_eq!(h.state().state.draft("bot-1"), "Half a thought");
}

/// ts: a tucked chat stays where it was, out of reach, until its exit has played; the head is never redrawn
#[test]
fn a_tucked_chat_stays_where_it_was_out_of_reach_until_its_exit_has_played_the_head_is_never_redrawn() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mut h = mount_heads(state);
    let initial_instance = h.state().state.chat_sessions["bot-1"].instance_id;
    assert!(has_key(&h, "bot-bubble-chat-bot-1"));

    h.update(|app, _| app.state.set_open_bot_id(None));
    assert!(has_key(&h, "bot-bubble-chat-bot-1"), "the same chat is still on the page while it leaves");
    assert_eq!(h.state().state.chat_sessions["bot-1"].instance_id, initial_instance);
    assert!(h.by_role("region", "Penny chat").is_none(), "it is no longer offered as a chat");
    assert!(h.by_role("textbox", "Message Penny").is_none());
    assert!(head_button_label(&h).is_some(), "the head is the same element");

    // A message's own animation ending inside the chat is not the chat's exit.
    h.update(|app, _| app.state.on_chat_animation_end("bot-1", false));
    assert!(has_key(&h, "bot-bubble-chat-bot-1"));

    h.update(|app, _| app.state.on_chat_animation_end("bot-1", true));
    h.settle();
    assert!(h.state().state.leaving_chat.is_none());
    assert!(!has_key(&h, "bot-bubble-chat-bot-1"));
}

/// ts: a chat opened again while it leaves is the same chat, with its half-written message
#[test]
fn a_chat_opened_again_while_it_leaves_is_the_same_chat_with_its_half_written_message() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mut h = mount_heads(state);
    let initial_instance = h.state().state.chat_sessions["bot-1"].instance_id;
    h.update(|app, _| {
        app.state.set_draft("bot-1", "Half a thought".into());
        app.state.set_open_bot_id(None);
        app.state.set_open_bot_id(Some("bot-1".into()));
    });
    assert_eq!(h.state().state.chat_sessions["bot-1"].instance_id, initial_instance);
    assert_eq!(h.state().state.draft("bot-1"), "Half a thought");
    assert_eq!(
        h.state().state.focus,
        BubbleFocusTarget::Composer("bot-1".into()),
        "the cursor is back in the message box"
    );
    // The exit it had started must not take the open chat away later.
    h.update(|app, _| app.state.tick(450));
    assert!(h.by_role("region", "Penny chat").is_some());
}

/// ts: a tucked chat leaves by itself where no exit animation runs
#[test]
fn a_tucked_chat_leaves_by_itself_where_no_exit_animation_runs() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mut h = mount_heads(state);
    h.update(|app, _| app.state.set_open_bot_id(None));
    assert!(has_key(&h, "bot-bubble-chat-bot-1"));
    h.update(|app, _| app.state.tick(MINI_CHAT_EXIT_FALLBACK_MS));
    h.settle();
    assert!(h.state().state.leaving_chat.is_none());
    assert!(!has_key(&h, "bot-bubble-chat-bot-1"));
}

/// ts: a chat whose head closes goes with it at once, and doesn't come back with a later head
#[test]
fn a_chat_whose_head_closes_goes_with_it_at_once_and_doesnt_come_back_with_a_later_head() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], Some("bot-1".into()), AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mut h = mount_heads(state);
    assert!(has_key(&h, "bot-bubble-chat-bot-1"));
    h.update(|app, _| {
        app.state.update_bubbles(Vec::new());
        app.state.set_open_bot_id(None);
    });
    h.settle();
    assert!(h.state().state.leaving_chat.is_none());
    assert!(!has_key(&h, "bot-bubble-chat-bot-1"));
    h.update(|app, _| app.state.update_bubbles(vec![penny()]));
    assert!(head_button_label(&h).is_some());
    assert!(!has_key(&h, "bot-bubble-chat-bot-1"));
}

/// ts: a head dropped on the × waits there until its bubble is gone, with clicks passing through again
#[test]
fn a_head_dropped_on_the_close_target_waits_there_until_its_bubble_is_gone_with_clicks_passing_through_again() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mut h = mount_heads(state);
    let at_side = h.state().state.position_of("bot-1").unwrap();
    h.update(|app, _| {
        app.state.on_head_pointer_down("bot-1", 0, 8, 960.0, 400.0, 0.0);
        app.state.on_head_pointer_move(8, 900.0, 450.0, 16.0);
        app.state.on_head_pointer_move(8, 526.0, 734.0, 32.0);
    });
    let on_target = h.state().state.position_of("bot-1").unwrap();
    assert_ne!(on_target, at_side);

    h.update(|app, _| app.state.on_head_pointer_up("bot-1", 8, 526.0, 734.0, 48.0));
    assert_eq!(
        h.state().state.position_of("bot-1").unwrap(),
        on_target,
        "it doesn't spring back to its side before it closes"
    );
    assert!(has_key(&h, "bot-bubble-close-target"));
    let cmds = h.rt.state.state.take_commands();
    assert!(cmds.contains(&BotBubbleHeadCommand::DraggingChanged(false)), "the drag itself is over");

    h.update(|app, _| app.state.update_bubbles(Vec::new()));
    assert!(!has_key(&h, "bot-bubble-close-target"));
}

/// ts: a head dropped on the × goes back to its side when the bubble couldn't be closed
#[test]
fn a_head_dropped_on_the_close_target_goes_back_to_its_side_when_the_bubble_couldnt_be_closed() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let mut h = mount_heads(state);
    let at_side = h.state().state.position_of("bot-1").unwrap();
    h.update(|app, _| {
        app.state.on_head_pointer_down("bot-1", 0, 9, 960.0, 400.0, 0.0);
        app.state.on_head_pointer_move(9, 900.0, 450.0, 16.0);
        app.state.on_head_pointer_move(9, 526.0, 734.0, 32.0);
        app.state.on_head_pointer_up("bot-1", 9, 526.0, 734.0, 48.0);
        app.state.on_close_failed("bot-1");
    });
    assert!(!has_key(&h, "bot-bubble-close-target"));
    assert_eq!(h.state().state.position_of("bot-1").unwrap(), at_side);
}

/// ts: a head keeps its photo while the photo cache reloads for a new head
#[test]
fn a_head_keeps_its_photo_while_the_photo_cache_reloads_for_a_new_head() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    let mut data = penny_data();
    let photo = BotPhotoData { asset_revision: "r1".into(), data_url: "data:image/png;base64,AAAA".into() };
    data.set_photo(Some(photo.clone()));
    state.set_bot_data("bot-1", data);
    let mut h = mount_heads(state);
    assert!(has_key(&h, "bot-bubble-photo-bot-1"));

    h.update(|app, _| app.state.invalidate_canonical_photos());
    assert!(has_key(&h, "bot-bubble-photo-bot-1"), "the photo stays on the head while it is read again");
    h.update(|app, _| app.state.bot_data_mut("bot-1").set_photo(Some(photo)));
    assert!(has_key(&h, "bot-bubble-photo-bot-1"));
}

/// ts: working bubble ring attaches offscreen observer and tracks document visibility
#[test]
fn working_bubble_ring_attaches_offscreen_observer_and_tracks_document_visibility() {
    let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Overlay);
    let mut data = penny_data();
    data.snapshot = Some(BotLiveSnapshotData { state: BotSessionKind::Running, ..Default::default() });
    data.summary =
        Some(BotLiveSummaryData { bot_id: "bot-1".into(), state: BotSessionKind::Running, ..Default::default() });
    state.set_bot_data("bot-1", data);
    let mut h = mount_heads(state);
    assert!(h.state().state.offscreen_pause.observed_rings.contains("bot-1"));
    assert!(has_key(&h, "bot-bubble-ring-bot-1-running"));

    h.update(|app, _| app.state.offscreen_pause.set_ring_intersecting("bot-1", false));
    assert!(h.state().state.offscreen_pause.is_ring_offscreen("bot-1"));
    assert!(has_key(&h, "bot-bubble-ring-bot-1-paused"));

    h.update(|app, _| app.state.offscreen_pause.set_ring_intersecting("bot-1", true));
    assert!(!h.state().state.offscreen_pause.is_ring_offscreen("bot-1"));
    assert!(has_key(&h, "bot-bubble-ring-bot-1-running"));

    h.update(|app, _| app.state.offscreen_pause.set_document_hidden(true));
    assert!(h.state().state.offscreen_pause.document_hidden);
    assert!(has_key(&h, "bot-bubble-ring-bot-1-paused"));

    h.update(|app, _| app.state.offscreen_pause.set_document_hidden(false));
    assert!(!h.state().state.offscreen_pause.document_hidden);
    assert!(has_key(&h, "bot-bubble-ring-bot-1-running"));
}

// Through the UI: what the state tests above drive by hand, with a real pointer and keyboard.

const HEAD: &str = "bot-bubble-head-bot-1";

fn overlay(open: bool) -> Harness<HeadsApp> {
    let open = open.then(|| "bot-1".to_owned());
    let mut state = BotBubbleHeadsState::new(vec![penny()], open, AREA, BotBubbleHost::Overlay);
    state.set_bot_data("bot-1", penny_data());
    let _ = state.take_commands();
    mount_heads(state)
}

fn commands(h: &mut Harness<HeadsApp>) -> Vec<BotBubbleHeadCommand> {
    h.rt.state.state.take_commands()
}

fn drag_head(h: &mut Harness<HeadsApp>, to: (f32, f32)) {
    let (x, y) = h.by_key(HEAD).expect("head").center();
    h.rt.pointer_move(x, y);
    h.rt.frame(0.0);
    h.rt.pointer_down(x, y);
    h.rt.pointer_move(x + (to.0 - x) / 2.0, y + (to.1 - y) / 2.0);
    h.rt.frame(0.0);
    h.rt.pointer_move(to.0, to.1);
    h.rt.frame(0.0);
}

#[test]
fn a_pointer_drag_moves_the_head_and_the_next_click_still_opens_it() {
    let mut h = overlay(false);
    drag_head(&mut h, (200.0, 300.0));
    assert!(has_key(&h, "bot-bubble-close-target"));
    h.rt.pointer_up(200.0, 300.0);
    h.rt.frame(0.0);
    let cmds = commands(&mut h);
    assert!(
        cmds.iter().any(
            |c| matches!(c, BotBubbleHeadCommand::Move { placement, .. } if placement.side == BotBubbleSide::Left)
        )
    );
    assert!(!cmds.iter().any(|c| matches!(c, BotBubbleHeadCommand::Open { .. })), "a drag is not a click");
    h.settle();
    h.click(HEAD);
    assert!(
        commands(&mut h).contains(&BotBubbleHeadCommand::Open { bot_id: Some("bot-1".into()), if_open: None }),
        "the click after a drag opens the chat"
    );
}

#[test]
fn keys_on_a_focused_head_move_and_close_it() {
    let mut h = overlay(false);
    h.focus(HEAD);
    h.press("ArrowLeft");
    assert!(
        commands(&mut h).iter().any(
            |c| matches!(c, BotBubbleHeadCommand::Move { placement, .. } if placement.side == BotBubbleSide::Left)
        )
    );
    h.press("Delete");
    assert!(commands(&mut h).contains(&BotBubbleHeadCommand::Close { bot_id: "bot-1".into() }));
}

#[test]
fn hovering_a_head_shows_its_peek_after_the_delay() {
    let mut h = overlay(false);
    h.hover(HEAD);
    h.update(|app, _| app.state.tick(PEEK_DELAY_MS - 1));
    assert!(!has_key(&h, "bot-bubble-peek-bot-1"));
    h.update(|app, _| app.state.tick(1));
    let peek = h.by_key("bot-bubble-peek-bot-1").expect("peek").center();
    let head = h.by_key(HEAD).expect("head").center();
    assert!((peek.1 - head.1).abs() < 1.0, "the peek sits level with its head: {peek:?} {head:?}");
    assert!(peek.0 < head.0, "on the inner side");
}

#[test]
fn the_heads_menu_opens_beside_it_and_its_open_never_tucks_an_open_chat() {
    let mut h = overlay(true);
    h.context_click(HEAD);
    assert!(h.state().state.menu_open);
    let open = h.by_role("menuitem", "Open").expect("Open item");
    h.click_node(&open);
    assert!(!h.state().state.menu_open);
    assert!(!commands(&mut h).iter().any(|c| matches!(c, BotBubbleHeadCommand::Open { .. })));
    h.settle();
    h.context_click(HEAD);
    h.press("ArrowUp");
    h.press("Enter");
    assert!(commands(&mut h).contains(&BotBubbleHeadCommand::Close { bot_id: "bot-1".into() }));
}

#[test]
fn typing_in_the_message_box_and_pressing_enter_sends() {
    let mut h = overlay(true);
    h.focus("bot-bubble-composer-bot-1");
    h.type_text("Book it");
    assert_eq!(h.state().state.draft("bot-1"), "Book it");
    h.press("Enter");
    assert!(
        commands(&mut h)
            .iter()
            .any(|c| matches!(c, BotBubbleHeadCommand::Send { text, follow_up: false, .. } if text == "Book it"))
    );
    assert_eq!(h.state().state.draft("bot-1"), "");
}

#[test]
fn a_failed_send_gives_the_words_back_and_resends_them_under_the_same_request_id() {
    let mut h = overlay(true);
    let send = |h: &mut Harness<HeadsApp>| {
        h.update(|app, _| app.state.submit_mini_chat("bot-1"));
        commands(h).into_iter().find_map(|c| match c {
            BotBubbleHeadCommand::Send { request_id, .. } => Some(request_id),
            _ => None,
        })
    };
    h.update(|app, _| app.state.set_draft("bot-1", "Book it".into()));
    let first = send(&mut h).expect("sent");
    h.update(|app, _| app.state.on_send_failed("bot-1", "Aiden couldn’t send to Penny."));
    assert_eq!(h.state().state.draft("bot-1"), "Book it");
    assert!(h.elements().iter().any(|e| e.role == "alert"));
    assert_eq!(send(&mut h).as_ref(), Some(&first));
    h.update(|app, _| {
        app.state.on_send_settled("bot-1");
        app.state.set_draft("bot-1", "Book it".into());
    });
    assert_ne!(send(&mut h).expect("sent"), first, "a delivered message's id is never reused");
}

#[test]
fn a_paused_bots_message_box_takes_nothing() {
    let mut h = overlay(true);
    h.update(|app, _| {
        let mut data = penny_data();
        data.snapshot = Some(BotLiveSnapshotData { state: BotSessionKind::Paused, ..Default::default() });
        app.state.set_bot_data("bot-1", data);
        app.state.set_draft("bot-1", "Hello".into());
        app.state.submit_mini_chat("bot-1");
    });
    assert!(!commands(&mut h).iter().any(|c| matches!(c, BotBubbleHeadCommand::Send { .. })));
    assert_eq!(h.state().state.draft("bot-1"), "Hello");
}

#[test]
fn a_working_bot_offers_stop_and_queues_what_is_typed() {
    let mut h = overlay(true);
    h.update(|app, _| {
        let mut data = penny_data();
        data.snapshot = Some(BotLiveSnapshotData { state: BotSessionKind::Running, ..Default::default() });
        app.state.set_bot_data("bot-1", data);
    });
    let stop = h.by_role("button", "Stop Penny").expect("Stop button");
    h.click_node(&stop);
    assert!(commands(&mut h).contains(&BotBubbleHeadCommand::Stop { bot_id: "bot-1".into() }));
    h.update(|app, _| {
        app.state.set_draft("bot-1", "And a hotel".into());
        app.state.submit_mini_chat("bot-1");
    });
    assert!(commands(&mut h).iter().any(|c| matches!(c, BotBubbleHeadCommand::Send { follow_up: true, .. })));
}

#[test]
fn an_approval_can_be_denied() {
    let mut h = overlay(true);
    h.update(|app, _| {
        app.state.bot_data_mut("bot-1").pending_approvals.push(BotApprovalPromptData {
            bot_id: "bot-1".into(),
            wait_id: "wait-9".into(),
            tool_call_id: "call-9".into(),
            tool_name: "send_email".into(),
            summary: "Email Sam.".into(),
        });
    });
    h.settle();
    let deny = h.by_role("button", "Deny").expect("Deny button");
    h.click_node(&deny);
    assert!(
        commands(&mut h).contains(&BotBubbleHeadCommand::Approve { wait_id: "wait-9".into(), decision: "deny".into() })
    );
}

#[test]
fn a_chat_replaced_by_another_does_not_keep_its_draft() {
    let mut state = BotBubbleHeadsState::new(
        vec![penny(), BotBubble { bot_id: "bot-2".into(), ..penny() }],
        Some("bot-1".into()),
        AREA,
        BotBubbleHost::Overlay,
    );
    state.set_draft("bot-1", "Half a thought".into());
    state.set_open_bot_id(Some("bot-2".into()));
    state.tick(MINI_CHAT_EXIT_FALLBACK_MS);
    state.set_open_bot_id(Some("bot-1".into()));
    assert_eq!(state.draft("bot-1"), "");
}

#[test]
fn a_refused_move_puts_the_head_back() {
    let mut h = overlay(false);
    let before = h.state().state.position_of("bot-1");
    h.update(|app, _| app.state.on_head_key_down("bot-1", "ArrowLeft"));
    let placement = commands(&mut h)
        .into_iter()
        .find_map(|c| match c {
            BotBubbleHeadCommand::Move { placement, .. } => Some(placement),
            _ => None,
        })
        .expect("move");
    assert_ne!(h.state().state.position_of("bot-1"), before);
    h.update(move |app, _| app.state.on_move_failed("bot-1", &placement));
    assert_eq!(h.state().state.position_of("bot-1"), before);
}

#[test]
fn the_overlay_losing_focus_tucks_the_chat_it_had_open() {
    let mut h = overlay(true);
    h.update(|app, _| app.state.on_window_blur());
    assert!(commands(&mut h).contains(&BotBubbleHeadCommand::Open { bot_id: None, if_open: Some("bot-1".into()) }));
}

#[test]
fn a_head_waits_for_its_photo_and_then_shows_the_drawn_face() {
    let mut h = overlay(false);
    h.update(|app, _| {
        app.state.bot_data_mut("bot-1").latest_photo = None;
        assert!(app.state.has_timers());
        app.state.tick(HEAD_PHOTO_WAIT_MS);
        assert!(app.state.bots["bot-1"].photo_settled());
        assert!(!app.state.has_timers());
    });
}

#[test]
fn the_peek_line_says_what_the_sidebar_row_says() {
    let line = |kind: BotSessionKind, needs_you: bool| {
        let mut state = BotBubbleHeadsState::new(vec![penny()], None, AREA, BotBubbleHost::Window);
        let mut data = penny_data();
        data.summary = Some(BotLiveSummaryData {
            bot_id: "bot-1".into(),
            state: kind,
            needs_you,
            preview: Some("Two flights found.".into()),
            ..Default::default()
        });
        state.set_bot_data("bot-1", data);
        state.head_status("bot-1").line
    };
    assert_eq!(line(BotSessionKind::Running, true).as_deref(), Some("Waiting for you"));
    assert_eq!(line(BotSessionKind::Running, false).as_deref(), Some("Thinking…"));
    assert_eq!(line(BotSessionKind::Paused, false).as_deref(), Some("Paused"));
    assert_eq!(line(BotSessionKind::Idle, false).as_deref(), Some("Two flights found."));
}
