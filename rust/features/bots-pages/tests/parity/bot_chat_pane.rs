//! port-of: renderer/main/bots/bot-chat-pane.test.tsx

use std::collections::HashSet;
use std::rc::Rc;

use aiden_feature_bots_pages::approvals::{BotApprovalAlways, BotApprovalPrompt};
use aiden_feature_bots_pages::chat_pane::{
    BOT_ACCESS_CHANGED_TEXT, BotActivityStep, BotActivityWording, BotApprovalStatus, BotAskOption, BotAskQuestion,
    BotAvatarPose, BotCard, BotChatEffect, BotChatPaneAction, BotChatPaneEdits, BotChatPaneState, BotLiveActivity,
    BotLiveApply, BotLiveEvent, BotLiveEventKind, BotLiveSnapshot, BotPaneText, BotPendingQuestion, BotPendingSend,
    BotResumeAttempt, BotResumeJournal, BotResumeStatus, BotSpendingStatus, BotUsageLimitWait, PENDING_SEND_SETTLE_MS,
    bot_visible_send_ids, elapsed_label, match_bot_pending_sends, settle_bot_pending_sends, should_offer_auto_mode,
};
use aiden_feature_bots_pages::chat_pause::BotSessionState;
use aiden_feature_bots_pages::remote_bot_session::{
    BotPendingAccessRequest, BotPlanView, RemoteBotHandoff, RemoteBotPlanItem, RemoteBotPlanStep,
};
use aiden_feature_bots_pages::transcript_rows::{BotQueuedMessage, BotQueuedMode};
use aiden_feature_bots_pages::turns::{
    BotMessageKind, BotMessageStatusEntryData, BotMessageStatusOutcome, BotTranscriptEntry,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, Key, KeyEvent, Mods, TextEdit};

use super::{all_text, click_role, field, has_role_name, kit, mount_with, set_text, states, subtree_text};

mod issue_card;
mod look;
mod stopped_send;
mod waiting_cards;

struct PaneHarness {
    pane: BotChatPaneState,
    edits: BotChatPaneEdits,
    effects: Vec<BotChatEffect>,
    resume_status_reply: Result<BotResumeStatus, String>,
    hold_resume_status: bool,
    resume_status_calls: usize,
    panel_view: bool,
    panel_copy: bool,
}

impl PaneHarness {
    fn sync_edit(&mut self) {
        if self.edits.composer.text != self.pane.draft {
            self.edits.composer = TextEdit::new(self.pane.draft.clone());
        }
    }

    fn new(pane: BotChatPaneState) -> Self {
        let edits = BotChatPaneEdits {
            composer: TextEdit::new(pane.draft.clone()),
            question_custom: TextEdit::new(pane.question_custom.clone()),
            ..BotChatPaneEdits::default()
        };
        Self {
            pane,
            edits,
            effects: Vec::new(),
            resume_status_reply: Ok(BotResumeStatus::default()),
            hold_resume_status: false,
            resume_status_calls: 0,
            panel_view: false,
            panel_copy: false,
        }
    }

    fn dispatch(&mut self, action: BotChatPaneAction) {
        let effects = self.pane.dispatch(action, &mut self.edits);
        for effect in effects {
            self.handle_effect(effect);
        }
    }

    fn handle_effect(&mut self, effect: BotChatEffect) {
        match effect {
            BotChatEffect::ResumeStatus { submission_id, token, request_id, .. } => {
                self.resume_status_calls += 1;
                self.effects.push(BotChatEffect::ResumeStatus {
                    bot_id: self.pane.bot_id.clone(),
                    submission_id: submission_id.clone(),
                    token,
                    request_id: request_id.clone(),
                });
                if !self.hold_resume_status {
                    let reply = self.resume_status_reply.clone();
                    match self.pane.on_resume_status(&submission_id, token, &request_id, reply) {
                        Ok(aiden_feature_bots_pages::chat_pane::BotResumeStep::Resume(attempt)) => {
                            self.effects.push(BotChatEffect::Resume {
                                bot_id: attempt.bot_id.clone(),
                                submission_id: attempt.submission_id.clone(),
                                request_id: attempt.request_id.clone(),
                                acknowledgement: attempt.acknowledgement.clone(),
                            });
                        }
                        Ok(_) => {}
                        Err(err) => self.pane.error = Some(err),
                    }
                }
            }
            other => self.effects.push(other),
        }
    }

    fn resume_effects(&self) -> Vec<(String, String, aiden_feature_bots_pages::chat_pane::BotResumeAcknowledgement)> {
        self.effects
            .iter()
            .filter_map(|e| match e {
                BotChatEffect::Resume { request_id, submission_id, acknowledgement, .. } => {
                    Some((request_id.clone(), submission_id.clone(), acknowledgement.clone()))
                }
                _ => None,
            })
            .collect()
    }
}

fn view(s: &PaneHarness, _: &mut Cx<PaneHarness>) -> El {
    let (p, t, _) = kit();
    let cb: aiden_feature_bots_pages::ActionCallback<PaneHarness, BotChatPaneAction> =
        Rc::new(|st: &mut PaneHarness, action: BotChatPaneAction| st.dispatch(action));
    let mut root = aiden_feature_bots_pages::chat_pane::bot_chat_pane_view(
        &s.pane,
        &s.edits,
        |st: &mut PaneHarness| &mut st.edits,
        cb.clone(),
        Rc::new(|st: &mut PaneHarness, input: BotPaneText| match input {
            BotPaneText::Composer(text) => st.pane.draft = text,
            BotPaneText::QuestionCustom(text) => st.pane.question_custom = text,
            BotPaneText::FindQuery(_) => {}
        }),
        &p,
        &t,
    );
    if s.panel_view || s.panel_copy {
        let mut panel_children: Vec<El> = Vec::new();
        if s.panel_copy || (s.pane.panel_open && s.pane.panel_floating) {
            panel_children.push(aiden_feature_bots_pages::chat_pane::bot_panel_handoff(&s.pane, cb, &p, &t));
        }
        root = root
            .child(rune::col().key("test-bot-panel").role("complementary").label("Bot panel").children(panel_children));
    }
    root
}

fn mount(mut st: PaneHarness) -> Harness<PaneHarness> {
    let now = st.pane.now_ms;
    st.pane.on_mount(now);
    let mut h = mount_with(st, view);
    h.update(|s, _| s.pane.resolve_needs_you());
    h.settle();
    h
}

fn snapshot() -> BotLiveSnapshot {
    BotLiveSnapshot::empty("bot-1")
}

fn base_pane() -> BotChatPaneState {
    let mut pane = BotChatPaneState {
        bot_id: "bot-1".to_owned(),
        bot_name: "Planner".to_owned(),
        snapshot: Some(snapshot()),
        now_ms: 1_000_000,
        ..Default::default()
    };
    pane.approval_mode = "ask".to_owned();
    pane.has_judge_model = true;
    pane
}

fn pane_with(snap: BotLiveSnapshot) -> BotChatPaneState {
    let mut pane = base_pane();
    pane.snapshot = Some(snap);
    pane
}

fn mount_pane(pane: BotChatPaneState) -> Harness<PaneHarness> {
    mount(PaneHarness::new(pane))
}

fn user(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: None }
}

fn user_at(id: &str, text: &str, at: i64) -> BotTranscriptEntry {
    BotTranscriptEntry::User { id: id.to_owned(), text: text.to_owned(), image_count: 0, at: Some(at) }
}

fn assistant(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: text.to_owned(),
        tool_calls: Vec::new(),
        stop_reason: Some("stop".to_owned()),
        at: None,
    }
}

fn assistant_at(id: &str, text: &str, at: i64) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: text.to_owned(),
        tool_calls: Vec::new(),
        stop_reason: Some("stop".to_owned()),
        at: Some(at),
    }
}

fn tool_step(id: &str, text: &str) -> BotTranscriptEntry {
    BotTranscriptEntry::Assistant {
        id: id.to_owned(),
        text: text.to_owned(),
        tool_calls: vec![aiden_feature_bots_pages::activity_steps::BotTranscriptToolCall {
            id: format!("{id}-call"),
            name: "web_search".to_owned(),
            kind: aiden_feature_bots_pages::activity_steps::BotToolPhase::Searching,
            label: "Searched the web".to_owned(),
            detail: None,
            app: None,
        }],
        stop_reason: Some("toolUse".to_owned()),
        at: None,
    }
}

fn handoff(wait_id: &str, kind: &str, takes_note: bool) -> RemoteBotHandoff {
    RemoteBotHandoff {
        wait_id: wait_id.to_owned(),
        kind: kind.to_owned(),
        action: if kind == "sign_in" {
            "Sign in to github.com".to_owned()
        } else {
            "Enter the 2FA code for your bank".to_owned()
        },
        why: if kind == "sign_in" {
            Some("I need your GitHub account to read your issues.".to_owned())
        } else {
            Some("Only you get the code on your phone.".to_owned())
        },
        open_url: Some(if kind == "sign_in" {
            "https://github.com".to_owned()
        } else {
            "https://bank.example/verify".to_owned()
        }),
        origin: if kind == "sign_in" { Some("https://github.com".to_owned()) } else { None },
        target: if kind == "sign_in" { Some("browser".to_owned()) } else { None },
        takes_note,
        on_mac: false,
    }
}

fn pending_plan(status: &str) -> BotPlanView {
    BotPlanView {
        plan_id: "plan-1".to_owned(),
        bot_id: "bot-1".to_owned(),
        status: status.to_owned(),
        title: "Prepare the team calendar".to_owned(),
        why: "Keep everyone ready for next week.".to_owned(),
        steps: vec![RemoteBotPlanStep { text: "Create the team event".to_owned(), status: "pending".to_owned() }],
        items: vec![(
            "item-0".to_owned(),
            RemoteBotPlanItem {
                line: "Google Calendar · create events (up to 5)".to_owned(),
                details: vec![],
                used: Some(0),
                max: Some(5),
            },
        )],
        revision: 1,
        expires_at: None,
        from: Some("Jester".to_owned()),
    }
}

fn access_req() -> BotPendingAccessRequest {
    BotPendingAccessRequest {
        bot_id: "bot-1".to_owned(),
        wait_id: "access-attempt".to_owned(),
        tool_call_id: "access-call".to_owned(),
        target: "folder".to_owned(),
        label: "Taxes".to_owned(),
        place: Some("~/Documents/Taxes".to_owned()),
        why: "Prepare your return.".to_owned(),
        choices: vec!["not_now".to_owned(), "always".to_owned(), "once".to_owned()],
        approval_count: None,
    }
}

fn colour_question() -> BotPendingQuestion {
    BotPendingQuestion {
        bot_id: "bot-1".to_owned(),
        wait_id: "wait-1".to_owned(),
        tool_call_id: "tool-1".to_owned(),
        questions: vec![BotAskQuestion {
            question: "Which colour should the banner use?".to_owned(),
            header: "Colour".to_owned(),
            multi_select: false,
            options: vec![
                BotAskOption { label: "Blue".to_owned(), description: Some("Calm and cool.".to_owned()) },
                BotAskOption { label: "Red".to_owned(), description: Some("Loud and warm.".to_owned()) },
            ],
        }],
    }
}

fn emit(h: &mut Harness<PaneHarness>, kind: BotLiveEventKind) -> BotLiveApply {
    let mut outcome = BotLiveApply::Ignored;
    h.update(|s, _| {
        let (seq, epoch) = s
            .pane
            .snapshot
            .as_ref()
            .map(|snap| (snap.seq + 1, snap.epoch.clone()))
            .unwrap_or((1, "epoch-1".to_owned()));
        let ev = BotLiveEvent { bot_id: "bot-1".to_owned(), epoch, seq, kind };
        outcome = s.pane.on_live_event(&ev);
    });
    h.settle();
    outcome
}

fn emit_at(h: &mut Harness<PaneHarness>, epoch: &str, seq: u64, kind: BotLiveEventKind) -> BotLiveApply {
    let mut outcome = BotLiveApply::Ignored;
    h.update(|s, _| {
        let ev = BotLiveEvent { bot_id: "bot-1".to_owned(), epoch: epoch.to_owned(), seq, kind };
        outcome = s.pane.on_live_event(&ev);
    });
    h.settle();
    outcome
}

fn send_effects(h: &Harness<PaneHarness>) -> Vec<(String, String, bool)> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            BotChatEffect::Send { request_id, text, queue, .. } => Some((request_id.clone(), text.clone(), *queue)),
            _ => None,
        })
        .collect()
}

fn click_send(h: &mut Harness<PaneHarness>) {
    assert!(click_role(h, "button", "Send message"), "Send message button");
    h.settle();
}

fn approval_effects(h: &Harness<PaneHarness>) -> Vec<(String, String, Option<String>)> {
    h.state()
        .effects
        .iter()
        .filter_map(|e| match e {
            BotChatEffect::Approve { wait_id, decision, scope, .. } => {
                Some((wait_id.clone(), decision.clone(), scope.clone()))
            }
            _ => None,
        })
        .collect()
}

fn complete_approval_group(h: &mut Harness<PaneHarness>, waits: &[String], results: Vec<Result<bool, String>>) {
    h.update(|s, _| s.pane.on_approve_results(waits, results));
    h.settle();
}

/// ts: a reply still being written shows as its own bubble
#[test]
fn a_reply_still_being_written_shows_as_its_own_bubble() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.partial = Some("Checking your calendar now".to_owned());
    let h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Checking your calendar now"));
    assert!(!has_role_name(&h, "button", "Working"));
    assert!(!has_role_name(&h, "button", "Updates"));
}

/// ts: a Bot's A–E question shows its card, and submitting a chosen option answers it by wait id
#[test]
fn a_bots_a_e_question_shows_its_card_and_submitting_a_chosen_option_answers_it_by_wait_id() {
    let mut snap = snapshot();
    snap.question = Some(colour_question());
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    assert!(!has_role_name(&h, "textbox", "Message Planner"), "the card takes the composer's place");
    assert!(click_role(&mut h, "button", "Blue Calm and cool."));
    h.settle();
    assert_eq!(h.state().effects.len(), 0, "choosing an option selects it without answering yet");
    assert!(click_role(&mut h, "button", "Submit"));
    h.settle();
    let answer = h.state().effects.iter().find_map(|e| match e {
        BotChatEffect::AnswerQuestion { wait_id, response, .. } => Some((wait_id.clone(), response.clone())),
        _ => None,
    });
    let (wait_id, response) = answer.expect("answers by wait id");
    assert_eq!(wait_id, "wait-1");
    assert_eq!(response.prompt_id, "wait-1");
    assert_eq!(response.version, 1);
    assert_eq!(response.answers.len(), 1);
    assert_eq!(response.answers[0].question_index, 0);
    assert_eq!(response.answers[0].kind, "option");
    assert_eq!(response.answers[0].answer, "Blue");
}

/// ts: a question leaves the chat when the live view reports it settled, and its answer stays in the transcript
#[test]
fn a_question_leaves_the_chat_when_the_live_view_reports_it_settled_and_its_answer_stays_in_the_transcript() {
    let mut snap = snapshot();
    snap.question = Some(colour_question());
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    emit(&mut h, BotLiveEventKind::Question(None));
    assert!(!all_text(&h).contains("Which colour should the banner use?"));
    emit(
        &mut h,
        BotLiveEventKind::Entry(BotTranscriptEntry::QuestionAnswer {
            id: "qa1".to_owned(),
            text: "Blue".to_owned(),
            at: None,
        }),
    );
    assert!(all_text(&h).contains("Blue"));
    assert!(has_role_name(&h, "textbox", "Message Planner"), "the composer is back");
}

/// ts: a sequence gap re-subscribes and shows the fresh snapshot
#[test]
fn a_sequence_gap_re_subscribes_and_shows_the_fresh_snapshot() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Plan Lisbon")];
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Plan Lisbon"));
    let outcome = emit_at(&mut h, "epoch-1", 3, BotLiveEventKind::Entry(assistant("a1", "Here is a plan for Lisbon.")));
    assert_eq!(outcome, BotLiveApply::Resubscribe);
    // The host re-subscribes and gets a fresh snapshot.
    h.update(|s, _| {
        s.pane.begin_subscribe();
        let mut fresh = snapshot();
        fresh.seq = 3;
        fresh.entries = vec![user("u1", "Plan Lisbon"), assistant("a1", "Here is a plan for Lisbon.")];
        s.pane.on_snapshot(fresh);
    });
    h.settle();
    assert!(all_text(&h).contains("Here is a plan for Lisbon."));
    assert_eq!(h.state().pane.snapshot_loads, 2);
}

/// ts: a new epoch from a reopened Bot replaces the view with a fresh snapshot
#[test]
fn a_new_epoch_from_a_reopened_bot_replaces_the_view_with_a_fresh_snapshot() {
    let mut snap = snapshot();
    snap.entries = vec![assistant("a1", "Old session message")];
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Old session message"));
    let outcome = emit_at(&mut h, "epoch-2", 1, BotLiveEventKind::Partial(None));
    assert_eq!(outcome, BotLiveApply::Resubscribe);
    h.update(|s, _| {
        s.pane.begin_subscribe();
        let mut fresh = snapshot();
        fresh.epoch = "epoch-2".to_owned();
        fresh.seq = 7;
        fresh.entries = vec![assistant("a9", "Back after reopening")];
        s.pane.on_snapshot(fresh);
    });
    h.settle();
    assert!(all_text(&h).contains("Back after reopening"));
    assert!(!all_text(&h).contains("Old session message"));
}

/// ts: an interrupted Bot offers Resume and Dismiss, each sent once with a request id, and the card leaves on the click
#[test]
fn an_interrupted_bot_offers_resume_and_dismiss_each_sent_once_with_a_request_id_and_the_card_leaves_on_the_click() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None };
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    assert!(all_text(&h).contains("I got interrupted while working on this."));
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert!(!has_role_name(&h, "group", "Planner was interrupted"), "card leaves before main answers");
    let first = h.state().resume_effects();
    assert_eq!(first.len(), 1);
    let (first_id, _, _) = first[0].clone();
    assert!(first_id.len() == 36 && first_id.chars().filter(|c| *c == '-').count() == 4, "uuid request id: {first_id}");
    // Main answered still interrupted: the card comes back, and the next Resume is a new request.
    h.update(|s, _| {
        s.pane.on_resume_result(
            &first_id,
            Ok(BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None }),
            true,
        )
    });
    h.settle();
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    let effects = h.state().resume_effects();
    assert_eq!(effects.len(), 2);
    assert_ne!(effects[0].0, effects[1].0);
    // Main answered still interrupted again, then Dismiss is a distinct request id.
    let second_id = effects[1].0.clone();
    h.update(|s, _| {
        s.pane.on_resume_result(
            &second_id,
            Ok(BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None }),
            true,
        )
    });
    h.settle();
    assert!(click_role(&mut h, "button", "Dismiss"));
    h.settle();
    assert!(!has_role_name(&h, "group", "Planner was interrupted"));
    let dismiss_id = h.state().effects.iter().find_map(|e| match e {
        BotChatEffect::Dismiss { request_id, .. } => Some(request_id.clone()),
        _ => None,
    });
    let dismiss_id = dismiss_id.expect("dismiss sent");
    assert_ne!(dismiss_id, first_id);
    assert_ne!(dismiss_id, second_id);
}

/// ts: resuming an unconfirmed provider charge requires explicit confirmation and preserves that consent on retry
#[test]
fn resuming_an_unconfirmed_provider_charge_requires_explicit_confirmation_and_preserves_that_consent_on_retry() {
    let cost_receipt = format!("cost_{}", "a".repeat(64));
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "1".to_owned(), blocked: None };
    let mut st = PaneHarness::new(pane_with(snap));
    st.resume_status_reply = Ok(BotResumeStatus {
        requires_unknown_cost_acknowledgement: true,
        interrupted_submission_id: Some("1".to_owned()),
        cost_receipt_id: Some(cost_receipt.clone()),
    });
    let mut h = mount(st);
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert!(h.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").is_some(), "consent dialog");
    assert!(all_text(&h).contains("Resuming may incur another charge"));
    assert_eq!(h.state().resume_effects().len(), 0);
    let cancel = h.by_role("button", "Cancel").expect("Cancel");
    h.click_node(&cancel);
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 0);
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert!(h.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").is_some());
    let confirm = h.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").unwrap();
    let _ = confirm;
    // Click Resume inside the dialog (second button named Resume).
    let dialogs = h.all_by_role("button").into_iter().filter(|n| n.name() == Some("Resume")).collect::<Vec<_>>();
    assert!(!dialogs.is_empty());
    let confirm_btn = dialogs.last().unwrap().clone();
    h.click_node(&confirm_btn);
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 1);
    let first = h.state().resume_effects()[0].clone();
    assert!(first.2.acknowledge_unknown_cost);
    assert_eq!(first.2.expected_cost_receipt_id.as_deref(), Some(cost_receipt.as_str()));
    // First Resume fails: the saved request stays and the next Resume replays the same body.
    h.update(|s, _| s.pane.on_resume_result(&first.0, Err("Lost Resume acknowledgement.".to_owned()), false));
    h.settle();
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    let effects = h.state().resume_effects();
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0].0, effects[1].0, "same request id on retry");
    assert_eq!(effects[1].2, effects[0].2, "same consent on retry");
    assert!(effects[1].2.acknowledge_unknown_cost);
}

