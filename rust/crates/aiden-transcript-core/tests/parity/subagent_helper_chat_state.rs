//! port-of: renderer/lib/subagent-helper-chat-state.test.ts
use std::borrow::Cow;
use std::sync::Arc;

use aiden_json::{Value, json};
use aiden_protocol::{AgentStep, GenerationTimelineStatus};
use aiden_subagents::wire::{SubagentRunSnapshot, parse_subagent_run_snapshot_v2};
use aiden_transcript_core::subagent_helper_chat::{
    HelperApproval, HelperApprovalDetails, HelperProblemRun, MAX_SAVED_SUBAGENT_HELPER_TRANSCRIPTS,
    SavedSubagentHelperTranscripts, SubagentHelperBlock, SubagentHelperPeer, SubagentHelperTone,
    SubagentHelperWorkSummary, remember_subagent_helper_transcript, subagent_failure_reason,
    subagent_helper_approval_for, subagent_helper_approvals_for, subagent_helper_blocks,
    subagent_helper_has_active_helpers, subagent_helper_problem, subagent_helper_refetch_awaits_final,
    subagent_helper_refetch_skip_revision, subagent_helper_timeline, subagent_helper_transcript_refetch_reason,
    subagent_helper_work_summary, subagent_transcript_is_final, with_subagent_approval_wait_snapshots,
    with_subagent_approval_wait_views,
};
use aiden_transcript_core::subagent_transcript::{
    SubagentTranscriptEntry, SubagentTranscriptUpdateV1, SubagentTranscriptV1, merge_subagent_transcript,
};
use aiden_transcript_core::subagent_view::{SubagentRunView, SubagentViewState, snapshot_fields};

use crate::support::{merge, step_from};

fn tool_step(id: &str, extra: Value) -> AgentStep {
    step_from(merge(
        json!({
            "id": id, "order": 1, "kind": "tool", "toolCallId": format!("call-{id}"), "toolName": "read",
            "label": "Read a file", "status": "completed", "startedAt": 1_000, "updatedAt": 1_100, "finishedAt": 1_100,
        }),
        extra,
    ))
}

fn thinking_step(id: &str, order: u32, at: u32) -> AgentStep {
    step_from(json!({ "id": id, "order": order, "kind": "thinking", "startedAt": at, "updatedAt": at }))
}

struct Msg {
    text: &'static str,
    steps: Vec<AgentStep>,
    finished_at: Option<f64>,
}

fn msg(text: &'static str, steps: Vec<AgentStep>, finished_at: Option<f64>) -> Msg {
    Msg { text, steps, finished_at }
}

fn transcript(run_id: &str, revision: u64, messages: Vec<Msg>) -> SubagentTranscriptV1 {
    let mut entries = vec![SubagentTranscriptEntry::Task { text: "Find the parser.".into(), previous_run_id: None }];
    for m in messages {
        entries.push(SubagentTranscriptEntry::Message {
            text: m.text.into(),
            steps: m.steps,
            started_at: 1_000.0,
            finished_at: m.finished_at,
        });
    }
    SubagentTranscriptV1 { version: 1, run_id: run_id.into(), revision, trimmed: false, entries }
}

fn summary(steps: usize, files: &[&str]) -> SubagentHelperWorkSummary {
    SubagentHelperWorkSummary { steps, changed_files: files.iter().map(|f| (*f).to_owned()).collect() }
}

fn run<'a>(state: SubagentViewState, label: &'a str, tools: u32, error: Option<&'a str>) -> HelperProblemRun<'a> {
    HelperProblemRun { state: Some(state), label, error, tools, warnings: &[] }
}

