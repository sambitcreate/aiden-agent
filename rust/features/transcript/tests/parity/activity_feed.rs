//! port-of: renderer/components/activity-feed.test.tsx

mod command_output;
mod files;

use aiden_feature_transcript::TranscriptHost;
use aiden_feature_transcript::activity_feed::{self, FeedHeader, FeedModel};
use aiden_feature_transcript::fakes::FakeHost;
use aiden_protocol::GenerationTimeline;
use aiden_rune_test::Harness;
use aiden_transcript_core::work_details::WorkDetailsMode;
use rune::{Cx, El};
use serde_json::{Value, json};

use crate::support::{timeline_of, tool};

struct Feed {
    host: FakeHost,
    timeline: GenerationTimeline,
}

aiden_feature_transcript::delegate_transcript_host!(Feed, host);

fn model(t: &GenerationTimeline, choice: Option<bool>) -> Option<FeedModel> {
    FeedModel::new(Some(t), WorkDetailsMode::Standard, false, choice)
}

fn view(s: &Feed, _: &mut Cx<Feed>) -> El {
    let choice = s.host.ui.activity_choice.get("feed").copied();
    let m = model(&s.timeline, choice).expect("feed");
    rune::col().w(700.0).child(activity_feed::view::<Feed>("feed", &m, false, &s.host.markdown_theme()))
}

fn mount(t: GenerationTimeline) -> Harness<Feed> {
    Harness::mount(Feed { host: FakeHost::default(), timeline: t }, view, (800.0, 1200.0), false)
}

