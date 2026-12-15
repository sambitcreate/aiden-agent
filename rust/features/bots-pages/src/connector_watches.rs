//! Bot connected-app watches (Mail & Calendar) with offline-first discovery, preview checks,
//! and durable pending replay (`renderer/main/bots/bot-connector-watches.tsx`).

use std::collections::BTreeMap;

use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::switch;
use aiden_ui::pal::Tone;
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};
use serde::{Deserialize, Serialize};

/// Watch condition (`email` or `calendar`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BotConnectorWatchCondition {
    Email {
        #[serde(rename = "unreadOnly", default)]
        unread_only: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        sender: Option<String>,
    },
    Calendar {
        #[serde(rename = "lookAheadMinutes")]
        look_ahead_minutes: u32,
        timezone: String,
    },
}

/// Template availability descriptor (`BotConnectorWatchTemplate`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchTemplate {
    pub id: String,
    /// `"email" | "calendar"`
    pub kind: String,
    pub label: String,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unavailable_reason: Option<String>,
}

/// Source choice returned by explicit `discoverSources`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConnectorSourceChoice {
    pub id: String,
    pub template_id: String,
    pub provider_label: String,
    pub account_label: String,
    pub resource_label: String,
    pub available: bool,
}

impl ConnectorSourceChoice {
    pub fn display_label(&self) -> String {
        format!("{} · {} · {}", self.provider_label, self.account_label, self.resource_label)
    }
}

/// Saved watch view (`BotConnectorWatchView`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchView {
    pub id: String,
    pub bot_id: String,
    pub name: String,
    pub prompt: String,
    pub condition: BotConnectorWatchCondition,
    pub every_minutes: u32,
    pub revision: String,
    pub template_id: String,
    pub enabled: bool,
    pub state: String,
}

/// Create payload (`BotConnectorWatchCreateInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchCreateInput {
    pub bot_id: String,
    pub mutation_id: String,
    pub name: String,
    pub prompt: String,
    pub source_choice_id: String,
    pub condition: BotConnectorWatchCondition,
    pub every_minutes: u32,
}

/// Run-now identity payload (`BotConnectorWatchIdentityInput`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BotConnectorWatchIdentityInput {
    pub bot_id: String,
    pub id: String,
    pub mutation_id: String,
    pub expected_revision: String,
}

/// Pending durable connector-watch request (`create` or `run_now`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum PendingConnectorWatchOp {
    Create(BotConnectorWatchCreateInput),
    RunNow(BotConnectorWatchIdentityInput),
}

/// Durable journal for connector-watch mutations (survives remount & large escaped prompts).
#[derive(Debug, Clone, Default)]
pub struct ConnectorWatchJournal {
    /// Keyed by `aiden:pending-connector-watch:{bot_id}` -> serialized JSON.
    storage: BTreeMap<String, String>,
}

impl ConnectorWatchJournal {
    fn key(bot_id: &str) -> String {
        format!("aiden:pending-connector-watch:{bot_id}")
    }

    pub fn save(&mut self, bot_id: &str, op: &PendingConnectorWatchOp) {
        if let Ok(json) = serde_json::to_string(op) {
            self.storage.insert(Self::key(bot_id), json);
        }
    }

    pub fn load(&self, bot_id: &str) -> Option<PendingConnectorWatchOp> {
        self.storage.get(&Self::key(bot_id)).and_then(|s| serde_json::from_str(s).ok())
    }

    pub fn raw_len(&self, bot_id: &str) -> usize {
        self.storage.get(&Self::key(bot_id)).map_or(0, String::len)
    }

    pub fn clear(&mut self, bot_id: &str) {
        self.storage.remove(&Self::key(bot_id));
    }

    pub fn is_empty(&self) -> bool {
        self.storage.is_empty()
    }
}

/// Editor draft for creating or editing a connector watch.
#[derive(Debug, Clone)]
pub struct ConnectorWatchDraft {
    pub editing_id: Option<String>,
    pub expected_revision: Option<String>,
    pub template_id: String,
    pub name: String,
    pub prompt: String,
    pub source_choice_id: Option<String>,
    pub sender: String,
    pub unread_only: bool,
    pub look_ahead_minutes: u32,
    pub timezone: String,
    pub every_minutes: u32,
    pub conflict_watch: Option<BotConnectorWatchView>,
}

