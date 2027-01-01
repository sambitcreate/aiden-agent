//! The command table: the kernel's handler for every command of the keymap, and key routing from a
//! Rune key press through the keymap's resolver.

use aiden_kernel::{CommandHandler, Kernel, KernelBuilder, KernelHost};
use aiden_keymap::accelerator::KeyboardPlatform;
use aiden_keymap::dispatch::{DispatchFlags, resolve_command_for_key_event};
use aiden_keymap::{CommandId, CommandSurface};
use aiden_shared::bots::routes::is_bots_path;
use aiden_shell::split::split_event;
use aiden_shell_core::route::Route;
use aiden_ui::components::shell::SplitEvent;
use rune::{KeyEvent, Tx};

use crate::app::App;
use crate::hosts::slash_commands;

pub(crate) mod approval_keys;
mod conversation;
pub(crate) mod focus_areas;
pub(crate) mod pages;
mod tools;

/// A displayed sidebar chat, for the keymap's navigation helpers.
struct DisplayedChat(String);

impl aiden_keymap::chat_shortcuts::ChatIdentity for DisplayedChat {
    fn chat_id(&self) -> &str {
        &self.0
    }
}

/// This Mac's chats in the order the sidebar shows them now (sections after sort, view,
/// search and collapse), as `shortcutGroups` flattens them.
fn displayed_chats(s: &App) -> Vec<String> {
    aiden_shell::sidebar::SidebarModel::of(s).selectable
}

/// The chat before or after `current` in the displayed order: Inbox order while in Inbox view,
/// Workspaces/Recent order otherwise (`sidebarChatNavigationTargets` / `inboxShortcutTargets`).
fn step_target(s: &App, previous: bool, current: Option<&str>) -> Option<String> {
    if s.shell.view == aiden_shell_core::sidebar::organize::SidebarView::Inbox {
        let keys = displayed_chats(s);
        let last_order = &s.shell.inbox_last_active_order;
        let targets = aiden_shell_core::inbox::inbox_shortcut_targets(
            &keys,
            |k| Some(k.to_owned()),
            current,
            (!last_order.is_empty()).then_some(last_order.as_slice()),
        );
        if previous { targets.previous } else { targets.next }
    } else {
        let rows: Vec<DisplayedChat> = displayed_chats(s).into_iter().map(DisplayedChat).collect();
        let targets = aiden_keymap::chat_shortcuts::sidebar_chat_navigation_targets(&rows, current);
        let target = if previous { targets.previous } else { targets.next };
        target.map(|DisplayedChat(id)| id.clone())
    }
}

const fn step_command(previous: bool) -> CommandId {
    if previous { CommandId::ChatPrevious } else { CommandId::ChatNext }
}

/// Whether there is a chat to step to (`chat-sidebar.tsx` registers each command only then). Settings
/// shows its own pages in place of the chats.
fn can_step(s: &App, previous: bool) -> bool {
    if crate::bots::sidebar::takes_chat_commands(s) {
        return crate::bots::sidebar::chat_command_available(s, step_command(previous));
    }
    !in_settings(s) && (s.navigation.queue.is_queued() || step_target(s, previous, s.open_chat_id()).is_some())
}

/// `chat.previous` / `chat.next`: the neighbour in the list the sidebar shows, which beside a Bot is
/// the Bot list. Fresh taps navigate synchronously (`0 ms`); held-key repeats (`tx.key_repeat()`)
/// advance a virtual cursor and flush once before the frame presents via `tx.request_poll()`.
fn step_chat(s: &mut App, previous: bool, tx: &mut Tx) {
    if crate::bots::sidebar::takes_chat_commands(s) {
        crate::bots::sidebar::run_chat_command(s, step_command(previous), tx);
        return;
    }
    if s.held_by_open_work() {
        return;
    }
    tx.instant();
    let repeat = tx.key_repeat();
    let current = if repeat { crate::navigation_queue::virtual_chat_id(s) } else { s.open_chat_id() };
    if let Some(id) = step_target(s, previous, current) {
        if repeat {
            crate::navigation_queue::queue_chat_step(s, id, tx);
        } else {
            crate::navigation_queue::navigate_from_tx(
                s,
                Route::Chat { chat_id: id },
                crate::navigation_queue::NavTrigger::Immediate,
                tx,
            );
        }
    }
}

