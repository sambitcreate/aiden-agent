//! port-of: renderer/main/bots/bot-advanced.test.tsx
//! The look popover of the panel's hero; the rest of that file is in `aiden-feature-bots-pages`.

use aiden_feature_bots::sprite::{BotAvatar, BotAvatarColor, DEFAULT_BOT_AVATAR};

use super::bot_profile_photo::{TestHost, click_role, mount, open_photo_menu};

/// ts: Default look in the look popover puts the default colour and shape back at once
#[test]
fn default_look_in_the_look_popover_puts_the_default_colour_and_shape_back_at_once() {
    let mut host = TestHost::new(None);
    let look = BotAvatar { color: BotAvatarColor::Coral, ..DEFAULT_BOT_AVATAR };
    host.bot.as_mut().expect("a Bot").avatar = look;
    let mut h = mount(host);
    open_photo_menu(&mut h);
    click_role(&mut h, "button", "Default look");
    assert_eq!(h.state().bot.as_ref().map(|bot| bot.avatar.clone()), Some(DEFAULT_BOT_AVATAR));
}
