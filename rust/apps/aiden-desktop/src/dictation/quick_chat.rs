//! Quick Chat's mic, which is the main window's recorder: one message box listens at a time.

use super::{leave_chat, stop_capture, toggle_composer};
use crate::app::App;

/// Whether what is being said into a composer belongs in the main window's message box, rather
/// than a Bot's or Quick Chat's.
pub fn fills_composer(s: &App) -> bool {
    s.bots_ui.voice_bot.is_none() && !s.dictation.quick_chat
}

/// Quick Chat's mic (`useVoiceRecorder` in `floating-composer.tsx`): starts listening, or stops
/// and turns what was said into words. One message box listens at a time.
pub fn toggle_quick_chat(s: &mut App) {
    if s.dictation.quick_chat {
        if s.dictation.composer_recording() {
            stop_capture(s);
        }
        return;
    }
    if s.dictation.composer_recording() || !fills_composer(s) || s.composer_dictation.is_textbox_readonly() {
        return;
    }
    s.dictation.quick_chat = true;
    toggle_composer(s);
}

/// Forgets what Quick Chat was listening to: the message box it was for is gone.
pub fn drop_quick_chat(s: &mut App) {
    if s.dictation.quick_chat {
        leave_chat::drop_recording(s);
        s.dictation.quick_chat = false;
    }
}

/// Where Quick Chat's voice input stands.
pub fn quick_chat_voice(s: &mut App) -> crate::quick_chat::state::QuickChatVoice {
    use crate::quick_chat::state::{QuickChatVoice, QuickChatVoiceStage as Stage};
    use aiden_feature_voice::composer_dictation::ComposerDictationPhase as Phase;
    if !s.dictation.quick_chat {
        return QuickChatVoice::default();
    }
    let stage = match s.composer_dictation.phase {
        Phase::Recording => Stage::Recording,
        Phase::Transcribing => Stage::Transcribing,
        Phase::Idle => {
            s.dictation.quick_chat = false;
            return QuickChatVoice::default();
        }
    };
    QuickChatVoice { stage, live: s.composer_dictation.live_preview.clone() }
}

/// Says why voice input came to nothing, in the window whose message box listens.
pub(super) fn tell_speaker(s: &mut App, message: &str) {
    if s.dictation.quick_chat {
        let failed = crate::quick_chat::window::QuickChatWindowCommand::VoiceFailed(message.to_owned());
        s.quick_chat_bridge.send_to_window(failed);
    } else {
        s.toast_error_now(message, None);
    }
}