/// `chat.jump.N`: the chat, or beside a Bot the Bot, that the sidebar numbers N
/// (`createSidebarChatShortcutAssignments`).
fn jump(s: &mut App, id: CommandId, number: usize, tx: &mut Tx) {
    if crate::bots::sidebar::takes_chat_commands(s) {
        crate::bots::sidebar::run_chat_command(s, id, tx);
        return;
    }
    if s.held_by_open_work() {
        return;
    }
    tx.instant();
    let chats = displayed_chats(s);
    let assignments = aiden_keymap::chat_shortcuts::create_sidebar_chat_shortcut_assignments([chats.as_slice()]);
    if let Some(assignment) = assignments.into_iter().find(|a| a.number == number) {
        crate::navigation_queue::navigate_from_tx(
            s,
            Route::Chat { chat_id: assignment.chat },
            crate::navigation_queue::NavTrigger::Immediate,
            tx,
        );
    }
}

macro_rules! jumps {
    ($($id:ident => $n:expr),* $(,)?) => {
        [$(
            CommandHandler::new(CommandId::$id, |s: &mut App, tx| jump(s, CommandId::$id, $n, tx))
                .enabled_when(|s| !in_settings(s))
        ),*]
    };
}

/// Why no panel opens or closes while Git works on the folder.
pub const PANELS_BLOCKED_GIT_BUSY: &str = "Wait for the current Git operation to finish before changing panels.";

fn in_settings(s: &App) -> bool {
    matches!(s.route(), Route::Settings { .. })
}

fn on_bots_page(s: &App) -> bool {
    is_bots_path(&s.route().path())
}

/// Whether a workspace panel may open or close now; says so when it may not.
fn panels_free(s: &mut App) -> bool {
    if s.environment_ui.git_busy {
        aiden_kernel::AppFeedback::toast(s, PANELS_BLOCKED_GIT_BUSY, None);
        return false;
    }
    true
}

fn open_chat(s: &App) -> bool {
    s.open_chat_id().is_some()
}

/// Whether a project chat or the new-chat page is open: the page with the message box, the chat
/// header and the Environment panel.
fn on_chat_page(s: &App) -> bool {
    matches!(s.route(), Route::Home | Route::Chat { .. })
}

/// The chat commands that a slash command of the message box does too (`PALETTE_SLASH_COMMANDS`).
/// What is typed there stays as it is.
macro_rules! slash_commands {
    ($($id:ident => $name:literal),* $(,)?) => {
        [$(
            CommandHandler::new(CommandId::$id, |s: &mut App, tx| slash_commands::run_without_draft(s, $name, tx))
                .enabled_when(|s| on_chat_page(s) && slash_commands::available_without_draft(s, $name))
        ),*]
    };
}

