//! The Bot panel's header (`renderer/main/bots/bot-panel-header.tsx`): the Bot's look, name and
//! three views on Activity, Library and Settings, and a back bar on every focused view.

use aiden_ui::ShapeExt as _;
use std::rc::Rc;

use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant, control_shadows};
use aiden_ui::live_guard::live_guard_you;
use aiden_ui::{FocusExt, Pal, Type};
use rune::{Align, El, InputBudget, Key, TextEdit, Tx, col, edit_access, el, row, text, text_input};

use crate::bot_panel::{BOT_PANEL_PRIMARY_TABS, BotPanelTab, LIBRARY_SEARCH_BUTTON_KEY};

/// The back button of a focused view.
pub const BACK_KEY: &str = "bot-panel-back";
pub const CLOSE_KEY: &str = "bot-panel-close";
/// The Bot's name as a button, and the field it turns into.
pub const NAME_KEY: &str = "bot-panel-name";
pub const NAME_INPUT_KEY: &str = "bot-panel-name-input";

/// The key of one of the three view tabs.
pub fn tab_key(tab: BotPanelTab) -> String {
    format!("bot-panel-{}-tab", tab.as_str())
}

/// What the person asks for in the header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BotPanelHeaderAction {
    Close,
    /// Leaves a focused view for the last of the three views.
    Back,
    ToggleLibrarySearch,
    SelectTab(BotPanelTab),
    StartRename,
    /// The name field changed.
    EditName,
    /// Enter, or the field lost focus. `refocus` puts focus back on the name.
    CommitRename {
        refocus: bool,
    },
    CancelRename,
}

/// Runs a header action; `Tx` moves focus with it.
pub type BotPanelHeaderCallback<S> = Rc<dyn Fn(&mut S, &mut Tx, BotPanelHeaderAction)>;

/// The name field in the header.
#[derive(Default)]
pub struct BotPanelRename {
    pub editing: bool,
    pub edit: TextEdit,
}

impl BotPanelRename {
    pub fn start(&mut self, name: &str) {
        self.edit = TextEdit::new(name);
        self.editing = true;
    }

    /// Ends the edit and gives the name to save: none when nothing was being edited, the field is
    /// empty or the name is the one already saved.
    pub fn commit(&mut self, saved: &str) -> Option<String> {
        let editing = std::mem::take(&mut self.editing);
        let name = self.edit.text.trim();
        (editing && !name.is_empty() && name != saved).then(|| name.to_owned())
    }

    /// Ends the edit without a change: Escape, another Bot, a focused view, or a closed panel.
    pub fn cancel(&mut self) {
        self.editing = false;
    }
}

/// The name shown and whether Settings has it cleared (`shownName`, `settingsNameCleared`).
/// `draft` is Settings' unsaved name while Settings is open.
pub fn shown_bot_name(saved: Option<&str>, draft: Option<&str>) -> (String, bool) {
    match draft.map(str::trim) {
        Some("") => ("Unnamed Bot".to_owned(), true),
        Some(draft) => (draft.to_owned(), false),
        None => (saved.filter(|name| !name.is_empty()).unwrap_or("Bot").to_owned(), false),
    }
}

/// Which header shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BotPanelHeaderView<'a> {
    /// The look, the name and the three views.
    Hero(BotPanelTab),
    /// A back bar with this title.
    SubView(&'a str),
}

/// `BotPanelHeaderProps`.
pub struct BotPanelHeaderProps<'a, S> {
    pub view: BotPanelHeaderView<'a>,
    /// None until the Bot is read.
    pub bot_name: Option<&'a str>,
    /// Settings' unsaved name, while Settings is open.
    pub settings_name: Option<&'a str>,
    /// The avatar button with its look popover.
    pub look: El,
    /// The longest name a Bot takes (`BOT_LIMITS.nameChars`).
    pub name_limit: usize,
    pub rename: &'a BotPanelRename,
    pub access: fn(&mut S) -> &mut BotPanelRename,
    /// The Library search box is open over the list.
    pub search_pressed: bool,
    /// The panel toggle's shortcut, as this computer writes it.
    pub shortcut: Option<String>,
    /// Room for the window's own buttons at the trailing edge.
    pub trailing_clearance: f32,
}

