//! Behavioral tests for strict `aiden://chat/<id>` deep-link parsing, protocol registration
//! gating, cold-start queueing, and main-window chat/workspace admission (`main/services/deep-link.test.ts`).
//!
//! port-of: main/services/deep-link.test.ts

use aiden_core::EnvSnapshot;
use aiden_shell_core::app_navigation::{
    AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV, DEEP_LINK_CHAT_NOT_FOUND_PATH, DeepLinkChatCandidate, DeepLinkCoordinator,
    DeepLinkIntake, DeepLinkTarget, MAX_DEEP_LINK_CHAT_ID_LENGTH, ParsedChatDeepLink,
    extract_deep_link_candidate_from_argv, format_chat_deep_link, parse_chat_deep_link, resolve_chat_deep_link_target,
    should_register_deep_link_protocol,
};

fn regular(id: &str, workspace_id: &str) -> DeepLinkChatCandidate {
    DeepLinkChatCandidate {
        id: id.to_owned(),
        workspace_id: Some(workspace_id.to_owned()),
        ephemeral: false,
        bot_id: None,
        has_owner: false,
    }
}

#[test]
fn parse_chat_deep_link_accepts_canonical_safe_ids() {
    assert_eq!(
        parse_chat_deep_link("aiden://chat/abc-123_45.6:78"),
        Some(ParsedChatDeepLink { chat_id: "abc-123_45.6:78".to_owned() })
    );
    assert_eq!(
        parse_chat_deep_link("AIDEN://CHAT/CaseSensitiveId"),
        Some(ParsedChatDeepLink { chat_id: "CaseSensitiveId".to_owned() })
    );
    let max_len = "a".repeat(MAX_DEEP_LINK_CHAT_ID_LENGTH);
    assert_eq!(parse_chat_deep_link(&format!("aiden://chat/{max_len}")), Some(ParsedChatDeepLink { chat_id: max_len }));
}

#[test]
fn parse_chat_deep_link_rejects_every_non_allowlisted_url() {
    let too_long = format!("aiden://chat/{}", "a".repeat(MAX_DEEP_LINK_CHAT_ID_LENGTH + 1));
    let rejected = [
        "",
        "not a url",
        "https://chat/abc",
        "file:///etc/passwd",
        "aiden:chat/abc",
        "aiden://settings",
        "aiden://settings/general",
        "aiden://chat",
        "aiden://chat/",
        "aiden://chat/.",
        "aiden://chat/..",
        "aiden://chat/../etc/passwd",
        "aiden://chat/foo/../bar",
        "aiden://chat/abc/extra",
        "aiden://chat/abc/",
        "aiden://chat/abc?cmd=foo",
        "aiden://chat/abc?",
        "aiden://chat/abc#section",
        "aiden://chat/abc#",
        "aiden://chat/%2e%2e",
        "aiden://chat/abc%20def",
        "aiden://user@chat/abc",
        "aiden://chat:8080/abc",
        "aiden://chat/has space",
        "aiden://chat/bad\\slash",
        "aiden://chat/\u{FF21}bc",
        too_long.as_str(),
    ];
    for candidate in rejected {
        assert_eq!(parse_chat_deep_link(candidate), None, "expected rejection for {candidate}");
    }
}

#[test]
fn format_and_argv_extraction_follow_strict_rules() {
    assert_eq!(format_chat_deep_link("chat-123").as_deref(), Some("aiden://chat/chat-123"));
    assert_eq!(format_chat_deep_link(""), None);
    assert_eq!(format_chat_deep_link(".."), None);
    assert_eq!(format_chat_deep_link("a/b"), None);
    assert_eq!(format_chat_deep_link(&"a".repeat(161)), None);

    assert_eq!(extract_deep_link_candidate_from_argv(&["--inspect", "/tmp/file"]), None);
    assert_eq!(
        extract_deep_link_candidate_from_argv(&["--flag", "aiden://chat/abc-1", "aiden://chat/abc-2"]),
        Some("aiden://chat/abc-1")
    );
    assert_eq!(extract_deep_link_candidate_from_argv(&["AIDEN://settings"]), Some("AIDEN://settings"));
}

