//! port-of: renderer/components/bots/plan-card.test.tsx

use aiden_feature_bots::plan_card::{
    BotPlanDecision, BotPlanItemView, BotPlanStatus, BotPlanStep, BotPlanStepStatus, BotPlanView, PlanCardHost,
    PlanCardState, complete_plan_answer, plan_card, present_plan, teardown_plan_card, tick_plan_card,
};
use aiden_rune_test::{Harness, Node};
use rune::{Cx, El, col};

struct PlanHost {
    card: PlanCardState,
    now_ms: i64,
    sent: Vec<(String, BotPlanDecision, u64)>,
    timers: Vec<(u64, i64)>,
    next_timer_id: u64,
    timer_clears: Vec<u64>,
}

impl PlanHost {
    fn new(plan: BotPlanView) -> Self {
        Self {
            card: PlanCardState::new_default(plan, "Ada"),
            now_ms: 1_000_000,
            sent: Vec::new(),
            timers: Vec::new(),
            next_timer_id: 0,
            timer_clears: Vec::new(),
        }
    }
}

impl PlanCardHost for PlanHost {
    fn plan_card(&self) -> &PlanCardState {
        &self.card
    }
    fn plan_card_mut(&mut self) -> &mut PlanCardState {
        &mut self.card
    }
    fn plan_now_ms(&self) -> i64 {
        self.now_ms
    }
    fn send_plan_decision(&mut self, plan_id: &str, decision: BotPlanDecision, request_id: u64) {
        self.sent.push((plan_id.to_owned(), decision, request_id));
    }
    fn plan_timer_set(&mut self, delay_ms: i64) -> u64 {
        self.next_timer_id += 1;
        let id = self.next_timer_id;
        self.timers.push((id, delay_ms));
        id
    }
    fn plan_timer_clear(&mut self, timer_id: u64) {
        self.timer_clears.push(timer_id);
    }
}

fn view(host: &PlanHost, cx: &mut Cx<PlanHost>) -> El {
    col().w_full().padding(24.0).child(plan_card(host, cx))
}

fn sample_plan() -> BotPlanView {
    BotPlanView {
        bot_id: "bot-1".to_owned(),
        plan_id: "plan-1".to_owned(),
        revision: 1,
        status: BotPlanStatus::Pending,
        title: "Prepare the calendar".to_owned(),
        why: "Keep the team ready for next week.".to_owned(),
        steps: vec![
            BotPlanStep { text: "Read the brief".to_owned(), status: BotPlanStepStatus::Done },
            BotPlanStep { text: "Skip the cancelled meeting".to_owned(), status: BotPlanStepStatus::Skipped },
            BotPlanStep { text: "Create the team event".to_owned(), status: BotPlanStepStatus::Pending },
        ],
        items: vec![
            BotPlanItemView {
                id: "i1".to_owned(),
                line: "Google Calendar · create events (up to 5)".to_owned(),
                details: vec!["Create a calendar event".to_owned(), "Update a calendar event".to_owned()],
                used: Some(2),
                max: Some(5),
            },
            BotPlanItemView {
                id: "i2".to_owned(),
                line: "Files · read ~/Documents/Team for this plan".to_owned(),
                details: vec!["~/Documents/Team".to_owned(), "Read only · allowed once, for this plan only".to_owned()],
                used: None,
                max: None,
            },
            BotPlanItemView {
                id: "i3".to_owned(),
                line: "Commands · in its own folder".to_owned(),
                details: Vec::new(),
                used: None,
                max: None,
            },
        ],
        expires_at: None,
        from: None,
    }
}

fn mount(host: PlanHost) -> Harness<PlanHost> {
    Harness::mount(host, view, (760.0, 900.0), false)
}

fn has_text(h: &Harness<PlanHost>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref() == Some(needle) || e.label.as_deref() == Some(needle))
}

fn any_text_contains(h: &Harness<PlanHost>, needle: &str) -> bool {
    h.elements().iter().any(|e| e.text.as_deref().is_some_and(|t| t.contains(needle)))
}

