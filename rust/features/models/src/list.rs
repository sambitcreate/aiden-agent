//! `ModelListPanel` and `ModelHoverDetails` (renderer/components/model-list-panel.tsx): the
//! searchable model list with pinned and recent groups, a Show more row, the Pin shortcut, and
//! the read-only detail card beside it.

use aiden_keymap::accelerator::{KeyboardPlatform, aria_key_shortcut_for_platform, pretty_accelerator_for_platform};
use aiden_provider_prefs::model_picker_data::{
    InfoByProvider, ModelEntry, create_model_entries, model_info_by_value, order_model_entries, recent_models_for_list,
    visible_model_entries,
};
use aiden_provider_prefs::model_preferences::{ModelPreferences, record_recent_model};
use aiden_theme::generated::RADII;
use aiden_ui::{Pal, Type};
use rune::{
    El, Key, KeyEvent, LiveRegion, ScrollSpec, TextEdit, TextHighlight, Tx, col, el, icon, row, text, text_input,
};

use crate::format::{
    deployment_suffix, describe_model, format_inputs, format_list_price, format_tokens, limit_rows,
    result_count_message, show_more_label, shows_list_price,
};
use crate::host::ModelsHost;
use crate::text_match::{MatchRange, byte_range, rank_matches};

/// Pins or unpins the highlighted row.
pub const PIN_SHORTCUT: &str = "Command+Shift+P";
/// Model rows before a Show more row.
pub const MODEL_LIST_PAGE: usize = 100;
/// The Show more row's value.
pub const SHOW_MORE_MODELS: &str = "show-more-models";
/// `useDebouncedAnnouncement`'s delay for the result count.
pub const COUNT_DEBOUNCE_MS: i64 = 500;

/// The list's own state: filter, highlighted row, page and announcements.
#[derive(Debug, Clone, Default)]
pub struct ModelListUi {
    pub search: TextEdit,
    /// The highlighted row's value (`previewValue`), shared with the detail card.
    pub preview: Option<String>,
    /// Bumped on each fresh showing (`pageKey`).
    pub showing: u32,
    /// `useListLimit`: the key the limit was grown under, and the limit.
    pub limit_key: String,
    pub limit: usize,
    /// Pin changes made with the shortcut, said politely.
    pub action_announcement: String,
    /// The debounced result count: what is said now, and what will be once it settles.
    pub count_said: String,
    pub count_pending: String,
    pub count_changed_ms: i64,
}

impl ModelListUi {
    /// A fresh showing: empty filter, first page, nothing to say (`applyOpenState`/`showList`).
    pub fn reset(&mut self, seed: &str, preview: Option<String>) {
        self.search = TextEdit::new(seed);
        self.search.set_caret(seed.len());
        self.preview = preview;
        self.showing += 1;
        self.limit_key.clear();
        self.limit = MODEL_LIST_PAGE;
        self.action_announcement.clear();
        self.count_said.clear();
        self.count_pending = result_count_message(0, "");
    }

    fn page_key(&self) -> String {
        format!("{}:{}", self.showing, self.search.text)
    }

    /// The current limit (`useListLimit`): one page unless grown under this key.
    pub fn current_limit(&self) -> usize {
        if self.limit_key == self.page_key() { self.limit.max(MODEL_LIST_PAGE) } else { MODEL_LIST_PAGE }
    }

    /// The result count a screen reader hears now.
    pub fn count_announcement(&self, now_ms: i64) -> &str {
        if now_ms - self.count_changed_ms >= COUNT_DEBOUNCE_MS { &self.count_pending } else { &self.count_said }
    }
}

/// One listed model and what the filter matched in its label.
#[derive(Debug, Clone, PartialEq)]
pub struct ListRow {
    pub entry: ModelEntry,
    pub ranges: Vec<MatchRange>,
}

/// The list as shown: sections after the page limit, and the Show more row.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ListModel {
    pub leading: Vec<ListRow>,
    pub recent: Vec<ListRow>,
    pub rest: Vec<ListRow>,
    pub hidden: usize,
    /// The first hidden model: the row Show more selects in its place.
    pub next: Option<String>,
    /// (title, detail, label) while rows are left out.
    pub show_more: Option<(String, String, String)>,
    /// Show more was used: its row stays mounted (hidden) once nothing is left out.
    pub grown: bool,
    /// Rows the filter matched (the count the announcement names).
    pub match_count: usize,
}

impl ListModel {
    /// Every shown model row in order.
    pub fn rows(&self) -> impl Iterator<Item = &ListRow> {
        self.leading.iter().chain(&self.recent).chain(&self.rest)
    }

