//! The floor of every redactor: main's own rules, ported literally (commit `f50cd3847e` of main).
//!
//! What main hides is hidden here too, whatever other rules think of it: a condition that is not in main's
//! source does not belong into this file (DECISIONS items 187 and 195). The rules of this app stand in
//! [`crate::credential::extra`] and can only hide more.
//!
//! | Surface | Main |
//! |---|---|
//! | diagnostics, text for a model, a record of stderr | `redactText`, `main/shared/redaction.ts` |
//! | a line of a command's output | `redactCommandOutputLine`, `main/shared/command-output-redaction.ts` |
//! | helper text | `sanitizeCredentialText`, `renderer/shared/subagent-safe-text.ts` |
//!
//! Main's patterns use lookarounds, and some are quadratic on hostile text. Here the names and separators
//! are found by a `regex`, which is linear, and the rest is read by hand with the same result. The golden
//! test at the end holds what main's functions return.

use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

use crate::credential::marks::{Edit, Tracked};
use crate::credential_text::redacted_json_value_end;
use crate::js::is_js_whitespace;
use crate::redaction::{RedactOptions, SecretForms, bare_token_end, google_oauth_end};

/// JavaScript's `\s`, as class members. Patterns here write it as `\s`.
const JS_WHITESPACE: &str = r"\t-\r \u{a0}\u{1680}\u{2000}-\u{200a}\u{2028}\u{2029}\u{202f}\u{205f}\u{3000}\u{feff}";

/// A pattern of main: every `\s` is JavaScript's.
pub(crate) fn js_regex(pattern: &str) -> Regex {
    let mut source = String::with_capacity(pattern.len());
    let mut class = false;
    let mut chars = pattern.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' if chars.peek() == Some(&'s') => {
                chars.next();
                source.push_str(&if class { JS_WHITESPACE.to_owned() } else { format!("[{JS_WHITESPACE}]") });
            }
            '\\' => {
                source.push(ch);
                source.extend(chars.next());
            }
            _ => {
                class = if class { ch != ']' } else { ch == '[' };
                source.push(ch);
            }
        }
    }
    match Regex::new(&source) {
        Ok(pattern) => pattern,
        Err(error) => panic!("a constant pattern is wrong: {error}"),
    }
}

/// The names of `KEYED_CREDENTIAL_ASSIGNMENT`.
const KEYED_NAMES: &str = concat!(
    r"access[._ -]?token|api[._ -]?key|authorization",
    r"|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)",
    r"|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url",
    r"|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?token|pwd",
    r"|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?|session[._ -]?id|set[._ -]?cookie|signing[._ -]?key",
    r"|token",
);
/// The names of `ENV_OR_KEYED_SECRET_ASSIGNMENT`.
const COMMAND_NAMES: &str = concat!(
    r"access[._ -]?token|api[._ -]?key|auth(?:orization)?[._ -]?token|authorization",
    r"|aws[._ -]?(?:access[._ -]?key[._ -]?id|secret[._ -]?access[._ -]?key|session[._ -]?token)",
    r"|client[._ -]?secret|connection[._ -]?string|cookie|credential(?:s)?|database[._ -]?url|db[._ -]?url",
    r"|encryption[._ -]?key|github[._ -]?token|id[._ -]?token|passwd|password|private[._ -]?key",
    r"|private[._ -]?token|pwd|refresh[._ -]?token|secret(?:[._ -]?(?:key|token))?",
    r"|session[._ -]?(?:id|key|secret|token)|set[._ -]?cookie|signing[._ -]?key|token",
);
/// `KEY_SEPARATOR` and `SENSITIVE_NAMESPACE_PREFIX`.
const SEPARATOR: &str = r"(?:[.\t\p{Z}\p{Pd}\p{Pc}\u{00b7}\u{2022}\u{2219}]{1,4})";
const NAMESPACE: &str = r"(?:[a-z0-9]{1,32}SEP){0,8}";
/// The fields of `SENSITIVE_FIELD`; `SEP?` stands for `OPTIONAL_KEY_SEPARATOR`.
const HELPER_NAMES: &str = concat!(
    r"authSEP?token|accessSEP?token|apiSEP?key|authorization|auth(?:orization)?SEP?token",
    r"|awsSEP?(?:accessSEP?keySEP?id|secretSEP?accessSEP?key|sessionSEP?token)|clientSEP?secret",
    r"|connectionSEP?string|cookie|credential(?:s)?|databaseSEP?url|dbSEP?url|encryptionSEP?key|githubSEP?token",
    r"|idSEP?token|passwd|password|privateSEP?token|pwd|refreshSEP?token|secret|secretSEP?(?:key|token)|session",
    r"|sessionSEP?id|setSEP?cookie|signingSEP?key|token",
);
const HELPER_ADDRESSES: &str = r"connectionSEP?string|databaseSEP?url|dbSEP?url";
/// Emphasis marks around a name.
const EMPHASIS: &str = r"(?:\*{1,2}|_{1,2}|~~)?";

