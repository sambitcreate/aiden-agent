//! port-of: renderer/components/bots/handoff-card.test.tsx

use aiden_feature_bots::handoff_card::{
    BotHandoffKind, BotHandoffOutcome, BotHandoffRule, BotHandoffSource, BotHandoffTarget, BotPendingHandoff,
    HandoffHost, HandoffOpenUrl, handoff_actions, handoff_card, handoff_sign_in_composer_text,
};
use aiden_feature_bots::sprite::{BotAvatar, DEFAULT_BOT_AVATAR};
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

struct HandoffHostState {
    handoff: BotPendingHandoff,
    name: String,
    avatar: BotAvatar,
    bot_id: Option<String>,
    busy: bool,
    finish_on: Option<String>,
    taken: bool,
    opens: usize,
    finishes: usize,
    answers: Vec<BotHandoffOutcome>,
}

impl HandoffHostState {
    fn card(handoff: BotPendingHandoff) -> Self {
        let bot_id = handoff.bot_id.clone();
        Self {
            handoff,
            name: "Ada".to_owned(),
            avatar: DEFAULT_BOT_AVATAR,
            bot_id,
            busy: false,
            finish_on: None,
            taken: false,
            opens: 0,
            finishes: 0,
            answers: Vec::new(),
        }
    }

    fn actions_only(handoff: BotPendingHandoff) -> Self {
        let mut host = Self::card(handoff);
        host.bot_id = None;
        host
    }
}

impl HandoffHost for HandoffHostState {
    fn handoff(&self) -> &BotPendingHandoff {
        &self.handoff
    }
    fn handoff_name(&self) -> &str {
        &self.name
    }
    fn handoff_avatar(&self) -> BotAvatar {
        self.avatar.clone()
    }
    fn handoff_bot_id(&self) -> Option<&str> {
        self.bot_id.as_deref()
    }
    fn handoff_busy(&self) -> bool {
        self.busy
    }
    fn handoff_finish_on(&self) -> Option<&str> {
        self.finish_on.as_deref()
    }
    fn handoff_taken(&self) -> bool {
        self.taken
    }
    fn set_handoff_taken(&mut self, taken: bool) {
        self.taken = taken;
    }
    fn on_handoff_open(&mut self) {
        self.opens += 1;
    }
    fn on_handoff_finish(&mut self) {
        self.finishes += 1;
    }
    fn on_handoff_answer(&mut self, outcome: BotHandoffOutcome) {
        self.answers.push(outcome);
    }
}

fn card_view(host: &HandoffHostState, cx: &mut Cx<HandoffHostState>) -> El {
    col().w_full().padding(24.0).child(handoff_card(host, cx))
}

fn actions_view(host: &HandoffHostState, cx: &mut Cx<HandoffHostState>) -> El {
    col().w_full().padding(24.0).child(handoff_actions(host, cx))
}

fn mount_card(host: HandoffHostState) -> Harness<HandoffHostState> {
    Harness::mount(host, card_view, (760.0, 700.0), false)
}

fn mount_actions(host: HandoffHostState) -> Harness<HandoffHostState> {
    Harness::mount(host, actions_view, (760.0, 300.0), false)
}

fn sample_handoff() -> BotPendingHandoff {
    let mut h = BotPendingHandoff::new(BotHandoffKind::Action, "Enter the 2FA code for your bank");
    h.bot_id = Some("bot:ada".to_owned());
    h.wait_id = Some("w-1".to_owned());
    h.tool_call_id = Some("call-1".to_owned());
    h.why = Some("Only you get the code on your phone.".to_owned());
    h.open = Some(HandoffOpenUrl { url: "https://bank.example/verify".to_owned() });
    h.source = BotHandoffSource::Tool;
    h
}

fn sign_in() -> BotPendingHandoff {
    let mut h = BotPendingHandoff::new(BotHandoffKind::SignIn, "Sign in to github.com");
    h.bot_id = Some("bot:ada".to_owned());
    h.wait_id = Some("w-2".to_owned());
    h.tool_call_id = Some("call-2".to_owned());
    h.why = Some("I need your GitHub account to read your issues.".to_owned());
    h.open = Some(HandoffOpenUrl { url: "https://github.com".to_owned() });
    h.origin = Some("https://github.com".to_owned());
    h.target = Some(BotHandoffTarget::Browser);
    h.source = BotHandoffSource::Tool;
    h
}

