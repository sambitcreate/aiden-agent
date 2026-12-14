//! port-of: renderer/components/subagent-composer-pill.test.tsx

use std::collections::{BTreeMap, BTreeSet};

use aiden_feature_composer::{
    SUBAGENT_PILL_TRIGGER_KEY, SUBAGENT_TRAY_KEY, SubagentComposerPillHost, SubagentPillUiState, aria_key_shortcut,
    pretty_accelerator, subagent_composer_pill, subagent_pill_run_button_key, toggle_tray_from_shortcut,
};
use aiden_rune_test::Harness;
use aiden_subagents::wire::{
    SubagentContextModeV2, SubagentExecutionModeV2, SubagentMilestoneKind, SubagentRole, SubagentRunSnapshot,
    SubagentRunSnapshotV1, SubagentRunSnapshotV2, SubagentRunState, SubagentRunStateV2,
};
use aiden_theme::Scheme;
use aiden_transcript_core::subagent_view::{
    SubagentPillController, SubagentPillModel, SubagentRunView, SubagentViewState, snapshot_fields,
};
use aiden_ui::{Pal, Type};
use rune::{Cx, El, TextEdit, Tx, col, text_input};

use crate::{states, subtree_texts};

const NOW_MS: i64 = 1_700_000_065_000;

struct PillTestHost {
    chat_id: String,
    views: Option<Vec<SubagentRunView>>,
    controller: SubagentPillController,
    model: Option<SubagentPillModel>,
    ui: SubagentPillUiState,
    stop_pending: BTreeSet<String>,
    stop_errors: BTreeMap<String, String>,
    parent_idle: bool,
    revealable: bool,
    composer_edit: TextEdit,
    opened: Vec<String>,
    opened_from: Vec<String>,
    stopped: Vec<String>,
    panel_opened_from: Vec<String>,
    shown_in_chat: Vec<Vec<String>>,
}

impl PillTestHost {
    fn new(views: Vec<SubagentRunView>) -> Self {
        let mut host = Self {
            chat_id: "chat-1".to_owned(),
            views: Some(views),
            controller: SubagentPillController::new(),
            model: None,
            ui: SubagentPillUiState::default(),
            stop_pending: BTreeSet::new(),
            stop_errors: BTreeMap::new(),
            parent_idle: false,
            revealable: true,
            composer_edit: TextEdit::new(""),
            opened: Vec::new(),
            opened_from: Vec::new(),
            stopped: Vec::new(),
            panel_opened_from: Vec::new(),
            shown_in_chat: Vec::new(),
        };
        host.resync();
        host
    }

    fn resync(&mut self) {
        self.model = self.controller.sync(&self.chat_id, self.views.as_deref(), true);
    }

    fn set_views(&mut self, views: Option<Vec<SubagentRunView>>, chat_id: &str) {
        self.chat_id = chat_id.to_owned();
        self.views = views;
        self.resync();
    }
}

impl SubagentComposerPillHost for PillTestHost {
    fn pill_model(&self) -> Option<SubagentPillModel> {
        self.model.clone()
    }
    fn pill_ui(&self) -> &SubagentPillUiState {
        &self.ui
    }
    fn pill_ui_mut(&mut self) -> &mut SubagentPillUiState {
        &mut self.ui
    }
    fn pill_now_ms(&self) -> i64 {
        NOW_MS
    }
    fn pill_stop_pending_run_ids(&self) -> BTreeSet<String> {
        self.stop_pending.clone()
    }
    fn pill_stop_errors(&self) -> BTreeMap<String, String> {
        self.stop_errors.clone()
    }
    fn pill_parent_idle(&self) -> bool {
        self.parent_idle
    }
    fn pill_return_focus_key(&self) -> Option<String> {
        Some("test-composer".to_owned())
    }

    fn pill_open_run(&mut self, run_id: &str, return_to_key: &str, _tx: &mut Tx) {
        self.opened.push(run_id.to_owned());
        self.opened_from.push(return_to_key.to_owned());
    }
    fn pill_open_panel(&mut self, return_to_key: &str, _tx: &mut Tx) {
        self.panel_opened_from.push(return_to_key.to_owned());
    }
    fn pill_stop_run(&mut self, run: SubagentRunSnapshot, _tx: &mut Tx) {
        self.stopped.push(snapshot_fields(&run).run_id.to_owned());
    }
    fn pill_show_in_chat(&mut self, run_ids: Vec<String>, _tx: &mut Tx) -> bool {
        self.shown_in_chat.push(run_ids);
        self.revealable
    }
    fn pill_dismiss(&mut self, run_ids: Vec<String>, _tx: &mut Tx) {
        self.controller.dismiss(&self.chat_id, &run_ids);
        self.resync();
    }
}