    /// The values the keyboard walks, Show more last.
    pub fn navigable(&self) -> Vec<String> {
        let mut values: Vec<String> = self.rows().map(|r| r.entry.value.clone()).collect();
        if self.show_more.is_some() {
            values.push(SHOW_MORE_MODELS.to_owned());
        }
        values
    }

    /// The highlighted value cmdk shows: the preview when listed, else the first row.
    pub fn effective_preview(&self, preview: Option<&str>) -> Option<String> {
        let nav = self.navigable();
        preview.filter(|p| nav.iter().any(|v| v == p)).map(str::to_owned).or_else(|| nav.first().cloned())
    }

    /// A row by value.
    pub fn row(&self, value: &str) -> Option<&ListRow> {
        self.rows().find(|r| r.entry.value == value)
    }
}

/// All entries and the visible ones (hidden models left out).
pub fn model_entries<H: ModelsHost>(host: &H) -> (Vec<ModelEntry>, Vec<ModelEntry>) {
    let empty = InfoByProvider::new();
    let providers = host.model_providers();
    let info = host.model_catalog().unwrap_or(&empty);
    let all = create_model_entries(providers, &model_info_by_value(providers, info));
    let visible = visible_model_entries(&all, host.hidden_models());
    (all, visible)
}

/// `listSections` + `limitRows`: with an empty filter, pinned models, then Recent, then the
/// rest; a filter shows one flat ranked list with the matched part of each label.
pub fn list_model(
    entries: &[ModelEntry],
    selected_value: &str,
    ui: &ModelListUi,
    prefs: &ModelPreferences,
    active: bool,
) -> ListModel {
    let search = ui.search.text.as_str();
    let pinned = &prefs.pinned_models;
    let ordered = if active { order_model_entries(entries, pinned) } else { Vec::new() };
    let plain = |e: &ModelEntry| ListRow { entry: e.clone(), ranges: Vec::new() };
    let (leading, recent, rest): (Vec<ListRow>, Vec<ListRow>, Vec<ListRow>) = if !search.trim().is_empty() {
        let ranked = rank_matches(&ordered, search, |e: &ModelEntry| {
            (
                e.label.clone(),
                vec![
                    e.provider_label.clone(),
                    e.provider_id.clone(),
                    e.model.clone(),
                    e.format.clone().unwrap_or_default(),
                ],
            )
        });
        (ranked.into_iter().map(|(e, ranges)| ListRow { entry: e.clone(), ranges }).collect(), Vec::new(), Vec::new())
    } else {
        let recent = if active && search.is_empty() {
            recent_models_for_list(entries, &prefs.recent_models, selected_value, pinned)
        } else {
            Vec::new()
        };
        if recent.is_empty() {
            (ordered.iter().map(plain).collect(), Vec::new(), Vec::new())
        } else {
            let recent_values: Vec<&str> = recent.iter().map(|e| e.value.as_str()).collect();
            (
                ordered.iter().filter(|e| pinned.contains(&e.value)).map(plain).collect(),
                recent.iter().map(plain).collect(),
                ordered
                    .iter()
                    .filter(|e| !pinned.contains(&e.value) && !recent_values.contains(&e.value.as_str()))
                    .map(plain)
                    .collect(),
            )
        }
    };
    let match_count = leading.len();
    let limit = ui.current_limit();
    let preview = ui.preview.clone();
    let (mut shown, hidden, next) = limit_rows(&[leading, recent, rest], limit, |r: &ListRow| {
        r.entry.value == selected_value || preview.as_deref() == Some(r.entry.value.as_str())
    });
    let rest = shown.pop().unwrap_or_default();
    let recent = shown.pop().unwrap_or_default();
    let leading = shown.pop().unwrap_or_default();
    ListModel {
        leading,
        recent,
        rest,
        hidden,
        next: next.map(|r| r.entry.value),
        show_more: (hidden > 0).then(|| show_more_label(hidden, MODEL_LIST_PAGE)),
        grown: limit > MODEL_LIST_PAGE,
        match_count,
    }
}

/// `rowActionsDescription`.
pub fn row_actions_description(pinned: bool, platform: KeyboardPlatform) -> String {
    let pin = pretty_accelerator_for_platform(Some(PIN_SHORTCUT), platform);
    format!("{}. {pin} {}", if pinned { "Pinned" } else { "Not pinned" }, if pinned { "unpins it" } else { "pins it" })
}

