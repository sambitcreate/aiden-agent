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
