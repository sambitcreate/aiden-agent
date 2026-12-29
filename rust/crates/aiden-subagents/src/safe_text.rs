//! Model-text normalization, snapshot text sanitization, and safe identifier validation
//! (ports of `main/services/subagents/model-text.ts` and the identifier/sanitization boundary in
//! `renderer/shared/subagent-runs.ts` + `renderer/shared/subagent-safe-text.ts`).

use std::collections::HashSet;
use std::sync::LazyLock;

use base64::Engine as _;
use fancy_regex::Regex as FancyRegex;
use icu_normalizer::ComposingNormalizerBorrowed;
use regex::Regex;

static ANSI_ESCAPE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\x1b(?:\[[0-?]*[ -/]*[@-~]|\][^\x07]*(?:\x07|\x1b\\)|[()][0-2A-Z])").ok());

static SAFE_ID_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9._:-]+$").ok());

static BARE_CREDENTIAL_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r"(?<![A-Za-z0-9])(?:(?:AKIA|ASIA)[0-9A-Z]{16}|AIza[0-9A-Za-z_-]{20,}|SG\.[0-9A-Za-z_-]{12,}\.[0-9A-Za-z_-]{12,}|eyJ[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}\.[0-9A-Za-z_-]{10,}|gh[pousr]_[0-9A-Za-z]{16,}|github_pat_[0-9A-Za-z_]{16,}|glpat-[0-9A-Za-z_-]{10,}|hf_[0-9A-Za-z]{10,}|npm_[0-9A-Za-z]{10,}|pypi-[0-9A-Za-z_-]{10,}|sk-[0-9A-Za-z_-]{8,}|(?:sk|rk)_(?:live|test)_[0-9A-Za-z]{12,}|xox[baprs]-[0-9A-Za-z-]{8,}|ya29\.[0-9A-Za-z_-]{10,}|(?:r8_|gsk_|pplx-|csk-|nvapi-)[0-9A-Za-z_-]{16,}|tskey-(?:auth|api)-[0-9A-Za-z_-]{16,}|[0-9a-fA-F]{8}-(?:[0-9a-fA-F]{4}-){3}[0-9a-fA-F]{12}:[0-9A-Za-z_-]{16,})(?![A-Za-z0-9])",
    )
    .ok()
});

static BEARER_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(r"(?i)(?<![A-Za-z0-9])Bearer\s+(?:\*{1,2}|_{1,2}|~~)?[A-Za-z0-9._~+/=-]+(?:\*{1,2}|_{1,2}|~~)?")
        .ok()
});
static BASIC_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(r"(?i)(?<![A-Za-z0-9])Basic\s+(?:\*{1,2}|_{1,2}|~~)?[A-Za-z0-9+/=]+(?:\*{1,2}|_{1,2}|~~)?").ok()
});
static CREDENTIAL_URI_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r"(?i)((?<![A-Za-z0-9])[a-z][a-z0-9+.-]*://)[^/@\s]+@").ok());
static ASSIGNMENT_SECRET_HINT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)auth|access|api|authorization|aws|client|connection|cookie|credential|database|db|encryption|github|passwd|password|private|pwd|refresh|secret|session|signing|token").ok()
});
static STANDALONE_CREDENTIAL_HINT_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)(?:AKIA|ASIA|AIza|SG\.|eyJ|gh[pousr]_|github_pat_|glpat-|hf_|npm_|pypi-|sk-|(?:sk|rk)_(?:live|test)_|xox[baprs]-|ya29\.|r8_|gsk_|pplx-|csk-|nvapi-|tskey-|[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}:)").ok()
});
static CONTEXTUAL_REGEX_LITERAL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:pattern|regex|regexp)\s+/(?:\\.|[^/\\\r\n])+/[dgimsuvy]*").ok());
static HTML_WEB_ROUTE_ATTR_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r#"\b(?:action|href|src)=(["'])/(?:_next|api|app|assets|docs|login|logout|settings|users)(?:/[A-Za-z0-9._~!$&'()*+,:=@%-]+)*["']"#).ok()
});
static POSIX_ROOT_PATH_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?m)(^|[^\p{L}\p{N}/])/(?=$|[\s)\]}"'`<>;,])"#).ok());
static WIN_ROOT_PATH_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?m)(^|[^\p{L}\p{N}])[A-Za-z]:[\\/](?=$|[\s)\]}"'`<>;,])"#).ok());
static INTERNAL_SECURITY_MARKUP_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r"(?<=[A-Za-z0-9_])(?:\*{1,2}|__|~~|`{1,3})(?=[A-Za-z0-9_=:])").ok());
static MARKDOWN_LINK_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\[([^\]]*)\]\(([^)]*)\)").ok());
static MARKDOWN_REF_LINK_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\[([^\]]+)\]\[([^\]]*)\]").ok());
static MARKDOWN_REF_DEF_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?m)^[ \t]*\[([^\]]+)\]:[ \t]*([^\r\n]+)$").ok());
static PERCENT_HEX_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"%([0-9A-Fa-f]{2})").ok());
static WHITESPACE_PERCENT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:%[0-9A-Fa-f]{2}[ \t\r\n]+){2,}%[0-9A-Fa-f]{2}").ok());
static ASSIGNED_SECRET_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?i)((?<![A-Za-z0-9_-])(?!(?:public[._ -]?token)(?=["'`]?[ \t]*[:=]))(?:\*{1,2}|_{1,2}|~~)?["'`]?(?:[A-Za-z0-9]{1,32}[._\-\s\u{00a0}\u{00b7}\u{2022}\u{2219}]{1,4}){0,8}(?:api[._\-\s\u{00a0}\u{00b7}]?key|auth(?:orization)?(?:[._\-\s\u{00a0}\u{00b7}]?token)?|access[._\-\s\u{00a0}\u{00b7}]?token|aws[._\-\s\u{00a0}\u{00b7}]?(?:access[._\-\s\u{00a0}\u{00b7}]?key[._\-\s\u{00a0}\u{00b7}]?id|secret[._\-\s\u{00a0}\u{00b7}]?access[._\-\s\u{00a0}\u{00b7}]?key|session[._\-\s\u{00a0}\u{00b7}]?token)|client[._\-\s\u{00a0}\u{00b7}]?secret|connection[._\-\s\u{00a0}\u{00b7}]?string|cookie|credentials?|database[._\-\s\u{00a0}\u{00b7}]?url|db[._\-\s\u{00a0}\u{00b7}]?url|encryption[._\-\s\u{00a0}\u{00b7}]?key|github[._\-\s\u{00a0}\u{00b7}]?token|id[._\-\s\u{00a0}\u{00b7}]?token|passwd|password|private[._\-\s\u{00a0}\u{00b7}]?token|pwd|refresh[._\-\s\u{00a0}\u{00b7}]?token|secret(?:[._\-\s\u{00a0}\u{00b7}]?(?:key|token))?|session(?:[._\-\s\u{00a0}\u{00b7}]?id)?|set[._\-\s\u{00a0}\u{00b7}]?cookie|signing[._\-\s\u{00a0}\u{00b7}]?key|token)["'`]?(?:\*{1,2}|_{1,2}|~~)?[ \t]*[:=][ \t]*)([^\r\n]+)"#,
    )
    .ok()
});
static ENV_ASSIGNMENT_PREFIX_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r"(?<![A-Za-z0-9])(?:\*{1,2}|_{1,2}|~~)?([A-Za-z_][A-Za-z0-9_]{0,63})(?:\*{1,2}|_{1,2}|~~)?([ \t]*[:=][ \t]*)",
    )
    .ok()
});
static SRC_DECL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:^|[;{}])\s*(?:const|let|var|type|interface|class|enum)\s+$").ok());
static SRC_FN_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\bfunction(?:\s+[A-Za-z_$][A-Za-z0-9_$]*)?\s*\([^)]*$").ok());
static SRC_CTRL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b(?:for|while|if|switch)\s*\([^)]*$").ok());
static SRC_DESTRUCT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:^|[;{}])\s*(?:const|let|var)\s+[\{\[][^;\r\n]{0,240}$").ok());
static HTTP_QUERY_PARAM_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)https?://[^\s<>"'`]*[?&][^?&\s<>"'`]*$"#).ok());
static HTML_TAG_OPEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^<[A-Za-z][A-Za-z0-9-]*").ok());
static HTML_ATTR_PREFIX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z_:][-A-Za-z0-9_:.]*$").ok());
static HTML_ENTITY_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"&(?:#(\d{1,7})|#[xX]([0-9A-Fa-f]{1,6})|([A-Za-z][A-Za-z0-9]{1,31}));").ok());
static PRIVATE_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?is)-----BEGIN (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)-----[\s\S]*?(?:-----END (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)-----|$)").ok()
});
static BIDI_CONTROL_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"[\u{061C}\u{200E}\u{200F}\u{202A}-\u{202E}\u{2066}-\u{2069}]").ok());
static SHORT_SECRET_INLINE_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?i)((?:^|[^A-Za-z0-9_-])(?:(?:my|your|the|secret|backup|wallet|totp|2fa|mfa|sms|card|bank|login)\s+)?(?:otp|pin(?:\s+(?:code|number))?|passcode|cvv|totp(?:_secret)?|seed|mnemonic|signature|private_key)["']?[ \t]*[:=][ \t]*["']?)([^\r\n"']+)"#,
    )
    .ok()
});
static RECOVERY_PHRASE_INLINE_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(?i)((?:^|[\s\-*•])(?:(?:secret|my|your|wallet|backup)\s+)?(?:seed|recovery|backup|mnemonic)[\s_-]*(?:phrase|words|codes?)[ \t]*[:=][ \t]*)([^\r\n]+)"#,
    )
    .ok()
});
static TOKEN_COUNT_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:max|total|input|output|prompt|completion|cache|cached|context|remaining|used)?[._-]?tokens$")
        .ok()
});
static OPAQUE_TOKEN_LINE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/=_-]{12,}$").ok());
static RECOVERY_CODE_LINE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^[A-Za-z0-9]{4,8}-[A-Za-z0-9]{4,8}(?:\s+[A-Za-z0-9]{4,8}-[A-Za-z0-9]{4,8})*$").ok());
static FILE_URL_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r#"(?i)\bfile://[^\r\n)\]}"'`<>;,]+"#).ok());
static HTTP_URL_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?i)(?<![A-Za-z0-9])https?://[^\s<>"'`]+"#).ok());
static HTTP_URL_LOCAL_POSIX_PATH_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^/+(?:Applications|Library|System|Users|Volumes|bin|dev|etc|home|mnt|opt|proc|root|run|sbin|srv|tmp|usr|var)(?:/|$)").ok()
});
static HTTP_URL_LOCAL_WIN_PATH_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^/+(?:[A-Za-z]:[\\/]|\\\\)").ok());
static GENERIC_POSIX_PATH_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?m)(^|[^\p{L}\p{N}/])/(?!/)[^\r\n)\]}"'`<>;,]+"#).ok());
static UNC_PATH_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?m)(^|[^\p{L}\p{N}])\\\\[^\r\n)\]}"'`<>;,]+"#).ok());
static WIN_PATH_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r#"(?m)(^|[^\p{L}\p{N}])[A-Za-z]:[\\/][^\r\n)\]}"'`<>;,]+"#).ok());
static NUMERIC_DIVISION_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\b\d+(?:\.\d+)?\s*/\s*\d+(?:\.\d+)?\b").ok());
static HTML_CLOSING_TAG_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"</[A-Za-z][A-Za-z0-9-]*\s*>").ok());
static CONTEXTUAL_WEB_ROUTE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"\b(?:[Ee]ndpoint|[Rr]oute|GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS)\s+/(?:_next|api|app|assets|docs|login|logout|settings|users)(?:/[A-Za-z0-9._~!$&'()*+,:=@%-]+)*").ok()
});
static HEX_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^(?:0x)?[0-9a-f]{16,}$").ok());
static BASE32_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^[A-Z2-7]{16,}={0,6}$").ok());
static BASE32HEX_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)^[A-V0-9]{16,}={0,6}$").ok());
static BASE64_TOKEN_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9+/_-]{8,}={0,2}$").ok());

static MARKDOWN_IMAGE_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"!\[[^\]]*\]\([^)]*\)|!\[[^\]]*\]\[[^\]]*\]").ok());
static MARKDOWN_MATH_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\$\$[\s\S]+?\$\$|\$[^$\r\n]+?\$").ok());
static GFM_WWW_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"(?i)\bwww\.[A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+(?:[^\s<>"'`]*)"#).ok());

const MAX_IDENTIFIER_ENCODING_SLICES: usize = 512;
const MARKDOWN_CONTENT_REDACTION: &str = "[REDACTED MARKDOWN CONTENT]";
const ENCODED_TEXT_REDACTION: &str = "[REDACTED ENCODED TEXT]";
const CONTROL_SPLIT_REDACTION: &str = "[REDACTED CONTROL-SPLIT TEXT]";

fn is_unsafe_model_control(ch: char) -> bool {
    let c = ch as u32;
    c <= 0x08 || c == 0x0b || c == 0x0c || (0x0e..=0x1f).contains(&c) || (0x7f..=0x9f).contains(&c)
}

fn is_non_line_control(ch: char) -> bool {
    let c = ch as u32;
    c <= 0x09 || c == 0x0b || c == 0x0c || (0x0e..=0x1f).contains(&c) || (0x7f..=0x9f).contains(&c)
}

/// `normalizeSubagentModelText`: strips ANSI escapes, normalizes CRLF/CR to LF, replaces unsafe
/// C0/C1 controls with spaces while preserving ordinary source, Markdown, Unicode and paths.
pub fn normalize_subagent_model_text(value: &str) -> String {
    let lf = value.replace("\r\n", "\n").replace('\r', "\n");
    let no_ansi = match ANSI_ESCAPE_RE.as_ref() {
        Some(re) => re.replace_all(&lf, "").into_owned(),
        None => lf,
    };
    no_ansi.chars().map(|c| if is_unsafe_model_control(c) { ' ' } else { c }).collect()
}

/// Collapses all line breaks and runs of whitespace into single spaces.
static LABEL_LINE_BREAK_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r"(?<![A-Za-z0-9_])([A-Z]{2,64}):[ \t]*(?:\r\n?|\n)[ \t]*").ok());

fn colon_block_name_is_label(name: &str) -> bool {
    name.len() >= 2 && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_uppercase()) && !is_secret_block_label(name)
}