/// ts: a cost confirmation for an older interrupted input cannot resume a newer one
#[test]
fn a_cost_confirmation_for_an_older_interrupted_input_cannot_resume_a_newer_one() {
    let cost_receipt = format!("cost_{}", "a".repeat(64));
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut st = PaneHarness::new(pane_with(snap));
    st.resume_status_reply = Ok(BotResumeStatus {
        requires_unknown_cost_acknowledgement: true,
        interrupted_submission_id: Some("10".to_owned()),
        cost_receipt_id: Some(cost_receipt),
    });
    let mut h = mount(st);
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert!(h.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").is_some());
    emit(
        &mut h,
        BotLiveEventKind::State(BotSessionState::Interrupted { submission_id: "11".to_owned(), blocked: None }),
    );
    let dialog_texts: Vec<_> = h.all_by_role("button").into_iter().filter(|n| n.name() == Some("Resume")).collect();
    click_role(&mut h, "button", "Resume");
    h.settle();
    let _ = dialog_texts;
    // Clicking confirm for the stale dialog sends nothing.
    assert_eq!(h.state().resume_effects().len(), 0);
}

/// ts: a delayed ordinary Resume preflight cannot resume newer work or survive leaving the chat
#[test]
fn a_delayed_ordinary_resume_preflight_cannot_resume_newer_work_or_survive_leaving_the_chat() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut st = PaneHarness::new(pane_with(snap));
    st.hold_resume_status = true;
    let mut h = mount(st);
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    let first_req = h.state().pane.resume_status_requests.get("10").cloned().expect("preflight in flight");
    emit(
        &mut h,
        BotLiveEventKind::State(BotSessionState::Interrupted { submission_id: "11".to_owned(), blocked: None }),
    );
    h.update(|s, _| {
        let reply = Ok(BotResumeStatus::default());
        assert!(s.pane.on_resume_status("10", first_req.0, &first_req.1, reply).is_err(), "stale preflight is refused");
    });
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 0, "stale preflight resumes nothing");
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    let second_req = h.state().pane.resume_status_requests.get("11").cloned().expect("second preflight");
    h.update(|s, _| s.pane.on_leave());
    h.update(|s, _| {
        drop(s.pane.on_resume_status("11", second_req.0, &second_req.1, Ok(BotResumeStatus::default())));
    });
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 0, "leaving the chat invalidates the preflight");
    assert_eq!(h.state().resume_status_calls, 2);
}

/// ts: an unknown ordinary Resume survives remount and settles its original body before a new consent
#[test]
fn an_unknown_ordinary_resume_survives_remount_and_settles_its_original_body_before_a_new_consent() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut first = mount(PaneHarness::new(pane_with(snap.clone())));
    assert!(click_role(&mut first, "button", "Resume"));
    first.settle();
    assert_eq!(first.state().resume_effects().len(), 1);
    let original_id = first.state().resume_effects()[0].0.clone();
    first.update(|s, _| s.pane.on_resume_result(&original_id, Err("Lost ordinary Resume reply.".to_owned()), false));
    first.settle();
    assert!(first.by_role("button", "Retry saved Resume").is_some());
    let journal = first.state().pane.journal.clone();
    assert_eq!(journal.pending("bot-1").len(), 1);

    let mut st = PaneHarness::new({
        let mut pane = pane_with(snap);
        pane.journal = journal;
        pane
    });
    let cost_receipt = format!("cost_{}", "a".repeat(64));
    st.resume_status_reply = Ok(BotResumeStatus {
        requires_unknown_cost_acknowledgement: true,
        interrupted_submission_id: Some("10".to_owned()),
        cost_receipt_id: Some(cost_receipt),
    });
    let mut second = mount(st);
    assert!(click_role(&mut second, "button", "Retry saved Resume"));
    second.settle();
    let replay = second.state().resume_effects();
    assert_eq!(replay.len(), 1);
    assert_eq!(replay[0].0, original_id);
    assert!(!replay[0].2.acknowledge_unknown_cost);
    assert_eq!(second.state().resume_status_calls, 0, "retry sends its original body without preflight");
    second.update(|s, _| {
        s.pane.on_resume_result(
            &replay[0].0,
            Ok(BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None }),
            true,
        )
    });
    second.settle();
    assert_eq!(second.state().pane.journal.pending("bot-1").len(), 0);
    assert!(click_role(&mut second, "button", "Resume"));
    second.settle();
    assert_eq!(second.state().resume_status_calls, 1);
    assert!(second.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").is_some());
}

/// ts: an acknowledged Resume survives remount with its exact source, consent and UUID
#[test]
fn an_acknowledged_resume_survives_remount_with_its_exact_source_consent_and_uuid() {
    let cost_receipt = format!("cost_{}", "a".repeat(64));
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut st = PaneHarness::new(pane_with(snap.clone()));
    st.resume_status_reply = Ok(BotResumeStatus {
        requires_unknown_cost_acknowledgement: true,
        interrupted_submission_id: Some("10".to_owned()),
        cost_receipt_id: Some(cost_receipt),
    });
    let mut first = mount(st);
    assert!(click_role(&mut first, "button", "Resume"));
    first.settle();
    let confirm = first.all_by_role("button").into_iter().rfind(|n| n.name() == Some("Resume")).unwrap().clone();
    first.click_node(&confirm);
    first.settle();
    assert_eq!(first.state().resume_effects().len(), 1);
    let original = first.state().resume_effects()[0].clone();
    first.update(|s, _| s.pane.on_resume_result(&original.0, Err("Lost confirmed Resume reply.".to_owned()), false));
    first.settle();
    let journal = first.state().pane.journal.clone();
    let mut second_pane = pane_with(snap);
    second_pane.journal = journal;
    let mut second = mount(PaneHarness::new(second_pane));
    assert!(click_role(&mut second, "button", "Retry saved Resume"));
    second.settle();
    let effects = second.state().resume_effects();
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].0, original.0);
    assert_eq!(effects[0].1, "10");
    assert_eq!(effects[0].2, original.2);
    assert_eq!(second.state().resume_status_calls, 0);
    second.update(|s, _| {
        s.pane.on_resume_result(
            &effects[0].0,
            Ok(BotSessionState::Interrupted { submission_id: "11".to_owned(), blocked: None }),
            true,
        )
    });
    second.settle();
    assert_eq!(second.state().pane.journal.pending("bot-1").len(), 0);
}

/// ts: a consent dialog keeps its original receipt when another request on the same input becomes unknown
#[test]
fn a_consent_dialog_keeps_its_original_receipt_when_another_request_on_the_same_input_becomes_unknown() {
    let receipt_a = format!("cost_{}", "a".repeat(64));
    let receipt_b = format!("cost_{}", "b".repeat(64));
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut st = PaneHarness::new(pane_with(snap));
    st.resume_status_reply = Ok(BotResumeStatus {
        requires_unknown_cost_acknowledgement: true,
        interrupted_submission_id: Some("10".to_owned()),
        cost_receipt_id: Some(receipt_a.clone()),
    });
    let mut h = mount(st);
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert!(h.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").is_some());
    // The host's next preflight would now return a different receipt; the open dialog keeps A.
    h.update(|s, _| {
        s.resume_status_reply = Ok(BotResumeStatus {
            requires_unknown_cost_acknowledgement: true,
            interrupted_submission_id: Some("10".to_owned()),
            cost_receipt_id: Some(receipt_b.clone()),
        });
    });
    let confirm = h.all_by_role("button").into_iter().rfind(|n| n.name() == Some("Resume")).unwrap().clone();
    h.click_node(&confirm);
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 1);
    assert_eq!(h.state().resume_effects()[0].2.expected_cost_receipt_id.as_deref(), Some(receipt_a.as_str()));
    let first = h.state().resume_effects()[0].clone();
    h.update(|s, _| s.pane.on_resume_result(&first.0, Err("The prior cost decision changed.".to_owned()), false));
    h.settle();
    assert_eq!(h.state().pane.journal.pending("bot-1").len(), 1);
    assert!(click_role(&mut h, "button", "Retry saved Resume"));
    h.settle();
    let effects = h.state().resume_effects();
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[1].0, effects[0].0);
    assert_eq!(effects[1].2, effects[0].2);
    assert_eq!(h.state().resume_status_calls, 1, "settling A does not preflight or adopt B");
    h.update(|s, _| {
        s.pane.on_resume_result(
            &effects[1].0,
            Ok(BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None }),
            true,
        )
    });
    h.settle();
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert_eq!(h.state().resume_status_calls, 2);
    let confirm = h.all_by_role("button").into_iter().rfind(|n| n.name() == Some("Resume")).unwrap().clone();
    h.click_node(&confirm);
    h.settle();
    let effects = h.state().resume_effects();
    assert_eq!(effects.len(), 3);
    assert_eq!(effects[2].2.expected_cost_receipt_id.as_deref(), Some(receipt_b.as_str()));
}

/// ts: background visits invalidate held preflight and cost consent without sending Resume
#[test]
fn background_visits_invalidate_held_preflight_and_cost_consent_without_sending_resume() {
    let cost_receipt = format!("cost_{}", "a".repeat(64));
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut st = PaneHarness::new(pane_with(snap));
    st.hold_resume_status = true;
    let mut h = mount(st);
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    let req = h.state().pane.resume_status_requests.get("10").cloned().unwrap();
    h.update(|s, _| {
        s.pane.on_window_blur();
        s.pane.on_window_focus();
    });
    h.update(|s, _| {
        drop(s.pane.on_resume_status("10", req.0, &req.1, Ok(BotResumeStatus::default())));
    });
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 0);
    h.update(|s, _| {
        s.hold_resume_status = false;
        s.resume_status_reply = Ok(BotResumeStatus {
            requires_unknown_cost_acknowledgement: true,
            interrupted_submission_id: Some("10".to_owned()),
            cost_receipt_id: Some(cost_receipt),
        });
    });
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert!(h.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").is_some());
    h.update(|s, _| {
        s.pane.on_window_blur();
        s.pane.on_window_focus();
    });
    h.settle();
    assert!(h.by_role("alertdialog", "Resume Planner with an unconfirmed charge?").is_none());
    assert_eq!(h.state().resume_effects().len(), 0);
}

/// ts: an expired saved Resume remains unconfirmed and is never replaced or sent
#[test]
fn an_expired_saved_resume_remains_unconfirmed_and_is_never_replaced_or_sent() {
    let now = 1_000_000i64;
    let mut journal = BotResumeJournal::default();
    let old = journal
        .record(
            BotResumeAttempt {
                version: 1,
                bot_id: "bot-1".to_owned(),
                submission_id: "10".to_owned(),
                request_id: "11111111-1111-4111-8111-111111111111".to_owned(),
                acknowledgement: Default::default(),
                created_at: now - 24 * 60 * 60 * 1_000,
                attempts: 1,
            },
            false,
            now - 24 * 60 * 60 * 1_000,
        )
        .unwrap();
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut pane = pane_with(snap);
    pane.journal = journal;
    pane.now_ms = now;
    let mut h = mount(PaneHarness::new(pane));
    assert!(click_role(&mut h, "button", "Retry saved Resume"));
    h.settle();
    assert_eq!(h.state().pane.journal.pending("bot-1"), vec![old]);
    assert_eq!(h.state().resume_effects().len(), 0);
    assert_eq!(h.state().resume_status_calls, 0);
}

/// ts: Resume sends nothing when its exact request cannot be retained on this device
#[test]
fn resume_sends_nothing_when_its_exact_request_cannot_be_retained_on_this_device() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "10".to_owned(), blocked: None };
    let mut pane = pane_with(snap);
    pane.journal.storage_failed = true;
    let mut h = mount(PaneHarness::new(pane));
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert_eq!(h.state().resume_status_calls, 1);
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    assert_eq!(h.state().resume_effects().len(), 0);
    h.update(|s, _| s.pane.journal.storage_failed = false);
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 1);
}

/// ts: a Resume that fails brings the card back, and the next Resume replays the same request id
#[test]
fn a_resume_that_fails_brings_the_card_back_and_the_next_resume_replays_the_same_request_id() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None };
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    let first_id = h.state().resume_effects()[0].0.clone();
    h.update(|s, _| s.pane.on_resume_result(&first_id, Err("Bots are starting.".to_owned()), false));
    h.settle();
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    assert!(click_role(&mut h, "button", "Resume"));
    h.settle();
    let effects = h.state().resume_effects();
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0].0, effects[1].0, "main deduplicates the replay by its request id");
    h.update(|s, _| {
        s.pane.on_resume_result(&first_id, Ok(BotSessionState::Running { submission_id: "s1".to_owned() }), false)
    });
    h.settle();
    assert!(!has_role_name(&h, "group", "Planner was interrupted"));
}

/// ts: an interrupted Bot whose access changed points to Settings instead of resuming
#[test]
fn an_interrupted_bot_whose_access_changed_points_to_settings_instead_of_resuming() {
    let mut snap = snapshot();
    snap.state =
        BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: Some("access_changed".to_owned()) };
    let h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    assert!(all_text(&h).contains("This Bot's access changed. Review it in Settings."));
    assert!(!has_role_name(&h, "button", "Resume"));
    assert!(has_role_name(&h, "button", "Open Settings"));
    let _ = BOT_ACCESS_CHANGED_TEXT;
}

/// ts: a pending connect card offers Connect and Not now, and Not now is saved for the Bot
#[test]
fn a_pending_connect_card_offers_connect_and_not_now_and_not_now_is_saved_for_the_bot() {
    let mut snap = snapshot();
    snap.entries = vec![BotTranscriptEntry::ConnectCard {
        id: "c1".to_owned(),
        card: serde_json::json!({ "type": "connect_card", "pluginId": "gmail", "reason": "To read your replies", "status": "pending" }),
        at: None,
    }];
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Connect Gmail"));
    assert!(all_text(&h).contains("To read your replies"));
    assert!(has_role_name(&h, "button", "Connect Gmail"));
    assert!(click_role(&mut h, "button", "Not now for Gmail"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::DismissConnection { bot_id, plugin_id } if bot_id == "bot-1" && plugin_id == "gmail")));
}

/// ts: a connected card reads Connected and offers no actions
#[test]
fn a_connected_card_reads_connected_and_offers_no_actions() {
    let mut snap = snapshot();
    snap.entries = vec![BotTranscriptEntry::ConnectCard {
        id: "c1".to_owned(),
        card: serde_json::json!({ "type": "connect_card", "pluginId": "gmail", "reason": "To read your replies", "status": "connected" }),
        at: None,
    }];
    let h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Gmail"));
    assert!(all_text(&h).contains("Connected"));
    assert!(!has_role_name(&h, "button", "Not now for Gmail"));
}

/// ts: sends carry a fresh request id per message and go to the Bot's one conversation
#[test]
fn sends_carry_a_fresh_request_id_per_message_and_go_to_the_bots_one_conversation() {
    let mut h = mount_pane(base_pane());
    set_text(&mut h, "bcp-composer", "First question");
    click_send(&mut h);
    let first = send_effects(&h);
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].1, "First question");
    assert!(first[0].0.len() >= 16);
    // After ack, the draft is empty; send a second one.
    set_text(&mut h, "bcp-composer", "Second question");
    click_send(&mut h);
    let all = send_effects(&h);
    assert_eq!(all.len(), 2);
    assert_eq!(all[1].1, "Second question");
    assert_ne!(all[0].0, all[1].0);
}

/// ts: Stop ends the running reply through the runtime
#[test]
fn stop_ends_the_running_reply_through_the_runtime() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Stop generating"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Stop { bot_id } if bot_id == "bot-1")));
}

/// ts: a Bot without an AI model asks for one and sends nothing
#[test]
fn a_bot_without_an_ai_model_asks_for_one_and_sends_nothing() {
    let mut snap = snapshot();
    snap.state = BotSessionState::NeedsModel;
    let h = mount_pane(pane_with(snap));
    let txt = all_text(&h);
    assert!(txt.contains("Needs an AI model"));
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Send { .. })));
}

/// ts: a Bot over its monthly spending limit sends nothing until Allow more
#[test]
fn a_bot_over_its_monthly_spending_limit_sends_nothing_until_allow_more() {
    let mut pane = base_pane();
    pane.on_spending_status(Some(BotSpendingStatus {
        owner_kind: "bot".to_owned(),
        owner_id: "bot-1".to_owned(),
        period: "month".to_owned(),
        limit_usd: 20.0,
        extra_usd: 0.0,
        spent_usd: 20.4,
        state: "reached".to_owned(),
        period_start: None,
        period_end: None,
    }));
    let mut h = mount_pane(pane);
    let reached = "Planner reached its $20.00 spending limit this month.";
    assert_eq!(all_text(&h).matches(reached).count(), 2, "notice and composer status line");
    set_text(&mut h, "bcp-composer", "One more thing");
    h.focus("bcp-composer");
    h.press("Enter");
    h.settle();
    assert!(states(&h, "button", "Send message").iter().any(|s| s == "disabled"));
    assert_eq!(send_effects(&h).len(), 0);
    assert!(click_role(&mut h, "button", "Allow $20.00 more"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AllowMoreSpending { .. })));
    h.update(|s, _| {
        s.pane.on_spending_status(Some(BotSpendingStatus {
            owner_kind: "bot".to_owned(),
            owner_id: "bot-1".to_owned(),
            period: "month".to_owned(),
            limit_usd: 20.0,
            extra_usd: 20.0,
            spent_usd: 20.4,
            state: "under".to_owned(),
            period_start: None,
            period_end: None,
        }));
    });
    h.settle();
    assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "One more thing");
    click_send(&mut h);
    assert_eq!(send_effects(&h).len(), 1);
}

/// ts: the status slot shows one card: a spent limit outranks the person's pause, and a model problem outranks both
#[test]
fn the_status_slot_shows_one_card_a_spent_limit_outranks_the_persons_pause_and_a_model_problem_outranks_both() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Paused { since: 1_000, by: "mac".to_owned(), interrupted: None };
    let mut pane = pane_with(snap);
    pane.on_spending_status(Some(BotSpendingStatus {
        owner_kind: "bot".to_owned(),
        owner_id: "bot-1".to_owned(),
        period: "month".to_owned(),
        limit_usd: 20.0,
        extra_usd: 0.0,
        spent_usd: 20.4,
        state: "reached".to_owned(),
        period_start: None,
        period_end: None,
    }));
    let h = mount_pane(pane);
    assert!(h.by_role("button", "Allow $20.00 more").is_some());
    assert!(h.by_role("group", "Planner is paused.").is_none(), "the pause card waits behind the limit");

    let mut snap = snapshot();
    snap.state = BotSessionState::ModelError { message: "Sign in to Text Service again.".to_owned() };
    let mut pane = pane_with(snap);
    pane.on_spending_status(Some(BotSpendingStatus {
        owner_kind: "bot".to_owned(),
        owner_id: "bot-1".to_owned(),
        period: "month".to_owned(),
        limit_usd: 20.0,
        extra_usd: 0.0,
        spent_usd: 20.4,
        state: "reached".to_owned(),
        period_start: None,
        period_end: None,
    }));
    let h = mount_pane(pane);
    assert!(h.by_role("alert", "Planner can’t reach its AI model").is_some());
    assert!(h.by_role("button", "Allow $20.00 more").is_none());
}

/// ts: a Bot at its monthly limit can send again once its month starts over, without Allow more
#[test]
fn a_bot_at_its_monthly_limit_can_send_again_once_its_month_starts_over_without_allow_more() {
    let period_end = 1_000_000 + 300;
    let mut pane = base_pane();
    pane.on_spending_status(Some(BotSpendingStatus {
        owner_kind: "bot".to_owned(),
        owner_id: "bot-1".to_owned(),
        period: "month".to_owned(),
        limit_usd: 20.0,
        extra_usd: 0.0,
        spent_usd: 20.4,
        state: "reached".to_owned(),
        period_start: Some(period_end - 30 * 86_400_000),
        period_end: Some(period_end),
    }));
    let mut h = mount_pane(pane);
    assert_eq!(all_text(&h).matches("Planner reached its $20.00 spending limit this month.").count(), 2);
    h.update(|s, _| {
        s.pane.now_ms = period_end + 100;
        assert!(s.pane.spending_refetch_due(), "month rolled over");
        // The host re-reads spending when the period ends.
        s.pane.on_spending_status(Some(BotSpendingStatus {
            owner_kind: "bot".to_owned(),
            owner_id: "bot-1".to_owned(),
            period: "month".to_owned(),
            limit_usd: 20.0,
            extra_usd: 0.0,
            spent_usd: 0.0,
            state: "under".to_owned(),
            period_start: Some(period_end),
            period_end: Some(period_end + 30 * 86_400_000),
        }));
    });
    h.settle();
    set_text(&mut h, "bcp-composer", "New month");
    click_send(&mut h);
    assert_eq!(send_effects(&h).len(), 1);
}

/// ts: a connect card answered with Not now reads Not connected and stays put
#[test]
fn a_connect_card_answered_with_not_now_reads_not_connected_and_stays_put() {
    let mut snap = snapshot();
    snap.entries = vec![BotTranscriptEntry::ConnectCard {
        id: "c1".to_owned(),
        card: serde_json::json!({ "type": "connect_card", "pluginId": "gmail", "reason": "To read your replies", "status": "dismissed" }),
        at: None,
    }];
    let h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Gmail"));
    assert!(all_text(&h).contains("Not connected"));
    assert!(!has_role_name(&h, "button", "Connect Gmail"));
}

