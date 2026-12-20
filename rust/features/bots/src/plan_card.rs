//! The plan card (`renderer/components/bots/plan-card.tsx`, `renderer/shared/bot-plans.ts`): a
//! Bot's proposed batch plan as an ask card ("Approve this plan?" with Deny and Allow once), its
//! active approved form with a countdown, step statuses and Stop plan, and the compact ended line.
//! Replacing the host-owned plan starts a new interaction: a late answer from the old card cannot
//! clear a new card's busy state, disclosure or error.

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::FocusExt;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{Ink, Step, styled};
use aiden_ui::pal::{Pal, Tone};
use aiden_ui::typo::Type;
use rune::{Align, Cx, El, Key, KeyEvent, ScrollSpec, Tx, col, el, icon, row, text};

use crate::Look;
use crate::bot_avatar::{BotAvatarProps, BotAvatarSize, PhotoLoading, bot_avatar};
use crate::shared_cards::{NoticeCard, notice_card};
use crate::sprite::{BotAvatar, DEFAULT_BOT_AVATAR};

/// `BOT_PROPOSE_PLAN_TOOL_NAME`.
pub const BOT_PROPOSE_PLAN_TOOL_NAME: &str = "propose_plan";
/// `BOT_PLAN_STEP_TOOL_NAME`.
pub const BOT_PLAN_STEP_TOOL_NAME: &str = "plan_step";
/// `BOT_PLAN_MAX_MS`.
pub const BOT_PLAN_MAX_MS: i64 = 3_600_000;
/// `BOT_PLAN_ENDED_SHOWN_MS`.
pub const BOT_PLAN_ENDED_SHOWN_MS: i64 = 1_800_000;
/// The review region's element key (the keyboard scroll target).
pub const PLAN_REVIEW_KEY: &str = "plan-review";
/// The details region's element key.
pub const PLAN_DETAILS_KEY: &str = "plan-details";
/// Fallback error when the host rejects without a message.
pub const PLAN_ANSWER_FALLBACK_ERROR: &str = "Aiden couldn’t send that plan answer.";

/// `BotPlanStepStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotPlanStepStatus {
    Pending,
    Done,
    Skipped,
}

impl BotPlanStepStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Skipped => "skipped",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Pending => "Pending",
            Self::Done => "Done",
            Self::Skipped => "Skipped",
        }
    }
}

/// `BotPlanStatus`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotPlanStatus {
    Pending,
    Active,
    Finished,
    Stopped,
    Expired,
}

impl BotPlanStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Active => "active",
            Self::Finished => "finished",
            Self::Stopped => "stopped",
            Self::Expired => "expired",
        }
    }
}

/// `BotPlanDecision`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotPlanDecision {
    Approve,
    NotNow,
    Stop,
}

impl BotPlanDecision {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Approve => "approve",
            Self::NotNow => "not_now",
            Self::Stop => "stop",
        }
    }
}

/// `BotPlanStep`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPlanStep {
    pub text: String,
    pub status: BotPlanStepStatus,
}

/// `BotPlanItemView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPlanItemView {
    pub id: String,
    pub line: String,
    pub details: Vec<String>,
    pub used: Option<u32>,
    pub max: Option<u32>,
}

/// `BotPlanView`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPlanView {
    pub plan_id: String,
    pub bot_id: String,
    pub status: BotPlanStatus,
    pub title: String,
    pub why: String,
    pub steps: Vec<BotPlanStep>,
    pub items: Vec<BotPlanItemView>,
    pub expires_at: Option<i64>,
    pub revision: u32,
    pub from: Option<String>,
}

impl BotPlanView {
    /// A pending plan with the given title/why/steps/items.
    pub fn new(
        bot_id: impl Into<String>,
        plan_id: impl Into<String>,
        title: impl Into<String>,
        why: impl Into<String>,
        steps: Vec<BotPlanStep>,
        items: Vec<BotPlanItemView>,
    ) -> Self {
        Self {
            plan_id: plan_id.into(),
            bot_id: bot_id.into(),
            status: BotPlanStatus::Pending,
            title: title.into(),
            why: why.into(),
            steps,
            items,
            expires_at: None,
            revision: 1,
            from: None,
        }
    }
}

/// `botPlanProgress`: steps done or skipped, and total steps.
pub fn bot_plan_progress(plan: &BotPlanView) -> (usize, usize) {
    let done =
        plan.steps.iter().filter(|s| matches!(s.status, BotPlanStepStatus::Done | BotPlanStepStatus::Skipped)).count();
    (done, plan.steps.len())
}

