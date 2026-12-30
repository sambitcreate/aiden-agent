//! The rows of the helpers' list with long words, each state and the usage line.

use super::*;

/// A long task is cut before the status and the status before the row's edge; the status has its
/// state's colour, and a finished run says what it used (`RosterNode`, subagent-roster.tsx:145-216).
#[test]
fn a_long_task_ends_before_the_status_which_ends_in_the_row() {
    let long = "Review the renderer integration, then compare every caller with the new behaviour. ".repeat(3);
    let long = long[..240].trim_end();
    let usage = json!({ "inputTokens": 18_000, "outputTokens": 2_400, "cacheReadTokens": 42_000,
        "cacheWriteTokens": 0, "turns": 2 });
    let ended = |id: &str, state: &str| {
        view(v2_run(json!({
            "runId": id, "childId": format!("child-{id}"), "label": long[..60], "taskPreview": long,
            "state": state, "finishedAt": 2_000, "usage": usage,
        })))
    };
    let active = view(v2_run(json!({ "runId": "active", "childId": "child-active", "taskPreview": long })));
    let mut h = mount_panel(panel_host(vec![active, ended("failed", "failed"), ended("late", "timed_out")], "active"));
    h.settle();
    let span = |h: &Harness<Panel>, key: String| {
        let rect = h.by_key(&key).unwrap_or_else(|| panic!("{key}")).info.rect;
        (rect[0], rect[0] + rect[2])
    };
    for (id, words) in [("active", "Running"), ("failed", "Failed"), ("late", "Failed")] {
        let state = h.by_key(&format!("subagent-state-{id}")).expect("the status");
        assert_eq!(state.info.text.as_deref(), Some(words));
        let (task, state) = (span(&h, format!("subagent-task-{id}")), span(&h, format!("subagent-state-{id}")));
        let row = span(&h, roster_row_key(id));
        assert!(task.1 - task.0 > 100.0 && task.1 <= state.0, "{id}: {task:?} runs into {state:?}");
        assert!(state.1 <= row.1, "{id}: {state:?} leaves {row:?}");
    }
    // Words wider than their line are cut with "…"; the rows hold no line that runs on.
    for part in h.elements().iter().filter(|e| e.path.contains("subagent-roster-row-") && e.text.is_some()) {
        let fits = part.text_size.is_none_or(|[wide, _]| wide <= part.rect[2] + 0.5);
        assert!(part.truncate || fits, "{:?} {:?} of {:?}", part.path, part.text_size, part.rect);
    }
    let pal = Pal::fallback(Scheme::Light);
    for (id, ink) in [("active", pal.text3), ("failed", pal.support[0].fill), ("late", pal.support[2].fill)] {
        let state = h.by_key(&format!("subagent-state-{id}")).expect("the status");
        assert_eq!(state.info.text_color, Some(ink), "{id}");
    }
    let line = h.by_key("subagent-usage-failed").and_then(|node| node.info.text.clone());
    assert_eq!(line.as_deref(), Some("62k tokens · 70% cached"));
    assert!(h.by_key("subagent-usage-active").is_none(), "a run without numbers shows none");
}
