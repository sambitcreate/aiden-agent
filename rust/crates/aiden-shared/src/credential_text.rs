//! `redactMultilineCredentialBlocks` and `sanitizeCredentialText`
//! (`renderer/shared/subagent-safe-text.ts`), for helper text, compaction and Design App logs.
//! It knows shapes only; the runtime secret registry is in [`crate::redaction`].

use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;

use crate::credential::extra::{Extra, Hidden, Masks, read_blocks, read_text};
use crate::credential::floor::{self, js_regex};
use crate::credential::marks::Tracked;
use crate::credential::value::mask_end;
use crate::credential_names::owner;
use crate::js::is_safe_integer;
use crate::redaction::redact_bare_credential_tokens;

const MASKS: Masks<'static> =
    Masks { value: "[REDACTED]", address: "[REDACTED]", token: "[REDACTED CREDENTIAL]", key: "[REDACTED PRIVATE KEY]" };

/// Redact only credentials that span lines (YAML block scalars, private-key blocks).
pub fn redact_multiline_credential_blocks(value: &str) -> String {
    redact(value, floor::redact_multiline_blocks, read_blocks(value))
}

/// Redact credential patterns from `value` (assigned secrets, PEM/PuTTY blocks, Bearer/Basic,
/// credential URIs, and bare credential tokens).
pub fn sanitize_credential_text(value: &str) -> String {
    let mut extra = read_text(value, false);
    environment_lines(value, &mut extra);
    extra.extend(escaped_properties(value));
    let shown = redact(value, floor::sanitize_credential_text, extra);
    // Main does this last. It refuses a saved text that it would change.
    floor::bracket_trails(&shown)
}

/// Behind an environment name the rest of the line is hidden, as main does behind the names that it knows. A
/// saved run needs it: the filter for snapshots takes such a line whole, and both must leave the text alone.
fn environment_lines(value: &str, extra: &mut [Extra]) {
    let mut line_end = 0;
    for (hidden, _) in extra.iter_mut().filter(|(_, kind)| *kind == Hidden::Value) {
        let name = value[..hidden.start].strip_suffix('=').unwrap_or_default();
        if name.ends_with(|ch: char| ch.is_ascii_uppercase() || ch.is_ascii_digit() || ch == '_') {
            if !(hidden.start..line_end).contains(&hidden.end) {
                line_end = value[hidden.end..].find(['\r', '\n']).map_or(value.len(), |end| hidden.end + end);
            }
            hidden.end = line_end;
        }
    }
}

