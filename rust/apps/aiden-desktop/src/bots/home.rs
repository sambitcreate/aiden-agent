//! `/bots` with no Bot open (`BotsIndex` in `renderer/main/bots-view.tsx`). While there are Bots it
//! shows a placeholder until `maybe_auto_open_latest_bot` opens the last viewed or newest one; with
//! none it offers New bot and Templates.

use aiden_feature_bots::Look;
use aiden_feature_bots::bot_create_flow::{create_menu_control, open_create_dialog, open_templates_dialog};
use aiden_icons::lucide;
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::settings::Chrome;
use aiden_ui::components::shell::{edge_faded, scroll_area};
use aiden_ui::components::skeleton::page_skeleton;
use aiden_ui::components::text::empty_state;
use aiden_ui::pal::Tone;
use rune::{El, Tx, col, el, row, text};

use crate::app::App;

/// `max-w-3xl`.
const COLUMN_W: f32 = 768.0;

pub(super) fn view(s: &App, look: &Look) -> El {
    let ui = &s.bots_ui;
    let creating = ui.create_dialog_open || ui.create.create_open || ui.create.templates_open;
    let has_bots = ui.sidebar.bots_data.as_ref().is_some_and(|bots| !bots.is_empty());
    let page = col().key("bots-index-page").w_full().h_full().min_h(0.0);
    if has_bots && !creating {
        let opening = page_skeleton("bots-opening-skeleton", "Opening your Bot", &[3], Chrome::Default, &look.p);
        return page.child(column(opening));
    }
    let content = if let Some(raw) = ui.sidebar.list_error.as_deref() {
        load_error(raw, look)
    } else if ui.sidebar.bots_data.is_none() {
        page_skeleton("bots-loading-skeleton", "Loading Bots", &[3], Chrome::Default, &look.p)
    } else {
        no_bots(look)
    };
    page.child(header(s, look)).child(edge_faded(&look.p, scroll_area("bots-home-scroll", column(content))))
}

fn column(content: El) -> El {
    let column = col().role("main").w_full().max_w(COLUMN_W).px(20.0).pt(16.0).pb(40.0).child(content.w_full());
    col().w_full().items_center().child(column)
}

/// `<ScrollArea title="Bots" actions>`.
fn header(s: &App, look: &Look) -> El {
    let (left, right) = crate::hosts::scheduled::page_header_pads(s);
    let title = text("Bots").role("heading").level(1).font(look.t.strong_plain).color(look.p.text);
    row()
        .key("bots-home-header")
        .w_full()
        .min_h(aiden_shell::look::HEADER_BAND)
        .pl(left)
        .pr(right)
        .items_center()
        .window_drag()
        .child(title)
        .child(el().grow(1.0))
        .child(create_menu_control(s, look).no_window_drag())
}

fn no_bots(look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let create = Button::new("bots-empty-new", "New bot")
        .variant(Variant::Accent)
        .icon(&lucide::PLUS)
        .on_press(|app: &mut App, tx: &mut Tx| {
            open_create_dialog(app, tx);
            app.bots_ui.create_dialog_open = true;
            app.sync();
        })
        .build(p, t);
    let templates = Button::new("bots-empty-templates", "Templates")
        .variant(Variant::Filled)
        .icon(&lucide::LAYOUT_TEMPLATE)
        .on_press(|app: &mut App, _| {
            open_templates_dialog(app);
            app.sync();
        })
        .build(p, t);
    let about = "A Bot is a helper with its own chat, memory and routines. Name one and tell it what you need, or start from a template.";
    let actions = row().flex_wrap().justify_center().gap(8.0).child(create).child(templates);
    empty_state("No Bots yet", Some(about.to_owned()), Some(actions), false, p, t)
}

fn load_error(raw: &str, look: &Look) -> El {
    let (p, t) = (&look.p, &look.t);
    let error = aiden_shared::bots::secret_service_errors::bots_load_error(Some(raw));
    let red = p.status(Tone::Red);
    let words = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text("Your Bots couldn’t be loaded").font(t.small_strong).color(red.ink).wrap())
        .child(text(error.detail).font(t.small).color(p.text2).wrap());
    let alert = row()
        .key("bots-load-error")
        .role("alert")
        .items_center()
        .gap(16.0)
        .padding(12.0)
        .radius(RADII.card)
        .fill(red.surface)
        .child(words);
    if !error.retry {
        return alert;
    }
    let again = Button::new("bots-retry-load", "Try again")
        .size(Size::Small)
        .variant(Variant::Filled)
        .icon(&lucide::ROTATE_CCW)
        .on_press(|app: &mut App, _| {
            app.services.bots.retry_startup();
            app.bots_ui.sidebar.load_bots();
            app.sync();
        })
        .build(p, t);
    alert.child(again)
}