pub fn collapse_subagent_text_to_single_line(value: &str) -> String {
    let joined = if value.contains(':')
        && (value.contains('\n') || value.contains('\r'))
        && let Some(re) = LABEL_LINE_BREAK_RE.as_ref()
    {
        re.replace_all(value, |caps: &fancy_regex::Captures<'_, str>| {
            let whole = caps.get(0).map_or("", |m| m.as_str());
            let name = caps.get(1).map_or("", |m| m.as_str());
            if colon_block_name_is_label(name) { format!("{name} — ") } else { whole.to_owned() }
        })
        .into_owned()
    } else {
        value.to_owned()
    };
    joined.replace(['\r', '\n', '\u{2028}', '\u{2029}'], " ").split_whitespace().collect::<Vec<_>>().join(" ")
}

fn decode_percent_once(value: &str) -> String {
    if !value.contains('%') {
        return value.to_owned();
    }
    let bytes = value.as_bytes();
    let mut out_bytes: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let Some(hi) = (bytes[i + 1] as char).to_digit(16)
            && let Some(lo) = (bytes[i + 2] as char).to_digit(16)
        {
            out_bytes.push(((hi << 4) | lo) as u8);
            i += 3;
            continue;
        }
        out_bytes.push(bytes[i]);
        i += 1;
    }
    match String::from_utf8(out_bytes) {
        Ok(s) => s,
        Err(_) => {
            // Fall back to ASCII-only percent decoding so one bad UTF-8 escape does not hide ASCII secrets.
            match PERCENT_HEX_RE.as_ref() {
                Some(re) => re
                    .replace_all(value, |caps: &regex::Captures<'_>| {
                        let hex = &caps[1];
                        if let Ok(code) = u8::from_str_radix(hex, 16)
                            && code <= 0x7f
                        {
                            return (code as char).to_string();
                        }
                        caps[0].to_owned()
                    })
                    .into_owned(),
                None => value.to_owned(),
            }
        }
    }
}

fn decode_percent_layers(value: &str) -> (String, bool) {
    if !value.contains('%') {
        return (value.to_owned(), false);
    }
    let mut cur = value.to_owned();
    for _ in 0..16 {
        if !cur.contains('%') {
            return (cur, false);
        }
        let next = decode_percent_once(&cur);
        if next == cur {
            return (cur, false);
        }
        cur = next;
    }
    let exhausted = decode_percent_once(&cur) != cur;
    (cur, exhausted)
}

fn sanitize_http_url(url: &str) -> String {
    let Some(scheme_pos) = url.find("://") else {
        return url.to_owned();
    };
    let authority_start = scheme_pos + 3;
    let rest = &url[authority_start..];
    let boundary_rel = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let boundary = authority_start + boundary_rel;
    if url.as_bytes().get(boundary) == Some(&b'/') {
        let path_part = &url[boundary..];
        let path_end_rel = path_part.find(['?', '#']).unwrap_or(path_part.len());
        let pathname = &path_part[..path_end_rel];
        let (decoded_path, exhausted) = decode_percent_layers(pathname);
        let comparable = strip_default_ignorables_and_nfkc(&decoded_path);
        if exhausted
            || HTTP_URL_LOCAL_POSIX_PATH_RE.as_ref().is_none_or(|r| r.is_match(&comparable))
            || HTTP_URL_LOCAL_WIN_PATH_RE.as_ref().is_none_or(|r| r.is_match(&comparable))
        {
            return format!("{}/REDACTED_ABSOLUTE_PATH", &url[..boundary]);
        }
    }
    if let Some(suffix_idx) = url.find(['?', '#']) {
        let (decoded_suffix, exhausted) = decode_percent_layers(&url[suffix_idx + 1..]);
        let suffix = strip_default_ignorables_and_nfkc(&decoded_suffix);
        if exhausted || has_absolute_path(&suffix) {
            return format!("{}REDACTED_ABSOLUTE_PATH", &url[..=suffix_idx]);
        }
    }
    url.to_owned()
}

fn has_absolute_path(value: &str) -> bool {
    FILE_URL_RE.as_ref().is_some_and(|r| r.is_match(value))
        || GENERIC_POSIX_PATH_RE.as_ref().is_some_and(|r| r.is_match(value).unwrap_or(false))
        || POSIX_ROOT_PATH_RE.as_ref().is_some_and(|r| r.is_match(value).unwrap_or(false))
        || UNC_PATH_RE.as_ref().is_some_and(|r| r.is_match(value).unwrap_or(false))
        || WIN_PATH_RE.as_ref().is_some_and(|r| r.is_match(value).unwrap_or(false))
        || WIN_ROOT_PATH_RE.as_ref().is_some_and(|r| r.is_match(value).unwrap_or(false))
}

fn strip_bidi_controls(value: &str) -> String {
    match BIDI_CONTROL_RE.as_ref() {
        Some(re) => re.replace_all(value, "").into_owned(),
        None => value.to_owned(),
    }
}

fn is_secret_block_label(label: &str) -> bool {
    let trimmed = label.trim().trim_start_matches(['-', '*', '•', ' ']);
    let lower = trimmed.to_ascii_lowercase();
    let compact: String = lower.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    if matches!(
        compact.as_str(),
        "apikey"
            | "apitoken"
            | "authtoken"
            | "accesstoken"
            | "refreshtoken"
            | "idtoken"
            | "passphrase"
            | "password"
            | "passwd"
            | "pwd"
            | "key"
            | "privatekey"
            | "secret"
            | "secrets"
            | "secretkey"
            | "credentials"
            | "credential"
            | "creds"
            | "otp"
            | "passcode"
            | "cvv"
            | "pin"
            | "pincode"
            | "pinnumber"
            | "seed"
            | "seedphrase"
            | "seedwords"
            | "recoveryphrase"
            | "recoverycodes"
            | "recoverycode"
            | "backupphrase"
            | "backupcodes"
            | "mnemonic"
            | "mnemonicwords"
            | "totp"
            | "totpsecret"
            | "signature"
            | "secretrecoveryphrase"
            | "myseedphrase"
            | "yourrecoveryphrase"
    ) {
        return true;
    }
    lower.ends_with(" seed phrase")
        || lower.ends_with(" recovery phrase")
        || lower.ends_with(" backup phrase")
        || lower.ends_with(" recovery codes")
        || lower.ends_with(" api key")
        || lower.ends_with(" secret key")
}

fn is_phrase_or_code_label(label: &str) -> bool {
    let lower = label.trim().trim_start_matches(['-', '*', '•', ' ']).to_ascii_lowercase();
    lower.contains("seed") || lower.contains("recovery") || lower.contains("backup") || lower.contains("mnemonic")
}

fn looks_like_seed_words_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    // Single lowercase/numbered word or list of >= 3 bare words (not prose with articles/verbs/period)
    let words: Vec<&str> =
        trimmed.split(|c: char| c.is_whitespace() || c == ',' || c == ';').filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return false;
    }
    // Numbered single-word line like "1. fake" or "12) access"
    if words.len() == 2 {
        let num_part = words[0].trim_end_matches(['.', '-', ')']);
        if !num_part.is_empty()
            && num_part.chars().all(|c| c.is_ascii_digit())
            && words[1].chars().all(|c| c.is_ascii_alphabetic())
        {
            return true;
        }
    }
    // Numbered list like "1. fake 2. abandon ..." or "1-fake 2-abandon" or "1.fake"
    if words.iter().all(|w| {
        let stripped = w.trim_start_matches(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-' | ')'));
        if stripped.is_empty() {
            // Bare ordinal token like "1." in "1. fake 2. abandon ..."
            let num_only = w.trim_end_matches(['.', '-', ')']);
            !num_only.is_empty() && num_only.chars().all(|c| c.is_ascii_digit())
        } else {
            stripped.chars().all(|c| c.is_ascii_alphabetic())
        }
    }) {
        if words.len() >= 4 {
            // Exclude obvious English sentences like "Use a hardware wallet." or "None yet."
            if trimmed.ends_with('.') && words.len() < 8 {
                return false;
            }
            if words.iter().any(|w| {
                matches!(
                    w.to_ascii_lowercase().as_str(),
                    "use" | "pick" | "are" | "the" | "none" | "then" | "we" | "checked" | "stored"
                )
            }) {
                return false;
            }
            return true;
        }
        if words.len() == 1
            && !trimmed.ends_with('.')
            && words[0].chars().all(|c| c.is_ascii_alphabetic())
            && words[0].len() >= 3
        {
            return true;
        }
        if words.len() == 2 && words[0].trim_end_matches(['.', '-', ')']).chars().all(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    RECOVERY_CODE_LINE_RE.as_ref().is_some_and(|re| re.is_match(trimmed))
}

fn looks_like_opaque_token_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.len() < 12 || trimmed.contains(char::is_whitespace) {
        return false;
    }
    if line_is_path_or_version(trimmed) {
        return false;
    }
    if !OPAQUE_TOKEN_LINE_RE.as_ref().is_some_and(|re| re.is_match(trimmed)) {
        return false;
    }
    let has_upper = trimmed.chars().any(|c| c.is_ascii_uppercase());
    let has_lower = trimmed.chars().any(|c| c.is_ascii_lowercase());
    let has_digit = trimmed.chars().any(|c| c.is_ascii_digit());
    (has_upper && has_lower && has_digit) || (has_digit && (has_upper || has_lower) && trimmed.len() >= 14)
}

/// Returns true if a trimmed line looks like a file path, filename with extension, or semver.
pub fn line_is_path_or_version(trimmed: &str) -> bool {
    if trimmed.is_empty() || trimmed.contains(char::is_whitespace) {
        return false;
    }
    if trimmed.starts_with('v') && trimmed[1..].chars().all(|c| c.is_ascii_digit() || c == '.') && trimmed.contains('.')
    {
        return true;
    }
    if trimmed.contains('/') && !trimmed.contains('=') && !trimmed.contains(':') {
        return true;
    }
    // Common filename like README.md, config.ts, package.json
    if let Some((stem, ext)) = trimmed.rsplit_once('.')
        && !stem.is_empty()
        && stem.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-'))
        && (1..=5).contains(&ext.len())
        && ext.chars().all(|c| c.is_ascii_alphabetic())
    {
        return true;
    }
    false
}

/// Redacts secret-named multi-line blocks (`API_KEY:\n  secret\n`, `Seed phrase:\n  word...\n`,
/// `Recovery codes:\n1234-5678\n`), plus optional lone opaque tokens under generic labels for
/// snapshot surfaces.
pub fn redact_sensitive_next_line_blocks(value: &str, include_generic_opaque_label: bool) -> String {
    let lines: Vec<&str> = value.split('\n').collect();
    let mut out: Vec<String> = Vec::with_capacity(lines.len());
    let mut i = 0usize;
    while i < lines.len() {
        let line = lines[i];
        let trimmed = line.trim();
        if let Some(label) = trimmed.strip_suffix(':') {
            let secret_label = is_secret_block_label(label);
            let phrase_label = is_phrase_or_code_label(label);
            if secret_label {
                out.push(line.to_owned());
                let mut j = i + 1;
                let mut redacted_any = false;
                while j < lines.len() {
                    let next = lines[j];
                    let next_trim = next.trim();
                    if next_trim.is_empty() {
                        break;
                    }
                    let is_indented = next.starts_with(' ') || next.starts_with('\t');
                    if is_indented {
                        if phrase_label && next_trim.ends_with('.') && next_trim.split_whitespace().count() < 8 {
                            break;
                        }
                        redacted_any = true;
                        j += 1;
                    } else if phrase_label && looks_like_seed_words_line(next) {
                        redacted_any = true;
                        j += 1;
                    } else {
                        break;
                    }
                }
                if redacted_any {
                    out.push("[REDACTED]".to_owned());
                    i = j;
                    continue;
                }
                i += 1;
                continue;
            } else if include_generic_opaque_label
                && !label.is_empty()
                && label.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ' '))
                && i + 1 < lines.len()
            {
                let next = lines[i + 1];
                if (next.starts_with(' ') || next.starts_with('\t')) && looks_like_opaque_token_line(next) {
                    out.push(line.to_owned());
                    out.push("  [REDACTED]".to_owned());
                    i += 2;
                    continue;
                }
            }
        }
        out.push(line.to_owned());
        i += 1;
    }
    out.join("\n")
}

fn is_prose_short_secret_value(key_lower: &str, raw_val: &str) -> bool {
    let val = raw_val.trim();
    if val.is_empty() {
        return true;
    }
    if val.starts_with('$') || val.starts_with("process.env.") {
        return true;
    }
    if val.split_whitespace().next().is_some_and(|w| w.contains('(')) {
        return true;
    }
    let lower = val.to_ascii_lowercase();
    if matches!(
        lower.as_str(),
        "string" | "string;" | "number" | "number;" | "sha256" | "sha512" | "ed25519" | "rsa" | "hmac"
    ) {
        return true;
    }
    if lower.starts_with("see the docs")
        || lower.starts_with("sent by")
        || lower.starts_with("required for")
        || lower.starts_with("the user ")
    {
        return true;
    }
    if lower.contains("digits") || lower.contains("flow") {
        return true;
    }
    // Random numeric seed like `"seed": 1337`, `seed=1234`, `Seed: 12345`
    if key_lower.ends_with("seed")
        && val
            .split_whitespace()
            .next()
            .is_some_and(|w| w.trim_end_matches([',', ';']).chars().all(|c| c.is_ascii_digit()))
    {
        return true;
    }
    false
}

