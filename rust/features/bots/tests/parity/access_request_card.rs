//! port-of: renderer/components/bots/access-request-card.test.tsx

use aiden_feature_bots::access_request_card::{
    AccessRequestCardHost, BotAccessChoice, BotAccessTarget, BotPendingAccessRequest, access_request_card,
    bot_access_card_title,
};
use aiden_feature_bots::live_guard::picked_live_guard;
use aiden_rune_test::Harness;
use rune::{Cx, El, col};

struct AccessHost {
    request: BotPendingAccessRequest,
    bot_name: String,
    busy: bool,
    menu_open: bool,
    answers: Vec<BotAccessChoice>,
}

impl AccessHost {
    fn new(request: BotPendingAccessRequest, busy: bool) -> Self {
        Self { request, bot_name: "Ada".to_owned(), busy, menu_open: false, answers: Vec::new() }
    }
}

impl AccessRequestCardHost for AccessHost {
    fn access_request(&self) -> &BotPendingAccessRequest {
        &self.request
    }
    fn access_bot_name(&self) -> &str {
        &self.bot_name
    }
    fn access_busy(&self) -> bool {
        self.busy
    }
    fn access_menu_open(&self) -> bool {
        self.menu_open
    }
    fn set_access_menu_open(&mut self, open: bool) {
        self.menu_open = open;
    }
    fn access_answer(&mut self, choice: BotAccessChoice) {
        self.answers.push(choice);
    }
}

fn view(host: &AccessHost, cx: &mut Cx<AccessHost>) -> El {
    col().w_full().padding(24.0).child(access_request_card(host, cx))
}

fn request() -> BotPendingAccessRequest {
    BotPendingAccessRequest {
        bot_id: "bot:a".to_owned(),
        wait_id: "attempt-1".to_owned(),
        tool_call_id: "call-1".to_owned(),
        target: BotAccessTarget::Folder,
        label: "Taxes".to_owned(),
        place: Some("~/Documents/Taxes".to_owned()),
        why: "Prepare your return.".to_owned(),
        choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
        approval_count: None,
    }
}

fn mount(request: BotPendingAccessRequest, busy: bool) -> Harness<AccessHost> {
    Harness::mount(AccessHost::new(request, busy), view, (720.0, 900.0), false)
}

fn button_names(h: &Harness<AccessHost>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn has_text(h: &Harness<AccessHost>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t == needle))
}

fn any_text_contains(h: &Harness<AccessHost>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
}

fn a11y_states(h: &Harness<AccessHost>, key: &str) -> Vec<String> {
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

fn is_disabled(h: &Harness<AccessHost>, key: &str) -> bool {
    a11y_states(h, key).iter().any(|s| s == "disabled")
}

fn click_named(h: &mut Harness<AccessHost>, name: &str) {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"));
    h.click_node(&node);
    h.settle();
}

/// Radix opens its menu on a pointer press, or Enter from the keyboard.
fn open_more_ways(h: &mut Harness<AccessHost>) {
    let trigger = h.by_role("button", "More ways to allow").expect("More ways to allow");
    let key = trigger.key().to_owned();
    h.focus(&key);
    h.press("Enter");
    h.settle();
    assert!(h.by_role("menuitem", "Always for this folder").is_some(), "menu opened from the keyboard");
}

fn guard_of_key(h: &Harness<AccessHost>, key: &str) -> Option<&'static str> {
    let node = h.by_key(key).unwrap_or_else(|| panic!("element {key}"));
    let (x, y) = node.center();
    let picked = h.rt.element_at(x, y).expect("a hit at the element centre");
    picked_live_guard(&picked)
}

/// ts: a folder card asks like an approval: its title, place and why, then Deny, Allow once and the menu with Always
#[test]
fn a_folder_card_asks_like_an_approval_its_title_place_and_why_then_deny_allow_once_and_the_menu_with_always() {
    let h = mount(request(), false);
    assert!(h.by_role("group", "Ada wants to use Taxes").is_some());
    assert!(has_text(&h, "Ada wants to use Taxes"));
    assert!(has_text(&h, "~/Documents/Taxes"));
    assert!(has_text(&h, "Prepare your return."));
    assert_eq!(button_names(&h), vec!["Deny", "Allow once", "More ways to allow"]);
    assert_eq!(bot_access_card_title("Ada", &request()), "Ada wants to use Taxes");
    for key in ["access-request-card", "access-deny", "access-allow-once", "access-more"] {
        assert_eq!(guard_of_key(&h, key), Some("you"), "{key} is guarded for the user");
    }
}

