use super::ended_turn::READ_REPLY_FOR_MS;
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

/// A reply that ended while its chat can't be read stays on screen until it can; when that takes too
/// long, the window says where the reply is.
#[test]
fn a_reply_whose_chat_cannot_be_read_for_a_moment_is_not_dropped() {
    let dir = tempfile::tempdir().unwrap();
    let paths = crate::launch::test_profile(dir.path());
    crate::launch::bootstrap(&paths).unwrap();
    let env =
        crate::launch::launch_env(&aiden_core::EnvSnapshot::default(), aiden_core::Platform::MacOs, (1280.0, 800.0));
    let mut app = App::new(paths.clone(), env);
    let chat = aiden_chats::store::NewChat { id: Some("quick".to_owned()), ..Default::default() };
    app.services.chats.create(chat).unwrap();
    let say = |content: &str| {
        let message = aiden_json::json!({ "role": "assistant", "content": content });
        app.services.chats.append_message("quick", &message, aiden_chats::store::AppendMeta::default()).unwrap()
    };
    say("All aboard");
    app.sync();
    let mut qc = QuickChatWindow::new(app.quick_chat_bridge.clone());
    let file = paths.user_data.join("chats/quick.json");
    let saved = std::fs::read(&file).unwrap();
    let block = || {
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir(&file).unwrap();
    };
    let shown = |qc: &QuickChatWindow| -> Vec<String> {
        qc.state.chat.iter().flat_map(|chat| &chat.messages).map(|message| message.content.clone()).collect()
    };
    let ended = |qc: &mut QuickChatWindow| {
        qc.state.streaming_text = Some("All aboard".to_owned());
        qc.turn_seen_live = true;
        qc.finish_turn_from_store("quick", None);
    };

    block();
    ended(&mut qc);
    assert_eq!(qc.state.streaming_text.as_deref(), Some("All aboard"), "the reply stays");
    std::fs::remove_dir(&file).unwrap();
    std::fs::write(&file, saved).unwrap();
    qc.finish_turn_from_store("quick", None);
    assert_eq!((shown(&qc), &qc.state.streaming_text, &qc.state.error), (vec!["All aboard".to_owned()], &None, &None));

    block();
    ended(&mut qc);
    qc.unread_since = qc.unread_since.map(|since| since - READ_REPLY_FOR_MS);
    qc.finish_turn_from_store("quick", None);
    assert_eq!(qc.state.streaming_text, None);
    assert!(qc.state.error.as_deref().is_some_and(|error| error.starts_with("The reply is saved")));
}
