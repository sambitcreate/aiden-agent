//! Generative UI HTML admission, streaming draft check, wrapping, and standalone export
//! (`main/services/generative-ui-html.ts`).

use std::collections::VecDeque;
use std::sync::{LazyLock, Mutex};

use aiden_json::Value;
use indexmap::IndexMap;
use regex::Regex;

use crate::bridge::{
    GENERATIVE_UI_PROMPT_MESSAGE, GENERATIVE_UI_READY_MESSAGE, GENERATIVE_UI_RESIZE_MESSAGE,
    GENERATIVE_UI_THEME_MESSAGE, MAX_GUEST_PROMPT_CHARS,
};
use crate::generative_ui::{
    GENERATIVE_UI_ESCAPE_MESSAGE, GENERATIVE_UI_EXPORT_CSP, GENERATIVE_UI_EXPORT_HOST_CSP, GENERATIVE_UI_GUEST_CSP,
    GENERATIVE_UI_HOST_LIBS, GENERATIVE_UI_IFRAME_SANDBOX, GENERATIVE_UI_KIT_LIB, GENERATIVE_UI_PROTOCOL_SCHEME,
    HTML_ARTIFACT_MIME_TYPE, MAX_HTML_ARTIFACT_BYTES, generative_ui_draft_csp, is_html_artifact_title,
};
use crate::html_scan::{
    FOREIGN_END_LIMIT, HtmlFindings, HtmlScanner, SELECT_FOREIGN_LIMIT, SELECT_RAW_TEXT_LIMIT, XML_DECLARATIONS_LIMIT,
    XML_HTML_TEXT_LIMIT, XML_MARKUP_IN_DECLARATION_LIMIT, read_excerpt,
};
use crate::kit::generative_ui_kit_css;
use crate::theme::{GENERATIVE_UI_THEME_VARIABLES, default_theme_vars, sanitize_generative_ui_theme_vars};

/// `GenerativeUiThemeTokens`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GenerativeUiThemeTokens {
    /// `"light"` or `"dark"`.
    pub color_scheme: String,
    /// Canvas background hex.
    pub canvas: String,
    /// Foreground text hex.
    pub foreground: String,
    /// Secondary text hex.
    pub secondary: String,
    /// Accent hex.
    pub accent: String,
    /// Allowlisted CSS custom properties.
    pub vars: IndexMap<String, String>,
}

impl Default for GenerativeUiThemeTokens {
    fn default() -> Self {
        Self {
            color_scheme: "light".to_owned(),
            canvas: "#f6f7f9".to_owned(),
            foreground: "#3d3f41".to_owned(),
            secondary: "#535862".to_owned(),
            accent: "#006ad6".to_owned(),
            vars: default_theme_vars(),
        }
    }
}

/// `GenerativeUiWrapOptions`.
#[derive(Debug, Clone, Default)]
pub struct GenerativeUiWrapOptions {
    /// Transparent inline canvas.
    pub inline: bool,
    /// Nonce for draft bridge script.
    pub bridge_nonce: Option<String>,
    /// Disable chart animations for still-image snapshot capture.
    pub still_image: bool,
}

static NONCE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/=]{16,64}$").ok());
static HEX_COLOR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^#[0-9a-f]{6}$").ok());

fn is_valid_hex(s: &str) -> bool {
    HEX_COLOR_RE.as_ref().is_some_and(|re| re.is_match(s))
}