/// ts: the work summary counts tool steps across messages and lists each changed file once
#[test]
fn the_work_summary_counts_tool_steps_across_messages_and_lists_each_changed_file_once() {
    let t = transcript(
        "run-1",
        3,
        vec![
            msg(
                "Looking.",
                vec![
                    tool_step("a", json!({})),
                    thinking_step("t", 2, 1_000),
                    tool_step("b", json!({ "target": "src/a.ts", "lineChanges": { "additions": 2, "deletions": 0 } })),
                ],
                None,
            ),
            msg(
                "Editing.",
                vec![
                    tool_step("c", json!({ "target": "src/b.ts", "lineChanges": { "additions": 1, "deletions": 1 } })),
                    tool_step("d", json!({ "target": "src/a.ts", "lineChanges": { "additions": 1, "deletions": 0 } })),
                    tool_step("e", json!({ "target": "src/read-only.ts" })),
                ],
                None,
            ),
        ],
    );
    assert_eq!(subagent_helper_work_summary(Some(&t)), summary(5, &["src/a.ts", "src/b.ts"]));
    assert_eq!(subagent_helper_work_summary(None), summary(0, &[]));
}

/// ts: only a helper that ended without finishing gets a problem, explained in plain words
#[test]
fn only_a_helper_that_ended_without_finishing_gets_a_problem_explained_in_plain_words() {
    let work = summary(4, &["src/a.ts", "src/b.ts", "src/c.ts"]);
    assert_eq!(subagent_helper_problem(&run(SubagentViewState::Running, "Scout", 4, None), &work, false), None);
    assert_eq!(subagent_helper_problem(&run(SubagentViewState::Completed, "Scout", 4, None), &work, false), None);
    assert_eq!(subagent_helper_problem(&run(SubagentViewState::NeedsAttention, "Scout", 4, None), &work, false), None);

    let stopped = subagent_helper_problem(&run(SubagentViewState::Stopped, "Scout", 4, None), &work, false).unwrap();
    assert_eq!(stopped.tone, SubagentHelperTone::Stopped);
    assert_eq!(stopped.text, "You stopped this helper after 4 steps. It changed src/a.ts, src/b.ts and 1 more.");
    assert_eq!(
        stopped.retry_text,
        "Please retry the helper \u{201c}Scout\u{201d}. It was stopped after 4 steps and changed src/a.ts, src/b.ts and 1 more."
    );

    let early =
        subagent_helper_problem(&run(SubagentViewState::Stopped, "Scout", 0, None), &summary(0, &[]), false).unwrap();
    assert_eq!(early.text, "You stopped this helper. It didn't change any files.");
    assert!(!regex::Regex::new(r"\d+ steps?").unwrap().is_match(&early.retry_text));

    let timed_out =
        subagent_helper_problem(&run(SubagentViewState::TimedOut, "Scout", 1, None), &summary(1, &[]), false).unwrap();
    assert_eq!(timed_out.tone, SubagentHelperTone::Failed);
    assert_eq!(timed_out.text, "This helper ran out of time after 1 step. It didn't change any files.");
    assert!(
        regex::Regex::new(r"It timed out after 1 step and didn't change any files\.$")
            .unwrap()
            .is_match(&timed_out.retry_text)
    );
}

/// ts: a failed helper says it couldn't finish, adding the reason only when it tells the person something
#[test]
fn a_failed_helper_says_it_couldn_t_finish_adding_the_reason_only_when_it_tells_the_person_something() {
    let failed = subagent_helper_problem(
        &run(SubagentViewState::Failed, "Scout", 0, Some("The provider refused the request ")),
        &summary(0, &["README.md"]),
        false,
    )
    .unwrap();
    assert_eq!(failed.text, "This helper couldn't finish. The provider refused the request. It changed README.md.");
    assert!(regex::Regex::new(r"It failed and changed README\.md\.$").unwrap().is_match(&failed.retry_text));

    for error in ["This helper couldn't finish.", "The child model could not complete this task."] {
        let generic =
            subagent_helper_problem(&run(SubagentViewState::Failed, "Scout", 2, Some(error)), &summary(2, &[]), false)
                .unwrap();
        assert_eq!(generic.text, "This helper couldn't finish. It didn't change any files.");
    }
}

/// ts: a trimmed transcript counts steps from the run and claims nothing about unchanged files
#[test]
fn a_trimmed_transcript_counts_steps_from_the_run_and_claims_nothing_about_unchanged_files() {
    let trimmed =
        subagent_helper_problem(&run(SubagentViewState::Stopped, "Scout", 6, None), &summary(1, &[]), true).unwrap();
    assert_eq!(trimmed.text, "You stopped this helper after 6 steps.");
    assert_eq!(trimmed.retry_text, "Please retry the helper \u{201c}Scout\u{201d}. It was stopped after 6 steps.");

    let with_files = subagent_helper_problem(
        &run(SubagentViewState::Stopped, "Scout", 6, None),
        &summary(3, &["a.html", "b.css"]),
        true,
    )
    .unwrap();
    assert_eq!(with_files.text, "You stopped this helper after 6 steps. It changed a.html and b.css.");
}