/// Everything the feed shows or names, in order (the TS tests read the markup).
fn markup(h: &Harness<Feed>) -> String {
    h.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .flat_map(|e| [e.label.clone(), e.text.clone(), e.key.clone().map(|k| format!("[{k}]"))])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

fn ticker_rows(m: &FeedModel) -> Vec<String> {
    match &m.header {
        FeedHeader::Ticker { rows, .. } => rows.iter().map(|r| r.text()).collect(),
        FeedHeader::Summary { .. } => Vec::new(),
    }
}

fn repeat(tool_name: &str, count: u32, from: u32) -> Vec<Value> {
    (0..count).map(|i| tool(from + i, tool_name, "completed", json!({}))).collect()
}

/// ts: a live turn shows a three-row ticker with the newest line last
#[test]
fn a_live_turn_shows_a_three_row_ticker() {
    let t = timeline_of(
        "running",
        vec![
            tool(0, "read_file", "completed", json!({ "target": "package.json" })),
            tool(1, "grep", "completed", json!({ "detail": "export", "target": "services" })),
            tool(2, "list_dir", "completed", json!({ "target": "renderer" })),
            tool(3, "run_command", "running", json!({ "detail": "Count tests in the workspace" })),
        ],
        json!({}),
    );
    let m = model(&t, None).expect("feed");
    let rows = ticker_rows(&m);
    assert_eq!(rows.len(), 3);
    assert!(!rows.iter().any(|r| r.contains("package.json")));
    assert!(
        rows[0].starts_with("Grepped") && rows[1].starts_with("Listed") && rows[2].starts_with("Running"),
        "{rows:?}"
    );
    let FeedHeader::Ticker { masked, announce, live, .. } = &m.header else { panic!("ticker") };
    assert!(*masked && *live);
    assert_eq!(announce, "Running Count tests in the workspace");
    let h = mount(t);
    let window = h.by_key("feed-window").expect("window");
    assert_eq!(window.info.role, "status", "the window is a polite live region");
    assert_eq!(window.info.label.as_deref(), Some("Running Count tests in the workspace"));
    assert!(h.by_key("feed-row-tool-4-sheen").is_some(), "the running row's band sweeps");
    assert!(h.by_key("feed-row-tool-3-sheen").is_none(), "a finished row stays still");
}

/// ts: a call whose arguments are still streaming announces a preparing stage
#[test]
fn a_call_still_streaming_its_arguments_announces_preparing() {
    let t = timeline_of(
        "running",
        vec![
            tool(0, "read_file", "completed", json!({ "target": "package.json" })),
            tool(1, "edit_file", "pending", json!({ "label": "Edit file", "target": "src/app.ts" })),
        ],
        json!({}),
    );
    let m = model(&t, None).expect("feed");
    let FeedHeader::Ticker { announce, rows, .. } = &m.header else { panic!("ticker") };
    assert_eq!(announce, "Preparing Edit file");
    assert!(
        !rows.iter().any(|r| r.text().contains("Editing")),
        "the path is not claimed as edited before the call runs"
    );
    assert!(rows.last().is_some_and(|r| r.line.preparing && r.active), "the preparing row shimmers");
}

/// ts: a short run leaves the mask off so the first line is fully legible
#[test]
fn a_short_run_leaves_the_mask_off() {
    let m = model(&timeline_of("running", vec![tool(0, "read_file", "running", json!({}))], json!({})), None)
        .expect("feed");
    assert!(matches!(m.header, FeedHeader::Ticker { masked: false, .. }));
}

/// ts: a settled turn collapses to one deterministic summary
#[test]
fn a_settled_turn_collapses_to_one_summary() {
    let mut steps = repeat("read_file", 8, 0);
    steps.extend(repeat("grep", 3, 8));
    steps.extend(repeat("glob", 1, 11));
    steps.extend(repeat("run_command", 1, 12));
    let t = timeline_of("completed", steps, json!({}));
    let m = model(&t, None).expect("feed");
    assert!(
        matches!(&m.header, FeedHeader::Summary { text: Some(s), .. } if s == "Explored 8 files, 4 searches, ran 1 command")
    );
    assert_eq!(m.trail.len(), 13);
    let mut h = mount(t);
    assert!(h.by_key("feed-window").is_none());
    h.click("feed-header");
    assert_eq!(h.all_by_role("listitem").len(), 13);
}

/// ts: the trail is a flat list, never a nested disclosure
#[test]
fn the_trail_is_a_flat_list() {
    let t = timeline_of(
        "completed",
        vec![
            tool(0, "read_file", "completed", json!({ "target": "package.json" })),
            json!({ "id": "think-1", "order": 1, "kind": "thinking", "startedAt": 1, "updatedAt": 2, "finishedAt": 2, "durationMs": 4000 }),
            tool(2, "grep", "completed", json!({ "detail": "export", "target": "services" })),
        ],
        json!({}),
    );
    let mut h = mount(t);
    h.click("feed-header");
    let disclosures = h
        .tree()
        .as_array()
        .into_iter()
        .flatten()
        .filter(|n| n["states"].as_array().is_some_and(|s| s.iter().any(|v| v == "expanded")))
        .count();
    assert_eq!(disclosures, 1, "one disclosure");
    let items: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.key.as_deref().is_some_and(|k| k.starts_with("feed-trail-") && k.ends_with("-text")))
        .filter_map(|e| e.text)
        .collect();
    assert_eq!(items, ["Read package.json", "Thought for 4s", "Grepped export in services"]);
}

/// ts: completed file mutations show accessible inline line totals
#[test]
fn completed_file_mutations_show_accessible_line_totals() {
    let t = timeline_of(
        "completed",
        vec![
            tool(
                0,
                "edit_file",
                "completed",
                json!({ "target": "renderer/app.tsx", "lineChanges": { "additions": 1240, "deletions": 17 } }),
            ),
            tool(
                1,
                "write_file",
                "completed",
                json!({ "target": "empty.ts", "lineChanges": { "additions": 0, "deletions": 0 } }),
            ),
        ],
        json!({}),
    );
    let mut h = mount(t);
    h.click("feed-header");
    let groups: Vec<String> = h.all_by_role("group").into_iter().filter_map(|n| n.info.label).collect();
    assert_eq!(groups, ["1240 additions, 17 deletions"]);
    let text = markup(&h);
    assert!(text.contains("+1.2k") && text.contains("−17"), "{text}");
}

/// ts: failed work is counted for review and states why
#[test]
fn failed_work_is_counted_and_states_why() {
    let t = timeline_of(
        "completed",
        vec![tool(0, "read_file", "completed", json!({})), tool(1, "run_command", "cancelled", json!({}))],
        json!({ "claimCheck": { "kind": "unverified_success", "stepIds": ["tool-2"] } }),
    );
    let text = markup(&mount(t));
    assert!(text.contains("1 issue"), "{text}");
    assert!(text.contains("run_command cancelled"));
    assert!(text.contains("Success not verified"));
}

