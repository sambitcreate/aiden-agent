//! Bot delete confirmation and deletion flow (`renderer/main/bots/bot-delete-dialog.tsx`,
//! `renderer/main/bots/bot-identity.ts`, `renderer/lib/bot-local-pending.ts`,
//! `renderer/lib/use-bot-live.ts`).

use std::cell::RefCell;
use std::collections::{BTreeSet, VecDeque};
use std::rc::Rc;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{AlertFrame, DialogLayer, DialogState, alert_dialog};
use rune::{El, Tx, el, row};

use crate::Look;
use crate::bots_view::{
    BotDefinition, BotNavigation, BotQueryCache, BotRouteLocation, BotRouterHistory, Completion, bot_route_bot_id,
};
use crate::sidebar_preferences::BotSidebarPreferencesStore;

/// The Bot a delete dialog targets (`Pick<BotDefinition, "id" | "name">`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BotDeleteTarget {
    pub id: String,
    pub name: String,
}

impl BotDeleteTarget {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self { id: id.into(), name: name.into() }
    }
}

pub fn bot_delete_title(name: &str) -> String {
    format!("Delete {name}?")
}

pub fn bot_delete_description(name: &str) -> String {
    format!(
        "This permanently erases {name}'s chat, memory, instructions, routines, files, and photo. This can't be undone."
    )
}

/// The error message the person sees (`userFacingErrorMessage`): strips Electron's IPC wrapper.
pub fn user_facing_error_message(error: &str, fallback: &str) -> String {
    let trimmed = error.trim();
    if trimmed.is_empty() {
        return fallback.to_owned();
    }
    if let Some((_, rest)) = trimmed.split_once(": Error: ")
        && !rest.trim().is_empty()
    {
        return rest.trim().to_owned();
    }
    if let Some(rest) = trimmed.strip_prefix("Error: ")
        && !rest.trim().is_empty()
    {
        return rest.trim().to_owned();
    }
    trimmed.to_owned()
}

/// The host the delete flow calls.
pub trait BotDeleteHost {
    fn bots_delete(&mut self, bot_id: &str, done: Completion<Result<(), String>>);
    /// The background list reread after a delete (`invalidateQueries({ queryKey: queryKeys.bots })`).
    fn bots_list(&mut self, done: Completion<Result<Vec<BotDefinition>, String>>) {
        let _ignored = done;
    }
}

#[derive(Debug)]
enum DeleteEvent {
    Deleted(Result<(), String>),
    BotsListed(Result<Vec<BotDefinition>, String>),
}

/// Confirms and permanently deletes the Bot. When that Bot's page was on screen, it then goes to
/// `/bots`; deleting another Bot (from a sidebar row) leaves the page, and anything unsaved on it,
/// where it is.
pub struct BotDeleteFlow<H: BotDeleteHost> {
    host: H,
    events: Rc<RefCell<VecDeque<DeleteEvent>>>,
    pub target: BotDeleteTarget,
    pub open: bool,
    pub busy: bool,
    pub toasts: Vec<String>,
    pub forgotten_live_views: BTreeSet<String>,
    pub cache: BotQueryCache,
    preferences_store: Rc<RefCell<BotSidebarPreferencesStore>>,
    history: BotRouterHistory,
    pub dialog: DialogState,
    /// Whether the device's pending journal could be cleared (`forgetBotPendingChanges`).
    pub pending_changes_cleared: bool,
    /// The parent's `onOpenChange`: the dialog's `open` prop is controlled by its parent.
    open_change_handler: Option<Box<dyn FnMut(bool)>>,
}

impl<H: BotDeleteHost> BotDeleteFlow<H> {
    pub fn new(
        host: H,
        target: BotDeleteTarget,
        open: bool,
        preferences_store: Rc<RefCell<BotSidebarPreferencesStore>>,
        cache: BotQueryCache,
        initial_path: &str,
    ) -> Self {
        let mut dialog = DialogState::new();
        dialog.open = open;
        Self {
            host,
            events: Rc::new(RefCell::new(VecDeque::new())),
            target,
            open,
            busy: false,
            toasts: Vec::new(),
            forgotten_live_views: BTreeSet::new(),
            cache,
            preferences_store,
            history: BotRouterHistory::new(BotRouteLocation::parse(initial_path)),
            dialog,
            pending_changes_cleared: true,
            open_change_handler: None,
        }
    }

    /// Wires the parent's `onOpenChange` callback (the parent updates the `open` prop).
    pub fn set_open_change_handler(&mut self, handler: impl FnMut(bool) + 'static) {
        self.open_change_handler = Some(Box::new(handler));
    }

    /// The parent updates its controlled `open` prop.
    pub fn set_open_prop(&mut self, open: bool) {
        self.open = open;
        self.dialog.open = open;
    }

    pub fn location(&self) -> &BotRouteLocation {
        self.history.location()
    }

