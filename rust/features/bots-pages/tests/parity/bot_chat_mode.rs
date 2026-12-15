//! port-of: renderer/main/bots/bot-chat-mode.test.tsx

use std::rc::Rc;

use aiden_feature_bots_pages::chat_mode::{
    BOT_CHAT_COMPOSER_SURFACES, ComposerSurfaces, LOCAL_COMPOSER_SURFACES, bot_mode_composer_bar,
};
use rune::{Cx, El, TextEdit};

use super::{has_role_name, kit, mount_with, role_names};

struct State {
    surfaces: ComposerSurfaces,
    draft: String,
    edit: TextEdit,
}

fn view(s: &State, _: &mut Cx<State>) -> El {
    let (p, t, _) = kit();
    bot_mode_composer_bar(
        s.surfaces,
        &s.edit,
        &s.draft,
        |st: &mut State| &mut st.edit,
        Rc::new(|st: &mut State, next: String| st.draft = next),
        "Full",
        &p,
        &t,
    )
}

fn state(surfaces: ComposerSurfaces) -> State {
    State { surfaces, draft: String::new(), edit: TextEdit::default() }
}

/// ts: a Bot chat composer keeps attach, voice, and send but hides the approvals chip
#[test]
fn a_bot_chat_composer_keeps_attach_voice_and_send_but_hides_the_approvals_chip() {
    let local = mount_with(state(LOCAL_COMPOSER_SURFACES), view);
    assert!(role_names(&local, "button").iter().any(|n| n.starts_with("Approvals:")));

    let bot = mount_with(state(BOT_CHAT_COMPOSER_SURFACES), view);
    assert!(!role_names(&bot, "button").iter().any(|n| n.starts_with("Approvals:")));
    assert!(has_role_name(&bot, "button", "Attach files or images"));
    assert!(has_role_name(&bot, "button", "Start voice input"));
    assert!(has_role_name(&bot, "button", "Send message"));
}

/// ts: a Bot chat has no slash palette for rename, fork, side questions, or export
#[test]
fn a_bot_chat_has_no_slash_palette_for_rename_fork_side_questions_or_export() {
    let mut local = mount_with(state(LOCAL_COMPOSER_SURFACES), view);
    local.focus("composer-textbox");
    local.type_text("/");
    local.settle();
    let local_opts = role_names(&local, "option");
    for command in ["Rename chat", "Fork from a turn", "Ask a side question", "Export chat"] {
        assert!(local_opts.iter().any(|o| o.starts_with(command)), "missing {command} in {local_opts:?}");
    }

    let mut bot = mount_with(state(BOT_CHAT_COMPOSER_SURFACES), view);
    bot.focus("composer-textbox");
    bot.type_text("/");
    bot.settle();
    assert!(role_names(&bot, "option").is_empty());
}
