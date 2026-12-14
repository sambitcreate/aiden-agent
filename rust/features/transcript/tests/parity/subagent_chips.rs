//! port-of: renderer/components/subagent-chips.test.tsx

use aiden_feature_transcript::fakes::FakeHost;
use aiden_feature_transcript::subagent_chips::{
    SubagentChipsProps, reveal_subagent_run, subagent_chip_key, subagent_group_toggle_key,
    subagent_run_transcript_target,
};
use aiden_subagents::wire::{SubagentMessageReferenceV1, SubagentRunSnapshot};
use aiden_transcript_core::subagent_view::{SubagentViewState, subagent_group_summary};
use serde_json::{Value, json};

use crate::support::{H, all_text, change, messages, mount};

fn run_v2(run_id: &str, generation_id: &str, extra: Value) -> SubagentRunSnapshot {
    let mut obj = json!({
        "version": 2,
        "runId": run_id,
        "groupId": "group-1",
        "generationId": generation_id,
        "childId": format!("child-{run_id}"),
        "chatId": "chat-1",
        "workspaceId": "workspace-1",
        "revision": 1,
        "role": "scout",
        "label": format!("Run {run_id}"),
        "taskPreview": "Look around",
        "state": "completed",
        "startedAt": 1_000,
        "updatedAt": 2_000,
        "finishedAt": 2_000,
        "modelId": "test-model",
        "turns": 1,
        "tools": 1,
        "tokens": 100,
        "warnings": [],
        "depth": 1,
        "execution": "foreground",
        "context": "fresh",
        "authorityRevision": 1,
    });
    if let (Some(base), Some(over)) = (obj.as_object_mut(), extra.as_object()) {
        for (k, v) in over {
            if v.is_null() {
                base.remove(k);
            } else {
                base.insert(k.clone(), v.clone());
            }
        }
    }
    serde_json::from_value(obj).unwrap()
}

fn saved_reference(generation_id: &str, items: Value) -> Value {
    let arr = items.as_array().unwrap();
    let run_ids: Vec<Value> = arr.iter().map(|i| i["runId"].clone()).collect();
    let completed = arr.iter().filter(|i| i["state"] == "completed").count();
    let failed = arr.iter().filter(|i| i["state"] == "failed").count();
    json!({
        "version": 1,
        "generationId": generation_id,
        "runIds": run_ids,
        "items": items,
        "total": arr.len(),
        "completed": completed,
        "failed": failed,
        "timedOut": 0,
        "interrupted": 0,
    })
}

fn mount_live(runs: Vec<SubagentRunSnapshot>, now_ms: f64) -> H {
    let mut host = FakeHost::new("chat-1", Vec::new());
    host.reduced = true;
    host.now = now_ms;
    host.snapshot.subagents_enabled = true;
    host.snapshot.live_subagents = runs;
    mount(host)
}

fn header_button(h: &H) -> rune::ElementInfo {
    h.elements()
        .into_iter()
        .find(|e| {
            !e.inert
                && !e.exiting
                && e.role == "button"
                && e.key.as_deref().is_some_and(|k| k.starts_with("subagent-group-toggle:"))
        })
        .expect("subagent group toggle button")
}

fn open_buttons(h: &H) -> Vec<rune::ElementInfo> {
    h.elements()
        .into_iter()
        .filter(|e| {
            !e.inert
                && !e.exiting
                && e.role == "button"
                && e.label.as_deref().is_some_and(|l| l.starts_with("Open Run"))
        })
        .collect()
}

/// Text drawn inside `node`'s rect (`element.textContent`).
fn text_within(h: &H, node: &rune::ElementInfo) -> String {
    let [nx, ny, nw, nh] = node.rect;
    h.elements()
        .into_iter()
        .filter(|e| {
            let [x, y, w, hh] = e.rect;
            !e.inert
                && !e.exiting
                && x >= nx - 0.5
                && y >= ny - 0.5
                && x + w <= nx + nw + 0.5
                && y + hh <= ny + nh + 0.5
        })
        .filter_map(|e| e.text)
        .collect::<Vec<_>>()
        .join(" ")
}

fn is_expanded(h: &H, key: &str) -> bool {
    fn walk(n: &Value, key: &str) -> Option<Value> {
        if n["key"] == key {
            return Some(n.clone());
        }
        n["children"].as_array().into_iter().flatten().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key).is_some_and(|n| {
        n["expanded"] == true || n["states"].as_array().is_some_and(|s| s.iter().any(|x| x == "expanded"))
    })
}

/// ts: the group summary counts states most urgent first
#[test]
fn the_group_summary_counts_states_most_urgent_first() {
    assert_eq!(
        subagent_group_summary(&[
            SubagentViewState::Completed,
            SubagentViewState::Running,
            SubagentViewState::NeedsAttention,
            SubagentViewState::Running,
            SubagentViewState::Failed,
        ]),
        "1 waiting on you · 2 running · 1 failed · 1 done"
    );
    assert_eq!(subagent_group_summary(&[]), "");
}