/// ts: the Bot's own progress message is a bubble at every level, and Quiet shows no tool rows
#[test]
fn the_bots_own_progress_message_is_a_bubble_at_every_level_and_quiet_shows_no_tool_rows() {
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "Am I free Friday?"),
        BotTranscriptEntry::Assistant {
            id: "a1".to_owned(),
            text: "Let me check your calendar.".to_owned(),
            tool_calls: vec![aiden_feature_bots_pages::activity_steps::BotTranscriptToolCall {
                id: "t1".to_owned(),
                name: "calendar".to_owned(),
                kind: aiden_feature_bots_pages::activity_steps::BotToolPhase::Working,
                label: "Used a tool".to_owned(),
                detail: None,
                app: None,
            }],
            stop_reason: Some("toolUse".to_owned()),
            at: None,
        },
        BotTranscriptEntry::ToolResult {
            id: "r1".to_owned(),
            tool_call_id: "t1".to_owned(),
            tool_name: "calendar".to_owned(),
            is_error: false,
            status: aiden_feature_bots_pages::activity_steps::BotToolResultStatus::Ok,
            at: None,
        },
        assistant("a2", "You are free all day Friday."),
    ];
    let h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Let me check your calendar."));
    assert!(all_text(&h).contains("You are free all day Friday."));
    assert!(!all_text(&h).contains("Used a tool"));
}

fn emit_prompt(h: &mut Harness<PaneHarness>, prompt: BotApprovalPrompt) {
    h.update(|s, _| s.pane.on_approval_prompt(prompt));
    h.settle();
}

fn choose_always(h: &mut Harness<PaneHarness>) {
    assert!(click_role(h, "button", "More ways to allow"));
    h.settle();
    let item = h.by_role("menuitem", "Always allow for Planner").expect("Always allow menuitem");
    h.click_node(&item);
    h.settle();
}

/// ts: a tool call that needs approval asks in the chat and answers by wait id
#[test]
fn a_tool_call_that_needs_approval_asks_in_the_chat_and_answers_by_wait_id() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "wait-7".to_owned(),
            tool_call_id: "call-7".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "Send the weekly update to the team.".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: None,
            auto_would_judge: false,
        },
    );
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_some());
    assert!(all_text(&h).contains("Send the weekly update to the team."));
    assert!(all_text(&h).contains("Planner is paused until you choose."));
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    assert_eq!(approval_effects(&h), vec![("wait-7".to_owned(), "allow".to_owned(), None)]);
    complete_approval_group(&mut h, &["wait-7".to_owned()], vec![Ok(true)]);
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_none());
    assert!(all_text(&h).contains("Allowed once"));
    assert_eq!(h.state().pane.approval_status, Some(BotApprovalStatus::Allow { scope: None }));
}

/// ts: identical waiting calls share one card, which answers every one of them
#[test]
fn identical_waiting_calls_share_one_card_which_answers_every_one_of_them() {
    let mut h = mount_pane(base_pane());
    let same = |wait_id: &str, tool_call_id: &str, args: Option<&str>, run: Option<&str>| BotApprovalPrompt {
        bot_id: "bot-1".to_owned(),
        wait_id: wait_id.to_owned(),
        tool_call_id: tool_call_id.to_owned(),
        tool_name: "send_email".to_owned(),
        summary: "send_email".to_owned(),
        arguments_hash: args.map(str::to_owned),
        run_hash: run.map(str::to_owned),
        always: None,
        auto_would_judge: false,
    };
    h.update(|s, _| {
        s.pane.on_approval_prompt(same("wait-1", "call-1", Some("args-ana"), Some("run-1")));
        s.pane.on_approval_prompt(same("wait-2", "call-2", Some("args-ana"), Some("run-1")));
        s.pane.on_approval_prompt(same("wait-3", "call-3", Some("args-bo"), Some("run-1")));
        s.pane.on_approval_prompt(same("wait-4", "call-4", Some("args-ana"), Some("run-2")));
        s.pane.on_approval_prompt(same("wait-5", "call-5", None, None));
    });
    h.settle();
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_some());
    assert!(all_text(&h).contains("1 of 4"), "the Needs-you slot counts the cards");
    assert!(click_role(&mut h, "button", "Deny"));
    h.settle();
    let effects = approval_effects(&h);
    assert_eq!(effects.len(), 2);
    assert_eq!(effects[0].0, "wait-1");
    assert_eq!(effects[1].0, "wait-2");
    assert!(effects.iter().all(|e| e.1 == "deny"));
    complete_approval_group(&mut h, &["wait-1".to_owned(), "wait-2".to_owned()], vec![Ok(true), Ok(true)]);
    assert!(all_text(&h).contains("1 of 3"));
}

/// ts: a shared card's answer removes only the waits it reached
#[test]
fn a_shared_cards_answer_removes_only_the_waits_it_reached() {
    let mut h = mount_pane(base_pane());
    for wait_id in ["wait-1", "wait-2"] {
        emit_prompt(
            &mut h,
            BotApprovalPrompt {
                bot_id: "bot-1".to_owned(),
                wait_id: wait_id.to_owned(),
                tool_call_id: format!("call-{wait_id}"),
                tool_name: "send_email".to_owned(),
                summary: "Send it.".to_owned(),
                arguments_hash: Some("args".to_owned()),
                run_hash: Some("run".to_owned()),
                always: None,
                auto_would_judge: false,
            },
        );
    }
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    assert_eq!(approval_effects(&h).iter().map(|e| e.0.clone()).collect::<Vec<_>>(), vec!["wait-1", "wait-2"]);
    complete_approval_group(&mut h, &["wait-1".to_owned(), "wait-2".to_owned()], vec![Ok(false), Ok(true)]);
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_some(), "card stays for wait-1");
    assert!(!states(&h, "button", "Allow once").iter().any(|s| s == "disabled"));
    assert!(h.all_by_role("alert").is_empty());
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    assert_eq!(approval_effects(&h).len(), 3);
    assert_eq!(approval_effects(&h)[2].0, "wait-1");
    complete_approval_group(&mut h, &["wait-1".to_owned()], vec![Ok(true)]);
    assert!(all_text(&h).contains("Allowed once"));
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_none());
}

/// ts: a shared card whose answer reached none of its waits says so and stays
#[test]
fn a_shared_card_whose_answer_reached_none_of_its_waits_says_so_and_stays() {
    let mut h = mount_pane(base_pane());
    for wait_id in ["wait-1", "wait-2"] {
        emit_prompt(
            &mut h,
            BotApprovalPrompt {
                bot_id: "bot-1".to_owned(),
                wait_id: wait_id.to_owned(),
                tool_call_id: format!("call-{wait_id}"),
                tool_name: "send_email".to_owned(),
                summary: "Send it.".to_owned(),
                arguments_hash: Some("args".to_owned()),
                run_hash: Some("run".to_owned()),
                always: None,
                auto_would_judge: false,
            },
        );
    }
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    complete_approval_group(
        &mut h,
        &["wait-1".to_owned(), "wait-2".to_owned()],
        vec![Ok(false), Err("The approval could not be sent.".to_owned())],
    );
    assert!(h.by_key("bcp-approval-error").is_some());
    assert!(all_text(&h).contains("The approval could not be sent."));
    assert!(!all_text(&h).contains("Allowed once"));
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_some());
}

/// ts: a card answered on another device collapses to No longer active, and a deny here to Denied
#[test]
fn a_card_answered_on_another_device_collapses_to_no_longer_active_and_a_deny_here_to_denied() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "wait-9".to_owned(),
            tool_call_id: "call-9".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "Send it.".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: None,
            auto_would_judge: false,
        },
    );
    h.update(|s, _| s.pane.on_approval_settled("wait-9"));
    h.settle();
    assert!(all_text(&h).contains("No longer active"));
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_none());

    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "wait-10".to_owned(),
            tool_call_id: "call-10".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "Send it.".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: None,
            auto_would_judge: false,
        },
    );
    assert!(click_role(&mut h, "button", "Deny"));
    h.settle();
    h.update(|s, _| s.pane.on_approval_settled("wait-10"));
    complete_approval_group(&mut h, &["wait-10".to_owned()], vec![Ok(true)]);
    assert!(all_text(&h).contains("Denied"));
    assert!(!all_text(&h).contains("No longer active"));
}

/// ts: Resume clicked twice, or Resume then Dismiss, sends one request until the first answers
#[test]
fn resume_clicked_twice_or_resume_then_dismiss_sends_one_request_until_the_first_answers() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None };
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Resume"));
    assert!(!click_role(&mut h, "button", "Resume"), "card is gone while main answers");
    assert!(!click_role(&mut h, "button", "Dismiss"), "card is gone while main answers");
    h.settle();
    assert_eq!(h.state().resume_effects().len(), 1);
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Dismiss { .. })));
    let id = h.state().resume_effects()[0].0.clone();
    h.update(|s, _| {
        s.pane.on_resume_result(
            &id,
            Ok(BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: None }),
            true,
        )
    });
    h.settle();
    assert!(click_role(&mut h, "button", "Dismiss"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Dismiss { .. })));
}

/// ts: an approval whose answer fails to send comes back so it can be answered again
#[test]
fn an_approval_whose_answer_fails_to_send_comes_back_so_it_can_be_answered_again() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "wait-8".to_owned(),
            tool_call_id: "call-8".to_owned(),
            tool_name: "share_image".to_owned(),
            summary: "Share the chart.".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: None,
            auto_would_judge: false,
        },
    );
    assert!(h.by_role("region", "Request from Planner: Review before Share image").is_some());
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    complete_approval_group(&mut h, &["wait-8".to_owned()], vec![Err("The approval could not be sent.".to_owned())]);
    assert!(all_text(&h).contains("The approval could not be sent."));
    assert!(!states(&h, "button", "Allow once").iter().any(|s| s == "disabled"));
    assert!(!all_text(&h).contains("Allowed once"));
}

/// ts: a Bot open in another Aiden window says so in plain words
#[test]
fn a_bot_open_in_another_aiden_window_says_so_in_plain_words() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Unavailable;
    let h = mount_pane(pane_with(snap));
    let txt = all_text(&h);
    assert_eq!(txt.matches("Bots are open in another Aiden window.").count(), 1);
    assert!(has_role_name(&h, "textbox", "Can’t send yet"));
    assert!(!txt.contains("held_by_live_process"));
    assert!(h.by_key("bcp-composer-readiness").is_some());
}

/// ts: a just-sent message shows the status line before any reply text arrives
#[test]
fn a_just_sent_message_shows_the_status_line_before_any_reply_text_arrives() {
    let mut pane = base_pane();
    pane.now_ms = 1_000_000;
    let mut h = mount(PaneHarness::new(pane));
    set_text(&mut h, "bcp-composer", "Plan Lisbon");
    click_send(&mut h);
    assert!(all_text(&h).contains("Plan Lisbon"));
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Getting ready");
}

/// ts: the status line follows live activity, and hides while the reply's words stream
#[test]
fn the_status_line_follows_live_activity_and_hides_while_the_replys_words_stream() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "What's on my list?")];
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity = Some(BotLiveActivity {
        phase: "reading".to_owned(),
        app: None,
        started_at: 1_000_000,
        step: Some(BotActivityStep {
            kind: "reading".to_owned(),
            label: "Reading".to_owned(),
            detail: Some("groceries.md".to_owned()),
        }),
    });
    let mut h = mount_pane(pane_with(snap));
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Reading, groceries.md");
    emit(
        &mut h,
        BotLiveEventKind::Activity(Some(BotLiveActivity {
            phase: "writing".to_owned(),
            app: None,
            started_at: 1_000_000,
            step: None,
        })),
    );
    emit(&mut h, BotLiveEventKind::Partial(Some("Eggs and milk.".to_owned())));
    assert!(h.by_key("bcp-status-line").is_none());
    assert!(!all_text(&h).contains("Writing"), "the words themselves are the signal");
}

/// ts: a long turn shows its elapsed time on the status line and one Stop, the composer's
#[test]
fn a_long_turn_shows_its_elapsed_time_on_the_status_line_and_one_stop_the_composers() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Do you have access to my messages?")];
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity =
        Some(BotLiveActivity { phase: "thinking".to_owned(), app: None, started_at: 1_000_000 - 25_000, step: None });
    let mut h = mount_pane(pane_with(snap));
    assert!(h.by_role("group", "Thinking").is_some(), "status line");
    assert_eq!(elapsed_label(1_000_000 - 25_000, 1_000_000).as_deref(), Some("25s"));
    assert!(all_text(&h).contains("· 25s"));
    let stop_buttons: Vec<_> =
        h.all_by_role("button").into_iter().filter(|b| b.name().is_some_and(|n| n.starts_with("Stop"))).collect();
    assert_eq!(stop_buttons.len(), 1);
    assert_eq!(stop_buttons[0].name(), Some("Stop generating"));
    h.click_node(&stop_buttons[0]);
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Stop { .. })));
}

/// ts: one status region stays mounted from an idle chat through streaming, so each new line is announced
#[test]
fn one_status_region_stays_mounted_from_an_idle_chat_through_streaming_so_each_new_line_is_announced() {
    let mut snap = snapshot();
    snap.entries = vec![assistant("a1", "Hi there.")];
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Hi there."));
    assert!(h.by_key("bot-status-announcement").is_some());
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "");
    emit(&mut h, BotLiveEventKind::State(BotSessionState::Running { submission_id: "s1".to_owned() }));
    emit(
        &mut h,
        BotLiveEventKind::Activity(Some(BotLiveActivity {
            phase: "writing".to_owned(),
            app: None,
            started_at: 1_000_000,
            step: None,
        })),
    );
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Writing");
    emit(&mut h, BotLiveEventKind::Partial(Some("Let me check.".to_owned())));
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "");
    let before = h
        .elements()
        .iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("bot-status-announcement")))
        .map(|e| e.path.clone());
    emit(
        &mut h,
        BotLiveEventKind::Activity(Some(BotLiveActivity {
            phase: "reading".to_owned(),
            app: None,
            started_at: 1_000_000,
            step: Some(BotActivityStep {
                kind: "reading".to_owned(),
                label: "Reading".to_owned(),
                detail: Some("notes.md".to_owned()),
            }),
        })),
    );
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Reading, notes.md");
    let after = h
        .elements()
        .iter()
        .find(|e| e.key.as_deref().is_some_and(|k| k.ends_with("bot-status-announcement")))
        .map(|e| e.path.clone());
    assert_eq!(before, after, "the same region announced both stretches");
}

/// ts: a Bot set to Always Thinking says Thinking while it reads
#[test]
fn a_bot_set_to_always_thinking_says_thinking_while_it_reads() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity = Some(BotLiveActivity {
        phase: "reading".to_owned(),
        app: None,
        started_at: 1_000_000,
        step: Some(BotActivityStep {
            kind: "reading".to_owned(),
            label: "Reading".to_owned(),
            detail: Some("groceries.md".to_owned()),
        }),
    });
    let mut pane = pane_with(snap);
    pane.wording = BotActivityWording::Thinking;
    let h = mount_pane(pane);
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Thinking");
}

/// ts: the status line stays through a tool that follows narration, even while that narration is still the partial
#[test]
fn the_status_line_stays_through_a_tool_that_follows_narration_even_while_that_narration_is_still_the_partial() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Tidy my notes")];
    snap.partial = Some("On it.".to_owned());
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity = Some(BotLiveActivity {
        phase: "reading".to_owned(),
        app: None,
        started_at: 1_000_000,
        step: Some(BotActivityStep {
            kind: "reading".to_owned(),
            label: "Reading".to_owned(),
            detail: Some("notes.md".to_owned()),
        }),
    });
    let h = mount_pane(pane_with(snap));
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Reading, notes.md");
}

/// ts: a deleted Bot's chat says it was not found instead of loading forever
#[test]
fn a_deleted_bots_chat_says_it_was_not_found_instead_of_loading_forever() {
    let mut pane = base_pane();
    pane.bot_found = false;
    pane.snapshot = None;
    let h = mount_pane(pane);
    assert!(all_text(&h).contains("Bot not found"));
}

/// ts: a chat that fails to open says so, and Try again opens it
#[test]
fn a_chat_that_fails_to_open_says_so_and_try_again_opens_it() {
    let mut pane = base_pane();
    pane.snapshot = None;
    let mut h = mount_pane(pane);
    h.update(|s, _| {
        s.pane.live_failed = Some("Bots are starting.".to_owned());
    });
    h.settle();
    assert!(h.by_role("alert", "This chat didn’t open").is_some());
    assert!(click_role(&mut h, "button", "Try again"));
    h.settle();
    assert_eq!(h.state().pane.snapshot_loads, 2);
    h.update(|s, _| {
        let mut snap = snapshot();
        snap.entries = vec![assistant("a1", "Welcome back.")];
        s.pane.on_snapshot(snap);
    });
    h.settle();
    assert!(all_text(&h).contains("Welcome back."));
}

/// ts: a renderer reload mid-reply shows the partial reply from the fresh snapshot
#[test]
fn a_renderer_reload_mid_reply_shows_the_partial_reply_from_the_fresh_snapshot() {
    let opening = "Story opening.\n\n";
    let fresh = format!("{opening}A woodland tale.\n\n");
    let continued = format!("{fresh}Once upon a time there was a fox.\n\n");
    let mut snap = snapshot();
    snap.seq = 3;
    snap.entries = vec![user("u1", "Tell me a story")];
    snap.partial = Some(opening.to_owned());
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    let h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Story opening."));
    // Reload: the view remounts before its new snapshot lands; an event arrives meanwhile.
    let mut pane2 = base_pane();
    pane2.snapshot = None;
    pane2.snapshot_loads = 1;
    let mut h2 = mount_pane(pane2);
    assert_eq!(
        emit_at(&mut h2, "epoch-1", 5, BotLiveEventKind::Partial(Some(continued.clone()))),
        BotLiveApply::Ignored
    );
    assert!(!all_text(&h2).contains("A woodland tale."));
    h2.update(|s, _| {
        let mut fresh_snap = snapshot();
        fresh_snap.seq = 4;
        fresh_snap.entries = vec![user("u1", "Tell me a story")];
        fresh_snap.partial = Some(fresh.clone());
        fresh_snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
        s.pane.on_snapshot(fresh_snap);
    });
    h2.settle();
    assert!(all_text(&h2).contains("A woodland tale."));
    assert!(all_text(&h2).contains("Once upon a time there was a fox."));
    emit_at(&mut h2, "epoch-1", 6, BotLiveEventKind::Partial(Some(format!("{continued}An owl joined the tale.\n\n"))));
    assert!(all_text(&h2).contains("An owl joined the tale."));
    assert_eq!(h2.state().pane.snapshot_loads, 1);
    assert_eq!(h.state().pane.snapshot_loads, 1);
}

/// ts: each round's narration is its own bubble before the answer
#[test]
fn each_rounds_narration_is_its_own_bubble_before_the_answer() {
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "Find flights"),
        tool_step("a1", "Searching airlines."),
        tool_step("a2", "Comparing prices."),
        assistant("a3", "TAP on Friday is cheapest."),
    ];
    let h = mount_pane(pane_with(snap));
    let txt = all_text(&h);
    assert!(txt.contains("Searching airlines."));
    assert!(txt.contains("Comparing prices."));
    assert!(txt.contains("TAP on Friday is cheapest."));
}

fn finished_search() -> Vec<BotTranscriptEntry> {
    vec![
        user_at("u1", "Find flights", 1_000),
        tool_step("a1", ""),
        BotTranscriptEntry::ToolResult {
            id: "r1".to_owned(),
            tool_call_id: "a1-call".to_owned(),
            tool_name: "web_search".to_owned(),
            is_error: false,
            status: aiden_feature_bots_pages::activity_steps::BotToolResultStatus::Ok,
            at: Some(5_000),
        },
        assistant_at("a2", "TAP on Friday is cheapest.", 19_000),
    ]
}

/// ts: tool activity is hidden by default; Show tool activity shows it, folded to one line once the run ended
#[test]
fn tool_activity_is_hidden_by_default_show_tool_activity_shows_it_folded_to_one_line_once_the_run_ended() {
    let mut snap = snapshot();
    snap.entries = finished_search();
    let mut pane = pane_with(snap);
    pane.stored_chat_activity_level = aiden_feature_bots_pages::transcript_rows::BotChatActivityLevel::Summary;
    let mut h = mount_pane(pane);
    assert!(all_text(&h).contains("TAP on Friday is cheapest."));
    assert!(h.by_role("button", "Worked for 18s · searched the web").is_none(), "hidden by default");
    h.update(|s, _| s.pane.show_tool_activity_setting = Some(true));
    h.settle();
    let recap = h.by_role("button", "Worked for 18s · searched the web").expect("recap line");
    assert!(!all_text(&h).contains("Searched the web"), "the finished run is one line");
    h.click_node(&recap);
    h.settle();
    assert!(all_text(&h).contains("Searched the web"));
    h.update(|s, _| s.pane.show_tool_activity_setting = Some(false));
    h.settle();
    assert!(h.all_by_role("button").iter().all(|b| !b.name().is_some_and(|n| n.starts_with("Worked for"))));
}

/// ts: until the switch is set, a Bot that was Detailed keeps showing its tool activity
#[test]
fn until_the_switch_is_set_a_bot_that_was_detailed_keeps_showing_its_tool_activity() {
    let mut snap = snapshot();
    snap.entries = finished_search();
    let mut pane = pane_with(snap);
    pane.stored_chat_activity_level = aiden_feature_bots_pages::transcript_rows::BotChatActivityLevel::Detailed;
    let h = mount_pane(pane);
    assert!(h.by_role("button", "Worked for 18s · searched the web").is_some());
}

