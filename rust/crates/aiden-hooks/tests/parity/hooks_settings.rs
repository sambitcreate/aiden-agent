//! port-of: renderer/shared/hooks-settings.test.ts

use aiden_hooks::{
    HookEvent, HookMessagesNotice, HookScopeKind, ListingEvent, hook_events_for_scope, hook_matcher_label,
    hook_messages_notice,
};

/// ts: several hook messages become one notice: the first as its title, a few more as lines, the rest counted
#[test]
fn several_hook_messages_become_one_notice() {
    let msgs: Vec<String> = ["Lint passed", "Tests passed", "Formatted 3 files", "Pushed", "Notified", "Archived"]
        .into_iter()
        .map(ToOwned::to_owned)
        .collect();
    assert_eq!(
        hook_messages_notice(&msgs),
        Some(HookMessagesNotice {
            title: "Lint passed".to_owned(),
            lines: vec!["Tests passed".to_owned(), "Formatted 3 files".to_owned(), "Pushed".to_owned(),],
            more: 2,
        })
    );
    assert_eq!(
        hook_messages_notice(&["  Only one  ".to_owned()]),
        Some(HookMessagesNotice { title: "Only one".to_owned(), lines: Vec::new(), more: 0 })
    );
}

/// ts: blank hook messages say nothing
#[test]
fn blank_hook_messages_say_nothing() {
    assert_eq!(hook_messages_notice(&[]), None);
    assert_eq!(hook_messages_notice(&["".to_owned(), "   ".to_owned(), "\n".to_owned()]), None);
    assert_eq!(
        hook_messages_notice(&["".to_owned(), "Saved".to_owned()]),
        Some(HookMessagesNotice { title: "Saved".to_owned(), lines: Vec::new(), more: 0 })
    );
}

/// ts: Add hook never offers a workspace hook an event that only Bots fire
#[test]
fn add_hook_never_offers_bot_only_events_for_workspace() {
    let workspace = hook_events_for_scope(HookScopeKind::Workspace);
    assert!(workspace.contains(&HookEvent::PreToolUse));
    assert!(workspace.contains(&HookEvent::WorktreeSetup));
    assert!(!workspace.contains(&HookEvent::RoutineRun));
    assert!(!workspace.contains(&HookEvent::RoutineFailed));
    assert!(hook_events_for_scope(HookScopeKind::Global).contains(&HookEvent::RoutineRun));
    assert_eq!(workspace[0], HookEvent::PreToolUse);
}

/// ts: a hook row names its matcher where the event filters on it, and never where it is ignored
#[test]
fn hook_row_names_matcher_only_where_event_filters_on_it() {
    assert_eq!(hook_matcher_label(ListingEvent::Known(HookEvent::PreToolUse), ""), Some("Every tool".to_owned()));
    assert_eq!(
        hook_matcher_label(ListingEvent::Known(HookEvent::PostToolUse), "Edit|Write"),
        Some("Edit|Write".to_owned())
    );
    assert_eq!(hook_matcher_label(ListingEvent::Known(HookEvent::SessionStart), "resume"), Some("resume".to_owned()));
    assert_eq!(
        hook_matcher_label(ListingEvent::Known(HookEvent::Notification), "permission_prompt"),
        Some("permission_prompt".to_owned())
    );
    assert_eq!(hook_matcher_label(ListingEvent::Known(HookEvent::SessionStart), ""), None);
    assert_eq!(hook_matcher_label(ListingEvent::Known(HookEvent::Stop), "Bash"), None);
    assert_eq!(hook_matcher_label(ListingEvent::Known(HookEvent::UserPromptSubmit), "Bash"), None);
}
