//! Canonical `aiden://chat/<id>` deep-link parser, allowlist validator, and formatter
//! (`renderer/shared/deep-link.ts`).
//!
//! Dependency-free and strict allowlist-only so `aiden-chats`, `aiden-shell-core`, and
//! `aiden-desktop` enforce the exact same untrusted-input contract.
//!
//! port-of: main/services/deep-link.test.ts

/// The custom URL scheme registered by packaged desktop builds (`AIDEN_PROTOCOL_SCHEME`).
pub const AIDEN_PROTOCOL_SCHEME: &str = "aiden";
/// Internal path for a well-formed deep link whose chat cannot be opened in the main window
/// (`DEEP_LINK_CHAT_NOT_FOUND_PATH`).
pub const DEEP_LINK_CHAT_NOT_FOUND_PATH: &str = "/deep-link/chat-not-found";
/// Maximum chat ID length in bytes / UTF-16 code units (`MAX_CHAT_ID_LENGTH`).
pub const MAX_DEEP_LINK_CHAT_ID_LENGTH: usize = 160;
/// Maximum accepted raw deep-link length in bytes / UTF-16 code units (`MAX_DEEP_LINK_LENGTH`).
pub const MAX_DEEP_LINK_LENGTH: usize = 512;

const AIDEN_CHAT_PREFIX: &str = "aiden://chat/";
const AIDEN_SCHEME_PREFIX: &str = "aiden:";

/// A validated `aiden://chat/<id>` deep link (`ParsedChatDeepLink`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedChatDeepLink {
    /// The safe chat ID segment.
    pub chat_id: String,
}

impl ParsedChatDeepLink {
    /// The deep-link kind (`"chat"`).
    #[must_use]
    pub const fn kind(&self) -> &'static str {
        "chat"
    }
}

/// Matches `chat-store-core` `SAFE_CHAT_ID` rules plus rejecting `.` / `..` path segments and any
/// non-ASCII / non-NFKC characters (`isSafeDeepLinkChatId`).
///
/// Every ASCII character in `[A-Za-z0-9._:-]` is invariant under Unicode NFKC normalization, and
/// any non-ASCII character (including fullwidth forms such as `\u{FF21}`) is rejected.
#[must_use]
pub fn is_safe_deep_link_chat_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= MAX_DEEP_LINK_CHAT_ID_LENGTH
        && value != "."
        && value != ".."
        && value.bytes().all(|b| b.is_ascii_alphanumeric() || b"._:-".contains(&b))
}

/// Strictly parses an `aiden://chat/<id>` deep link (`parseChatDeepLink`).
///
/// Rejects any scheme other than `aiden:`, any host other than `chat`, any extra path segments,
/// trailing slashes, credentials, ports, query parameters, fragments, percent-encoded sequences,
/// backslashes, path traversal, leading/trailing whitespace, or chat IDs failing
/// [`is_safe_deep_link_chat_id`].
#[must_use]
pub fn parse_chat_deep_link(raw: &str) -> Option<ParsedChatDeepLink> {
    if raw.is_empty() || raw.len() > MAX_DEEP_LINK_LENGTH || raw.encode_utf16().count() > MAX_DEEP_LINK_LENGTH {
        return None;
    }
    if raw.contains(['?', '#', '%', '\\']) {
        return None;
    }
    let prefix = raw.get(..AIDEN_CHAT_PREFIX.len())?;
    if !prefix.eq_ignore_ascii_case(AIDEN_CHAT_PREFIX) {
        return None;
    }
    let chat_id = &raw[AIDEN_CHAT_PREFIX.len()..];
    if !is_safe_deep_link_chat_id(chat_id) {
        return None;
    }
    Some(ParsedChatDeepLink { chat_id: chat_id.to_owned() })
}

/// Formats a canonical `aiden://chat/<id>` deep link for a valid chat ID (`formatChatDeepLink`).
#[must_use]
pub fn format_chat_deep_link(chat_id: &str) -> Option<String> {
    is_safe_deep_link_chat_id(chat_id).then(|| format!("{AIDEN_CHAT_PREFIX}{chat_id}"))
}

