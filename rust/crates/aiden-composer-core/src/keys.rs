//! `renderer/lib/dismiss-key.ts` and `renderer/lib/approval-shortcuts.ts`.

use aiden_core::Platform;

/// `DismissKeyEvent`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DismissKeyEvent {
    /// The key.
    pub key: String,
    /// Legacy key code.
    pub key_code: Option<u32>,
    /// Something nearer the focus handled it.
    pub default_prevented: bool,
    /// The event's own composing flag.
    pub is_composing: bool,
    /// The native event's composing flag (React).
    pub native_is_composing: bool,
}

/// `isComposingKey`: an input method is composing (keyCode 229 in Chromium).
pub fn is_composing_key(event: &DismissKeyEvent) -> bool {
    event.is_composing || event.native_is_composing || event.key_code == Some(229)
}

/// `isEscapeKey`: Escape outside a composition, handled or not.
pub fn is_escape_key(event: &DismissKeyEvent) -> bool {
    event.key == "Escape" && !is_composing_key(event)
}

/// `isDismissKey`: Escape nothing nearer the focus handled.
pub fn is_dismiss_key(event: &DismissKeyEvent) -> bool {
    is_escape_key(event) && !event.default_prevented
}

/// `ApprovalShortcut`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ApprovalShortcut {
    /// Allow once.
    Allow,
    /// Deny.
    Deny,
}

/// The modifier state of a key press.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ShortcutKeyEvent {
    /// The key.
    pub key: String,
    /// ⌘.
    pub meta_key: bool,
    /// Control.
    pub ctrl_key: bool,
    /// Option / Alt.
    pub alt_key: bool,
    /// Shift.
    pub shift_key: bool,
    /// Auto-repeat.
    pub repeat: bool,
}

/// `approvalShortcutForKey`: ⌘↩ / ⌘⌫ on macOS, Ctrl elsewhere.
pub fn approval_shortcut_for_key(event: &ShortcutKeyEvent, platform: Platform) -> Option<ApprovalShortcut> {
    if event.repeat || event.alt_key || event.shift_key {
        return None;
    }
    let primary =
        if platform == Platform::MacOs { event.meta_key && !event.ctrl_key } else { event.ctrl_key && !event.meta_key };
    if !primary {
        return None;
    }
    match event.key.as_str() {
        "Enter" => Some(ApprovalShortcut::Allow),
        "Backspace" => Some(ApprovalShortcut::Deny),
        _ => None,
    }
}

/// `approvalShortcutLabel`.
pub fn approval_shortcut_label(shortcut: ApprovalShortcut, platform: Platform) -> &'static str {
    match (platform == Platform::MacOs, shortcut) {
        (true, ApprovalShortcut::Allow) => "⌘↩",
        (true, ApprovalShortcut::Deny) => "⌘⌫",
        (false, ApprovalShortcut::Allow) => "Ctrl+Enter",
        (false, ApprovalShortcut::Deny) => "Ctrl+Backspace",
    }
}

/// `approvalAriaKeyShortcut`.
pub fn approval_aria_key_shortcut(shortcut: ApprovalShortcut, platform: Platform) -> String {
    let modifier = if platform == Platform::MacOs { "Meta" } else { "Control" };
    let key = if shortcut == ApprovalShortcut::Allow { "Enter" } else { "Backspace" };
    format!("{modifier}+{key}")
}

/// What the focused element is, as the host sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ShortcutTarget {
    /// A terminal, file editor, shortcut recorder, device, or canvas.
    pub reserved_surface: bool,
    /// A text field.
    pub editable: bool,
    /// The text field is the message box (`data-message-draft`).
    pub message_box: bool,
    /// A dialog, menu, or picker is open on top (D21: injected).
    pub overlay_open: bool,
}

/// `approvalShortcutTargetIsFree`: the approval keys never take a key meant for text.
/// `drafts` are the message boxes' current contents (text or a staged-item marker).
pub fn approval_shortcut_target_is_free<'a>(target: ShortcutTarget, drafts: impl IntoIterator<Item = &'a str>) -> bool {
    if target.reserved_surface || (target.editable && !target.message_box) {
        return false;
    }
    if drafts.into_iter().any(|draft| !draft.is_empty()) {
        return false;
    }
    !target.overlay_open
}
