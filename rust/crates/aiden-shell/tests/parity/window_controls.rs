//! port-of: renderer/components/window-controls.test.tsx
//!
//! Aiden's own window controls are hidden in v0.1 (D23: the Linux window keeps its system
//! decorations), so the shell never mounts them; these tests mount them beside a dialog.

use aiden_rune_test::Harness;
use aiden_shell::look::Look;
use aiden_shell::window_controls::{WindowAction, window_controls};
use aiden_ui::components::overlay::{DialogFrame, DialogLayer, DialogSize, DialogState, dialog};
use aiden_ui::layers::LayerStack;
use aiden_ui::platform::Host;
use rune::{Cx, El, TextEdit, col, el, text_input};

struct App {
    layers: LayerStack,
    dialog: DialogState,
    closes: u32,
    actions: Vec<WindowAction>,
    maximized: bool,
    task: TextEdit,
}

fn app() -> App {
    let mut layers = LayerStack::new();
    let mut dialog = DialogState::new();
    dialog.open(&mut layers, None);
    App { layers, dialog, closes: 0, actions: Vec::new(), maximized: false, task: TextEdit::default() }
}

fn view(s: &App, _cx: &mut Cx<App>) -> El {
    let look = Look::new(false, Host::Linux, false, true);
    let mut root = col()
        .w_full()
        .h_full()
        .child(el().key("behind").role("button").label("Behind").focusable(true).w(120.0).h(32.0).mt(200.0));
    if let Some(c) = window_controls(
        s.maximized,
        false,
        |s: &mut App, action, _tx| {
            s.actions.push(action);
            if action == WindowAction::ToggleMaximize {
                s.maximized = !s.maximized;
            }
        },
        &look,
    ) {
        root = root.child(c);
    }
    if s.dialog.open {
        let body =
            text_input(&s.task, look.t.regular).key("task").label("Task name").on_edit(|s: &mut App| &mut s.task);
        root = root.child(dialog(
            DialogFrame {
                key: "edit-task",
                title: "Edit task",
                description: None,
                size: DialogSize::Default,
                layer: DialogLayer::Modal,
                viewport: (1000.0, 700.0),
            },
            &s.dialog,
            body,
            None,
            |s: &mut App, _tx| {
                s.closes += 1;
                s.dialog.close(&mut s.layers);
            },
            &look.m,
            &look.p,
            &look.t,
        ));
    }
    root
}

/// ts: a press on the app behind the dialog still dismisses it
#[test]
fn a_press_behind_the_dialog_dismisses_it() {
    let mut h = Harness::mount(app(), view, (1000.0, 700.0), false);
    h.settle();
    assert!(h.by_role("dialog", "Edit task").is_some());
    // The controls are there for the frame that shows them (never in v0.1).
    assert!(h.rt.elements().iter().any(|e| e.key.as_deref().is_some_and(|k| k.ends_with("window-minimize"))));
    let (x, y) =
        h.rt.elements()
            .into_iter()
            .find(|e| e.key.as_deref() == Some("behind"))
            .map(|e| {
                let [x, y, w, hh] = e.rect;
                (x + w / 2.0, y + hh / 2.0)
            })
            .unwrap();
    h.click_at(x, y);
    h.settle();
    assert_eq!(h.state().closes, 1);
    assert!(h.by_role("dialog", "Edit task").is_none());
    assert!(h.state().actions.is_empty());
}
