//! Tells a lead chat when the chats it started finish (`main/services/chat-orchestration/completion-delivery.ts`).

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex};

use aiden_goals::prompts::fence_as_data;
use aiden_json::{Object, Value};
use indexmap::IndexSet;
use sha2::{Digest as _, Sha256};

use super::links::{ChatLink, ChatLinkOwed, ChatLinkRunEnd, ChatLinkStore};
use super::service::ChildChatRunEnded;

/// Chats that end within this long of the first share one notice.
pub const CHILD_COMPLETION_GROUP_MS: u64 = 10_000;
/// The most of a reply a notice carries; the lead reads the rest with `child_chats read`.
pub const CHILD_COMPLETION_REPLY_CHARS: usize = 4_000;
/// Hourly wake cap matching `MAX_WAKES_PER_CHAT_PER_HOUR`.
pub const MAX_WAKES_PER_CHAT_PER_HOUR: usize = 6;
const BOT_TURN_WINDOW_MS: u64 = 60 * 60 * 1_000;
pub const BOT_CHAT_ENDING_REQUEST_PREFIX: &str = "routine:chatdone:";
pub const BOT_WORKSPACE_CHATS_TOOL_NAME: &str = "workspace_chats";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompletionNoticeOutcome {
    Delivered { message_id: String },
    Queued { message_id: String },
    Recorded { message_id: String, reason: String },
    Dropped { reason: String, gone: bool },
}

impl CompletionNoticeOutcome {
    pub fn is_dropped(&self) -> bool {
        matches!(self, Self::Dropped { .. })
    }

    pub fn is_gone(&self) -> bool {
        matches!(self, Self::Dropped { gone: true, .. })
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ChildCompletionNoticePost {
    pub chat_id: String,
    pub notice: Value,
    pub text: String,
    pub wake: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BotChatEndingDelivery {
    pub bot_id: String,
    pub lead_chat_id: String,
    pub request_id: String,
    pub label: String,
    pub text: String,
}

pub type PostNoticeFn = Arc<
    dyn Fn(ChildCompletionNoticePost) -> Pin<Box<dyn Future<Output = Result<CompletionNoticeOutcome, String>> + Send>>
        + Send
        + Sync,
>;
pub type ToBotFn = Arc<
    dyn Fn(BotChatEndingDelivery) -> Pin<Box<dyn Future<Output = Result<CompletionNoticeOutcome, String>> + Send>>
        + Send
        + Sync,
>;
pub type LastReplyFn = Arc<dyn Fn(String) -> Pin<Box<dyn Future<Output = Option<String>> + Send>> + Send + Sync>;

pub trait CompletionTimerScheduler: Send + Sync {
    fn schedule(&self, delay_ms: u64, on_fire: Arc<dyn Fn() + Send + Sync>) -> u64;
    fn cancel(&self, handle: u64);
}

pub struct TokioCompletionTimerScheduler {
    next_id: Mutex<u64>,
    handles: Mutex<HashMap<u64, tokio::task::AbortHandle>>,
}

impl TokioCompletionTimerScheduler {
    pub fn new() -> Self {
        Self { next_id: Mutex::new(1), handles: Mutex::new(HashMap::new()) }
    }
}

impl Default for TokioCompletionTimerScheduler {
    fn default() -> Self {
        Self::new()
    }
}

impl CompletionTimerScheduler for TokioCompletionTimerScheduler {
    fn schedule(&self, delay_ms: u64, on_fire: Arc<dyn Fn() + Send + Sync>) -> u64 {
        let id = {
            let mut next = self.next_id.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = *next;
            *next += 1;
            id
        };
        let handle = tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(delay_ms)).await;
            on_fire();
        })
        .abort_handle();
        self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(id, handle);
        id
    }

    fn cancel(&self, handle: u64) {
        if let Some(abort) = self.handles.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&handle) {
            abort.abort();
        }
    }
}

pub type CompletionErrorFn = Arc<dyn Fn(&str) + Send + Sync>;

