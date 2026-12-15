//! The approval of a Bot's browser call (`main/services/bot-runtime/bot-browser-approval.ts`).

use std::sync::Arc;

use aiden_bots::rules::classify::{BotClassifiableAction as ClassifiedAction, BrowserField};
use aiden_bots::rules::words::LOCKED_CLASSES;
use aiden_browser::credential_boundary::{BROWSER_HELD_TAB_REFUSED, assert_boundary_selector};
use aiden_browser::policies::{
    BrowserApprovalTarget, BrowserToolApproval, assert_browser_tool_approval, prepare_browser_tool_approval,
};
use aiden_browser::types::BrowserHoldReason;
use serde_json::{Value, json};

use crate::bot_approvals::BotApprovalRequirement;
use crate::bot_browser_types::{BrowserFieldProbe, BrowserProbeTarget};
use crate::contracts::is_bot_handoff_open_url;
use crate::error::{BotError, BotResult};
use crate::tools::{BotHandoffOpen, BotLiveApproval, BotToolCallCheck};

/// The Bot browser tools that ask the person before they run.
pub const BOT_BROWSER_ASKING_TOOLS: [&str; 3] = ["browser_click", "browser_type", "browser_press"];

/// The browser approval port (`BotBrowserApprovalPort`).
pub trait BotBrowserApprovalPort: Send + Sync {
    /// The tab a call without `tabId` acts on.
    fn current_tab_id(&self) -> Option<String>;
    /// Why the person holds `tab_id`, if they do.
    fn held_reason(&self, tab_id: &str) -> Option<BrowserHoldReason>;
    /// The live approval target.
    fn approval_target(&self, tab_id: &str) -> BrowserApprovalTarget;
    /// Probe the targeted element.
    fn probe(
        &self,
        tab_id: &str,
        target: BrowserProbeTarget,
        call_id: &str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = BotResult<Option<BrowserFieldProbe>>> + Send>>;
    /// Bind the approved call to its execution.
    fn authorize(&self, call_id: &str, approval: BrowserToolApproval, args: Value);
}

fn record(value: &Value) -> serde_json::Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn bounded(text: &str, maximum: usize) -> String {
    let characters: Vec<char> = text.chars().collect();
    if characters.len() <= maximum {
        text.to_owned()
    } else {
        format!("{}…", characters.into_iter().take(maximum.saturating_sub(1)).collect::<String>())
    }
}

fn string_field<'a>(args: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    args.get(key).and_then(Value::as_str).filter(|value| !value.is_empty())
}

