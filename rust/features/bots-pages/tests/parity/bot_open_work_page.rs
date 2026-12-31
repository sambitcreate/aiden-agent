//! port-of: renderer/main/bots/bot-open-work-page.test.tsx

use std::collections::HashMap;
use std::rc::Rc;

use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::open_work_page::{
    BotOpenWorkAction, BotOpenWorkHandlers, BotOpenWorkItem, BotOpenWorkMutation, BotOpenWorkPageState,
    BotOpenWorkProps, BotOpenWorkSnapshot, OpenWorkCompletion, OpenWorkEditor, OpenWorkEdits, OpenWorkEvidence,
    OpenWorkEvidenceRead, OpenWorkEvidenceView, OpenWorkExecution, OpenWorkJournal, OpenWorkLink, OpenWorkSource,
    OpenWorkStop, OpenWorkUndoHandle, bot_open_work_content, bot_open_work_evidence_dialog,
};
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use rune::{Cx, El};

use super::{all_text, has_role_name, kit, mount_with, states};

const BOT_ID: &str = "bot-work";

fn make_item(id: &str) -> BotOpenWorkItem {
    BotOpenWorkItem {
        id: id.to_owned(),
        revision: "item-1".to_owned(),
        title: "Review invoice".to_owned(),
        note: "Reconcile the total.".to_owned(),
        state: "open".to_owned(),
        source: OpenWorkSource::default(),
        waiting_reason: None,
        completion: None,
        created_at: 10,
        updated_at: 10,
        links: Vec::new(),
        execution: OpenWorkExecution { state: "idle".to_owned(), can_stop: false, blocked_reason: None },
        last_stop: None,
    }
}

struct OwFixture {
    host: BotOpenWorkSnapshot,
    page: BotOpenWorkPageState,
    journal: OpenWorkJournal,
    receipts: HashMap<String, (BotOpenWorkMutation, String, Option<BotOpenWorkItem>)>,
    ids: Vec<String>,
    version: u64,
    seq: u64,
    stop_acknowledged: bool,
    drop_first_reply_with_phone_edit: bool,
    unavailable_then_stale: bool,
    drop_stop_ack_once: bool,
    edits: OpenWorkEdits,
    select: PanelSelect,
    asked: Vec<BotOpenWorkAction>,
}

impl OwFixture {
    fn new(initial: Vec<BotOpenWorkItem>) -> Self {
        let snap = BotOpenWorkSnapshot {
            bot_id: BOT_ID.to_owned(),
            revision: "snapshot-1".to_owned(),
            items: initial,
            undo: Vec::new(),
        };
        Self {
            host: snap.clone(),
            page: BotOpenWorkPageState { snapshot: snap, ..Default::default() },
            journal: OpenWorkJournal::default(),
            receipts: HashMap::new(),
            ids: Vec::new(),
            version: 1,
            seq: 0,
            stop_acknowledged: false,
            drop_first_reply_with_phone_edit: false,
            unavailable_then_stale: false,
            drop_stop_ack_once: false,
            edits: OpenWorkEdits::default(),
            select: PanelSelect::default(),
            asked: Vec::new(),
        }
    }

    fn next_id(&mut self) -> String {
        self.seq += 1;
        format!("ow-mut-{}", self.seq)
    }

    fn advance(&mut self, item_idx: Option<usize>) {
        self.version += 1;
        self.host.revision = format!("snapshot-{}", self.version);
        if let Some(idx) = item_idx {
            self.host.items[idx].revision = format!("item-{}", self.version);
            self.host.items[idx].updated_at = 10 + self.version as i64;
        }
    }

    fn phone_edit(&mut self) {
        self.host.items[0].note = "A newer note from the phone.".to_owned();
        self.advance(Some(0));
        self.host.undo.clear();
    }

