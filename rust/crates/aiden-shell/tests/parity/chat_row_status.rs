//! port-of: renderer/components/chat-row-status.test.tsx

use aiden_shared::chat_row_state::ChatRowState;
use aiden_shell::look::Look;
use aiden_shell::status::chat_row_status;
use aiden_ui::pal::Tone;
use aiden_ui::platform::Host;

use crate::support::{a11y_names, a11y_roles, mount_el};

fn look() -> Look {
    Look::new(false, Host::MacOs, false, true)
}

/// The status's accessible labels, or `None` when it renders nothing.
fn labels(state: ChatRowState, unread: bool, failed: bool) -> Option<Vec<String>> {
    let (el, reported) = chat_row_status("row", state, unread, failed, 0.0, &look())?;
    let h = mount_el(el);
    let names = a11y_names(&h, "row-status");
    assert_eq!(names, reported, "the row's name repeats the status labels");
    // Only the labelled images are exposed: glyphs and visible words stay hidden.
    let roles = a11y_roles(&h, "row-status");
    assert!(roles.iter().skip(1).all(|r| r == "image"), "{roles:?}");
    Some(names)
}

fn strings(items: &[&str]) -> Option<Vec<String>> {
    Some(items.iter().map(|s| (*s).to_owned()).collect())
}

/// ts: idle read rows render no trailing status at all
#[test]
fn idle_read_rows_render_nothing() {
    assert!(chat_row_status("row", ChatRowState::Idle, false, false, 0.0, &look()).is_none());
}

/// ts: each row state exposes one accessible label and hides decorative glyphs
#[test]
fn each_state_exposes_one_label() {
    for (state, label) in [
        (ChatRowState::NeedsApproval, "Needs approval"),
        (ChatRowState::NeedsInput, "Needs input"),
        (ChatRowState::Working, "Working"),
    ] {
        assert_eq!(labels(state, false, false), strings(&[label]), "{state:?}");
    }
}

/// ts: unread is independent of state so a working chat can still carry an earlier reply
#[test]
fn unread_is_independent_of_state() {
    assert_eq!(labels(ChatRowState::Idle, true, false), strings(&["Unread"]));
    assert_eq!(labels(ChatRowState::Working, true, false), strings(&["Working", "Unread"]));
}

/// ts: an unseen failed turn says Failed in place of the new-reply dot
#[test]
fn an_unseen_failed_turn_says_failed() {
    assert_eq!(labels(ChatRowState::Idle, true, true), strings(&["Failed"]));
    let (el, _) = chat_row_status("row", ChatRowState::Idle, true, true, 0.0, &look()).unwrap();
    let h = mount_el(el);
    assert!(h.elements().iter().any(|e| e.text.as_deref() == Some("Failed")), "the pill shows the word");
    let pill = h.by_key("row-failed").unwrap();
    assert_eq!(pill.info.fill, look().p.status(Tone::Red).surface);
    assert_eq!(pill.info.border_color, None);
    // A failure the user already saw is just an idle row.
    assert!(chat_row_status("row", ChatRowState::Idle, false, true, 0.0, &look()).is_none());
    // A new run keeps its live state next to the earlier failure.
    assert_eq!(labels(ChatRowState::Working, true, true), strings(&["Working", "Failed"]));
}

/// ts: attention pills use soft status fills without decorative borders
#[test]
fn attention_pills_use_soft_fills_without_borders() {
    for (state, key, tone) in [
        (ChatRowState::NeedsApproval, "row-approval", Tone::Warning),
        (ChatRowState::NeedsInput, "row-input", Tone::Accent),
    ] {
        let (el, _) = chat_row_status("row", state, false, false, 0.0, &look()).unwrap();
        let h = mount_el(el);
        let pill = h.by_key(key).unwrap();
        assert_eq!(pill.info.fill, look().p.status(tone).surface, "{state:?}");
        assert_eq!(pill.info.border_color, None, "{state:?}");
    }
}
