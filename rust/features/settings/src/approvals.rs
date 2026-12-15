//! Settings → Approvals (`approval-mode-settings.tsx`, v0.1 part): the one-time What changed
//! note for an upgraded install and the Approval mode group. Advanced (Approval model, Bot
//! messaging, child chats, the legacy routines switch) and the workspace rules list are v0.2.

use std::rc::Rc;

use aiden_approvals::approval_mode::{
    APPROVAL_MODES, ApprovalMode, MAC_GRANT_CLASSES, MacGrantClass, approval_mode_help, effective_approval_mode,
    parse_approval_model, workspace_approval_policy,
};
use aiden_core::Platform;
use aiden_json::{Object, Value};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::{radio_dot, switch};
use aiden_ui::components::overlay::{MenuEntry, MenuHandlers, MenuItem, info_hint_trigger, menu};
use aiden_ui::components::settings::{FieldLayout, FieldSetHead};
use aiden_ui::{FocusExt, Pal};
use rune::{El, Tx, col, el, row, text};

use crate::Look;
use crate::host::{SettingsHost, computer_noun};
use crate::widgets::SelectValue;
use crate::widgets::{option_key, roving};

/// The page's copy, verbatim.
pub mod copy {
    pub const WHAT_CHANGED: &str = "What changed";
    pub const GOT_IT: &str = "Got it";
    pub const GOT_IT_FAILED: &str = "Couldn't save that.";
    pub const CHANGE_FAILED: &str = "Couldn't change approvals.";
    pub const WHEN_AIDEN_ASKS: &str = "When Aiden asks";
    pub const HINT_TOPIC: &str = "approval modes";
    pub const HINT: &str = "Every Bot and workspace follows this, unless a workspace has its own in Workspace settings. Passwords and codes always come to you. Purchases and money do too, except in Never ask.";
    pub const MODE_GROUP: &str = "Approval mode";
    pub const AUTO_NEEDS_MODEL: &str = "Auto appears once a model is connected in Providers.";
    pub const SECURITY_NOTE: &str = "Passwords and two-factor codes always come to you, in every mode. Purchases and money do too, except in Never ask. No rule can change that.";
    pub const ADVANCED: &str = "Advanced";
    pub const APPROVAL_MODEL: &str = "Approval model";
    pub const APPROVAL_MODEL_DESCRIPTION: &str = "The model Auto asks before an action runs. By default it's the chat's own model, or for a Bot the Bot's own model, so nothing goes anywhere the chat or Bot wasn't already using. Each action it reviews is sent to this model, with typed text, passwords and card details left out.";
    pub const CHAT_MODEL_LABEL: &str = "The chat's model";
    pub const APPROVAL_MODEL_FAILED: &str = "Couldn't change the approval model.";
    pub const CHILD_CHATS: &str = "Chats can start other chats";
    pub const CHILD_CHATS_DESCRIPTION: &str = "A chat can hand parts of a task to new chats in its workspace and follow them. Started chats can't do more than the chat that started them, and their approvals still come to you.";
    pub const CHILD_CHATS_FAILED: &str = "Couldn't change whether chats can start other chats.";
    pub const BOT_MESSAGING: &str = "Bot messaging";
    pub const BOT_MESSAGING_DESCRIPTION: &str = "Bots can ask each other for help and bring the answer back to their chat. Each Bot can still be turned off in its own Settings tab.";
    pub const BOT_MESSAGING_FAILED: &str = "Couldn't change Bot messaging.";
    pub const LEGACY_ROUTINES_LABEL: &str = "Routines go ahead without asking";
    pub const LEGACY_ROUTINES_ARIA: &str = "Let routines go ahead without asking";
    pub const LEGACY_ROUTINES_DESCRIPTION: &str = "An older setting you turned on: routines run Ask first steps and connected-app changes without your OK. Once off, it can't be turned back on; use Never ask instead.";
    pub const LEGACY_ROUTINES_FAILED: &str = "Couldn't change how routines handle these steps.";
    pub const WORKSPACE_APPROVALS: &str = "Approvals";
    pub const WORKSPACE_APPROVALS_LABEL: &str = "Approvals in this workspace";
    pub const WORKSPACE_GRANT_DESCRIPTION: &str = "Allowed in this workspace without asking.";
    pub const REMOVE: &str = "Remove";