/// `parseGenerativeUiTheme`.
pub fn parse_generative_ui_theme(value: Option<&Value>) -> GenerativeUiThemeTokens {
    let default = GenerativeUiThemeTokens::default();
    let Some(obj) = value.and_then(Value::as_object) else {
        return default;
    };
    let color_scheme =
        if obj.get("colorScheme").and_then(Value::as_str) == Some("dark") { "dark" } else { "light" }.to_owned();
    let color = |key: &str, fallback: &str| -> String {
        obj.get(key)
            .and_then(Value::as_str)
            .filter(|s| is_valid_hex(s))
            .map_or_else(|| fallback.to_owned(), str::to_ascii_lowercase)
    };
    let mut vars = default_theme_vars();
    if let Some(fg) = obj.get("foreground").and_then(Value::as_str).filter(|s| is_valid_hex(s)) {
        let lower = fg.to_ascii_lowercase();
        vars.insert("--text-primary".to_owned(), lower.clone());
        vars.insert("--focus-ring".to_owned(), lower);
    }
    if let Some(sec) = obj.get("secondary").and_then(Value::as_str).filter(|s| is_valid_hex(s)) {
        let lower = sec.to_ascii_lowercase();
        vars.insert("--text-secondary".to_owned(), lower.clone());
        vars.insert("--text-tertiary".to_owned(), lower.clone());
        vars.insert("--text-quaternary".to_owned(), lower);
    }
    if let Some(acc) = obj.get("accent").and_then(Value::as_str).filter(|s| is_valid_hex(s)) {
        vars.insert("--accent".to_owned(), acc.to_ascii_lowercase());
    }
    if let Some(raw_vars) = obj.get("vars") {
        for (k, v) in sanitize_generative_ui_theme_vars(raw_vars) {
            vars.insert(k, v);
        }
    }
    GenerativeUiThemeTokens {
        color_scheme,
        canvas: color("canvas", &default.canvas),
        foreground: color("foreground", &default.foreground),
        secondary: color("secondary", &default.secondary),
        accent: color("accent", &default.accent),
        vars,
    }
}

// --- HTML admission (the check lives in `crate::html_scan`) ---

/// Chunks are held until there are this many characters, or as many as the token still being
/// read holds, whichever comes first (`DRAFT_CHECK_BATCH_CHARS`).
const DRAFT_CHECK_BATCH_CHARS: usize = 8192;

/// Where a guest's markup lands: the guest document head ends with `<body>` and the wrapper
/// closes the body after it, so the check reads exactly the bytes that render.
const GUEST_BODY_OPEN: &str = "<!DOCTYPE html>\n<html><head></head>\n<body>\n";
const GUEST_BODY_CLOSE: &str = "\n</body>\n</html>\n";

/// A `<noscript>` start tag (`NOSCRIPT_TAG`): markup without one reads the same with scripting
/// on or off.
const NOSCRIPT_TAG_TEXT: &str = "<noscript";

fn has_noscript_tag(text: &str) -> bool {
    text.to_lowercase().contains(NOSCRIPT_TAG_TEXT)
}

fn merge_findings(first: HtmlFindings, second: Option<HtmlFindings>) -> HtmlFindings {
    match second {
        None => first,
        Some(second) => HtmlFindings {
            limit: first.limit.or(second.limit),
            embed: first.embed.or(second.embed),
            url: first.url.or(second.url),
        },
    }
}

/// What the HTML check finds in `markup` rendered where a guest's body goes, in a frame that
/// runs scripts and, when it has a `<noscript>`, with scripts off (`scanGuestBody`).
fn scan_guest_body(markup: &str) -> HtmlFindings {
    let scan = |scripting: bool| {
        let mut scanner = HtmlScanner::new(0, scripting);
        scanner.write(GUEST_BODY_OPEN);
        scanner.write(markup);
        scanner.close(GUEST_BODY_CLOSE);
        scanner.finish()
    };
    let findings = scan(true);
    if findings.limit.is_some() || (findings.embed.is_some() && findings.url.is_some()) || !has_noscript_tag(markup) {
        return findings;
    }
    merge_findings(findings, Some(scan(false)))
}

/// Streaming draft admission check (`createGenerativeUiDraftCheck`): the final artifact's
/// content rules applied chunk by chunk. Only text the check has read is handed back.
pub struct GenerativeUiDraftCheck {
    scanner: HtmlScanner,
    /// Once a `<noscript>` tag appears, the draft is also read with scripting off.
    without_scripting: Option<HtmlScanner>,
    written: String,
    tail: String,
    bytes: usize,
    held: String,
    held_chars: usize,
    refused: bool,
}

impl Default for GenerativeUiDraftCheck {
    fn default() -> Self {
        Self::new()
    }
}

impl GenerativeUiDraftCheck {
    /// Create a fresh streaming draft check.
    pub fn new() -> Self {
        // A draft streams in right after the draft head's `<body>`, so it is read there.
        let mut scanner = HtmlScanner::new(0, true);
        scanner.write(GUEST_BODY_OPEN);
        Self {
            scanner,
            without_scripting: None,
            written: String::new(),
            tail: String::new(),
            bytes: 0,
            held: String::new(),
            held_chars: 0,
            refused: false,
        }
    }