fn button_names(h: &Harness<HandoffHostState>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn has_text(h: &Harness<HandoffHostState>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref() == Some(needle) || e.label.as_deref() == Some(needle))
}

fn any_text_contains(h: &Harness<HandoffHostState>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
}

fn any_text_starts_with(h: &Harness<HandoffHostState>, prefix: &str) -> bool {
    h.elements().iter().any(|e| {
        e.text.as_deref().is_some_and(|t| t.starts_with(prefix))
            || e.label.as_deref().is_some_and(|t| t.starts_with(prefix))
    })
}

fn a11y_states(h: &Harness<HandoffHostState>, key: &str) -> Vec<String> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn is_disabled(h: &Harness<HandoffHostState>, key: &str) -> bool {
    a11y_states(h, key).iter().any(|s| s == "disabled")
}

fn click_named(h: &mut Harness<HandoffHostState>, name: &str) {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"));
    h.click_node(&node);
    h.settle();
}

fn focused_name(h: &Harness<HandoffHostState>) -> Option<String> {
    h.focused_node().and_then(|n| n.name().map(str::to_owned))
}

/// ts: the card says whose turn it is, what to do and why, and names the page Open goes to
#[test]
fn the_card_says_whose_turn_it_is_what_to_do_and_why_and_names_the_page_open_goes_to() {
    let h = mount_card(HandoffHostState::card(sample_handoff()));
    assert!(has_text(&h, "Needs you: Enter the 2FA code for your bank"));
    assert!(h.by_role("group", "Ada needs you").is_some());
    assert!(has_text(&h, "Only you get the code on your phone."));
    assert!(has_text(&h, "Opens bank.example"));
    assert_eq!(button_names(&h), vec!["Take control at bank.example"], "first, Take control alone");
}

/// ts: Take control opens the page and only then offers I'm done and Skip, with the page one press away
#[test]
fn take_control_opens_the_page_and_only_then_offers_im_done_and_skip_with_the_page_one_press_away() {
    let mut h = mount_card(HandoffHostState::card(sample_handoff()));
    click_named(&mut h, "Take control at bank.example");
    assert_eq!(h.state().opens, 1);
    assert!(h.state().answers.is_empty(), "taking control answers nothing");
    assert_eq!(button_names(&h), vec!["Open again: Take control at bank.example", "Skip", "I’m done"]);
    assert_eq!(focused_name(&h).as_deref(), Some("I’m done"), "focus moves on to the answer, not to the page body");
    click_named(&mut h, "Open again: Take control at bank.example");
    assert_eq!(h.state().opens, 2);
}

/// ts: with no page to open, Take control only moves the card on, and a rule's card says which rule asked
#[test]
fn with_no_page_to_open_take_control_only_moves_the_card_on_and_a_rules_card_says_which_rule_asked() {
    let mut handoff = sample_handoff();
    handoff.open = None;
    handoff.why = None;
    handoff.source = BotHandoffSource::Rule;
    handoff.rule = Some(BotHandoffRule { id: "money".to_owned(), label: "Move money".to_owned() });
    let mut h = mount_card(HandoffHostState::card(handoff));
    assert_eq!(button_names(&h), vec!["Take control"]);
    click_named(&mut h, "Take control");
    assert_eq!(h.state().opens, 0);
    assert_eq!(button_names(&h), vec!["Skip", "I’m done"]);
    assert!(!any_text_starts_with(&h, "Opens "));
    assert!(has_text(&h, "From your rule: Move money"));
}

/// ts: Take control, Skip and Done each report once to the chat, with the same answers as before
#[test]
fn take_control_skip_and_done_each_report_once_to_the_chat_with_the_same_answers_as_before() {
    let mut h = mount_card(HandoffHostState::card(sample_handoff()));
    click_named(&mut h, "Take control at bank.example");
    click_named(&mut h, "Skip");
    click_named(&mut h, "I’m done");
    assert_eq!(h.state().opens, 1);
    assert_eq!(h.state().answers, vec![BotHandoffOutcome::Skipped, BotHandoffOutcome::Done]);
}