/// ts: a working batch reads as kicked off and a settled one as ran, with the longest elapsed time
#[test]
fn a_working_batch_reads_as_kicked_off_and_a_settled_one_as_ran_with_the_longest_elapsed_time() {
    let now = 200_000.0;
    let mut h = mount_live(
        vec![
            run_v2("a", "gen-header", json!({ "state": "running", "finishedAt": null, "startedAt": 75_000 })),
            run_v2("b", "gen-header", json!({ "startedAt": 1_000, "finishedAt": 6_000 })),
        ],
        now,
    );
    if let Some(dir) = aiden_core::EnvSnapshot::capture(["AIDEN_SNAP_DIR"]).get("AIDEN_SNAP_DIR") {
        drop(std::fs::create_dir_all(dir));
        let _ = h.snap_to(std::path::Path::new(dir).join("subagent-chips-working-light.png"));
    }
    assert!(h.by_role("group", "2 scouts").is_some());
    let toggle = header_button(&h);
    assert_eq!(toggle.label.as_deref(), Some("Kicked off 2 scouts. 1 running · 1 done."));
    assert!(is_expanded(&h, toggle.key.as_deref().unwrap()));
    let group = h.by_role("group", "2 scouts").expect("group");
    let first_button = h
        .elements()
        .into_iter()
        .find(|e| !e.inert && e.role == "button" && e.path.starts_with(&group.info.path))
        .expect("a button in the group");
    assert_eq!(first_button.key, toggle.key, "the toggle is the group's header");
    let text = text_within(&h, &toggle);
    assert!(text.contains("Kicked off 2 scouts"), "{text}");
    assert!(text.contains("1 running · 1 done"), "{text}");
    assert!(text.contains("2m 5s"), "expected 2m 5s in {text}");

    let row_b = h.by_key(&subagent_chip_key("b")).expect("row b");
    assert!(row_b.name().is_some_and(|n| n.starts_with("Open Run b. Status: Done.")), "{:?}", row_b.name());
    h.click(&subagent_chip_key("b"));
    assert_eq!(h.state().opened_subagents, vec!["b".to_owned()]);

    change(&mut h, |s| {
        s.snapshot.live_subagents = vec![
            run_v2("a", "gen-header", json!({ "startedAt": 1_000, "finishedAt": 66_000 })),
            run_v2("b", "gen-header", json!({ "state": "failed", "startedAt": 1_000, "finishedAt": 6_000 })),
        ];
    });
    let text = text_within(&h, &header_button(&h));
    assert!(text.contains("Ran 2 scouts"), "{text}");
    assert!(text.contains("1 failed · 1 done"), "{text}");
    assert!(text.contains("1m 5s"), "{text}");
}

/// ts: collapsing hides the rows, and the choice survives the saved message replacing the live group
#[test]
fn collapsing_hides_the_rows_and_the_choice_survives_the_saved_message_replacing_the_live_group() {
    let mut h = mount_live(
        vec![
            run_v2("a", "gen-collapse", json!({ "state": "running", "finishedAt": null })),
            run_v2("b", "gen-collapse", json!({})),
        ],
        10_000.0,
    );
    assert_eq!(open_buttons(&h).len(), 2);
    let key = header_button(&h).key.unwrap();
    h.click(&key);
    assert!(!is_expanded(&h, &key));
    assert_eq!(open_buttons(&h).len(), 0);

    // The finished generation renders from its saved reference, without live snapshots.
    let saved_msg = json!({
        "id": "assistant-1",
        "role": "assistant",
        "content": "Done.",
        "createdAt": 2,
        "subagents": saved_reference("gen-collapse", json!([
            { "runId": "a", "label": "Run a", "role": "scout", "state": "completed" },
            { "runId": "b", "label": "Run b", "role": "scout", "state": "completed" },
        ])),
    });
    change(&mut h, |s| {
        s.snapshot.live_subagents.clear();
        s.snapshot.messages = messages(json!([saved_msg]));
    });
    assert!(!is_expanded(&h, &key));
    assert!(all_text(&h).contains("Ran 2 scouts"));
    assert_eq!(open_buttons(&h).len(), 0);

    h.click(&key);
    assert!(is_expanded(&h, &key));
    assert_eq!(open_buttons(&h).len(), 2);
}

