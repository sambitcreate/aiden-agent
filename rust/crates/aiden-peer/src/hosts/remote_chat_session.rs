//! 1:1 Rust port of `renderer/lib/hosts/remote-chat-session.ts`:
//! One open remote chat — its paged transcript, live run translated from the host's
//! stream, host availability, serialized window reads, frame-batched run notifications,
//! and reconnect generation fencing.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use tokio::sync::Notify;

use crate::hosts::host_chat_adapter::{
    HostAvailability, HostChatAdapter, HostChatError, HostChatObserver, HostChatStatus, HostChatWindowRequest,
    Unsubscribe,
};
use crate::hosts::remote_chat_mapper::{
    RemoteTranscript, empty_remote_transcript, merge_newest_window, merge_older_window,
};
use crate::hosts::remote_stream_translator::{
    RemoteRunStep, RemoteRunView, apply_remote_run_event, apply_remote_run_stream_state, apply_remote_run_subscription,
    hand_off_remote_run, initial_remote_run_view,
};
use crate::types::{PeerRunEvent, PeerRunStreamState, PeerRunSubscription};

/// Frame scheduler: calls `flush` on the next frame and returns a cancel handle.
pub type FrameScheduler = Arc<dyn Fn(Box<dyn FnOnce() + Send>) -> Box<dyn FnOnce() + Send> + Send + Sync>;

/// Where the last-known transcript survives the view.
pub trait RemoteTranscriptCache: Send + Sync {
    fn read(&self) -> Option<RemoteTranscript>;
    fn write(&self, transcript: &RemoteTranscript);
}

/// Snapshot of an open remote chat session (`RemoteChatSnapshot`).
#[derive(Debug, Clone)]
pub struct RemoteChatSnapshot {
    pub host_id: String,
    pub chat_id: String,
    pub status: HostChatStatus,
    pub transcript: RemoteTranscript,
    pub loaded: bool,
    pub loading: bool,
    pub loading_older: bool,
    pub stale: bool,
    pub error: Option<String>,
    pub run: RemoteRunView,
}

/// Construction options (`RemoteChatSessionOptions`).
pub struct RemoteChatSessionOptions {
    pub adapter: Arc<dyn HostChatAdapter>,
    pub chat_id: String,
    pub cache: Option<Arc<dyn RemoteTranscriptCache>>,
    pub frame: Option<FrameScheduler>,
}

fn is_revision_conflict(error: &HostChatError) -> bool {
    error.remote_code.as_deref() == Some("revision_conflict") || error.status == Some(409)
}

enum SessionTask {
    Refresh,
    LoadOlder(Arc<Notify>),
}

struct SessionState {
    snapshot: RemoteChatSnapshot,
    listeners: Vec<(u64, Arc<dyn Fn() + Send + Sync>)>,
    next_listener_id: u64,
    disposed: bool,
    started: bool,
    refresh_queued: bool,
    last_marked: Option<String>,
    cleanups: Vec<Unsubscribe>,
    frame_pending: bool,
    cancel_frame: Option<Box<dyn FnOnce() + Send>>,
    queue: VecDeque<SessionTask>,
    running_queue: bool,
    idle_notify: Arc<Notify>,
}

/// Framework-free open remote chat session (`RemoteChatSession`).
pub struct RemoteChatSession {
    adapter: Arc<dyn HostChatAdapter>,
    chat_id: String,
    cache: Option<Arc<dyn RemoteTranscriptCache>>,
    frame: Option<FrameScheduler>,
    state: Mutex<SessionState>,
}

