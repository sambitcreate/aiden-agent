//! What a person's message becomes for the model, and the hooks that see it first: the prompt part of
//! `packages/cli/src/daemon-chats.ts` and `journalMessage` of `daemon-forks.ts`. A chat message keeps
//! its files beside its text, so both have to be put together here.

use std::collections::HashSet;
use std::sync::Arc;

use aiden_agent_runtime::media::projection::{project_request_pdfs, read_pdfs_ahead, request_contents};
use aiden_chats::store::ChatStore;
use aiden_generation_core::messages::{GrabbedElementPrompt as _, StandardGrabbedElements, vision_attachment_alias};
use aiden_hooks::blocked_prompt::PromptHookBlockStore;
use aiden_hooks::surface::HookLinesReporter;
use aiden_hooks::types::HookDispatcher;
use aiden_hooks::workspace_chat::{
    PromptIntakeMessage, WorkspaceChatHookOptions, WorkspaceChatHookTarget, WorkspaceChatHooks, run_prompt_intake_hooks,
};
use aiden_json::{Object, Value};
use aiden_pi_ai::types::{Content, ImageContent};
use aiden_pi_ai::{Message, Model};
use aiden_shared::attachment_contract::PDF_MIME_TYPE;
use aiden_shared::pdf_names::remember_pdf_name;
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::DaemonChats;

/// Where the hooks of a turn are answered.
pub(super) type HookDispatch = Arc<dyn Fn() -> Arc<dyn HookDispatcher> + Send + Sync>;

/// One stored attachment, as far as a prompt needs it.
struct Attachment<'a> {
    id: &'a str,
    name: &'a str,
    kind: &'a str,
    mime_type: &'a str,
    data: Option<&'a str>,
    text: &'a str,
}

impl<'a> Attachment<'a> {
    fn read(value: &'a Value) -> Option<Self> {
        let field = |key: &str| value.get(key).and_then(Value::as_str);
        Some(Self {
            id: field("id").unwrap_or_default(),
            name: field("name").unwrap_or_default(),
            kind: field("kind")?,
            mime_type: field("mimeType").filter(|mime| !mime.is_empty()).unwrap_or("image/png"),
            data: field("data").filter(|data| !data.is_empty()),
            text: field("text").unwrap_or_default(),
        })
    }

    fn image(&self) -> Option<Content> {
        let data = self.data.filter(|_| self.kind == "image")?;
        Some(Content::Image(ImageContent { data: data.to_owned(), mime_type: self.mime_type.to_owned() }))
    }

    /// A PDF, as the journal keeps it whatever model reads it.
    fn pdf(&self) -> Option<Content> {
        let data = self.data.filter(|_| self.is_document())?;
        remember_pdf_name(data, self.name);
        Some(Content::Image(ImageContent { data: data.to_owned(), mime_type: PDF_MIME_TYPE.to_owned() }))
    }

    fn is_document(&self) -> bool {
        self.kind == "document"
    }

    fn as_text(&self) -> String {
        if self.is_document() {
            return format!("[Document unavailable: {}]", self.name);
        }
        format!("Attachment: {}\n{}", self.name, self.text)
    }
}

/// A stored message's files and picked page elements.
struct Extras<'a> {
    attachments: Vec<Attachment<'a>>,
    grabbed: &'a [Value],
}

impl<'a> Extras<'a> {
    fn of(message: Option<&'a Object>) -> Self {
        let list = |key: &str| {
            message.and_then(|m| m.get(key)).and_then(Value::as_array).map_or(&[] as &[Value], Vec::as_slice)
        };
        Self {
            attachments: list("attachments").iter().filter_map(Attachment::read).collect(),
            grabbed: list("grabbedElements"),
        }
    }

    fn readable(&self, id: &str) -> Option<&Attachment<'a>> {
        self.attachments.iter().find(|item| item.id == id && item.image().is_some())
    }

    /// The person's own files; a picked element's thumbnail is not one.
    fn own(&self) -> impl Iterator<Item = &Attachment<'a>> {
        self.attachments.iter().filter(|item| !StandardGrabbedElements.is_thumbnail_id(item.id))
    }

    /// The picked elements as text. A thumbnail is only mentioned when the model gets it.
    fn grabbed_text(&self, with_images: bool) -> String {
        let elements: Vec<Value> = self
            .grabbed
            .iter()
            .map(|element| {
                let shown = thumbnail(element).is_some_and(|id| with_images && self.readable(id).is_some());
                match element.as_object() {
                    Some(object) if !shown => {
                        let mut object = object.clone();
                        object.remove("thumbnailAttachmentId");
                        Value::Object(object)
                    }
                    _ => element.clone(),
                }
            })
            .collect();
        if elements.is_empty() { String::new() } else { StandardGrabbedElements.format(&elements, with_images) }
    }

    /// Each picked element's thumbnail once.
    fn thumbnails(&self) -> Vec<Content> {
        let mut sent = HashSet::new();
        self.grabbed
            .iter()
            .filter_map(thumbnail)
            .filter(|id| sent.insert(*id))
            .filter_map(|id| self.readable(id)?.image())
            .collect()
    }
}

fn thumbnail(element: &Value) -> Option<&str> {
    element.get("thumbnailAttachmentId").and_then(Value::as_str).filter(|id| !id.is_empty())
}

