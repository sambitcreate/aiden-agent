//! Display helpers for model rows and the detail card: `model-list-panel.tsx`'s formatters,
//! `renderer/lib/model-details.ts`, `renderer/shared/provider-deployment.ts`'s label,
//! `list-limit.ts` and `resultCountMessage`. Everything here is display-only: a list price never
//! changes limits, routing, ordering or which models can be chosen.

use aiden_json::Value;
use aiden_provider_prefs::model_picker_data::ModelEntry;
use aiden_provider_prefs::types::ModelInfo;

/// `ACP_HARNESS_PROVIDER_IDS`.
pub const ACP_HARNESS_PROVIDER_IDS: [&str; 1] = ["antigravity"];

/// `isAcpHarnessProvider`.
pub fn is_acp_harness_provider(provider_id: &str) -> bool {
    ACP_HARNESS_PROVIDER_IDS.contains(&provider_id)
}

/// `providerDeploymentLabel`: (tag, description).
pub fn provider_deployment_label(provider_id: &str, is_local: bool) -> (&'static str, &'static str) {
    if is_acp_harness_provider(provider_id) {
        ("Agent", "Deployment agent on this computer")
    } else if is_local {
        ("Local", "Deployment local")
    } else {
        ("Hosted", "Deployment hosted")
    }
}

/// `deploymentSuffix`.
pub fn deployment_suffix(entry: &ModelEntry) -> String {
    format!(" · {}", provider_deployment_label(&entry.provider_id, entry.is_local).0)
}

fn trim_number(value: f64) -> String {
    if value.fract() == 0.0 { format!("{value}") } else { format!("{value:.1}") }
}

/// `formatTokens`: "128K", "1.5M".
pub fn format_tokens(value: Option<f64>) -> Option<String> {
    let value = value.filter(|v| v.is_finite() && *v != 0.0)?;
    Some(if value >= 1_000_000.0 {
        format!("{}M", trim_number(value / 1_000_000.0))
    } else if value >= 1_000.0 {
        format!("{}K", trim_number(value / 1_000.0))
    } else {
        aiden_json::js_number_to_string(value)
    })
}

fn capitalize(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or_else(String::new, |f| f.to_uppercase().chain(c).collect())
}

/// `formatInputs`.
pub fn format_inputs(info: Option<&ModelInfo>) -> String {
    let Some(info) = info.filter(|i| i.matched) else { return "Not listed".into() };
    let inputs: Vec<String> = match (&info.input_modalities, info.vision) {
        (Some(m), _) if !m.is_empty() => m.clone(),
        (_, Some(true)) => vec!["text".into(), "image".into()],
        (_, Some(false)) => vec!["text".into()],
        _ => Vec::new(),
    };
    if inputs.is_empty() {
        return "Unknown".into();
    }
    inputs.iter().map(|i| capitalize(i)).collect::<Vec<_>>().join(", ")
}

/// `formatCapabilities`.
pub fn format_capabilities(info: Option<&ModelInfo>) -> String {
    let Some(info) = info.filter(|i| i.matched) else { return "Not listed".into() };
    let caps: Vec<&str> = [
        (info.reasoning == Some(true), "Reasoning"),
        (info.tool_call == Some(true), "Tools"),
        (info.vision == Some(true), "Vision"),
        (info.open_weights == Some(true), "Open weights"),
    ]
    .into_iter()
    .filter_map(|(on, name)| on.then_some(name))
    .collect();
    if !caps.is_empty() {
        return caps.join(", ");
    }
    let known = [info.reasoning, info.tool_call, info.vision, info.open_weights].iter().any(Option::is_some);
    if known { "Standard generation".into() } else { "Unknown".into() }
}

/// `describeModel`: the row's screen-reader description, before its Pin sentence.
pub fn describe_model(entry: &ModelEntry) -> String {
    let info = entry.info.as_ref();
    let mut details = vec![
        format!("Provider {}", entry.provider_label),
        provider_deployment_label(&entry.provider_id, entry.is_local).1.to_owned(),
        format!("Inputs {}", format_inputs(info)),
        format!("Capabilities {}", format_capabilities(info)),
    ];
    if let Some(c) = format_tokens(info.and_then(|i| i.context_length)) {
        details.push(format!("Context {c} tokens"));
    }
    if let Some(o) = format_tokens(info.and_then(|i| i.output_limit)) {
        details.push(format!("Maximum output {o} tokens"));
    }
    details.push(format!("Model ID {}", entry.model));
    details.join(". ")
}

/// `catalogProviderSlug`.
pub fn catalog_provider_slug(provider_id: &str) -> Option<&'static str> {
    Some(match provider_id {
        "openai" | "openai-codex" => "openai",
        "anthropic" => "anthropic",
        "gemini" | "google" => "google",
        "deepseek" => "deepseek",
        "moonshot" | "moonshotai" => "moonshotai",
        "xai" => "xai",
        "mistral" => "mistral",
        "minimax" => "minimax",
        "zai" => "zai",
        "nvidia" => "nvidia",
        _ => return None,
    })
}