    /// The What changed list.
    pub fn changes(computer: &str, mode_label: &str) -> [String; 4] {
        [
            format!(
                "Approvals now follow one mode for this {computer}. You're on {mode_label}, so Aiden asks as before."
            ),
            "Auto lets a model approve routine actions and ask you about the rest. It's your choice and never turns on by itself.".to_owned(),
            "Workspaces with Full access now use Never ask, with commands and file changes still allowed there.".to_owned(),
            "A routine no longer waits for your OK. A step that needs it is skipped and the Bot tells you.".to_owned(),
        ]
    }
}

pub const NOTE_KEY: &str = "approvals-what-changed";
pub const GOT_IT_KEY: &str = "approvals-got-it";
pub const MODE_GROUP_KEY: &str = "approval-mode";
pub const AUTO_NOTE_KEY: &str = "approvals-auto-note";
pub const ADVANCED_GROUP_KEY: &str = "approvals-advanced";
pub const APPROVAL_MODEL_KEY: &str = "approvals-model";
pub const BOT_MESSAGING_ROW_KEY: &str = "approvals-bot-messaging-row";
pub const BOT_MESSAGING_KEY: &str = "approvals-bot-messaging";
pub const CHILD_CHATS_KEY: &str = "approvals-child-chats";
pub const LEGACY_ROUTINES_KEY: &str = "approvals-legacy-routines";
pub const WORKSPACE_APPROVALS_KEY: &str = "workspace-approvals-mode";

/// The saved settings as the JSON the approval helpers read.
fn settings_value<H: SettingsHost>(host: &H) -> Option<Value> {
    host.app_settings().map(|s| Value::Object(s.to_object()))
}

/// `effectiveApprovalMode(settings, usableModel)`.
pub fn mode<H: SettingsHost>(host: &H) -> ApprovalMode {
    effective_approval_mode(settings_value(host).as_ref(), host.usable_model().unwrap_or(false))
}

/// The modes offered: Auto only with a usable model.
pub fn modes<H: SettingsHost>(host: &H) -> Vec<ApprovalMode> {
    let usable = host.usable_model().unwrap_or(false);
    APPROVAL_MODES.into_iter().filter(|m| *m != ApprovalMode::Auto || usable).collect()
}

/// The note shows for an upgraded install until Got it.
pub fn shows_changes<H: SettingsHost>(host: &H) -> bool {
    host.app_settings()
        .is_some_and(|s| s.approval_mode_origin.as_deref() == Some("upgrade") && s.approval_changes_seen != Some(true))
}

fn save<H: SettingsHost>(host: &mut H, key: &str, value: Value, failure: &str) {
    let mut patch = Object::new();
    patch.insert(key.to_owned(), value);
    if host.save_settings(&Value::Object(patch)).is_err() {
        host.toast_error(failure, None);
    }
}

/// `choose`: a no-op for the stored mode; otherwise saves `{ approvalMode }`.
pub fn choose<H: SettingsHost>(host: &mut H, next: ApprovalMode) {
    let stored = host.app_settings().is_some_and(|s| s.approval_mode.is_some());
    if next == mode(host) && stored {
        return;
    }
    save(host, "approvalMode", Value::from(next.as_str()), copy::CHANGE_FAILED);
}

/// Got it: `{ approvalChangesSeen: true }`.
pub fn got_it<H: SettingsHost>(host: &mut H) {
    save(host, "approvalChangesSeen", Value::Bool(true), copy::GOT_IT_FAILED);
}