impl RemoteChatSession {
    pub fn new(options: RemoteChatSessionOptions) -> Arc<Self> {
        let cached = options.cache.as_ref().and_then(|c| c.read());
        let status = options.adapter.status();
        let matched_cache = cached.filter(|c| c.chat_id == options.chat_id);
        let loaded = matched_cache.is_some();
        let transcript = matched_cache.unwrap_or_else(|| empty_remote_transcript(&options.chat_id));
        let snapshot = RemoteChatSnapshot {
            host_id: options.adapter.host_id().to_owned(),
            chat_id: options.chat_id.clone(),
            stale: status.availability != HostAvailability::Online,
            status,
            transcript,
            loaded,
            loading: false,
            loading_older: false,
            error: None,
            run: initial_remote_run_view(None, Some(options.chat_id.clone())),
        };
        Arc::new(Self {
            adapter: options.adapter,
            chat_id: options.chat_id,
            cache: options.cache,
            frame: options.frame,
            state: Mutex::new(SessionState {
                snapshot,
                listeners: Vec::new(),
                next_listener_id: 1,
                disposed: false,
                started: false,
                refresh_queued: false,
                last_marked: None,
                cleanups: Vec::new(),
                frame_pending: false,
                cancel_frame: None,
                queue: VecDeque::new(),
                running_queue: false,
                idle_notify: Arc::new(Notify::new()),
            }),
        })
    }