    pub fn pathname(&self) -> &str {
        &self.history.location().pathname
    }

    pub fn search_str(&self) -> String {
        self.history.location().search_str()
    }

    pub fn history_len(&self) -> usize {
        self.history.history_len()
    }

    pub fn on_open_change(&mut self, open: bool) {
        if self.busy {
            return;
        }
        if let Some(handler) = self.open_change_handler.as_mut() {
            handler(open);
        }
    }

    pub fn confirm(&mut self) {
        if self.busy || !self.open {
            return;
        }
        self.busy = true;
        let bot_id = self.target.id.clone();
        let events = Rc::clone(&self.events);
        let done = Completion::new(move |result| {
            events.borrow_mut().push_back(DeleteEvent::Deleted(result));
        });
        self.host.bots_delete(&bot_id, done);
        self.pump();
    }

    /// Applies host replies (and any background list reread result).
    pub fn pump(&mut self) {
        loop {
            let event = { self.events.borrow_mut().pop_front() };
            let Some(event) = event else { break };
            match event {
                DeleteEvent::Deleted(Ok(())) => {
                    let bot_id = self.target.id.clone();
                    let forgotten = self.preferences_store.borrow_mut().forget(&bot_id);
                    if !forgotten && !self.pending_changes_cleared {
                        self.toasts.push(
                            "The Bot was deleted, but this device couldn’t clear all its saved changes.".to_owned(),
                        );
                    }
                    self.forgotten_live_views.insert(bot_id.clone());
                    // The row leaves the list now; the list reread confirms it in the background.
                    self.cache.remove_bot_from_cache(&bot_id);
                    self.cache.remove_queries(&["bot", &bot_id]);
                    self.cache.remove_queries(&["bot-chats", &bot_id]);
                    self.cache.remove_queries(&["bot-live-summary", &bot_id]);
                    self.cache.remove_queries(&["bot-open-work", &bot_id]);
                    self.cache.remove_queries(&["bot-routine-models", &bot_id]);
                    self.cache.invalidate_bots();
                    let events = Rc::clone(&self.events);
                    let done = Completion::new(move |result| {
                        events.borrow_mut().push_back(DeleteEvent::BotsListed(result));
                    });
                    self.host.bots_list(done);
                    if bot_route_bot_id(&self.history.location().pathname).as_deref() == Some(bot_id.as_str()) {
                        let navigation = BotNavigation::to("/bots");
                        self.history.navigate(&navigation);
                    }
                    self.busy = false;
                    self.on_open_change(false);
                }
                DeleteEvent::Deleted(Err(error)) => {
                    let fallback = format!("Aiden couldn’t delete {}.", self.target.name);
                    self.toasts.push(user_facing_error_message(&error, &fallback));
                    self.busy = false;
                }
                DeleteEvent::BotsListed(result) => {
                    if let Ok(bots) = result {
                        self.cache.set_bots_list(&["bots", "active"], bots, 0);
                    }
                }
            }
        }
    }
}

/// The delete confirmation dialog (`AlertDialog` with the destructive Delete Bot action).
pub fn bot_delete_dialog_view<H: BotDeleteHost + 'static>(flow: &BotDeleteFlow<H>, look: &Look) -> El {
    let p = &look.p;
    let t = &look.t;
    if !flow.open {
        return el().key("bot-delete-dialog-closed").w(800.0).h(600.0);
    }
    let title = bot_delete_title(&flow.target.name);
    let description = bot_delete_description(&flow.target.name);
    let mut state = DialogState::new();
    state.open = true;
    state.busy = flow.busy;
    let cancel = Button::<BotDeleteFlow<H>>::new("bot-delete-cancel", "Cancel")
        .variant(Variant::Filled)
        .size(Size::Medium)
        .disabled(flow.busy)
        .on_press(|flow: &mut BotDeleteFlow<H>, _tx: &mut Tx| flow.on_open_change(false))
        .build(p, t);
    let confirm = Button::<BotDeleteFlow<H>>::new("bot-delete-confirm", "Delete Bot")
        .variant(Variant::Destructive)
        .size(Size::Medium)
        .disabled(flow.busy)
        .on_press(|flow: &mut BotDeleteFlow<H>, _tx: &mut Tx| flow.confirm())
        .build(p, t);
    let footer = row().gap(8.0).child(cancel).child(confirm);
    let root = el().key("bot-delete-dialog-root").w(800.0).h(600.0).fill(p.background);
    root.child(alert_dialog(
        AlertFrame {
            key: "bot-delete-dialog",
            title: &title,
            description: Some(&description),
            layer: DialogLayer::Modal,
            viewport: (800.0, 600.0),
        },
        &state,
        None,
        footer,
        |flow: &mut BotDeleteFlow<H>, _tx: &mut Tx| flow.on_open_change(false),
        &look.m,
        p,
        t,
    ))
}