/// The handlers.
pub fn handlers() -> Vec<CommandHandler<App>> {
    let mut out = vec![
        CommandHandler::new(CommandId::ChatNew, |s: &mut App, _| {
            if !s.held_by_open_work() {
                s.new_chat(None);
            }
        }),
        CommandHandler::new(CommandId::ChatNewIn, |s: &mut App, tx| aiden_shell::host::SidebarHost::new_chat_in(s, tx)),
        CommandHandler::new(CommandId::ChatPrevious, |s: &mut App, tx| step_chat(s, true, tx))
            .enabled_when(|s| can_step(s, true)),
        CommandHandler::new(CommandId::ChatNext, |s: &mut App, tx| step_chat(s, false, tx))
            .enabled_when(|s| can_step(s, false)),
        CommandHandler::new(CommandId::SidebarToggle, |s: &mut App, tx| split_event(s, SplitEvent::Toggle, tx)),
        CommandHandler::new(CommandId::NavigateBack, |s: &mut App, tx| {
            tx.instant();
            if tx.key_repeat() {
                crate::navigation_queue::queue_history_step(s, -1, tx);
            } else {
                crate::navigation_queue::traverse_from_tx(s, -1, crate::navigation_queue::NavTrigger::Immediate, tx);
            }
        })
        .enabled_when(|s| s.navigation.queue.is_queued() || aiden_shell::host::SidebarHost::history(s).0),
        CommandHandler::new(CommandId::NavigateForward, |s: &mut App, tx| {
            tx.instant();
            if tx.key_repeat() {
                crate::navigation_queue::queue_history_step(s, 1, tx);
            } else {
                crate::navigation_queue::traverse_from_tx(s, 1, crate::navigation_queue::NavTrigger::Immediate, tx);
            }
        })
        .enabled_when(|s| s.navigation.queue.is_queued() || aiden_shell::host::SidebarHost::history(s).1),
        CommandHandler::new(CommandId::SettingsOpen, |s: &mut App, _| {
            // Asked for again, Settings stays on its page.
            if !in_settings(s) {
                s.go_to(Route::Settings { section: None });
            }
        }),
        CommandHandler::new(CommandId::FileSave, |s: &mut App, _| s.save_open_workspace_file())
            .enabled_when(App::can_save_open_file),
        // NOTE R-sched-A2: Go → Scheduled (`scheduled.open`) opens the Scheduled view.
        CommandHandler::new(CommandId::ScheduledOpen, |s: &mut App, _| crate::hosts::scheduled::open_scheduled_view(s)),
        CommandHandler::new(CommandId::ChatRename, |s: &mut App, tx| {
            if let Some(id) = s.open_chat_id().map(str::to_owned) {
                let title = s.top.title.clone();
                aiden_shell::dialogs::open_rename(s, &id, &title, true, None, tx);
            }
        })
        .enabled_when(open_chat),
        CommandHandler::new(CommandId::ChatDuplicate, |s: &mut App, _| {
            if let Some(id) = s.open_chat_id().map(str::to_owned) {
                match crate::turns::fork::fork_or_duplicate(s, &id, None) {
                    Ok(_) => s.toast_now(aiden_ui::toast::ToastKind::Success, "Chat cloned", None),
                    Err(err) => s.toast_error_now(&err, None),
                }
            }
        })
        .enabled_when(|s| {
            open_chat(s) && s.transcript.fork_busy_reason.is_none() && !crate::chat_copy_export::is_clone_blocked(s)
        }),
        CommandHandler::new(CommandId::ChatExport, |s: &mut App, tx| {
            crate::chat_copy_export::export_open_chat(s, tx);
        })
        .enabled_when(|s| open_chat(s) && !s.open_chat_busy() && !s.chat_copy_export.export_active),
        CommandHandler::new(CommandId::ChatFork, |s: &mut App, tx| {
            crate::chat_copy_export::open_fork_picker(s, tx);
        })
        .enabled_when(|s| {
            open_chat(s)
                && s.transcript.fork_busy_reason.is_none()
                && crate::chat_copy_export::has_completed_fork_turn(s)
        }),
        CommandHandler::new(CommandId::ChatMoveToWorkspace, |s: &mut App, tx| {
            if let Some(id) = s.open_chat_id().map(str::to_owned) {
                crate::attach_workspace::open(s, &id, tx);
            }
        })
        .enabled_when(|s| s.open_chat_id().is_some_and(|id| crate::attach_workspace::can_move(s, id))),
        CommandHandler::new(CommandId::ChatCopyLatest, |s: &mut App, tx| {
            if let Some(id) = s.open_chat_id().map(str::to_owned) {
                crate::chat_copy_export::copy_latest_response(s, &id, tx);
            }
        })
        .enabled_when(|s| {
            open_chat(s)
                && s.transcript
                    .messages
                    .iter()
                    .rev()
                    .any(|m| m.role == aiden_protocol::ChatRole::Assistant && !m.content.trim().is_empty())
        }),
        CommandHandler::new(CommandId::ChatCopyLink, |s: &mut App, tx| {
            crate::chat_copy_export::copy_open_chat_link(s, tx);
        })
        .enabled_when(|s| crate::chat_copy_export::copyable_open_chat_link(s).is_some()),
        CommandHandler::new(CommandId::ChatDelete, |s: &mut App, tx| {
            if let Some(id) = s.open_chat_id().map(str::to_owned) {
                let title = s.top.title.clone();
                aiden_shell::dialogs::open_delete(s, vec![(id, title)], None, None, tx);
            }
        })
        .enabled_when(|s| {
            open_chat(s)
                && s.open_chat_id().is_none_or(|id| s.foundation_models_ui.renaming_chat_id.as_deref() != Some(id))
        }),
        CommandHandler::new(CommandId::ShortcutsShow, |s: &mut App, tx| {
            s.open_shortcuts_dialog(tx);
        }),
        CommandHandler::new(CommandId::ModelChange, |s: &mut App, tx| {
            crate::command_palette::open(s, crate::command_palette::PaletteMode::Models, tx);
        }),
        CommandHandler::new(CommandId::CommandPaletteToggle, |s: &mut App, tx| {
            if s.command_palette.is_some() {
                crate::command_palette::close(s, tx);
            } else {
                crate::command_palette::open(s, crate::command_palette::PaletteMode::Root, tx);
            }
        }),
        CommandHandler::new(CommandId::ChatSearch, |s: &mut App, tx| {
            crate::command_palette::open(s, crate::command_palette::PaletteMode::Chats, tx);
        }),
        CommandHandler::new(CommandId::ProviderManage, |s: &mut App, tx| {
            crate::command_palette::open(s, crate::command_palette::PaletteMode::Providers, tx);
        }),
        CommandHandler::new(CommandId::SettingsSearch, |s: &mut App, tx| {
            crate::command_palette::open(s, crate::command_palette::PaletteMode::Settings, tx);
        }),
        CommandHandler::new(CommandId::WorkspaceOpenFolder, |_s: &mut App, tx| {
            aiden_shell::sidebar::open_folder_as_workspace::<App>(tx);
        }),
        CommandHandler::new(CommandId::WorkspaceOpenPreferredEditor, |s: &mut App, tx| {
            aiden_shell::host::ChatTopBarHost::open_preferred_editor(s, tx);
        })
        .enabled_when(|s| aiden_shell::host::ChatTopBarHost::top_bar_editors(s).ready()),
        CommandHandler::new(CommandId::WorkspaceSettings, |s: &mut App, _tx| {
            if let Some(ws_id) = s.top_bar_workspace_entry().map(|w| w.id.clone()) {
                s.open_workspace_settings_for(&ws_id, None);
            }
        })
        .enabled_when(|s| {
            s.top_bar_workspace_entry().is_some_and(|w| {
                aiden_feature_settings::workspace_settings::workspace_has_own_settings(
                    w.folder_path.as_deref(),
                    w.no_workspace,
                )
            })
        }),
        CommandHandler::new(CommandId::EnvironmentToggle, |s: &mut App, tx| {
            // A Bot's chat has its own panel, and the other Bot pages have none.
            if crate::bots::side_panel::chat_open(s) {
                return crate::bots::side_panel::toggle(s, tx);
            }
            if !in_settings(s) && !on_bots_page(s) && panels_free(s) {
                s.toggle_environment_panel(tx);
            }
        })
        .enabled_when(|s| !in_settings(s)),
        // The header leaves Terminal out while it can't open, so the shortcut says why.
        CommandHandler::new(CommandId::TerminalToggle, |s: &mut App, tx| {
            match crate::terminal::unavailable_reason(s) {
                Some(reason) if !s.terminal.is_open() => aiden_kernel::AppFeedback::toast(s, reason, None),
                _ => crate::terminal::toggle(s, tx),
            }
        })
        .enabled_when(on_chat_page),
        CommandHandler::new(CommandId::QuickViewToggle, |s: &mut App, tx| {
            // Quick View is not shown beside a Bot, where toggling it would change hidden state.
            if !on_bots_page(s) && panels_free(s) {
                s.toggle_quick_view(tx);
            }
        })
        .enabled_when(|s| !in_settings(s)),
        CommandHandler::new(CommandId::SubagentsToggleTray, |s: &mut App, tx| {
            s.toggle_subagents_tray(tx);
        })
        .enabled_when(|s| s.subagents_enabled() && !matches!(s.route(), Route::Settings { .. })),
        CommandHandler::new(CommandId::AssistantOpen, |s: &mut App, tx| {
            crate::live::trigger_from_shortcut(s, tx);
        })
        .enabled_when(crate::live::app_control::live_offered),
        CommandHandler::new(CommandId::DesignToggle, |s: &mut App, _| {
            s.toggle_open_chat_design_mode(
                aiden_feature_design_mode::app_chrome::design_mode::DesignModeSource::Shortcut,
            );
        })
        .enabled_when(|s| {
            s.design_mode_enabled()
                && !matches!(s.route(), Route::Settings { .. })
                && s.open_chat_id().is_some_and(|cid| s.design_pane.mode_store.available(Some(cid)))
        }),
        CommandHandler::new(CommandId::DesignExpand, crate::design::layout::toggle_expanded).enabled_when(|s| {
            crate::design::layout::expanded(s).is_some() && !matches!(s.route(), Route::Settings { .. })
        }),
        CommandHandler::new(CommandId::DesignCanvasFind, |s: &mut App, tx| {
            s.design_pane.shell.open_find(Some(tx));
        })
        .enabled_when(|s| {
            s.design_live_enabled() && s.is_open_chat_design_mode_on() && !matches!(s.route(), Route::Settings { .. })
        }),
        CommandHandler::new(CommandId::ImagesOpen, |s: &mut App, _| {
            s.go_to(Route::parse("/images"));
        })
        .enabled_when(App::create_images_enabled),
    ];
    out.extend(jumps![
        ChatJump1 => 1, ChatJump2 => 2, ChatJump3 => 3, ChatJump4 => 4, ChatJump5 => 5,
        ChatJump6 => 6, ChatJump7 => 7, ChatJump8 => 8, ChatJump9 => 9,
    ]);
    out.extend(slash_commands![
        ChatCompact => "compact", ChatDetails => "session", WorkspaceAccess => "access",
    ]);
    out.extend(conversation::handlers());
    out.extend(pages::handlers());
    out.extend(tools::handlers());
    out
}

