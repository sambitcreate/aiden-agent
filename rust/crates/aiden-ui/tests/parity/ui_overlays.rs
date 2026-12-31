//! port-of: renderer/components/ui-overlays.test.tsx
//!
//! React keeps the confirm guard inside the dialog; here [`DialogState`] holds it, so these apps
//! start the action with `begin_confirm` and settle it as their real host would.

use aiden_rune_test::Harness;
use aiden_theme::Scheme;
use aiden_ui::components::field::{Focus, input};
use aiden_ui::components::overlay::{
    AlertFrame, CONFIRM_FALLBACK_ERROR, DialogActions, DialogFrame, DialogLayer, DialogSize, DialogState,
    SubmitOnEnter, alert_dialog, confirm_error_key, confirm_reason_key, dialog, dialog_footer, dialog_footer_explained,
    dialog_submitting,
};
use aiden_ui::layers::LayerStack;
use aiden_ui::{Motion, Pal, Type};
use rune::{El, TextEdit, Tx, col, el, text};

const VIEW: (f32, f32) = (800.0, 600.0);

fn kit() -> (Pal, Type, Motion) {
    (Pal::fallback(Scheme::Light), Type::at(14.0, 12.0), Motion::new(true))
}

/// The accessibility node of the element keyed `key`.
fn a11y<S: 'static>(h: &Harness<S>, key: &str) -> serde_json::Value {
    fn walk(v: &serde_json::Value, key: &str) -> Option<serde_json::Value> {
        match v {
            serde_json::Value::Object(map) => {
                if map.get("key").and_then(serde_json::Value::as_str).is_some_and(|k| k.rsplit('/').next() == Some(key))
                {
                    return Some(v.clone());
                }
                map.values().find_map(|v| walk(v, key))
            }
            serde_json::Value::Array(items) => items.iter().find_map(|v| walk(v, key)),
            _ => None,
        }
    }
    walk(&h.a11y(), key).unwrap_or_else(|| panic!("no accessible node {key}"))
}

fn busy(h: &Harness<App>) -> bool {
    a11y(h, "d")["states"].as_array().is_some_and(|s| s.iter().any(|s| s == "busy"))
}

fn off<S: 'static>(h: &Harness<S>, key: &str) -> bool {
    h.by_key(key).unwrap_or_else(|| panic!("no {key}")).info.disabled
}

#[derive(Default)]
struct App {
    layers: LayerStack,
    state: DialogState,
    alert: bool,
    /// A confirm that closes at once instead of waiting.
    sync: bool,
    keep_open: bool,
    name: TextEdit,
    confirms: u32,
}

fn app(alert: bool) -> App {
    let mut app = App { alert, name: TextEdit::new("alpha"), ..App::default() };
    app.state.open(&mut app.layers, None);
    app
}

fn close(s: &mut App, _: &mut Tx) {
    s.state.close(&mut s.layers);
}

fn confirm(s: &mut App, tx: &mut Tx) {
    if s.sync {
        s.confirms += 1;
        if !s.keep_open {
            close(s, tx);
        }
        return;
    }
    if s.state.begin_confirm() {
        s.confirms += 1;
    }
}

fn view(s: &App, _: &mut rune::Cx<App>) -> El {
    let (p, t, m) = kit();
    let root = col().size(VIEW.0, VIEW.1).child(text("Behind"));
    if !s.state.open {
        return root;
    }
    let actions = DialogActions::<App> {
        key: "d",
        cancel_label: None,
        confirm_label: Some("Save"),
        confirm_hidden: false,
        confirm_disabled: false,
        confirm_destructive: s.alert,
        on_cancel: Box::new(close),
        on_confirm: Box::new(confirm),
    };
    let footer = dialog_footer(actions, &s.state, &p, &t);
    if s.alert {
        let frame = AlertFrame {
            key: "d",
            title: "Delete item?",
            description: Some("This cannot be undone."),
            layer: DialogLayer::Modal,
            viewport: VIEW,
        };
        return root.child(alert_dialog(frame, &s.state, None, footer, close, &m, &p, &t));
    }
    let frame = DialogFrame {
        key: "d",
        title: "Rename",
        description: None,
        size: DialogSize::Default,
        layer: DialogLayer::Modal,
        viewport: VIEW,
    };
    let focus = Focus { focused: false, set: |_: &mut App, _| {} };
    let body = input("name", "Name", &s.name, |s: &mut App| &mut s.name, "", (false, false), focus, &p, &t);
    root.child(dialog_submitting(
        (!s.state.busy).then(|| SubmitOnEnter::new(confirm)),
        None,
        frame,
        &s.state,
        body,
        Some(footer),
        close,
        &m,
        &p,
        &t,
    ))
}