/// ts: while an answer is on its way, no button can be pressed again
#[test]
fn while_an_answer_is_on_its_way_no_button_can_be_pressed_again() {
    let mut host = HandoffHostState::card(sample_handoff());
    host.busy = true;
    let mut h = mount_card(host);
    let buttons = h.all_by_role("button");
    for button in &buttons {
        let key = button.key().to_owned();
        assert!(is_disabled(&h, &key), "{}", button.name().unwrap_or(""));
        assert!(h.click(&key));
        h.settle();
    }
    assert!(h.state().answers.is_empty());
    assert_eq!(h.state().opens, 0);
}

/// ts: on a Bot that lives on another Mac, a sign-in offers Finish there, then Skip, while other steps keep Take control and Done
#[test]
fn on_a_bot_that_lives_on_another_mac_a_sign_in_offers_finish_there_then_skip_while_other_steps_keep_take_control_and_done()
 {
    let mut host = HandoffHostState::card(sign_in_without_bot_id());
    host.finish_on = Some("Studio".to_owned());
    let mut h = mount_card(host);
    assert_eq!(button_names(&h), vec!["Finish on Studio"]);
    assert!(!any_text_starts_with(&h, "Opens "), "the page opens over there, not here");
    click_named(&mut h, "Finish on Studio");
    assert_eq!(
        button_names(&h),
        vec!["Finish on Studio", "Skip"],
        "the sign-in is answered over there, so only Skip here"
    );
    assert_eq!(focused_name(&h).as_deref(), Some("Skip"), "focus moves to the one answer left here");
    click_named(&mut h, "Skip");
    assert_eq!(h.state().finishes, 1);
    assert_eq!(h.state().answers, vec![BotHandoffOutcome::Skipped]);

    let mut action = HandoffHostState::card(sample_handoff());
    action.bot_id = None;
    action.finish_on = Some("Studio".to_owned());
    let mut h = mount_card(action);
    assert_eq!(button_names(&h), vec!["Take control at bank.example"]);
    click_named(&mut h, "Take control at bank.example");
    assert_eq!(button_names(&h), vec!["Open again: Take control at bank.example", "Skip", "I’m done"]);
}

fn sign_in_without_bot_id() -> BotPendingHandoff {
    let mut h = sign_in();
    h.bot_id = None;
    h
}

/// ts: a sign-in asks to sign in to one site for the Bot, opens it in the Bot's browser, and is answered I'm done or Skip
#[test]
fn a_sign_in_asks_to_sign_in_to_one_site_for_the_bot_opens_it_in_the_bots_browser_and_is_answered_im_done_or_skip() {
    let mut h = mount_card(HandoffHostState::card(sign_in()));
    assert!(has_text(&h, "Sign in to github.com for Ada"));
    assert!(!any_text_contains(&h, "Needs you"));
    assert!(has_text(&h, "I need your GitHub account to read your issues."));
    assert!(has_text(&h, "Opens in Ada’s own browser. Ada never sees your password."));
    assert_eq!(button_names(&h), vec!["Take control to sign in"]);
    click_named(&mut h, "Take control to sign in");
    assert_eq!(
        button_names(&h),
        vec!["Open again: Take control to sign in", "Skip", "I’m done"],
        "then Skip and I'm done in tab order"
    );
    click_named(&mut h, "I’m done");
    assert_eq!(h.state().opens, 1);
    assert_eq!(h.state().answers, vec![BotHandoffOutcome::Done], "I'm done answers Done");
}

/// ts: a sign-in card names its site by origin, even when the title text says otherwise
#[test]
fn a_sign_in_card_names_its_site_by_origin_even_when_the_title_text_says_otherwise() {
    let mut handoff = sign_in();
    handoff.action = "Sign in to \u{202E}moc.buhtig".to_owned();
    handoff.origin = Some("https://github.com".to_owned());
    let h = mount_card(HandoffHostState::card(handoff));
    assert!(has_text(&h, "Sign in to github.com for Ada"));
}

