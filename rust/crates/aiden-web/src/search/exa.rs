//! The hosted Exa MCP route (port of `main/services/web-search-exa-core.ts`): request contract,
//! response parsing and error mapping. No I/O here; see [`super::ExaAdapter`] for the transport.

use aiden_json::{Object, Value};

use super::kit::{
    Body, CoreError, CoreErrorCategory, FormattedOptions, LengthUnit, MCP_MAX_SSE_EVENTS, RESULTS_DEFAULT_COUNT,
    bound_str, bound_text, classify_http_status, classify_transport_failure, core_error, decode_body,
    is_valid_result_count, parse_api_key, parse_formatted_results, parse_mcp_candidates, parse_query,
    validate_result_url,
};

/// Fixed origin.
pub const EXA_MCP_ORIGIN: &str = "https://mcp.exa.ai";
/// Fixed endpoint.
pub const EXA_MCP_ENDPOINT: &str = "https://mcp.exa.ai/mcp?tools=web_search_exa";
/// MCP tool.
pub const EXA_MCP_TOOL: &str = "web_search_exa";
/// Request cap.
pub const MAX_EXA_MCP_REQUEST_BYTES: usize = 32 * 1024;
/// Response cap.
pub const MAX_EXA_MCP_RESPONSE_BYTES: usize = 256 * 1024;
/// Title cap (code points).
pub const MAX_EXA_RESULT_TITLE_CHARACTERS: usize = 300;
/// URL cap (code points).
pub const MAX_EXA_RESULT_URL_CHARACTERS: usize = 2_048;
/// Text cap (code points).
pub const MAX_EXA_RESULT_TEXT_CHARACTERS: usize = 1_200;

const LABEL: &str = "Exa";

/// `ExaCredential`, plus the malformed shapes a caller could pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExaCredential {
    /// No key.
    Anonymous,
    /// A key (`None` = missing).
    ApiKey(Option<String>),
    /// Anything else.
    Invalid,
}

/// `ExaMcpRequestContract`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExaMcpRequest {
    /// Always [`EXA_MCP_ENDPOINT`].
    pub url: &'static str,
    /// Always `POST`.
    pub method: &'static str,
    /// Always `error`.
    pub redirect: &'static str,
    /// Headers in order.
    pub headers: Vec<(&'static str, String)>,
    /// JSON body.
    pub body: String,
}

impl ExaMcpRequest {
    /// A header by name.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| *n == name).map(|(_, v)| v.as_str())
    }
}

fn closed(category: CoreErrorCategory) -> CoreError {
    core_error("exa", LABEL, category)
}

/// `buildExaMcpRequest`. Errors carry only the closed message.
pub fn build_exa_mcp_request(
    query: &str,
    num_results: Option<f64>,
    credential: &ExaCredential,
) -> Result<ExaMcpRequest, String> {
    let query = parse_query(query).ok_or_else(|| closed(CoreErrorCategory::InvalidRequest).message)?;
    let count = num_results.unwrap_or(RESULTS_DEFAULT_COUNT);
    if !is_valid_result_count(count) {
        return Err(closed(CoreErrorCategory::InvalidRequest).message);
    }
    let mut headers = vec![
        ("accept", "application/json, text/event-stream".to_owned()),
        ("content-type", "application/json".to_owned()),
    ];
    match credential {
        ExaCredential::Anonymous => {}
        ExaCredential::ApiKey(key) => {
            let key = parse_api_key(key.as_deref()).ok_or_else(|| closed(CoreErrorCategory::Authentication).message)?;
            headers.push(("x-api-key", key));
        }
        ExaCredential::Invalid => return Err(closed(CoreErrorCategory::Authentication).message),
    }
    let body = aiden_json::json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": EXA_MCP_TOOL, "arguments": { "query": query.as_str(), "numResults": count } }
    });
    let body = aiden_json::to_string(&body);
    if body.len() > MAX_EXA_MCP_REQUEST_BYTES {
        return Err(closed(CoreErrorCategory::InvalidRequest).message);
    }
    Ok(ExaMcpRequest { url: EXA_MCP_ENDPOINT, method: "POST", redirect: "error", headers, body })
}

/// `exaMcpHttpError`.
pub fn exa_mcp_http_error(status: Option<f64>) -> CoreError {
    closed(classify_http_status(status))
}

/// `exaMcpTransportError`.
pub fn exa_mcp_transport_error(kind: &str) -> CoreError {
    closed(classify_transport_failure(kind))
}

/// One result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExaMcpResult {
    /// Title.
    pub title: String,
    /// URL.
    pub url: String,
    /// Text.
    pub text: String,
}

/// `ExaMcpEvidence`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExaMcpEvidence {
    /// Always `exa`.
    pub provider_id: &'static str,
    /// Always `untrusted-web-evidence`.
    pub trust: &'static str,
    /// Results.
    pub results: Vec<ExaMcpResult>,
}

impl ExaMcpEvidence {
    /// As JSON.
    pub fn to_value(&self) -> Value {
        let mut o = Object::new();
        o.insert("providerId", Value::from(self.provider_id));
        o.insert("trust", Value::from(self.trust));
        o.insert(
            "results",
            Value::Array(
                self.results
                    .iter()
                    .map(|r| aiden_json::json!({ "title": r.title.as_str(), "url": r.url.as_str(), "text": r.text.as_str() }))
                    .collect(),
            ),
        );
        Value::Object(o)
    }
}