/// ts: packaged builds register the OS handler; dev/E2E runs only with explicit opt-in
#[test]
fn protocol_registration_only_runs_for_packaged_builds_or_explicit_dev_opt_in() {
    assert!(should_register_deep_link_protocol(true, &EnvSnapshot::default()));
    assert!(!should_register_deep_link_protocol(false, &EnvSnapshot::default()));
    assert!(!should_register_deep_link_protocol(
        false,
        &EnvSnapshot::from_pairs([(AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV, "0")]),
    ));
    assert!(should_register_deep_link_protocol(
        false,
        &EnvSnapshot::from_pairs([(AIDEN_DEV_DEEP_LINK_PROTOCOL_ENV, "1")]),
    ));
}

/// ts: queues cold-start deep links until markReadyAndFlush and navigates when regular chat exists
#[test]
fn coordinator_queues_cold_start_links_in_order_and_dispatches_warm_links() {
    let mut coordinator = DeepLinkCoordinator::new();
    assert_eq!(
        coordinator.handle_incoming_url("aiden://chat/chat-first"),
        DeepLinkIntake::Queued { chat_id: "chat-first".to_owned() }
    );
    assert_eq!(
        coordinator.handle_incoming_url("aiden://chat/chat-second"),
        DeepLinkIntake::Queued { chat_id: "chat-second".to_owned() }
    );
    assert!(coordinator.has_pending());
    assert!(!coordinator.is_ready());

    let drained = coordinator.mark_ready_and_drain();
    assert_eq!(drained, vec!["chat-first".to_owned(), "chat-second".to_owned()]);
    assert!(!coordinator.has_pending());
    assert!(coordinator.is_ready());

    assert_eq!(coordinator.handle_argv(&["--second-instance"]), None);
    assert_eq!(
        coordinator.handle_argv(&["--second-instance", "aiden://chat/chat-42"]),
        Some(DeepLinkIntake::Dispatch { chat_id: "chat-42".to_owned() })
    );
}

/// ts: rejects invalid deep links with a warning and zero navigation side effects
#[test]
fn coordinator_rejects_invalid_urls_with_zero_navigation() {
    let mut coordinator = DeepLinkCoordinator::new();
    let _ = coordinator.mark_ready_and_drain();
    for bad in ["aiden://settings", "aiden://chat/../etc/passwd", "aiden://chat/chat-valid?cmd=foo"] {
        assert!(matches!(coordinator.handle_incoming_url(bad), DeepLinkIntake::Rejected { .. }), "{bad}");
    }
    assert!(matches!(coordinator.handle_argv(&["--arg", "aiden://bad"]), Some(DeepLinkIntake::Rejected { .. })));
    assert!(!coordinator.has_pending());
}

/// ts: routes well-formed missing or non-regular chat IDs to the not-found toast path
#[test]
fn target_resolution_opens_only_ordinary_saved_chats_in_existing_workspaces() {
    let chats = vec![
        regular("chat-live", "ws-1"),
        regular("assistant-thread", "assistant"),
        regular("removed-workspace-chat", "removed-workspace"),
        DeepLinkChatCandidate { ephemeral: true, ..regular("temp-chat", "ws-1") },
        DeepLinkChatCandidate { bot_id: Some("bot-1".to_owned()), ..regular("bot-chat", "ws-1") },
        DeepLinkChatCandidate { has_owner: true, ..regular("design-chat", "ws-1") },
    ];

    assert_eq!(
        resolve_chat_deep_link_target("chat-live", &chats, &["ws-1"]),
        DeepLinkTarget::Chat { chat_id: "chat-live".to_owned() }
    );
    assert_eq!(resolve_chat_deep_link_target("chat-live", &chats, &["ws-1"]).path(), "/chat/chat-live");

    for blocked in
        ["missing-chat", "assistant-thread", "removed-workspace-chat", "temp-chat", "bot-chat", "design-chat"]
    {
        let target = resolve_chat_deep_link_target(blocked, &chats, &["ws-1"]);
        assert_eq!(target, DeepLinkTarget::NotFound, "must reject {blocked}");
        assert_eq!(target.path(), DEEP_LINK_CHAT_NOT_FOUND_PATH);
    }
}
