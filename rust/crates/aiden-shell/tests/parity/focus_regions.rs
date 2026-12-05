//! port-of: renderer/lib/focus-regions.test.tsx
//!
//! The window's areas as an app lays them out: a title bar button, the sidebar (its open chat
//! the entry), the conversation with two replies, the message box and the side panel (its
//! selected tab the entry). The root runs saved commands first (key preview, as the shell's
//! command bridge does), then ⌥↑/⌥↓ reply steps, and F6 area navigation as the key bubbles.

use std::rc::Rc;

use aiden_core::Platform;
use aiden_kernel::CommandRegistry;
use aiden_kernel::commands::CommandHandler;
use aiden_keymap::dispatch::DispatchFlags;
use aiden_keymap::overrides::{KeybindingMutation, Undefined, apply_keybinding_mutation, effective_bindings};
use aiden_keymap::{CommandId, CommandSurface, EffectiveBindings};
use aiden_rune_test::Harness;
use aiden_shell::commands::{KeyScope, dispatch_key};
use aiden_shell::focus_regions::{
    AreaGuards, FocusWhenShown, RegionSpec, ReplyNav, ReplyTarget, area_focus_key, reply_key,
};
use aiden_shell::look::Look;
use aiden_shell_core::focus::FocusRegion;
use aiden_ui::platform::Host;
use rune::{Cx, El, Key, KeyEvent, Mods, TextEdit, col, el, row, text, text_input};

struct Win {
    panel_open: bool,
    draft: TextEdit,
    guards: AreaGuards,
    registry: Rc<CommandRegistry<Win>>,
    bindings: EffectiveBindings,
    commands: u32,
    /// Something before area navigation already took F6.
    message_takes_f6: bool,
}

fn registry(with_model_change: bool) -> Rc<CommandRegistry<Win>> {
    let mut r = CommandRegistry::new(CommandSurface::full());
    if with_model_change {
        r.register(CommandHandler::new(CommandId::ModelChange, |s: &mut Win, _| s.commands += 1)).unwrap();
    }
    Rc::new(r)
}

fn win() -> Win {
    Win {
        panel_open: true,
        draft: TextEdit::default(),
        guards: AreaGuards::default(),
        registry: registry(false),
        bindings: effective_bindings(Undefined, None),
        commands: 0,
        message_takes_f6: false,
    }
}

fn specs(s: &Win) -> Vec<RegionSpec> {
    let mut v = vec![
        RegionSpec::new(FocusRegion::Sidebar, "sidebar", "open-chat"),
        RegionSpec::new(FocusRegion::Chat, "conversation", "conversation"),
        RegionSpec::new(FocusRegion::Composer, "composer", "message"),
    ];
    if s.panel_open {
        v.push(RegionSpec::new(FocusRegion::Panel, "panel", "tab-changes"));
    }
    v
}

fn replies() -> Vec<ReplyTarget> {
    vec![
        ReplyTarget { container: "reply-1".into(), action: Some("copy-first".into()) },
        ReplyTarget { container: "reply-2".into(), action: Some("copy-second".into()) },
    ]
}

fn button(key: &str, label: &str) -> El {
    el().key(key.to_owned()).role("button").label(label.to_owned()).focusable(true).h(24.0).w(120.0)
}