/// ts: a saved transcript is kept only when newer, and the oldest helpers drop past the cap
#[test]
fn a_saved_transcript_is_kept_only_when_newer_and_the_oldest_helpers_drop_past_the_cap() {
    let mut saved: SavedSubagentHelperTranscripts = Arc::default();
    saved = remember_subagent_helper_transcript(&saved, transcript("run-1", 2, vec![]));
    let same = remember_subagent_helper_transcript(&saved, transcript("run-1", 2, vec![]));
    assert!(Arc::ptr_eq(&same, &saved), "an equal revision changes nothing");
    let older = remember_subagent_helper_transcript(&saved, transcript("run-1", 1, vec![msg("old", vec![], None)]));
    assert_eq!(older.get("run-1").map(|t| t.revision), Some(2));
    let newer = remember_subagent_helper_transcript(&saved, transcript("run-1", 5, vec![msg("new", vec![], None)]));
    assert_eq!(newer.get("run-1").map(|t| t.revision), Some(5));

    let mut many: SavedSubagentHelperTranscripts = Arc::default();
    for index in 0..=MAX_SAVED_SUBAGENT_HELPER_TRANSCRIPTS {
        many = remember_subagent_helper_transcript(&many, transcript(&format!("run-{index}"), 1, vec![]));
    }
    assert_eq!(many.len(), MAX_SAVED_SUBAGENT_HELPER_TRANSCRIPTS);
    assert!(!many.contains_key("run-0"));
    assert!(many.contains_key(&format!("run-{MAX_SAVED_SUBAGENT_HELPER_TRANSCRIPTS}")));
}

#[derive(Debug, Clone, PartialEq)]
struct Prompt {
    id: &'static str,
    details: HelperApprovalDetails,
}

impl HelperApproval for Prompt {
    fn approval_id(&self) -> &str {
        self.id
    }
    fn helper_details(&self) -> HelperApprovalDetails {
        self.details.clone()
    }
}

fn approval(id: &'static str, details: HelperApprovalDetails) -> Prompt {
    Prompt { id, details }
}

fn write_details(child_label: &str) -> HelperApprovalDetails {
    HelperApprovalDetails::from_json(Some(&serde_json::json!({
        "kind": "subagent-workspace-write", "operation": "edit", "childLabel": child_label, "path": "src/a.ts",
        "workspaceLabel": "Aiden", "worktreeLabel": null, "isManagedWorktree": false, "preDigestPrefix": "0123456789ab",
        "postDigestPrefix": "abcdef012345", "beforeBytes": 10, "afterBytes": 12, "diffPreview": "- a\n+ b",
        "diffTruncated": false, "commandWillRun": false, "refuseIfChanged": true,
    })))
}

fn grant_details(run_id: &str, child_label: &str) -> HelperApprovalDetails {
    HelperApprovalDetails::from_json(Some(&serde_json::json!({
        "kind": "subagent-run-grant", "lane": "write", "runId": run_id, "childLabel": child_label,
        "workspaceLabel": "Aiden", "worktreeLabel": null, "isManagedWorktree": false,
        "workspaceRevisionPrefix": "0123456789ab", "fullHostAccess": false, "noRollback": false,
    })))
}

fn peer(run_id: &str, label: &str, state: SubagentViewState) -> SubagentHelperPeer {
    SubagentHelperPeer::new(run_id, label, state)
}