fn close_button<S: 'static>(
    props: &BotPanelHeaderProps<'_, S>,
    on_action: &BotPanelHeaderCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let close = on_action.clone();
    let help = props
        .shortcut
        .as_deref()
        .map_or_else(|| "Close panel".to_owned(), |shortcut| format!("Close panel ({shortcut})"));
    Button::new(CLOSE_KEY, "")
        .aria_label("Close Bot panel")
        .size(Size::Small)
        .variant(Variant::Bar)
        .icon(&lucide::X)
        .icon_only()
        .on_press(move |s: &mut S, tx| close(s, tx, BotPanelHeaderAction::Close))
        .build(p, t)
        .help(help)
        .no_window_drag()
}

/// `BotPanelHeader`.
pub fn bot_panel_header<S: 'static>(
    props: BotPanelHeaderProps<'_, S>,
    on_action: BotPanelHeaderCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let trailing = if props.trailing_clearance > 0.0 { props.trailing_clearance + 8.0 } else { 12.0 };
    match props.view {
        BotPanelHeaderView::SubView(title) => sub_view_header(title, trailing, &props, &on_action, p, t),
        BotPanelHeaderView::Hero(tab) => hero_header(tab, trailing, props, &on_action, p, t),
    }
}

fn sub_view_header<S: 'static>(
    title: &str,
    trailing: f32,
    props: &BotPanelHeaderProps<'_, S>,
    on_action: &BotPanelHeaderCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let back = on_action.clone();
    let side = || row().grow(1.0).w(0.0).min_w(0.0).items_center();
    row()
        .key("bot-panel-header")
        .window_drag()
        .w_full()
        .h(52.0)
        .items_center()
        .gap(8.0)
        .pl(12.0)
        .pr(trailing)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(
            side().child(
                Button::new(BACK_KEY, props.bot_name.unwrap_or("Back"))
                    .aria_label(format!("Back to {}", props.bot_name.unwrap_or("Activity")))
                    .size(Size::Small)
                    .variant(Variant::Bar)
                    .icon(&lucide::CHEVRON_LEFT)
                    .tint(p.text2)
                    .hover_tint(p.text)
                    .on_press(move |s: &mut S, tx| back(s, tx, BotPanelHeaderAction::Back))
                    .build(p, t)
                    .max_w(180.0)
                    .no_window_drag(),
            ),
        )
        .child(text(title.to_owned()).key("bot-panel-title").role("heading").level(2).font(t.strong).color(p.text))
        .child(side().justify_end().child(close_button(props, on_action, p, t)))
}

fn hero_header<S: 'static>(
    tab: BotPanelTab,
    trailing: f32,
    props: BotPanelHeaderProps<'_, S>,
    on_action: &BotPanelHeaderCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    let mut bar = row().w_full().items_center().justify_between().pl(12.0).pr(trailing);
    bar = bar.child(if tab == BotPanelTab::Files {
        let search = on_action.clone();
        Button::new(LIBRARY_SEARCH_BUTTON_KEY, "")
            .aria_label("Search library")
            .size(Size::Small)
            .variant(Variant::Bar)
            .icon(&lucide::SEARCH)
            .icon_only()
            .pressed(props.search_pressed)
            .on_press(move |s: &mut S, tx| search(s, tx, BotPanelHeaderAction::ToggleLibrarySearch))
            .build(p, t)
            .help("Search library")
            .no_window_drag()
    } else {
        el().w(28.0)
    });
    bar = bar.child(close_button(&props, on_action, p, t));

    let mut hero = col().key("bot-panel-hero").w_full().items_center().px(20.0).mt(4.0).no_window_drag();
    if props.bot_name.is_some() {
        let name = row().w_full().max_w(256.0).justify_center().mt(10.0).child(name_control(&props, on_action, p, t));
        // Aiden Live never changes how a Bot looks or what it is called.
        hero = hero.child(live_guard_you(col().w_full().items_center().child(props.look).child(name)));
    }
    col()
        .key("bot-panel-header")
        .window_drag()
        .w_full()
        .pt(10.0)
        .pb(12.0)
        .child(bar)
        .child(hero.child(tablist(tab, on_action, p, t)))
}