/// Commands that may coalesce across held-key auto-repeats via [`crate::navigation_queue`].
pub fn allows_held_repeat(id: CommandId) -> bool {
    matches!(id, CommandId::ChatPrevious | CommandId::ChatNext | CommandId::NavigateBack | CommandId::NavigateForward)
}

/// Whether `id` is claimed by the Aiden shell when keyboard focus is inside the embedded browser
/// viewport (`BROWSER_VIEWPORT_SLOT_KEY`). Web-page shortcuts (`⌘F`, `⌘[`, `⌘]`, etc.) stay
/// with the page; shell/app navigation and palette shortcuts remain claimed.
#[must_use]
pub const fn claims_from_browser(id: CommandId) -> bool {
    matches!(
        id,
        CommandId::CommandPaletteToggle
            | CommandId::SidebarToggle
            | CommandId::EnvironmentToggle
            | CommandId::QuickViewToggle
            | CommandId::TerminalToggle
            | CommandId::SettingsOpen
            | CommandId::ScheduledOpen
            | CommandId::ImagesOpen
            | CommandId::ChatNew
            | CommandId::ChatNewIn
            | CommandId::ChatPrevious
            | CommandId::ChatNext
            | CommandId::ChatJump1
            | CommandId::ChatJump2
            | CommandId::ChatJump3
            | CommandId::ChatJump4
            | CommandId::ChatJump5
            | CommandId::ChatJump6
            | CommandId::ChatJump7
            | CommandId::ChatJump8
            | CommandId::ChatJump9
            | CommandId::FocusSidebar
            | CommandId::FocusChat
            | CommandId::ShortcutsShow
            | CommandId::ModelChange
            | CommandId::ChatSearch
            | CommandId::ProviderManage
            | CommandId::SettingsSearch
            | CommandId::AssistantOpen
            | CommandId::SubagentsToggleTray
            | CommandId::BotsOpen
            | CommandId::BotsSearch
            | CommandId::BotsBubble
            | CommandId::ProfileOpen
            | CommandId::FocusPanel
            | CommandId::ToolsReview
            | CommandId::ToolsFiles
            | CommandId::ToolsBrowser
            | CommandId::ToolsDevices
            | CommandId::ToolsContext
            | CommandId::ToolsSubagents
            | CommandId::ToolsArtifacts
    )
}