impl Default for ConnectorWatchDraft {
    fn default() -> Self {
        Self {
            editing_id: None,
            expected_revision: None,
            template_id: "mail_messages".to_owned(),
            name: String::new(),
            prompt: String::new(),
            source_choice_id: None,
            sender: String::new(),
            unread_only: false,
            look_ahead_minutes: 60,
            timezone: "UTC".to_owned(),
            every_minutes: 30,
            conflict_watch: None,
        }
    }
}

impl ConnectorWatchDraft {
    pub fn from_pending_create(input: &BotConnectorWatchCreateInput) -> Self {
        let mut d = Self {
            name: input.name.clone(),
            prompt: input.prompt.clone(),
            source_choice_id: Some(input.source_choice_id.clone()),
            every_minutes: input.every_minutes,
            ..Default::default()
        };
        match &input.condition {
            BotConnectorWatchCondition::Email { unread_only, sender } => {
                d.template_id = "mail_messages".to_owned();
                d.unread_only = *unread_only;
                d.sender = sender.clone().unwrap_or_default();
            }
            BotConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
                d.template_id = "calendar_upcoming".to_owned();
                d.look_ahead_minutes = *look_ahead_minutes;
                d.timezone = timezone.clone();
            }
        }
        d
    }

    pub fn from_existing(w: &BotConnectorWatchView) -> Self {
        let mut d = Self {
            editing_id: Some(w.id.clone()),
            expected_revision: Some(w.revision.clone()),
            template_id: w.template_id.clone(),
            name: w.name.clone(),
            prompt: w.prompt.clone(),
            every_minutes: w.every_minutes,
            ..Default::default()
        };
        match &w.condition {
            BotConnectorWatchCondition::Email { unread_only, sender } => {
                d.unread_only = *unread_only;
                d.sender = sender.clone().unwrap_or_default();
            }
            BotConnectorWatchCondition::Calendar { look_ahead_minutes, timezone } => {
                d.look_ahead_minutes = *look_ahead_minutes;
                d.timezone = timezone.clone();
            }
        }
        d
    }

    pub fn build_condition(&self) -> BotConnectorWatchCondition {
        if self.template_id == "calendar_upcoming" {
            BotConnectorWatchCondition::Calendar {
                look_ahead_minutes: self.look_ahead_minutes,
                timezone: self.timezone.clone(),
            }
        } else {
            let sender = if self.sender.trim().is_empty() { None } else { Some(self.sender.trim().to_owned()) };
            BotConnectorWatchCondition::Email { unread_only: self.unread_only, sender }
        }
    }

    pub fn can_submit(&self, frozen: bool) -> bool {
        if frozen || self.conflict_watch.is_some() || self.name.trim().is_empty() || self.prompt.trim().is_empty() {
            return false;
        }
        if self.editing_id.is_none() && self.source_choice_id.is_none() {
            return false;
        }
        true
    }
}

/// Actions emitted by `BotConnectorWatches`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectorWatchAction {
    OpenAdd,
    OpenEdit(String),
    DiscoverSources,
    TestCheck,
    Submit,
    KeepEditsAgainstNewer,
    ToggleEnabled { id: String, enabled: bool },
    RunNow(String),
    RequestRemove(String),
    ConfirmRemove,
    CancelRemove,
    RetryPending,
}

/// UI state for `BotConnectorWatches`.
#[derive(Debug, Clone)]
pub struct BotConnectorWatchesState {
    pub supported: bool,
    pub unavailable_reason: Option<String>,
    pub templates: Vec<BotConnectorWatchTemplate>,
    pub watches: Vec<BotConnectorWatchView>,
    pub discovered: Vec<ConnectorSourceChoice>,
    pub draft: Option<ConnectorWatchDraft>,
    pub preview: Vec<String>,
    pub confirm_remove_id: Option<String>,
    pub error: Option<String>,
    pub notice: Option<String>,
}

