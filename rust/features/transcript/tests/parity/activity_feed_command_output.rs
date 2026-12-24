//! Behavioral tests for `UI-20` (`#1157`) live command output in `ActivityFeed`.

use aiden_feature_transcript::TranscriptHost;
use aiden_feature_transcript::activity_feed::{self, FeedModel};
use aiden_feature_transcript::command_output_panel;
use aiden_feature_transcript::fakes::FakeHost;
use aiden_protocol::GenerationTimeline;
use aiden_rune_test::Harness;
use aiden_shared::command_output::{CommandOutputStatus, CommandOutputViewState};
use aiden_transcript_core::work_details::WorkDetailsMode;
use rune::{Cx, El};
use serde_json::json;

use crate::support::{timeline_of, tool};

struct Feed {
    host: FakeHost,
    timeline: GenerationTimeline,
}

aiden_feature_transcript::delegate_transcript_host!(Feed, host);

fn view(s: &Feed, _: &mut Cx<Feed>) -> El {
    let choice = s.host.ui.activity_choice.get("feed").copied();
    let m = FeedModel::new(Some(&s.timeline), WorkDetailsMode::Verbose, true, choice).expect("feed");
    rune::col().w(700.0).child(activity_feed::view_with_host::<Feed>("feed", &m, false, s, &s.host.markdown_theme()))
}

fn mount(host: FakeHost, t: GenerationTimeline) -> Harness<Feed> {
    Harness::mount(Feed { host, timeline: t }, view, (800.0, 1200.0), false)
}

fn visible_text(h: &Harness<Feed>) -> String {
    h.elements()
        .into_iter()
        .filter(|e| !e.exiting)
        .flat_map(|e| [e.label.clone(), e.text.clone()])
        .flatten()
        .collect::<Vec<_>>()
        .join("\n")
}

/// rust-only: `run_command` rows start collapsed with an output toggle only for valid `call-N` ids,
/// while non-shell tool rows never show an output toggle.
#[test]
fn run_command_rows_stay_collapsed_with_toggle_for_valid_call_ids_only() {
    let t = timeline_of(
        "running",
        vec![
            tool(1, "run_command", "running", json!({ "target": "echo hi" })),
            tool(2, "read_file", "completed", json!({ "target": "README.md" })),
        ],
    );
    let h = mount(FakeHost::default(), t);
    let toggles: Vec<_> = h
        .elements()
        .into_iter()
        .filter(|e| e.label.as_deref() == Some("Show command output"))
        .collect();
    assert_eq!(toggles.len(), 1, "only run_command should render Show command output");
    assert!(!visible_text(&h).contains("No output yet."), "output panel must start collapsed");
}

/// rust-only: expanding a `run_command` row subscribes on demand, renders live output and truncated
/// notice, and unsubscribes when collapsed.
#[test]
fn expanding_run_command_row_subscribes_renders_output_and_unsubscribes_on_collapse() {
    let mut host = FakeHost::default();
    host.set_command_output(
        "gen-1",
        "call-1",
        CommandOutputViewState {
            text: "hello from shell\n".into(),
            truncated: true,
            finished: false,
            status: CommandOutputStatus::Live,
            loaded: true,
        },
    );
    let t = timeline_of("running", vec![tool(1, "run_command", "running", json!({ "target": "echo hi" }))]);
    let mut h = mount(host, t);
    let toggle = command_output_panel::toggle_key("feed", "tool-1");
    h.click(&toggle);
    h.settle();

    assert_eq!(h.state().host.command_output_subscribes, vec![("gen-1".to_owned(), "call-1".to_owned())]);
    let text = visible_text(&h);
    assert!(text.contains("Showing latest output (truncated)"), "{text}");
    assert!(text.contains("hello from shell"), "{text}");

    h.click(&toggle);
    h.settle();
    assert_eq!(h.state().host.command_output_unsubscribes, vec![("gen-1".to_owned(), "call-1".to_owned())]);
    assert!(!visible_text(&h).contains("hello from shell"));
}

/// rust-only: expanded output panel distinguishes live-empty, finished-empty, evicted, and
/// unavailable states with exact copy.
#[test]
fn command_output_panel_distinguishes_live_finished_evicted_and_unavailable_states() {
    for (status, finished, expected) in [
        (CommandOutputStatus::Live, false, "No output yet."),
        (CommandOutputStatus::Finished, true, "Command finished with no output."),
        (CommandOutputStatus::Evicted, true, "Command output is no longer buffered."),
        (CommandOutputStatus::Unavailable, true, "Output is no longer available."),
    ] {
        let mut host = FakeHost::default();
        host.set_command_output(
            "gen-1",
            "call-1",
            CommandOutputViewState { text: String::new(), truncated: false, finished, status, loaded: true },
        );
        let t = timeline_of("completed", vec![tool(1, "run_command", "completed", json!({}))]);
        let mut h = mount(host, t);
        h.click(&command_output_panel::toggle_key("feed", "tool-1"));
        h.settle();
        let text = visible_text(&h);
        assert!(text.contains(expected), "status {status:?}: expected {expected:?} in:\n{text}");
        if status == CommandOutputStatus::Evicted {
            assert!(text.contains("Live output buffer was evicted."), "{text}");
        }
    }
}