/// Commands without a handler here: the Agent slider registers its own
/// (`providers::register_slider_commands`), dictation types into the app in front, so only its
/// system-wide key starts it (`menu.rs`), and each message box reads the three composer keys itself
/// (`aiden_kernel::composer_keys`; command-system-core.ts passes over the composer scope too).
const HANDLED_ELSEWHERE: [CommandId; 6] = [
    CommandId::AgentSliderPrevious,
    CommandId::AgentSliderNext,
    CommandId::DictationToggle,
    CommandId::ComposerSubmit,
    CommandId::ComposerNewline,
    CommandId::ComposerSubmitAlternate,
];

/// Checks `handlers` for a command registered twice, or one that nothing handles.
pub fn validate_handlers(handlers: &[CommandHandler<App>]) -> Result<(), Vec<String>> {
    use std::collections::HashSet;
    let mut seen = HashSet::with_capacity(handlers.len());
    let mut errors = Vec::new();
    for handler in handlers {
        if !seen.insert(handler.id) {
            errors.push(format!("duplicate command registration: {:?}", handler.id));
        }
    }
    for def in &aiden_keymap::commands::COMMANDS {
        if !seen.contains(&def.id) && !HANDLED_ELSEWHERE.contains(&def.id) {
            errors.push(format!("missing desktop command handler for {:?}", def.id));
        }
    }
    if errors.is_empty() { Ok(()) } else { Err(errors) }
}

