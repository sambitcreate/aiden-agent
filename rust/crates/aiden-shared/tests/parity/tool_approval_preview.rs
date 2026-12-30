//! port-of: renderer/shared/tool-approval-preview.test.ts

use aiden_json::{JsString, Value, json};
use aiden_shared::tool_approval_preview::{
    FileOperation, PreviewLineType, TOOL_APPROVAL_PREVIEW_MAX_LINES, ToolApprovalPreview, parse_tool_approval_preview,
    tool_approval_preview,
};

/// Rebuilds both sides of an edit from its preview lines.
fn sides(preview: Option<&ToolApprovalPreview>) -> (Vec<String>, Vec<String>) {
    let Some(ToolApprovalPreview::File { lines, .. }) = preview else { panic!("expected a file preview: {preview:?}") };
    let text = |keep: fn(PreviewLineType) -> bool| {
        lines.iter().filter(|l| keep(l.line_type)).map(|l| l.text.as_str().to_owned()).collect::<Vec<_>>()
    };
    (text(|t| t != PreviewLineType::Added), text(|t| t != PreviewLineType::Removed))
}

fn counts(preview: &Option<ToolApprovalPreview>) -> (usize, usize, Option<FileOperation>) {
    match preview {
        Some(ToolApprovalPreview::File { added, removed, operation, .. }) => (*added, *removed, Some(*operation)),
        _ => (0, 0, None),
    }
}

/// ts: a command preview is the exact command, untouched
#[test]
fn a_command_preview_is_the_exact_command_untouched() {
    let command = "  printf 'a\\nb' |\n  wc -l  ";
    assert_eq!(
        tool_approval_preview("run_command", &json!({"command": command})),
        Some(ToolApprovalPreview::Command { command: JsString::from(command) })
    );
    assert_eq!(tool_approval_preview("run_command", &json!({"command": "   "})), None);
    assert_eq!(tool_approval_preview("run_command", &json!({"command": 42})), None);
    assert_eq!(tool_approval_preview("run_command", &json!(["npm test"])), None);
}

/// ts: an edit keeps only the changed lines and two unchanged lines around them
#[test]
fn an_edit_keeps_only_the_changed_lines_and_two_unchanged_lines_around_them() {
    let before = ["a", "b", "c", "d", "old 1", "old 2", "e", "f", "g"];
    let after = ["a", "b", "c", "d", "new", "e", "f", "g"];
    let preview = tool_approval_preview(
        "edit_file",
        &json!({"path": "src/x.ts", "old_string": before.join("\n"), "new_string": after.join("\r\n")}),
    );
    assert_eq!(
        sides(preview.as_ref()),
        (
            vec!["c", "d", "old 1", "old 2", "e", "f"].into_iter().map(String::from).collect(),
            vec!["c", "d", "new", "e", "f"].into_iter().map(String::from).collect()
        )
    );
    assert_eq!(counts(&preview), (1, 2, Some(FileOperation::Edit)));
}

/// ts: a pure insertion or deletion has no lines on the other side
#[test]
fn a_pure_insertion_or_deletion_has_no_lines_on_the_other_side() {
    let insertion = tool_approval_preview(
        "edit_file",
        &json!({"path": "a.md", "old_string": "one\ntwo", "new_string": "one\nnew\ntwo"}),
    );
    assert_eq!(
        sides(insertion.as_ref()),
        (vec!["one".into(), "two".into()], vec!["one".into(), "new".into(), "two".into()])
    );
    assert_eq!(counts(&insertion).1, 0);

    let deletion = tool_approval_preview("edit_file", &json!({"path": "a.md", "old_string": "gone", "new_string": ""}));
    assert_eq!(sides(deletion.as_ref()), (vec!["gone".into()], vec![]));
}