fn composer_edit_access(h: &mut PillTestHost) -> &mut TextEdit {
    &mut h.composer_edit
}

fn pill_harness_view(h: &PillTestHost, _cx: &mut Cx<PillTestHost>) -> El {
    let p = Pal::fallback(Scheme::Light);
    let t = Type::at(14.0, 12.0);
    let mut root = col().w_full().gap(12.0).padding(16.0);
    if let Some(pill) = subagent_composer_pill(h, &p, &t) {
        root = root.child(pill);
    }
    root = root.child(
        text_input(&h.composer_edit, t.small).on_edit(composer_edit_access).key("test-composer").label("Composer"),
    );
    root
}

fn mount_pill(host: PillTestHost) -> Harness<PillTestHost> {
    let mut h = Harness::mount(host, pill_harness_view, (800.0, 1000.0), false);
    h.settle();
    h
}

fn run_view_v2(
    run_id: &str,
    state: SubagentViewState,
    generation_id: &str,
    mutate: impl FnOnce(&mut SubagentRunSnapshotV2),
) -> SubagentRunView {
    let terminal = !state.is_active();
    let wire_state = match state {
        SubagentViewState::Queued => SubagentRunStateV2::Queued,
        SubagentViewState::Starting => SubagentRunStateV2::Starting,
        SubagentViewState::Running => SubagentRunStateV2::Running,
        SubagentViewState::NeedsAttention => SubagentRunStateV2::NeedsAttention,
        SubagentViewState::Completed | SubagentViewState::Finished => SubagentRunStateV2::Completed,
        SubagentViewState::Failed => SubagentRunStateV2::Failed,
        SubagentViewState::TimedOut => SubagentRunStateV2::TimedOut,
        SubagentViewState::Interrupted => SubagentRunStateV2::Interrupted,
        SubagentViewState::Stopped => SubagentRunStateV2::Stopped,
        SubagentViewState::Unknown => SubagentRunStateV2::Unknown,
    };
    let mut snap = SubagentRunSnapshotV2 {
        version: 2,
        run_id: run_id.to_owned(),
        group_id: "group-1".to_owned(),
        generation_id: generation_id.to_owned(),
        child_id: format!("child-{run_id}"),
        chat_id: "chat-1".to_owned(),
        workspace_id: "workspace-1".to_owned(),
        revision: 1,
        role: SubagentRole::Scout,
        label: format!("Run {run_id}"),
        task_preview: "Look around".to_owned(),
        state: wire_state,
        activity: None,
        started_at: NOW_MS - 65_000,
        updated_at: NOW_MS - 1_000,
        finished_at: terminal.then_some(NOW_MS - 5_000),
        model_id: "test-model".to_owned(),
        provider_id: None,
        thinking_level: None,
        model_selection: None,
        turns: 1,
        tools: 3,
        tokens: 12_000,
        usage: None,
        warnings: Vec::new(),
        milestones: None,
        latest_text: None,
        terminal_markdown: None,
        error: None,
        projection_notices: None,
        depth: 1,
        parent_run_id: None,
        execution: SubagentExecutionModeV2::Foreground,
        context: SubagentContextModeV2::Fresh,
        authority_revision: 1,
        retry_of_run_id: None,
        worktree_summary: None,
        agent_name: None,
        acceptance_status: None,
        watchdog_status: None,
        workflow: None,
        can_resume_workflow: None,
    };
    mutate(&mut snap);
    SubagentRunView {
        run_id: run_id.to_owned(),
        generation_id: generation_id.to_owned(),
        label: snap.label.clone(),
        role: Some(snap.role),
        state,
        terminal,
        sort_key: run_id.to_owned(),
        reference_message_id: None,
        snapshot: Some(SubagentRunSnapshot::V2(Box::new(snap))),
    }
}

fn pill_trigger(h: &Harness<PillTestHost>) -> Option<aiden_rune_test::Node> {
    h.by_key(SUBAGENT_PILL_TRIGGER_KEY)
}

fn tray_run_ids(h: &mut Harness<PillTestHost>) -> Vec<String> {
    let trig = pill_trigger(h).expect("pill trigger");
    h.click_node(&trig);
    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_some());
    let ids: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.role == "listitem")
        .filter_map(|e| e.key.and_then(|k| k.strip_prefix("subagent-pill-run-").map(str::to_owned)))
        .collect();
    let trig = pill_trigger(h).expect("pill trigger");
    h.click_node(&trig);
    ids
}

