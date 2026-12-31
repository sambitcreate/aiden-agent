//! The Add hook sheet (`AddHookSheet` in `hooks-settings.tsx`).

use std::rc::Rc;

use aiden_hooks::types::HookScopeKind;
use aiden_hooks::{
    HOOK_DEFAULT_TIMEOUT_SECONDS, HOOK_MAX_COMMAND_LENGTH, HOOK_MAX_MATCHER_LENGTH, HOOK_MAX_NAME_LENGTH,
    HOOK_MAX_TIMEOUT_SECONDS, HookEvent, HookScope, HooksOverview, hook_event_description, hook_event_uses_matcher,
    hook_events_for_scope, parse_hook_timeout_field,
};
use aiden_theme::generated::RADII;
use aiden_ui::components::controls;
use aiden_ui::components::field::{Density, Focus, SelectSize, field_error_key, input, select_trigger, textarea};
use aiden_ui::components::overlay::{
    DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState, MenuEntry, MenuHandlers, MenuItem, SubmitOnEnter,
    dialog_footer_explained, dialog_submitting, menu,
};
use aiden_ui::pal::Tone;
use rune::{El, TextEdit, Tx, col, row, text};

use super::parts::note;
use crate::{Look, SettingsHost};

pub const ADD_DIALOG_KEY: &str = "hooks-add-dialog";
const WHERE_KEY: &str = "hooks-add-where";
const WHEN_KEY: &str = "hooks-add-when";
const COMMAND_KEY: &str = "hooks-add-command";
/// The sheet sets its paired fields side by side from this body width (`@[480px]`).
const TWO_COLUMNS_FROM: f32 = 480.0;

/// Payload submitted by the Settings → Hooks "Add hook" form.
#[derive(Debug, Clone, PartialEq)]
pub struct SaveHookInput {
    pub id: Option<String>,
    pub name: Option<String>,
    pub scope: HookScope,
    pub event: HookEvent,
    pub matcher: Option<String>,
    pub command: String,
    pub timeout: Option<u32>,
    pub r#async: Option<bool>,
    pub fail_closed: Option<bool>,
    pub env_allow: Option<Vec<String>>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone)]
pub struct AddHookFormState {
    pub dialog: DialogState,
    /// The chosen workspace; `None` is every chat.
    pub workspace_root: Option<String>,
    pub event: HookEvent,
    pub matcher_edit: TextEdit,
    pub command_edit: TextEdit,
    pub name_edit: TextEdit,
    pub timeout_edit: TextEdit,
    pub focused_field: Option<&'static str>,
    pub fail_closed: bool,
    /// The select whose list is open.
    pub open_select: Option<&'static str>,
    pub select_highlight: Option<usize>,
    pub error: Option<String>,
}

impl Default for AddHookFormState {
    fn default() -> Self {
        Self {
            dialog: DialogState::default(),
            workspace_root: None,
            event: HookEvent::PreToolUse,
            matcher_edit: TextEdit::default(),
            command_edit: TextEdit::default(),
            name_edit: TextEdit::default(),
            timeout_edit: TextEdit::default(),
            focused_field: None,
            fail_closed: false,
            open_select: None,
            select_highlight: None,
            error: None,
        }
    }
}

impl AddHookFormState {
    pub fn open_fresh() -> Self {
        Self { dialog: super::opened(), ..Self::default() }
    }

    fn scope_kind(&self) -> HookScopeKind {
        if self.workspace_root.is_some() { HookScopeKind::Workspace } else { HookScopeKind::Global }
    }

    /// Picks where the hook runs. An event the new place never fires goes back to the first it does.
    fn set_place(&mut self, root: Option<String>) {
        self.workspace_root = root;
        let events = hook_events_for_scope(self.scope_kind());
        if !events.contains(&self.event) {
            self.set_event(events.first().copied().unwrap_or(HookEvent::PreToolUse));
        }
    }

    fn set_event(&mut self, event: HookEvent) {
        self.event = event;
        if event != HookEvent::PreToolUse {
            self.fail_closed = false;
        }
    }

    fn ready(&self) -> bool {
        !self.command_edit.text.trim().is_empty() && parse_hook_timeout_field(&self.timeout_edit.text).is_ok()
    }

    fn close_select(&mut self) {
        self.open_select = None;
        self.select_highlight = None;
    }
}

