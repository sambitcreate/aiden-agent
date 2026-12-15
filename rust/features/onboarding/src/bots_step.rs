//! First-Bot step on onboarding's final screen (`renderer/components/onboarding-bots-step.tsx`).
//!
//! Onboarding makes the first Bot silently ("Chief"), shows what a Bot is and its Full-access
//! terms without accepting them yet, and accepts + introduces it only when the person presses
//! "Start using Aiden". A prior review-first choice stands and suppresses the greeting.

use aiden_settings_core::onboarding::SatisfiedStep;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use rune::{El, Tx, col, el, row, text};

use crate::Look;
use crate::host::OnboardingHost;

/// Element keys for the first-Bot card on the final onboarding step.
pub const FIRST_BOT_SECTION_KEY: &str = "onboarding-first-bot";
pub const FIRST_BOT_RETRY_KEY: &str = "onboarding-first-bot-retry";
pub const FIRST_BOT_STATUS_KEY: &str = "onboarding-first-bot-status";

/// How the first Bot may act once setup finishes (`FirstBotAccess` in `onboarding-bots-step.tsx`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FirstBotAccess {
    /// Full access, accepted when the person presses Start using Aiden (or already accepted).
    Full,
    /// The person chose earlier to review access first, which stands.
    ReviewFirst,
    /// The notice couldn't be read, so the card says both and main decides when Start is pressed.
    Unknown,
}

/// Summary of the first Bot returned by `bots:createFirst`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstBotSummary {
    pub id: String,
    pub name: String,
}

/// Snapshot of `bots:getAccessNotice` / `bots:acceptFirstBotAccess`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FirstBotNotice {
    pub requires_acknowledgement: bool,
    pub accepted_decision: Option<String>,
}

/// Lifecycle state of the first-Bot card (`FirstBotState`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FirstBotState {
    #[default]
    Idle,
    Making,
    Ready {
        bot: FirstBotSummary,
        access: FirstBotAccess,
    },
    Failed,
}

/// Derives `FirstBotAccess` from the access notice read during first-Bot creation.
#[must_use]
pub fn access_from_notice(notice: Option<&FirstBotNotice>) -> FirstBotAccess {
    match notice {
        None => FirstBotAccess::Unknown,
        Some(n) if !n.requires_acknowledgement && n.accepted_decision.as_deref() == Some("customize_first") => {
            FirstBotAccess::ReviewFirst
        }
        Some(_) => FirstBotAccess::Full,
    }
}

/// Runs `bots:createFirst` and `bots:getAccessNotice` (an unreadable notice never fails the step),
/// records `app:setOnboardingProgress("bots")`, and updates `OnboardingUi::first_bot`.
pub fn make_first_bot<H: OnboardingHost>(host: &mut H) {
    {
        let ui = host.onboarding_ui_mut();
        ui.first_bot = FirstBotState::Making;
        ui.creating_bot = true;
    }
    let created = host.create_first_bot();
    let notice = host.first_bot_access_notice().ok();
    match created {
        Ok(bot) => {
            let access = access_from_notice(notice.as_ref());
            let bot_id = bot.id.clone();
            {
                let ui = host.onboarding_ui_mut();
                ui.first_bot = FirstBotState::Ready { bot, access };
                ui.started_bot_id = Some(bot_id);
                ui.first_bot_access = Some(access);
                ui.creating_bot = false;
            }
            if let Err(err) = host.set_onboarding_progress(SatisfiedStep::Bots, None) {
                let msg = if err.trim().is_empty() { "Couldn’t save the Bot setup step." } else { &err };
                host.toast_error(msg, None);
            }
        }
        Err(_) => {
            let ui = host.onboarding_ui_mut();
            ui.first_bot = FirstBotState::Failed;
            ui.creating_bot = false;
        }
    }
}