/// The page.
pub fn page<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let computer = computer_noun(host);
    let current = mode(host);
    let mut page = col().key("approvals-page").w_full();
    if shows_changes(host) {
        let mut list = col().gap(4.0).pl(20.0);
        for item in copy::changes(computer, current.label()) {
            list = list.child(
                row()
                    .gap(8.0)
                    .items_start()
                    .child(text("•").font(t.small).color(p.text2))
                    .child(text(item).font(t.small).color(p.text2).wrap().min_w(0.0).grow(1.0)),
            );
        }
        page = page.child(
            col()
                .key(NOTE_KEY)
                .role("note")
                .label(copy::WHAT_CHANGED)
                .radius(RADII.card)
                .fill(p.well)
                .padding(16.0)
                .gap(8.0)
                .mb(28.0)
                .child(text(copy::WHAT_CHANGED).font(t.strong).color(p.text))
                .child(list)
                .child(
                    row().child(
                        Button::new(GOT_IT_KEY, copy::GOT_IT)
                            .variant(Variant::Filled)
                            .size(Size::Small)
                            .on_press(|s: &mut H, _tx: &mut Tx| got_it(s))
                            .build(p, t),
                    ),
                ),
        );
    }
    let mut rows = vec![mode_group(host, current, computer, look)];
    if host.usable_model() == Some(false) {
        rows = vec![col().w_full().child(rows.remove(0)).child(
            text(copy::AUTO_NEEDS_MODEL).key(AUTO_NOTE_KEY).font(t.small).color(p.text2).px(16.0).pb(16.0).wrap(),
        )];
    }
    let head =
        FieldSetHead { hint: Some(info_hint_trigger("approvals-hint", copy::HINT_TOPIC, false, p)), action: None };
    page.child(crate::widgets::settings_group("approvals-when", copy::WHEN_AIDEN_ASKS, head.hint, rows, look))
        .child(crate::approval_rules::section(host, look))
        .child(advanced_group(host, look))
}