    fn apply_mutation(&mut self, mutation: BotOpenWorkMutation) {
        self.page.error = None;
        self.page.notice = None;
        if let Err(e) = self.journal.record(BOT_ID, mutation.clone(), 1_000) {
            self.page.error = Some(e);
            return;
        }
        let mid = mutation.mutation_id().to_owned();
        self.ids.push(mid.clone());

        if self.unavailable_then_stale {
            if self.ids.len() == 1 {
                self.commit_host(&mutation);
                self.phone_edit();
                self.page.error = Some("Publication outcome is unknown.".to_owned());
                return;
            }
            if self.ids.len() == 2 {
                self.page.error = Some("Review current work. The earlier outcome is still unconfirmed.".to_owned());
                return;
            }
        }

        if self.receipts.contains_key(&mid) {
            if self.stop_acknowledged
                && let Some((_, item_id, _)) = self.receipts.get(&mid).cloned()
                && let Some(idx) = self.host.items.iter().position(|i| i.id == item_id)
            {
                self.host.items[idx].execution =
                    OpenWorkExecution { state: "idle".to_owned(), can_stop: false, blocked_reason: None };
                self.host.items[idx].last_stop = Some(OpenWorkStop {
                    mutation_id: mid.clone(),
                    state: "stopped".to_owned(),
                    requested_at: 100,
                    finished_at: Some(100),
                });
                if matches!(mutation, BotOpenWorkMutation::StopAndDismiss { .. }) {
                    self.host.items[idx].state = "dismissed".to_owned();
                    self.host.items[idx].waiting_reason = None;
                }
                self.advance(Some(idx));
            }
            self.journal.clear_one(BOT_ID, &mid);
            self.page.snapshot = self.host.clone();
            self.page.editor = None;
            return;
        }

        let expected = match &mutation {
            BotOpenWorkMutation::Add { expected_revision, .. } => {
                (self.host.revision.as_str(), expected_revision.as_str())
            }
            BotOpenWorkMutation::Edit { id, expected_revision, .. }
            | BotOpenWorkMutation::Dismiss { id, expected_revision, .. }
            | BotOpenWorkMutation::StopAndDismiss { id, expected_revision, .. }
            | BotOpenWorkMutation::Stop { id, expected_revision, .. } => {
                let rev = self.host.items.iter().find(|i| i.id == *id).map(|i| i.revision.as_str()).unwrap_or("");
                (rev, expected_revision.as_str())
            }
            BotOpenWorkMutation::Undo { expected_revision, .. } => {
                (expected_revision.as_str(), expected_revision.as_str())
            }
        };

        if expected.0 != expected.1 {
            self.journal.clear_one(BOT_ID, &mid);
            if let Some(ed) = self.page.editor.as_mut() {
                ed.conflict_item = self.host.items.first().cloned();
            }
            self.page.error = Some("This work changed on another device.".to_owned());
            return;
        }

        let stop_uncertain = self.commit_host(&mutation);

        if self.drop_first_reply_with_phone_edit && self.ids.len() == 1 {
            self.phone_edit();
            self.page.error = Some("Reply lost.".to_owned());
            return;
        }
        if stop_uncertain || (self.drop_stop_ack_once && matches!(mutation, BotOpenWorkMutation::StopAndDismiss { .. }))
        {
            self.drop_stop_ack_once = false;
            self.page.notice = Some("Stop is awaiting acknowledgement. Check the same request.".to_owned());
            self.page.snapshot = self.host.clone();
            return;
        }
        self.journal.clear_one(BOT_ID, &mid);
        self.page.snapshot = self.host.clone();
        self.page.editor = None;
        if matches!(mutation, BotOpenWorkMutation::Add { .. }) {
            self.page.notice = Some("Added here".to_owned());
        }
    }

