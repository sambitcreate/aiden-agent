//! The transcript's copy (transcript.md 2.3), byte-for-byte with the TS sources cited.

pub use aiden_transcript_core::strings::{COPIED, COPY_MESSAGE, SCROLL_TO_BOTTOM, SHOW_FULL_MESSAGE, SHOW_LESS};

/// `message-list.tsx:1386`.
pub const GENERATION_FAILED: &str = "Generation failed";
/// `InterruptedReplyCallout` (`message-list.tsx:762-781`).
pub const REPLY_INTERRUPTED: &str = "This reply was interrupted";
pub const INTERRUPTED_SAVED_APPROVAL: &str = "Aiden saved an approval request before it closed.";
pub const INTERRUPTED_CHECK: &str = "Check whether the action ran before trying it again.";
pub const INTERRUPTED_RESUME_HINT: &str = "Aiden closed before it finished. Resume to pick up where it stopped.";
pub const SAVED_APPROVAL_REQUESTS: &str = "Saved approval requests";
pub const RESUME: &str = "Resume";
/// `ProviderFailureCallout` (`message-list.tsx:822`).
pub const SWITCH_MODEL: &str = "Switch model";
/// `HookBlockedMark` (`message-list.tsx:731`).
pub const HOOK_BLOCKED: &str = "Not sent: blocked by a hook.";
/// `CopyButton` (`copy-button.tsx`).
pub const COPIED_ANNOUNCEMENT: &str = "Copied to clipboard.";
/// `fork-message-button.tsx:39`.
pub const FORK_FROM_HERE: &str = "Fork from here";
pub const EDIT_IN_FORK: &str = "Edit in fork";
/// `SelectionQuoteToolbar` and the message menu.
pub const QUOTE: &str = "Quote";
/// `VoiceInputLabel` (`CHAT_VOICE_INPUT_LABEL`).
pub const BY_VOICE: &str = "By voice";
/// `ask-user-question-recap.tsx`.
pub const YOUR_ANSWERS: &str = "Your answers";
pub const NO_ANSWER: &str = "No answer";
pub const DISMISSED: &str = "Dismissed";
pub const SKIPPED: &str = "Skipped";
/// `AgentActivityTransition` (`message-list.tsx:1460`).
pub const RETRY_NOW: &str = "Retry now";
/// `turn-footer.tsx`.
pub fn response_details(description: &str) -> String {
    format!("Response details: {description}.")
}
/// `MessageBubble`'s skill chip label.
pub fn skill_chip(name: &str, source: &str) -> String {
    format!("{name}, {source} skill")
}
/// `message-attachments.tsx`: `Open {name} preview`.
pub fn open_preview(name: &str) -> String {
    format!("Open {name} preview")
}

/// `fromLeadChatLabel` (`renderer/lib/chat-lineage.ts`): what a lead chat's message says.
pub fn from_lead_chat_label(lead_title: Option<&str>) -> String {
    match lead_title.map(str::trim).filter(|t| !t.is_empty()) {
        Some(title) => format!("From \u{201c}{title}\u{201d}"),
        None => "From the chat that started this one".to_owned(),
    }
}