    fn check(&mut self) -> Option<String> {
        let chunk = std::mem::take(&mut self.held);
        self.held_chars = 0;
        if chunk.is_empty() {
            return Some(String::new());
        }
        self.scanner.write(&chunk);
        if let Some(without) = &mut self.without_scripting {
            without.write(&chunk);
        } else {
            self.written.push_str(&chunk);
            let recent = format!("{}{chunk}", self.tail);
            let keep = NOSCRIPT_TAG_TEXT.chars().count() - 1;
            let count = recent.chars().count();
            self.tail = recent.chars().skip(count.saturating_sub(keep)).collect();
            if has_noscript_tag(&recent) {
                let mut without = HtmlScanner::new(0, false);
                without.write(GUEST_BODY_OPEN);
                without.write(&std::mem::take(&mut self.written));
                self.without_scripting = Some(without);
            }
        }
        let findings =
            merge_findings(self.scanner.findings(), self.without_scripting.as_mut().map(HtmlScanner::findings));
        self.refused = findings.embed.is_some() || findings.url.is_some() || findings.limit.is_some();
        if self.refused { None } else { Some(chunk) }
    }

    /// Feed the next streamed chunk. Returns `Some(checked_text)` (empty while short chunks are
    /// held) or `None` once the draft so far breaks the final artifact's rules.
    pub fn append(&mut self, chunk: &str) -> Option<String> {
        if self.refused {
            return None;
        }
        self.bytes += chunk.len();
        if chunk.contains('\0') || self.bytes > MAX_HTML_ARTIFACT_BYTES {
            self.refused = true;
            return None;
        }
        self.held.push_str(chunk);
        self.held_chars += chunk.encode_utf16().count();
        let unfinished =
            self.scanner.unfinished_size().max(self.without_scripting.as_ref().map_or(0, HtmlScanner::unfinished_size));
        if self.held_chars >= DRAFT_CHECK_BATCH_CHARS.min(unfinished) { self.check() } else { Some(String::new()) }
    }

    /// Checks the text still held at the end of the stream.
    pub fn finish(&mut self) -> Option<String> {
        if self.refused {
            return None;
        }
        self.check()
    }
}

/// `isGenerativeUiDraftAcceptable`.
pub fn is_generative_ui_draft_acceptable(html: &str) -> bool {
    let mut check = GenerativeUiDraftCheck::new();
    check.append(html).is_some() && check.finish().is_some()
}

const MAX_QUOTED_MATCH_CHARS: usize = 60;

/// `quoteMatch`: a finding as quoted in an error, flattened and clipped.
fn quote_match(excerpt: &str) -> String {
    let (text, joined) = read_excerpt(excerpt);
    let mut flat = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        if js_whitespace(ch) {
            if !in_space {
                flat.push(' ');
            }
            in_space = true;
        } else {
            flat.push(ch);
            in_space = false;
        }
    }
    let flat = flat.trim_matches(js_whitespace);
    // TS clips by UTF-16 code units.
    let units: Vec<u16> = flat.encode_utf16().collect();
    let clipped = if units.len() > MAX_QUOTED_MATCH_CHARS {
        let mut s = String::from_utf16_lossy(&units[..MAX_QUOTED_MATCH_CHARS - 1]);
        s.push('…');
        s
    } else {
        flat.to_owned()
    };
    let quoted = serde_json::to_string(&clipped).unwrap_or_else(|_| format!("\"{clipped}\""));
    if joined { format!("{quoted}, which a script joins from strings") } else { quoted }
}

/// JavaScript's `\s`.
fn js_whitespace(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{0B}' | '\u{0C}' | '\r' | ' ' | '\u{A0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200A}' | '\u{2028}' | '\u{2029}' | '\u{202F}' | '\u{205F}' | '\u{3000}' | '\u{FEFF}'
    )
}

/// What to change for a visual refused as too complex to check (`limitAdvice`).
fn limit_advice(limit: &str) -> String {
    if limit == XML_DECLARATIONS_LIMIT {
        return "Remove the DOCTYPE internal subset and the <!ENTITY> and <!ATTLIST> declarations from the XML the script parses.".to_owned();
    }
    if limit == XML_HTML_TEXT_LIMIT {
        return "Give those elements text only (no child elements, comments or CDATA sections holding < or &), build them with document.createElement, or parse the markup as text/html.".to_owned();
    }
    if limit == XML_MARKUP_IN_DECLARATION_LIMIT {
        return "Remove the < and > from the processing instruction or DOCTYPE in the XML the script parses."
            .to_owned();
    }
    if limit.ends_with(FOREIGN_END_LIMIT) {
        return "Close the HTML elements in an SVG <desc> or <title> or in MathML text before ending the element around them.".to_owned();
    }
    if limit.ends_with(SELECT_RAW_TEXT_LIMIT) {
        let tag = limit.find('>').map_or("", |end| &limit[..=end]);
        return format!("Move the {tag} out of the <select>.");
    }
    if limit.ends_with(SELECT_FOREIGN_LIMIT) {
        return "Keep only SVG or MathML inside an <svg> or <math> in a <select>, closing each with its own end tag, and move HTML such as <div> out of the select.".to_owned();
    }
    "Simplify the markup.".to_owned()
}