/// Redacts inline secret-named values (`OTP: 731905`, `PIN=4821`, `CVV: 381`, `Seed phrase: ...`,
/// `Recovery codes: ...`, `Signature: abcdef0123456789`, etc.) while preserving prose.
pub fn redact_secret_named_same_line_values(value: &str) -> String {
    let mut out = Vec::new();
    let mut prev_was_recovery_redaction = false;
    for line in value.split('\n') {
        if prev_was_recovery_redaction {
            if looks_like_seed_words_line(line) {
                continue;
            }
            prev_was_recovery_redaction = false;
        }
        let mut s = line.to_owned();
        if let Some(re) = RECOVERY_PHRASE_INLINE_RE.as_ref() {
            let mut replaced = String::with_capacity(s.len());
            let mut cursor = 0usize;
            for caps in re.captures_iter(&s).flatten() {
                let Some(full) = caps.get(0) else { continue };
                let Some(prefix) = caps.get(1) else { continue };
                let Some(rest) = caps.get(2) else { continue };
                let rest_trim = rest.as_str().trim();
                let should_redact = looks_like_seed_words_line(rest_trim)
                    || rest_trim.split_whitespace().count() >= 6
                    || rest_trim.split_whitespace().all(|w| w.contains('-') && w.len() >= 6);
                replaced.push_str(&s[cursor..full.start()]);
                if should_redact {
                    replaced.push_str(prefix.as_str());
                    replaced.push_str("[REDACTED]");
                    prev_was_recovery_redaction = true;
                } else {
                    replaced.push_str(full.as_str());
                }
                cursor = full.end();
            }
            replaced.push_str(&s[cursor..]);
            s = replaced;
        }
        if let Some(re) = SHORT_SECRET_INLINE_RE.as_ref() {
            let mut replaced = String::with_capacity(s.len());
            let mut cursor = 0usize;
            for caps in re.captures_iter(&s).flatten() {
                let Some(full) = caps.get(0) else { continue };
                let Some(prefix) = caps.get(1) else { continue };
                let Some(rest) = caps.get(2) else { continue };
                let key_lower =
                    prefix.as_str().trim_end_matches([':', '=', ' ', '\t', '"', '\'']).trim().to_ascii_lowercase();
                let rest_str = rest.as_str();
                if is_prose_short_secret_value(&key_lower, rest_str) {
                    replaced.push_str(&s[cursor..full.end()]);
                    cursor = full.end();
                    continue;
                }
                // Check if rest is a multi-word seed phrase or single token followed by prose.
                let first_tok = rest_str.split_whitespace().next().unwrap_or("");
                if first_tok.starts_with("[REDACTED") {
                    replaced.push_str(&s[cursor..full.end()]);
                    cursor = full.end();
                    continue;
                }
                let rest_after_tok = &rest_str[first_tok.len()..];
                let redact_whole = key_lower.ends_with("seed") && rest_str.split_whitespace().count() >= 6;
                let tok_clean = first_tok.trim_end_matches(['.', ',', ';', ')', '}', ']']);
                let looks_secret_tok = if key_lower.contains("signature") {
                    tok_clean.len() >= 10 && tok_clean.chars().any(|c| c.is_ascii_digit())
                } else if key_lower.ends_with("seed") {
                    tok_clean.len() >= 10 && tok_clean.chars().any(|c| c.is_ascii_alphabetic())
                } else {
                    !tok_clean.is_empty() && !tok_clean.starts_with('$') && tok_clean != "[REDACTED]"
                };
                replaced.push_str(&s[cursor..full.start()]);
                if redact_whole {
                    replaced.push_str(prefix.as_str());
                    replaced.push_str("[REDACTED]");
                } else if looks_secret_tok {
                    replaced.push_str(prefix.as_str());
                    replaced.push_str("[REDACTED]");
                    let trailing_punct = &first_tok[tok_clean.len()..];
                    replaced.push_str(trailing_punct);
                    replaced.push_str(rest_after_tok);
                } else {
                    replaced.push_str(full.as_str());
                }
                cursor = full.end();
            }
            replaced.push_str(&s[cursor..]);
            s = replaced;
        }
        out.push(s);
    }
    out.join("\n")
}

fn ends_in_credential_redaction(line: &str) -> bool {
    let trimmed = line.trim_end().trim_end_matches(['"', '\'', '`', ',', ';']);
    if trimmed.ends_with("[REDACTED ABSOLUTE PATH]") {
        return false;
    }
    trimmed.ends_with("[REDACTED]")
        || trimmed.ends_with("[REDACTED CREDENTIAL]")
        || trimmed.ends_with("[REDACTED ENVIRONMENT VALUE]")
        || trimmed.ends_with("[REDACTED PRIVATE KEY]")
}

fn reads_as_prose_line(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.chars().any(|c| c.is_ascii_alphanumeric()) {
        return true;
    }
    if line_is_path_or_version(trimmed) {
        return true;
    }
    // Single capitalized word ending in punctuation like `Done.`
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() >= 2
        && chars[0].is_ascii_uppercase()
        && matches!(chars[chars.len() - 1], '.' | '!' | '?')
        && chars[1..chars.len() - 1].iter().all(|c| c.is_ascii_lowercase())
    {
        return true;
    }
    // Multiple ordinary words (has spaces and doesn't look like a split opaque token tail)
    if trimmed.contains(char::is_whitespace) {
        let parts: Vec<&str> = trimmed.split_whitespace().collect();
        let has_opaque = parts.iter().any(|p| {
            p.len() >= 8 && p.chars().any(|c| c.is_ascii_digit()) && p.chars().any(|c| c.is_ascii_alphabetic())
        });
        if !has_opaque {
            return true;
        }
    }
    false
}

/// Returns true if `line` looks like a wrapped continuation of a redacted secret on `previous`.
pub fn is_wrapped_secret_tail(previous: Option<&str>, line: &str) -> bool {
    let Some(prev) = previous else {
        return false;
    };
    if !ends_in_credential_redaction(prev) {
        return false;
    }
    let trimmed = line.trim();
    if trimmed.is_empty() || reads_as_prose_line(trimmed) {
        return false;
    }
    // Continuation of a wrapped key/token/JWT/base64 value
    let stripped = trimmed.trim_end_matches(['"', '\'', ',', ';']);
    stripped.len() >= 6
        && stripped
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=' | '_' | '-' | '.' | ':' | ' '))
}

fn is_token_count_assignment(prefix: &str, value: &str) -> bool {
    let key = prefix
        .trim_end_matches([':', '=', ' ', '\t', '"', '\'', '*', '_', '~'])
        .rsplit(|c: char| c.is_whitespace() || matches!(c, '{' | ',' | '(' | '"' | '\''))
        .next()
        .unwrap_or("");
    if !TOKEN_COUNT_KEY_RE.as_ref().is_some_and(|re| re.is_match(key)) {
        return false;
    }
    let first = value.split_whitespace().next().unwrap_or("");
    let num = first.trim_end_matches([',', ';', '}', ')']);
    !num.is_empty() && num.chars().all(|c| c.is_ascii_digit() || c == ',')
}

/// `sanitizeCredentialText`: credential redaction without path or prose rewriting (PEM blocks,
/// Bearer/Basic, credential URIs, assigned secrets).
pub fn sanitize_credential_text(value: &str) -> String {
    sanitize_credentials_only(value)
}

fn sanitize_credentials_only(value: &str) -> String {
    let mut s = strip_bidi_controls(value);
    if (s.contains('*') || s.contains('`') || s.contains("__") || s.contains("~~"))
        && let Some(re) = INTERNAL_SECURITY_MARKUP_RE.as_ref()
    {
        let candidate = re.replace_all(&s, "").into_owned();
        if candidate != s
            && (ASSIGNMENT_SECRET_HINT_RE.as_ref().is_some_and(|r| r.is_match(&candidate))
                || candidate.to_ascii_lowercase().contains("bearer ")
                || candidate.to_ascii_lowercase().contains("basic "))
        {
            s = candidate;
        }
    }
    if s.contains("-----BEGIN")
        && let Some(re) = PRIVATE_KEY_RE.as_ref()
    {
        s = re.replace_all(&s, "[REDACTED PRIVATE KEY]").into_owned();
    }
    if s.to_ascii_lowercase().contains("bearer")
        && let Some(re) = BEARER_RE.as_ref()
    {
        s = re.replace_all(&s, "Bearer [REDACTED]").into_owned();
    }
    if s.to_ascii_lowercase().contains("basic")
        && let Some(re) = BASIC_RE.as_ref()
    {
        s = re.replace_all(&s, "Basic [REDACTED]").into_owned();
    }
    if s.contains("://")
        && s.contains('@')
        && let Some(re) = CREDENTIAL_URI_RE.as_ref()
    {
        s = re.replace_all(&s, "${1}[REDACTED]@").into_owned();
    }
    if (s.contains('=') || s.contains(':'))
        && ASSIGNMENT_SECRET_HINT_RE.as_ref().is_some_and(|r| r.is_match(&s))
        && let Some(re) = ASSIGNED_SECRET_RE.as_ref()
    {
        let mut lines_out: Vec<String> = Vec::new();
        for line in s.split('\n') {
            if !(line.contains('=') || line.contains(':'))
                || !ASSIGNMENT_SECRET_HINT_RE.as_ref().is_some_and(|r| r.is_match(line))
            {
                lines_out.push(line.to_owned());
                continue;
            }
            let mut out = String::with_capacity(line.len());
            let mut cursor = 0usize;
            let mut pos = 0usize;
            while pos < line.len() {
                let Ok(Some(caps)) = re.captures_from_pos(line, pos) else { break };
                let Some(full) = caps.get(0) else { break };
                let Some(p1) = caps.get(1) else { break };
                let Some(p2) = caps.get(2) else { break };
                pos = full.end().max(pos + 1);
                // `redactAssignedSecretLines`: an already-redacted JSON property value is kept
                // whole so re-sanitizing redacted JSON never breaks it or hides its siblings.
                if is_json_property_prefix(p1.as_str())
                    && let Some(json_end) = redacted_json_value_end(line, p2.start())
                {
                    out.push_str(&line[cursor..json_end]);
                    cursor = json_end;
                    pos = json_end;
                    continue;
                }
                let val_trim = p2.as_str().trim();
                let val_clean = val_trim.trim_end_matches([';', ',', '}', ']']).trim();
                let preserve = is_token_count_assignment(p1.as_str(), val_trim)
                    || val_clean.starts_with("process.env.")
                    || val_clean.starts_with("import.meta.env.")
                    || val_clean.starts_with("currentSession.")
                    || (p1.as_str().to_ascii_lowercase().contains("authorization")
                        && (val_clean.eq_ignore_ascii_case("role based")
                            || val_clean.eq_ignore_ascii_case("role-based")
                            || val_clean.eq_ignore_ascii_case("role")))
                    || val_trim == "[REDACTED]"
                    || val_trim.starts_with("[REDACTED]");
                out.push_str(&line[cursor..full.start()]);
                if preserve {
                    out.push_str(full.as_str());
                } else {
                    out.push_str(p1.as_str());
                    out.push_str("[REDACTED]");
                }
                cursor = full.end();
            }
            out.push_str(&line[cursor..]);
            lines_out.push(out);
        }
        s = lines_out.join("\n");
    }
    if STANDALONE_CREDENTIAL_HINT_RE.as_ref().is_some_and(|r| r.is_match(&s))
        && let Some(re) = BARE_CREDENTIAL_RE.as_ref()
    {
        s = re.replace_all(&s, "[REDACTED CREDENTIAL]").into_owned();
    }
    s
}

/// Fast high-confidence credential detector (`containsHighConfidenceSecret`).
pub fn contains_high_confidence_secret(value: &str) -> bool {
    let lf = value.replace("\r\n", "\n").replace('\r', "\n");
    if contains_obfuscated_assignment_key(&lf) {
        return true;
    }
    let normalized = strip_default_ignorables_and_nfkc(&lf);
    sanitize_credentials_only(&normalized) != normalized
}

/// High-confidence credential detector including reversible encodings (`containsHighConfidenceSecretIncludingEncodings`).
pub fn contains_high_confidence_secret_including_encodings(value: &str) -> bool {
    if contains_high_confidence_secret(value) {
        return true;
    }
    let (pct, exhausted) = decode_percent_layers(value);
    if exhausted {
        return true;
    }
    if pct != value && contains_high_confidence_secret(&pct) {
        return true;
    }
    encoded_payload_is_unsafe(value, false) || (pct != value && encoded_payload_is_unsafe(&pct, false))
}

fn confusable_to_ascii(ch: char) -> Option<char> {
    match ch {
        'Α' | 'А' => Some('a'),
        'Β' | 'В' => Some('b'),
        'Е' | 'Ε' => Some('e'),
        'Ζ' => Some('z'),
        'Η' | 'Н' => Some('h'),
        'Ι' | 'І' => Some('i'),
        'Ј' => Some('j'),
        'Κ' | 'К' => Some('k'),
        'Μ' | 'М' => Some('m'),
        'Ν' => Some('n'),
        'Ο' | 'О' => Some('o'),
        'Ρ' | 'Р' => Some('p'),
        'Ѕ' => Some('s'),
        'Τ' | 'Т' => Some('t'),
        'Υ' | 'У' => Some('y'),
        'Χ' | 'Х' => Some('x'),
        'α' | 'а' => Some('a'),
        'β' | 'в' => Some('b'),
        'г' => Some('r'),
        'ε' | 'е' => Some('e'),
        'ι' | 'і' => Some('i'),
        'ј' => Some('j'),
        'κ' | 'к' => Some('k'),
        'м' => Some('m'),
        'ο' | 'о' => Some('o'),
        'ρ' | 'р' => Some('p'),
        'с' => Some('c'),
        'ѕ' => Some('s'),
        'τ' | 'т' => Some('t'),
        'υ' | 'у' => Some('y'),
        'χ' | 'х' => Some('x'),
        'ԁ' => Some('d'),
        _ => None,
    }
}

