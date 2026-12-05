//! port-of: renderer/lib/command-system-core.test.ts

use std::cell::RefCell;

use aiden_keymap::dispatch::{
    CommandDispatchContext, CommandExecutionContext, DispatchFlags, WorkspaceCommandVisibility,
    command_execution_allowed, palette_commands, resolve_command_for_key_event, workspace_command_visibility,
};
use aiden_keymap::{
    CommandCapability as Cap, CommandId as C, KeybindingMutation, KeyboardEventLike, KeyboardPlatform, Undefined,
    apply_keybinding_mutation, effective_bindings,
};

const BASE: DispatchFlags = DispatchFlags {
    editable: false,
    file_editor: false,
    terminal: false,
    modal: false,
    palette_open: false,
    composing: false,
    repeat: false,
    default_prevented: false,
    recording: false,
    design_canvas: false,
};

fn event(key: &str, code: &str, shift: bool) -> KeyboardEventLike {
    KeyboardEventLike { meta_key: true, shift_key: shift, ..KeyboardEventLike::new(key, Some(code)) }
}

fn resolve(
    event: &KeyboardEventLike,
    bindings: &aiden_keymap::EffectiveBindings,
    context: &dyn CommandDispatchContext,
) -> Option<C> {
    resolve_command_for_key_event(event, bindings, context, KeyboardPlatform::Darwin)
}

fn vis(environment: bool, terminal: bool) -> WorkspaceCommandVisibility {
    WorkspaceCommandVisibility { environment, terminal }
}

/// ts: application-modal state blocks native global commands until it is cleared
#[test]
fn application_modal_state_blocks_native_global_commands_until_it_is_cleared() {
    let modal = CommandExecutionContext { application_modal: true, ..CommandExecutionContext::default() };
    assert!(!command_execution_allowed(C::AssistantOpen, &modal));
    assert!(!command_execution_allowed(C::CommandPaletteToggle, &modal));
    assert!(command_execution_allowed(
        C::AssistantOpen,
        &CommandExecutionContext { application_modal: false, ..modal }
    ));
}

/// ts: workspace-only commands are unavailable when their surfaces are unmounted
#[test]
fn workspace_only_commands_are_unavailable_when_their_surfaces_are_unmounted() {
    assert_eq!(workspace_command_visibility("/settings"), vis(false, false));
    assert_eq!(workspace_command_visibility("/profile"), vis(true, false));
    assert_eq!(workspace_command_visibility("/chat/chat-1"), vis(true, true));
    assert_eq!(workspace_command_visibility("/bots/bot-1/chat/chat-1"), vis(true, true));
}

/// ts: resolves exact app commands and rejects extra modifiers
#[test]
fn resolves_exact_app_commands_and_rejects_extra_modifiers() {
    let bindings = effective_bindings(Undefined, None);
    assert_eq!(resolve(&event("k", "KeyK", false), &bindings, &BASE), Some(C::CommandPaletteToggle));
    assert_eq!(resolve(&KeyboardEventLike { alt_key: true, ..event("k", "KeyK", false) }, &bindings, &BASE), None);
}

/// ts: does not steal commands from editable controls except explicit commands
#[test]
fn does_not_steal_commands_from_editable_controls_except_explicit_commands() {
    let bindings = effective_bindings(Undefined, None);
    let editable = DispatchFlags { editable: true, ..BASE };
    assert_eq!(resolve(&event("n", "KeyN", false), &bindings, &editable), None);
    assert_eq!(resolve(&event("k", "KeyK", false), &bindings, &editable), Some(C::CommandPaletteToggle));
    assert_eq!(resolve(&event("b", "KeyB", false), &bindings, &editable), Some(C::SidebarToggle));
    assert_eq!(resolve(&event("3", "Digit3", false), &bindings, &editable), Some(C::ChatJump3));
    assert_eq!(resolve(&event("}", "BracketRight", true), &bindings, &editable), Some(C::ChatNext));
    assert_eq!(
        resolve(&event("s", "KeyS", false), &bindings, &DispatchFlags { file_editor: true, ..editable }),
        Some(C::FileSave)
    );
}

/// ts: same binding resolves to the command for the active non-overlapping scope
#[test]
fn same_binding_resolves_to_the_command_for_the_active_non_overlapping_scope() {
    let shared =
        apply_keybinding_mutation(Undefined, &KeybindingMutation::bind(C::TerminalToggle, "Command+S"), None).unwrap();
    let bindings = effective_bindings(&shared, None);
    assert_eq!(resolve(&event("s", "KeyS", false), &bindings, &BASE), Some(C::TerminalToggle));
    assert_eq!(
        resolve(&event("s", "KeyS", false), &bindings, &DispatchFlags { editable: true, file_editor: true, ..BASE }),
        Some(C::FileSave)
    );
}

