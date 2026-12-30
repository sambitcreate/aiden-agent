//! The Bot's model chooser (`renderer/main/bots/bot-model-picker.tsx`): a one-line trigger naming
//! the model, and a searchable list grouped by service. Models of a service that isn't set up stay
//! listed but can't be chosen. Matching ports `renderer/lib/text-match.ts` (case/accents ignored,
//! prefix over word-start over contains), and the provider mark resolution ports
//! `renderer/lib/pi-provider-display.ts` (a label naming exactly one provider gives its logo or
//! custom artwork; an ambiguous name keeps the neutral initial).

use aiden_icons::lucide;
use aiden_shared::text_match::{MatchRange, match_item};
use aiden_theme::generated::RADII;
use aiden_ui::components::button::{Button, Size, Variant};
use aiden_ui::components::marks::provider_icon;
use aiden_ui::components::overlay::{PopupMotion, popup_motion};
use aiden_ui::components::text::{Ink, Step, styled};
use aiden_ui::focus::FocusExt;
use aiden_ui::{Motion, Pal, Type};
use rune::{Align, El, HasPopup, Key, Side, TextEdit, col, el, icon, row, text, text_input};

use crate::bot_access_draft::{BotCapabilityCatalog, BotModelOption};
use crate::bot_model_choice::find_bot_model;

/// The trigger's key.
pub const PICKER_TRIGGER_KEY: &str = "bot-model-picker-trigger";
/// The filter input's key and accessible name.
pub const PICKER_FILTER_KEY: &str = "bot-model-picker-filter";
/// The options list's key.
pub const PICKER_LIST_KEY: &str = "bot-model-picker-list";

/// `botModelCapabilityLabel`.
pub fn bot_model_capability_label(supports_images: Option<bool>) -> &'static str {
    if supports_images == Some(true) { "Reads images" } else { "Text only" }
}

/// A provider's custom artwork (`Provider["artwork"]`), passed from the host's providers list.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderArtwork {
    pub mime_type: String,
    pub data_base64: String,
}

/// A provider from the host's providers list (used only to find a mark by service name).
#[derive(Clone, Debug)]
pub struct ModelPickerProvider {
    pub id: String,
    pub label: String,
    pub artwork: Option<ProviderArtwork>,
    /// `artwork` as the host decoded it.
    pub picture: Option<rune::Pixels>,
}

impl ModelPickerProvider {
    pub fn new(id: impl Into<String>, label: impl Into<String>) -> Self {
        Self { id: id.into(), label: label.into(), artwork: None, picture: None }
    }

    pub fn with_picture(mut self, picture: Option<rune::Pixels>) -> Self {
        self.picture = picture;
        self
    }

    pub fn with_artwork(mut self, artwork: ProviderArtwork) -> Self {
        self.artwork = Some(artwork);
        self
    }
}

/// `BotModelPicker`'s props.
#[derive(Clone, Debug)]
pub struct BotModelPickerProps<'a> {
    pub catalog: &'a BotCapabilityCatalog,
    /// The trigger's accessible name, e.g. "AI model" or "Model for photos".
    pub label: &'a str,
    pub provider_id: Option<&'a str>,
    pub model_id: Option<&'a str>,
    pub images_only: bool,
    pub recommended: Option<(&'a str, &'a str)>,
    pub disabled: bool,
}

/// Local open/query state of one picker (`useState(false)` / `useState("")`).
#[derive(Clone, Debug, Default)]
pub struct BotModelPickerState {
    pub open: bool,
    pub query: TextEdit,
    /// Where the arrow keys are in the list, and the filter that was typed then.
    pub lit: (usize, String),
}

impl BotModelPickerState {
    pub fn new() -> Self {
        Self::default()
    }

    /// `onOpenChange`: closing clears the filter.
    pub fn set_open(&mut self, open: bool) {
        self.open = open;
        if !open {
            self.query = TextEdit::new("");
            self.lit = Default::default();
        }
    }

    /// The row Enter takes among `rows` usable ones; another filter lights the first again (cmdk).
    fn lit_row(&self, rows: usize) -> usize {
        if self.lit.1 == self.query.text { self.lit.0.min(rows.saturating_sub(1)) } else { 0 }
    }

    fn light(&mut self, row: usize) {
        self.lit = (row, self.query.text.clone());
    }

    pub fn toggle(&mut self) {
        let next = !self.open;
        self.set_open(next);
    }
}