/// ts: a reply the person stopped says so in a quiet centred line
#[test]
fn a_reply_the_person_stopped_says_so_in_a_quiet_centred_line() {
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "Tell me a story"),
        BotTranscriptEntry::Assistant {
            id: "a1".to_owned(),
            text: "Once upon".to_owned(),
            tool_calls: Vec::new(),
            stop_reason: Some("aborted".to_owned()),
            at: None,
        },
    ];
    let h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("You stopped this reply."));
}

/// ts: Reply quotes a message at the start of the composer
#[test]
fn reply_quotes_a_message_at_the_start_of_the_composer() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Plan Lisbon"), assistant("a1", "Day one: Alfama.")];
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Day one: Alfama."));
    h.focus("bcp-message-actions-a1");
    h.press("Enter");
    h.settle();
    assert!(click_role(&mut h, "menuitem", "Reply"));
    h.settle();
    assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "> Day one: Alfama.\n\n");
}

/// ts: ${key.key} opens a Bot message menu and Reply keeps that message's text
#[test]
fn key_opens_a_bot_message_menu_and_reply_keeps_that_messages_text() {
    for (key, mods) in
        [(Key::Function(10), Mods { shift: true, ..Mods::default() }), (Key::ContextMenu, Mods::default())]
    {
        let mut snap = snapshot();
        snap.entries = vec![user("u1", "First question"), assistant("a1", "Keep this answer")];
        let mut h = mount_pane(pane_with(snap));
        h.focus("bcp-message-actions-a1");
        h.rt.key(KeyEvent { key, mods });
        h.settle();
        assert!(h.by_role("menuitem", "Reply").is_some(), "menu opens from the keyboard");
        assert!(click_role(&mut h, "menuitem", "Reply"));
        h.settle();
        assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "> Keep this answer\n\n");
    }
}

/// ts: Copy puts a message on the clipboard
#[test]
fn copy_puts_a_message_on_the_clipboard() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Plan Lisbon")];
    let mut h = mount_pane(pane_with(snap));
    h.focus("bcp-message-actions-u1");
    h.press("Enter");
    h.settle();
    assert!(click_role(&mut h, "menuitem", "Copy"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::CopyText { text } if text == "Plan Lisbon")));
}

/// ts: a failed reply says so, and Retry resends the message as a new submission
#[test]
fn a_failed_reply_says_so_and_retry_resends_the_message_as_a_new_submission() {
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "Plan dinner"),
        BotTranscriptEntry::FailedTurn {
            id: "a1:failed".to_owned(),
            retry_text: Some("Plan dinner".to_owned()),
            error_message: None,
            at: None,
        },
    ];
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner couldn’t finish a reply"));
    assert!(all_text(&h).contains("I couldn't finish that reply."));
    assert!(click_role(&mut h, "button", "Retry"));
    h.settle();
    let sent = send_effects(&h);
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].1, "Plan dinner");
    assert!(sent[0].0.len() >= 16);
}

/// ts: an older failed reply offers no Retry once the chat moved on
#[test]
fn an_older_failed_reply_offers_no_retry_once_the_chat_moved_on() {
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "Plan dinner"),
        BotTranscriptEntry::FailedTurn {
            id: "a1:failed".to_owned(),
            retry_text: Some("Plan dinner".to_owned()),
            error_message: None,
            at: None,
        },
        user("u2", "Never mind"),
        assistant("a2", "Okay."),
    ];
    let h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner couldn’t finish a reply"));
    assert!(!has_role_name(&h, "button", "Retry"));
}

/// ts: Stop stays available while a question card replaces the composer
#[test]
fn stop_stays_available_while_a_question_card_replaces_the_composer() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.question = Some(colour_question());
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    assert!(click_role(&mut h, "button", "Stop"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Stop { bot_id } if bot_id == "bot-1")));
}

/// ts: a model the Bot can't reach says why, and Choose a model opens that Bot's Settings tab
#[test]
fn a_model_the_bot_cant_reach_says_why_and_choose_a_model_opens_that_bots_settings_tab() {
    let mut snap = snapshot();
    snap.state = BotSessionState::ModelError { message: "Sign in to Text Service again.".to_owned() };
    let mut h = mount_pane(pane_with(snap));
    assert!(h.by_role("alert", "Planner can’t reach its AI model").is_some());
    assert!(all_text(&h).contains("Sign in to Text Service again."));
    assert!(click_role(&mut h, "button", "Choose a model"));
    h.settle();
    assert!(h.state().effects.iter().any(
        |e| matches!(e, BotChatEffect::OpenBotSettings { bot_id, section } if bot_id == "bot-1" && section == "model")
    ));
}

/// ts: an interrupted Bot whose access changed opens its Settings tab
#[test]
fn an_interrupted_bot_whose_access_changed_opens_its_settings_tab() {
    let mut snap = snapshot();
    snap.state =
        BotSessionState::Interrupted { submission_id: "s1".to_owned(), blocked: Some("access_changed".to_owned()) };
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Open Settings"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::OpenBotSettings { .. })));
}

/// ts: a streaming reply doesn't pull the chat down while the person reads earlier messages
#[test]
fn a_streaming_reply_doesnt_pull_the_chat_down_while_the_person_reads_earlier_messages() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Tell me a story")];
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Tell me a story"));
    h.update(|s, _| s.pane.set_scroll_viewport(2_000.0, 400.0, 1_600.0));
    h.update(|s, _| s.pane.user_scroll_to(300.0));
    h.settle();
    assert!(h.by_role("button", "Scroll to bottom").is_some());
    emit(&mut h, BotLiveEventKind::Partial(Some("Once upon".to_owned())));
    emit(&mut h, BotLiveEventKind::Partial(Some("Once upon a time there was a fox.".to_owned())));
    assert_eq!(h.state().pane.scroll_top, 300.0, "the reader keeps their place");
    assert!(click_role(&mut h, "button", "Scroll to bottom"));
    h.settle();
    assert_eq!(h.state().pane.scroll_top, 1_600.0);
    assert!(h.by_role("button", "Scroll to bottom").is_none());
}

/// ts: Memory updated is a quiet caption, outside Updates, that opens the panel's Memory tab
#[test]
fn memory_updated_is_a_quiet_caption_outside_updates_that_opens_the_panels_memory_tab() {
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "I'm vegetarian"),
        BotTranscriptEntry::MemoryUpdate { id: "m1".to_owned(), at: None },
        BotTranscriptEntry::MemoryUpdate { id: "m2".to_owned(), at: None },
        assistant("a1", "Noted."),
    ];
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Noted."));
    let captions = h
        .all_by_role("button")
        .into_iter()
        .filter(|b| b.name() == Some("Memory updated. Open Memory"))
        .collect::<Vec<_>>();
    assert_eq!(captions.len(), 1, "back-to-back saves read as one line");
    h.click_node(&captions[0]);
    h.settle();
    assert!(
        h.state().effects.iter().any(
            |e| matches!(e, BotChatEffect::OpenBotPanel { tab, bot_id, .. } if tab == "memory" && bot_id == "bot-1")
        )
    );
}

fn check_in_proposal(status: &str, routine_id: Option<&str>) -> BotTranscriptEntry {
    BotTranscriptEntry::RoutineProposal {
        id: "p1".to_owned(),
        proposal: serde_json::json!({
            "proposalId": "proposal-1",
            "name": "Daily check-in",
            "prompt": "Check in briefly with one or two things worth knowing today.",
            "label": "Every day at 9:00 AM",
            "timezone": "America/New_York",
        }),
        status: status.to_owned(),
        routine_id: routine_id.map(str::to_owned),
        superseded_by: None,
        at: None,
    }
}

/// ts: a routine suggestion shows its name, schedule and prompt, and Add accepts it once
#[test]
fn a_routine_suggestion_shows_its_name_schedule_and_prompt_and_add_accepts_it_once() {
    let mut snap = snapshot();
    snap.entries = vec![assistant("a1", "Want me to check in daily?"), check_in_proposal("pending", None)];
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Routine suggestion: Daily check-in"));
    let txt = all_text(&h);
    assert!(txt.contains("Add a routine?"));
    assert!(txt.contains("Daily check-in · Every day at 9:00 AM · Eastern Time"));
    assert!(txt.contains("Check in briefly with one or two things worth knowing today."));
    assert!(click_role(&mut h, "button", "Add"));
    assert!(click_role(&mut h, "button", "Adding…"));
    h.settle();
    let responds: Vec<_> = h
        .state()
        .effects
        .iter()
        .filter_map(|e| match e {
            BotChatEffect::RespondProposal { proposal_id, decision, reason, .. } => {
                Some((proposal_id.clone(), decision.clone(), reason.clone()))
            }
            _ => None,
        })
        .collect();
    assert_eq!(responds.len(), 1);
    assert_eq!(responds[0], ("proposal-1".to_owned(), "accept".to_owned(), None));
    h.update(|s, _| {
        s.pane.on_proposal_result(
            "proposal-1",
            "accept",
            None,
            Some("accepted".to_owned()),
            Some("task-9".to_owned()),
            None,
        )
    });
    h.settle();
    assert!(all_text(&h).contains("Added Daily check-in · Every day at 9:00 AM · Eastern Time"));
    assert!(!has_role_name(&h, "group", "Routine suggestion: Daily check-in"));
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::RespondProposal { .. })).count(), 1);
}

/// ts: Not now dismisses a routine suggestion with no reason, and Why not? on its receipt sends one
#[test]
fn not_now_dismisses_a_routine_suggestion_with_no_reason_and_why_not_on_its_receipt_sends_one() {
    let mut snap = snapshot();
    snap.entries = vec![check_in_proposal("pending", None)];
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Not now"));
    h.settle();
    h.update(|s, _| s.pane.on_proposal_result("proposal-1", "dismiss", None, Some("dismissed".to_owned()), None, None));
    h.settle();
    assert!(all_text(&h).contains("Not added: Daily check-in"));
    assert!(click_role(&mut h, "button", "Why not Daily check-in?"));
    h.settle();
    assert!(h.by_role("group", "Why not Daily check-in?").is_some());
    assert!(click_role(&mut h, "button", "Already have this"));
    h.settle();
    let responds: Vec<_> = h
        .state()
        .effects
        .iter()
        .filter_map(|e| match e {
            BotChatEffect::RespondProposal { decision, reason, .. } => Some((decision.clone(), reason.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(responds[0], ("dismiss".to_owned(), None));
    assert_eq!(responds[1], ("dismiss".to_owned(), Some("already_have".to_owned())));
    h.update(|s, _| {
        s.pane.on_proposal_result(
            "proposal-1",
            "dismiss",
            Some("already_have"),
            Some("dismissed".to_owned()),
            None,
            None,
        )
    });
    h.settle();
    assert!(all_text(&h).contains("Not added: Daily check-in. Noted, thanks."));
}

/// ts: a failed answer keeps the suggestion answerable, and one answered elsewhere arrives settled
#[test]
fn a_failed_answer_keeps_the_suggestion_answerable_and_one_answered_elsewhere_arrives_settled() {
    let mut snap = snapshot();
    snap.entries = vec![check_in_proposal("pending", None)];
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Add"));
    h.settle();
    h.update(|s, _| {
        s.pane.on_proposal_result("proposal-1", "accept", None, None, None, Some("The Mac is busy.".to_owned()))
    });
    h.settle();
    assert!(all_text(&h).contains("Add a routine?"));
    assert!(!states(&h, "button", "Add").iter().any(|s| s == "disabled"));
    emit(&mut h, BotLiveEventKind::Entry(check_in_proposal("accepted", Some("task-9"))));
    assert!(all_text(&h).contains("Added Daily check-in · Every day at 9:00 AM · Eastern Time"));
}

/// ts: only one suggestion shows in full: the newest waits on screen, an earlier one folds to Waiting with Show
#[test]
fn only_one_suggestion_shows_in_full_the_newest_waits_on_screen_an_earlier_one_folds_to_waiting_with_show() {
    let mut snap = snapshot();
    snap.entries = vec![
        check_in_proposal("pending", None),
        assistant("a1", "I also wrote a skill."),
        BotTranscriptEntry::SkillProposal {
            id: "s1".to_owned(),
            proposal: serde_json::json!({
                "proposalId": "skill-1",
                "name": "meal-plan",
                "description": "Use when planning meals.",
                "origin": "bot",
                "preview": "List seven dinners.",
                "update": false,
            }),
            status: "pending".to_owned(),
            at: None,
        },
    ];
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Skill: meal-plan"));
    assert!(!has_role_name(&h, "group", "Routine suggestion: Daily check-in"));
    assert!(all_text(&h).contains("Waiting: Routine suggestion: Daily check-in"));
    assert!(click_role(&mut h, "button", "Show Routine suggestion: Daily check-in"));
    h.settle();
    assert!(has_role_name(&h, "group", "Routine suggestion: Daily check-in"));
    assert!(!has_role_name(&h, "group", "Skill: meal-plan"));
    assert!(all_text(&h).contains("Waiting: Skill: meal-plan"));
}

fn queued_base_snap() -> BotLiveSnapshot {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Plan dinners")];
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap
}

/// ts: a queued message shows faded as Queued, and Remove withdraws that one submission
#[test]
fn a_queued_message_shows_faded_as_queued_and_remove_withdraws_that_one_submission() {
    let mut snap = queued_base_snap();
    snap.queued = vec![BotQueuedMessage {
        submission_id: "8".to_owned(),
        mode: BotQueuedMode::FollowUp,
        text: "Also add dessert".to_owned(),
        image_count: 0,
    }];
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Also add dessert"));
    assert!(all_text(&h).contains("Queued"));
    assert!(click_role(&mut h, "button", "Remove queued message: Also add dessert"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::WithdrawQueued { bot_id, submission_id } if bot_id == "bot-1" && submission_id == "8")));
}

/// ts: Remove on a message that already started says it stays
#[test]
fn remove_on_a_message_that_already_started_says_it_stays() {
    let mut snap = queued_base_snap();
    snap.queued = vec![BotQueuedMessage {
        submission_id: "8".to_owned(),
        mode: BotQueuedMode::FollowUp,
        text: "Also add dessert".to_owned(),
        image_count: 0,
    }];
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Remove queued message: Also add dessert"));
    h.settle();
    h.update(|s, _| s.pane.on_withdraw_queued("8", Ok("started".to_owned())));
    h.settle();
    assert!(all_text(&h).contains("That message already started, so it stays."));
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::WithdrawQueued { .. })).count(), 1);
}

/// ts: a queued message leaves the page when the queue event empties it
#[test]
fn a_queued_message_leaves_the_page_when_the_queue_event_empties_it() {
    let mut snap = queued_base_snap();
    snap.queued = vec![BotQueuedMessage {
        submission_id: "8".to_owned(),
        mode: BotQueuedMode::FollowUp,
        text: "Also add dessert".to_owned(),
        image_count: 0,
    }];
    let mut h = mount_pane(pane_with(snap));
    assert!(all_text(&h).contains("Also add dessert"));
    emit(&mut h, BotLiveEventKind::Queued(Vec::new()));
    assert!(!all_text(&h).contains("Also add dessert"));
    assert!(!all_text(&h).contains("Queued"));
}

/// ts: each queued message has its own Remove, and removing one moves focus on: the next Remove, else the composer
#[test]
fn each_queued_message_has_its_own_remove_and_removing_one_moves_focus_on_the_next_remove_else_the_composer() {
    let mut snap = queued_base_snap();
    snap.queued = vec![
        BotQueuedMessage {
            submission_id: "8".to_owned(),
            mode: BotQueuedMode::FollowUp,
            text: "Also add dessert".to_owned(),
            image_count: 0,
        },
        BotQueuedMessage {
            submission_id: "9".to_owned(),
            mode: BotQueuedMode::FollowUp,
            text: "And a drinks list".to_owned(),
            image_count: 0,
        },
    ];
    let mut h = mount_pane(pane_with(snap));
    h.focus("bcp-queued-remove-8");
    assert!(click_role(&mut h, "button", "Remove queued message: Also add dessert"));
    h.settle();
    let focused = h.focused().unwrap_or_default();
    assert!(focused.ends_with("bcp-queued-remove-9"), "focus moves to the next Remove: {focused}");
    assert!(click_role(&mut h, "button", "Remove queued message: And a drinks list"));
    h.settle();
    let focused = h.focused().unwrap_or_default();
    assert!(focused.ends_with("bcp-composer"), "else the composer: {focused}");
}

/// ts: the chat header's face works only while the Bot works, and a photo gets a small activity badge
#[test]
fn the_chat_headers_face_works_only_while_the_bot_works_and_a_photo_gets_a_small_activity_badge() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity =
        Some(BotLiveActivity { phase: "thinking".to_owned(), app: None, started_at: 1_000_000, step: None });
    let mut h = mount_pane(pane_with(snap));
    assert_eq!(h.state().pane.avatar_pose, BotAvatarPose::Working);
    emit(&mut h, BotLiveEventKind::State(BotSessionState::Idle));
    assert_ne!(h.state().pane.avatar_pose, BotAvatarPose::Working);
}

/// ts: the chat header's sprite acts out the live tool phase, then shows done when the turn ends
#[test]
fn the_chat_headers_sprite_acts_out_the_live_tool_phase_then_shows_done_when_the_turn_ends() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity = Some(BotLiveActivity { phase: "command".to_owned(), app: None, started_at: 1_000_000, step: None });
    let mut h = mount_pane(pane_with(snap));
    assert_eq!(h.state().pane.avatar_pose, BotAvatarPose::Command);
    emit(&mut h, BotLiveEventKind::State(BotSessionState::Idle));
    assert_eq!(h.state().pane.avatar_pose, BotAvatarPose::Done);
}

/// ts: the chat header's face is static at rest, and a stopped turn settles to idle without a done moment
#[test]
fn the_chat_headers_face_is_static_at_rest_and_a_stopped_turn_settles_to_idle_without_a_done_moment() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity = Some(BotLiveActivity { phase: "command".to_owned(), app: None, started_at: 1_000_000, step: None });
    let mut h = mount_pane(pane_with(snap));
    assert_eq!(h.state().pane.avatar_pose, BotAvatarPose::Command);
    emit(
        &mut h,
        BotLiveEventKind::Activity(Some(BotLiveActivity {
            phase: "stopping".to_owned(),
            app: None,
            started_at: 1_000_000,
            step: None,
        })),
    );
    emit(&mut h, BotLiveEventKind::Activity(None));
    h.update(|s, _| {
        let snap = s.pane.snapshot.as_mut().unwrap();
        snap.entries.push(BotTranscriptEntry::Assistant {
            id: "a1".to_owned(),
            text: "Part".to_owned(),
            tool_calls: Vec::new(),
            stop_reason: Some("aborted".to_owned()),
            at: None,
        });
    });
    emit(&mut h, BotLiveEventKind::State(BotSessionState::Idle));
    assert_eq!(h.state().pane.avatar_pose, BotAvatarPose::Idle);
}

/// ts: an open chat keeps its Bot read: a reply that finishes while it is open is seen, and leaving records the visit
#[test]
fn an_open_chat_keeps_its_bot_read_a_reply_that_finishes_while_it_is_open_is_seen_and_leaving_records_the_visit() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Plan Lisbon")];
    let mut pane = pane_with(snap);
    pane.now_ms = 1_000_000;
    let mut h = mount(PaneHarness::new(pane));
    assert!(all_text(&h).contains("Plan Lisbon"));
    assert!(h.state().pane.last_viewed_at.is_some(), "opening records the visit");
    assert_eq!(h.state().pane.seen_reply_at, None, "no reply to have seen yet");
    let opened = h.state().pane.last_viewed_at.unwrap();
    let reply_at = 1_000_000 - 2_000;
    emit(&mut h, BotLiveEventKind::Entry(assistant_at("a1", "Here is a plan for Lisbon.", reply_at)));
    assert!(all_text(&h).contains("Here is a plan for Lisbon."));
    assert_eq!(h.state().pane.seen_reply_at, Some(reply_at));
    h.update(|s, _| s.pane.now_ms += 5);
    h.update(|s, _| {
        let effect = s.pane.leave_chat();
        assert!(matches!(effect, Some(BotChatEffect::MarkViewed { last_viewed: true, .. })));
    });
    h.settle();
    assert!(h.state().pane.last_viewed_at.unwrap() > opened);
    assert_eq!(h.state().pane.seen_reply_at, Some(reply_at));
}

