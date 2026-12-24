//! Live command output, in memory and on demand (`main/services/command-output-hub.ts`).
//!
//! Every running command has one entry with a redacted tail of at most 64 KiB. An open panel
//! subscribes to it and gets joined frames, at most ten a second; a command that nobody looks at
//! sends nothing. Output is redacted here, before anything shortens or shows it, and never leaves
//! this process: it is not part of a chat, a journal or Aiden Remote.
//!
//! Four differences from main:
//!
//! - Each stream (stdout, stderr) has its own redactor, and its unfinished line stands after the
//!   finished ones. Main joins both streams first, so a late change of a stdout line can remove
//!   stderr text and leave the first part of a secret.
//! - Raw pieces wait here until a frame, a new panel or 16 KiB needs them, so a program that
//!   prints byte by byte is not redacted byte by byte.
//! - Nothing starts a new entry but [`CommandOutputHub::begin`]. Main starts one for a late piece
//!   of an evicted command, with a new redactor that no longer knows it is inside a private key.
//! - A command that never ran ([`CommandOutputHub::never_ran`]) is unavailable. Main finishes it as
//!   if it had ended without output.
//!
//! The hub has no clock and no timer: [`CommandOutputHub::append`] says when
//! [`CommandOutputHub::flush_due`] must run.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use aiden_shared::command_output::{
    CommandOutputFrame, CommandOutputFrameKind, CommandOutputRedactor, CommandOutputSnapshot, CommandOutputStatus,
    MAX_COMMAND_TAIL_BYTES, trim_command_output_tail,
};

/// Most commands with a live entry (`MAX_LIVE_COMMANDS`).
pub const MAX_LIVE_COMMANDS: usize = 64;
/// Most finished commands kept for a late look (`MAX_FINISHED_COMMANDS`).
pub const MAX_FINISHED_COMMANDS: usize = 16;
/// Most commands without output remembered by name (`MAX_EVICTED_KEYS`).
pub const MAX_EVICTED_KEYS: usize = 256;
/// Time between two frames of one panel (`COMMAND_OUTPUT_APPEND_INTERVAL_MS`).
pub const COMMAND_OUTPUT_APPEND_INTERVAL_MS: u64 = 100;
/// More new text than this is sent as the whole tail (`MAX_PENDING_APPEND_BYTES`).
pub const MAX_PENDING_APPEND_BYTES: usize = 16 * 1024;
/// Time to the next frame after such a whole tail (`COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS`).
pub const COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS: u64 = 500;

/// The limits of a [`CommandOutputHub`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandOutputHubOptions {
    pub max_live_commands: usize,
    pub max_finished_commands: usize,
    pub max_evicted_keys: usize,
    pub max_tail_bytes: usize,
    pub append_interval_ms: u64,
    pub max_pending_append_bytes: usize,
    pub overflow_backoff_ms: u64,
}

impl Default for CommandOutputHubOptions {
    fn default() -> Self {
        Self {
            max_live_commands: MAX_LIVE_COMMANDS,
            max_finished_commands: MAX_FINISHED_COMMANDS,
            max_evicted_keys: MAX_EVICTED_KEYS,
            max_tail_bytes: MAX_COMMAND_TAIL_BYTES,
            append_interval_ms: COMMAND_OUTPUT_APPEND_INTERVAL_MS,
            max_pending_append_bytes: MAX_PENDING_APPEND_BYTES,
            overflow_backoff_ms: COMMAND_OUTPUT_OVERFLOW_BACKOFF_MS,
        }
    }
}

/// Which output of the command a piece comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandOutputStream {
    Stdout,
    Stderr,
}

/// Takes the frames of one panel. Called with the hub locked, so that frames of two threads stay in
/// order: it may only queue the frame, never call the hub.
pub type CommandOutputSink = Arc<dyn Fn(CommandOutputFrame) + Send + Sync>;

/// One open panel.
#[derive(Clone)]
pub struct CommandOutputSubscriber {
    /// Unique for the panel. Subscribing again with the same id replaces the subscription.
    pub id: String,
    pub send: CommandOutputSink,
}