/// ts: a whole-Mac card has no Always or folder place
#[test]
fn a_whole_mac_card_has_no_always_or_folder_place() {
    let mut req = request();
    req.target = BotAccessTarget::WholeMac;
    req.label = "your whole Mac".to_owned();
    req.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
    let h = mount(req, false);
    assert!(has_text(&h, "Ada wants to use your whole Mac"));
    assert!(!has_text(&h, "~/Documents/Taxes"));
    assert_eq!(button_names(&h), vec!["Deny", "Allow once"]);
}

/// ts: each choice sends the answer it always did: Deny is not now, Allow once is once, Always for this folder is always
#[test]
fn each_choice_sends_the_answer_it_always_did_deny_is_not_now_allow_once_is_once_always_for_this_folder_is_always() {
    let mut h = mount(request(), false);
    let buttons = h.all_by_role("button");
    assert_eq!(buttons.len(), 3);
    for button in &buttons {
        let key = button.key();
        assert!(!is_disabled(&h, key), "{key} is enabled");
        assert!(button.info.focusable, "{key} is in the tab order");
    }
    click_named(&mut h, "Deny");
    click_named(&mut h, "Allow once");
    assert_eq!(guard_of_key(&h, "access-request-card"), Some("you"));
    open_more_ways(&mut h);
    let item = h.by_role("menuitem", "Always for this folder").expect("Always for this folder");
    let item_key = item.key().to_owned();
    assert_eq!(guard_of_key(&h, &item_key), Some("you"), "the Always menu item is guarded for the user");
    assert_eq!(guard_of_key(&h, "access-menu"), Some("you"), "the menu portal carries the user's guard");
    assert!(h.click(&item_key));
    h.settle();
    assert_eq!(h.state().answers, vec![BotAccessChoice::NotNow, BotAccessChoice::Once, BotAccessChoice::Always]);
}

/// ts: every choice is disabled while busy
#[test]
fn every_choice_is_disabled_while_busy() {
    let mut h = mount(request(), true);
    let buttons = h.all_by_role("button");
    assert_eq!(buttons.len(), 3);
    for button in &buttons {
        let key = button.key().to_owned();
        assert!(is_disabled(&h, &key), "{key} is disabled while busy");
        assert!(h.click(&key));
        h.settle();
    }
    assert!(h.state().answers.is_empty());
}

/// ts: a repeated folder request shows its safe approval count
#[test]
fn a_repeated_folder_request_shows_its_safe_approval_count() {
    let mut req = request();
    req.approval_count = Some(3);
    let h = mount(req, false);
    assert!(has_text(&h, "You’ve allowed this folder 3 times in the last 2 weeks."));
}

/// ts: Whole Mac and a folder without an eligible count show no repeat-approval line
#[test]
fn whole_mac_and_a_folder_without_an_eligible_count_show_no_repeat_approval_line() {
    let mut whole = request();
    whole.target = BotAccessTarget::WholeMac;
    whole.label = "your whole Mac".to_owned();
    whole.choices = vec![BotAccessChoice::NotNow, BotAccessChoice::Once];
    whole.approval_count = Some(3);
    let h = mount(whole, false);
    assert!(!any_text_contains(&h, "You’ve allowed this folder"));

    let h = mount(request(), false);
    assert!(!any_text_contains(&h, "You’ve allowed this folder"));
}

/// rust-only: the menu floats over the card and Escape or a press outside closes it without an answer.
#[test]
fn the_always_menu_closes_on_escape_or_a_press_outside_without_answering() {
    let mut h = mount(request(), false);
    open_more_ways(&mut h);
    h.press("Escape");
    h.settle();
    assert!(h.by_key("access-menu").is_none());
    open_more_ways(&mut h);
    h.click_at(4.0, 4.0);
    h.settle();
    assert!(h.by_key("access-menu").is_none());
    assert!(h.state().answers.is_empty());
}
