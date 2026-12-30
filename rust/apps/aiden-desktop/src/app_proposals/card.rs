//! `AppProposalCard`: a proposed change to Aiden, and the person's answer to it.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_app_proposals::{
    Decision, DetailRow, ProposalStatus, ProposalView, RespondOptions, ScopeOption, SecretField, Secrets,
    owned_proposal, parse_proposal_refs, parse_secrets,
};
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::mcp::McpAuthorizeResult;
use aiden_json::{Object, Value};
use aiden_protocol::ChatMessage;
use aiden_settings_core::SettingsSection;
use aiden_shell_core::route::Route;
use aiden_theme::generated::RADII;
use aiden_ui::components::DISABLED_OPACITY;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::field::{SelectSize, hover_border, select_trigger};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, ScrollSpec, TextEdit, col, row, text, text_input};

use super::{DesktopAppProposals, after_approval};
use crate::app::App;

const FAILED: &str = "Could not apply proposal.";
const GONE: &str = "Proposal no longer active.";
/// Ends the outcome of a card that saved a local server whose command nobody approved yet.
pub const APPROVE_COMMAND: &str = "Approve its command in Settings before it can start.";
const DETAIL_MAX_H: f32 = 192.0;

/// Where a settled card's sign-in got to. Whether the server is signed in is read, never kept here:
/// it can also be signed in or out in Settings.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SignIn {
    Running,
    Failed(String),
}

/// A card's id and one of its masked fields.
type FieldId = (String, String);

/// A chat's cards as they were last read.
#[derive(Debug, Default)]
struct ReadCards {
    /// The [`AppProposalsUi::generation`] they were read at.
    generation: Option<u64>,
    views: Vec<ProposalView>,
    failed: bool,
    /// Cards a saved message shows that were not among them. Each has them read once more, because a
    /// message can be saved after its cards were read.
    missed: HashSet<String>,
}

/// The window's side of the cards.
#[derive(Debug, Default)]
pub struct AppProposalsUi {
    /// Opened when first needed.
    service: OnceCell<Arc<DesktopAppProposals>>,
    /// Raised when the cards should be read again.
    generation: u64,
    cards: RefCell<HashMap<String, ReadCards>>,
    /// Answers being applied.
    busy: HashSet<String>,
    errors: HashMap<String, String>,
    /// The scope chosen on a card, when it is not the first one offered.
    scopes: HashMap<String, String>,
    open_scope: Option<String>,
    /// What is typed in masked fields, until the answer is applied or the chat is left.
    secrets: HashMap<FieldId, TextEdit>,
    focused: Option<FieldId>,
    /// Sign-ins started from a card, by MCP server.
    sign_ins: HashMap<String, SignIn>,
    /// Whether an MCP server is signed in, as far as it was read since that could last have changed.
    signed_in: RefCell<HashMap<String, bool>>,
    /// The chat whose cards are on screen.
    chat: Option<String>,
}

impl AppProposalsUi {
    /// Reads the cards again on the next frame.
    pub fn refresh(&mut self) {
        self.generation += 1;
        self.sign_ins_changed();
    }

    /// Reads on the next frame whether the cards' servers are signed in.
    pub fn sign_ins_changed(&mut self) {
        self.signed_in.get_mut().clear();
    }

    /// Whether an answer to the card is being applied.
    pub fn answering(&self, id: &str) -> bool {
        self.busy.contains(id)
    }

    /// The window shows `chat` now. What was typed on another chat's cards is dropped with them.
    pub fn follow_chat(&mut self, chat: Option<String>) {
        if self.chat != chat {
            self.chat = chat;
            self.secrets.clear();
            self.sign_ins.retain(|_, state| *state == SignIn::Running);
            self.sign_ins_changed();
            self.focused = None;
            self.open_scope = None;
        }
    }

    /// The chat was deleted.
    pub fn forget_chat(&mut self, chat_id: &str) {
        for view in self.cards.get_mut().remove(chat_id).into_iter().flat_map(|known| known.views) {
            self.errors.remove(&view.id);
            self.scopes.remove(&view.id);
            self.forget_secrets(&view.id);
        }
    }

    fn forget_secrets(&mut self, id: &str) {
        self.secrets.retain(|(card, _), _| card != id);
    }
}

#[cfg(test)]
impl AppProposalsUi {
    pub(super) fn error(&self, id: &str) -> Option<String> {
        self.errors.get(id).cloned()
    }

