//! Styles frame `DESIGN.md` reads and folder watch state (`renderer/design/styles-frame-data.ts`, Phase 5b/6b).
//!
//! - [`styles_frame_roots`]: extracts deduplicated app roots of visible `styles` frames on the shown page.
//! - [`DesignSystemReadController`]: reads `DESIGN.md` on mount, on matching `designSystemChanged`
//!   broadcasts, and on `refresh_trigger` increments, dropping stale or unmounted replies.
//! - [`StylesWatchController`]: sends monotonically sequenced `stylesWatch` lists, sends `[]` on
//!   hide/chat-switch/unmount, and tracks failed roots from both IPC answers and `watchFailed` broadcasts.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};

use aiden_design_canvas::design_md::watcher::DesignSystemChanged;
use aiden_design_core::schema::{DesignFrame, DesignFrameKind};

use super::app_tokens::DesignSystemReply;

/// State exposed by [`DesignSystemReadController`] (`DesignSystemRead`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesignSystemRead {
    /// Initial read in flight.
    Loading,
    /// Non-error `DESIGN.md` reply received.
    Ready(DesignSystemReply),
    /// Disabled, transport unavailable, or IPC error.
    Unavailable,
}

/// Returns the app roots of the shown page's visible `styles` frames, deduplicated in document order.
#[must_use]
pub fn styles_frame_roots(frames: &[DesignFrame], page_id: &str) -> Vec<String> {
    let mut roots = Vec::new();
    for frame in frames {
        if frame.kind != DesignFrameKind::Styles || frame.page_id != page_id || frame.hidden == Some(true) {
            continue;
        }
        let Some(app_root) = frame.app_root.as_deref() else {
            continue;
        };
        if !roots.iter().any(|existing: &String| existing == app_root) {
            roots.push(app_root.to_owned());
        }
    }
    roots
}

/// Outbound `designCanvas:designSystem` request emitted by [`DesignSystemReadController`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesignSystemReadRequest {
    /// Ticket identifying this generation of the read.
    pub ticket: u64,
    /// Chat id.
    pub chat_id: String,
    /// App root.
    pub app_root: String,
}

/// State machine porting `useDesignSystemRead` from `renderer/design/styles-frame-data.ts`.
pub struct DesignSystemReadController {
    chat_id: String,
    workspace_id: String,
    app_root: String,
    enabled: bool,
    refresh_trigger: u64,
    mounted: bool,
    state_key: String,
    state: DesignSystemRead,
    generation: u64,
    next_ticket: u64,
    active_ticket: Option<(u64, u64, String)>,
}

impl DesignSystemReadController {
    fn key_of(chat_id: &str, workspace_id: &str, app_root: &str) -> String {
        format!("{chat_id}\0{workspace_id}\0{app_root}")
    }

    /// Mounts the controller and returns the initial read request if `enabled`.
    pub fn mount(
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        app_root: impl Into<String>,
        enabled: bool,
        refresh_trigger: u64,
    ) -> (Self, Option<DesignSystemReadRequest>) {
        let chat_id = chat_id.into();
        let workspace_id = workspace_id.into();
        let app_root = app_root.into();
        let key = Self::key_of(&chat_id, &workspace_id, &app_root);
        let mut ctrl = Self {
            chat_id,
            workspace_id,
            app_root,
            enabled,
            refresh_trigger,
            mounted: true,
            state_key: key,
            state: if enabled { DesignSystemRead::Loading } else { DesignSystemRead::Unavailable },
            generation: 0,
            next_ticket: 0,
            active_ticket: None,
        };
        let req = if enabled { Some(ctrl.start_read()) } else { None };
        (ctrl, req)
    }

    /// Current visible read state (never leaks a reply belonging to a previous key).
    #[must_use]
    pub fn state(&self) -> &DesignSystemRead {
        if !self.enabled {
            return &DesignSystemRead::Unavailable;
        }
        let current_key = Self::key_of(&self.chat_id, &self.workspace_id, &self.app_root);
        if self.state_key == current_key { &self.state } else { &DesignSystemRead::Loading }
    }