fn joined(parts: impl IntoIterator<Item = String>) -> String {
    parts.into_iter().filter(|part| !part.is_empty()).collect::<Vec<_>>().join("\n\n")
}

/// The turn's own prompt: `text` with the files of the message it was saved as. A skill's prepared
/// prompt differs from the saved text and already holds the text files, so only pictures join it.
pub(super) fn turn_prompt(text: &str, stored: Option<&Object>, supports_images: bool) -> Vec<Content> {
    let extras = Extras::of(stored);
    let prepared = stored.and_then(|m| m.get("content")).and_then(Value::as_str).is_some_and(|saved| saved != text);
    let mut parts = Vec::new();
    if !prepared {
        parts.push(extras.grabbed_text(supports_images));
    }
    parts.push(text.to_owned());
    if !supports_images {
        parts.extend(extras.own().filter(|item| item.kind == "image").map(|item| {
            let alias = vision_attachment_alias(item.id);
            format!("Attached image: {alias} ({}). Use inspect_image to analyze it.", item.name)
        }));
    }
    if !prepared {
        parts.extend(extras.attachments.iter().filter(|item| item.kind == "text").map(Attachment::as_text));
    }
    parts.extend(extras.own().filter(|item| item.is_document() && item.data.is_none()).map(Attachment::as_text));
    let mut blocks = vec![Content::text(joined(parts))];
    if supports_images {
        blocks.extend(extras.own().filter_map(Attachment::image));
        blocks.extend(extras.thumbnails());
    }
    blocks.extend(extras.own().filter_map(Attachment::pdf));
    blocks
}

/// An earlier message as a copied chat's journal keeps it: each file is a part of its own.
pub(super) fn copied_prompt(text: &str, message: &Object) -> Vec<Content> {
    let extras = Extras::of(Some(message));
    let mut blocks = vec![Content::text(joined([extras.grabbed_text(true), text.to_owned()]))];
    let file = |item: &Attachment<'_>| item.image().or_else(|| item.pdf());
    blocks.extend(extras.own().map(|item| file(item).unwrap_or_else(|| Content::text(item.as_text()))));
    blocks.extend(extras.thumbnails());
    blocks
}

/// Remembers the names of the PDFs in this chat: a journal keeps their bytes alone.
pub(super) fn remember_pdf_names(chat: &Object) {
    for message in chat.get("messages").and_then(Value::as_array).into_iter().flatten() {
        for file in Extras::of(message.as_object()).own() {
            drop(file.pdf());
        }
    }
}

/// The transcript as `model` takes it: a PDF goes as its text to a model that reads no PDFs. The
/// journal keeps the PDF.
pub(super) async fn project_pdfs(messages: &mut [Message], model: &Model) {
    if model.accepts_pdfs() {
        return;
    }
    read_pdfs_ahead(request_contents(messages)).await;
    project_request_pdfs(messages, model);
}

/// The chat store as the hooks' record of refused prompts.
struct BlockedPrompts<'a>(&'a ChatStore);

#[async_trait]
impl PromptHookBlockStore for BlockedPrompts<'_> {
    async fn set_prompt_hook_block(&self, chat: &str, message: &str, reason: Option<&str>) -> Result<bool, String> {
        self.0.set_prompt_hook_block(chat, message, reason).map_err(|error| error.to_string())
    }
}

/// A prompt on its way to the hooks.
pub(super) struct Intake<'a> {
    pub(super) daemon: &'a DaemonChats,
    pub(super) target: &'a WorkspaceChatHookTarget,
    /// The folder the hooks run in.
    pub(super) cwd: &'a str,
    /// `None` when this server runs no hooks.
    pub(super) dispatch: Option<HookDispatch>,
    pub(super) stream_id: &'a str,
    /// The chat already has a reply, so its session resumes.
    pub(super) resumed: bool,
    pub(super) message_id: &'a str,
    pub(super) text: &'a str,
    pub(super) stored: Option<&'a Object>,
    pub(super) cancel: CancellationToken,
    pub(super) report: HookLinesReporter,
}

impl Intake<'_> {
    /// `SessionStart`, then `UserPromptSubmit`: what the hooks add to the prompt, or why the turn may
    /// not start. A refused prompt is marked, so no later turn, copy or summary sends it.
    pub(super) async fn run(self) -> Result<Option<String>, String> {
        let hooks = self.dispatch.map(|dispatch| {
            let options = WorkspaceChatHookOptions { on_messages: Some(self.report) };
            WorkspaceChatHooks::new(self.target.clone(), self.cwd, dispatch, options)
        });
        let field = |key: &str| self.stored.and_then(|m| m.get(key)).filter(|value| !value.is_null());
        let mut prompt = PromptIntakeMessage {
            id: Some(self.message_id.to_owned()),
            content: self.text.to_owned(),
            hook_blocked: field("hookBlocked").map(super::to_serde_json),
            is_notice: field("notice").is_some(),
        };
        let chat = &self.target.chat_id;
        let stream = self.stream_id;
        run_prompt_intake_hooks(
            self.target,
            hooks.as_ref(),
            self.resumed,
            Some(&mut prompt),
            None,
            &BlockedPrompts(&self.daemon.chat_store),
            Some(format!("SessionStart:{chat}:{stream}")),
            format!("UserPromptSubmit:{chat}:{stream}"),
            Some(self.cancel),
            &|what, error| self.daemon.log_diagnostic(&format!("{what} {error}")),
        )
        .await
    }
}
