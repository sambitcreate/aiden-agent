//! The open Bot's face in its chat: beside its name, acting out what it does now, and on the cards
//! that wait for the person (`BotAvatar` in `renderer/main/bots/bot-chat-header.tsx`).

use std::rc::Rc;

use aiden_feature_bots::bot_avatar::{BotAvatarProps, BotAvatarSize, PhotoLoading, bot_avatar};
use aiden_feature_bots::sprite::{BotAvatar, BotAvatarState};
use aiden_feature_bots_pages::chat_pane::BotAvatarPose;
use aiden_feature_bots_pages::look::{FaceView, ProseView};
use aiden_feature_transcript::bubble::{ProseState, assistant_prose};
use aiden_feature_transcript::link_open;
use aiden_ui::Pal;
use rune::El;

use crate::App;

/// The Bot's look, or nothing while its details are being read.
fn props(app: &App, bot_id: &str) -> Option<BotAvatarProps> {
    let bot = app.bots_ui.sidebar.bots_data.iter().flatten().find(|bot| bot.id == bot_id)?;
    let props = BotAvatarProps::new(bot.avatar.clone(), bot.name.clone()).bot_id(bot.id.clone());
    Some(match app.bots_ui.feeds.photo(bot_id) {
        Some(photo) => props
            .photo_loading(PhotoLoading::Immediate)
            .photo(photo.data_url.clone(), Some(photo.image.pixels().clone())),
        None => props,
    })
}

/// The face beside the Bot's name. A resting Bot draws no state.
pub(super) fn in_header(app: &App, p: &Pal) -> Option<El> {
    let pane = &app.bots_ui.chat_pane;
    let state = match pane.avatar_pose {
        BotAvatarPose::Idle => None,
        BotAvatarPose::Working => Some(BotAvatarState::Thinking),
        BotAvatarPose::Reading | BotAvatarPose::Searching => Some(BotAvatarState::Reading),
        BotAvatarPose::Editing => Some(BotAvatarState::Editing),
        BotAvatarPose::Command => Some(BotAvatarState::Tool),
        BotAvatarPose::Waiting => Some(BotAvatarState::Waiting),
        BotAvatarPose::Done => Some(BotAvatarState::Done),
        BotAvatarPose::Error => Some(BotAvatarState::Error),
    };
    let mut props = props(app, &pane.bot_id)?.size(BotAvatarSize::Small);
    if let Some(state) = state {
        props = props.state(state);
    }
    Some(bot_avatar(&props, p))
}

/// The face on the chat's cards.
pub(super) fn on_cards(app: &App, p: &Pal) -> Option<FaceView> {
    Some(card_face(props(app, &app.bots_ui.chat_pane.bot_id)?, p))
}

/// Draws a Bot at the size a card asks for.
pub(super) fn card_face(props: BotAvatarProps, p: &Pal) -> FaceView {
    let p = *p;
    Rc::new(move |large| {
        let size = if large { BotAvatarSize::Large } else { BotAvatarSize::Small };
        bot_avatar(&props.clone().size(size), &p)
    })
}

/// A paired computer's Bot, with its photo where the computer sent one.
pub(super) fn remote(
    avatar: &BotAvatar,
    name: &str,
    bot_id: &str,
    photo: Option<String>,
    pixels: Option<rune::Pixels>,
) -> BotAvatarProps {
    let props = BotAvatarProps::new(avatar.clone(), name.to_owned()).bot_id(bot_id.to_owned());
    match photo {
        Some(photo) => props.photo_loading(PhotoLoading::Visible).photo(photo, pixels),
        None => props,
    }
}

/// A reply as the workspace chat draws one: its links open, its code copies, and pictures from
/// elsewhere wait for a press (`SafeMessageBubble`). `scope` names the chat those presses count for.
/// `searched`: Find in chat is open over it.
pub(super) fn prose(app: &App, scope: String, searched: bool) -> ProseView<'_> {
    let theme = aiden_markdown::MarkdownTheme::new(&app.applied, app.applied.reduce_motion);
    let state = ProseState { fading: false, searched };
    Rc::new(move |key: &str, body: &str| assistant_prose(app, &format!("{key}-md"), &scope, body, state, &theme))
}

/// The menu of a link in a reply, where it was right-clicked.
pub(super) fn link_menu(app: &App, theme: &aiden_markdown::MarkdownTheme) -> Vec<El> {
    let Some(menu) = link_open::link_context_menu_overlay(app, theme, app.viewport()) else { return Vec::new() };
    let (x, y) = app.transcript_ui.link_menu_at.unwrap_or((24, 24));
    let anchor = rune::el()
        .key(link_open::LINK_CONTEXT_MENU_ANCHOR_KEY)
        .absolute(x as f32, y as f32)
        .size(0.0, 0.0)
        .instant_changes();
    vec![anchor, menu]
}