/// ts: a chat whose subagents all finished earlier shows no pill
#[test]
fn chat_whose_subagents_all_finished_earlier_shows_no_pill() {
    let h = mount_pill(PillTestHost::new(vec![
        run_view_v2("old-a", SubagentViewState::Completed, "generation-1", |_| {}),
        run_view_v2("old-b", SubagentViewState::Failed, "generation-1", |_| {}),
    ]));
    assert!(pill_trigger(&h).is_none());
}

/// ts: the pill sums up the running batch in the same words as its transcript card
#[test]
fn pill_sums_up_running_batch_in_same_words_as_transcript_card() {
    let h = mount_pill(PillTestHost::new(vec![
        run_view_v2("old", SubagentViewState::Completed, "generation-1", |_| {}),
        run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
            s.activity = Some("Reading README.md".to_owned());
            s.updated_at = NOW_MS - 9_000;
        }),
        run_view_v2("b", SubagentViewState::Running, "generation-2", |s| {
            s.activity = Some("Searching workspace text".to_owned());
            s.updated_at = NOW_MS - 500;
        }),
        run_view_v2("c", SubagentViewState::Completed, "generation-2", |_| {}),
    ]));
    let trigger = pill_trigger(&h).expect("pill trigger");
    let text = subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ");
    assert!(text.starts_with("2 running · 1 done"), "text: {text}");
    assert!(!text.contains("Searching workspace text"));
    assert!(text.contains("1m 5s"), "elapsed in text: {text}");
    assert_eq!(trigger.name(), Some("2 subagents running. Show subagent details."));
    assert!(aria_key_shortcut("Command+Shift+S", true) == "Meta+Shift+S");
    assert!(aria_key_shortcut("Command+Shift+S", false) == "Control+Shift+S");
    // `aria-keyshortcuts` on the trigger itself.
    let a11y = h.a11y().to_string();
    assert!(
        a11y.contains("\"Meta+Shift+S\"") || a11y.contains("\"Control+Shift+S\""),
        "trigger advertises its shortcut"
    );
    assert!(h.by_role("button", "Dismiss done subagents").is_none());
}

/// ts: a run waiting on the person leads the summary and names itself to assistive tech
#[test]
fn run_waiting_on_the_person_leads_summary_and_names_itself() {
    let h = mount_pill(PillTestHost::new(vec![
        run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
            s.activity = Some("Reading README.md".to_owned());
            s.updated_at = NOW_MS;
        }),
        run_view_v2("b", SubagentViewState::NeedsAttention, "generation-2", |s| {
            s.updated_at = NOW_MS - 30_000;
        }),
    ]));
    let trigger = pill_trigger(&h).expect("pill trigger");
    let text = subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ");
    assert!(text.starts_with("1 waiting on you · 1 running"), "text: {text}");
    assert!(trigger.name().unwrap_or_default().contains("Run b needs your attention"));
}

/// ts: the tray lists the batch, opens the headline run's live feed, and closes with Escape
#[test]
fn tray_lists_batch_opens_headline_runs_live_feed_and_closes_with_escape() {
    let mut h = mount_pill(PillTestHost::new(vec![
        run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
            s.activity = Some("Searching workspace text".to_owned());
            s.milestones = Some(vec![
                SubagentMilestoneKind::Reading,
                SubagentMilestoneKind::Listing,
                SubagentMilestoneKind::Matching,
                SubagentMilestoneKind::Searching,
                SubagentMilestoneKind::Reading,
            ]);
            s.latest_text = Some("The parser lives in renderer/lib.".to_owned());
        }),
        run_view_v2("b", SubagentViewState::Completed, "generation-2", |s| {
            s.milestones = Some(vec![SubagentMilestoneKind::Reading]);
        }),
    ]));
    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);

    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_some());
    let tray_text = subtree_texts(&h, SUBAGENT_TRAY_KEY).join(" ");
    assert!(tray_text.contains("1 running · 1 done"), "tray text: {tray_text}");

    let row_ids: Vec<String> = h
        .elements()
        .into_iter()
        .filter(|e| e.role == "listitem")
        .filter_map(|e| e.key.and_then(|k| k.strip_prefix("subagent-pill-run-").map(str::to_owned)))
        .collect();
    assert_eq!(row_ids, vec!["a", "b"]);

    let run_a_btn = h.by_key(&subagent_pill_run_button_key("a")).unwrap();
    assert!(run_a_btn.name().unwrap_or_default().starts_with("Run a"), "the row is named for its run");
    assert!(states(&h, "button", run_a_btn.name().unwrap()).iter().any(|s| s == "expanded"));
    let feed = h.by_role("list", "Run a activity").expect("the run's feed is a list named for it");
    assert_eq!(feed.key(), h.by_key("subagent-pill-activity-a").unwrap().key());
    // The last four milestones. The live step is read once, by the row above.
    let run_a_text = subtree_texts(&h, &subagent_pill_run_button_key("a")).join(" ");
    assert!(run_a_text.contains("Searching workspace text"), "row text: {run_a_text}");
    let feed_steps = subtree_texts(&h, "subagent-pill-activity-a");
    assert_eq!(feed_steps, vec!["Looked in a folder", "Found files by name", "Searched the files", "Read a file"]);
    assert!(tray_text.contains("The parser lives in renderer/lib."));

    // Expanding another run folds the first.
    let run_b_btn = h.by_key(&subagent_pill_run_button_key("b")).unwrap();
    h.click_node(&run_b_btn);
    assert!(
        states(&h, "button", h.by_key(&subagent_pill_run_button_key("b")).unwrap().name().unwrap())
            .iter()
            .any(|s| s == "expanded")
    );
    assert!(
        !states(&h, "button", h.by_key(&subagent_pill_run_button_key("a")).unwrap().name().unwrap())
            .iter()
            .any(|s| s == "expanded")
    );
    assert!(h.by_role("button", "View result of Run b in the side panel").is_some());

    h.press("Escape");
    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_none());
}

