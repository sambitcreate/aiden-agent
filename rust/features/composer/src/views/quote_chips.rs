//! Quote chips above the message box (`renderer/components/quote-chip.tsx`, `mode="composer"`).

use aiden_composer_core::text_quotes::{QuoteSource, TextQuote};
use aiden_icons::lucide;
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{Motion, Pal, Type};
use rune::{El, col, icon, row, text};

use super::chip_popover::{CardFrame, CopyButton, OpenCard, card_frame, copy_button, remove_button, scrolling, toggle};
use crate::ComposerHost;

/// Key of the `"Quoted excerpts"` list.
pub const QUOTE_CHIPS_KEY: &str = "composer-quotes";

/// `w-[min(92vw,360px)] max-h-[min(70vh,420px)]`.
const CARD_SIZE: [f32; 2] = [360.0, 420.0];

/// A chip's key (`data-quote-chip={id}`).
pub fn quote_chip_key(id: &str) -> String {
    format!("quote-chip-{id}")
}

fn source_icon(quote: &TextQuote, p: &Pal) -> El {
    let (glyph, ink) = match quote.source {
        QuoteSource::File { .. } => (&lucide::FILE_TEXT, p.text3),
        QuoteSource::Message { .. } => (&aiden_icons::QUOTE, p.accent_text),
    };
    icon(glyph, 14.0).color(ink).a11y_hidden()
}

/// `QuoteChips mode="composer"`: one chip for each quote. `None` when there is none.
pub fn quote_chips<H: ComposerHost + 'static>(host: &H, m: &Motion, p: &Pal, t: &Type) -> Option<El> {
    let state = host.composer();
    if state.chips.quotes.is_empty() {
        return None;
    }
    let mut list = row().key(QUOTE_CHIPS_KEY).role("list").label("Quoted excerpts").flex_wrap().gap(6.0);
    let mut open_card = None;
    for quote in &state.chips.quotes {
        let chip = quote_chip_key(&quote.id);
        let card = state.chip_popover.card(&chip, host.now_ms());
        list = list.child(quote_chip::<H>(quote, &chip, card, state.sending, p, t));
        if let Some(card) = card {
            open_card = Some(quote_card::<H>(quote, &chip, card, m, p, t));
        }
    }
    let mut out = col().key("composer-quotes-row").w_full().px(6.0).mb(6.0).child(list);
    if let Some(card) = open_card {
        out = out.child(card);
    }
    Some(out)
}

fn trigger_key(chip: &str) -> String {
    format!("{chip}-trigger")
}

fn quote_chip<H: ComposerHost + 'static>(
    quote: &TextQuote,
    chip: &str,
    card: Option<OpenCard>,
    disabled: bool,
    p: &Pal,
    t: &Type,
) -> El {
    let label = quote.source.label();
    let preview = quote.preview_line();
    let (pressed, removed) = (chip.to_owned(), quote.id.clone());
    let trigger = row()
        .key(trigger_key(chip))
        .role("button")
        .label(format!("Inspect quote from {label}: {preview}"))
        .help(quote.source.detail())
        .expanded(card.is_some())
        .focusable(true)
        .press_on_return()
        .items_center()
        .gap(8.0)
        .min_w(0.0)
        .shrink()
        .py(6.0)
        .pl(10.0)
        .pr(4.0)
        .radius(aiden_theme::generated::RADII.control)
        .on_press(move |h: &mut H| toggle(h, &pressed))
        .child(source_icon(quote, p))
        .child(
            col()
                .min_w(0.0)
                .shrink()
                .child(text(label.clone()).font(t.mini).color(p.text3).truncate())
                .child(text(preview).font(t.small).color(p.text).truncate()),
        );
    row()
        .key(chip.to_owned())
        .role("listitem")
        .items_center()
        .min_w(0.0)
        .max_w(340.0)
        .pr(2.0)
        .radius(aiden_theme::generated::RADII.control)
        .fill(if card.is_some() { p.list_selection } else { p.control })
        .hover_fill(if card.is_some() { p.list_selection } else { p.control_hover })
        .child(trigger)
        .child(
            remove_button::<H>(
                format!("{chip}-remove"),
                format!("Remove quote from {label}"),
                disabled,
                move |h| {
                    crate::quotes::remove_quote(h.composer_mut(), &removed);
                },
                p,
            )
            .help("Remove quote"),
        )
}

fn quote_card<H: ComposerHost + 'static>(
    quote: &TextQuote,
    chip: &str,
    card: OpenCard,
    m: &Motion,
    p: &Pal,
    t: &Type,
) -> El {
    let detail = quote.source.detail();
    let copy = CopyButton {
        payload: quote.text.clone(),
        label: "Copy quoted text",
        copied_label: "Copied quoted text",
        help: "Copy quote",
        failed: "Couldn't copy quoted text.",
    };
    let mut title = row()
        .min_w(0.0)
        .shrink()
        .items_center()
        .gap(6.0)
        .child(source_icon(quote, p))
        .child(text(detail).font(t.small_strong).color(p.text).truncate().min_w(0.0).shrink().help(detail));
    if quote.truncated {
        title = title.child(badge("Truncated", BadgeColor::Gray, true, p, t));
    }
    let content = col()
        .w_full()
        .min_h(0.0)
        .padding(12.0)
        .child(
            row()
                .w_full()
                .items_center()
                .justify_between()
                .gap(8.0)
                .child(title)
                .child(copy_button::<H>(chip, card, copy, p, t)),
        )
        .child(
            scrolling(256.0)
                .key(format!("{chip}-text"))
                .mt(10.0)
                .px(10.0)
                .py(8.0)
                .radius(aiden_theme::generated::RADII.menu)
                .fill(p.well)
                .child(text(quote.text.clone()).font(t.small).color(p.text).wrap().selectable(true)),
        );
    let frame = CardFrame {
        chip,
        trigger: trigger_key(chip),
        label: detail.to_owned(),
        width: CARD_SIZE[0],
        max_height: CARD_SIZE[1],
    };
    card_frame::<H>(frame, card.pinned, m, p)(content)
}