#[allow(dead_code)]
fn button_names(h: &Harness<PlanHost>) -> Vec<String> {
    h.all_by_role("button").into_iter().filter_map(|n| n.name().map(str::to_owned)).collect()
}

fn subtree_text(h: &Harness<PlanHost>, node: &Node) -> String {
    let prefix = format!("{}/", node.info.path);
    let mut out = String::new();
    for e in h.elements() {
        if e.path == node.info.path || e.path.starts_with(&prefix) {
            if let Some(t) = e.text {
                out.push_str(&t);
            }
        }
    }
    out
}

fn list_items(h: &Harness<PlanHost>, list: &Node) -> Vec<Node> {
    let prefix = format!("{}/", list.info.path);
    h.elements()
        .into_iter()
        .filter(|e| e.role == "listitem" && e.path.starts_with(&prefix))
        .map(|info| Node { info })
        .collect()
}

fn a11y_node(h: &Harness<PlanHost>, key: &str) -> Option<serde_json::Value> {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        if v.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k == key || k.ends_with(&format!("/{key}")))
        {
            return Some(v.clone());
        }
        v.get("children").and_then(serde_json::Value::as_array)?.iter().find_map(|c| walk(c, key))
    }
    walk(&h.a11y(), key)
}

fn a11y_states(h: &Harness<PlanHost>, key: &str) -> Vec<String> {
    a11y_node(h, key)
        .and_then(|n| n.get("states").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default()
        .iter()
        .filter_map(|s| s.as_str().map(str::to_owned))
        .collect()
}

fn is_disabled(h: &Harness<PlanHost>, key: &str) -> bool {
    a11y_states(h, key).iter().any(|s| s == "disabled")
}

fn click_key(h: &mut Harness<PlanHost>, key: &str) {
    assert!(h.click(key), "clickable element {key} not found");
    h.settle();
}

fn click_named(h: &mut Harness<PlanHost>, name: &str) {
    let node = h.by_role("button", name).unwrap_or_else(|| panic!("button {name}"));
    h.click_node(&node);
    h.settle();
}

fn node_by_name<'a>(h: &'a Harness<PlanHost>, name: &str) -> Option<aiden_rune_test::Node> {
    h.by_role("button", name)
}

fn child_by_role(h: &Harness<PlanHost>, parent: &Node, role: &str, name: &str) -> Option<Node> {
    let prefix = format!("{}/", parent.info.path);
    h.elements()
        .into_iter()
        .find(|e| {
            e.path.starts_with(&prefix)
                && e.role == role
                && (e.label.as_deref() == Some(name) || e.text.as_deref() == Some(name))
        })
        .map(|info| Node { info })
}

fn child_text_contains(h: &Harness<PlanHost>, parent: &Node, needle: &str) -> bool {
    let prefix = format!("{}/", parent.info.path);
    h.elements()
        .into_iter()
        .any(|e| e.path.starts_with(&prefix) && e.text.as_deref().is_some_and(|t| t.contains(needle)))
}

/// ts: a pending plan shows its title, why, numbered steps and every coverage line
#[test]
fn a_pending_plan_shows_its_title_why_numbered_steps_and_every_coverage_line() {
    let h = mount(PlanHost::new(sample_plan()));
    assert!(h.by_role("group", "Ada has a plan").is_some());
    assert!(has_text(&h, "Prepare the calendar"));
    assert!(has_text(&h, "Keep the team ready for next week."));
    let steps = h.by_role("list", "Plan steps").expect("Plan steps");
    let step_items = list_items(&h, &steps);
    let step_texts: Vec<String> = step_items.iter().map(|n| subtree_text(&h, n)).collect();
    assert_eq!(step_texts, vec!["Read the brief", "Skip the cancelled meeting", "Create the team event"]);
    let first_step_key = step_items[0].key().to_owned();
    let list_style = a11y_node(&h, &first_step_key)
        .and_then(|n| n.get("listStyle").and_then(serde_json::Value::as_str).map(str::to_owned));
    assert_eq!(list_style.as_deref(), Some("numeric"), "numbered steps are an ordered list");
    let coverage = h.by_role("list", "Plan coverage").expect("Plan coverage");
    let coverage_texts: Vec<String> = list_items(&h, &coverage).iter().map(|n| subtree_text(&h, n)).collect();
    assert_eq!(
        coverage_texts,
        vec![
            "Google Calendar · create events (up to 5)",
            "Files · read ~/Documents/Team for this plan",
            "Commands · in its own folder",
        ]
    );
    assert!(!any_text_contains(&h, "2 of 5 used"));
}

