//! Profile → Permissions → Start chats in workspaces (`renderer/main/bots/bot-chat-places.tsx`).

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::{Chrome, FieldLayout, field, field_set};
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};
use serde::{Deserialize, Serialize};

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
    TogglePicker,
    ToggleApprovalMenu(String),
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
    /// The "Workspace to add" combobox's dropdown is open.
    pub picker_open: bool,
    /// The workspace whose approval combobox is open, by id.
    pub approval_open: Option<String>,
    pub saving: bool,
    pub stopping: Option<String>,
    pub error: Option<String>,
}

impl BotChatPlacesDialogState {
    pub fn toggle_picker(&mut self) {
        self.picker_open = !self.picker_open;
    }

    pub fn select_candidate(&mut self, workspace_id: String) {
        self.candidate = workspace_id;
        self.picker_open = false;
    }

    pub fn toggle_approval_menu(&mut self, workspace_id: &str) {
        if self.approval_open.as_deref() == Some(workspace_id) {
            self.approval_open = None;
        } else {
            self.approval_open = Some(workspace_id.to_owned());
        }
    }

    pub fn close_menus(&mut self) {
        self.picker_open = false;
        self.approval_open = None;
    }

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

/// Renders `BotChatPlacesDialog` (`bot-chat-places.tsx`).
pub fn bot_chat_places_dialog<S: 'static>(
    state: &BotChatPlacesDialogState,
    on_action: crate::ActionCallback<S, BotChatPlacesAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut body = col()
        .key("bot-chat-places-dialog")
        .role("dialog")
        .label(format!("Start chats in workspaces · {}", state.bot_name))
        .gap(12.0)
        .child(
            text(format!(
                "{} can start ordinary Aiden chats in these workspaces, or in a worktree of one, and hand each a task. Ask each time shows you a card before each start; Always allow also lets its routines and check-ins start chats there.",
                state.bot_name
            ))
            .font(t.small)
            .color(p.text2),
        );

    if let Some(view) = &state.view
        && !view.enabled
    {
        body = body.child(
            el().key("bot-chat-places-disabled-status").role("status").child(
                text("Chats can’t start other chats right now: it’s off in Settings → Approvals & Automation → Approvals → Advanced.")
                    .font(t.small)
                    .color(p.text3),
            ),
        );
    }

