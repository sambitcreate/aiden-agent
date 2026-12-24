use super::*;
use aiden_shell_core::quick_chat::{
    QUICK_CHAT_STAGE_SIZES_MODAL, QUICK_CHAT_STAGE_SIZES_STARTER, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER,
};

#[test]
fn quick_chat_window_spec_is_transparent_frameless_hidden_launcher_panel() {
    let bridge = Arc::new(QuickChatBridge::new());
    let spec = window_spec(bridge);
    assert_eq!(spec.key, QUICK_CHAT_WINDOW_KEY);
    assert!(spec.options.transparent, "Quick Chat stage must be transparent");
    assert!(spec.options.borderless, "Quick Chat stage must be frameless/borderless");
    assert!(!spec.options.visible, "Quick Chat must start hidden");
    assert!(!spec.options.resizable, "Quick Chat must not be user-resizable");
    assert_eq!(spec.options.min_size, Some((0.0, 0.0)));
}

#[test]
fn quick_chat_window_show_mode_transitions_and_blur_use_shell_core_bounds() {
    let bridge = Arc::new(QuickChatBridge::new());
    let work_area = RectBounds { x: 0, y: 25, width: 1440, height: 875 };
    bridge.set_work_area_override(Some(work_area));
    let mut qc = QuickChatWindow::new(Arc::clone(&bridge));

    qc.show_window(None);
    assert!(qc.state.visible);
    let starter = qc.bounds.expect("starter bounds");
    assert_eq!(
        (starter.width, starter.height),
        (QUICK_CHAT_STAGE_SIZES_STARTER.width, QUICK_CHAT_STAGE_SIZES_STARTER.height)
    );
    assert_eq!(
        starter,
        aiden_shell_core::quick_chat::compute_quick_chat_initial_bounds(work_area, QuickChatWindowMode::Starter)
    );

    qc.apply_mode(QuickChatWindowMode::StarterPopover);
    let popover = qc.bounds.expect("popover bounds");
    assert_eq!(
        (popover.width, popover.height),
        (QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.width, QUICK_CHAT_STAGE_SIZES_STARTER_POPOVER.height)
    );
    assert_eq!(popover.y + popover.height, starter.y + starter.height, "popover anchors bottom edge");

    qc.apply_mode(QuickChatWindowMode::Modal);
    let modal = qc.bounds.expect("modal bounds");
    assert_eq!((modal.width, modal.height), (QUICK_CHAT_STAGE_SIZES_MODAL.width, QUICK_CHAT_STAGE_SIZES_MODAL.height));

    // Hide in StarterPopover resets to Starter; hide in Modal preserves Modal.
    qc.hide_window(None);
    assert!(!qc.state.visible);
    assert_eq!(qc.state.window_mode, QuickChatWindowMode::Modal);
}