/// ts: an asking Bot supplies the pending eyebrow
#[test]
fn an_asking_bot_supplies_the_pending_eyebrow() {
    let mut plan = sample_plan();
    plan.from = Some("Jester".to_owned());
    let h = mount(PlanHost::new(plan));
    assert!(h.by_role("group", "Jester asked Ada to do this").is_some());
}

/// ts: Show details reveals exact item details and controls the disclosure region
#[test]
fn show_details_reveals_exact_item_details_and_controls_the_disclosure_region() {
    let mut h = mount(PlanHost::new(sample_plan()));
    let toggle = node_by_name(&h, "Show details").expect("Show details");
    let toggle_key = toggle.key().to_owned();
    let controls = a11y_node(&h, &toggle_key)
        .and_then(|n| n.get("controls").and_then(serde_json::Value::as_array).cloned())
        .unwrap_or_default();
    let id = controls.first().and_then(serde_json::Value::as_str).map(str::to_owned);
    assert_eq!(id.as_deref(), Some("plan-details"));
    assert_eq!(toggle.info.expanded, Some(false));
    assert!(!has_text(&h, "Create a calendar event"));
    click_key(&mut h, &toggle_key);
    let hide = node_by_name(&h, "Hide details").expect("Hide details");
    assert_eq!(hide.info.expanded, Some(true));
    let details = h.by_key(id.as_deref().unwrap_or("plan-details")).expect("details region");
    assert_eq!(details.info.role, "region");
    let details_items: Vec<String> = list_items(&h, &details).iter().map(|n| subtree_text(&h, n)).collect();
    assert_eq!(
        details_items,
        vec![
            "Create a calendar event",
            "Update a calendar event",
            "~/Documents/Team",
            "Read only · allowed once, for this plan only",
        ]
    );
    click_named(&mut h, "Hide details");
    let show = node_by_name(&h, "Show details").expect("Show details");
    assert_eq!(show.info.expanded, Some(false));
    assert!(!has_text(&h, "Create a calendar event"));
}

fn decision_case(label: &str, decision: BotPlanDecision, status: BotPlanStatus) {
    let mut plan = sample_plan();
    plan.status = status;
    let mut h = mount(PlanHost::new(plan));
    let node = node_by_name(&h, label).unwrap_or_else(|| panic!("button {label}"));
    let key = node.key().to_owned();
    // One batch: a state-only guard would still admit the second click.
    let _ignored = h.click(&key);
    let _ignored = h.click(&key);
    if status == BotPlanStatus::Pending {
        let other = if label == "Allow once" { "Deny" } else { "Allow once" };
        if let Some(other_node) = node_by_name(&h, other) {
            let _ignored = h.click(other_node.key());
        }
    }
    h.settle();
    assert_eq!(h.state().sent.iter().map(|(_, d, _)| *d).collect::<Vec<_>>(), vec![decision]);
    for button in h.all_by_role("button") {
        let name = button.name().unwrap_or_default();
        if name != "Show details" && name != "Hide details" {
            assert!(is_disabled(&h, button.key()), "{name} is disabled while busy");
        }
    }
    let request_id = h.state().sent[0].2;
    h.update(|s, _| {
        complete_plan_answer(s, request_id, Ok(()));
    });
    h.settle();
    let button = node_by_name(&h, label).unwrap_or_else(|| panic!("button {label}"));
    assert!(!is_disabled(&h, button.key()), "{label} is enabled again");
    assert!(has_text(&h, "Prepare the calendar"));
    assert!(!any_text_contains(&h, "Plan ended"), "a response alone never settles the host-owned card");
}