struct Patterns {
    private_key: Regex,
    unterminated_private_key: Regex,
    keyed: Regex,
    scheme_value: Regex,
    url_secret_query: Regex,
    command_keyed: Regex,
    command_scheme: Regex,
    helper_hint: Regex,
    helper_standalone_hint: Regex,
    helper_assigned: Regex,
    helper_name: Regex,
    helper_masked: Regex,
    helper_public: Regex,
    helper_block: Regex,
    helper_address: Regex,
    helper_private_key: Regex,
    putty_key: Regex,
    helper_bearer: Regex,
    helper_basic: Regex,
    bracket_trail: Regex,
    call_head: Regex,
    member: Regex,
    own_session: Regex,
    session_name: Regex,
}

fn patterns() -> &'static Patterns {
    static PATTERNS: LazyLock<Patterns> = LazyLock::new(|| {
        let helper = |names: &str, separator: &str| {
            let pattern =
                format!(r#"(?i)({EMPHASIS}["'`]?)((?:{NAMESPACE}(?:{names}))["'`]?{EMPHASIS}\s*{separator}\s*)"#);
            js_regex(&pattern.replace("SEP", SEPARATOR))
        };
        Patterns {
            private_key: js_regex(
                r"(?i)-----BEGIN (?:[^-\n]+ )?PRIVATE KEY-----(?s:.*?)-----END (?:[^-\n]+ )?PRIVATE KEY-----",
            ),
            unterminated_private_key: js_regex(r"(?i)-----BEGIN (?:[^-\n]+ )?PRIVATE KEY-----(?s:.*)\z"),
            keyed: js_regex(&format!(r#"(?i)(?:{KEYED_NAMES})\s*(?:["']?\s*:\s*|=\s*)"#)),
            scheme_value: js_regex(r"(?i)(Basic|Bearer)(\s*[:=]?\s+)([A-Za-z0-9._~+/=-]{4,})"),
            url_secret_query: js_regex(concat!(
                r"(?i)([?&](?:access_token|auth|client_id|code|code_challenge|code_verifier|key|password",
                r#"|private_token|signature|state|token)=)([^&\s"'<>]+)"#,
            )),
            command_keyed: js_regex(&format!(r#"(?i)(?:{COMMAND_NAMES})["']?[ \t]*[:=][ \t]*"#)),
            command_scheme: js_regex(r"(?i)(Bearer|Basic)([ \t]+)([A-Za-z0-9._~+/=-]{8,})"),
            helper_hint: js_regex(concat!(
                r"(?i)auth|access|api|authorization|aws|client|connection|cookie|credential|database|db|encryption",
                r"|github|passwd|password|private|pwd|refresh|secret|session|signing|token",
            )),
            helper_standalone_hint: js_regex(concat!(
                r"(?i)-----BEGIN|PuTTY-User-Key-File|Bearer\s|Basic\s|://|(?:AKIA|AIza|SG\.|eyJ|gh[pousr]_",
                r"|github_pat_|glpat-|hf_|npm_|pypi-|sk-|(?:sk|rk)_(?:live|test)_|xox[baprs]-|ya29\.)",
            )),
            helper_assigned: helper(HELPER_NAMES, "[:=]"),
            helper_name: js_regex(&format!("(?i)^{NAMESPACE}(?:{HELPER_NAMES})$").replace("SEP", SEPARATOR)),
            helper_masked: js_regex(
                &format!(
                    r"(?i)(?:{NAMESPACE}(?:{HELPER_NAMES})|[A-Z][A-Z0-9_]{{0,63}})\s*[:=]\s*\[?REDACTED(?: [A-Z-]+)*\]?"
                )
                .replace("SEP", SEPARATOR),
            ),
            helper_public: js_regex(&format!(r#"(?i)^public(?:{SEPARATOR})?token["'`]?\s*[:=]"#)),
            helper_block: helper(HELPER_NAMES, ":"),
            helper_address: helper(HELPER_ADDRESSES, "[:=]"),
            helper_private_key: js_regex(concat!(
                r"(?i)-----BEGIN (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY|SSH2 ENCRYPTED PRIVATE KEY",
                r"|PGP PRIVATE KEY BLOCK)-----(?s:.*?)(?:-----END (?:[A-Z0-9 ]*PRIVATE KEY|OPENSSH PRIVATE KEY",
                r"|SSH2 ENCRYPTED PRIVATE KEY|PGP PRIVATE KEY BLOCK)-----|\z)",
            )),
            putty_key: js_regex(r"(?i)PuTTY-User-Key-File-[123]:(?s:.*)\z"),
            helper_bearer: js_regex(&format!(r"(?i)(Bearer)(\s+)({EMPHASIS}[A-Za-z0-9._~+/=-]+{EMPHASIS})")),
            helper_basic: js_regex(&format!(r"(?i)(Basic)(\s+)({EMPHASIS}[A-Za-z0-9+/=]+{EMPHASIS})")),
            bracket_trail: js_regex(r"(\[REDACTED(?: CREDENTIAL| ABSOLUTE PATH)?\])(\]+)"),
            call_head: js_regex(r"^(?:await\s+)?(?:new\s+)?[A-Za-z_$][A-Za-z0-9_$]*(?:\.[A-Za-z_$][A-Za-z0-9_$]*)*\("),
            member: js_regex(
                r"^[A-Za-z_$][A-Za-z0-9_$]*(?:(?:\??\.)[A-Za-z_$][A-Za-z0-9_$]*|\[[A-Za-z_$][A-Za-z0-9_$]*\])+",
            ),
            own_session: js_regex(
                r"(?i)^(?:active|current|new|next|previous|stored|user)[A-Za-z0-9_$]*Session(?:Id)?$",
            ),
            session_name: js_regex(&format!(
                r#"(?i)(?:^|[^A-Za-z0-9_-])["'`]?(?:session|session(?:{SEPARATOR})?id)["'`]?\s*[:=]"#
            )),
        }
    });
    &PATTERNS
}

/// A letter or a digit in main's patterns with the flags `iu`, where `ſ` is an `s` and `K` a `k`.
fn is_letter_or_digit(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || matches!(ch, '\u{17f}' | '\u{212a}')
}

/// Whether main's lookbehind lets a match start at `at`: neither a letter, a digit nor one of `marks` is in
/// front of it.
fn starts(text: &str, at: usize, marks: &str) -> bool {
    text[..at].chars().next_back().is_none_or(|before| !is_letter_or_digit(before) && !marks.contains(before))
}

/// The place behind the character at `at`.
fn behind(text: &str, at: usize) -> usize {
    text[at..].chars().next().map_or(at + 1, |ch| at + ch.len_utf8())
}

/// Where the run of characters of a kind ends that starts at `from`.
fn run_end(text: &str, from: usize, is_in: impl Fn(char) -> bool) -> usize {
    text[from..].find(|ch| !is_in(ch)).map_or(text.len(), |end| from + end)
}

fn is_line_break(ch: char) -> bool {
    matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The end of the string at `from`, `"(?:\\.|[^"\\])*"` in main. Not every string may hold a line break.
fn string_end(text: &str, from: usize, over_lines: bool) -> Option<usize> {
    let mut chars = text[from..].char_indices();
    let (_, quote) = chars.next().filter(|(_, ch)| matches!(ch, '"' | '\''))?;
    while let Some((at, ch)) = chars.next() {
        match ch {
            '\\' => {
                chars.next().filter(|(_, escaped)| !is_line_break(*escaped))?;
            }
            '\n' | '\r' if !over_lines => return None,
            ch if ch == quote => return Some(from + at + 1),
            _ => {}
        }
    }
    None
}

/// The end of `(?:(?!&[A-Za-z0-9_.%+-]+=)[^\s,;<>])+` at `from`.
fn keyed_run_end(text: &str, from: usize) -> usize {
    let mut at = from;
    loop {
        at = run_end(text, at, |ch| !is_js_whitespace(ch) && !matches!(ch, ',' | ';' | '<' | '>' | '&'));
        if !text[at..].starts_with('&') {
            return at;
        }
        let name = run_end(text, at + 1, |ch| is_letter_or_digit(ch) || "_.%+-".contains(ch));
        if name > at + 1 && text[name..].starts_with('=') {
            return at;
        }
        at += 1;
    }
}

/// The length of `Basic` or `Bearer` at the start of `text`.
fn scheme_length(text: &str) -> Option<usize> {
    ["Basic", "Bearer"]
        .iter()
        .map(|scheme| scheme.len())
        .zip(["basic", "bearer"])
        .find(|(length, scheme)| text.get(..*length).is_some_and(|head| head.eq_ignore_ascii_case(scheme)))
        .map(|(length, _)| length)
        .or_else(|| text.get(.."Baſic".len()).filter(|head| head.to_lowercase() == "baſic").map(str::len))
}

/// The end of the value of a keyed assignment at `value`.
fn keyed_value_end(text: &str, value: usize) -> Option<usize> {
    if let Some(length) = scheme_length(&text[value..]) {
        let gap = run_end(text, value + length, is_js_whitespace);
        if text[gap..].starts_with([':', '=']) {
            let credential = run_end(text, gap + 1, is_js_whitespace);
            let end = keyed_run_end(text, credential);
            if end > credential {
                return Some(end);
            }
        }
        let end = keyed_run_end(text, gap);
        if end > gap {
            return Some(end);
        }
    }
    string_end(text, value, true).or_else(|| Some(keyed_run_end(text, value)).filter(|end| *end > value))
}

/// `ALREADY_MASKED_VALUE`.
fn is_already_masked(value: &str) -> bool {
    let value = value.strip_prefix(['"', '\'']).unwrap_or(value);
    value.starts_with("***")
        || ["[redacted]", "[withheld]", "[credential redacted]"]
            .iter()
            .any(|mask| value.get(..mask.len()).is_some_and(|head| head.eq_ignore_ascii_case(mask)))
}

fn edits<'a>(text: &str, pattern: &Regex, mask: &'a str) -> Vec<Edit<'a>> {
    pattern.find_iter(text).map(|found| Edit::new(found.range(), mask)).collect()
}

/// The credential behind a scheme, `Bearer x`, replaced by `mask` with one blank in front of it.
fn behind_scheme<'a>(text: &str, scheme: usize, credential: Range<usize>, mask: &'a str) -> Edit<'a> {
    if &text[scheme..credential.start] == " " {
        Edit::new(credential, mask)
    } else {
        Edit::new(scheme..credential.end, format!(" {mask}"))
    }
}

/// Every match of `pattern` that main's lookbehind accepts. As in JavaScript, a refused one is looked for
/// again from its second character on. `edit` returns no edit for a match that stays, and `None` for no match.
fn checked<'a>(
    text: &str,
    pattern: &Regex,
    marks: &str,
    mut edit: impl FnMut(&regex::Captures<'_>, usize) -> Option<(usize, Option<Edit<'a>>)>,
) -> Vec<Edit<'a>> {
    let (mut found_edits, mut search) = (Vec::new(), 0usize);
    while let Some(found) = pattern.captures_at(text, search) {
        let Some(whole) = found.get(0) else { break };
        let accepted = if starts(text, whole.start(), marks) { edit(&found, whole.end()) } else { None };
        search = match accepted {
            Some((end, found_edit)) => {
                found_edits.extend(found_edit);
                end
            }
            None => behind(text, whole.start()),
        };
        if search > text.len() {
            break;
        }
    }
    found_edits
}

/// Every token that starts behind something else than a letter or a digit.
fn tokens<'a>(text: &str, mask: &'a str, mut token_end: impl FnMut(&[u8], usize) -> Option<usize>) -> Vec<Edit<'a>> {
    let bytes = text.as_bytes();
    let (mut found, mut at) = (Vec::new(), 0usize);
    while at < bytes.len() {
        let open = bytes[at].is_ascii_alphanumeric() && (at == 0 || !bytes[at - 1].is_ascii_alphanumeric());
        match open.then(|| token_end(bytes, at)).flatten() {
            Some(end) => {
                found.push(Edit::new(at..end, mask));
                at = end;
            }
            None => at += 1,
        }
    }
    found
}