fn view(s: &Win, _cx: &mut Cx<Win>) -> El {
    let look = Look::new(false, Host::MacOs, false, false);
    let sidebar = col()
        .key("sidebar")
        .child(button("new-chat", "New chat"))
        .child(button("open-chat", "Open chat"))
        .child(button("other-chat", "Other chat").tab_index(-1));
    let reply = |key: &str, words: &str, copy: &str, label: &str| {
        col().key(key.to_owned()).child(text(words.to_owned())).child(button(copy, label))
    };
    let conversation = col()
        .key("conversation")
        .role("region")
        .label("Conversation")
        .focusable(true)
        .tab_index(-1)
        .child(reply("reply-1", "First answer", "copy-first", "Copy first"))
        .child(text("A question"))
        .child(reply("reply-2", "Second answer", "copy-second", "Copy second"));
    let message = text_input(&s.draft, look.t.regular)
        .key("message")
        .label("Message")
        .w(200.0)
        .on_edit(|s: &mut Win| &mut s.draft);
    let composer = col().key("composer").child(button("attach", "Attach")).child(message);
    let mut window = row()
        .w_full()
        .h_full()
        .on_key_preview(|s: &mut Win, ev, tx| {
            let registry = s.registry.clone();
            let bindings = s.bindings.clone();
            let editable = tx.focused() == Some("message");
            let scope =
                KeyScope { flags: DispatchFlags { editable, ..DispatchFlags::default() }, ..KeyScope::default() };
            if dispatch_key(&registry, &bindings, ev, scope, Platform::Linux, s, tx) {
                return true;
            }
            let replies = replies();
            let nav = ReplyNav { replies: &replies, composer: Some(("message", s.draft.text.is_empty())) };
            area_focus_key(&specs(s), ev, s.guards, tx) || reply_key(&specs(s), nav, ev, s.guards, tx)
        })
        .child(button("title-bar", "Title bar"))
        .child(sidebar)
        .child(conversation)
        .child(composer);
    if s.panel_open {
        window = window.child(
            col()
                .key("panel")
                .child(button("tab-files", "Files").role("tab"))
                .child(button("tab-changes", "Changes").role("tab").checked(true)),
        );
    }
    if s.guards.overlay_open {
        window = window.child(col().key("menu").role("menu").child(button("menu-rename", "Rename").role("menuitem")));
    }
    // A handler outside the window that already took F6 (the web's `defaultPrevented`).
    el().w_full()
        .h_full()
        .on_key_preview(|s: &mut Win, ev, _tx| s.message_takes_f6 && ev.key == Key::Function(6))
        .child(window)
}

fn mount(s: Win) -> Harness<Win> {
    Harness::mount(s, view, (1200.0, 600.0), false)
}

fn focused<S>(h: &Harness<S>) -> Option<String> {
    h.focused_node().and_then(|n| n.name().map(str::to_owned))
}

fn press(h: &mut Harness<Win>, key: Key, mods: Mods) {
    h.rt.key(KeyEvent { key, mods });
    h.rt.frame(0.0);
}

fn f6(h: &mut Harness<Win>, shift: bool) {
    press(h, Key::Function(6), Mods { shift, ..Mods::default() });
}

fn alt() -> Mods {
    Mods { alt: true, ..Mods::default() }
}

/// ts: F6 visits the sidebar's open chat, the conversation, the message box and the panel's tab, then wraps
#[test]
fn f6_visits_every_area_then_wraps() {
    let mut h = mount(win());
    h.focus("title-bar");
    let mut visits = Vec::new();
    for _ in 0..5 {
        f6(&mut h, false);
        visits.push(focused(&h).unwrap_or_default());
    }
    assert_eq!(visits, ["Open chat", "Conversation", "Message", "Changes", "Open chat"]);
}

/// ts: ⇧F6 goes the other way, and a closed panel is skipped
#[test]
fn shift_f6_goes_back_and_skips_a_closed_panel() {
    let mut h = mount(Win { panel_open: false, ..win() });
    h.focus("message");
    f6(&mut h, true);
    assert_eq!(focused(&h).as_deref(), Some("Conversation"));
    f6(&mut h, true);
    assert_eq!(focused(&h).as_deref(), Some("Open chat"));
    f6(&mut h, true);
    assert_eq!(focused(&h).as_deref(), Some("Message"), "past the closed panel to the message box");
}

/// ts: F6 does nothing while a menu is open, or with ⌘ held
#[test]
fn f6_does_nothing_under_a_menu_or_with_command() {
    let mut h = mount(Win { guards: AreaGuards { overlay_open: true, ..AreaGuards::default() }, ..win() });
    h.focus("menu-rename");
    f6(&mut h, false);
    assert_eq!(focused(&h).as_deref(), Some("Rename"));
    let mut h = mount(win());
    h.focus("message");
    press(&mut h, Key::Function(6), Mods { cmd: true, logo: true, ..Mods::default() });
    assert_eq!(focused(&h).as_deref(), Some("Message"));
}