    fn commit_host(&mut self, mutation: &BotOpenWorkMutation) -> bool {
        let mid = mutation.mutation_id().to_owned();
        let mut stop_uncertain = false;
        let (target_idx, before) = match mutation {
            BotOpenWorkMutation::Add { title, note, .. } => {
                let mut it = make_item(&format!("work-{}", self.host.items.len() + 1));
                it.title = title.clone();
                it.note = note.clone();
                self.host.items.push(it);
                (self.host.items.len() - 1, None)
            }
            BotOpenWorkMutation::Edit { id, title, note, state, waiting_reason, .. } => {
                let idx = self.host.items.iter().position(|i| i.id == *id).unwrap();
                let before = self.host.items[idx].clone();
                self.host.items[idx].title = title.clone();
                self.host.items[idx].note = note.clone();
                self.host.items[idx].state = state.clone();
                self.host.items[idx].waiting_reason = if state == "waiting" { waiting_reason.clone() } else { None };
                self.host.items[idx].completion = if state == "done" {
                    Some(OpenWorkCompletion { by: "person".to_owned(), at: 100, result: None })
                } else {
                    None
                };
                (idx, Some(before))
            }
            BotOpenWorkMutation::Dismiss { id, .. } => {
                let idx = self.host.items.iter().position(|i| i.id == *id).unwrap();
                let before = self.host.items[idx].clone();
                self.host.items[idx].state = "dismissed".to_owned();
                self.host.items[idx].waiting_reason = None;
                self.host.items[idx].completion = None;
                (idx, Some(before))
            }
            BotOpenWorkMutation::StopAndDismiss { id, .. } | BotOpenWorkMutation::Stop { id, .. } => {
                let idx = self.host.items.iter().position(|i| i.id == *id).unwrap();
                let before = self.host.items[idx].clone();
                self.host.items[idx].last_stop = Some(OpenWorkStop {
                    mutation_id: mid.clone(),
                    state: "uncertain".to_owned(),
                    requested_at: 100,
                    finished_at: None,
                });
                self.host.items[idx].execution =
                    OpenWorkExecution { state: "stopping".to_owned(), can_stop: false, blocked_reason: None };
                stop_uncertain = true;
                (idx, Some(before))
            }
            BotOpenWorkMutation::Undo { undo_of, .. } => {
                let (_, item_id, prior_before) = self.receipts.get(undo_of).cloned().unwrap();
                let idx = self.host.items.iter().position(|i| i.id == item_id).unwrap();
                let exec = self.host.items[idx].execution.clone();
                if let Some(prev) = prior_before {
                    self.host.items[idx] = prev;
                    self.host.items[idx].execution = exec;
                } else {
                    self.host.items[idx].state = "dismissed".to_owned();
                }
                (idx, None)
            }
        };
        self.advance(Some(target_idx));
        let item_id = self.host.items[target_idx].id.clone();
        let item_rev = self.host.items[target_idx].revision.clone();
        self.host.undo.retain(|u| u.item_id != item_id);
        if matches!(
            mutation,
            BotOpenWorkMutation::Add { .. } | BotOpenWorkMutation::Edit { .. } | BotOpenWorkMutation::Dismiss { .. }
        ) {
            self.host.undo.push(OpenWorkUndoHandle {
                mutation_id: mid.clone(),
                item_id: item_id.clone(),
                expected_revision: item_rev,
                expires_at: 99_999_999,
            });
        }
        self.receipts.insert(mid, (mutation.clone(), item_id, before));
        stop_uncertain
    }
}

