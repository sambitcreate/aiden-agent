//! port-of: renderer/main/bots/bot-peers.test.tsx

use std::collections::HashSet;
use std::rc::Rc;

use aiden_feature_bots_pages::ActionCallback;
use aiden_feature_bots_pages::panel_fields::{PanelLook, PanelSelect};
use aiden_feature_bots_pages::peers::{
    BOT_PEER_STOP_RETRY_MAX_AGE_MS, BotPeerAttemptKind, BotPeerCatalog, BotPeerConfirmation, BotPeerDialogAction,
    BotPeerEvidence, BotPeerExchangeDetail, BotPeerExchangeProps, BotPeerExchanges, BotPeerJournal,
    BotPeerManagerProps, BotPeerManagerState, BotPeerMutation, BotPeerPair, BotPeerRef, BotPeerSettings,
    BotPeerStopMutation, BotPeerStopReceipt, bot_peer_exchange_dialogs, bot_peer_manager_dialogs,
};
use rune::{Cx, El, TextEdit};

use super::{all_text, has_role_name, kit, mount_with, states};

const BOT_ID: &str = "bot_planner";
const PEER_ID: &str = "bot_researcher";
const EXCHANGE_ID: &str = "ex_1";

fn make_settings(revision: &str, desc: &str, pairs: Vec<BotPeerPair>) -> BotPeerSettings {
    BotPeerSettings {
        bot_id: BOT_ID.to_owned(),
        revision: revision.to_owned(),
        routing_description: desc.to_owned(),
        pairs,
        last_mutation_id: None,
    }
}

fn make_catalog() -> BotPeerCatalog {
    BotPeerCatalog {
        revision: "cat_1".to_owned(),
        bots: vec![
            BotPeerRef { bot_id: BOT_ID.to_owned(), name: "Planner".to_owned(), available: true },
            BotPeerRef { bot_id: PEER_ID.to_owned(), name: "Researcher".to_owned(), available: true },
        ],
    }
}

fn make_pair() -> BotPeerPair {
    BotPeerPair {
        id: "pair_1".to_owned(),
        revision: "pair_rev_1".to_owned(),
        peer: BotPeerRef { bot_id: PEER_ID.to_owned(), name: "Researcher".to_owned(), available: true },
    }
}

fn make_exchange(state: &str, last_stop: Option<BotPeerStopReceipt>) -> BotPeerExchangeDetail {
    BotPeerExchangeDetail {
        id: EXCHANGE_ID.to_owned(),
        revision: "ex_rev_1".to_owned(),
        title: "Research request".to_owned(),
        direction: "sent".to_owned(),
        kind: "request".to_owned(),
        state: state.to_owned(),
        return_state: "waiting".to_owned(),
        sender: BotPeerRef { bot_id: BOT_ID.to_owned(), name: "Planner".to_owned(), available: true },
        recipient: BotPeerRef { bot_id: PEER_ID.to_owned(), name: "Researcher".to_owned(), available: true },
        request_text: "Find Q3 numbers".to_owned(),
        can_stop: state == "running",
        last_stop,
        result: None,
        blocked_reason: None,
    }
}

struct PeerFixture {
    host_settings: BotPeerSettings,
    host_exchange: BotPeerExchangeDetail,
    effects: usize,
    receipts: HashSet<String>,
    requests: Vec<BotPeerMutation>,
    stops: Vec<BotPeerStopMutation>,
    journal: BotPeerJournal,
    manager: BotPeerManagerState,
    drop_first_reply: bool,
    seq: u64,
    now_ms: i64,
    ex_confirm_stop: bool,
    ex_error: Option<String>,
    ex_message: Option<String>,
    ex_alive: bool,
    evidence: Option<BotPeerEvidence>,
    description: TextEdit,
    select: PanelSelect,
}