/// `validateGenerativeUiHtml`.
pub fn validate_generative_ui_html(html: &str) -> Result<Vec<u8>, String> {
    if html.is_empty() {
        return Err("render_artifact requires non-empty HTML.".to_owned());
    }
    admit_html(html)?;
    Ok(html.as_bytes().to_vec())
}

/// The last few verdicts, so the stage, the store and the wrapper reading the same visual check
/// it once (`admissions`, `MAX_CACHED_ADMISSIONS`).
/// A checked visual's markup and its verdict.
type Admission = (String, Result<String, String>);
static ADMISSIONS: LazyLock<Mutex<VecDeque<Admission>>> = LazyLock::new(|| Mutex::new(VecDeque::new()));
const MAX_CACHED_ADMISSIONS: usize = 4;

fn admit_html(html: &str) -> Result<String, String> {
    if let Ok(cache) = ADMISSIONS.lock()
        && let Some((_, admission)) = cache.iter().find(|(key, _)| key == html)
    {
        return admission.clone();
    }
    let admission = check_html(html);
    if let Ok(mut cache) = ADMISSIONS.lock() {
        if cache.len() >= MAX_CACHED_ADMISSIONS {
            cache.pop_front();
        }
        cache.push_back((html.to_owned(), admission.clone()));
    }
    admission
}

/// `check`: the final artifact's content rules.
fn check_html(html: &str) -> Result<String, String> {
    if html.contains('\0') {
        return Err("Artifact HTML cannot contain NUL bytes.".to_owned());
    }
    if html.len() > MAX_HTML_ARTIFACT_BYTES {
        return Err("Artifact HTML exceeds 524,288 bytes.".to_owned());
    }
    // The wrapper renders the fragment it cuts out of a full document; a streaming draft
    // rendered the visual as written. Both are read where they render.
    let fragment = extract_fragment(html);
    let mut findings = scan_guest_body(&fragment);
    if fragment != html && findings.limit.is_none() && (findings.embed.is_none() || findings.url.is_none()) {
        let written = scan_guest_body(html);
        findings = HtmlFindings {
            limit: written.limit,
            embed: findings.embed.or(written.embed),
            url: findings.url.or(written.url),
        };
    }
    if let Some(limit) = findings.limit {
        return Err(format!("Artifact HTML is too complex to check: {limit}. {}", limit_advice(&limit)));
    }
    if let Some(embed) = findings.embed {
        return Err(format!(
            "Artifact HTML cannot include iframes, embedded documents, <base>, <link> or external scripts (found {}). Use inline JavaScript and CSS; Chart.js, Plotly, and KaTeX are provided by Aiden.",
            quote_match(&embed)
        ));
    }
    if let Some(url) = findings.url {
        return Err(format!(
            "Artifact HTML cannot load remote images or scripts, or use javascript: or data:text/html URLs (found {}). Draw with inline SVG, CSS or a canvas instead.",
            quote_match(&url)
        ));
    }
    Ok(fragment)
}

/// `requireGenerativeUiTitle`.
pub fn require_generative_ui_title<'a>(value: &'a str, tool_name: &str) -> Result<&'a str, String> {
    if !is_html_artifact_title(value) {
        return Err(format!("{tool_name} requires a 1–120 character title without control characters."));
    }
    Ok(value)
}

static HEAD_OPEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)<head\b").ok());
static HEAD_CLOSE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)</head>").ok());
static BODY_OPEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)<body\b").ok());
static BODY_CLOSE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)</body>").ok());
static INLINE_HEAD_TAG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)<(style|script)\b").ok());
static SRC_ATTR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)\bsrc\s*=").ok());
static DOCTYPE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^\s*<!doctype[^>]*>").ok());
static DOC_START_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^\s*<(!doctype|html)\b").ok());
static HTML_TAG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)</?html\b").ok());
static BODY_TAG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)</?body\b").ok());