fn view(f: &OwFixture, _: &mut Cx<OwFixture>) -> El {
    let (p, t, m) = kit();
    let look = PanelLook { m: &m, p: &p, t: &t };
    let pending = f.journal.pending(BOT_ID);
    let on_action: ActionCallback<OwFixture, BotOpenWorkAction> =
        Rc::new(|st: &mut OwFixture, action: BotOpenWorkAction| match action {
            BotOpenWorkAction::OpenAdd => {
                st.page.editor = Some(OpenWorkEditor {
                    expected_revision: st.page.snapshot.revision.clone(),
                    state: "open".to_owned(),
                    ..Default::default()
                });
            }
            BotOpenWorkAction::SubmitAdd => {
                let Some(ed) = st.page.editor.clone() else { return };
                let mid = st.next_id();
                st.apply_mutation(BotOpenWorkMutation::Add {
                    mutation_id: mid,
                    expected_revision: ed.expected_revision,
                    title: ed.title,
                    note: ed.note,
                });
            }
            BotOpenWorkAction::OpenEdit(id) => {
                if let Some(it) = st.page.snapshot.items.iter().find(|i| i.id == id).cloned() {
                    st.page.editor = Some(OpenWorkEditor {
                        editing_id: Some(it.id),
                        expected_revision: it.revision,
                        title: it.title,
                        note: it.note,
                        state: it.state,
                        waiting_reason: it.waiting_reason.unwrap_or_default(),
                        conflict_item: None,
                    });
                }
            }
            BotOpenWorkAction::SaveEdit => {
                let Some(ed) = st.page.editor.clone() else { return };
                let Some(id) = ed.editing_id else { return };
                let mid = st.next_id();
                st.apply_mutation(BotOpenWorkMutation::Edit {
                    mutation_id: mid,
                    id,
                    expected_revision: ed.expected_revision,
                    title: ed.title,
                    note: ed.note,
                    state: ed.state,
                    waiting_reason: if ed.waiting_reason.is_empty() { None } else { Some(ed.waiting_reason) },
                });
            }
            BotOpenWorkAction::KeepEditsAgainstNewer => {
                if let Some(ed) = st.page.editor.as_mut()
                    && let Some(c) = ed.conflict_item.take()
                {
                    ed.expected_revision = c.revision;
                }
            }
            BotOpenWorkAction::CancelEditor => st.page.editor = None,
            BotOpenWorkAction::MarkDone(id) => {
                let Some(it) = st.page.snapshot.items.iter().find(|i| i.id == id).cloned() else { return };
                let mid = st.next_id();
                st.apply_mutation(BotOpenWorkMutation::Edit {
                    mutation_id: mid,
                    id,
                    expected_revision: it.revision,
                    title: it.title,
                    note: it.note,
                    state: "done".to_owned(),
                    waiting_reason: None,
                });
            }
            BotOpenWorkAction::Dismiss(id) => {
                let Some(it) = st.page.snapshot.items.iter().find(|i| i.id == id).cloned() else { return };
                let mid = st.next_id();
                st.apply_mutation(BotOpenWorkMutation::Dismiss {
                    mutation_id: mid,
                    id,
                    expected_revision: it.revision,
                });
            }
            BotOpenWorkAction::StopAndDismiss(id) => {
                let Some(it) = st.page.snapshot.items.iter().find(|i| i.id == id).cloned() else { return };
                let mid = st.next_id();
                st.apply_mutation(BotOpenWorkMutation::StopAndDismiss {
                    mutation_id: mid,
                    id,
                    expected_revision: it.revision,
                });
            }
            BotOpenWorkAction::Undo(undo_of) => {
                let Some(handle) = st.page.snapshot.undo.iter().find(|u| u.mutation_id == undo_of).cloned() else {
                    return;
                };
                let mid = st.next_id();
                st.apply_mutation(BotOpenWorkMutation::Undo {
                    mutation_id: mid,
                    undo_of,
                    expected_revision: handle.expected_revision,
                });
            }
            BotOpenWorkAction::ToggleHistory => st.page.show_history = !st.page.show_history,
            BotOpenWorkAction::RetryPending(m) => st.apply_mutation(m),
            BotOpenWorkAction::ViewEvidence { item_id, kind } => {
                let (title, text) = if kind == "source" {
                    ("Original invoice request", "Compare <invoice> totals with the order.")
                } else {
                    ("Supporting reply", "The totals differ by 20.")
                };
                let entry = OpenWorkEvidenceView { title: title.to_owned(), text: text.to_owned(), truncated: false };
                st.page.evidence = Some(OpenWorkEvidence { item_id, kind, shown: OpenWorkEvidenceRead::Entry(entry) });
            }
            BotOpenWorkAction::CloseEvidence => st.page.evidence = None,
            BotOpenWorkAction::ChooseState(state) => st.page.editor.as_mut().unwrap().state = state,
            BotOpenWorkAction::Reopen(_)
            | BotOpenWorkAction::Stop(_)
            | BotOpenWorkAction::ViewExchange(_)
            | BotOpenWorkAction::RetryEvidence
            | BotOpenWorkAction::Reload => st.asked.push(action),
        });
    let content = bot_open_work_content(
        &BotOpenWorkProps {
            bot_name: "Ledger",
            state: &f.page,
            pending: &pending,
            loading: false,
            failed: false,
            busy: false,
            edits: (&f.edits, |st: &mut OwFixture| &mut st.edits),
            select: (&f.select, |st: &mut OwFixture| &mut st.select),
        },
        &BotOpenWorkHandlers { on_action: on_action.clone(), on_field: Rc::new(|_, _| {}) },
        look,
    );
    rune::el().child(content).children(bot_open_work_evidence_dialog(&f.page, (1200.0, 800.0), &on_action, look))
}

/// ts: work can be added, waiting with a reason, marked done, undone and dismissed through accessible controls
#[test]
fn work_can_be_added_waiting_with_a_reason_marked_done_undone_and_dismissed_through_accessible_controls() {
    let mut h = mount_with(OwFixture::new(vec![]), view);
    h.click("ow-open-add");
    h.settle();
    h.update(|s, _| {
        let ed = s.page.editor.as_mut().unwrap();
        ed.set_title("Review invoice");
        ed.set_note("Compare the totals.");
    });
    h.settle();
    h.click("ow-editor-submit");
    h.settle();

    h.click("ow-edit-work-1");
    h.settle();
    h.update(|s, _| s.page.editor.as_mut().unwrap().state = "waiting".to_owned());
    h.settle();
    assert!(states(&h, "button", "Save work").iter().any(|s| s == "disabled"));

    h.update(|s, _| s.page.editor.as_mut().unwrap().waiting_reason = "Waiting for the receipt".to_owned());
    h.settle();
    h.click("ow-editor-submit");
    h.settle();
    assert!(all_text(&h).contains("Waiting · Waiting for the receipt"));

    h.click("ow-done-work-1");
    h.settle();
    h.click("ow-toggle-history");
    h.settle();
    assert!(all_text(&h).contains("Marked done by you"));

    h.click("ow-undo-work-1");
    h.update(|s, _| s.page.show_history = false);
    h.settle();
    assert!(all_text(&h).contains("Waiting · Waiting for the receipt"));

    h.click("ow-dismiss-work-1");
    h.settle();
    assert!(all_text(&h).contains("No open work"));
    assert_eq!(h.state().host.items[0].state, "dismissed");
}