/// The app state a picker view renders over: its local state and `onSelect`.
pub trait BotModelPickerHost: 'static {
    fn picker_state(&self) -> &BotModelPickerState;
    fn picker_state_mut(&mut self) -> &mut BotModelPickerState;
    fn picker_select(&mut self, provider_id: &str, model_id: &str);
    /// Whether the chooser with this trigger is open. A host that shows several keeps them apart here.
    fn picker_open(&self, _trigger_key: &str) -> bool {
        self.picker_state().open
    }
    /// The trigger with this key was pressed.
    fn picker_toggle(&mut self, _trigger_key: &str) {
        self.picker_state_mut().toggle();
    }
}

/// How a page with more than one chooser places this one.
#[derive(Clone, Copy)]
pub struct BotModelPickerPlace<'a> {
    pub trigger_key: &'a str,
    pub m: &'a Motion,
}

/// Markers attached to the rendered provider mark for tests and hit inspection.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderIconMarker(pub String);
/// `data-provider-icon-fallback`: the neutral initial for a provider with no logo or ambiguous id.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProviderIconFallbackMarker(pub String);
/// Marker for the `Recommended` metadata tag.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RecommendedMarker;
/// Marker for `ImagesOnly`/recommended? Kept for the selected check img role.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SelectedModelMarker;

const PROVIDER_ICON_SLUGS: [&str; 43] = [
    "amazon-bedrock",
    "ant-ling",
    "anthropic",
    "antigravity",
    "apple-foundation-models",
    "azure-openai-responses",
    "cerebras",
    "claude",
    "cloudflare-ai-gateway",
    "cloudflare-workers-ai",
    "concentrate",
    "deepseek",
    "fireworks",
    "github-copilot",
    "google",
    "google-vertex",
    "grok",
    "groq",
    "huggingface",
    "kimi-coding",
    "lmstudio",
    "minimax",
    "minimax-cn",
    "mistral",
    "moonshotai",
    "moonshotai-cn",
    "nvidia",
    "ollama",
    "openai",
    "openai-codex",
    "opencode",
    "opencode-go",
    "openrouter",
    "tailscale",
    "together",
    "vercel-ai-gateway",
    "xai",
    "xiaomi",
    "xiaomi-token-plan-ams",
    "xiaomi-token-plan-cn",
    "xiaomi-token-plan-sgp",
    "zai",
    "zai-coding-cn",
];

fn is_custom_local(provider_id: &str, name: &str) -> bool {
    let Some(rest) = provider_id.strip_prefix("custom:").and_then(|rest| rest.strip_prefix(name)) else {
        return false;
    };
    if rest.is_empty() {
        return true;
    }
    let Some(number) = rest.strip_prefix('-') else { return false };
    let bytes = number.as_bytes();
    !bytes.is_empty()
        && bytes.iter().all(u8::is_ascii_digit)
        && if bytes.len() == 1 { bytes[0] >= b'2' } else { bytes[0] != b'0' }
}

/// `resolveProviderIconSlug`: product marks for Claude and Grok models, provider marks otherwise.
pub fn resolve_provider_icon_slug(provider_id: &str, model_id: Option<&str>) -> Option<&'static str> {
    let provider = provider_id.trim().to_lowercase();
    let model = model_id.map(|model| model.trim().to_lowercase()).unwrap_or_default();
    if provider == "anthropic" && model.contains("claude") {
        return Some("claude");
    }
    if provider == "xai" && model.contains("grok") {
        return Some("grok");
    }
    if is_custom_local(&provider, "lmstudio") {
        return Some("lmstudio");
    }
    if is_custom_local(&provider, "ollama") {
        return Some("ollama");
    }
    let alias = match provider.as_str() {
        "gemini" => Some("google"),
        "azure" => Some("azure-openai-responses"),
        "lm-studio" => Some("lmstudio"),
        "moonshot" => Some("moonshotai"),
        _ => None,
    };
    alias.or_else(|| PROVIDER_ICON_SLUGS.into_iter().find(|slug| *slug == provider))
}

/// One model of a provider ranked for the picker's current query.
#[derive(Clone, Debug)]
pub struct RankedModel<'a> {
    pub model: &'a BotModelOption,
    pub score: u32,
    pub ranges: Vec<MatchRange>,
}