fn first_element<'a>(html: &'a str, open: &Regex, close: &Regex, name_len: usize) -> Option<(usize, usize, &'a str)> {
    let start = open.find(html)?.start();
    let gt = html[start + 1 + name_len..].find('>')?;
    let content_start = start + 1 + name_len + gt + 1;
    let close_rel = close.find(&html[content_start..])?.start();
    let close_at = content_start + close_rel;
    Some((start, close_at + name_len + 3, &html[content_start..close_at]))
}

fn strip_tags(html: &str, pattern: &Regex) -> String {
    let mut out = String::with_capacity(html.len());
    let mut from = 0;
    while let Some(m) = pattern.find(&html[from..]) {
        let at = from + m.start();
        let Some(gt_rel) = html[at + 1..].find('>') else { break };
        out.push_str(&html[from..at]);
        from = at + 1 + gt_rel + 1;
    }
    out.push_str(&html[from..]);
    out
}

fn extract_head_inline(html: &str) -> String {
    let (Some(ho), Some(hc), Some(tag_re), Some(src_re)) =
        (HEAD_OPEN_RE.as_ref(), HEAD_CLOSE_RE.as_ref(), INLINE_HEAD_TAG_RE.as_ref(), SRC_ATTR_RE.as_ref())
    else {
        return String::new();
    };
    let Some((_, _, head)) = first_element(html, ho, hc, 4) else {
        return String::new();
    };
    let head_lower = head.to_ascii_lowercase();
    let mut kept = Vec::new();
    let mut from = 0usize;
    while let Some(cap) = tag_re.captures(&head[from..]) {
        let Some(m) = cap.get(0) else { break };
        let at = from + m.start();
        let name = if cap.get(1).is_some_and(|g| g.as_str().len() == 5) { "style" } else { "script" };
        let Some(gt_rel) = head[at + 1..].find('>') else { break };
        let tag_end = at + 1 + gt_rel;
        let tag_text = &head[at..tag_end];
        if src_re.is_match(tag_text) {
            from = tag_end + 1;
            continue;
        }
        let closer = if name == "style" { "</style>" } else { "</script>" };
        let Some(close_rel) = head_lower[tag_end + 1..].find(closer) else {
            from = tag_end + 1;
            continue;
        };
        let end = tag_end + 1 + close_rel + closer.len();
        kept.push(&head[at..end]);
        from = end;
    }
    kept.join("\n")
}

/// Extract the body fragment + inline head styles/scripts from a full HTML document.
pub fn extract_fragment(html: &str) -> String {
    let trimmed = html.trim();
    let head_inline = extract_head_inline(trimmed);
    if let (Some(bo), Some(bc)) = (BODY_OPEN_RE.as_ref(), BODY_CLOSE_RE.as_ref())
        && let Some((_, _, body)) = first_element(trimmed, bo, bc, 4)
    {
        return if head_inline.is_empty() { body.to_owned() } else { format!("{head_inline}\n{body}") };
    }
    if DOC_START_RE.as_ref().is_some_and(|re| re.is_match(trimmed)) {
        let mut stripped =
            DOCTYPE_RE.as_ref().map_or_else(|| trimmed.to_owned(), |re| re.replace(trimmed, "").into_owned());
        if let Some(hr) = HTML_TAG_RE.as_ref() {
            stripped = strip_tags(&stripped, hr);
        }
        if let (Some(ho), Some(hc)) = (HEAD_OPEN_RE.as_ref(), HEAD_CLOSE_RE.as_ref())
            && let Some((s, e, _)) = first_element(&stripped, ho, hc, 4)
        {
            stripped = format!("{}{}", &stripped[..s], &stripped[e..]);
        }
        if let Some(br) = BODY_TAG_RE.as_ref() {
            stripped = strip_tags(&stripped, br);
        }
        let body = if stripped.trim().is_empty() { trimmed } else { stripped.trim() };
        return if head_inline.is_empty() { body.to_owned() } else { format!("{head_inline}\n{body}") };
    }
    html.to_owned()
}