/// ts: durable Undo remains available after remount and Undo Add retains the item as dismissed
#[test]
fn durable_undo_remains_available_after_remount_and_undo_add_retains_the_item_as_dismissed() {
    let mut h = mount_with(OwFixture::new(vec![]), view);
    h.click("ow-open-add");
    h.settle();
    h.update(|s, _| s.page.editor.as_mut().unwrap().set_title("Review invoice"));
    h.settle();
    h.click("ow-editor-submit");
    h.settle();
    let id = h.state().host.items[0].id.clone();
    assert!(has_role_name(&h, "button", "Undo last change to Review invoice"));

    h.click("ow-undo-work-1");
    h.settle();
    assert!(all_text(&h).contains("No open work"));
    assert_eq!(h.state().host.items[0].id, id);
    assert_eq!(h.state().host.items[0].state, "dismissed");
}

/// ts: a lost Add response survives remount and replays one identity while preserving a later phone edit
#[test]
fn a_lost_add_response_survives_remount_and_replays_one_identity_while_preserving_a_later_phone_edit() {
    let mut f = OwFixture::new(vec![]);
    f.drop_first_reply_with_phone_edit = true;
    let mut h = mount_with(f, view);
    h.click("ow-open-add");
    h.settle();
    h.update(|s, _| s.page.editor.as_mut().unwrap().set_title("Review invoice"));
    h.settle();
    h.click("ow-editor-submit");
    h.settle();
    assert!(all_text(&h).contains("Reply lost."));
    assert_eq!(h.state().journal.pending(BOT_ID).len(), 1);
    assert!(states(&h, "textbox", "Work title").iter().any(|s| s == "disabled"));

    let mid = h.state().journal.pending(BOT_ID)[0].mutation.mutation_id().to_owned();
    h.click(&format!("ow-retry-{mid}"));
    h.settle();
    assert!(h.state().journal.pending(BOT_ID).is_empty());
    assert_eq!(h.state().ids.len(), 2);
    assert_eq!(h.state().ids[0], h.state().ids[1]);
    assert_eq!(h.state().host.items.len(), 1);
    assert_eq!(h.state().host.items[0].note, "A newer note from the phone.");
}

/// ts: unavailable and a later definitive refusal cannot discard an earlier uncertain mutation
#[test]
fn unavailable_and_a_later_definitive_refusal_cannot_discard_an_earlier_uncertain_mutation() {
    let mut f = OwFixture::new(vec![]);
    f.unavailable_then_stale = true;
    let mut h = mount_with(f, view);
    h.click("ow-open-add");
    h.settle();
    h.update(|s, _| s.page.editor.as_mut().unwrap().set_title("Review invoice"));
    h.settle();
    h.click("ow-editor-submit");
    h.settle();
    assert!(all_text(&h).contains("Publication outcome is unknown"));
    let mid = h.state().journal.pending(BOT_ID)[0].mutation.mutation_id().to_owned();

    h.click(&format!("ow-retry-{mid}"));
    h.settle();
    assert!(all_text(&h).contains("earlier outcome is still unconfirmed"));
    assert_eq!(h.state().journal.pending(BOT_ID)[0].mutation.mutation_id(), mid);
    assert!(states(&h, "textbox", "Work title").iter().any(|s| s == "disabled"));

    h.click(&format!("ow-retry-{mid}"));
    h.settle();
    assert!(h.state().journal.pending(BOT_ID).is_empty());
    assert_eq!(h.state().host.items.len(), 1);
    assert_eq!(h.state().ids[0], h.state().ids[1]);
}