/// Startup invariant check for the desktop command registry.
pub fn validate() -> Result<(), Vec<String>> {
    validate_handlers(&handlers())
}

/// The assembled kernel: the desktop features (`crate::kernel_features`) and every command.
pub fn kernel() -> Kernel<App> {
    let table = handlers();
    if let Err(errors) = validate_handlers(&table) {
        for err in &errors {
            eprintln!("aiden: command registry validation error: {err}");
        }
        debug_assert!(errors.is_empty(), "command registry validation failed: {errors:?}");
    }
    let built = crate::kernel_features::builder().and_then(|mut builder| {
        for handler in table {
            builder.add_command(handler).ok();
        }
        builder.build()
    });
    if let Err(error) = &built {
        eprintln!("aiden: kernel features did not register: {error}");
        debug_assert!(false, "kernel features did not register: {error}");
    }
    let Ok(kernel) = built else {
        // An empty table never fails `resolve`; return an empty kernel without panicking.
        let mut fallback: KernelBuilder<App> = Kernel::builder(CommandSurface::full());
        loop {
            if let Ok(k) = fallback.build() {
                return k;
            }
            fallback = Kernel::builder(CommandSurface::full());
        }
    };
    kernel
}

/// Runs `id` if it is available and enabled; true when it ran.
pub fn run(s: &mut App, id: CommandId, tx: &mut Tx) -> bool {
    s.dispatch_command(id, tx)
}

