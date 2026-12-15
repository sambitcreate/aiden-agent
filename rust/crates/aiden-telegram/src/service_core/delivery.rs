//! Reply delivery: text with its fallbacks, buttons, files and voice.

use std::sync::LazyLock;

use regex::Regex;
use serde_json::json;

use super::{CoreError, Inner, TelegramServiceExtensionContext, static_regex, telegram_bot_binding_key};
use crate::bot_api::{
    EditMessageTextParams, SendDocumentParams, SendMessageParams, SendRichMessageParams, SendVoiceParams,
    TelegramApiError,
};
use crate::markdown::{chunk_for_telegram, chunk_rich_markdown, markdown_to_telegram_html};
use crate::outbound::{TelegramButtonScope, TelegramOutboundAttachment, TelegramOutboundVoice, plan_telegram_reply};
use crate::queue::TelegramBotBindingSnapshot;
use crate::telegram_turn::TelegramTurnResult;
use crate::types::TelegramRenderingMode;

static UNCHANGED_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"(?i)(?-u:\b)message is not modified(?-u:\b)"));
static UNAVAILABLE_RE: LazyLock<Regex> =
    LazyLock::new(|| static_regex(r"(?i)(?-u:\b)message (?:to edit not found|can't be edited)(?-u:\b)"));

/// Where a finished turn answers.
pub(super) struct ReplyRoute<'a> {
    pub chat_id: i64,
    pub thread_id: Option<i64>,
    pub owner_user_id: i64,
    pub workspace_id: Option<String>,
    pub binding: Option<&'a TelegramBotBindingSnapshot>,
}

/// The inline keyboard of a reply and the buttons registered for it.
struct ReplyButtons {
    markup: Option<serde_json::Value>,
    ids: Vec<String>,
}

impl Inner {
    /// Fence the reply's buttons to the message that carries them.
    fn bind_buttons(&self, buttons: &ReplyButtons, message_id: i64) {
        if !buttons.ids.is_empty() {
            self.buttons.bind_message(&buttons.ids, message_id);
        }
    }

    pub(super) async fn deliver_reply(
        &self,
        route: &ReplyRoute<'_>,
        result: TelegramTurnResult,
        draft_message_id: Option<i64>,
        rendering: TelegramRenderingMode,
        wants_voice: bool,
    ) -> Result<(), CoreError> {
        let (chat_id, thread_id) = (route.chat_id, route.thread_id);
        if !result.ok {
            if let Some(error) = result.error.filter(|error| !error.is_empty()) {
                self.say_quietly(chat_id, thread_id, format!("⚠️ {error}")).await;
            }
            return Ok(());
        }

        let context = TelegramServiceExtensionContext {
            chat_id,
            thread_id,
            owner_user_id: route.owner_user_id,
            workspace_id: route.workspace_id.clone(),
        };
        let outbound = self.host.transform_outbound(result.content, &context).await?;
        let scope = TelegramButtonScope {
            profile: Some(self.host.profile().to_owned()),
            chat_id,
            thread_id,
            owner_user_id: route.owner_user_id,
            message_id: None,
            binding_key: Some(telegram_bot_binding_key(route.binding)),
        };
        let mut ids = Vec::new();
        let plan = plan_telegram_reply(&outbound, |action| {
            let id = self.buttons.register(action, Some(scope.clone()));
            ids.push(id.clone());
            id
        });
        let buttons = ReplyButtons { markup: plan.reply_markup.as_ref().map(|markup| json!(markup)), ids };

        let mut delivered_text = false;
        let spoken = wants_voice && !plan.markdown.is_empty() && plan.voices.is_empty() && {
            let reply = TelegramOutboundVoice { text: plan.markdown.clone(), lang: None, rate: None };
            self.deliver_voices(&context, &[reply], false).await?
        };
        if !spoken && !plan.markdown.is_empty() {
            match rendering {
                TelegramRenderingMode::Rich => {
                    self.deliver_rich(chat_id, thread_id, &plan.markdown, draft_message_id, &buttons).await?;
                }
                TelegramRenderingMode::Html => {
                    self.deliver_html(chat_id, thread_id, &plan.markdown, draft_message_id, &buttons).await?;
                }
            }
            delivered_text = true;
        }
        if !delivered_text && buttons.markup.is_some() {
            let sent = self
                .host
                .api()
                .send_message(SendMessageParams {
                    chat_id,
                    thread_id,
                    text: "Choose an option:".to_owned(),
                    reply_markup: buttons.markup.clone(),
                    ..SendMessageParams::default()
                })
                .await?;
            self.bind_buttons(&buttons, sent.message_id);
        }
        if !buttons.ids.is_empty()
            && let Err(cause) = self.buttons.flush()
        {
            self.host.warn(&format!("Telegram button state could not be flushed: {cause}"));
        }
        self.deliver_attachments(&context, &plan.attachments).await?;
        self.deliver_voices(&context, &plan.voices, true).await?;
        Ok(())
    }

    async fn deliver_rich(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        markdown: &str,
        draft_message_id: Option<i64>,
        buttons: &ReplyButtons,
    ) -> Result<(), CoreError> {
        let chunks = chunk_rich_markdown(markdown);
        for (index, chunk) in chunks.iter().enumerate() {
            let markup = buttons.markup.clone().filter(|_| index + 1 == chunks.len());
            let carries_buttons = markup.is_some();
            let sent = self
                .host
                .api()
                .send_rich_message(SendRichMessageParams {
                    chat_id,
                    thread_id,
                    markdown: chunk.clone(),
                    reply_markup: markup,
                })
                .await;
            match sent {
                Ok(sent) if carries_buttons => self.bind_buttons(buttons, sent.message_id),
                Ok(_) => {}
                Err(cause) if cause.code != 400 => return Err(cause.into()),
                Err(cause) => {
                    self.host.warn(&format!(
                        "Telegram Rich Markdown chunk {} was rejected; falling back to HTML: {cause}",
                        index + 1
                    ));
                    let rest = chunks[index..].join("\n\n");
                    let draft = draft_message_id.filter(|_| index == 0);
                    return self.deliver_html(chat_id, thread_id, &rest, draft, buttons).await;
                }
            }
        }
        Ok(())
    }