/// How much the hub holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CommandOutputHubStats {
    pub live: usize,
    pub finished: usize,
    pub subscribers: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Key {
    stream_id: String,
    tool_call_id: String,
}

impl Key {
    fn is(&self, stream_id: &str, tool_call_id: &str) -> bool {
        self.stream_id == stream_id && self.tool_call_id == tool_call_id
    }

    fn frame(&self, kind: CommandOutputFrameKind, text: String, truncated: bool, finished: bool) -> CommandOutputFrame {
        let (stream_id, tool_call_id) = (self.stream_id.clone(), self.tool_call_id.clone());
        CommandOutputFrame { stream_id, tool_call_id, kind, text, truncated, finished }
    }
}

struct Entry {
    key: Key,
    /// Raises with every use; the entry with the lowest one is evicted first.
    used: u64,
    /// Raw pieces in the order they arrived, not redacted yet.
    pending: Vec<(CommandOutputStream, String)>,
    pending_bytes: usize,
    printed: bool,
    redactors: [CommandOutputRedactor; 2],
    /// Finished, redacted lines, without the `dropped` bytes before them.
    lines: String,
    dropped: u64,
}

impl Entry {
    fn new(key: Key, used: u64) -> Self {
        Self {
            key,
            used,
            pending: Vec::new(),
            pending_bytes: 0,
            printed: false,
            redactors: [CommandOutputRedactor::new(), CommandOutputRedactor::new()],
            lines: String::new(),
            dropped: 0,
        }
    }

    fn push(&mut self, stream: CommandOutputStream, text: &str) {
        self.printed = true;
        self.pending_bytes += text.len();
        match self.pending.last_mut() {
            Some((last, pending)) if *last == stream => pending.push_str(text),
            _ => self.pending.push((stream, text.to_owned())),
        }
    }

    /// Redact what is pending, then drop what no longer fits.
    fn settle(&mut self, max_tail_bytes: usize) {
        self.pending_bytes = 0;
        for (stream, text) in std::mem::take(&mut self.pending) {
            self.lines.push_str(&self.redactors[stream as usize].push(&text));
        }
        if self.lines.len() > max_tail_bytes {
            let mut start = self.lines.len() - max_tail_bytes;
            while !self.lines.is_char_boundary(start) {
                start += 1;
            }
            self.lines.drain(..start);
            self.dropped += start as u64;
        }
    }

    /// Where the finished lines end, counted from the start of the output.
    fn end(&self) -> u64 {
        self.dropped + self.lines.len() as u64
    }

    /// The lines that have no end yet.
    fn open(&self) -> String {
        self.redactors.iter().map(CommandOutputRedactor::open_line).collect()
    }

    /// The tail as a panel shows it, and whether anything before it is gone.
    fn shown(&self, max_tail_bytes: usize) -> (String, bool) {
        let tail = trim_command_output_tail(&format!("{}{}", self.lines, self.open()), max_tail_bytes);
        (tail.text, self.dropped > 0 || tail.trimmed)
    }
}

struct Finished {
    key: Key,
    text: String,
    truncated: bool,
}

struct Subscription {
    key: Key,
    subscriber: CommandOutputSubscriber,
    /// What the panel has: every line up to here, and these open ones.
    end: u64,
    open: String,
    /// When the next frame is due.
    due_ms: Option<u64>,
    backoff: bool,
}

impl Subscription {
    /// The frame that brings the panel up to date, if anything changed.
    fn frame(
        &mut self,
        entry: &Entry,
        options: &CommandOutputHubOptions,
        finished: bool,
    ) -> Option<CommandOutputFrame> {
        let open = entry.open();
        // Text to add behind what the panel shows, unless a shown line changed or was dropped.
        let added = self.end.checked_sub(entry.dropped).and_then(|start| {
            let new = format!("{}{open}", &entry.lines[start as usize..]);
            new.strip_prefix(self.open.as_str()).map(str::to_owned)
        });
        let news = added.as_ref().map_or(entry.end() - self.end, |added| added.len() as u64);
        let overflow = news > options.max_pending_append_bytes as u64;
        self.end = entry.end();
        self.open = open;
        self.backoff = overflow;
        let (text, truncated) = entry.shown(options.max_tail_bytes);
        match added {
            Some(added) if !overflow => {
                let kind = match (added.is_empty(), finished) {
                    (true, false) => return None,
                    (true, true) => CommandOutputFrameKind::Finished,
                    (false, _) => CommandOutputFrameKind::Append,
                };
                Some(self.key.frame(kind, added, truncated, finished))
            }
            _ => Some(self.key.frame(CommandOutputFrameKind::Replace, text, truncated, finished)),
        }
    }
}