fn form(host: &mut dyn SettingsHost) -> &mut AddHookFormState {
    &mut host.settings_ui_mut().hooks.add_form
}

/// `maxLength`: UTF-16 units, as the browser counts them.
fn cap(edit: &mut TextEdit, max: usize) {
    if edit.text.encode_utf16().count() <= max {
        return;
    }
    let mut units = 0;
    let kept: String = edit
        .text
        .chars()
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect();
    edit.replace_text(kept);
}

fn command_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    let edit = &mut form(host).command_edit;
    cap(edit, HOOK_MAX_COMMAND_LENGTH);
    edit
}

fn matcher_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    let edit = &mut form(host).matcher_edit;
    cap(edit, HOOK_MAX_MATCHER_LENGTH);
    edit
}

fn name_access<H: SettingsHost>(host: &mut H) -> &mut TextEdit {
    let edit = &mut form(host).name_edit;
    cap(edit, HOOK_MAX_NAME_LENGTH);
    edit
}

/// `save`.
fn save(host: &mut dyn SettingsHost) {
    let form_now = form(host).clone();
    if !form_now.ready() {
        return;
    }
    let scope = match &form_now.workspace_root {
        None => HookScope::Global,
        // A workspace that left the list while the sheet was open never turns into a global hook.
        Some(root) => {
            let listed = host
                .hooks_overview()
                .is_some_and(|overview| overview.workspaces.iter().any(|w| w.workspace_root == *root));
            if !listed {
                form(host).error =
                    Some("That workspace is no longer available. Choose another place for this hook.".to_owned());
                return;
            }
            HookScope::Workspace { workspace_root: root.clone() }
        }
    };
    let typed = |edit: &TextEdit| Some(edit.text.trim().to_owned()).filter(|text| !text.is_empty());
    let input = SaveHookInput {
        id: None,
        name: typed(&form_now.name_edit),
        scope,
        event: form_now.event,
        matcher: typed(&form_now.matcher_edit).filter(|_| hook_event_uses_matcher(form_now.event.as_str())),
        command: form_now.command_edit.text.trim().to_owned(),
        timeout: parse_hook_timeout_field(&form_now.timeout_edit.text).ok().flatten(),
        r#async: None,
        fail_closed: (form_now.event == HookEvent::PreToolUse && form_now.fail_closed).then_some(true),
        env_allow: None,
        enabled: None,
    };
    form(host).error = None;
    match host.hooks_save(input) {
        Ok(name) => {
            form(host).dialog.open = false;
            let title = name.map_or_else(|| "Hook added.".to_owned(), |name| format!("{name} is on."));
            host.toast_success(&title, None);
        }
        Err(error) => form(host).error = Some(super::message_or(error, "Couldn’t add this hook.")),
    }
}

/// `FormRow`: a label, its control and a hint. The text field `control_key` is read with the hint.
fn form_row(label: &str, control: El, control_key: &str, hint: Option<&str>, look: &Look) -> El {
    form_row_checked(label, control, control_key, None, hint, look)
}

/// [`form_row`] with what is wrong with the value, which is read out and before the hint.
fn form_row_checked(
    label: &str,
    control: El,
    control_key: &str,
    error: Option<&str>,
    hint: Option<&str>,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let mut field = col()
        .key(format!("hooks-add-row-{}", label.to_lowercase()))
        .grow(1.0)
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(text(label.to_owned()).font(t.small).color(p.text))
        .child(control);
    if error.is_some() || hint.is_some() {
        let error =
            error.map(|error| text(error.to_owned()).role("alert").font(t.small).color(p.status(Tone::Red).ink).wrap());
        let hint = hint.map(|hint| text(hint.to_owned()).font(t.small).color(p.text2).wrap());
        field = field.child(col().key(field_error_key(control_key)).gap(6.0).children(error).children(hint));
    }
    field
}

fn pair(key: &str, left: El, right: El, wide: bool) -> El {
    if wide {
        row().key(key.to_owned()).w_full().items_start().gap(16.0).child(left.w(0.0)).child(right.w(0.0))
    } else {
        col().key(key.to_owned()).w_full().gap(16.0).child(left).child(right)
    }
}