/// Rank one provider's eligible models by label, with the provider label as a keyword.
fn rank_models<'a>(
    provider: &'a crate::bot_access_draft::BotProviderOption,
    images_only: bool,
    query: &str,
) -> Vec<RankedModel<'a>> {
    let eligible: Vec<&BotModelOption> =
        provider.models.iter().filter(|model| !images_only || model.supports_images == Some(true)).collect();
    if query.trim().is_empty() {
        return eligible.into_iter().map(|model| RankedModel { model, score: 0, ranges: Vec::new() }).collect();
    }
    let keywords = [provider.label.as_str()];
    let mut matched: Vec<(usize, RankedModel<'a>)> = Vec::new();
    for (index, model) in eligible.into_iter().enumerate() {
        if let Some(found) = match_item(&model.label, &keywords, query) {
            matched.push((index, RankedModel { model, score: found.score, ranges: found.ranges }));
        }
    }
    matched.sort_by(|left, right| right.1.score.cmp(&left.1.score).then_with(|| left.0.cmp(&right.0)));
    matched.into_iter().map(|(_, model)| model).collect()
}

// ---------------------------------------------------------------------------
// Marks and the picker view.

fn mark_for<'a>(providers: &'a [ModelPickerProvider], label: &str) -> Option<&'a ModelPickerProvider> {
    let mut matches = providers.iter().filter(|provider| provider.label == label);
    let first = matches.next()?;
    if matches.next().is_some() { None } else { Some(first) }
}

fn provider_fallback(provider_label: &str, provider_id: &str, size: f32, p: &Pal) -> El {
    let initial: String =
        provider_label.trim().chars().next().map(|c| c.to_uppercase().collect()).unwrap_or_else(|| "?".to_owned());
    let em = size * 0.62;
    el().key("provider-icon-fallback")
        .data(ProviderIconFallbackMarker(provider_id.to_owned()))
        .size(size, size)
        .radius(size * 0.28)
        .fill(p.control)
        .items_center()
        .justify_center()
        .a11y_hidden()
        .child(
            text(initial).font(rune::TextStyle { line_height: em, ..rune::TextStyle::new(em, 600.0) }).color(p.text2),
        )
}

fn custom_artwork_el(artwork: &ProviderArtwork, size: f32, p: &Pal) -> El {
    el().key("provider-icon-custom")
        .data(ProviderIconMarker("custom".to_owned()))
        .data(artwork.clone())
        .size(size, size)
        .radius(size * 0.25)
        .fill(p.control)
        .items_center()
        .justify_center()
        .a11y_hidden()
        .child(icon(&lucide::IMAGE, size * 0.75).color(p.text2))
}

/// `BotModelMark`: the provider's logo, custom artwork, or a Claude/Grok model's own mark; else
/// the neutral initial.
pub fn bot_model_mark(
    provider_label: &str,
    model_label: &str,
    mark: Option<&ModelPickerProvider>,
    size: f32,
    p: &Pal,
) -> El {
    if let Some(mark) = mark {
        if let Some(picture) = &mark.picture {
            return aiden_ui::components::marks::custom_provider_artwork(picture, size);
        }
        if let Some(artwork) = &mark.artwork {
            return custom_artwork_el(artwork, size, p);
        }
        if let Some(slug) = resolve_provider_icon_slug(&mark.id, Some(model_label))
            && let Some(mut mark_el) = provider_icon(slug, size, p)
        {
            mark_el =
                mark_el.key(format!("provider-icon-{slug}")).data(ProviderIconMarker(slug.to_owned())).a11y_hidden();
            return mark_el;
        }
    }
    provider_fallback(provider_label, mark.map(|m| m.id.as_str()).unwrap_or(""), size, p)
}

fn option_key(provider_id: &str, model_id: &str) -> String {
    format!("bot-model-option-{provider_id}-{model_id}")
}

/// The Bot's model chooser view: trigger + (when open) searchable command list grouped by service.
pub fn bot_model_picker<H: BotModelPickerHost>(
    host: &H,
    props: &BotModelPickerProps<'_>,
    providers: &[ModelPickerProvider],
    p: &Pal,
    t: &Type,
) -> El {
    let place = BotModelPickerPlace { trigger_key: PICKER_TRIGGER_KEY, m: &Motion::new(false) };
    bot_model_picker_at(host, props, providers, place, p, t)
}

