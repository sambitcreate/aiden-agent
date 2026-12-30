//! Profile → Permissions → Start chats in workspaces (`renderer/main/bots/bot-chat-places.tsx`).

use std::rc::Rc;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{Chrome, field_set};
use rune::{El, col, el, row, text};
use serde::{Deserialize, Serialize};

use crate::ActionCallback;
use crate::panel_fields::{PanelLook, SelectAccess, SelectField, filled, loading_row, notice, select, stacked};

/// Approval policy for a workspace where a Bot may start chats (`BotChatPlaceApproval`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BotChatPlaceApproval {
    #[default]
    Ask,
    Always,
}

impl BotChatPlaceApproval {
    pub fn label(self) -> &'static str {
        match self {
            Self::Ask => "Ask each time",
            Self::Always => "Always allow",
        }
    }

    const fn key(self) -> &'static str {
        match self {
            Self::Ask => "ask",
            Self::Always => "always",
        }
    }

    fn of_key(key: &str) -> Self {
        if key == "always" { Self::Always } else { Self::Ask }
    }
}

/// Persisted Bot chat place (`BotChatPlace`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatPlace {
    pub workspace_id: String,
    pub approval: BotChatPlaceApproval,
}

/// Resolved workspace row in `BotChatPlacesView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatPlaceEntry {
    pub workspace_id: String,
    pub name: String,
    pub folder_path: String,
    #[serde(default)]
    pub approval: BotChatPlaceApproval,
}

/// Available workspace that can be added to `BotChatPlacesView`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotAvailableWorkspace {
    pub workspace_id: String,
    pub name: String,
    pub folder_path: String,
}

/// View returned by `bots:chatPlaces` (`BotChatPlacesView`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotChatPlacesView {
    pub places: Vec<BotChatPlaceEntry>,
    pub available: Vec<BotAvailableWorkspace>,
    pub enabled: bool,
}

/// A child chat started by the Bot (`StartedChatView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedChatView {
    pub chat_id: String,
    pub title: String,
    /// `idle | running | waiting_for_input | waiting_for_approval | done | failed`
    pub state: String,
    /// Why a failed chat ended, such as `interrupted`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default)]
    pub took_over: bool,
}

/// Whether a started child chat is still working (`startedChatWorking`).
pub fn started_chat_working(chat: &StartedChatView) -> bool {
    matches!(chat.state.as_str(), "running" | "waiting_for_input" | "waiting_for_approval")
}

/// Status description for a started child chat (`startedChatStatus`).
pub fn started_chat_status(chat: &StartedChatView) -> String {
    let base = match chat.state.as_str() {
        _ if chat.took_over => "Yours now",
        "running" => "Working",
        "waiting_for_approval" => "Needs your approval",
        "waiting_for_input" => "Needs your answer",
        "done" if chat.outcome.as_deref() == Some("stopped") => "Stopped",
        "done" => "Done",
        "failed" if chat.reason.as_deref() == Some("interrupted") => "Interrupted",
        "failed" => "Stopped with an error",
        _ => "Idle",
    };
    match &chat.branch {
        Some(branch) if !branch.is_empty() => format!("{base} · {branch}"),
        _ => base.to_owned(),
    }
}

/// How the Permissions row sums up the list (`botChatPlacesSummary`).
pub fn bot_chat_places_summary(view: Option<&BotChatPlacesView>) -> String {
    let Some(view) = view else {
        return "Workspaces where it may start chats".to_owned();
    };
    if !view.enabled {
        return "Off for every Bot in Settings → Approvals & Automation → Approvals → Advanced".to_owned();
    }
    match view.places.len() {
        0 => "Nowhere yet".to_owned(),
        1 => view.places[0].name.clone(),
        n => format!("{n} workspaces"),
    }
}

/// Actions emitted by [`bot_chat_places_dialog`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotChatPlacesAction {
    Save(Vec<BotChatPlace>),
    SelectCandidate(String),
    OpenChat(String),
    StopChat(String),
    RetryStarted,
    RetryPlaces,
    Close,
}