    /// As pressing **Sign in** on the server's card does, without a browser.
    pub(super) fn signing_in(&mut self, server_id: &str) {
        self.sign_ins.insert(server_id.to_owned(), SignIn::Running);
    }

    pub(super) fn type_secret(&mut self, id: &str, field: &str, value: &str) {
        let edit = TextEdit::new(value).secure();
        self.secrets.insert((id.to_owned(), field.to_owned()), edit);
    }

    pub(super) fn typed_secret(&self, id: &str, field: &str) -> Option<String> {
        self.secrets.get(&(id.to_owned(), field.to_owned())).map(|edit| edit.text.clone())
    }
}

/// `resolveActiveScope`: the scope an approval would use.
fn active_scope<'a>(view: &'a ProposalView, chosen: Option<&str>) -> Option<&'a ScopeOption> {
    let find = |id: Option<&str>| view.scope_options.iter().find(|scope| Some(scope.id.as_str()) == id);
    find(chosen).or_else(|| find(view.default_scope_id.as_deref())).or_else(|| view.scope_options.first())
}

impl App {
    /// The app's one proposal service.
    pub fn app_proposals_service(&self) -> Arc<DesktopAppProposals> {
        Arc::clone(self.app_controls.proposals.service.get_or_init(|| Arc::new(DesktopAppProposals::open(self))))
    }

    /// Reads the chat's cards again if they may have changed. A failed read keeps the last ones.
    fn read_cards(&self, chat_id: &str) {
        let ui = &self.app_controls.proposals;
        let mut cards = ui.cards.borrow_mut();
        let known = cards.entry(chat_id.to_owned()).or_default();
        if known.generation == Some(ui.generation) {
            return;
        }
        if known.generation.replace(ui.generation).is_some() {
            known.missed.clear();
        }
        let listed = self.app_proposals_service().service.list(chat_id);
        known.failed = listed.is_err();
        if let Ok(listed) = listed {
            let chat = if listed.is_empty() { None } else { self.services.chats.get(chat_id).ok().flatten() };
            let owned = |view: &ProposalView| owned_proposal(Some(view), &view.id, chat_id, chat.as_ref()).is_ok();
            known.views = listed.into_iter().filter(owned).collect();
        }
    }

    /// The chat's cards that one of its saved messages shows.
    #[cfg(test)]
    pub(super) fn owned_proposals(&self, chat_id: &str) -> Vec<ProposalView> {
        self.read_cards(chat_id);
        let cards = self.app_controls.proposals.cards.borrow();
        cards.get(chat_id).map(|known| known.views.clone()).unwrap_or_default()
    }

    /// The card a saved message of the chat shows.
    fn shown_card(&self, chat_id: &str, id: &str) -> Shown {
        let look = || {
            let cards = self.app_controls.proposals.cards.borrow();
            let known = cards.get(chat_id)?;
            known.views.iter().find(|view| view.id == id).cloned()
        };
        self.read_cards(chat_id);
        if let Some(view) = look() {
            return Shown::Card(Box::new(view));
        }
        if let Some(known) = self.app_controls.proposals.cards.borrow_mut().get_mut(chat_id)
            && known.missed.insert(id.to_owned())
        {
            known.generation = None;
        }
        self.read_cards(chat_id);
        if let Some(view) = look() {
            return Shown::Card(Box::new(view));
        }
        let failed = self.app_controls.proposals.cards.borrow().get(chat_id).is_some_and(|known| known.failed);
        if failed { Shown::Unread } else { Shown::Gone }
    }

    fn signed_in(&self, server_id: &str) -> bool {
        let mut known = self.app_controls.proposals.signed_in.borrow_mut();
        *known.entry(server_id.to_owned()).or_insert_with(|| self.mcp_oauth_status(server_id).authorized)
    }