/// ts: a helper chat shows only the approval that belongs to its helper
#[test]
fn a_helper_chat_shows_only_the_approval_that_belongs_to_its_helper() {
    let scout = peer("run-1", "Scout", SubagentViewState::Running);
    let twin = peer("run-2", "Scout", SubagentViewState::Running);
    let fixer = peer("run-3", "Fixer", SubagentViewState::Running);
    let grant = approval("grant", grant_details("run-1", "Scout"));
    let write = approval("write", write_details("Scout"));
    let plain = approval("plain", HelperApprovalDetails::from_json(None));

    let pair = [scout.clone(), twin.clone()];
    assert_eq!(
        subagent_helper_approval_for(&scout, &[plain.clone(), grant.clone()], &pair).map(|a| a.id),
        Some("grant")
    );
    assert_eq!(subagent_helper_approval_for(&twin, std::slice::from_ref(&grant), &pair), None);
    assert_eq!(
        subagent_helper_approval_for(&scout, std::slice::from_ref(&write), &[scout.clone(), fixer.clone()])
            .map(|a| a.id),
        Some("write")
    );
    assert_eq!(
        subagent_helper_approval_for(&scout, std::slice::from_ref(&write), &[scout.clone(), twin, fixer.clone()]),
        None
    );
    assert_eq!(subagent_helper_approval_for(&fixer, &[write, plain], &[scout, fixer.clone()]), None);
}

fn message_entry(t: &SubagentTranscriptV1) -> &SubagentTranscriptEntry {
    let entry = &t.entries[1];
    assert!(matches!(entry, SubagentTranscriptEntry::Message { .. }));
    entry
}

/// ts: a helper message's steps run, finish, or stop with the helper
#[test]
fn a_helper_message_s_steps_run_finish_or_stop_with_the_helper() {
    let open_t = transcript("run-1", 2, vec![msg("Working", vec![tool_step("a", json!({}))], None)]);
    let done_t = transcript("run-1", 2, vec![msg("Done", vec![], Some(2_000.0))]);
    let open = message_entry(&open_t);
    let done = message_entry(&done_t);
    assert_eq!(
        subagent_helper_timeline("run-1", 1, open, SubagentViewState::Running).status,
        GenerationTimelineStatus::Running
    );
    assert_eq!(
        subagent_helper_timeline("run-1", 1, open, SubagentViewState::Stopped).status,
        GenerationTimelineStatus::Cancelled
    );
    assert_eq!(
        subagent_helper_timeline("run-1", 1, open, SubagentViewState::TimedOut).status,
        GenerationTimelineStatus::Failed
    );
    assert_eq!(
        subagent_helper_timeline("run-1", 1, done, SubagentViewState::Running).status,
        GenerationTimelineStatus::Completed
    );
    let thinking_t =
        transcript("run-1", 2, vec![msg("", vec![thinking_step("t", 1, 1), tool_step("a", json!({}))], None)]);
    let with_thinking = message_entry(&thinking_t);
    let ids: Vec<String> = subagent_helper_timeline("run-1", 1, with_thinking, SubagentViewState::Running)
        .steps
        .iter()
        .map(|s| s.id().to_owned())
        .collect();
    assert_eq!(ids, vec!["a"]);
}

/// ts: consecutive tool-only messages read as one block of steps, and a written message ends the group
#[test]
fn consecutive_tool_only_messages_read_as_one_block_of_steps_and_a_written_message_ends_the_group() {
    let blocks = subagent_helper_blocks(&transcript(
        "run-1",
        5,
        vec![
            msg("", vec![tool_step("a", json!({}))], None),
            msg("", vec![tool_step("b", json!({})), tool_step("c", json!({}))], Some(1_500.0)),
            msg("Found the parser.", vec![], None),
            msg("", vec![tool_step("d", json!({}))], None),
        ],
    ));
    let shape: Vec<(String, String, Vec<String>)> = blocks
        .iter()
        .map(|block| match block {
            SubagentHelperBlock::Task { text, .. } => ("task".to_owned(), text.clone(), vec![]),
            SubagentHelperBlock::Message { key, entry, .. } => match entry {
                SubagentTranscriptEntry::Message { text, steps, .. } => {
                    (key.clone(), text.clone(), steps.iter().map(|s| s.id().to_owned()).collect())
                }
                SubagentTranscriptEntry::Task { .. } => unreachable!(),
            },
        })
        .collect();
    let expect =
        |k: &str, t: &str, ids: &[&str]| (k.to_owned(), t.to_owned(), ids.iter().map(|s| (*s).to_owned()).collect());
    assert_eq!(
        shape,
        vec![
            expect("task", "Find the parser.", &[]),
            expect("message-1", "", &["a", "b", "c"]),
            expect("message-3", "Found the parser.", &[]),
            expect("message-4", "", &["d"]),
        ]
    );
    let grouped = match &blocks[1] {
        SubagentHelperBlock::Message { entry: SubagentTranscriptEntry::Message { finished_at, .. }, .. } => {
            *finished_at
        }
        _ => None,
    };
    assert_eq!(grouped, Some(1_500.0));
}