/// ts: a revision conflict preserves the draft and requires explicit review before saving against the newer version
#[test]
fn a_revision_conflict_preserves_the_draft_and_requires_explicit_review_before_saving_against_the_newer_version() {
    let mut h = mount_with(OwFixture::new(vec![make_item("work-1")]), view);
    h.click("ow-edit-work-1");
    h.settle();
    h.update(|s, _| s.page.editor.as_mut().unwrap().set_note("My unsaved note"));
    h.update(|s, _| s.phone_edit());
    h.settle();
    h.click("ow-editor-submit");
    h.settle();

    assert!(all_text(&h).contains("Work changed elsewhere"));
    assert_eq!(h.state().page.editor.as_ref().unwrap().note, "My unsaved note");
    assert!(states(&h, "button", "Save work").iter().any(|s| s == "disabled"));

    h.click("ow-keep-edits");
    h.settle();
    h.click("ow-editor-submit");
    h.settle();
    assert_eq!(h.state().host.items[0].note, "My unsaved note");
}

/// ts: Stop and dismiss waits for host acknowledgement and retries the same Stop without marking work done
#[test]
fn stop_and_dismiss_waits_for_host_acknowledgement_and_retries_the_same_stop_without_marking_work_done() {
    let mut linked = make_item("work-1");
    linked.state = "waiting".to_owned();
    linked.waiting_reason = Some("The run is unfinished".to_owned());
    linked.execution = OpenWorkExecution { state: "running".to_owned(), can_stop: true, blocked_reason: None };
    let mut other = make_item("work-2");
    other.title = "Unrelated work".to_owned();
    let mut h = mount_with(OwFixture::new(vec![linked, other]), view);

    h.click("ow-stop-dismiss-work-1");
    h.settle();
    assert!(all_text(&h).contains("Stop is awaiting acknowledgement. Check the same request"));
    assert_eq!(h.state().host.items[0].state, "waiting");
    assert!(h.state().host.items[0].completion.is_none());
    assert_eq!(h.state().journal.pending(BOT_ID).len(), 1);

    h.update(|s, _| s.stop_acknowledged = true);
    let mid = h.state().journal.pending(BOT_ID)[0].mutation.mutation_id().to_owned();
    h.click(&format!("ow-retry-{mid}"));
    h.settle();
    assert!(h.state().journal.pending(BOT_ID).is_empty());
    assert_eq!(h.state().ids[0], h.state().ids[1]);
    assert_eq!(h.state().host.items[0].state, "dismissed");
    assert_eq!(h.state().host.items[1].state, "open");
}

/// ts: a Stop pending on another device prevents new item mutations until acknowledged
#[test]
fn a_stop_pending_on_another_device_prevents_new_item_mutations_until_acknowledged() {
    let mut linked = make_item("work-1");
    linked.execution = OpenWorkExecution { state: "stopping".to_owned(), can_stop: false, blocked_reason: None };
    linked.last_stop = Some(OpenWorkStop {
        mutation_id: "other-stop".to_owned(),
        state: "uncertain".to_owned(),
        requested_at: 100,
        finished_at: None,
    });
    let mut f = OwFixture::new(vec![linked]);
    f.page.snapshot.undo.push(OpenWorkUndoHandle {
        item_id: "work-1".to_owned(),
        mutation_id: "prev-1".to_owned(),
        expected_revision: "item-1".to_owned(),
        expires_at: 99_999_999,
    });
    let mut h = mount_with(f, view);
    for name in
        ["Edit work Review invoice", "Mark done", "Dismiss without stopping", "Undo last change to Review invoice"]
    {
        assert!(states(&h, "button", name).iter().any(|s| s == "disabled"), "{name} should be disabled");
    }
    assert!(h.state().ids.is_empty());

    h.update(|s, _| {
        s.page.snapshot.items[0].execution =
            OpenWorkExecution { state: "idle".to_owned(), can_stop: false, blocked_reason: None }
    });
    h.update(|s, _| s.page.snapshot.items[0].last_stop.as_mut().unwrap().state = "stopped".to_owned());
    h.settle();
    assert!(!states(&h, "button", "Mark done").iter().any(|s| s == "disabled"));
}

/// ts: an editor opened before another device's Stop cannot publish while acknowledgement is pending
#[test]
fn an_editor_opened_before_another_devices_stop_cannot_publish_while_acknowledgement_is_pending() {
    let mut h = mount_with(OwFixture::new(vec![make_item("work-1")]), view);
    h.click("ow-edit-work-1");
    h.settle();
    h.update(|s, _| s.page.editor.as_mut().unwrap().set_title("Keep my draft"));
    h.update(|s, _| {
        s.page.snapshot.items[0].execution =
            OpenWorkExecution { state: "stopping".to_owned(), can_stop: false, blocked_reason: None }
    });
    h.update(|s, _| {
        s.page.snapshot.items[0].last_stop = Some(OpenWorkStop {
            mutation_id: "other-stop".to_owned(),
            state: "requested".to_owned(),
            requested_at: 100,
            finished_at: None,
        });
    });
    h.settle();
    assert!(states(&h, "button", "Save work").iter().any(|s| s == "disabled"));
    assert_eq!(h.state().page.editor.as_ref().unwrap().title, "Keep my draft");
    assert!(!states(&h, "button", "Cancel").iter().any(|s| s == "disabled"));
}