impl PeerFixture {
    fn new() -> Self {
        let s = make_settings("peers_initial", "", vec![]);
        Self {
            host_settings: s.clone(),
            host_exchange: make_exchange("running", None),
            effects: 0,
            receipts: HashSet::new(),
            requests: Vec::new(),
            stops: Vec::new(),
            journal: BotPeerJournal::default(),
            manager: BotPeerManagerState {
                bot_id: BOT_ID.to_owned(),
                bot_name: "Planner".to_owned(),
                settings: Some(s.clone()),
                catalog: Some(make_catalog()),
                baseline: Some(s),
                conflict: None,
                draft: Some(String::new()),
                candidate: PEER_ID.to_owned(),
                confirmation: None,
                exchanges: BotPeerExchanges::Read(Vec::new()),
                ..Default::default()
            },
            description: TextEdit::default(),
            select: PanelSelect::default(),
            drop_first_reply: false,
            seq: 0,
            now_ms: 1_000_000,
            ex_confirm_stop: false,
            ex_error: None,
            ex_message: None,
            ex_alive: true,
            evidence: None,
        }
    }

    fn next_id(&mut self, prefix: &str) -> String {
        self.seq += 1;
        format!("{prefix}-{}", self.seq)
    }

    fn phone_edit(&mut self, desc: Option<&str>) {
        if let Some(d) = desc {
            self.host_settings.routing_description = d.to_owned();
        }
        self.host_settings.revision = "phone_revision".to_owned();
        self.host_settings.last_mutation_id = Some(self.next_id("phone"));
    }

    fn perform_settings(&mut self, request: BotPeerMutation, retry: bool) {
        self.manager.error = None;
        self.manager.message = None;
        let attempt = match self.journal.record(
            BotPeerAttemptKind::Settings { request: request.clone() },
            self.now_ms,
            retry,
            None,
        ) {
            Ok(a) => a,
            Err(e) => {
                self.manager.error = Some(e);
                return;
            }
        };
        self.requests.push(request.clone());
        let mid = request.mutation_id().to_owned();
        let expected_rev = match &request {
            BotPeerMutation::Describe { expected_revision, .. }
            | BotPeerMutation::Approve { expected_revision, .. }
            | BotPeerMutation::Revoke { expected_revision, .. } => expected_revision.as_str(),
        };
        if !self.receipts.contains(&mid) {
            if expected_rev != self.host_settings.revision {
                self.journal.clear(BOT_ID, &mid);
                self.manager.conflict = Some(self.host_settings.clone());
                self.manager.error = Some("Settings changed on another device.".to_owned());
                return;
            }
            self.effects += 1;
            self.receipts.insert(mid.clone());
            self.host_settings.revision = format!("peers_{}", self.effects);
            self.host_settings.last_mutation_id = Some(mid.clone());
            match &request {
                BotPeerMutation::Describe { routing_description, .. } => {
                    self.host_settings.routing_description = routing_description.clone();
                }
                BotPeerMutation::Approve { .. } => {
                    self.host_settings.pairs = vec![make_pair()];
                }
                BotPeerMutation::Revoke { .. } => {
                    self.host_settings.pairs.clear();
                }
            }
        }
        if self.drop_first_reply && self.requests.len() == 1 {
            self.manager.error = Some("Lost accepted reply.".to_owned());
            return;
        }
        self.journal.clear(BOT_ID, attempt.mutation_id());
        let is_desc = matches!(request, BotPeerMutation::Describe { .. });
        self.manager.accept_settings(self.host_settings.clone(), is_desc);
        self.manager.message = Some("Bot messaging settings saved.".to_owned());
    }

    fn perform_stop(&mut self, request: BotPeerStopMutation, retry: bool) {
        if !self.ex_alive {
            return;
        }
        self.ex_error = None;
        self.ex_message = None;
        let fresh = if retry { Some(&self.host_exchange) } else { None };
        let attempt =
            match self.journal.record(BotPeerAttemptKind::Stop { request: request.clone() }, self.now_ms, retry, fresh)
            {
                Ok(a) => a,
                Err(e) => {
                    self.ex_error = Some(e);
                    return;
                }
            };
        let _ = attempt;
        self.stops.push(request.clone());
        self.host_exchange.state = "stopping".to_owned();
        self.host_exchange.can_stop = false;
        self.host_exchange.last_stop = Some(BotPeerStopReceipt {
            mutation_id: request.mutation_id,
            state: "requested".to_owned(),
            reason: None,
            at: self.now_ms,
        });
        self.ex_message = Some(
            "Stop requested. Waiting for the computer’s acknowledgement; the original request is saved.".to_owned(),
        );
    }
}