/// The user and password of every address: `([a-z][a-z0-9+.-]*:\/\/)([^/@\s]+)@`. `inside` says that a
/// scheme may start behind a letter or a digit that is no part of it.
fn userinfo<'a>(text: &str, mask: &'a str, inside: bool) -> Vec<Edit<'a>> {
    let in_scheme = |ch: char| is_letter_or_digit(ch) || matches!(ch, '+' | '.' | '-');
    let (mut found, mut from) = (Vec::new(), 0usize);
    for (colon, _) in text.match_indices("://") {
        if colon < from {
            continue;
        }
        let mut before = None;
        let mut has_start = false;
        for ch in text[from..colon].chars().rev().take_while(|ch| in_scheme(*ch)).chain([' ']) {
            // `ch` stands in front of the letter that was read before it.
            has_start |= before.is_some_and(|start: char| {
                is_letter_or_digit(start) && !start.is_ascii_digit() && (inside || !is_letter_or_digit(ch))
            });
            before = Some(ch);
        }
        let start = colon + 3;
        let end = run_end(text, start, |ch| !is_js_whitespace(ch) && !matches!(ch, '/' | '@'));
        if has_start && end > start && text[end..].starts_with('@') {
            found.push(Edit::new(start..end, mask));
            from = end + 1;
        }
    }
    found
}