/// `userFacingErrorMessage` fallback for plan answers.
pub fn user_facing_plan_error(message: &str) -> String {
    if message.trim().is_empty() { PLAN_ANSWER_FALLBACK_ERROR.to_owned() } else { message.to_owned() }
}

/// The minutes left before an active plan expires, rounded up, never negative.
pub fn plan_remaining_minutes(plan: &BotPlanView, now_ms: i64) -> Option<i64> {
    plan.expires_at.map(|expires| {
        let diff = expires - now_ms;
        if diff <= 0 { 0 } else { (diff + 59_999) / 60_000 }
    })
}

fn stage_key(bot_id: &str, plan_id: &str) -> String {
    format!("{bot_id}:{plan_id}")
}

/// One in-flight decision the host may settle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanPendingRequest {
    pub generation: u64,
    pub request_id: u64,
    pub plan_id: String,
}

/// The plan card's element state.
#[derive(Clone, Debug)]
pub struct PlanCardState {
    pub plan: BotPlanView,
    pub bot_name: String,
    pub avatar: BotAvatar,
    /// Busy while an answer is in flight (the synchronous guard is `pending`).
    pub busy: bool,
    pub error: Option<String>,
    pub expanded: bool,
    /// `${plan.botId}:${plan.planId}`: replacing it starts a new interaction.
    pub card_key: String,
    pub generation: u64,
    pub pending: Option<PlanPendingRequest>,
    pub next_request_id: u64,
    /// Scheduled countdown timer id (host timer), if any.
    pub timer: Option<u64>,
    pub timer_key: Option<(Option<i64>, Option<i64>)>,
    pub review_scroll_top: f32,
    pub review_scroll_height: f32,
}

impl PlanCardState {
    pub fn new(plan: BotPlanView, bot_name: impl Into<String>, avatar: BotAvatar) -> Self {
        let card_key = stage_key(&plan.bot_id, &plan.plan_id);
        Self {
            plan,
            bot_name: bot_name.into(),
            avatar,
            busy: false,
            error: None,
            expanded: false,
            card_key,
            generation: 1,
            pending: None,
            next_request_id: 0,
            timer: None,
            timer_key: None,
            review_scroll_top: 0.0,
            review_scroll_height: 0.0,
        }
    }

    pub fn new_default(plan: BotPlanView, bot_name: impl Into<String>) -> Self {
        Self::new(plan, bot_name, DEFAULT_BOT_AVATAR)
    }
}

/// What the plan card needs from its host.
pub trait PlanCardHost: Sized {
    fn plan_card(&self) -> &PlanCardState;
    fn plan_card_mut(&mut self) -> &mut PlanCardState;
    fn plan_now_ms(&self) -> i64;
    /// Delivers one decision to the host; completion is reported through [`complete_plan_answer`].
    fn send_plan_decision(&mut self, plan_id: &str, decision: BotPlanDecision, request_id: u64);
    /// Arms a countdown wake after `delay_ms`; returns a timer id for [`Self::plan_timer_clear`].
    fn plan_timer_set(&mut self, delay_ms: i64) -> u64;
    fn plan_timer_clear(&mut self, timer_id: u64);
}

/// Arms or clears the display-only local countdown timer for the current plan and clock.
pub fn sync_plan_timer<H: PlanCardHost>(h: &mut H) {
    let now = h.plan_now_ms();
    let (plan_status, expires_at, minutes) = {
        let card = h.plan_card();
        (card.plan.status, card.plan.expires_at, plan_remaining_minutes(&card.plan, now))
    };
    let active = plan_status == BotPlanStatus::Active;
    let needed = active && expires_at.is_some() && minutes.is_some_and(|m| m > 0);
    let key = Some((expires_at, if needed { minutes } else { None }));
    let (current_timer, current_key) = {
        let card = h.plan_card();
        (card.timer, card.timer_key)
    };
    if current_key == key && (needed == current_timer.is_some()) {
        return;
    }
    if let Some(id) = current_timer {
        h.plan_timer_clear(id);
    }
    let new_timer = if needed {
        let expires = expires_at.unwrap_or(now);
        let minutes = minutes.unwrap_or(1);
        let remaining = expires - now;
        let delay = (remaining - (minutes - 1) * 60_000).max(1);
        Some(h.plan_timer_set(delay))
    } else {
        None
    };
    let card = h.plan_card_mut();
    card.timer = new_timer;
    card.timer_key = key;
}

