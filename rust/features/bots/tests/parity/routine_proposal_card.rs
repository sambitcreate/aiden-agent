//! port-of: renderer/components/bots/routine-proposal-card.test.tsx

use aiden_feature_bots::routine_proposal_card::{
    BotRoutineProposalData, BotRoutineProposalDecision, BotRoutineProposalDeclineReason,
    BotRoutineProposalRespondResult, BotRoutineProposalStatus, BotRoutineProposalTrigger, RoutineProposalCardState,
    RoutineProposalHost, routine_proposal_card,
};
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

struct RoutineHost {
    card: RoutineProposalCardState,
    answers: Vec<(BotRoutineProposalDecision, Option<BotRoutineProposalDeclineReason>)>,
    reply: Option<BotRoutineProposalRespondResult>,
    has_new_link: bool,
    new_link_result: Option<String>,
    asked_links: Vec<String>,
    toasts: Vec<String>,
}

impl RoutineProposalHost for RoutineHost {
    fn routine_card(&self) -> &RoutineProposalCardState {
        &self.card
    }
    fn routine_card_mut(&mut self) -> &mut RoutineProposalCardState {
        &mut self.card
    }
    fn routine_proposal_respond(
        &mut self,
        decision: BotRoutineProposalDecision,
        reason: Option<BotRoutineProposalDeclineReason>,
    ) -> Result<Option<BotRoutineProposalRespondResult>, String> {
        self.answers.push((decision, reason));
        Ok(self.reply.clone())
    }
    fn routine_has_new_link(&self) -> bool {
        self.has_new_link
    }
    fn routine_new_link(&mut self, routine_id: &str) -> Result<Option<String>, String> {
        self.asked_links.push(routine_id.to_owned());
        Ok(self.new_link_result.clone())
    }
    fn routine_proposal_toast(&mut self, message: &str) {
        self.toasts.push(message.to_owned());
    }
}

fn view(host: &RoutineHost, cx: &mut Cx<RoutineHost>) -> El {
    col().w_full().padding(24.0).child(routine_proposal_card(host, cx))
}

fn proposal() -> BotRoutineProposalData {
    BotRoutineProposalData {
        name: "Morning brief".to_owned(),
        label: "Every day at 8:00 AM".to_owned(),
        prompt: "Brief me.".to_owned(),
        timezone: None,
        trigger: None,
    }
}

fn link_proposal() -> BotRoutineProposalData {
    BotRoutineProposalData {
        name: "Deploy watcher".to_owned(),
        label: "When this routine's link is called".to_owned(),
        prompt: "Summarize the deploy.".to_owned(),
        timezone: None,
        trigger: Some(BotRoutineProposalTrigger::Webhook),
    }
}

fn host(card: RoutineProposalCardState, reply: Option<BotRoutineProposalRespondResult>) -> RoutineHost {
    RoutineHost {
        card,
        answers: Vec::new(),
        reply,
        has_new_link: false,
        new_link_result: None,
        asked_links: Vec::new(),
        toasts: Vec::new(),
    }
}

fn mount(host: RoutineHost) -> Harness<RoutineHost> {
    Harness::mount(host, view, (760.0, 820.0), false)
}

fn has_text(h: &Harness<RoutineHost>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref() == Some(needle) || e.label.as_deref() == Some(needle))
}

fn any_text_contains(h: &Harness<RoutineHost>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
}

#[allow(dead_code)]
fn click_key(h: &mut Harness<RoutineHost>, key: &str) {
    assert!(h.click(key), "clickable element {key} not found");
    h.settle();
}

fn click_named(h: &mut Harness<RoutineHost>, name: &str) {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"));
    h.click_node(&node);
    h.settle();
}