/// ts: a run's feed names its model the way people see it, skips a zero tool count, and words its report by state
#[test]
fn runs_feed_names_model_skips_zero_tool_count_and_words_report_by_state() {
    let mut h =
        mount_pill(PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
            s.model_id = "custom:lmstudio/aiden-e2e-vision".to_owned();
            s.tools = 0;
            s.milestones = Some(vec![SubagentMilestoneKind::Reading, SubagentMilestoneKind::Composing]);
        })]));
    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);

    let tray_text = subtree_texts(&h, SUBAGENT_TRAY_KEY).join(" ");
    assert!(tray_text.contains("Aiden E2e Vision"), "tray text: {tray_text}");
    assert!(!tray_text.contains("custom:lmstudio"));
    assert!(!tray_text.contains("aiden-e2e-vision"));
    assert!(!tray_text.contains("tool call"));
    assert_eq!(subtree_texts(&h, "subagent-pill-activity-a"), vec!["Read a file", "Writing its report"]);

    // Once the live status is the same step, the expanded row says it once.
    h.update(|s, _| {
        s.set_views(
            Some(vec![run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
                s.model_id = "custom:lmstudio/aiden-e2e-vision".to_owned();
                s.tools = 0;
                s.milestones = Some(vec![SubagentMilestoneKind::Reading, SubagentMilestoneKind::Composing]);
                s.activity = Some("Writing its report".to_owned());
            })]),
            "chat-1",
        )
    });
    let tray_text_2 = subtree_texts(&h, SUBAGENT_TRAY_KEY).join(" ");
    assert_eq!(tray_text_2.matches("Writing its report").count(), 1);

    h.update(|s, _| {
        s.set_views(
            Some(vec![run_view_v2("a", SubagentViewState::Completed, "generation-2", |s| {
                s.model_id = "custom:lmstudio/aiden-e2e-vision".to_owned();
                s.tools = 2;
                s.milestones = Some(vec![SubagentMilestoneKind::Reading, SubagentMilestoneKind::Composing]);
            })]),
            "chat-1",
        )
    });
    assert_eq!(subtree_texts(&h, "subagent-pill-activity-a"), vec!["Read a file", "Wrote its report"]);
    assert!(subtree_texts(&h, SUBAGENT_TRAY_KEY).join(" ").contains("2 tool calls"));
}