/// Presents a host-owned plan. Replacing `botId:planId` starts a fresh interaction and clears the
/// old timer; an unchanged key keeps disclosure, busy state and errors.
pub fn present_plan<H: PlanCardHost>(h: &mut H, plan: BotPlanView) {
    let new_key = stage_key(&plan.bot_id, &plan.plan_id);
    let old_key = h.plan_card().card_key.clone();
    if old_key != new_key {
        if let Some(id) = h.plan_card().timer {
            h.plan_timer_clear(id);
        }
        let card = h.plan_card_mut();
        card.plan = plan;
        card.card_key = new_key;
        card.generation += 1;
        card.busy = false;
        card.error = None;
        card.expanded = false;
        card.pending = None;
        card.timer = None;
        card.timer_key = None;
        card.review_scroll_top = 0.0;
    } else {
        h.plan_card_mut().plan = plan;
    }
    sync_plan_timer(h);
}

/// Re-syncs the countdown after the host clock advanced.
pub fn tick_plan_card<H: PlanCardHost>(h: &mut H) {
    sync_plan_timer(h);
}

/// Clears the countdown timer when the card unmounts.
pub fn teardown_plan_card<H: PlanCardHost>(h: &mut H) {
    if let Some(id) = h.plan_card().timer {
        h.plan_timer_clear(id);
    }
    let card = h.plan_card_mut();
    card.timer = None;
    card.timer_key = None;
}

/// Starts one answer if the card is idle. The guard is synchronous: a second call in the same
/// batch is refused before any render.
pub fn begin_plan_decision<H: PlanCardHost>(h: &mut H, decision: BotPlanDecision) -> Option<u64> {
    if h.plan_card().busy || h.plan_card().pending.is_some() {
        return None;
    }
    let (request_id, plan_id) = {
        let card = h.plan_card_mut();
        card.next_request_id += 1;
        card.busy = true;
        card.error = None;
        let request_id = card.next_request_id;
        let plan_id = card.plan.plan_id.clone();
        card.pending = Some(PlanPendingRequest { generation: card.generation, request_id, plan_id: plan_id.clone() });
        (request_id, plan_id)
    };
    h.send_plan_decision(&plan_id, decision, request_id);
    Some(request_id)
}

/// Settles one in-flight answer. A late result from a replaced plan is ignored.
pub fn complete_plan_answer<H: PlanCardHost>(h: &mut H, request_id: u64, result: Result<(), String>) -> bool {
    let Some(pending) = h.plan_card().pending.clone() else { return false };
    if pending.request_id != request_id || pending.generation != h.plan_card().generation {
        return false;
    }
    let card = h.plan_card_mut();
    card.pending = None;
    card.busy = false;
    match result {
        Ok(()) => card.error = None,
        Err(message) => card.error = Some(user_facing_plan_error(&message)),
    }
    true
}

fn answer<H: PlanCardHost + 'static>(h: &mut H, decision: BotPlanDecision) {
    let _ignored = begin_plan_decision(h, decision);
}

/// Home and End jump the plan review to its top or bottom in one step (modified keys are left to
/// the platform).
pub fn jump_to_review_edge<H: PlanCardHost>(h: &mut H, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !matches!(ev.key, Key::Home | Key::End) {
        return false;
    }
    if ev.mods.alt || ev.mods.ctrl || ev.mods.cmd || ev.mods.shift {
        return false;
    }
    let y = if ev.key == Key::Home { 0.0 } else { h.plan_card().review_scroll_height };
    h.plan_card_mut().review_scroll_top = y;
    tx.scroll_to_instant(PLAN_REVIEW_KEY, 0.0, y);
    true
}

fn plan_actions<H: PlanCardHost + 'static>(busy: bool, p: &Pal, t: &Type) -> El {
    let deny = Button::<H>::new("plan-deny", "Deny")
        .variant(Variant::Filled)
        .size(Size::Large)
        .disabled(busy)
        .on_press(|s: &mut H, _tx: &mut Tx| answer(s, BotPlanDecision::NotNow))
        .build(p, t)
        .press_on_return();
    let allow = Button::<H>::new("plan-allow", "Allow once")
        .variant(Variant::Accent)
        .size(Size::Large)
        .disabled(busy)
        .on_press(|s: &mut H, _tx: &mut Tx| answer(s, BotPlanDecision::Approve))
        .build(p, t)
        .press_on_return();
    row()
        .key("plan-actions")
        .flex_wrap()
        .gap(8.0)
        .mt(14.0)
        .child(el().grow(1.0).min_w(96.0).child(deny))
        .child(el().grow(1.0).min_w(96.0).child(allow))
}