/// ts: an accepted Stop response without its acknowledgement retains the exact saved request
#[test]
fn an_accepted_stop_response_without_its_acknowledgement_retains_the_exact_saved_request() {
    let mut linked = make_item("work-1");
    linked.execution = OpenWorkExecution { state: "running".to_owned(), can_stop: true, blocked_reason: None };
    let mut f = OwFixture::new(vec![linked]);
    f.drop_stop_ack_once = true;
    let mut h = mount_with(f, view);
    h.click("ow-stop-dismiss-work-1");
    h.settle();
    assert!(all_text(&h).contains("Stop is awaiting acknowledgement. Check the same request"));
    assert_eq!(h.state().journal.pending(BOT_ID).len(), 1);
    assert_eq!(h.state().host.items[0].state, "open");

    h.update(|s, _| s.stop_acknowledged = true);
    let mid = h.state().journal.pending(BOT_ID)[0].mutation.mutation_id().to_owned();
    h.click(&format!("ow-retry-{mid}"));
    h.settle();
    assert!(h.state().journal.pending(BOT_ID).is_empty());
    assert_eq!(h.state().ids[0], h.state().ids[1]);
    assert_eq!(h.state().host.items[0].state, "dismissed");
}

/// ts: source and result controls open actual text as data without interpreting markup
#[test]
fn source_and_result_controls_open_actual_text_as_data_without_interpreting_markup() {
    let mut linked = make_item("work-1");
    linked.links = vec![
        OpenWorkLink {
            kind: "source".to_owned(),
            submission_id: Some("1".to_owned()),
            entry_id: Some("2".to_owned()),
            exchange_id: None,
        },
        OpenWorkLink {
            kind: "result".to_owned(),
            submission_id: Some("1".to_owned()),
            entry_id: Some("3".to_owned()),
            exchange_id: None,
        },
    ];
    let mut h = mount_with(OwFixture::new(vec![linked]), view);
    h.click("ow-ev-work-1-source");
    h.settle();
    assert!(has_role_name(&h, "dialog", "Original invoice request"));
    assert!(all_text(&h).contains("Compare <invoice> totals with the order."));
    h.click("ow-evidence-close");
    h.settle();
    h.click("ow-ev-work-1-result");
    h.settle();
    assert!(all_text(&h).contains("The totals differ by 20."));
}

/// ts: a device storage failure prevents transmission and keeps the editable draft
#[test]
fn a_device_storage_failure_prevents_transmission_and_keeps_the_editable_draft() {
    let mut f = OwFixture::new(vec![]);
    f.journal.storage_full = true;
    let mut h = mount_with(f, view);
    h.click("ow-open-add");
    h.settle();
    h.update(|s, _| s.page.editor.as_mut().unwrap().set_title("Review invoice"));
    h.settle();
    h.click("ow-editor-submit");
    h.settle();
    assert!(all_text(&h).contains("Device storage is full."));
    assert!(h.state().ids.is_empty());
    assert_eq!(h.state().page.editor.as_ref().unwrap().title, "Review invoice");

    h.update(|s, _| s.journal.storage_full = false);
    h.click("ow-editor-submit");
    h.settle();
    assert_eq!(h.state().host.items.len(), 1);
}

/// ts: confirmation in one window cannot erase another window's uncertain change
#[test]
fn confirmation_in_one_window_cannot_erase_another_windows_uncertain_change() {
    let mut f = OwFixture::new(vec![]);
    let m1 = BotOpenWorkMutation::Add {
        mutation_id: "win-1".to_owned(),
        expected_revision: "snapshot-1".to_owned(),
        title: "Review invoice".to_owned(),
        note: String::new(),
    };
    let m2 = BotOpenWorkMutation::Add {
        mutation_id: "win-2".to_owned(),
        expected_revision: "snapshot-1".to_owned(),
        title: "Other window".to_owned(),
        note: String::new(),
    };
    f.journal.record(BOT_ID, m1, 1_000).unwrap();
    f.journal.record(BOT_ID, m2.clone(), 1_001).unwrap();
    // Window 1 clears only its own key; window 2's entry remains intact!
    f.journal.clear_one(BOT_ID, "win-1");
    assert_eq!(f.journal.pending(BOT_ID).len(), 1);
    assert_eq!(f.journal.pending(BOT_ID)[0].mutation.mutation_id(), "win-2");
}