fn manager_view(f: &PeerFixture, _: &mut Cx<PeerFixture>) -> El {
    let (p, t, m) = kit();
    let look = PanelLook { m: &m, p: &p, t: &t };
    let saved: Vec<_> = f
        .journal
        .pending(BOT_ID)
        .into_iter()
        .filter(|a| matches!(a.kind, BotPeerAttemptKind::Settings { .. }))
        .collect();
    let on_action: ActionCallback<PeerFixture, BotPeerDialogAction> =
        Rc::new(|st: &mut PeerFixture, action: BotPeerDialogAction| match action {
            BotPeerDialogAction::ReviewApprove { peer_bot_id, peer_name } => {
                let mid = st.next_id("approve");
                let rev = st.manager.settings.as_ref().unwrap().revision.clone();
                let cat_rev = st.manager.catalog.as_ref().unwrap().revision.clone();
                st.manager.confirmation = Some(BotPeerConfirmation {
                    peer_name,
                    request: BotPeerMutation::Approve {
                        bot_id: BOT_ID.to_owned(),
                        mutation_id: mid,
                        expected_revision: rev,
                        catalog_revision: cat_rev,
                        peer_bot_id,
                    },
                });
            }
            BotPeerDialogAction::ConfirmMutation(req) => {
                st.manager.confirmation = None;
                st.perform_settings(req, false);
            }
            BotPeerDialogAction::CancelConfirmation => st.manager.confirmation = None,
            BotPeerDialogAction::SaveDescription => {
                let mid = st.next_id("desc");
                let rev = st.manager.baseline.as_ref().unwrap().revision.clone();
                let desc = st.manager.draft.clone().unwrap_or_default();
                st.perform_settings(
                    BotPeerMutation::Describe {
                        bot_id: BOT_ID.to_owned(),
                        mutation_id: mid,
                        expected_revision: rev,
                        routing_description: desc,
                    },
                    false,
                );
            }
            BotPeerDialogAction::UseLatestRevision => {
                if let Some(c) = st.manager.conflict.take() {
                    st.manager.baseline = Some(c);
                    st.manager.error = None;
                }
            }
            BotPeerDialogAction::RetrySavedChange(req) => st.perform_settings(req, true),
            BotPeerDialogAction::Close => st.manager.leaving = st.manager.dirty(),
            BotPeerDialogAction::ChooseCandidate(id) => st.manager.candidate = id,
            BotPeerDialogAction::KeepEditing => st.manager.leaving = false,
            _ => {}
        });
    let props = BotPeerManagerProps {
        state: &f.manager,
        saved_changes: &saved,
        description: (&f.description, |st: &mut PeerFixture| &mut st.description),
        select: (&f.select, |st: &mut PeerFixture| &mut st.select),
        opener: None,
        viewport: (1200.0, 1600.0),
        on_action,
    };
    rune::el().children(bot_peer_manager_dialogs(&props, look))
}