/// A row's full description (`describeModel` + the Pin sentence).
pub fn row_description(entry: &ModelEntry, pinned: bool, platform: KeyboardPlatform) -> String {
    format!("{}. {}.", describe_model(entry), row_actions_description(pinned, platform))
}

/// The element key of a row (`model-description-…`'s sanitising).
pub fn row_key(list_key: &str, value: &str) -> String {
    let safe: String =
        value.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '-' }).collect();
    format!("{list_key}-row-{safe}")
}

/// The raw `text-small-strong` utility: its size and line height at the inherited weight (400).
/// Only `<Text variant="small-strong">` adds `font-medium`.
fn small_strong_plain(t: &Type) -> rune::TextStyle {
    rune::TextStyle { weight: aiden_ui::typo::weight::REGULAR, ..t.small_strong }
}

/// cmdk's default accessible name for `Command.List` (`aria-label={label ?? "Suggestions"}`).
pub const LISTBOX_NAME: &str = "Suggestions";

/// A model row's accessible name as Chromium computes it from the `CommandItem`'s content: the
/// label, then the provider line (`providerLabel` + deployment suffix), then the format. The
/// `aria-describedby` description and the icons are hidden from the name.
pub fn option_name(entry: &ModelEntry) -> String {
    let mut name = format!("{} {}{}", entry.label, entry.provider_label, deployment_suffix(entry));
    if let Some(format) = &entry.format {
        name.push(' ');
        name.push_str(format);
    }
    name
}

/// The filter field's key.
pub fn filter_key(list_key: &str) -> String {
    format!("{list_key}-filter")
}

/// How a list is wired into its surface.
pub struct ListProps<H: 'static> {
    pub key: &'static str,
    pub ui: fn(&H) -> &ModelListUi,
    pub ui_mut: fn(&mut H) -> &mut ModelListUi,
    /// The current model (marked with a check; empty for a stop reassignment).
    pub selected: fn(&H) -> String,
    pub choose: fn(&mut H, ModelEntry, &mut Tx),
    /// Escape from the filter (close, or back to the slider).
    pub escape: fn(&mut H, &mut Tx),
    /// cmdk's visually hidden `<label>` (`Command label`): the filter field's accessible name,
    /// because cmdk's input carries `aria-labelledby` to it, which outranks the `aria-label`
    /// below in Chromium (the React `tree.json` names the combobox by it).
    pub label: &'static str,
    /// The filter's `aria-label` attribute (`filterLabel`). Chromium does not expose it: cmdk's
    /// `aria-labelledby` wins, so the field is named by [`Self::label`].
    pub filter_label: &'static str,
    pub placeholder: &'static str,
    /// A label built from the host (`label={`Model for ${stopName}`}` with the matching section
    /// `aria-label`), in place of [`Self::label`] and the section's "Models".
    pub label_for: Option<fn(&H) -> String>,
}

impl<H> Clone for ListProps<H> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<H> Copy for ListProps<H> {}

fn current_model<H: ModelsHost>(host: &H, props: &ListProps<H>) -> ListModel {
    let (_, entries) = model_entries(host);
    list_model(&entries, &(props.selected)(host), (props.ui)(host), &host.model_preferences(), true)
}

/// Records a chosen model as the newest recent one; a failed write only warns.
pub fn record_recent<H: ModelsHost>(host: &mut H, value: &str) {
    let recent = host.model_preferences().recent_models;
    let next = record_recent_model(&recent, value);
    if next == recent {
        return;
    }
    if host.save_recent_models(next).is_err() {
        host.warn("Couldn’t record the recent model.");
    }
}

/// `togglePin`: `Some(now pinned)`, or `None` when saving failed (a toast says why).
pub fn toggle_pin<H: ModelsHost>(host: &mut H, value: &str) -> Option<bool> {
    let mut pinned = host.model_preferences().pinned_models;
    if pinned.iter().any(|v| v == value) {
        pinned.retain(|v| v != value);
    } else {
        pinned.push(value.to_owned());
    }
    match host.save_pinned_models(pinned) {
        Ok(saved) => Some(saved.iter().any(|v| v == value)),
        Err(e) => {
            host.toast_error(if e.is_empty() { "Couldn’t update pinned models." } else { &e }, None);
            None
        }
    }
}

