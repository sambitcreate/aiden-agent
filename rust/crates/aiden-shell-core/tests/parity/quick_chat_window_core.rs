//! port-of: main/windows/quick-chat-window-core.test.ts

use aiden_json::json;
use aiden_shell_core::quick_chat::{
    AuxiliaryThrottlingWindow, BlurHideInput, NextModeDecision, NextModeInput, PendingLastWorkspaceTracker,
    QUICK_CHAT_STAGE_SIZES_MODAL, QUICK_CHAT_STAGE_SIZES_STARTER, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER,
    QuickChatExpandRequest, QuickChatSenderIdentity, QuickChatWindowMode, RectBounds, can_position_floating_window,
    clamp_bounds_to_work_area, compute_quick_chat_initial_bounds, compute_quick_chat_transition_bounds,
    is_trusted_quick_chat_sender, parse_quick_chat_expand_request, parse_quick_chat_window_mode,
    resolve_next_quick_chat_mode, resolve_quick_chat_mode_on_hide, set_auxiliary_background_throttling,
    should_hide_quick_chat_on_blur,
};

/// ts: computeQuickChatInitialBounds centers starter on primary and offset secondary displays
#[test]
fn compute_quick_chat_initial_bounds_centers_starter_on_primary_and_offset_secondary_displays() {
    let primary = RectBounds { x: 0, y: 25, width: 1728, height: 1092 };
    let starter = compute_quick_chat_initial_bounds(primary, QuickChatWindowMode::Starter);
    assert_eq!(starter.width, QUICK_CHAT_STAGE_SIZES_STARTER.width);
    assert_eq!(starter.height, QUICK_CHAT_STAGE_SIZES_STARTER.height);
    assert_eq!(starter.x, (1728 - QUICK_CHAT_STAGE_SIZES_STARTER.width) / 2);
    assert!(starter.y >= primary.y);
    assert!(starter.y + starter.height <= primary.y + primary.height);

    // Offset secondary display to the left of main monitor.
    let secondary = RectBounds { x: -1920, y: 0, width: 1920, height: 1080 };
    let on_secondary = compute_quick_chat_initial_bounds(secondary, QuickChatWindowMode::Starter);
    assert_eq!(on_secondary.x, -1920 + (1920 - QUICK_CHAT_STAGE_SIZES_STARTER.width) / 2);
    assert!(on_secondary.x >= secondary.x);
    assert!(on_secondary.x + on_secondary.width <= secondary.x + secondary.width);
}

/// ts: computeQuickChatTransitionBounds anchors bottom edge and horizontal center when expanding upward
#[test]
fn compute_quick_chat_transition_bounds_anchors_bottom_edge_and_horizontal_center_when_expanding_upward() {
    let work_area = RectBounds { x: 0, y: 25, width: 1728, height: 1092 };
    let starter = compute_quick_chat_initial_bounds(work_area, QuickChatWindowMode::Starter);
    let starter_center = starter.x + starter.width / 2;
    let starter_bottom = starter.y + starter.height;

    let popover = compute_quick_chat_transition_bounds(starter, work_area, QuickChatWindowMode::StarterPopover);
    assert_eq!(popover.width, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.width);
    assert_eq!(popover.height, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.height);
    assert_eq!(popover.x + popover.width / 2, starter_center);
    assert_eq!(popover.y + popover.height, starter_bottom);

    let modal = compute_quick_chat_transition_bounds(starter, work_area, QuickChatWindowMode::Modal);
    assert_eq!(modal.width, QUICK_CHAT_STAGE_SIZES_MODAL.width);
    assert_eq!(modal.height, QUICK_CHAT_STAGE_SIZES_MODAL.height);
    assert_eq!(modal.x + modal.width / 2, starter_center);
    assert_eq!(modal.y + modal.height, starter_bottom);

    // 13" MacBook Air work area: expanding to starter-popover and closing back must not drift downward.
    let laptop_work_area = RectBounds { x: 0, y: 25, width: 1440, height: 800 };
    let laptop_starter = compute_quick_chat_initial_bounds(laptop_work_area, QuickChatWindowMode::Starter);
    let laptop_popover =
        compute_quick_chat_transition_bounds(laptop_starter, laptop_work_area, QuickChatWindowMode::StarterPopover);
    assert_eq!(laptop_popover.y + laptop_popover.height, laptop_starter.y + laptop_starter.height);
    let laptop_closed =
        compute_quick_chat_transition_bounds(laptop_popover, laptop_work_area, QuickChatWindowMode::Starter);
    assert_eq!(laptop_closed, laptop_starter);
}