/// ts: a hand-off card waits above the composer, Open asks for its page, and Done answers it once by wait id
#[test]
fn a_hand_off_card_waits_above_the_composer_open_asks_for_its_page_and_done_answers_it_once_by_wait_id() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-h", "action", true));
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(all_text(&h).contains("Needs you: Enter the 2FA code for your bank"));
    assert!(all_text(&h).contains("Only you get the code on your phone."));
    assert!(has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    assert!(h.by_role("button", "I’m done").is_none(), "I’m done comes once the person took control");
    let take = h.by_role("button", "Take control at bank.example").expect("Take control");
    let order: Vec<String> = h.elements().into_iter().filter_map(|e| e.key).collect();
    let take_idx = order.iter().position(|k| k.ends_with("bcp-ho-take")).expect("take index");
    let composer_idx = order.iter().position(|k| k.ends_with("bcp-composer")).expect("composer index");
    assert!(take_idx < composer_idx, "card above composer");
    h.click_node(&take);
    h.settle();
    assert!(
        h.state()
            .effects
            .iter()
            .any(|e| matches!(e, BotChatEffect::OpenHandoff { wait_id, .. } if wait_id == "wait-h"))
    );
    h.update(|s, _| s.pane.on_handoff_open("wait-h", "external", None));
    h.settle();
    let done = h.by_role("button", "I’m done").expect("I’m done enabled");
    h.click_node(&done);
    h.settle();
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })).count(), 1);
    let (wait_id, outcome, note) = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            BotChatEffect::AnswerHandoff { wait_id, outcome, note, .. } => {
                Some((wait_id.clone(), outcome.clone(), note.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert_eq!((wait_id.as_str(), outcome.as_str(), note), ("wait-h", "done", None));
    // Second press while in flight sends nothing.
    let _ = click_role(&mut h, "button", "I’m done");
    h.settle();
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })).count(), 1);
    h.update(|s, _| s.pane.on_handoff_answer("wait-h", "done", None, true, None));
    h.settle();
    emit(&mut h, BotLiveEventKind::Handoff(None));
    assert!(!all_text(&h).contains("Needs you:"));
    emit(
        &mut h,
        BotLiveEventKind::Entry(BotTranscriptEntry::HandoffResult {
            id: "handoff:tool-h".to_owned(),
            kind: aiden_feature_bots_pages::turns::BotHandoffKind::Action,
            outcome: aiden_feature_bots_pages::turns::BotHandoffOutcome::Done,
            action: "Enter the 2FA code for your bank".to_owned(),
            note: None,
            origin: None,
            at: None,
        }),
    );
    assert!(all_text(&h).contains("You did this: Enter the 2FA code for your bank"));
    assert!(has_role_name(&h, "textbox", "Message Planner"), "the composer asks the Bot again");
}

/// ts: Skip answers the card as skipped, and a card answered elsewhere says so
#[test]
fn skip_answers_the_card_as_skipped_and_a_card_answered_elsewhere_says_so() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    let mut no_open = handoff("wait-h", "action", true);
    no_open.open_url = None;
    snap.handoff = Some(no_open);
    let mut h = mount_pane(pane_with(snap));
    assert!(h.by_role("button", "Take control").is_some());
    assert!(h.by_role("button", "Open").is_none());
    assert!(click_role(&mut h, "button", "Take control"));
    h.settle();
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::OpenHandoff { .. })), "nothing to open");
    assert!(click_role(&mut h, "button", "Skip"));
    h.settle();
    h.update(|s, _| s.pane.on_handoff_answer("wait-h", "skipped", None, false, None));
    h.settle();
    assert!(all_text(&h).contains("That card was already answered or closed."));
    assert!(
        h.state()
            .effects
            .iter()
            .any(|e| matches!(e, BotChatEffect::AnswerHandoff { outcome, .. } if outcome == "skipped"))
    );
}

/// ts: typing while a hand-off waits answers it Done with that note, never as a queued or steering message
#[test]
fn typing_while_a_hand_off_waits_answers_it_done_with_that_note_never_as_a_queued_or_steering_message() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-h", "action", true));
    let mut h = mount_pane(pane_with(snap));
    assert!(!has_role_name(&h, "button", "Queue message"));
    set_text(&mut h, "bcp-composer", "  Code entered, it said 'verified'.  ");
    click_send(&mut h);
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AnswerHandoff { wait_id, outcome, note, .. } if wait_id == "wait-h" && outcome == "done" && note.as_deref() == Some("Code entered, it said 'verified'."))));
    assert!(
        !h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Send { .. })),
        "the note never reaches the Bot as a message of its own"
    );
    assert!(h.by_key("bcp-pending-send-").is_none());
    h.update(|s, _| {
        s.pane.on_handoff_answer("wait-h", "done", Some("Code entered, it said 'verified'."), true, None);
        s.sync_edit();
    });
    h.settle();
    assert!(click_role(&mut h, "button", "Stop"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Stop { .. })));
}

/// ts: a note sent while Open is on its way keeps the card's buttons waiting for the note, so Done can't answer twice
#[test]
fn a_note_sent_while_open_is_on_its_way_keeps_the_cards_buttons_waiting_for_the_note_so_done_cant_answer_twice() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-h", "action", true));
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Take control at bank.example"));
    h.settle();
    assert!(states(&h, "button", "I’m done").iter().any(|s| s == "disabled"));
    set_text(&mut h, "bcp-composer", "Entered it.");
    click_send(&mut h);
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })).count(), 1);
    h.update(|s, _| s.pane.on_handoff_open("wait-h", "external", None));
    h.settle();
    assert!(states(&h, "button", "I’m done").iter().any(|s| s == "disabled"), "the note is still on its way");
    let _ = click_role(&mut h, "button", "I’m done");
    h.settle();
    h.update(|s, _| {
        s.pane.on_handoff_answer("wait-h", "done", Some("Entered it."), true, None);
        s.sync_edit();
    });
    h.settle();
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })).count(), 1);
    assert!(!all_text(&h).contains("already answered"));
}

/// ts: the floating panel's copy of the card waits for a note sent from the composer, so its Done can't answer twice
#[test]
fn the_floating_panels_copy_of_the_card_waits_for_a_note_sent_from_the_composer_so_its_done_cant_answer_twice() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-h", "action", true));
    let mut st = PaneHarness::new(pane_with(snap));
    st.panel_view = true;
    st.panel_copy = true;
    let mut h = mount(st);
    let cards: Vec<_> = h.all_by_role("group").into_iter().filter(|n| n.name() == Some("Planner needs you")).collect();
    assert_eq!(cards.len(), 2);
    let panel_card = cards
        .iter()
        .find(|c| {
            let prefix = format!("{}/", c.info.path);
            h.elements().iter().all(|e| {
                !(e.path.starts_with(&prefix) && e.text.as_deref() == Some("Only you get the code on your phone."))
            })
        })
        .expect("panel copy has no reason text");
    let take = {
        let prefix = format!("{}/", panel_card.info.path);
        h.elements()
            .into_iter()
            .find(|e| {
                e.path.starts_with(&prefix)
                    && e.role == "button"
                    && e.label.as_deref() == Some("Take control at bank.example")
            })
            .map(|i| aiden_rune_test::Node { info: i })
            .expect("take in panel")
    };
    h.click_node(&take);
    h.settle();
    assert!(states(&h, "button", "I’m done").iter().any(|s| s == "disabled"));
    set_text(&mut h, "bcp-composer", "Entered it.");
    click_send(&mut h);
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })).count(), 1);
    h.update(|s, _| s.pane.on_handoff_open("wait-h", "external", None));
    h.settle();
    assert!(states(&h, "button", "I’m done").iter().any(|s| s == "disabled"));
    let _ = click_role(&mut h, "button", "I’m done");
    h.settle();
    h.update(|s, _| {
        s.pane.on_handoff_answer("wait-h", "done", Some("Entered it."), true, None);
        s.sync_edit();
    });
    h.settle();
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })).count(), 1);
    assert!(!all_text(&h).contains("already answered"));
}

/// ts: a note the card could not take stays in the composer
#[test]
fn a_note_the_card_could_not_take_stays_in_the_composer() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-h", "action", true));
    let mut h = mount_pane(pane_with(snap));
    set_text(&mut h, "bcp-composer", "Done on my phone.");
    click_send(&mut h);
    h.update(|s, _| s.pane.on_handoff_answer("wait-h", "done", Some("Done on my phone."), false, None));
    h.settle();
    assert!(all_text(&h).contains("That card was already answered or closed."));
    assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "Done on my phone.");
}

/// ts: a card that takes a note says the Bot reads it, so a password, code or card number stays out of the chat
#[test]
fn a_card_that_takes_a_note_says_the_bot_reads_it_so_a_password_code_or_card_number_stays_out_of_the_chat() {
    for mut h_handoff in [handoff("wait-h", "action", true), {
        let mut h = handoff("wait-m", "action", true);
        h.action = "Move money or enter card details".to_owned();
        h
    }] {
        let mut snap = snapshot();
        snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
        h_handoff.open_url = Some("https://bank.example/verify".to_owned());
        snap.handoff = Some(h_handoff);
        let h = mount_pane(pane_with(snap));
        assert!(has_role_name(&h, "group", "Planner needs you"));
        assert!(all_text(&h).contains(
            "Planner reads any note you send. Enter passwords, codes and card numbers on the page, never in the chat."
        ));
    }
}

/// ts: a password-or-code card takes no note: the composer points to the card, and Done answers it without one
#[test]
fn a_password_or_code_card_takes_no_note_the_composer_points_to_the_card_and_done_answers_it_without_one() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    let mut credential = handoff("wait-c", "action", false);
    credential.open_url = None;
    snap.handoff = Some(credential);
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(all_text(&h).contains("Enter it yourself, then choose I’m done above. This card takes no note, so a password or code never reaches Planner."));
    assert!(!has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    assert!(!all_text(&h).contains("reads any note you send"));
    set_text(&mut h, "bcp-composer", "481516");
    h.focus("bcp-composer");
    h.press("Enter");
    h.settle();
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })));
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Send { .. })));
    assert!(click_role(&mut h, "button", "Take control"));
    h.update(|s, _| s.pane.on_handoff_open("wait-c", "external", None));
    h.settle();
    assert!(click_role(&mut h, "button", "I’m done"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AnswerHandoff { wait_id, outcome, note, .. } if wait_id == "wait-c" && outcome == "done" && note.is_none())));
}

/// ts: a photo sent while a hand-off waits is refused and kept with the note, and the card stays unanswered
#[test]
fn a_photo_sent_while_a_hand_off_waits_is_refused_and_kept_with_the_note_and_the_card_stays_unanswered() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-h", "action", true));
    let mut h = mount_pane(pane_with(snap));
    h.update(|s, _| s.pane.attach_photo("verified.png"));
    h.settle();
    assert!(all_text(&h).contains("1 attachment is ready."));
    set_text(&mut h, "bcp-composer", "It said verified.");
    click_send(&mut h);
    assert!(all_text(&h).contains("Send photos after you answer the card."));
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })).count(), 0);
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Send { .. })));
    assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "It said verified.");
    assert!(has_role_name(&h, "group", "Planner needs you"));
}

/// ts: a sign-in card opens the site in the Bot's browser, brings its panel forward, and I'm done answers it
#[test]
fn a_sign_in_card_opens_the_site_in_the_bots_browser_brings_its_panel_forward_and_im_done_answers_it() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-s", "sign_in", false));
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(all_text(&h).contains("Sign in to github.com for Planner"));
    assert!(click_role(&mut h, "button", "Take control to sign in"));
    h.settle();
    assert!(
        h.state()
            .effects
            .iter()
            .any(|e| matches!(e, BotChatEffect::OpenHandoff { wait_id, .. } if wait_id == "wait-s"))
    );
    h.update(|s, _| s.pane.on_handoff_open("wait-s", "browser", None));
    h.settle();
    assert!(h.state().pane.panel_open, "the Bot panel opens");
    assert!(click_role(&mut h, "button", "I’m done"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AnswerHandoff { wait_id, outcome, .. } if wait_id == "wait-s" && outcome == "done")));
}

/// ts: a panel floating over the chat carries the sign-in's buttons, so I'm done stays in reach
#[test]
fn a_panel_floating_over_the_chat_carries_the_sign_ins_buttons_so_im_done_stays_in_reach() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-s", "sign_in", false));
    let mut st = PaneHarness::new(pane_with(snap));
    st.panel_view = true;
    let mut h = mount(st);
    assert!(click_role(&mut h, "button", "Take control to sign in"));
    h.settle();
    h.update(|s, _| s.pane.on_handoff_open("wait-s", "browser", None));
    h.settle();
    assert!(h.state().pane.panel_open);
    assert!(h.state().pane.panel_floating);
    let cards: Vec<_> = h.all_by_role("group").into_iter().filter(|n| n.name() == Some("Planner needs you")).collect();
    assert_eq!(cards.len(), 2, "chat card and floating panel copy");
    let done = h
        .all_by_role("button")
        .into_iter()
        .find(|b| b.name() == Some("I’m done"))
        .unwrap_or_else(|| h.by_role("button", "I’m done").expect("I’m done in panel"));
    h.click_node(&done);
    h.settle();
    assert!(
        h.state()
            .effects
            .iter()
            .any(|e| matches!(e, BotChatEffect::AnswerHandoff { wait_id, .. } if wait_id == "wait-s"))
    );
    emit(&mut h, BotLiveEventKind::Handoff(None));
    assert!(h.all_by_role("group").into_iter().all(|n| n.name() != Some("Planner needs you")));
}

/// ts: a panel docked beside the chat leaves the hand-off to its card, with no second set of buttons
#[test]
fn a_panel_docked_beside_the_chat_leaves_the_hand_off_to_its_card_with_no_second_set_of_buttons() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-s", "sign_in", false));
    let mut st = PaneHarness::new(pane_with(snap));
    st.panel_view = true;
    st.pane.panel_floating = false;
    let mut h = mount(st);
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(click_role(&mut h, "button", "Show panel"));
    h.settle();
    assert!(h.state().pane.panel_open);
    assert!(!h.state().pane.panel_floating);
    assert!(h.by_role("complementary", "Bot panel").is_some());
    assert_eq!(h.all_by_role("button").into_iter().filter(|b| b.name() == Some("Take control to sign in")).count(), 1);
    assert!(h.by_role("complementary", "Bot panel").is_some());
}

/// ts: while a sign-in waits the composer takes no note, so a password typed there never reaches the Bot
#[test]
fn while_a_sign_in_waits_the_composer_takes_no_note_so_a_password_typed_there_never_reaches_the_bot() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-s", "sign_in", false));
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(all_text(&h).contains("Sign in for Planner with Take control above, then choose I’m done."));
    assert!(!has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    set_text(&mut h, "bcp-composer", "hunter2");
    h.focus("bcp-composer");
    h.press("Enter");
    h.settle();
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AnswerHandoff { .. })));
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Send { .. })));
    assert!(click_role(&mut h, "button", "Stop"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Stop { .. })));
}

/// ts: a sign-in page that couldn't open says so, and the card keeps waiting
#[test]
fn a_sign_in_page_that_couldnt_open_says_so_and_the_card_keeps_waiting() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("wait-s", "sign_in", false));
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Take control to sign in"));
    h.settle();
    h.update(|s, _| s.pane.on_handoff_open("wait-s", "none", None));
    h.settle();
    assert!(all_text(&h).contains("Aiden couldn’t open the sign-in page."));
    assert!(!h.state().pane.panel_open);
    assert!(has_role_name(&h, "group", "Planner needs you"));
}

/// ts: a sent message shows at once as a sent message with Getting ready, and the echo settles into its entry
#[test]
fn a_sent_message_shows_at_once_as_a_sent_message_with_getting_ready_and_the_echo_settles_into_its_entry() {
    let mut h = mount_pane(base_pane());
    set_text(&mut h, "bcp-composer", "Plan dinner");
    click_send(&mut h);
    let sent = send_effects(&h);
    assert_eq!(sent.len(), 1);
    let req = sent[0].0.clone();
    assert!(h.by_key(&format!("bcp-pending-send-{req}")).is_some(), "echo on screen before main answers");
    assert!(!all_text(&h).contains("Sending…"));
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Getting ready");
    h.update(|s, _| s.pane.on_send_ack(&req));
    emit(&mut h, BotLiveEventKind::Entry(user("u1", "Plan dinner")));
    assert!(h.by_key(&format!("bcp-pending-send-{req}")).is_none());
    assert_eq!(all_text(&h).matches("Plan dinner").count(), 1, "echo gave way to the entry, not doubled it");
}

/// ts: a send still moving into place keeps its echo when its entry arrives, and settles once it lands
#[test]
fn a_send_still_moving_into_place_keeps_its_echo_when_its_entry_arrives_and_settles_once_it_lands() {
    let pending = vec![
        BotPendingSend {
            request_id: "r1".to_owned(),
            text: "Plan dinner".to_owned(),
            seen: ["u0".to_owned()].into_iter().collect(),
            at: 0,
            queued: false,
            accepted: true,
        },
        BotPendingSend {
            request_id: "r2".to_owned(),
            text: "Plan lunch".to_owned(),
            seen: ["u0".to_owned()].into_iter().collect(),
            at: 0,
            queued: false,
            accepted: true,
        },
    ];
    let mut arrived = snapshot();
    arrived.entries = vec![user("u0", "Plan dinner"), user("u1", "Plan dinner"), user("u2", "Plan lunch")];
    let holding: HashSet<String> = ["r1".to_owned()].into_iter().collect();
    let ids = |sends: Vec<BotPendingSend>| sends.into_iter().map(|s| s.request_id).collect::<Vec<_>>();
    assert_eq!(
        ids(settle_bot_pending_sends(&pending, &arrived, &holding)),
        vec!["r1"],
        "the moving send waits; the other settles"
    );
    assert!(settle_bot_pending_sends(&pending, &arrived, &HashSet::new()).is_empty());
    let mut prior = snapshot();
    prior.entries = vec![user("u0", "Plan dinner")];
    assert_eq!(
        ids(settle_bot_pending_sends(&pending[..1], &prior, &HashSet::new())),
        vec!["r1"],
        "a pre-existing entry never settles it"
    );
    let seen = bot_visible_send_ids(&arrived);
    assert!(seen.contains("u1") && seen.contains("u2"));
    let matched = match_bot_pending_sends(&pending[..1], &prior);
    assert!(!matched.contains_key("r1"));
}

/// ts: a send moving into place holds its entry until it lands, and a reply that comes first ends the motion above it
#[test]
fn a_send_moving_into_place_holds_its_entry_until_it_lands_and_a_reply_that_comes_first_ends_the_motion_above_it() {
    let mut h = mount_pane(base_pane());
    let send = |h: &mut Harness<PaneHarness>, text: &str| -> String {
        set_text(h, "bcp-composer", text);
        click_send(h);
        let effects = send_effects(h);
        effects.last().unwrap().0.clone()
    };
    let r1 = send(&mut h, "Plan dinner");
    h.update(|s, _| s.pane.begin_morph(&r1));
    h.settle();
    emit(&mut h, BotLiveEventKind::Entry(user("u1", "Plan dinner")));
    assert_eq!(all_text(&h).matches("Plan dinner").count(), 1, "the entry waits unseen while the words move");
    assert!(h.by_key(&format!("bcp-pending-send-{r1}")).is_some());
    h.update(|s, _| s.pane.end_morph(&r1));
    h.settle();
    assert!(h.by_key(&format!("bcp-pending-send-{r1}")).is_none());
    assert_eq!(
        all_text(&h).matches("Plan dinner").count(),
        1,
        "once it lands the copy is gone and the entry takes its place"
    );

    let r2 = send(&mut h, "Plan lunch");
    h.update(|s, _| s.pane.begin_morph(&r2));
    h.settle();
    emit(&mut h, BotLiveEventKind::Entry(user("u2", "Plan lunch")));
    emit(&mut h, BotLiveEventKind::Entry(assistant("a2", "Soup at noon.")));
    assert!(h.by_key(&format!("bcp-pending-send-{r2}")).is_none(), "the moving copy is gone");
    let txt = all_text(&h);
    let lunch = txt.find("Plan lunch").unwrap();
    let reply = txt.find("Soup at noon.").unwrap();
    assert!(h.by_key("bcp-message-u2").is_some());
    assert!(lunch < reply, "the message stays above its reply");
}

/// ts: a send main is slow to accept looks sent and says Getting ready, never Sending…
#[test]
fn a_send_main_is_slow_to_accept_looks_sent_and_says_getting_ready_never_sending() {
    let mut h = mount_pane(base_pane());
    set_text(&mut h, "bcp-composer", "Plan dinner");
    click_send(&mut h);
    assert!(all_text(&h).contains("Plan dinner"));
    assert!(all_text(&h).contains("Getting ready"));
    h.update(|s, _| s.pane.now_ms += 2_500);
    h.settle();
    assert!(!all_text(&h).contains("Sending…"));
    assert!(all_text(&h).contains("Getting ready"));
    let req = send_effects(&h)[0].0.clone();
    h.update(|s, _| s.pane.on_send_ack(&req));
    h.settle();
    assert!(all_text(&h).contains("Plan dinner"));
}

/// ts: a message sent while the Bot works shows as Queued at once
#[test]
fn a_message_sent_while_the_bot_works_shows_as_queued_at_once() {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Plan Lisbon")];
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.activity =
        Some(BotLiveActivity { phase: "thinking".to_owned(), app: None, started_at: 1_000_000, step: None });
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "button", "Queue message"));
    set_text(&mut h, "bcp-composer", "And Porto");
    h.focus("bcp-composer");
    h.press("Enter");
    h.settle();
    let sent = send_effects(&h);
    assert_eq!(sent.len(), 1);
    assert!(sent[0].2, "it waits for the reply");
    assert!(h.by_key(&format!("bcp-pending-queued-{}", sent[0].0)).is_some());
    assert!(all_text(&h).contains("Queued"));
}

/// The pane while the Bot replies.
fn working() -> BotLiveSnapshot {
    let mut snap = snapshot();
    snap.entries = vec![user("u1", "Plan Lisbon")];
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap
}