type Deliveries = Vec<(CommandOutputSink, CommandOutputFrame)>;

#[derive(Default)]
struct Inner {
    options: CommandOutputHubOptions,
    uses: u64,
    live: Vec<Entry>,
    /// Least recently used first.
    finished: VecDeque<Finished>,
    /// Commands whose output is not here, and why: evicted, or it never ran.
    gone: VecDeque<(Key, CommandOutputStatus)>,
    subscriptions: Vec<Subscription>,
}

impl Inner {
    fn live(&mut self, stream_id: &str, tool_call_id: &str) -> Option<usize> {
        let at = self.live.iter().position(|entry| entry.key.is(stream_id, tool_call_id))?;
        self.uses += 1;
        self.live[at].used = self.uses;
        Some(at)
    }

    fn remember_gone(&mut self, key: Key, why: CommandOutputStatus) {
        self.gone.push_back((key, why));
        while self.gone.len() > self.options.max_evicted_keys {
            self.gone.pop_front();
        }
    }

    /// End every subscription that `ends` names, with a last frame made by `last`.
    fn settle_subscriptions(
        &mut self,
        ends: impl Fn(&Key) -> bool,
        mut last: impl FnMut(&mut Subscription) -> Option<CommandOutputFrame>,
    ) -> Deliveries {
        let (ended, kept): (Vec<_>, Vec<_>) =
            std::mem::take(&mut self.subscriptions).into_iter().partition(|sub| ends(&sub.key));
        self.subscriptions = kept;
        ended
            .into_iter()
            .filter_map(|mut sub| last(&mut sub).map(|frame| (Arc::clone(&sub.subscriber.send), frame)))
            .collect()
    }

    fn finish(&mut self, stream_id: &str, tool_call_id: &str) -> Deliveries {
        let Some(at) = self.live(stream_id, tool_call_id) else {
            return self.settle_subscriptions(|key| key.is(stream_id, tool_call_id), unavailable);
        };
        let mut entry = self.live.swap_remove(at);
        let options = self.options;
        entry.settle(options.max_tail_bytes);
        let deliveries = self.settle_subscriptions(|key| *key == entry.key, |sub| sub.frame(&entry, &options, true));
        let (text, truncated) = entry.shown(options.max_tail_bytes);
        self.finished.push_back(Finished { key: entry.key, text, truncated });
        while self.finished.len() > options.max_finished_commands {
            if let Some(oldest) = self.finished.pop_front() {
                self.remember_gone(oldest.key, CommandOutputStatus::Evicted);
            }
        }
        deliveries
    }

    fn never_ran(&mut self, stream_id: &str, tool_call_id: &str) -> Deliveries {
        self.live.retain(|entry| !entry.key.is(stream_id, tool_call_id));
        let key = Key { stream_id: stream_id.to_owned(), tool_call_id: tool_call_id.to_owned() };
        self.remember_gone(key, CommandOutputStatus::Unavailable);
        self.settle_subscriptions(|key| key.is(stream_id, tool_call_id), unavailable)
    }
}

/// The last frame of a panel whose command never ran here. Main sends "finished", which its panel
/// shows as "Command finished with no output."
fn unavailable(sub: &mut Subscription) -> Option<CommandOutputFrame> {
    Some(sub.key.frame(CommandOutputFrameKind::Unavailable, String::new(), false, true))
}

/// The output of the commands that run in this process.
#[derive(Default)]
pub struct CommandOutputHub {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for CommandOutputHub {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Counts only: the text is a program's output.
        self.stats().fmt(f)
    }
}