fn exchange_view(f: &PeerFixture, _: &mut Cx<PeerFixture>) -> El {
    let (p, t, m) = kit();
    let look = PanelLook { m: &m, p: &p, t: &t };
    let saved: Vec<_> = f
        .journal
        .pending(BOT_ID)
        .into_iter()
        .filter(|a| matches!(&a.kind, BotPeerAttemptKind::Stop { request } if request.exchange_id == EXCHANGE_ID))
        .collect();
    let on_action: ActionCallback<PeerFixture, BotPeerDialogAction> =
        Rc::new(|st: &mut PeerFixture, action: BotPeerDialogAction| match action {
            BotPeerDialogAction::RequestStop => st.ex_confirm_stop = true,
            BotPeerDialogAction::CancelStop => st.ex_confirm_stop = false,
            BotPeerDialogAction::ConfirmStop => {
                st.ex_confirm_stop = false;
                let mid = st.next_id("stop");
                let rev = st.host_exchange.revision.clone();
                st.perform_stop(
                    BotPeerStopMutation {
                        bot_id: BOT_ID.to_owned(),
                        exchange_id: EXCHANGE_ID.to_owned(),
                        mutation_id: mid,
                        expected_revision: rev,
                    },
                    false,
                );
            }
            BotPeerDialogAction::RetrySavedStop(req) => st.perform_stop(req, true),
            BotPeerDialogAction::RefreshExchange => {}
            _ => {}
        });
    let props = BotPeerExchangeProps {
        exchange: Some(&f.host_exchange),
        saved_stops: &saved,
        confirm_stop: f.ex_confirm_stop,
        busy: false,
        error: f.ex_error.as_deref(),
        message: f.ex_message.as_deref(),
        evidence: f.evidence.as_ref(),
        viewport: (1200.0, 1600.0),
        on_action,
    };
    rune::el().children(bot_peer_exchange_dialogs(&props, look))
}

/// ts: approving a pair reviews both names and recipient rules before any mutation
#[test]
fn approving_a_pair_reviews_both_names_and_recipient_rules_before_any_mutation() {
    let mut h = mount_with(PeerFixture::new(), manager_view);
    h.click("bot-peer-review-pair");
    h.settle();
    assert_eq!(h.state().requests.len(), 0);
    let txt = all_text(&h);
    assert!(txt.contains("Planner ↔ Researcher"), "got: {txt}");
    assert!(txt.contains("Each recipient keeps its own access and rules"), "got: {txt}");

    h.click("bot-peer-confirm-ok");
    h.settle();
    assert!(all_text(&h).contains("Bot messaging settings saved."));
    assert_eq!(h.state().effects, 1);
    assert_eq!(h.state().host_settings.pairs[0].peer.name, "Researcher");
    assert!(h.state().journal.pending(BOT_ID).is_empty());
}

/// ts: lost approval survives page visits and a later phone edit, then replays its exact body once
#[test]
fn lost_approval_survives_page_visits_and_a_later_phone_edit_then_replays_its_exact_body_once() {
    let mut f = PeerFixture::new();
    f.drop_first_reply = true;
    let mut h = mount_with(f, manager_view);
    h.click("bot-peer-review-pair");
    h.settle();
    h.click("bot-peer-confirm-ok");
    h.settle();
    assert!(all_text(&h).contains("Lost accepted reply."));
    assert_eq!(h.state().journal.pending(BOT_ID).len(), 1);

    h.update(|s, _| s.phone_edit(None));
    h.settle();
    let mid = h.state().journal.pending(BOT_ID)[0].mutation_id().to_owned();
    h.click(&format!("bot-peer-retry-btn-{mid}"));
    h.settle();
    assert!(h.state().journal.pending(BOT_ID).is_empty());
    assert_eq!(h.state().requests[0], h.state().requests[1]);
    assert_eq!(h.state().effects, 1);
    assert_eq!(h.state().host_settings.revision, "phone_revision");
}

/// ts: a stale description retains the draft until the person reviews the host revision
#[test]
fn a_stale_description_retains_the_draft_until_the_person_reviews_the_host_revision() {
    let mut h = mount_with(PeerFixture::new(), manager_view);
    h.update(|s, _| s.manager.draft = Some("Review research and coordinate updates.".to_owned()));
    h.update(|s, _| s.phone_edit(None));
    h.settle();
    h.click("bot-peer-save-desc");
    h.settle();

    assert!(all_text(&h).contains("Changed on another device"));
    assert!(states(&h, "button", "Save description").iter().any(|s| s == "disabled"));
    assert_eq!(h.state().manager.draft.as_deref(), Some("Review research and coordinate updates."));

    h.click("bot-peer-use-latest");
    h.settle();
    h.click("bot-peer-save-desc");
    h.settle();
    assert!(all_text(&h).contains("Bot messaging settings saved."));
    assert_ne!(h.state().requests[0].mutation_id(), h.state().requests[1].mutation_id());
    if let BotPeerMutation::Describe { expected_revision, .. } = &h.state().requests[1] {
        assert_eq!(expected_revision, "phone_revision");
    } else {
        panic!("expected Describe");
    }
}

