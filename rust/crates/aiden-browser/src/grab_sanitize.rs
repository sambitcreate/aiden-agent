//! Sanitization, secret redaction, and local symbolication of raw Element Grab payloads
//! (`main/services/browser/grab-sanitize.ts`).

use std::path::Path;
use std::sync::LazyLock;

use aiden_shared::browser_element_grab::{
    ComponentFrameEnvironment, GRABBED_ELEMENT_SCHEMA_VERSION, GrabbedElementBoundingBox, GrabbedElementComponentFrame,
    GrabbedElementContextV1, GrabbedElementFramework, GrabbedElementViewport, GrabbedElementsParseMode,
    GrabbedPropValue, parse_grabbed_elements,
};
use indexmap::IndexMap;
use regex::Regex;
use url::Url;

use crate::core_helpers::{MeasuredViewport, browser_display_url, browser_measured_viewport};
use crate::grab_source_map::{LocalGrabSourceMapResolver, RawGrabSourceHint, same_grab_source_authority};
use crate::policies::CssRect;

/// Options for [`sanitize_raw_grab_payload`] (`SanitizeGrabOptions`).
pub struct SanitizeGrabOptions<'a> {
    /// Authoritative page URL from the browser engine.
    pub page_url: &'a str,
    /// Authoritative URL recorded when the grab started (origin-fences source hints).
    pub grab_page_url: Option<&'a str>,
    /// Authoritative page title.
    pub page_title: Option<&'a str>,
    /// Active workspace root for relativizing local paths.
    pub workspace_root: Option<&'a Path>,
    /// Tab zoom factor.
    pub zoom_factor: Option<f64>,
    /// Optional explicit id (tests); defaults to a UUID.
    pub id: Option<&'a str>,
    /// Optional timestamp ms; defaults to 0 if unset by caller.
    pub captured_at: Option<u64>,
    /// Optional source-map resolver.
    pub source_map_resolver: Option<&'a LocalGrabSourceMapResolver>,
}

/// Sanitized grab result (`SanitizedGrabResult`).
#[derive(Debug, Clone)]
pub struct SanitizedGrabResult {
    /// Validated `GrabbedElementContextV1`.
    pub element: GrabbedElementContextV1,
    /// Whether Shift-click requested keeping grab mode active.
    pub keep_active: bool,
    /// Measured CSS viewport, if valid.
    pub measured_viewport: Option<MeasuredViewport>,
    /// Page-reported sensitive field rects (always unioned with CDP scan).
    pub sensitive_rects: Vec<CssRect>,
}

/// Redact common token/secret patterns (`redactGrabSecrets`).
pub fn redact_grab_secrets(value: &str) -> String {
    static SECRETS: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(
            // JavaScript's `\b`: a letter outside ASCII is a boundary (`令牌ghp_…`).
            r"(?-u:\b)(?:gh[pousr]_[A-Za-z0-9]{20,}|sk-[A-Za-z0-9_-]{20,}|AKIA[0-9A-Z]{16}|Bearer\s+[A-Za-z0-9._~+/=-]{12,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,})(?-u:\b)",
        )
        .ok()
    });
    match SECRETS.as_ref() {
        Some(re) => re.replace_all(value, "[redacted]").into_owned(),
        None => "[redacted]".to_owned(),
    }
}

fn strip_url_credentials(raw_url: &str) -> String {
    let display = browser_display_url(raw_url);
    if let Ok(mut parsed) = Url::parse(&display) {
        let _ignored = parsed.set_username("");
        let _ignored = parsed.set_password(None);
        return parsed.as_str().chars().take(2048).collect();
    }
    let fallback = if display.is_empty() { "about:blank" } else { display.as_str() };
    fallback.chars().take(2048).collect()
}

fn clean_string(value: Option<&serde_json::Value>, max_chars: usize) -> Option<String> {
    let s = value?.as_str()?;
    let trimmed = redact_grab_secrets(s).trim().to_owned();
    if trimmed.is_empty() { None } else { Some(trimmed.chars().take(max_chars).collect()) }
}

fn sanitize_source_hint(raw: Option<&serde_json::Value>) -> Option<RawGrabSourceHint> {
    let rec = raw?.as_object()?;
    let mut hint = RawGrabSourceHint::default();
    if let Some(f) = rec.get("fileName").and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty()) {
        hint.file_name = Some(f.chars().take(512).collect());
    }
    if let Some(n) = rec.get("lineNumber").and_then(|v| v.as_u64()).filter(|&n| n >= 1 && n <= u32::MAX as u64) {
        hint.line_number = Some(n as u32);
    }
    if let Some(n) = rec.get("columnNumber").and_then(|v| v.as_u64()).filter(|&n| n >= 1 && n <= u32::MAX as u64) {
        hint.column_number = Some(n as u32);
    }
    if let Some(s) = rec.get("debugStack").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        hint.debug_stack = Some(s.chars().take(4096).collect());
    }
    (hint.file_name.is_some() || hint.debug_stack.is_some()).then_some(hint)
}