/// ts: clampBoundsToWorkArea shrinks and clamps gracefully on small displays
#[test]
fn clamp_bounds_to_work_area_shrinks_and_clamps_gracefully_on_small_displays() {
    let small_work_area = RectBounds { x: 0, y: 0, width: 480, height: 500 };
    let clamped = clamp_bounds_to_work_area(RectBounds { x: -100, y: -50, width: 560, height: 640 }, small_work_area);
    assert_eq!(clamped, RectBounds { x: 0, y: 0, width: 480, height: 500 });
}

/// ts: shouldHideQuickChatOnBlur hides State 1, respects suppression, and honors State 2 keepOpenOnBlur
#[test]
fn should_hide_quick_chat_on_blur_hides_state_1_respects_suppression_and_honors_state_2_keep_open_on_blur() {
    // Suppressed blur never hides.
    assert!(!should_hide_quick_chat_on_blur(BlurHideInput {
        mode: QuickChatWindowMode::Starter,
        keep_open_on_blur: true,
        now: 1000,
        suppress_blur_until: 1500,
    }));
    // State 1 hides on blur once suppression expires.
    assert!(should_hide_quick_chat_on_blur(BlurHideInput {
        mode: QuickChatWindowMode::Starter,
        keep_open_on_blur: true,
        now: 1500,
        suppress_blur_until: 1500,
    }));
    assert!(should_hide_quick_chat_on_blur(BlurHideInput {
        mode: QuickChatWindowMode::StarterPopover,
        keep_open_on_blur: true,
        now: 2000,
        suppress_blur_until: 1500,
    }));
    // State 2 stays pinned when keepOpenOnBlur is true, hides when false.
    assert!(!should_hide_quick_chat_on_blur(BlurHideInput {
        mode: QuickChatWindowMode::Modal,
        keep_open_on_blur: true,
        now: 2000,
        suppress_blur_until: 1500,
    }));
    assert!(should_hide_quick_chat_on_blur(BlurHideInput {
        mode: QuickChatWindowMode::Modal,
        keep_open_on_blur: false,
        now: 2000,
        suppress_blur_until: 1500,
    }));
}

/// ts: isTrustedQuickChatSender enforces webContentsId, main frame, and exact URL
#[test]
fn is_trusted_quick_chat_sender_enforces_web_contents_id_main_frame_and_exact_url() {
    let url = "file:///app/build/renderer/quick-chat.html";
    assert!(is_trusted_quick_chat_sender(
        Some(7),
        url,
        &QuickChatSenderIdentity { web_contents_id: 7, frame_url: url, is_main_frame: true },
    ));
    assert!(!is_trusted_quick_chat_sender(
        None,
        url,
        &QuickChatSenderIdentity { web_contents_id: 7, frame_url: url, is_main_frame: true },
    ));
    assert!(!is_trusted_quick_chat_sender(
        Some(7),
        url,
        &QuickChatSenderIdentity { web_contents_id: 8, frame_url: url, is_main_frame: true },
    ));
    assert!(!is_trusted_quick_chat_sender(
        Some(7),
        url,
        &QuickChatSenderIdentity { web_contents_id: 7, frame_url: url, is_main_frame: false },
    ));
    assert!(!is_trusted_quick_chat_sender(
        Some(7),
        url,
        &QuickChatSenderIdentity {
            web_contents_id: 7,
            frame_url: "file:///app/build/renderer/main-window.html",
            is_main_frame: true,
        },
    ));
}

