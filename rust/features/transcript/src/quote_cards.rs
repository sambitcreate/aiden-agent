//! The quotes a sent message begins with, as cards above its bubble (`quote-chip.tsx`,
//! `mode="transcript"`). A click opens a card with the whole text.

use aiden_composer_core::text_quotes::{QuoteSource, TextQuote};
use aiden_icons::lucide;
use aiden_markdown::MarkdownTheme;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::components::text::{BadgeColor, badge};
use aiden_ui::{FocusExt as _, Motion};
use rune::{Align, El, ScrollSpec, Side, Tx, col, icon, row, text};

use crate::host::TranscriptHost;

/// `max-w-[320px]`.
const CARD_MAX_W: f32 = 320.0;
/// `w-[min(92vw,360px)] max-h-[min(70vh,420px)]`.
const POPOVER_SIZE: [f32; 2] = [360.0, 420.0];

/// The quote whose whole text shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OpenQuote {
    /// The card it belongs to.
    pub card_key: String,
    pub quote: TextQuote,
}

/// Key of the quote list of the message drawn under `key`.
pub fn quote_list_key(key: &str) -> String {
    format!("{key}-quotes")
}

/// Key of the `index`th quote card of the message drawn under `key`.
pub fn quote_card_key(key: &str, index: usize) -> String {
    format!("{key}-quote-{index}")
}

fn trigger_key(card: &str) -> String {
    format!("{card}-trigger")
}

fn source_icon(quote: &TextQuote, theme: &MarkdownTheme) -> El {
    let (glyph, ink) = match quote.source {
        QuoteSource::File { .. } => (&lucide::FILE_TEXT, theme.pal.text3),
        QuoteSource::Message { .. } => (&aiden_icons::QUOTE, theme.pal.accent_text),
    };
    icon(glyph, 14.0).color(ink).a11y_hidden()
}

/// `QuoteChips mode="transcript"`: a card for each quote. `None` when there is none.
pub(crate) fn quote_cards<H: TranscriptHost + 'static>(
    host: &H,
    key: &str,
    quotes: &[TextQuote],
    theme: &MarkdownTheme,
) -> Option<El> {
    if quotes.is_empty() {
        return None;
    }
    let open = host.transcript_ui().open_quote.as_ref().map(|open| open.card_key.as_str());
    let cards = quotes.iter().enumerate().map(|(index, quote)| {
        let card = quote_card_key(key, index);
        let is_open = open == Some(card.as_str());
        quote_card::<H>(card, quote, is_open, theme)
    });
    Some(
        row()
            .key(quote_list_key(key))
            .role("list")
            .label("Included quotes")
            .flex_wrap()
            .justify_end()
            .gap(6.0)
            .children(cards),
    )
}

fn quote_card<H: TranscriptHost + 'static>(card: String, quote: &TextQuote, open: bool, theme: &MarkdownTheme) -> El {
    let (p, t) = (&theme.pal, &theme.ty);
    let label = quote.source.label();
    let preview = quote.preview_line();
    let pressed = OpenQuote { card_key: card.clone(), quote: quote.clone() };
    let trigger = row()
        .key(trigger_key(&card))
        .role("button")
        .label(format!("Inspect quote from {label}: {preview}"))
        .help(quote.source.detail())
        .expanded(open)
        .focusable(true)
        .press_on_return()
        .items_center()
        .gap(8.0)
        .min_w(0.0)
        .shrink()
        .px(10.0)
        .py(6.0)
        .radius(aiden_theme::generated::RADII.control)
        .focus_default(p)
        .on_press(move |h: &mut H| {
            let open = &mut h.transcript_ui_mut().open_quote;
            *open = if open.as_ref() == Some(&pressed) { None } else { Some(pressed.clone()) };
        })
        .child(source_icon(quote, theme))
        .child(
            col()
                .min_w(0.0)
                .shrink()
                .child(text(label).font(t.mini).color(p.text3).truncate())
                .child(text(preview).font(t.small).color(p.text).truncate()),
        );
    row()
        .key(card)
        .role("listitem")
        .items_center()
        .min_w(0.0)
        .max_w(CARD_MAX_W)
        .radius(aiden_theme::generated::RADII.control)
        .fill(if open { p.list_selection } else { p.control })
        .hover_fill(if open { p.list_selection } else { p.control_hover })
        .child(trigger)
}

/// The open quote's popover, drawn in the transcript's root so no row clips it.
pub(crate) fn open_quote_overlay<H: TranscriptHost + 'static>(host: &H, theme: &MarkdownTheme) -> Option<El> {
    let OpenQuote { card_key, quote } = host.transcript_ui().open_quote.as_ref()?;
    let (p, t) = (&theme.pal, &theme.ty);
    let detail = quote.source.detail();
    let mut title = row()
        .min_w(0.0)
        .shrink()
        .items_center()
        .gap(6.0)
        .child(source_icon(quote, theme))
        .child(text(detail).font(t.small_strong).color(p.text).truncate().min_w(0.0).shrink().help(detail));
    if quote.truncated {
        title = title.child(badge("Truncated", BadgeColor::Gray, true, p, t));
    }
    let header = row()
        .w_full()
        .items_center()
        .justify_between()
        .gap(8.0)
        .child(title)
        .child(copy_button(host, card_key, quote, theme));
    let whole_text = col()
        .key(format!("{card_key}-text"))
        .w_full()
        .min_h(0.0)
        .shrink()
        .max_h(256.0)
        .scroll(ScrollSpec::default())
        .mt(10.0)
        .px(10.0)
        .py(8.0)
        .radius(aiden_theme::generated::RADII.menu)
        .fill(p.well)
        .child(text(quote.text.clone()).font(t.small).color(p.text).wrap().selectable(true));
    let trigger = trigger_key(card_key);
    let popover = col()
        .key(format!("{card_key}-popover"))
        .role("dialog")
        .label(detail)
        .w(POPOVER_SIZE[0])
        .max_h(POPOVER_SIZE[1])
        .radius(aiden_theme::generated::RADII.popover)
        .fill(p.popover)
        .anchored_fit(card_key.clone(), Side::Top, Align::End, 8.0)
        .modal_tx(true, move |h: &mut H, tx: &mut Tx| {
            h.transcript_ui_mut().open_quote = None;
            if tx.by_keys() {
                tx.return_focus(&trigger, true);
            }
        })
        .child(col().w_full().min_h(0.0).shrink().padding(12.0).child(header).child(whole_text));
    let popover = p.apply_shadows(popover, p.elevation.popover);
    Some(popup_motion(popover, PopupMotion::Popover(Side::Top), &Motion::new(host.reduced_motion())))
}

fn copy_button<H: TranscriptHost + 'static>(host: &H, card: &str, quote: &TextQuote, theme: &MarkdownTheme) -> El {
    let key = format!("{card}-copy");
    let copied = host.transcript_ui().copied.as_ref().is_some_and(|(copied, _)| *copied == key);
    let (id, whole_text) = (key.clone(), quote.text.clone());
    Button::<H>::new(key, if copied { "Copied quoted text" } else { "Copy quoted text" })
        .variant(Variant::Transparent)
        .size(Size::Small)
        .icon(if copied { &lucide::CHECK } else { &lucide::COPY })
        .icon_only()
        .on_press(move |h: &mut H, tx: &mut Tx| {
            let now = h.now_ms();
            h.transcript_ui_mut().copied = Some((id.clone(), now));
            h.copy_quoted_text(&whole_text, tx);
        })
        .build(&theme.pal, &theme.ty)
        .help(if copied { "Copied" } else { "Copy quote" })
}
