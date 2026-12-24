//! Chat titles: where a title came from, who may replace it, and taking a prompt back.
//!
//! A chat's first message names it. When that message is taken back (Stop before any visible
//! output), the name it gave goes with it, while a name the person chose stays. The store file
//! doesn't say which is which, so the store remembers it for this process, as TS does
//! (`autoTitledFirstMessages`, `manuallyRenamedChats` in `chat-store-core.ts`).

use std::collections::{HashMap, HashSet};

use aiden_json::{Object, Value};
use aiden_shared::js::trim;

use super::{ChatFence, ChatStore, ChatStoreError, Policy, Result, as_str};
use crate::contracts::{
    DEFAULT_CHAT_TITLE, MAX_CHAT_TITLE_CHARS, can_replace_generated_chat_title, derive_chat_title_seed,
    is_default_chat_title,
};

/// A title the chat's first message gave it.
struct AutoTitle {
    message_id: String,
    title: String,
    previous_title: String,
}

/// Where this process's chats got their titles.
#[derive(Default)]
pub(super) struct TitleOrigins {
    auto: HashMap<String, AutoTitle>,
    manual: HashSet<String>,
}

fn id_of(chat: &Object) -> &str {
    as_str(chat, "id").unwrap_or_default()
}

fn title_of(chat: &Object) -> &str {
    as_str(chat, "title").unwrap_or_default()
}

fn is_user(message: &Value) -> bool {
    message.get("role").and_then(Value::as_str) == Some("user")
}

fn message_id(message: &Value) -> Option<&str> {
    message.get("id").and_then(Value::as_str)
}

fn messages(chat: &Object) -> &[Value] {
    chat.get("messages").and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default()
}

impl TitleOrigins {
    /// `create(input)`: a chat created under a chosen name keeps it.
    pub(super) fn created_empty(&mut self, chat: &Object) {
        if !is_default_chat_title(title_of(chat)) {
            self.manual.insert(id_of(chat).to_owned());
        }
    }

    /// `createWithFirstMessage(input)`: without an explicit title, the first message gave it.
    pub(super) fn created_with_first_message(&mut self, chat: &Object, explicit: Option<&str>) {
        if explicit.map(trim).is_some_and(|title| !title.is_empty() && !is_default_chat_title(title)) {
            self.named(id_of(chat));
        } else {
            self.seeded(chat, messages(chat).first().and_then(message_id), None);
        }
    }

    /// `message_id`, the chat's first, named the saved `chat`, which was `previous` until then.
    pub(super) fn seeded(&mut self, chat: &Object, message_id: Option<&str>, previous: Option<&str>) {
        let Some(message_id) = message_id else { return };
        let origin = AutoTitle {
            message_id: message_id.to_owned(),
            title: title_of(chat).to_owned(),
            previous_title: previous.unwrap_or(DEFAULT_CHAT_TITLE).to_owned(),
        };
        self.auto.insert(id_of(chat).to_owned(), origin);
        self.manual.remove(id_of(chat));
    }

    /// The person (or a rename they asked for) chose this chat's title.
    fn named(&mut self, id: &str) {
        self.auto.remove(id);
        self.manual.insert(id.to_owned());
    }

    /// The generated title replaced the seed of the same first message.
    fn generated(&mut self, chat: &Object, expected_message_id: Option<&str>) {
        let tracked = self.auto.remove(id_of(chat));
        let (tracked_id, previous) = tracked.map(|t| (t.message_id, t.previous_title)).unzip();
        let first_user = || messages(chat).iter().find(|m| is_user(m)).and_then(message_id).map(str::to_owned);
        let Some(message_id) = expected_message_id.map(str::to_owned).or(tracked_id).or_else(first_user) else {
            return;
        };
        let origin = AutoTitle {
            message_id,
            title: title_of(chat).to_owned(),
            previous_title: previous.unwrap_or_else(|| DEFAULT_CHAT_TITLE.to_owned()),
        };
        self.auto.insert(id_of(chat).to_owned(), origin);
    }

