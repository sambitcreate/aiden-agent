//! `ChatContextPanel` (`renderer/components/chat-context-panel.tsx`): Next request breakdown,
//! Session chips (provider & model marks), and Recorded usage (durable turn totals, billions
//! formatting, cache hit rate and last cache miss).

use std::collections::BTreeSet;

use aiden_composer_core::context_pressure::{
    ChatContextPressure, ContextPressureSource, describe_prompt_cache_miss_source, format_context_token_count,
};
use aiden_json::Value;
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_theme::generated::RADII;
use aiden_ui::components::text::{BadgeColor, badge_colors};
use aiden_ui::{Pal, Type};
use rune::{Color, El, col, el, row, text};

use super::context_breakdown::chart_color;

/// Aggregated durable usage across saved assistant messages (`recordedChatUsage`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordedChatUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
    pub total: u64,
    pub requests: u64,
    pub turns: usize,
    pub assistant_messages: usize,
    pub user_messages: usize,
}

fn non_neg_u64(v: Option<&Value>) -> Option<u64> {
    let n = v?.as_f64()?;
    (n.is_finite() && n >= 0.0).then_some(n.round() as u64)
}

/// Only retained, reported turn totals; deduplicated by message id (`recordedChatUsage`).
pub fn recorded_chat_usage(messages: &[ChatMessage]) -> RecordedChatUsage {
    let mut seen = BTreeSet::new();
    let mut totals = RecordedChatUsage {
        user_messages: messages.iter().filter(|m| m.role == ChatRole::User).count(),
        ..RecordedChatUsage::default()
    };
    for message in messages.iter().filter(|m| m.role == ChatRole::Assistant) {
        if !seen.insert(message.id.as_str()) {
            continue;
        }
        let Some(stats) =
            message.turn_stats.as_ref().or_else(|| message.extra.get("turnStats")).and_then(Value::as_object)
        else {
            continue;
        };
        if stats.get("version").and_then(Value::as_f64) != Some(1.0) {
            continue;
        }
        let Some(usage) = stats.get("usage").and_then(Value::as_object) else {
            continue;
        };
        let (Some(input), Some(output), Some(cache_read), Some(cache_write), Some(total), Some(requests)) = (
            non_neg_u64(usage.get("input")),
            non_neg_u64(usage.get("output")),
            non_neg_u64(usage.get("cacheRead")),
            non_neg_u64(usage.get("cacheWrite")),
            non_neg_u64(usage.get("total")),
            non_neg_u64(usage.get("requests")),
        ) else {
            continue;
        };
        totals.input = totals.input.saturating_add(input);
        totals.output = totals.output.saturating_add(output);
        totals.cache_read = totals.cache_read.saturating_add(cache_read);
        totals.cache_write = totals.cache_write.saturating_add(cache_write);
        totals.total = totals.total.saturating_add(total);
        totals.requests = totals.requests.saturating_add(requests);
        totals.turns += 1;
    }
    totals.assistant_messages = seen.len();
    totals
}

/// Like `formatContextTokenCount`, with billions for long sessions' cumulative totals.
pub fn format_usage_tokens(value: u64) -> String {
    let v = value as f64;
    if v >= 999_950_000.0 {
        let formatted = format!("{:.1}", v / 1_000_000_000.0);
        format!("{}B", formatted.strip_suffix(".0").unwrap_or(&formatted))
    } else {
        format_context_token_count(v)
    }
}

/// Resolves the provider or model icon slug (`ProviderIcon` / `resolveProviderIconSlug`).
pub fn resolve_context_icon_slug(provider_id: &str, model_id: Option<&str>) -> Option<&'static str> {
    let provider = provider_id.trim().to_lowercase();
    let model = model_id.map(|m| m.trim().to_lowercase()).unwrap_or_default();
    if provider == "anthropic" && model.contains("claude") {
        return Some("claude");
    }
    if provider == "xai" && model.contains("grok") {
        return Some("grok");
    }
    let alias = match provider.as_str() {
        "gemini" => Some("google"),
        "azure" => Some("azure-openai-responses"),
        "lm-studio" => Some("lmstudio"),
        "moonshot" => Some("moonshotai"),
        _ => None,
    };
    alias.or_else(|| aiden_icons::provider_logo(&provider).map(|l| l.slug))
}

