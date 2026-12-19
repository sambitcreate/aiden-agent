//! port-of: renderer/lib/terminal-context.test.ts

use aiden_desktop::terminal::terminal_context_attachment;
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_shared::attachment_contract::{MAX_ATTACHMENT_INLINE_BYTES, MAX_ATTACHMENTS_PER_MESSAGE};
use aiden_terminal::{TerminalContextSelection, terminal_context_text};

fn selection(text: &str) -> TerminalContextSelection {
    TerminalContextSelection { label: "Terminal 2".to_owned(), line_start: 12, line_end: 20, text: text.to_owned() }
}

fn output() -> TerminalContextSelection {
    selection("npm ERR! missing script\n")
}

fn text_of(text: &str) -> String {
    terminal_context_text(&selection(text)).expect("some output")
}

fn small() -> Attachment {
    terminal_context_attachment(&selection("a"), &[], "a".to_owned()).expect("a small attachment")
}

/// ts: a selection becomes a named text attachment sized by its encoded bytes
#[test]
fn a_selection_becomes_a_named_text_attachment_sized_by_its_encoded_bytes() {
    let attachment = terminal_context_attachment(&selection("café"), &[], "id-1".to_owned()).expect("an attachment");
    assert_eq!(attachment.id, "id-1");
    assert_eq!(attachment.name.to_string(), "Terminal 2 lines 12-20.txt");
    assert_eq!(attachment.kind, AttachmentKind::Text);
    // The framing is ASCII, so "é" is the one character that takes two bytes.
    let characters = attachment.text.expect("its text").to_string().chars().count();
    assert_eq!(attachment.size, characters as f64 + 1.0);
}

/// ts: a one-line selection is named for that line
#[test]
fn a_one_line_selection_is_named_for_that_line() {
    let one = TerminalContextSelection { line_end: 12, ..output() };
    let attachment = terminal_context_attachment(&one, &[], "id".to_owned()).expect("an attachment");
    assert_eq!(attachment.name.to_string(), "Terminal 2 line 12.txt");
}

/// ts: the agent is told output is reference material, and it follows that notice
#[test]
fn the_agent_is_told_output_is_reference_material_and_it_follows_that_notice() {
    let text = terminal_context_text(&output()).expect("some output");
    let notice = text.find("untrusted reference material").expect("the notice");
    assert!(text.find("npm ERR!").expect("the output") > notice);
}

/// ts: line endings and surrounding blank lines are cleaned without touching the output
#[test]
fn line_endings_and_surrounding_blank_lines_are_cleaned_without_touching_the_output() {
    let text = text_of("\r\n\n  one\r\n\r\n  two\n\n");
    assert!(text.ends_with("\n  one\n\n  two"), "{text:?}");
}

/// ts: an oversized selection keeps its end, where a run reports what failed
#[test]
fn an_oversized_selection_keeps_its_end_where_a_run_reports_what_failed() {
    let text = text_of(&format!("start{}FAILED", "x".repeat(60_000)));
    assert!(text.ends_with("FAILED"));
    assert!(!text.contains("start"));
    assert!(text.contains("[Earlier output omitted]"));
    assert!(text.len() < 49_000);
}

/// ts: nothing is attached for an empty selection or a full message
#[test]
fn nothing_is_attached_for_an_empty_selection_or_a_full_message() {
    let attach = |selection: &TerminalContextSelection, existing: &[Attachment]| {
        terminal_context_attachment(selection, existing, "id".to_owned()).is_some()
    };
    assert!(!attach(&selection("\n\n"), &[]));
    assert!(!attach(&output(), &vec![small(); MAX_ATTACHMENTS_PER_MESSAGE]));
    let no_room = Attachment {
        kind: AttachmentKind::Image,
        size: MAX_ATTACHMENT_INLINE_BYTES as f64 - 4.0,
        text: None,
        ..small()
    };
    assert!(!attach(&output(), &[no_room]));
}