    /// The title `chat` goes back to when `message`, its only user message, is taken back.
    /// `None` keeps the title.
    fn title_before(&self, chat: &Object, message: &Value) -> Option<String> {
        let (id, title) = (id_of(chat), title_of(chat));
        let tracked = self.auto.get(id);
        let gave_title = tracked
            .is_some_and(|t| Some(t.message_id.as_str()) == message_id(message) && t.title == title)
            || (!self.manual.contains(id)
                && !is_default_chat_title(title)
                && trim(title) == trim(&derive_chat_title_seed(message)));
        gave_title.then(|| tracked.map_or_else(|| DEFAULT_CHAT_TITLE.to_owned(), |t| t.previous_title.clone()))
    }

    /// The chat was deleted.
    pub(super) fn forget(&mut self, id: &str) {
        self.auto.remove(id);
        self.manual.remove(id);
    }
}

/// `removeTrailingUserMessage`'s options.
#[derive(Default)]
pub struct TakeBackOptions<'a> {
    /// Refuse a feature-owned conversation.
    pub reject_feature_owned: bool,
    /// The window that asked is still the one showing the chat (checked again at commit).
    pub is_current: Option<&'a (dyn Fn() -> bool + Sync)>,
}

impl ChatStore {
    /// `rename(id, title, assertCurrent?)`: a blank title keeps the current one.
    pub fn rename(&self, id: &str, title: &str, assert_current: Option<ChatFence<'_>>) -> Result<Object> {
        let fence = assert_current.unwrap_or(&|_| Ok(()));
        let chat = self.with_title_notice(id, |before| {
            self.update_stored_chat(id, fence, |chat| {
                let current = title_of(chat).to_owned();
                *before = Some(current.clone());
                let next = trim(title);
                chat.insert("title", if next.is_empty() { current } else { next.to_owned() }.into());
                true
            })
            .map(Some)
        })?;
        if !trim(title).is_empty() {
            self.lock().titles.named(id);
        }
        chat.ok_or_else(|| ChatStoreError::not_found(id))
    }

    fn replace_title_if(
        &self,
        id: &str,
        title: &str,
        can_replace: impl FnOnce(&Object) -> bool,
        replaced: impl FnOnce(&mut TitleOrigins, &Object),
    ) -> Result<Option<Object>> {
        self.with_title_notice(id, |before| {
            self.shared(&[id], true, |inner| {
                let Some(mut chat) = self.read_chat(inner, id, Policy::Owner)? else { return Ok(None) };
                if !can_replace(&chat) {
                    return Ok(None);
                }
                let next = trim(title);
                let current = title_of(&chat).to_owned();
                if next.is_empty() || next == current {
                    return Ok(None);
                }
                *before = Some(current);
                chat.insert("title", next.into());
                chat.insert("updatedAt", self.now().into());
                self.write_chat_and_meta(inner, &mut chat, &|| Ok(()))?;
                replaced(&mut inner.titles, &chat);
                Ok(Some(chat))
            })
        })
    }

    /// `replaceTitleIfUnchanged(id, expectedTitle, title)`.
    pub fn replace_title_if_unchanged(&self, id: &str, expected: &str, title: &str) -> Result<Option<Object>> {
        self.replace_title_if(id, title, |chat| title_of(chat) == expected, |titles, _| titles.named(id))
    }

    /// `replaceAutoTitle(id, expectedSeed, title, expectedFirstUserMessageId?)`: replace only the
    /// untouched seed, and only while the message it was generated from is still in the chat (a
    /// title that arrives after its prompt was taken back names nothing).
    pub fn replace_auto_title(
        &self,
        id: &str,
        expected_seed: &str,
        title: &str,
        first_user_message_id: Option<&str>,
    ) -> Result<Option<Object>> {
        self.replace_title_if(
            id,
            title,
            |chat| {
                can_replace_generated_chat_title(title_of(chat), expected_seed)
                    && first_user_message_id
                        .is_none_or(|id| messages(chat).iter().any(|m| is_user(m) && message_id(m) == Some(id)))
            },
            |titles, chat| titles.generated(chat, first_user_message_id),
        )
    }

