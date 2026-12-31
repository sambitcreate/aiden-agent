//! Stop, and an early Stop's prompt going back to the composer (`chat-pane.tsx` `onStop`/`onDone`).
//!
//! Stopping a reply before it showed anything is a second thought about the prompt, so the prompt
//! leaves the chat and returns to the empty composer with everything it carried. Only the person's
//! own message in this window qualifies: queued rows and typed sends are recorded on their live
//! turn by [`App::record_submitted_prompt`]; goal rounds, notices, scheduled and lead-chat turns,
//! Quick Chat and paired phones never are, so their Stop never asks.

use std::sync::Arc;

use aiden_composer_core::draft_store::{DraftChips, DraftDelivery, guidance_without_chips};
use aiden_feature_composer::ComposerHost as _;
use aiden_generation_core::contracts::{AgentCommand, CancelOrigin, GenerationEnd};
use aiden_json::{Object, Value};
use aiden_protocol::{Attachment, AttachmentKind};
use aiden_slash::core::{SelectedSkillComposerAction, SelectedSkillInvocation, selected_skill_composer_reducer};

use super::{owner, queue};
use crate::app::App;

/// The person's message a live turn answers (`activeSubmittedPromptRef`).
#[derive(Debug, Clone, PartialEq)]
pub struct SubmittedPrompt {
    message_id: String,
    /// The saved message keeps only the skill's name, so its chip is kept here.
    skill: Option<SelectedSkillInvocation>,
    /// The saved text has its review comments and quotes written into it, so they are kept here
    /// with the words they came with.
    chips: Option<(String, DraftChips)>,
    /// Stop asked for this prompt back (`pendingTakeBackRef`).
    asked: bool,
}

/// What the next send may still need from a prompt that came back.
#[derive(Debug, Default)]
pub struct TakeBackState {
    /// The restored message's input source: sent again unchanged, it is still a voice message.
    restored_source: Option<RestoredSource>,
    /// The composer takes focus at the next [`tick`], where a `Tx` is at hand.
    focus_composer: bool,
}

#[derive(Debug)]
struct RestoredSource {
    chat_id: String,
    text: String,
    source: String,
}

/// The message `chat` ends with, when a person wrote it.
fn trailing_user_message(chat: &Object) -> Option<&Value> {
    chat.get("messages")?
        .as_array()?
        .last()
        .filter(|message| message.get("role").and_then(Value::as_str) == Some("user"))
}

fn id_of(message: &Value) -> Option<&str> {
    message.get("id").and_then(Value::as_str)
}

/// The message carries design comments or element chips, which cannot return to the canvas.
fn has_design_context(message: &Value) -> bool {
    message.get("attachments").and_then(Value::as_array).is_some_and(|attachments| {
        attachments.iter().any(|attachment| {
            matches!(
                attachment.get("name").and_then(Value::as_str),
                Some("Design comments.txt" | "Design elements.txt")
            )
        })
    })
}

/// Another chat came into the composer: no turn's prompt can return to it any more.
pub(super) fn composer_moved(app: &mut App) {
    for live in app.turns.live.values_mut() {
        live.prompt = None;
    }
}

/// Focuses the composer a prompt just returned to.
pub(super) fn tick(app: &mut App, tx: &mut rune::Tx) {
    if std::mem::take(&mut app.turns.take_back.focus_composer) {
        tx.focus(aiden_feature_composer::COMPOSER_INPUT_KEY, false);
    }
}

impl App {
    /// Focuses the message box at the next [`tick`].
    pub(crate) fn focus_composer_soon(&mut self) {
        self.turns.take_back.focus_composer = true;
    }

    /// Remembers the message `chat_id`'s live turn answers, so an early Stop can take it back.
    pub(crate) fn record_submitted_prompt(&mut self, chat_id: &str, skill: Option<SelectedSkillInvocation>) {
        self.turns.take_back.restored_source = None;
        let chips = self.turns.next_chips.take();
        let message_id = self.services.chats.get_shared(chat_id).ok().flatten().and_then(|chat| {
            let message = trailing_user_message(&chat).filter(|message| !has_design_context(message))?;
            id_of(message).map(str::to_owned)
        });
        if let Some(live) = self.turns.live.get_mut(chat_id) {
            live.prompt = message_id.map(|message_id| SubmittedPrompt { message_id, skill, chips, asked: false });
        }
    }