/// ts: tray actions open runs and the panel, reveal the transcript, and stop foreground runs
#[test]
fn tray_actions_open_runs_and_panel_reveal_transcript_and_stop_foreground_runs() {
    let mut h = mount_pill(PillTestHost::new(vec![
        run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
            s.activity = Some("Reading README.md".to_owned());
            s.updated_at = NOW_MS;
        }),
        run_view_v2("b", SubagentViewState::Running, "generation-2", |s| {
            s.updated_at = NOW_MS - 2_000;
        }),
        run_view_v2("bg", SubagentViewState::Running, "generation-2", |s| {
            s.execution = SubagentExecutionModeV2::Background;
            s.updated_at = NOW_MS - 4_000;
        }),
    ]));

    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);
    let stop_all = h.by_role("button", "Stop all").unwrap();
    h.click_node(&stop_all);
    assert_eq!(h.state().stopped, vec!["a", "b", "bg"]);

    let stop_a = h.by_role("button", "Stop Run a").unwrap();
    h.click_node(&stop_a);
    assert_eq!(h.state().stopped, vec!["a", "b", "bg", "a"]);

    let open_a = h.by_role("button", "Open helper chat for Run a").unwrap();
    h.click_node(&open_a);
    assert_eq!(h.state().opened, vec!["a"]);
    assert_eq!(h.state().opened_from, vec![SUBAGENT_PILL_TRIGGER_KEY]);
    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_none());

    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);
    let show_in_chat = h.by_role("button", "Show in chat").unwrap();
    h.click_node(&show_in_chat);
    assert_eq!(h.state().shown_in_chat, vec![vec!["a", "b", "bg"]]);
    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_none());

    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);
    let expected_kbd = pretty_accelerator("Command+Shift+S", cfg!(target_os = "macos"));
    assert_eq!(subtree_texts(&h, "subagent-tray-kbd"), vec![expected_kbd]);
    let open_panel = h.by_role("button", "Open Subagents panel").unwrap();
    h.click_node(&open_panel);
    assert_eq!(h.state().panel_opened_from, vec![SUBAGENT_PILL_TRIGGER_KEY]);
}

/// ts: a run whose Stop is in flight cannot be stopped again
#[test]
fn run_whose_stop_is_in_flight_cannot_be_stopped_again() {
    let mut host = PillTestHost::new(vec![
        run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
            s.updated_at = NOW_MS;
        }),
        run_view_v2("b", SubagentViewState::Running, "generation-2", |_| {}),
    ]);
    host.stop_pending.insert("a".to_owned());
    let mut h = mount_pill(host);

    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);
    let stopping = h.by_role("button", "Stopping Run a").unwrap();
    assert!(states(&h, "button", "Stopping Run a").iter().any(|s| s == "disabled"));
    h.click_node(&stopping);
    assert!(h.by_role("button", "Stop all").is_none());
    assert!(h.state().stopped.is_empty());
}