/// ts: ${label} forwards exactly one decision and shares the busy guard with every answer
#[test]
fn allow_once_forwards_exactly_one_decision_and_shares_the_busy_guard_with_every_answer() {
    decision_case("Allow once", BotPlanDecision::Approve, BotPlanStatus::Pending);
}

/// ts: ${label} forwards exactly one decision and shares the busy guard with every answer
#[test]
fn deny_forwards_exactly_one_decision_and_shares_the_busy_guard_with_every_answer() {
    decision_case("Deny", BotPlanDecision::NotNow, BotPlanStatus::Pending);
}

/// ts: ${label} forwards exactly one decision and shares the busy guard with every answer
#[test]
fn stop_plan_forwards_exactly_one_decision_and_shares_the_busy_guard_with_every_answer() {
    decision_case("Stop plan", BotPlanDecision::Stop, BotPlanStatus::Active);
}

/// ts: a failed answer exposes an inline error and permits a retry
#[test]
fn a_failed_answer_exposes_an_inline_error_and_permits_a_retry() {
    let mut h = mount(PlanHost::new(sample_plan()));
    click_named(&mut h, "Allow once");
    let first = h.state().sent[0].2;
    h.update(|s, _| {
        complete_plan_answer(s, first, Err("The plan changed. Try again.".to_owned()));
    });
    h.settle();
    let alert = h.by_role("alert", "The plan changed. Try again.").expect("alert");
    assert_eq!(alert.info.text.as_deref(), Some("The plan changed. Try again."));
    let approve = node_by_name(&h, "Allow once").expect("Allow once");
    assert!(!is_disabled(&h, approve.key()));
    click_named(&mut h, "Allow once");
    assert_eq!(h.state().sent.len(), 2);
    assert!(h.all_by_role("alert").is_empty());
    let second = h.state().sent[1].2;
    h.update(|s, _| {
        complete_plan_answer(s, second, Ok(()));
    });
    h.settle();
    assert!(h.all_by_role("alert").is_empty());
}

/// ts: replacing a plan isolates its busy state, details and late failure
#[test]
fn replacing_a_plan_isolates_its_busy_state_details_and_late_failure() {
    let mut h = mount(PlanHost::new(sample_plan()));
    click_named(&mut h, "Show details");
    click_named(&mut h, "Allow once");
    let old_request = h.state().sent[0].2;
    let mut new_plan = sample_plan();
    new_plan.plan_id = "plan-2".to_owned();
    new_plan.title = "A new plan".to_owned();
    h.update(|s, _| present_plan(s, new_plan));
    h.settle();
    let show = node_by_name(&h, "Show details").expect("Show details");
    assert_eq!(show.info.expanded, Some(false));
    click_named(&mut h, "Deny");
    h.update(|s, _| {
        complete_plan_answer(s, old_request, Err("Old failure".to_owned()));
    });
    h.settle();
    assert!(h.all_by_role("alert").is_empty());
    let allow = node_by_name(&h, "Allow once").expect("Allow once");
    assert!(is_disabled(&h, allow.key()));
    let new_decisions: Vec<BotPlanDecision> =
        h.state().sent.iter().filter(|(plan_id, _, _)| plan_id == "plan-2").map(|(_, d, _)| *d).collect();
    assert_eq!(new_decisions, vec![BotPlanDecision::NotNow]);
    let new_request = h.state().sent[1].2;
    h.update(|s, _| {
        complete_plan_answer(s, new_request, Ok(()));
    });
    h.settle();
}

