//! `redactMultilineCredentialBlocks` and `sanitizeCredentialText`
//! (`renderer/shared/subagent-safe-text.ts`), for helper text, compaction and Design App logs.
//! It knows shapes only; the runtime secret registry is in [`crate::redaction`].

use std::ops::Range;
use std::sync::LazyLock;

use aiden_json::Value;
use regex::Regex;

use crate::credential::blocks::mask_credential_blocks;
use crate::credential::pairs::mask_credential_pairs;
use crate::credential::value::{
    ValueReader, is_masked_line, list_lines_end, mixes_digits, skip_marks, starts_setting, starts_word,
};
use crate::credential_names::{mask_flag_values, names_ordinary_value, next_credential_assignment};
use crate::js::is_safe_integer;
use crate::redaction::{mask_signed_url_query, mask_url_userinfo, redact_bare_credential_tokens, redact_google_tokens};

const KEY_SEPARATOR: &str = r"(?:[.\t\p{Z}\p{Pd}\p{Pc}\u{00b7}\u{2022}\u{2219}]{1,4})";
const OPTIONAL_KEY_SEPARATOR: &str = r"(?:[.\t\p{Z}\p{Pd}\p{Pc}\u{00b7}\u{2022}\u{2219}]{1,4})?";

fn compile_regex(pattern: &str) -> Regex {
    match Regex::new(pattern) {
        Ok(re) => re,
        Err(err) => panic!("invalid compile-time credential redaction regex: {err}"),
    }
}

fn sensitive_field_pattern() -> String {
    let ns = format!(r"(?:[a-z0-9]{{1,32}}{KEY_SEPARATOR}){{0,8}}");
    let opt = OPTIONAL_KEY_SEPARATOR;
    format!(
        "{ns}(?:auth{opt}token|access{opt}token|api{opt}key|authorization|auth(?:orization)?{opt}token|aws{opt}(?:access{opt}key{opt}id|secret{opt}access{opt}key|session{opt}token)|client{opt}secret|connection{opt}string|cookie|credential(?:s)?|database{opt}url|db{opt}url|encryption{opt}key|github{opt}token|id{opt}token|passwd|password|private{opt}token|pwd|refresh{opt}token|secret|secret{opt}(?:key|token)|session|session{opt}id|set{opt}cookie|signing{opt}key|token)"
    )
}

static ASSIGNMENT_SECRET_HINT: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(
        r"(?i)auth|access|api|authorization|aws|client|connection|cookie|cred|database|db|encryption|github|jwt|key|pass|pat|private|pwd|refresh|secret|session|signing|token",
    )
});

static BLOCK_SCALAR_HINT: LazyLock<Regex> = LazyLock::new(|| compile_regex(r":\s*(?:[!&]\S+\s+)*[>|]"));

static STANDALONE_CREDENTIAL_HINT: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(
        r"(?i)----[- ]BEGIN|PuTTY-User-Key-File|Bearer\s|Basic\s|:(?:\\*/){2}|1//|(?:AKIA|AIza|SG\.|eyJ|gh[pousr]_|github_pat_|glpat-|hf_|npm_|pypi-|sk-|(?:sk|rk)_(?:live|test)_|xox[baprs]-|ya29\.)",
    )
});

static PRIVATE_KEY_BLOCK: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(
        // ssh.com writes four dashes and a space.
        r"(?is)----[- ]BEGIN (?:[A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?)[- ]----[\s\S]*?(?:----[- ]END (?:[A-Z0-9 ]*PRIVATE KEY(?: BLOCK)?)[- ]----|$)",
    )
});

static PUTTY_PRIVATE_KEY: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"(?is)PuTTY-User-Key-File-[123]:(.*?)(?:Private-MAC:[^\r\n]*|\z)"));

static BEARER_SECRET: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(
        r"(?i)Bearer\s+(?:\*{1,2}|_{1,2}|~~)?[A-Za-z0-9._~+/=-]+(?:\|[A-Za-z0-9._~+/=-]+)*(?:\*{1,2}|_{1,2}|~~)?",
    )
});