/// ts: ⌥↑ from an empty message box lands on the latest reply's Copy, and steps back and forward from there
#[test]
fn alt_up_from_an_empty_box_steps_through_replies() {
    let mut h = mount(win());
    h.focus("message");
    press(&mut h, Key::Up, alt());
    assert_eq!(focused(&h).as_deref(), Some("Copy second"));
    press(&mut h, Key::Up, alt());
    assert_eq!(focused(&h).as_deref(), Some("Copy first"));
    press(&mut h, Key::Up, alt());
    assert_eq!(focused(&h).as_deref(), Some("Copy first"), "the first reply is as far as it goes");
    press(&mut h, Key::Down, alt());
    assert_eq!(focused(&h).as_deref(), Some("Copy second"));
    press(&mut h, Key::Down, alt());
    assert_eq!(focused(&h).as_deref(), Some("Message"), "past the latest reply, back to the message box");
}

/// ts: ⌥↑ in a message box that holds text moves the caret, not focus
#[test]
fn alt_up_in_a_box_with_text_moves_the_caret() {
    let mut h = mount(Win { draft: TextEdit::new("half a thought"), ..win() });
    h.focus("message");
    press(&mut h, Key::Up, alt());
    assert_eq!(focused(&h).as_deref(), Some("Message"));
}

/// A window where the message box appears later, and a watcher the app polls on each commit.
struct Late {
    shown: Option<&'static str>,
    watch: Option<FocusWhenShown>,
}

fn late_specs(s: &Late) -> Vec<RegionSpec> {
    s.shown.map(|k| RegionSpec::new(FocusRegion::Composer, "composer", k)).into_iter().collect()
}

fn late_view(s: &Late, _cx: &mut Cx<Late>) -> El {
    let mut c = col()
        .w_full()
        .h_full()
        .child(el().key("sidebar-button").role("button").label("Sidebar button").focusable(true).h(24.0));
    if let Some(k) = s.shown {
        let label = if k == "message" { "Message" } else { "Ask Chief of Staff" };
        c = c.child(col().key("composer").child(el().key(k).role("textbox").label(label).focusable(true).h(24.0)));
    }
    c
}

fn poll(h: &mut Harness<Late>, ms: f64) {
    h.advance(ms);
    let now = h.now_ms();
    h.update(move |s, tx| {
        let specs = late_specs(s);
        if let Some(w) = s.watch.as_mut() {
            w.poll(&specs, now, tx);
        }
    });
}

/// ts: after onboarding closes, the message box takes focus as soon as it appears
#[test]
fn the_message_box_takes_focus_when_it_appears() {
    let mut h = Harness::mount(
        Late { shown: None, watch: Some(FocusWhenShown::new(FocusRegion::Composer, 0.0)) },
        late_view,
        (600.0, 400.0),
        false,
    );
    poll(&mut h, 50.0);
    assert_eq!(h.focused(), None);
    h.update(|s, _| s.shown = Some("message"));
    poll(&mut h, 16.0);
    assert_eq!(focused(&h).as_deref(), Some("Message"));
}

/// ts: if the page changes as onboarding closes, the new page's message box gets focus
#[test]
fn a_new_pages_message_box_gets_focus() {
    let mut h = Harness::mount(
        Late { shown: Some("message"), watch: Some(FocusWhenShown::new(FocusRegion::Composer, 0.0)) },
        late_view,
        (600.0, 400.0),
        false,
    );
    poll(&mut h, 16.0);
    assert_eq!(focused(&h).as_deref(), Some("Message"));
    // Opening a Bot's chat swaps in its own message box.
    h.update(|s, _| s.shown = Some("ask"));
    poll(&mut h, 16.0);
    assert_eq!(focused(&h).as_deref(), Some("Ask Chief of Staff"));
}