/// ts: canPositionFloatingWindow skips setBounds positioning on Linux Wayland only
#[test]
fn can_position_floating_window_skips_set_bounds_positioning_on_linux_wayland_only() {
    assert!(can_position_floating_window("darwin", None));
    assert!(can_position_floating_window("linux", Some("x11")));
    assert!(!can_position_floating_window("linux", Some("wayland")));
    assert!(!can_position_floating_window("linux", Some("WAYLAND")));
}

/// ts: quick-chat shared parsers validate modes and expand requests strictly
#[test]
fn quick_chat_shared_parsers_validate_modes_and_expand_requests_strictly() {
    assert_eq!(parse_quick_chat_window_mode("starter").unwrap(), QuickChatWindowMode::Starter);
    assert_eq!(parse_quick_chat_window_mode("starter-popover").unwrap(), QuickChatWindowMode::StarterPopover);
    assert_eq!(parse_quick_chat_window_mode("modal").unwrap(), QuickChatWindowMode::Modal);
    assert!(parse_quick_chat_window_mode("fullscreen").is_err());

    let draft = parse_quick_chat_expand_request(&json!({
        "kind": "draft",
        "workspaceId": "ws-1",
        "text": "hello",
        "attachments": [{ "id": "att-1" }],
        "providerId": "anthropic",
        "model": "claude-sonnet-4-6"
    }))
    .unwrap();
    match draft {
        QuickChatExpandRequest::Draft { workspace_id, text, attachments, provider_id, model, ephemeral } => {
            assert_eq!(workspace_id, "ws-1");
            assert_eq!(text, "hello");
            assert_eq!(attachments.len(), 1);
            assert_eq!(provider_id.as_deref(), Some("anthropic"));
            assert_eq!(model.as_deref(), Some("claude-sonnet-4-6"));
            assert!(!ephemeral);
        }
        QuickChatExpandRequest::Chat { .. } => panic!("expected draft"),
    }

    let chat = parse_quick_chat_expand_request(&json!({
        "kind": "chat",
        "chatId": "chat-9",
        "draftText": "follow-up",
        "queuedMessages": [{ "content": "queued" }]
    }))
    .unwrap();
    match chat {
        QuickChatExpandRequest::Chat { chat_id, draft_text, queued_messages, .. } => {
            assert_eq!(chat_id, "chat-9");
            assert_eq!(draft_text.as_deref(), Some("follow-up"));
            assert_eq!(queued_messages.as_ref().map(Vec::len), Some(1));
        }
        QuickChatExpandRequest::Draft { .. } => panic!("expected chat"),
    }

    assert!(parse_quick_chat_expand_request(&json!({ "kind": "draft", "workspaceId": "", "text": "x" })).is_err());
    assert!(parse_quick_chat_expand_request(&json!({ "kind": "chat", "chatId": "bad\0id" })).is_err());
    assert!(parse_quick_chat_expand_request(&json!({ "kind": "other" })).is_err());
}

/// ts: createPendingLastWorkspaceTracker surfaces in-flight workspace writes to concurrent settings reads
#[test]
fn create_pending_last_workspace_tracker_surfaces_in_flight_workspace_writes_to_concurrent_settings_reads() {
    let mut tracker = PendingLastWorkspaceTracker::new();
    assert_eq!(tracker.overlay(Some("ws-old")).as_deref(), Some("ws-old"));

    // Main window switches to ws-new while durable disk write is still in flight.
    let first_token = tracker.begin_write("ws-new");
    assert_eq!(tracker.overlay(Some("ws-old")).as_deref(), Some("ws-new"));

    // Rapid second switch before first write finishes: settling first must NOT drop second.
    let second_token = tracker.begin_write("ws-latest");
    tracker.settle_write(first_token);
    assert_eq!(tracker.overlay(Some("ws-old")).as_deref(), Some("ws-latest"));

    // Settling latest falls back to whatever is now persisted on disk.
    tracker.settle_write(second_token);
    assert_eq!(tracker.overlay(Some("ws-latest")).as_deref(), Some("ws-latest"));
}