/// [`bot_model_picker`] with a trigger key of its own.
pub fn bot_model_picker_at<H: BotModelPickerHost>(
    host: &H,
    props: &BotModelPickerProps<'_>,
    providers: &[ModelPickerProvider],
    place: BotModelPickerPlace<'_>,
    p: &Pal,
    t: &Type,
) -> El {
    let open = host.picker_open(place.trigger_key) && !props.disabled;
    let state = host.picker_state();
    let selected = find_bot_model(props.catalog, props.provider_id, props.model_id);
    let is_recommended = selected.is_some_and(|selected| {
        props
            .recommended
            .is_some_and(|(provider_id, model_id)| provider_id == selected.provider.id && model_id == selected.model.id)
    });

    let selected_mark = selected.map(|selected| {
        bot_model_mark(
            &selected.provider.label,
            &selected.model.label,
            mark_for(providers, &selected.provider.label),
            16.0,
            p,
        )
    });
    let mut trigger_content = row().items_center().gap(8.0).grow(1.0).min_w(0.0);
    if let Some(mark) = selected_mark {
        trigger_content = trigger_content.child(mark);
    }
    trigger_content = trigger_content.child(
        text(selected.map_or_else(|| "Choose a model".to_owned(), |selected| selected.model.label.clone()))
            .font(t.button)
            .color(p.text)
            .truncate()
            .grow(1.0)
            .min_w(0.0),
    );
    if is_recommended {
        trigger_content = trigger_content.child(
            styled("Recommended", Step::Mini, Ink::Tertiary, p, t).key("bot-model-recommended").data(RecommendedMarker),
        );
    }

    let query_string = state.query.text.clone();
    let groups: Vec<(&crate::bot_access_draft::BotProviderOption, Vec<RankedModel<'_>>)> = props
        .catalog
        .providers
        .iter()
        .map(|provider| (provider, rank_models(provider, props.images_only, &query_string)))
        .filter(|(_, ranked)| !ranked.is_empty())
        .collect();

    trigger_content = trigger_content.child(icon(&lucide::CHEVRON_DOWN, 16.0).color(p.text3).a11y_hidden());

    let trigger = Button::<H>::new(place.trigger_key, props.label)
        .variant(Variant::Filled)
        .size(Size::Medium)
        .aria_label(props.label)
        .content(trigger_content)
        .disabled(props.disabled)
        .on_press({
            let own = place.trigger_key.to_owned();
            move |s: &mut H, _tx| s.picker_toggle(&own)
        })
        .build(p, t)
        .has_popup(HasPopup::Dialog)
        .expanded(open)
        .w_full()
        .min_w(0.0);

    let mut root = col().key("bot-model-picker").w_full().min_w(0.0).child(trigger);
    if !open {
        return root;
    }

    // What the arrow keys go through, in the order shown.
    let usable: Vec<(String, String)> = groups
        .iter()
        .flat_map(|(provider, ranked)| ranked.iter().map(move |ranked| (*provider, ranked.model)))
        .filter(|(provider, model)| provider.available && model.available)
        .map(|(provider, model)| (provider.id.clone(), model.id.clone()))
        .collect();
    let lit = usable.get(state.lit_row(usable.len())).cloned();
    let (chosen, rows) = (lit.clone(), usable.clone());
    let filter = row()
        .key("bot-model-picker-filter-row")
        .items_center()
        .gap(8.0)
        .px(12.0)
        .h(36.0)
        .border_sides([0.0, 0.0, 1.0, 0.0], p.separator)
        .child(icon(&lucide::SEARCH, 16.0).color(p.text3))
        .child(
            text_input(&state.query, t.regular)
                .key(PICKER_FILTER_KEY)
                .role("combobox")
                .label("Filter models")
                .single_line()
                .placeholder("Filter models…", p.text2)
                .caret(p.text, p.list_selection)
                .color(p.text)
                .no_focus_ring()
                .grow(1.0)
                .min_w(0.0)
                .on_edit(|s: &mut H| &mut s.picker_state_mut().query)
                .on_submit(move |s: &mut H, _tx| {
                    if let Some((provider_id, model_id)) = &chosen {
                        s.picker_select(provider_id, model_id);
                        s.picker_state_mut().set_open(false);
                    }
                })
                .on_key(move |s: &mut H, ev, tx| {
                    let last = rows.len().saturating_sub(1);
                    let at = s.picker_state().lit_row(rows.len());
                    let next = match ev.key {
                        Key::Down => (at + 1).min(last),
                        Key::Up => at.saturating_sub(1),
                        _ => return false,
                    };
                    s.picker_state_mut().light(next);
                    if let Some((provider_id, model_id)) = rows.get(next) {
                        tx.scroll_into_view(option_key(provider_id, model_id));
                    }
                    true
                }),
        );

    let mut list = col()
        .key(PICKER_LIST_KEY)
        .role("listbox")
        .label(props.label)
        .padding(4.0)
        .max_h(300.0)
        .scroll(rune::ScrollSpec::default());

    if groups.is_empty() {
        list = list.child(
            row()
                .w_full()
                .justify_center()
                .px(12.0)
                .py(24.0)
                .child(text("No models found.").key("bot-model-picker-empty").font(t.small).color(p.text3)),
        );
    }

    for (provider, ranked_models) in groups {
        let heading =
            if provider.available { provider.label.clone() } else { format!("{} · Not set up", provider.label) };
        let mut group = col()
            .key(format!("bot-model-picker-group-{}", provider.id))
            .role("group")
            .label(heading.clone())
            .w_full()
            .child(
                el().px(8.0).pt(8.0).pb(4.0).child(
                    text(heading.clone())
                        .key(format!("bot-model-picker-heading-{}", provider.id))
                        .font(t.small)
                        .color(p.text3),
                ),
            );
        for ranked in ranked_models {
            let model = ranked.model;
            let usable = provider.available && model.available;
            let is_selected =
                selected.is_some_and(|selected| selected.provider.id == provider.id && selected.model.id == model.id);
            let capability = bot_model_capability_label(model.supports_images);
            let option_label = format!("{} {capability}", model.label);
            let provider_id = provider.id.clone();
            let model_id = model.id.clone();
            let model_label = model.label.clone();
            let provider_label = provider.label.clone();
            let mark = bot_model_mark(&provider_label, &model_label, mark_for(providers, &provider_label), 16.0, p);
            let mut body = row().items_center().gap(8.0).grow(1.0).min_w(0.0).child(mark);
            let ink = if usable { p.text } else { p.text3 };
            body = body.child(text(model_label).font(t.regular).color(ink).truncate().grow(1.0).min_w(0.0));
            body = body.child(
                styled(capability, Step::Mini, Ink::Tertiary, p, t)
                    .key(format!("bot-model-capability-{provider_id}-{model_id}")),
            );
            if is_selected {
                body = body.child(
                    el().key("bot-model-selected-icon")
                        .role("img")
                        .label("Selected")
                        .data(SelectedModelMarker)
                        .child(icon(&lucide::CHECK, 16.0).color(p.text).a11y_hidden()),
                );
            }
            let on = lit.as_ref().is_some_and(|(service, own)| *service == provider_id && *own == model_id);
            let mut option = row()
                .key(option_key(&provider_id, &model_id))
                .w_full()
                .min_w(0.0)
                .role("option")
                .label(option_label)
                .aria_disabled(!usable)
                .focusable(usable)
                .radius(RADII.menu)
                .px(8.0)
                .py(6.0)
                .fill(if on { p.list_selection } else { aiden_ui::pal::CLEAR })
                .hover_fill(if on { p.list_selection } else { p.list_hover })
                .focus_default(p)
                .child(body);
            if !usable {
                option = option.opacity(aiden_ui::components::DISABLED_OPACITY);
            } else {
                option = option.on_press(move |s: &mut H, _tx: &mut rune::Tx| {
                    s.picker_select(&provider_id, &model_id);
                    s.picker_state_mut().set_open(false);
                });
            }
            group = group.child(option);
        }
        list = list.child(group);
    }

    // `PopoverContent align="start" className="w-[min(20rem,…)] p-0"`.
    let opener = place.trigger_key.to_owned();
    let popup = p.apply_shadows(
        col()
            .key("bot-model-picker-popup")
            .role("dialog")
            .label(props.label.to_owned())
            .w(320.0)
            .radius(RADII.popover)
            .fill(p.popover)
            .anchored(opener.clone(), Side::Bottom, Align::Start, 6.0)
            .raise()
            .modal_tx(true, move |s: &mut H, tx: &mut rune::Tx| {
                s.picker_state_mut().set_open(false);
                tx.return_focus(opener.clone(), tx.focus_visible());
            })
            .child(filter)
            .child(list),
        p.elevation.popover,
    );
    root = root.child(popup_motion(popup, PopupMotion::Popover(Side::Bottom), place.m));
    root
}