    fn start_read(&mut self) -> DesignSystemReadRequest {
        self.generation = self.generation.saturating_add(1);
        self.next_ticket = self.next_ticket.saturating_add(1);
        let ticket = self.next_ticket;
        let key = Self::key_of(&self.chat_id, &self.workspace_id, &self.app_root);
        self.active_ticket = Some((ticket, self.generation, key));
        DesignSystemReadRequest { ticket, chat_id: self.chat_id.clone(), app_root: self.app_root.clone() }
    }

    /// Updates props (`chat_id`, `workspace_id`, `app_root`, `enabled`, `refresh_trigger`),
    /// returning a new read request if props changed or `refresh_trigger` incremented.
    pub fn update(
        &mut self,
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        app_root: impl Into<String>,
        enabled: bool,
        refresh_trigger: u64,
    ) -> Option<DesignSystemReadRequest> {
        if !self.mounted {
            return None;
        }
        let chat_id = chat_id.into();
        let workspace_id = workspace_id.into();
        let app_root = app_root.into();
        let next_key = Self::key_of(&chat_id, &workspace_id, &app_root);
        let prev_key = Self::key_of(&self.chat_id, &self.workspace_id, &self.app_root);
        let key_or_enabled_changed = next_key != prev_key || enabled != self.enabled;
        let trigger_changed = refresh_trigger != self.refresh_trigger;

        self.chat_id = chat_id;
        self.workspace_id = workspace_id;
        self.app_root = app_root;
        self.enabled = enabled;
        self.refresh_trigger = refresh_trigger;

        if !enabled {
            self.active_ticket = None;
            self.state_key = next_key;
            self.state = DesignSystemRead::Unavailable;
            return None;
        }

        if key_or_enabled_changed {
            if !(self.state_key == next_key && matches!(self.state, DesignSystemRead::Ready(_))) {
                self.state_key = next_key;
                self.state = DesignSystemRead::Loading;
            }
            return Some(self.start_read());
        }

        if trigger_changed && refresh_trigger > 0 {
            // 6b (M6): re-reads in place without dropping the current reply.
            return Some(self.start_read());
        }

        None
    }

    /// Handles a `designCanvas:designSystemChanged` broadcast, returning a re-read request when
    /// it matches `(workspace_id, app_root)`.
    pub fn on_design_system_changed(&mut self, event: &DesignSystemChanged) -> Option<DesignSystemReadRequest> {
        if !self.mounted || !self.enabled {
            return None;
        }
        if event.workspace_id.is_empty() || event.app_root.is_empty() {
            return None;
        }
        if event.workspace_id == self.workspace_id && event.app_root == self.app_root {
            Some(self.start_read())
        } else {
            None
        }
    }

    /// Resolves a previously issued [`DesignSystemReadRequest`].
    /// Drops replies for older tickets, changed keys, or after unmount.
    pub fn resolve_read(&mut self, ticket: u64, outcome: Result<DesignSystemReply, String>) {
        if !self.mounted || !self.enabled {
            return;
        }
        let current_key = Self::key_of(&self.chat_id, &self.workspace_id, &self.app_root);
        let Some((active_ticket, active_gen, active_key)) = &self.active_ticket else {
            return;
        };
        if *active_ticket != ticket || *active_gen != self.generation || *active_key != current_key {
            return;
        }
        let next = match outcome {
            Ok(reply) if !reply.is_error() => DesignSystemRead::Ready(reply),
            Ok(_) | Err(_) => DesignSystemRead::Unavailable,
        };
        self.state_key = current_key;
        self.state = next;
    }

    /// Unmounts the controller, causing all subsequent in-flight replies to be dropped.
    pub fn unmount(&mut self) {
        self.mounted = false;
        self.active_ticket = None;
    }
}

// --- Styles watch controller ------------------------------------------------