fn is_secret_key(key: &str) -> bool {
    Regex::new(
        r"(?i)pass|secret|token|auth|api[_-]?key|cookie|session|credit|card|cvv|cvc|ssn|bearer|jwt|private|credential",
    )
    .ok()
    .is_some_and(|r| r.is_match(key))
}

fn is_value_key(key: &str) -> bool {
    key.eq_ignore_ascii_case("value") || key.eq_ignore_ascii_case("defaultvalue")
}

fn props_describe_sensitive_field(props: &serde_json::Map<String, serde_json::Value>) -> bool {
    if props.get("type").and_then(|v| v.as_str()).is_some_and(|t| t.trim().eq_ignore_ascii_case("password")) {
        return true;
    }
    let ac_re = Regex::new(r"(?i)(?:^|\s)(?:current-password|new-password|one-time-code|cc-[a-z-]+)(?:\s|$)").ok();
    [props.get("autoComplete"), props.get("autocomplete")]
        .into_iter()
        .flatten()
        .filter_map(|v| v.as_str())
        .any(|s| ac_re.as_ref().is_some_and(|r| r.is_match(s)))
}

fn sanitize_props(
    raw: Option<&serde_json::Value>,
    sensitive_target: bool,
) -> Option<IndexMap<String, GrabbedPropValue>> {
    let entries = raw?.as_object()?;
    let sensitive = sensitive_target || props_describe_sensitive_field(entries);
    let mut out = IndexMap::new();
    for (key, val) in entries {
        if out.len() >= 12 {
            break;
        }
        if key.is_empty() || key.len() > 80 || matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        let lower = key.to_ascii_lowercase();
        let safe_sensitive_key = matches!(lower.as_str(), "type" | "autocomplete" | "inputmode");
        if is_secret_key(key)
            || is_value_key(key)
            || (sensitive && (val.is_string() || val.is_number()) && !safe_sensitive_key)
        {
            out.insert(key.clone(), GrabbedPropValue::String("[redacted]".to_owned()));
            continue;
        }
        match val {
            serde_json::Value::Null => {
                out.insert(key.clone(), GrabbedPropValue::Null);
            }
            serde_json::Value::Bool(b) => {
                out.insert(key.clone(), GrabbedPropValue::Bool(*b));
            }
            serde_json::Value::Number(n) => {
                if let Some(f) = n.as_f64()
                    && f.is_finite()
                {
                    out.insert(key.clone(), GrabbedPropValue::Number(f));
                }
            }
            serde_json::Value::String(s) => {
                out.insert(key.clone(), GrabbedPropValue::String(redact_grab_secrets(s).chars().take(256).collect()));
            }
            _ => {}
        }
    }
    (!out.is_empty()).then_some(out)
}

fn sanitize_attributes(raw: Option<&serde_json::Value>) -> Option<IndexMap<String, String>> {
    let entries = raw?.as_object()?;
    let mut out = IndexMap::new();
    for (key, val) in entries {
        if out.len() >= 20 {
            break;
        }
        if key.is_empty() || key.len() > 80 || matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        let lower = key.to_ascii_lowercase();
        if lower == "value" || (lower.starts_with("on") && lower.as_bytes().get(2).is_some_and(u8::is_ascii_alphabetic))
        {
            continue;
        }
        let Some(s) = val.as_str() else { continue };
        let clean = if is_secret_key(key) {
            "[redacted]".to_owned()
        } else {
            redact_grab_secrets(s).chars().take(512).collect()
        };
        out.insert(key.clone(), clean);
    }
    (!out.is_empty()).then_some(out)
}

fn sanitize_computed_styles(raw: Option<&serde_json::Value>) -> Option<IndexMap<String, String>> {
    let entries = raw?.as_object()?;
    let mut out = IndexMap::new();
    for (key, val) in entries {
        if out.len() >= 24 {
            break;
        }
        if key.is_empty() || key.len() > 80 || matches!(key.as_str(), "__proto__" | "constructor" | "prototype") {
            continue;
        }
        let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) else { continue };
        out.insert(key.clone(), s.chars().take(256).collect());
    }
    (!out.is_empty()).then_some(out)
}