fn contains_obfuscated_assignment_key(value: &str) -> bool {
    if !value.contains('=') && !value.contains(':') {
        return false;
    }
    const SENSITIVE_SKELETONS: &[&str] = &[
        "authtoken",
        "accesstoken",
        "apikey",
        "authorization",
        "authorizationtoken",
        "awsaccesskeyid",
        "awssecretaccesskey",
        "awssessiontoken",
        "clientsecret",
        "connectionstring",
        "cookie",
        "credential",
        "credentials",
        "databaseurl",
        "dburl",
        "encryptionkey",
        "githubtoken",
        "idtoken",
        "passwd",
        "password",
        "privatetoken",
        "pwd",
        "refreshtoken",
        "secret",
        "secretkey",
        "secrettoken",
        "session",
        "sessionid",
        "setcookie",
        "signingkey",
        "token",
    ];
    let chars: Vec<char> = value.chars().collect();
    for delim in 0..chars.len() {
        if chars[delim] != '=' && chars[delim] != ':' {
            continue;
        }
        let mut end = delim;
        while end > 0 && chars[end - 1].is_whitespace() {
            end -= 1;
        }
        let mut start = end;
        let mut len = 0usize;
        while start > 0
            && len < 64
            && !matches!(chars[start - 1], ' ' | '\t' | '\r' | '\n' | ':' | '=' | ',' | ';' | '{' | '}' | '[' | ']')
        {
            start -= 1;
            len += 1;
        }
        if len < 2 {
            continue;
        }
        let raw_key: String = chars[start..end].iter().collect();
        let norm_key = ComposingNormalizerBorrowed::new_nfkc().normalize(&raw_key).into_owned();
        let key = norm_key.trim_matches(['"', '\'', '`']);
        let has_non_ascii = key.chars().any(|c| (c as u32) > 0x7f);
        let mut skeleton = String::new();
        let mut ascii_signals = 0usize;
        let mut has_unknown = false;
        for ch in key.chars() {
            if matches!(ch, '_' | '-') || (0x0300..=0x036f).contains(&(ch as u32)) {
                continue;
            }
            if let Some(mapped) = confusable_to_ascii(ch) {
                ascii_signals += 1;
                skeleton.push(mapped);
            } else if ch.is_ascii_alphanumeric() {
                ascii_signals += 1;
                skeleton.push(ch.to_ascii_lowercase());
            } else {
                has_unknown = true;
            }
        }
        if !has_unknown {
            if !has_non_ascii {
                continue;
            }
            if SENSITIVE_SKELETONS.contains(&skeleton.as_str()) {
                return true;
            }
        } else if ascii_signals >= 2 && SENSITIVE_SKELETONS.contains(&skeleton.as_str()) {
            return true;
        }
    }
    false
}

/// `sanitizePartialFindingsForParent` (port of `subagent-work-text-filter.ts`).
pub fn sanitize_partial_findings_for_parent(reports: &[&str]) -> String {
    const MAX_CROSS_REPORT_PAIR_CHECKS: usize = 4_096;
    const SAFETY_SCAN_OMITTED_NOTE: &str = "Additional partial findings omitted after safety scan limit.";

    fn strip_zero_width_and_nfkc(line: &str) -> String {
        let stripped: String =
            line.chars().filter(|c| !matches!(*c as u32, 0x200b..=0x200f | 0x2060 | 0xfeff | 0x061c)).collect();
        ComposingNormalizerBorrowed::new_nfkc().normalize(&stripped).into_owned()
    }

    fn line_has_encoded_credential(line: &str) -> bool {
        // Check individual whitespace-separated tokens for base64/hex/base32 encoded credentials
        // (e.g. `Encoded credential: T1BFTkFJX0FQSV9LRVk9...`).
        for token in
            line.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '`' | ',' | ';' | '(' | ')' | '[' | ']'))
        {
            let trimmed = token.trim();
            if trimmed.len() >= 12 && encoded_payload_is_unsafe(trimmed, true) {
                return true;
            }
        }
        false
    }

    let mut joined_reports: Vec<String> = Vec::with_capacity(reports.len());
    let mut key_open = false;
    for &entry in reports {
        let lf = entry.replace("\r\n", "\n").replace('\r', "\n");
        let cleaned = strip_bidi_controls(&match ANSI_ESCAPE_RE.as_ref() {
            Some(re) => re.replace_all(&lf, "").into_owned(),
            None => lf,
        });
        let text = if key_open {
            if let Some(end_pos) = cleaned.find("-----END ") {
                let after = &cleaned[end_pos..];
                let line_end = after.find('\n').map_or(cleaned.len(), |p| end_pos + p);
                key_open = false;
                format!("[REDACTED PRIVATE KEY]{}", &cleaned[line_end..])
            } else {
                "[REDACTED PRIVATE KEY]".to_owned()
            }
        } else {
            let pem_fixed = redact_unclosed_pem(&cleaned);
            if cleaned.contains("-----BEGIN ") && !cleaned.contains("-----END ") {
                key_open = true;
            }
            pem_fixed
        };
        let blocks_redacted = redact_sensitive_next_line_blocks(&text, false);
        joined_reports.push(redact_secret_named_same_line_values(&blocks_redacted));
    }

    let mut safe_lines: Vec<String> = Vec::new();
    for (r_idx, report) in joined_reports.iter().enumerate() {
        if r_idx > 0 {
            safe_lines.push(String::new());
        }
        for line in report.split('\n') {
            let had_ctrl = line.chars().any(is_non_line_control);
            let cleaned_line: String = if had_ctrl {
                line.chars().map(|c| if is_non_line_control(c) { ' ' } else { c }).collect()
            } else {
                line.to_owned()
            };
            let direct = redact_secret_named_same_line_values(&sanitize_credentials_only(&cleaned_line));
            let prev = safe_lines.last().map(String::as_str);
            if is_wrapped_secret_tail(prev, &cleaned_line) {
                safe_lines.push("[REDACTED CREDENTIAL]".to_owned());
            } else if had_ctrl {
                let compact: String = line.chars().filter(|c| !is_non_line_control(*c)).collect();
                let compact_safe = sanitize_credentials_only(&compact);
                if compact_safe != compact {
                    safe_lines.push("[REDACTED CREDENTIAL]".to_owned());
                } else {
                    safe_lines.push(direct);
                }
            } else {
                let nfkc = strip_zero_width_and_nfkc(&direct);
                if (nfkc != direct && sanitize_credentials_only(&nfkc) != nfkc) || line_has_encoded_credential(&direct)
                {
                    safe_lines.push("[REDACTED CREDENTIAL]".to_owned());
                } else {
                    safe_lines.push(direct);
                }
            }
        }
    }

    // Check 2- and 3-line wrapped credentials cut mid-token (e.g., `sk-proj-FAKE\nEFAKE...` or
    // `OPENAI_API_\n\nKEY=split-secret-value`).
    let mut redact_indices: HashSet<usize> = HashSet::new();
    let non_empty_indices: Vec<usize> =
        safe_lines.iter().enumerate().filter(|(_, l)| !l.trim().is_empty()).map(|(i, _)| i).collect();
    for width in 2..=3usize {
        if non_empty_indices.len() < width {
            continue;
        }
        for win in non_empty_indices.windows(width) {
            if win.iter().any(|idx| redact_indices.contains(idx)) {
                continue;
            }
            if win.iter().any(|idx| reads_as_prose_line(&safe_lines[*idx])) {
                continue;
            }
            let joined: String = win.iter().map(|idx| safe_lines[*idx].trim()).collect();
            if sanitize_credentials_only(&joined) != joined {
                for &idx in win {
                    redact_indices.insert(idx);
                }
            }
        }
    }

    // Cross-report split assignment key scan with bounded pair-check budget.
    let mut pair_checks = 0usize;
    let mut scan_exhausted_at: Option<usize> = None;
    let mut non_prose_indices: Vec<usize> = Vec::new();
    'outer: for &idx in &non_empty_indices {
        if redact_indices.contains(&idx) {
            continue;
        }
        let cur_trimmed = safe_lines[idx].trim();
        if reads_as_prose_line(cur_trimmed) {
            continue;
        }
        for &prev_idx in &non_prose_indices {
            if redact_indices.contains(&prev_idx) {
                continue;
            }
            pair_checks += 1;
            if pair_checks > MAX_CROSS_REPORT_PAIR_CHECKS {
                scan_exhausted_at = Some(idx);
                break 'outer;
            }
            let combined = format!("{}{}", safe_lines[prev_idx].trim(), cur_trimmed);
            let nfkc_combined = strip_zero_width_and_nfkc(&combined);
            if sanitize_credentials_only(&nfkc_combined) != nfkc_combined {
                redact_indices.insert(prev_idx);
                redact_indices.insert(idx);
            }
        }
        non_prose_indices.push(idx);
    }

    for idx in redact_indices {
        safe_lines[idx] = "[REDACTED CREDENTIAL]".to_owned();
    }
    if let Some(cutoff) = scan_exhausted_at {
        safe_lines.truncate(cutoff);
        safe_lines.push(SAFETY_SCAN_OMITTED_NOTE.to_owned());
    }
    safe_lines.join("\n").trim().to_owned()
}

/// `sanitizeSubagentWorkText`: display filter for a helper's own words.
pub fn sanitize_subagent_work_text(text: &str) -> String {
    if text.is_empty() {
        return String::new();
    }
    sanitize_partial_findings_for_parent(&[text])
}

fn sanitize_paths(value: &str) -> String {
    let mut s = sanitize_credentials_only(value);
    let mut preserved: Vec<String> = Vec::new();
    let mut prefix = "AIDENSAFETEXTPRESERVED".to_owned();
    while s.contains(&prefix) {
        prefix.push('X');
    }
    if let Some(re) = HTTP_URL_RE.as_ref() {
        let mut out = String::with_capacity(s.len());
        let mut cursor = 0usize;
        for m in re.find_iter(&s).flatten() {
            out.push_str(&s[cursor..m.start()]);
            let ph = format!("{prefix}{}END", preserved.len());
            preserved.push(sanitize_http_url(m.as_str()));
            out.push_str(&ph);
            cursor = m.end();
        }
        out.push_str(&s[cursor..]);
        s = out;
    }
    for re_opt in [
        &CONTEXTUAL_REGEX_LITERAL_RE,
        &NUMERIC_DIVISION_RE,
        &CONTEXTUAL_WEB_ROUTE_RE,
        &HTML_WEB_ROUTE_ATTR_RE,
        &HTML_CLOSING_TAG_RE,
    ] {
        if let Some(re) = re_opt.as_ref() {
            let mut out = String::with_capacity(s.len());
            let mut cursor = 0usize;
            for m in re.find_iter(&s) {
                out.push_str(&s[cursor..m.start()]);
                let ph = format!("{prefix}{}END", preserved.len());
                preserved.push(m.as_str().to_owned());
                out.push_str(&ph);
                cursor = m.end();
            }
            out.push_str(&s[cursor..]);
            s = out;
        }
    }
    if let Some(re) = FILE_URL_RE.as_ref() {
        s = re.replace_all(&s, "[REDACTED ABSOLUTE PATH]").into_owned();
    }
    if let Some(re) = GENERIC_POSIX_PATH_RE.as_ref() {
        s = re.replace_all(&s, "${1}[REDACTED ABSOLUTE PATH]").into_owned();
    }
    if let Some(re) = POSIX_ROOT_PATH_RE.as_ref() {
        s = re.replace_all(&s, "${1}[REDACTED ABSOLUTE PATH]").into_owned();
    }
    if let Some(re) = UNC_PATH_RE.as_ref() {
        s = re.replace_all(&s, "${1}[REDACTED ABSOLUTE PATH]").into_owned();
    }
    if let Some(re) = WIN_PATH_RE.as_ref() {
        s = re.replace_all(&s, "${1}[REDACTED ABSOLUTE PATH]").into_owned();
    }
    if let Some(re) = WIN_ROOT_PATH_RE.as_ref() {
        s = re.replace_all(&s, "${1}[REDACTED ABSOLUTE PATH]").into_owned();
    }
    for (idx, orig) in preserved.into_iter().enumerate() {
        let ph = format!("{prefix}{idx}END");
        s = s.replace(&ph, &orig);
    }
    sanitize_credentials_only(&s)
}

fn is_default_ignorable(ch: char) -> bool {
    let c = ch as u32;
    matches!(
        c,
        0x00ad
            | 0x034f
            | 0x061c
            | 0x115f..=0x1160
            | 0x17b4..=0x17b5
            | 0x180b..=0x180f
            | 0x200b..=0x200f
            | 0x202a..=0x202e
            | 0x2060..=0x206f
            | 0x3164
            | 0xfe00..=0xfe0f
            | 0xfeff
            | 0xffa0
            | 0xfff0..=0xfff8
    )
}

fn strip_default_ignorables_and_nfkc(value: &str) -> String {
    let stripped: String = value.chars().filter(|c| !is_default_ignorable(*c)).collect();
    ComposingNormalizerBorrowed::new_nfkc().normalize(&stripped).into_owned()
}

fn source_code_assignment_context(value: &str, offset: usize) -> bool {
    let start = value.floor_char_boundary(offset.saturating_sub(256));
    let before = &value[start..offset];
    let line_start = before.rfind(['\n', '\r']).map_or(0, |p| p + 1);
    let line = &before[line_start..];
    if SRC_DECL_RE.as_ref().is_some_and(|r| r.is_match(line))
        || SRC_FN_RE.as_ref().is_some_and(|r| r.is_match(line))
        || SRC_CTRL_RE.as_ref().is_some_and(|r| r.is_match(line))
        || SRC_DESTRUCT_RE.as_ref().is_some_and(|r| r.is_match(line))
    {
        return true;
    }
    // Arrow parameter default context: `(..., foo=1) =>`
    let full_line_start = value[..offset].rfind(['\n', '\r']).map_or(0, |p| p + 1);
    let full_line_end = value[offset..].find(['\n', '\r']).map_or(value.len(), |p| offset + p);
    let win_start = value.floor_char_boundary(full_line_start.max(offset.saturating_sub(256)));
    let win_end = value.ceil_char_boundary(full_line_end.min(offset.saturating_add(256)));
    let win = &value[win_start..win_end];
    let local = offset - win_start;
    let bytes = win.as_bytes();
    let mut opens = Vec::new();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < local {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
        } else if b == b'(' {
            opens.push(i);
        } else if b == b')' {
            opens.pop();
        }
        i += 1;
    }
    let Some(&paren_start) = opens.last() else {
        return false;
    };
    let mut depth = 0usize;
    let mut q2: Option<u8> = None;
    let mut j = paren_start;
    let mut paren_end = None;
    while j < bytes.len() {
        let b = bytes[j];
        if let Some(q) = q2 {
            if b == b'\\' {
                j += 2;
                continue;
            }
            if b == q {
                q2 = None;
            }
        } else if matches!(b, b'\'' | b'"' | b'`') {
            q2 = Some(b);
        } else if b == b'(' {
            depth += 1;
        } else if b == b')' {
            depth = depth.saturating_sub(1);
            if depth == 0 {
                paren_end = Some(j);
                break;
            }
        }
        j += 1;
    }
    let Some(end) = paren_end else {
        return false;
    };
    if end < local {
        return false;
    }
    let after = win[end + 1..].trim_start();
    if after.starts_with("=>") {
        return true;
    }
    if let Some(rest) = after.strip_prefix(':') {
        return rest.find("=>").is_some_and(|p| p <= 160 && !rest[..p].contains('='));
    }
    false
}

