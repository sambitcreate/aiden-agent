//! Handler core and one-shot handoff ticket store for the Floating Chat Starter (Quick Chat)
//! window.
//!
//! Port of `main/handlers/quick-chat-core.ts` and the `DesktopHandoffTicketStore` portion of
//! `main/services/desktop-stream-handoff.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use aiden_json::Value;
use indexmap::IndexMap;

use crate::quick_chat::{
    HandoffQueuedMessage, QuickChatExpandRequest, QuickChatExpandResult, QuickChatHandoffCompletePayload,
    QuickChatOpenSource, QuickChatWindowMode, parse_quick_chat_expand_request, parse_quick_chat_window_mode,
    parse_settings_section,
};

const DEFAULT_TICKET_TTL_MS: i64 = 30_000;
const MAX_PENDING_TICKETS: usize = 16;

/// Information reported to analytics when a Quick Chat expands to the main window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ExpansionReportInfo {
    pub during_stream: bool,
    pub was_ephemeral: bool,
}

/// Callback invoked when a handoff ticket is claimed.
pub type OnClaimedCallback = Box<dyn FnOnce() + Send>;
/// Callback invoked when a deferred detach expires or is abandoned.
pub type OnExpireCallback = Box<dyn FnOnce() + Send>;

/// One-shot draft handoff ticket (`PendingDraftHandoffTicket`).
pub struct PendingDraftHandoffTicket {
    pub ticket_id: String,
    pub workspace_id: String,
    pub text: String,
    pub attachments: Vec<Value>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub ephemeral: bool,
    pub created_at: i64,
    pub on_claimed: Option<OnClaimedCallback>,
}

/// Input for [`DesktopHandoffTicketStore::put_draft`].
pub struct DraftHandoffInput {
    pub workspace_id: String,
    pub text: String,
    pub attachments: Vec<Value>,
    pub provider_id: Option<String>,
    pub model: Option<String>,
    pub ephemeral: bool,
    pub on_claimed: Option<OnClaimedCallback>,
}

/// One-shot chat handoff ticket (`PendingChatHandoffTicket`).
pub struct PendingChatHandoffTicket {
    pub chat_id: String,
    pub from_document_id: String,
    pub draft_text: Option<String>,
    pub draft_attachments: Option<Vec<Value>>,
    pub queued_messages: Option<Vec<HandoffQueuedMessage>>,
    pub created_at: i64,
    pub on_claimed: Option<OnClaimedCallback>,
}

/// Input for [`DesktopHandoffTicketStore::put_chat`].
pub struct ChatHandoffInput {
    pub chat_id: String,
    pub from_document_id: String,
    pub draft_text: Option<String>,
    pub draft_attachments: Option<Vec<Value>>,
    pub queued_messages: Option<Vec<HandoffQueuedMessage>>,
    pub on_claimed: Option<OnClaimedCallback>,
}

/// One-shot short-lived ticket registry used when the floating window expands a draft or active
/// chat into the main window (`DesktopHandoffTicketStore`).
pub struct DesktopHandoffTicketStore {
    ttl_ms: i64,
    now: Box<dyn Fn() -> i64 + Send + Sync>,
    next_id: u64,
    drafts: IndexMap<String, PendingDraftHandoffTicket>,
    chats: IndexMap<String, PendingChatHandoffTicket>,
    deferred_detaches: HashMap<String, Vec<OnExpireCallback>>,
}

impl Default for DesktopHandoffTicketStore {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopHandoffTicketStore {
    /// Create a ticket store with default 30 s TTL and a monotonic millisecond clock.
    #[must_use]
    pub fn new() -> Self {
        let clock = aiden_core::SystemClock::new();
        Self::with_clock(
            DEFAULT_TICKET_TTL_MS,
            Box::new(move || i64::try_from(aiden_core::Clock::monotonic(&clock).as_millis()).unwrap_or(i64::MAX)),
        )
    }

    /// Create a ticket store with an explicit TTL and injected clock.
    #[must_use]
    pub fn with_clock(ttl_ms: i64, now: Box<dyn Fn() -> i64 + Send + Sync>) -> Self {
        Self {
            ttl_ms,
            now,
            next_id: 0,
            drafts: IndexMap::new(),
            chats: IndexMap::new(),
            deferred_detaches: HashMap::new(),
        }
    }

    fn now_ms(&self) -> i64 {
        (self.now)()
    }

    fn cancel_deferred_detaches(&mut self, chat_id: &str) {
        self.deferred_detaches.remove(chat_id);
    }