/// ts: a compaction the person stopped reads stopped, not as an issue
#[test]
fn a_stopped_compaction_reads_stopped() {
    let t = timeline_of(
        "cancelled",
        vec![tool(0, "compact_context", "cancelled", json!({ "label": "Compact context", "stoppedByUser": true }))],
        json!({ "cancellationOrigin": "user_stop" }),
    );
    let m = model(&t, None).expect("feed");
    assert_eq!(m.issues, 0);
    assert!(!m.open, "no disclosure is forced open to show it");
    let text = markup(&mount(t));
    assert!(text.contains("Compact context stopped"), "{text}");
    assert!(!text.contains("cancelled") && !text.contains("issue"));
}

/// ts: a stopped call among other work leaves the trail closed
#[test]
fn a_stopped_call_among_other_work_leaves_the_trail_closed() {
    let t = timeline_of(
        "cancelled",
        vec![
            tool(0, "read_file", "completed", json!({ "target": "package.json" })),
            tool(1, "run_command", "cancelled", json!({ "label": "Run command", "stoppedByUser": true })),
        ],
        json!({ "cancellationOrigin": "user_stop" }),
    );
    let m = model(&t, None).expect("feed");
    assert!(!m.open && m.disclosure);
    assert_eq!(m.issues, 0);
    assert!(m.trail.iter().any(|l| l.text() == "Run command stopped"));
}

/// ts: cancellations the person did not ask for, and failures, are still flagged
#[test]
fn unrequested_cancellations_and_failures_are_flagged() {
    let cases = [
        (
            "compact_context cancelled",
            timeline_of(
                "cancelled",
                vec![tool(0, "compact_context", "cancelled", json!({}))],
                json!({ "cancellationOrigin": "application_shutdown" }),
            ),
        ),
        (
            "compact_context cancelled",
            timeline_of("cancelled", vec![tool(0, "compact_context", "cancelled", json!({}))], json!({})),
        ),
        (
            "compact_context failed",
            timeline_of(
                "cancelled",
                vec![tool(0, "compact_context", "failed", json!({}))],
                json!({ "cancellationOrigin": "user_stop" }),
            ),
        ),
        (
            "compact_context cancelled",
            timeline_of(
                "cancelled",
                vec![tool(0, "compact_context", "cancelled", json!({}))],
                json!({ "cancellationOrigin": "user_stop" }),
            ),
        ),
    ];
    for (line, t) in cases {
        let m = model(&t, None).expect("feed");
        assert_eq!(m.issues, 1, "{line}");
        assert!(m.open, "{line}");
        assert!(markup(&mount(t)).contains(line), "{line}");
    }
}

/// ts: a stopped call that a claim check names stays an issue
#[test]
fn a_stopped_call_a_claim_check_names_stays_an_issue() {
    let t = timeline_of(
        "cancelled",
        vec![
            tool(0, "read_file", "completed", json!({})),
            tool(1, "run_command", "cancelled", json!({ "stoppedByUser": true })),
        ],
        json!({ "cancellationOrigin": "user_stop", "claimCheck": { "kind": "unverified_success", "stepIds": ["tool-2"] } }),
    );
    let text = markup(&mount(t));
    assert!(text.contains("1 issue") && text.contains("run_command cancelled"), "{text}");
}

/// ts: a compact-only trail is one line, not a second Compacted context disclosure
#[test]
fn a_compact_only_trail_is_one_line() {
    let t = timeline_of(
        "completed",
        vec![tool(0, "compact_context", "completed", json!({ "detail": "LLM · 10.6s · ~37153 → 14440 tokens" }))],
        json!({}),
    );
    let m = model(&t, None).expect("feed");
    assert!(!m.disclosure);
    let h = mount(t);
    let text = markup(&h);
    assert_eq!(text.matches("Compacted context").count(), 1, "{text}");
    assert!(text.contains("LLM · 10.6s · ~37153 → 14440 tokens"));
    assert!(h.all_by_role("listitem").is_empty());
    assert!(h.by_role("button", "").is_none());
}