static BASIC_SECRET: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"(?i)Basic\s+(?:\*{1,2}|_{1,2}|~~)?[A-Za-z0-9+/=]+(?:\*{1,2}|_{1,2}|~~)?"));

static COMPLETE_ASSIGNED_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    let field = sensitive_field_pattern();
    compile_regex(&format!(
        r#"(?i)((?:\*{{1,2}}|_{{1,2}}|~~)?["'`]?(?:{field})["'`]?(?:\*{{1,2}}|_{{1,2}}|~~)?\s*(?::=|[:=])\s*)"#
    ))
});

static CONNECTION_STRING_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    let ns = format!(r"(?:[a-z0-9]{{1,32}}{KEY_SEPARATOR}){{0,8}}");
    let opt = OPTIONAL_KEY_SEPARATOR;
    compile_regex(&format!(
        r#"(?i)((?:\*{{1,2}}|_{{1,2}}|~~)?["'`]?(?:{ns})(?:connection{opt}string|database{opt}url|db{opt}url)["'`]?(?:\*{{1,2}}|_{{1,2}}|~~)?\s*[:=]\s*)"#
    ))
});

static PUBLIC_TOKEN_PREFIX: LazyLock<Regex> = LazyLock::new(|| {
    let opt = OPTIONAL_KEY_SEPARATOR;
    compile_regex(&format!(r#"(?i)^(?:\*{{1,2}}|_{{1,2}}|~~)?["'`]?public{opt}token["'`]?\s*[:=]"#))
});

static EXACT_REDACTED_PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"^\[REDACTED(?: [A-Z -]+)?\]$"));

static JSON_PROPERTY_PREFIX: LazyLock<Regex> = LazyLock::new(|| compile_regex(r#"^"[^"\r\n]+"[ \t]*:[ \t]*$"#));

static REDACTED_BRACKET_TRAIL: LazyLock<Regex> =
    LazyLock::new(|| compile_regex(r"(\[REDACTED(?: CREDENTIAL| ABSOLUTE PATH)?\])\]+"));

static ENV_REF_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(
        r"^(?:(?:process|import\.meta)\.env(?:\.[A-Za-z_][A-Za-z0-9_]*|\[[^\]\r\n]+\])|Deno\.env\.get\([^)\r\n]+\)|os\.environ(?:\[[^\]\r\n]+\]|\.[A-Za-z_][A-Za-z0-9_]*)|getenv\([^)\r\n]+\))$",
    )
});

static SESSION_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    let opt = OPTIONAL_KEY_SEPARATOR;
    compile_regex(&format!(r#"(?i)(?:^|[^A-Za-z0-9_-])["'`]?(?:session|session{opt}id)["'`]?\s*[:=]"#))
});

static SESSION_CALL_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(r#"^(?:await\s+)?(?:new\s+)?[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*\([^"'`\r\n]*\)$"#)
});
static SESSION_MEMBER_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(r"^[A-Za-z_$][A-Za-z0-9_$]*(?:(?:\??\.)[A-Za-z_$][A-Za-z0-9_$]*|\[[A-Za-z_$][A-Za-z0-9_$]*\])+$")
});
static SESSION_IDENT_RE: LazyLock<Regex> = LazyLock::new(|| {
    compile_regex(r"(?i)^(?:active|current|new|next|previous|stored|user)[A-Za-z0-9_$]*Session(?:Id)?$")
});
static SESSION_BRACE_RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r#"^\{[^"'`\r\n]*\}$"#));
static ROLE_BASED_RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"(?i)^role(?:[- ]based)?$"));
static SAFE_JSON_KEY_RE: LazyLock<Regex> = LazyLock::new(|| compile_regex(r"^[A-Za-z0-9_.-]{1,64}$"));

fn inside_word(s: &str, pos: usize) -> bool {
    !starts_word(s.as_bytes(), pos)
}

fn inside_name(s: &str, pos: usize) -> bool {
    inside_word(s, pos) || (pos > 0 && matches!(s.as_bytes()[pos - 1], b'_' | b'-'))
}

fn next_char_boundary(s: &str, pos: usize) -> usize {
    match s[pos..].chars().next() {
        Some(ch) => pos + ch.len_utf8(),
        None => s.len(),
    }
}