/// ts: approving a pair preserves a separate unsaved description and updates the revision for its eventual save
#[test]
fn approving_a_pair_preserves_a_separate_unsaved_description_and_updates_the_revision_for_its_eventual_save() {
    let mut h = mount_with(PeerFixture::new(), manager_view);
    h.update(|s, _| s.manager.draft = Some("Keep this unsaved routing description.".to_owned()));
    h.settle();
    h.click("bot-peer-review-pair");
    h.settle();
    h.click("bot-peer-confirm-ok");
    h.settle();
    assert_eq!(h.state().manager.draft.as_deref(), Some("Keep this unsaved routing description."));

    h.click("bot-peer-save-desc");
    h.settle();
    assert_eq!(h.state().requests.len(), 2);
    if let BotPeerMutation::Describe { expected_revision, .. } = &h.state().requests[1] {
        assert_eq!(expected_revision, "peers_1");
    } else {
        panic!("expected Describe");
    }
    assert_eq!(h.state().host_settings.routing_description, "Keep this unsaved routing description.");
}

/// ts: a pair decision cannot silently rebase a draft over a description changed on another device
#[test]
fn a_pair_decision_cannot_silently_rebase_a_draft_over_a_description_changed_on_another_device() {
    let mut h = mount_with(PeerFixture::new(), manager_view);
    h.update(|s, _| s.manager.draft = Some("My local draft.".to_owned()));
    h.update(|s, _| s.phone_edit(Some("Description written on my phone.")));
    // Simulate host revision refresh before approving pair.
    let latest_rev = h.state().host_settings.revision.clone();
    h.update(|s, _| s.manager.settings.as_mut().unwrap().revision = latest_rev);
    h.settle();

    h.click("bot-peer-review-pair");
    h.settle();
    h.click("bot-peer-confirm-ok");
    h.settle();
    assert!(all_text(&h).contains("Changed on another device"));
    assert_eq!(h.state().manager.draft.as_deref(), Some("My local draft."));
    assert!(states(&h, "button", "Save description").iter().any(|s| s == "disabled"));
    assert_eq!(h.state().host_settings.routing_description, "Description written on my phone.");

    h.click("bot-peer-use-latest");
    h.settle();
    h.click("bot-peer-save-desc");
    h.settle();
    assert_eq!(h.state().host_settings.routing_description, "My local draft.");
}

/// ts: leaving an exchange during its saved-Stop preflight cannot post a later request
#[test]
fn leaving_an_exchange_during_its_saved_stop_preflight_cannot_post_a_later_request() {
    let mut f = PeerFixture::new();
    let stop_req = BotPeerStopMutation {
        bot_id: BOT_ID.to_owned(),
        exchange_id: EXCHANGE_ID.to_owned(),
        mutation_id: "stop-saved".to_owned(),
        expected_revision: "ex_rev_1".to_owned(),
    };
    f.journal.record(BotPeerAttemptKind::Stop { request: stop_req.clone() }, f.now_ms, false, None).unwrap();
    // Simulate unmounting during preflight before stop posts.
    f.ex_alive = false;
    f.perform_stop(stop_req, true);
    assert!(f.stops.is_empty());
    assert_eq!(f.journal.pending(BOT_ID).len(), 1);
}

