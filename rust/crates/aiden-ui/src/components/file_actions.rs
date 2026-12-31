//! The controls of a row that names a workspace file (`TrailRow` in `activity-feed.tsx`): the
//! file's name as a link, and the "Actions for …" menu at the row's end with Open file and
//! Show in Finder. The transcript's activity list and a helper's chat share them.

use std::ops::Range;
use std::rc::Rc;

use aiden_theme::generated::RADII;
use rune::{Align, El, HasPopup, Link, LinkPaint, OverlayTarget, Side, Tx, icon, row};

use crate::ShapeExt as _;
use crate::components::overlay::{MenuEntry, MenuHandlers, MenuItem, menu};
use crate::focus::FocusExt as _;
use crate::motion::Motion;
use crate::pal::Pal;
use crate::typo::Type;

/// Where a row's open menu draws. No window declares it, so it is the window's root layer.
const ROW_MENUS: OverlayTarget = OverlayTarget::new("file-row-menus");

/// What a person asked to do with a named file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileAction {
    /// Open it in Files.
    Open,
    /// Show it in its folder.
    Reveal,
}

/// Which file actions the owner of a list offers.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct FileActionsOffer {
    pub open: bool,
    pub reveal: bool,
    /// Names the reveal "Show in Finder".
    pub mac: bool,
}

impl FileActionsOffer {
    /// Whether a row can do anything with its file.
    #[must_use]
    pub fn any(self) -> bool {
        self.open || self.reveal
    }
}

/// The one open row menu of a list.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct FileMenuUi {
    /// Key of the row it belongs to.
    pub open: Option<String>,
    pub highlighted: Option<usize>,
}

impl FileMenuUi {
    /// Closes the menu of a row under `prefix`, whose row goes away.
    pub fn close_under(&mut self, prefix: &str) {
        if self.open.as_deref().is_some_and(|key| key.starts_with(prefix)) {
            *self = Self::default();
        }
    }
}

/// How a list's rows reach its owner.
pub struct FileActionHooks<S> {
    pub menu: fn(&mut S) -> &mut FileMenuUi,
    /// Runs an action on a workspace path.
    pub run: fn(&mut S, FileAction, &str, &mut Tx),
}

impl<S> Clone for FileActionHooks<S> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<S> Copy for FileActionHooks<S> {}

/// `line` (a text that holds a file's name at `name`) with the name as a button that opens `path`.
#[must_use]
pub fn file_name_link<S: 'static>(line: El, name: Range<usize>, path: &str, hooks: FileActionHooks<S>, p: &Pal) -> El {
    let lit = LinkPaint::new().color(p.text).underline(p.text);
    let link = Link::new(name, path.to_owned()).role("button").hover(lit).focused(lit.ring(p.focus_ring, 2.0));
    line.link(link)
        .link_menu(false)
        .on_link(move |s: &mut S, path: &str, tx: &mut Tx| (hooks.run)(s, FileAction::Open, path, tx))
}

/// The row `key` around `line`, with the "Actions for `path`" menu at its end: the button shows
/// while the pointer or the keys are on the row, and while its menu is open.
#[must_use]
#[allow(clippy::too_many_arguments, reason = "mirrors the React props one to one")]
pub fn file_row<S: 'static>(
    key: &str,
    line: El,
    path: &str,
    offer: FileActionsOffer,
    state: &FileMenuUi,
    hooks: FileActionHooks<S>,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let open = state.open.as_deref() == Some(key);
    let (trigger_key, menu_key) = (format!("{key}-actions"), format!("{key}-menu"));
    let label = format!("Actions for {path}");
    let (row_key, focus_menu) = (key.to_owned(), menu_key.clone());
    let trigger = row()
        .key(trigger_key.clone())
        .role("button")
        .label(label.clone())
        .focusable(true)
        .has_popup(HasPopup::Menu)
        .expanded(open)
        .mt(2.0)
        .padding(2.0)
        .radius(RADII.control)
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_offset(p, 1.0)
        .child(icon(&aiden_icons::lucide::ELLIPSIS, 14.0).color(p.text3).group_color(p.text2).a11y_hidden())
        .press_on_return()
        .on_press(move |s: &mut S, tx: &mut Tx| {
            let menu = (hooks.menu)(s);
            let was_open = menu.open.as_deref() == Some(row_key.as_str());
            *menu = FileMenuUi { open: (!was_open).then(|| row_key.clone()), highlighted: None };
            if !was_open {
                tx.focus(focus_menu.clone(), false);
            }
        });
    let trigger = if open { trigger } else { trigger.group_opacity(0.0, 1.0) };
    let mut out = row()
        .key(key.to_owned())
        .min_w(0.0)
        .items_start()
        .gap(4.0)
        .mx(-4.0)
        .px(4.0)
        .radius(RADII.control)
        .hover_group()
        .hover_fill(p.list_hover)
        .child(line.grow(1.0).min_w(0.0))
        .child(trigger);
    if open {
        let mut entries = Vec::new();
        if offer.open {
            entries.push(MenuEntry::item(MenuItem::new("open", "Open file").icon(&aiden_icons::lucide::FILE_TEXT)));
        }
        if offer.reveal {
            let label = if offer.mac { "Show in Finder" } else { "Show in folder" };
            entries.push(MenuEntry::item(MenuItem::new("reveal", label).icon(&aiden_icons::lucide::FOLDER_OPEN)));
        }
        let (path, returns_to) = (path.to_owned(), trigger_key.clone());
        let handlers = MenuHandlers {
            select: Rc::new(move |s: &mut S, picked: &str, tx: &mut Tx| {
                *(hooks.menu)(s) = FileMenuUi::default();
                tx.focus(returns_to.clone(), false);
                let action = if picked == "open" { FileAction::Open } else { FileAction::Reveal };
                (hooks.run)(s, action, &path, tx);
            }),
            highlight: Rc::new(move |s: &mut S, row| (hooks.menu)(s).highlighted = row),
            dismiss: Box::new(move |s: &mut S, _tx: &mut Tx| *(hooks.menu)(s) = FileMenuUi::default()),
        };
        // At the window's root: the lists scroll, and would cut the menu off at their edges.
        out = out.portal(
            ROW_MENUS,
            menu(&menu_key, &trigger_key, &entries, state.highlighted, handlers, m, p, t)
                .label(label)
                .w(192.0)
                .anchored(trigger_key, Side::Bottom, Align::End, 6.0),
        );
    }
    out
}
