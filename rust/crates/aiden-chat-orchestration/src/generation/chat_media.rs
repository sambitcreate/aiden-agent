//! The media limits of one chat's requests (`llm-client.ts`, `prepareGeneration`): what the chat
//! learned for its route trims every request, and a message with more images than the chat may send
//! is refused rather than sent without some of the person's attachments.

use aiden_agent_runtime::media::limits::default_media_limit_store;
use aiden_agent_runtime::media::{MediaLimitsResolver, resolve_media_limits};
use aiden_generation_core::contracts::{AgentCommandError, StartTurnParams};
use aiden_pi_ai::Model;
use aiden_protocol::{Attachment, AttachmentKind, ChatMessage, ChatRole};
use aiden_provider_prefs::custom_model_options::{ImageLimitMessage, assert_custom_model_image_limit};

/// The chat's media limits, once its images are within them and within `max_images`, the limit the
/// person set for the model. `prior` is the chat before this prompt.
pub(crate) fn admit_images(
    params: &StartTurnParams,
    prior: &[ChatMessage],
    model: &Model,
    max_images: Option<f64>,
) -> Result<MediaLimitsResolver, AgentCommandError> {
    let limits = default_media_limit_store().resolver(&params.chat_id, model);
    let learned = model.accepts_images().then(|| resolve_media_limits(Some(&limits)).max_images as f64);
    check_images(&params.attachments, prior, learned, max_images).map_err(AgentCommandError::Failed)?;
    Ok(limits)
}

/// `learned` is `None` for a model that reads no images. The learned limit alone applies to the
/// prompt; a limit the person set applies to the whole chat, and the lower of the two counts.
fn check_images(
    prompt: &[Attachment],
    prior: &[ChatMessage],
    learned: Option<f64>,
    max_images: Option<f64>,
) -> Result<(), String> {
    let mut messages = vec![limit_message(prompt)];
    if max_images.is_some() && learned.is_some() {
        let sent = prior.iter().filter(|message| message.role == ChatRole::User);
        messages.extend(sent.map(|message| limit_message(message.attachments.as_deref().unwrap_or_default())));
    }
    let limit = match (max_images, learned) {
        (Some(set), Some(learned)) => Some(set.min(learned)),
        (set, learned) => set.or(learned),
    };
    assert_custom_model_image_limit(None, &messages, limit).map_err(|error| error.to_string())
}

fn limit_message(attachments: &[Attachment]) -> ImageLimitMessage {
    let kind = |attachment: &Attachment| match attachment.kind {
        AttachmentKind::Image => "image".to_owned(),
        AttachmentKind::Text => "text".to_owned(),
        AttachmentKind::Document => "document".to_owned(),
    };
    ImageLimitMessage { role: "user".to_owned(), attachment_kinds: attachments.iter().map(kind).collect() }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, reason = "test fixtures panic on malformed setup")]

    use aiden_json::{Value, json};

    use super::*;

    fn files(images: usize, texts: usize) -> Vec<Attachment> {
        let file = |kind: &str, mime: &str| -> Attachment {
            aiden_json::from_value(json!({ "id": "a", "name": "file", "mimeType": mime, "kind": kind, "size": 1 }))
                .unwrap()
        };
        let mut files = vec![file("image", "image/png"); images];
        files.extend(vec![file("text", "text/plain"); texts]);
        files
    }

    fn message(role: &str, images: usize) -> ChatMessage {
        let attachments: Vec<Value> = files(images, 0).iter().map(|file| aiden_json::to_value(file).unwrap()).collect();
        let value = json!({ "id": "m", "role": role, "content": "", "createdAt": 1, "attachments": attachments });
        aiden_json::from_value(value).unwrap()
    }

    fn refused_at(result: Result<(), String>, limit: usize) {
        let error = result.unwrap_err();
        assert!(error.contains(&format!("at most {limit} images per message")), "{error}");
    }

    /// rust-only: without a limit the person set, the learned one counts the prompt's images.
    #[test]
    fn the_learned_limit_applies_to_the_prompt_alone() {
        let prior = [message("user", 20)];
        assert_eq!(check_images(&files(8, 4), &prior, Some(8.0), None), Ok(()));
        refused_at(check_images(&files(9, 0), &prior, Some(8.0), None), 8);
        assert_eq!(check_images(&files(9, 0), &prior, None, None), Ok(()), "a text model sends none of them");
    }

    /// rust-only: main's `prepareGeneration` (#1147) checks every message once the person set a
    /// limit, against the lower of that limit and the learned one.
    #[test]
    fn a_set_limit_and_the_learned_limit_apply_together_to_the_whole_chat() {
        let prior = [message("user", 6), message("assistant", 9)];
        refused_at(check_images(&[], &prior, Some(4.0), Some(20.0)), 4);
        refused_at(check_images(&[], &prior, Some(8.0), Some(5.0)), 5);
        assert_eq!(check_images(&files(6, 0), &prior, Some(8.0), Some(20.0)), Ok(()));
        refused_at(check_images(&files(1, 0), &[], Some(8.0), Some(0.0)), 0);
        assert_eq!(check_images(&files(1, 0), &prior, None, Some(1.0)), Ok(()), "only the prompt, for a text model");
    }
}
