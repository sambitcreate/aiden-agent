//! port-of: main/services/acp/activity.test.ts

use aiden_acp::activity::{
    AcpActivityStatus, AcpToolCallTracker, LineChanges, relative_display_path, should_report_tool_update,
    timeline_step_for,
};
use aiden_acp::client_files::AcpRoot;
use aiden_acp::protocol::{ContentBlock, ToolCallContent, ToolCallLocation, ToolCallStatus, ToolCallUpdate, ToolKind};
use aiden_generation_core::timeline::safe_tool_descriptor;
use aiden_json::{Value, json};

use crate::heap_meter;

const ROOT: &str = "/work/project";

/// ts: large concurrent and completed tool payloads stay bounded without losing final counts
#[test]
fn large_concurrent_and_completed_tool_payloads_stay_bounded_without_losing_final_counts() {
    // A separate process makes retention the oracle, including private caches (TS: a separate V8 heap).
    if heap_meter::is_probe_child() {
        heap_meter::report(&measure_tool_payload_retention());
        return;
    }
    let measured = heap_meter::measure_in_child(
        "activity::large_concurrent_and_completed_tool_payloads_stay_bounded_without_losing_final_counts",
    );
    let completed_bytes = measured["completedBytes"].as_i64().unwrap();
    let active_bytes = measured["activeBytes"].as_i64().unwrap();
    let terminal_bytes = measured["terminalBytes"].as_i64().unwrap();
    assert!(completed_bytes < 16 * 1024 * 1024, "completed payloads retained {completed_bytes} bytes");
    assert!(active_bytes < 32 * 1024 * 1024, "active payloads retained {active_bytes} bytes");
    assert!(terminal_bytes < 16 * 1024 * 1024, "terminal payloads retained {terminal_bytes} bytes");
    let results = measured["results"].as_array().unwrap();
    assert_eq!(results.len(), 32);
    for item in results {
        assert_eq!(item[0], serde_json::json!("completed"));
        assert_eq!(item[1], serde_json::json!({ "additions": 1, "deletions": 0 }));
    }
    assert_eq!(measured["repeated"], serde_json::json!({ "additions": 1, "deletions": 0 }));
}

/// The TS child script: payloads are built and dropped inside helpers, so what is left counted
/// against the baseline is what the tracker retained.
fn measure_tool_payload_retention() -> serde_json::Value {
    fn counts(changes: Option<LineChanges>) -> serde_json::Value {
        let changes = changes.unwrap_or(LineChanges { additions: 0, deletions: 0 });
        serde_json::json!({ "additions": changes.additions, "deletions": changes.deletions })
    }
    let mut tracker = AcpToolCallTracker::new();
    tracker.apply(&ToolCallUpdate {
        tool_call_id: "warm".into(),
        title: Some("Edit".into()),
        status: Some(ToolCallStatus::Completed),
        content: Some(vec![ToolCallContent::Diff { path: "/a".into(), old_text: None, new_text: "warm".into() }]),
        ..Default::default()
    });
    let baseline = heap_meter::live_bytes();
    let oversized_completed = |tracker: &mut AcpToolCallTracker| {
        for i in 0..64 {
            let text = format!("{}{i}", "x".repeat(1_000).repeat(2_001));
            tracker.apply(&ToolCallUpdate {
                tool_call_id: format!("large-{i}"),
                title: Some("Edit".into()),
                status: Some(ToolCallStatus::Completed),
                raw_input: Some(json!({ "text": text })),
                raw_output: Some(json!({ "text": text })),
                content: Some(vec![ToolCallContent::Diff { path: "/a".into(), old_text: None, new_text: text }]),
                ..Default::default()
            });
        }
    };
    oversized_completed(&mut tracker);
    let completed_bytes = heap_meter::live_bytes() - baseline;
    let concurrent = |tracker: &mut AcpToolCallTracker| {
        for i in 0..32 {
            let text = format!("{}{i}", "y".repeat(1_000).repeat(1_900));
            tracker.merge(&ToolCallUpdate {
                tool_call_id: format!("active-{i}"),
                title: Some("Edit".into()),
                status: Some(ToolCallStatus::InProgress),
                raw_input: Some(json!({ "text": text })),
                content: Some(vec![ToolCallContent::Diff { path: "/a".into(), old_text: None, new_text: text }]),
                ..Default::default()
            });
        }
    };
    concurrent(&mut tracker);
    let active_bytes = heap_meter::live_bytes() - baseline;
    let results: Vec<serde_json::Value> = (0..32)
        .map(|i| {
            let act = tracker.apply(&ToolCallUpdate {
                tool_call_id: format!("active-{i}"),
                status: Some(ToolCallStatus::Completed),
                ..Default::default()
            });
            let status = match act.status {
                AcpActivityStatus::Completed => "completed",
                AcpActivityStatus::Failed => "failed",
                AcpActivityStatus::Running => "running",
                AcpActivityStatus::Pending => "pending",
            };
            serde_json::json!([status, counts(act.line_changes)])
        })
        .collect();
    let repeated = tracker.apply(&ToolCallUpdate {
        tool_call_id: "active-0".into(),
        status: Some(ToolCallStatus::Completed),
        ..Default::default()
    });
    let repeated = counts(repeated.line_changes);
    let terminal_bytes = heap_meter::live_bytes() - baseline;
    serde_json::json!({
        "completedBytes": completed_bytes,
        "activeBytes": active_bytes,
        "terminalBytes": terminal_bytes,
        "results": results,
        "repeated": repeated,
    })
}