/// `redactUrlCredentials`.
pub(crate) fn url_credentials<'a>(tracked: &mut Tracked<'a>, mask: &'a str) {
    let found = userinfo(tracked.text(), mask, true);
    tracked.apply(found);
    let values = patterns().url_secret_query.captures_iter(tracked.text());
    let found = values.filter_map(|found| Some(Edit::new(found.get(2)?.range(), mask))).collect();
    tracked.apply(found);
}

/// `redactText`: `tracked` with everything hidden that main hides in a diagnostic, a record of stderr or a
/// text for a model.
pub(crate) fn redact_text<'a>(
    tracked: &mut Tracked<'a>,
    options: &RedactOptions<'a>,
    registered: Option<&SecretForms>,
) {
    let patterns = patterns();
    let mask = options.placeholder;
    let assigned = options.assignment_placeholder.unwrap_or(mask);
    let authorized = options.authorization_placeholder.unwrap_or(mask);
    for pattern in [&patterns.private_key, &patterns.unterminated_private_key] {
        let found = edits(tracked.text(), pattern, mask);
        tracked.apply(found);
    }
    if let Some(forms) = registered {
        forms.hide(tracked, mask);
    }
    let found = {
        let text = tracked.text();
        checked(text, &patterns.keyed, "_-", |_, value| {
            let end = keyed_value_end(text, value)?;
            if is_already_masked(&text[value..end]) {
                return Some((end, None));
            }
            let scheme = scheme_length(&text[value..end]).filter(|_| options.preserve_auth_scheme);
            // `/^(Basic|Bearer)(\s*[:=]?\s+)/`: a blank stands on one side of the separator.
            let credential = scheme.and_then(|length| {
                let gap = run_end(text, value + length, is_js_whitespace);
                let next = gap + usize::from(text[gap..].starts_with([':', '=']));
                let credential = run_end(text, next, is_js_whitespace);
                (credential > next || gap > value + length).then_some((value + length, credential.min(end)))
            });
            let edit = match credential {
                Some((scheme, credential)) => behind_scheme(text, scheme, credential..end, authorized),
                None => Edit::new(value..end, assigned),
            };
            Some((end, Some(edit)))
        })
    };
    tracked.apply(found);
    let found = {
        let text = tracked.text();
        checked(text, &patterns.scheme_value, "", |found, end| {
            let (scheme, credential) = (found.get(1)?, found.get(3)?);
            let edit = if options.preserve_auth_scheme {
                behind_scheme(text, scheme.end(), credential.range(), authorized)
            } else {
                Edit::new(scheme.start()..end, authorized)
            };
            Some((end, Some(edit)))
        })
    };
    tracked.apply(found);
    let found = tokens(tracked.text(), mask, google_oauth_end);
    tracked.apply(found);
    bare_tokens(tracked, mask);
    if options.redact_urls {
        url_credentials(tracked, options.url_placeholder.unwrap_or(mask));
    }
}