/// The command the key runs, if any, given what has focus.
pub fn command_for_key(s: &App, ev: &KeyEvent, tx: &Tx) -> Option<CommandId> {
    let dom = aiden_kernel::rune_input::from_tx(ev, tx, s.env.platform);
    let editable = is_typing(s, tx);
    let terminal = tx.focus_within(crate::terminal::TERMINAL_DRAWER_KEY);
    let browser_viewport = tx.focus_within(aiden_feature_browser::BROWSER_VIEWPORT_SLOT_KEY);
    let flags = DispatchFlags {
        editable,
        terminal,
        file_editor: tx.focus_within(crate::environment_ui::FILE_EDITOR_KEY),
        modal: s.modal_open(),
        repeat: dom.repeat,
        ..DispatchFlags::default()
    };
    let platform = KeyboardPlatform::from_host(s.env.platform);
    let resolved = resolve_command_for_key_event(&dom.event, s.bindings(), &flags, platform).or_else(|| {
        if !dom.repeat {
            return None;
        }
        let non_repeat = DispatchFlags { repeat: false, ..flags };
        resolve_command_for_key_event(&dom.event, s.bindings(), &non_repeat, platform)
            .filter(|id| allows_held_repeat(*id))
    })?;
    if browser_viewport && !claims_from_browser(resolved) {
        return None;
    }
    Some(resolved)
}

/// The v0.1 window's text fields, by the key of the focused input: a command that is not
/// allowed while typing (`allowInEditable: false`) never fires from them (`isEditableTarget`).
pub fn text_field_keys() -> Vec<String> {
    vec![
        aiden_feature_composer::COMPOSER_INPUT_KEY.to_owned(),
        aiden_shell::sidebar::SEARCH_KEY.to_owned(),
        aiden_shell::dialogs::RENAME_INPUT.to_owned(),
        // `SearchField` keys its input `<key>-input`.
        format!("{}-input", aiden_feature_settings::shell::SEARCH_KEY),
        format!("{}-input", aiden_feature_settings::shortcuts::SEARCH_KEY),
        // The workspace picker's search (`picker.rs`, private to the composer).
        "workspace-search".to_owned(),
        aiden_feature_onboarding::view::NAME_KEY.to_owned(),
        aiden_feature_providers::dialogs::KEY_INPUT.to_owned(),
        "shortcuts-dialog-search-input".to_owned(),
    ]
}

/// Whether the focused element (its key path) is a text field. Besides the fields above,
/// inputs keyed `…-input` (field components) and `…-filter` (list filters) are text fields.
pub fn is_text_field(focused: Option<&str>) -> bool {
    let Some(focused) = focused else { return false };
    let leaf = focused.rsplit('/').next().unwrap_or(focused);
    text_field_keys().iter().any(|key| leaf == key) || leaf.ends_with("-input") || leaf.ends_with("-filter")
}

/// Whether a person is typing: in one of the window's fields, or in the words of a canvas item.
/// (Rune names no focused key for a field whose words hold a link, so the canvas is asked by path.)
pub fn is_typing(s: &App, tx: &Tx) -> bool {
    is_text_field(tx.focused()) || s.design_pane.shell.typing_in_item(tx)
}

/// F6 and ⇧F6 from a surface mounted beside the chat shell (the Environment panel, a floating
/// viewer); the shell hears its own.
pub fn area_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    matches!(s.route(), Route::Home | Route::Chat { .. })
        && !s.modal_open()
        && aiden_shell::split::area_key_beside_shell(s, ev, tx)
}