/// ts: a long change is cut at the line limit and says how much is left out
#[test]
fn a_long_change_is_cut_at_the_line_limit_and_says_how_much_is_left_out() {
    let content: Vec<String> = (0..TOOL_APPROVAL_PREVIEW_MAX_LINES + 5).map(|i| format!("line {i}")).collect();
    let preview = tool_approval_preview("write_file", &json!({"path": "big.txt", "content": content.join("\n")}));
    let Some(ToolApprovalPreview::File { lines, omitted_lines, added, .. }) = preview else { panic!("file preview") };
    assert_eq!(lines.len(), TOOL_APPROVAL_PREVIEW_MAX_LINES);
    assert_eq!(omitted_lines, 5);
    assert_eq!(added, TOOL_APPROVAL_PREVIEW_MAX_LINES + 5, "the count covers the whole file");
    assert_eq!(
        lines.last().map(|l| l.text.as_str().to_owned()),
        Some(format!("line {}", TOOL_APPROVAL_PREVIEW_MAX_LINES - 1))
    );

    let readme = tool_approval_preview("write_file", &json!({"path": "README.md", "content": "# Title\n\nBody\n"}));
    assert_eq!(counts(&readme).0, 3, "a final newline does not count as another line");

    let wide = tool_approval_preview("write_file", &json!({"path": "wide.txt", "content": "x".repeat(1_000)}));
    let Some(ToolApprovalPreview::File { lines, .. }) = wide else { panic!("file preview") };
    assert_eq!(lines[0].text.utf16_len(), 401, "400 characters and an ellipsis");
}

/// ts: tools without a preview and malformed arguments get none
#[test]
fn tools_without_a_preview_and_malformed_arguments_get_none() {
    assert_eq!(tool_approval_preview("delete_file", &json!({"path": "a"})), None);
    assert_eq!(tool_approval_preview("edit_file", &json!({"path": "a", "old_string": "x"})), None);
    assert_eq!(tool_approval_preview("write_file", &json!({"path": " ", "content": "x"})), None);
    assert_eq!(tool_approval_preview("write_file", &json!({"path": "a".repeat(1_025), "content": "x"})), None);
    assert_eq!(tool_approval_preview("write_file", &Value::Null), None);
}

/// ts: a preview survives the trip to the renderer, and anything malformed is dropped
#[test]
fn a_preview_survives_the_trip_to_the_renderer_and_anything_malformed_is_dropped() {
    let edit =
        tool_approval_preview("edit_file", &json!({"path": "a.ts", "old_string": "a", "new_string": "b"})).unwrap();
    assert_eq!(parse_tool_approval_preview(&edit.to_value()), Some(edit));
    assert_eq!(
        parse_tool_approval_preview(&json!({"kind": "command", "command": "ls"})),
        Some(ToolApprovalPreview::Command { command: "ls".into() })
    );

    let valid = json!({"kind": "file", "operation": "write", "path": "a", "lines": [], "added": 0, "removed": 0, "omittedLines": 0});
    assert_eq!(parse_tool_approval_preview(&valid).map(|p| p.to_value()), Some(valid.clone()));
    let with = |key: &str, value: Value| {
        let mut v = valid.clone();
        v.as_object_mut().unwrap().insert(key, value);
        v
    };
    let too_many: Vec<Value> =
        (0..=TOOL_APPROVAL_PREVIEW_MAX_LINES).map(|_| json!({"type": "added", "text": ""})).collect();
    for malformed in [
        with("operation", json!("delete")),
        with("lines", json!([{"type": "changed", "text": "x"}])),
        with("lines", Value::Array(too_many)),
        with("added", json!(-1)),
        with("omittedLines", json!(1.5)),
        with("path", json!("")),
        json!({"kind": "command", "command": " "}),
        json!({"kind": "diff"}),
        Value::from("ls"),
    ] {
        assert_eq!(parse_tool_approval_preview(&malformed), None, "{}", aiden_json::to_string(&malformed));
    }
}

/// The preview's lines as `- old`, `+ new`, `  same` and `# note`.
fn drawn(args: &Value) -> Vec<String> {
    let preview = tool_approval_preview("edit_file", args);
    let Some(ToolApprovalPreview::File { lines, .. }) = &preview else { panic!("no preview of {args:?}") };
    assert_eq!(
        preview.as_ref().map(ToolApprovalPreview::to_value).and_then(|v| parse_tool_approval_preview(&v)),
        preview
    );
    let mark = |kind| match kind {
        PreviewLineType::Context => ' ',
        PreviewLineType::Removed => '-',
        PreviewLineType::Added => '+',
        PreviewLineType::Note => '#',
    };
    lines.iter().map(|line| format!("{} {}", mark(line.line_type), line.text.as_str())).collect()
}

