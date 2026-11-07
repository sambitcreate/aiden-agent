//! Production global chat shortcuts, shared by native and offline interaction tests.
use crate::{
    controller,
    ui::{self, *},
};

pub(crate) fn on_key(s: &mut UiState, event: &rune::KeyEvent, tx: &mut rune::Tx) -> bool {
    if s.conversation_interactive()
        && controller::question_ui_enabled()
        && ui::question::unfocused_key(s, event, tx)
    {
        return true;
    }
    if event.mods.cmd
        && event.key == rune::Key::Enter
        && s.conversation_interactive()
        && s.can_send()
    {
        s.dispatch(UiAction::Send);
        true
    } else if event.is_command('n') && s.conversation_interactive() && !s.busy {
        s.dispatch(UiAction::NewChat);
        true
    } else if event.is_command('r') && s.conversation_interactive() && !s.loading {
        s.dispatch(UiAction::Refresh);
        true
    } else {
        false
    }
}