/// The `Advanced` group (`approval-mode-settings.tsx`): Approval model, Bot messaging, Chats can
/// start other chats, and the legacy routines switch for people who had it on.
fn advanced_group<H: SettingsHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let usable = host.usable_model().unwrap_or(false);
    let choices = host.approval_model_choices();
    let stored_model =
        settings_value(host).as_ref().and_then(|v| v.get("approvalModel")).and_then(parse_approval_model);
    let current_label = match &stored_model {
        None => copy::CHAT_MODEL_LABEL.to_owned(),
        Some((provider_id, model)) => choices
            .iter()
            .find(|(pid, _, m)| pid == provider_id && m == model)
            .map(|(_, label, m)| format!("{label} · {m}"))
            .unwrap_or_else(|| format!("{model} (unavailable)")),
    };
    let open = usable && host.settings_ui().approval_model_menu_open;
    let mut trigger = Button::new(APPROVAL_MODEL_KEY, current_label)
        .variant(Variant::Filled)
        .size(Size::Small)
        .disabled(!usable)
        .on_press(|s: &mut H, _tx: &mut Tx| {
            let ui = s.settings_ui_mut();
            ui.approval_model_menu_open = !ui.approval_model_menu_open;
            ui.approval_model_menu_highlight = None;
        })
        .build(p, t)
        .role("combobox")
        .label(copy::APPROVAL_MODEL)
        .expanded(open);
    if !usable {
        trigger = trigger.disabled(true);
    }
    let mut control = row().child(trigger);
    if open {
        let mut entries = vec![MenuEntry::Radio {
            item: MenuItem::new("chat", copy::CHAT_MODEL_LABEL),
            checked: stored_model.is_none(),
        }];
        for (pid, label, m) in &choices {
            let id = format!("{pid}::{m}");
            let checked = stored_model.as_ref().is_some_and(|(sp, sm)| sp == pid && sm == m);
            entries.push(MenuEntry::Radio { item: MenuItem::new(&id, &format!("{label} · {m}")), checked });
        }
        // A stored model no provider lists any more stays selectable as `<model> (unavailable)`.
        if let Some((sp, sm)) = &stored_model
            && !choices.iter().any(|(pid, _, m)| pid == sp && m == sm)
        {
            let id = format!("{sp}::{sm}");
            entries.push(MenuEntry::Radio { item: MenuItem::new(&id, &format!("{sm} (unavailable)")), checked: true });
        }
        let current_choice = stored_model.as_ref().map(|(sp, sm)| format!("{sp}::{sm}"));
        control = control.child(menu(
            "approvals-model-menu",
            APPROVAL_MODEL_KEY,
            &entries,
            host.settings_ui().approval_model_menu_highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut H, id: &str, tx: &mut Tx| {
                    let ui = s.settings_ui_mut();
                    ui.approval_model_menu_open = false;
                    ui.approval_model_menu_highlight = None;
                    tx.focus(APPROVAL_MODEL_KEY, true);
                    // `if (value === modelChoice) return;`
                    if current_choice.as_deref().unwrap_or("chat") == id {
                        return;
                    }
                    if id == "chat" {
                        set_approval_model(s, None);
                    } else if let Some((pid, m)) = id.split_once("::") {
                        set_approval_model(s, Some((pid, m)));
                    }
                }),
                highlight: Rc::new(|s: &mut H, idx: Option<usize>| {
                    s.settings_ui_mut().approval_model_menu_highlight = idx;
                }),
                dismiss: Box::new(|s: &mut H, _tx: &mut Tx| {
                    let ui = s.settings_ui_mut();
                    ui.approval_model_menu_open = false;
                    ui.approval_model_menu_highlight = None;
                }),
            },
            &look.m,
            p,
            t,
        ));
    }
    let approval_model_row = crate::widgets::field(
        "approvals-model-field",
        copy::APPROVAL_MODEL,
        Some(copy::APPROVAL_MODEL_DESCRIPTION),
        control,
        FieldLayout::Split,
        look,
    );
    let mut rows = vec![approval_model_row];
    let loading = host.app_settings().is_none();
    let bot_messaging_on = bot_messaging_enabled(host);
    let reduced = look.m.reduced;
    let mut bot_messaging_toggle = switch(
        BOT_MESSAGING_KEY,
        copy::BOT_MESSAGING,
        bot_messaging_on,
        move |s: &mut H| set_bot_messaging(s, !bot_messaging_on),
        p,
    );
    if loading {
        bot_messaging_toggle = bot_messaging_toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
    }
    rows.push(crate::widgets::field(
        "approvals-bot-messaging-field",
        copy::BOT_MESSAGING,
        Some(copy::BOT_MESSAGING_DESCRIPTION),
        row()
            .key(BOT_MESSAGING_ROW_KEY)
            // `glideIntoView(messagingRow)`: the marker mounts once per jump, when the page settles.
            .children(bots_anchor_key(host).map(|key| {
                el().key(key).size(0.0, 0.0).a11y_hidden().on_mount(move |_: &mut H, tx: &mut Tx| {
                    if reduced {
                        tx.instant();
                    }
                    tx.scroll_center(BOT_MESSAGING_ROW_KEY);
                })
            }))
            .child(bot_messaging_toggle),
        FieldLayout::Trailing,
        look,
    ));
    // Matches `childChats` in host-platform-capabilities: the Mac and Linux desktop.
    if host.platform() != Platform::Other {
        let on = child_chats_enabled(host);
        let mut toggle = switch(CHILD_CHATS_KEY, copy::CHILD_CHATS, on, move |s: &mut H| set_child_chats(s, !on), p);
        if loading {
            toggle = toggle.disabled(true).opacity(aiden_ui::components::DISABLED_OPACITY);
        }
        rows.push(crate::widgets::field(
            "approvals-child-chats-field",
            copy::CHILD_CHATS,
            Some(copy::CHILD_CHATS_DESCRIPTION),
            toggle,
            FieldLayout::Trailing,
            look,
        ));
    }
    if bot_routines_go_ahead(host) {
        let toggle =
            switch(LEGACY_ROUTINES_KEY, copy::LEGACY_ROUTINES_ARIA, true, |s: &mut H| disable_legacy_routines(s), p);
        rows.push(crate::widgets::field(
            "approvals-legacy-routines-field",
            copy::LEGACY_ROUTINES_LABEL,
            Some(copy::LEGACY_ROUTINES_DESCRIPTION),
            toggle,
            FieldLayout::Trailing,
            look,
        ));
    }
    crate::widgets::settings_group(ADVANCED_GROUP_KEY, copy::ADVANCED, None, rows, look)
}