fn fail(h: &mut Harness<App>, message: &str) {
    h.update(|s, _| s.state.confirm_failed(message));
    h.settle();
}

/// The confirm is running: nothing in the dialog closes it or runs it twice.
fn assert_waits(h: &mut Harness<App>, role: &str, title: &str) {
    assert!(h.by_role(role, title).is_some(), "the dialog stays open while its action runs");
    assert!(busy(h));
    assert!(off(h, "d-confirm") && off(h, "d-cancel"));
    let confirms = h.state().confirms;
    h.click("d-confirm");
    h.click("d-cancel");
    h.press("Escape");
    h.click_at(5.0, 5.0);
    assert!(h.state().state.open, "nothing closes a dialog whose action runs");
    assert_eq!(h.state().confirms, confirms, "a second press does nothing");
}

/// ts: Dialog renders confirmDisabledReason in the footer and merges its id into aria-describedby
#[test]
fn dialog_renders_confirm_disabled_reason_in_the_footer_and_merges_its_id_into_aria_describedby() {
    let h = Harness::mount(
        true,
        |off: &bool, _| {
            let (p, t, m) = kit();
            let mut state = DialogState::new();
            state.open = true;
            let actions = DialogActions::<bool> {
                key: "hook",
                cancel_label: None,
                confirm_label: Some("Add hook"),
                confirm_hidden: false,
                confirm_disabled: *off,
                confirm_destructive: false,
                on_cancel: Box::new(|_: &mut bool, _: &mut Tx| {}),
                on_confirm: Box::new(|_: &mut bool, _: &mut Tx| {}),
            };
            let reason = Some("Fix the timeout value to add this hook.");
            let footer = dialog_footer_explained(actions, reason, &state, &p, &t);
            let frame = DialogFrame {
                key: "hook",
                title: "Add hook",
                description: None,
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport: VIEW,
            };
            col().size(VIEW.0, VIEW.1).child(dialog(
                frame,
                &state,
                el(),
                Some(footer),
                |_: &mut bool, _: &mut Tx| {},
                &m,
                &p,
                &t,
            ))
        },
        VIEW,
        false,
    );
    let mut h = h;
    assert!(off(&h, "hook-confirm"));
    let reason = h.by_key(&confirm_reason_key("hook")).expect("the reason is shown");
    let cancel = h.by_key("hook-cancel").expect("cancel");
    assert_eq!(reason.info.text.as_deref(), Some("Fix the timeout value to add this hook."));
    assert!(reason.info.rect[0] + reason.info.rect[2] <= cancel.info.rect[0], "it stands left of the buttons");
    let button = a11y(&h, "hook-confirm");
    assert_eq!(button["description"], "Fix the timeout value to add this hook.", "and is read with the button");

    h.update(|off, _| *off = false);
    h.settle();
    assert!(h.by_key(&confirm_reason_key("hook")).is_none(), "no reason once the button is on");
}