/// rust-only, in place of main's "a Steer sent while the Bot works shows as sent at once, not Queued"
/// (bot-chat-pane.tsx:1160): no message can join a Bot's running reply (bot-session-service.ts:1327),
/// so its box offers Queue alone, and every key that sends queues.
#[test]
fn a_working_bots_box_offers_queue_alone_and_every_way_to_send_queues() {
    for press in ["Enter", "cmd+Enter", "the button"] {
        let mut h = mount_pane(pane_with(working()));
        assert!(!has_role_name(&h, "button", "Steer response"));
        assert!(!has_role_name(&h, "button", "Choose message action"));
        set_text(&mut h, "bcp-composer", "Keep it under 100 euros");
        if press == "the button" {
            assert!(click_role(&mut h, "button", "Queue message"));
        } else {
            h.focus("bcp-composer");
            h.press(press);
        }
        h.settle();
        let sent = send_effects(&h);
        assert_eq!(sent.len(), 1, "{press}");
        assert!(sent[0].2, "{press}");
        assert!(h.by_key(&format!("bcp-pending-queued-{}", sent[0].0)).is_some(), "{press} shows as Queued at once");
    }
}

/// rust-only (`canSubmit={canSend}` at renderer/components/composer.tsx:4413, `ready` false while a
/// plan waits): the busy send button is off while the box can't send.
#[test]
fn the_queue_button_is_off_while_a_plan_waits_for_its_answer() {
    let mut pane = pane_with(working());
    pane.draft = "And Porto".to_owned();
    let mut h = mount_pane(pane);
    let off = |h: &Harness<PaneHarness>| states(h, "button", "Queue message").iter().any(|s| s == "disabled");
    assert!(!off(&h));
    let mut waiting = working();
    waiting.plan = Some(pending_plan("pending"));
    h.update(|s, _| s.pane.on_snapshot(BotLiveSnapshot { seq: 9, ..waiting }));
    h.settle();
    assert!(off(&h));
    click_role(&mut h, "button", "Queue message");
    h.settle();
    assert_eq!(send_effects(&h), []);
    assert!(!all_text(&h).contains("Composer is blocked."));
}

/// ts: a send that fails takes back Getting ready, and an interrupted card left with the send comes back
#[test]
fn a_send_that_fails_takes_back_getting_ready_and_an_interrupted_card_left_with_the_send_comes_back() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "s0".to_owned(), blocked: None };
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    set_text(&mut h, "bcp-composer", "Start over");
    click_send(&mut h);
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "Getting ready");
    assert!(!has_role_name(&h, "group", "Planner was interrupted"), "the send replaces the paused turn");
    let req = send_effects(&h)[0].0.clone();
    h.update(|s, _| {
        s.pane.on_send_failed(&req, "Bots are starting.");
        s.sync_edit();
    });
    h.settle();
    assert!(has_role_name(&h, "group", "Planner was interrupted"));
    assert!(h.by_key(&format!("bcp-pending-send-{req}")).is_none());
    assert_eq!(subtree_text(&h, "bot-status-announcement"), "");
    assert_eq!(all_text(&h).matches("Bots are starting.").count(), 1, "one error, said once");
}

/// ts: a send that fails drops its echo, and the same words sent again replay the same request id
#[test]
fn a_send_that_fails_drops_its_echo_and_the_same_words_sent_again_replay_the_same_request_id() {
    let mut h = mount_pane(base_pane());
    set_text(&mut h, "bcp-composer", "Plan dinner");
    click_send(&mut h);
    let first_id = send_effects(&h)[0].0.clone();
    h.update(|s, _| {
        s.pane.on_send_failed(&first_id, "Bots are starting.");
        s.sync_edit();
    });
    h.settle();
    assert!(h.by_key(&format!("bcp-pending-send-{first_id}")).is_none());
    assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "Plan dinner");
    click_send(&mut h);
    let sent = send_effects(&h);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, sent[1].0);
    set_text(&mut h, "bcp-composer", "Plan lunch");
    click_send(&mut h);
    let sent = send_effects(&h);
    assert_eq!(sent.len(), 3);
    assert_ne!(sent[2].0, sent[0].0);
}

/// ts: Retry hides the failed card and echoes the message at once, under one request id per failed turn
#[test]
fn retry_hides_the_failed_card_and_echoes_the_message_at_once_under_one_request_id_per_failed_turn() {
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "Plan dinner"),
        BotTranscriptEntry::FailedTurn {
            id: "a1:failed".to_owned(),
            retry_text: Some("Plan dinner".to_owned()),
            error_message: None,
            at: None,
        },
    ];
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner couldn’t finish a reply"));
    assert!(click_role(&mut h, "button", "Retry"));
    h.settle();
    assert!(!has_role_name(&h, "group", "Planner couldn’t finish a reply"), "card leaves on the click");
    let sent = send_effects(&h);
    assert_eq!(sent.len(), 1);
    assert!(h.by_key(&format!("bcp-pending-send-{}", sent[0].0)).is_some(), "message echoed");
    h.update(|s, _| s.pane.on_retry_failed("a1:failed", &sent[0].0, "Bots are starting."));
    h.settle();
    assert!(has_role_name(&h, "group", "Planner couldn’t finish a reply"), "failed retry brings card back");
    assert!(h.by_key(&format!("bcp-pending-send-{}", sent[0].0)).is_none());
    assert!(click_role(&mut h, "button", "Retry"));
    h.settle();
    let sent = send_effects(&h);
    assert_eq!(sent.len(), 2);
    assert_eq!(sent[0].0, sent[1].0, "same failed turn retries under one request id");
}

/// ts: Bot questions, replies and saved paused answers show clean labels without Retry
#[test]
fn bot_questions_replies_and_saved_paused_answers_show_clean_labels_without_retry() {
    let mut snap = snapshot();
    snap.entries = vec![
        BotTranscriptEntry::BotMessage {
            id: "q".to_owned(),
            kind: BotMessageKind::Request,
            bot_id: "j".to_owned(),
            bot_name: "Jester".to_owned(),
            text: "Can you check?".to_owned(),
            at: None,
        },
        BotTranscriptEntry::BotMessage {
            id: "r".to_owned(),
            kind: BotMessageKind::Reply,
            bot_id: "c".to_owned(),
            bot_name: "COS".to_owned(),
            text: "Checked the calendar.".to_owned(),
            at: None,
        },
        BotTranscriptEntry::BotMessageStatus {
            id: "s".to_owned(),
            data: BotMessageStatusEntryData {
                delivery_id: "d".to_owned(),
                bot_id: "c".to_owned(),
                bot_name: "COS".to_owned(),
                outcome: BotMessageStatusOutcome::WaitingApproval,
                wait_id: None,
                summary: Some("Create 3 events".to_owned()),
                text: None,
            },
            at: None,
        },
        BotTranscriptEntry::BotMessageStatus {
            id: "p".to_owned(),
            data: BotMessageStatusEntryData {
                delivery_id: "d".to_owned(),
                bot_id: "c".to_owned(),
                bot_name: "COS".to_owned(),
                outcome: BotMessageStatusOutcome::RepliedWhilePaused,
                wait_id: None,
                summary: None,
                text: Some("Saved answer while paused.".to_owned()),
            },
            at: None,
        },
        BotTranscriptEntry::FailedTurn { id: "f".to_owned(), retry_text: None, error_message: None, at: None },
    ];
    let h = mount_pane(pane_with(snap));
    let txt = all_text(&h);
    for expected in [
        "Jester asked",
        "Can you check?",
        "COS replied",
        "Checked the calendar.",
        "COS is waiting for you to approve: Create 3 events",
        "Saved answer while paused.",
    ] {
        assert!(txt.contains(expected), "missing {expected}");
    }
    assert!(!has_role_name(&h, "button", "Retry"));
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Send { .. } | BotChatEffect::Resume { .. })));
}

/// ts: an access request sits above the unchanged composer, preserves failed grants and removes only on host projection
#[test]
fn an_access_request_sits_above_the_unchanged_composer_preserves_failed_grants_and_removes_only_on_host_projection() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.access_request = Some(access_req());
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner wants to use Taxes"));
    assert!(has_role_name(&h, "textbox", "Message Planner"));
    assert!(h.by_role("button", "More ways to allow").is_some());
    assert!(click_role(&mut h, "button", "More ways to allow"));
    h.settle();
    let always = h.by_role("menuitem", "Always for this folder").expect("Always menu item");
    h.click_node(&always);
    h.settle();
    assert!(
        h.state().effects.iter().any(|e| matches!(e, BotChatEffect::AnswerAccess { choice, .. } if choice == "always"))
    );
    h.update(|s, _| {
        s.pane.on_access_answer("access-attempt", Err("This Bot's access changed. Ask for access again.".to_owned()))
    });
    h.settle();
    assert!(all_text(&h).contains("This Bot's access changed. Ask for access again."));
    assert!(has_role_name(&h, "group", "Planner wants to use Taxes"));
    assert!(!states(&h, "button", "Allow once").iter().any(|s| s == "disabled"));
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::AnswerAccess { .. })).count(), 2);
    h.update(|s, _| s.pane.on_access_answer("access-attempt", Ok(true)));
    h.settle();
    assert!(has_role_name(&h, "group", "Planner wants to use Taxes"), "a receipt alone cannot fabricate card removal");
    emit(&mut h, BotLiveEventKind::AccessRequest(None));
    assert!(!has_role_name(&h, "group", "Planner wants to use Taxes"));
    assert!(has_role_name(&h, "textbox", "Message Planner"));
}

/// ts: a no-longer-waiting access answer shows no success and its fresh host projection removes the old card
#[test]
fn a_no_longer_waiting_access_answer_shows_no_success_and_its_fresh_host_projection_removes_the_old_card() {
    let mut snap = snapshot();
    let mut acc = access_req();
    acc.wait_id = "old-attempt".to_owned();
    acc.target = "whole_mac".to_owned();
    acc.label = "your whole Mac".to_owned();
    acc.place = None;
    acc.why = "Find the missing file.".to_owned();
    acc.choices = vec!["not_now".to_owned(), "once".to_owned()];
    snap.access_request = Some(acc);
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Planner wants to use your whole Mac"));
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    h.update(|s, _| s.pane.on_access_answer("old-attempt", Ok(false)));
    h.settle();
    assert!(all_text(&h).contains("That card was already answered or closed."));
    emit(
        &mut h,
        BotLiveEventKind::Snapshot(Box::new({
            let mut fresh = snapshot();
            fresh.seq = 1;
            fresh.access_request = None;
            fresh
        })),
    );
    assert!(!has_role_name(&h, "group", "Planner wants to use your whole Mac"));
    assert!(has_role_name(&h, "textbox", "Message Planner"));
}

/// ts: a pile-up waits in one Needs-you slot: take control first, then each ask card, then the question, one at a time
#[test]
fn a_pile_up_waits_in_one_needs_you_slot_take_control_first_then_each_ask_card_then_the_question_one_at_a_time() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.plan = Some(pending_plan("pending"));
    snap.handoff = Some(handoff("ho-1", "action", true));
    let mut acc = access_req();
    acc.wait_id = "access-1".to_owned();
    acc.label = "Team".to_owned();
    acc.place = Some("~/Documents/Team".to_owned());
    acc.why = "Read the brief.".to_owned();
    acc.choices = vec!["not_now".to_owned(), "once".to_owned()];
    snap.access_request = Some(acc);
    snap.question = Some(colour_question());
    let st = PaneHarness::new(pane_with(snap));
    let mut h = mount(st);
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "approval-1".to_owned(),
            tool_call_id: "tool-approval".to_owned(),
            tool_name: "shell".to_owned(),
            summary: "Run a command".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: None,
            auto_would_judge: false,
        },
    );
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(all_text(&h).contains("1 of 5"));
    assert!(h.by_role("region", "Request from Planner: Review before Shell").is_none(), "one card at a time");
    assert!(!has_role_name(&h, "heading", "Which colour should the banner use?"), "question waits its turn");
    assert!(states(&h, "button", "Send message").iter().any(|s| s == "disabled"), "pending plan gates Send");
    assert!(all_text(&h).contains("Answer the plan under Needs you, then send a message."));
    assert!(click_role(&mut h, "button", "Next"));
    h.settle();
    assert!(has_role_name(&h, "region", "Request from Planner: Review before Shell"));
    assert!(all_text(&h).contains("2 of 5"));
    assert!(!has_role_name(&h, "group", "Planner needs you"));
    assert!(click_role(&mut h, "button", "Next"));
    h.settle();
    assert!(has_role_name(&h, "group", "Planner wants to use Team"));
    assert!(click_role(&mut h, "button", "Next"));
    h.settle();
    assert!(has_role_name(&h, "group", "Jester asked Planner to do this"));
    assert!(all_text(&h).contains("4 of 5"));
    assert!(all_text(&h).contains("Answer the plan above, then send a message."));
    // Typing in the gated composer sends nothing.
    set_text(&mut h, "bcp-composer", "Do something else");
    h.focus("bcp-composer");
    h.press("Enter");
    h.settle();
    assert!(
        !h.state()
            .effects
            .iter()
            .any(|e| matches!(e, BotChatEffect::Send { .. } | BotChatEffect::AnswerHandoff { .. }))
    );
    // Approve the plan twice quickly: one request; a response receipt does not invent settlement.
    assert!(click_role(&mut h, "button", "Allow once"));
    let _ = click_role(&mut h, "button", "Allow once");
    h.settle();
    let plans: Vec<_> = h
        .state()
        .effects
        .iter()
        .filter_map(|e| match e {
            BotChatEffect::RespondPlan { plan_id, decision, .. } => Some((plan_id.clone(), decision.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(plans, vec![("plan-1".to_owned(), "approve".to_owned())]);
    h.update(|s, _| s.pane.on_plan_answer("plan-1", "approve", Ok("done".to_owned())));
    h.settle();
    assert!(
        has_role_name(&h, "group", "Jester asked Planner to do this"),
        "response receipt does not invent plan settlement"
    );
    assert!(click_role(&mut h, "button", "Next"));
    h.settle();
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    assert!(all_text(&h).contains("5 of 5"));
    assert!(!has_role_name(&h, "textbox", "Add a note and send to mark it done"));
    assert!(click_role(&mut h, "button", "Next"));
    h.settle();
    assert!(all_text(&h).contains("1 of 5"));
    assert!(has_role_name(&h, "group", "Planner needs you"));
}

/// ts: an open issue waits in the Needs-you slot and its action goes to the host; once settled it leaves no trace in the chat
#[test]
fn an_open_issue_waits_in_the_needs_you_slot_and_its_action_goes_to_the_host_once_settled_it_leaves_no_trace_in_the_chat()
 {
    let issue = serde_json::json!({
        "id": "issue-1",
        "botId": "bot-1",
        "kind": "routine_paused",
        "dedupeKey": "routine:r1",
        "title": "Morning brief is paused",
        "body": "It failed three times in a row.",
        "routineId": "r1",
        "actions": [{ "kind": "resume_routine", "routineId": "r1" }],
        "createdAt": 1,
    });
    let old = serde_json::json!({
        "id": "issue-0",
        "dedupeKey": "stall",
        "kind": "run_stalled",
        "title": "Still working?",
        "actions": [],
    });
    let mut snap = snapshot();
    snap.entries = vec![
        user("u1", "Plan my day"),
        BotTranscriptEntry::Issue { id: "e0".to_owned(), issue: old, status: "fixed".to_owned(), at: Some(1) },
        assistant("a1", "Here is your plan."),
        BotTranscriptEntry::Issue { id: "e1".to_owned(), issue, status: "open".to_owned(), at: Some(2) },
    ];
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "group", "Morning brief is paused"));
    assert!(all_text(&h).contains("Here is your plan."));
    assert!(!all_text(&h).contains("Still working?"), "a settled issue leaves no card behind");
    assert!(click_role(&mut h, "button", "Resume routine"));
    h.settle();
    assert!(
        h.state()
            .effects
            .iter()
            .any(|e| matches!(e, BotChatEffect::AnswerIssue { issue_id, .. } if issue_id == "issue-1"))
    );
    emit(
        &mut h,
        BotLiveEventKind::Entry(BotTranscriptEntry::Issue {
            id: "e1".to_owned(),
            issue: serde_json::json!({
                "id": "issue-1", "botId": "bot-1", "kind": "routine_paused", "dedupeKey": "routine:r1",
                "title": "Morning brief is paused", "body": "It failed three times in a row.", "routineId": "r1",
                "actions": [{ "kind": "resume_routine", "routineId": "r1" }], "createdAt": 1,
            }),
            status: "fixed".to_owned(),
            at: Some(3),
        }),
    );
    assert!(!all_text(&h).contains("Morning brief is paused"));
    assert!(all_text(&h).contains("Here is your plan."));
}

/// ts: a hand-off that arrives while a question is half answered waits behind it: the question and its draft stay on show
#[test]
fn a_hand_off_that_arrives_while_a_question_is_half_answered_waits_behind_it_the_question_and_its_draft_stay_on_show() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.question = Some(colour_question());
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    assert!(click_role(&mut h, "button", "Type your own answer"));
    h.settle();
    set_text(&mut h, "bcp-question-custom", "Teal, like the logo");
    emit(&mut h, BotLiveEventKind::Handoff(Some(handoff("ho-1", "action", true))));
    assert!(all_text(&h).contains("2 of 2"));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"), "the question stays on show");
    assert_eq!(field(&h, "bcp-question-custom", "value").unwrap_or_default(), "Teal, like the logo", "draft survives");
    assert!(!has_role_name(&h, "group", "Planner needs you"), "hand-off waits its turn");
    assert!(click_role(&mut h, "button", "Previous"));
    h.settle();
    assert!(has_role_name(&h, "group", "Planner needs you"));
}

/// ts: when the card on show is answered, the slot goes back to the first item still waiting
#[test]
fn when_the_card_on_show_is_answered_the_slot_goes_back_to_the_first_item_still_waiting() {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    snap.handoff = Some(handoff("ho-1", "action", true));
    let mut h = mount_pane(pane_with(snap));
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "approval-1".to_owned(),
            tool_call_id: "tool-approval".to_owned(),
            tool_name: "shell".to_owned(),
            summary: "Run a command".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: None,
            auto_would_judge: false,
        },
    );
    assert!(all_text(&h).contains("1 of 2"));
    assert!(click_role(&mut h, "button", "Next"));
    h.settle();
    assert!(has_role_name(&h, "region", "Request from Planner: Review before Shell"));
    assert_eq!(subtree_text(&h, "needs-you-announcement"), "Needs you, 2 of 2");
    h.update(|s, _| s.pane.on_approval_settled("approval-1"));
    h.settle();
    assert!(has_role_name(&h, "group", "Planner needs you"));
    assert!(!all_text(&h).contains(" of 2"), "one item left: no counter");
}

/// ts: only a pending plan gates the composer; active, ended and cleared host events release it
#[test]
fn only_a_pending_plan_gates_the_composer_active_ended_and_cleared_host_events_release_it() {
    let mut snap = snapshot();
    snap.plan = Some(pending_plan("pending"));
    let mut h = mount_pane(pane_with(snap));
    assert!(has_role_name(&h, "button", "Allow once"));
    assert!(states(&h, "button", "Send message").iter().any(|s| s == "disabled"));
    emit(&mut h, BotLiveEventKind::Plan(Some(pending_plan("active"))));
    let mut active = pending_plan("active");
    active.revision = 2;
    h.update(|s, _| {
        if let Some(snap) = &mut s.pane.snapshot {
            snap.plan = Some(active.clone());
        }
    });
    h.settle();
    assert!(has_role_name(&h, "button", "Stop plan"));
    set_text(&mut h, "bcp-composer", "A normal message"); // An empty box sends nothing (composer.tsx:4840).
    assert!(!states(&h, "button", "Send message").iter().any(|s| s == "disabled"));
    click_send(&mut h);
    assert_eq!(send_effects(&h).len(), 1);
    let mut finished = pending_plan("finished");
    finished.revision = 3;
    emit(&mut h, BotLiveEventKind::Plan(Some(finished)));
    assert!(all_text(&h).contains("Plan ended · 0 of 1 steps"));
    set_text(&mut h, "bcp-composer", "After the plan");
    click_send(&mut h);
    assert_eq!(send_effects(&h).len(), 2);
    emit(&mut h, BotLiveEventKind::Plan(None));
    assert!(!all_text(&h).contains("Plan ended"));
    assert!(!states(&h, "button", "Send message").iter().any(|s| s == "disabled"));
}

/// ts: a not_waiting plan answer stays truthful, keeps the card and can be retried after a host failure
#[test]
fn a_not_waiting_plan_answer_stays_truthful_keeps_the_card_and_can_be_retried_after_a_host_failure() {
    let mut snap = snapshot();
    snap.plan = Some(pending_plan("pending"));
    let mut h = mount_pane(pane_with(snap));
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    h.update(|s, _| s.pane.on_plan_answer("plan-1", "approve", Ok("not_waiting".to_owned())));
    h.settle();
    assert!(all_text(&h).contains("That plan was already answered or closed."));
    assert!(!states(&h, "button", "Allow once").iter().any(|s| s == "disabled"));
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    h.update(|s, _| s.pane.on_plan_answer("plan-1", "approve", Err("Access changed. Ask for a new plan.".to_owned())));
    h.settle();
    assert!(all_text(&h).contains("Access changed. Ask for a new plan."));
    assert!(!states(&h, "button", "Allow once").iter().any(|s| s == "disabled"));
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    h.update(|s, _| s.pane.on_plan_answer("plan-1", "approve", Ok("done".to_owned())));
    h.settle();
    assert!(!all_text(&h).contains("Access changed. Ask for a new plan."));
    assert!(has_role_name(&h, "button", "Deny"));
    assert!(h.all_by_role("alert").is_empty());
    assert!(states(&h, "button", "Send message").iter().any(|s| s == "disabled"));
    assert!(!h.state().effects.iter().any(|e| matches!(e, BotChatEffect::Send { .. })));
    assert_eq!(h.state().effects.iter().filter(|e| matches!(e, BotChatEffect::RespondPlan { .. })).count(), 3);
}