    async fn deliver_html(
        &self,
        chat_id: i64,
        thread_id: Option<i64>,
        markdown: &str,
        draft_message_id: Option<i64>,
        buttons: &ReplyButtons,
    ) -> Result<(), CoreError> {
        let chunks = chunk_for_telegram(&markdown_to_telegram_html(markdown));
        let last = chunks.len().saturating_sub(1);
        for (index, chunk) in chunks.into_iter().enumerate() {
            let markup = buttons.markup.clone().filter(|_| index == last);
            let carries_buttons = markup.is_some();
            let draft = draft_message_id.filter(|_| index == 0);
            let message_id = match draft {
                Some(draft) if self.finish_draft(chat_id, draft, &chunk, markup.clone()).await? => draft,
                _ => {
                    self.host
                        .api()
                        .send_message(SendMessageParams {
                            chat_id,
                            thread_id,
                            text: chunk,
                            parse_mode: Some("HTML".to_owned()),
                            reply_markup: markup,
                            disable_preview: true,
                        })
                        .await?
                        .message_id
                }
            };
            if carries_buttons {
                self.bind_buttons(buttons, message_id);
            }
        }
        Ok(())
    }

    /// Turn the streamed preview into the first chunk. False when the preview is gone, so the
    /// chunk must be sent instead; other failures stay failures, because resending after an
    /// unknown transport error could duplicate a successful edit.
    async fn finish_draft(
        &self,
        chat_id: i64,
        message_id: i64,
        text: &str,
        reply_markup: Option<serde_json::Value>,
    ) -> Result<bool, TelegramApiError> {
        let edited = self
            .host
            .api()
            .edit_message_text(EditMessageTextParams {
                chat_id,
                message_id,
                text: text.to_owned(),
                parse_mode: Some("HTML".to_owned()),
                reply_markup,
                disable_preview: true,
            })
            .await;
        match edited {
            Ok(_) => Ok(true),
            // The preview already contains this chunk.
            Err(cause) if cause.code == 400 && UNCHANGED_RE.is_match(&cause.message) => Ok(true),
            Err(cause) if cause.code == 400 && UNAVAILABLE_RE.is_match(&cause.message) => Ok(false),
            Err(cause) => Err(cause),
        }
    }

    /// Speak `requests`. Failures are shown only for voices the assistant asked for; an
    /// automatic one falls back to text. True when at least one voice arrived.
    async fn deliver_voices(
        &self,
        context: &TelegramServiceExtensionContext,
        requests: &[TelegramOutboundVoice],
        explicit: bool,
    ) -> Result<bool, CoreError> {
        let (chat_id, thread_id) = (context.chat_id, context.thread_id);
        let mut delivered = false;
        for request in requests {
            let synthesized = self
                .host
                .synthesize_voice(&request.text, request.lang.as_deref(), request.rate.as_deref(), context)
                .await;
            let problem = match synthesized {
                None => {
                    if explicit {
                        self.say(chat_id, thread_id, "⚠️ No Telegram voice synthesis provider is registered.").await?;
                    }
                    return Ok(false);
                }
                Some(Ok(None)) => "⚠️ Telegram voice synthesis was unavailable.",
                Some(Ok(Some(voice))) => {
                    let sent = self
                        .host
                        .api()
                        .send_voice(SendVoiceParams {
                            chat_id,
                            thread_id,
                            bytes: voice.bytes,
                            name: voice.name,
                            mime_type: voice.mime_type,
                            caption: voice.caption,
                        })
                        .await;
                    match sent {
                        Ok(_) => {
                            delivered = true;
                            continue;
                        }
                        Err(cause) => self.voice_failed(&cause.message),
                    }
                }
                Some(Err(cause)) => self.voice_failed(&cause),
            };
            if explicit {
                self.say(chat_id, thread_id, problem).await?;
            }
        }
        Ok(delivered)
    }

    fn voice_failed(&self, cause: &str) -> &'static str {
        self.host.warn(&format!("Telegram voice delivery failed: {cause}"));
        "⚠️ Telegram voice synthesis failed."
    }

    async fn deliver_attachments(
        &self,
        context: &TelegramServiceExtensionContext,
        attachments: &[TelegramOutboundAttachment],
    ) -> Result<(), CoreError> {
        let (chat_id, thread_id) = (context.chat_id, context.thread_id);
        for attachment in attachments {
            let read = self.host.read_outbound_attachment(context.workspace_id.as_deref(), &attachment.path).await;
            let problem = match read {
                None => "⚠️ Outbound file delivery is unavailable.".to_owned(),
                Some(Err(cause)) => format!("⚠️ Could not attach {}: {cause}", attachment.path),
                Some(Ok(file)) => {
                    let sent = self
                        .host
                        .api()
                        .send_document(SendDocumentParams {
                            chat_id,
                            thread_id,
                            bytes: file.bytes,
                            name: file.name,
                            mime_type: Some(file.mime_type),
                            caption: attachment.caption.clone(),
                        })
                        .await;
                    match sent {
                        Ok(_) => continue,
                        Err(cause) => format!("⚠️ Could not attach {}: {cause}", attachment.path),
                    }
                }
            };
            self.say(chat_id, thread_id, problem).await?;
        }
        Ok(())
    }
}