/// ts: Dialog keeps the modal open, clears pending state, and shows role=alert when async onConfirm rejects
#[test]
fn dialog_keeps_the_modal_open_clears_pending_state_and_shows_role_alert_when_async_on_confirm_rejects() {
    let mut h = Harness::mount(app(false), view, VIEW, false);
    h.click("d-confirm");
    assert_waits(&mut h, "dialog", "Rename");
    fail(&mut h, "Disk full");
    assert!(h.by_role("alert", "Disk full").is_some(), "the failure is read out");
    assert!(!busy(&h));
    assert!(!off(&h, "d-confirm") && !off(&h, "d-cancel"));

    h.click("d-confirm");
    assert_eq!(h.state().confirms, 2);
    assert!(h.by_key(&confirm_error_key("d")).is_none(), "a retry clears the failure");
    h.update(|s, tx| close(s, tx));
    h.settle();
    assert!(h.by_role("dialog", "Rename").is_none());
}

/// ts: Dialog submitOnEnter catches async rejection and respects IME composition
///
/// Rune hands a dialog no key while an input method composes (`on_key_preview` runs after its
/// guard), so that half is `dialog_enter.rs`'s `composing` case.
#[test]
fn dialog_submit_on_enter_catches_async_rejection_and_respects_ime_composition() {
    let mut h = Harness::mount(app(false), view, VIEW, false);
    h.focus("name");
    h.press("Enter");
    assert_eq!(h.state().confirms, 1, "Enter in the one-line field confirms");
    h.press("Enter");
    assert_eq!(h.state().confirms, 1, "and does nothing while it runs");
    fail(&mut h, "Permission denied");
    assert!(h.by_role("alert", "Permission denied").is_some());

    h.focus("d-cancel");
    h.press("Cmd+Enter");
    assert_eq!(h.state().confirms, 2, "Cmd+Enter confirms from anywhere in the dialog");
    fail(&mut h, "");
    assert!(h.by_role("alert", CONFIRM_FALLBACK_ERROR).is_some(), "a failure without words still says something");
    h.focus("d-cancel");
    h.press("Enter");
    assert_eq!(h.state().confirms, 2, "a plain Enter stays the focused button's");
}

/// ts: AlertDialog keeps async confirmations open while settling, shows role=alert on rejection, and closes on resolve
#[test]
fn alert_dialog_keeps_async_confirmations_open_while_settling_shows_role_alert_on_rejection_and_closes_on_resolve() {
    let mut h = Harness::mount(app(true), view, VIEW, false);
    h.click("d-confirm");
    assert_waits(&mut h, "alertdialog", "Delete item?");
    fail(&mut h, "Storage locked");
    assert!(h.by_role("alert", "Storage locked").is_some());
    assert!(!off(&h, "d-confirm") && !off(&h, "d-cancel"));
    h.click("d-confirm");
    assert_eq!(h.state().confirms, 2);
    h.update(|s, tx| close(s, tx));
    h.settle();
    assert!(h.by_role("alertdialog", "Delete item?").is_none());
}

/// ts: AlertDialog closes immediately for synchronous confirmations unless keepOpenOnConfirm is set
#[test]
fn alert_dialog_closes_immediately_for_synchronous_confirmations_unless_keep_open_on_confirm_is_set() {
    let mut h = Harness::mount(App { sync: true, ..app(true) }, view, VIEW, false);
    h.click("d-confirm");
    assert_eq!(h.state().confirms, 1);
    assert!(h.by_role("alertdialog", "Delete item?").is_none());

    let mut h = Harness::mount(App { sync: true, keep_open: true, ..app(true) }, view, VIEW, false);
    h.click("d-confirm");
    assert_eq!(h.state().confirms, 1);
    assert!(h.by_role("alertdialog", "Delete item?").is_some());
}

/// rust: a failure belongs to one opening of the dialog.
#[test]
fn a_dialog_opened_again_shows_no_old_failure() {
    let mut app = app(false);
    app.state.confirm_failed("Disk full");
    app.state.close(&mut app.layers);
    assert_eq!(app.state.error, None);
    app.state.confirm_failed("Too late");
    app.state.open(&mut app.layers, None);
    assert_eq!(app.state.error, None, "a failure that arrives after closing does not greet the next opening");
}
