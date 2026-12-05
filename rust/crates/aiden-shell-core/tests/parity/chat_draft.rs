//! port-of: renderer/lib/chat-draft.test.ts
//!
//! The TS module state is one [`ChatDrafts`] registry per test; `await flush()` is
//! `drafts.flush()`, and a `retainChatDraft` release function is `drafts.release(&mut hold)`.

use std::cell::Cell;
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use aiden_core::SequentialIds;
use aiden_shell_core::drafts::{ChatDraftGitMode, CreateDraftOptions, DraftError};

use crate::drafts_support::{ScriptedIds, fixture, fixture_with};

fn seeded(text: &str) -> CreateDraftOptions {
    CreateDraftOptions { initial_text: Some(text.into()), ..Default::default() }
}

/// ts: new drafts can participate in privacy-filtered lifecycle events
#[test]
fn new_drafts_privacy_filtered() {
    let accepted = "550e8400-e29b-41d4-a716-446655440000";
    let rejected = "d2492706-6417-42f1-974d-0c12a2fad0b4";
    let ids =
        ScriptedIds { script: Mutex::new(vec![rejected.into(), accepted.into()]), fallback: SequentialIds::new(1, 0) };
    // `isSafeSubagentIdentifier` is injected; this one refuses the first id the source draws.
    let mut f = fixture_with(Arc::new(ids), move |id| id != rejected);
    let draft = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap();
    assert_eq!(draft.chat.id, accepted);
    f.drafts.discard(&draft.chat.id);
}

/// ts: leaving an unsent draft drops its renderer-only state
#[test]
fn leaving_unsent_draft_drops_state() {
    let mut f = fixture();
    let draft = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap();
    let mut hold = f.drafts.retain(&draft.chat.id);
    f.drafts.update(&draft.chat.id, Some("workspace-b"), None).unwrap();
    assert_eq!(f.drafts.get(&draft.chat.id).unwrap().chat.workspace_id, "workspace-b");
    f.drafts.release(&mut hold);
    f.drafts.flush();
    assert!(f.drafts.get(&draft.chat.id).is_none());
}

/// ts: an empty draft left behind reopens blank at the same address; discarded, sent and unknown ones do not
#[test]
fn empty_left_draft_reopens() {
    let mut f = fixture();
    let left = f
        .drafts
        .create("workspace-a", CreateDraftOptions { git_mode: Some(ChatDraftGitMode::Worktree), ..Default::default() })
        .unwrap();
    let mut hold = f.drafts.retain(&left.chat.id);
    f.drafts.update(&left.chat.id, None, Some("Renamed before leaving")).unwrap();
    f.drafts.release(&mut hold);
    f.drafts.flush();
    assert!(f.drafts.get(&left.chat.id).is_none());
    let reopened = f.drafts.reopen_closed(&left.chat.id).unwrap();
    assert_eq!(reopened.chat.id, left.chat.id);
    assert_eq!(reopened.chat.workspace_id, "workspace-a");
    assert_eq!(reopened.chat.title, "New agent");
    assert_eq!(reopened.git_mode, ChatDraftGitMode::Worktree);
    assert_eq!(f.drafts.get(&left.chat.id), Some(&reopened));
    // An open draft is left alone.
    assert!(f.drafts.reopen_closed(&left.chat.id).is_none());
    assert_eq!(f.drafts.get(&left.chat.id), Some(&reopened));
    f.drafts.discard(&left.chat.id);
    assert!(f.drafts.reopen_closed(&left.chat.id).is_none(), "a draft closed on purpose stays closed");

    let sent = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap();
    let mut hold = f.drafts.retain(&sent.chat.id);
    f.drafts.begin_send(&sent.chat.id).unwrap();
    f.drafts.finish_send(&sent.chat.id, true);
    f.drafts.release(&mut hold);
    f.drafts.flush();
    assert!(f.drafts.reopen_closed(&sent.chat.id).is_none(), "a sent draft is a saved chat now");
    assert!(f.drafts.reopen_closed("never-a-draft").is_none());
    assert!(f.drafts.get("never-a-draft").is_none());
}

/// ts: an explicit entry point can seed only its new renderer draft
#[test]
fn entry_point_seeds_only_its_draft() {
    let mut f = fixture();
    let seeded_draft = f.drafts.create("workspace-a", seeded("Create an automation that ")).unwrap();
    let mut hold = f.drafts.retain(&seeded_draft.chat.id);
    let ordinary = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap();
    assert_eq!(seeded_draft.initial_text.as_deref(), Some("Create an automation that "));
    assert_eq!(ordinary.initial_text, None);
    assert_eq!(
        f.drafts.begin_send(&seeded_draft.chat.id).unwrap().initial_text.as_deref(),
        Some("Create an automation that ")
    );
    f.drafts.finish_send(&seeded_draft.chat.id, true);
    f.drafts.release(&mut hold);
    f.drafts.discard(&ordinary.chat.id);
}

