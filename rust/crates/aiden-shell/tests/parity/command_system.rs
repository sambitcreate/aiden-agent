//! port-of: renderer/lib/command-system.test.tsx
//!
//! The web marks the design canvas with `data-command-scope`; here the app tells the bridge
//! which scope the focused element is in ([`KeyScope`]): the canvas itself and its find field
//! are in the canvas scope, a text field on it is not.

use std::rc::Rc;

use aiden_core::Platform;
use aiden_kernel::CommandRegistry;
use aiden_kernel::commands::CommandHandler;
use aiden_keymap::dispatch::DispatchFlags;
use aiden_keymap::overrides::{Undefined, effective_bindings};
use aiden_keymap::{CommandId, CommandSurface, EffectiveBindings};
use aiden_rune_test::Harness;
use aiden_shell::commands::{KeyScope, dispatch_key};
use rune::{Cx, El, Key, KeyEvent, Mods, col, el};

struct App {
    ran: Vec<&'static str>,
    registry: Rc<CommandRegistry<App>>,
    bindings: EffectiveBindings,
}

/// `(element key, in the canvas scope, a text field)`.
const ELEMENTS: [(&str, bool, bool); 5] = [
    ("frame", true, false),
    ("rename", false, true),
    ("find-frame", true, true),
    ("inspector-copy", true, false),
    ("composer", false, false),
];

fn app(canvas: bool) -> App {
    let mut r = CommandRegistry::new(CommandSurface::full());
    r.register(CommandHandler::new(CommandId::ChatFind, |s: &mut App, _| s.ran.push("chat.find"))).unwrap();
    if canvas {
        r.register(CommandHandler::new(CommandId::DesignCanvasFind, |s: &mut App, _| s.ran.push("designCanvas.find")))
            .unwrap();
    }
    App { ran: Vec::new(), registry: Rc::new(r), bindings: effective_bindings(Undefined, None) }
}

fn view(_s: &App, _cx: &mut Cx<App>) -> El {
    let mut c = col().w_full().h_full().on_key_preview(|s: &mut App, ev, tx| {
        let focused = tx.focused().map(str::to_owned);
        let (design_canvas, editable) = ELEMENTS
            .iter()
            .find(|(k, _, _)| Some(*k) == focused.as_deref())
            .map_or((false, false), |(_, canvas, field)| (*canvas, *field));
        let scope = KeyScope {
            flags: DispatchFlags { design_canvas, editable, ..DispatchFlags::default() },
            ..KeyScope::default()
        };
        let (registry, bindings) = (s.registry.clone(), s.bindings.clone());
        dispatch_key(&registry, &bindings, ev, scope, Platform::Linux, s, tx)
    });
    for (key, _, _) in ELEMENTS {
        c = c.child(el().key(key).role("button").label(key).focusable(true).h(24.0).w(100.0));
    }
    c
}

/// ⌘F as the web's default platform ("other") sends it: Control, which Rune reports as `cmd`.
fn command_f(h: &mut Harness<App>, on: &str) {
    h.focus(on);
    h.rt.key(KeyEvent { key: Key::Command('f'), mods: Mods { cmd: true, ctrl: true, ..Mods::default() } });
    h.rt.frame(0.0);
}

/// ts: 4c: ⌘F inside the canvas region with no Find a frame handler registered runs Find in chat
#[test]
fn command_f_on_the_canvas_without_find_a_frame_runs_find_in_chat() {
    let mut h = Harness::mount(app(false), view, (600.0, 400.0), false);
    command_f(&mut h, "frame");
    assert_eq!(h.state().ran, ["chat.find"]);
}

/// ts: 4c: ⌘F on the canvas runs Find a frame, and in a text field there runs Find in chat
#[test]
fn command_f_on_the_canvas_runs_find_a_frame() {
    let mut h = Harness::mount(app(true), view, (600.0, 400.0), false);
    command_f(&mut h, "frame");
    command_f(&mut h, "rename");
    command_f(&mut h, "find-frame");
    assert_eq!(h.state().ran, ["designCanvas.find", "chat.find", "designCanvas.find"]);
}

/// ts: 4c: ⌘F inside a portalled element carrying data-command-scope=designCanvas runs Find a frame
#[test]
fn command_f_in_a_portalled_canvas_element_runs_find_a_frame() {
    let mut h = Harness::mount(app(true), view, (600.0, 400.0), false);
    command_f(&mut h, "inspector-copy");
    command_f(&mut h, "composer");
    assert_eq!(h.state().ran, ["designCanvas.find", "chat.find"]);
}