    /// The input source of a prompt that came back and is sent again word for word, alone.
    pub(crate) fn restored_input_source(&self, chat_id: &str, text: &str, alone: bool) -> Option<String> {
        let restored = self.turns.take_back.restored_source.as_ref()?;
        (alone && restored.chat_id == chat_id && restored.text == text).then(|| restored.source.clone())
    }

    /// [`App::restored_input_source`] for a message that joins the queue, which now carries it.
    pub(crate) fn take_restored_input_source(&mut self, chat_id: &str, text: &str, alone: bool) -> Option<String> {
        let source = self.restored_input_source(chat_id, text, alone)?;
        self.turns.take_back.restored_source = None;
        Some(source)
    }

    /// `composerDraftEmpty` for `chat_id`: its composer is open and holds nothing.
    fn composer_is_empty(&self, chat_id: &str) -> bool {
        let composer = &self.composer;
        self.composer_chat_id() == chat_id
            && composer.edit.text.trim().is_empty()
            && composer.attachments.is_empty()
            && composer.grabbed_elements.is_empty()
            && composer.chips.is_empty()
            && composer.mentions.is_empty()
            && composer.skill_selection.selected.is_none()
            && !composer.sending
            && !composer.attach_op.is_busy()
            && self.design_comment_tray().is_none()
            && !(self.design_mode_enabled() && !self.design_pane.composer_chips(chat_id).chips.is_empty())
    }

    /// Whether this Stop may ask for the prompt back: nothing was said after it, and the composer
    /// has room for it.
    fn arm_take_back(&mut self, chat_id: &str) -> bool {
        let prompt = self.turns.live.get(chat_id).and_then(|live| live.prompt.as_ref());
        let asked = prompt.is_some_and(|prompt| {
            prompt.asked
                || (self.composer_is_empty(chat_id)
                    && self.services.chats.get_shared(chat_id).ok().flatten().is_some_and(|chat| {
                        trailing_user_message(&chat).and_then(id_of) == Some(prompt.message_id.as_str())
                    }))
        });
        if let Some(prompt) = self.turns.live.get_mut(chat_id).and_then(|live| live.prompt.as_mut()) {
            prompt.asked = asked;
        }
        asked
    }

    /// The prompt a finished run gives back once its turn is over. `None` leaves it in the chat,
    /// unanswered: the person already writes something else, or left for another chat.
    pub(super) fn prompt_to_take_back(&self, chat_id: &str, end: &GenerationEnd) -> Option<SubmittedPrompt> {
        let prompt = self.turns.live.get(chat_id)?.prompt.as_ref()?;
        (end.empty_output && prompt.asked && self.composer_is_empty(chat_id)).then(|| prompt.clone())
    }

    /// Takes `prompt` out of its chat and puts it back into the composer (`restoreUnsentMessage`).
    /// A prompt that cannot come back whole stays where it is saved.
    pub(super) fn take_prompt_back(&mut self, chat_id: &str, prompt: SubmittedPrompt) {
        let Some(chat) = self.services.chats.get_with_all_files(chat_id).ok().flatten() else { return };
        let Some(message) =
            trailing_user_message(&chat).filter(|message| id_of(message) == Some(prompt.message_id.as_str()))
        else {
            return;
        };
        let attachments = match message.get("attachments") {
            None => Vec::new(),
            Some(saved) => match aiden_json::from_value::<Vec<Attachment>>(saved.clone()) {
                Ok(attachments) => attachments,
                Err(_) => return,
            },
        };
        // `attachmentsWithBytes`: an image or a PDF whose file is gone cannot be sent again.
        if attachments.iter().any(|a| a.kind != AttachmentKind::Text && a.data.is_none()) {
            return;
        }
        let owner = Arc::clone(&self.renderer_owner);
        match self.renderer_chat_mutations(chat_id).take_back_user_message(&owner, chat_id, &prompt.message_id) {
            Ok(Some(_)) => {}
            Ok(None) => return,
            Err(error) => {
                eprintln!("aiden: could not take a stopped prompt back: {}", error.0);
                return;
            }
        }
        // A message was never a command, so what Send would run as one came from an app or a visual.
        let text = message.get("content").and_then(Value::as_str).unwrap_or_default();
        let (text, chips) = prompt.chips.unwrap_or_else(|| {
            // A queued message is only text, which still says what its quotes and review comments were.
            let (words, chips) = guidance_without_chips(&[text.to_owned()], &DraftChips::default());
            (words.concat(), chips)
        });
        let text = aiden_slash::core::quote_submitted_command(&text).into_owned();
        let grabbed_elements = message.get("grabbedElements").and_then(Value::as_array).cloned();
        self.turns.take_back.restored_source = message.get("inputSource").and_then(Value::as_str).map(|source| {
            RestoredSource { chat_id: chat_id.to_owned(), text: text.clone(), source: source.to_owned() }
        });
        queue::deliver_draft(self, DraftDelivery::Restored { text, attachments, grabbed_elements, chips });
        if let Some(skill) = prompt.skill {
            self.composer.skill_selection = selected_skill_composer_reducer(
                &self.composer.skill_selection,
                SelectedSkillComposerAction::Restore(skill),
            );
        }
        self.turns.take_back.focus_composer = true;
        self.reload_chats();
        if self.transcript.chat_id == chat_id {
            self.reload_transcript();
        }
    }