    /// Sends the person's answer. It is applied off the window's thread, which the commit needs.
    pub(super) fn answer_proposal(&mut self, view: &ProposalView, approve: bool) {
        if !self.app_controls.proposals.busy.insert(view.id.clone()) {
            return;
        }
        let answer = self.proposal_answer(view, approve);
        let ui = &mut self.app_controls.proposals;
        ui.errors.remove(&view.id);
        ui.open_scope = None;
        let (decision, workspace) = match answer {
            Ok(answer) => answer,
            Err(error) => return self.proposal_answered(&view.id, Err(error)),
        };
        let proposals = self.app_proposals_service();
        let (id, chat_id) = (view.id.clone(), view.chat_id.clone());
        let worker = std::thread::Builder::new().name("aiden-app-proposal".to_owned()).spawn(move || {
            // The commit itself runs on this window, so it cannot outlive it.
            let options = RespondOptions::local(|| true).in_chat(&chat_id, workspace.as_deref());
            let result = proposals.service.respond(decision, options).map_err(|error| error.message);
            proposals.host.window.post(move |s| s.proposal_answered(&id, result));
        });
        if worker.is_err() {
            self.proposal_answered(&view.id, Err(FAILED.to_owned()));
        }
    }

    /// The answer to send, checked against the chat as it is stored now.
    fn proposal_answer(&self, view: &ProposalView, approve: bool) -> Result<(Decision, Option<String>), String> {
        let chat = self.services.chats.get(&view.chat_id).map_err(|error| error.to_string())?;
        let workspace = owned_proposal(Some(view), &view.id, &view.chat_id, chat.as_ref())?;
        let ui = &self.app_controls.proposals;
        let scope = active_scope(view, ui.scopes.get(&view.id).map(String::as_str));
        let secrets = if approve { typed_secrets(view, &ui.secrets)? } else { Secrets::default() };
        let decision = Decision {
            proposal_id: view.id.clone(),
            approve,
            digest: scope.map_or(&view.digest, |scope| &scope.digest).clone(),
            scope_id: scope.map(|scope| scope.id.clone()),
            secrets,
        };
        Ok((decision, workspace))
    }

    fn proposal_answered(&mut self, id: &str, result: Result<ProposalView, String>) {
        let ui = &mut self.app_controls.proposals;
        ui.busy.remove(id);
        ui.refresh();
        match result {
            Ok(view) => {
                ui.scopes.remove(id);
                ui.errors.remove(id);
                ui.forget_secrets(id);
                if view.status == ProposalStatus::Approved {
                    after_approval(self, view.kind);
                }
            }
            Err(error) => {
                ui.errors.insert(id.to_owned(), if error.is_empty() { FAILED.to_owned() } else { error });
            }
        }
        self.sync();
    }

    /// Signs in to the MCP server an approved card added.
    fn sign_in_from_card(&mut self, server_id: &str) {
        let server = self.services.mcp.configured_servers().into_iter().find(|server| server.id == server_id);
        let state = match server {
            Some(server) => {
                drop(self.mcp_authorize(&server));
                SignIn::Running
            }
            None => SignIn::Failed("MCP server is no longer configured.".to_owned()),
        };
        self.app_controls.proposals.sign_ins.insert(server_id.to_owned(), state);
    }
}

fn typed_secrets(view: &ProposalView, typed: &HashMap<FieldId, TextEdit>) -> Result<Secrets, String> {
    let mut secrets = Object::new();
    for field in &view.secret_fields {
        if let Some(edit) = typed.get(&(view.id.clone(), field.key.clone())).filter(|edit| !edit.text.is_empty()) {
            secrets.insert(field.key.as_str(), edit.text.as_str().into());
        }
    }
    parse_secrets(&Value::Object(secrets))
}

/// Settles a sign-in a card started; false when no card started it.
pub fn sign_in_finished(s: &mut App, server_id: &str, result: &Result<McpAuthorizeResult, String>) -> bool {
    let sign_ins = &mut s.app_controls.proposals.sign_ins;
    if sign_ins.get(server_id) != Some(&SignIn::Running) {
        return false;
    }
    let failed = match result {
        Ok(result) if result.authorized => None,
        Ok(result) => Some(result.connection_error.clone().unwrap_or_else(|| "Sign-in was not completed.".to_owned())),
        Err(error) => Some(error.clone()),
    };
    match failed {
        Some(why) => drop(sign_ins.insert(server_id.to_owned(), SignIn::Failed(why))),
        None => drop(sign_ins.remove(server_id)),
    }
    s.app_controls.proposals.refresh();
    s.sync();
    true
}

/// What a message's reference to a card leads to.
enum Shown {
    Card(Box<ProposalView>),
    /// Expired, pruned, or no longer this chat's.
    Gone,
    /// The cards could not be read.
    Unread,
}

