//! The Browser tab without a page: opening, empty, and the start page with the addresses used
//! last and this computer's local servers (`BrowserEmptyState`, `.browser-empty`,
//! `.browser-start-page`).

use aiden_browser::types::BrowserState;
use aiden_icons::lucide;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::{Pal, ShapeExt as _, Type};
use rune::{Align, El, TextStyle, Tx, col, el, icon, row, text};

use crate::host::{BrowserHost, BrowserPanelCommand};

/// The widest line of an empty state's explanation (`max-width: 34ch`).
const EMPTY_MEASURE: f32 = 264.0;

/// The panel's 13 pt text at a 14 pt UI size (`calc(var(--ui-font-size) - 1px)`).
pub(crate) fn note_style(t: &Type) -> TextStyle {
    let size = t.ui_font_size - 1.0;
    let mut style = t.small.lh(size * 1.5);
    style.size = size;
    style
}

/// `.browser-empty`: the globe, a title and what to do, in the middle of the page area.
pub(crate) fn empty_page(title: &str, p: &Pal, t: &Type) -> El {
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .items_center()
        .justify_center()
        .padding(30.0)
        .gap(9.0)
        .child(icon(&lucide::GLOBE, 26.0).color(p.text3).mb(4.0).a11y_hidden())
        .child(text(title.to_owned()).font(t.strong).color(p.text))
}

/// One explanation under an empty page's title.
pub(crate) fn empty_note(note: impl Into<String>, p: &Pal, t: &Type) -> El {
    text(note.into()).font(note_style(t)).color(p.text2).wrap().align(Align::Center).max_w(EMPTY_MEASURE)
}

pub(crate) fn browser_empty_state<H: BrowserHost>(
    state: Option<&BrowserState>,
    bot: bool,
    agent_name: Option<&str>,
    reduced: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(st) = state else {
        return col()
            .w_full()
            .grow(1.0)
            .items_center()
            .justify_center()
            .padding(30.0)
            .child(text("Opening browser…").role("status").font(t.regular).color(p.text2));
    };
    if bot {
        let who = agent_name.unwrap_or("The Bot");
        let note = format!("{who} opens pages here, with its own sign-ins. You can also enter a URL above.");
        return empty_page("No page open", p, t).child(empty_note(note, p, t));
    }
    if st.history.is_empty() && st.servers.is_empty() {
        return empty_page("No page open", p, t).child(empty_note(
            "Enter a URL above, or run a dev server in your workspace. Local servers appear here automatically.",
            p,
            t,
        ));
    }
    let mut page = col().w_full().padding(24.0).gap(28.0);
    if !st.history.is_empty() {
        let rows = st.history.iter().take(10).map(|entry| {
            let title = if entry.title.is_empty() { &entry.url } else { &entry.title };
            let url = entry.url.clone();
            let remove =
                Button::<H>::new(format!("browser-hist-rm-{}", entry.url), format!("Remove {title} from history"))
                    .variant(Variant::Transparent)
                    .size(Size::Small)
                    .icon(&lucide::X)
                    .icon_only()
                    .reduced(reduced)
                    .on_press(move |h: &mut H, tx: &mut Tx| {
                        h.on_browser_command(BrowserPanelCommand::HistoryRemove { url: url.clone() }, tx);
                    })
                    .build(p, t);
            address_row::<H>(title, &entry.url, remove, p, t)
        });
        page = page.child(section("Recently used", &lucide::HISTORY, rows, p, t));
    }
    if !st.servers.is_empty() {
        let rows = st.servers.iter().map(|server| {
            let external = icon(&lucide::EXTERNAL_LINK, 16.0).color(p.text3).a11y_hidden();
            address_row::<H>(&server.label, &server.url, external, p, t)
        });
        page = page.child(section("Local servers", &lucide::RADIO_TOWER, rows, p, t));
    }
    col().key("browser-start-page").w_full().grow(1.0).min_h(0.0).scroll(rune::ScrollSpec::default()).child(page)
}

fn section(title: &str, glyph: &'static rune::Icon, rows: impl Iterator<Item = El>, p: &Pal, t: &Type) -> El {
    let mut heading = note_style(t);
    heading.weight = t.strong.weight;
    col()
        .w_full()
        .child(
            row()
                .items_center()
                .gap(7.0)
                .mb(9.0)
                .child(icon(glyph, 15.0).color(p.text2).a11y_hidden())
                .child(text(title.to_owned()).role("heading").level(3).font(heading).color(p.text2)),
        )
        .children(rows)
}

/// `.browser-recent-row`: an address to open, what stands at its end, and a rule under it.
fn address_row<H: BrowserHost>(title: &str, url: &str, end: El, p: &Pal, t: &Type) -> El {
    let open = url.to_owned();
    let address = col()
        .role("button")
        .label(title.to_owned())
        .focusable(true)
        .press_on_return()
        .grow(1.0)
        .min_w(0.0)
        .gap(3.0)
        .px(5.0)
        .py(11.0)
        .button_shape()
        .hover_fill(p.list_hover)
        .focus_fill(p.list_hover)
        .on_press(move |h: &mut H, tx: &mut Tx| {
            h.on_browser_command(BrowserPanelCommand::Create { url: Some(open.clone()), profile_id: None }, tx);
        })
        .child(text(title.to_owned()).font(t.button).color(p.text).truncate())
        .child(text(url.to_owned()).font(t.small).color(p.text3).truncate());
    col()
        .w_full()
        .child(row().w_full().items_center().gap(7.0).child(address).child(end))
        .child(el().w_full().h(1.0).fill(p.separator))
}