/// ts: argument-only chunks checkpoint on the tenth update; visible changes and terminals report immediately
#[test]
fn argument_only_chunks_checkpoint_on_the_tenth_update_visible_changes_and_terminals_report_immediately() {
    let mut tracker = AcpToolCallTracker::new();
    let first = tracker.merge(&ToolCallUpdate {
        tool_call_id: "stream".into(),
        title: Some("Edit".into()),
        kind: Some(ToolKind::Edit),
        status: Some(ToolCallStatus::InProgress),
        ..Default::default()
    });
    assert!(should_report_tool_update(None, &first, Some(ToolCallStatus::InProgress), 0));
    let mut previous = first;
    for chunk in 1..=10 {
        let next = tracker.merge(&ToolCallUpdate {
            tool_call_id: "stream".into(),
            raw_input: Some(json!({ "chunk": chunk })),
            content: Some(vec![ToolCallContent::Diff {
                path: format!("{ROOT}/a.ts"),
                old_text: Some(String::new()),
                new_text: "x".repeat(chunk),
            }]),
            ..Default::default()
        });
        assert_eq!(should_report_tool_update(Some(&previous), &next, None, chunk - 1), chunk == 10);
        previous = next;
    }

    let changes = vec![
        ToolCallUpdate {
            tool_call_id: "stream".into(),
            title: Some("Writing another file".into()),
            ..Default::default()
        },
        ToolCallUpdate { tool_call_id: "stream".into(), status: Some(ToolCallStatus::Pending), ..Default::default() },
        ToolCallUpdate {
            tool_call_id: "stream".into(),
            status: Some(ToolCallStatus::InProgress),
            ..Default::default()
        },
        ToolCallUpdate {
            tool_call_id: "stream".into(),
            content: Some(vec![ToolCallContent::Content { content: ContentBlock::Text { text: "output".into() } }]),
            ..Default::default()
        },
        ToolCallUpdate {
            tool_call_id: "stream".into(),
            raw_output: Some(json!({ "result": "first output" })),
            ..Default::default()
        },
        ToolCallUpdate {
            tool_call_id: "stream".into(),
            raw_output: Some(json!({ "result": "second output" })),
            ..Default::default()
        },
        ToolCallUpdate { tool_call_id: "stream".into(), detail: Some(json!("Progress")), ..Default::default() },
    ];
    for change in changes {
        let next = tracker.merge(&change);
        assert!(should_report_tool_update(Some(&previous), &next, None, 0));
        previous = next;
        let repeat = tracker.merge(&change);
        assert!(!should_report_tool_update(Some(&previous), &repeat, None, 0));
        previous = repeat;
    }

    for status in [ToolCallStatus::Completed, ToolCallStatus::Failed] {
        let next = tracker.merge(&ToolCallUpdate {
            tool_call_id: "stream".into(),
            status: Some(status),
            ..Default::default()
        });
        assert!(should_report_tool_update(Some(&previous), &next, Some(status), 1));
        assert!(should_report_tool_update(Some(&next), &next, Some(status), 1));
        previous = next;
    }
}