/// ts: StrictMode release and reacquire does not discard the mounted draft
#[test]
fn release_and_reacquire_keeps_draft() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut first = f.drafts.retain(&id);
    f.drafts.release(&mut first);
    let mut second = f.drafts.retain(&id);
    f.drafts.flush();
    assert!(f.drafts.get(&id).is_some());
    f.drafts.release(&mut first); // cleanup is idempotent
    assert!(f.drafts.get(&id).is_some());
    f.drafts.release(&mut second);
    f.drafts.flush();
    assert!(f.drafts.get(&id).is_none());
}

/// ts: same-tick duplicate sends and settings edits are rejected while committing
#[test]
fn duplicate_sends_rejected() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut hold = f.drafts.retain(&id);
    f.drafts.update(&id, None, Some("Renamed draft")).unwrap();
    let submitted = f.drafts.begin_send(&id).unwrap();
    assert_eq!(submitted.chat.title, "Renamed draft");
    let again = f.drafts.begin_send(&id).unwrap_err();
    assert_eq!(again, DraftError::AlreadySending);
    assert!(again.to_string().contains("already being sent"));
    let edit = f.drafts.update(&id, Some("workspace-b"), None).unwrap_err();
    assert!(edit.to_string().contains("finish saving"));
    f.drafts.finish_send(&id, false);
    assert!(!f.drafts.get(&id).unwrap().sending);
    assert_eq!(f.drafts.get(&id).unwrap().chat.workspace_id, "workspace-a");
    f.drafts.release(&mut hold);
}

/// ts: an in-flight draft survives navigation until its operation settles
#[test]
fn in_flight_draft_survives_navigation() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut hold = f.drafts.retain(&id);
    f.drafts.begin_send(&id).unwrap();
    f.drafts.release(&mut hold);
    f.drafts.flush();
    assert!(f.drafts.get(&id).unwrap().sending);
    f.drafts.finish_send(&id, false);
    assert!(f.drafts.get(&id).is_none());
}

/// ts: successful promotion removes only the submitted draft and keeps its identity
#[test]
fn promotion_removes_only_submitted() {
    let mut f = fixture();
    let first = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap();
    let mut hold_first = f.drafts.retain(&first.chat.id);
    let second = f.drafts.create("workspace-b", CreateDraftOptions::default()).unwrap();
    let mut hold_second = f.drafts.retain(&second.chat.id);
    let submitted = f.drafts.begin_send(&first.chat.id).unwrap();
    assert_eq!(submitted.chat.id, first.chat.id);
    f.drafts.finish_send(&first.chat.id, true);
    assert!(f.drafts.get(&first.chat.id).is_none());
    assert_eq!(f.drafts.get(&second.chat.id), Some(&second));
    f.drafts.finish_send(&first.chat.id, false); // finally after success is harmless
    assert_eq!(f.drafts.get(&second.chat.id), Some(&second));
    f.drafts.release(&mut hold_first);
    f.drafts.release(&mut hold_second);
}

/// ts: discarding a draft drops its pointed-at design elements
#[test]
fn discard_drops_design_elements() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    f.host.0.borrow_mut().design_chips.insert(id.clone(), vec!["#a".into()]);
    f.drafts.discard(&id);
    assert!(!f.host.0.borrow().design_chips.contains_key(&id));
}

/// ts: draft mutation subscriptions are removable and failed navigation can discard
#[test]
fn subscriptions_removable() {
    let mut f = fixture();
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let listener = f.drafts.subscribe(move || c.set(c.get() + 1));
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    assert_eq!(changes.get(), 1);
    f.drafts.discard(&id);
    assert_eq!(changes.get(), 2);
    f.drafts.unsubscribe(listener);
    f.drafts.discard(&id);
    assert_eq!(changes.get(), 2);
}

/// ts: reopening an in-flight draft retains its busy state and unlocks on definite failure
#[test]
fn reopening_in_flight_keeps_busy() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut first = f.drafts.retain(&id);
    f.drafts.begin_send(&id).unwrap();
    f.drafts.release(&mut first);
    f.drafts.flush();
    let mut reopened = f.drafts.retain(&id);
    assert!(f.drafts.get(&id).unwrap().sending);
    assert_eq!(f.drafts.begin_send(&id).unwrap_err(), DraftError::AlreadySending);
    f.drafts.finish_send(&id, false);
    assert!(!f.drafts.get(&id).unwrap().sending);
    f.drafts.begin_send(&id).unwrap();
    f.drafts.finish_send(&id, true);
    f.drafts.release(&mut reopened);
}