fn sanitize_rect(raw: Option<&serde_json::Value>) -> CssRect {
    let Some(rec) = raw.and_then(|v| v.as_object()) else {
        return CssRect { x: 0.0, y: 0.0, width: 0.0, height: 0.0 };
    };
    let num = |k: &str, min: f64, max: f64| -> f64 {
        rec.get(k).and_then(|v| v.as_f64()).filter(|v| v.is_finite()).map(|v| v.clamp(min, max)).unwrap_or(0.0)
    };
    CssRect {
        x: num("x", -50_000.0, 50_000.0),
        y: num("y", -50_000.0, 50_000.0),
        width: num("width", 0.0, 50_000.0),
        height: num("height", 0.0, 50_000.0),
    }
}

fn sanitize_sensitive_rects(raw: Option<&serde_json::Value>) -> Vec<CssRect> {
    let Some(arr) = raw.and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    arr.iter().take(128).map(|entry| sanitize_rect(Some(entry))).filter(|r| r.width > 0.0 && r.height > 0.0).collect()
}

fn semantic_dom_label(tag_name: &str, attributes: Option<&IndexMap<String, String>>) -> String {
    if let Some(id) = attributes.and_then(|m| m.get("id")).map(|s| s.trim())
        && !id.is_empty()
        && id.len() <= 40
        && !id.chars().all(|c| c.is_ascii_digit())
    {
        return format!("{tag_name}#{id}").chars().take(120).collect();
    }
    let css_in_js = Regex::new(r"(?i)^(?:css|sc|emotion)-[a-z0-9]{5,}$").ok();
    if let Some(cls) = attributes.and_then(|m| m.get("class")).map(|s| s.trim()) {
        let tokens: Vec<&str> = cls
            .split_whitespace()
            .filter(|t| !t.is_empty() && t.len() <= 40 && !css_in_js.as_ref().is_some_and(|r| r.is_match(t)))
            .take(2)
            .collect();
        if !tokens.is_empty() {
            return format!("{tag_name}.{}", tokens.join(".")).chars().take(120).collect();
        }
    }
    tag_name.chars().take(64).collect()
}

fn parse_framework(raw: Option<&str>) -> GrabbedElementFramework {
    match raw {
        Some("react") => GrabbedElementFramework::React,
        Some("vue") => GrabbedElementFramework::Vue,
        Some("svelte") => GrabbedElementFramework::Svelte,
        Some("astro") => GrabbedElementFramework::Astro,
        Some("preact") => GrabbedElementFramework::Preact,
        Some("solid") => GrabbedElementFramework::Solid,
        Some("angular") => GrabbedElementFramework::Angular,
        _ => GrabbedElementFramework::Dom,
    }
}