fn key_chord(args: &serde_json::Map<String, Value>) -> Option<String> {
    let key = string_field(args, "key")?;
    let modifiers: Vec<&str> = args
        .get("modifiers")
        .and_then(Value::as_array)
        .map(|values| values.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default();
    let mut parts: Vec<&str> = modifiers;
    parts.push(key);
    Some(parts.join("+"))
}

fn described(args: &serde_json::Map<String, Value>) -> Option<String> {
    if let Some(named) = string_field(args, "locator").or_else(|| string_field(args, "selector")) {
        return Some(bounded(named, 120));
    }
    if let (Some(x), Some(y)) = (args.get("x").and_then(Value::as_f64), args.get("y").and_then(Value::as_f64)) {
        return Some(format!("the point {}, {}", x.round() as i64, y.round() as i64));
    }
    None
}

/// `botBrowserApprovalSummary`.
pub fn bot_browser_approval_summary(tool_name: &str, args: &Value, url: &str, hide_text: bool) -> String {
    let args = record(args);
    let target = described(&args);
    let action = match tool_name {
        "browser_click" => match target {
            None => "Click in its browser".to_owned(),
            Some(target) => format!("Click {target} in its browser"),
        },
        "browser_type" => {
            let text = args.get("text").and_then(Value::as_str).unwrap_or("");
            let typed = if text.is_empty() {
                "Clear".to_owned()
            } else if hide_text {
                "Type into".to_owned()
            } else {
                let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
                format!("Type “{}” into", bounded(&collapsed, 160))
            };
            format!("{typed} {} in its browser", target.unwrap_or_else(|| "the focused field".to_owned()))
        }
        "browser_press" => format!("Press {} in its browser", key_chord(&args).unwrap_or_else(|| "a key".to_owned())),
        _ => format!("{} in its browser", tool_name),
    };
    format!("{action}\n{url}")
}

fn probe_target(tool_name: &str, args: &serde_json::Map<String, Value>) -> BrowserProbeTarget {
    let locator = string_field(args, "locator").map(str::to_owned);
    let selector = string_field(args, "selector").map(str::to_owned);
    if tool_name == "browser_press" {
        return BrowserProbeTarget { focused: Some(true), ..Default::default() };
    }
    if tool_name == "browser_type" {
        return if locator.is_some() {
            BrowserProbeTarget { locator, ..Default::default() }
        } else if selector.is_some() {
            BrowserProbeTarget { selector, ..Default::default() }
        } else {
            BrowserProbeTarget { focused: Some(true), ..Default::default() }
        };
    }
    if locator.is_some() {
        return BrowserProbeTarget { locator, click: Some(true), ..Default::default() };
    }
    if selector.is_some() {
        return BrowserProbeTarget { selector, click: Some(true), ..Default::default() };
    }
    if let (Some(x), Some(y)) = (args.get("x").and_then(Value::as_f64), args.get("y").and_then(Value::as_f64)) {
        return BrowserProbeTarget { x: Some(x), y: Some(y), click: Some(true), ..Default::default() };
    }
    BrowserProbeTarget { click: Some(true), ..Default::default() }
}

/// `botBrowserApproval`.
pub async fn bot_browser_approval(
    tool_name: &str,
    call: &BotToolCallCheck,
    port: Arc<dyn BotBrowserApprovalPort>,
) -> BotResult<BotLiveApproval> {
    if !BOT_BROWSER_ASKING_TOOLS.contains(&tool_name) {
        return Ok(BotLiveApproval { approval: None, ..Default::default() });
    }
    let args = record(&call.args);
    assert_boundary_selector(string_field(&args, "locator")).map_err(BotError::new)?;
    assert_boundary_selector(string_field(&args, "selector")).map_err(BotError::new)?;
    let tab_id = string_field(&args, "tabId")
        .map(str::to_owned)
        .or_else(|| port.current_tab_id())
        .ok_or_else(|| BotError::new("No current browser tab is available. Call browser_open first."))?;
    if port.held_reason(&tab_id).is_some() {
        return Err(BotError::new(BROWSER_HELD_TAB_REFUSED));
    }
    let mut pinned_map = args.clone();
    pinned_map.insert("tabId".into(), json!(tab_id));
    let pinned = Value::Object(pinned_map);
    let approval = prepare_browser_tool_approval(tool_name, &pinned, port.approval_target(&tab_id))
        .map_err(|error| BotError::new(error.to_string()))?;
    let field = port.probe(&tab_id, probe_target(tool_name, &args), &call.call_id).await?;
    let locator = string_field(&args, "locator").map(str::to_owned);
    let selector = string_field(&args, "selector").map(str::to_owned);
    let key = if tool_name == "browser_press" { key_chord(&args) } else { None };
    let rules_action = ClassifiedAction::Browser {
        tool: tool_name.to_owned(),
        url: Some(approval.target.url.clone()),
        locator,
        selector,
        key,
        field: field.as_ref().map(BrowserFieldProbe::to_classifier).map(|field| BrowserField {
            tag: field.tag,
            input_type: field.input_type,
            autocomplete: field.autocomplete,
            role: field.role,
            accessible_name: field.accessible_name,
            form_action_host: field.form_action_host,
        }),
    };
    let secret = field.is_none()
        || aiden_bots::rules::classify::classify_bot_action(&rules_action, &[])
            .classes
            .iter()
            .any(|class| LOCKED_CLASSES.contains(class));
    let page = approval.target.url.clone();
    let summary = bot_browser_approval_summary(tool_name, &call.args, &page, secret);
    let approval_for_allow = approval.clone();
    let tool_name_owned = tool_name.to_owned();
    let pinned_for_allow = pinned.clone();
    let tab_for_allow = tab_id.clone();
    let call_id = call.call_id.clone();
    let port_for_allow = Arc::clone(&port);
    let on_allow: Arc<dyn Fn() -> BotResult<()> + Send + Sync> = Arc::new(move || {
        let current = port_for_allow.approval_target(&tab_for_allow);
        assert_browser_tool_approval(&approval_for_allow, &tool_name_owned, &pinned_for_allow, &current)
            .map_err(|error| BotError::new(error.to_string()))?;
        port_for_allow.authorize(&call_id, approval_for_allow.clone(), pinned_for_allow.clone());
        Ok(())
    });
    Ok(BotLiveApproval {
        approval: Some(BotApprovalRequirement { summary, on_allow: Some(on_allow), ..Default::default() }),
        action: Some(rules_action),
        open: if is_bot_handoff_open_url(&page) { Some(BotHandoffOpen { url: page }) } else { None },
        browser_target: Some(approval.target.clone()),
        summary: None,
        explicit_only: false,
    })
}
