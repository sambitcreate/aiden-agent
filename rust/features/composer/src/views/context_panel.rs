//! `ChatContextPanel` (`renderer/components/chat-context-panel.tsx`): Next request breakdown,
//! Session chips (provider & model marks), and Recorded usage (durable turn totals, billions
//! formatting, cache hit rate and last cache miss).

use std::collections::BTreeSet;

use aiden_composer_core::context_pressure::{
    ChatContextPressure, ContextPressureSource, context_pressure_percent, describe_prompt_cache_miss_source,
    format_context_token_count,
};
use aiden_json::Value;
use aiden_protocol::{ChatMessage, ChatRole};
use aiden_theme::generated::RADII;
use aiden_ui::{Pal, Type};
use rune::{El, col, el, row, text};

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
pub fn chat_context_panel(details: Option<&ChatContextDetails>, p: &Pal, t: &Type) -> El {
    let Some(details) = details else {
        return col()
            .key("chat-context-panel")
            .role("region")
            .label("Chat context details")
            .w_full()
            .padding(16.0)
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
    let mut next_section = col()
        .key("context-next-request")
        .w_full()
        .padding(16.0)
        .gap(10.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(text("Next request").font(t.small_strong).color(p.text));
    if let Some(pr) = &details.pressure {
        let pct = context_pressure_percent(pr.percent_of_usable_input).round() as u64;
        let free_pct = 100u64.saturating_sub(pct.min(100));
        let tile_grid = el()
            .key("environment-context-tile-grid")
            .role("img")
            .label(format!("Context usage: {pct}% used, Free space {free_pct}%"))
            .w_full()
            .h(48.0)
            .radius(RADII.card)
            .fill(p.control);
        let category_list = col()
            .key("environment-context-category-list")
            .role("list")
            .label("Context by category")
            .w_full()
            .gap(6.0)
            .child(
                row()
                    .role("listitem")
                    .w_full()
                    .justify_between()
                    .child(text("Used").font(t.small).color(p.text))
                    .child(text(format!("{} tokens", pr.context_tokens.round() as u64)).font(t.small).color(p.text2)),
            )
            .child(
                row()
                    .role("listitem")
                    .w_full()
                    .justify_between()
                    .child(text("Free space").font(t.small).color(p.text))
                    .child(
                        text(format!("{} tokens", (pr.context_window - pr.context_tokens).max(0.0).round() as u64))
                            .font(t.small)
                            .color(p.text2),
                    ),
            );
        let source_note = if pr.source == ContextPressureSource::ProviderAnchored {
            "Anchored to provider-reported usage; the breakdown is estimated."
        } else {
            "Estimated from the next request, including your draft."
        };
        next_section = next_section
            .child(
                row()
                    .w_full()
                    .justify_between()
                    .child(text(format!("{pct}% used")).font(t.small_strong).color(p.text))
                    .child(
                        text(format!(
                            "~{} of {} usable",
                            format_context_token_count(pr.context_tokens),
                            format_context_token_count(pr.input_budget_tokens)
                        ))
                        .font(t.small)
                        .color(p.text2),
                    ),
            )
            .child(tile_grid)
            .child(category_list)
            .child(text(source_note).font(t.mini).color(p.text3).wrap());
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
    let session_section = col()
        .key("context-session")
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(text("Session").font(t.small_strong).color(p.text))
        .child(text(title.to_owned()).font(t.small_strong).color(p.text).wrap())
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
        );

    // Recorded usage section
    let mut usage_header = row()
        .w_full()
        .justify_between()
        .items_center()
        .child(text("Recorded usage").font(t.small_strong).color(p.text));
    if reported {
        let req_noun = if usage.requests == 1 { "request" } else { "requests" };
        usage_header = usage_header
            .child(text(format!("{} {req_noun}", format_grouped(usage.requests))).font(t.small).color(p.text3));
    }
    let mut usage_section = col()
        .key("context-recorded-usage")
        .w_full()
        .padding(16.0)
        .gap(8.0)
        .radius(RADII.card)
        .fill(p.well)
        .child(usage_header);

    if reported {
        let mut headline = row()
            .w_full()
            .items_center()
            .gap(8.0)
            .child(text(format_usage_tokens(usage.total)).key("context-usage-total").font(t.large_strong).color(p.text))
            .child(text("tokens").font(t.small).color(p.text2));
        if let Some(pct) = cache_percent {
            headline = headline.child(el().grow(1.0)).child(
                text(format!("{pct}% from cache")).key("context-usage-cache-badge").font(t.small).color(if pct > 0 {
                    p.support[0].fill
                } else {
                    p.text2
                }),
            );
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

    if !reported {
        let empty_msg = if usage.assistant_messages > 0 {
            "This provider hasn't reported token usage for this chat."
        } else {
            "Usage appears after the first reply."
        };
        usage_section = usage_section.child(text(empty_msg).font(t.small).color(p.text2).wrap());
    } else {
        let dl_row = |term: &str, val: String, muted: bool| {
            row()
                .w_full()
                .justify_between()
                .gap(12.0)
                .child(text(term.to_owned()).font(t.small).color(if muted { p.text3 } else { p.text2 }))
                .child(text(val).font(t.small).color(if muted { p.text3 } else { p.text }))
        };
        usage_section = usage_section
            .child(dl_row("Cache read", format_grouped(usage.cache_read), false))
            .child(dl_row("Input (excluding cache)", format_grouped(usage.input), false))
            .child(dl_row("Cache write", format_grouped(usage.cache_write), false))
            .child(dl_row("Output", format_grouped(usage.output), false))
            .child(dl_row("Total reported tokens", format_grouped(usage.total), false))
            .child(dl_row("Reasoning tokens", "Unavailable".to_owned(), true))
            .child(dl_row("Total cost", "Unavailable".to_owned(), true))
            .child(
                text(format!(
                    "Reported by {} of {} saved assistant turns. Repeated requests count each time; live work and subagents are not included.",
                    usage.turns, usage.assistant_messages
                ))
                .font(t.mini)
                .color(p.text3)
                .wrap(),
            );
    }

    col()
        .key("chat-context-panel")
        .role("region")
        .label("Chat context details")
        .w_full()
        .gap(12.0)
        .child(next_section)
        .child(session_section)
        .child(usage_section)
}