fn pin_highlighted<H: ModelsHost>(s: &mut H, props: &ListProps<H>, tx: &mut Tx) {
    let model = current_model(s, props);
    let preview = (props.ui)(s).preview.clone();
    let Some(row) = preview.as_deref().and_then(|p| model.row(p)).cloned() else { return };
    if let Some(now) = toggle_pin(s, &row.entry.value) {
        let message = format!("{} {}", if now { "Pinned" } else { "Unpinned" }, row.entry.label);
        (props.ui_mut)(s).action_announcement = message.clone();
        tx.announce(message, LiveRegion::Polite);
        tx.scroll_into_view(row_key(props.key, &row.entry.value));
    }
}

fn activate<H: ModelsHost>(s: &mut H, props: &ListProps<H>, value: &str, tx: &mut Tx) {
    let model = current_model(s, props);
    if value == SHOW_MORE_MODELS {
        if model.show_more.is_none() {
            return;
        }
        let ui = (props.ui_mut)(s);
        let grown = ui.current_limit() + MODEL_LIST_PAGE;
        ui.limit_key = ui.page_key();
        ui.limit = grown;
        if let Some(next) = model.next {
            tx.scroll_into_view(row_key(props.key, &next));
            ui.preview = Some(next);
        }
        return;
    }
    if let Some(row) = model.row(value).cloned() {
        (props.choose)(s, row.entry, tx);
    }
}

fn is_pin_chord(ev: &KeyEvent) -> bool {
    matches!(&ev.key, Key::Command(c) if c.eq_ignore_ascii_case(&'p')) && ev.mods.shift
}

/// The filter's keys: arrows, Home/End, Enter, Escape and the Pin shortcut.
pub fn list_key<H: ModelsHost>(s: &mut H, props: &ListProps<H>, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if is_pin_chord(ev) {
        pin_highlighted(s, props, tx);
        return true;
    }
    let model = current_model(s, props);
    let nav = model.navigable();
    let current = model.effective_preview((props.ui)(s).preview.as_deref());
    let index = current.as_ref().and_then(|c| nav.iter().position(|v| v == c));
    let target = match ev.key {
        Key::Down => index.map_or(Some(0), |i| Some((i + 1).min(nav.len().saturating_sub(1)))),
        Key::Up => index.map_or(Some(0), |i| Some(i.saturating_sub(1))),
        Key::Home => Some(0),
        Key::End => Some(nav.len().saturating_sub(1)),
        Key::Enter => {
            if let Some(value) = current {
                activate(s, props, &value, tx);
            }
            return true;
        }
        Key::Escape => {
            (props.escape)(s, tx);
            return true;
        }
        _ => return false,
    };
    if let Some(value) = target.and_then(|t| nav.get(t)).cloned() {
        if value != SHOW_MORE_MODELS {
            tx.scroll_into_view(row_key(props.key, &value));
        }
        (props.ui_mut)(s).preview = Some(value);
    }
    true
}

/// The search changed: cmdk selects the first row; the count settles after 500 ms.
pub fn search_changed<H: ModelsHost>(s: &mut H, props: &ListProps<H>) {
    let now = s.now_ms();
    let model = current_model(s, props);
    let ui = (props.ui_mut)(s);
    // A new query starts from one page; a key that comes back later does too.
    ui.limit_key = ui.page_key();
    ui.limit = MODEL_LIST_PAGE;
    ui.preview = model.navigable().first().cloned();
    let message = result_count_message(model.match_count, &ui.search.text);
    if now - ui.count_changed_ms >= COUNT_DEBOUNCE_MS {
        ui.count_said = std::mem::take(&mut ui.count_pending);
    }
    ui.count_pending = message;
    ui.count_changed_ms = now;
}

/// [`search_changed`], then cmdk's reveal: selecting the first row (`selectFirstItem`) scrolls it
/// into view, so the highlighted match is never left scrolled out of sight.
pub fn search_changed_reveal<H: ModelsHost>(s: &mut H, props: &ListProps<H>, tx: &mut Tx) {
    search_changed(s, props);
    if let Some(first) = (props.ui)(s).preview.clone().filter(|v| v != SHOW_MORE_MODELS) {
        tx.scroll_into_view(row_key(props.key, &first));
    }
}

/// `ProviderIcon` as the list rows and the trigger draw it (`className="size-4 text-tertiary"`),
/// without custom artwork.
pub fn provider_mark_for(entry: &ModelEntry, size: f32, p: &Pal) -> El {
    provider_mark(entry, size, 14.0, MarkInk::tertiary(p), None, p)
}

/// The inks a `ProviderIcon` takes where it sits: a mono mark paints `currentColor`, while the
/// initial tile (`MarkInitial`) sets `text-secondary` itself unless the caller's class replaces it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct MarkInk {
    pub mark: rune::Color,
    pub initial: rune::Color,
}