    if let Some(err) = &state.error {
        body = body.child(
            el().key("bot-chat-places-error")
                .role("alert")
                .child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }

    let disabled = state.saving || state.view.is_none();

    if state.view_error && state.view.is_none() {
        let cb = on_action.clone();
        body = body.child(field(
            "bot-chat-places-load-error",
            "Couldn’t load the workspaces",
            None,
            Button::new("bot-chat-places-retry", "Try again")
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| cb(s, BotChatPlacesAction::RetryPlaces))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    } else if let Some(view) = &state.view {
        let mut ws_rows: Vec<El> = Vec::new();
        if view.places.is_empty() {
            ws_rows.push(field(
                "bot-chat-places-empty",
                "No workspaces yet.",
                None,
                el(),
                FieldLayout::Trailing,
                Chrome::Settings,
                p,
                t,
            ));
        } else {
            let current = state.current_places();
            for place in &view.places {
                let cb_toggle = on_action.clone();
                let ws_id = place.workspace_id.clone();
                let approval_ctl = el()
                    .key(format!("bot-chat-place-approval-{}", place.workspace_id))
                    .role("combobox")
                    .label(format!("When {} starts a chat in {}", state.bot_name, place.name))
                    .disabled(disabled)
                    .on_press(move |s: &mut S| {
                        if !disabled {
                            cb_toggle(s, BotChatPlacesAction::ToggleApprovalMenu(ws_id.clone()));
                        }
                    })
                    .child(text(place.approval.label()).font(t.small).color(p.text));
                let mut approval_box = col().gap(2.0).child(approval_ctl);
                if state.approval_open.as_deref() == Some(place.workspace_id.as_str()) && !disabled {
                    let mut menu = col()
                        .key(format!("bot-chat-place-approval-menu-{}", place.workspace_id))
                        .role("listbox")
                        .label(format!("When {} starts a chat in {}", state.bot_name, place.name))
                        .gap(2.0);
                    for approval in [BotChatPlaceApproval::Ask, BotChatPlaceApproval::Always] {
                        let updated: Vec<BotChatPlace> = current
                            .iter()
                            .map(|row| {
                                if row.workspace_id == place.workspace_id {
                                    BotChatPlace { workspace_id: row.workspace_id.clone(), approval }
                                } else {
                                    row.clone()
                                }
                            })
                            .collect();
                        let cb_appr = on_action.clone();
                        menu = menu.child(
                            el().key(format!(
                                "bot-chat-place-approval-option-{}-{}",
                                place.workspace_id,
                                match approval {
                                    BotChatPlaceApproval::Ask => "ask",
                                    BotChatPlaceApproval::Always => "always",
                                }
                            ))
                            .role("option")
                            .label(approval.label())
                            .checked(place.approval == approval)
                            .focusable(true)
                            .on_press(move |s: &mut S| {
                                cb_appr(s, BotChatPlacesAction::Save(updated.clone()));
                            })
                            .child(text(approval.label()).font(t.small).color(p.text)),
                        );
                    }
                    approval_box = approval_box.child(menu);
                }

                let removed: Vec<BotChatPlace> =
                    current.iter().filter(|row| row.workspace_id != place.workspace_id).cloned().collect();
                let cb_rm = on_action.clone();
                let remove_btn = Button::new(format!("bot-chat-place-remove-{}", place.workspace_id), "Remove")
                    .aria_label(format!("Remove {}", place.name))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .disabled(disabled)
                    .on_press(move |s: &mut S, _tx| cb_rm(s, BotChatPlacesAction::Save(removed.clone())))
                    .build(p, t);

                ws_rows.push(field(
                    &format!("bot-chat-place-{}", place.workspace_id),
                    &place.name,
                    Some(&place.folder_path),
                    row().items_center().gap(8.0).child(approval_box).child(remove_btn),
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                ));
            }
        }

        let add_enabled = !disabled && view.available.iter().any(|w| w.workspace_id == state.candidate);
        let mut with_added = state.current_places();
        if add_enabled {
            with_added
                .push(BotChatPlace { workspace_id: state.candidate.clone(), approval: BotChatPlaceApproval::Ask });
        }
        let cb_add = on_action.clone();
        let add_btn = Button::new("bot-chat-places-add", "Add")
            .size(Size::Small)
            .disabled(!add_enabled)
            .on_press(move |s: &mut S, _tx| cb_add(s, BotChatPlacesAction::Save(with_added.clone())))
            .build(p, t);

        let picker_text =
            view.available.iter().find(|w| w.workspace_id == state.candidate).map(|w| w.name.as_str()).unwrap_or(
                if view.available.is_empty() { "No other project workspaces" } else { "Choose a workspace" },
            );

        let picker_disabled = disabled || view.available.is_empty();
        let cb_picker = on_action.clone();
        let picker = el()
            .key("bot-chat-places-picker")
            .role("combobox")
            .label("Workspace to add")
            .disabled(picker_disabled)
            .focusable(!picker_disabled)
            .on_press(move |s: &mut S| {
                if !picker_disabled {
                    cb_picker(s, BotChatPlacesAction::TogglePicker);
                }
            })
            .child(text(picker_text).font(t.small).color(p.text));

        let mut add_box = col().gap(2.0).child(row().items_center().gap(8.0).child(picker).child(add_btn));
        if state.picker_open && !picker_disabled {
            let mut options =
                col().key("bot-chat-places-picker-options").role("listbox").label("Workspace to add").gap(2.0);
            for workspace in &view.available {
                let id = workspace.workspace_id.clone();
                let cb_pick = on_action.clone();
                options = options.child(
                    el().key(format!("bot-chat-places-option-{}", workspace.workspace_id))
                        .role("option")
                        .label(workspace.name.clone())
                        .focusable(true)
                        .on_press(move |s: &mut S| cb_pick(s, BotChatPlacesAction::SelectCandidate(id.clone())))
                        .child(text(workspace.name.clone()).font(t.small).color(p.text)),
                );
            }
            add_box = add_box.child(options);
        }

        ws_rows.push(field(
            "bot-chat-places-add-row",
            "Add a workspace",
            None,
            add_box,
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));

        body = body.child(field_set("bot-chat-places-set", "Workspaces", None, ws_rows, Chrome::Settings, p, t));
    } else {
        body = body.child(
            el().key("bot-chat-places-loading")
                .role("status")
                .child(text("Loading workspaces…").font(t.small).color(p.text2)),
        );
    }

    if state.started_error && state.started.is_none() {
        let cb = on_action.clone();
        body = body.child(field(
            "bot-started-chats-error",
            "Couldn’t load the chats it started",
            None,
            Button::new("bot-started-chats-retry", "Try again")
                .size(Size::Small)
                .on_press(move |s: &mut S, _tx| cb(s, BotChatPlacesAction::RetryStarted))
                .build(p, t),
            FieldLayout::Trailing,
            Chrome::Settings,
            p,
            t,
        ));
    }

    if let Some(started) = &state.started
        && !started.is_empty()
    {
        let rows = started
            .iter()
            .map(|chat| {
                let id_open = chat.chat_id.clone();
                let cb_open = on_action.clone();
                let open_btn = Button::new(format!("bot-started-open-{}", chat.chat_id), "Open")
                    .aria_label(format!("Open {}", chat.title))
                    .size(Size::Small)
                    .variant(Variant::Transparent)
                    .on_press(move |s: &mut S, _tx| cb_open(s, BotChatPlacesAction::OpenChat(id_open.clone())))
                    .build(p, t);

                let mut controls = row().items_center().gap(6.0).child(open_btn);
                if started_chat_working(chat) && !chat.took_over {
                    let id_stop = chat.chat_id.clone();
                    let cb_stop = on_action.clone();
                    controls = controls.child(
                        Button::new(format!("bot-started-stop-{}", chat.chat_id), "Stop")
                            .aria_label(format!("Stop {}", chat.title))
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .disabled(state.stopping.is_some())
                            .on_press(move |s: &mut S, _tx| cb_stop(s, BotChatPlacesAction::StopChat(id_stop.clone())))
                            .build(p, t),
                    );
                }
                field(
                    &format!("bot-started-{}", chat.chat_id),
                    &chat.title,
                    Some(&started_chat_status(chat)),
                    controls,
                    FieldLayout::Trailing,
                    Chrome::Settings,
                    p,
                    t,
                )
            })
            .collect();
        body = body.child(field_set("bot-started-chats-set", "Chats it started", None, rows, Chrome::Settings, p, t));
    }

    body
}
