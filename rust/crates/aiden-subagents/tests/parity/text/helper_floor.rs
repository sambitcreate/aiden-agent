//! rust-only: main's filters are the floor of every text of a helper. What main hides of the generated texts of
//! `rust/tools/ts-fixtures/foundation/helper-floor.mjs` is shown nowhere here: not in a report, not in the saved
//! text, the activity and the text that streams.

use std::sync::{Arc, Mutex};

use aiden_json::Value;
use aiden_subagents::event_projector::{
    FinishSubagentRunInput, RegisterSubagentRunInput, SubagentEventProjector, SubagentEventProjectorOptions,
};
use aiden_subagents::safe_text::{
    is_safe_subagent_identifier, sanitize_subagent_snapshot_text, sanitize_subagent_text,
};
use aiden_subagents::wire::{SubagentRole, SubagentRunSnapshotV1, SubagentRunState};

struct Row {
    text: String,
    report: String,
    snapshot: String,
}

/// The parts of the invented values that no other word of the texts has, and the rows.
fn rows() -> (Vec<String>, Vec<Row>) {
    let fixture = aiden_testkit::repo_file("rust/parity/fixtures/foundation/helper-floor.json");
    let fixture = aiden_json::parse(&fixture).unwrap();
    let list = |field: &str| fixture.get(field).and_then(Value::as_array).unwrap();
    let values = list("values").iter().map(|value| value.as_str().unwrap());
    let parts = values.flat_map(str::split_whitespace).flat_map(pieces).collect();
    let rows = list("rows").iter().map(|row| {
        let text = |field: &str| row.get(field).and_then(Value::as_str).map(str::to_owned);
        let input = text("text").unwrap();
        // A filter that changes nothing is left out.
        let shown = |field: &str| text(field).unwrap_or_else(|| input.clone());
        Row { report: shown("report"), snapshot: shown("snapshot"), text: input }
    });
    (parts, rows.collect())
}

/// The word, and its parts of five characters: half a value is a leak too.
fn pieces(word: &str) -> Vec<String> {
    let parts = (0..word.len().saturating_sub(4)).step_by(3).map(|at| word[at..at + 5].to_owned());
    parts.chain([word.to_owned()]).filter(|part| part.len() > 3).collect()
}

/// The parts that `shown` has more often than main's text.
fn leaks<'p>(parts: &'p [String], shown: &str, main: &str) -> Vec<&'p String> {
    parts.iter().filter(|part| shown.matches(part.as_str()).count() > main.matches(part.as_str()).count()).collect()
}

#[test]
fn nothing_is_shown_that_main_hides() {
    let (parts, rows) = rows();
    assert!(rows.len() > 1_900 && parts.len() > 30);
    let (mut found, mut hidden) = (Vec::new(), 0);
    for row in &rows {
        for (surface, shown, main) in [
            ("report", sanitize_subagent_text(&row.text), &row.report),
            ("saved", sanitize_subagent_snapshot_text(&row.text), &row.snapshot),
        ] {
            hidden += usize::from(!leaks(&parts, &row.text, main).is_empty());
            let leaks = leaks(&parts, &shown, main);
            if !leaks.is_empty() {
                found.push(format!("[{surface}] {leaks:?} {:?}\n  main {main:?}\n  here {shown:?}", row.text));
            }
        }
    }
    assert!(hidden > 1_500, "{hidden}");
    assert!(found.is_empty(), "{}\n{}", found.len(), found.join("\n"));
}

/// Every filter runs on its own text again, and a store refuses a text that changes then.
#[test]
fn a_filtered_text_stays_as_it_is() {
    for Row { text, .. } in rows().1 {
        for filter in [sanitize_subagent_text, sanitize_subagent_snapshot_text] {
            let shown = filter(&text);
            assert_eq!(filter(&shown), shown, "{text:?}");
        }
    }
}

/// Names with marks of Markdown stay, also when main drops the marks: a store refuses a name that changes.
#[test]
fn names_with_marks_are_not_changed() {
    for text in ["mcp__mail__send_mail", "effect-mcp__mail__x", "Read __init__.py and **all** of src/main.rs."] {
        assert_eq!(sanitize_subagent_text(text), text);
        assert_eq!(sanitize_subagent_snapshot_text(text), text);
        assert!(!text.contains(' ') == is_safe_subagent_identifier(text), "{text}");
    }
}

type Published = Arc<Mutex<Vec<SubagentRunSnapshotV1>>>;

fn projector() -> (SubagentEventProjector, Published) {
    let published = Published::default();
    let sink = Arc::clone(&published);
    let projector = SubagentEventProjector::new(SubagentEventProjectorOptions {
        generation_id: "gen-floor".to_owned(),
        chat_id: "chat-floor".to_owned(),
        workspace_id: "ws-floor".to_owned(),
        persist: None,
        publish: Some(Arc::new(move |list| sink.lock().unwrap().extend(list))),
        publish_context_usage: None,
        now: Some(Arc::new(|| 50)),
    });
    projector
        .register(RegisterSubagentRunInput {
            run_id: "run-floor".to_owned(),
            group_id: "gen-floor:group-1".to_owned(),
            generation_id: "gen-floor".to_owned(),
            child_id: "child-run-floor".to_owned(),
            chat_id: "chat-floor".to_owned(),
            workspace_id: "ws-floor".to_owned(),
            role: SubagentRole::Reviewer,
            label: "Read the log".to_owned(),
            task: "Read it".to_owned(),
            model_id: "model-floor".to_owned(),
            model_selection_source: None,
            context_window: None,
        })
        .unwrap();
    projector.mark_running("run-floor");
    (projector, published)
}

/// Every text that the person sees of a run and that is saved of it.
fn projected(text: &str, deltas: &[&str]) -> Vec<String> {
    let (projector, published) = projector();
    for delta in deltas {
        projector.record_text_delta("run-floor", delta);
    }
    projector.finish(FinishSubagentRunInput {
        run_id: "run-floor".to_owned(),
        state: SubagentRunState::Completed,
        report: Some(text.to_owned()),
        error: None,
        warnings: Vec::new(),
        turns: None,
        tools: None,
        tokens: None,
        report_truncated: false,
    });
    published.lock().unwrap().extend(projector.snapshots());
    let published = published.lock().unwrap();
    let texts = published.iter().flat_map(|run| [&run.latest_text, &run.terminal_markdown, &run.activity]);
    let mut texts: Vec<String> = texts.flatten().cloned().collect();
    texts.sort();
    texts.dedup();
    texts
}

/// The same for all that a run shows and saves, while it streams and when it ends.
#[test]
fn a_run_shows_nothing_that_main_hides() {
    let (parts, rows) = rows();
    let mut found = Vec::new();
    for row in &rows {
        let half = row.text.floor_char_boundary(row.text.len() / 2);
        for shown in projected(&row.text, &[&row.text[..half], &row.text[half..]]) {
            let leaks = leaks(&parts, &shown, &row.snapshot);
            if !leaks.is_empty() {
                found.push(format!("{leaks:?} {:?}\n  main {:?}\n  here {shown:?}", row.text, row.snapshot));
            }
        }
    }
    assert!(found.is_empty(), "{}\n{}", found.len(), found.join("\n"));
}