fn button_names(h: &Harness<RoutineHost>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

/// ts: Not now turns the suggestion down at once; the receipt's optional Why not? records one reason
#[test]
fn not_now_turns_the_suggestion_down_at_once_the_receipts_optional_why_not_records_one_reason() {
    let state = RoutineProposalCardState::new(proposal(), BotRoutineProposalStatus::Pending);
    let mut h = mount(host(state, Some(BotRoutineProposalRespondResult::dismissed())));
    assert!(has_text(&h, "Add a routine?"));
    click_named(&mut h, "Not now");
    assert!(has_text(&h, "Not added: Morning brief"));
    assert_eq!(
        h.state().answers,
        vec![(BotRoutineProposalDecision::Dismiss, None)],
        "no question stands between Not now and the answer"
    );
    click_named(&mut h, "Why not Morning brief?");
    for label in ["Not useful", "Already have this", "Something else"] {
        assert!(h.by_role("button", label).is_some(), "missing reason button {label}");
    }
    click_named(&mut h, "Wrong time");
    assert!(has_text(&h, "Not added: Morning brief. Noted, thanks."));
    assert_eq!(
        h.state().answers,
        vec![
            (BotRoutineProposalDecision::Dismiss, None),
            (BotRoutineProposalDecision::Dismiss, Some(BotRoutineProposalDeclineReason::WrongTime)),
        ]
    );
    assert!(button_names(&h).iter().all(|name| !name.contains("Why not")), "a reason is asked for once");
}

/// ts: a card turned down on another device reads Not added with no Why not? here
#[test]
fn a_card_turned_down_on_another_device_reads_not_added_with_no_why_not_here() {
    let state = RoutineProposalCardState::new(proposal(), BotRoutineProposalStatus::Dismissed);
    let h = mount(host(state, None));
    assert!(has_text(&h, "Not added: Morning brief"));
    assert!(h.all_by_role("button").is_empty());
}

/// ts: a schedule card names its timezone, before and after Add
#[test]
fn a_schedule_card_names_its_timezone_before_and_after_add() {
    let mut p = proposal();
    p.timezone = Some("America/Los_Angeles".to_owned());
    let state = RoutineProposalCardState::new(p, BotRoutineProposalStatus::Pending);
    let mut reply = BotRoutineProposalRespondResult::accepted(Some("r1".to_owned()));
    reply.link = None;
    let mut h = mount(host(state, Some(reply)));
    assert!(has_text(&h, "Morning brief · Every day at 8:00 AM · Pacific Time"));
    click_named(&mut h, "Add");
    assert!(has_text(&h, "Added Morning brief · Every day at 8:00 AM · Pacific Time"));
    assert!(h.all_by_role("button").is_empty());
}

/// ts: accepting a link card shows Copy link once, with the profile's guidance
#[test]
fn accepting_a_link_card_shows_copy_link_once_with_the_profiles_guidance() {
    let url = "https://mac.tail.ts.net:7443/hooks/bot-routines/secret";
    let state = RoutineProposalCardState::new(link_proposal(), BotRoutineProposalStatus::Pending);
    let mut reply = BotRoutineProposalRespondResult::accepted(Some("r1".to_owned()));
    reply.link = Some(Some(url.to_owned()));
    let mut h = mount(host(state, Some(reply)));
    let clipboard = rune::clipboard::memory();
    h.rt.use_clipboard(&clipboard);
    assert!(has_text(&h, "Deploy watcher · When this routine's link is called"));
    assert!(
        !h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains("Pacific") || t.ends_with("Time")))
    );
    click_named(&mut h, "Add");
    assert!(any_text_contains(&h, "It is shown only now"));
    // The link itself is copied, never printed into the transcript.
    assert!(!any_text_contains(&h, "secret"));
    click_named(&mut h, "Copy link");
    let copied = clipboard.text().map(|t| t.to_string()).unwrap_or_default();
    assert_eq!(copied, url);
    assert_eq!(h.state().toasts, vec!["Link copied."]);
}

/// ts: a link card accepted while Aiden On The Go is off says how to turn it on
#[test]
fn a_link_card_accepted_while_aiden_on_the_go_is_off_says_how_to_turn_it_on() {
    let state = RoutineProposalCardState::new(link_proposal(), BotRoutineProposalStatus::Pending);
    let mut reply = BotRoutineProposalRespondResult::accepted(Some("r1".to_owned()));
    reply.link = Some(None);
    let mut h = mount(host(state, Some(reply)));
    click_named(&mut h, "Add");
    assert!(any_text_contains(&h, "Turn on remote access"));
    assert!(h.by_role("button", "Copy link").is_none());
}

/// ts: a link card added elsewhere offers New link for its routine
#[test]
fn a_link_card_added_elsewhere_offers_new_link_for_its_routine() {
    let mut state = RoutineProposalCardState::new(link_proposal(), BotRoutineProposalStatus::Accepted);
    state.routine_id = Some("r9".to_owned());
    let mut host = host(state, None);
    host.has_new_link = true;
    host.new_link_result = Some("https://mac.local:7443/hooks/bot-routines/next".to_owned());
    let mut h = mount(host);
    click_named(&mut h, "New link");
    assert!(h.by_role("button", "Copy link").is_some());
    assert_eq!(h.state().asked_links, vec!["r9"]);
}

/// ts: a revised card reads as replaced, with no actions
#[test]
fn a_revised_card_reads_as_replaced_with_no_actions() {
    let mut p = proposal();
    p.timezone = Some("UTC".to_owned());
    let mut state = RoutineProposalCardState::new(p, BotRoutineProposalStatus::Dismissed);
    state.superseded_by = Some("next".to_owned());
    let h = mount(host(state, None));
    assert!(has_text(&h, "Morning brief · replaced by a newer suggestion"));
    assert!(!any_text_contains(&h, "Not added"));
    assert!(h.all_by_role("button").is_empty());
}