fn escape_html(value: &str) -> String {
    value.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn host_library_tags() -> String {
    GENERATIVE_UI_HOST_LIBS
        .iter()
        .map(|name| {
            let href = format!("{GENERATIVE_UI_PROTOCOL_SCHEME}://{name}");
            if name.ends_with(".css") {
                format!(r#"<link rel="stylesheet" href="{href}">"#)
            } else {
                format!(r#"<script src="{href}"></script>"#)
            }
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn guest_bridge_script(nonce: Option<&str>) -> Result<String, String> {
    if let Some(n) = nonce
        && !NONCE_RE.as_ref().is_some_and(|re| re.is_match(n))
    {
        return Err("Invalid bridge nonce.".to_owned());
    }
    let attr = nonce.map_or_else(String::new, |n| format!(r#" nonce="{n}""#));
    let names_json = serde_json::to_string(&GENERATIVE_UI_THEME_VARIABLES[..]).unwrap_or_else(|_| "[]".to_owned());
    let max_prompt = MAX_GUEST_PROMPT_CHARS + 1;
    Ok(format!(
        r#"<script{attr}>
(() => {{
  const parentWindow = window.parent;
  const post = (data) => parentWindow.postMessage(data, "*");
  document.addEventListener("keydown", (event) => {{
    if (event.key === "Escape") post("{GENERATIVE_UI_ESCAPE_MESSAGE}");
  }}, true);
  let lastHeight = 0;
  let frame = 0;
  const report = () => {{
    frame = 0;
    // The inline body is a positioned flow root without min-height, so its
    // scrollHeight is the content (absolute and overflowing children
    // included) and shrinks with it; the root's scrollHeight never drops
    // below the frame's viewport.
    const body = document.body;
    const height = Math.ceil(
      body ? body.scrollHeight : document.documentElement.getBoundingClientRect().height,
    );
    if (Math.abs(height - lastHeight) < 2) return;
    lastHeight = height;
    post({{ type: "{GENERATIVE_UI_RESIZE_MESSAGE}", height }});
  }};
  const schedule = () => {{ if (!frame) frame = requestAnimationFrame(report); }};
  const sizes = new ResizeObserver(schedule);
  sizes.observe(document.documentElement);
  // Absolute children change scrollHeight without resizing any observed box.
  // The callback must never mutate the DOM itself, or it would re-trigger.
  let observedBody = null;
  new MutationObserver(() => {{
    if (document.body && document.body !== observedBody) {{
      observedBody = document.body;
      sizes.observe(observedBody);
    }}
    schedule();
  }}).observe(document.documentElement, {{ subtree: true, childList: true, attributes: true, characterData: true }});
  window.addEventListener("load", schedule);
  const cssVar = (name) => getComputedStyle(document.documentElement).getPropertyValue(name).trim();
  const seriesSlots = () => [1, 2, 3, 4, 5, 6, 7, 8].map((i) => cssVar("--chart-" + i));
  const chartColorKeys = [
    "backgroundColor", "borderColor", "pointBackgroundColor", "pointBorderColor",
    "hoverBackgroundColor", "hoverBorderColor",
  ];
  // Datasets colored straight from aiden.series() hold copied strings, so a
  // theme change would leave them on the old palette. Swap only those values.
  const remapSeriesColors = (before, after) => {{
    const Chart = window.Chart;
    if (!Chart || !Chart.instances) return;
    const key = (value) => String(value).trim().toLowerCase();
    const swaps = new Map();
    before.forEach((previous, index) => {{
      const next = after[index];
      if (previous && next && key(previous) !== key(next)) swaps.set(key(previous), next);
    }});
    if (swaps.size === 0) return;
    const swap = (value) => (typeof value === "string" && swaps.has(key(value)) ? swaps.get(key(value)) : value);
    for (const chart of Object.values(Chart.instances)) {{
      const datasets = chart && chart.data && Array.isArray(chart.data.datasets) ? chart.data.datasets : [];
      for (const dataset of datasets) {{
        if (!dataset || typeof dataset !== "object") continue;
        for (const name of chartColorKeys) {{
          const value = dataset[name];
          if (Array.isArray(value)) dataset[name] = value.map(swap);
          else if (typeof value === "string") dataset[name] = swap(value);
        }}
      }}
    }}
  }};
  const applyChartDefaults = () => {{
    const Chart = window.Chart;
    if (!Chart || !Chart.defaults) return;
    Chart.defaults.color = cssVar("--text-secondary") || Chart.defaults.color;
    Chart.defaults.borderColor = cssVar("--border-separator") || Chart.defaults.borderColor;
    const family = cssVar("--font-ui-family");
    if (family && Chart.defaults.font) Chart.defaults.font.family = family;
    for (const chart of Object.values(Chart.instances || {{}})) chart.update("none");
  }};
  window.addEventListener("message", (event) => {{
    if (event.source !== parentWindow) return;
    const data = event.data;
    if (!data || data.type !== "{GENERATIVE_UI_THEME_MESSAGE}" || !data.vars || typeof data.vars !== "object") return;
    const root = document.documentElement;
    const scheme = data.colorScheme === "dark" ? "dark" : "light";
    const seriesBefore = seriesSlots();
    root.dataset.colorScheme = scheme;
    root.style.colorScheme = scheme;
    for (const [name, value] of Object.entries(data.vars)) {{
      if (/^--[a-z0-9-]+$/.test(name) && typeof value === "string" && !/[;{{}}<>]|url\(/i.test(value)) {{
        root.style.setProperty(name, value);
      }}
    }}
    remapSeriesColors(seriesBefore, seriesSlots());
    applyChartDefaults();
    window.dispatchEvent(new CustomEvent("aiden:themechange"));
  }});
  const names = {names_json};
  const api = Object.freeze({{
    sendPrompt(text) {{
      if (typeof text !== "string") return;
      post({{ type: "{GENERATIVE_UI_PROMPT_MESSAGE}", text: text.slice(0, {max_prompt}) }});
    }},
    theme() {{
      return Object.fromEntries(names.map((name) => [name, cssVar(name)]));
    }},
    series() {{
      return [1, 2, 3, 4, 5, 6, 7, 8].map((i) => cssVar("--chart-" + i)).filter(Boolean);
    }},
  }});
  // Configurable so a guest's own top-level aiden (standalone pages, older
  // artifacts) shadows it instead of failing the whole script. Locking it adds
  // no security: a guest can always post to the parent directly.
  Object.defineProperty(window, "aiden", {{ value: api, writable: false, configurable: true, enumerable: true }});
  document.addEventListener("DOMContentLoaded", applyChartDefaults);
  post({{ type: "{GENERATIVE_UI_READY_MESSAGE}" }});
}})();
</script>"#
    ))
}

const STILL_IMAGE_SCRIPT: &str = "<script>\n(() => {\n  const Chart = window.Chart;\n  if (Chart && Chart.defaults) Chart.defaults.animation = false;\n})();\n</script>";

fn guest_document_head(
    title: &str,
    tokens: &GenerativeUiThemeTokens,
    options: &GenerativeUiWrapOptions,
    csp: &str,
) -> Result<String, String> {
    let safe_title = escape_html(title);
    let bridge = guest_bridge_script(options.bridge_nonce.as_deref())?;
    let libs = host_library_tags();
    let still = if options.still_image { STILL_IMAGE_SCRIPT } else { "" };
    let var_lines = tokens.vars.iter().map(|(k, v)| format!("  {k}: {v};")).collect::<Vec<_>>().join("\n");
    let min_height = if options.inline { "" } else { "min-height: 100%;" };
    let background = if options.inline { "transparent" } else { "var(--artifact-canvas)" };
    let body_extra = if options.inline {
        "font-size: var(--ui-font-size, 14px);\n  display: flow-root;\n  position: relative;"
    } else {
        ""
    };
    Ok(format!(
        "<!DOCTYPE html>\n<html lang=\"en\" data-color-scheme=\"{}\">\n<head>\n<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{csp}\">\n<title>{safe_title}</title>\n{bridge}\n{libs}\n{still}\n<style>\n:root {{\n  color-scheme: {};\n  --artifact-canvas: {};\n  --artifact-text: {};\n  --artifact-secondary: {};\n  --artifact-accent: {};\n{var_lines}\n}}\nhtml, body {{\n  margin: 0;\n  {min_height}\n  background: {background};\n  color: var(--text-primary, var(--artifact-text));\n  font-family: var(--font-ui-family, ui-sans-serif, system-ui, -apple-system, \"Segoe UI\", sans-serif);\n}}\nbody {{\n  {body_extra}\n}}\nbutton, input, select, textarea {{\n  color: inherit;\n  font: inherit;\n  accent-color: var(--artifact-accent);\n}}\n* {{ scrollbar-color: var(--artifact-secondary) var(--artifact-canvas); }}\n</style>\n</head>\n<body>\n",
        tokens.color_scheme, tokens.color_scheme, tokens.canvas, tokens.foreground, tokens.secondary, tokens.accent
    ))
}

/// `wrapGenerativeUiHtml`.
pub fn wrap_generative_ui_html(
    html: &str,
    title: &str,
    theme: Option<&GenerativeUiThemeTokens>,
    options: &GenerativeUiWrapOptions,
) -> Result<String, String> {
    if html.is_empty() {
        return Err("render_artifact requires non-empty HTML.".to_owned());
    }
    let fragment = admit_html(html)?;
    let default = GenerativeUiThemeTokens::default();
    let tokens = theme.unwrap_or(&default);
    let head = guest_document_head(title, tokens, options, GENERATIVE_UI_GUEST_CSP)?;
    Ok(format!("{head}{fragment}\n</body>\n</html>\n"))
}

/// `generativeUiDraftDocumentHead`.
pub fn generative_ui_draft_document_head(
    title: &str,
    theme: Option<&GenerativeUiThemeTokens>,
    nonce: &str,
) -> Result<String, String> {
    if !NONCE_RE.as_ref().is_some_and(|re| re.is_match(nonce)) {
        return Err("Invalid bridge nonce.".to_owned());
    }
    let default = GenerativeUiThemeTokens::default();
    let tokens = theme.unwrap_or(&default);
    let options = GenerativeUiWrapOptions { inline: true, bridge_nonce: Some(nonce.to_owned()), still_image: false };
    guest_document_head(title, tokens, &options, &generative_ui_draft_csp(nonce))
}

/// `inlineGenerativeUiHostLibraries`.
pub fn inline_generative_ui_host_libraries<F>(
    guest_document: &str,
    libraries: &IndexMap<String, String>,
    include: F,
) -> Result<String, String>
where
    F: Fn(&str) -> bool,
{
    let mut inlined = guest_document.replacen(GENERATIVE_UI_GUEST_CSP, GENERATIVE_UI_EXPORT_CSP, 1);
    for name in GENERATIVE_UI_HOST_LIBS {
        let href = format!("{GENERATIVE_UI_PROTOCOL_SCHEME}://{name}");
        let tag = if name.ends_with(".css") {
            format!(r#"<link rel="stylesheet" href="{href}">"#)
        } else {
            format!(r#"<script src="{href}"></script>"#)
        };
        if !include(name) {
            inlined = inlined.replacen(&tag, "", 1);
            continue;
        }
        let source: &str = if name == GENERATIVE_UI_KIT_LIB {
            generative_ui_kit_css()
        } else {
            libraries
                .get(name)
                .map(String::as_str)
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("Export is missing host library {name}."))?
        };
        let replacement = if name.ends_with(".css") {
            format!("<style>\n{source}\n</style>")
        } else {
            format!("<script>\n{source}\n</script>")
        };
        inlined = inlined.replacen(&tag, &replacement, 1);
    }
    Ok(inlined)
}

/// `generativeUiExportDocument`.
pub fn generative_ui_export_document(
    html: &str,
    title: &str,
    libraries: &IndexMap<String, String>,
    theme: Option<&GenerativeUiThemeTokens>,
) -> Result<String, String> {
    let wrapped = wrap_generative_ui_html(html, title, theme, &GenerativeUiWrapOptions::default())?;
    let guest_document = inline_generative_ui_host_libraries(&wrapped, libraries, |_| true)?;
    let safe_title = escape_html(title);
    let escaped_srcdoc = escape_html(&guest_document);
    Ok(format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\">\n<meta http-equiv=\"Content-Security-Policy\" content=\"{GENERATIVE_UI_EXPORT_HOST_CSP}\">\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\n<title>{safe_title}</title>\n<style>\nhtml, body {{ margin: 0; width: 100%; height: 100%; overflow: hidden; }}\niframe {{ display: block; width: 100%; height: 100%; border: 0; }}\n</style>\n</head>\n<body>\n<iframe title=\"{safe_title}\" sandbox=\"{GENERATIVE_UI_IFRAME_SANDBOX}\" referrerpolicy=\"no-referrer\" srcdoc=\"{escaped_srcdoc}\"></iframe>\n</body>\n</html>\n"
    ))
}

/// `htmlArtifactByteLength`.
pub fn html_artifact_byte_length(html: &str) -> usize {
    html.len()
}

/// Re-export MIME type constant.
pub const ARTIFACT_MIME_TYPE: &str = HTML_ARTIFACT_MIME_TYPE;
