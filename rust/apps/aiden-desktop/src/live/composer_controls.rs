//! What Aiden Live may use in the composer and in the rows docked above it.
//!
//! The cards there ask the person for something or act in their name: they start a goal, enter
//! design mode, run an app, send queued messages or move the chat to another folder. Main marks
//! none of those, so the rule here is closed by default: Live uses what is listed, and everything
//! else, a new card too, is the person's.

use aiden_feature_composer as composer;

/// Keys Live may use: the message box and its buttons, menus and lists that only open, chips that
/// can be taken off again, and buttons that stop or refuse something.
const KEYS: &[&str] = &[
    composer::COMPOSER_INPUT_KEY,
    "composer-send",
    "composer-busy-send",
    "composer-busy-mode",
    "composer-stop",
    "composer-attach",
    "composer-voice",
    "composer-selected-skill-remove",
    "composer-cancel-compaction",
    "composer-dismiss-compaction-offer",
    composer::METER_KEY,
    composer::PICKER_TRIGGER_KEY,
    composer::STARTED_CHATS_CHIP_KEY,
    composer::FOLLOW_THROUGH_JOBS_CHIP_KEY,
    composer::FOLLOW_THROUGH_FOLLOW_CHIP_KEY,
    composer::FOLLOW_THROUGH_CHECK_BACK_CHIP_KEY,
    aiden_feature_models::popover::TRIGGER_KEY,
    aiden_feature_scheduled::chat_task_chips::CHAT_TASK_CHIP_KEY,
    crate::github_pr::PR_CHIP_KEY,
    crate::workspace_folder::COMPOSER_BRANCH_BUTTON_KEY,
    crate::remote_chat::REMOTE_MODEL_TRIGGER_KEY,
    crate::peers::NEW_CHAT_MODEL_TRIGGER_KEY,
    "todo-chip",
    "spending-change-limits",
    "late-answer-discard",
    "worktree-send-cancel",
    "design-comment-tray-toggle",
    "goal-bar-action-pause",
    "goal-bar-action-clear",
    "goal-proposal-dismiss",
];

/// Starts of keys that end in an id. The question cards of the chat and of a helper are here as in
/// main, where Live may answer them: approvals have a card of their own, which is the person's.
const KEY_STARTS: &[&str] = &[
    "attachment-remove-",
    "mention-remove-",
    "grabbed-element-",
    "design-element-chip-remove-",
    "design-comment-remove-",
    "queued-remove-",
    "queued-edit-",
    "composer-thinking-",
    "remote-composer-thinking-",
    "design-mode-consent-decline-",
    "design-app-consent-not-now-",
    "subagent-pill-",
    "btw-card-",
    "ask-user-question-",
    "subagent-escalation-",
];

/// Whether Live may use the composer control `key`, which reads `name` now.
pub(super) fn live_may_use(key: &str, name: &str) -> bool {
    KEYS.contains(&key)
        || KEY_STARTS.iter().any(|start| key.starts_with(start))
        // One button: pausing the queue holds messages back, resuming it sends them.
        || key == "queued-toggle-pause" && name == "Pause queue"
}