fn deliver(deliveries: Deliveries) {
    for (send, frame) in deliveries {
        send(frame);
    }
}

impl CommandOutputHub {
    pub fn new(options: CommandOutputHubOptions) -> Self {
        Self { inner: Mutex::new(Inner { options, ..Inner::default() }) }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn stats(&self) -> CommandOutputHubStats {
        let inner = self.lock();
        CommandOutputHubStats {
            live: inner.live.len(),
            finished: inner.finished.len(),
            subscribers: inner.subscriptions.len(),
        }
    }

    /// The command starts. A panel that waits for it stays subscribed.
    pub fn begin(&self, stream_id: &str, tool_call_id: &str) {
        let mut inner = self.lock();
        if inner.live(stream_id, tool_call_id).is_some() {
            return;
        }
        inner.finished.retain(|entry| !entry.key.is(stream_id, tool_call_id));
        inner.gone.retain(|(key, _)| !key.is(stream_id, tool_call_id));
        let key = Key { stream_id: stream_id.to_owned(), tool_call_id: tool_call_id.to_owned() };
        let used = inner.uses;
        inner.live.push(Entry::new(key, used));
        let mut deliveries = Deliveries::new();
        while inner.live.len() > inner.options.max_live_commands {
            let oldest = inner.live.iter().enumerate().min_by_key(|(_, entry)| entry.used).map(|(at, _)| at);
            let Some(oldest) = oldest else { break };
            let entry = inner.live.swap_remove(oldest);
            let gone = entry.dropped > 0;
            deliveries.extend(inner.settle_subscriptions(
                |key| *key == entry.key,
                |sub| Some(sub.key.frame(CommandOutputFrameKind::Evicted, String::new(), gone, true)),
            ));
            inner.remember_gone(entry.key, CommandOutputStatus::Evicted);
        }
        deliver(deliveries);
    }

    /// A piece of output arrived at `now_ms`. Returns the milliseconds after which
    /// [`Self::flush_due`] must run, when no earlier call is due. Output of a command without an
    /// entry is ignored.
    pub fn append(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        stream: CommandOutputStream,
        text: &str,
        now_ms: u64,
    ) -> Option<u64> {
        if text.is_empty() {
            return None;
        }
        let mut inner = self.lock();
        let at = inner.live(stream_id, tool_call_id)?;
        let options = inner.options;
        let entry = &mut inner.live[at];
        entry.push(stream, text);
        if entry.pending_bytes >= options.max_pending_append_bytes {
            entry.settle(options.max_tail_bytes);
        }
        let mut wait = None;
        let subscriptions = inner.subscriptions.iter_mut().filter(|sub| sub.key.is(stream_id, tool_call_id));
        for sub in subscriptions.filter(|sub| sub.due_ms.is_none()) {
            let delay = if sub.backoff { options.overflow_backoff_ms } else { options.append_interval_ms };
            sub.due_ms = Some(now_ms.saturating_add(delay));
            wait = Some(wait.map_or(delay, |wait: u64| wait.min(delay)));
        }
        wait
    }

    /// Send every frame that is due at `now_ms`. Returns the milliseconds to the next one.
    pub fn flush_due(&self, now_ms: u64) -> Option<u64> {
        let mut deliveries = Deliveries::new();
        let mut wait: Option<u64> = None;
        let mut inner = self.lock();
        let options = inner.options;
        let Inner { live, subscriptions, .. } = &mut *inner;
        for sub in subscriptions {
            let Some(due) = sub.due_ms else { continue };
            if due > now_ms {
                let left = due - now_ms;
                wait = Some(wait.map_or(left, |wait| wait.min(left)));
                continue;
            }
            sub.due_ms = None;
            let Some(entry) = live.iter_mut().find(|entry| entry.key == sub.key) else { continue };
            entry.settle(options.max_tail_bytes);
            if let Some(frame) = sub.frame(entry, &options, false) {
                deliveries.push((Arc::clone(&sub.subscriber.send), frame));
            }
        }
        deliver(deliveries);
        wait
    }

    /// The command ended: send each panel the rest now, and keep the tail for a late look.
    pub fn finish(&self, stream_id: &str, tool_call_id: &str) {
        let mut inner = self.lock();
        deliver(inner.finish(stream_id, tool_call_id));
    }

    /// The call ended before its command ran: the person said no, a hook refused it, or its
    /// arguments were cut off.
    pub fn never_ran(&self, stream_id: &str, tool_call_id: &str) {
        let mut inner = self.lock();
        deliver(inner.never_ran(stream_id, tool_call_id));
    }

    /// The generation ended (`releaseStream`): nothing of it is live or waited for any more.
    pub fn release_stream(&self, stream_id: &str) {
        let mut inner = self.lock();
        let live: Vec<(String, bool)> = inner
            .live
            .iter()
            .filter(|entry| entry.key.stream_id == stream_id)
            .map(|entry| (entry.key.tool_call_id.clone(), entry.printed))
            .collect();
        let mut deliveries = Deliveries::new();
        for (tool_call_id, printed) in live {
            // Its end was never announced. Without output nobody knows whether it ran at all.
            deliveries.extend(if printed {
                inner.finish(stream_id, &tool_call_id)
            } else {
                inner.never_ran(stream_id, &tool_call_id)
            });
        }
        deliveries.extend(inner.settle_subscriptions(|key| key.stream_id == stream_id, unavailable));
        deliver(deliveries);
    }

    /// Open a panel. The snapshot is what it shows now; frames follow while the command runs.
    ///
    /// `may_begin` says that the generation still runs, so that a command without an entry may
    /// start later and the panel waits for it. Without it such a command is unavailable.
    pub fn subscribe(
        &self,
        stream_id: &str,
        tool_call_id: &str,
        subscriber: CommandOutputSubscriber,
        may_begin: bool,
    ) -> CommandOutputSnapshot {
        let mut inner = self.lock();
        let max_tail_bytes = inner.options.max_tail_bytes;
        inner.unsubscribe(stream_id, tool_call_id, &subscriber.id);
        let ended = |status, text, truncated| CommandOutputSnapshot { status, text, truncated, finished: true };
        if let Some(at) = inner.finished.iter().position(|entry| entry.key.is(stream_id, tool_call_id))
            && let Some(entry) = inner.finished.remove(at)
        {
            let snapshot = ended(CommandOutputStatus::Finished, entry.text.clone(), entry.truncated);
            inner.finished.push_back(entry);
            return snapshot;
        }
        let live = inner.live(stream_id, tool_call_id);
        if live.is_none() {
            if let Some((_, why)) = inner.gone.iter().find(|(key, _)| key.is(stream_id, tool_call_id)) {
                return ended(*why, String::new(), false);
            }
            if !may_begin {
                return ended(CommandOutputStatus::Unavailable, String::new(), false);
            }
        }
        let mut subscription = Subscription {
            key: Key { stream_id: stream_id.to_owned(), tool_call_id: tool_call_id.to_owned() },
            subscriber,
            end: 0,
            open: String::new(),
            due_ms: None,
            backoff: false,
        };
        let (text, truncated) = match live {
            Some(at) => {
                let entry = &mut inner.live[at];
                entry.settle(max_tail_bytes);
                (subscription.end, subscription.open) = (entry.end(), entry.open());
                entry.shown(max_tail_bytes)
            }
            None => (String::new(), false),
        };
        inner.subscriptions.push(subscription);
        CommandOutputSnapshot { status: CommandOutputStatus::Live, text, truncated, finished: false }
    }

    /// The panel closed.
    pub fn unsubscribe(&self, stream_id: &str, tool_call_id: &str, id: &str) {
        self.lock().unsubscribe(stream_id, tool_call_id, id);
    }
}

impl Inner {
    fn unsubscribe(&mut self, stream_id: &str, tool_call_id: &str, id: &str) {
        self.subscriptions.retain(|sub| !(sub.subscriber.id == id && sub.key.is(stream_id, tool_call_id)));
    }
}