fn name_control<S: 'static>(
    props: &BotPanelHeaderProps<'_, S>,
    on_action: &BotPanelHeaderCallback<S>,
    p: &Pal,
    t: &Type,
) -> El {
    if props.rename.editing {
        let access = props.access;
        let (keys, edited, blurred) = (on_action.clone(), on_action.clone(), on_action.clone());
        let field = text_input(&props.rename.edit, t.button)
            .key(NAME_INPUT_KEY)
            .role("textbox")
            .label("Name")
            .single_line()
            // `maxLength` counts UTF-16 units.
            .input_budget(InputBudget::utf16_user(props.name_limit))
            .no_focus_ring()
            .align(Align::Center)
            .caret(p.text, p.list_selection)
            .color(p.text)
            .grow(1.0)
            .min_w(0.0)
            .on_edit(edit_access(move |s: &mut S| &mut access(s).edit))
            .on_input_change(move |s: &mut S, tx| edited(s, tx, BotPanelHeaderAction::EditName))
            .on_focus_change(move |s: &mut S, on, tx| {
                if !on {
                    blurred(s, tx, BotPanelHeaderAction::CommitRename { refocus: false });
                }
            })
            .on_key_preview(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| match ev.key {
                Key::Enter => {
                    keys(s, tx, BotPanelHeaderAction::CommitRename { refocus: true });
                    true
                }
                // Closes the edit only, never the panel.
                Key::Escape => {
                    keys(s, tx, BotPanelHeaderAction::CancelRename);
                    true
                }
                _ => false,
            });
        return row()
            .w_full()
            .items_center()
            .h(32.0)
            .px(12.0)
            .radius(RADII.control)
            .border(1.0, p.border_field)
            .fill(p.control)
            .focus_within_flat()
            .child(field);
    }
    let (shown, cleared) = shown_bot_name(props.bot_name, props.settings_name);
    let start = on_action.clone();
    el().key(NAME_KEY)
        .role("button")
        .label(if cleared { "Rename Bot".to_owned() } else { format!("Rename {shown}") })
        .help("Rename")
        .focusable(true)
        .max_w(256.0)
        .min_w(0.0)
        .px(10.0)
        .py(2.0)
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_default(p)
        .child(text(shown).font(t.button).color(if cleared { p.text3 } else { p.text }).truncate().min_w(0.0))
        .on_press(move |s: &mut S, tx: &mut Tx| start(s, tx, BotPanelHeaderAction::StartRename))
        .press_on_return()
}

fn tablist<S: 'static>(tab: BotPanelTab, on_action: &BotPanelHeaderCallback<S>, p: &Pal, t: &Type) -> El {
    // `font: inherit` on `<button>` (`styles.css:673`): its own `text-small` does nothing.
    let font = t.button;
    let mut list = row()
        .key("bot-panel-tablist")
        .role("tablist")
        .label("Bot panel views")
        .mt(12.0)
        .items_center()
        .justify_center()
        .gap(4.0)
        .focus_group();
    let last = BOT_PANEL_PRIMARY_TABS.len() - 1;
    for (index, (entry, label)) in BOT_PANEL_PRIMARY_TABS.into_iter().enumerate() {
        let selected = tab == entry;
        let (press, keys) = (on_action.clone(), on_action.clone());
        let mut button = el()
            .key(tab_key(entry))
            .role("tab")
            .label(label)
            .focusable(true)
            .tab_index(if selected { 0 } else { -1 })
            .focus_selected(selected)
            .px(12.0)
            .py(4.0)
            .button_shape()
            .focus_default(p)
            .child(text(label).font(font).color(if selected { p.text } else { p.text2 }).group_color(p.text))
            .on_press(move |s: &mut S, tx: &mut Tx| press(s, tx, BotPanelHeaderAction::SelectTab(entry)))
            .on_key(move |s: &mut S, ev: &rune::KeyEvent, tx: &mut Tx| {
                let next = match ev.key {
                    Key::Left => index.checked_sub(1).unwrap_or(last),
                    Key::Right if index == last => 0,
                    Key::Right => index + 1,
                    Key::Home => 0,
                    Key::End => last,
                    _ => return false,
                };
                keys(s, tx, BotPanelHeaderAction::SelectTab(BOT_PANEL_PRIMARY_TABS[next].0));
                true
            });
        button = if selected {
            control_shadows(p).into_iter().fold(button.fill(p.control), El::box_shadow)
        } else {
            button.hover_fill(p.list_hover).hover_group_pointer()
        };
        list = list.child(button);
    }
    list
}