    fn expire_chat_ticket(&mut self, chat_id: &str) {
        self.chats.shift_remove(chat_id);
        if let Some(entries) = self.deferred_detaches.remove(chat_id) {
            for on_expire in entries {
                on_expire();
            }
        }
    }

    fn prune(&mut self) {
        let cutoff = self.now_ms() - self.ttl_ms;
        self.drafts.retain(|_, ticket| ticket.created_at > cutoff);
        let expired_chats: Vec<String> =
            self.chats.iter().filter(|(_, ticket)| ticket.created_at <= cutoff).map(|(id, _)| id.clone()).collect();
        for chat_id in expired_chats {
            self.expire_chat_ticket(&chat_id);
        }
    }

    /// Store a draft handoff ticket and return its generated `ticket_id`.
    pub fn put_draft(&mut self, input: DraftHandoffInput) -> String {
        self.prune();
        while self.drafts.len() >= MAX_PENDING_TICKETS {
            self.drafts.shift_remove_index(0);
        }
        self.next_id += 1;
        let ticket_id = format!("qc-draft-{}", self.next_id);
        let created_at = self.now_ms();
        self.drafts.insert(
            ticket_id.clone(),
            PendingDraftHandoffTicket {
                ticket_id: ticket_id.clone(),
                workspace_id: input.workspace_id,
                text: input.text,
                attachments: input.attachments,
                provider_id: input.provider_id,
                model: input.model,
                ephemeral: input.ephemeral,
                created_at,
                on_claimed: input.on_claimed,
            },
        );
        ticket_id
    }

    /// Claim and remove a pending draft ticket by id.
    pub fn claim_draft(&mut self, ticket_id: &str) -> Option<PendingDraftHandoffTicket> {
        self.prune();
        self.drafts.shift_remove(ticket_id)
    }

    /// Store a chat handoff ticket, expiring any older ticket for the same `chat_id`.
    pub fn put_chat(&mut self, input: ChatHandoffInput) {
        self.prune();
        if self.chats.contains_key(&input.chat_id) {
            self.expire_chat_ticket(&input.chat_id);
        }
        while self.chats.len() >= MAX_PENDING_TICKETS {
            if let Some((oldest, _)) = self.chats.get_index(0) {
                let oldest = oldest.clone();
                self.expire_chat_ticket(&oldest);
            } else {
                break;
            }
        }
        let created_at = self.now_ms();
        self.chats.insert(
            input.chat_id.clone(),
            PendingChatHandoffTicket {
                chat_id: input.chat_id,
                from_document_id: input.from_document_id,
                draft_text: input.draft_text,
                draft_attachments: input.draft_attachments,
                queued_messages: input.queued_messages,
                created_at,
                on_claimed: input.on_claimed,
            },
        );
    }

    /// Hold off detaching the source window while a handoff ticket for `chat_id` is in flight.
    /// Returns `true` if a matching pending ticket exists and `on_expire` was registered.
    pub fn defer_detach_if_pending(
        &mut self,
        chat_id: &str,
        from_document_id: &str,
        on_expire: OnExpireCallback,
    ) -> bool {
        self.prune();
        let Some(ticket) = self.chats.get(chat_id) else {
            return false;
        };
        if ticket.from_document_id != from_document_id {
            return false;
        }
        self.deferred_detaches.entry(chat_id.to_owned()).or_default().push(on_expire);
        true
    }

    /// Claim and remove a pending chat ticket, cancelling any deferred detaches for it.
    pub fn claim_chat(&mut self, chat_id: &str) -> Option<PendingChatHandoffTicket> {
        self.prune();
        let ticket = self.chats.shift_remove(chat_id)?;
        self.cancel_deferred_detaches(chat_id);
        Some(ticket)
    }

    /// Abandon a failed chat handoff: remove any unclaimed ticket and immediately run any
    /// deferred detach callbacks.
    pub fn abandon_chat(&mut self, chat_id: &str) -> bool {
        let existed = self.chats.contains_key(chat_id) || self.deferred_detaches.contains_key(chat_id);
        self.expire_chat_ticket(chat_id);
        existed
    }

    /// Clear all tickets and cancel deferred detaches.
    pub fn clear(&mut self) {
        self.deferred_detaches.clear();
        self.drafts.clear();
        self.chats.clear();
    }
}

/// Sender identity of an incoming Quick Chat command/IPC event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickChatEventSender {
    MainWindow,
    QuickChat,
    Untrusted,
}