/// Returns the first CLI argument that looks like an `aiden:` protocol URL, or `None` if none is
/// present (`extractDeepLinkCandidateFromArgv`).
///
/// The returned string is untrusted and must still be validated with [`parse_chat_deep_link`].
#[must_use]
pub fn extract_deep_link_candidate_from_argv<S: AsRef<str>>(argv: &[S]) -> Option<&str> {
    argv.iter().map(AsRef::as_ref).find(|arg| {
        arg.get(..AIDEN_SCHEME_PREFIX.len()).is_some_and(|head| head.eq_ignore_ascii_case(AIDEN_SCHEME_PREFIX))
    })
}

/// Truncates a rejected URL candidate for safe warning logs (`summarizeRejectedUrl`).
#[must_use]
pub fn summarize_rejected_deep_link(raw: &str) -> String {
    if raw.chars().count() > 160 {
        let head: String = raw.chars().take(160).collect();
        format!("{head}…")
    } else {
        raw.to_owned()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// ts: accepts canonical aiden://chat/<id> links with SAFE_CHAT_ID characters
    #[test]
    fn accepts_canonical_links_with_safe_chat_id_characters() {
        assert_eq!(
            parse_chat_deep_link("aiden://chat/abc-123_45.6:78"),
            Some(ParsedChatDeepLink { chat_id: "abc-123_45.6:78".to_owned() })
        );
        assert_eq!(
            parse_chat_deep_link("AIDEN://CHAT/CaseSensitiveId"),
            Some(ParsedChatDeepLink { chat_id: "CaseSensitiveId".to_owned() })
        );
        let max_len = "a".repeat(MAX_DEEP_LINK_CHAT_ID_LENGTH);
        assert_eq!(
            parse_chat_deep_link(&format!("aiden://chat/{max_len}")),
            Some(ParsedChatDeepLink { chat_id: max_len })
        );
    }

    /// ts: rejects non-allowlisted schemes, hosts, paths, queries, fragments, and unsafe IDs
    #[test]
    fn rejects_non_allowlisted_schemes_hosts_paths_queries_fragments_and_unsafe_ids() {
        let overlong = format!("aiden://chat/{}", "a".repeat(MAX_DEEP_LINK_CHAT_ID_LENGTH + 1));
        let rejected = [
            "",
            "not a url",
            "https://chat/abc",
            "file:///etc/passwd",
            "aiden:chat/abc",
            "aiden://settings",
            "aiden://settings/general",
            "aiden://chat",
            "aiden://chat/",
            "aiden://chat/.",
            "aiden://chat/..",
            "aiden://chat/../etc/passwd",
            "aiden://chat/foo/../bar",
            "aiden://chat/abc/extra",
            "aiden://chat/abc/",
            "aiden://chat/abc?cmd=foo",
            "aiden://chat/abc?",
            "aiden://chat/abc#section",
            "aiden://chat/abc#",
            "aiden://chat/%2e%2e",
            "aiden://chat/abc%20def",
            "aiden://user@chat/abc",
            "aiden://chat:8080/abc",
            "aiden://chat/has space",
            "aiden://chat/bad\\slash",
            " aiden://chat/abc",
            "aiden://chat/abc ",
            "aiden://chat/\u{FF21}bc",
            overlong.as_str(),
        ];
        for candidate in rejected {
            assert_eq!(parse_chat_deep_link(candidate), None, "expected rejection for {candidate:?}");
        }
    }

    /// ts: formats valid IDs and rejects invalid ones
    #[test]
    fn formats_valid_ids_and_extracts_first_aiden_argv_candidate() {
        assert_eq!(format_chat_deep_link("chat-123").as_deref(), Some("aiden://chat/chat-123"));
        assert_eq!(format_chat_deep_link(""), None);
        assert_eq!(format_chat_deep_link(".."), None);
        assert_eq!(format_chat_deep_link("a/b"), None);
        assert_eq!(format_chat_deep_link(&"a".repeat(MAX_DEEP_LINK_CHAT_ID_LENGTH + 1)), None);

        assert_eq!(extract_deep_link_candidate_from_argv(&["--inspect", "/tmp/file"]), None);
        assert_eq!(
            extract_deep_link_candidate_from_argv(&["--flag", "aiden://chat/abc-1", "aiden://chat/abc-2"]),
            Some("aiden://chat/abc-1")
        );
        assert_eq!(extract_deep_link_candidate_from_argv(&["AIDEN://settings"]), Some("AIDEN://settings"));
    }
}