/// A `Select` in the sheet: the text its trigger shows, the chosen value, and `(value, label)`s.
fn select<H: SettingsHost + 'static>(
    host: &H,
    key: &'static str,
    label: &str,
    (shown, selected): (&str, &str),
    options: &[(String, String)],
    pick: impl Fn(&mut AddHookFormState, &str) + 'static,
    look: &Look,
) -> El {
    let (p, t) = (&look.p, &look.t);
    let state = &host.settings_ui().hooks.add_form;
    let open = state.open_select == Some(key);
    let trigger = select_trigger(
        key,
        label,
        shown,
        open,
        (SelectSize::Default, false),
        move |s: &mut H| {
            let form = form(s);
            let next = (form.open_select != Some(key)).then_some(key);
            form.close_select();
            form.open_select = next;
        },
        p,
        t,
    );
    let mut control = row().w_full().min_w(0.0).child(trigger.grow(1.0).min_w(0.0));
    if open {
        let entries: Vec<MenuEntry> = options
            .iter()
            .map(|(value, label)| MenuEntry::Option { item: MenuItem::new(value, label), checked: value == selected })
            .collect();
        control = control.child(menu(
            &format!("{key}-options"),
            key,
            &entries,
            state.select_highlight,
            MenuHandlers {
                select: Rc::new(move |s: &mut H, value: &str, _: &mut Tx| {
                    let form = form(s);
                    form.close_select();
                    pick(form, value);
                }),
                highlight: Rc::new(|s: &mut H, at: Option<usize>| form(s).select_highlight = at),
                dismiss: Box::new(|s: &mut H, _: &mut Tx| form(s).close_select()),
            },
            &look.m,
            p,
            t,
        ));
    }
    control
}

macro_rules! focus {
    ($form:expr, $field:literal) => {
        Focus {
            focused: $form.focused_field == Some($field),
            set: |s: &mut H, on| form(s).focused_field = on.then_some($field),
        }
    };
}

