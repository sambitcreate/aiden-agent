//! Vendored generative-UI library path and KaTeX font inlining helpers
//! (`scripts/vendor-generative-ui-libs.mjs`).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use base64::Engine as _;
use regex::Regex;

/// `GENERATIVE_UI_VENDOR_SOURCES`.
pub const GENERATIVE_UI_VENDOR_SOURCES: [(&str, &[&str]); 4] = [
    ("chart.umd.min.js", &["chart.js", "dist", "chart.umd.min.js"]),
    ("plotly.min.js", &["plotly.js-dist-min", "plotly.min.js"]),
    ("katex.min.js", &["katex", "dist", "katex.min.js"]),
    ("katex.min.css", &["katex", "dist", "katex.min.css"]),
];

static FONT_BASENAME_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^KaTeX_[A-Za-z0-9._-]+\.(woff2|woff|ttf)$").ok());
static FONT_FACE_RULE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"@font-face\s*\{([^}]*)\}").ok());
static SRC_DECL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(^|;)(\s*src\s*:)([^;]*)").ok());
static FONT_SOURCE_ENTRY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"url\(([^)]*)\)(?:\s*format\(\s*['"]?([^)'"]*)['"]?\s*\))?"#).ok());
static URL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r#"url\(['"]?([^)'"]+)['"]?\)"#).ok());
static PLACEHOLDER_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\{\{([^}]+)\}\}").ok());

/// `vendorSourcePath`.
pub fn vendor_source_path(root: &Path, segments: &[&str]) -> PathBuf {
    let mut path = root.join("node_modules");
    for seg in segments {
        path.push(seg);
    }
    path
}

/// `vendorDestinationDirectory`.
pub fn vendor_destination_directory(root: &Path) -> PathBuf {
    root.join("resources").join("generative-ui")
}

fn mime_for_font(filename: &str) -> &'static str {
    if filename.ends_with(".woff2") {
        "font/woff2"
    } else if filename.ends_with(".woff") {
        "font/woff"
    } else {
        "font/ttf"
    }
}

fn is_woff2_source(raw_url: &str, format: Option<&str>) -> bool {
    if let Some(fmt) = format
        && !fmt.is_empty()
    {
        return fmt == "woff2";
    }
    let cleaned = raw_url.trim_matches(|c| c == '\'' || c == '"');
    let cleaned = cleaned.split('?').next().unwrap_or(cleaned);
    let cleaned = cleaned.split('#').next().unwrap_or(cleaned);
    cleaned.ends_with(".woff2")
}

/// `keepWoff2FontSources`.
pub fn keep_woff2_font_sources(css: &str) -> Result<String, String> {
    let Some(rule_re) = FONT_FACE_RULE_RE.as_ref() else { return Ok(css.to_owned()) };
    let Some(src_re) = SRC_DECL_RE.as_ref() else { return Ok(css.to_owned()) };
    let Some(entry_re) = FONT_SOURCE_ENTRY_RE.as_ref() else { return Ok(css.to_owned()) };

    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    for cap in rule_re.captures_iter(css) {
        let Some(full) = cap.get(0) else { continue };
        let Some(body_m) = cap.get(1) else { continue };
        out.push_str(&css[last..full.start()]);
        let rule = full.as_str();
        let body = body_m.as_str();
        let Some(src) = src_re.captures(body) else {
            return Err(format!("KaTeX @font-face has no src: {rule}"));
        };
        let src_full = src.get(0).map_or(0, |m| m.start());
        let g1_len = src.get(1).map_or(0, |m| m.as_str().len());
        let g2 = src.get(2).map_or("", |m| m.as_str());
        let g3 = src.get(3).map_or("", |m| m.as_str());
        let mut kept = Vec::new();
        for entry in entry_re.captures_iter(g3) {
            let raw_url = entry.get(1).map_or("", |m| m.as_str());
            let fmt = entry.get(2).map(|m| m.as_str());
            if is_woff2_source(raw_url, fmt)
                && let Some(m) = entry.get(0)
            {
                kept.push(m.as_str());
            }
        }
        if kept.is_empty() {
            return Err(format!("KaTeX @font-face has no woff2 source: {rule}"));
        }
        let start = src_full + g1_len;
        let next_body = format!("{}{}{}{}", &body[..start], g2, kept.join(","), &body[start + g2.len() + g3.len()..]);
        let prefix = &rule[..rule.len() - body.len() - 1];
        out.push_str(prefix);
        out.push_str(&next_body);
        out.push('}');
        last = full.end();
    }
    out.push_str(&css[last..]);
    Ok(out)
}

/// `inlineKatexFonts`.
pub fn inline_katex_fonts(css: &str, fonts_directory: &Path) -> Result<String, String> {
    let Some(url_re) = URL_RE.as_ref() else { return Ok(css.to_owned()) };
    let Some(base_re) = FONT_BASENAME_RE.as_ref() else { return Ok(css.to_owned()) };

    let mut out = String::with_capacity(css.len());
    let mut last = 0;
    for cap in url_re.captures_iter(css) {
        let Some(full) = cap.get(0) else { continue };
        let raw_url = cap.get(1).map_or("", |m| m.as_str());
        out.push_str(&css[last..full.start()]);
        let cleaned = raw_url.split('?').next().unwrap_or(raw_url);
        let cleaned = cleaned.split('#').next().unwrap_or(cleaned);
        if cleaned.starts_with("data:") {
            out.push_str(full.as_str());
            last = full.end();
            continue;
        }
        // Reject path traversal (`..`) as well as non-allowlisted basenames.
        if cleaned.contains("..") {
            return Err(format!("Unexpected KaTeX font URL: {raw_url}"));
        }
        let basename = Path::new(cleaned).file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !base_re.is_match(basename) {
            return Err(format!("Unexpected KaTeX font URL: {raw_url}"));
        }
        let font_path = fonts_directory.join(basename);
        if font_path.file_name().and_then(|s| s.to_str()) != Some(basename) {
            return Err(format!("Rejected KaTeX font path: {raw_url}"));
        }
        out.push_str(&format!(r#"url("data:{};base64,{{{{{basename}}}}}")"#, mime_for_font(basename)));
        last = full.end();
    }
    out.push_str(&css[last..]);
    Ok(out)
}

fn replace_font_placeholders(css: &str, fonts_directory: &Path) -> Result<String, String> {
    let Some(ph_re) = PLACEHOLDER_RE.as_ref() else { return Ok(css.to_owned()) };
    let Some(base_re) = FONT_BASENAME_RE.as_ref() else { return Ok(css.to_owned()) };
    let mut names = HashSet::new();
    for cap in ph_re.captures_iter(css) {
        if let Some(m) = cap.get(1) {
            names.insert(m.as_str().to_owned());
        }
    }
    let mut result = css.to_owned();
    for name in names {
        if !base_re.is_match(&name) {
            return Err(format!("Unexpected KaTeX font placeholder: {name}"));
        }
        let bytes =
            std::fs::read(fonts_directory.join(&name)).map_err(|e| format!("Failed reading font {name}: {e}"))?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(&bytes);
        result = result.replace(&format!("{{{{{name}}}}}"), &encoded);
    }
    Ok(result)
}

/// `vendorKatexCss`.
pub fn vendor_katex_css(css: &str, fonts_directory: &Path) -> Result<String, String> {
    let kept = keep_woff2_font_sources(css)?;
    let rewritten = inline_katex_fonts(&kept, fonts_directory)?;
    replace_font_placeholders(&rewritten, fonts_directory)
}