fn base64_token_containing(value: &str, offset: usize) -> bool {
    let bytes = value.as_bytes();
    let is_b64 = |b: u8| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'/' | b'_' | b'-' | b'=');
    let mut start = offset;
    while start > 0 && is_b64(bytes[start - 1]) {
        start -= 1;
    }
    let mut end = offset;
    while end < bytes.len() && is_b64(bytes[end]) {
        end += 1;
    }
    BASE64_TOKEN_RE.as_ref().is_some_and(|r| r.is_match(&value[start..end]))
}

fn inside_quoted_text(line: &str, end: usize) -> bool {
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    let mut i = 0;
    while i < end {
        let b = bytes[i];
        if let Some(q) = quote {
            if b == b'\\' {
                i += 2;
                continue;
            }
            if b == q {
                quote = None;
            }
        } else if matches!(b, b'\'' | b'"' | b'`') {
            quote = Some(b);
        }
        i += 1;
    }
    quote.is_some()
}

fn complete_html_opening_tag_end(line: &str, start: usize) -> Option<usize> {
    if !HTML_TAG_OPEN_RE.as_ref().is_some_and(|r| r.is_match(&line[start..])) {
        return None;
    }
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate().skip(start + 1) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b == b'<' {
            return None;
        } else if b == b'>' {
            return Some(idx);
        }
    }
    None
}

fn html_attribute_assignment_context(line: &str, offset: usize) -> bool {
    let Some(tag_start) = line[..offset].rfind('<') else {
        return false;
    };
    if inside_quoted_text(line, tag_start) {
        return false;
    }
    let Some(tag_m) = HTML_TAG_OPEN_RE.as_ref().and_then(|r| r.find(&line[tag_start..])) else {
        return false;
    };
    if tag_start + tag_m.end() >= offset {
        return false;
    }
    let Some(tag_end) = complete_html_opening_tag_end(line, tag_start) else {
        return false;
    };
    if offset >= tag_end {
        return false;
    }
    let mut attr_start = tag_start + tag_m.end();
    let bytes = line.as_bytes();
    let mut quote: Option<u8> = None;
    for (idx, &b) in bytes.iter().enumerate().take(offset).skip(attr_start) {
        if let Some(q) = quote {
            if b == q {
                quote = None;
            }
            continue;
        }
        if b == b'\'' || b == b'"' {
            quote = Some(b);
        } else if b.is_ascii_whitespace() {
            attr_start = idx + 1;
        }
    }
    if quote.is_some() {
        return false;
    }
    let prefix = &line[attr_start..offset];
    prefix.is_empty() || HTML_ATTR_PREFIX_RE.as_ref().is_some_and(|r| r.is_match(prefix))
}

fn non_shell_assignment_context(value: &str, offset: usize) -> bool {
    let line_start = value[..offset].rfind(['\n', '\r']).map_or(0, |p| p + 1);
    let line_end = value[offset..].find(['\n', '\r']).map_or(value.len(), |p| offset + p);
    let start = value.floor_char_boundary(line_start.max(offset.saturating_sub(256)));
    let end = value.ceil_char_boundary(line_end.min(offset.saturating_add(256)));
    let line = &value[start..end];
    let local = offset - start;
    html_attribute_assignment_context(line, local)
        || HTTP_QUERY_PARAM_RE.as_ref().is_some_and(|r| r.is_match(&line[..local]))
}

fn environment_value_end(value: &str, start: usize) -> usize {
    let bytes = value.as_bytes();
    if start >= bytes.len() {
        return start;
    }
    let quote_offset = if bytes[start] == b'$' && start + 1 < bytes.len() && matches!(bytes[start + 1], b'"' | b'\'') {
        start + 1
    } else {
        start
    };
    if matches!(bytes[quote_offset], b'"' | b'\'' | b'`') {
        let q = bytes[quote_offset];
        let mut idx = quote_offset + 1;
        while idx < bytes.len() {
            if bytes[idx] == b'\\' {
                idx += 2;
                continue;
            }
            if bytes[idx] == q {
                return idx + 1;
            }
            idx += 1;
        }
        return bytes.len();
    }
    let mut end = start;
    while end < bytes.len() {
        let b = bytes[end];
        if b == b'\r' || b == b'\n' {
            break;
        }
        end += 1;
    }
    end
}

fn redact_environment_assignments(value: &str) -> String {
    let Some(re) = ENV_ASSIGNMENT_PREFIX_RE.as_ref() else {
        return value.to_owned();
    };
    let mut cursor = 0usize;
    let mut out = String::with_capacity(value.len());
    let mut changed = false;
    for caps in re.captures_iter(value).flatten() {
        let Some(full) = caps.get(0) else { continue };
        let Some(name_m) = caps.get(1) else { continue };
        let Some(delim_m) = caps.get(2) else { continue };
        let offset = full.start();
        if offset < cursor {
            continue;
        }
        let name = name_m.as_str();
        let delim = delim_m.as_str();
        let is_conventional = name == name.to_ascii_uppercase() && name.bytes().any(|b| b.is_ascii_uppercase());
        let is_tight_equals = delim.starts_with('=');
        if (name.len() == 1 && delim != "=")
            || source_code_assignment_context(value, offset)
            || (!is_conventional
                && (!is_tight_equals
                    || base64_token_containing(value, offset)
                    || non_shell_assignment_context(value, offset)))
        {
            continue;
        }
        let value_start = full.end();
        let value_end = environment_value_end(value, value_start);
        if value_end <= value_start {
            continue;
        }
        let val_slice = &value[value_start..value_end];
        if val_slice.trim() == "[REDACTED ENVIRONMENT VALUE]" || val_slice.trim() == "[REDACTED]" {
            continue;
        }
        // Keep bare all-caps prose labels like `JSON: ...` or `TASK: ...` only if followed by a
        // space after `:` and no underscore/digit, unless value starts with a secret or equals.
        if !is_tight_equals
            && name.len() >= 2
            && name.bytes().all(|b| b.is_ascii_uppercase())
            && !is_secret_block_label(name)
            && !delim.contains('=')
            && !val_slice.trim().is_empty()
            && !looks_like_opaque_token_line(val_slice.trim())
        {
            continue;
        }
        out.push_str(&value[cursor..offset]);
        out.push_str(full.as_str());
        out.push_str("[REDACTED ENVIRONMENT VALUE]");
        cursor = value_end;
        changed = true;
    }
    if changed {
        out.push_str(&value[cursor..]);
        out
    } else {
        value.to_owned()
    }
}

fn sanitize_variant(value: &str, include_env: bool) -> String {
    let mut s = value.to_owned();
    if include_env {
        s = redact_environment_assignments(&s);
    }
    sanitize_paths(&sanitize_paths(&s))
}

fn direct_policy_is_unsafe(value: &str, include_env: bool) -> bool {
    let lf = value.replace("\r\n", "\n").replace('\r', "\n");
    let has_ctrl = lf.chars().any(is_non_line_control);
    let spaced: String =
        if has_ctrl { lf.chars().map(|c| if is_non_line_control(c) { ' ' } else { c }).collect() } else { lf.clone() };
    if contains_obfuscated_assignment_key(&spaced) {
        return true;
    }
    if include_env {
        if sanitize_variant(&spaced, true) != spaced {
            return true;
        }
    } else if sanitize_credentials_only(&spaced) != spaced {
        return true;
    }
    if has_ctrl {
        let compact: String = lf.chars().filter(|c| !is_non_line_control(*c)).collect();
        if contains_obfuscated_assignment_key(&compact) {
            return true;
        }
        if include_env {
            if sanitize_variant(&compact, true) != compact {
                return true;
            }
        } else if sanitize_credentials_only(&compact) != compact {
            return true;
        }
    }
    false
}