/// ts: superseded new activations discard unowned drafts while preserving mounted and sending drafts
#[test]
fn superseded_activations_discard_unowned() {
    let mut f = fixture();
    let mounted = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap();
    let mut hold_mounted = f.drafts.retain(&mounted.chat.id);
    let sending = f.drafts.create("workspace-b", CreateDraftOptions::default()).unwrap();
    let mut hold_sending = f.drafts.retain(&sending.chat.id);
    f.drafts.begin_send(&sending.chat.id).unwrap();
    f.drafts.release(&mut hold_sending);
    f.drafts.flush();
    let superseded = f.drafts.create("workspace-c", CreateDraftOptions::default()).unwrap();
    let latest = f.drafts.create("workspace-d", CreateDraftOptions::default()).unwrap();
    assert!(f.drafts.get(&superseded.chat.id).is_none());
    assert_eq!(f.drafts.get(&mounted.chat.id), Some(&mounted));
    assert!(f.drafts.get(&sending.chat.id).unwrap().sending);
    assert_eq!(f.drafts.get(&latest.chat.id), Some(&latest));
    f.drafts.release(&mut hold_mounted);
    f.drafts.finish_send(&sending.chat.id, false);
    f.drafts.discard(&latest.chat.id);
    f.drafts.flush();
}

/// ts: only an open, empty, idle draft in the same workspace is reused
#[test]
fn only_open_empty_idle_reused() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let reusable = |f: &crate::drafts_support::Fixture, ws: &str| f.drafts.find_reusable(ws).map(|d| d.chat.id.clone());
    // Not yet mounted: about to be superseded, so never handed back.
    assert_eq!(reusable(&f, "workspace-a"), None);
    let mut hold = f.drafts.retain(&id);
    assert_eq!(reusable(&f, "workspace-a"), Some(id.clone()));
    assert_eq!(reusable(&f, "workspace-b"), None);

    f.drafts.set_has_content(&id, true);
    assert_eq!(reusable(&f, "workspace-a"), None, "typed text or attachments");
    f.drafts.set_has_content(&id, false);
    assert_eq!(reusable(&f, "workspace-a"), Some(id.clone()), "cleared again");

    f.drafts.update(&id, Some("workspace-b"), None).unwrap();
    assert_eq!(reusable(&f, "workspace-a"), None, "the draft moved away");
    assert_eq!(reusable(&f, "workspace-b"), Some(id.clone()));

    f.drafts.begin_send(&id).unwrap();
    assert_eq!(reusable(&f, "workspace-b"), None, "a sending draft is never reused");
    f.drafts.finish_send(&id, true);
    f.drafts.release(&mut hold);
    f.drafts.flush();
}

/// ts: a seeded draft starts with content, and content changes notify subscribers once
#[test]
fn seeded_draft_starts_with_content() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", seeded("Create an automation that ")).unwrap().chat.id;
    let mut hold = f.drafts.retain(&id);
    assert!(f.drafts.find_reusable("workspace-a").is_none());
    let changes = Rc::new(Cell::new(0));
    let c = changes.clone();
    let listener = f.drafts.subscribe(move || c.set(c.get() + 1));
    f.drafts.set_has_content(&id, true);
    assert_eq!(changes.get(), 0, "unchanged content state is not a change");
    f.drafts.set_has_content(&id, false);
    assert_eq!(changes.get(), 1);
    f.drafts.set_has_content("missing-draft", true);
    assert_eq!(changes.get(), 1);
    f.drafts.unsubscribe(listener);
    f.drafts.release(&mut hold);
    f.drafts.flush();
}

/// ts: composer focus reaches a mounted draft now and a later-mounted draft once
#[test]
fn composer_focus_reaches_drafts() {
    let mut f = fixture();
    let mounted_focus = Rc::new(Cell::new(0));
    let m = mounted_focus.clone();
    let mounted = f.drafts.subscribe_composer_focus("mounted", move || m.set(m.get() + 1));
    f.drafts.request_composer_focus("mounted");
    f.drafts.request_composer_focus("mounted");
    assert_eq!(mounted_focus.get(), 2, "every request for an open draft focuses it, e.g. a reused draft");
    f.drafts.unsubscribe_composer_focus("mounted", mounted);

    f.drafts.request_composer_focus("pending");
    let pending_focus = Rc::new(Cell::new(0));
    let p = pending_focus.clone();
    let pending = f.drafts.subscribe_composer_focus("pending", move || p.set(p.get() + 1));
    assert_eq!(pending_focus.get(), 1, "a draft that mounts after navigation takes the request");
    f.drafts.unsubscribe_composer_focus("pending", pending);
    let p = pending_focus.clone();
    let again = f.drafts.subscribe_composer_focus("pending", move || p.set(p.get() + 1));
    assert_eq!(pending_focus.get(), 1, "the pending request is consumed once");
    f.drafts.unsubscribe_composer_focus("pending", again);

    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    f.drafts.request_composer_focus(&id);
    f.drafts.discard(&id);
    let discarded_focus = Rc::new(Cell::new(0));
    let d = discarded_focus.clone();
    let discarded = f.drafts.subscribe_composer_focus(&id, move || d.set(d.get() + 1));
    assert_eq!(discarded_focus.get(), 0, "a discarded draft drops its pending focus");
    f.drafts.unsubscribe_composer_focus(&id, discarded);
}

