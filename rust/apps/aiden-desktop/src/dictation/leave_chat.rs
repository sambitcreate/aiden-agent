//! Voice input in the message box ends when the box turns to another chat.

use aiden_feature_voice::composer_dictation::ComposerDictationPhase;

use super::CaptureTarget;
use crate::app::App;

/// The composer turned to another chat (`resetKey: chatId`, `use-voice-recorder.ts`): what is being
/// recorded or turned into words for the chat the person left is thrown away, and its box holds
/// again what it held before.
pub(crate) fn drop_composer(s: &mut App) {
    // A Bot's box, or Quick Chat's, is not the one that changed chats.
    if s.composer_dictation.phase != ComposerDictationPhase::Idle && super::fills_composer(s) {
        drop_recording(s);
    }
}

/// Throws away what is being recorded or turned into words for a composer.
pub(super) fn drop_recording(s: &mut App) {
    if s.dictation.composer_awaits_recorded_retry() {
        s.dictation.recorded_retry_dialog.close(&mut s.shell.layers);
    }
    if let Some(CaptureTarget::Composer { session_id }) =
        s.dictation.capture.take_if(|capture| matches!(capture, CaptureTarget::Composer { .. }))
    {
        if let Some(recorder) = s.dictation.recorder.take() {
            recorder.cancel();
        }
        if let Some(mut live) = s.dictation.live_preview.take() {
            live.stop();
        }
        s.dictation.silence = None;
        s.dictation.capture_voice = None;
        s.dictation.capture_audio_policy = None;
        super::drop_gemini_live(s, &session_id);
    }
    // A transcription under way answers a session that is over, so `finish_job` leaves it out.
    s.dictation.composer_voice = None;
    while let Some(held) = super::take_held(s, |held| matches!(held.target, CaptureTarget::Composer { .. })) {
        s.dictation.gemini_live_transcription.cancel(&held.id);
    }
    crate::hosts::voice::restore_composer_draft(s);
}