/// `redactBareCredentialTokens`.
pub(crate) fn bare_tokens<'a>(tracked: &mut Tracked<'a>, mask: &'a str) {
    let found = tokens(tracked.text(), mask, bare_token_end());
    tracked.apply(found);
}

/// `redactCommandOutputLine`.
pub(crate) fn redact_command_line<'a>(tracked: &mut Tracked<'a>, mask: &'a str, registered: Option<&SecretForms>) {
    /// The longest prefix of a name, with the `_` or `-` behind it.
    const MAX_PREFIX: usize = 49;
    url_credentials(tracked, "***");
    let found = {
        let text = tracked.text();
        checked(text, &patterns().command_keyed, "?&", |found, value| {
            let name = found.get(0)?.start();
            // `(?<![A-Za-z0-9_?&-])(?:[A-Za-z0-9_-]{0,48}[_-])?` in front of the name.
            let in_name = |ch: &char| is_letter_or_digit(*ch) || matches!(ch, '_' | '-');
            let prefix = text[..name].chars().rev().take(MAX_PREFIX + 1).take_while(in_name);
            let (characters, length) = prefix.fold((0, 0), |(count, length), ch| (count + 1, length + ch.len_utf8()));
            if characters > MAX_PREFIX || !starts(text, name - length, "?&") {
                return None;
            }
            let end = scheme_length(&text[value..])
                .and_then(|length| {
                    let credential = run_end(text, value + length, |ch| matches!(ch, ' ' | '\t'));
                    let end = command_run_end(text, credential);
                    (credential > value + length && end > credential).then_some(end)
                })
                .or_else(|| string_end(text, value, false))
                .or_else(|| Some(command_run_end(text, value)).filter(|end| *end > value))?;
            Some((end, Some(Edit::new(value..end, mask))))
        })
    };
    tracked.apply(found);
    let found = {
        let text = tracked.text();
        checked(text, &patterns().command_scheme, "", |found, end| {
            Some((end, Some(behind_scheme(text, found.get(1)?.end(), found.get(3)?.range(), mask))))
        })
    };
    tracked.apply(found);
    let options = RedactOptions { placeholder: mask, redact_urls: false, ..RedactOptions::default() };
    redact_text(tracked, &options, registered);
}