/// ts: an active plan labels every step status, shows counted usage and the remaining minutes
#[test]
fn an_active_plan_labels_every_step_status_shows_counted_usage_and_the_remaining_minutes() {
    let mut plan = sample_plan();
    plan.status = BotPlanStatus::Active;
    plan.expires_at = Some(1_000_000 + 150_000);
    let mut host = PlanHost::new(plan.clone());
    present_plan(&mut host, plan);
    let mut h = mount(host);
    assert!(has_text(&h, "Approved · ends in 3 min"));
    let steps = h.by_role("list", "Plan steps").expect("Plan steps");
    let entries = list_items(&h, &steps);
    assert_eq!(entries.len(), 3);
    assert!(child_by_role(&h, &entries[0], "img", "Done").is_some());
    assert!(child_by_role(&h, &entries[1], "img", "Skipped").is_some());
    assert!(child_by_role(&h, &entries[2], "img", "Pending").is_some());
    let coverage = h.by_role("list", "Plan coverage").expect("Plan coverage");
    let coverage_items = list_items(&h, &coverage);
    assert!(child_text_contains(&h, &coverage_items[0], "2 of 5 used"));
    assert!(!child_text_contains(&h, &coverage_items[1], "used"));
    assert!(h.by_role("button", "Stop plan").is_some());
    h.update(|s, _| {
        s.now_ms += 30_000;
        tick_plan_card(s);
    });
    h.settle();
    assert!(has_text(&h, "Approved · ends in 2 min"));
    h.update(|s, _| {
        s.now_ms += 120_000;
        tick_plan_card(s);
    });
    h.settle();
    assert!(has_text(&h, "Approved · ends in 0 min"));
    assert!(h.by_role("button", "Stop plan").is_some());
    assert!(!any_text_contains(&h, "Plan ended"), "local time does not invent host settlement");
}

/// ts: active countdown timers are cleared on replacement, settlement and unmount
#[test]
fn active_countdown_timers_are_cleared_on_replacement_settlement_and_unmount() {
    let mut plan = sample_plan();
    plan.status = BotPlanStatus::Active;
    plan.expires_at = Some(1_060_000);
    let mut host = PlanHost::new(plan.clone());
    present_plan(&mut host, plan);
    assert_eq!(host.timers.len(), 1, "the active plan arms a timer");
    let mut h = mount(host);
    assert!(h.state().timer_clears.is_empty());

    let mut plan2 = sample_plan();
    plan2.plan_id = "plan-2".to_owned();
    plan2.status = BotPlanStatus::Active;
    plan2.expires_at = Some(1_120_000);
    h.update(|s, _| present_plan(s, plan2));
    h.settle();
    assert_eq!(h.state().timer_clears.len(), 1, "replacing the plan clears the old timer");

    let mut finished = sample_plan();
    finished.plan_id = "plan-2".to_owned();
    finished.status = BotPlanStatus::Finished;
    h.update(|s, _| present_plan(s, finished));
    h.settle();
    assert_eq!(h.state().timer_clears.len(), 2, "settlement clears the active timer");

    let mut plan3 = sample_plan();
    plan3.plan_id = "plan-3".to_owned();
    plan3.status = BotPlanStatus::Active;
    plan3.expires_at = Some(1_180_000);
    h.update(|s, _| present_plan(s, plan3));
    h.settle();
    h.update(|s, _| teardown_plan_card(s));
    h.settle();
    assert_eq!(h.state().timer_clears.len(), 3, "unmounting clears the active timer");
    assert!(h.state().card.timer.is_none());
}

fn assert_compact(status: BotPlanStatus) {
    let mut plan = sample_plan();
    plan.status = status;
    let h = mount(PlanHost::new(plan));
    let text: String = h.elements().into_iter().filter_map(|e| e.text).collect();
    assert_eq!(text, "Plan ended · 2 of 3 steps");
    assert!(h.all_by_role("button").is_empty());
    assert!(h.all_by_role("list").is_empty());
}

/// ts: a ${status} plan is a compact line counting done and skipped steps
#[test]
fn a_finished_plan_is_a_compact_line_counting_done_and_skipped_steps() {
    assert_compact(BotPlanStatus::Finished);
}

/// ts: a ${status} plan is a compact line counting done and skipped steps
#[test]
fn a_stopped_plan_is_a_compact_line_counting_done_and_skipped_steps() {
    assert_compact(BotPlanStatus::Stopped);
}