/// ts: compaction among other work still expands into the trail
#[test]
fn compaction_among_other_work_expands_into_the_trail() {
    let t = timeline_of(
        "completed",
        vec![
            tool(0, "read_file", "completed", json!({ "target": "package.json" })),
            tool(1, "compact_context", "completed", json!({ "detail": "LLM · 1.0s · ~100 → 40 tokens" })),
        ],
        json!({}),
    );
    let m = model(&t, None).expect("feed");
    assert!(m.disclosure);
    assert!(
        matches!(&m.header, FeedHeader::Summary { text: Some(s), .. } if s == "Explored 1 file, compacted context")
    );
    assert!(m.trail.iter().any(|l| l.text() == "Compacted context LLM · 1.0s · ~100 → 40 tokens"));
}

/// ts: a failed compact-only trail stays expandable without repeating the summary line
#[test]
fn a_failed_compact_only_trail_stays_expandable() {
    let t = timeline_of("completed", vec![tool(0, "compact_context", "failed", json!({}))], json!({}));
    let m = model(&t, None).expect("feed");
    assert!(m.disclosure && m.open);
    let text = markup(&mount(t));
    assert!(text.contains("Compacted context"), "{text}");
    assert_eq!(text.matches("compact_context failed").count(), 1, "{text}");
}

/// ts: repeated compactions keep every run's metrics in the trail
#[test]
fn repeated_compactions_keep_every_runs_metrics() {
    let t = timeline_of(
        "completed",
        vec![
            tool(0, "compact_context", "completed", json!({ "detail": "LLM · 10.6s · ~37153 → 14440 tokens" })),
            tool(1, "compact_context", "completed", json!({ "detail": "pi-vcc · 0.4s · ~25900 → 6758 tokens" })),
        ],
        json!({}),
    );
    let mut h = mount(t);
    h.click("feed-header");
    assert_eq!(h.all_by_role("listitem").len(), 2);
    let text = markup(&h);
    assert!(
        text.contains("LLM · 10.6s · ~37153 → 14440 tokens") && text.contains("pi-vcc · 0.4s · ~25900 → 6758 tokens")
    );
}

/// ts: a claim check on a lone compaction keeps one Compacted context line
#[test]
fn a_claim_check_on_a_lone_compaction_keeps_one_line() {
    let t = timeline_of(
        "completed",
        vec![tool(0, "compact_context", "completed", json!({ "detail": "LLM · 1.0s · ~100 → 40 tokens" }))],
        json!({ "claimCheck": { "kind": "unverified_success", "stepIds": ["tool-1"] } }),
    );
    let h = mount(t);
    let visible_text =
        h.elements().into_iter().filter(|e| !e.exiting).filter_map(|e| e.text).collect::<Vec<_>>().join("\n");
    assert_eq!(visible_text.matches("Compacted context").count(), 1, "{visible_text}");
    let text = markup(&h);
    assert!(text.contains("LLM · 1.0s · ~100 → 40 tokens") && text.contains("Success not verified"));
    assert!(h.all_by_role("listitem").is_empty());
}

/// ts: an empty timeline renders nothing at all
#[test]
fn an_empty_timeline_renders_nothing() {
    assert!(model(&timeline_of("running", vec![], json!({})), None).is_none());
    assert!(FeedModel::new(None, WorkDetailsMode::Standard, false, None).is_none());
}

/// ts: successful produced files render explicit host provenance
#[test]
fn produced_files_render_host_provenance() {
    let t = timeline_of(
        "completed",
        vec![tool(
            0,
            "write_file",
            "completed",
            json!({ "producedFile": { "relativePath": "out/report.txt", "operation": "written", "bytes": 12 } }),
        )],
        json!({}),
    );
    let mut h = mount(t);
    h.click("feed-header");
    let pill = h
        .elements()
        .into_iter()
        .find(|e| e.text.as_deref().is_some_and(|t| t.starts_with("File written")))
        .expect("pill");
    assert!(pill.text.as_deref().is_some_and(|t| t.contains("report.txt")));
    let help = h.a11y().to_string();
    assert!(help.contains("out/report.txt"), "the full path is the pill's hover title");
}
