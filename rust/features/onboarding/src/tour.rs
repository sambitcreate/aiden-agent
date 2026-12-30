//! Step 3 (`Project & Safety`): the starter chat's project folder and its approvals.

use aiden_settings_core::copy::local_computer_noun;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::focus::FocusExt;
use aiden_ui::pal::Tone;
use aiden_ui::shape::ShapeExt;
use rune::{El, Key, KeyEvent, Tx, col, el, icon, row, text};

use crate::Look;
use crate::host::{BotAccessDisclosure, OnboardingHost, StarterWorkspaceSafetyChoice};
use crate::machine::{self, Step};
use crate::view::{
    BOT_ACCESS_DISCLOSURE_KEY, FOLDER_CHOOSE_KEY, FOLDER_CLEAR_KEY, NEVER_ASK_WARNING_KEY, SAFETY_GROUP_KEY, copy,
    radio_nav_delta, step_heading,
};

/// The approval choices, in the order they are shown (`starterSafetyOptions`).
const SAFETY_CHOICES: [(StarterWorkspaceSafetyChoice, &str); 4] = [
    (StarterWorkspaceSafetyChoice::Auto, "Auto"),
    (StarterWorkspaceSafetyChoice::Ask, "Ask"),
    (StarterWorkspaceSafetyChoice::Never, "Never ask"),
    (StarterWorkspaceSafetyChoice::ChatOnly, "Chat only"),
];

fn safety_card_key(choice: StarterWorkspaceSafetyChoice) -> String {
    format!("{SAFETY_GROUP_KEY}-{}", choice.as_str())
}

/// One approval choice: onboarding draws its own card, smaller than `RadioChoiceCard`
/// (`onboarding-flow.tsx`, "Starter workspace approvals").
fn safety_card<H: OnboardingHost + 'static>(
    index: usize,
    chosen: StarterWorkspaceSafetyChoice,
    saving: bool,
    computer: &str,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let (choice, title) = SAFETY_CHOICES[index];
    let checked = choice == chosen;
    let recommended = choice == StarterWorkspaceSafetyChoice::Auto;
    let description = copy::starter_approval_help(choice, computer);
    let name =
        if recommended { format!("{title} Recommended {description}") } else { format!("{title} {description}") };
    let mut dot = el().size(16.0, 16.0).circle().mt(2.0).items_center().justify_center().a11y_hidden();
    dot = if checked {
        dot.fill(p.fill_accent.rest).child(el().size(6.0, 6.0).circle().fill(p.fill_accent.foreground))
    } else {
        dot.fill(p.popover).border(1.0, p.border_field)
    };
    let mut title_row = row().flex_wrap().items_center().gap(8.0).child(text(title).font(t.small_strong).color(p.text));
    if recommended {
        title_row = title_row.child(badge("Recommended", BadgeColor::Gray, false, p, t));
    }
    let card = row()
        .key(safety_card_key(choice))
        .role("radio")
        .label(name)
        .checked(checked)
        .w_full()
        .items_start()
        .gap(12.0)
        .radius(RADII.control)
        .px(14.0)
        .py(12.0)
        .fill(if checked { p.control } else { p.well })
        .child(dot)
        .child(
            col()
                .min_w(0.0)
                .grow(1.0)
                .child(title_row)
                .child(text(description).font(t.small.lh(20.0)).color(p.text2).mt(2.0).wrap()),
        );
    if saving {
        return card.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    card.focusable(true)
        .tab_index(if checked { 0 } else { -1 })
        .focus_default(p)
        .hover_fill(p.control)
        .on_press(move |s: &mut H| machine::set_safety_choice(s, choice))
        .on_key(move |s: &mut H, ev: &KeyEvent, tx: &mut Tx| {
            let last = SAFETY_CHOICES.len() - 1;
            let target = match ev.key {
                Key::Home => Some(0),
                Key::End => Some(last),
                _ => radio_nav_delta(ev).map(|d| (index as isize + d).rem_euclid(last as isize + 1) as usize),
            };
            let Some((next, _)) = target.map(|target| SAFETY_CHOICES[target]) else { return false };
            machine::set_safety_choice(s, next);
            tx.focus(safety_card_key(next), true);
            true
        })
}