/// ts: the plan's ${label} forwards the exact IPC decision and waits for the host event
#[test]
fn the_plans_label_forwards_the_exact_ipc_decision_and_waits_for_the_host_event() {
    for (label, decision, status) in [("Deny", "not_now", "pending"), ("Stop plan", "stop", "active")] {
        let mut snap = snapshot();
        snap.plan = Some(pending_plan(status));
        let mut h = mount_pane(pane_with(snap));
        assert!(click_role(&mut h, "button", label), "{label}");
        h.settle();
        let plan_effects: Vec<_> = h
            .state()
            .effects
            .iter()
            .filter_map(|e| match e {
                BotChatEffect::RespondPlan { bot_id, plan_id, decision, .. } => {
                    Some((bot_id.clone(), plan_id.clone(), decision.clone()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(plan_effects, vec![("bot-1".to_owned(), "plan-1".to_owned(), decision.to_owned())]);
        assert!(all_text(&h).contains("Prepare the team calendar"));
        emit(&mut h, BotLiveEventKind::Plan(None));
        assert!(!all_text(&h).contains("Prepare the team calendar"));
        assert!(!states(&h, "textbox", "Message Planner").iter().any(|s| s == "disabled"));
    }
}

/// ts: a repeated approval requests Always truthfully, preserves the draft and Manage opens Settings → Approvals
#[test]
fn a_repeated_approval_requests_always_truthfully_preserves_the_draft_and_manage_opens_settings_approvals() {
    let mut h = mount_pane(base_pane());
    set_text(&mut h, "bcp-composer", "Keep this draft");
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "always-1".to_owned(),
            tool_call_id: "call-a".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "Send the update.".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: Some(BotApprovalAlways { key: "k".to_owned(), count: 3 }),
            auto_would_judge: true,
        },
    );
    assert!(h.by_role("region", "Request from Planner: Review before Send email").is_some(), "approval card");
    assert!(all_text(&h).contains("You’ve allowed this 3 times in the last 2 weeks."));
    let names: Vec<String> = h.all_by_role("button").into_iter().filter_map(|b| b.name().map(str::to_owned)).collect();
    let pos = |n: &str| names.iter().position(|x| x == n).unwrap_or(999);
    assert!(pos("Deny") < pos("Allow once") && pos("Allow once") < pos("More ways to allow"));
    choose_always(&mut h);
    assert_eq!(approval_effects(&h), vec![("always-1".to_owned(), "allow".to_owned(), Some("always".to_owned()))]);
    // While it sends, Allow says so and a second click goes nowhere.
    assert!(has_role_name(&h, "button", "Sending…"));
    assert!(click_role(&mut h, "button", "Sending…"));
    h.settle();
    assert_eq!(approval_effects(&h).len(), 1);
    assert!(!all_text(&h).contains("Always allow requested."));
    complete_approval_group(&mut h, &["always-1".to_owned()], vec![Ok(true)]);
    assert_eq!(field(&h, "bcp-composer", "value").unwrap_or_default(), "Keep this draft");
    assert!(all_text(&h).contains("Always allow requested."));
    assert!(all_text(&h).contains("Manage"));
    assert!(click_role(&mut h, "button", "Manage"));
    h.settle();
    assert!(
        h.state()
            .effects
            .iter()
            .any(|e| matches!(e, BotChatEffect::OpenSettings { section } if section == "approvals"))
    );
}

/// ts: the first approval card already offers Always allow, without a repeat note or Auto
#[test]
fn the_first_approval_card_already_offers_always_allow_without_a_repeat_note_or_auto() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "first-1".to_owned(),
            tool_call_id: "call-a".to_owned(),
            tool_name: "composio".to_owned(),
            summary: "Composio · Gmail: Send email".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: Some(BotApprovalAlways { key: "k".to_owned(), count: 0 }),
            auto_would_judge: true,
        },
    );
    assert!(h.by_role("region", "Request from Planner: Review before Composio").is_some());
    assert!(all_text(&h).contains("Composio · Gmail: Send email"));
    assert!(!all_text(&h).contains("You’ve allowed this"));
    assert!(!has_role_name(&h, "button", "Switch to Auto"));
    choose_always(&mut h);
    assert_eq!(approval_effects(&h), vec![("first-1".to_owned(), "allow".to_owned(), Some("always".to_owned()))]);
}

/// ts: in Ask, a repeated approval also offers Auto, which saves the Mac's mode through settings
#[test]
fn in_ask_a_repeated_approval_also_offers_auto_which_saves_the_macs_mode_through_settings() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "w-1".to_owned(),
            tool_call_id: "call-a".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "Send the update.".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: Some(BotApprovalAlways { key: "k".to_owned(), count: 3 }),
            auto_would_judge: true,
        },
    );
    assert!(has_role_name(&h, "button", "Switch to Auto"));
    assert!(click_role(&mut h, "button", "Switch to Auto"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(e, BotChatEffect::SetApprovalMode { mode } if mode == "auto")));
    assert_eq!(h.state().pane.approval_mode_changed.as_deref(), Some("auto"));
    assert_eq!(approval_effects(&h).len(), 0, "switching answers nothing");
    assert!(!has_role_name(&h, "button", "Switch to Auto"), "once in Auto the offer goes");
}

/// ts: Auto is offered only for a repeat, only in Ask, only where Auto would judge, and only when a model could
#[test]
fn auto_is_offered_only_for_a_repeat_only_in_ask_only_where_auto_would_judge_and_only_when_a_model_could() {
    assert!(should_offer_auto_mode("ask", 3, true, true));
    assert!(!should_offer_auto_mode("ask", 2, true, true));
    assert!(!should_offer_auto_mode("auto", 3, true, true));
    assert!(!should_offer_auto_mode("never", 3, true, true));
    assert!(!should_offer_auto_mode("ask", 3, true, false));
    assert!(!should_offer_auto_mode("ask", 3, false, true));
    let cases: Vec<(&str, &str, bool, bool, bool)> = vec![
        ("a first-time card", "ask", true, false, true),
        ("already in Never ask", "never", true, true, true),
        ("already in Auto", "auto", true, true, true),
        ("no model that could judge", "ask", true, true, false),
        ("only an agent-runtime provider", "ask", true, true, false),
        ("a card Auto would still show", "ask", true, true, false),
    ];
    for (index, (name, mode, always, would_judge, judge_model)) in cases.into_iter().enumerate() {
        let mut pane = base_pane();
        pane.approval_mode = mode.to_owned();
        pane.has_judge_model = judge_model;
        let mut h = mount_pane(pane);
        emit_prompt(
            &mut h,
            BotApprovalPrompt {
                bot_id: "bot-1".to_owned(),
                wait_id: format!("wait-{index}"),
                tool_call_id: "call-a".to_owned(),
                tool_name: "send_email".to_owned(),
                summary: "Send the update.".to_owned(),
                arguments_hash: None,
                run_hash: None,
                always: always.then_some(BotApprovalAlways { key: "k".to_owned(), count: 3 }),
                auto_would_judge: would_judge,
            },
        );
        assert!(h.by_role("region", "Request from Planner: Review before Send email").is_some());
        assert!(!has_role_name(&h, "button", "Switch to Auto"), "{name}");
    }
}

/// ts: Always errors keep the card retryable; a settled old card never returns after a late failure
#[test]
fn always_errors_keep_the_card_retryable_a_settled_old_card_never_returns_after_a_late_failure() {
    let mut h = mount_pane(base_pane());
    let prompt = BotApprovalPrompt {
        bot_id: "bot-1".to_owned(),
        wait_id: "always-old".to_owned(),
        tool_call_id: "call-a".to_owned(),
        tool_name: "send_email".to_owned(),
        summary: "Old update".to_owned(),
        arguments_hash: None,
        run_hash: None,
        always: Some(BotApprovalAlways { key: "k".to_owned(), count: 3 }),
        auto_would_judge: false,
    };
    emit_prompt(&mut h, prompt.clone());
    choose_always(&mut h);
    complete_approval_group(&mut h, &["always-old".to_owned()], vec![Err("Could not send this answer.".to_owned())]);
    assert!(all_text(&h).contains("Could not send this answer."));
    assert!(!states(&h, "button", "More ways to allow").iter().any(|s| s == "disabled"));
    choose_always(&mut h);
    h.update(|s, _| s.pane.on_approval_settled("always-old"));
    let mut newer = prompt.clone();
    newer.wait_id = "always-new".to_owned();
    newer.summary = "New update".to_owned();
    emit_prompt(&mut h, newer);
    assert!(all_text(&h).contains("New update"));
    complete_approval_group(&mut h, &["always-old".to_owned()], vec![Err("Old request failed".to_owned())]);
    assert!(!all_text(&h).contains("Old update"));
    assert!(!all_text(&h).contains("Old request failed"));
    assert!(!states(&h, "button", "More ways to allow").iter().any(|s| s == "disabled"));
    assert_eq!(approval_effects(&h).len(), 2);
}

/// ts: an unoffered approval has no Always button and Allow sends no scope property
#[test]
fn an_unoffered_approval_has_no_always_button_and_allow_sends_no_scope_property() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "once-1".to_owned(),
            tool_call_id: "c".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "Once only".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: None,
            auto_would_judge: false,
        },
    );
    assert!(!has_role_name(&h, "button", "More ways to allow"));
    assert!(click_role(&mut h, "button", "Allow once"));
    h.settle();
    assert_eq!(approval_effects(&h), vec![("once-1".to_owned(), "allow".to_owned(), None)]);
}

/// ts: a declined bridge ACK never claims Always was requested and keeps the card retryable
#[test]
fn a_declined_bridge_ack_never_claims_always_was_requested_and_keeps_the_card_retryable() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "gone-1".to_owned(),
            tool_call_id: "c".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "Changed approval".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: Some(BotApprovalAlways { key: "k".to_owned(), count: 3 }),
            auto_would_judge: false,
        },
    );
    choose_always(&mut h);
    complete_approval_group(&mut h, &["gone-1".to_owned()], vec![Ok(false)]);
    assert!(all_text(&h).contains("That approval was already answered or closed."));
    assert!(!states(&h, "button", "More ways to allow").iter().any(|s| s == "disabled"));
    assert!(!all_text(&h).contains("Always allow requested."));
}

/// ts: the approval keyboard shortcut stays one-time on an offered card, respects drafts and cannot reenter
#[test]
fn the_approval_keyboard_shortcut_stays_one_time_on_an_offered_card_respects_drafts_and_cannot_reenter() {
    let mut h = mount_pane(base_pane());
    emit_prompt(
        &mut h,
        BotApprovalPrompt {
            bot_id: "bot-1".to_owned(),
            wait_id: "keys-1".to_owned(),
            tool_call_id: "c".to_owned(),
            tool_name: "send_email".to_owned(),
            summary: "An offered approval".to_owned(),
            arguments_hash: None,
            run_hash: None,
            always: Some(BotApprovalAlways { key: "k".to_owned(), count: 3 }),
            auto_would_judge: false,
        },
    );
    let allow = h.by_role("button", "Allow once").expect("Allow once");
    let _ = allow;
    set_text(&mut h, "bcp-composer", "An unsent draft");
    h.focus("bcp-composer");
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(approval_effects(&h).len(), 0, "a draft blocks the shortcut");
    set_text(&mut h, "bcp-composer", "");
    h.focus("bcp-composer");
    h.press("Meta+Enter");
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(approval_effects(&h), vec![("keys-1".to_owned(), "allow".to_owned(), None)]);
    complete_approval_group(&mut h, &["keys-1".to_owned()], vec![Ok(true)]);
    assert!(all_text(&h).contains("Allowed once"));
}

fn running(change: impl FnOnce(&mut BotLiveSnapshot)) -> BotChatPaneState {
    let mut snap = snapshot();
    snap.state = BotSessionState::Running { submission_id: "s1".to_owned() };
    change(&mut snap);
    pane_with(snap)
}

fn shell_prompt() -> BotApprovalPrompt {
    BotApprovalPrompt {
        bot_id: "bot-1".to_owned(),
        wait_id: "approval-1".to_owned(),
        tool_call_id: "tool-approval".to_owned(),
        tool_name: "shell".to_owned(),
        summary: "Run a command".to_owned(),
        ..BotApprovalPrompt::default()
    }
}

/// rust-only: a chat opened again never reuses a request id, so the host cannot take a new message for an old one
#[test]
fn two_panes_for_the_same_bot_never_send_under_the_same_request_id() {
    let sent_id = || {
        let mut h = mount_pane(pane_with(snapshot()));
        set_text(&mut h, "bcp-composer", "Hello");
        assert!(click_role(&mut h, "button", "Send message"));
        send_effects(&h)[0].0.clone()
    };
    assert_ne!(sent_id(), sent_id());
}

/// rust-only: an event lost while the pane waits for a fresh snapshot asks for another one
#[test]
fn a_gap_among_the_events_held_for_a_snapshot_asks_for_another() {
    let mut h = mount_pane(pane_with(snapshot()));
    let epoch = h.state().pane.snapshot.as_ref().unwrap().epoch.clone();
    let partial = |text: &str| BotLiveEventKind::Partial(Some(text.to_owned()));
    h.update(|s, _| s.pane.begin_subscribe());
    h.update(|s, _| s.pane.resubscribe_needed = true);
    // The snapshot on its way stands at 4; event 5 never arrived.
    emit_at(&mut h, &epoch, 6, partial("after the gap"));
    h.update(|s, _| {
        let fresh = BotLiveSnapshot { seq: 4, epoch: epoch.clone(), ..snapshot() };
        s.pane.on_snapshot(fresh);
    });
    assert!(h.state().pane.resubscribe_needed, "the gap is not papered over");
    assert_ne!(h.state().pane.snapshot.as_ref().unwrap().partial.as_deref(), Some("after the gap"));
}

/// rust-only: ⌘↩ answers the approval on show, and only while the message box is empty and that card is the one shown
#[test]
fn the_approval_keys_answer_only_the_card_on_show() {
    let approvals = |h: &Harness<PaneHarness>| {
        h.state().effects.iter().filter(|effect| matches!(effect, BotChatEffect::Approve { .. })).count()
    };
    let mut h = mount_pane(running(|snap| snap.handoff = Some(handoff("ho-1", "action", true))));
    emit_prompt(&mut h, shell_prompt());
    assert!(has_role_name(&h, "group", "Planner needs you"));
    h.focus("bcp-composer");
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(approvals(&h), 0, "the approval is behind another card");
    emit(&mut h, BotLiveEventKind::Handoff(None));
    set_text(&mut h, "bcp-composer", "words");
    h.focus("bcp-composer");
    h.press("Meta+Backspace");
    h.settle();
    assert_eq!(approvals(&h), 0, "the message box keeps its own keys");
    set_text(&mut h, "bcp-composer", "");
    h.press("Meta+Enter");
    h.settle();
    assert_eq!(approvals(&h), 1);
}

/// rust-only: a suggested skill is answered as a skill, never as a routine proposal
#[test]
fn a_skill_suggestion_is_answered_as_a_skill() {
    let mut snap = snapshot();
    snap.entries = vec![BotTranscriptEntry::SkillProposal {
        id: "sp-1".to_owned(),
        proposal: serde_json::json!({
            "proposalId": "skill-1", "name": "Weekly review", "why": "You do this every Friday.",
            "description": "Collects the week.",
        }),
        status: "pending".to_owned(),
        at: Some(1),
    }];
    let mut pane = pane_with(snap);
    let card = BotCard::Skill { proposal_id: "skill-1".to_owned() };
    let effects = pane.handle_action(BotChatPaneAction::AnswerCard { card: card.clone(), decision: "add".to_owned() });
    let expected =
        BotChatEffect::AnswerCard { bot_id: "bot-1".to_owned(), card: card.clone(), decision: "add".to_owned() };
    assert_eq!(effects, [expected]);
    assert_eq!(pane.card_busy(&card), Some("add"));
    let again = pane.handle_action(BotChatPaneAction::AnswerCard { card, decision: "dismiss".to_owned() });
    assert_eq!(again, [], "one card, one answer");
}

/// rust-only: several questions are asked one at a time and answered together; the next prompt starts empty
#[test]
fn several_questions_are_answered_together_and_the_next_prompt_starts_empty() {
    let mut question = colour_question();
    let mut days = question.questions[0].clone();
    days.question = "Which days?".to_owned();
    days.multi_select = true;
    question.questions.push(days);
    let mut h = mount_pane(running(|snap| snap.question = Some(question)));
    let choose = |h: &mut Harness<PaneHarness>, label: &str| {
        let options = h.all_by_role("button");
        let option = options.into_iter().find(|node| node.name().is_some_and(|name| name.starts_with(label)));
        h.click_node(&option.unwrap_or_else(|| panic!("no option {label}")));
        h.settle();
    };
    choose(&mut h, "Red");
    assert!(click_role(&mut h, "button", "Next"));
    h.settle();
    assert!(has_role_name(&h, "heading", "Which days?"));
    choose(&mut h, "Red");
    choose(&mut h, "Blue");
    assert!(click_role(&mut h, "button", "Submit"));
    h.settle();
    let Some(BotChatEffect::AnswerQuestion { wait_id, response, .. }) = h.state().effects.last() else {
        panic!("the prompt was answered")
    };
    assert_eq!(wait_id, "wait-1");
    let answers: Vec<serde_json::Value> = response.answers.iter().map(|answer| answer.to_wire()).collect();
    assert_eq!(
        serde_json::Value::from(answers),
        serde_json::json!([
            { "questionIndex": 0, "kind": "option", "answer": "Red" },
            { "questionIndex": 1, "kind": "multi", "selected": ["Blue", "Red"] },
        ])
    );
    let next = BotPendingQuestion { wait_id: "wait-2".to_owned(), ..colour_question() };
    emit(&mut h, BotLiveEventKind::Question(Some(next)));
    assert!(has_role_name(&h, "heading", "Which colour should the banner use?"));
    assert!(!has_role_name(&h, "button", "Submit"), "nothing is chosen (ask-user-question-composer.tsx:417)");
}

/// rust-only (`selectOption` at renderer/components/ask-user-question-composer.tsx:133): an option picked
/// after typing an own answer is the answer that is sent
#[test]
fn picking_an_option_drops_the_answer_that_was_being_typed() {
    let mut h = mount_pane(running(|snap| snap.question = Some(colour_question())));
    h.click("bcp-question-custom-toggle");
    h.settle();
    set_text(&mut h, "bcp-question-custom", "Teal");
    h.click("bcp-question-option-Red");
    h.settle();
    assert!(h.by_key("bcp-question-custom").is_none());
    assert!(click_role(&mut h, "button", "Submit"));
    h.settle();
    let Some(BotChatEffect::AnswerQuestion { response, .. }) = h.state().effects.last() else {
        panic!("the prompt was answered")
    };
    assert_eq!((response.answers[0].kind.as_str(), response.answers[0].answer.as_str()), ("option", "Red"));
}

/// rust-only: a refused send gives its photos back with its words, before anything typed since
#[test]
fn a_refused_send_gives_words_and_photos_back() {
    let mut pane = pane_with(snapshot());
    pane.attach_photo("cat.png");
    pane.draft = "Look".to_owned();
    let (request_id, _) = pane.send(false).unwrap();
    assert_eq!((pane.attached_photos, pane.draft.as_str()), (0, ""));
    pane.draft = "and this".to_owned();
    pane.attach_photo("dog.png");
    pane.on_send_failed(&request_id, "Busy.");
    assert_eq!(pane.attachment_names, ["cat.png", "dog.png"]);
    assert_eq!(pane.attached_photos, 2);
    assert!(pane.draft.starts_with("Look") && pane.draft.ends_with("and this"), "{:?}", pane.draft);
}

/// rust-only: an accepted message whose entry never shows does not stay in the chat for good
#[test]
fn an_accepted_echo_that_never_settles_leaves() {
    let mut pane = pane_with(snapshot());
    pane.draft = "Hello".to_owned();
    let (request_id, _) = pane.send(false).unwrap();
    pane.on_send_ack(&request_id);
    pane.tick(pane.now_ms + PENDING_SEND_SETTLE_MS - 1);
    assert_eq!(pane.pending_sends.len(), 1);
    pane.tick(pane.now_ms + 1);
    assert!(pane.pending_sends.is_empty());
}

/// rust-only: a run held by a provider's usage limit says when it tries again, and Retry now tries at once
#[test]
fn a_run_waiting_for_a_usage_limit_offers_retry_now() {
    let mut pane = running(|_| {});
    let at = pane.now_ms + 3_600_000;
    pane.usage_limit = Some(BotUsageLimitWait {
        provider_label: "Codex".to_owned(),
        next_try_at: at,
        trying: false,
        next_try: "at 3:00 PM".to_owned(),
    });
    let mut h = mount_pane(pane);
    assert!(all_text(&h).contains("Waiting for Codex’s usage limit"));
    assert!(
        all_text(&h)
            .contains("Next try at 3:00 PM. Planner keeps the same model and carries on when the limit clears.")
    );
    assert!(click_role(&mut h, "button", "Retry now"));
    let retried = BotChatEffect::RetryUsageLimit { bot_id: "bot-1".to_owned() };
    assert_eq!(h.state().effects.last(), Some(&retried));
    h.update(|s, _| s.pane.tick(at));
    h.settle();
    assert!(all_text(&h).contains("Trying Codex again…"));
    assert!(!has_role_name(&h, "button", "Retry now"));
}