/// The cards a saved reply of the open chat shows (`message.appProposals`).
pub fn message_cards(s: &App, message: &ChatMessage) -> Vec<El> {
    let Some(refs) = message.extra.get("appProposals").and_then(parse_proposal_refs) else { return Vec::new() };
    // Another computer keeps its own cards.
    if crate::remote_chat::active(s) {
        return Vec::new();
    }
    let chat_id = s.composer_chat_id();
    let (p, t, _) = crate::hosts::kit(s);
    let ui = &s.app_controls.proposals;
    refs.iter()
        .map(|reference| match s.shown_card(&chat_id, &reference.id) {
            Shown::Card(view) if view.status == ProposalStatus::Pending => pending_card(ui, &view, &p, &t),
            Shown::Card(view) => {
                let signed_in = view.oauth_server_id.as_deref().is_some_and(|id| s.signed_in(id));
                settled_card(ui, &view, signed_in, &p, &t)
            }
            Shown::Gone => receipt(&reference.id, &reference.title, GONE, &p, &t),
            Shown::Unread => receipt(&reference.id, &reference.title, &reference.summary, &p, &t),
        })
        .collect()
}

fn frame(id: &str, title: &str, p: &Pal) -> El {
    col()
        .key(format!("app-proposal-{id}"))
        .role("region")
        .label(title.to_owned())
        .w_full()
        .my(8.0)
        .gap(12.0)
        .radius(RADII.card)
        .fill(p.well)
        .px(16.0)
        .py(14.0)
}

fn receipt_words(title: &str, line: &str, p: &Pal, t: &Type) -> El {
    col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(title.to_owned()).font(t.small_strong).color(p.text).wrap())
        .child(text(line.to_owned()).role("status").font(t.mini).color(p.text2).wrap())
}

/// A card there is nothing left to answer on.
fn receipt(id: &str, title: &str, line: &str, p: &Pal, t: &Type) -> El {
    frame(id, title, p).child(receipt_words(title, line, p, t))
}

fn error_line(error: &str, p: &Pal, t: &Type) -> El {
    text(error.to_owned()).role("alert").font(t.mini).color(p.status(Tone::Red).ink).wrap()
}

fn pending_card(ui: &AppProposalsUi, view: &ProposalView, p: &Pal, t: &Type) -> El {
    let busy = ui.answering(&view.id);
    let key = format!("app-proposal-{}", view.id);
    let heading = col()
        .w_full()
        .gap(2.0)
        .child(text(view.title.clone()).role("heading").font(t.small_strong).color(p.text).wrap())
        .child(text(view.summary.clone()).font(t.mini).color(p.text2).wrap());
    let mut card = frame(&view.id, &view.title, p).child(heading);
    if !view.warnings.is_empty() {
        let mut warnings = col().w_full().gap(4.0).radius(RADII.control).fill(p.background).px(12.0).py(8.0);
        for warning in &view.warnings {
            warnings =
                warnings.child(text(warning.clone()).font(t.mini).color(p.status(Tone::Warning).ink).wrap().w_full());
        }
        card = card.child(warnings);
    }
    if !view.details.is_empty() {
        let mut rows = col().w_full().gap(6.0);
        for (index, detail) in view.details.iter().enumerate() {
            rows = rows.child(detail_row(&format!("{key}-detail-{index}"), detail, p, t));
        }
        card = card.child(rows);
    }
    if view.scope_options.len() > 1 {
        card = card.child(scope_select(ui, view, &key, busy, p, t));
    }
    for field in &view.secret_fields {
        card = card.child(secret_field(ui, view, field, &key, busy, p, t));
    }
    if let Some(error) = ui.errors.get(&view.id) {
        card = card.child(error_line(error, p, t));
    }
    let (declined, approved) = (view.clone(), view.clone());
    let approve = if busy { "Applying…" } else { view.approve_label.as_deref().unwrap_or("Approve") };
    card.child(
        row()
            .w_full()
            .justify_end()
            .gap(8.0)
            .child(
                Button::<App>::new(format!("{key}-decline"), "Decline")
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .disabled(busy)
                    .on_press(move |s: &mut App, _| s.answer_proposal(&declined, false))
                    .build(p, t),
            )
            .child(
                Button::<App>::new(format!("{key}-approve"), approve)
                    .size(Size::Small)
                    .disabled(busy)
                    .on_press(move |s: &mut App, _| s.answer_proposal(&approved, true))
                    .build(p, t),
            ),
    )
}