/// Runs the command a key press names. True when one ran.
pub fn dispatch_key(s: &mut App, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if ev.key == rune::Key::Escape {
        let had_nav = crate::navigation_queue::handle_escape(s);
        if had_nav && !s.modal_open() {
            return true;
        }
    }
    // ⌘B in a note is bold, not the sidebar: the note's field hears its marks first.
    if s.is_open_chat_design_mode_on() && s.design_pane.shell.format_key(ev, tx) {
        return true;
    }
    if s.is_open_chat_design_mode_on()
        && aiden_feature_design_mode::canvas_shell::design_canvas_view::handle_design_canvas_global_key(s, ev, tx)
    {
        return true;
    }
    if let Some(id) = command_for_key(s, ev, tx) {
        return run(s, id, tx);
    }
    let dom = aiden_kernel::rune_input::from_tx(ev, tx, s.env.platform);
    let editable = is_typing(s, tx);
    // ⌥S keeps the measurement on screen (`DesignInspect`'s window keydown). On a Mac the key's
    // own character is another letter, so the physical key counts.
    if s.is_open_chat_design_mode_on()
        && dom.event.alt_key
        && let Some(code) = dom.event.code.as_deref()
    {
        let input = aiden_feature_design_mode::inspect::WindowKeyInput {
            editable_target: editable,
            ctrl: dom.event.ctrl_key,
            meta: dom.event.meta_key,
            shift: dom.event.shift_key,
            alt: true,
            repeat: dom.repeat,
            composing: false,
        };
        if s.design_pane.shell.on_window_keydown(code, input) {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_v0_1_text_field_counts_as_editable() {
        for key in text_field_keys() {
            assert!(is_text_field(Some(&key)), "{key}");
            assert!(is_text_field(Some(&format!("app/chat/{key}"))), "{key} in a container");
        }
        assert!(is_text_field(Some("agent-model-list-filter")));
        assert!(!is_text_field(None));
        assert!(!is_text_field(Some("composer-model-trigger")));
        assert!(!is_text_field(Some("sidebar-search-field")));
    }

    #[test]
    fn startup_validate_passes_and_rejects_duplicate_registrations() {
        assert_eq!(validate(), Ok(()));
        let mut dup = handlers();
        dup.push(CommandHandler::new(CommandId::ChatNext, |_s: &mut App, _| {}));
        let err = validate_handlers(&dup).unwrap_err();
        assert!(err.iter().any(|m| m.contains("duplicate") && m.contains("ChatNext")), "{err:?}");
    }

    #[test]
    fn browser_focus_claims_shell_shortcuts_and_leaves_page_shortcuts_to_browser() {
        assert!(claims_from_browser(CommandId::CommandPaletteToggle));
        assert!(claims_from_browser(CommandId::SidebarToggle));
        assert!(claims_from_browser(CommandId::ChatNext));
        assert!(claims_from_browser(CommandId::ChatPrevious));
        assert!(claims_from_browser(CommandId::SettingsOpen));
        assert!(!claims_from_browser(CommandId::ChatFind));
        assert!(!claims_from_browser(CommandId::NavigateBack));
        assert!(!claims_from_browser(CommandId::NavigateForward));
        assert!(!claims_from_browser(CommandId::ChatDelete));
    }

    #[test]
    fn held_repeat_policy_allows_only_chat_and_history_navigation() {
        assert!(allows_held_repeat(CommandId::ChatPrevious));
        assert!(allows_held_repeat(CommandId::ChatNext));
        assert!(allows_held_repeat(CommandId::NavigateBack));
        assert!(allows_held_repeat(CommandId::NavigateForward));
        assert!(!allows_held_repeat(CommandId::ChatNew));
        assert!(!allows_held_repeat(CommandId::ChatDelete));
        assert!(!allows_held_repeat(CommandId::CommandPaletteToggle));
    }
}