/// Monotonic window-wide sequence counter shared across mounts (`lastSeq` in `styles-frame-data.ts`).
static LAST_STYLES_WATCH_SEQ: AtomicU64 = AtomicU64::new(0);

/// Allocates the next strictly growing styles-watch sequence number.
#[must_use]
pub fn next_styles_watch_seq(now_ms: u64) -> u64 {
    let mut current = LAST_STYLES_WATCH_SEQ.load(Ordering::Relaxed);
    loop {
        let next = current.saturating_add(1).max(now_ms);
        match LAST_STYLES_WATCH_SEQ.compare_exchange_weak(current, next, Ordering::SeqCst, Ordering::Relaxed) {
            Ok(_) => return next,
            Err(observed) => current = observed,
        }
    }
}

/// Outbound `designCanvas:stylesWatch` call emitted by [`StylesWatchController`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StylesWatchCall {
    /// Chat id.
    pub chat_id: String,
    /// Strictly increasing sequence number taken before sending.
    pub seq: u64,
    /// Deduplicated app roots to watch (empty to clear).
    pub app_roots: Vec<String>,
}

/// Answer returned by `designCanvas:stylesWatch`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StylesWatchAnswer {
    /// Successful reply naming any roots whose watch failed to start.
    Ok {
        /// Failed app roots.
        failed: Vec<String>,
    },
    /// Transport/IPC unavailable or threw an error (marks all listed roots failed).
    Unavailable,
}

/// State machine porting `useStylesWatch` from `renderer/design/styles-frame-data.ts`.
pub struct StylesWatchController {
    chat_id: String,
    workspace_id: String,
    roots: Vec<String>,
    roots_key: String,
    watch_key: String,
    shown: bool,
    mounted: bool,
    sent: Option<(String, bool)>,
    active_seq: Option<u64>,
    listed: BTreeSet<String>,
    told: BTreeSet<String>,
    from_answer: Option<BTreeSet<String>>,
    failed_key: String,
    failed_roots: BTreeSet<String>,
}

impl StylesWatchController {
    fn dedup_roots(app_roots: &[String], shown: bool) -> Vec<String> {
        if !shown {
            return Vec::new();
        }
        let mut out = Vec::new();
        for root in app_roots {
            if !out.iter().any(|existing: &String| existing == root) {
                out.push(root.clone());
            }
        }
        out
    }

    fn make_watch_key(chat_id: &str, workspace_id: &str, roots_key: &str) -> String {
        format!("{chat_id}\0{workspace_id}\0{roots_key}")
    }

    /// Mounts the watch controller and returns any initial `stylesWatch` calls to send.
    pub fn mount(
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        app_roots: &[String],
        shown: bool,
        now_ms: u64,
    ) -> (Self, Vec<StylesWatchCall>) {
        let mut ctrl = Self {
            chat_id: String::new(),
            workspace_id: String::new(),
            roots: Vec::new(),
            roots_key: String::new(),
            watch_key: String::new(),
            shown: false,
            mounted: true,
            sent: None,
            active_seq: None,
            listed: BTreeSet::new(),
            told: BTreeSet::new(),
            from_answer: None,
            failed_key: String::new(),
            failed_roots: BTreeSet::new(),
        };
        let calls = ctrl.apply(chat_id.into(), workspace_id.into(), app_roots, shown, now_ms, true);
        (ctrl, calls)
    }

    /// Updates props and returns any `stylesWatch` IPC calls that should be sent.
    pub fn update(
        &mut self,
        chat_id: impl Into<String>,
        workspace_id: impl Into<String>,
        app_roots: &[String],
        shown: bool,
        now_ms: u64,
    ) -> Vec<StylesWatchCall> {
        if !self.mounted {
            return Vec::new();
        }
        self.apply(chat_id.into(), workspace_id.into(), app_roots, shown, now_ms, false)
    }

