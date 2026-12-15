//! port-of: renderer/components/bots/needs-you-slot.test.tsx

use aiden_feature_bots::Look;
use aiden_feature_bots::needs_you_slot::{
    NEEDS_YOU_ANNOUNCER_KEY, NEEDS_YOU_COMPOSER_KEY, NEEDS_YOU_NEXT_KEY, NEEDS_YOU_POSITION_KEY,
    NEEDS_YOU_PREVIOUS_KEY, NeedsYouItem, NeedsYouKind, NeedsYouSlotState, needs_you_announcer, needs_you_answer_key,
    needs_you_card_group_key, needs_you_header, needs_you_scope, needs_you_slot_body,
};
use aiden_rune_test::Harness;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{Cx, El, TextEdit, Tx, col, text, text_input};

struct SlotHost {
    slot: NeedsYouSlotState,
    draft: TextEdit,
}

impl SlotHost {
    fn new(items: Vec<NeedsYouItem>) -> Self {
        Self { slot: NeedsYouSlotState::new(items), draft: TextEdit::new("") }
    }
}

fn view(s: &SlotHost, _cx: &mut Cx<SlotHost>) -> El {
    let look = Look::fallback(false);
    let (p, t) = (&look.p, &look.t);
    let slot_view = s.slot.view();
    let elsewhere = Button::<SlotHost>::new("needs-you-elsewhere", "Elsewhere in the chat")
        .variant(Variant::Muted)
        .size(Size::Small)
        .on_press(|_: &mut SlotHost, _: &mut Tx| {})
        .build(p, t);
    let mut scope_children: Vec<El> = vec![needs_you_announcer(&s.slot, t, p)];
    if let Some(item) = &slot_view.current {
        let header = needs_you_header::<SlotHost>(
            &slot_view,
            p,
            t,
            |s: &mut SlotHost, _tx: &mut Tx| {
                s.slot.previous();
            },
            |s: &mut SlotHost, _tx: &mut Tx| {
                s.slot.next();
            },
        );
        let group_key = needs_you_card_group_key(&item.key);
        let answer_key = needs_you_answer_key(&item.key);
        let answer_label = format!("Answer: {}", item.text);
        let group = col()
            .key(group_key)
            .role("group")
            .label(item.text.clone())
            .focusable(true)
            .tab_index(-1)
            .child(text(item.text.clone()).key("needs-you-shown").font(t.regular).color(p.text))
            .child(
                Button::<SlotHost>::new(answer_key, answer_label)
                    .variant(Variant::Muted)
                    .size(Size::Small)
                    .on_press(|s: &mut SlotHost, tx: &mut Tx| {
                        if let Some(current) = s.slot.view().current {
                            let items: Vec<NeedsYouItem> =
                                s.slot.items.iter().filter(|i| i.key != current.key).cloned().collect();
                            s.slot.set_items(items, tx);
                        }
                    })
                    .build(p, t),
            );
        let slot_body = needs_you_slot_body(header, Some(group), None);
        scope_children.push(slot_body);
    }
    let composer = text_input(&s.draft, t.regular)
        .key(NEEDS_YOU_COMPOSER_KEY)
        .label("Message")
        .on_edit(|s: &mut SlotHost| &mut s.draft);
    scope_children.push(composer);
    let scope = needs_you_scope(scope_children);
    col().w_full().padding(24.0).gap(8.0).child(elsewhere).child(scope)
}

fn mount(items: Vec<NeedsYouItem>) -> Harness<SlotHost> {
    Harness::mount(SlotHost::new(items), view, (720.0, 700.0), false)
}

fn item(key: &str, kind: NeedsYouKind, text: &str) -> NeedsYouItem {
    NeedsYouItem::new(key, kind, text)
}

fn shown(h: &Harness<SlotHost>) -> Option<String> {
    h.by_key("needs-you-shown").and_then(|n| n.info.text.clone())
}

fn position(h: &Harness<SlotHost>) -> Option<String> {
    let nav = h.by_role("navigation", "Needs you")?;
    let prefix = format!("{}/", nav.info.path);
    h.elements()
        .into_iter()
        .find(|e| {
            e.path.starts_with(&prefix)
                && e.key
                    .as_deref()
                    .is_some_and(|k| k == NEEDS_YOU_POSITION_KEY || k.ends_with(&format!("/{NEEDS_YOU_POSITION_KEY}")))
        })
        .and_then(|e| e.text.or(e.label))
}

fn status_text(h: &Harness<SlotHost>) -> String {
    let node = h.by_key(NEEDS_YOU_ANNOUNCER_KEY).expect("status announcer");
    let prefix = format!("{}/", node.info.path);
    let mut out = String::new();
    for e in h.elements() {
        if e.path.starts_with(&prefix) {
            if let Some(t) = e.text {
                out.push_str(&t);
            }
        }
    }
    out
}

fn click_key(h: &mut Harness<SlotHost>, key: &str) {
    assert!(h.click(key), "clickable element {key} not found");
    h.settle();
}