/// The end of `[^\s,;&\r\n]*`.
fn command_run_end(text: &str, from: usize) -> usize {
    run_end(text, from, |ch| !is_js_whitespace(ch) && !matches!(ch, ',' | ';' | '&'))
}

/// `redactMultilineCredentialBlocks`.
pub(crate) fn redact_multiline_blocks(tracked: &mut Tracked<'_>) {
    let value = tracked.text().to_owned();
    if value.contains(':') && patterns().helper_hint.is_match(&value) {
        block_scalars(tracked);
    }
    if patterns().helper_standalone_hint.is_match(&value) {
        key_blocks(tracked);
    }
}

fn key_blocks(tracked: &mut Tracked<'_>) {
    for pattern in [&patterns().helper_private_key, &patterns().putty_key] {
        let found = edits(tracked.text(), pattern, "[REDACTED PRIVATE KEY]");
        tracked.apply(found);
    }
}

/// `sanitizeCredentialText`.
pub(crate) fn sanitize_credential_text(tracked: &mut Tracked<'_>) {
    let value = tracked.text().to_owned();
    if value.contains(['=', ':']) && patterns().helper_hint.is_match(&value) {
        assigned_lines(tracked, &patterns().helper_address, "", false);
        block_scalars(tracked);
        assigned_lines(tracked, &patterns().helper_assigned, "_-", true);
    }
    if patterns().helper_standalone_hint.is_match(&value) {
        key_blocks(tracked);
        for (pattern, scheme, whole) in [
            (&patterns().helper_bearer, "Bearer", "Bearer [REDACTED]"),
            (&patterns().helper_basic, "Basic", "Basic [REDACTED]"),
        ] {
            let found = {
                let text = tracked.text();
                checked(text, pattern, "", |found, end| {
                    let written = &found[1] == scheme && &found[2] == " ";
                    let edit = if written {
                        Edit::new(found.get(3)?.range(), "[REDACTED]")
                    } else {
                        Edit::new(found.get(0)?.range(), whole)
                    };
                    Some((end, Some(edit)))
                })
            };
            tracked.apply(found);
        }
        let found = userinfo(tracked.text(), "[REDACTED]", false);
        tracked.apply(found);
    }
    bare_tokens(tracked, "[REDACTED CREDENTIAL]");
    let trails = patterns().bracket_trail.captures_iter(tracked.text());
    let found = trails.filter_map(|found| Some(Edit::new(found.get(2)?.range(), ""))).collect();
    tracked.apply(found);
}