/// Renders `BotConnectorWatches` (`bot-connector-watches.tsx`).
pub fn bot_connector_watches_view<S: 'static>(
    state: &BotConnectorWatchesState,
    pending: Option<&PendingConnectorWatchOp>,
    on_action: crate::ActionCallback<S, ConnectorWatchAction>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut root = col().key("bot-connector-watches").gap(10.0);

    if !state.supported {
        let msg =
            state.unavailable_reason.as_deref().unwrap_or("Connected-app watches are not available on this host.");
        return root.child(text(msg.to_owned()).font(t.small).color(p.text2));
    }

    if let Some(err) = &state.error {
        root = root.child(
            el().key("cw-error").role("alert").child(text(err.clone()).font(t.small).color(p.status(Tone::Red).ink)),
        );
    }
    if let Some(msg) = &state.notice {
        root = root.child(el().key("cw-notice").role("status").child(text(msg.clone()).font(t.small).color(p.text2)));
    }

    if pending.is_some() {
        let cb = on_action.clone();
        root = root.child(
            row()
                .key("cw-pending")
                .gap(8.0)
                .child(text("Change waiting for confirmation").font(t.small).color(p.text2))
                .child(
                    Button::new("cw-retry-pending", "Retry same request")
                        .size(Size::Small)
                        .on_press(move |s: &mut S, _tx| cb(s, ConnectorWatchAction::RetryPending))
                        .build(p, t),
                ),
        );
    }

    let frozen = pending.is_some();

    if state.draft.is_none() {
        let cb_add = on_action.clone();
        root = root.child(
            Button::new("cw-open-add", "Add watch")
                .size(Size::Small)
                .disabled(frozen)
                .on_press(move |s: &mut S, _tx| cb_add(s, ConnectorWatchAction::OpenAdd))
                .build(p, t),
        );
    }

    if state.watches.is_empty() {
        root = root.child(text("No connected-app watches").font(t.small).color(p.text2));
    } else {
        for w in &state.watches {
            let id_ed = w.id.clone();
            let cb_ed = on_action.clone();
            let id_tog = w.id.clone();
            let next_en = !w.enabled;
            let cb_tog = on_action.clone();
            let id_run = w.id.clone();
            let cb_run = on_action.clone();
            let id_rm = w.id.clone();
            let cb_rm = on_action.clone();
            root = root.child(
                row()
                    .key(format!("cw-row-{}", w.id))
                    .items_center()
                    .gap(8.0)
                    .child(text(w.name.clone()).font(t.strong).color(p.text))
                    .child(switch(
                        &format!("cw-switch-{}", w.id),
                        &format!("{} on", w.name),
                        w.enabled,
                        move |s: &mut S| {
                            cb_tog(s, ConnectorWatchAction::ToggleEnabled { id: id_tog.clone(), enabled: next_en })
                        },
                        p,
                    ))
                    .child(
                        Button::new(format!("cw-edit-{}", w.id), "Edit")
                            .aria_label(format!("Edit watch {}", w.name))
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .disabled(frozen)
                            .on_press(move |s: &mut S, _tx| cb_ed(s, ConnectorWatchAction::OpenEdit(id_ed.clone())))
                            .build(p, t),
                    )
                    .child(
                        Button::new(format!("cw-run-{}", w.id), "Run now")
                            .aria_label(format!("Run {} now", w.name))
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .disabled(frozen)
                            .on_press(move |s: &mut S, _tx| cb_run(s, ConnectorWatchAction::RunNow(id_run.clone())))
                            .build(p, t),
                    )
                    .child(
                        Button::new(format!("cw-remove-{}", w.id), "Remove")
                            .aria_label(format!("Remove watch {}", w.name))
                            .size(Size::Small)
                            .variant(Variant::Transparent)
                            .disabled(frozen)
                            .on_press(move |s: &mut S, _tx| {
                                cb_rm(s, ConnectorWatchAction::RequestRemove(id_rm.clone()))
                            })
                            .build(p, t),
                    ),
            );
        }
    }

    if let Some(draft) = &state.draft {
        let is_cal = draft.template_id == "calendar_upcoming";
        let mut form = col()
            .key("cw-form")
            .gap(6.0)
            .child(
                el().key("cw-name")
                    .role("textbox")
                    .label("Watch name")
                    .disabled(frozen)
                    .child(text(draft.name.clone()).font(t.regular).color(p.text)),
            )
            .child(
                el().key("cw-prompt")
                    .role("textbox")
                    .label("What the Bot should do")
                    .disabled(frozen)
                    .h(88.0)
                    .child(text(draft.prompt.clone()).font(t.regular).color(p.text)),
            );

        if is_cal {
            form = form
                .child(
                    text("The first Calendar check can report events already in the upcoming window.")
                        .font(t.small)
                        .color(p.text2),
                )
                .child(
                    el().key("cw-lookahead")
                        .role("spinbutton")
                        .label("Look ahead (minutes)")
                        .child(text(draft.look_ahead_minutes.to_string()).font(t.regular).color(p.text)),
                )
                .child(
                    el().key("cw-timezone")
                        .role("textbox")
                        .label("Time zone")
                        .child(text(draft.timezone.clone()).font(t.regular).color(p.text)),
                );
        } else {
            form = form
                .child(
                    text("The first successful Mail check records a baseline without waking the Bot.")
                        .font(t.small)
                        .color(p.text2),
                )
                .child(
                    el().key("cw-sender")
                        .role("textbox")
                        .label("Sender filter")
                        .child(text(draft.sender.clone()).font(t.regular).color(p.text)),
                );
        }

        if let Some(cal_tpl) = state.templates.iter().find(|tpl| tpl.kind == "calendar" && !tpl.available) {
            form = form.child(
                text(
                    cal_tpl
                        .unavailable_reason
                        .as_deref()
                        .unwrap_or("Calendar watches are not available yet.")
                        .to_owned(),
                )
                .font(t.small)
                .color(p.text3),
            );
        }

        if draft.conflict_watch.is_some() {
            let cb_keep = on_action.clone();
            form = form.child(
                row()
                    .gap(8.0)
                    .child(text("Watch changed elsewhere").font(t.small).color(p.status(Tone::Red).ink))
                    .child(
                        Button::new("cw-keep-edits", "Keep my edits against this version")
                            .size(Size::Small)
                            .on_press(move |s: &mut S, _tx| cb_keep(s, ConnectorWatchAction::KeepEditsAgainstNewer))
                            .build(p, t),
                    ),
            );
        }

        let cb_disc = on_action.clone();
        let cb_test = on_action.clone();
        let cb_sub = on_action.clone();
        let test_label = if draft.editing_id.is_some() { "Test saved watch" } else { "Test check" };
        let submit_label = if draft.editing_id.is_some() { "Save watch" } else { "Add watch" };
        form = form.child(
            row()
                .gap(8.0)
                .child(
                    Button::new("cw-discover", "Find sources")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_disc(s, ConnectorWatchAction::DiscoverSources))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-test", test_label)
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_test(s, ConnectorWatchAction::TestCheck))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-submit", submit_label)
                        .size(Size::Small)
                        .variant(Variant::Accent)
                        .disabled(!draft.can_submit(frozen))
                        .on_press(move |s: &mut S, _tx| cb_sub(s, ConnectorWatchAction::Submit))
                        .build(p, t),
                ),
        );
        for line in &state.preview {
            form = form.child(text(line.clone()).font(t.small).color(p.text2));
        }
        root = root.child(form);
    }

    if state.confirm_remove_id.is_some() {
        let cb_ok = on_action.clone();
        let cb_cancel = on_action;
        root = root.child(
            row()
                .key("cw-confirm-remove")
                .role("alertdialog")
                .gap(8.0)
                .child(
                    Button::new("cw-rm-cancel", "Cancel")
                        .size(Size::Small)
                        .variant(Variant::Transparent)
                        .on_press(move |s: &mut S, _tx| cb_cancel(s, ConnectorWatchAction::CancelRemove))
                        .build(p, t),
                )
                .child(
                    Button::new("cw-rm-confirm", "Remove watch")
                        .size(Size::Small)
                        .variant(Variant::Destructive)
                        .on_press(move |s: &mut S, _tx| cb_ok(s, ConnectorWatchAction::ConfirmRemove))
                        .build(p, t),
                ),
        );
    }

    root
}