impl MarkInk {
    /// `className="… text-tertiary"` (list rows, the trigger): tailwind-merge drops the tile's own
    /// `text-secondary` for it, so both inks are tertiary.
    pub fn tertiary(p: &Pal) -> Self {
        Self { mark: p.text3, initial: p.text3 }
    }

    /// Inside `<span className="text-tertiary">` (the detail card): the mark inherits tertiary,
    /// the tile keeps its own secondary.
    pub fn inherited_tertiary(p: &Pal) -> Self {
        Self { mark: p.text3, initial: p.text2 }
    }
}

/// The initial tile's letter in `MarkInitial`: `text-[0.62em] font-semibold leading-none`, the em
/// being the font size the tile inherits (not the tile's own size).
const INITIAL_EM: f32 = 0.62;

/// `ProviderIcon`: custom artwork (`artwork`, decoded by the host) keeps its own pixels; else the
/// provider's logo (multicolour, or a mono mark in `ink.mark`); else the initial tile.
/// `font_size` is the inherited font size the tile's letter scales from.
pub fn provider_mark(
    entry: &ModelEntry,
    size: f32,
    font_size: f32,
    ink: MarkInk,
    artwork: Option<rune::Pixels>,
    p: &Pal,
) -> El {
    if let Some(pixels) = artwork {
        return aiden_ui::components::marks::custom_provider_artwork(&pixels, size);
    }
    let slug =
        aiden_provider_prefs::pi_provider_display::resolve_provider_icon_slug(&entry.provider_id, Some(&entry.model));
    if let Some(slug) = slug
        && let Some(logo) = aiden_icons::provider_logo(slug)
    {
        let mark = icon(&logo.icon, size);
        return if logo.multicolor { mark } else { mark.color(ink.mark) };
    }
    let initial: String = entry
        .provider_label
        .trim()
        .chars()
        .next()
        .map(|c| c.to_uppercase().collect())
        .unwrap_or_else(|| "?".to_owned());
    let em = font_size * INITIAL_EM;
    el().size(size, size).radius(size * 0.28).fill(p.control).items_center().justify_center().child(
        text(initial).font(rune::TextStyle { line_height: em, ..rune::TextStyle::new(em, 600.0) }).color(ink.initial),
    )
}

/// How far below its `mt-0.5` the detail card's 16 pt mark sits. The mark's `<span>` is a block
/// whose one line box (`leading` 1.5 of the UI font) holds the `ProviderIcon` on its baseline: an
/// image or mono mark sits there by its bottom edge, the initial tile (`inline-flex`) by its
/// letter's baseline, which lies lower in the line.
fn card_mark_drop(entry: &ModelEntry, artwork: bool, t: &Type) -> f32 {
    const SIZE: f32 = 16.0;
    let line_height = t.ui_font_size * 1.5;
    let baseline = line_height - aiden_theme::font_metrics::inline_block_descent(t.ui_font_size, line_height);
    let mark_baseline = if draws_initial(entry, artwork) {
        let em = t.ui_font_size * INITIAL_EM;
        (SIZE - em) / 2.0 + aiden_theme::font_metrics::leading_none_baseline(em)
    } else {
        SIZE
    };
    (baseline - mark_baseline).max(0.0)
}

/// Whether `entry` draws as the initial tile (no artwork, no logo).
fn draws_initial(entry: &ModelEntry, artwork: bool) -> bool {
    !artwork
        && aiden_provider_prefs::pi_provider_display::resolve_provider_icon_slug(&entry.provider_id, Some(&entry.model))
            .and_then(aiden_icons::provider_logo)
            .is_none()
}

struct RowCtx<'a> {
    /// Decodes a row's custom provider artwork (`ModelsHost::provider_artwork`).
    artwork: &'a dyn Fn(&aiden_json::Value) -> Option<rune::Pixels>,
    list_key: &'a str,
    selected: &'a str,
    preview: Option<&'a str>,
    pinned: &'a [String],
    platform: KeyboardPlatform,
}

impl RowCtx<'_> {
    fn artwork(&self, entry: &ModelEntry) -> Option<rune::Pixels> {
        entry.provider_artwork.as_ref().and_then(|a| (self.artwork)(a))
    }
}