/// ts: the runner's reasons for a failed helper read as plain sentences, and other text passes through
#[test]
fn the_runner_s_reasons_for_a_failed_helper_read_as_plain_sentences_and_other_text_passes_through() {
    let r = |s: &str| subagent_failure_reason(Some(s));
    assert_eq!(
        r("The child reached its turn limit. These are incomplete, unverified partial findings.").as_deref(),
        Some("It ran out of turns. Its findings so far may be incomplete.")
    );
    assert_eq!(r("The child reached its tool-call limit.").as_deref(), Some("It used all of its allowed steps."));
    assert_eq!(
        r("The child model returned no successful final answer.").as_deref(),
        Some("Its model stopped without a final answer.")
    );
    assert_eq!(
        r("The child tool result exceeds its transport budget.").as_deref(),
        Some("One of its tools returned more than a helper can pass on.")
    );
    assert_eq!(
        r("The child reached its turn limit. These are incomplete, unverified par\u{2026}").as_deref(),
        Some("It ran out of turns. Its findings so far may be incomplete.")
    );
    assert_eq!(r("The child reached its tool-ca").as_deref(), Some("It used all of its allowed steps."));
    assert_eq!(r("The child reac...").as_deref(), Some("The child reac..."));
    assert_eq!(
        r("The child did not provide a final text report. The child completed without a textual assistant result.")
            .as_deref(),
        Some("It stopped without writing a report.")
    );
    assert_eq!(r("The child could not complete this task."), None);
    assert_eq!(r("   "), None);
    assert_eq!(r("The provider returned 429").as_deref(), Some("The provider returned 429."));

    let problem = subagent_helper_problem(
        &run(SubagentViewState::Failed, "Scout", 3, Some("The child reached its turn limit.")),
        &summary(3, &[]),
        false,
    )
    .unwrap();
    assert_eq!(problem.text, "This helper couldn't finish. It ran out of turns. It didn't change any files.");
    assert!(!problem.text.to_lowercase().contains("child"));
}

/// ts: every approval a helper is waiting on belongs to it, in queue order
#[test]
fn every_approval_a_helper_is_waiting_on_belongs_to_it_in_queue_order() {
    let scout = peer("run-1", "Scout", SubagentViewState::Running);
    let fixer = peer("run-3", "Fixer", SubagentViewState::Running);
    let first = approval("first", grant_details("run-1", "Scout"));
    let other = approval("other", grant_details("run-3", "Fixer"));
    let second = approval("second", write_details("Scout"));
    let helpers = [scout.clone(), fixer];
    let owned: Vec<&str> =
        subagent_helper_approvals_for(&scout, &[first.clone(), other.clone(), second.clone()], &helpers)
            .iter()
            .map(|a| a.id)
            .collect();
    assert_eq!(owned, vec!["first", "second"]);
    assert_eq!(subagent_helper_approval_for(&scout, &[other, second, first], &helpers).map(|a| a.id), Some("second"));
}