/// `"Bot messaging"`: on unless the person turned it off (`botMessagingEnabled`).
pub fn bot_messaging_enabled<H: SettingsHost>(host: &H) -> bool {
    settings_value(host).as_ref().and_then(|v| v.get("botMessaging")).and_then(Value::as_bool) != Some(false)
}

/// Saves `{ botMessaging: enabled }`.
pub fn set_bot_messaging<H: SettingsHost>(host: &mut H, enabled: bool) {
    save(host, "botMessaging", Value::Bool(enabled), copy::BOT_MESSAGING_FAILED);
}

/// Legacy `"Routines go ahead without asking"`: true only when explicitly saved as `true`
/// (`botRoutinesGoAhead`).
pub fn bot_routines_go_ahead<H: SettingsHost>(host: &H) -> bool {
    settings_value(host).as_ref().and_then(|v| v.get("botRoutinesGoAhead")).and_then(Value::as_bool) == Some(true)
}

/// Turns off legacy routines (`{ botRoutinesGoAhead: false }`); once off, it cannot be turned
/// back on.
pub fn disable_legacy_routines<H: SettingsHost>(host: &mut H) {
    save(host, "botRoutinesGoAhead", Value::Bool(false), copy::LEGACY_ROUTINES_FAILED);
}

/// Whether everything above the Bot messaging row has its height: the What changed note
/// (settings), Auto's row (providers) and the rules list, whose first read may also fail
/// (`ApprovalsContentSettledContext`).
fn approvals_settled<H: SettingsHost>(host: &H) -> bool {
    host.app_settings().is_some()
        && host.usable_model().is_some()
        && (host.approval_rules_rows().is_some() || host.approval_rules_error().is_some())
}

/// The key of the marker that scrolls to Bot messaging, while Settings is open at the `bots`
/// anchor and the page has settled. Each request has its own key, so a new jump scrolls again.
pub(crate) fn bots_anchor_key<H: SettingsHost>(host: &H) -> Option<String> {
    let ui = host.settings_ui();
    let request = (ui.section == aiden_settings_core::SettingsSection::Bots).then_some(ui.anchor).flatten()?;
    approvals_settled(host).then(|| format!("approvals-bots-anchor-{request}"))
}

/// `"Chats can start other chats"`: on unless the person turned it off (`childChatsEnabled`).
pub fn child_chats_enabled<H: SettingsHost>(host: &H) -> bool {
    settings_value(host).as_ref().and_then(|v| v.get("childChats")).and_then(Value::as_bool) != Some(false)
}

/// Saves `{ childChats: enabled }`.
pub fn set_child_chats<H: SettingsHost>(host: &mut H, enabled: bool) {
    save(host, "childChats", Value::Bool(enabled), copy::CHILD_CHATS_FAILED);
}

/// Saves `{ approvalModel: null | { providerId, model } }`.
pub fn set_approval_model<H: SettingsHost>(host: &mut H, choice: Option<(&str, &str)>) {
    let value = match choice {
        None => Value::Null,
        Some((provider_id, model)) => {
            let mut o = Object::new();
            o.insert("providerId".to_owned(), Value::from(provider_id));
            o.insert("model".to_owned(), Value::from(model));
            Value::Object(o)
        }
    };
    save(host, "approvalModel", value, copy::APPROVAL_MODEL_FAILED);
}