pub struct ChildChatCompletionDeps {
    pub links: Arc<ChatLinkStore>,
    pub post: PostNoticeFn,
    pub to_bot: Option<ToBotFn>,
    pub last_reply: LastReplyFn,
    pub scheduler: Arc<dyn CompletionTimerScheduler>,
    pub now: Arc<dyn Fn() -> u64 + Send + Sync>,
    pub on_error: Option<CompletionErrorFn>,
}

struct GroupEntry {
    timer: u64,
    chats: IndexSet<String>,
}

pub struct ChildChatCompletions {
    deps: ChildChatCompletionDeps,
    groups: Mutex<HashMap<String, GroupEntry>>,
    quiet: Mutex<HashSet<String>>,
    bot_turns: Mutex<HashMap<String, Vec<u64>>>,
    bot_tell_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl ChildChatCompletions {
    pub fn new(deps: ChildChatCompletionDeps) -> Arc<Self> {
        Arc::new(Self {
            deps,
            groups: Mutex::new(HashMap::new()),
            quiet: Mutex::new(HashSet::new()),
            bot_turns: Mutex::new(HashMap::new()),
            bot_tell_locks: Mutex::new(HashMap::new()),
        })
    }

    pub async fn run_ended(self: &Arc<Self>, event: ChildChatRunEnded) {
        self.deps.links.restore().await;
        let Some(link) = self.deps.links.get(&event.chat_id) else {
            return;
        };
        if link.lead_chat_id != event.lead_chat_id || link.run_id.as_deref() != Some(event.run_id.as_str()) {
            return;
        }
        if link.delivered.iter().any(|id| id == &event.run_id) {
            return;
        }
        let now = (self.deps.now)();
        if let Err(err) = self
            .deps
            .links
            .update(&event.chat_id, |draft| {
                draft.owed = Some(ChatLinkOwed { run_id: event.run_id.clone(), end: event.end, at: now });
            })
            .await
        {
            self.report_error(&err);
            return;
        }
        if link.lead_bot_id.is_some() && self.deps.to_bot.is_none() {
            return;
        }
        let mut groups = self.groups.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(group) = groups.get_mut(&event.lead_chat_id) {
            group.chats.insert(event.chat_id);
            return;
        }
        let mut chats = IndexSet::new();
        chats.insert(event.chat_id);
        let me = Arc::clone(self);
        let lead_id = event.lead_chat_id.clone();
        let timer = self.deps.scheduler.schedule(
            CHILD_COMPLETION_GROUP_MS,
            Arc::new(move || {
                let me = Arc::clone(&me);
                let lead_id = lead_id.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let _ = me.flush(&lead_id).await;
                    });
                }
            }),
        );
        groups.insert(event.lead_chat_id, GroupEntry { timer, chats });
    }

    pub fn quiet_lead(&self, lead_chat_id: &str) {
        self.quiet.lock().unwrap_or_else(std::sync::PoisonError::into_inner).insert(lead_chat_id.to_owned());
    }

    pub fn resume_lead(&self, lead_chat_id: &str) {
        self.quiet.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(lead_chat_id);
    }

    pub fn is_quiet(&self, lead_chat_id: &str) -> bool {
        self.quiet.lock().unwrap_or_else(std::sync::PoisonError::into_inner).contains(lead_chat_id)
    }

    pub async fn recover_owed(self: &Arc<Self>) {
        self.deps.links.restore().await;
        let mut by_lead: indexmap::IndexMap<String, Vec<String>> = indexmap::IndexMap::new();
        for link in self.deps.links.all() {
            let Some(owed) = &link.owed else { continue };
            if link.delivered.iter().any(|id| id == &owed.run_id) {
                continue;
            }
            if link.lead_bot_id.is_some() && self.deps.to_bot.is_none() {
                continue;
            }
            let mut groups = self.groups.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(group) = groups.get_mut(&link.lead_chat_id) {
                group.chats.insert(link.child_chat_id);
                continue;
            }
            drop(groups);
            by_lead.entry(link.lead_chat_id).or_default().push(link.child_chat_id);
        }

        for (lead_chat_id, chat_ids) in by_lead {
            let owed = self.still_owed(&chat_ids, &lead_chat_id);
            if owed.is_empty() {
                continue;
            }
            if owed[0].0.lead_bot_id.is_some() {
                let _ = self.tell_bot(&lead_chat_id).await;
                continue;
            }
            let replies = self.collect_replies(&owed).await;
            let post = ChildCompletionNoticePost {
                chat_id: lead_chat_id.clone(),
                notice: notice_for(&owed),
                text: notice_text(&owed, &replies, &CHAT_VOICE),
                wake: false,
            };
            match (self.deps.post)(post).await {
                Ok(outcome) => self.settle(&owed, &outcome).await,
                Err(err) => self.report_error(&err),
            }
        }
    }

    pub async fn flush(self: &Arc<Self>, lead_chat_id: &str) -> Option<CompletionNoticeOutcome> {
        let group = {
            let mut groups = self.groups.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            groups.remove(lead_chat_id)
        }?;
        self.deps.scheduler.cancel(group.timer);
        let chat_ids: Vec<String> = group.chats.into_iter().collect();
        let owed = self.still_owed(&chat_ids, lead_chat_id);
        if owed.is_empty() {
            return None;
        }
        if owed[0].0.lead_bot_id.is_some() {
            return Some(self.tell_bot(lead_chat_id).await);
        }
        let replies = self.collect_replies(&owed).await;
        let wake = !self.is_quiet(lead_chat_id);
        let post = ChildCompletionNoticePost {
            chat_id: lead_chat_id.to_owned(),
            notice: notice_for(&owed),
            text: notice_text(&owed, &replies, &CHAT_VOICE),
            wake,
        };
        match (self.deps.post)(post).await {
            Ok(outcome) => {
                self.settle(&owed, &outcome).await;
                Some(outcome)
            }
            Err(err) => {
                self.report_error(&err);
                None
            }
        }
    }

    fn owed_to(&self, lead_chat_id: &str) -> Vec<(ChatLink, ChatLinkOwed)> {
        let chat_ids: Vec<String> = self
            .deps
            .links
            .all()
            .into_iter()
            .filter(|l| l.lead_chat_id == lead_chat_id)
            .map(|l| l.child_chat_id)
            .collect();
        self.still_owed(&chat_ids, lead_chat_id)
    }

    async fn tell_bot(self: &Arc<Self>, lead_chat_id: &str) -> CompletionNoticeOutcome {
        let lock = {
            let mut map = self.bot_tell_locks.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(lead_chat_id.to_owned()).or_insert_with(|| Arc::new(tokio::sync::Mutex::new(()))).clone()
        };
        let _guard = lock.lock().await;
        self.tell_bot_now(lead_chat_id).await
    }

    fn tell_bot_now<'a>(
        self: &'a Arc<Self>,
        lead_chat_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = CompletionNoticeOutcome> + Send + 'a>> {
        Box::pin(async move {
            let owed = self.owed_to(lead_chat_id);
            if owed.is_empty() {
                return CompletionNoticeOutcome::Recorded {
                    message_id: String::new(),
                    reason: "not-waking".to_owned(),
                };
            }
            if self.is_quiet(lead_chat_id) {
                let outcome =
                    CompletionNoticeOutcome::Recorded { message_id: String::new(), reason: "not-waking".to_owned() };
                self.settle(&owed, &outcome).await;
                return outcome;
            }
            let now = (self.deps.now)();
            let since = now.saturating_sub(BOT_TURN_WINDOW_MS);
            let recent: Vec<u64> = {
                let mut map = self.bot_turns.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let list = map.entry(lead_chat_id.to_owned()).or_default();
                list.retain(|&at| at > since);
                list.clone()
            };
            if recent.len() >= MAX_WAKES_PER_CHAT_PER_HOUR {
                let oldest = recent[0];
                let delay = oldest.saturating_add(BOT_TURN_WINDOW_MS).saturating_sub(now);
                let chats: IndexSet<String> = owed.iter().map(|(l, _)| l.child_chat_id.clone()).collect();
                let mut groups = self.groups.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !groups.contains_key(lead_chat_id) {
                    let me = Arc::clone(self);
                    let lead_id = lead_chat_id.to_owned();
                    let timer = self.deps.scheduler.schedule(
                        delay,
                        Arc::new(move || {
                            let me = Arc::clone(&me);
                            let lead_id = lead_id.clone();
                            if let Ok(handle) = tokio::runtime::Handle::try_current() {
                                handle.spawn(async move {
                                    let _ = me.flush(&lead_id).await;
                                });
                            }
                        }),
                    );
                    groups.insert(lead_chat_id.to_owned(), GroupEntry { timer, chats });
                }
                drop(groups);
                return CompletionNoticeOutcome::Dropped { reason: "wake-budget".to_owned(), gone: false };
            }
            let Some(to_bot) = &self.deps.to_bot else {
                return CompletionNoticeOutcome::Dropped { reason: "unavailable".to_owned(), gone: false };
            };
            let replies = self.collect_replies(&owed).await;
            let mut runs: Vec<String> =
                owed.iter().map(|(link, o)| format!("{}:{}", link.child_chat_id, o.run_id)).collect();
            runs.sort();
            let mut hasher = Sha256::new();
            hasher.update(runs.join("\n").as_bytes());
            let digest = hasher.finalize();
            let mut hex = String::with_capacity(32);
            for byte in &digest[..16] {
                hex.push_str(&format!("{byte:02x}"));
            }
            let bot_id = owed[0].0.lead_bot_id.clone().unwrap_or_default();
            let notice = notice_for(&owed);
            let label = notice
                .as_object()
                .and_then(|o| o.get("title"))
                .and_then(Value::as_str)
                .unwrap_or("Started chat ended")
                .to_owned();
            let delivery = BotChatEndingDelivery {
                bot_id,
                lead_chat_id: lead_chat_id.to_owned(),
                request_id: format!("{BOT_CHAT_ENDING_REQUEST_PREFIX}{hex}"),
                label,
                text: notice_text(&owed, &replies, &BOT_VOICE),
            };
            let outcome = match to_bot(delivery).await {
                Ok(outcome) => outcome,
                Err(err) => {
                    self.report_error(&err);
                    return CompletionNoticeOutcome::Dropped { reason: "error".to_owned(), gone: false };
                }
            };
            if !outcome.is_dropped() {
                let mut map = self.bot_turns.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let mut next = recent;
                next.push((self.deps.now)());
                map.insert(lead_chat_id.to_owned(), next);
            }
            self.settle(&owed, &outcome).await;
            outcome
        })
    }

    fn still_owed(&self, chat_ids: &[String], lead_chat_id: &str) -> Vec<(ChatLink, ChatLinkOwed)> {
        let mut owed = Vec::new();
        for chat_id in chat_ids {
            if let Some(link) = self.deps.links.get(chat_id)
                && link.lead_chat_id == lead_chat_id
                && let Some(o) = link.owed.clone()
                && !link.delivered.iter().any(|id| id == &o.run_id)
            {
                owed.push((link, o));
            }
        }
        owed
    }

    async fn collect_replies(&self, owed: &[(ChatLink, ChatLinkOwed)]) -> Vec<Option<String>> {
        let futs = owed.iter().map(|(link, _)| (self.deps.last_reply)(link.child_chat_id.clone()));
        futures_util::future::join_all(futs).await
    }

    async fn settle(&self, owed: &[(ChatLink, ChatLinkOwed)], outcome: &CompletionNoticeOutcome) {
        let delivered = !outcome.is_dropped();
        if !delivered && !outcome.is_gone() {
            return;
        }
        for (link, o) in owed {
            drop(
                self.deps
                    .links
                    .update(&link.child_chat_id, |draft| {
                        if delivered && !draft.delivered.iter().any(|id| id == &o.run_id) {
                            draft.delivered.push(o.run_id.clone());
                        }
                        if draft.owed.as_ref().is_some_and(|cur| cur.run_id == o.run_id) {
                            draft.owed = None;
                        }
                    })
                    .await,
            );
        }
    }

    fn report_error(&self, err: &str) {
        if let Some(cb) = &self.deps.on_error {
            cb(err);
        }
    }
}