fn ids(f: &mut crate::drafts_support::Fixture) -> Vec<String> {
    f.drafts.list().iter().map(|d| d.chat.id.clone()).collect()
}

/// ts: a draft with text outlives its view until it is sent or cleared; an empty one does not
#[test]
fn draft_with_text_outlives_view() {
    let mut f = fixture();
    let typed = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut hold_typed = f.drafts.retain(&typed);
    f.drafts.set_has_content(&typed, true);
    let empty = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut hold_empty = f.drafts.retain(&empty);
    f.drafts.release(&mut hold_typed);
    f.drafts.release(&mut hold_empty);
    f.drafts.flush();
    assert!(f.drafts.get(&empty).is_none());
    assert!(f.drafts.get(&typed).is_some(), "leaving a draft with text keeps it");
    assert_eq!(ids(&mut f), std::slice::from_ref(&typed));

    // Another New activation does not sweep it either.
    let next = f.drafts.create("workspace-b", CreateDraftOptions::default()).unwrap().chat.id;
    assert!(f.drafts.get(&typed).is_some());
    f.drafts.discard(&next);

    // Reopened and cleared, then left: now it goes.
    let mut reopened = f.drafts.retain(&typed);
    f.drafts.set_has_content(&typed, false);
    f.drafts.release(&mut reopened);
    f.drafts.flush();
    assert!(f.drafts.get(&typed).is_none());
    assert!(ids(&mut f).is_empty());

    // Reopened and sent: the committed draft goes away.
    let sent = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut hold_sent = f.drafts.retain(&sent);
    f.drafts.set_has_content(&sent, true);
    f.drafts.release(&mut hold_sent);
    f.drafts.flush();
    let mut reopened_sent = f.drafts.retain(&sent);
    f.drafts.begin_send(&sent).unwrap();
    f.drafts.finish_send(&sent, true);
    f.drafts.release(&mut reopened_sent);
    f.drafts.flush();
    assert!(f.drafts.get(&sent).is_none());
}

/// ts: a failed first send from a draft that was left keeps the draft and its text
#[test]
fn failed_first_send_keeps_draft() {
    let mut f = fixture();
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let mut hold = f.drafts.retain(&id);
    f.drafts.set_has_content(&id, true);
    f.drafts.begin_send(&id).unwrap();
    f.drafts.release(&mut hold);
    f.drafts.flush();
    f.drafts.finish_send(&id, false);
    assert!(!f.drafts.get(&id).unwrap().sending);
    f.drafts.discard(&id);
}

/// ts: the draft list is a stable snapshot between changes
#[test]
fn draft_list_stable_snapshot() {
    let mut f = fixture();
    let first = f.drafts.list();
    assert!(Rc::ptr_eq(&f.drafts.list(), &first));
    let id = f.drafts.create("workspace-a", CreateDraftOptions::default()).unwrap().chat.id;
    let second = f.drafts.list();
    assert!(!Rc::ptr_eq(&second, &first));
    assert!(Rc::ptr_eq(&f.drafts.list(), &second));
    f.drafts.discard(&id);
}

/// ts: closing and reopening an empty temporary draft via Back preserves ephemeral mode and excludes reuse
#[test]
fn temporary_draft_reopens_ephemeral() {
    let mut f = fixture();
    let draft = f.drafts.create("default", CreateDraftOptions { ephemeral: true, ..Default::default() }).unwrap();
    assert!(draft.chat.ephemeral);
    let mut hold = f.drafts.retain(&draft.chat.id);
    assert!(
        f.drafts.find_reusable("default").is_none(),
        "temporary drafts must never be reused by regular new-chat activations"
    );
    f.drafts.release(&mut hold);
    f.drafts.flush();
    assert!(f.drafts.get(&draft.chat.id).is_none());
    let reopened =
        f.drafts.reopen_closed(&draft.chat.id).expect("Back navigation should reopen the closed empty draft");
    assert_eq!(reopened.chat.workspace_id, "default");
    assert!(reopened.chat.ephemeral, "reopened temporary draft must retain ephemeral flag");
    f.drafts.discard(&reopened.chat.id);
}