/// The key of a workspace Mac-grant Remove button.
pub fn workspace_grant_remove_key(kind: MacGrantClass) -> String {
    format!("workspace-grant-remove-{}", kind.as_str())
}

/// Host seam for `WorkspaceApprovalFields` (`workspace-settings-dialog.tsx:305-368`).
pub trait WorkspaceApprovalHost: aiden_kernel::AppEnv {
    /// Stored workspace JSON (`permission`, `approvalMode`, `macGrants`).
    fn workspace_value(&self) -> Value;
    /// Global app settings JSON (`approvalMode`, `approvalModeOrigin`).
    fn global_settings_value(&self) -> Option<Value>;
    /// Whether any connected provider has a usable model.
    fn usable_model(&self) -> bool;
    /// Called when the user changes the workspace approval mode or removes a Mac grant.
    fn patch_workspace(&mut self, patch: Value);
    /// The mode chooser is open (`Select`'s popup).
    fn approvals_choice_open(&self) -> bool {
        false
    }
    /// Opens or closes the mode chooser.
    fn set_approvals_choice_open(&mut self, _open: bool) {}
}

/// `WorkspaceApprovalFields` (`workspace-settings-dialog.tsx:305-368`): follows Settings →
/// Approvals until customized, and lists active Mac grants with Remove buttons.
pub fn workspace_approval_fields<H: WorkspaceApprovalHost + 'static>(host: &H, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let computer = computer_noun(host);
    let global_mode = effective_approval_mode(host.global_settings_value().as_ref(), host.usable_model());
    let ws = host.workspace_value();
    let policy = workspace_approval_policy(Some(&ws), global_mode);
    let help = approval_mode_help(policy.mode, computer);
    let description = if policy.customized { help } else { format!("Follows Settings → Approvals. {help}") };
    let choice_label = if policy.customized {
        policy.mode.label().to_owned()
    } else {
        format!("Use Settings ({})", global_mode.label())
    };
    let trigger = Button::<H>::new(WORKSPACE_APPROVALS_KEY, choice_label)
        .variant(Variant::Filled)
        .size(Size::Small)
        .build(p, t)
        .role("combobox")
        .label(copy::WORKSPACE_APPROVALS_LABEL)
        .expanded(host.approvals_choice_open())
        .on_press(|s: &mut H| {
            let open = !s.approvals_choice_open();
            s.set_approvals_choice_open(open);
        });
    let mut rows = vec![crate::widgets::field(
        "workspace-approvals-field",
        copy::WORKSPACE_APPROVALS,
        Some(&description),
        trigger,
        FieldLayout::Split,
        look,
    )];
    if host.approvals_choice_open() {
        // `SelectContent`: the global choice, then the mode the mode group offers. Auto only with
        // a usable model (or while it is the workspace's stored choice).
        let mut choices: Vec<(String, String)> =
            vec![(String::new(), format!("Use Settings ({})", global_mode.label()))];
        for offered in APPROVAL_MODES {
            if offered == ApprovalMode::Auto && !host.usable_model() && policy.mode != ApprovalMode::Auto {
                continue;
            }
            choices.push((offered.as_str().to_owned(), offered.label().to_owned()));
        }
        let mut options = col()
            .key("workspace-approvals-options")
            .role("listbox")
            .label(copy::WORKSPACE_APPROVALS_LABEL)
            .gap(2.0)
            .padding(4.0)
            .mt(6.0)
            .radius(RADII.menu)
            .fill(p.popover);
        for (value, label) in choices {
            let key = if value.is_empty() {
                "workspace-approval-option-global".to_owned()
            } else {
                format!("workspace-approval-option-{value}")
            };
            let patch = Value::Object({
                let mut o = aiden_json::Object::new();
                o.insert(
                    "approvalMode".to_owned(),
                    if value.is_empty() { Value::Null } else { Value::from(value.as_str()) },
                );
                o
            });
            options = options.child(
                row()
                    .key(key)
                    .role("option")
                    .label(label.clone())
                    .px(8.0)
                    .py(6.0)
                    .radius(RADII.control)
                    .hover_fill(p.control)
                    .on_press(move |s: &mut H| {
                        s.set_approvals_choice_open(false);
                        s.patch_workspace(patch.clone());
                    })
                    .child(text(label).font(t.small).color(p.text)),
            );
        }
        rows.push(options);
    }
    for kind in MAC_GRANT_CLASSES {
        if !policy.mac_grants.contains(&kind) {
            continue;
        }
        let remove = Button::new(workspace_grant_remove_key(kind), copy::REMOVE)
            .variant(Variant::Transparent)
            .size(Size::Small)
            .on_press(move |s: &mut H, _tx: &mut Tx| {
                let mut patch = Object::new();
                patch.insert("revokeMacGrant".to_owned(), Value::from(kind.as_str()));
                s.patch_workspace(Value::Object(patch));
            })
            .build(p, t)
            .label(format!("Remove: {}", kind.label()));
        rows.push(crate::widgets::field(
            &format!("workspace-grant-{}", kind.as_str()),
            kind.label(),
            Some(copy::WORKSPACE_GRANT_DESCRIPTION),
            remove,
            FieldLayout::Trailing,
            look,
        ));
    }
    let mut container = col().key("workspace-approval-fields").w_full();
    for r in rows {
        container = container.child(r);
    }
    container
}