fn format_grouped(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, ch) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

/// Inputs for [`chat_context_panel`] (`ChatContextDetails`).
#[derive(Debug, Clone)]
pub struct ChatContextDetails {
    pub chat_title: String,
    pub created_at: f64,
    pub updated_at: f64,
    pub messages: Vec<ChatMessage>,
    pub provider_id: Option<String>,
    pub provider_label: String,
    pub model_id: Option<String>,
    pub model_label: String,
    pub pressure: Option<ChatContextPressure>,
    pub compacting: bool,
}

/// What the page around [`chat_context_panel`] adds to the chat's own figures.
pub struct ContextPanelOptions<H> {
    /// The width the panel is drawn in: its two halves stand side by side from 760 points.
    pub width: f32,
    /// The time now, for the prompt cache's countdown.
    pub now_ms: Option<f64>,
    /// "MCP tools by server" is unfolded.
    pub deferred_open: bool,
    pub on_toggle_deferred: Option<fn(&mut H, &mut rune::Tx)>,
    /// `new Date(at).toLocaleString()` in this computer's time zone.
    pub date_time: fn(f64) -> String,
}

/// `Chip`: a grey badge in secondary ink, after its provider's mark when it has one.
fn chip(key: &str, label: &str, icon_slug: Option<&'static str>, p: &Pal, t: &Type) -> El {
    let mut chip = row().key(key).items_center().gap(4.0).px(8.0).py(2.0).radius(RADII.pill).fill(p.control);
    if let Some(slug) = icon_slug {
        let mut mark = el().key(format!("{key}-icon")).description(slug).w(14.0).h(14.0);
        if let Some(glyph) = aiden_ui::components::marks::provider_icon(slug, 14.0, p) {
            mark = mark.child(glyph);
        }
        chip = chip.child(mark);
    }
    chip.child(text(label.to_owned()).font(t.small).color(p.text2).truncate())
}