/// ts: focus someone moves first is left where they put it
#[test]
fn focus_moved_first_is_left_alone() {
    let mut h = Harness::mount(
        Late { shown: None, watch: Some(FocusWhenShown::new(FocusRegion::Composer, 0.0)) },
        late_view,
        (600.0, 400.0),
        false,
    );
    h.focus("sidebar-button");
    h.update(|s, _| s.shown = Some("message"));
    poll(&mut h, 80.0);
    assert_eq!(focused(&h).as_deref(), Some("Sidebar button"));
    assert!(!h.state().watch.as_ref().unwrap().active());
}

fn bind(binding: &str) -> aiden_keymap::overrides::KeybindingOverrides {
    apply_keybinding_mutation(
        Undefined,
        &KeybindingMutation::Bind { command_id: CommandId::ModelChange, binding: binding.to_owned(), replace: false },
        None,
    )
    .unwrap()
}

/// ts: saved ${binding} runs its command before built-in focus navigation
#[test]
fn a_saved_binding_runs_before_focus_navigation() {
    for (binding, key, mods, origin, after_disable) in [
        ("Alt+Up", Key::Up, alt(), "message", "Copy second"),
        ("Alt+Down", Key::Down, alt(), "copy-second", "Message"),
        ("Shift+F6", Key::Function(6), Mods { shift: true, ..Mods::default() }, "message", "Conversation"),
    ] {
        let overrides = bind(binding);
        let mut h = mount(Win { registry: registry(true), bindings: effective_bindings(&overrides, None), ..win() });
        h.focus(origin);
        let before = focused(&h);
        press(&mut h, key.clone(), mods);
        assert_eq!(h.state().commands, 1, "{binding}: the saved key reaches its registered command");
        assert_eq!(focused(&h), before, "{binding}: built-in navigation did not also move focus");

        // A live rebind or disable gives the key back to its built-in action.
        let disabled = apply_keybinding_mutation(
            &overrides,
            &KeybindingMutation::SetDisabled { command_id: CommandId::ModelChange, disabled: true },
            None,
        )
        .unwrap();
        h.update(move |s, _| s.bindings = effective_bindings(&disabled, None));
        h.focus(origin);
        press(&mut h, key, mods);
        assert_eq!(h.state().commands, 1, "{binding}: the disabled command stays off");
        assert_eq!(focused(&h).as_deref(), Some(after_disable), "{binding}");
    }
}

/// ts: area navigation stays off under the ${guard} guard
#[test]
fn area_navigation_stays_off_under_each_guard() {
    let guards = [
        ("application modal", AreaGuards { application_modal: true, ..AreaGuards::default() }),
        ("dialog", AreaGuards { overlay_open: true, ..AreaGuards::default() }),
        ("menu", AreaGuards { overlay_open: true, ..AreaGuards::default() }),
        ("picker", AreaGuards { overlay_open: true, ..AreaGuards::default() }),
        ("shortcut recorder", AreaGuards { recording: true, ..AreaGuards::default() }),
        ("IME", AreaGuards { composing: true, ..AreaGuards::default() }),
    ];
    for (name, guards) in guards {
        let mut h = mount(Win { guards, ..win() });
        h.focus("message");
        f6(&mut h, true);
        assert_eq!(focused(&h).as_deref(), Some("Message"), "{name}");
    }
}

/// ts: an unavailable saved command leaves F6 free for area navigation
#[test]
fn an_unavailable_saved_command_leaves_f6_free() {
    let overrides = bind("Shift+F6");
    // No model.change handler on this page.
    let mut h = mount(Win { bindings: effective_bindings(&overrides, None), ..win() });
    h.focus("message");
    f6(&mut h, true);
    assert_eq!(focused(&h).as_deref(), Some("Conversation"));
}

/// ts: an already handled F6 does not also move between areas
#[test]
fn an_already_handled_f6_does_not_move() {
    let mut h = mount(Win { message_takes_f6: true, ..win() });
    h.focus("message");
    f6(&mut h, true);
    assert_eq!(focused(&h).as_deref(), Some("Message"));
}