/// ts: modal, terminal, repeat, and composition guards are deterministic
#[test]
fn modal_terminal_repeat_and_composition_guards_are_deterministic() {
    let bindings = effective_bindings(Undefined, None);
    let k = event("k", "KeyK", false);
    assert_eq!(resolve(&event("n", "KeyN", false), &bindings, &DispatchFlags { modal: true, ..BASE }), None);
    assert_eq!(resolve(&k, &bindings, &DispatchFlags { modal: true, ..BASE }), None);
    assert_eq!(
        resolve(&k, &bindings, &DispatchFlags { modal: true, palette_open: true, ..BASE }),
        Some(C::CommandPaletteToggle)
    );
    assert_eq!(resolve(&k, &bindings, &DispatchFlags { terminal: true, ..BASE }), None);
    assert_eq!(resolve(&k, &bindings, &DispatchFlags { repeat: true, ..BASE }), None);
    assert_eq!(resolve(&k, &bindings, &DispatchFlags { composing: true, ..BASE }), None);
    assert_eq!(resolve(&k, &bindings, &DispatchFlags { recording: true, ..BASE }), None);
}

/// ts: studio surfaces hide the Environment and terminal commands
#[test]
fn studio_surfaces_hide_the_environment_and_terminal_commands() {
    for pathname in ["/images", "/images/workflow-1"] {
        assert_eq!(workspace_command_visibility(pathname), vis(false, false), "{pathname}");
    }
    assert_eq!(workspace_command_visibility("/chat/chat-1"), vis(true, true));
    assert_eq!(workspace_command_visibility("/settings"), vis(false, false));
    assert_eq!(workspace_command_visibility("/scheduled"), vis(true, false));
}

/// ts: palette omits studio commands while their capability is off
#[test]
fn palette_omits_studio_commands_while_their_capability_is_off() {
    let studio = |on: bool| {
        palette_commands(&[(Cap::CreateImages, on)], |_| true)
            .into_iter()
            .map(|d| d.id)
            .filter(|id| *id == C::ImagesOpen)
            .collect::<Vec<_>>()
    };
    assert_eq!(studio(false), []);
    assert_eq!(studio(true), [C::ImagesOpen]);
    assert!(palette_commands(&[(Cap::CreateImages, false)], |_| true).iter().all(|d| d.requires_capability.is_none()));
}

/// ts: the palette lists Toggle design mode only with the capability and a design-ready chat on screen
#[test]
fn the_palette_lists_toggle_design_mode_only_with_the_capability_and_a_design_ready_chat_on_screen() {
    let listed = |design_mode: bool, on_screen: bool| {
        palette_commands(&[(Cap::CreateImages, false), (Cap::DesignMode, design_mode)], |id| {
            on_screen && id == C::DesignToggle
        })
        .iter()
        .any(|d| d.id == C::DesignToggle)
    };
    assert!(!listed(false, true), "flag off");
    assert!(!listed(true, false), "no eligible chat on screen");
    assert!(listed(true, true));
}

/// ts: no capability set offers a Design Studio command
#[test]
fn no_capability_set_offers_a_design_studio_command() {
    for create_images in [false, true] {
        let commands = palette_commands(&[(Cap::CreateImages, create_images)], |_| true);
        assert!(!commands.iter().any(|d| d.id.as_str() == "design.open"), "createImages: {create_images}");
        assert!(!commands.iter().any(|d| d.title.contains("Design Studio")), "createImages: {create_images}");
    }
}

/// ts: chat actions show in the palette only while something on screen can run them
#[test]
fn chat_actions_show_in_the_palette_only_while_something_on_screen_can_run_them() {
    let capabilities = [(Cap::CreateImages, true)];
    let nothing: Vec<C> = palette_commands(&capabilities, |_| false).iter().map(|d| d.id).collect();
    assert!(!nothing.contains(&C::ChatRename));
    assert!(!nothing.contains(&C::ChatStop));
    assert!(!nothing.contains(&C::ToolsBrowser));
    assert!(nothing.contains(&C::SettingsOpen));
    assert!(nothing.contains(&C::ChatSearch));
    let rename_only: Vec<C> = palette_commands(&capabilities, |id| id == C::ChatRename).iter().map(|d| d.id).collect();
    assert!(rename_only.contains(&C::ChatRename));
    assert!(!rename_only.contains(&C::ChatDelete));
}

/// ts: studio commands never reserve a shortcut
#[test]
fn studio_commands_never_reserve_a_shortcut() {
    assert_eq!(effective_bindings(Undefined, None).get(C::ImagesOpen), None);
}

struct Recording {
    flags: DispatchFlags,
    reads: RefCell<Vec<&'static str>>,
}