/// Renders the `ChatContextPanel` (`renderer/components/chat-context-panel.tsx`).
pub fn chat_context_panel<H: 'static>(
    details: Option<&ChatContextDetails>,
    options: &ContextPanelOptions<H>,
    p: &Pal,
    t: &Type,
) -> El {
    let Some(details) = details else {
        return col()
            .key("chat-context-panel")
            .role("region")
            .label("Chat context details")
            .w_full()
            .padding(24.0)
            .child(text("Send a message to inspect this chat’s context.").font(t.small).color(p.text2).wrap());
    };

    let usage = recorded_chat_usage(&details.messages);
    let reported = usage.turns > 0;
    let cache_known = details.pressure.as_ref().is_some_and(|pr| pr.prompt_cache.is_some());
    let last_cache_miss = details.pressure.as_ref().and_then(|pr| pr.last_cache_miss.as_ref());
    let cacheable = usage.cache_read + usage.cache_write + usage.input;
    let cache_active = usage.cache_read + usage.cache_write > 0 || cache_known || last_cache_miss.is_some();
    let cache_percent = if reported && cacheable > 0 && cache_active {
        Some(((usage.cache_read as f64 / cacheable as f64) * 100.0).round() as u64)
    } else {
        None
    };

    // Next request section
    let updated = details.pressure.as_ref().map(|pr| {
        let at = (options.date_time)(pr.computed_at);
        let time = at.split_once(", ").map_or(at.as_str(), |(_, time)| time);
        text(format!("Updated {time}")).key("context-updated").font(t.small).color(p.text3)
    });
    let mut next_section = card("context-next-request", p).child(
        row()
            .w_full()
            .items_baseline()
            .justify_between()
            .gap(12.0)
            .mb(16.0)
            .child(text("Next request").font(t.large_plain).color(p.text))
            .children(updated),
    );
    if let Some(pr) = &details.pressure {
        let source_note = if pr.source == ContextPressureSource::ProviderAnchored {
            "Anchored to provider-reported usage; the breakdown is estimated."
        } else {
            "Estimated from the next request, including your draft."
        };
        let breakdown = super::context_breakdown::context_breakdown_view::<H>(
            pr,
            details.compacting,
            super::context_breakdown::ContextBreakdownLayout::Panel,
            options.now_ms,
            options.deferred_open,
            options.on_toggle_deferred,
            p,
            t,
        );
        next_section =
            next_section.child(breakdown).child(text(source_note).font(t.mini).color(p.text3).wrap().mt(12.0));
    } else {
        next_section = next_section.child(text("Context projection is unavailable.").font(t.small).color(p.text2));
    }

    // Session section
    let provider_slug = details.provider_id.as_deref().and_then(|id| resolve_context_icon_slug(id, None));
    let model_slug = details
        .provider_id
        .as_deref()
        .zip(details.model_id.as_deref())
        .and_then(|(pid, mid)| resolve_context_icon_slug(pid, Some(mid)));
    let provider_label = if details.provider_label.is_empty() { "Unknown provider" } else { &details.provider_label };
    let model_label = if details.model_label.is_empty() { "Unknown model" } else { &details.model_label };
    let title = if details.chat_title.is_empty() { "Untitled chat" } else { &details.chat_title };
    let date = |term: &'static str, at: f64| {
        col()
            .gap(2.0)
            .child(text(term).role("term").font(t.small).color(p.text3))
            .child(text((options.date_time)(at)).role("definition").font(t.small).color(p.text))
    };
    let session_section = card("context-session", p)
        .gap(8.0)
        .child(text("Session").font(t.large_plain).color(p.text))
        .child(text(title.to_owned()).font(t.large_strong).color(p.text).wrap())
        .child(
            row()
                .w_full()
                .flex_wrap()
                .gap(6.0)
                .child(chip("context-session-provider-chip", provider_label, provider_slug, p, t))
                .child(chip("context-session-model-chip", model_label, model_slug, p, t))
                .child(chip(
                    "context-session-counts-chip",
                    &format!(
                        "{} user · {} assistant",
                        format_grouped(usage.user_messages as u64),
                        format_grouped(usage.assistant_messages as u64)
                    ),
                    None,
                    p,
                    t,
                )),
        )
        .child(
            // `gap-x-8 gap-y-3`.
            row()
                .w_full()
                .flex_wrap()
                .gaps(12.0, 32.0)
                .mt(4.0)
                .child(date("Created", details.created_at))
                .child(date("Last activity", details.updated_at)),
        );

    // Recorded usage section
    let mut usage_header = row()
        .w_full()
        .justify_between()
        .items_baseline()
        .child(text("Recorded usage").font(t.large_plain).color(p.text));
    if reported {
        let req_noun = if usage.requests == 1 { "request" } else { "requests" };
        usage_header = usage_header
            .child(text(format!("{} {req_noun}", format_grouped(usage.requests))).font(t.small).color(p.text3));
    }
    let mut usage_section = card("context-recorded-usage", p).gap(8.0).child(usage_header);
    let parts = usage_parts(&usage, p);

    if reported {
        let mut headline = row()
            .w_full()
            .items_baseline()
            .gap(8.0)
            .child(text(format_usage_tokens(usage.total)).key("context-usage-total").font(t.heading1).color(p.text))
            .child(text("tokens").font(t.regular).color(p.text2));
        if let Some(pct) = cache_percent {
            // A share is good news only above nothing.
            let (fill, ink) = if pct > 0 { badge_colors(BadgeColor::Green, p) } else { (p.control, p.text2) };
            headline =
                headline.child(el().grow(1.0)).child(row().px(8.0).py(2.0).radius(RADII.pill).fill(fill).child(
                    text(format!("{pct}% from cache")).key("context-usage-cache-badge").font(t.small).color(ink),
                ));
        }
        usage_section = usage_section.child(headline);
    }

    if let Some(miss) = last_cache_miss {
        usage_section = usage_section.child(
            text(format!("Cache missed: {}", describe_prompt_cache_miss_source(&miss.source)))
                .key("context-usage-cache-miss")
                .font(t.mini)
                .color(p.text3),
        );
    }

    if reported && parts.iter().any(|part| part.tokens > 0) {
        let label: Vec<String> =
            parts.iter().map(|part| format!("{} {}", part.label, format_grouped(part.tokens))).collect();
        let mut bar =
            row().key("context-usage-bar").role("img").label(label.join(", ")).w_full().h(8.0).gap(2.0).mt(4.0);
        for part in parts.iter().filter(|part| part.tokens > 0) {
            bar = bar.child(el().h(8.0).w(0.0).min_w(4.0).grow(part.tokens as f32).radius(RADII.pill).fill(part.fill));
        }
        usage_section = usage_section.child(bar);
    }

    if !reported {
        let empty_msg = if usage.assistant_messages > 0 {
            "This provider hasn't reported token usage for this chat."
        } else {
            "Usage appears after the first reply."
        };
        usage_section = usage_section.child(text(empty_msg).font(t.small).color(p.text2).wrap());
    } else {
        // `dt` with its dot, or indented to where the dots' names start.
        let dl_row = |term: &str, val: String, dot: Option<Color>, muted: bool| {
            let mut name = row().items_center().gap(8.0);
            name = match dot {
                Some(fill) => name.child(el().w(8.0).h(8.0).radius(RADII.pill).fill(fill)),
                None => name.pl(16.0),
            };
            row()
                .w_full()
                .justify_between()
                .gap(16.0)
                .child(name.child(text(term.to_owned()).font(t.small).color(if muted { p.text3 } else { p.text2 })))
                .child(text(val).font(t.small).color(if muted { p.text3 } else { p.text }))
        };
        let mut list = col().w_full().gap(6.0).mt(4.0);
        for part in &parts {
            list = list.child(dl_row(part.label, format_grouped(part.tokens), Some(part.fill), false));
        }
        usage_section = usage_section
            .child(
                list.child(dl_row("Total reported tokens", format_grouped(usage.total), None, false))
                    .child(dl_row("Reasoning tokens", "Unavailable".to_owned(), None, true))
                    .child(dl_row("Total cost", "Unavailable".to_owned(), None, true)),
            )
            .child(
                text(format!(
                    "Reported by {} of {} saved assistant turns. Repeated requests count each time; live work and subagents are not included.",
                    usage.turns, usage.assistant_messages
                ))
                .font(t.mini)
                .color(p.text3)
                .wrap()
                .mt(4.0),
            );
    }

    // `@min-[760px]:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)]`.
    let wide = options.width >= 760.0;
    let half = |share: f32| if wide { col().w(0.0).min_w(0.0).grow(share) } else { col().w_full() };
    if wide { row().items_start() } else { col() }
        .key("chat-context-panel")
        .role("region")
        .label("Chat context details")
        .w_full()
        .gap(16.0)
        .child(half(1.2).child(next_section))
        .child(half(1.0).gap(16.0).child(session_section).child(usage_section))
}

/// A `rounded-card bg-well p-4` section.
fn card(key: &'static str, p: &Pal) -> El {
    col().key(key).w_full().padding(16.0).radius(RADII.card).fill(p.well)
}

/// One of `USAGE_PARTS`: a share of the recorded tokens and its colour.
struct UsagePart {
    label: &'static str,
    tokens: u64,
    fill: Color,
}

fn usage_parts(usage: &RecordedChatUsage, p: &Pal) -> [UsagePart; 4] {
    let input = chart_color(1, p);
    [
        // Faded: the same words as the input, only read from the cache.
        UsagePart { label: "Cache read", tokens: usage.cache_read, fill: input.alpha(input.a * 0.4) },
        UsagePart { label: "Input (excluding cache)", tokens: usage.input, fill: input },
        UsagePart { label: "Cache write", tokens: usage.cache_write, fill: chart_color(6, p) },
        UsagePart { label: "Output", tokens: usage.output, fill: chart_color(5, p) },
    ]
}
