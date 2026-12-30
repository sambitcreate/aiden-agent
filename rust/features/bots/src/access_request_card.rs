//! A Bot's request to use a folder or the whole Mac, drawn as an ask card
//! (`renderer/components/bots/access-request-card.tsx`, `docs/bot-access-requests.md`,
//! `renderer/shared/bot-access-requests.ts`): Deny and Allow once, with "Always for this folder"
//! in the menu beside Allow when the request offers it. Whole-Mac access is only ever Allow once
//! or Deny. The answers are the same as before: Deny is `not_now`, Allow once `once`, Always
//! `always`. The card and its menu are the user's alone (`live_guard_you`).

use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::text::{Ink, Step, styled};
use aiden_ui::pal::{Pal, Tone};
use aiden_ui::typo::Type;
use rune::{Align, Cx, El, HasPopup, Side, Tx, col, el, icon, row, text};

use crate::Look;
use crate::bot_avatar::{BotAvatarProps, BotAvatarSize, PhotoLoading, bot_avatar};
use crate::shared_cards::{RememberOption, ask_card, popup_menu};
use crate::sprite::DEFAULT_BOT_AVATAR;
use aiden_ui::live_guard::{LiveGuard, live_guard_you};

/// `BOT_REQUEST_ACCESS_TOOL_NAME`.
pub const BOT_REQUEST_ACCESS_TOOL_NAME: &str = "request_access";
/// `BOT_ACCESS_WHY_MAX_CHARS`.
pub const BOT_ACCESS_WHY_MAX_CHARS: usize = 400;
/// `BOT_ACCESS_PATH_MAX_BYTES`.
pub const BOT_ACCESS_PATH_MAX_BYTES: usize = 4_096;
/// `BOT_ACCESS_LABEL_MAX_CHARS`.
pub const BOT_ACCESS_LABEL_MAX_CHARS: usize = 120;
/// `BOT_ACCESS_PLACE_MAX_CHARS`.
pub const BOT_ACCESS_PLACE_MAX_CHARS: usize = 512;
/// `BOT_RUN_ACCESS_LOCATION_ID`.
pub const BOT_RUN_ACCESS_LOCATION_ID: &str = "run.access";
/// `BOT_RUN_ACCESS_LOCATION_LABEL`.
pub const BOT_RUN_ACCESS_LOCATION_LABEL: &str = "Allowed for this task";
/// `BOT_WHOLE_MAC_REQUEST`.
pub const BOT_WHOLE_MAC_REQUEST: &str = "whole_mac";

/// `BotAccessTarget`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum BotAccessTarget {
    #[default]
    Folder,
    WholeMac,
}

impl BotAccessTarget {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Folder => "folder",
            Self::WholeMac => "whole_mac",
        }
    }
}

/// `BotAccessChoice`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BotAccessChoice {
    Once,
    Always,
    NotNow,
}

impl BotAccessChoice {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Once => "once",
            Self::Always => "always",
            Self::NotNow => "not_now",
        }
    }
}

/// `BotPendingAccessRequest`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotPendingAccessRequest {
    pub bot_id: String,
    pub wait_id: String,
    pub tool_call_id: String,
    pub target: BotAccessTarget,
    pub label: String,
    pub place: Option<String>,
    pub why: String,
    pub choices: Vec<BotAccessChoice>,
    pub approval_count: Option<u32>,
}

impl BotPendingAccessRequest {
    /// A folder request with the standard three choices.
    pub fn folder(
        bot_id: impl Into<String>,
        label: impl Into<String>,
        place: impl Into<String>,
        why: impl Into<String>,
    ) -> Self {
        Self {
            bot_id: bot_id.into(),
            wait_id: "attempt-1".to_owned(),
            tool_call_id: "call-1".to_owned(),
            target: BotAccessTarget::Folder,
            label: label.into(),
            place: Some(place.into()),
            why: why.into(),
            choices: vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once],
            approval_count: None,
        }
    }
}

/// `localComputerNoun`.
pub fn local_computer_noun(platform: Option<&str>) -> &'static str {
    if platform == Some("darwin") { "Mac" } else { "computer" }
}

/// `botWholeComputerLabel`: "your whole Mac" on macOS, "your whole computer" elsewhere.
pub fn bot_whole_computer_label(platform: Option<&str>) -> String {
    format!("your whole {}", local_computer_noun(platform))
}

/// `isBotWholeComputerLabel`: clients accept both spellings.
pub fn is_bot_whole_computer_label(label: &str) -> bool {
    label == "your whole Mac" || label == "your whole computer"
}