fn detail_row(key: &str, detail: &DetailRow, p: &Pal, t: &Type) -> El {
    let label = text(detail.label.clone()).font(t.mini).color(p.text2);
    let font = if detail.monospace == Some(true) { t.code } else { t.mini };
    let value = text(detail.value.clone()).font(font).color(p.text).wrap();
    if detail.multiline == Some(true) {
        let block = col()
            .key(key.to_owned())
            .w_full()
            .max_h(DETAIL_MAX_H)
            .scroll(ScrollSpec::default())
            .radius(RADII.control)
            .fill(p.background)
            .px(12.0)
            .py(8.0)
            .child(value.w_full());
        return col().w_full().gap(4.0).child(label).child(block);
    }
    let value = row().grow(1.0).min_w(0.0).justify_end().child(value.min_w(0.0));
    row().key(key.to_owned()).w_full().items_start().justify_between().gap(16.0).child(label).child(value)
}

fn scope_select(ui: &AppProposalsUi, view: &ProposalView, key: &str, busy: bool, p: &Pal, t: &Type) -> El {
    let active = active_scope(view, ui.scopes.get(&view.id).map(String::as_str));
    let open = !busy && ui.open_scope.as_ref() == Some(&view.id);
    let id = view.id.clone();
    let trigger = select_trigger(
        &format!("{key}-scope"),
        "Scope",
        active.map_or("", |scope| &scope.label),
        open,
        (SelectSize::Small, busy),
        move |s: &mut App| {
            let open = &mut s.app_controls.proposals.open_scope;
            *open = (open.as_ref() != Some(&id)).then(|| id.clone());
        },
        p,
        t,
    );
    let mut select = col().w_full().gap(4.0).child(
        row()
            .w_full()
            .items_center()
            .justify_between()
            .gap(16.0)
            .child(text("Scope").font(t.mini).color(p.text2))
            .child(trigger),
    );
    if open {
        let mut list = col()
            .key(format!("{key}-scope-options"))
            .role("listbox")
            .label("Scope")
            .w_full()
            .gap(2.0)
            .padding(4.0)
            .radius(RADII.menu)
            .fill(p.popover);
        for scope in &view.scope_options {
            let (card, chosen) = (view.id.clone(), scope.id.clone());
            let mut words = col().child(text(scope.label.clone()).font(t.small).color(p.text));
            if let Some(description) = &scope.description {
                words = words.child(text(description.clone()).font(t.mini).color(p.text2).wrap());
            }
            list = list.child(
                row()
                    .key(format!("{key}-scope-option-{}", scope.id))
                    .role("option")
                    .label(scope.label.clone())
                    .focus_selected(active.is_some_and(|active| active.id == scope.id))
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .hover_fill(p.control)
                    .on_press(move |s: &mut App| {
                        let ui = &mut s.app_controls.proposals;
                        ui.scopes.insert(card.clone(), chosen.clone());
                        ui.open_scope = None;
                    })
                    .child(words),
            );
        }
        select = select.child(list);
    }
    select
}

fn secret_field(
    ui: &AppProposalsUi,
    view: &ProposalView,
    field: &SecretField,
    key: &str,
    busy: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let id: FieldId = (view.id.clone(), field.key.clone());
    let label = if field.required == Some(true) { field.label.clone() } else { format!("{} (optional)", field.label) };
    let empty = TextEdit::default().secure();
    let edit = ui.secrets.get(&id).unwrap_or(&empty);
    let focused = ui.focused.as_ref() == Some(&id);
    let (typed, seen) = (id.clone(), id);
    let input = text_input(edit, t.regular)
        .key(format!("{key}-secret-{}", field.key))
        .label(label.clone())
        .single_line()
        .placeholder(field.placeholder.clone().unwrap_or_else(|| "Paste secret value".to_owned()), p.text2)
        .caret(p.text, p.list_selection)
        .color(p.text)
        .grow(1.0)
        .min_w(aiden_ui::components::field::MIN_FIELD_W)
        .no_focus_ring()
        .on_focus_change(move |s: &mut App, on: bool, _tx: &mut rune::Tx| {
            let focused = &mut s.app_controls.proposals.focused;
            if on {
                *focused = Some(seen.clone());
            } else if focused.as_ref() == Some(&seen) {
                *focused = None;
            }
        })
        .on_edit(move |s: &mut App| {
            let secrets = &mut s.app_controls.proposals.secrets;
            secrets.entry(typed.clone()).or_insert_with(|| TextEdit::default().secure())
        });
    let mut shell = row()
        .w_full()
        .items_center()
        .h(32.0)
        .px(12.0)
        .radius(RADII.control)
        .border(1.0, p.border_field)
        .hover_border(hover_border(p))
        .fill(if focused { p.control } else { p.input })
        .child(input);
    if busy {
        shell = shell.opacity(DISABLED_OPACITY).disabled(true);
    }
    let mut out = col()
        .w_full()
        .gap(4.0)
        .child(text(label).font(rune::TextStyle { weight: aiden_ui::typo::weight::MEDIUM, ..t.mini }).color(p.text))
        .child(shell);
    if let Some(description) = &field.description {
        out = out.child(text(description.clone()).font(t.mini).color(p.text3).wrap());
    }
    out
}