/// `ExaMcpResponseContract` (fields may be malformed).
#[derive(Debug, Clone, PartialEq)]
pub struct ExaMcpResponse {
    /// Status (`None` when not a number).
    pub status: Option<f64>,
    /// Body.
    pub body: Body,
    /// `contentType` as given.
    pub content_type: Option<Value>,
}

fn validated_rpc_content(candidate: &Value) -> Option<String> {
    let o = candidate.as_object()?;
    if o.get("jsonrpc").and_then(Value::as_str) != Some("2.0") || o.get("id").and_then(Value::as_f64) != Some(1.0) {
        return None;
    }
    if o.get("error").is_some_and(Value::is_object) {
        return None;
    }
    let result = o.get("result")?.as_object()?;
    if result.get("isError").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    for item in result.get("content")?.as_array()? {
        if item.get("type").and_then(Value::as_str) == Some("text")
            && let Some(text) = item.get("text").and_then(Value::as_str)
            && !crate::js_trim(text).is_empty()
        {
            return Some(text.to_owned());
        }
    }
    None
}

fn truthy_str(v: Option<&Value>) -> Option<&Value> {
    match v {
        Some(Value::String(s)) if s.as_str().is_empty() => None,
        Some(Value::Null | Value::Bool(false)) => None,
        Some(Value::Number(n)) if *n == 0.0 || n.is_nan() => None,
        other => other,
    }
}

fn result_from_record(value: &Value, index: usize) -> Option<ExaMcpResult> {
    let o = value.as_object()?;
    let url = validate_result_url(o.get("url"), MAX_EXA_RESULT_URL_CHARACTERS, LengthUnit::CodePoints)?;
    let highlights = o
        .get("highlights")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(" "))
        .unwrap_or_default();
    let title = bound_text(o.get("title"), MAX_EXA_RESULT_TITLE_CHARACTERS, LengthUnit::CodePoints);
    let text = match truthy_str(o.get("text")) {
        Some(v) => bound_text(Some(v), MAX_EXA_RESULT_TEXT_CHARACTERS, LengthUnit::CodePoints),
        None => bound_str(&highlights, MAX_EXA_RESULT_TEXT_CHARACTERS, LengthUnit::CodePoints),
    };
    Some(ExaMcpResult { title: if title.is_empty() { format!("Source {}", index + 1) } else { title }, url, text })
}

fn parse_json_results(content: &str, maximum: usize) -> Option<Vec<ExaMcpResult>> {
    let parsed = aiden_json::parse(content).ok()?;
    let items = parsed.as_object()?.get("results")?.as_array()?;
    let mut results = Vec::new();
    for (index, value) in items.iter().enumerate() {
        if let Some(r) = result_from_record(value, index) {
            results.push(r);
        }
        if results.len() >= maximum {
            break;
        }
    }
    (!results.is_empty()).then_some(results)
}

/// `parseExaMcpResponse`.
pub fn parse_exa_mcp_response(
    response: Option<&ExaMcpResponse>,
    maximum_results: f64,
) -> Result<ExaMcpEvidence, CoreError> {
    if !is_valid_result_count(maximum_results) {
        return Err(closed(CoreErrorCategory::InvalidRequest));
    }
    let status = response.and_then(|r| r.status);
    let Some(response) = response.filter(|_| status.is_some_and(|s| s.fract() == 0.0 && (200.0..300.0).contains(&s)))
    else {
        return Err(exa_mcp_http_error(status));
    };
    let body = decode_body(&response.body, MAX_EXA_MCP_RESPONSE_BYTES)
        .ok_or_else(|| closed(CoreErrorCategory::InvalidResponse))?;
    let candidates = parse_mcp_candidates(&body, response.content_type.as_ref(), MCP_MAX_SSE_EVENTS)
        .ok_or_else(|| closed(CoreErrorCategory::InvalidResponse))?;
    // maximum_results is a validated integer in 1..=10.
    let maximum = maximum_results as usize;
    for candidate in &candidates {
        let Some(content) = validated_rpc_content(candidate) else { continue };
        let results = parse_json_results(&content, maximum).or_else(|| {
            parse_formatted_results(
                &content,
                &FormattedOptions {
                    maximum_results: maximum,
                    max_title: MAX_EXA_RESULT_TITLE_CHARACTERS,
                    max_url: MAX_EXA_RESULT_URL_CHARACTERS,
                    max_text: MAX_EXA_RESULT_TEXT_CHARACTERS,
                    unit: LengthUnit::CodePoints,
                    allow_excerpt_header: false,
                },
            )
            .map(|rs| rs.into_iter().map(|r| ExaMcpResult { title: r.title, url: r.url, text: r.text }).collect())
        });
        if let Some(results) = results {
            return Ok(ExaMcpEvidence { provider_id: "exa", trust: "untrusted-web-evidence", results });
        }
    }
    Err(closed(CoreErrorCategory::InvalidResponse))
}