fn model_row<H: ModelsHost + 'static>(
    row_data: &ListRow,
    cx: &RowCtx<'_>,
    props: ListProps<H>,
    p: &Pal,
    t: &Type,
) -> El {
    let entry = &row_data.entry;
    let value = entry.value.clone();
    let on = cx.preview == Some(entry.value.as_str());
    let is_pinned = cx.pinned.contains(&entry.value);
    let mut label = text(entry.label.clone()).font(small_strong_plain(t)).color(p.text).truncate();
    for r in &row_data.ranges {
        label = label
            .text_highlight(TextHighlight::new(byte_range(&entry.label, r), aiden_ui::pal::CLEAR).color(p.match_text));
    }
    let pin_title = format!(
        "{} ({})",
        if is_pinned { "Unpin" } else { "Pin" },
        pretty_accelerator_for_platform(Some(PIN_SHORTCUT), cx.platform)
    );
    let pin_value = value.clone();
    let pin_ink = if is_pinned { p.accent_text } else { p.text3 };
    let pin = el()
        .key(format!("{}-pin", row_key(cx.list_key, &entry.value)))
        .a11y_hidden()
        .help(pin_title)
        .radius(RADII.pill)
        .padding(2.0)
        .hover_fill(p.list_hover)
        .press_fill(p.list_selection)
        .opacity(if is_pinned || on { 1.0 } else { 0.0 })
        .group_opacity(if is_pinned || on { 1.0 } else { 0.0 }, 1.0)
        .on_press(move |s: &mut H| {
            toggle_pin(s, &pin_value);
        })
        .child(icon(&aiden_icons::lucide::PIN, 14.0).color(pin_ink));
    let mut item = row()
        .key(row_key(cx.list_key, &entry.value))
        .role("option")
        .label(option_name(entry))
        .description(row_description(entry, is_pinned, cx.platform))
        .focus_selected(on)
        .items_center()
        .gap(8.0)
        .px(8.0)
        .py(6.0)
        .radius(RADII.menu)
        .hover_group()
        .fill(if on { p.list_selection } else { aiden_ui::pal::CLEAR })
        .child(provider_mark(entry, 16.0, t.ui_font_size, MarkInk::tertiary(p), cx.artwork(entry), p))
        .child(
            col().grow(1.0).min_w(0.0).child(label).child(
                text(format!("{}{}", entry.provider_label, deployment_suffix(entry)))
                    .font(t.small)
                    .color(p.text3)
                    .truncate(),
            ),
        );
    if let Some(shortcut) = aria_key_shortcut_for_platform(Some(PIN_SHORTCUT), cx.platform) {
        item = item.shortcut_hint(shortcut);
    }
    if let Some(format) = &entry.format {
        item = item.child(text(format.clone()).font(t.small).color(p.text3));
    }
    if entry.value == cx.selected {
        item = item.child(icon(&aiden_icons::lucide::CHECK, 16.0).color(p.accent_text));
    }
    let (hover_value, press_value) = (value.clone(), value);
    item.child(pin)
        .on_hover(move |s: &mut H| (props.ui_mut)(s).preview = Some(hover_value.clone()))
        .on_press(move |s: &mut H, tx: &mut Tx| activate(s, &props, &press_value, tx))
}

