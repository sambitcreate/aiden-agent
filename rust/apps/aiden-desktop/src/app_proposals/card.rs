//! `AppProposalCard`: a proposed change to Aiden, and the person's answer to it.

use std::cell::{OnceCell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use aiden_app_proposals::{
    Decision, DetailRow, ProposalStatus, ProposalView, RespondOptions, ScopeOption, SecretField, Secrets,
    owned_proposal, parse_secrets,
};
use aiden_feature_settings::SettingsHost as _;
use aiden_feature_settings::mcp::McpAuthorizeResult;
use aiden_json::{Object, Value};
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
const DETAIL_MAX_H: f32 = 192.0;

/// Where a settled card's sign-in got to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum SignIn {
    Running,
    Done,
    Failed(String),
}

/// A card's id and one of its masked fields.
type FieldId = (String, String);
/// The generation a chat's cards were read at, and what was read.
type ReadCards = (u64, Vec<ProposalView>);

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
    /// Answered in this window: these stay on screen with their outcome.
    answered: HashSet<String>,
    errors: HashMap<String, String>,
    /// The scope chosen on a card, when it is not the first one offered.
    scopes: HashMap<String, String>,
    open_scope: Option<String>,
    /// What is typed in masked fields. It goes with the answer and is never kept after it.
    secrets: HashMap<FieldId, TextEdit>,
    focused: Option<FieldId>,
    /// Sign-ins started from a card, by MCP server.
    sign_ins: HashMap<String, SignIn>,
}

impl AppProposalsUi {
    /// Reads the cards again on the next frame.
    pub fn refresh(&mut self) {
        self.generation += 1;
    }

    /// Whether an answer to the card is being applied.
    pub fn answering(&self, id: &str) -> bool {
        self.busy.contains(id)
    }

    fn forget_secrets(&mut self, id: &str) {
        self.secrets.retain(|(card, _), _| card != id);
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

    /// `appProposals` for the reply just finished in `chat_id`.
    pub fn take_shown_proposals(&mut self, chat_id: &str) -> Option<Value> {
        self.app_controls.proposals.refresh();
        self.app_controls.proposals.service.get()?.take_shown(chat_id)
    }

    /// The chat's cards that one of its saved messages shows. A failed read keeps the last ones.
    pub(super) fn owned_proposals(&self, chat_id: &str) -> Vec<ProposalView> {
        let ui = &self.app_controls.proposals;
        let mut cards = ui.cards.borrow_mut();
        let known = cards.entry(chat_id.to_owned()).or_insert_with(|| (u64::MAX, Vec::new()));
        if known.0 != ui.generation {
            known.0 = ui.generation;
            if let Ok(listed) = self.app_proposals_service().service.list(chat_id) {
                let chat = if listed.is_empty() { None } else { self.services.chats.get(chat_id).ok().flatten() };
                let owned = |view: &ProposalView| owned_proposal(Some(view), &view.id, chat_id, chat.as_ref()).is_ok();
                known.1 = listed.into_iter().filter(owned).collect();
            }
        }
        known.1.clone()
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
        ui.forget_secrets(&view.id);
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
                ui.answered.insert(id.to_owned());
                ui.scopes.remove(id);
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
    let Some(state) = s.app_controls.proposals.sign_ins.get_mut(server_id) else { return false };
    if *state != SignIn::Running {
        return false;
    }
    *state = match result {
        Ok(result) if result.authorized => SignIn::Done,
        Ok(result) => {
            SignIn::Failed(result.connection_error.clone().unwrap_or_else(|| "Sign-in was not completed.".to_owned()))
        }
        Err(error) => SignIn::Failed(error.clone()),
    };
    s.sync();
    true
}

/// The open chat's cards: those waiting for an answer, and those answered in this window.
pub fn proposal_cards(s: &App, chat_id: &str, p: &Pal, t: &Type) -> Vec<El> {
    let ui = &s.app_controls.proposals;
    s.owned_proposals(chat_id)
        .iter()
        .filter_map(|view| match view.status {
            ProposalStatus::Pending => Some(pending_card(ui, view, p, t)),
            _ => ui.answered.contains(&view.id).then(|| settled_card(ui, view, p, t)),
        })
        .collect()
}

fn frame(view: &ProposalView, p: &Pal) -> El {
    col()
        .key(format!("app-proposal-{}", view.id))
        .role("region")
        .label(view.title.clone())
        .w_full()
        .gap(12.0)
        .radius(RADII.card)
        .fill(p.well)
        .px(16.0)
        .py(14.0)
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
    let mut card = frame(view, p).child(heading);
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
    let mut out = col().w_full().gap(4.0).child(text(label).font(t.mini).color(p.text2)).child(shell);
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

fn settled_card(ui: &AppProposalsUi, view: &ProposalView, p: &Pal, t: &Type) -> El {
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(view.title.clone()).font(t.small_strong).color(p.text).truncate())
        .child(text(outcome(view)).role("status").font(t.mini).color(p.text2).wrap());
    let mut line = row().w_full().items_center().justify_between().gap(12.0).child(words);
    let mut card = frame(view, p);
    if view.status == ProposalStatus::Approved
        && let Some(server_id) = view.oauth_server_id.clone()
    {
        let state = ui.sign_ins.get(&server_id);
        let label = match state {
            Some(SignIn::Running) => "Signing in…",
            Some(SignIn::Done) => "Signed in",
            _ => "Sign in",
        };
        line = line.child(
            Button::<App>::new(format!("app-proposal-{}-sign-in", view.id), label)
                .size(Size::Small)
                .disabled(matches!(state, Some(SignIn::Running | SignIn::Done)))
                .on_press(move |s: &mut App, _| s.sign_in_from_card(&server_id))
                .build(p, t),
        );
        card = card.child(line);
        return match state {
            Some(SignIn::Failed(error)) => card.child(error_line(error, p, t)),
            _ => card,
        };
    }
    card = card.child(line);
    card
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