/// Window control port called by [`QuickChatHandlerCore`] (`QuickChatWindowControlPort`).
pub trait QuickChatWindowControlPort: Send + Sync {
    fn toggle_quick_chat(&self, source: QuickChatOpenSource) -> bool;
    fn hide_quick_chat(&self);
    fn set_quick_chat_mode(&self, mode: QuickChatWindowMode);
    fn suppress_quick_chat_blur_hide(&self, duration_ms: Option<u64>);
    fn reset_quick_chat_blur_suppression(&self);
    fn notify_quick_chat_handoff_complete(&self, payload: QuickChatHandoffCompletePayload);
}

/// Optional hooks and navigation callbacks for [`QuickChatHandlerCore`].
pub trait QuickChatHandlerHooks: Send + Sync {
    /// Navigate the main window to `path` (e.g., `/quick-chat-handoff/draft/<id>`).
    fn navigate_main_window(&self, path: &str) -> Result<(), String>;

    /// Resolve the document id of the Quick Chat sender.
    fn resolve_document_id(&self, sender: QuickChatEventSender) -> String {
        let _ = sender;
        "quick-doc-1".to_owned()
    }

    /// Verify the sender may access `chat_id`.
    fn assert_chat_access(&self, sender: QuickChatEventSender, chat_id: &str) -> Result<(), String> {
        let _ = (sender, chat_id);
        Ok(())
    }

    /// Capture analytics consent before async lookups and return a one-shot emitter.
    fn begin_expansion_report(&self) -> Option<Box<dyn FnOnce(ExpansionReportInfo) + Send>> {
        None
    }

    /// Inspect whether `chat_id` is currently streaming and/or ephemeral.
    fn inspect_chat_expansion_state(&self, chat_id: &str) -> Result<ExpansionReportInfo, String> {
        let _ = chat_id;
        Ok(ExpansionReportInfo { during_stream: false, was_ephemeral: false })
    }

    /// Optional warning hook on navigation failure.
    fn on_warning(&self, message: &str, error: &str) {
        let _ = (message, error);
    }
}

/// Handler core implementing the 6 Quick Chat channels (`registerQuickChatHandlersCore`).
pub struct QuickChatHandlerCore {
    window_port: Arc<dyn QuickChatWindowControlPort>,
    tickets: Arc<Mutex<DesktopHandoffTicketStore>>,
    hooks: Arc<dyn QuickChatHandlerHooks>,
}

impl QuickChatHandlerCore {
    /// Construct a handler core bound to a window port, ticket store, and hooks.
    #[must_use]
    pub fn new(
        window_port: Arc<dyn QuickChatWindowControlPort>,
        tickets: Arc<Mutex<DesktopHandoffTicketStore>>,
        hooks: Arc<dyn QuickChatHandlerHooks>,
    ) -> Self {
        Self { window_port, tickets, hooks }
    }

    /// `quickChat:toggle`: allows `MainWindow` and `QuickChat`, rejects `Untrusted`.
    pub fn toggle(&self, sender: QuickChatEventSender) -> Result<bool, String> {
        match sender {
            QuickChatEventSender::MainWindow | QuickChatEventSender::QuickChat => {
                Ok(self.window_port.toggle_quick_chat(QuickChatOpenSource::Command))
            }
            QuickChatEventSender::Untrusted => Err("Untrusted quick chat toggle sender.".to_owned()),
        }
    }

    /// `quickChat:hide`: allows `QuickChat` only.
    pub fn hide(&self, sender: QuickChatEventSender) -> Result<bool, String> {
        if sender != QuickChatEventSender::QuickChat {
            return Err("Untrusted quick chat hide sender.".to_owned());
        }
        self.window_port.hide_quick_chat();
        Ok(true)
    }

    /// `quickChat:setMode`: allows `QuickChat` only, validates mode strictly.
    pub fn set_mode(&self, sender: QuickChatEventSender, mode: &str) -> Result<bool, String> {
        if sender != QuickChatEventSender::QuickChat {
            return Err("Untrusted quick chat mode sender.".to_owned());
        }
        let parsed = parse_quick_chat_window_mode(mode)?;
        self.window_port.set_quick_chat_mode(parsed);
        Ok(true)
    }

    /// `quickChat:suppressBlur`: allows `QuickChat` only.
    pub fn suppress_blur(&self, sender: QuickChatEventSender, duration_ms: Option<f64>) -> Result<bool, String> {
        if sender != QuickChatEventSender::QuickChat {
            return Err("Untrusted quick chat blur suppression sender.".to_owned());
        }
        let parsed = duration_ms.filter(|ms| ms.is_finite() && *ms >= 0.0).map(|ms| ms as u64);
        self.window_port.suppress_quick_chat_blur_hide(parsed);
        Ok(true)
    }