/// ts: a write that names a label is the helper's only while no other active helper has that label
#[test]
fn a_write_that_names_a_label_is_the_helper_s_only_while_no_other_active_helper_has_that_label() {
    let scout = peer("run-1", "Scout", SubagentViewState::Running);
    let write = approval("write", write_details("Scout"));
    let grant = approval("grant", grant_details("run-1", "Scout"));
    let twin = |state| peer("run-2", "Scout", state);
    for state in [SubagentViewState::Completed, SubagentViewState::Failed, SubagentViewState::Unknown] {
        assert_eq!(
            subagent_helper_approval_for(&scout, std::slice::from_ref(&write), &[scout.clone(), twin(state)])
                .map(|a| a.id),
            Some("write"),
            "{state:?}"
        );
    }
    assert_eq!(
        subagent_helper_approval_for(
            &scout,
            std::slice::from_ref(&write),
            &[scout.clone(), twin(SubagentViewState::Queued)]
        ),
        None
    );
    assert_eq!(
        subagent_helper_approval_for(
            &scout,
            &[write.clone(), grant.clone()],
            &[scout.clone(), twin(SubagentViewState::Queued)]
        )
        .map(|a| a.id),
        Some("grant")
    );
    let finished = peer("run-1", "Scout", SubagentViewState::Completed);
    assert_eq!(
        subagent_helper_approval_for(&finished, std::slice::from_ref(&write), std::slice::from_ref(&finished)),
        None
    );
    assert_eq!(
        subagent_helper_approval_for(&finished, &[write, grant], std::slice::from_ref(&finished)).map(|a| a.id),
        Some("grant")
    );
}

fn snapshot(run_id: &str, extra: serde_json::Value) -> SubagentRunSnapshot {
    let mut base = serde_json::json!({
        "version": 2, "runId": run_id, "groupId": "group-1", "generationId": "generation-1",
        "childId": format!("child-{run_id}"), "chatId": "chat-1", "workspaceId": "workspace-1", "revision": 1,
        "role": "scout", "label": run_id, "taskPreview": "Look around", "state": "running", "activity": "Reading files",
        "startedAt": 1_000, "updatedAt": 2_000, "modelId": "test-model", "turns": 1, "tools": 0, "tokens": 0,
        "warnings": [], "depth": 1, "execution": "foreground", "context": "fresh", "authorityRevision": 1,
    });
    for (k, v) in extra.as_object().unwrap() {
        if v.is_null() {
            base.as_object_mut().unwrap().remove(k);
        } else {
            base[k] = v.clone();
        }
    }
    SubagentRunSnapshot::V2(Box::new(parse_subagent_run_snapshot_v2(&base).expect("valid snapshot")))
}

fn states(runs: &[SubagentRunSnapshot]) -> Vec<SubagentViewState> {
    runs.iter().map(|r| snapshot_fields(r).state).collect()
}

fn view_of(snap: &SubagentRunSnapshot) -> SubagentRunView {
    let f = snapshot_fields(snap);
    SubagentRunView {
        run_id: f.run_id.to_owned(),
        generation_id: f.generation_id.to_owned(),
        label: f.label.to_owned(),
        role: Some(f.role),
        state: f.state,
        terminal: !f.state.is_active(),
        sort_key: String::new(),
        reference_message_id: None,
        snapshot: Some(snap.clone()),
    }
}

/// ts: a running helper with a pending approval shows as waiting on you, and nothing else changes
#[test]
fn a_running_helper_with_a_pending_approval_shows_as_waiting_on_you_and_nothing_else_changes() {
    let waiting = snapshot("run-1", serde_json::json!({}));
    let busy = snapshot("run-2", serde_json::json!({}));
    let done = snapshot("run-3", serde_json::json!({ "state": "completed", "finishedAt": 2_000, "activity": null }));
    let runs = vec![waiting, busy, done];
    let grant = approval("grant", grant_details("run-1", "run-1"));
    let done_grant = approval("late", grant_details("run-3", "run-3"));

    let overlaid = with_subagent_approval_wait_snapshots(&runs, &[grant.clone(), done_grant.clone()], None, &[]);
    assert_eq!(
        states(&overlaid),
        vec![SubagentViewState::NeedsAttention, SubagentViewState::Running, SubagentViewState::Completed]
    );
    assert_eq!(
        snapshot_fields(&runs[0]).state,
        SubagentViewState::Running,
        "the server's snapshot is not changed in place"
    );

    assert!(matches!(with_subagent_approval_wait_snapshots::<Prompt>(&runs, &[], None, &[]), Cow::Borrowed(_)));
    assert!(matches!(
        with_subagent_approval_wait_snapshots(&runs, std::slice::from_ref(&done_grant), None, &[]),
        Cow::Borrowed(_)
    ));

    let views: Vec<SubagentRunView> = runs.iter().map(view_of).collect();
    let overlaid_views = with_subagent_approval_wait_views(&views, std::slice::from_ref(&grant), &[]);
    assert_eq!(overlaid_views[0].state, SubagentViewState::NeedsAttention);
    assert_eq!(snapshot_fields(overlaid_views[0].snapshot.as_ref().unwrap()).state, SubagentViewState::NeedsAttention);
    assert_eq!(overlaid_views[1], views[1]);
    assert!(matches!(
        with_subagent_approval_wait_views(&views, std::slice::from_ref(&done_grant), &[]),
        Cow::Borrowed(_)
    ));
}