fn next(h: &mut Harness<SlotHost>) {
    click_key(h, NEEDS_YOU_NEXT_KEY);
}

fn previous(h: &mut Harness<SlotHost>) {
    click_key(h, NEEDS_YOU_PREVIOUS_KEY);
}

fn set_items(h: &mut Harness<SlotHost>, items: Vec<NeedsYouItem>) {
    h.update(|s, tx| s.slot.set_items(items, tx));
    h.settle();
}

/// ts: whatever order they arrive in, take control shows first, then approvals, the folder request, the plan, and the question last
#[test]
fn whatever_order_they_arrive_in_take_control_shows_first_then_approvals_the_folder_request_the_plan_and_the_question_last()
 {
    let mut h = mount(vec![
        item("q", NeedsYouKind::Question, "Which colour?"),
        item("plan", NeedsYouKind::Plan, "Approve this plan?"),
        item("a2", NeedsYouKind::Approval, "Send email"),
        item("access", NeedsYouKind::Access, "Use ~/Documents"),
        item("h", NeedsYouKind::TakeControl, "Sign in to github.com"),
        item("a1", NeedsYouKind::Approval, "Run on your Mac?"),
    ]);
    let mut seen: Vec<(Option<String>, Option<String>)> = Vec::new();
    for _ in 0..6 {
        seen.push((position(&h), shown(&h)));
        next(&mut h);
    }
    let expected: Vec<(Option<String>, Option<String>)> = vec![
        (Some("1 of 6".to_owned()), Some("Sign in to github.com".to_owned())),
        (Some("2 of 6".to_owned()), Some("Send email".to_owned())),
        (Some("3 of 6".to_owned()), Some("Run on your Mac?".to_owned())),
        (Some("4 of 6".to_owned()), Some("Use ~/Documents".to_owned())),
        (Some("5 of 6".to_owned()), Some("Approve this plan?".to_owned())),
        (Some("6 of 6".to_owned()), Some("Which colour?".to_owned())),
    ];
    assert_eq!(seen, expected, "two approvals keep the order they came in");
    assert_eq!(shown(&h).as_deref(), Some("Sign in to github.com"), "Next from the last wraps to the first");
    previous(&mut h);
    assert_eq!(shown(&h).as_deref(), Some("Which colour?"), "Previous from the first wraps to the last");
}

/// ts: one item shows alone with no counter and nothing to announce; none shows nothing
#[test]
fn one_item_shows_alone_with_no_counter_and_nothing_to_announce_none_shows_nothing() {
    let mut h = mount(vec![item("a", NeedsYouKind::Approval, "Send email")]);
    assert_eq!(shown(&h).as_deref(), Some("Send email"));
    assert_eq!(position(&h), None);
    assert!(h.by_role("button", "Next").is_none());
    assert_eq!(status_text(&h), "");
    set_items(&mut h, Vec::new());
    assert_eq!(shown(&h), None);
}

/// ts: the slot stays on the item the person moved to as others arrive, and returns to the first once it is answered
#[test]
fn the_slot_stays_on_the_item_the_person_moved_to_as_others_arrive_and_returns_to_the_first_once_it_is_answered() {
    let take = item("h", NeedsYouKind::TakeControl, "Enter the code");
    let approval = item("a", NeedsYouKind::Approval, "Send email");
    let plan = item("p", NeedsYouKind::Plan, "Approve this plan?");
    let mut h = mount(vec![take.clone(), approval.clone()]);
    next(&mut h);
    assert_eq!(shown(&h).as_deref(), Some("Send email"));
    assert_eq!(status_text(&h), "Needs you, 2 of 2", "where it sits is announced");
    set_items(&mut h, vec![take.clone(), approval.clone(), plan.clone()]);
    assert_eq!(shown(&h).as_deref(), Some("Send email"), "a new card does not pull the slot away");
    assert_eq!(position(&h).as_deref(), Some("2 of 3"));
    set_items(&mut h, vec![take, plan]);
    assert_eq!(shown(&h).as_deref(), Some("Enter the code"), "the answered card's place goes back to the first item");
    assert_eq!(position(&h).as_deref(), Some("1 of 2"));
}

/// ts: Previous and Next are named buttons a keyboard reaches
#[test]
fn previous_and_next_are_named_buttons_a_keyboard_reaches() {
    let mut h =
        mount(vec![item("a", NeedsYouKind::Approval, "Send email"), item("b", NeedsYouKind::Approval, "Delete file")]);
    assert!(h.by_role("navigation", "Needs you").is_some());
    let header = h.by_role("navigation", "Needs you").expect("header");
    let prefix = format!("{}/", header.info.path);
    let buttons: Vec<(String, String)> = h
        .elements()
        .into_iter()
        .filter(|e| e.role == "button" && e.path.starts_with(&prefix))
        .filter_map(|e| e.label.clone().or(e.text).map(|name| (name, e.key.unwrap_or_default())))
        .collect();
    assert_eq!(buttons.iter().map(|(name, _)| name.as_str()).collect::<Vec<_>>(), vec!["Previous", "Next"]);
    for (name, key) in buttons {
        h.focus(&key);
        assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(key), "{name} can take keyboard focus");
    }
}