fn decode_hex_utf8(token: &str) -> Option<String> {
    let raw = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")).unwrap_or(token);
    if raw.len() < 16 || !raw.len().is_multiple_of(2) {
        return None;
    }
    let mut bytes = Vec::with_capacity(raw.len() / 2);
    for i in (0..raw.len()).step_by(2) {
        bytes.push(u8::from_str_radix(&raw[i..i + 2], 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

fn decode_base32_utf8(token: &str, hex_alphabet: bool) -> Option<String> {
    let clean = token.trim_end_matches('=');
    let mut bits: u32 = 0;
    let mut bit_count: u32 = 0;
    let mut out = Vec::new();
    for ch in clean.bytes() {
        let up = ch.to_ascii_uppercase();
        let val = if hex_alphabet {
            match up {
                b'0'..=b'9' => up - b'0',
                b'A'..=b'V' => up - b'A' + 10,
                _ => return None,
            }
        } else {
            match up {
                b'A'..=b'Z' => up - b'A',
                b'2'..=b'7' => up - b'2' + 26,
                _ => return None,
            }
        };
        bits = (bits << 5) | u32::from(val);
        bit_count += 5;
        if bit_count >= 8 {
            bit_count -= 8;
            out.push(((bits >> bit_count) & 0xff) as u8);
            bits &= (1u32 << bit_count) - 1;
        }
    }
    if bit_count > 0 && bits != 0 {
        return None;
    }
    String::from_utf8(out).ok()
}

fn decode_base64_utf8(token: &str) -> Option<String> {
    let unpadded = token.trim_end_matches('=').replace('-', "+").replace('_', "/");
    if unpadded.len() % 4 == 1 {
        return None;
    }
    let padded = match unpadded.len() % 4 {
        0 => unpadded,
        2 => format!("{unpadded}=="),
        3 => format!("{unpadded}="),
        _ => return None,
    };
    let bytes = base64::engine::general_purpose::STANDARD.decode(&padded).ok()?;
    String::from_utf8(bytes).ok()
}

fn encoded_payloads_for_token(token: &str) -> Vec<String> {
    let mut out = Vec::new();
    if token.len() >= 8
        && BASE64_TOKEN_RE.as_ref().is_some_and(|r| r.is_match(token))
        && let Some(d) = decode_base64_utf8(token)
        && !d.is_empty()
    {
        out.push(d);
    }
    if token.len() >= 16 {
        if HEX_TOKEN_RE.as_ref().is_some_and(|r| r.is_match(token))
            && let Some(d) = decode_hex_utf8(token)
            && !d.is_empty()
        {
            out.push(d);
        }
        if BASE32_TOKEN_RE.as_ref().is_some_and(|r| r.is_match(token))
            && let Some(d) = decode_base32_utf8(token, false)
            && !d.is_empty()
        {
            out.push(d);
        }
        if BASE32HEX_TOKEN_RE.as_ref().is_some_and(|r| r.is_match(token))
            && let Some(d) = decode_base32_utf8(token, true)
            && !d.is_empty()
        {
            out.push(d);
        }
    }
    out
}

fn decode_javascript_escape_layer(value: &str) -> Option<(String, bool)> {
    if !value.contains('\\') {
        return None;
    }
    let bytes = value.as_bytes();
    let mut decoded = String::with_capacity(value.len());
    let mut decoded_any = false;
    let mut decoded_control = false;
    let mut collapsed_backslash = false;
    let mut i = 0usize;
    while i < bytes.len() {
        let ch = value[i..].chars().next()?;
        if ch != '\\' || i + 1 >= bytes.len() {
            decoded.push(ch);
            i += ch.len_utf8();
            continue;
        }
        let next = bytes[i + 1];
        if next == b'\\' {
            decoded.push('\\');
            collapsed_backslash = true;
            i += 2;
            continue;
        }
        if next == b'u' {
            if bytes.get(i + 2) == Some(&b'{') {
                if let Some(close_rel) = value[i + 3..].find('}')
                    && close_rel > 0
                    && close_rel <= 6
                    && let Ok(cp) = u32::from_str_radix(&value[i + 3..i + 3 + close_rel], 16)
                    && let Some(c) = char::from_u32(cp)
                {
                    decoded.push(c);
                    decoded_any = true;
                    decoded_control |= is_non_line_control(c) || c == '\n' || c == '\r';
                    i += 3 + close_rel + 1;
                    continue;
                }
            } else if i + 6 <= bytes.len()
                && let Ok(cp) = u32::from_str_radix(&value[i + 2..i + 6], 16)
                && let Some(c) = char::from_u32(cp)
            {
                decoded.push(c);
                decoded_any = true;
                decoded_control |= is_non_line_control(c) || c == '\n' || c == '\r';
                i += 6;
                continue;
            }
        } else if next == b'x'
            && i + 4 <= bytes.len()
            && let Ok(cp) = u32::from_str_radix(&value[i + 2..i + 4], 16)
            && let Some(c) = char::from_u32(cp)
        {
            decoded.push(c);
            decoded_any = true;
            decoded_control |= is_non_line_control(c) || c == '\n' || c == '\r';
            i += 4;
            continue;
        } else if matches!(next, b'b' | b'f' | b'n' | b'r' | b't') {
            let c = match next {
                b'b' => '\u{0008}',
                b'f' => '\u{000c}',
                b'n' => '\n',
                b'r' => '\r',
                _ => '\t',
            };
            decoded.push(c);
            decoded_any = true;
            decoded_control = true;
            i += 2;
            continue;
        } else if (b'0'..=b'7').contains(&next) {
            let rest = &value[i + 1..];
            let oct_len = if rest.len() >= 3
                && (b'0'..=b'3').contains(&bytes[i + 1])
                && (b'0'..=b'7').contains(&bytes[i + 2])
                && (b'0'..=b'7').contains(&bytes[i + 3])
            {
                3
            } else if rest.len() >= 2 && (b'0'..=b'7').contains(&bytes[i + 2]) {
                2
            } else if next == b'0' && !bytes.get(i + 2).is_some_and(u8::is_ascii_digit) {
                1
            } else {
                0
            };
            if oct_len > 0
                && let Ok(cp) = u32::from_str_radix(&rest[..oct_len], 8)
                && let Some(c) = char::from_u32(cp)
            {
                decoded.push(c);
                decoded_any = true;
                decoded_control |= is_non_line_control(c) || c == '\n' || c == '\r';
                i += 1 + oct_len;
                continue;
            }
        }
        decoded.push('\\');
        i += 1;
    }
    if decoded_any {
        return Some((decoded, decoded_control));
    }
    if collapsed_backslash
        && (decoded.contains("\\u")
            || decoded.contains("\\x")
            || decoded.contains("\\t")
            || decoded.contains("\\n")
            || decoded.contains("\\r")
            || decoded.contains("\\b")
            || decoded.contains("\\f"))
    {
        return Some((decoded, false));
    }
    None
}

fn decode_html_entities(value: &str) -> Option<String> {
    if !value.contains('&') {
        return None;
    }
    let re = HTML_ENTITY_RE.as_ref()?;
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0usize;
    let mut changed = false;
    for caps in re.captures_iter(value) {
        let Some(full) = caps.get(0) else { continue };
        let decoded_char = if let Some(dec) = caps.get(1) {
            dec.as_str().parse::<u32>().ok().and_then(char::from_u32)
        } else if let Some(hex) = caps.get(2) {
            u32::from_str_radix(hex.as_str(), 16).ok().and_then(char::from_u32)
        } else if let Some(named) = caps.get(3) {
            match named.as_str() {
                "amp" => Some('&'),
                "lt" => Some('<'),
                "gt" => Some('>'),
                "quot" => Some('"'),
                "apos" => Some('\''),
                "lowbar" | "UnderBar" => Some('_'),
                "colon" => Some(':'),
                "equals" => Some('='),
                "sol" => Some('/'),
                "bsol" => Some('\\'),
                "num" => Some('#'),
                "percnt" => Some('%'),
                "nbsp" => Some(' '),
                "Tab" => Some('\t'),
                "NewLine" => Some('\n'),
                _ => None,
            }
        } else {
            None
        };
        if let Some(ch) = decoded_char {
            out.push_str(&value[cursor..full.start()]);
            out.push(ch);
            cursor = full.end();
            changed = true;
        }
    }
    if changed {
        out.push_str(&value[cursor..]);
        Some(out)
    } else {
        None
    }
}

fn wrapped_encoding_compacts(candidate: &str) -> (Vec<String>, bool) {
    if candidate.len() < 16 || !candidate.contains([' ', '\t', '\r', '\n']) {
        return (Vec::new(), false);
    }
    let mut compacts = Vec::new();
    let mut seen = HashSet::new();
    let mut total_chars = 0usize;
    let is_enc_char = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '_' | '-' | '=');
    // Split into runs of encoding chunks separated by whitespace
    let mut chunks: Vec<&str> = Vec::new();
    let mut cur_start: Option<usize> = None;
    let mut flush_chunks = |chunks: &mut Vec<&str>, compacts: &mut Vec<String>, seen: &mut HashSet<String>| -> bool {
        if chunks.len() >= 2 && chunks.iter().any(|c| c.bytes().any(|b| b.is_ascii_digit() || b == b'+' || b == b'=')) {
            for start in 0..chunks.len() - 1 {
                let mut joined = chunks[start].to_owned();
                let mut has_marker = joined.bytes().any(|b| b.is_ascii_digit() || b == b'+' || b == b'=');
                for &part in &chunks[start + 1..] {
                    joined.push_str(part);
                    if !has_marker {
                        has_marker = part.bytes().any(|b| b.is_ascii_digit() || b == b'+' || b == b'=');
                    }
                    if joined.len() > 200_000 {
                        return true;
                    }
                    if joined.len() >= 16 && has_marker {
                        total_chars += joined.len();
                        if compacts.len() >= 2_048 || total_chars > 512_000 {
                            return true;
                        }
                        if seen.insert(joined.clone()) {
                            compacts.push(joined.clone());
                        }
                    }
                }
            }
        }
        chunks.clear();
        false
    };
    for (idx, ch) in candidate.char_indices() {
        if is_enc_char(ch) {
            if cur_start.is_none() {
                cur_start = Some(idx);
            }
        } else {
            if let Some(s) = cur_start.take() {
                if idx - s <= 76 {
                    chunks.push(&candidate[s..idx]);
                } else if flush_chunks(&mut chunks, &mut compacts, &mut seen) {
                    return (compacts, true);
                }
            }
            if !matches!(ch, ' ' | '\t' | '\r' | '\n') && flush_chunks(&mut chunks, &mut compacts, &mut seen) {
                return (compacts, true);
            }
        }
    }
    if let Some(s) = cur_start.take()
        && candidate.len() - s <= 76
    {
        chunks.push(&candidate[s..]);
    }
    let exhausted = flush_chunks(&mut chunks, &mut compacts, &mut seen);
    (compacts, exhausted)
}

fn encoded_payload_is_unsafe(value: &str, include_env: bool) -> bool {
    let mut worklist = vec![(0usize, value.to_owned())];
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(value.to_owned());
    let mut steps = 0usize;
    while let Some((depth, candidate)) = worklist.pop() {
        let mut decoded_candidates = Vec::new();
        if let Some((escaped, had_ctrl)) = decode_javascript_escape_layer(&candidate) {
            if had_ctrl {
                let compact: String =
                    escaped.chars().filter(|c| !is_non_line_control(*c) && *c != '\n' && *c != '\r').collect();
                if !compact.is_empty() {
                    decoded_candidates.push(compact);
                }
            }
            decoded_candidates.push(escaped);
        }
        if let Some(unent) = decode_html_entities(&candidate) {
            decoded_candidates.push(unent);
        }
        let mut token = String::new();
        let mut tokens = Vec::new();
        for ch in candidate.chars() {
            if ch.is_ascii_alphanumeric() || matches!(ch, '+' | '/' | '_' | '-' | '=') {
                token.push(ch);
            } else if !token.is_empty() {
                if token.len() >= 8 {
                    tokens.push(std::mem::take(&mut token));
                } else {
                    token.clear();
                }
            }
        }
        if token.len() >= 8 {
            tokens.push(token);
        }
        let mut seen_tokens = HashSet::new();
        for tok in tokens {
            if seen_tokens.insert(tok.clone()) {
                decoded_candidates.extend(encoded_payloads_for_token(&tok));
            }
        }
        let (wrapped, wrapped_exhausted) = wrapped_encoding_compacts(&candidate);
        if wrapped_exhausted {
            return true;
        }
        for compact in wrapped {
            decoded_candidates.extend(encoded_payloads_for_token(&compact));
        }
        if candidate.contains('%')
            && candidate.contains([' ', '\t', '\r', '\n'])
            && let Some(re) = WHITESPACE_PERCENT_RE.as_ref()
        {
            for m in re.find_iter(&candidate) {
                let compact: String = m.as_str().chars().filter(|c| !c.is_whitespace()).collect();
                let (dec, ex) = decode_percent_layers(&compact);
                if ex {
                    return true;
                }
                if dec != m.as_str() {
                    decoded_candidates.push(dec);
                }
            }
        }
        if depth >= 16 && !decoded_candidates.is_empty() {
            return true;
        }
        for decoded in decoded_candidates {
            steps += 1;
            if steps > 2_048 {
                return true;
            }
            let norm = strip_default_ignorables_and_nfkc(&decoded);
            let (pct, ex) = decode_percent_layers(&norm);
            if ex
                || direct_policy_is_unsafe(&norm, include_env)
                || (pct != norm && direct_policy_is_unsafe(&pct, include_env))
            {
                return true;
            }
            for next in [norm, pct] {
                if seen.insert(next.clone()) {
                    worklist.push((depth + 1, next));
                }
            }
        }
    }
    false
}

fn non_markdown_policy_is_unsafe(value: &str, include_env: bool) -> bool {
    if direct_policy_is_unsafe(value, include_env) {
        return true;
    }
    let (pct, exhausted) = decode_percent_layers(value);
    if exhausted {
        return true;
    }
    if pct != value && direct_policy_is_unsafe(&pct, include_env) {
        return true;
    }
    encoded_payload_is_unsafe(value, include_env) || (pct != value && encoded_payload_is_unsafe(&pct, include_env))
}

fn has_paired_underscores(value: &str) -> bool {
    value.find('_').is_some_and(|first| value[first + 1..].contains('_'))
}

fn strip_markdown_emphasis_and_redactions(value: &str) -> String {
    // Resolve Markdown reference definitions + inline/reference links so split-link smuggling
    // like `[T1BF](https://example.com/0)[TkFJ](https://example.com/1)` collapses to its rendered text.
    let mut s = value.to_owned();
    if let Some(re) = MARKDOWN_REF_DEF_RE.as_ref() {
        s = re.replace_all(&s, "").into_owned();
    }
    if let Some(re) = MARKDOWN_LINK_RE.as_ref() {
        s = re.replace_all(&s, "$1").into_owned();
    }
    if let Some(re) = MARKDOWN_REF_LINK_RE.as_ref() {
        s = re.replace_all(&s, "$1").into_owned();
    }
    // Unescape Markdown backslash escapes like `api\_key=...`
    let mut unescaped = String::with_capacity(s.len());
    let s_chars: Vec<char> = s.chars().collect();
    let mut idx = 0usize;
    while idx < s_chars.len() {
        if s_chars[idx] == '\\'
            && idx + 1 < s_chars.len()
            && "!\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~".contains(s_chars[idx + 1])
        {
            unescaped.push(s_chars[idx + 1]);
            idx += 2;
            continue;
        }
        unescaped.push(s_chars[idx]);
        idx += 1;
    }
    let mut rendered = String::with_capacity(unescaped.len());
    // Strip emphasis/strong/code/strikethrough delimiters when paired, preserving intraword `_`
    // (CommonMark does not treat snake_case underscores inside identifiers as emphasis).
    let chars: Vec<char> = unescaped.chars().collect();
    let has_paired_underscore = has_paired_underscores(&unescaped);
    for (idx, &ch) in chars.iter().enumerate() {
        if matches!(ch, '*' | '~' | '`') {
            continue;
        }
        if ch == '_' && has_paired_underscore {
            let prev_alnum = idx > 0 && chars[idx - 1].is_ascii_alphanumeric();
            let next_alnum = idx + 1 < chars.len() && chars[idx + 1].is_ascii_alphanumeric();
            if !(prev_alnum && next_alnum) {
                continue;
            }
        }
        rendered.push(ch);
    }
    rendered
}

fn renderer_markdown_is_unsafe(value: &str) -> bool {
    if value.is_empty() {
        return false;
    }
    let needs_check = value.contains('\n')
        || value.contains('\r')
        || value.starts_with(char::is_whitespace)
        || value.ends_with(char::is_whitespace)
        || value.contains(['#', '>', '*', '`', '~', '[', ']', '<', '>', '\\', '&', '$', '|', '@'])
        || has_paired_underscores(value)
        || value.contains("://")
        || value.to_ascii_lowercase().contains("www.")
        || value.to_ascii_lowercase().contains("redacted");
    if !needs_check {
        return false;
    }
    if MARKDOWN_IMAGE_RE.as_ref().is_some_and(|r| r.is_match(value)) {
        return true;
    }
    if MARKDOWN_MATH_RE.as_ref().is_some_and(|r| r.is_match(value)) {
        return true;
    }
    // Check Markdown link/reference URLs metadata (percent-decoded).
    if let Some(re) = MARKDOWN_LINK_RE.as_ref() {
        for caps in re.captures_iter(value) {
            if let Some(url) = caps.get(2) {
                let (dec, ex) = decode_percent_layers(url.as_str());
                if ex || non_markdown_policy_is_unsafe(&dec, true) {
                    return true;
                }
            }
        }
    }
    if let Some(re) = MARKDOWN_REF_DEF_RE.as_ref() {
        for caps in re.captures_iter(value) {
            if let Some(url) = caps.get(2) {
                let (dec, ex) = decode_percent_layers(url.as_str().trim());
                if ex || non_markdown_policy_is_unsafe(&dec, true) {
                    return true;
                }
            }
        }
    }
    if let Some(re) = GFM_WWW_RE.as_ref() {
        for m in re.find_iter(value) {
            let synth_url = format!("https://{}", m.as_str());
            if sanitize_http_url(&synth_url) != synth_url {
                return true;
            }
        }
    }
    // TS `stripGeneratedRedactions`: generated placeholders are already policy output, so remove
    // their rendered form (and an assignment that owns one) before re-checking visible text.
    let rendered = strip_generated_redactions(&strip_markdown_emphasis_and_redactions(value));
    non_markdown_policy_is_unsafe(&rendered, true)
}

/// `RENDERED_REDACTED_ASSIGNMENT` (case-insensitive `[A-Z][A-Z0-9_]{0,63}` already covers every
/// `SENSITIVE_FIELD` spelling without separators; the lookbehind becomes a captured boundary).
static RENDERED_REDACTED_ASSIGNMENT_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?i)(^|[^A-Za-z0-9])[A-Z][A-Z0-9_]{0,63}\s*[:=]\s*\[?REDACTED(?: [A-Z-]+)*\]?").ok());
/// `RENDERED_REDACTION_PLACEHOLDER`.
static RENDERED_REDACTION_PLACEHOLDER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"\[?REDACTED(?: [A-Z-]+)*\]?").ok());

fn strip_generated_redactions(value: &str) -> String {
    let mut out = value.to_owned();
    if (out.contains('=') || out.contains(':')) && ASSIGNMENT_SECRET_HINT_RE.as_ref().is_some_and(|r| r.is_match(&out))
    {
        out = strip_redacted_json_assignments(&out);
    }
    if let Some(re) = RENDERED_REDACTED_ASSIGNMENT_RE.as_ref() {
        out = re.replace_all(&out, "$1").into_owned();
    }
    if let Some(re) = RENDERED_REDACTION_PLACEHOLDER_RE.as_ref() {
        out = re.replace_all(&out, "").into_owned();
    }
    out
}

/// `sanitizeSubagentText`: redacts secrets and private keys while preserving file paths readable
/// (used by saved helper transcripts and background task/report surfaces).
pub fn sanitize_subagent_text(value: &str) -> String {
    let lf = value.replace("\r\n", "\n").replace('\r', "\n");
    let no_ansi = strip_bidi_controls(&match ANSI_ESCAPE_RE.as_ref() {
        Some(re) => re.replace_all(&lf, "").into_owned(),
        None => lf,
    });
    let had_controls = no_ansi.chars().any(is_non_line_control);
    let spaced: String = if had_controls {
        no_ansi.chars().map(|c| if is_non_line_control(c) { ' ' } else { c }).collect()
    } else {
        no_ansi.clone()
    };
    let pem_redacted = redact_unclosed_pem(&spaced);
    let blocks_redacted = redact_sensitive_next_line_blocks(&pem_redacted, false);
    let mut safe = redact_secret_named_same_line_values(&sanitize_credentials_only(&blocks_redacted));
    for _ in 0..2 {
        let next = redact_secret_named_same_line_values(&sanitize_credentials_only(&safe));
        if next == safe {
            break;
        }
        safe = next;
    }
    if had_controls {
        let compact: String = no_ansi.chars().filter(|c| !is_non_line_control(*c)).collect();
        if sanitize_credentials_only(&compact) != compact {
            return "[REDACTED CREDENTIAL]".to_owned();
        }
    }
    safe
}