/// ts: an accepted pending Stop retains its identity across remount and a blocked acknowledgement settles honestly
#[test]
fn an_accepted_pending_stop_retains_its_identity_across_remount_and_a_blocked_acknowledgement_settles_honestly() {
    let mut h = mount_with(PeerFixture::new(), exchange_view);
    h.click("bot-ex-stop");
    h.settle();
    h.click("bot-ex-stop-confirm");
    h.settle();
    assert!(has_role_name(&h, "button", "Retry saved Stop"));
    assert_eq!(h.state().journal.pending(BOT_ID).len(), 1);
    assert_eq!(h.state().stops.len(), 1);

    h.click("bot-ex-retry-stop-btn");
    h.settle();
    assert_eq!(h.state().stops.len(), 2);
    assert_eq!(h.state().stops[0], h.state().stops[1]);

    let blocked = make_exchange(
        "running",
        Some(BotPeerStopReceipt {
            mutation_id: h.state().stops[0].mutation_id.clone(),
            state: "blocked".to_owned(),
            reason: Some("mixed_inputs".to_owned()),
            at: 2_000_000,
        }),
    );
    assert!(super::edit(&mut h, |s| s.journal.settle_stop(BOT_ID, &blocked)));
    assert!(h.state().journal.pending(BOT_ID).is_empty());
    assert_eq!(blocked.state, "running");
}

/// ts: another device's pending Stop offers passive refresh without minting a replacement request
#[test]
fn another_devices_pending_stop_offers_passive_refresh_without_minting_a_replacement_request() {
    let mut f = PeerFixture::new();
    f.host_exchange = make_exchange(
        "stopping",
        Some(BotPeerStopReceipt {
            mutation_id: "other-device-stop".to_owned(),
            state: "requested".to_owned(),
            reason: None,
            at: 1_000_000,
        }),
    );
    let mut h = mount_with(f, exchange_view);
    assert!(all_text(&h).contains("Stop awaiting acknowledgement"));
    assert!(!has_role_name(&h, "button", "Stop exchange"));
    assert!(!has_role_name(&h, "button", "Retry saved Stop"));
    h.click("bot-ex-refresh");
    h.settle();
    assert!(h.state().stops.is_empty());
    assert!(h.state().journal.pending(BOT_ID).is_empty());
}

/// ts: an old unknown Stop requires a freshly matching pending host receipt and never substitutes a new request
#[test]
fn an_old_unknown_stop_requires_a_freshly_matching_pending_host_receipt_and_never_substitutes_a_new_request() {
    let mut f = PeerFixture::new();
    let stop_req = BotPeerStopMutation {
        bot_id: BOT_ID.to_owned(),
        exchange_id: EXCHANGE_ID.to_owned(),
        mutation_id: "old-stop-id".to_owned(),
        expected_revision: "ex_rev_1".to_owned(),
    };
    let old_time = f.now_ms - BOT_PEER_STOP_RETRY_MAX_AGE_MS - 3_600_000;
    f.journal.record(BotPeerAttemptKind::Stop { request: stop_req.clone() }, old_time, false, None).unwrap();

    let mut h = mount_with(f, exchange_view);
    h.click("bot-ex-retry-stop-btn");
    h.settle();
    assert!(all_text(&h).contains("too old to retry"));
    assert!(h.state().stops.is_empty());
    assert_eq!(h.state().journal.pending(BOT_ID)[0].mutation_id(), "old-stop-id");

    // Once host confirms a freshly matching pending receipt, retry is authorized with the exact same request.
    let now = h.state().now_ms;
    h.update(|s, _| {
        s.host_exchange.last_stop = Some(BotPeerStopReceipt {
            mutation_id: "old-stop-id".to_owned(),
            state: "uncertain".to_owned(),
            reason: None,
            at: now,
        });
    });
    h.click("bot-ex-retry-stop-btn");
    h.settle();
    assert_eq!(h.state().stops.len(), 1);
    assert_eq!(h.state().stops[0], stop_req);
}

