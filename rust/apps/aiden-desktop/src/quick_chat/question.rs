//! The agent's question in Quick Chat (`AskUserQuestionComposer` in
//! `renderer/quick-chat/floating-chat-app.tsx`): the main composer's card, over the window's own
//! answers. Everything else of the main composer stays in the main window.

use std::path::PathBuf;

use aiden_composer_core::ask_user_question::AskUserQuestionResponse;
use aiden_feature_composer::{
    ComposerHost, ComposerSnapshot, ComposerState, SendMode, SubmittedDraft, ask_user_question_composer_within,
};
use rune::{El, Tx, col};

use crate::quick_chat::state::QuickChatHost;
use crate::quick_chat::window::{QuickChatMainCommand, QuickChatWindow};

/// The open question and its answers so far.
#[derive(Default)]
pub(super) struct QuestionCard {
    composer: Box<ComposerState>,
    snapshot: Box<ComposerSnapshot>,
}

/// Takes the question the open chat's agent waits on. Returns whether the card changed.
pub(super) fn refresh(qc: &mut QuickChatWindow, tx: &mut Tx) -> bool {
    let next = qc.bridge.question();
    if qc.question.snapshot.question == next {
        return false;
    }
    qc.question.snapshot.question = next;
    if qc.question.snapshot.question.is_some() {
        aiden_feature_composer::present_question(qc, tx);
    }
    true
}

/// The card, while a question waits.
pub(super) fn view(qc: &QuickChatWindow) -> Option<El> {
    let prompt = qc.question.snapshot.question.as_ref()?;
    let (p, t, _) = qc.qc_look();
    let state = &qc.question.composer;
    Some(col().key("quick-chat-question").w_full().child(ask_user_question_composer_within::<QuickChatWindow>(
        prompt,
        &state.question,
        state.focused,
        Some(qc.qc_viewport().1),
        &p,
        &t,
    )))
}

impl ComposerHost for QuickChatWindow {
    fn composer(&self) -> &ComposerState {
        &self.question.composer
    }
    fn composer_mut(&mut self) -> &mut ComposerState {
        &mut self.question.composer
    }
    fn snapshot(&self) -> &ComposerSnapshot {
        &self.question.snapshot
    }
    fn answer_question(&mut self, response: AskUserQuestionResponse) {
        self.bridge.send_to_main(QuickChatMainCommand::AnswerQuestion { response }, false);
    }
    // Quick Chat's own message box sends, stops and picks files (`FloatingComposer`); the question
    // card calls none of these.
    fn send(&mut self, _draft: SubmittedDraft, _mode: SendMode) -> Result<(), String> {
        Ok(())
    }
    fn stop(&mut self) {}
    fn pick_files(&mut self, _tx: &mut Tx) {}
    fn select_workspace(&mut self, _id: &str) {}
    fn create_scratch_workspace(&mut self) {}
    fn choose_no_workspace(&mut self) {}
    fn open_folder(&mut self, _path: PathBuf) {}
    fn run_slash_command(&mut self, _name: &str, _argument: &str) {}
}
