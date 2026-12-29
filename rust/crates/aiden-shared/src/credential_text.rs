//! `redactMultilineCredentialBlocks` and `sanitizeCredentialText`
//! (`renderer/shared/subagent-safe-text.ts`), for helper text, compaction and Design App logs.
//! It knows shapes only; the runtime secret registry is in [`crate::redaction`].

use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;

use crate::credential::extra::{Extra, Hidden, Masks, read_blocks, read_text};
use crate::credential::floor::{self, js_regex};
use crate::credential::marks::Tracked;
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
    sanitize(value, Vec::new())
}

/// What main's `sanitizeCredentialText` shows, and nothing more hidden.
pub fn main_credential_text(value: &str) -> String {
    let mut tracked = Tracked::new(value);
    floor::sanitize_credential_text(&mut tracked);
    floor::bracket_trails(tracked.text())
}

/// `text` without the names whose value is a mask, and without that mask: main judges the rest.
pub fn without_masked_assignments(text: &str) -> String {
    floor::without_masked_assignments(text)
}

/// The same for the text of a helper, where a name in JSON may stand behind backslashes.
pub fn sanitize_helper_credential_text(value: &str) -> String {
    sanitize(value, hidden_below_escapes(value))
}

fn sanitize(value: &str, mut extra: Vec<Extra>) -> String {
    let own = extra.len();
    extra.extend(read_text(value, false));
    environment_lines(value, &mut extra[own..]);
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

/// What main hides in a report, which it reads as Markdown first: `{\"DB_PASSWORD\": \"x` is JSON there.
fn hidden_below_escapes(value: &str) -> Vec<Extra> {
    let mut extra = Vec::new();
    // Main removes one backslash, and refuses a text that hides a credential below more of them.
    for whole_run in [false, true] {
        let Some(read) = Unescaped::new(value, whole_run) else { continue };
        let mut tracked = Tracked::new(&read.text);
        floor::sanitize_credential_text(&mut tracked);
        extra.extend(tracked.hidden().map(|(range, mask)| {
            let hidden = match mask {
                mask if mask == MASKS.key => Hidden::Key,
                mask if mask == MASKS.token => Hidden::Token,
                _ => Hidden::Value,
            };
            (read.origin(range.start)..read.origin(range.end), hidden)
        }));
    }
    extra
}

/// The text as main reads it: without a backslash in front of punctuation, or for a `whole_run` without all of
/// them. `None` when that is the text itself.
pub fn without_markdown_escapes(value: &str, whole_run: bool) -> Option<String> {
    Unescaped::new(value, whole_run).map(|read| read.text)
}

/// `normalizeMarkdownEscapes`: a text without the backslashes in front of punctuation.
struct Unescaped {
    text: String,
    /// Where a character stands that lost its backslashes: in this text, and they and it in the original.
    marks: Vec<(usize, usize, usize)>,
}

impl Unescaped {
    /// `None` when that is the text itself, or for a `whole_run` when no two backslashes stand together.
    fn new(value: &str, whole_run: bool) -> Option<Self> {
        let bytes = value.as_bytes();
        let mut read = Self { text: String::with_capacity(value.len()), marks: Vec::new() };
        let (mut copied, mut longest) = (0usize, 0usize);
        let mut search = 0usize;
        while let Some(found) = value[search..].find('\\') {
            let start = search + found;
            let end = start + bytes[start..].iter().take_while(|byte| **byte == b'\\').count();
            search = end;
            if bytes.get(end).is_some_and(u8::is_ascii_punctuation) {
                let first = if whole_run { start } else { end - 1 };
                read.text.push_str(&value[copied..first]);
                read.marks.push((read.text.len(), first, end));
                copied = end;
                longest = longest.max(end - start);
            }
        }
        read.text.push_str(&value[copied..]);
        (longest > usize::from(whole_run)).then_some(read)
    }

    /// Where the character at `at` starts in the original, with its backslashes.
    fn origin(&self, at: usize) -> usize {
        match self.marks.partition_point(|(mark, ..)| *mark <= at).checked_sub(1).map(|index| self.marks[index]) {
            Some((mark, first, _)) if mark == at => first,
            Some((mark, _, character)) => character + (at - mark),
            None => at,
        }
    }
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