/// ts: external hide resets starter-popover back to compact starter while preserving modal mode
#[test]
fn external_hide_resets_starter_popover_back_to_compact_starter_while_preserving_modal_mode() {
    let work_area = RectBounds { x: 0, y: 25, width: 1728, height: 1092 };

    let mode_after_popover_hide = resolve_quick_chat_mode_on_hide(QuickChatWindowMode::StarterPopover);
    assert_eq!(mode_after_popover_hide, QuickChatWindowMode::Starter);
    let reopened_starter = compute_quick_chat_initial_bounds(work_area, mode_after_popover_hide);
    assert_eq!(reopened_starter.height, QUICK_CHAT_STAGE_SIZES_STARTER.height);

    assert_eq!(resolve_quick_chat_mode_on_hide(QuickChatWindowMode::Starter), QuickChatWindowMode::Starter);

    let mode_after_modal_hide = resolve_quick_chat_mode_on_hide(QuickChatWindowMode::Modal);
    assert_eq!(mode_after_modal_hide, QuickChatWindowMode::Modal);
    let reopened_modal = compute_quick_chat_initial_bounds(work_area, mode_after_modal_hide);
    assert_eq!(reopened_modal.height, QUICK_CHAT_STAGE_SIZES_MODAL.height);

    assert_eq!(
        resolve_next_quick_chat_mode(NextModeInput {
            current_mode: QuickChatWindowMode::Starter,
            requested_mode: QuickChatWindowMode::StarterPopover,
            is_visible: false,
        }),
        NextModeDecision { mode: QuickChatWindowMode::Starter, apply_resize: false },
    );
    assert_eq!(
        resolve_next_quick_chat_mode(NextModeInput {
            current_mode: QuickChatWindowMode::Modal,
            requested_mode: QuickChatWindowMode::StarterPopover,
            is_visible: false,
        }),
        NextModeDecision { mode: QuickChatWindowMode::Modal, apply_resize: false },
    );
    assert_eq!(
        resolve_next_quick_chat_mode(NextModeInput {
            current_mode: QuickChatWindowMode::Starter,
            requested_mode: QuickChatWindowMode::StarterPopover,
            is_visible: true,
        }),
        NextModeDecision { mode: QuickChatWindowMode::StarterPopover, apply_resize: true },
    );
    assert_eq!(
        resolve_next_quick_chat_mode(NextModeInput {
            current_mode: QuickChatWindowMode::Starter,
            requested_mode: QuickChatWindowMode::Modal,
            is_visible: false,
        }),
        NextModeDecision { mode: QuickChatWindowMode::Modal, apply_resize: true },
    );
    assert_eq!(
        resolve_next_quick_chat_mode(NextModeInput {
            current_mode: QuickChatWindowMode::Modal,
            requested_mode: QuickChatWindowMode::Starter,
            is_visible: false,
        }),
        NextModeDecision { mode: QuickChatWindowMode::Starter, apply_resize: true },
    );
}

struct FakeThrottlingWindow {
    win_destroyed: bool,
    wc_destroyed: bool,
    writes: Vec<bool>,
}

impl AuxiliaryThrottlingWindow for FakeThrottlingWindow {
    fn is_destroyed(&self) -> bool {
        self.win_destroyed
    }
    fn web_contents_destroyed(&self) -> bool {
        self.wc_destroyed
    }
    fn set_background_throttling(&mut self, allowed: bool) {
        self.writes.push(allowed);
    }
}

/// ts: setAuxiliaryBackgroundThrottling toggles throttling only on live windows and webContents
#[test]
fn set_auxiliary_background_throttling_toggles_throttling_only_on_live_windows_and_web_contents() {
    let mut win = FakeThrottlingWindow { win_destroyed: false, wc_destroyed: false, writes: Vec::new() };

    assert!(!set_auxiliary_background_throttling::<FakeThrottlingWindow>(None, true));
    assert!(set_auxiliary_background_throttling(Some(&mut win), false));
    assert!(set_auxiliary_background_throttling(Some(&mut win), true));
    win.wc_destroyed = true;
    assert!(!set_auxiliary_background_throttling(Some(&mut win), false));
    win.wc_destroyed = false;
    win.win_destroyed = true;
    assert!(!set_auxiliary_background_throttling(Some(&mut win), false));
    assert_eq!(win.writes, vec![false, true]);
}
