//! The chat's top bar (TS `chat-top-bar.tsx`, `ui.tsx` header): a 52 pt drag band with the
//! chat title as a menu trigger (Rename… and Copy title; Duplicate chat waits for its
//! milestone) and the workspace chip beside it, padded clear of the leading cluster while the
//! sidebar is collapsed. In v0.1 the chip is display only (its status line is its help text),
//! and the workspace tool buttons stay hidden.

use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{MenuEntry, MenuItem};
use rune::{Cx, El, Tx, el, icon, row, text};

use crate::host::{ChatTopBarHost, ChipData, OpenMenu, ShellHost};
use crate::look::{HEADER_BAND, Look};
use crate::menus::{MenuSelect, open_menu, shell_menu};

/// The header's key and its parts.
pub const TOP_BAR_KEY: &str = "chat-top-bar";
pub const TITLE_KEY: &str = "chat-title";
pub const TITLE_MENU: &str = "chat-title-menu";
pub const CHIP_KEY: &str = "workspace-chip";

/// The title menu's items, exactly: Rename… and Copy title.
pub fn title_menu_entries() -> Vec<MenuEntry> {
    vec![
        MenuEntry::Item(MenuItem::new("rename", "Rename…").icon(&lucide::PENCIL)),
        MenuEntry::Separator,
        MenuEntry::Item(MenuItem::new("copy-title", "Copy title")),
    ]
}

/// The workspace chip: display only, its status line as help and description.
pub fn workspace_chip(chip: &ChipData, look: &Look) -> El {
    let p = &look.p;
    let glyph = if chip.is_repo() {
        &lucide::FOLDER_GIT_2
    } else if chip.no_workspace {
        &lucide::MESSAGE_CIRCLE
    } else {
        &lucide::FOLDER
    };
    let mut c = row()
        .key(CHIP_KEY)
        // React's `Button` trigger: a button named `Workspace <name>` (its menu is v0.2).
        .role("button")
        .label(format!("Workspace {}", chip.name))
        .h(28.0)
        .min_w(0.0)
        .max_w(176.0)
        .items_center()
        .gap(4.0)
        .px(8.0)
        .radius(RADII.button)
        .fill(p.control.alpha(p.control.a * 0.5))
        .child(icon(glyph, 14.0).color(p.text2).a11y_hidden())
        .child(text(chip.name.clone()).font(look.t.strong_plain).color(p.text2).truncate().min_w(0.0));
    let help = match (&chip.folder_path, chip.status_line()) {
        (None, _) => format!("{} has no folder", chip.name),
        (Some(path), Some(status)) => format!("{path}\n{status}"),
        (Some(path), None) => path.clone(),
    };
    if let Some(status) = chip.status_line() {
        c = c.description(status);
    }
    c.help(help)
}

/// The header. `inset` is the left padding while the sidebar is collapsed.
pub fn chat_top_bar<H: ShellHost>(h: &H, inset: Option<f32>, look: &Look) -> El {
    let data = h.top_bar();
    let p = &look.p;
    let open = h.ui().menu_open(&OpenMenu::Title);
    // The generated-title reveal plays in the chat's sidebar row, not here (TS
    // `GeneratedTitleReveal` lives in `chat-sidebar.tsx`): the header shows the new title whole.
    let title = if data.persisted {
        Button::<H>::new(TITLE_KEY, data.title.clone())
            .variant(Variant::Bar)
            .size(Size::Small)
            // React's trigger: `px-1.5 gap-1 text-strong`.
            .padding(6.0)
            .gap(4.0)
            .expanded(open)
            .on_press(|s: &mut H, tx| {
                let keyboard = tx.focus_visible();
                open_menu(s, OpenMenu::Title, TITLE_MENU, Some("rename"), keyboard, tx);
            })
            .build(p, &look.t)
            .has_popup(rune::HasPopup::Menu)
            .help(data.title.clone())
            .min_w(0.0)
            .child(icon(&lucide::CHEVRON_DOWN, 14.0).color(p.text3).a11y_hidden())
    } else {
        text(data.title.clone()).key(TITLE_KEY).font(look.t.strong).color(p.text).truncate().help(data.title.clone())
    };
    let mut middle = row()
        .key(format!("{TOP_BAR_KEY}-title"))
        .grow(1.0)
        .min_w(0.0)
        .items_center()
        .gap(8.0)
        .child(el().role("heading").level(1).label(data.title.clone()).min_w(0.0).child(title));
    if let Some(chip) = &data.workspace {
        middle = middle.child(workspace_chip(chip, look));
    }
    let mut bar = row()
        .key(TOP_BAR_KEY)
        .role("banner")
        .w_full()
        .min_h(HEADER_BAND)
        .items_center()
        .gap(12.0)
        // `px-4` plus the header's `gap-3` before the title container (the leading slot is
        // empty: the toggle cluster is portaled to the window's corner).
        .pl(inset.unwrap_or(16.0) + 12.0)
        .pr(16.0)
        .frame_motion(look.m.sidebar())
        .window_drag()
        .child(middle);
    // The `Open` control rides after the title, with its own divider; absent (divider and all)
    // until there is a folder and an editor to open it in.
    let editors = h.top_bar_editors();
    if let Some(group) = crate::top_bar_presence::open_in_editor_with_motion::<H>(
        &editors,
        |s: &mut H, tx| ChatTopBarHost::open_preferred_editor(s, tx),
        |s: &mut H, tx| ChatTopBarHost::open_editor_menu(s, tx),
        &look.m,
        p,
        &look.t,
    ) {
        bar = bar.child(group);
    }
    bar
}

/// The title menu while open.
pub fn title_menu<H: ShellHost>(h: &H, _cx: &Cx<H>, look: &Look) -> Option<El> {
    if !h.ui().menu_open(&OpenMenu::Title) {
        return None;
    }
    let select: MenuSelect<H> = Rc::new(|s: &mut H, id: &str, tx: &mut Tx| match id {
        "rename" => {
            let data = s.top_bar().clone();
            let chat = data.chat_id.unwrap_or_default();
            crate::dialogs::open_rename(s, &chat, &data.title, true, Some(TITLE_KEY), tx);
        }
        "copy-title" => {
            ChatTopBarHost::copy_title(s, tx);
            tx.return_focus(TITLE_KEY, tx.focus_visible());
        }
        _ => {}
    });
    Some(shell_menu(h, TITLE_MENU, TITLE_KEY, &h.top_bar().title, title_menu_entries(), None, select, look))
}