/// ts: the chat's helper rows judge a shared label against every helper in the chat, not just this turn's
#[test]
fn the_chat_s_helper_rows_judge_a_shared_label_against_every_helper_in_the_chat_not_just_this_turn_s() {
    let current = snapshot("run-1", serde_json::json!({ "label": "Scout" }));
    let write = approval("write", write_details("Scout"));
    let rows = vec![current.clone()];
    assert_eq!(
        states(&with_subagent_approval_wait_snapshots(&rows, std::slice::from_ref(&write), None, &[]))[0],
        SubagentViewState::NeedsAttention
    );
    let background = peer("run-0", "Scout", SubagentViewState::Running);
    let helpers = [background, SubagentHelperPeer::from_snapshot(&current)];
    assert!(matches!(
        with_subagent_approval_wait_snapshots(&rows, std::slice::from_ref(&write), Some(&helpers), &[]),
        Cow::Borrowed(_)
    ));
}

/// ts: Stop says it stops everything only while a helper under this one is still working
#[test]
fn stop_says_it_stops_everything_only_while_a_helper_under_this_one_is_still_working() {
    let parent = snapshot("run-1", serde_json::json!({}));
    let child = snapshot("run-2", serde_json::json!({ "parentRunId": "run-1", "depth": 2 }));
    let sibling = snapshot("run-3", serde_json::json!({}));
    assert!(subagent_helper_has_active_helpers("run-1", &[(false, Some(&parent)), (false, Some(&child))]));
    assert!(!subagent_helper_has_active_helpers("run-1", &[(false, Some(&parent)), (true, Some(&child))]));
    assert!(!subagent_helper_has_active_helpers("run-1", &[(false, Some(&parent)), (false, Some(&sibling))]));
    assert!(!subagent_helper_has_active_helpers("run-2", &[(false, Some(&parent)), (false, Some(&child))]));
}

fn update(run_id: &str, base: u64, revision: u64, entry_count: usize) -> SubagentTranscriptUpdateV1 {
    SubagentTranscriptUpdateV1 {
        version: 1,
        run_id: run_id.into(),
        base_revision: base,
        revision,
        trimmed: false,
        entry_count,
        changes: vec![],
    }
}

/// ts: a window reads a helper's saved conversation again only for a new reason
#[test]
fn a_window_reads_a_helper_s_saved_conversation_again_only_for_a_new_reason() {
    let saved = transcript("run-1", 3, vec![msg("First look.", vec![], None)]);
    let complete = merge_subagent_transcript(Some(&saved), None);
    let running = (SubagentViewState::Running, 4);
    let reason = |s: (SubagentViewState, u64), m, here| subagent_helper_transcript_refetch_reason(s.0, s.1, m, here);

    assert_eq!(reason(running, &complete, true), None);
    let moved = reason(running, &complete, false).unwrap();
    let moved_again = reason((SubagentViewState::Running, 5), &complete, false).unwrap();
    let finished = reason((SubagentViewState::Completed, 5), &complete, false).unwrap();
    assert_eq!([moved.clone(), moved_again, finished].into_iter().collect::<std::collections::HashSet<_>>().len(), 3);
    assert_eq!(reason(running, &complete, false), Some(moved), "the same run reads once");

    let gap = merge_subagent_transcript(Some(&saved), Some(&update("run-1", 5, 6, 3)));
    assert!(!gap.complete);
    assert!(reason(running, &gap, true).is_some());

    let empty = merge_subagent_transcript(None, None);
    assert!(reason(running, &empty, true).is_some());
    assert_eq!(reason((SubagentViewState::Completed, 2), &empty, true), None);
    let ended_elsewhere = reason((SubagentViewState::Completed, 2), &empty, false).unwrap();
    assert!(subagent_helper_refetch_awaits_final(&ended_elsewhere));

    let join_first = reason((SubagentViewState::Queued, 1), &empty, false).unwrap();
    let join_later = reason((SubagentViewState::Running, 2), &empty, false).unwrap();
    assert_ne!(join_first, join_later);
}