/// `showsListPrice`: hosted, per-token providers models.dev lists.
pub fn shows_list_price(entry: &ModelEntry) -> bool {
    !entry.is_local && entry.provider_id != "openai-codex" && catalog_provider_slug(&entry.provider_id).is_some()
}

fn format_dollars(value: f64) -> String {
    if value > 0.0 && value < 0.01 {
        let digits = (2 - value.log10().floor() as i32).max(0) as usize;
        let rounded: f64 = format!("{value:.digits$}").parse().unwrap_or(value);
        return format!("${}", aiden_json::js_number_to_string(rounded));
    }
    if value < 1.0 {
        return format!("${value:.2}");
    }
    let rounded: f64 = format!("{value:.2}").parse().unwrap_or(value);
    format!("${}", aiden_json::js_number_to_string(rounded))
}

/// `formatListPrice`: models.dev list price per 1M tokens.
pub fn format_list_price(cost: Option<&Value>) -> Option<String> {
    let input = cost.and_then(|c| c.get("input")).and_then(Value::as_f64);
    let output = cost.and_then(|c| c.get("output")).and_then(Value::as_f64);
    match (input, output) {
        (None, None) => None,
        (Some(i), Some(o)) if i == 0.0 && o == 0.0 => Some("Free".into()),
        (Some(i), Some(o)) if i == 0.0 || o == 0.0 => {
            let side = |v: f64, name: &str| {
                if v == 0.0 { format!("Free {name}") } else { format!("{} {name}", format_dollars(v)) }
            };
            Some(format!("{} / {} per 1M", side(i, "in"), side(o, "out")))
        }
        (Some(i), Some(o)) => Some(format!("{} / {} per 1M", format_dollars(i), format_dollars(o))),
        (Some(v), None) | (None, Some(v)) => {
            let side = if input.is_some() { "in" } else { "out" };
            Some(if v == 0.0 { format!("Free {side}") } else { format!("{} {side} per 1M", format_dollars(v)) })
        }
    }
}

/// `resultCountMessage`.
pub fn result_count_message(count: usize, query: &str) -> String {
    if query.trim().is_empty() {
        String::new()
    } else if count == 0 {
        "No results".into()
    } else {
        format!("{count} result{}", if count == 1 { "" } else { "s" })
    }
}

/// `showMoreLabel`: (title, detail, accessible label).
pub fn show_more_label(hidden: usize, page: usize) -> (String, String, String) {
    let title = format!("Show {} more", aiden_shared::js::locale_integer(hidden.min(page) as f64));
    let detail = format!("{} not shown", aiden_shared::js::locale_integer(hidden as f64));
    let label = format!("{title}, {detail}");
    (title, detail, label)
}

/// `limitRows`: the first `limit` rows across `sections`, keeping each section together, plus
/// any later row `keep` asks for. Returns the shown sections, the hidden count and the first
/// hidden row.
pub fn limit_rows<T: Clone>(
    sections: &[Vec<T>],
    limit: usize,
    keep: impl Fn(&T) -> bool,
) -> (Vec<Vec<T>>, usize, Option<T>) {
    let mut index = 0;
    let mut hidden = 0;
    let mut next = None;
    let shown = sections
        .iter()
        .map(|rows| {
            rows.iter()
                .filter(|row| {
                    let take = index < limit || keep(row);
                    index += 1;
                    if !take {
                        hidden += 1;
                        if next.is_none() {
                            next = Some((*row).clone());
                        }
                    }
                    take
                })
                .cloned()
                .collect()
        })
        .collect();
    (shown, hidden, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_and_prices_read_like_the_card() {
        assert_eq!(format_tokens(Some(128_000.0)).as_deref(), Some("128K"));
        assert_eq!(format_tokens(Some(1_500_000.0)).as_deref(), Some("1.5M"));
        assert_eq!(format_tokens(Some(512.0)).as_deref(), Some("512"));
        let cost = aiden_json::json!({ "input": 3, "output": 15 });
        assert_eq!(format_list_price(Some(&cost)).as_deref(), Some("$3 / $15 per 1M"));
        let cheap = aiden_json::json!({ "input": 0.0042, "output": 0 });
        assert_eq!(format_list_price(Some(&cheap)).as_deref(), Some("$0.0042 in / Free out per 1M"));
        let mid = aiden_json::json!({ "input": 0.15, "output": 2.5 });
        assert_eq!(format_list_price(Some(&mid)).as_deref(), Some("$0.15 / $2.5 per 1M"));
    }

    #[test]
    fn show_more_names_the_page_and_the_rest() {
        assert_eq!(show_more_label(30, 100).2, "Show 30 more, 30 not shown");
        assert_eq!(show_more_label(1_230, 100).2, "Show 100 more, 1,230 not shown");
    }
}