/// `botAccessCardTitle`.
pub fn bot_access_card_title(bot_name: &str, request: &BotPendingAccessRequest) -> String {
    bot_access_card_title_on(bot_name, request, system_platform())
}

/// `botAccessCardTitle` on a named platform.
pub fn bot_access_card_title_on(bot_name: &str, request: &BotPendingAccessRequest, platform: Option<&str>) -> String {
    let label = if request.target != BotAccessTarget::WholeMac {
        request.label.clone()
    } else if is_bot_whole_computer_label(&request.label) {
        request.label.clone()
    } else {
        bot_whole_computer_label(platform)
    };
    format!("{bot_name} wants to use {label}")
}

fn system_platform() -> Option<&'static str> {
    if cfg!(target_os = "macos") { Some("darwin") } else { None }
}

/// `botAccessChoicesFor`.
pub fn bot_access_choices_for(target: BotAccessTarget, always_offered: bool) -> Vec<BotAccessChoice> {
    if target == BotAccessTarget::Folder && always_offered {
        vec![BotAccessChoice::NotNow, BotAccessChoice::Always, BotAccessChoice::Once]
    } else {
        vec![BotAccessChoice::NotNow, BotAccessChoice::Once]
    }
}

/// `parseBotAccessChoice`.
pub fn parse_bot_access_choice(value: &str) -> Option<BotAccessChoice> {
    match value {
        "once" => Some(BotAccessChoice::Once),
        "always" => Some(BotAccessChoice::Always),
        "not_now" => Some(BotAccessChoice::NotNow),
        _ => None,
    }
}

/// The "Always for this folder" remember option, when the request offers it.
pub fn access_remember_options(bot_name: &str, request: &BotPendingAccessRequest) -> Vec<RememberOption> {
    if request.choices.contains(&BotAccessChoice::Always) {
        vec![RememberOption {
            key: "always".to_owned(),
            label: "Always for this folder".to_owned(),
            hint: format!(
                "{bot_name} can use this folder from now on. Remove it in Settings → Approvals & Automation → Approvals."
            ),
        }]
    } else {
        Vec::new()
    }
}

/// What `AccessRequestCard` needs from its host.
pub trait AccessRequestCardHost {
    fn access_request(&self) -> &BotPendingAccessRequest;
    fn access_bot_name(&self) -> &str {
        "This Bot"
    }
    fn access_avatar(&self) -> crate::sprite::BotAvatar {
        DEFAULT_BOT_AVATAR
    }
    fn access_busy(&self) -> bool {
        false
    }
    fn access_menu_open(&self) -> bool {
        false
    }
    fn set_access_menu_open(&mut self, open: bool);
    fn access_answer(&mut self, choice: BotAccessChoice);
}

fn answer<H: AccessRequestCardHost + 'static>(h: &mut H, choice: BotAccessChoice) {
    h.set_access_menu_open(false);
    h.access_answer(choice);
}

fn toggle_menu<H: AccessRequestCardHost + 'static>(h: &mut H, _tx: &mut Tx) {
    if h.access_busy() {
        return;
    }
    let open = h.access_menu_open();
    h.set_access_menu_open(!open);
}