/// ts: a settled batch stays as a finished summary until dismissed, and the next run replaces it
#[test]
fn settled_batch_stays_as_finished_summary_until_dismissed_and_next_run_replaces_it() {
    let mut h = mount_pill(PillTestHost::new(vec![
        run_view_v2("a", SubagentViewState::Running, "generation-2", |_| {}),
        run_view_v2("b", SubagentViewState::Running, "generation-2", |_| {}),
    ]));
    assert!(subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ").starts_with("2 running"));

    h.update(|s, _| {
        s.set_views(
            Some(vec![
                run_view_v2("a", SubagentViewState::Completed, "generation-2", |_| {}),
                run_view_v2("b", SubagentViewState::Failed, "generation-2", |s| {
                    s.error = Some("Provider refused".to_owned());
                }),
            ]),
            "chat-1",
        )
    });
    let trigger = pill_trigger(&h).unwrap();
    let text = subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ");
    assert!(text.starts_with("1 failed · 1 done"), "text: {text}");
    assert!(trigger.name().unwrap_or_default().starts_with("2 subagents done."));
    // Narrow windows show the bare count in the summary's word, never a second one.
    assert!(text.contains("2 done"), "text: {text}");
    assert!(!text.contains("finished"));

    let dismiss = h.by_role("button", "Dismiss done subagents").unwrap();
    h.click_node(&dismiss);
    assert!(pill_trigger(&h).is_none());

    h.update(|s, _| {
        s.set_views(
            Some(vec![
                run_view_v2("a", SubagentViewState::Completed, "generation-2", |_| {}),
                run_view_v2("b", SubagentViewState::Failed, "generation-2", |_| {}),
                run_view_v2("c", SubagentViewState::Running, "generation-2", |_| {}),
            ]),
            "chat-1",
        )
    });
    let text = subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ");
    assert!(text.starts_with("1 running"), "text: {text}");
    assert!(!text.contains("Run a") && !text.contains("Run b"), "old settled runs do not return: {text}");
}

/// ts: another chat's runs never drive this chat's pill
#[test]
fn another_chats_runs_never_drive_this_chats_pill() {
    let mut h =
        mount_pill(PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-2", |_| {})]));
    assert!(pill_trigger(&h).is_some());
    h.update(|s, _| s.set_views(None, "chat-2"));
    assert!(pill_trigger(&h).is_none());
    h.update(|s, _| s.set_views(Some(Vec::new()), "chat-2"));
    assert!(pill_trigger(&h).is_none());
}

/// ts: coming back to a chat mid-batch keeps the runs that finished earlier in the batch
#[test]
fn coming_back_to_chat_mid_batch_keeps_runs_that_finished_earlier() {
    let first = run_view_v2("a", SubagentViewState::Completed, "generation-1", |_| {});
    let second = run_view_v2("b", SubagentViewState::Running, "generation-2", |_| {});
    let mut h =
        mount_pill(PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-1", |_| {})]));
    h.update(|s, _| s.set_views(Some(vec![first.clone(), second.clone()]), "chat-1"));
    let before = tray_run_ids(&mut h);
    assert_eq!(before, vec!["a", "b"]);

    h.update(|s, _| s.set_views(None, "chat-2"));
    h.update(|s, _| s.set_views(Some(Vec::new()), "chat-2"));
    h.update(|s, _| s.set_views(None, "chat-1"));
    h.update(|s, _| s.set_views(Some(vec![first.clone()]), "chat-1"));
    h.update(|s, _| s.set_views(Some(vec![first, second]), "chat-1"));
    assert_eq!(tray_run_ids(&mut h), before);
}

/// ts: a batch whose runs vanish with a failed turn ends, so the next batch starts fresh
#[test]
fn batch_whose_runs_vanish_with_failed_turn_ends_so_next_batch_starts_fresh() {
    let mut h =
        mount_pill(PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-1", |_| {})]));
    h.update(|s, _| s.set_views(Some(Vec::new()), "chat-1"));
    assert!(pill_trigger(&h).is_none());

    let next = run_view_v2("b", SubagentViewState::Running, "generation-2", |_| {});
    h.update(|s, _| s.set_views(Some(vec![next.clone()]), "chat-1"));
    h.update(|s, _| {
        s.set_views(
            Some(vec![run_view_v2("a", SubagentViewState::Interrupted, "generation-1", |_| {}), next]),
            "chat-1",
        )
    });
    assert_eq!(tray_run_ids(&mut h), vec!["b"]);
}

/// ts: closing a tray the shortcut opened puts focus back where the person was typing
#[test]
fn closing_tray_shortcut_opened_puts_focus_back_where_person_was_typing() {
    let mut h =
        mount_pill(PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-2", |_| {})]));
    let composer = h.by_key("test-composer").unwrap();
    h.click_node(&composer);
    assert_eq!(h.focused().as_deref(), Some("test-composer"));

    // `calls.setOpen((open) => !open)`: the shortcut opens the tray, remembering composer focus.
    let toggle = |s: &mut PillTestHost, tx: &mut Tx| {
        let model = s.pill_model().expect("a pill");
        toggle_tray_from_shortcut(s, &model, Some("test-composer".to_owned()), tx);
    };
    h.update(toggle);
    h.settle();
    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_some());
    let run_a_btn = h.by_key(&subagent_pill_run_button_key("a")).unwrap();
    assert!(run_a_btn.name().unwrap_or_default().starts_with("Run a"));
    assert_eq!(h.focused(), Some(run_a_btn.key().to_owned()), "the tray opens with focus on Run a");

    // The shortcut again closes it, and focus returns to the composer.
    h.update(toggle);
    h.settle();
    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_none());
    assert_eq!(h.focused().as_deref(), Some("test-composer"), "focus returns to the composer");
}

/// ts: Show in chat falls back to the panel when no run is in the transcript
#[test]
fn show_in_chat_falls_back_to_panel_when_no_run_is_in_transcript() {
    let mut host = PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-2", |_| {})]);
    host.revealable = false;
    let mut h = mount_pill(host);

    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);
    let show = h.by_role("button", "Show in chat").unwrap();
    h.click_node(&show);
    assert_eq!(h.state().shown_in_chat, vec![vec!["a"]]);
    assert_eq!(h.state().panel_opened_from, vec![SUBAGENT_PILL_TRIGGER_KEY]);
    assert!(h.by_key(SUBAGENT_TRAY_KEY).is_none());
}

/// ts: a batch left with only background runs can be hidden until another run starts
#[test]
fn batch_left_with_only_background_runs_can_be_hidden_until_another_run_starts() {
    let mut h = mount_pill(PillTestHost::new(vec![
        run_view_v2("fg", SubagentViewState::Running, "generation-2", |_| {}),
        run_view_v2("bg", SubagentViewState::Running, "generation-2", |s| {
            s.execution = SubagentExecutionModeV2::Background;
        }),
    ]));
    assert!(h.by_role("button", "Hide background subagents").is_none());

    let bg_only = vec![
        run_view_v2("fg", SubagentViewState::Completed, "generation-2", |_| {}),
        run_view_v2("bg", SubagentViewState::Running, "generation-2", |s| {
            s.execution = SubagentExecutionModeV2::Background;
        }),
    ];
    h.update(|s, _| s.set_views(Some(bg_only.clone()), "chat-1"));
    let hide = h.by_role("button", "Hide background subagents").unwrap();
    h.click_node(&hide);
    assert!(pill_trigger(&h).is_none());

    h.update(|s, _| {
        s.set_views(
            Some(vec![
                run_view_v2("fg", SubagentViewState::Completed, "generation-2", |_| {}),
                run_view_v2("bg", SubagentViewState::Running, "generation-2", |s| {
                    s.execution = SubagentExecutionModeV2::Background;
                    s.activity = Some("Reading".to_owned());
                }),
            ]),
            "chat-1",
        )
    });
    assert!(pill_trigger(&h).is_none());

    let mut with_next = bg_only;
    with_next.push(run_view_v2("next", SubagentViewState::Running, "generation-2", |_| {}));
    h.update(|s, _| s.set_views(Some(with_next), "chat-1"));
    assert!(subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ").starts_with("1 running"));
}

/// ts: a batch that settles after coming back to the chat ends, even if an earlier turn's runs never return
#[test]
fn batch_that_settles_after_coming_back_ends_even_if_earlier_turns_runs_never_return() {
    let mut h =
        mount_pill(PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-1", |_| {})]));
    h.update(|s, _| s.set_views(None, "chat-2"));
    h.update(|s, _| s.set_views(Some(Vec::new()), "chat-2"));
    h.update(|s, _| s.set_views(None, "chat-1"));
    h.update(|s, _| s.set_views(Some(Vec::new()), "chat-1"));
    h.update(|s, _| {
        s.set_views(Some(vec![run_view_v2("b", SubagentViewState::Running, "generation-2", |_| {})]), "chat-1")
    });
    h.update(|s, _| {
        s.set_views(Some(vec![run_view_v2("b", SubagentViewState::Completed, "generation-2", |_| {})]), "chat-1")
    });
    assert!(subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ").starts_with("1 done"));

    h.update(|s, _| {
        s.set_views(
            Some(vec![
                run_view_v2("b", SubagentViewState::Completed, "generation-2", |_| {}),
                run_view_v2("c", SubagentViewState::Running, "generation-3", |_| {}),
            ]),
            "chat-1",
        )
    });
    assert_eq!(tray_run_ids(&mut h), vec!["c"]);
}

/// ts: dismissing the pill from the keyboard hands focus to the composer
#[test]
fn dismissing_pill_from_keyboard_hands_focus_to_composer() {
    let mut h =
        mount_pill(PillTestHost::new(vec![run_view_v2("a", SubagentViewState::Running, "generation-2", |_| {})]));
    h.update(|s, _| {
        s.set_views(Some(vec![run_view_v2("a", SubagentViewState::Completed, "generation-2", |_| {})]), "chat-1")
    });
    let dismiss = h.by_role("button", "Dismiss done subagents").unwrap();
    h.click_node(&dismiss);
    assert!(pill_trigger(&h).is_none());
    assert_eq!(h.focused().as_deref(), Some("test-composer"));
}

/// ts: a hidden background run that needs the person brings the pill back until it is answered
#[test]
fn hidden_background_run_that_needs_person_brings_pill_back_until_answered() {
    let mut h = mount_pill(PillTestHost::new(vec![
        run_view_v2("fg", SubagentViewState::Running, "generation-2", |_| {}),
        run_view_v2("bg", SubagentViewState::Running, "generation-2", |s| {
            s.execution = SubagentExecutionModeV2::Background;
        }),
    ]));
    h.update(|s, _| {
        s.set_views(
            Some(vec![
                run_view_v2("fg", SubagentViewState::Completed, "generation-2", |_| {}),
                run_view_v2("bg", SubagentViewState::Running, "generation-2", |s| {
                    s.execution = SubagentExecutionModeV2::Background;
                }),
            ]),
            "chat-1",
        )
    });
    let hide = h.by_role("button", "Hide background subagents").unwrap();
    h.click_node(&hide);
    assert!(pill_trigger(&h).is_none());

    h.update(|s, _| {
        s.set_views(
            Some(vec![
                run_view_v2("fg", SubagentViewState::Completed, "generation-2", |_| {}),
                run_view_v2("bg", SubagentViewState::NeedsAttention, "generation-2", |s| {
                    s.execution = SubagentExecutionModeV2::Background;
                }),
            ]),
            "chat-1",
        )
    });
    let trig = pill_trigger(&h).unwrap();
    assert!(subtree_texts(&h, SUBAGENT_PILL_TRIGGER_KEY).join(" ").starts_with("1 waiting on you"));
    assert!(trig.name().unwrap_or_default().contains("Run bg needs your attention"));
    assert!(h.by_role("button", "Hide background subagents").is_none());
}

/// ts: a running subagent from an older host counts as foreground, so the pill cannot be hidden
#[test]
fn running_subagent_from_older_host_counts_as_foreground_so_pill_cannot_be_hidden() {
    let legacy = SubagentRunView {
        run_id: "legacy".to_owned(),
        generation_id: "generation-2".to_owned(),
        label: "Run legacy".to_owned(),
        role: Some(SubagentRole::Scout),
        state: SubagentViewState::Running,
        terminal: false,
        sort_key: "legacy".to_owned(),
        reference_message_id: None,
        snapshot: Some(SubagentRunSnapshot::V1(Box::new(SubagentRunSnapshotV1 {
            version: 1,
            run_id: "legacy".to_owned(),
            group_id: "group-1".to_owned(),
            generation_id: "generation-2".to_owned(),
            child_id: "child-legacy".to_owned(),
            chat_id: "chat-1".to_owned(),
            workspace_id: "workspace-1".to_owned(),
            revision: 1,
            role: SubagentRole::Scout,
            label: "Run legacy".to_owned(),
            task_preview: "Look around".to_owned(),
            state: SubagentRunState::Running,
            activity: None,
            started_at: NOW_MS - 65_000,
            updated_at: NOW_MS - 1_000,
            finished_at: None,
            model_id: "test-model".to_owned(),
            provider_id: None,
            thinking_level: None,
            model_selection: None,
            turns: 1,
            tools: 3,
            tokens: 12_000,
            warnings: Vec::new(),
            milestones: None,
            latest_text: None,
            terminal_markdown: None,
            error: None,
            projection_notices: None,
        }))),
    };
    let h = mount_pill(PillTestHost::new(vec![legacy]));
    assert!(pill_trigger(&h).is_some());
    assert!(h.by_role("button", "Hide background subagents").is_none());
}

/// ts: a collapsed tray row still shows its failed Stop, and its name leaves out the ticking time
#[test]
fn collapsed_tray_row_still_shows_failed_stop_and_name_leaves_out_ticking_time() {
    let mut host = PillTestHost::new(vec![
        run_view_v2("a", SubagentViewState::Running, "generation-2", |s| {
            s.updated_at = NOW_MS - 9_000;
        }),
        run_view_v2("b", SubagentViewState::Running, "generation-2", |s| {
            s.updated_at = NOW_MS;
        }),
    ]);
    host.stop_errors.insert("a".to_owned(), "The host refused to stop it.".to_owned());
    let mut h = mount_pill(host);

    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);
    let row_a = h.by_key(&subagent_pill_run_button_key("a")).unwrap();
    let name = row_a.name().unwrap_or_default();
    assert!(!states(&h, "button", name).iter().any(|s| s == "expanded"));
    assert!(name.ends_with("The host refused to stop it."), "name: {name}");
    // `doesNotMatch(/\d+s/u)`: no digit followed by "s" anywhere in the name.
    let chars: Vec<char> = name.chars().collect();
    assert!(
        !chars.windows(2).any(|w| w[0].is_ascii_digit() && w[1] == 's'),
        "elapsed must not be in accessible name: {name}"
    );
    let row_text = subtree_texts(&h, &subagent_pill_run_button_key("a")).join(" ");
    assert!(row_text.contains("The host refused to stop it."), "row text: {row_text}");
    assert!(row_text.contains("1m 5s"), "row text: {row_text}");
}

/// ts: when the parent turn is idle and a background run is active, the tray exposes Stop all
#[test]
fn when_parent_turn_is_idle_and_background_run_is_active_tray_exposes_stop_all() {
    let mut host = PillTestHost::new(vec![run_view_v2("bg-only", SubagentViewState::Running, "generation-2", |s| {
        s.execution = SubagentExecutionModeV2::Background;
        s.updated_at = NOW_MS;
    })]);
    host.parent_idle = true;
    let mut h = mount_pill(host);

    let trig = pill_trigger(&h).unwrap();
    h.click_node(&trig);
    let stop_all = h.by_role("button", "Stop all").unwrap();
    h.click_node(&stop_all);
    assert_eq!(h.state().stopped, vec!["bg-only"]);
}