pub(crate) fn tour_step<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let ui = host.onboarding_ui();
    let computer = local_computer_noun(host.platform());
    let mut step = col().key("onboarding-step-tour").w_full().min_w(0.0).gap(20.0);
    step = step.child(step_heading(Step::Tour, copy::TOUR_TITLE, Some(copy::TOUR_BODY), look));

    if ui.provider_skipped {
        step = step.child(
            col()
                .role("status")
                .radius(RADII.card)
                .fill(p.well)
                .px(14.0)
                .py(10.0)
                .child(text(copy::SKIPPED_BODY).font(t.small).color(p.text2).wrap()),
        );
    }

    // Project folder (optional) — `#1047` verbatim copy & button order (`Change…` muted before `Clear` transparent).
    let folder_meta = match &ui.picked_workspace {
        Some(ws) => col()
            .min_w(0.0)
            .grow(1.0)
            .gap(2.0)
            .child(text(ws.name.clone()).font(t.small_strong).color(p.text).truncate())
            .child(text(ws.folder_path.clone().unwrap_or_default()).font(t.small).color(p.text3).truncate()),
        None => col().min_w(0.0).grow(1.0).child(text(copy::FOLDER_NONE).font(t.small).color(p.text2).wrap()),
    };
    let mut folder_actions = row().items_center().gap(6.0);
    folder_actions = folder_actions.child(
        Button::new(
            FOLDER_CHOOSE_KEY,
            if ui.picked_workspace.is_some() { copy::FOLDER_CHANGE } else { copy::FOLDER_CHOOSE },
        )
        .variant(Variant::Muted)
        .size(Size::Small)
        .disabled(ui.saving || ui.picking_folder)
        .on_press(|s: &mut H, tx: &mut Tx| s.pick_onboarding_folder(tx))
        .build(p, t),
    );
    if ui.picked_workspace.is_some() {
        folder_actions = folder_actions.child(
            Button::new(FOLDER_CLEAR_KEY, copy::FOLDER_CLEAR)
                .variant(Variant::Transparent)
                .size(Size::Small)
                .disabled(ui.saving || ui.picking_folder)
                .on_press(|s: &mut H, _tx: &mut Tx| machine::clear_picked_workspace(s))
                .build(p, t),
        );
    }
    let folder_section =
        col().w_full().gap(6.0).child(text(copy::FOLDER_SECTION).font(t.small_strong).color(p.text)).child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(12.0)
                .radius(RADII.card)
                .fill(p.well)
                .px(14.0)
                .py(12.0)
                .child(
                    row()
                        .min_w(0.0)
                        .grow(1.0)
                        .items_center()
                        .gap(10.0)
                        .child(icon(&aiden_icons::lucide::FOLDER_OPEN, 18.0).color(p.text2).a11y_hidden())
                        .child(folder_meta),
                )
                .child(folder_actions),
        );
    step = step.child(folder_section);

    // Starter workspace approvals (`disabled` while saving — m10).
    let effective = machine::effective_safety_choice(host);
    let mut safety_group = col().key(SAFETY_GROUP_KEY).role("radiogroup").label(copy::SAFETY_SECTION).w_full().gap(8.0);
    for index in 0..SAFETY_CHOICES.len() {
        safety_group = safety_group.child(safety_card::<H>(index, effective, ui.saving, computer, look));
    }
    let mut safety_section = col()
        .w_full()
        .gap(8.0)
        .child(text(copy::SAFETY_SECTION).font(t.small_strong).color(p.text))
        .child(safety_group);

    if effective == StarterWorkspaceSafetyChoice::Never {
        let warn = p.status(Tone::Warning);
        safety_section = safety_section.child(
            row()
                .key(NEVER_ASK_WARNING_KEY)
                .role("note")
                .w_full()
                .items_start()
                .gap(10.0)
                .radius(RADII.card)
                .fill(warn.surface)
                .px(14.0)
                .py(10.0)
                .child(icon(&aiden_icons::lucide::SHIELD_ALERT, 16.0).color(warn.ink).mt(2.0).a11y_hidden())
                .child(text(copy::never_ask_warning(computer)).font(t.small.lh(20.0)).color(warn.ink).wrap()),
        );
    }

    if ui.first_bot_shown {
        safety_section = safety_section.child(crate::bots_step::view(host, look));
    } else if let Some(disclosure) = ui.bot_access_disclosure {
        // B-43: never claim Full access when notice is unread/failed (`Unknown`) or `ReviewFirst`.
        let disclosure_text = match disclosure {
            BotAccessDisclosure::Full => copy::BOT_FULL_ACCESS_DISCLOSURE,
            BotAccessDisclosure::ReviewFirst => machine::copy::BOT_REVIEW_FIRST_KEPT,
            BotAccessDisclosure::Unknown => copy::BOT_UNKNOWN_ACCESS_DISCLOSURE,
        };
        safety_section = safety_section
            .child(text(disclosure_text).key(BOT_ACCESS_DISCLOSURE_KEY).font(t.small.lh(20.0)).color(p.text3).wrap());
    }

    step.child(safety_section)
}