/// ts: an unprojected diff survives completion without content and replaces cached line counts
#[test]
fn an_unprojected_diff_survives_completion_without_content_and_replaces_cached_line_counts() {
    let mut tracker = AcpToolCallTracker::new();
    let diff = ToolCallContent::Diff {
        path: format!("{ROOT}/a.ts"),
        old_text: Some("keep\nold\n".into()),
        new_text: "keep\nnew\n".into(),
    };
    let first = tracker.apply(&ToolCallUpdate {
        tool_call_id: "stream".into(),
        title: Some("Edit".into()),
        kind: Some(ToolKind::Edit),
        status: Some(ToolCallStatus::InProgress),
        content: Some(vec![diff.clone()]),
        ..Default::default()
    });
    assert_eq!(first.line_changes, Some(LineChanges { additions: 1, deletions: 1 }));

    let unchanged = tracker.apply(&ToolCallUpdate {
        tool_call_id: "stream".into(),
        content: Some(vec![diff, ToolCallContent::Content { content: ContentBlock::Text { text: "working".into() } }]),
        ..Default::default()
    });
    assert_eq!(unchanged.line_changes, Some(LineChanges { additions: 1, deletions: 1 }));

    tracker.merge(&ToolCallUpdate {
        tool_call_id: "stream".into(),
        content: Some(vec![ToolCallContent::Diff {
            path: format!("{ROOT}/a.ts"),
            old_text: Some("keep\nold\n".into()),
            new_text: "keep\nnew\nextra\n".into(),
        }]),
        ..Default::default()
    });
    tracker.apply(&ToolCallUpdate {
        tool_call_id: "stream".into(),
        content: Some(vec![ToolCallContent::Content { content: ContentBlock::Text { text: "done writing".into() } }]),
        ..Default::default()
    });
    let completed = tracker.apply(&ToolCallUpdate {
        tool_call_id: "stream".into(),
        status: Some(ToolCallStatus::Completed),
        ..Default::default()
    });
    assert_eq!(completed.status, AcpActivityStatus::Completed);
    assert_eq!(completed.line_changes, Some(LineChanges { additions: 2, deletions: 1 }));
}

/// ts: updates merge into one activity, keeping fields an update leaves out
#[test]
fn updates_merge_into_one_activity_keeping_fields_an_update_leaves_out() {
    let mut tracker = AcpToolCallTracker::new();
    tracker.apply(&ToolCallUpdate {
        tool_call_id: "1".into(),
        title: Some("Edit file".into()),
        kind: Some(ToolKind::Edit),
        status: Some(ToolCallStatus::Pending),
        locations: Some(vec![ToolCallLocation { path: format!("{ROOT}/a.ts"), line: None }]),
        ..Default::default()
    });
    let updated = tracker.apply(&ToolCallUpdate {
        tool_call_id: "1".into(),
        status: Some(ToolCallStatus::Completed),
        content: Some(vec![ToolCallContent::Diff {
            path: format!("{ROOT}/a.ts"),
            old_text: Some("a\nb\n".into()),
            new_text: "a\nc\nd\n".into(),
        }]),
        ..Default::default()
    });
    assert_eq!(updated.kind, ToolKind::Edit);
    assert_eq!(updated.title, "Edit file");
    assert_eq!(updated.status, AcpActivityStatus::Completed);
    assert_eq!(updated.locations, vec![format!("{ROOT}/a.ts")]);
    assert_eq!(updated.line_changes, Some(LineChanges { additions: 2, deletions: 1 }));
    assert!(!updated.created);
}

/// ts: a diff without previous text is a new file
#[test]
fn a_diff_without_previous_text_is_a_new_file() {
    let mut tracker = AcpToolCallTracker::new();
    let act = tracker.apply(&ToolCallUpdate {
        tool_call_id: "2".into(),
        title: Some("Create".into()),
        kind: Some(ToolKind::Edit),
        content: Some(vec![ToolCallContent::Diff {
            path: format!("{ROOT}/new.ts"),
            old_text: None,
            new_text: "x\n".into(),
        }]),
        ..Default::default()
    });
    assert_eq!(timeline_step_for(&act, &[AcpRoot::from(ROOT)]).unwrap().tool_name, "write_file");
}