fn replace_with_boundary(
    input: &str,
    re: &Regex,
    check_left: fn(&str, usize) -> bool,
    check_right: Option<fn(&str, usize) -> bool>,
    mut replacement: impl FnMut(&regex::Captures<'_>) -> String,
) -> String {
    let mut out = String::with_capacity(input.len());
    let mut cursor = 0usize;
    let mut search = 0usize;
    let mut changed = false;
    while search < input.len() {
        let Some(caps) = re.captures_at(input, search) else {
            break;
        };
        let Some(m) = caps.get(0) else {
            break;
        };
        if check_left(input, m.start()) || check_right.is_some_and(|cr| cr(input, m.end())) {
            search = next_char_boundary(input, m.start());
            continue;
        }
        out.push_str(&input[cursor..m.start()]);
        out.push_str(&replacement(&caps));
        cursor = m.end();
        search = m.end().max(next_char_boundary(input, m.start()));
        changed = true;
    }
    if !changed {
        return input.to_owned();
    }
    out.push_str(&input[cursor..]);
    out
}

/// Finds the next `name:` or `name =` that owns a credential, from an offset.
pub(crate) type FindPrefix = fn(&str, usize) -> Option<std::ops::Range<usize>>;

/// The names of `SENSITIVE_FIELD`.
fn listed_prefix(value: &str, mut search: usize) -> Option<std::ops::Range<usize>> {
    loop {
        let prefix = COMPLETE_ASSIGNED_PREFIX.find_at(value, search)?;
        let name = prefix.as_str().trim_end_matches(|ch: char| !ch.is_ascii_alphanumeric());
        // `token => token.id` is a function, `'token' => 'x'` a value.
        let arrow = value[prefix.end()..].strip_prefix('>').filter(|_| prefix.as_str().ends_with('='));
        let function = arrow.is_some_and(|value| {
            !prefix.as_str().contains(['"', '\'']) && !value.trim_start().starts_with(['"', '\''])
        });
        if !function
            && !inside_name(value, prefix.start())
            && !PUBLIC_TOKEN_PREFIX.is_match(prefix.as_str())
            && !names_ordinary_value(value, prefix.start() + name.len(), prefix.end())
        {
            return Some(prefix.range());
        }
        search = next_char_boundary(value, prefix.start());
    }
}

/// The names that only their words give away (`botToken`, `SECRET_KEY_BASE`).
fn named_prefix(value: &str, mut search: usize) -> Option<std::ops::Range<usize>> {
    loop {
        let found = next_credential_assignment(value, search)?;
        let quoted = found.name.start > search && value.as_bytes()[found.name.start - 1] == b'"';
        let prefix = found.name.start - usize::from(quoted)..found.value;
        // Main masks the values of its own names once more, and reads only a saved text that it would not
        // change. It leaves the masks behind the other names alone.
        if !PUBLIC_TOKEN_PREFIX.is_match(&value[prefix.clone()]) && !is_masked_line(&value[found.value..]) {
            return Some(prefix);
        }
        search = found.value;
    }
}

fn connection_string_prefix(value: &str, mut search: usize) -> Option<std::ops::Range<usize>> {
    loop {
        let prefix = CONNECTION_STRING_PREFIX.find_at(value, search)?;
        if !inside_word(value, prefix.start()) {
            return Some(prefix.range());
        }
        search = next_char_boundary(value, prefix.start());
    }
}

fn line_end(value: &str, from: usize) -> usize {
    value[from..].find(['\r', '\n']).map_or(value.len(), |at| from + at)
}

/// The column of the first name or text on the line of `at`, behind blanks and a list's dashes.
fn name_column(value: &str, at: usize) -> usize {
    let line = &value[value[..at].rfind('\n').map_or(0, |end| end + 1)..at];
    line.len() - line.trim_start_matches([' ', '\t', '-', '+']).len()
}

/// Whether only `|` or `>` stands behind the name on its line. A table on the next lines starts with `|` too.
fn opens_block_scalar(value: &str, prefix: Range<usize>) -> bool {
    let start = skip_marks(value, prefix.end, true);
    let Some(rest) = value[start..].strip_prefix(['>', '|']) else { return false };
    let rest = rest.trim_start_matches(|ch: char| matches!(ch, '-' | '+') || ch.is_ascii_digit());
    let behind = rest.trim_start_matches([' ', '\t']);
    let ends = behind.is_empty() || behind.starts_with(['\r', '\n', '#']);
    ends && !value[prefix.start..start].contains(['\r', '\n'])
}

/// Redact YAML block-scalar assigned secrets (`secret: |\n  line1\n  line2`).
fn redact_block_scalars(value: &str, find: FindPrefix, placeholder: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let (mut cursor, mut search) = (0usize, 0usize);
    while let Some(prefix) = find(value, search) {
        search = prefix.end;
        let colon = value[prefix.clone()].trim_end().ends_with(':');
        // `password: !!str |`
        if !colon || !opens_block_scalar(value, prefix.clone()) {
            continue;
        }
        let column = name_column(value, prefix.start);
        // In a diff every line has a sign in front.
        let header = &value[value[..prefix.start].rfind(['\n', '\r']).map_or(0, |at| at + 1)..prefix.start];
        let signed = header.starts_with('+') || header.starts_with("-  ");
        // Must have at least one indented (or blank) continuation line after header.
        let mut pos = line_end(value, prefix.end);
        search = pos;
        let mut text_end = None;
        while pos < value.len() {
            let line_start = pos + if value[pos..].starts_with("\r\n") { 2 } else { 1 };
            if value.as_bytes()[pos] != b'\n' && line_start == pos + 1 {
                break;
            }
            let end = line_end(value, line_start);
            let line = &value[line_start..end];
            let sign = usize::from(signed && line.starts_with(['+', '-']));
            let indent = line.len() - line[sign..].trim_start_matches([' ', '\t']).len();
            let indent = if indent == sign { 0 } else { indent };
            // The settings next to the name have its indent: they are not a part of the block.
            let beside = indent <= column && (text_end.is_some() || starts_setting(value, line_start + indent));
            if indent < line.len() && (indent == 0 || beside) {
                break;
            }
            pos = end;
            if indent < line.len() {
                text_end = Some(end);
            }
        }
        // A name without a block behind it hides nothing, and the line behind it is not its value.
        if let Some(pos) = text_end {
            out.push_str(&value[cursor..prefix.end]);
            out.push_str(placeholder);
            cursor = pos;
            search = pos;
        }
    }
    out.push_str(&value[cursor..]);
    out
}

/// Redact only credentials that span lines (YAML block scalars, private-key blocks).
pub fn redact_multiline_credential_blocks(value: &str) -> String {
    mask_multiline_credential_blocks(value, listed_prefix, "[REDACTED]", "[REDACTED PRIVATE KEY]")
}

/// [`redact_multiline_credential_blocks`] with the caller's own list of names and own words.
pub(crate) fn mask_multiline_credential_blocks(
    value: &str,
    listed: FindPrefix,
    placeholder: &str,
    key: &str,
) -> String {
    let mut sanitized = value.to_owned();
    if BLOCK_SCALAR_HINT.is_match(value) {
        for find in [listed, named_prefix] {
            sanitized = redact_block_scalars(&sanitized, find, placeholder);
        }
    }
    redact_key_blocks(&sanitized, key)
}

fn redact_key_blocks(value: &str, key: &str) -> String {
    if !STANDALONE_CREDENTIAL_HINT.is_match(value) {
        return value.to_owned();
    }
    let value = PRIVATE_KEY_BLOCK.replace_all(value, regex::NoExpand(key));
    let replace = |found: &regex::Captures<'_>| {
        if is_putty_sentence(&found[1]) { found[0].to_owned() } else { key.to_owned() }
    };
    PUTTY_PRIVATE_KEY.replace_all(&value, replace).into_owned()
}