/// What a settled card says.
fn outcome(view: &ProposalView) -> String {
    let otherwise = if view.status == ProposalStatus::Approved { "Applied." } else { "Declined." };
    view.outcome_message.clone().unwrap_or_else(|| otherwise.to_owned())
}

fn settled_card(ui: &AppProposalsUi, view: &ProposalView, signed_in: bool, p: &Pal, t: &Type) -> El {
    let outcome = outcome(view);
    let button = |name: &str, label: &str| {
        Button::<App>::new(format!("app-proposal-{}-{name}", view.id), label.to_owned()).size(Size::Small)
    };
    let mut error = None;
    let action = if view.status != ProposalStatus::Approved {
        None
    } else if let Some(server_id) = view.oauth_server_id.clone() {
        let state = ui.sign_ins.get(&server_id);
        if let Some(SignIn::Failed(why)) = state.filter(|_| !signed_in) {
            error = Some(error_line(why, p, t));
        }
        let running = state == Some(&SignIn::Running);
        Some(if signed_in {
            text("Signed in").role("status").font(t.mini).color(p.text2)
        } else {
            button("sign-in", if running { "Signing in…" } else { "Sign in" })
                .disabled(running)
                .on_press(move |s: &mut App, _| s.sign_in_from_card(&server_id))
                .build(p, t)
        })
    } else if outcome.ends_with(APPROVE_COMMAND) {
        Some(
            button("connectors", "Open Connectors")
                .on_press(|s: &mut App, _| {
                    let section = Some(SettingsSection::Mcp.id().to_owned());
                    s.go_to(Route::Settings { section });
                })
                .build(p, t),
        )
    } else {
        None
    };
    let words = receipt_words(&view.title, &outcome, p, t);
    let line = row().w_full().items_center().justify_between().gap(12.0).child(words).children(action);
    frame(&view.id, &view.title, p).child(line).children(error)
}

#[cfg(test)]
mod tests {
    use aiden_app_proposals::ProposalKind;

    use super::*;

    fn view() -> ProposalView {
        ProposalView::new("p1", ProposalKind::McpSave, "Add a server", "For this chat")
    }

    #[test]
    fn an_approval_uses_the_chosen_scope_then_the_default_then_the_first() {
        let scope = |id: &str| ScopeOption {
            id: id.to_owned(),
            label: id.to_owned(),
            description: None,
            digest: format!("digest-{id}"),
        };
        let mut view = view();
        assert_eq!(active_scope(&view, None), None);
        view.scope_options = vec![scope("everywhere"), scope("here")];
        assert_eq!(active_scope(&view, None).map(|scope| scope.id.as_str()), Some("everywhere"));
        view.default_scope_id = Some("here".to_owned());
        assert_eq!(active_scope(&view, None).map(|scope| scope.id.as_str()), Some("here"));
        assert_eq!(active_scope(&view, Some("everywhere")).map(|scope| scope.id.as_str()), Some("everywhere"));
        assert_eq!(active_scope(&view, Some("gone")).map(|scope| scope.id.as_str()), Some("here"));
    }

    #[test]
    fn a_settled_card_says_what_happened() {
        let mut view = view();
        view.status = ProposalStatus::Declined;
        assert_eq!(outcome(&view), "Declined.");
        view.status = ProposalStatus::Approved;
        assert_eq!(outcome(&view), "Applied.");
        view.outcome_message = Some("Added \"Docs\".".to_owned());
        assert_eq!(outcome(&view), "Added \"Docs\".");
    }
}