/// Whether helper text masks the value of a JSON property of this name.
pub(crate) fn is_helper_name(name: &str) -> bool {
    patterns().helper_name.is_match(name) && !patterns().helper_public.is_match(&format!("{name}:"))
}

/// `RENDERED_REDACTED_ASSIGNMENT`, taken away: a name whose value is a mask.
pub(crate) fn without_masked_assignments(text: &str) -> String {
    let mut tracked = Tracked::new(text);
    let found = checked(text, &patterns().helper_masked, "", |found, end| {
        Some((end, Some(Edit::new(found.get(0)?.range(), ""))))
    });
    tracked.apply(found);
    tracked.text().to_owned()
}

/// `STANDALONE_CREDENTIAL_HINT`.
pub(crate) fn may_hold_token(text: &str) -> bool {
    patterns().helper_standalone_hint.is_match(text)
}

/// The last step of `sanitizeCredentialText`: a mask takes the brackets behind it along.
pub(crate) fn bracket_trails(text: &str) -> String {
    patterns().bracket_trail.replace_all(text, "$1").into_owned()
}

/// Whether `(?!public[sep]token(?=["'`]?\s*[:=]))` refuses the field that starts at `field`.
fn is_public_token(text: &str, field: usize) -> bool {
    patterns().helper_public.is_match(&text[field..text.floor_char_boundary(field + 256)])
}

/// `BLOCK_SCALAR_ASSIGNED_SECRET`.
fn block_scalars(tracked: &mut Tracked<'_>) {
    let found = {
        let text = tracked.text();
        // The end of the line that was read last: many names may stand on it.
        let mut header = 0;
        checked(text, &patterns().helper_block, "_-", |found, value| {
            if is_public_token(text, found.get(2)?.start()) || !text[value..].starts_with(['>', '|']) {
                return None;
            }
            let line_end = |from: usize| run_end(text, from, |ch| !matches!(ch, '\r' | '\n'));
            let break_length = |at: usize| match text.as_bytes().get(at..).unwrap_or_default() {
                [b'\r', b'\n', ..] => Some(2),
                [b'\n', ..] => Some(1),
                _ => None,
            };
            if header <= value {
                header = line_end(value);
            }
            let mut end = header;
            while let Some(length) = break_length(end) {
                let line = end + length;
                let blank = line == text.len() || break_length(line).is_some();
                if !blank && !text[line..].starts_with([' ', '\t']) {
                    break;
                }
                end = line_end(line);
            }
            (end > header).then(|| (end, Some(Edit::new(value..end, "[REDACTED]"))))
        })
    };
    tracked.apply(found);
}

