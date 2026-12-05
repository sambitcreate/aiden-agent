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
        .role("group")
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
        .child(text(chip.name.clone()).font(look.t.small).color(p.text2).truncate().min_w(0.0));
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
    let title = if data.persisted {
        Button::<H>::new(TITLE_KEY, data.title.clone())
            .variant(Variant::Bar)
            .size(Size::Small)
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
    row()
        .key(TOP_BAR_KEY)
        .role("banner")
        .w_full()
        .min_h(HEADER_BAND)
        .items_center()
        .gap(12.0)
        .pl(inset.unwrap_or(16.0))
        .pr(16.0)
        .frame_motion(look.m.sidebar())
        .window_drag()
        .child(middle)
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
    Some(shell_menu(h, TITLE_MENU, TITLE_KEY, title_menu_entries(), None, select, look))
}