    pub fn subscribe(self: &Arc<Self>, listener: Arc<dyn Fn() + Send + Sync>) -> Unsubscribe {
        let id = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let id = st.next_listener_id;
            st.next_listener_id += 1;
            st.listeners.push((id, listener));
            id
        };
        let this = Arc::clone(self);
        Box::new(move || {
            this.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .listeners
                .retain(|(lid, _)| *lid != id);
        })
    }

    pub fn get_snapshot(&self) -> RemoteChatSnapshot {
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.clone()
    }

    /// Starts the saved window read and live observation independently. Idempotent.
    pub fn start(self: &Arc<Self>) {
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.started || st.disposed {
                return;
            }
            st.started = true;
        }
        let weak_status = Arc::downgrade(self);
        let off_status = self.adapter.on_status(Arc::new(move |status| {
            if let Some(sess) = weak_status.upgrade() {
                sess.accept_status(status);
            }
        }));
        let weak_change = Arc::downgrade(self);
        let chat_id = self.chat_id.clone();
        let off_change = self.adapter.on_chat_changed(Arc::new(move |changed| {
            if changed == chat_id
                && let Some(sess) = weak_change.upgrade()
            {
                sess.request_refresh();
            }
        }));
        let mut cleanups = vec![off_status, off_change];
        if self.adapter.capabilities().contains(&crate::hosts::host_chat_adapter::HostChatCapability::Observe) {
            let observer = Arc::new(SessionObserver { session: Arc::downgrade(self) });
            cleanups.push(self.adapter.observe(&self.chat_id, observer));
        }
        self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).cleanups.extend(cleanups);
        self.request_refresh();
    }

    /// Reads the page before the oldest loaded message.
    pub async fn load_older(self: &Arc<Self>) {
        let done = Arc::new(Notify::new());
        let notified = done.notified();
        self.enqueue(SessionTask::LoadOlder(done.clone()));
        notified.await;
    }

    /// Resolves once everything queued so far has run.
    pub async fn idle(&self) {
        loop {
            let notify = {
                let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if !st.running_queue && st.queue.is_empty() {
                    return;
                }
                Arc::clone(&st.idle_notify)
            };
            notify.notified().await;
        }
    }

    pub fn dispose(&self) {
        let (cleanups, cancel_frame) = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.disposed {
                return;
            }
            st.disposed = true;
            st.frame_pending = false;
            st.listeners.clear();
            // Whoever asked for an older page that will never be read stops waiting for it.
            for task in st.queue.drain(..) {
                if let SessionTask::LoadOlder(done) = task {
                    done.notify_waiters();
                }
            }
            st.idle_notify.notify_waiters();
            (std::mem::take(&mut st.cleanups), st.cancel_frame.take())
        };
        if let Some(cancel) = cancel_frame {
            cancel();
        }
        for c in cleanups {
            c();
        }
    }

    fn enqueue(self: &Arc<Self>, task: SessionTask) {
        let should_spawn = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.disposed {
                if let SessionTask::LoadOlder(done) = task {
                    done.notify_waiters();
                }
                return;
            }
            st.queue.push_back(task);
            if st.running_queue {
                false
            } else {
                st.running_queue = true;
                true
            }
        };
        if should_spawn {
            let this = Arc::clone(self);
            tokio::spawn(async move {
                this.drain_queue().await;
            });
        }
    }

    async fn drain_queue(self: &Arc<Self>) {
        loop {
            let next = {
                let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if st.disposed {
                    st.running_queue = false;
                    while let Some(item) = st.queue.pop_front() {
                        if let SessionTask::LoadOlder(done) = item {
                            done.notify_waiters();
                        }
                    }
                    st.idle_notify.notify_waiters();
                    return;
                }
                match st.queue.pop_front() {
                    Some(t) => t,
                    None => {
                        st.running_queue = false;
                        st.idle_notify.notify_waiters();
                        return;
                    }
                }
            };
            match next {
                SessionTask::Refresh => {
                    self.adapter.ready().await;
                    {
                        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        st.refresh_queued = false;
                        if st.disposed {
                            continue;
                        }
                    }
                    let status = self.adapter.status();
                    self.update(
                        |snap| {
                            snap.stale = status.availability != HostAvailability::Online;
                            snap.status = status;
                        },
                        false,
                    );
                    self.refresh_newest().await;
                }
                SessionTask::LoadOlder(done) => {
                    self.run_load_older().await;
                    done.notify_waiters();
                }
            }
        }
    }

    async fn run_load_older(self: &Arc<Self>) {
        let first_id = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.disposed || !st.snapshot.transcript.has_older || st.snapshot.loading_older {
                return;
            }
            let Some(first) = st.snapshot.transcript.messages.first() else {
                return;
            };
            first.id.clone()
        };
        self.update(|snap| snap.loading_older = true, false);
        let result = self
            .adapter
            .get_messages_window(&self.chat_id, HostChatWindowRequest { before: Some(first_id), limit: None })
            .await;
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).disposed {
            return;
        }
        self.update(|snap| snap.loading_older = false, false);
        match result {
            Ok(window) => {
                let merged = merge_older_window(
                    &self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.transcript,
                    window,
                );
                self.set_transcript(merged);
            }
            Err(err) if err.code == "fenced" => {}
            Err(err) if is_revision_conflict(&err) => {
                self.set_transcript(empty_remote_transcript(&self.chat_id));
                self.refresh_newest().await;
            }
            Err(err) => {
                self.update(|snap| snap.error = Some(err.message), false);
            }
        }
    }

    fn request_refresh(self: &Arc<Self>) {
        {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.disposed || st.refresh_queued {
                return;
            }
            st.refresh_queued = true;
        }
        self.enqueue(SessionTask::Refresh);
    }

    fn apply_run(self: &Arc<Self>, f: impl FnOnce(&RemoteRunView) -> RemoteRunStep) {
        let step = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.disposed {
                return;
            }
            f(&st.snapshot.run)
        };
        let changed = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.run != step.view;
        if changed {
            self.update(|snap| snap.run = step.view, true);
        }
        if step.refetch {
            self.request_refresh();
        }
    }

    fn accept_status(self: &Arc<Self>, status: HostChatStatus) {
        let should_refresh = {
            let st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.disposed {
                return;
            }
            let prev = &st.snapshot.status;
            prev.availability != HostAvailability::Online && status.availability == HostAvailability::Online
        };
        self.update(
            |snap| {
                snap.stale = status.availability != HostAvailability::Online;
                snap.status = status;
            },
            false,
        );
        if should_refresh {
            self.request_refresh();
        }
    }

    async fn refresh_newest(self: &Arc<Self>) {
        if !self.adapter.capabilities().contains(&crate::hosts::host_chat_adapter::HostChatCapability::MessagesWindow) {
            self.update(
                |snap| snap.error = Some("That computer does not share chat transcripts with this one.".to_owned()),
                false,
            );
            return;
        }
        let at_request = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.run.clone();
        self.update(|snap| snap.loading = true, false);
        let result =
            self.adapter.get_messages_window(&self.chat_id, HostChatWindowRequest { before: None, limit: None }).await;
        if self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).disposed {
            return;
        }
        self.update(|snap| snap.loading = false, false);
        let window = match result {
            Ok(w) => w,
            Err(err) => {
                if err.code != "fenced" {
                    self.update(|snap| snap.error = Some(err.message), false);
                }
                return;
            }
        };
        let merged = merge_newest_window(
            &self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.transcript,
            window,
        );
        self.set_transcript(merged);
        let current = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner).snapshot.run.clone();
        if current.run_id == at_request.run_id && current.status == at_request.status {
            let handed = hand_off_remote_run(current.clone());
            if handed != current {
                self.update(|snap| snap.run = handed, false);
            }
        }
        self.mark_newest_read();
    }

    fn set_transcript(self: &Arc<Self>, transcript: RemoteTranscript) {
        if let Some(cache) = &self.cache {
            cache.write(&transcript);
        }
        self.update(
            |snap| {
                snap.transcript = transcript;
                snap.loaded = true;
                snap.error = None;
            },
            false,
        );
    }

    fn mark_newest_read(self: &Arc<Self>) {
        let newest_id = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(newest_id) = st.snapshot.transcript.messages.last().map(|m| m.id.clone()) else {
                return;
            };
            if st.last_marked.as_deref() == Some(newest_id.as_str())
                || st.snapshot.status.availability != HostAvailability::Online
                || !self.adapter.capabilities().contains(&crate::hosts::host_chat_adapter::HostChatCapability::MarkRead)
            {
                return;
            }
            st.last_marked = Some(newest_id.clone());
            newest_id
        };
        let adapter = Arc::clone(&self.adapter);
        let chat_id = self.chat_id.clone();
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            let res = adapter.mark_read(&chat_id, Some(&newest_id)).await;
            if res.is_err()
                && let Some(sess) = weak.upgrade()
            {
                let mut st = sess.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if st.last_marked.as_deref() == Some(newest_id.as_str()) {
                    st.last_marked = None;
                }
            }
        });
    }

    fn update(self: &Arc<Self>, patch: impl FnOnce(&mut RemoteChatSnapshot), frame_batched: bool) {
        let (listeners_now, should_schedule_frame, cancel_prev) = {
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.disposed {
                return;
            }
            patch(&mut st.snapshot);
            if frame_batched && self.frame.is_some() {
                if st.frame_pending {
                    return;
                }
                st.frame_pending = true;
                (None, true, None)
            } else {
                st.frame_pending = false;
                let cancel = st.cancel_frame.take();
                let listeners: Vec<_> = st.listeners.iter().map(|(_, f)| Arc::clone(f)).collect();
                (Some(listeners), false, cancel)
            }
        };
        if let Some(cancel) = cancel_prev {
            cancel();
        }
        if should_schedule_frame && let Some(sched) = &self.frame {
            let weak = Arc::downgrade(self);
            let cancel = sched(Box::new(move || {
                if let Some(sess) = weak.upgrade() {
                    let listeners = {
                        let mut st = sess.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                        if st.disposed {
                            return;
                        }
                        st.frame_pending = false;
                        st.cancel_frame = None;
                        st.listeners.iter().map(|(_, f)| Arc::clone(f)).collect::<Vec<_>>()
                    };
                    for l in listeners {
                        l();
                    }
                }
            }));
            let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if st.frame_pending {
                st.cancel_frame = Some(cancel);
            }
            return;
        }
        if let Some(listeners) = listeners_now {
            for l in listeners {
                l();
            }
        }
    }
}

struct SessionObserver {
    session: std::sync::Weak<RemoteChatSession>,
}

impl HostChatObserver for SessionObserver {
    fn on_subscription(&self, subscription: PeerRunSubscription) {
        if let Some(sess) = self.session.upgrade() {
            sess.apply_run(|run| apply_remote_run_subscription(run, &subscription));
        }
    }

    fn on_event(&self, event: PeerRunEvent) {
        if let Some(sess) = self.session.upgrade() {
            sess.apply_run(|run| apply_remote_run_event(run, &event));
        }
    }

    fn on_state(&self, state: PeerRunStreamState) {
        if let Some(sess) = self.session.upgrade() {
            sess.apply_run(|run| apply_remote_run_stream_state(run, state));
        }
    }

    fn on_error(&self, error: HostChatError) {
        if let Some(sess) = self.session.upgrade() {
            sess.update(|snap| snap.error = Some(error.message), false);
        }
    }
}