/// ts: confirmed Bot deletion removes all peer journals and fences late recreation
#[test]
fn confirmed_bot_deletion_removes_all_peer_journals_and_fences_late_recreation() {
    let mut journal = BotPeerJournal::default();
    let desc = BotPeerMutation::Describe {
        bot_id: BOT_ID.to_owned(),
        mutation_id: "m1".to_owned(),
        expected_revision: "r1".to_owned(),
        routing_description: "hi".to_owned(),
    };
    let stop = BotPeerStopMutation {
        bot_id: BOT_ID.to_owned(),
        exchange_id: EXCHANGE_ID.to_owned(),
        mutation_id: "m2".to_owned(),
        expected_revision: "r1".to_owned(),
    };
    journal.record(BotPeerAttemptKind::Settings { request: desc.clone() }, 1_000, false, None).unwrap();
    journal.record(BotPeerAttemptKind::Stop { request: stop.clone() }, 1_000, false, None).unwrap();
    assert!(journal.pending_bot_ids().contains(&BOT_ID.to_owned()));

    assert!(journal.forget_bot(BOT_ID));
    assert!(journal.pending(BOT_ID).is_empty());

    let err1 = journal.record(BotPeerAttemptKind::Settings { request: desc }, 2_000, false, None).unwrap_err();
    assert!(err1.contains("deleted"));
    let err2 = journal.record(BotPeerAttemptKind::Stop { request: stop }, 2_000, false, None).unwrap_err();
    assert!(err2.contains("deleted"));
}

/// rust-only: `bot-peers.tsx:365-460`: the Bot to approve is chosen from a list; one that is not
/// available is listed but can't be chosen.
#[test]
fn the_bot_to_approve_is_chosen_from_a_list() {
    let mut f = PeerFixture::new();
    f.manager.candidate = String::new();
    let catalog = f.manager.catalog.as_mut().unwrap();
    catalog.bots.push(BotPeerRef { bot_id: "away".to_owned(), name: "Away".to_owned(), available: false });
    let mut h = mount_with(f, manager_view);
    assert!(super::states(&h, "button", "Review pair").iter().any(|state| state == "disabled"));
    h.click("bot-peer-candidate");
    h.settle();
    assert!(super::states(&h, "option", "Away · Unavailable").iter().any(|state| state == "disabled"));
    h.click("bot-peer-candidate-list-away");
    h.settle();
    assert_eq!(h.state().manager.candidate, "");
    h.click(&format!("bot-peer-candidate-list-{PEER_ID}"));
    h.settle();
    assert!(!super::states(&h, "button", "Review pair").iter().any(|state| state == "disabled"));
}

/// rust-only: `useDiscardChangesGuard` (`bot-peers.tsx:215-219`): closing with an unsaved
/// description asks first.
#[test]
fn closing_with_an_unsaved_description_asks_first() {
    let mut f = PeerFixture::new();
    f.manager.draft = Some("Plans trips".to_owned());
    let mut h = mount_with(f, manager_view);
    h.click("bot-peer-close");
    h.settle();
    assert!(has_role_name(&h, "alertdialog", "Discard changes?"));
    h.click("bot-peer-discard-cancel");
    h.settle();
    assert!(!has_role_name(&h, "alertdialog", "Discard changes?"));
}

/// rust-only: `bot-peers.tsx:700-815`: an exchange says what it is, and its message and reply can be read.
#[test]
fn an_exchange_says_what_it_is_and_shows_the_words_behind_it() {
    let mut f = PeerFixture::new();
    f.host_exchange.kind = "question".to_owned();
    f.host_exchange.return_state = "waiting".to_owned();
    f.host_exchange.blocked_reason = Some("mixed_inputs".to_owned());
    f.evidence = Some(BotPeerEvidence {
        title: "Original request".to_owned(),
        text: "Which <b>train</b>?".to_owned(),
        truncated: true,
    });
    let h = mount_with(f, exchange_view);
    let shown = all_text(&h);
    for line in [
        "Question · Working · Return waiting",
        "mixed inputs",
        "Which <b>train</b>?",
        "Evidence shortened by the computer.",
    ] {
        assert!(shown.contains(line), "{line} is missing in {shown}");
    }
    assert!(has_role_name(&h, "button", "View source") && has_role_name(&h, "button", "View result evidence"));
}