/// `\"next_page_token\":\"x\"`: the strings behind main's own names in JSON inside a JSON string. Main masks them
/// in a report, which it reads as Markdown first.
fn escaped_properties(value: &str) -> Vec<Extra> {
    static PROPERTY: LazyLock<Regex> =
        LazyLock::new(|| js_regex(r#"\\"([A-Za-z][A-Za-z0-9_.-]{0,127})\\"[ \t]*:[ \t]*(\\"[^\r\n\\]+\\")"#));
    let found = PROPERTY.captures_iter(value).filter(|found| floor::is_helper_name(&found[1]));
    let strings = found.filter_map(|found| found.get(2)).filter(|string| mask_end(&string.as_str()[2..]).is_none());
    strings.map(|string| (string.range(), Hidden::Value)).collect()
}

/// Main writes the masks behind its own names anew, so a mask of another form does not stay.
fn redact(value: &str, floor: fn(&mut Tracked<'_>), extra: Vec<Extra>) -> String {
    let mut tracked = Tracked::new(value);
    floor(&mut tracked);
    tracked.finish(extra, MASKS, true)
}

/// `stripRedactedJsonAssignmentsForPrefix`: drop the JSON assignments (key and value) that are
/// already redacted, before a policy checks the text that is left.
pub fn strip_redacted_json_assignments(value: &str) -> String {
    static PROPERTY: LazyLock<Regex> = LazyLock::new(|| js_regex(r#""([^"\r\n]+)"[ \t]*:[ \t]*"#));
    let mut out = String::with_capacity(value.len());
    let (mut cursor, mut search) = (0usize, 0usize);
    while let Some(found) = PROPERTY.captures_at(value, search) {
        let Some(property) = found.get(0) else { break };
        search = property.end();
        if (floor::is_helper_name(&found[1]) || owner(&found[1]).is_some())
            && let Some(end) = redacted_json_value_end(value, property.end())
        {
            out.push_str(&value[cursor..property.start()]);
            cursor = end;
            search = end;
        }
    }
    out.push_str(&value[cursor..]);
    out
}

fn json_value_has_only_redacted_strings(root: &Value) -> bool {
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| js_regex(r"^\[REDACTED(?: [A-Z -]+)?\]$"));
    fn is_plain_key(key: &str) -> bool {
        (1..=64).contains(&key.len()) && key.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
    }
    fn walk(value: &Value, depth: usize, has_placeholder: &mut bool) -> bool {
        if depth > 64 {
            return false;
        }
        match value {
            Value::Null | Value::Bool(_) => true,
            Value::Number(n) => is_safe_integer(*n) && n.abs() < 1000.0,
            Value::String(s) => {
                if !PLACEHOLDER.is_match(s.as_str()) {
                    return false;
                }
                *has_placeholder = true;
                true
            }
            Value::Array(arr) => arr.iter().all(|item| walk(item, depth + 1, has_placeholder)),
            Value::Object(obj) => {
                for (key, child) in obj.iter() {
                    if !is_plain_key(key)
                        || floor::may_hold_token(key)
                        || redact_bare_credential_tokens(key, "[REDACTED CREDENTIAL]") != *key
                    {
                        return false;
                    }
                    if !walk(child, depth + 1, has_placeholder) {
                        return false;
                    }
                }
                true
            }
        }
    }
    let mut has_placeholder = false;
    walk(root, 0, &mut has_placeholder) && has_placeholder
}

/// `isJsonPropertyPrefix`: the name and colon of a JSON property.
pub fn is_json_property_prefix(prefix: &str) -> bool {
    static PROPERTY: LazyLock<Regex> = LazyLock::new(|| js_regex(r#"^"[^"\r\n]+"[ \t]*:[ \t]*$"#));
    PROPERTY.is_match(prefix.trim_start())
}

/// `redactedJsonValueEnd`: when `value[start..]` begins a balanced single-line JSON value whose
/// every string leaf is an exact redaction placeholder, the end of that value.
pub fn redacted_json_value_end(value: &str, start: usize) -> Option<usize> {
    let bytes = value.as_bytes();
    let first = *bytes.get(start)?;
    if !matches!(first, b'"' | b'[' | b'{') {
        return None;
    }
    let mut index = start;
    let mut depth = 0i32;
    let mut in_string = false;
    let mut escaped = false;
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
                break;
            }
        }
        index += 1;
    }
    if in_string || depth != 0 || index <= start {
        return None;
    }
    let mut after_index = index;
    while after_index < bytes.len() && matches!(bytes[after_index], b' ' | b'\t') {
        after_index += 1;
    }
    if let Some(&after) = bytes.get(after_index)
        && !matches!(after, b',' | b'}' | b']' | b'\r' | b'\n')
    {
        return None;
    }
    let parsed = aiden_json::parse(&value[start..index]).ok()?;
    json_value_has_only_redacted_strings(&parsed).then_some(index)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn block_scalars_redact_after_preceding_lines_and_list_markers() {
        assert_eq!(
            redact_multiline_credential_blocks("key: abc\npassword: |\n  hunter2\n  more\nend"),
            "key: abc\npassword: [REDACTED]\nend"
        );
        assert_eq!(
            sanitize_credential_text("key: abc\npassword: |\n  hunter2\n  more\nend"),
            "key: abc\npassword: [REDACTED]\nend"
        );
        assert_eq!(redact_multiline_credential_blocks("- password: |\n    hunter2"), "- password: [REDACTED]");
        assert_eq!(redact_multiline_credential_blocks("foo\nsecret: >\n  line"), "foo\nsecret: [REDACTED]");
    }

    #[test]
    fn putty_keys_redact_when_not_at_line_start() {
        let input = "log PuTTY-User-Key-File-2: ssh-rsa\nEncryption: none\nPrivate-Lines: 1\nsecretdata";
        assert_eq!(redact_multiline_credential_blocks(input), "log [REDACTED PRIVATE KEY]");
        assert_eq!(sanitize_credential_text(input), "log [REDACTED PRIVATE KEY]");
    }

    #[test]
    fn connection_string_flags_with_leading_hyphens_are_redacted() {
        assert_eq!(sanitize_credential_text("--database-url=Server=x;Uid=sa;"), "--database-url=[REDACTED]");
        assert_eq!(sanitize_credential_text("--connection-string=foo bar"), "--connection-string=[REDACTED]");
    }

    #[test]
    fn public_token_exemption_only_applies_to_joined_forms() {
        assert_eq!(sanitize_credential_text("public_token: abcdef"), "public_token: abcdef");
        assert_eq!(sanitize_credential_text("public-token: abcdef"), "public-token: abcdef");
        assert_eq!(sanitize_credential_text("publictoken: abcdef"), "publictoken: abcdef");
        assert_eq!(sanitize_credential_text("public.token: abcdef"), "public.token: [REDACTED]");
        assert_eq!(sanitize_credential_text("public token: abcdef"), "public token: [REDACTED]");
    }

    #[test]
    fn rejected_left_boundary_match_rescans_for_subsequent_secret() {
        assert_eq!(sanitize_credential_text("aBearer Bearer secrettoken"), "aBearer Bearer [REDACTED]");
        assert_eq!(sanitize_credential_text("aBasic Basic dXNlcjpwYXNz"), "aBasic Basic [REDACTED]");
    }
}