/// Validate, redact, and symbolicate an untrusted guest grab payload (`sanitizeRawGrabPayload`).
pub fn sanitize_raw_grab_payload(
    raw: &serde_json::Value,
    options: &SanitizeGrabOptions<'_>,
) -> Result<SanitizedGrabResult, String> {
    let Some(rec) = raw.as_object() else {
        return Err("Invalid browser grab payload.".to_owned());
    };
    let default_resolver = LocalGrabSourceMapResolver::default();
    let resolver = options.source_map_resolver.unwrap_or(&default_resolver);
    let page_url = strip_url_credentials(options.page_url);
    let source_hints_trusted =
        options.grab_page_url.is_none() || same_grab_source_authority(options.grab_page_url, Some(options.page_url));

    let tag_re = Regex::new(r"^[a-z][a-z0-9:_-]{0,63}$").map_err(|e| e.to_string())?;
    let raw_tag = rec.get("tagName").and_then(|v| v.as_str()).map(|s| s.trim().to_ascii_lowercase());
    let tag_name = raw_tag.filter(|t| tag_re.is_match(t)).unwrap_or_else(|| "div".to_owned());
    let framework = parse_framework(rec.get("framework").and_then(|v| v.as_str()));

    let mut component_stack = Vec::new();
    if let Some(arr) = rec.get("componentStack").and_then(|v| v.as_array()) {
        for (index, frame_val) in arr.iter().take(12).enumerate() {
            let Some(fobj) = frame_val.as_object() else { continue };
            let Some(name) = clean_string(fobj.get("name"), 160) else { continue };
            let environment = match fobj.get("environment").and_then(|v| v.as_str()) {
                Some("client") => Some(ComponentFrameEnvironment::Client),
                Some("server") => Some(ComponentFrameEnvironment::Server),
                _ => None,
            };
            let minified = fobj.get("minified").and_then(|v| v.as_bool()) == Some(true);
            let hint = if source_hints_trusted { sanitize_source_hint(fobj.get("source")) } else { None };
            let source = if index < 5 {
                resolver.resolve_source_hint(hint.as_ref(), options.workspace_root, Some(options.page_url))
            } else {
                None
            };
            component_stack.push(GrabbedElementComponentFrame {
                name,
                environment,
                source,
                minified: minified.then_some(true),
            });
        }
    }

    let top_hint = if source_hints_trusted { sanitize_source_hint(rec.get("source")) } else { None };
    let resolved_top_source =
        resolver.resolve_source_hint(top_hint.as_ref(), options.workspace_root, Some(options.page_url)).or_else(|| {
            component_stack
                .iter()
                .find(|f| f.minified != Some(true) && f.source.is_some())
                .and_then(|f| f.source.clone())
        });

    let raw_component_name = clean_string(rec.get("componentName"), 160);
    let primary_non_minified = component_stack.iter().find(|f| f.minified != Some(true)).map(|f| f.name.clone());
    let component_name = raw_component_name.or(primary_non_minified);

    let attributes = sanitize_attributes(rec.get("attributes"));
    let props = sanitize_props(rec.get("props"), rec.get("sensitiveTarget").and_then(|v| v.as_bool()) == Some(true));
    let label: String = match &component_name {
        Some(cn) => format!("<{cn} />"),
        None => semantic_dom_label(&tag_name, attributes.as_ref()),
    }
    .chars()
    .take(160)
    .collect();
    let selector = clean_string(rec.get("selector"), 1024).unwrap_or_else(|| tag_name.clone());
    let html_snippet = rec
        .get("htmlSnippet")
        .and_then(|v| v.as_str())
        .map(|s| redact_grab_secrets(s).chars().take(4096).collect())
        .unwrap_or_default();
    let bbox = sanitize_rect(rec.get("boundingBox"));

    let measured_viewport = rec.get("viewport").and_then(browser_measured_viewport);
    let device_pixel_ratio = rec
        .get("viewport")
        .and_then(|v| v.get("devicePixelRatio"))
        .and_then(|v| v.as_f64())
        .filter(|v| v.is_finite() && *v > 0.0);
    let zoom_factor = options.zoom_factor.filter(|v| v.is_finite() && *v > 0.0);

    let id: String = options
        .id
        .map(str::to_owned)
        .unwrap_or_else(|| uuid::Uuid::new_v4().simple().to_string())
        .chars()
        .take(64)
        .collect();
    let page_title = options
        .page_title
        .map(|s| redact_grab_secrets(s).trim().chars().take(256).collect::<String>())
        .filter(|s| !s.is_empty());

    let candidate = GrabbedElementContextV1 {
        version: GRABBED_ELEMENT_SCHEMA_VERSION,
        id,
        label,
        framework,
        component_name,
        component_stack: (!component_stack.is_empty()).then_some(component_stack),
        source: resolved_top_source,
        props,
        tag_name,
        selector,
        role: clean_string(rec.get("role"), 80),
        accessible_name: clean_string(rec.get("accessibleName"), 256),
        html_snippet,
        text_preview: clean_string(rec.get("textPreview"), 1024),
        attributes,
        computed_styles: sanitize_computed_styles(rec.get("computedStyles")),
        bounding_box: GrabbedElementBoundingBox { x: bbox.x, y: bbox.y, width: bbox.width, height: bbox.height },
        page_url,
        page_title,
        viewport: measured_viewport.map(|vp| GrabbedElementViewport {
            width: vp.width as f64,
            height: vp.height as f64,
            device_pixel_ratio,
            zoom_factor,
        }),
        in_iframe: (rec.get("inIframe").and_then(|v| v.as_bool()) == Some(true)).then_some(true),
        thumbnail_attachment_id: None,
        captured_at: options.captured_at.unwrap_or(0) as f64,
    };

    let candidate_json = aiden_json::Value::Array(vec![
        serde_json::from_str::<aiden_json::Value>(&serde_json::to_string(&candidate).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?,
    ]);
    let validated = parse_grabbed_elements(Some(&candidate_json), GrabbedElementsParseMode::Append)
        .map_err(|_| "Sanitized browser grab failed schema validation.".to_owned())?
        .ok_or_else(|| "Sanitized browser grab failed schema validation.".to_owned())?;
    let element =
        validated.into_iter().next().ok_or_else(|| "Sanitized browser grab failed schema validation.".to_owned())?;

    Ok(SanitizedGrabResult {
        element,
        keep_active: rec.get("keepActive").and_then(|v| v.as_bool()) == Some(true),
        measured_viewport,
        sensitive_rects: sanitize_sensitive_rects(rec.get("sensitiveRects")),
    })
}

#[cfg(test)]
mod tests {
    use super::redact_grab_secrets;

    // rust-only: JavaScript's `\\b` sees a boundary between a letter of another script and a token.
    #[test]
    fn a_token_right_after_another_script_is_hidden() {
        let token = format!("ghp_{}", "madeup12".repeat(4));
        assert_eq!(
            redact_grab_secrets(&format!("\u{4ee4}\u{724c}{token}\u{3002}")),
            "\u{4ee4}\u{724c}[redacted]\u{3002}"
        );
    }
}