    /// Cancels an active turn on `chat_id` (used by Quick Chat's Stop / Discard). Never asks for
    /// the prompt back: no composer of this window waits for it.
    pub(crate) fn cancel_chat_turn(&mut self, chat_id: &str) {
        self.turns.test_seams.bump_intent(chat_id);
        // Like `stop`, a cancel leaves no lease holding the chat between append and handoff.
        self.services.admission.release_chat(chat_id);
        let Some(live) = self.turns.live.get_mut(chat_id) else {
            return;
        };
        let stream_id = live.stream_id.clone();
        live.stopping = true;
        if let (Some(stream_id), Some(background)) = (stream_id, self.services.background.as_ref()) {
            background.commands.send(AgentCommand::Cancel {
                stream_id,
                owner: owner(),
                origin: CancelOrigin::UserStop,
            });
        }
    }

    /// Stop (`chat.stop`): stops the open chat's reply, never another chat's.
    pub fn stop(&mut self) {
        let chat_id = self.composer_chat_id();
        // A run this window only follows (a paired phone's turn) stops with host authority: the
        // same cancellation the phone's own Stop reaches (`runs:stopLocal` → `llmClient.cancel`),
        // never this window's owner-checked path.
        let phone_stream = self
            .turns
            .live
            .get(&chat_id)
            .and_then(|live| live.stream_id.clone())
            .filter(|stream_id| self.services.remote.is_phone_stream(stream_id));
        if let Some(stream_id) = phone_stream {
            self.turns.test_seams.bump_intent(&chat_id);
            // `onStop`: queued follow-ups pause whether or not the stop lands.
            queue::pause_for_stop(self, &chat_id);
            if self.services.remote.cancel_phone_stream(&stream_id) {
                if let Some(live) = self.turns.live.get_mut(&chat_id) {
                    live.stopping = true;
                }
                self.composer_snap.stopping = true;
            }
            return;
        }
        self.turns.test_seams.bump_intent(&chat_id);
        // A stop leaves no turn holding the chat: a lease still between its append and its
        // handoff is revoked even before a live stream registers, as TS `releaseChat` does.
        let released_lease = self.services.admission.release_chat(&chat_id);
        let origin = if self.arm_take_back(&chat_id) { CancelOrigin::UserStopTakeBack } else { CancelOrigin::UserStop };
        let Some(background) = &self.services.background else {
            if released_lease {
                queue::pause_for_stop(self, &chat_id);
            }
            return;
        };
        let Some(live) = self.turns.live.get_mut(&chat_id) else {
            if released_lease {
                queue::pause_for_stop(self, &chat_id);
            }
            return;
        };
        if let Some(stream_id) = &live.stream_id {
            background.commands.send(AgentCommand::Cancel { stream_id: stream_id.clone(), owner: owner(), origin });
        }
        live.stopping = true;
        queue::pause_for_stop(self, &chat_id);
        self.composer_snap.stopping = true;
    }
}
