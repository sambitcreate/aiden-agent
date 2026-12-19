//! The id shapes shared by the settings store, the adapters and the catalog fetch.

/// One path segment: a letter or digit, then letters, digits or `extra`.
fn is_segment(segment: &str, max: usize, extra: &[u8]) -> bool {
    let mut bytes = segment.bytes();
    segment.len() <= max
        && bytes.next().is_some_and(|byte| byte.is_ascii_alphanumeric())
        && bytes.all(|byte| byte.is_ascii_alphanumeric() || extra.contains(&byte))
}

fn is_pair(id: &str, max: usize, extra: &[u8]) -> bool {
    id.split_once('/').is_some_and(|(owner, name)| is_segment(owner, max, extra) && is_segment(name, max, extra))
}

/// An OpenRouter `vendor/model`.
pub(crate) fn is_open_router_id(id: &str) -> bool {
    is_pair(id, usize::MAX, b"._:-")
}

/// A Replicate `owner/name`.
pub(crate) fn is_replicate_id(id: &str) -> bool {
    is_pair(id, 100, b"._-")
}

/// A Replicate owner or model name.
pub(crate) fn is_replicate_segment(segment: &str) -> bool {
    is_segment(segment, 100, b"._-")
}

/// `REPLICATE_VERSION_ID`.
pub(crate) fn is_replicate_version(version: &str) -> bool {
    is_alphanumeric(version, 128)
}

/// `[a-z0-9]{1,max}`, any case.
pub(crate) fn is_alphanumeric(value: &str, max: usize) -> bool {
    !value.is_empty() && value.len() <= max && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

/// `isFalEndpointId`: two to six path segments.
pub fn is_fal_endpoint_id(value: &str) -> bool {
    (2..=6).contains(&value.split('/').count())
        && value.split('/').all(|segment| is_segment(segment, usize::MAX, b"._-"))
}

/// OpenRouter's routers: `openrouter/auto`, and anything after a `-` or `/`.
pub fn is_auto_router(id: &str) -> bool {
    id.strip_prefix("openrouter/auto").is_some_and(|rest| rest.is_empty() || rest.starts_with(['-', '/']))
}

/// `encodeURIComponent`.
pub(crate) fn encode_uri_component(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte) {
            out.push(char::from(byte));
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

/// Control characters and runs of white space as single spaces, trimmed.
pub(crate) fn single_line(text: &str) -> String {
    text.split(|ch: char| ch.is_whitespace() || ch < '\u{20}' || ch == '\u{7f}' || ch == '\u{feff}')
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}