/// ts: a ${status} plan is a compact line counting done and skipped steps
#[test]
fn an_expired_plan_is_a_compact_line_counting_done_and_skipped_steps() {
    assert_compact(BotPlanStatus::Expired);
}

/// ts: keyboard: the batch card asks "Approve this plan?" and reads review, details, then Deny and Allow once, all native buttons
#[test]
fn keyboard_the_batch_card_asks_approve_this_plan_and_reads_review_details_then_deny_and_allow_once_all_native_buttons()
{
    let mut h = mount(PlanHost::new(sample_plan()));
    assert!(has_text(&h, "Approve this plan?"));
    let buttons = h.all_by_role("button");
    assert_eq!(
        buttons.iter().filter_map(|b| b.name().map(str::to_owned)).collect::<Vec<_>>(),
        vec!["Show details", "Deny", "Allow once"]
    );
    for button in &buttons {
        assert!(button.info.focusable, "{} is in the tab order", button.name().unwrap_or(""));
    }
    let allow = node_by_name(&h, "Allow once").expect("Allow once");
    assert_eq!(allow.info.role, "button");
    assert!(allow.info.focusable);
    let allow_key = allow.key().to_owned();
    h.focus(&allow_key);
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(allow_key.clone()));
    h.press("Enter");
    h.settle();
    assert_eq!(
        h.state().sent.iter().map(|(_, d, _)| *d).collect::<Vec<_>>(),
        vec![BotPlanDecision::Approve],
        "native Enter is not intercepted"
    );
}

/// ts: the complete review can receive keyboard focus independently of the answer controls
#[test]
fn the_complete_review_can_receive_keyboard_focus_independently_of_the_answer_controls() {
    let mut h = mount(PlanHost::new(sample_plan()));
    let review = h.by_role("region", "Plan review").expect("Plan review");
    let review_key = review.key().to_owned();
    let review_path = review.info.path.clone();
    h.focus(&review_key);
    assert_eq!(h.focused_node().map(|n| n.key().to_owned()), Some(review_key.clone()));
    let prefix = format!("{review_path}/");
    assert!(
        h.elements()
            .iter()
            .any(|e| e.path.starts_with(&prefix) && e.text.as_deref() == Some("Keep the team ready for next week."))
    );
    assert!(
        h.elements()
            .iter()
            .any(|e| e.path.starts_with(&prefix) && e.role == "list" && e.label.as_deref() == Some("Plan steps"))
    );
    assert!(
        h.elements()
            .iter()
            .any(|e| e.path.starts_with(&prefix) && e.role == "list" && e.label.as_deref() == Some("Plan coverage"))
    );
    assert!(
        !h.elements()
            .iter()
            .any(|e| e.path.starts_with(&prefix) && e.role == "button" && e.label.as_deref() == Some("Allow once"))
    );
    click_named(&mut h, "Show details");
    let review = h.by_role("region", "Plan review").expect("Plan review");
    let review_path = review.info.path.clone();
    let prefix = format!("{review_path}/");
    assert!(
        h.elements()
            .iter()
            .any(|e| e.path.starts_with(&prefix) && e.text.as_deref() == Some("Create a calendar event"))
    );
}

/// ts: Home and End move the plan review to its top and bottom in one step
#[test]
fn home_and_end_move_the_plan_review_to_its_top_and_bottom_in_one_step() {
    let mut h = mount(PlanHost::new(sample_plan()));
    let review = h.by_role("region", "Plan review").expect("Plan review");
    let review_key = review.key().to_owned();
    h.update(|s, _| s.card.review_scroll_height = 900.0);
    h.settle();
    h.focus(&review_key);
    h.press("End");
    h.settle();
    assert_eq!(h.state().card.review_scroll_top, 900.0, "End is handled by the review");
    h.press("Home");
    h.settle();
    assert_eq!(h.state().card.review_scroll_top, 0.0, "Home is handled by the review");
    h.update(|s, _| s.card.review_scroll_top = 300.0);
    h.press("cmd+Home");
    h.settle();
    assert_eq!(h.state().card.review_scroll_top, 300.0, "a modified Home is left to the browser");
}