/// Whether what follows `PuTTY-User-Key-File-3:` is a message about the format (`is not supported`): a key
/// has one word there, its algorithm (`ssh-ed25519`).
pub(crate) fn is_putty_sentence(after: &str) -> bool {
    let line = after.split(['\r', '\n', '\\']).next().unwrap_or_default();
    let mut words = line.split_whitespace();
    words.next().is_some_and(|first| !first.contains('-')) && words.next().is_some()
}

fn json_value_has_only_redacted_strings(root: &Value) -> bool {
    fn walk(value: &Value, depth: usize, has_placeholder: &mut bool) -> bool {
        if depth > 64 {
            return false;
        }
        match value {
            Value::Null | Value::Bool(_) => true,
            Value::Number(n) => is_safe_integer(*n) && n.abs() < 1000.0,
            Value::String(s) => {
                if !EXACT_REDACTED_PLACEHOLDER.is_match(s.as_str()) {
                    return false;
                }
                *has_placeholder = true;
                true
            }
            Value::Array(arr) => arr.iter().all(|item| walk(item, depth + 1, has_placeholder)),
            Value::Object(obj) => {
                for (key, child) in obj.iter() {
                    if !SAFE_JSON_KEY_RE.is_match(key)
                        || STANDALONE_CREDENTIAL_HINT.is_match(key)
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
    JSON_PROPERTY_PREFIX.is_match(prefix.trim_start())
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

fn credential_assignment_is_reference(prefix: &str, raw_value: &str) -> bool {
    let trimmed = raw_value.trim().trim_end_matches([';', ',', '}', ']']).trim();
    if ENV_REF_RE.is_match(trimmed) {
        return true;
    }
    if SESSION_PREFIX_RE.is_match(prefix)
        && ((SESSION_CALL_RE.is_match(trimmed) && !trimmed.split_once('(').is_some_and(|(_, call)| mixes_digits(call)))
            || (SESSION_MEMBER_RE.is_match(trimmed) && !trimmed.split('.').any(is_opaque_word))
            || SESSION_IDENT_RE.is_match(trimmed)
            || SESSION_BRACE_RE.is_match(trimmed))
    {
        return true;
    }
    prefix.to_ascii_lowercase().contains("authorization") && ROLE_BASED_RE.is_match(trimmed)
}

/// The most lines of one quoted value. A quote that closes later belongs to other text.
const MAX_VALUE_LINES: usize = 20;

/// Whether letters and digits alternate as in no name that a person wrote: `q7Zp0xW3`.
fn is_opaque_word(word: &str) -> bool {
    word.as_bytes().windows(2).filter(|pair| pair[0].is_ascii_digit() && pair[1].is_ascii_alphabetic()).count() >= 2
}

fn redact_assigned_secret_lines(value: &str, find: FindPrefix, allow_reference: bool) -> String {
    let (mut cursor, mut search) = (0usize, 0usize);
    let mut out = String::with_capacity(value.len());
    let values = ValueReader::default();
    while let Some(range) = find(value, search) {
        let prefix = &value[range.clone()];
        let value_start = range.end;
        search = value_start;
        if value_start >= value.len() || matches!(value.as_bytes()[value_start], b'\r' | b'\n') {
            continue;
        }
        // `DB_PASSWORD=` and `credentials:` with another setting on the next line have no value.
        let on_next_line = prefix.contains(['\r', '\n']);
        if on_next_line && starts_setting(value, value_start) {
            continue;
        }
        if is_json_property_prefix(prefix)
            && let Some(safe_end) = redacted_json_value_end(value, value_start)
        {
            search = safe_end;
            continue;
        }
        let name = prefix.trim_end_matches(|ch: char| !ch.is_ascii_alphanumeric());
        let name = range.start..range.start + name.len();
        // Source code and sentences have no value.
        if allow_reference && values.start(value, &name, value_start).is_none() {
            continue;
        }
        let mut end = line_end(value, value_start);
        if allow_reference && credential_assignment_is_reference(prefix, &value[value_start..end]) {
            continue;
        }
        // A string or a list may go on in the next lines.
        let whole = if on_next_line { list_lines_end(value, value_start) } else { None };
        let whole = whole.or_else(|| values.string_end(value, value_start));
        if let Some(whole) = whole.filter(|whole| *whole > end && value[end..*whole].lines().count() <= MAX_VALUE_LINES)
        {
            end = whole;
        }
        out.push_str(&value[cursor..value_start]);
        out.push_str("[REDACTED]");
        cursor = end;
        search = end;
    }
    out.push_str(&value[cursor..]);
    out
}

/// `stripRedactedJsonAssignmentsForPrefix`: drop the JSON assignments (key and value) that are
/// already redacted, before a policy checks the text that is left.
pub fn strip_redacted_json_assignments(value: &str) -> String {
    let mut out = value.to_owned();
    for find in [listed_prefix as FindPrefix, named_prefix] {
        let value = std::mem::take(&mut out);
        let (mut cursor, mut search) = (0usize, 0usize);
        while let Some(prefix) = find(&value, search) {
            search = prefix.end;
            if is_json_property_prefix(&value[prefix.clone()])
                && let Some(end) = redacted_json_value_end(&value, prefix.end)
            {
                out.push_str(&value[cursor..prefix.start]);
                cursor = end;
                search = end;
            }
        }
        out.push_str(&value[cursor..]);
    }
    out
}

/// Redact credential patterns from `value` (assigned secrets, PEM/PuTTY blocks, Bearer/Basic,
/// credential URIs, and bare credential tokens).
pub fn sanitize_credential_text(value: &str) -> String {
    let mut sanitized = mask_credential_blocks(value, "[REDACTED]");
    if ["=", ":", "：", "＝"].iter().any(|separator| value.contains(separator))
        && ASSIGNMENT_SECRET_HINT.is_match(value)
    {
        sanitized = redact_assigned_secret_lines(&sanitized, connection_string_prefix, false);
        for find in [listed_prefix as FindPrefix, named_prefix] {
            if BLOCK_SCALAR_HINT.is_match(&sanitized) {
                sanitized = redact_block_scalars(&sanitized, find, "[REDACTED]");
            }
            sanitized = redact_assigned_secret_lines(&sanitized, find, true);
        }
    }
    sanitized = mask_credential_pairs(&mask_flag_values(&sanitized, "[REDACTED]"), "[REDACTED]", false);
    if STANDALONE_CREDENTIAL_HINT.is_match(value) {
        sanitized = redact_key_blocks(&sanitized, "[REDACTED PRIVATE KEY]");
        sanitized =
            replace_with_boundary(&sanitized, &BEARER_SECRET, inside_word, None, |_| "Bearer [REDACTED]".to_owned());
        sanitized =
            replace_with_boundary(&sanitized, &BASIC_SECRET, inside_word, None, |_| "Basic [REDACTED]".to_owned());
        sanitized = mask_signed_url_query(&mask_url_userinfo(&sanitized, "[REDACTED]"), "[REDACTED]");
        sanitized = redact_google_tokens(&sanitized, "[REDACTED CREDENTIAL]");
    }
    let bare = redact_bare_credential_tokens(&sanitized, "[REDACTED CREDENTIAL]");
    REDACTED_BRACKET_TRAIL.replace_all(&bare, "$1").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_redaction_regexes_compile() {
        let all: [&LazyLock<Regex>; 19] = [
            &ASSIGNMENT_SECRET_HINT,
            &BLOCK_SCALAR_HINT,
            &STANDALONE_CREDENTIAL_HINT,
            &PRIVATE_KEY_BLOCK,
            &PUTTY_PRIVATE_KEY,
            &BEARER_SECRET,
            &BASIC_SECRET,
            &COMPLETE_ASSIGNED_PREFIX,
            &CONNECTION_STRING_PREFIX,
            &PUBLIC_TOKEN_PREFIX,
            &EXACT_REDACTED_PLACEHOLDER,
            &JSON_PROPERTY_PREFIX,
            &REDACTED_BRACKET_TRAIL,
            &ENV_REF_RE,
            &SESSION_PREFIX_RE,
            &SESSION_CALL_RE,
            &SESSION_MEMBER_RE,
            &SESSION_IDENT_RE,
            &SESSION_BRACE_RE,
        ];
        for re in all {
            assert!(!LazyLock::force(re).as_str().is_empty());
        }
        assert!(!LazyLock::force(&ROLE_BASED_RE).as_str().is_empty());
        assert!(!LazyLock::force(&SAFE_JSON_KEY_RE).as_str().is_empty());
    }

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