/// UI state for `BotChatPlacesDialog`.
#[derive(Debug, Clone, Default)]
pub struct BotChatPlacesDialogState {
    pub bot_name: String,
    pub view: Option<BotChatPlacesView>,
    pub view_error: bool,
    pub started: Option<Vec<StartedChatView>>,
    pub started_error: bool,
    pub candidate: String,
    pub saving: bool,
    pub stopping: Option<String>,
    pub error: Option<String>,
}

impl BotChatPlacesDialogState {
    pub fn current_places(&self) -> Vec<BotChatPlace> {
        self.view
            .as_ref()
            .map(|v| {
                v.places
                    .iter()
                    .map(|p| BotChatPlace { workspace_id: p.workspace_id.clone(), approval: p.approval })
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// The body of `BotChatPlacesDialog` (`bot-chat-places.tsx`); the host puts the dialog around it.
pub fn bot_chat_places_dialog<S: 'static>(
    state: &BotChatPlacesDialogState,
    select_access: SelectAccess<'_, S>,
    on_action: ActionCallback<S, BotChatPlacesAction>,
    look: PanelLook<'_>,
) -> El {
    let PanelLook { p, t, .. } = look;
    let about = format!(
        "{} can start ordinary Aiden chats in these workspaces, or in a worktree of one, and hand each a task. Ask each time shows you a card before each start; Always allow also lets its routines and check-ins start chats there.",
        state.bot_name
    );
    let mut body = col()
        .key("bot-chat-places-dialog")
        .w_full()
        .min_w(0.0)
        .gap(16.0)
        .child(text(about).font(t.small).color(p.text2).wrap());
    if state.view.as_ref().is_some_and(|view| !view.enabled) {
        let off = "Chats can’t start other chats right now: it’s off in Settings → Approvals & Automation → Approvals → Advanced.";
        let off = text(off).font(t.small).color(p.text3).wrap();
        body = body.child(el().key("bot-chat-places-disabled-status").role("status").child(off));
    }
    if let Some(error) = &state.error {
        body = body.child(notice("bot-chat-places-error", error.clone(), true, p, t));
    }
    let set = |key: &str, title: &str, rows: Vec<El>| field_set(key, title, None, rows, Chrome::Default, p, t).mb(0.0);
    let again = |key: &str, action: BotChatPlacesAction| press((key, "Try again"), None, action, &on_action);
    if let Some(view) = &state.view {
        let rows = workspaces(state, view, select_access, &on_action, look);
        body = body.child(set("bot-chat-places-set", "Workspaces", rows));
    } else if state.view_error {
        let again = again("bot-chat-places-retry", BotChatPlacesAction::RetryPlaces).build(p, t);
        body = body.child(stacked("bot-chat-places-load-error", "Couldn’t load the workspaces", None, again, p, t));
    } else {
        body = body.child(loading_row("bot-chat-places-loading", "Loading workspaces…", p));
    }
    if state.started_error && state.started.is_none() {
        let again = again("bot-started-chats-retry", BotChatPlacesAction::RetryStarted).build(p, t);
        body = body.child(stacked("bot-started-chats-error", "Couldn’t load the chats it started", None, again, p, t));
    }
    let started = state.started.iter().flatten().map(|chat| started_chat(state, chat, &on_action, look));
    let started: Vec<El> = started.collect();
    if !started.is_empty() {
        body = body.child(set("bot-started-chats-set", "Chats it started", started));
    }
    body
}

fn press<S: 'static>(
    (key, label): (&str, &str),
    name: Option<String>,
    action: BotChatPlacesAction,
    on_action: &ActionCallback<S, BotChatPlacesAction>,
) -> Button<S> {
    let on_action = on_action.clone();
    let button = Button::new(key, label).size(Size::Small).on_press(move |s: &mut S, _tx| on_action(s, action.clone()));
    match name {
        Some(name) => button.aria_label(name).variant(Variant::Transparent),
        None => button,
    }
}

fn workspaces<S: 'static>(
    state: &BotChatPlacesDialogState,
    view: &BotChatPlacesView,
    select_access: SelectAccess<'_, S>,
    on_action: &ActionCallback<S, BotChatPlacesAction>,
    look: PanelLook<'_>,
) -> Vec<El> {
    let PanelLook { p, t, .. } = look;
    let disabled = state.saving;
    let current = state.current_places();
    let mut rows = Vec::new();
    for place in &view.places {
        let id = &place.workspace_id;
        let save = on_action.clone();
        let (listed, changed) = (current.clone(), id.clone());
        let approval = select(
            SelectField {
                key: &format!("bot-chat-place-approval-{id}"),
                label: &format!("When {} starts a chat in {}", state.bot_name, place.name),
                value: place.approval.key(),
                choices: [BotChatPlaceApproval::Ask, BotChatPlaceApproval::Always]
                    .map(|approval| (approval.key().to_owned(), approval.label().to_owned()))
                    .to_vec(),
                disabled,
                ..Default::default()
            },
            select_access,
            Rc::new(move |s: &mut S, chosen: &str| {
                let mut places = listed.clone();
                if let Some(place) = places.iter_mut().find(|place| place.workspace_id == changed) {
                    place.approval = BotChatPlaceApproval::of_key(chosen);
                }
                save(s, BotChatPlacesAction::Save(places));
            }),
            look,
        );
        let left = current.iter().filter(|row| row.workspace_id != *id).cloned().collect();
        let remove = press(
            (&format!("bot-chat-place-remove-{id}"), "Remove"),
            Some(format!("Remove {}", place.name)),
            BotChatPlacesAction::Save(left),
            on_action,
        );
        let remove = remove.disabled(disabled).build(p, t);
        let controls = col().gap(8.0).child(approval).child(row().ml(-8.0).child(remove));
        let key = format!("bot-chat-place-{id}");
        rows.push(filled(&key, &place.name, Some(&place.folder_path), controls, p, t));
    }
    if rows.is_empty() {
        let none = text("No workspaces yet.").font(t.small).color(p.text3);
        rows.push(filled("bot-chat-places-empty", "", None, none, p, t));
    }
    let can_add = !disabled && view.available.iter().any(|w| w.workspace_id == state.candidate);
    let mut with_added = current;
    with_added.push(BotChatPlace { workspace_id: state.candidate.clone(), approval: BotChatPlaceApproval::Ask });
    let add = press(("bot-chat-places-add", "Add"), None, BotChatPlacesAction::Save(with_added), on_action);
    let choose = on_action.clone();
    let candidate = select(
        SelectField {
            key: "bot-chat-places-picker",
            label: "Workspace to add",
            value: &state.candidate,
            choices: view.available.iter().map(|w| (w.workspace_id.clone(), w.name.clone())).collect(),
            placeholder: if view.available.is_empty() { "No other project workspaces" } else { "Choose a workspace" },
            disabled: disabled || view.available.is_empty(),
            ..Default::default()
        },
        select_access,
        Rc::new(move |s: &mut S, id: &str| choose(s, BotChatPlacesAction::SelectCandidate(id.to_owned()))),
        look,
    );
    let add = col().gap(8.0).child(candidate).child(row().child(add.disabled(!can_add).build(p, t)));
    rows.push(filled("bot-chat-places-add-row", "Add a workspace", None, add, p, t));
    rows
}

/// One chat the Bot started, with Open and, while it works, Stop.
fn started_chat<S: 'static>(
    state: &BotChatPlacesDialogState,
    chat: &StartedChatView,
    on_action: &ActionCallback<S, BotChatPlacesAction>,
    PanelLook { p, t, .. }: PanelLook<'_>,
) -> El {
    let id = &chat.chat_id;
    let open = press(
        (&format!("bot-started-open-{id}"), "Open"),
        Some(format!("Open {}", chat.title)),
        BotChatPlacesAction::OpenChat(id.clone()),
        on_action,
    );
    let mut controls = row().items_center().gap(8.0).child(open.build(p, t));
    if started_chat_working(chat) && !chat.took_over {
        let stop = press(
            (&format!("bot-started-stop-{id}"), "Stop"),
            Some(format!("Stop {}", chat.title)),
            BotChatPlacesAction::StopChat(id.clone()),
            on_action,
        );
        controls = controls.child(stop.disabled(state.stopping.is_some()).build(p, t));
    }
    stacked(&format!("bot-started-{id}"), &chat.title, Some(&started_chat_status(chat)), controls, p, t)
}