pub(super) fn overlay<H: SettingsHost + 'static>(
    host: &H,
    overview: &HooksOverview,
    viewport: (f32, f32),
    look: &Look,
) -> Option<El> {
    let (p, t) = (&look.p, &look.t);
    let state = &host.settings_ui().hooks.add_form;
    if !state.dialog.open {
        return None;
    }
    let wide = DialogSize::Large.width(viewport.0) - 48.0 >= TWO_COLUMNS_FROM;

    let place = match &state.workspace_root {
        None => "Every chat",
        Some(root) => {
            overview.workspaces.iter().find(|w| w.workspace_root == *root).map_or("", |workspace| &workspace.name)
        }
    };
    let mut places = vec![("global".to_owned(), "Every chat".to_owned())];
    places.extend(overview.workspaces.iter().map(|w| (format!("workspace:{}", w.workspace_root), w.name.clone())));
    let selected =
        state.workspace_root.as_ref().map_or_else(|| "global".to_owned(), |root| format!("workspace:{root}"));
    let place_select = select(
        host,
        WHERE_KEY,
        "Where",
        (place, &selected),
        &places,
        |form, value| form.set_place(value.strip_prefix("workspace:").map(str::to_owned)),
        look,
    );
    let events: Vec<(String, String)> = hook_events_for_scope(state.scope_kind())
        .into_iter()
        .map(|event| (event.as_str().to_owned(), event.as_str().to_owned()))
        .collect();
    let event_select = select(
        host,
        WHEN_KEY,
        "When",
        (state.event.as_str(), state.event.as_str()),
        &events,
        |form, value| {
            if let Some(event) = HookEvent::parse(value) {
                form.set_event(event);
            }
        },
        look,
    );
    let mut body = col().w_full().gap(16.0).child(pair(
        "hooks-add-place",
        form_row("Where", place_select, WHERE_KEY, None, look),
        form_row("When", event_select, WHEN_KEY, Some(hook_event_description(state.event)), look),
        wide,
    ));

    if hook_event_uses_matcher(state.event.as_str()) {
        let field = input(
            "hooks-add-tools",
            "Tools",
            &state.matcher_edit,
            matcher_access::<H>,
            "Every tool",
            (false, false),
            focus!(state, "tools"),
            p,
            t,
        );
        body = body.child(form_row(
            "Tools",
            field.w_full(),
            "hooks-add-tools",
            Some("A tool name such as Bash, a list such as Edit|Write, or a pattern. Leave blank for every tool."),
            look,
        ));
    }
    let command = textarea(
        COMMAND_KEY,
        "Command",
        &state.command_edit,
        command_access::<H>,
        "~/.aiden/hooks/guard-shell.sh",
        (false, false),
        Density::Default,
        focus!(state, "command"),
        p,
        t,
    );
    body = body.child(form_row(
        "Command",
        command.w_full(),
        COMMAND_KEY,
        Some("Required. Runs with your shell in the workspace folder, or your home folder for chats outside one. It reads the event as JSON on stdin."),
        look,
    ));
    let name = input(
        "hooks-add-name",
        "Name",
        &state.name_edit,
        name_access::<H>,
        "From the command",
        (false, false),
        focus!(state, "name"),
        p,
        t,
    );
    let timeout_invalid = parse_hook_timeout_field(&state.timeout_edit.text).is_err();
    let timeout_error = format!("Enter a whole number from 1 to {HOOK_MAX_TIMEOUT_SECONDS}.");
    let timeout = input(
        "hooks-add-timeout",
        "Timeout",
        &state.timeout_edit,
        |s: &mut H| &mut form(s).timeout_edit,
        &HOOK_DEFAULT_TIMEOUT_SECONDS.to_string(),
        (timeout_invalid, false),
        focus!(state, "timeout"),
        p,
        t,
    );
    body = body.child(pair(
        "hooks-add-naming",
        form_row("Name", name.w_full(), "hooks-add-name", Some("Optional. Shown in chats when it runs."), look),
        form_row_checked(
            "Timeout",
            timeout.w_full(),
            "hooks-add-timeout",
            timeout_invalid.then_some(&timeout_error),
            Some(&format!("Seconds, up to {HOOK_MAX_TIMEOUT_SECONDS}.")),
            look,
        ),
        wide,
    ));

    if state.event == HookEvent::PreToolUse {
        body = body.child(
            row()
                .key("hooks-add-blocking")
                .w_full()
                .items_center()
                .gap(16.0)
                .radius(RADII.card)
                .fill(p.control.alpha(p.control.a * 0.5))
                .px(12.0)
                .py(10.0)
                .child(
                    col()
                        .grow(1.0)
                        .w(0.0)
                        .min_w(0.0)
                        .child(text("Block if the hook fails").font(t.small).color(p.text))
                        .child(
                            text("If it crashes or times out, block the tool instead of letting it run.")
                                .font(t.small)
                                .color(p.text2)
                                .wrap(),
                        ),
                )
                .child(controls::switch(
                    "hooks-add-fail-closed",
                    "Block if the hook fails",
                    state.fail_closed,
                    |s: &mut H| {
                        let form = form(s);
                        form.fail_closed = !form.fail_closed;
                    },
                    p,
                )),
        );
    }
    if let Some(error) = &state.error {
        body = body.child(note("hooks-add-error", None, &[error], Some(Tone::Red), look).role("alert"));
    }

    let blocked = if timeout_invalid {
        Some("Fix the timeout value to add this hook.")
    } else if !state.ready() {
        Some("Enter a command to add this hook.")
    } else {
        None
    };
    let footer = dialog_footer_explained(
        DialogActions {
            key: ADD_DIALOG_KEY,
            cancel_label: None,
            confirm_label: Some("Add hook"),
            confirm_hidden: false,
            confirm_disabled: blocked.is_some(),
            confirm_destructive: false,
            on_cancel: Box::new(|s: &mut H, _: &mut Tx| form(s).dialog.open = false),
            on_confirm: Box::new(|s: &mut H, _: &mut Tx| save(s)),
        },
        blocked,
        &state.dialog,
        p,
        t,
    );
    let submit = SubmitOnEnter::except(|s: &mut H, _: &mut Tx| save(s), |key| key == COMMAND_KEY);
    Some(dialog_submitting(
        blocked.is_none().then_some(submit),
        None,
        DialogFrame {
            key: ADD_DIALOG_KEY,
            title: "Add hook",
            description: Some(
                "A hook runs your shell command at one point in every chat it covers. Hooks you add here are approved as you save them.",
            ),
            size: DialogSize::Large,
            layer: DialogLayer::Modal,
            viewport,
        },
        &state.dialog,
        body,
        Some(footer),
        |s: &mut H, _: &mut Tx| form(s).dialog.open = false,
        &look.m,
        p,
        t,
    ))
}