fn end_words(end: ChatLinkRunEnd) -> &'static str {
    match end {
        ChatLinkRunEnd::Done => "finished",
        ChatLinkRunEnd::Stopped => "was stopped",
        ChatLinkRunEnd::Failed => "stopped with an error",
        ChatLinkRunEnd::Interrupted => "was interrupted",
    }
}

fn notice_for(links: &[(ChatLink, ChatLinkOwed)]) -> Value {
    let troubled = links.iter().any(|(_, o)| matches!(o.end, ChatLinkRunEnd::Failed | ChatLinkRunEnd::Interrupted));
    let tone = if troubled {
        "failure"
    } else if links.iter().all(|(_, o)| o.end == ChatLinkRunEnd::Done) {
        "success"
    } else {
        "info"
    };
    let title = if links.len() == 1 {
        format!("“{}” {}", links[0].0.title, end_words(links[0].1.end))
    } else {
        let verb = if troubled { "ended" } else { "finished" };
        format!("{} started chats {verb}", links.len())
    };
    let summary = if links.len() == 1 {
        String::new()
    } else {
        links.iter().map(|(link, o)| format!("{}: {}", link.title, end_words(o.end))).collect::<Vec<_>>().join(" · ")
    };
    let outside = links.iter().any(|(link, _)| link.child_tainted);
    let mut raw = Object::new();
    raw.insert("version", Value::Number(1.0));
    raw.insert("source", Value::from("chat"));
    raw.insert("tone", Value::from(tone));
    raw.insert("title", Value::from(title));
    raw.insert("summary", Value::from(summary));
    if outside {
        raw.insert("outside", Value::Bool(true));
    }
    let candidate = Value::Object(raw);
    aiden_chats::message_fields::parse_agent_notice_v1(Some(&candidate)).unwrap_or(candidate)
}