fn step_marker(index: usize, status: BotPlanStepStatus, p: &Pal) -> El {
    let (glyph, ink, fill) = match status {
        BotPlanStepStatus::Done => (&lucide::CHECK, p.status(Tone::Green).ink, p.status(Tone::Green).surface),
        BotPlanStepStatus::Skipped => (&lucide::MINUS, p.text3, aiden_ui::pal::CLEAR),
        BotPlanStepStatus::Pending => (&lucide::CIRCLE, p.text3, aiden_ui::pal::CLEAR),
    };
    el().key(format!("plan-step-marker-{index}"))
        .role("img")
        .label(status.label())
        .shrink()
        .size(18.0, 18.0)
        .radius(9.0)
        .fill(fill)
        .items_center()
        .justify_center()
        .child(icon(glyph, 14.0).color(ink).a11y_hidden())
}

fn plan_review<H: PlanCardHost + 'static>(h: &H, active: bool, p: &Pal, t: &Type) -> El {
    let card = h.plan_card();
    let plan = &card.plan;
    let mut review = col()
        .key(PLAN_REVIEW_KEY)
        .role("region")
        .label("Plan review")
        .focusable(true)
        .focus_default(p)
        .mt(if active { 0.0 } else { 12.0 })
        .max_h(384.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .gap(4.0)
        .on_key(|s: &mut H, ev: &KeyEvent, tx: &mut Tx| jump_to_review_edge(s, ev, tx));
    if !active {
        review = review.fill(p.well).radius(RADII.control).px(16.0).py(12.0);
    }
    review =
        review.w_full().min_w(0.0).child(text(plan.why.clone()).font(t.small).color(p.text).w_full().min_w(0.0).wrap());
    if active {
        let mut steps = col().key("plan-steps").role("list").label("Plan steps").w_full().min_w(0.0).mt(8.0).gap(4.0);
        for (index, step) in plan.steps.iter().enumerate() {
            steps = steps.child(
                row()
                    .key(format!("plan-step-{index}"))
                    .role("listitem")
                    .w_full()
                    .min_w(0.0)
                    .items_start()
                    .gap(8.0)
                    .child(step_marker(index, step.status, p))
                    .child(text(step.text.clone()).font(t.small).color(p.text).min_w(0.0).grow(1.0).wrap()),
            );
        }
        review = review.child(steps);
    } else {
        let mut steps =
            col().key("plan-steps").role("list").label("Plan steps").list_start(1).w_full().min_w(0.0).mt(8.0).gap(4.0);
        for (index, step) in plan.steps.iter().enumerate() {
            steps = steps.child(
                row()
                    .key(format!("plan-step-{index}"))
                    .role("listitem")
                    .w_full()
                    .min_w(0.0)
                    .child(text(step.text.clone()).font(t.small).color(p.text).min_w(0.0).grow(1.0).wrap()),
            );
        }
        review = review.child(steps);
    }
    let mut coverage =
        col().key("plan-coverage").role("list").label("Plan coverage").w_full().min_w(0.0).mt(8.0).gap(4.0);
    for (index, item) in plan.items.iter().enumerate() {
        let mut line = row()
            .key(format!("plan-item-{index}"))
            .role("listitem")
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(text(item.line.clone()).font(t.small).color(p.text).min_w(0.0).grow(1.0).wrap());
        if active && let (Some(used), Some(max)) = (item.used, item.max) {
            line = line.child(text(format!("{used} of {max} used")).font(t.small).color(p.text3).nowrap());
        }
        coverage = coverage.child(line);
    }
    review = review.child(coverage);
    // The disclosure region is always mounted so the toggle's `aria-controls` names a real element;
    // its contents appear only while expanded.
    let mut details = col().key(PLAN_DETAILS_KEY).role("region").label("Plan details").w_full().min_w(0.0).gap(2.0);
    if card.expanded {
        details = details.mt(8.0);
        if active {
            details = details.radius(RADII.card).fill(p.well).padding(8.0);
        }
        let mut details_list = col().key("plan-details-list").role("list").w_full().min_w(0.0).gap(2.0);
        for item in &plan.items {
            for (detail_index, detail) in item.details.iter().enumerate() {
                details_list = details_list.child(
                    row()
                        .key(format!("plan-detail-{}-{detail_index}", item.id))
                        .role("listitem")
                        .w_full()
                        .min_w(0.0)
                        .child(text(detail.clone()).font(t.small).color(p.text2).min_w(0.0).grow(1.0).wrap()),
                );
            }
        }
        details = details.child(details_list);
    }
    review = review.child(details);
    review
}