    /// `quickChat:openSettings`: allows `QuickChat` only, validates section, hides and navigates.
    pub fn open_settings(&self, sender: QuickChatEventSender, section: &str) -> Result<bool, String> {
        if sender != QuickChatEventSender::QuickChat {
            return Err("Untrusted quick chat settings sender.".to_owned());
        }
        let Some(parsed_section) = parse_settings_section(section) else {
            return Err("Invalid settings section.".to_owned());
        };
        self.window_port.hide_quick_chat();
        let path = format!("/quick-chat-handoff/settings/{parsed_section}");
        match self.hooks.navigate_main_window(&path) {
            Ok(()) => Ok(true),
            Err(error) => {
                self.hooks.on_warning("Could not open Settings from Quick Chat.", &error);
                Ok(false)
            }
        }
    }

    /// `quickChat:expandToMain`: validates sender, payload, and access, creates a one-shot
    /// ticket, suppresses blur, navigates main window, and cleans up on failure.
    pub fn expand_to_main(&self, sender: QuickChatEventSender, input: &Value) -> Result<QuickChatExpandResult, String> {
        if sender != QuickChatEventSender::QuickChat {
            return Err("Untrusted quick chat expand sender.".to_owned());
        }
        let parsed = parse_quick_chat_expand_request(input)?;
        if let QuickChatExpandRequest::Chat { ref chat_id, .. } = parsed {
            self.hooks.assert_chat_access(sender, chat_id)?;
        }
        // Capture analytics consent before async metadata lookups and main-window navigation.
        let report_expanded = self.hooks.begin_expansion_report();
        // Keep the floating window alive until the main window claims the ticket.
        self.window_port.suppress_quick_chat_blur_hide(Some(5_000));

        match parsed {
            QuickChatExpandRequest::Draft { workspace_id, text, attachments, provider_id, model, ephemeral } => {
                let ticket_id = {
                    let mut store = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
                    store.put_draft(DraftHandoffInput {
                        workspace_id,
                        text,
                        attachments,
                        provider_id,
                        model,
                        ephemeral,
                        on_claimed: None,
                    })
                };
                let nav_path = format!("/quick-chat-handoff/draft/{ticket_id}");
                match self.hooks.navigate_main_window(&nav_path) {
                    Ok(()) => {
                        self.window_port.notify_quick_chat_handoff_complete(QuickChatHandoffCompletePayload::Draft);
                        self.window_port.hide_quick_chat();
                        if let Some(report) = report_expanded {
                            report(ExpansionReportInfo { during_stream: false, was_ephemeral: ephemeral });
                        }
                        Ok(QuickChatExpandResult { ok: true })
                    }
                    Err(error) => {
                        let mut store = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
                        let _ = store.claim_draft(&ticket_id);
                        self.window_port.reset_quick_chat_blur_suppression();
                        self.hooks.on_warning("Could not expand draft into main window.", &error);
                        Ok(QuickChatExpandResult { ok: false })
                    }
                }
            }
            QuickChatExpandRequest::Chat { chat_id, draft_text, draft_attachments, queued_messages } => {
                let from_document_id = self.hooks.resolve_document_id(sender);
                let expansion_state = self
                    .hooks
                    .inspect_chat_expansion_state(&chat_id)
                    .unwrap_or(ExpansionReportInfo { during_stream: false, was_ephemeral: false });
                let win = Arc::clone(&self.window_port);
                let claimed_chat_id = chat_id.clone();
                let on_claimed: OnClaimedCallback = Box::new(move || {
                    win.notify_quick_chat_handoff_complete(QuickChatHandoffCompletePayload::Chat {
                        chat_id: claimed_chat_id,
                    });
                    win.hide_quick_chat();
                    if let Some(report) = report_expanded {
                        report(expansion_state);
                    }
                });
                {
                    let mut store = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
                    store.put_chat(ChatHandoffInput {
                        chat_id: chat_id.clone(),
                        from_document_id,
                        draft_text,
                        draft_attachments,
                        queued_messages,
                        on_claimed: Some(on_claimed),
                    });
                }
                let nav_path = format!("/quick-chat-handoff/chat/{chat_id}");
                match self.hooks.navigate_main_window(&nav_path) {
                    Ok(()) => Ok(QuickChatExpandResult { ok: true }),
                    Err(error) => {
                        let mut store = self.tickets.lock().unwrap_or_else(|e| e.into_inner());
                        store.abandon_chat(&chat_id);
                        self.window_port.reset_quick_chat_blur_suppression();
                        self.hooks.on_warning("Could not expand chat into main window.", &error);
                        Ok(QuickChatExpandResult { ok: false })
                    }
                }
            }
        }
    }
}