struct NoticeVoice {
    one: &'static str,
    many: &'static str,
    tool: &'static str,
}

const CHAT_VOICE: NoticeVoice = NoticeVoice {
    one: "A chat this chat started has ended.",
    many: "Chats this chat started have ended.",
    tool: "child_chats",
};

const BOT_VOICE: NoticeVoice = NoticeVoice {
    one: "A chat you started has ended.",
    many: "Chats you started have ended.",
    tool: BOT_WORKSPACE_CHATS_TOOL_NAME,
};

fn truncate_chars(text: &str, max_chars: usize) -> (String, bool) {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() > max_chars { (chars[..max_chars].iter().collect(), true) } else { (text.to_owned(), false) }
}

fn notice_text(links: &[(ChatLink, ChatLinkOwed)], replies: &[Option<String>], voice: &NoticeVoice) -> String {
    let mut parts = vec![if links.len() == 1 { voice.one } else { voice.many }.to_owned()];
    for (index, (link, o)) in links.iter().enumerate() {
        parts.push(format!("“{}” (chat_id {}) {}.", link.title, link.child_chat_id, end_words(o.end)));
        if let Some(res) = &link.result {
            let pretty = serde_json::from_str::<serde_json::Value>(&aiden_json::to_string(&res.value))
                .and_then(|v| serde_json::to_string_pretty(&v))
                .unwrap_or_else(|_| aiden_json::to_string(&res.value));
            let (text, cut) = truncate_chars(&pretty, CHILD_COMPLETION_REPLY_CHARS);
            let label = if cut {
                format!("Its submitted result (JSON; cut, use {} wait or read for all of it)", voice.tool)
            } else {
                "Its submitted result (JSON)".to_owned()
            };
            parts.push(fence_as_data(&label, &text));
        } else if link.result_schema.is_some() {
            parts.push("It hasn't submitted a result yet.".to_owned());
        }
        if let Some(Some(reply)) = replies.get(index)
            && !reply.is_empty()
        {
            let (text, cut) = truncate_chars(reply, CHILD_COMPLETION_REPLY_CHARS);
            let label = if cut {
                format!("Its last reply (cut; use {} read for the rest)", voice.tool)
            } else {
                "Its last reply".to_owned()
            };
            parts.push(fence_as_data(&label, &text));
        }
    }
    parts.push(format!(
        "Carry on with your task: read or send to these chats with {}, or tell the person what they found.",
        voice.tool
    ));
    parts.join("\n\n")
}
