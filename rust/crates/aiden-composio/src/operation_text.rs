//! Composio operation text formatting and approval summaries.
//!
//! Port of `main/services/composio-operation-text.ts`.

use serde_json::Value;

const MAX_SLUGS: usize = 20;
const SHOWN_SLUGS: usize = 3;
const MULTI_EXECUTE: &str = "COMPOSIO_MULTI_EXECUTE_TOOL";

const REMEMBERABLE_META_OPERATIONS: &[&str] =
    &["COMPOSIO_SEARCH_TOOLS", "COMPOSIO_GET_TOOL_SCHEMAS", "COMPOSIO_WAIT_FOR_CONNECTIONS"];

fn is_valid_slug(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.is_empty() || bytes.len() > 128 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric() && bytes[1..].iter().all(|b| b.is_ascii_alphanumeric() || *b == b'_')
}

fn meta_label(upper: &str) -> Option<&'static str> {
    match upper {
        "COMPOSIO_SEARCH_TOOLS" => Some("Search for the right app action"),
        "COMPOSIO_GET_TOOL_SCHEMAS" => Some("Read how app actions work"),
        "COMPOSIO_MANAGE_CONNECTIONS" => Some("Connect or manage an app account"),
        "COMPOSIO_WAIT_FOR_CONNECTIONS" => Some("Wait for an app sign-in"),
        "COMPOSIO_REMOTE_WORKBENCH" => Some("Run code in Composio's workbench"),
        "COMPOSIO_REMOTE_BASH_TOOL" => Some("Run a command in Composio's workbench"),
        "COMPOSIO_PROXY_EXECUTE" => Some("Call an app's API directly"),
        _ => None,
    }
}

fn toolkit_name(prefix: &str) -> Option<&'static str> {
    match prefix {
        "GMAIL" => Some("Gmail"),
        "GOOGLECALENDAR" => Some("Google Calendar"),
        "GOOGLEDRIVE" => Some("Google Drive"),
        "GOOGLEDOCS" => Some("Google Docs"),
        "GOOGLESHEETS" => Some("Google Sheets"),
        "GOOGLEMEET" => Some("Google Meet"),
        "GOOGLETASKS" => Some("Google Tasks"),
        "OUTLOOK" => Some("Outlook"),
        "MICROSOFT_TEAMS" => Some("Microsoft Teams"),
        "ONE_DRIVE" | "ONEDRIVE" => Some("OneDrive"),
        "SHAREPOINT" => Some("SharePoint"),
        "GITHUB" => Some("GitHub"),
        "GITLAB" => Some("GitLab"),
        "HUBSPOT" => Some("HubSpot"),
        "LINKEDIN" => Some("LinkedIn"),
        "YOUTUBE" => Some("YouTube"),
        "WHATSAPP" => Some("WhatsApp"),
        "CLICKUP" => Some("ClickUp"),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ComposioCallShape {
    Describe,
    Call { tool: String, slugs: Vec<String>, unbounded: bool },
}

pub fn composio_call_shape(args: &Value) -> Option<ComposioCallShape> {
    let input = args.as_object()?;
    if input.get("action").and_then(Value::as_str) == Some("describe") {
        return Some(ComposioCallShape::Describe);
    }
    if input.get("action").and_then(Value::as_str) != Some("call") {
        return None;
    }
    let raw_tool = input.get("tool").and_then(Value::as_str)?;
    if !is_valid_slug(raw_tool) {
        return None;
    }
    let tool = raw_tool.to_uppercase();
    if tool != MULTI_EXECUTE {
        let unbounded = !REMEMBERABLE_META_OPERATIONS.contains(&tool.as_str());
        return Some(ComposioCallShape::Call { tool, slugs: vec![], unbounded });
    }
    let tools =
        input.get("arguments").and_then(Value::as_object).and_then(|a| a.get("tools")).and_then(Value::as_array);
    let mut slugs = Vec::new();
    let mut readable = tools.is_some_and(|t| !t.is_empty() && t.len() <= MAX_SLUGS);
    if readable && let Some(items) = tools {
        for item in items {
            let Some(slug) = item.as_object().and_then(|o| o.get("tool_slug")).and_then(Value::as_str) else {
                readable = false;
                break;
            };
            if !is_valid_slug(slug) {
                readable = false;
                break;
            }
            slugs.push(slug.to_uppercase());
        }
    }
    let final_slugs = if readable { slugs } else { vec![] };
    let unbounded = !readable || final_slugs.iter().any(|s| s.starts_with("COMPOSIO_"));
    Some(ComposioCallShape::Call { tool, slugs: final_slugs, unbounded })
}

pub fn composio_classified_operations(shape: Option<&ComposioCallShape>) -> Vec<String> {
    match shape {
        Some(ComposioCallShape::Call { tool, slugs, .. }) => {
            if slugs.is_empty() {
                vec![tool.clone()]
            } else {
                slugs.clone()
            }
        }
        _ => vec![],
    }
}

fn sentence_case(words: &[&str]) -> String {
    let text = words.join(" ").to_lowercase();
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => String::new(),
    }
}

/// `GMAIL_FETCH_EMAILS` reads `"Gmail: Fetch emails"`.
pub fn composio_action_label(slug: &str) -> String {
    let upper = slug.to_uppercase();
    if let Some(label) = meta_label(&upper) {
        return label.to_owned();
    }
    let parts: Vec<&str> = upper.split('_').filter(|p| !p.is_empty()).collect();
    if parts.len() >= 2 {
        for len in (1..=2.min(parts.len() - 1)).rev() {
            let prefix = parts[..len].join("_");
            if let Some(name) = toolkit_name(&prefix) {
                return format!("{name}: {}", sentence_case(&parts[len..]));
            }
        }
        return format!("{}: {}", sentence_case(&parts[..1]), sentence_case(&parts[1..]));
    }
    sentence_case(&parts)
}

pub fn composio_approval_summary(args: &Value) -> String {
    let Some(shape) = composio_call_shape(args) else {
        return "Composio \u{00B7} An app action".to_owned();
    };
    match shape {
        ComposioCallShape::Describe => "Composio \u{00B7} See which app actions are available".to_owned(),
        ComposioCallShape::Call { tool, slugs, .. } => {
            if tool == MULTI_EXECUTE {
                if slugs.is_empty() {
                    return "Composio \u{00B7} Run app actions".to_owned();
                }
                let shown: Vec<String> = slugs.iter().take(SHOWN_SLUGS).map(|s| composio_action_label(s)).collect();
                let more = slugs.len().saturating_sub(shown.len());
                if more > 0 {
                    format!("Composio \u{00B7} {}, and {more} more", shown.join(", "))
                } else {
                    format!("Composio \u{00B7} {}", shown.join(", "))
                }
            } else {
                format!("Composio \u{00B7} {}", composio_action_label(&tool))
            }
        }
    }
}