/// Start using Aiden, pressed: the person accepts the first Bot's Full access, and the Bot then
/// introduces itself. A choice to review access first is left as it is, and that Bot doesn't
/// introduce itself until its access is set.
pub fn accept_first_bot_access<H: OnboardingHost>(host: &mut H, bot_id: &str, access: FirstBotAccess) {
    if access == FirstBotAccess::ReviewFirst {
        return;
    }
    match host.accept_first_bot_access_decision("continue_full") {
        Ok(notice) => {
            if notice.requires_acknowledgement || notice.accepted_decision.as_deref() != Some("continue_full") {
                return;
            }
            if let Err(err) = host.introduce_bot(bot_id) {
                let msg = if err.trim().is_empty() { "Your Bot couldn’t start yet." } else { &err };
                host.toast_error(msg, None);
            }
        }
        Err(err) => {
            let msg = if err.trim().is_empty() { "Your Bot couldn’t start yet." } else { &err };
            host.toast_error(msg, None);
        }
    }
}

/// Renders `<OnboardingBotsStep />` (`<section aria-label="Your first Bot">`).
pub fn view<H: OnboardingHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let state = &host.onboarding_ui().first_bot;

    let avatar = match state {
        FirstBotState::Ready { bot, .. } => {
            let initial = bot.name.chars().next().unwrap_or('B').to_uppercase().to_string();
            el().size(36.0, 36.0)
                .radius(RADII.card)
                .fill(p.fill_accent.rest)
                .items_center()
                .justify_center()
                .a11y_hidden()
                .child(text(initial).font(t.small_strong).color(p.fill_accent.foreground))
        }
        FirstBotState::Idle | FirstBotState::Making | FirstBotState::Failed => {
            el().size(36.0, 36.0).radius(RADII.card).fill(p.control).a11y_hidden()
        }
    };

    let status_text = match state {
        FirstBotState::Ready { bot, .. } => format!("{} is ready", bot.name),
        FirstBotState::Failed => "Your first Bot isn’t ready yet".to_owned(),
        FirstBotState::Idle | FirstBotState::Making => "Making your first Bot…".to_owned(),
    };

    let intro_text = match state {
        FirstBotState::Ready { .. } => {
            "A Bot is a helper with its own chat, memory and routines. Its chat opens when you finish, and it will ask what you’d like help with."
        }
        FirstBotState::Idle | FirstBotState::Making | FirstBotState::Failed => {
            "A Bot is a helper with its own chat, memory and routines."
        }
    };

    let mut body = col()
        .min_w(0.0)
        .grow(1.0)
        .child(text(status_text).key(FIRST_BOT_STATUS_KEY).role("status").font(t.small_strong).color(p.text))
        .child(text(intro_text).font(t.small).color(p.text2).mt(2.0).wrap());

    if let FirstBotState::Ready { bot, access } = state {
        let name = &bot.name;
        let access_copy = match access {
            FirstBotAccess::Full => format!(
                "{name} gets Full access: it can use your files, apps and the web as you can, and still asks before anything risky. Starting accepts this; you can narrow it any time in {name}’s Settings tab."
            ),
            FirstBotAccess::Unknown => format!(
                "Unless you chose to review a Bot’s access first, {name} gets Full access: it can use your files, apps and the web as you can, and still asks before anything risky. Starting accepts this; you can narrow it any time in {name}’s Settings tab."
            ),
            FirstBotAccess::ReviewFirst => {
                format!(
                    "You chose to review a Bot’s access first, so {name} waits until you set it in its Settings tab."
                )
            }
        };
        body = body.child(text(access_copy).font(t.small).color(p.text2).mt(6.0).wrap());
    }

    if matches!(state, FirstBotState::Failed) {
        body = body.child(
            row().mt(8.0).child(
                Button::new(FIRST_BOT_RETRY_KEY, "Try again")
                    .size(Size::Small)
                    .variant(Variant::Filled)
                    .on_press(|s: &mut H, _tx: &mut Tx| make_first_bot(s))
                    .build(p, t),
            ),
        );
    }

    let mut section = row()
        .key(FIRST_BOT_SECTION_KEY)
        .role("region")
        .label("Your first Bot")
        .mt(16.0)
        .items_start()
        .gap(12.0)
        .radius(RADII.card)
        .fill(p.well)
        .px(16.0)
        .py(12.0)
        .child(avatar)
        .child(body);

    if matches!(state, FirstBotState::Idle) {
        section = section.on_mount(|s: &mut H, _tx: &mut Tx| {
            if matches!(s.onboarding_ui().first_bot, FirstBotState::Idle) {
                make_first_bot(s);
            }
        });
    }

    section
}