// rust-only: main shows nothing for a list of edits (tool-approval-preview.ts:112-120).
#[test]
fn every_form_of_a_call_shows_every_edit() {
    let one = ["- a", "+ b"];
    let both = ["# Edit 1 of 2", "- a", "+ b", "# Edit 2 of 2", "- c", "+ d"];
    let first = json!({"old_string": "a", "new_string": "b"});
    let second = json!({"oldText": "c", "newText": "d"});
    let list = json!([first.clone(), second.clone()]);
    let text = |value: &Value| Value::from(aiden_json::to_string(value).as_str());
    for args in [
        json!({"path": "x", "old_string": "a", "new_string": "b"}),
        json!({"path": "x", "oldText": "a", "newText": "b"}),
        json!({"path": "x", "edits": [first.clone()]}),
        json!({"path": "x", "edits": first.clone()}),
        json!({"path": "x", "edits": text(&first)}),
        json!({"path": "x", "old_string": "a", "new_string": "b", "edits": null}),
        json!({"path": "x", "old_string": null, "edits": [first.clone()]}),
    ] {
        assert_eq!(drawn(&args), one, "{}", aiden_json::to_string(&args));
    }
    for args in [
        json!({"path": "x", "edits": list.clone()}),
        json!({"path": "x", "edits": text(&list)}),
        json!({"path": "x", "old_string": "a", "new_string": "b", "edits": [second.clone()]}),
        json!({"path": "x", "oldText": "a", "newText": "b", "edits": second.clone()}),
    ] {
        assert_eq!(drawn(&args), both, "{}", aiden_json::to_string(&args));
        assert_eq!(counts(&tool_approval_preview("edit_file", &args)), (2, 2, Some(FileOperation::Edit)));
    }
}

// rust-only: a call may replace every match, which its one shown line does not tell.
#[test]
fn an_edit_of_every_match_says_so() {
    let single = json!({"path": "x", "old_string": "a", "new_string": "b", "replace_all": true});
    assert_eq!(drawn(&single), ["# Every match in the file", "- a", "+ b"]);
    let list = json!({"path": "x", "replace_all": true, "edits": [
        {"old_string": "a", "new_string": "b"}, {"old_string": "c", "new_string": "c", "replace_all": false},
    ]});
    let expected = ["# Edit 1 of 2, every match in the file", "- a", "+ b", "# Edit 2 of 2", "# No visible change"];
    assert_eq!(drawn(&list), expected);
}

// rust-only: a long edit is cut before a later one is left out.
#[test]
fn a_long_first_edit_does_not_hide_the_later_ones() {
    let long: Vec<String> = (0..500).map(|i| format!("line {i}")).collect();
    let mut edits = vec![json!({"old_string": "x", "new_string": long.join("\n")})];
    edits.extend((0..59).map(|i| json!({"old_string": format!("old {i}"), "new_string": format!("new {i}")})));
    let lines = drawn(&json!({"path": "x", "edits": edits.clone()}));
    assert!(lines.iter().any(|line| line == "# 497 more lines of this edit not shown"), "{lines:?}");
    assert!((0..59).all(|i| lines.contains(&format!("- old {i}")) && lines.contains(&format!("+ new {i}"))));

    edits.extend((59..200).map(|i| json!({"old_string": format!("old {i}"), "new_string": format!("new {i}")})));
    let preview = tool_approval_preview("edit_file", &json!({"path": "x", "edits": edits}));
    let Some(ToolApprovalPreview::File { lines, omitted_lines, .. }) = preview else { panic!("file preview") };
    let headings = lines.iter().filter(|line| line.text.as_str().starts_with("Edit ")).count();
    assert!(lines.len() <= 400 && omitted_lines > 0, "{} shown, {omitted_lines} not", lines.len());
    assert_eq!(lines.last().unwrap().text.as_str(), format!("{} more edits not shown", 201 - headings));
}