/// The list section: filter, rows, Show more and the live regions.
pub fn model_list<H: ModelsHost + 'static>(
    host: &H,
    props: ListProps<H>,
    labelled_by: Option<&str>,
    p: &Pal,
    t: &Type,
) -> El {
    let ui = (props.ui)(host);
    let (_, entries) = model_entries(host);
    let selected = (props.selected)(host);
    let prefs = host.model_preferences();
    let model = list_model(&entries, &selected, ui, &prefs, true);
    let preview = model.effective_preview(ui.preview.as_deref());
    let platform = KeyboardPlatform::from_host(host.platform());
    let artwork = |a: &aiden_json::Value| host.provider_artwork(a);
    let dynamic_label = props.label_for.map(|f| f(host));
    let cx = RowCtx {
        artwork: &artwork,
        list_key: props.key,
        selected: &selected,
        preview: preview.as_deref(),
        pinned: &prefs.pinned_models,
        platform,
    };
    let filter = row()
        .items_center()
        .gap(8.0)
        .px(12.0)
        .h(36.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(icon(&aiden_icons::lucide::SEARCH, 16.0).color(p.text3))
        .child(
            text_input(&ui.search, t.regular)
                .key(filter_key(props.key))
                .role("combobox")
                .label(dynamic_label.clone().unwrap_or_else(|| props.label.to_owned()))
                .expanded(true)
                .single_line()
                .placeholder(props.placeholder, p.text2)
                .caret(p.text, p.list_selection)
                .color(p.text)
                .grow(1.0)
                .min_w(0.0)
                .on_edit(move |s: &mut H| &mut (props.ui_mut)(s).search)
                .on_input_change(move |s: &mut H, tx| search_changed_reveal(s, &props, tx))
                .on_input_key(move |s: &mut H, ev, tx| list_key(s, &props, ev, tx)),
        );
    let mut list = col()
        .key(format!("{}-list", props.key))
        .role("listbox")
        // cmdk's `Command.List` with no `label` prop is named "Suggestions".
        .label(LISTBOX_NAME)
        .h(aiden_ui::components::command::command_list_height(host.viewport().1))
        // `p-1 overflow-y-auto`: styles.css gives every `overflow-y-auto` box
        // `scrollbar-gutter: stable`, so the rows stop a scrollbar's width short of the edge.
        .padding(4.0)
        .pr(4.0 + aiden_ui::components::shell::SCROLLBAR_GUTTER)
        .scroll(ScrollSpec::default());
    if model.rows().next().is_none() {
        list = list.child(
            row()
                .w_full()
                .justify_center()
                .px(12.0)
                .py(24.0)
                .child(text("No models found.").font(t.small).color(p.text3)),
        );
    }
    for r in &model.leading {
        list = list.child(model_row(r, &cx, props, p, t));
    }
    if !model.recent.is_empty() {
        let mut group = col()
            .key(format!("{}-recent", props.key))
            .role("group")
            .label("Recent")
            .child(text("Recent").font(t.small_strong).color(p.text3).px(8.0).pt(8.0).pb(4.0));
        for r in &model.recent {
            group = group.child(model_row(r, &cx, props, p, t));
        }
        list = list.child(group);
    }
    for r in &model.rest {
        list = list.child(model_row(r, &cx, props, p, t));
    }
    if let Some((title, detail, label)) = &model.show_more {
        let on = preview.as_deref() == Some(SHOW_MORE_MODELS);
        list = list.child(
            row()
                .key(format!("{}-show-more", props.key))
                .role("option")
                .label(label.clone())
                .focus_selected(on)
                .items_center()
                .gap(8.0)
                .px(8.0)
                .py(6.0)
                .radius(RADII.menu)
                .fill(if on { p.list_selection } else { aiden_ui::pal::CLEAR })
                .child(icon(&aiden_icons::lucide::ELLIPSIS, 16.0).color(p.text3))
                .child(text(title.clone()).font(small_strong_plain(t)).color(p.text).grow(1.0).min_w(0.0).truncate())
                .child(text(detail.clone()).font(t.small).color(p.text3))
                .on_hover(move |s: &mut H| (props.ui_mut)(s).preview = Some(SHOW_MORE_MODELS.to_owned()))
                .on_press(move |s: &mut H, tx: &mut Tx| activate(s, &props, SHOW_MORE_MODELS, tx)),
        );
    }
    let count = ui.count_announcement(host.now_ms()).to_owned();
    let mut section = col()
        .key(format!("{}-section", props.key))
        .role("region")
        .min_w(0.0)
        .pt(4.0)
        .child(filter)
        .child(list)
        .child(
            text(count)
                .key(format!("{}-count", props.key))
                .role("status")
                .live_region(LiveRegion::Polite)
                .pin(Some(0.0), Some(0.0), None, None)
                .size(1.0, 1.0)
                .opacity(0.0),
        )
        .child(
            text(ui.action_announcement.clone())
                .key(format!("{}-action", props.key))
                .role("status")
                .live_region(LiveRegion::Polite)
                .pin(Some(0.0), Some(0.0), None, None)
                .size(1.0, 1.0)
                .opacity(0.0),
        );
    section = match labelled_by {
        Some(k) => section.labelled_by(k.to_owned()),
        None => section.label(dynamic_label.unwrap_or_else(|| "Models".to_owned())),
    };
    section
}

/// `border-t border-separator pt-2`: Rune's `border_sides` takes no layout space, while the CSS
/// 1 px top border sits above the 8 px padding.
const BORDERED_PT: f32 = 8.0 + 1.0;

/// `ModelHoverDetails`: the read-only detail card.
pub fn detail_card(
    entry: Option<&ModelEntry>,
    also_via: Option<&str>,
    metadata_loading: bool,
    vh: f32,
    artwork: Option<rune::Pixels>,
    p: &Pal,
    t: &Type,
) -> Option<El> {
    let entry = entry?;
    let info = entry.info.as_ref();
    let caps: Vec<&str> = [
        (info.and_then(|i| i.vision) == Some(true), "Vision"),
        (info.and_then(|i| i.tool_call) == Some(true), "Tools"),
        (info.and_then(|i| i.reasoning) == Some(true), "Reasoning"),
        (info.and_then(|i| i.open_weights) == Some(true), "Open weights"),
    ]
    .into_iter()
    .filter_map(|(on, n)| on.then_some(n))
    .collect();
    let list_price = if shows_list_price(entry) { format_list_price(info.and_then(|i| i.cost.as_ref())) } else { None };
    let rows: Vec<(&str, String)> = [
        info.filter(|i| i.matched).map(|i| ("Inputs", format_inputs(Some(i)))),
        info.and_then(|i| i.parameter_count.clone()).filter(|s| !s.is_empty()).map(|v| ("Parameters", v)),
        format_tokens(info.and_then(|i| i.context_length)).map(|v| ("Context", v)),
        format_tokens(info.and_then(|i| i.output_limit)).map(|v| ("Max output", v)),
        list_price.map(|v| ("List price", v)),
        info.and_then(|i| i.release_date.clone()).filter(|s| !s.is_empty()).map(|v| ("Released", v)),
        info.and_then(|i| i.knowledge.clone()).filter(|s| !s.is_empty()).map(|v| ("Knowledge", v)),
    ]
    .into_iter()
    .flatten()
    .collect();
    let mut head = col()
        .grow(1.0)
        .min_w(0.0)
        .child(text(entry.label.clone()).role("heading").level(3).font(t.small_strong).color(p.text).truncate())
        .child(
            text(format!(
                "{}{}{}",
                entry.provider_label,
                deployment_suffix(entry),
                entry.format.as_ref().map(|f| format!(" · {f}")).unwrap_or_default()
            ))
            .font(t.small)
            .color(p.text3)
            .truncate(),
        );
    if let Some(a) = also_via {
        head = head.child(text(a.to_owned()).font(t.small).color(p.text3).truncate());
    }
    // `overflow-y-auto`: `scrollbar-gutter: stable` keeps a scrollbar's width on the right.
    let mut body = col()
        .grow(1.0)
        .min_h(0.0)
        .min_w(0.0)
        .pr(aiden_ui::components::shell::SCROLLBAR_GUTTER)
        .scroll(ScrollSpec::default())
        .child(
            row()
                .items_start()
                .gap(8.0)
                .min_w(0.0)
                .child(el().mt(2.0 + card_mark_drop(entry, artwork.is_some(), t)).child(provider_mark(
                    entry,
                    16.0,
                    t.ui_font_size,
                    MarkInk::inherited_tertiary(p),
                    artwork,
                    p,
                )))
                .child(head),
        );
    if caps.is_empty() && rows.is_empty() {
        body = body.child(
            el().mt(8.0).pt(BORDERED_PT).border_sides([1.0, 0.0, 0.0, 0.0], p.separator).child(
                text(if metadata_loading { "Loading model details…" } else { "No additional model details." })
                    .font(t.small)
                    .color(p.text3)
                    .wrap(),
            ),
        );
    } else {
        if !caps.is_empty() {
            body = body.child(text(caps.join(" · ")).font(t.small).color(p.text2).mt(8.0).wrap());
        }
        if !rows.is_empty() {
            let mut dl = col().mt(8.0).gap(4.0).pt(BORDERED_PT).border_sides([1.0, 0.0, 0.0, 0.0], p.separator);
            for (label, value) in rows {
                dl = dl.child(
                    row()
                        .items_start()
                        .justify_between()
                        .gap(12.0)
                        .child(text(label).font(t.small).color(p.text3))
                        .child(text(value).font(t.small).color(p.text2).min_w(0.0).wrap()),
                );
            }
            body = body.child(dl);
        }
    }
    body = body.child(
        el().mt(8.0).pt(BORDERED_PT).border_sides([1.0, 0.0, 0.0, 0.0], p.separator).child(
            text(entry.model.clone())
                // `font-mono text-mini leading-4`.
                .font(rune::TextStyle { family: t.code.family, line_height: 16.0, ..t.mini })
                .color(p.text4)
                .truncate()
                .help(entry.model.clone()),
        ),
    );
    let mut card = col()
        .key("model-detail-card")
        .role("complementary")
        .label(entry.label.clone())
        .h(360.0_f32.min(vh * 0.7))
        .w(224.0)
        .radius(RADII.popover)
        .fill(p.popover)
        .padding(12.0)
        .child(body);
    for s in Pal::shadows(p.elevation.popover) {
        card = card.box_shadow(s);
    }
    Some(card)
}