/// ts: the header names a role every run shares once; mixed roles keep a tag on each row
#[test]
fn the_header_names_a_role_every_run_shares_once_mixed_roles_keep_a_tag_on_each_row() {
    let mut h = mount_live(
        vec![
            run_v2("a", "gen-roles", json!({ "role": "implementer" })),
            run_v2("b", "gen-roles", json!({ "role": "implementer" })),
        ],
        10_000.0,
    );
    assert!(text_within(&h, &header_button(&h)).contains("Ran 2 implementers"));
    let rows = open_buttons(&h);
    assert_eq!(rows.len(), 2);
    for row in &rows {
        assert!(!text_within(&h, row).contains("Implementer"), "the header already says it");
    }

    change(&mut h, |s| {
        s.snapshot.live_subagents = vec![
            run_v2("a", "gen-roles", json!({ "role": "implementer" })),
            run_v2("b", "gen-roles", json!({ "role": "reviewer" })),
        ];
    });
    assert!(text_within(&h, &header_button(&h)).contains("Ran 2 subagents"));
    let rows = open_buttons(&h);
    assert!(text_within(&h, &rows[0]).contains("Implementer"));
    assert!(text_within(&h, &rows[1]).contains("Reviewer"));
}

/// ts: a single run is named in the singular
#[test]
fn a_single_run_is_named_in_the_singular() {
    let h = mount_live(vec![run_v2("a", "gen-one", json!({ "role": "planner" }))], 10_000.0);
    assert!(h.by_role("group", "1 planner").is_some());
    assert!(all_text(&h).contains("Ran 1 planner"));
}

/// ts: another generation does not inherit a collapsed group
#[test]
fn another_generation_does_not_inherit_a_collapsed_group() {
    let mut h = mount_live(vec![run_v2("a", "gen-first", json!({}))], 10_000.0);
    let first_key = header_button(&h).key.unwrap();
    h.click(&first_key);
    assert!(!is_expanded(&h, &first_key));

    change(&mut h, |s| s.snapshot.live_subagents = vec![run_v2("c", "gen-second", json!({}))]);
    let second_key = header_button(&h).key.unwrap();
    assert!(is_expanded(&h, &second_key));
    assert_eq!(open_buttons(&h).len(), 1);

    change(&mut h, |s| s.snapshot.live_subagents = vec![run_v2("a", "gen-first", json!({}))]);
    assert!(!is_expanded(&h, &first_key));
}

/// ts: the transcript target is the run's row, or its group's header while collapsed
#[test]
fn the_transcript_target_is_the_runs_row_or_its_groups_header_while_collapsed() {
    let mut h = mount_live(
        vec![run_v2("target-a", "gen-target", json!({})), run_v2("target-b", "gen-target", json!({}))],
        10_000.0,
    );
    assert_eq!(subagent_run_transcript_target(h.state(), "target-b"), Some(subagent_chip_key("target-b")));
    assert_eq!(subagent_run_transcript_target(h.state(), "missing"), None);

    let key = header_button(&h).key.unwrap();
    h.click(&key);
    assert_eq!(subagent_run_transcript_target(h.state(), "target-b"), Some(subagent_group_toggle_key("gen-target")));
}

/// ts: revealing a run in a collapsed group opens the group and focuses the run's row
#[test]
fn revealing_a_run_in_a_collapsed_group_opens_the_group_and_focuses_the_runs_row() {
    let mut h = mount_live(
        vec![run_v2("reveal-a", "gen-reveal", json!({})), run_v2("reveal-b", "gen-reveal", json!({}))],
        10_000.0,
    );
    let key = header_button(&h).key.unwrap();
    h.click(&key);
    assert!(!is_expanded(&h, &key));

    let mut revealed = false;
    h.update(|s, tx| revealed = reveal_subagent_run(s, "reveal-b", tx));
    assert!(revealed);
    assert!(is_expanded(&h, &key));
    assert_eq!(h.focused().as_deref(), Some(subagent_chip_key("reveal-b").as_str()));

    let mut missing = true;
    h.update(|s, tx| missing = reveal_subagent_run(s, "missing", tx));
    assert!(!missing);
}

/// ts: a group with no runs renders nothing
#[test]
fn a_group_with_no_runs_renders_nothing() {
    let host = FakeHost::new("chat-1", Vec::new());
    let theme = aiden_feature_transcript::host::TranscriptHost::markdown_theme(&host);
    let rendered = aiden_feature_transcript::subagent_chips::view(
        &host,
        SubagentChipsProps {
            reference: None::<&SubagentMessageReferenceV1>,
            runs: &[],
            post_turn: false,
            slot_id: "x",
        },
        &theme,
    );
    assert!(rendered.is_none());
}

/// ts: a settled turn with active background runs renders Working in the background
#[test]
fn a_settled_turn_with_active_background_runs_renders_working_in_the_background() {
    let bg = run_v2(
        "bg-1",
        "gen-bg",
        json!({
            "execution": "background",
            "state": "running",
            "finishedAt": null,
            "role": "scout",
            "activity": "Inspecting files",
        }),
    );
    let mut host = FakeHost::new("chat-1", Vec::new());
    host.reduced = true;
    host.now = 10_000.0;
    host.snapshot.subagents_enabled = true;
    host.snapshot.background_subagents = vec![bg];
    let h = mount(host);
    let toggle = header_button(&h);
    assert_eq!(toggle.label.as_deref(), Some("Working in the background: 1 scout. 1 running."));
    assert!(all_text(&h).contains("Working in the background"));
}