/// The vertical Approval mode radio group (`RadioChoiceCard`s named by their label, the help
/// as their description).
fn mode_group<H: SettingsHost + 'static>(host: &H, current: ApprovalMode, computer: &str, look: &Look) -> El {
    let p = &look.p;
    let offered = modes(host);
    let values: Rc<[String]> = offered.iter().map(|m| m.as_str().to_owned()).collect();
    let select: SelectValue<H> = Rc::new(|s: &mut H, v: &str, _tx: &mut Tx| {
        if let Some(m) = APPROVAL_MODES.into_iter().find(|m| m.as_str() == v) {
            choose(s, m);
        }
    });
    let loading = host.app_settings().is_none();
    let mut group = col()
        .key(MODE_GROUP_KEY)
        .role("radiogroup")
        .label(copy::MODE_GROUP)
        .w_full()
        .gap(4.0)
        .padding(8.0)
        .focus_group();
    if loading {
        group = group.disabled(true);
    }
    for (i, m) in offered.iter().copied().enumerate() {
        let checked = m == current;
        let help = approval_mode_help(m, computer);
        group = group.child(
            choice_card(option_key(MODE_GROUP_KEY, m.as_str()), m.label(), &help, checked, p, look)
                .on_press(move |s: &mut H| choose(s, m))
                .on_key(roving(MODE_GROUP_KEY, values.clone(), i, select.clone())),
        );
    }
    group
}

/// `RadioChoiceCard`: radio dot, strong title, small secondary description.
fn choice_card(key: String, title: &str, description: &str, checked: bool, p: &Pal, look: &Look) -> El {
    let t = &look.t;
    row()
        .key(key)
        .role("radio")
        .label(title.to_owned())
        .description(description.to_owned())
        .checked(checked)
        .focus_selected(checked)
        .focusable(true)
        .w_full()
        .items_start()
        .gap(12.0)
        .px(14.0)
        .py(12.0)
        .radius(RADII.card)
        .fill(if checked { p.list_selection } else { p.well })
        .hover_fill(if checked { p.list_selection } else { p.list_hover })
        .focus_default(p)
        .child(radio_dot(checked, p).mt(2.0))
        .child(
            col()
                .gap(2.0)
                .min_w(0.0)
                .grow(1.0)
                .child(text(title.to_owned()).font(t.strong).color(p.text))
                .child(text(description.to_owned()).font(t.small).color(p.text2).wrap()),
        )
}