/// `redactAssignedSecretLines`: a value goes to the end of its line.
fn assigned_lines(tracked: &mut Tracked<'_>, pattern: &Regex, marks: &str, allow_reference: bool) {
    let found = {
        let text = tracked.text();
        let mut cursor = 0;
        let mut lines = Lines { text, line: Line::default(), quote: 0, close: 0 };
        checked(text, pattern, marks, |found, value| {
            let whole = found.get(0)?;
            if allow_reference && is_public_token(text, found.get(2)?.start()) {
                return None;
            }
            // Main collects the names first: one inside a value that was masked is passed over.
            if whole.start() < cursor || value >= text.len() || text[value..].starts_with(['\r', '\n']) {
                return Some((value, None));
            }
            let is_property = || {
                let name = whole.as_str().trim_start_matches(is_js_whitespace);
                crate::credential_text::is_json_property_prefix(name)
            };
            if is_property()
                && let Some(end) = redacted_json_value_end(text, value)
            {
                cursor = end;
                return Some((value, None));
            }
            let end = lines.at(value).end;
            if allow_reference && lines.is_reference(whole.as_str(), value) {
                return Some((value, None));
            }
            cursor = end;
            Some((value, Some(Edit::new(value..end, "[REDACTED]"))))
        })
    };
    tracked.apply(found);
}

/// What is known of a line, so that no name on it has to read all of it again.
#[derive(Default, Clone, Copy)]
struct Line {
    end: usize,
    /// Its end without blanks and without `;`, `,`, `}` and `]`.
    trimmed: usize,
}

struct Lines<'t> {
    text: &'t str,
    line: Line,
    /// The next quote and the next `)` behind the place that was asked for last.
    quote: usize,
    close: usize,
}

impl Lines<'_> {
    fn at(&mut self, value: usize) -> Line {
        if value >= self.line.end {
            let end = run_end(self.text, value, |ch| !matches!(ch, '\r' | '\n'));
            let line = self.text[value..end].trim_end_matches(is_js_whitespace);
            let line = line.trim_end_matches([';', ',', '}', ']']).trim_end_matches(is_js_whitespace);
            self.line = Line { end, trimmed: value + line.len() };
        }
        self.line
    }

    /// `credentialAssignmentIsReference`, for a value whose line was read.
    ///
    /// Main asks also for `process.env[X]`, `os.environ[X]` and `{ … }`, and never finds one: it takes the last
    /// bracket away first.
    fn is_reference(&mut self, prefix: &str, value: usize) -> bool {
        let end = self.line.trimmed.max(value);
        let shown = &self.text[value..end];
        let is_name = |name: &str| {
            name.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
                && name.bytes().all(|byte| byte.is_ascii_alphanumeric() || byte == b'_')
        };
        let named = |start: &str| shown.strip_prefix(start).is_some_and(|name| name.len() <= 4096 && is_name(name));
        if ["process.env.", "import.meta.env.", "os.environ."].into_iter().any(named) {
            return true;
        }
        for call in ["Deno.env.get(", "getenv("] {
            if shown.starts_with(call) && shown.ends_with(')') {
                let from = value + call.len();
                if self.close < from {
                    self.close = self.text[from..].find(')').map_or(self.text.len(), |at| from + at);
                }
                return self.close + 1 == end && self.close > from;
            }
        }
        if patterns().session_name.is_match(prefix) {
            let call = || shown.ends_with(')') && patterns().call_head.is_match(shown);
            if call() {
                if self.quote < value {
                    let quote = self.text[value..].find(['"', '\'', '`']);
                    self.quote = quote.map_or(self.text.len(), |at| value + at);
                }
                if self.quote >= end {
                    return true;
                }
            }
            let member = patterns().member.find(shown).is_some_and(|found| found.end() == shown.len());
            if member || patterns().own_session.is_match(shown) {
                return true;
            }
        }
        let role = ["role", "role-based", "role based"].iter().any(|role| shown.eq_ignore_ascii_case(role));
        role && prefix.to_lowercase().contains("authorization")
    }
}