fn redact_unclosed_pem(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(begin_pos) = rest.find("-----BEGIN ") {
        let after_begin = &rest[begin_pos + 11..];
        let Some(dash_end) = after_begin.find("-----") else {
            break;
        };
        let header = &after_begin[..dash_end];
        if header.contains('\n') || !header.to_ascii_uppercase().contains("KEY") {
            out.push_str(&rest[..begin_pos + 11]);
            rest = after_begin;
            continue;
        }
        out.push_str(&rest[..begin_pos]);
        let body_start = begin_pos + 11 + dash_end + 5;
        let end_marker = format!("-----END {header}-----");
        if let Some(end_rel) = rest[body_start..].find(&end_marker) {
            out.push_str("[REDACTED PRIVATE KEY]");
            rest = &rest[body_start + end_rel + end_marker.len()..];
        } else {
            out.push_str("[REDACTED PRIVATE KEY]");
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out
}

/// Result of `sanitize_subagent_snapshot_text_with_facts`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SanitizedSnapshotText {
    pub text: String,
    pub redacted: bool,
}

/// `sanitizeSubagentSnapshotTextWithFacts`: returns the sanitized text and whether any
/// redaction or filtering occurred (used by `SubagentEventProjector` for `display_filtered`).
pub fn sanitize_subagent_snapshot_text_with_facts(value: &str) -> SanitizedSnapshotText {
    let normalized = value.replace("\r\n", "\n").replace('\r', "\n");
    let text = sanitize_subagent_snapshot_text(value);
    let redacted = text != normalized;
    SanitizedSnapshotText { text, redacted }
}

/// `sanitizeSubagentSnapshotText`: redacts secrets, private keys, URLs with local paths, host
/// paths, environment assignments, encoded secret payloads, and unsafe Markdown for renderer-safe
/// display and identifier validation.
pub fn sanitize_subagent_snapshot_text(value: &str) -> String {
    let lf = value.replace("\r\n", "\n").replace('\r', "\n");
    let no_ansi = strip_default_ignorables_and_nfkc(&match ANSI_ESCAPE_RE.as_ref() {
        Some(re) => re.replace_all(&lf, "").into_owned(),
        None => lf,
    });
    let had_controls = no_ansi.chars().any(is_non_line_control);
    let spaced: String = if had_controls {
        no_ansi.chars().map(|c| if is_non_line_control(c) { ' ' } else { c }).collect()
    } else {
        no_ansi.clone()
    };
    let pem_and_blocks = redact_sensitive_next_line_blocks(&redact_unclosed_pem(&spaced), true);
    let mut safe = redact_quoted_and_setting_named_values(&redact_secret_named_same_line_values(&sanitize_variant(
        &pem_and_blocks,
        true,
    )));
    // Also redact wrapped secret tails on subsequent lines (skipping path-redacted lines).
    if safe.contains('\n') {
        let lines: Vec<&str> = safe.split('\n').collect();
        let mut out_lines: Vec<String> = Vec::with_capacity(lines.len());
        for line in &lines {
            let prev = out_lines.last().map(String::as_str);
            if is_wrapped_secret_tail(prev, line) {
                out_lines.push("[REDACTED CREDENTIAL]".to_owned());
            } else {
                out_lines.push((*line).to_owned());
            }
        }
        // Check 2- and 3-line wrapped credentials cut mid-token.
        let mut redact_indices: HashSet<usize> = HashSet::new();
        for width in 2..=3usize {
            if out_lines.len() < width {
                continue;
            }
            for start in 0..=out_lines.len() - width {
                if (start..start + width).any(|idx| redact_indices.contains(&idx)) {
                    continue;
                }
                if (start..start + width).any(|idx| reads_as_prose_line(&out_lines[idx])) {
                    continue;
                }
                let joined: String = out_lines[start..start + width].concat();
                if sanitize_credentials_only(&joined) != joined {
                    for idx in start..start + width {
                        redact_indices.insert(idx);
                    }
                }
            }
        }
        for idx in redact_indices {
            out_lines[idx] = "[REDACTED CREDENTIAL]".to_owned();
        }
        safe = out_lines.join("\n");
    }
    for _ in 0..2 {
        let next = redact_quoted_and_setting_named_values(&redact_secret_named_same_line_values(&sanitize_variant(
            &safe, true,
        )));
        if next == safe {
            break;
        }
        safe = next;
    }
    if non_markdown_policy_is_unsafe(&safe, true) {
        return ENCODED_TEXT_REDACTION.to_owned();
    }
    if had_controls {
        let compact: String = no_ansi.chars().filter(|c| !is_non_line_control(*c)).collect();
        let compact_safe = sanitize_variant(&compact, true);
        if compact_safe != compact || non_markdown_policy_is_unsafe(&compact_safe, true) {
            return CONTROL_SPLIT_REDACTION.to_owned();
        }
        if renderer_markdown_is_unsafe(&compact_safe) {
            return MARKDOWN_CONTENT_REDACTION.to_owned();
        }
    }
    if renderer_markdown_is_unsafe(&safe) {
        return MARKDOWN_CONTENT_REDACTION.to_owned();
    }
    safe
}

fn identifier_encoding_slices_are_safe(value: &str) -> bool {
    let bytes = value.as_bytes();
    let mut starts = vec![0usize];
    let mut ends = vec![bytes.len()];
    for (idx, &b) in bytes.iter().enumerate() {
        if matches!(b, b'.' | b'_' | b':' | b'-') {
            if idx > 0 {
                ends.push(idx);
            }
            if idx + 1 < bytes.len() {
                starts.push(idx + 1);
            }
        }
    }
    let mut seen: HashSet<String> = HashSet::new();
    seen.insert(value.to_owned());
    let mut checked = 0usize;
    for &start in &starts {
        for &end in &ends {
            if end <= start || (start == 0 && end == bytes.len()) || end - start < 8 {
                continue;
            }
            checked += 1;
            if checked > MAX_IDENTIFIER_ENCODING_SLICES {
                return false;
            }
            let slice = &value[start..end];
            if seen.insert(slice.to_owned()) && sanitize_subagent_snapshot_text(slice) != slice {
                return false;
            }
            let compact: String = slice.chars().filter(|c| !matches!(c, '.' | '_' | ':' | '-')).collect();
            if compact.len() >= 8
                && seen.insert(compact.clone())
                && sanitize_subagent_snapshot_text(&compact) != compact
            {
                return false;
            }
        }
    }
    let compact: String = value.chars().filter(|c| !matches!(c, '.' | '_' | ':' | '-')).collect();
    !(compact.len() >= 8 && seen.insert(compact.clone()) && sanitize_subagent_snapshot_text(&compact) != compact)
}

/// `newChatUuid`: draws ids until [`is_safe_subagent_identifier`] accepts one. About 1 random UUID in
/// 450 reads as hidden text by chance, and every helper of the chat, turn or workspace with that id
/// would be refused.
pub fn draw_safe_id(mut draw: impl FnMut() -> String) -> String {
    loop {
        let id = draw();
        if is_safe_subagent_identifier(&id) {
            return id;
        }
    }
}

/// [`draw_safe_id`] over random UUIDs.
pub fn new_safe_uuid(ids: &dyn aiden_core::IdSource) -> String {
    draw_safe_id(|| ids.uuid())
}

/// `isSafeSubagentIdentifier`: strict privacy & syntax boundary for persisted/reflected IDs.
pub fn is_safe_subagent_identifier(value: &str) -> bool {
    if value.is_empty() || value.len() > 160 {
        return false;
    }
    if ComposingNormalizerBorrowed::new_nfkc().normalize(value) != value {
        return false;
    }
    if !SAFE_ID_RE.as_ref().is_some_and(|re| re.is_match(value)) {
        return false;
    }
    if sanitize_subagent_snapshot_text(value) != value {
        return false;
    }
    identifier_encoding_slices_are_safe(value)
}

/// `EXACT_REDACTED_PLACEHOLDER`.
static EXACT_REDACTED_PLACEHOLDER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\[REDACTED(?: [A-Z -]+)?\]$").ok());
/// `JSON_PROPERTY_PREFIX`.
static JSON_PROPERTY_PREFIX_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r#"^"[^"\r\n]+"[ \t]*:[ \t]*$"#).ok());
static SAFE_JSON_KEY_RE: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"^[A-Za-z0-9_.-]{1,64}$").ok());

/// `isJsonPropertyPrefix`.
fn is_json_property_prefix(prefix: &str) -> bool {
    JSON_PROPERTY_PREFIX_RE.as_ref().is_some_and(|re| re.is_match(prefix.trim_start()))
}

/// `jsonValueHasOnlyRedactedStrings`: every string leaf is an exact `[REDACTED ...]` placeholder
/// (at least one), numbers are small safe integers, and no key looks like a credential.
fn json_value_has_only_redacted_strings(root: &serde_json::Value) -> bool {
    fn walk(value: &serde_json::Value, depth: usize, has_placeholder: &mut bool) -> bool {
        if depth > 64 {
            return false;
        }
        match value {
            serde_json::Value::Null | serde_json::Value::Bool(_) => true,
            serde_json::Value::Number(n) => {
                n.as_f64().is_some_and(|f| f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0 && f.abs() < 1000.0)
            }
            serde_json::Value::String(text) => {
                if !EXACT_REDACTED_PLACEHOLDER_RE.as_ref().is_some_and(|re| re.is_match(text)) {
                    return false;
                }
                *has_placeholder = true;
                true
            }
            serde_json::Value::Array(items) => items.iter().all(|item| walk(item, depth + 1, has_placeholder)),
            serde_json::Value::Object(map) => map.iter().all(|(key, child)| {
                SAFE_JSON_KEY_RE.as_ref().is_some_and(|re| re.is_match(key))
                    && !STANDALONE_CREDENTIAL_HINT_RE.as_ref().is_some_and(|re| re.is_match(key))
                    && !BARE_CREDENTIAL_RE.as_ref().is_some_and(|re| re.is_match(key).unwrap_or(true))
                    && walk(child, depth + 1, has_placeholder)
            }),
        }
    }
    let mut has_placeholder = false;
    walk(root, 0, &mut has_placeholder) && has_placeholder
}

/// `redactedJsonValueEnd`: when `value[start..]` begins a balanced single-line JSON value whose
/// every string leaf is an exact redaction placeholder, followed only by horizontal whitespace and
/// a JSON delimiter or line end, returns the exclusive end offset of that value.
fn redacted_json_value_end(value: &str, start: usize) -> Option<usize> {
    let bytes = value.as_bytes();
    let first = *bytes.get(start)?;
    if first != b'"' && first != b'[' && first != b'{' {
        return None;
    }
    let mut index = start;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
    let mut closed = false;
    while index < bytes.len() {
        let ch = bytes[index];
        if ch == b'\r' || ch == b'\n' {
            return None;
        }
        if in_string {
            if escaped {
                escaped = false;
            } else if ch == b'\\' {
                escaped = true;
            } else if ch == b'"' {
                in_string = false;
                if depth == 0 {
                    index += 1;
                    closed = true;
                    break;
                }
            }
        } else if ch == b'"' {
            in_string = true;
        } else if ch == b'[' || ch == b'{' {
            depth += 1;
            if depth > 64 {
                return None;
            }
        } else if ch == b']' || ch == b'}' {
            depth -= 1;
            if depth < 0 {
                return None;
            }
            if depth == 0 {
                index += 1;
                closed = true;
                break;
            }
        }
        index += 1;
    }
    if !closed || in_string || depth != 0 || index <= start {
        return None;
    }
    let mut after = index;
    while after < bytes.len() && (bytes[after] == b' ' || bytes[after] == b'\t') {
        after += 1;
    }
    if let Some(&next) = bytes.get(after)
        && !matches!(next, b',' | b'}' | b']' | b'\r' | b'\n')
    {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_str(&value[start..index]).ok()?;
    json_value_has_only_redacted_strings(&parsed).then_some(index)
}

/// `stripRedactedJsonAssignmentsForPrefix`: drops already-redacted JSON assignments (key and
/// value) before the rendered-text policy re-checks visible text.
fn strip_redacted_json_assignments(value: &str) -> String {
    let Some(re) = ASSIGNED_SECRET_RE.as_ref() else { return value.to_owned() };
    let mut out = String::with_capacity(value.len());
    let mut cursor = 0usize;
    let mut pos = 0usize;
    let mut changed = false;
    while pos < value.len() {
        let Ok(Some(caps)) = re.captures_from_pos(value, pos) else { break };
        let (Some(full), Some(p1), Some(p2)) = (caps.get(0), caps.get(1), caps.get(2)) else { break };
        pos = full.end().max(pos + 1);
        if full.start() < cursor {
            continue;
        }
        if is_json_property_prefix(p1.as_str())
            && let Some(json_end) = redacted_json_value_end(value, p2.start())
        {
            out.push_str(&value[cursor..full.start()]);
            cursor = json_end;
            pos = json_end;
            changed = true;
        }
    }
    if !changed {
        return value.to_owned();
    }
    out.push_str(&value[cursor..]);
    out
}

/// `SAME_LINE_NAMED_VALUE`.
static SAME_LINE_NAMED_VALUE_RE: LazyLock<Option<FancyRegex>> = LazyLock::new(|| {
    FancyRegex::new(
        r#"(^|[^A-Za-z0-9_.$])((?:\*{1,2}|_{1,2}|~~)?(["'`]?)([A-Za-z_][A-Za-z0-9_-]{0,63})\3(?:\*{1,2}|_{1,2}|~~)?[ \t]*(?::(?!:)|=(?![=>~]))[ \t]*)(?=[^\s])"#,
    )
    .ok()
});
/// `REFERENCE_VALUE`.
static REFERENCE_VALUE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:\$|%[A-Za-z_]|(?:process|import\.meta)\.env\b|os\.environ\b|Deno\.env\b|getenv\(|env\(|\[REDACTED|<[^>]*>$|\*{3,}|x{3,}$|(?:/|~/|\.\.?/)|(?:true|false|null|undefined|none|nil|yes|no|on|off|required|optional|n/a)\b)").ok()
});
/// `CALL_OR_MEMBER_VALUE`.
static CALL_OR_MEMBER_VALUE_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"^[A-Za-z_$][A-Za-z0-9_$]*(?:\??\.[A-Za-z_$][A-Za-z0-9_$]*)*(?:\(|\??\.[A-Za-z_$])").ok()
});
/// `PLAIN_NAME_PREFIX`.
static PLAIN_NAME_PREFIX_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?:^|[\r\n])[ \t]*(?:(?:[-*+\u{2022}]|\d{1,3}[.)])[ \t]+)?(?:\*{1,2}|_{1,2}|~~)?$").ok()
});
/// `WEAK_SECRET_NAME`.
static WEAK_SECRET_NAME_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"(?:seed|signature|otp|cvv|pin|private)s?$").ok());
/// `TOKEN_COUNT_NAME`.
static TOKEN_COUNT_NAME_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?:tokens|^(?:max|min|num|total|input|output|prompt|completion|cached|reasoning)token)$").ok()
});
/// `PLAIN_INTEGER`.
static PLAIN_INTEGER_RE: LazyLock<Option<Regex>> =
    LazyLock::new(|| Regex::new(r"^\d{1,3}(?:[,_]\d{3})+[,;]?$|^\d+[,;]?$").ok());
