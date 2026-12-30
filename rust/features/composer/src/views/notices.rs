//! Docked notices: the spending limit notice (D18) and the ask-user-question countdown and
//! expiry notices.

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, LiveRegion, col, el, icon, row, text};

use super::sr_only;
use crate::format::{SpendingCopy, spending_copy};
use crate::{ComposerHost, ExpiryState, SpendingStatus};

/// `SpendingLimitNotice`: nothing under the limit, one quiet line nearing it, an alert with
/// "Change limits" and "Allow $X more" once reached.
pub fn spending_notice<H: ComposerHost + 'static>(status: &SpendingStatus, allowing: bool, p: &Pal, t: &Type) -> El {
    match spending_copy(status) {
        None => el(),
        Some(SpendingCopy::Nearing(line)) => row()
            .key("spending-notice")
            .items_center()
            .gap(6.0)
            .px(4.0)
            .child(icon(&lucide::CIRCLE_DOLLAR_SIGN, 14.0).color(p.status(Tone::Warning).ink))
            .child(text(line).font(t.small).color(p.text2).wrap()),
        // `BotNoticeCard` (`bot-notice-card.tsx`): `rounded-card p-3 bg-well`, a `size-8` round
        // warning tile, the `small-strong` title over `mt-0.5 text-small text-secondary`, then the
        // actions `mt-2.5 flex flex-wrap justify-end gap-2`.
        Some(SpendingCopy::Reached { title, body, allow }) => col()
            .key("spending-notice")
            .role("alert")
            .label("Spending limit reached")
            .w_full()
            .min_w(0.0)
            .padding(12.0)
            .radius(aiden_theme::generated::RADII.card)
            .fill(p.well)
            .child(
                row()
                    .items_start()
                    .gap(10.0)
                    .min_w(0.0)
                    .child(
                        row()
                            .w(32.0)
                            .h(32.0)
                            .items_center()
                            .justify_center()
                            .circle_fill(p.status(Tone::Warning).surface)
                            .child(icon(&lucide::CIRCLE_DOLLAR_SIGN, 16.0).color(p.status(Tone::Warning).ink)),
                    )
                    .child(
                        col()
                            .grow(1.0)
                            .min_w(0.0)
                            .pt(4.0)
                            .child(text(title).font(t.small_strong).color(p.text).wrap())
                            .child(text(body).font(t.small).color(p.text2).wrap().mt(2.0)),
                    ),
            )
            .child(
                row()
                    .flex_wrap()
                    .items_center()
                    .justify_end()
                    .gap(8.0)
                    .mt(10.0)
                    .child(
                        Button::<H>::new("spending-change-limits", "Change limits")
                            .variant(Variant::Transparent)
                            .size(Size::Small)
                            .on_press(|h: &mut H, _| h.open_spending_settings())
                            .build(p, t),
                    )
                    .child(
                        Button::<H>::new("spending-allow-more", allow)
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .disabled(allowing)
                            .on_press(|h: &mut H, _| {
                                if !h.composer().spending_allowing {
                                    h.composer_mut().spending_allowing = true;
                                    h.allow_more_spending();
                                }
                            })
                            .build(p, t),
                    ),
            ),
    }
}

/// The "Compact first?" offer: returning to a large chat whose prompt cache expired, while the
/// model writes the summaries (`composer.tsx`, `expiredCacheReturn.offer`).
pub fn expired_cache_offer<H: ComposerHost + 'static>(tokens: f64, p: &Pal, t: &Type) -> El {
    let tokens = aiden_composer_core::context_pressure::format_context_token_count(tokens);
    row()
        .key("composer-expired-cache-offer")
        .flex_wrap()
        .items_center()
        .justify_between()
        .gap(8.0)
        .px(6.0)
        .pb(4.0)
        .child(
            text(format!("The prompt cache expired, so the next message resends ~{tokens} tokens."))
                .font(t.small)
                .color(p.text3)
                .wrap()
                .min_w(0.0)
                .shrink(),
        )
        .child(
            row()
                .items_center()
                .gap(4.0)
                .child(
                    Button::<H>::new("composer-compact-first", "Compact first?")
                        .variant(Variant::Muted)
                        .size(Size::Small)
                        .on_press(|h: &mut H, _| h.accept_expired_cache_offer())
                        .build(p, t),
                )
                .child(
                    Button::<H>::new("composer-dismiss-compaction-offer", "Dismiss compaction suggestion")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .icon(&lucide::X)
                        .icon_only()
                        .on_press(|h: &mut H, _| h.dismiss_expired_cache_offer())
                        .build(p, t),
                ),
        )
}

trait CircleFill {
    fn circle_fill(self, c: rune::Color) -> Self;
}
impl CircleFill for El {
    fn circle_fill(self, c: rune::Color) -> Self {
        use aiden_ui::ShapeExt;
        self.circle().fill(c)
    }
}