/// ts: a sign-in on the Bot's computer opens Ada's computer and says the Bot waits until the person answers
#[test]
fn a_sign_in_on_the_bots_computer_opens_adas_computer_and_says_the_bot_waits_until_the_person_answers() {
    let mut handoff = sign_in();
    handoff.target = Some(BotHandoffTarget::Computer);
    let mut h = mount_card(HandoffHostState::card(handoff));
    assert!(has_text(&h, "Sign in to github.com for Ada"));
    assert!(has_text(
        &h,
        "Opens on Ada’s own computer, with you in control. Ada waits until you answer, and never sees your password."
    ));
    assert_eq!(button_names(&h), vec!["Take control of Ada’s computer"]);
    click_named(&mut h, "Take control of Ada’s computer");
    click_named(&mut h, "I’m done");
    assert_eq!(h.state().opens, 1);
    assert_eq!(h.state().answers, vec![BotHandoffOutcome::Done]);
    assert_eq!(handoff_sign_in_composer_text("Ada"), "Sign in for Ada with Take control above, then choose I’m done.");
}

/// ts: the panel's copy of the buttons names the Bot's computer too, and a Bot on another Mac still finishes there
#[test]
fn the_panels_copy_of_the_buttons_names_the_bots_computer_too_and_a_bot_on_another_mac_still_finishes_there() {
    let mut on_computer = sign_in();
    on_computer.target = Some(BotHandoffTarget::Computer);
    let h = mount_actions(HandoffHostState::actions_only(on_computer.clone()));
    assert_eq!(button_names(&h), vec!["Take control of Ada’s computer"]);

    let mut host = HandoffHostState::actions_only(on_computer);
    host.finish_on = Some("Studio".to_owned());
    let mut h = mount_actions(host);
    assert_eq!(button_names(&h), vec!["Finish on Studio"]);
    click_named(&mut h, "Finish on Studio");
    assert_eq!(button_names(&h), vec!["Finish on Studio", "Skip"]);
}

/// ts: a step on the Bot's own browser opens there, never in the person's browser, and is answered Done or Skip
#[test]
fn a_step_on_the_bots_own_browser_opens_there_never_in_the_persons_browser_and_is_answered_done_or_skip() {
    let mut handoff = sample_handoff();
    handoff.action = "Choose the delivery slot".to_owned();
    handoff.open = Some(HandoffOpenUrl { url: "https://shop.example/checkout".to_owned() });
    handoff.target = Some(BotHandoffTarget::Browser);
    let mut h = mount_card(HandoffHostState::card(handoff));
    assert!(has_text(&h, "Needs you: Choose the delivery slot"));
    assert!(has_text(&h, "Opens in Ada’s own browser at shop.example, not in yours."));
    assert!(!has_text(&h, "Opens shop.example"));
    assert_eq!(button_names(&h), vec!["Take control of Ada’s browser"]);
    click_named(&mut h, "Take control of Ada’s browser");
    click_named(&mut h, "I’m done");
    assert_eq!(h.state().opens, 1);
    assert_eq!(h.state().answers, vec![BotHandoffOutcome::Done]);

    let mut handoff = sample_handoff();
    handoff.open = None;
    handoff.target = Some(BotHandoffTarget::Computer);
    let h = mount_card(HandoffHostState::card(handoff));
    assert!(has_text(&h, "Opens on Ada’s own computer, with you in control. Ada waits until you answer."));
    assert_eq!(button_names(&h), vec!["Take control of Ada’s computer"]);
}

/// ts: a step on the Bot's screen on another Mac offers Finish there beside Skip and Done
#[test]
fn a_step_on_the_bots_screen_on_another_mac_offers_finish_there_beside_skip_and_done() {
    let mut handoff = BotPendingHandoff::new(BotHandoffKind::Action, "Choose the delivery slot");
    handoff.bot_id = Some("bot:ada".to_owned());
    handoff.on_mac = true;
    let mut host = HandoffHostState::card(handoff);
    host.finish_on = Some("Studio".to_owned());
    let mut h = mount_card(host);
    assert!(has_text(&h, "This step is on Ada’s own screen on Studio."));
    assert_eq!(button_names(&h), vec!["Finish on Studio"]);
    click_named(&mut h, "Finish on Studio");
    assert_eq!(button_names(&h), vec!["Finish on Studio", "Skip", "I’m done"]);
    click_named(&mut h, "I’m done");
    assert_eq!(h.state().finishes, 1);
    assert_eq!(h.state().answers, vec![BotHandoffOutcome::Done]);
}