/// `OPAQUE_SEED_VALUE`.
static OPAQUE_SEED_VALUE_RE: LazyLock<Option<FancyRegex>> =
    LazyLock::new(|| FancyRegex::new(r"^(?!\d+$)[A-Za-z0-9+/=_.-]{16,}$").ok());
/// `BLOCK_NAME_SECRET_ENDING`.
static BLOCK_NAME_SECRET_ENDING_RE: LazyLock<Option<Regex>> = LazyLock::new(|| {
    Regex::new(r"(?:key|token|secret|password|passwd|passphrase|passcode|pwd|jwt|cred|creds|credential|cookie|otp|totp|cvv|seed|mnemonic|private|signature|(?:seed|recovery|secret|backup|wallet|mnemonic)phrase|(?:recovery|backup)code)s?$").ok()
});
/// `PLAIN_WEAK_VALUE`.
const PLAIN_WEAK_VALUES: &[&str] = &[
    "sha1",
    "sha224",
    "sha256",
    "sha384",
    "sha512",
    "sha3",
    "md5",
    "hmac",
    "hmacsha1",
    "hmacsha256",
    "hmacsha512",
    "hs256",
    "hs384",
    "hs512",
    "rs256",
    "rs384",
    "rs512",
    "es256",
    "es384",
    "es512",
    "ps256",
    "eddsa",
    "ed25519",
    "ecdsa",
    "rsa",
    "rsasha256",
    "dsa",
    "pss",
    "pkcs1",
    "pkcs8",
    "base64",
    "base64url",
    "hex",
    "utf8",
    "string",
    "str",
    "number",
    "boolean",
    "bool",
    "int",
    "integer",
    "float",
    "bytes",
    "buffer",
    "object",
    "array",
    "any",
    "unknown",
    "text",
    "sms",
    "email",
    "voice",
    "app",
    "authenticator",
    "totp",
    "hotp",
    "push",
    "random",
    "auto",
    "default",
    "fixed",
    "static",
    "disabled",
    "enabled",
    "pending",
    "unset",
    "empty",
    "hidden",
    "masked",
    "public",
    "internal",
    "protected",
    "readonly",
];
/// `BLOCK_NAME_SECRET_WORD`.
const BLOCK_NAME_SECRET_WORDS: &[&str] = &[
    "key",
    "token",
    "secret",
    "secrets",
    "password",
    "passwd",
    "passphrase",
    "passcode",
    "pwd",
    "jwt",
    "cred",
    "creds",
    "credential",
    "credentials",
    "cookie",
    "apikey",
    "authtoken",
    "accesstoken",
    "otp",
    "totp",
    "cvv",
    "seed",
    "mnemonic",
    "private",
    "signature",
];
/// `BLOCK_NAME_SECRET_EXACT`.
const BLOCK_NAME_SECRET_EXACT: &[&str] = &["authorization", "sessionid", "sessiontoken", "privatekey"];

fn re_is(re: &LazyLock<Option<Regex>>, text: &str) -> bool {
    re.as_ref().is_some_and(|re| re.is_match(text))
}

/// `blockNameIsSettingShaped`.
fn ts_block_name_is_setting_shaped(name: &str) -> bool {
    let all_caps = name.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_' || c == '-')
        && name.chars().any(|c| c.is_ascii_uppercase());
    let camel = name
        .as_bytes()
        .windows(2)
        .any(|w| (w[0].is_ascii_lowercase() || w[0].is_ascii_digit()) && w[1].is_ascii_uppercase());
    all_caps || name.contains(['_', '-']) || camel
}

/// `blockNameHasSecretHint`.
fn ts_block_name_has_secret_hint(name: &str) -> bool {
    let normalized = name.to_lowercase().replace(['_', '-'], "");
    let lower = name.to_ascii_lowercase();
    (if ts_block_name_is_setting_shaped(name) {
        re_is(&BLOCK_NAME_SECRET_ENDING_RE, &normalized)
    } else {
        BLOCK_NAME_SECRET_WORDS.contains(&normalized.as_str())
    }) || BLOCK_NAME_SECRET_EXACT.contains(&normalized.as_str())
        || lower == "pin"
        || lower.ends_with("_pin")
        || lower.ends_with("-pin")
}

/// `twoWordSecretNameStart`.
fn ts_two_word_secret_name_start(value: &str, offset: usize, name: &str) -> Option<usize> {
    let last = name.to_lowercase();
    let pattern = if matches!(last.as_str(), "phrase" | "phrases" | "words") {
        r"(?i)(?:^|[^A-Za-z0-9_])((?:seed|recovery|secret|backup|wallet|mnemonic)[ \t]+)$"
    } else if matches!(last.as_str(), "code" | "codes") {
        r"(?i)(?:^|[^A-Za-z0-9_])((?:recovery|backup|pin)[ \t]+)$"
    } else if last == "number" {
        r"(?i)(?:^|[^A-Za-z0-9_])(pin[ \t]+)$"
    } else {
        return None;
    };
    let re = Regex::new(pattern).ok()?;
    let start = value.floor_char_boundary(offset.saturating_sub(32));
    let caps = re.captures(&value[start..offset])?;
    Some(offset - caps.get(1)?.len())
}

/// `recoveryPhraseWords`.
fn ts_recovery_phrase_words(text: &str) -> Vec<String> {
    let trimmed = text.trim().trim_end_matches(['.', ',', ';', ':', '!']);
    trimmed
        .split(|c: char| c.is_whitespace() || c == ',')
        .map(|word| {
            let bytes = word.as_bytes();
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if (1..=2).contains(&digits)
                && bytes.get(digits).is_some_and(|b| matches!(b, b'.' | b')' | b':' | b'-'))
                && bytes.get(digits + 1).is_some_and(u8::is_ascii_alphabetic)
            {
                word[digits + 1..].to_owned()
            } else {
                word.to_owned()
            }
        })
        .filter(|word| {
            if word.is_empty() {
                return false;
            }
            let digits = word.bytes().take_while(u8::is_ascii_digit).count();
            let numbering = (1..=2).contains(&digits)
                && (word.len() == digits
                    || (word.len() == digits + 1 && matches!(word.as_bytes()[digits], b'.' | b')' | b':' | b'-')));
            !numbering
        })
        .collect()
}

/// `isRecoveryPhrase`.
fn ts_is_recovery_phrase(text: &str) -> bool {
    let words = ts_recovery_phrase_words(text);
    if words.len() < 12 {
        return false;
    }
    let all = |f: &dyn Fn(&str) -> bool| words.iter().all(|w| f(w));
    let one_case = all(&|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_lowercase()))
        || all(&|w| !w.is_empty() && w.chars().all(|c| c.is_ascii_uppercase()))
        || all(&|w| {
            let mut chars = w.chars();
            chars.next().is_some_and(|c| c.is_ascii_uppercase())
                && w.len() >= 2
                && chars.all(|c| c.is_ascii_lowercase())
        });
    one_case && all(&|w| (2..=12).contains(&w.len()) && w.chars().all(|c| c.is_ascii_alphabetic()))
}

/// `secretValueEnd`.
fn ts_secret_value_end(line: &str, start: usize, to_end_of_line: bool) -> usize {
    let tail = &line[start..];
    if let Some(quote) = tail.chars().next().filter(|c| matches!(c, '"' | '\'' | '`')) {
        return tail[1..].find(quote).map_or(line.len(), |close| start + 1 + close + 1);
    }
    if to_end_of_line {
        return start + tail.trim_end().len();
    }
    start + tail.find(|c: char| c.is_whitespace() || matches!(c, ',' | ';' | ')' | ']' | '}')).unwrap_or(tail.len())
}

fn strip_one_quote_each_side(text: &str) -> &str {
    let text = text.strip_prefix(['"', '\'', '`']).unwrap_or(text);
    text.strip_suffix(['"', '\'', '`']).unwrap_or(text)
}

/// `secretValueIsShown`.
fn ts_secret_value_is_shown(value: &str) -> bool {
    let unquoted = strip_one_quote_each_side(value).trim();
    unquoted.encode_utf16().count() < 3
        || EXACT_REDACTED_PLACEHOLDER_RE.as_ref().is_some_and(|re| re.is_match(unquoted))
        || re_is(&REFERENCE_VALUE_RE, unquoted)
        || re_is(&CALL_OR_MEMBER_VALUE_RE, unquoted)
}

/// The TS `redactSecretNamedSameLineValues` pass: hides the value of a secret-named setting on
/// one line (`"cvv": "123"`, `API_KEY=...`, `"recovery_codes": [...]`, `Backup codes: ...`),
/// keeping references, placeholders, prose, source-code declarations and token counts readable.
fn redact_quoted_and_setting_named_values(value: &str) -> String {
    if !value.contains(':') && !value.contains('=') {
        return value.to_owned();
    }
    let Some(re) = SAME_LINE_NAMED_VALUE_RE.as_ref() else { return value.to_owned() };
    let mut cursor = 0usize;
    let mut redacted = String::new();
    for caps in re.captures_iter(value).flatten() {
        let (Some(full), Some(g1), Some(g2), Some(g3), Some(g4)) =
            (caps.get(0), caps.get(1), caps.get(2), caps.get(3), caps.get(4))
        else {
            continue;
        };
        let offset = full.start() + g1.as_str().len();
        if offset < cursor {
            continue;
        }
        let quoted = !g3.as_str().is_empty();
        let name = g4.as_str();
        let two_word_start = if quoted { None } else { ts_two_word_secret_name_start(value, offset, name) };
        if two_word_start.is_none() && !ts_block_name_has_secret_hint(name) {
            continue;
        }
        let name_start = two_word_start.unwrap_or(offset);
        let first_word = two_word_start.map(|start| value[start..offset].trim().to_lowercase()).unwrap_or_default();
        let normalized = name.to_lowercase().replace(['_', '-'], "");
        let short_caps = !quoted
            && match two_word_start {
                None => (2..=4).contains(&name.len()) && name.chars().all(|c| c.is_ascii_uppercase()),
                Some(_) => first_word == "pin",
            };
        let setting_shaped =
            !short_caps && two_word_start.is_none() && (quoted || ts_block_name_is_setting_shaped(name));
        let equals = g2.as_str().trim_end().ends_with('=');
        let value_start = offset + g2.as_str().len();
        let quoted_value = value[value_start..].starts_with(['"', '\'', '`']);
        let line_end = value[value_start..]
            .find(['\r', '\n', '\u{2028}', '\u{2029}'])
            .map_or(value.len(), |rel| value_start + rel);
        let line = &value[..line_end];
        let rest = line[value_start..].trim();
        let phrase = ts_is_recovery_phrase(rest);
        let prefix_start = value.floor_char_boundary(name_start.saturating_sub(64));
        if !setting_shaped
            && !short_caps
            && !equals
            && !phrase
            && !re_is(&PLAIN_NAME_PREFIX_RE, &value[prefix_start..name_start])
        {
            continue;
        }
        if !quoted_value && source_code_assignment_context(value, offset) {
            continue;
        }
        let first_token: String = strip_one_quote_each_side(rest)
            .split(char::is_whitespace)
            .next()
            .unwrap_or("")
            .chars()
            .filter(|c| !matches!(c, '"' | '\'' | '`'))
            .collect();
        if re_is(&TOKEN_COUNT_NAME_RE, &normalized) && re_is(&PLAIN_INTEGER_RE, &first_token) {
            continue;
        }
        let code_list = (first_word == "recovery" || first_word == "backup")
            && matches!(name.to_lowercase().as_str(), "code" | "codes")
            && rest.split(char::is_whitespace).next().is_some_and(|w| w.chars().any(|c| c.is_ascii_digit()));
        if is_json_property_prefix(g2.as_str())
            && let Some(json_end) = redacted_json_value_end(line, value_start)
        {
            redacted.push_str(&value[cursor..json_end]);
            cursor = json_end;
            continue;
        }
        let value_end = ts_secret_value_end(line, value_start, (setting_shaped && !equals) || phrase || code_list);
        let secret = &value[value_start..value_end];
        if value_end <= value_start || ts_secret_value_is_shown(secret) {
            continue;
        }
        let unquoted_secret = strip_one_quote_each_side(secret.trim());
        if !phrase && two_word_start.is_none() && re_is(&WEAK_SECRET_NAME_RE, &normalized) {
            let seed_name = normalized.ends_with("seed") || normalized.ends_with("seeds");
            if seed_name
                && !normalized.contains("mnemonic")
                && !normalized.contains("phrase")
                && !OPAQUE_SEED_VALUE_RE.as_ref().is_some_and(|re| re.is_match(unquoted_secret).unwrap_or(false))
            {
                continue;
            }
            if PLAIN_WEAK_VALUES.contains(&unquoted_secret.to_lowercase().replace(['-', '_'], "").as_str()) {
                continue;
            }
        }
        if !setting_shaped
            && !equals
            && !phrase
            && !code_list
            && !quoted_value
            && secret.trim() != rest
            && !secret.chars().any(|c| c.is_ascii_digit())
        {
            continue;
        }
        redacted.push_str(&value[cursor..value_start]);
        redacted.push_str("[REDACTED]");
        cursor = value_end;
    }
    if cursor == 0 {
        return value.to_owned();
    }
    redacted.push_str(&value[cursor..]);
    redacted
}
