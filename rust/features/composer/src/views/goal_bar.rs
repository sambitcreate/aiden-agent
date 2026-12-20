//! Keep-going goal bar and goal proposal card (`renderer/components/goal-bar.tsx`): what the goal
//! is, where it stands and the person's actions. Status lives in the icon's soft fill, never in a
//! border; actions are the shared squircle Button.

use aiden_goals::{GoalBarAction, GoalBarIcon, GoalBarTone, GoalProposalView, GoalView, goal_bar_view};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{Color, El, LiveRegion, col, icon, row, text};

/// `TONE_CLASS`: the icon badge's soft fill and ink.
fn tone_colors(tone: GoalBarTone, p: &Pal) -> (Color, Color) {
    match tone {
        GoalBarTone::Neutral => (p.control, p.text2),
        GoalBarTone::Warning => {
            let s = p.status(Tone::Warning);
            (s.surface, s.ink)
        }
        GoalBarTone::Green => {
            let s = p.status(Tone::Green);
            (s.surface, s.ink)
        }
    }
}

/// `grid size-7 shrink-0 place-items-center rounded-full [&_svg]:size-3.5`.
fn badge(glyph: &'static rune::Icon, tone: GoalBarTone, p: &Pal) -> El {
    let (fill, ink) = tone_colors(tone, p);
    row()
        .w(28.0)
        .h(28.0)
        .items_center()
        .justify_center()
        .radius(RADII.pill)
        .fill(fill)
        .child(icon(glyph, 14.0).color(ink).a11y_hidden())
}

/// `GoalBar`: `section.flex.min-w-0.items-center.gap-2.5.rounded-card.bg-well.px-3.py-2`.
pub fn goal_bar_el<H: 'static>(
    goal: &GoalView,
    pending: Option<GoalBarAction>,
    on_action: impl Fn(&mut H, GoalBarAction) + Clone + 'static,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let view = goal_bar_view(goal);
    let glyph = match view.icon {
        GoalBarIcon::Working => &lucide::REPEAT,
        GoalBarIcon::Paused => &lucide::PAUSE,
        GoalBarIcon::NeedsYou => &lucide::CIRCLE_ALERT,
        GoalBarIcon::Done => &lucide::CIRCLE_CHECK,
    };
    // One change at a time: a Clear can't race the Pause still on its way.
    let disabled = pending.is_some();

    let mut actions_row = row().key("goal-bar-actions").items_center().gap(4.0);
    for action in &view.actions {
        let act = *action;
        let variant = if view.primary == Some(act) { Variant::Filled } else { Variant::Transparent };
        let label = act.label();
        let cb = on_action.clone();
        let btn = Button::<H>::new(format!("goal-bar-action-{act:?}").to_lowercase(), label)
            .variant(variant)
            .size(Size::Small)
            .reduced(reduced)
            .disabled(disabled)
            .on_press(move |h: &mut H, _| cb(h, act))
            .build(p, t);
        actions_row = actions_row.child(btn);
    }

    row()
        .key("goal-bar")
        .role("group")
        .label(format!("Goal: {}", goal.objective))
        .w_full()
        .min_w(0.0)
        .items_center()
        .gap(10.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(badge(glyph, view.tone, p))
        .child(
            col()
                .grow(1.0)
                .min_w(0.0)
                .live_region(LiveRegion::Polite)
                .child(text(view.title).font(t.small_strong).color(p.text).truncate())
                .child({
                    let detail = text(view.detail.clone()).font(t.small).color(p.text2).truncate();
                    if view.detail.len() > 60 { detail.help(view.detail) } else { detail }
                }),
        )
        .child(actions_row)
}

/// `GoalProposalCard`: "Keep going until: …" with Start and Not now; the objective wraps, never
/// clips, so every character Start would send is shown.
pub fn goal_proposal_card_el<H: 'static>(
    proposal: &GoalProposalView,
    pending: bool,
    on_start: impl Fn(&mut H) + 'static,
    on_dismiss: impl Fn(&mut H) + 'static,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let start_btn = Button::<H>::new("goal-proposal-start", "Start")
        .variant(Variant::Filled)
        .size(Size::Small)
        .reduced(reduced)
        .disabled(pending)
        .on_press(move |h: &mut H, _| on_start(h))
        .build(p, t);
    let dismiss_btn = Button::<H>::new("goal-proposal-dismiss", "Not now")
        .variant(Variant::Transparent)
        .size(Size::Small)
        .reduced(reduced)
        .disabled(pending)
        .on_press(move |h: &mut H, _| on_dismiss(h))
        .build(p, t);

    row()
        .key("goal-proposal-card")
        .role("group")
        .label(format!("Suggested goal: {}", proposal.objective))
        .w_full()
        .min_w(0.0)
        .items_start()
        .gap(10.0)
        .px(12.0)
        .py(8.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(badge(&lucide::REPEAT, GoalBarTone::Neutral, p))
        .child(
            col().grow(1.0).min_w(0.0).child(text("Keep going until:").font(t.small_strong).color(p.text)).child(
                text(proposal.objective.clone()).key("goal-proposal-objective").font(t.small).color(p.text2).wrap(),
            ),
        )
        .child(row().key("goal-proposal-actions").items_center().gap(4.0).child(start_btn).child(dismiss_btn))
}