fn access_actions<H: AccessRequestCardHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let request = h.access_request();
    let bot_name = h.access_bot_name();
    let busy = h.access_busy();
    let remember = access_remember_options(bot_name, request);
    let menu_open = h.access_menu_open();
    let deny = Button::<H>::new("access-deny", "Deny")
        .variant(Variant::Filled)
        .size(Size::Large)
        .disabled(busy)
        .on_press(|s: &mut H, _tx: &mut Tx| answer(s, BotAccessChoice::NotNow))
        .build(p, t)
        .press_on_return();
    let mut out =
        row().key("access-actions").flex_wrap().gap(8.0).mt(14.0).child(el().grow(1.0).min_w(96.0).child(deny));
    if request.choices.contains(&BotAccessChoice::Once) {
        let allow = Button::<H>::new("access-allow-once", "Allow once")
            .variant(Variant::Accent)
            .size(Size::Large)
            .disabled(busy)
            .on_press(|s: &mut H, _tx: &mut Tx| answer(s, BotAccessChoice::Once))
            .build(p, t)
            .press_on_return();
        let mut group = row().items_center().gap(0.0).grow(1.0).min_w(96.0).child(allow);
        if !remember.is_empty() {
            let more = Button::<H>::new("access-more", "More ways to allow")
                .variant(Variant::Accent)
                .size(Size::Large)
                .icon_only()
                .icon(&lucide::CHEVRON_DOWN)
                .aria_label("More ways to allow")
                .expanded(menu_open)
                .disabled(busy)
                .on_press(toggle_menu::<H>)
                .build(p, t)
                .has_popup(HasPopup::Menu)
                .press_on_return();
            group = group.child(more);
        }
        out = out.child(group);
    }
    if menu_open && !remember.is_empty() {
        // The menu floats outside the card, so it carries the "you" Live guard itself.
        let mut menu = popup_menu(
            col().key("access-menu").role("menu").label("More ways to allow").w(320.0).gap(2.0),
            "access-more",
            Side::Top,
            Align::End,
            p,
            |s: &mut H| s.set_access_menu_open(false),
        )
        .data(LiveGuard("you"));
        for option in &remember {
            let label = option.label.clone();
            let mut item = Button::<H>::new(format!("access-remember-{}", option.key), label.clone())
                .variant(Variant::Transparent)
                .size(Size::Small)
                .aria_label(label.clone())
                .disabled(busy)
                .on_press(move |s: &mut H, _tx: &mut Tx| answer(s, BotAccessChoice::Always))
                .build(p, t);
            item.set_role("menuitem");
            menu = menu
                .child(
                    col()
                        .key(format!("access-remember-option-{}", option.key))
                        .gap(1.0)
                        .child(item)
                        .child(styled(option.hint.clone(), Step::Small, Ink::Tertiary, p, t).wrap()),
                )
                .data(LiveGuard("you"));
        }
        out = out.child(live_guard_you(menu));
    }
    out
}

/// The `AccessRequestCard` view: an ask card with the Bot's avatar, title, place/why/count and
/// Deny / Allow once / Always.
pub fn access_request_card_with<H: AccessRequestCardHost + 'static>(h: &H, p: &Pal, t: &Type) -> El {
    let request = h.access_request();
    let bot_name = h.access_bot_name();
    let avatar = h.access_avatar();
    let glyph = match request.target {
        BotAccessTarget::Folder => &lucide::FOLDER_OPEN,
        BotAccessTarget::WholeMac => &lucide::LAPTOP,
    };
    let title = bot_access_card_title_on(bot_name, request, system_platform());
    let tile = bot_avatar(
        &BotAvatarProps::new(avatar, bot_name)
            .size(BotAvatarSize::Large)
            .bot_id(request.bot_id.clone())
            .photo_loading(PhotoLoading::Immediate),
        p,
    );
    let title_el = row()
        .key("access-title")
        .max_w(448.0)
        .items_center()
        .justify_center()
        .gap(6.0)
        .child(el().a11y_hidden().shrink().child(icon(glyph, 16.0).color(p.text3)))
        .child(text(title.clone()).font(t.strong).color(p.text).wrap());
    let mut body = col().key("access-body").mt(10.0).items_center().gap(2.0);
    if request.target == BotAccessTarget::Folder
        && let Some(place) = &request.place
    {
        body = body.child(styled(place.clone(), Step::Small, Ink::Tertiary, p, t).align(rune::Align::Center));
    }
    body = body.child(styled(request.why.clone(), Step::Small, Ink::Secondary, p, t).wrap().align(rune::Align::Center));
    if request.target == BotAccessTarget::Folder
        && let Some(count) = request.approval_count
    {
        body = body.child(
            styled(
                format!("You’ve allowed this folder {count} times in the last 2 weeks."),
                Step::Small,
                Ink::Tertiary,
                p,
                t,
            )
            .mt(4.0)
            .align(rune::Align::Center),
        );
    }
    let actions = live_guard_you(access_actions::<H>(h, p, t));
    let card = ask_card("access-request-card", &title, tile, None, title_el, Some(body), None, actions, p, t);
    live_guard_you(card)
}

/// The mounted view function.
pub fn access_request_card<H: AccessRequestCardHost + 'static>(h: &H, cx: &mut Cx<H>) -> El {
    let look = Look::fallback(cx.system_dark());
    access_request_card_with(h, &look.p, &look.t)
}

/// A helper rendering one answer line (used by callers that collapse an answered request).
pub fn bot_access_choice_tone(choice: BotAccessChoice) -> Tone {
    match choice {
        BotAccessChoice::Once => Tone::Accent,
        BotAccessChoice::Always => Tone::Green,
        BotAccessChoice::NotNow => Tone::Red,
    }
}
