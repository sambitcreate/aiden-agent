//! Settings → Approvals (`approval-mode-settings.tsx`, v0.1 part): the one-time What changed
//! note for an upgraded install and the Approval mode group. Advanced (Approval model, Bot
//! messaging, child chats, the legacy routines switch) and the workspace rules list are v0.2.

use std::rc::Rc;

use aiden_approvals::approval_mode::{APPROVAL_MODES, ApprovalMode, approval_mode_help, effective_approval_mode};
use aiden_json::{Object, Value};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::controls::radio_dot;
use aiden_ui::components::overlay::info_hint_trigger;
use aiden_ui::components::settings::FieldSetHead;
use aiden_ui::{FocusExt, Pal};
use rune::{El, Tx, col, icon, row, text};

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
    page.child(crate::widgets::settings_group("approvals-when", copy::WHEN_AIDEN_ASKS, head.hint, rows, look)).child(
        // `ApprovalRulesSettings`' lock note: privacy and authority copy stays on the page
        // (settings.md; the rules list itself is v0.2).
        row()
            .key("approvals-security-note")
            .role("note")
            .items_start()
            .gap(12.0)
            .radius(RADII.card)
            .fill(p.well)
            .px(16.0)
            .py(16.0)
            .mb(28.0)
            .child(icon(&aiden_icons::lucide::LOCK, 16.0).color(p.text2).mt(2.0))
            .child(text(copy::SECURITY_NOTE).font(t.small).color(p.text2).wrap().min_w(0.0).grow(1.0)),
    )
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