/// rust-only: the status line names the app, says the Bot is still going after two minutes, and offers Stop after ten quiet ones
#[test]
fn a_long_quiet_turn_says_it_is_still_going_then_that_it_takes_longer() {
    let start = 1_000_000;
    let mut h = mount_pane(running(|snap| {
        snap.activity = Some(BotLiveActivity {
            phase: "app".to_owned(),
            app: Some("Gmail".to_owned()),
            started_at: start,
            step: None,
        });
    }));
    assert!(has_role_name(&h, "group", "Using Gmail"));
    let note_after = |h: &mut Harness<PaneHarness>, ms: i64| {
        h.update(|s, _| s.pane.tick(start + ms));
        h.settle();
        subtree_text(h, "bcp-still-going")
    };
    assert_eq!(note_after(&mut h, 119_999), "");
    assert_eq!(note_after(&mut h, 120_000), "Still going. I'll message you when it's done.");
    assert_eq!(note_after(&mut h, 600_000), "This is taking longer than usual. You can stop it from the message box.");
}

/// rust-only: composer Attach opens picker, renders attachment chips with remove, sends, and restores on failure
#[test]
fn composer_attach_opens_picker_renders_attachment_chips_removes_and_sends() {
    use aiden_feature_bots_pages::chat_pane::BotChatAttachment;

    let mut h = mount_pane(pane_with(snapshot()));
    assert!(click_role(&mut h, "button", "Attach files or images"));
    h.settle();
    assert!(
        h.state().effects.iter().any(|e| matches!(e, BotChatEffect::PickAttachments { bot_id } if bot_id == "bot-1"))
    );

    h.update(|s, _| {
        s.pane.add_attachment(BotChatAttachment {
            id: "att-1".to_owned(),
            name: "photo-1.png".to_owned(),
            mime_type: "image/png".to_owned(),
            path: Some("/tmp/photo-1.png".to_owned()),
            data: None,
        });
        s.pane.add_attachment(BotChatAttachment {
            id: "att-2".to_owned(),
            name: "notes.pdf".to_owned(),
            mime_type: "application/pdf".to_owned(),
            path: Some("/tmp/notes.pdf".to_owned()),
            data: None,
        });
    });
    h.settle();
    assert!(all_text(&h).contains("2 attachments are ready."));
    assert!(all_text(&h).contains("photo-1.png"));
    assert!(all_text(&h).contains("notes.pdf"));

    assert!(click_role(&mut h, "button", "Remove notes.pdf"));
    h.settle();
    assert!(all_text(&h).contains("1 attachment is ready."));
    assert!(!all_text(&h).contains("notes.pdf"));

    assert!(click_role(&mut h, "button", "Send message"));
    h.settle();
    let req_id = h
        .state()
        .effects
        .iter()
        .find_map(|e| match e {
            BotChatEffect::Send { request_id, photos, .. } if *photos == 1 => Some(request_id.clone()),
            _ => None,
        })
        .expect("send effect with 1 attachment");
    assert!(h.state().pane.attachments.is_empty());

    h.update(|s, _| s.pane.on_send_failed(&req_id, "Network lost"));
    h.settle();
    assert_eq!(h.state().pane.attachments.len(), 1);
    assert_eq!(h.state().pane.attachments[0].name, "photo-1.png");
    assert!(all_text(&h).contains("1 attachment is ready."));
}

/// rust-only: composer Voice toggles recording/transcribing and inserts transcript into the draft
#[test]
fn composer_voice_toggles_recording_and_inserts_transcript_into_draft() {
    use aiden_feature_bots_pages::chat_pane::BotVoiceInputState;

    let mut pane = pane_with(snapshot());
    pane.draft = "Hello".to_owned();
    let mut h = mount_pane(pane);
    h.update(|s, _| s.pane.sync_edits(&mut s.edits));
    h.settle();

    assert!(click_role(&mut h, "button", "Start voice input"));
    h.settle();
    assert_eq!(h.state().pane.voice_state, BotVoiceInputState::Recording);
    assert!(
        h.state().effects.iter().any(|e| matches!(e, BotChatEffect::StartVoiceInput { bot_id } if bot_id == "bot-1"))
    );
    assert!(has_role_name(&h, "button", "Stop voice input"));

    assert!(click_role(&mut h, "button", "Stop voice input"));
    h.settle();
    assert_eq!(h.state().pane.voice_state, BotVoiceInputState::Transcribing);
    assert!(
        h.state().effects.iter().any(|e| matches!(e, BotChatEffect::StopVoiceInput { bot_id } if bot_id == "bot-1"))
    );
    assert!(has_role_name(&h, "button", "Transcribing voice…"));

    h.update(|s, _| {
        let _ = s
            .pane
            .dispatch(BotChatPaneAction::InsertVoiceTranscript { text: "world from voice".to_owned() }, &mut s.edits);
    });
    h.settle();
    assert_eq!(h.state().pane.voice_state, BotVoiceInputState::Idle);
    assert_eq!(h.state().pane.draft, "Hello world from voice");
    assert_eq!(field(&h, "bcp-composer", "value").as_deref(), Some("Hello world from voice"));
    assert!(has_role_name(&h, "button", "Start voice input"));
}

/// rust-only: shared images render decoded pixels or clean fallback and trigger PreviewImage on click
#[test]
fn shared_image_renders_real_pixels_or_fallback_and_triggers_preview_on_click() {
    use std::sync::Arc;

    use aiden_feature_bots_pages::chat_pane::{BotChatPaneViewHooks, BotSharedImageRef, bot_chat_pane_view_with_hooks};

    struct ImageHarness {
        pane: BotChatPaneState,
        edits: BotChatPaneEdits,
        effects: Vec<BotChatEffect>,
        hooks: BotChatPaneViewHooks<ImageHarness>,
    }

    fn image_view(s: &ImageHarness, _: &mut Cx<ImageHarness>) -> El {
        let (p, t, _) = kit();
        bot_chat_pane_view_with_hooks(
            &s.pane,
            &s.edits,
            |st: &mut ImageHarness| &mut st.edits,
            Rc::new(|st: &mut ImageHarness, action: BotChatPaneAction| {
                let fx = st.pane.dispatch(action, &mut st.edits);
                st.effects.extend(fx);
            }),
            Rc::new(|st: &mut ImageHarness, text: BotPaneText| {
                if let BotPaneText::Composer(val) = text {
                    st.pane.draft = val;
                }
            }),
            &s.hooks,
            &p,
            &t,
        )
    }

    let cache = rune::ImageCache::new(Arc::new(|| {}));
    let decoded = cache.rgba(16, 12, vec![255; 16 * 12 * 4]);
    let decoded_for_hook = decoded.clone();
    let hooks = BotChatPaneViewHooks {
        resolve_shared_image: Some(Rc::new(move |img: &BotSharedImageRef<'_>| {
            (img.id == "img-1" && !img.data.is_empty()).then(|| decoded_for_hook.clone())
        })),
        ..Default::default()
    };

    let mut snap = snapshot();
    snap.entries = vec![
        BotTranscriptEntry::SharedImage {
            id: "img-1".to_owned(),
            name: "diagram.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size: 128,
            data: "iVBORw0KGgo=".to_owned(),
            at: Some(10),
        },
        BotTranscriptEntry::SharedImage {
            id: "img-2".to_owned(),
            name: "missing.png".to_owned(),
            mime_type: "image/png".to_owned(),
            size: 0,
            data: String::new(),
            at: Some(20),
        },
    ];
    let state = ImageHarness { pane: pane_with(snap), edits: BotChatPaneEdits::default(), effects: Vec::new(), hooks };
    let mut h = mount_with(state, image_view);

    assert!(has_role_name(&h, "img", "diagram.png"));
    assert!(has_role_name(&h, "button", "Preview diagram.png"));
    assert!(has_role_name(&h, "img", "missing.png"));
    assert!(all_text(&h).contains("Image: missing.png"));
    assert!(!has_role_name(&h, "button", "Preview missing.png"));

    assert!(click_role(&mut h, "button", "Preview diagram.png"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(
        e,
        BotChatEffect::PreviewImage { bot_id, id, name, mime_type, data }
            if bot_id == "bot-1"
                && id == "img-1"
                && name == "diagram.png"
                && mime_type == "image/png"
                && data == "iVBORw0KGgo="
    )));
}

/// rust-only: persisted resume journal store saves, hydrates across restarts, settles, and fails closed on write error
#[test]
fn persisted_resume_journal_saves_hydrates_across_restart_and_settles() {
    use std::cell::RefCell;
    use std::collections::HashMap;

    use aiden_feature_bots_pages::chat_pane::{
        BotResumeAcknowledgement, BotResumeJournalStore, SharedResumeJournalStore,
    };

    #[derive(Debug, Default)]
    struct TestStore {
        rows: HashMap<String, Vec<BotResumeAttempt>>,
        fail_save: bool,
        fail_load: bool,
    }

    impl BotResumeJournalStore for TestStore {
        fn load(&self, bot_id: &str) -> Result<Vec<BotResumeAttempt>, String> {
            if self.fail_load {
                return Err("Saved Resume requests need review.".to_owned());
            }
            Ok(self.rows.get(bot_id).cloned().unwrap_or_default())
        }

        fn save(&mut self, attempt: &BotResumeAttempt) -> Result<(), String> {
            if self.fail_save {
                return Err("disk full".to_owned());
            }
            let entry = self.rows.entry(attempt.bot_id.clone()).or_default();
            entry.retain(|r| r.request_id != attempt.request_id);
            entry.push(attempt.clone());
            Ok(())
        }

        fn remove(&mut self, bot_id: &str, request_id: &str) -> Result<(), String> {
            if let Some(entry) = self.rows.get_mut(bot_id) {
                entry.retain(|r| r.request_id != request_id);
            }
            Ok(())
        }
    }

    let store: SharedResumeJournalStore = Rc::new(RefCell::new(TestStore::default()));
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "sub-9".to_owned(), blocked: None };

    let mut pane1 = pane_with(snap.clone());
    pane1.now_ms = 5_000;
    pane1.attach_resume_journal_store(store.clone());
    let attempt = BotResumeAttempt {
        version: 1,
        bot_id: "bot-1".to_owned(),
        submission_id: "sub-9".to_owned(),
        request_id: "req-persist-1".to_owned(),
        acknowledgement: BotResumeAcknowledgement::ordinary(),
        created_at: 5_000,
        attempts: 0,
    };
    let saved = pane1.journal.record(attempt, false, 5_000).expect("persisted save");
    assert_eq!(saved.attempts, 1);

    // Simulate app restart with a fresh pane attached to the same store.
    let mut pane2 = pane_with(snap);
    pane2.attach_resume_journal_store(store.clone());
    assert_eq!(pane2.saved_resumes.len(), 1);
    assert_eq!(pane2.saved_resumes[0].request_id, "req-persist-1");
    let h = mount_pane(pane2.clone());
    assert!(has_role_name(&h, "button", "Retry saved Resume"));

    // Settling removes it from the persistent store.
    assert!(pane2.journal.settle("req-persist-1"));
    let mut pane3 = pane_with(snapshot());
    pane3.attach_resume_journal_store(store);
    assert!(pane3.saved_resumes.is_empty());

    // Failing store refuses writes without mutating in-memory rows.
    let failing: SharedResumeJournalStore = Rc::new(RefCell::new(TestStore { fail_save: true, ..Default::default() }));
    let mut pane4 = pane_with(snapshot());
    pane4.attach_resume_journal_store(failing);
    let err = pane4
        .journal
        .record(
            BotResumeAttempt {
                version: 1,
                bot_id: "bot-1".to_owned(),
                submission_id: "sub-10".to_owned(),
                request_id: "req-fail".to_owned(),
                acknowledgement: BotResumeAcknowledgement::ordinary(),
                created_at: 1_000,
                attempts: 0,
            },
            false,
            1_000,
        )
        .expect_err("failing store must fail closed");
    assert_eq!(err, "This device couldn’t retain the Resume request safely.");
    assert!(pane4.journal.pending("bot-1").is_empty());

    // A journal that can't be read may hold an unconfirmed Resume, so no other one may start.
    let unreadable: SharedResumeJournalStore =
        Rc::new(RefCell::new(TestStore { fail_load: true, ..Default::default() }));
    let mut snap = snapshot();
    snap.state = BotSessionState::Interrupted { submission_id: "sub-9".to_owned(), blocked: None };
    let mut pane5 = pane_with(snap);
    pane5.attach_resume_journal_store(unreadable);
    assert_eq!(pane5.resume_clicked(), Err("Saved Resume requests need review.".to_owned()));
    assert!(!pane5.resume_sending);
    let h = mount_pane(pane5);
    assert!(all_text(&h).contains("Saved Resume requests need review."));
}

/// rust-only: toasts expire automatically based on TTL when tick_toasts or tick advances the clock
#[test]
fn toasts_expire_automatically_on_tick_toasts_and_tick() {
    let mut pane = pane_with(snapshot());
    pane.now_ms = 10_000;
    pane.push_toast("info", "Copied to clipboard", None);
    pane.push_toast("error", "Could not reach host", None);
    let mut h = mount_pane(pane);
    assert!(all_text(&h).contains("Copied to clipboard"));
    assert!(all_text(&h).contains("Could not reach host"));

    let dismissed_early = super::edit(&mut h, |s| s.pane.tick_toasts(13_999));
    h.settle();
    assert_eq!(dismissed_early, 0);
    assert_eq!(h.state().pane.toasts.len(), 2);

    let dismissed = super::edit(&mut h, |s| s.pane.tick_toasts(14_000));
    h.settle();
    assert_eq!(dismissed, 2, "errors leave with the rest, as Sonner's do");
    assert!(!all_text(&h).contains("Copied to clipboard"));
    assert!(!all_text(&h).contains("Could not reach host"));

    h.update(|s, _| s.pane.push_toast("error", "Again", None));
    h.update(|s, _| s.pane.tick(18_000));
    h.settle();
    assert!(h.state().pane.toasts.is_empty());
}

/// rust-only: plan card Show details expands/collapses exact item details, and a needs_access Connect card adds the app to the Bot
#[test]
fn plan_card_show_details_toggles_and_a_needs_access_connect_card_adds_the_app() {
    use aiden_feature_bots_pages::remote_bot_session::{BotPlanView, RemoteBotPlanItem, RemoteBotPlanStep};

    let plan = BotPlanView {
        plan_id: "plan-1".to_owned(),
        bot_id: "bot-1".to_owned(),
        status: "pending".to_owned(),
        title: "Daily ops digest".to_owned(),
        why: "Summarizes alerts and posts to Slack.".to_owned(),
        steps: vec![RemoteBotPlanStep { text: "Read alerts".to_owned(), status: "pending".to_owned() }],
        items: vec![(
            "item-1".to_owned(),
            RemoteBotPlanItem {
                line: "Post summary to Slack".to_owned(),
                details: vec!["Channel: #ops".to_owned(), "Max 1 message".to_owned()],
                used: None,
                max: None,
            },
        )],
        revision: 1,
        expires_at: None,
        from: None,
    };

    let mut snap = snapshot();
    snap.plan = Some(plan.clone());
    snap.entries = vec![BotTranscriptEntry::ConnectCard {
        id: "conn-1".to_owned(),
        card: serde_json::json!({
            "pluginId": "notion",
            "status": "needs_access",
            "reason": "Needed to read project notes"
        }),
        at: Some(5),
    }];
    let mut h = mount_pane(pane_with(snap));

    assert!(has_role_name(&h, "button", "Show details"));
    assert!(!all_text(&h).contains("Channel: #ops"));

    assert!(click_role(&mut h, "button", "Show details"));
    h.settle();
    assert!(has_role_name(&h, "button", "Hide details"));
    assert!(states(&h, "button", "Hide details").iter().any(|s| s == "expanded"));
    assert!(all_text(&h).contains("Channel: #ops"));
    assert!(all_text(&h).contains("Max 1 message"));

    assert!(click_role(&mut h, "button", "Hide details"));
    h.settle();
    assert!(has_role_name(&h, "button", "Show details"));
    assert!(!all_text(&h).contains("Channel: #ops"));

    // An app Aiden already has joins this Bot from its Connect card, not from the plan.
    assert!(!has_role_name(&h, "button", "Add connection"));
    assert!(!all_text(&h).contains("Add connection"));
    assert!(click_role(&mut h, "button", "Connect Notion"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(
        e,
        BotChatEffect::AddConnection { bot_id, plugin_id } if bot_id == "bot-1" && plugin_id == "notion"
    )));
}

/// rust-only: approval-card host slot receives Bot identity, Always option, and repeat count and mounts custom card
#[test]
fn approval_card_host_slot_receives_bot_metadata_and_mounts_custom_card() {
    use aiden_feature_bots_pages::approvals::{BotApprovalAlways, BotApprovalCardSlotProps};
    use aiden_feature_bots_pages::chat_pane::{BotChatPaneViewHooks, bot_chat_pane_view_with_hooks};
    use aiden_ui::components::button::{Button, Size, Variant};
    use rune::{col, text};

    struct SlotHarness {
        pane: BotChatPaneState,
        edits: BotChatPaneEdits,
        effects: Vec<BotChatEffect>,
        hooks: BotChatPaneViewHooks<SlotHarness>,
    }

    fn slot_view(s: &SlotHarness, _: &mut Cx<SlotHarness>) -> El {
        let (p, t, _) = kit();
        bot_chat_pane_view_with_hooks(
            &s.pane,
            &s.edits,
            |st: &mut SlotHarness| &mut st.edits,
            Rc::new(|st: &mut SlotHarness, action: BotChatPaneAction| {
                let fx = st.pane.dispatch(action, &mut st.edits);
                st.effects.extend(fx);
            }),
            Rc::new(|st: &mut SlotHarness, txt: BotPaneText| {
                if let BotPaneText::Composer(val) = txt {
                    st.pane.draft = val;
                }
            }),
            &s.hooks,
            &p,
            &t,
        )
    }

    let hooks = BotChatPaneViewHooks {
        render_approval_card: Some(Rc::new(
            |props: &BotApprovalCardSlotProps,
             cb: &aiden_feature_bots_pages::ActionCallback<SlotHarness, BotChatPaneAction>,
             p: &aiden_ui::Pal,
             t: &aiden_ui::Type| {
                let wait_id = props.wait_ids[0].clone();
                let cb_always = cb.clone();
                let (always_label, always_hint) = props.always_option.clone().expect("always option");
                col()
                    .key("host-real-approval-card")
                    .role("region")
                    .label(props.card_label.clone())
                    .child(text(props.live_status.clone()).font(t.small).color(p.text2))
                    .child(text(props.notes.join(" ")).font(t.small).color(p.text3))
                    .child(text(always_hint).font(t.small).color(p.text3))
                    .child(
                        Button::<SlotHarness>::new("host-appr-always", always_label)
                            .variant(Variant::Accent)
                            .size(Size::Small)
                            .on_press(move |s: &mut SlotHarness, _tx| {
                                cb_always(s, BotChatPaneAction::ChooseAlways { wait_id: wait_id.clone() });
                            })
                            .build(p, t),
                    )
            },
        )),
        ..Default::default()
    };

    let mut pane = pane_with(snapshot());
    pane.approvals.set_bot_id(Some("bot-1".to_owned()));
    pane.approvals.on_approval(BotApprovalPrompt {
        bot_id: "bot-1".to_owned(),
        wait_id: "wait-cal-1".to_owned(),
        tool_call_id: "tc-1".to_owned(),
        tool_name: "calendar__create_event".to_owned(),
        summary: "Create event".to_owned(),
        arguments_hash: Some("args-1".to_owned()),
        run_hash: Some("run-1".to_owned()),
        always: Some(BotApprovalAlways { key: "cal:create".to_owned(), count: 4 }),
        auto_would_judge: true,
    });
    pane.resolve_needs_you();

    let state = SlotHarness { pane, edits: BotChatPaneEdits::default(), effects: Vec::new(), hooks };
    let mut h = mount_with(state, slot_view);

    assert!(h.by_key("host-real-approval-card").is_some(), "host slot mounted");
    assert!(h.by_key("bcp-approval-card").is_none(), "stand-in card bypassed");
    assert!(has_role_name(&h, "region", "Request from Planner: Review before Calendar create event"));
    assert!(all_text(&h).contains("Planner needs approval for Calendar create event"));
    assert!(all_text(&h).contains("You’ve allowed this 4 times in the last 2 weeks."));
    let undo = "Planner won’t ask again for this. Undo in Settings → Approvals & Automation → Approvals.";
    assert!(all_text(&h).contains(undo));
    assert!(click_role(&mut h, "button", "Always allow for Planner"));
    h.settle();
    assert!(h.state().effects.iter().any(|e| matches!(
        e,
        BotChatEffect::Approve { bot_id, wait_id, decision, scope }
            if bot_id == "bot-1"
                && wait_id == "wait-cal-1"
                && decision == "allow"
                && scope.as_deref() == Some("always")
    )));
}