fn format_remaining(ms: i64) -> String {
    let seconds = (ms.max(0) + 999) / 1000;
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

/// `AskUserQuestionCountdown`: a quiet "continues on its own in M:SS" line; the status region
/// speaks only in the last 30 seconds; nothing once expired.
pub fn ask_user_question_countdown(ms_left: i64, p: &Pal, t: &Type) -> El {
    if ms_left <= 0 {
        return el();
    }
    let announce = ms_left <= 30_000;
    row()
        .key("ask-user-question-countdown")
        .justify_end()
        .w_full()
        .pb(4.0)
        .child(
            row().items_center().gap(6.0).child(icon(&lucide::CLOCK, 14.0).color(p.text3)).child(
                text(format!("Aiden continues on its own in {}", format_remaining(ms_left)))
                    .a11y_hidden()
                    .font(t.small.features(aiden_ui::typo::TABULAR))
                    .color(p.text3),
            ),
        )
        .child(
            sr_only(text(if announce {
                "Less than 30 seconds left to answer before Aiden continues on its own."
            } else {
                ""
            }))
            .key("ask-user-question-countdown-status")
            .role("status")
            .live_region(LiveRegion::Polite),
        )
}

/// What the expiry notice shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpiryNotice {
    /// The state.
    pub state: ExpiryState,
    /// A response is streaming, so the follow-up queues.
    pub queued: bool,
    /// The follow-up is being sent.
    pub sending: bool,
}

/// `AskUserQuestionExpiryNotice`.
pub fn expiry_notice<H: ComposerHost + 'static>(notice: ExpiryNotice, p: &Pal, t: &Type) -> El {
    let (label, body, glyph) = match notice.state {
        ExpiryState::Expired => (
            "Question expired",
            "This question expired, so Aiden continued with its best judgement. You can still answer, and Aiden will offer to send it as a follow-up message.".to_owned(),
            &lucide::CLOCK,
        ),
        ExpiryState::Restarted => (
            "Question from before a restart",
            "Aiden closed while asking this. Your answers go as a new message, and Aiden picks up from there.".to_owned(),
            &lucide::ROTATE_CCW,
        ),
        ExpiryState::LateAnswer => (
            "Late answer",
            format!(
                "Your answer arrived after the question expired. Send it as a follow-up so Aiden can adjust{}.",
                if notice.queued { " once the current response finishes" } else { "" }
            ),
            &lucide::CLOCK,
        ),
    };
    let mut card = col()
        .key("ask-user-question-expiry")
        .role("status")
        .label(label)
        .gap(4.0)
        .padding(12.0)
        .radius(aiden_theme::generated::RADII.card)
        .fill(p.well)
        .child(
            row()
                .items_start()
                .gap(8.0)
                .child(icon(glyph, 14.0).color(p.text2))
                .child(text(body).font(t.small).color(p.text2).wrap()),
        );
    if notice.state == ExpiryState::LateAnswer {
        let send = if notice.sending {
            "Sending…"
        } else if notice.queued {
            "Queue follow-up"
        } else {
            "Send as follow-up"
        };
        card = card.child(
            row()
                .justify_end()
                .gap(6.0)
                .mt(4.0)
                .child(
                    Button::<H>::new("late-answer-discard", "Discard")
                        .variant(Variant::Transparent)
                        .size(Size::Small)
                        .disabled(notice.sending)
                        .on_press(|h: &mut H, _| h.late_answer(false))
                        .build(p, t),
                )
                .child(
                    Button::<H>::new("late-answer-send", send)
                        .variant(Variant::Accent)
                        .size(Size::Small)
                        .disabled(notice.sending)
                        .on_press(|h: &mut H, _| h.late_answer(true))
                        .build(p, t),
                ),
        );
    }
    card
}

/// Priority-ordered `BannerStack` above the composer (`environment` → `status` → `attention`).
pub(crate) fn composer_banner_stack<H: ComposerHost + 'static>(
    host: &H,
    m: &aiden_ui::Motion,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    use aiden_ui::components::banner_stack::{BannerGroup, BannerSlot, BannerStack};
    let snap = host.snapshot();
    let state = host.composer();
    let mut stack =
        BannerStack::new("composer-banner-stack").exclusive_prompt(snap.question.is_some()).reduced_motion(m.reduced);
    for slot in host.extra_banner_slots(p, t) {
        stack = stack.slot(slot);
    }
    if let Some(spending) = &snap.spending {
        stack = stack.slot(
            BannerSlot::custom(
                "spending",
                BannerGroup::Environment,
                spending_notice::<H>(spending, state.spending_allowing, p, t),
            )
            .keep_during_exclusive_prompt(),
        );
    }
    if snap.todo.is_some() {
        stack = stack.slot(
            BannerSlot::custom(
                "todo",
                BannerGroup::Status,
                super::todo::todo_panel::<H>(
                    snap.todo.as_ref(),
                    state.todo_open,
                    snap.is_generating || snap.has_active_subagents,
                    m,
                    p,
                    t,
                ),
            )
            .keep_during_exclusive_prompt(),
        );
    }
    if let Some(expiry) = snap.expiry {
        let mut slot = BannerSlot::custom(
            "expiry",
            BannerGroup::Status,
            expiry_notice::<H>(
                ExpiryNotice { state: expiry, queued: snap.is_generating, sending: state.late_sending },
                p,
                t,
            ),
        );
        if expiry != crate::ExpiryState::LateAnswer {
            slot = slot.keep_during_exclusive_prompt();
        }
        stack = stack.slot(slot);
    }
    if snap.question.is_some() {
        stack = stack.slot(
            BannerSlot::custom(
                "countdown",
                BannerGroup::Status,
                ask_user_question_countdown(snap.question_ms_left.unwrap_or(0), p, t),
            )
            .keep_during_exclusive_prompt(),
        );
    }
    if let Some(card) = host.slot(crate::ComposerSlot::ApprovalCard, p, t) {
        stack = stack.slot(BannerSlot::custom("approval", BannerGroup::Attention, card));
    }
    stack.build(p, t)
}