    /// `removeTrailingUserMessage(id, messageId, options?)`: takes back an unanswered prompt.
    ///
    /// `None` when the chat is gone or its last message is no longer that prompt. When the prompt
    /// was the chat's first and named it, the chat gets its earlier title back; a name the person
    /// chose stays.
    pub fn remove_trailing_user_message(
        &self,
        id: &str,
        prompt_id: &str,
        options: TakeBackOptions<'_>,
    ) -> Result<Option<Object>> {
        let assert_current = || {
            if options.is_current.is_some_and(|current| !current()) {
                return Err(ChatStoreError::refused("The renderer document is no longer active."));
            }
            Ok(())
        };
        self.with_title_notice(id, |before| {
            self.shared(&[id], true, |inner| {
                let Some(mut chat) = self.read_chat(inner, id, Policy::Owner)? else { return Ok(None) };
                *before = Some(title_of(&chat).to_owned());
                if options.reject_feature_owned && chat.contains_key("owner") {
                    return Err(ChatStoreError::refused(
                        "This conversation belongs to another Aiden feature and cannot be written from chat.",
                    ));
                }
                assert_current()?;
                let Some(stored) = chat.get_mut("messages").and_then(Value::as_array_mut) else { return Ok(None) };
                let Some(prompt) = stored.pop_if(|last| is_user(last) && message_id(last) == Some(prompt_id)) else {
                    return Ok(None);
                };
                let was_first = !stored.iter().any(is_user);
                if was_first && let Some(title) = inner.titles.title_before(&chat, &prompt) {
                    chat.insert("title", title.into());
                }
                chat.insert("updatedAt", self.now().into());
                // Mark before the write, so a failure or crash after it still leaves the prompt's
                // images to a later sweep.
                self.sweeper.mark_needed().ok();
                self.write_chat_and_meta(inner, &mut chat, &assert_current)?;
                self.sweeper.after_chat_images_dropped();
                if was_first {
                    inner.titles.auto.remove(id);
                }
                Ok(Some(chat))
            })
        })
    }
}

/// `parseForkSuffix`: the `n` of a trailing ` (fork)` / ` (fork n)` suffix (`(fork)` is 1).
fn fork_suffix(title: &str) -> Option<(usize, u64)> {
    let body = title.strip_suffix(')')?;
    let at = body.rfind(" (fork")?;
    let rest = &body[at + " (fork".len()..];
    let n = if rest.is_empty() {
        1
    } else {
        let digits = rest.strip_prefix(' ')?;
        if digits.is_empty() || digits.len() > 6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        digits.parse().ok()?
    };
    Some((at, n))
}

/// `forkTitleBase`: the title a fork suffix was appended to.
fn fork_title_base(title: &str) -> String {
    let stripped = fork_suffix(title).map_or(title, |(at, _)| &title[..at]);
    let base = aiden_shared::js::trim(stripped);
    if !base.is_empty() {
        return base.to_owned();
    }
    let whole = aiden_shared::js::trim(title);
    if whole.is_empty() { "Chat".to_owned() } else { whole.to_owned() }
}

/// `nextForkTitle`: `Title (fork)`, then `Title (fork 2)`, numbered past the highest sibling fork.
pub fn next_fork_title<'a>(source_title: &str, existing: impl IntoIterator<Item = &'a str>) -> String {
    let base = fork_title_base(source_title);
    let mut highest = 0u64;
    for title in existing {
        let Some((_, n)) = fork_suffix(title) else { continue };
        let sibling_base = fork_title_base(title);
        let truncated = title.chars().count() >= MAX_CHAT_TITLE_CHARS && base.starts_with(&sibling_base);
        if sibling_base != base && !truncated {
            continue;
        }
        highest = highest.max(n);
    }
    let suffix = if highest == 0 { " (fork)".to_owned() } else { format!(" (fork {})", highest + 1) };
    let max_base = MAX_CHAT_TITLE_CHARS.saturating_sub(suffix.chars().count()).max(1);
    format!("{}{suffix}", base.chars().take(max_base).collect::<String>())
}