    fn apply(
        &mut self,
        chat_id: String,
        workspace_id: String,
        app_roots: &[String],
        shown: bool,
        now_ms: u64,
        initial: bool,
    ) -> Vec<StylesWatchCall> {
        let next_roots = Self::dedup_roots(app_roots, shown);
        let next_roots_key = next_roots.join("\0");
        let next_watch_key = Self::make_watch_key(&chat_id, &workspace_id, &next_roots_key);

        if !initial
            && self.chat_id == chat_id
            && self.workspace_id == workspace_id
            && self.roots_key == next_roots_key
            && self.watch_key == next_watch_key
        {
            self.shown = shown;
            return Vec::new();
        }

        let mut calls = Vec::new();
        let before = self.sent.clone();
        if let Some((prev_chat, true)) = &before
            && *prev_chat != chat_id
        {
            calls.push(StylesWatchCall {
                chat_id: prev_chat.clone(),
                seq: next_styles_watch_seq(now_ms),
                app_roots: Vec::new(),
            });
        }

        self.chat_id = chat_id.clone();
        self.workspace_id = workspace_id;
        self.roots = next_roots;
        self.roots_key = next_roots_key;
        self.watch_key = next_watch_key;
        self.shown = shown;
        self.active_seq = None;
        self.listed.clear();
        self.told.clear();
        self.from_answer = None;

        if self.roots.is_empty() {
            if let Some((prev_chat, true)) = &before
                && *prev_chat == chat_id
            {
                calls.push(StylesWatchCall {
                    chat_id: chat_id.clone(),
                    seq: next_styles_watch_seq(now_ms),
                    app_roots: Vec::new(),
                });
            }
            self.sent = Some((chat_id, false));
            self.failed_key.clear();
            self.failed_roots.clear();
            return calls;
        }

        self.sent = Some((chat_id.clone(), true));
        self.listed = self.roots.iter().cloned().collect();
        let seq = next_styles_watch_seq(now_ms);
        self.active_seq = Some(seq);
        calls.push(StylesWatchCall { chat_id, seq, app_roots: self.roots.clone() });
        calls
    }

    fn publish_failed(&mut self) {
        let Some(ref from_answer) = self.from_answer else {
            return;
        };
        let mut combined = from_answer.clone();
        combined.extend(self.told.iter().cloned());
        self.failed_key = self.watch_key.clone();
        self.failed_roots = combined;
    }

    /// Resolves a previously emitted [`StylesWatchCall`] identified by its `seq`.
    /// Late answers for older lists are dropped.
    pub fn resolve_watch(&mut self, seq: u64, answer: StylesWatchAnswer) {
        if !self.mounted || self.active_seq != Some(seq) {
            return;
        }
        let next: BTreeSet<String> = match answer {
            StylesWatchAnswer::Ok { failed } => failed.into_iter().filter(|root| self.listed.contains(root)).collect(),
            StylesWatchAnswer::Unavailable => self.listed.clone(),
        };
        self.from_answer = Some(next);
        self.publish_failed();
    }

    /// Handles a `designCanvas:designSystemChanged` broadcast with `watch_failed: true`.
    /// Failures arriving while the current list's answer is in flight are remembered and shown once it lands.
    pub fn on_design_system_changed(&mut self, event: &DesignSystemChanged) {
        if !self.mounted || !event.watch_failed {
            return;
        }
        if event.workspace_id != self.workspace_id || !self.listed.contains(&event.app_root) {
            return;
        }
        self.told.insert(event.app_root.clone());
        self.publish_failed();
    }

    /// Unmounts the controller, sending `[]` if any roots were actively watched.
    pub fn unmount(&mut self, now_ms: u64) -> Option<StylesWatchCall> {
        self.mounted = false;
        self.active_seq = None;
        let last = self.sent.take();
        if let Some((chat_id, true)) = last {
            Some(StylesWatchCall { chat_id, seq: next_styles_watch_seq(now_ms), app_roots: Vec::new() })
        } else {
            None
        }
    }

    /// Currently failed app roots for the active watch key.
    #[must_use]
    pub fn failed(&self) -> BTreeSet<String> {
        if self.failed_key == self.watch_key { self.failed_roots.clone() } else { BTreeSet::new() }
    }
}