impl CommandDispatchContext for Recording {
    fn editable(&self) -> bool {
        self.reads.borrow_mut().push("editable");
        false
    }
    fn file_editor(&self) -> bool {
        self.reads.borrow_mut().push("fileEditor");
        false
    }
    fn terminal(&self) -> bool {
        self.reads.borrow_mut().push("terminal");
        false
    }
    fn modal(&self) -> bool {
        self.reads.borrow_mut().push("modal");
        false
    }
    fn palette_open(&self) -> bool {
        self.flags.palette_open
    }
    fn composing(&self) -> bool {
        self.flags.composing
    }
    fn repeat(&self) -> bool {
        self.flags.repeat
    }
    fn default_prevented(&self) -> bool {
        self.flags.default_prevented
    }
    fn recording(&self) -> bool {
        self.flags.recording
    }
    fn design_canvas(&self) -> bool {
        self.flags.design_canvas
    }
}

/// ts: a key that matches no binding never reads the page-dependent context
#[test]
fn a_key_that_matches_no_binding_never_reads_the_page_dependent_context() {
    let bindings = effective_bindings(Undefined, None);
    let context = Recording { flags: BASE, reads: RefCell::new(Vec::new()) };
    let typed = KeyboardEventLike::new("a", Some("KeyA"));
    assert_eq!(resolve(&typed, &bindings, &context), None);
    assert!(context.reads.borrow().is_empty(), "{:?}", context.reads.borrow());
    assert_ne!(resolve(&event("k", "KeyK", false), &bindings, &context), None);
    assert!(context.reads.borrow().contains(&"modal"));
}

/// ts: ⌘/ opens the keyboard list from the message box too
#[test]
fn cmd_slash_opens_the_keyboard_list_from_the_message_box_too() {
    let bindings = effective_bindings(Undefined, None);
    assert_eq!(
        resolve(&event("/", "Slash", false), &bindings, &DispatchFlags { editable: true, ..BASE }),
        Some(C::ShortcutsShow)
    );
    assert_eq!(
        resolve(&event("/", "Slash", false), &bindings, &DispatchFlags { terminal: true, ..BASE }),
        None,
        "the terminal keeps it"
    );
}

fn find() -> KeyboardEventLike {
    event("f", "KeyF", false)
}

/// ts: 4c: ⌘F on the canvas resolves designCanvas.find
#[test]
fn t4c_cmd_f_on_the_canvas_resolves_design_canvas_find() {
    let bindings = effective_bindings(Undefined, None);
    assert_eq!(resolve(&find(), &bindings, &DispatchFlags { design_canvas: true, ..BASE }), Some(C::DesignCanvasFind));
}

/// ts: 4c: ⌘F elsewhere resolves chat.find
#[test]
fn t4c_cmd_f_elsewhere_resolves_chat_find() {
    let bindings = effective_bindings(Undefined, None);
    assert_eq!(resolve(&find(), &bindings, &BASE), Some(C::ChatFind));
    assert_eq!(resolve(&find(), &bindings, &DispatchFlags { editable: true, ..BASE }), Some(C::ChatFind));
}

/// ts: 4c: rebinding designCanvas.find to Command+G leaves ⌘F on the canvas to chat.find, and ⌘G finds frames there only
#[test]
fn t4c_rebinding_design_canvas_find_leaves_cmd_f_on_the_canvas_to_chat_find_and_cmd_g_finds_frames_there_only() {
    let overrides =
        apply_keybinding_mutation(Undefined, &KeybindingMutation::bind(C::DesignCanvasFind, "Command+Shift+G"), None)
            .unwrap();
    let bindings = effective_bindings(&overrides, None);
    let g = event("G", "KeyG", true);
    let canvas = DispatchFlags { design_canvas: true, ..BASE };
    assert_eq!(resolve(&find(), &bindings, &canvas), Some(C::ChatFind));
    assert_eq!(resolve(&g, &bindings, &canvas), Some(C::DesignCanvasFind));
    assert_ne!(resolve(&g, &bindings, &BASE), Some(C::DesignCanvasFind));
}

/// ts: 4c: designCanvas.find with a null binding leaves ⌘F to chat.find everywhere
#[test]
fn t4c_design_canvas_find_with_a_null_binding_leaves_cmd_f_to_chat_find_everywhere() {
    let overrides = apply_keybinding_mutation(
        Undefined,
        &KeybindingMutation::SetDisabled { command_id: C::DesignCanvasFind, disabled: true },
        None,
    )
    .unwrap();
    let bindings = effective_bindings(&overrides, None);
    assert_eq!(resolve(&find(), &bindings, &DispatchFlags { design_canvas: true, ..BASE }), Some(C::ChatFind));
    assert_eq!(resolve(&find(), &bindings, &BASE), Some(C::ChatFind));
}