/// ts: the card on show stays while others arrive, even before the person moves: an arrival only raises the count, unannounced
#[test]
fn the_card_on_show_stays_while_others_arrive_even_before_the_person_moves_an_arrival_only_raises_the_count_unannounced()
 {
    let question = item("q", NeedsYouKind::Question, "Which colour?");
    let take = item("h", NeedsYouKind::TakeControl, "Enter the code");
    let approval = item("a", NeedsYouKind::Approval, "Send email");
    let mut h = mount(vec![question.clone()]);
    assert_eq!(shown(&h).as_deref(), Some("Which colour?"));
    set_items(&mut h, vec![question.clone(), approval.clone()]);
    set_items(&mut h, vec![question.clone(), approval.clone(), take.clone()]);
    assert_eq!(shown(&h).as_deref(), Some("Which colour?"), "the half-answered question is never swapped away");
    assert_eq!(position(&h).as_deref(), Some("3 of 3"), "it keeps its place in the order; the count says more wait");
    assert_eq!(status_text(&h), "", "nothing is announced while the card on show stays");
    set_items(&mut h, vec![approval, take]);
    assert_eq!(shown(&h).as_deref(), Some("Enter the code"), "once it is answered, the first still waiting comes up");
    assert_eq!(status_text(&h), "Needs you, 1 of 2", "and that change is announced");
}

/// ts: answering the card that held focus moves focus to the card that takes its place; focus the person put elsewhere stays
#[test]
fn answering_the_card_that_held_focus_moves_focus_to_the_card_that_takes_its_place_focus_the_person_put_elsewhere_stays()
 {
    let take = item("h", NeedsYouKind::TakeControl, "Enter the code");
    let approval = item("a", NeedsYouKind::Approval, "Send email");
    let plan = item("p", NeedsYouKind::Plan, "Approve this plan?");
    let mut h = mount(vec![take, approval.clone(), plan.clone()]);
    h.focus(&needs_you_answer_key("h"));
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(needs_you_answer_key("h")));
    // The answer lands: that card, and the button focus was on, go away.
    set_items(&mut h, vec![approval, plan]);
    let focused = h.focused_node().expect("focus landed on the next card");
    assert_eq!(focused.name(), Some("Send email"), "focus lands on the next card, not the page");
    assert_eq!(focused.key().to_owned(), needs_you_card_group_key("a"));

    h.focus("needs-you-elsewhere");
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some("needs-you-elsewhere".to_owned()));
    set_items(&mut h, vec![item("p", NeedsYouKind::Plan, "Approve this plan?")]);
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some("needs-you-elsewhere".to_owned()));
}

/// ts: answering the last card from inside the slot hands focus to the composer
#[test]
fn answering_the_last_card_from_inside_the_slot_hands_focus_to_the_composer() {
    let take = item("h", NeedsYouKind::TakeControl, "Enter the code");
    let mut h = mount(vec![take]);
    h.focus(&needs_you_answer_key("h"));
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(needs_you_answer_key("h")));
    set_items(&mut h, Vec::new());
    let focused = h.focused_node().expect("focus goes to the composer");
    assert_eq!(focused.key(), NEEDS_YOU_COMPOSER_KEY, "focus goes to the composer, not the page");
    assert_eq!(focused.name(), Some("Message"));
}

/// ts: a card answered elsewhere while focus is outside the slot, or on nothing, moves no focus
#[test]
fn a_card_answered_elsewhere_while_focus_is_outside_the_slot_or_on_nothing_moves_no_focus() {
    let take = item("h", NeedsYouKind::TakeControl, "Enter the code");
    let approval = item("a", NeedsYouKind::Approval, "Send email");
    let plan = item("p", NeedsYouKind::Plan, "Approve this plan?");
    let mut h = mount(vec![take.clone(), approval.clone(), plan.clone()]);
    // The person is typing in the composer when a phone answers the card on show.
    h.focus(NEEDS_YOU_COMPOSER_KEY);
    set_items(&mut h, vec![approval.clone(), plan.clone()]);
    assert_eq!(
        h.focused_node().map(|n| n.key().to_owned()),
        Some(NEEDS_YOU_COMPOSER_KEY.to_owned()),
        "the composer keeps focus"
    );
    // They were in the slot once, then let focus go to nothing (clicked the transcript).
    h.focus(&needs_you_answer_key("a"));
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(needs_you_answer_key("a")));
    h.update(|_, tx| tx.blur());
    h.settle();
    assert!(h.focused_node().is_none());
    set_items(&mut h, vec![plan]);
    assert!(h.focused_node().is_none(), "an answer from another device does not pull focus into the slot");
}