/// ts: a read that follows the run can be skipped once its revision was read
#[test]
fn a_read_that_follows_the_run_can_be_skipped_once_its_revision_was_read() {
    let empty = merge_subagent_transcript(None, None);
    let saved = merge_subagent_transcript(Some(&transcript("run-1", 3, vec![msg("Done.", vec![], None)])), None);
    let reason_for =
        |state, revision, m, here| subagent_helper_transcript_refetch_reason(state, revision, m, here).expect("reason");
    assert_eq!(
        subagent_helper_refetch_skip_revision(&reason_for(SubagentViewState::Completed, 9, &saved, false)),
        Some(9)
    );
    assert_eq!(
        subagent_helper_refetch_skip_revision(&reason_for(SubagentViewState::Queued, 2, &empty, false)),
        Some(2)
    );
    assert_eq!(subagent_helper_refetch_skip_revision(&reason_for(SubagentViewState::Queued, 2, &empty, true)), None);
    let gap = merge_subagent_transcript(None, Some(&update("run-1", 4, 5, 1)));
    assert_eq!(subagent_helper_refetch_skip_revision(&reason_for(SubagentViewState::Completed, 9, &gap, true)), None);
}

/// ts: only a finished helper's reads wait for its final saved copy
#[test]
fn only_a_finished_helper_s_reads_wait_for_its_final_saved_copy() {
    let empty = merge_subagent_transcript(None, None);
    let saved = merge_subagent_transcript(Some(&transcript("run-1", 3, vec![msg("Looking.", vec![], None)])), None);
    let awaits = |state, merged| {
        let reason = subagent_helper_transcript_refetch_reason(state, 9, merged, false).expect("reason");
        subagent_helper_refetch_awaits_final(&reason)
    };
    for state in [
        SubagentViewState::Completed,
        SubagentViewState::Failed,
        SubagentViewState::TimedOut,
        SubagentViewState::Interrupted,
        SubagentViewState::Stopped,
    ] {
        assert!(awaits(state, &saved), "{state:?}");
        assert!(awaits(state, &empty), "{state:?}");
    }
    for state in [
        SubagentViewState::Queued,
        SubagentViewState::Starting,
        SubagentViewState::Running,
        SubagentViewState::NeedsAttention,
    ] {
        assert!(!awaits(state, &saved), "{state:?}");
    }
}

/// ts: a saved copy is final once its last message is closed and no step is still going
#[test]
fn a_saved_copy_is_final_once_its_last_message_is_closed_and_no_step_is_still_going() {
    assert!(
        !subagent_transcript_is_final(&transcript("run-1", 1, vec![])),
        "the copy saved at the start holds only the task"
    );
    assert!(subagent_transcript_is_final(&transcript("run-1", 4, vec![msg("Done.", vec![], Some(2_000.0))])));
    assert!(
        !subagent_transcript_is_final(&transcript(
            "run-1",
            4,
            vec![msg("Done.", vec![], Some(2_000.0)), msg("Still writ", vec![], None)]
        )),
        "the last message is open"
    );
    for status in ["pending", "awaiting_approval", "running"] {
        let copy =
            transcript("run-1", 4, vec![msg("", vec![tool_step("s1", json!({ "status": status }))], Some(2_000.0))]);
        assert!(!subagent_transcript_is_final(&copy), "{status}");
    }
    for status in ["completed", "failed", "blocked", "cancelled"] {
        let copy =
            transcript("run-1", 4, vec![msg("", vec![tool_step("s1", json!({ "status": status }))], Some(2_000.0))]);
        assert!(subagent_transcript_is_final(&copy), "{status}");
    }
}