fn details_toggle<H: PlanCardHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let expanded = h.plan_card().expanded;
    Button::<H>::new("plan-details-toggle", if expanded { "Hide details" } else { "Show details" })
        .variant(Variant::Transparent)
        .size(Size::Small)
        .expanded(expanded)
        .on_press(|s: &mut H, _tx: &mut Tx| {
            let next = !s.plan_card().expanded;
            s.plan_card_mut().expanded = next;
        })
        .build(p, t)
        .controls(PLAN_DETAILS_KEY)
}

/// The `PlanCard` view.
pub fn plan_card_with<H: PlanCardHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let card = h.plan_card();
    let plan = &card.plan;
    let active = plan.status == BotPlanStatus::Active;
    if plan.status != BotPlanStatus::Pending && !active {
        let (done, total) = bot_plan_progress(plan);
        return text(format!("Plan ended · {done} of {total} steps")).font(t.small).color(p.text3).wrap();
    }
    let now = h.plan_now_ms();
    let minutes = plan_remaining_minutes(plan, now);
    let eyebrow = if active {
        match minutes {
            None => "Approved".to_owned(),
            Some(minutes) => format!("Approved · ends in {minutes} min"),
        }
    } else if let Some(from) = &plan.from {
        format!("{from} asked {} to do this", card.bot_name)
    } else {
        format!("{} has a plan", card.bot_name)
    };
    let review = plan_review(h, active, p, t);
    let toggle = details_toggle(h, p, t);
    if !active {
        let tile = bot_avatar(
            &BotAvatarProps::new(card.avatar.clone(), card.bot_name.clone())
                .size(BotAvatarSize::Large)
                .bot_id(plan.bot_id.clone())
                .photo_loading(PhotoLoading::Immediate),
            p,
        );
        let title_el = text("Approve this plan?").font(t.strong).color(p.text).align(Align::Center).wrap();
        let body = col()
            .w_full()
            .min_w(0.0)
            .gap(4.0)
            .child(text(plan.title.clone()).font(t.small_strong).color(p.text).align(Align::Center).wrap().mt(4.0))
            .child(review)
            .child(row().w_full().justify_center().items_center().mt(4.0).child(toggle));
        let actions = plan_actions::<H>(card.busy, p, t);
        return crate::shared_cards::ask_card(
            "plan-card",
            &eyebrow,
            tile,
            Some(eyebrow.clone()),
            title_el,
            Some(body),
            card.error.as_deref(),
            actions,
            p,
            t,
        );
    }
    let tile = bot_avatar(
        &BotAvatarProps::new(card.avatar.clone(), card.bot_name.clone())
            .size(BotAvatarSize::Small)
            .bot_id(plan.bot_id.clone())
            .photo_loading(PhotoLoading::Immediate),
        p,
    );
    let stop = Button::<H>::new("plan-stop", "Stop plan")
        .variant(Variant::Filled)
        .size(Size::Small)
        .disabled(card.busy)
        .on_press(|s: &mut H, _tx: &mut Tx| answer(s, BotPlanDecision::Stop))
        .build(p, t);
    let mut body = col().gap(4.0).child(styled(eyebrow, Step::Small, Ink::Tertiary, p, t)).child(review);
    if let Some(error) = &card.error {
        body =
            body.child(text(error.clone()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap().mt(4.0));
    }
    let mut notice = NoticeCard::new("plan-card", format!("{}’s approved plan", card.bot_name), plan.title.clone())
        .icon_tile(tile)
        .elevated(true);
    notice.body = Some(body);
    notice.actions = vec![stop, toggle];
    notice_card(notice, p, t)
}

/// The mounted view function.
pub fn plan_card<H: PlanCardHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    plan_card_with(h, &look.p, &look.t)
}