/// ts: timeline steps use workspace-relative targets and never expose raw commands
#[test]
fn timeline_steps_use_workspace_relative_targets_and_never_expose_raw_commands() {
    let mut tracker = AcpToolCallTracker::new();
    let command = tracker.apply(&ToolCallUpdate {
        tool_call_id: "3".into(),
        title: Some("rm -rf / --no-preserve-root".into()),
        kind: Some(ToolKind::Execute),
        ..Default::default()
    });
    let step = timeline_step_for(&command, &[AcpRoot::from(ROOT)]).unwrap();
    assert_eq!(step.tool_name, "run_command");
    let args_val = Value::Object(step.args.clone());
    let desc = safe_tool_descriptor(&step.tool_name, Some(&args_val));
    assert_eq!(desc.label, "Run command");
    assert_eq!(desc.detail.as_deref(), Some("a command"));
    assert!(!serde_json::to_string(&args_val).unwrap().contains("rm -rf"));

    let read = tracker.apply(&ToolCallUpdate {
        tool_call_id: "4".into(),
        title: Some("Read".into()),
        kind: Some(ToolKind::Read),
        locations: Some(vec![ToolCallLocation { path: format!("{ROOT}/src/a.ts"), line: None }]),
        ..Default::default()
    });
    let read_step = timeline_step_for(&read, &[AcpRoot::from(ROOT)]).unwrap();
    let read_args = Value::Object(read_step.args);
    let read_desc = safe_tool_descriptor(&read_step.tool_name, Some(&read_args));
    assert_eq!(read_desc.label, "Read file");
    assert_eq!(read_desc.target.as_deref(), Some("src/a.ts"));

    let outside = tracker.apply(&ToolCallUpdate {
        tool_call_id: "5".into(),
        title: Some("Read".into()),
        kind: Some(ToolKind::Read),
        locations: Some(vec![ToolCallLocation { path: "/etc/passwd".into(), line: None }]),
        ..Default::default()
    });
    assert!(timeline_step_for(&outside, &[AcpRoot::from(ROOT)]).unwrap().args.is_empty());
}

/// ts: thinking and mode switches produce no timeline row
#[test]
fn thinking_and_mode_switches_produce_no_timeline_row() {
    let mut tracker = AcpToolCallTracker::new();
    let think = tracker.apply(&ToolCallUpdate {
        tool_call_id: "6".into(),
        title: Some("t".into()),
        kind: Some(ToolKind::Think),
        ..Default::default()
    });
    let sw = tracker.apply(&ToolCallUpdate {
        tool_call_id: "7".into(),
        title: Some("m".into()),
        kind: Some(ToolKind::SwitchMode),
        ..Default::default()
    });
    assert_eq!(timeline_step_for(&think, &[AcpRoot::from(ROOT)]), None);
    assert_eq!(timeline_step_for(&sw, &[AcpRoot::from(ROOT)]), None);
}

/// ts: titles are single-line and bounded
#[test]
fn titles_are_single_line_and_bounded() {
    let mut tracker = AcpToolCallTracker::new();
    let title = format!("line one\nline two\x07{}", "x".repeat(500));
    let act = tracker.apply(&ToolCallUpdate { tool_call_id: "8".into(), title: Some(title), ..Default::default() });
    assert!(!act.title.contains('\n') && !act.title.contains('\x07'));
    assert!(act.title.len() <= 240);
}

/// ts: relative display paths stay inside the roots
#[test]
fn relative_display_paths_stay_inside_the_roots() {
    assert_eq!(relative_display_path(&format!("{ROOT}/a/b.ts"), &[AcpRoot::from(ROOT)]).as_deref(), Some("a/b.ts"));
    assert_eq!(relative_display_path("/work/projectile/a.ts", &[AcpRoot::from(ROOT)]), None);
    assert_eq!(relative_display_path(ROOT, &[AcpRoot::from(ROOT)]), None);
}