/// ts: editing text respects both scalar and UTF-8 bounds without cutting an emoji
#[test]
fn editing_text_respects_both_scalar_and_utf_8_bounds_without_cutting_an_emoji() {
    let mut h = mount_with(OwFixture::new(vec![]), view);
    h.click("ow-open-add");
    h.settle();
    h.update(|s, _| {
        let ed = s.page.editor.as_mut().unwrap();
        ed.set_title(&"😀".repeat(161));
        ed.set_note(&"界".repeat(1_000));
    });
    h.settle();
    assert_eq!(h.state().page.editor.as_ref().unwrap().title, "😀".repeat(160));
    assert_eq!(h.state().page.editor.as_ref().unwrap().note, "界".repeat(682));

    h.click("ow-editor-submit");
    h.settle();
    assert!(all_text(&h).contains("Added here"));
    assert_eq!(h.state().host.items[0].title, "😀".repeat(160));
    assert_eq!(h.state().host.items[0].note, "界".repeat(682));
}

/// rust-only: `bot-open-work-page.tsx:250-420`: every kind of link and source the computer sends is
/// read, and each row says where its work came from, what its run does and what can be done about it.
#[test]
fn work_from_routines_and_bot_exchanges_is_read_and_can_be_stopped_or_followed() {
    let items: Vec<BotOpenWorkItem> = serde_json::from_value(serde_json::json!([
        {
            "id": "a", "revision": "1", "title": "Send the report", "note": "To the team.", "state": "waiting",
            "waitingReason": "The printer", "createdAt": 1, "updatedAt": 1,
            "source": { "kind": "routine", "submissionId": "s", "entryId": "e", "routineId": "r", "runId": "u" },
            "links": [{ "kind": "routine", "routineId": "r", "runId": "u" }, { "kind": "issue", "issueId": "i" }],
            "execution": { "state": "running", "canStop": true }
        },
        {
            "id": "b", "revision": "1", "title": "Ask Beta", "note": "", "state": "open", "createdAt": 1,
            "updatedAt": 1,
            "source": { "kind": "peer", "exchangeId": "x-1", "role": "outgoing", "peerBotId": "beta" },
            "links": [{ "kind": "peer", "exchangeId": "x-1", "peerBotId": "beta" }],
            "execution": { "state": "queued", "canStop": false, "blockedReason": "mixed_inputs" }
        }
    ]))
    .expect("the computer's items");
    let mut h = mount_with(OwFixture::new(items), view);
    let shown = all_text(&h);
    for line in [
        "Waiting · The printer · Running",
        "From an accepted routine",
        "Open · Queued",
        "Waiting on a Bot exchange",
        "This run includes another input, so its work cannot be stopped separately here.",
    ] {
        assert!(shown.contains(line), "{line} is missing in {shown}");
    }
    for key in ["ow-stop-a", "ow-exchange-b-x-1"] {
        h.click(key);
        h.settle();
    }
    let asked = [BotOpenWorkAction::Stop("a".to_owned()), BotOpenWorkAction::ViewExchange("x-1".to_owned())];
    assert_eq!(h.state().asked, asked);
    assert!(h.by_key("ow-stop-b").is_none(), "nothing to stop there");
}

/// rust-only: `bot-open-work-page.tsx:167-205`: State is a list in the editor, and Waiting asks why.
#[test]
fn the_editor_offers_the_states_and_asks_what_waiting_work_waits_for() {
    let mut h = mount_with(OwFixture::new(vec![make_item("work-1")]), view);
    h.click("ow-edit-work-1");
    h.settle();
    assert!(h.by_key("ow-open-add").is_none(), "one editor at a time");
    assert!(h.by_key("ow-reason-input").is_none());
    assert!(states(&h, "button", "Save work").iter().any(|s| s == "disabled"), "nothing changed yet");
    h.click("ow-state");
    h.settle();
    h.click("ow-state-list-waiting");
    h.settle();
    assert_eq!(h.state().page.editor.as_ref().unwrap().state, "waiting");
    assert!(has_role_name(&h, "textbox", "Waiting reason"));
}
