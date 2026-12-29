//! Main's own filters for helper text, ported literally: `sanitizeSubagentText` and `sanitizeSubagentSnapshotText`
//! (`renderer/shared/subagent-safe-text.ts` at commit `f50cd3847e` of main).
//!
//! They read the original text, before any rule of this app changes it, and are the floor below the rules in
//! [`crate::safe_text`]: what they hide stays hidden, and those rules can only hide more. A condition that is not in
//! main's source does not belong into this file. Main's `redactSecretNamedSameLineValues`, its decoders and the
//! contexts of an assignment are shared with those rules.

use std::collections::HashSet;
use std::ops::Range;
use std::sync::LazyLock;

use aiden_shared::credential_text::{main_credential_text, without_markdown_escapes};
use base64::Engine as _;
use base64::alphabet;
use base64::engine::{GeneralPurpose, GeneralPurposeConfig};
use regex::{Captures, Regex};

use crate::markdown_text::{self, Rendered};
use crate::masking::main_floor::path_of_report;
use crate::masking::unchanged_texts::{Rules, filter_once};
use crate::masking::value_ends::{ValueEnds, indented_value_end};
use crate::safe_text::{
    base64_token_containing, confusable_to_ascii, decode_base32_utf8, decode_hex_utf8, decode_html_entities,
    decode_javascript_escape_layer, decode_percent_layers, is_non_line_control, next_char,
    non_shell_assignment_context, redact_quoted_and_setting_named_values, sanitize_http_url,
    source_code_assignment_context, strip_default_ignorables_and_nfkc, strip_generated_redactions,
    strip_internal_security_markup, ts_block_name_has_secret_hint, ts_is_recovery_phrase,
    ts_two_word_secret_name_start, wrapped_encoding_compacts,
};

/// `ENCODED_TEXT_REDACTION` and `UNSETTLED_TEXT_REDACTION`, `CONTROL_SPLIT_REDACTION`, `MARKDOWN_CONTENT_REDACTION`.
pub(crate) const ENCODED_TEXT_REDACTION: &str = "[REDACTED ENCODED TEXT]";
pub(crate) const CONTROL_SPLIT_REDACTION: &str = "[REDACTED CONTROL-SPLIT TEXT]";
pub(crate) const MARKDOWN_CONTENT_REDACTION: &str = "[REDACTED MARKDOWN CONTENT]";
const ENVIRONMENT_MASK: &str = "[REDACTED ENVIRONMENT VALUE]";
pub(crate) const PATH_MASK: &str = "[REDACTED ABSOLUTE PATH]";

const MAX_SANITIZE_PASSES: usize = 3;
const MAX_ENCODING_DEPTH: usize = 16;
const MAX_ENCODING_STEPS: usize = 2_048;
const MAX_DECODED_CHARACTERS: usize = 128 * 1024;

/// What main shows of a text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Shown {
    /// The text with its credentials replaced.
    Text(String),
    /// The same, and main shows nothing of it: it is too long to look into all that may be an encoding.
    Unread(String),
    /// Nothing but this placeholder.
    Nothing(&'static str),
}

/// What main thinks of a text without the parts that it hides.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Verdict {
    Safe,
    /// Main's limits end the search.
    Unread,
    Unsafe,
}

fn unsafe_if(is_unsafe: bool) -> Verdict {
    if is_unsafe { Verdict::Unsafe } else { Verdict::Safe }
}

/// Which text is filtered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Surface {
    /// `includeEnvironment`: a saved text, which the person sees.
    pub saved: bool,
    /// Main always hides absolute paths. This app keeps them in reports.
    pub hide_paths: bool,
}

fn pattern(source: &str) -> Regex {
    match Regex::new(source) {
        Ok(pattern) => pattern,
        Err(error) => panic!("a constant pattern is wrong: {error}"),
    }
}

/// `value` with the matches of `pattern` replaced that `starts` accepts, by what `render` makes of them. As in
/// JavaScript, a refused one is looked for again from its next character on.
fn replaced(
    value: &str,
    pattern: &Regex,
    starts: impl Fn(&str) -> bool,
    mut render: impl FnMut(&Captures<'_>, Range<usize>) -> Option<(String, usize)>,
) -> String {
    let (mut out, mut copied, mut search) = (String::new(), 0usize, 0usize);
    while search <= value.len()
        && let Some(found) = pattern.captures_at(value, search)
    {
        let Some(whole) = found.get(0).map(|whole| whole.range()) else { break };
        if !starts(&value[..whole.start]) {
            search = next_char(value, whole.start);
            continue;
        }
        search = whole.end.max(whole.start + 1);
        if let Some((text, end)) = render(&found, whole.clone()) {
            out.push_str(&value[copied..whole.start]);
            out.push_str(&text);
            copied = end;
            search = end.max(whole.start + 1);
            while search < value.len() && !value.is_char_boundary(search) {
                search += 1;
            }
        }
    }
    if copied == 0 && out.is_empty() {
        return value.to_owned();
    }
    out.push_str(&value[copied..]);
    out
}

fn behind_word(before: &str, marks: &[char]) -> bool {
    before.ends_with(|ch: char| ch.is_ascii_alphanumeric() || marks.contains(&ch))
}

/// `controlVariants`.
struct Variants {
    compact: String,
    had_controls: bool,
    spaced: String,
}

fn control_variants(value: &str) -> Variants {
    // `normalizeSensitiveSyntax`
    static PERCENT: LazyLock<Regex> = LazyLock::new(|| pattern(r"%([0-9A-Fa-f]{2})"));
    let is_control = |ch: char| {
        ch.is_ascii_control() || (0x7f..=0x9f).contains(&u32::from(ch)) || matches!(ch, '\u{2028}' | '\u{2029}')
    };
    let controls = |text: &str| text.chars().filter(|ch| is_control(*ch)).count();
    let mut text = value.to_owned();
    let mut had_encoded_control = false;
    for _ in 0..64 {
        let Some(next) = decode_html_entities(&text) else { break };
        had_encoded_control |= controls(&next) > controls(&text);
        text = next;
    }
    had_encoded_control |= !separated_percents(&text).is_empty();
    if !text.is_ascii() {
        text = strip_default_ignorables_and_nfkc(&text);
    }
    if text.contains('%') {
        let decoded = PERCENT.replace_all(&text, |found: &Captures<'_>| {
            let decoded = u8::from_str_radix(&found[1], 16).map(char::from).ok();
            let decoded = decoded.filter(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '_' | ':' | '=' | '-'));
            decoded.map_or_else(|| found[0].to_owned(), String::from)
        });
        text = decoded.into_owned();
    }
    if let Some(read) = without_markdown_escapes(&text, false) {
        text = read;
    }
    while text.contains(['*', '`', '_', '~']) {
        let next = strip_internal_security_markup(&text);
        if next == text {
            break;
        }
        text = next;
    }
    let lines = text.replace("\r\n", "\n").replace(['\r', '\u{2028}', '\u{2029}'], "\n");
    let has_controls = lines.contains(is_non_line_control);
    let mut compact = if has_controls { lines.replace(is_non_line_control, "") } else { lines.clone() };
    if had_encoded_control {
        compact = compact.replace('\n', "");
    }
    let spaced = if has_controls { lines.replace(is_non_line_control, " ") } else { lines };
    Variants { compact, had_controls: has_controls || had_encoded_control, spaced }
}

/// The text as main reads it.
pub(crate) fn normalized(value: &str) -> String {
    control_variants(value).spaced
}

/// `WHITESPACE_SEPARATED_PERCENT`.
fn separated_percents(text: &str) -> Vec<&str> {
    static SEPARATED: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?:%[0-9A-Fa-f]{2}[ \t\r\n]+){2,}%[0-9A-Fa-f]{2}"));
    if !text.contains('%') {
        return Vec::new();
    }
    SEPARATED.find_iter(text).map(|found| found.as_str()).collect()
}

/// `SENSITIVE_KEY_SKELETONS`.
pub(crate) const KEY_SKELETONS: &[&str] = &[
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

/// `containsObfuscatedAssignmentKey`.
fn has_obfuscated_key(value: &str) -> bool {
    const MAX_KEY: usize = 64;
    let is_stop = |ch: char| ch.is_whitespace() || matches!(ch, ':' | '=' | ',' | ';' | '{' | '}' | '[' | ']');
    let mut blanks_from = 0usize;
    let mut before = None;
    for (delimiter, ch) in value.char_indices() {
        // Where the blanks in front of a separator start, read once.
        if ch.is_whitespace() {
            if !before.is_some_and(char::is_whitespace) {
                blanks_from = delimiter;
            }
            before = Some(ch);
            continue;
        }
        let end = if before.is_some_and(char::is_whitespace) { blanks_from } else { delimiter };
        before = Some(ch);
        if !matches!(ch, ':' | '=') {
            continue;
        }
        let key: usize =
            value[..end].chars().rev().take(MAX_KEY).take_while(|ch| !is_stop(*ch)).map(char::len_utf8).sum();
        let start = end - key;
        let raw = &value[start..end];
        let cut = value[..start].ends_with(|ch: char| ch.is_alphanumeric() || matches!(ch, '_' | '-'));
        if raw.chars().nth(1).is_none() || cut {
            continue;
        }
        let raw = strip_nfkc(raw);
        let quoted =
            raw.len() >= 3 && ['"', '\'', '`'].iter().any(|quote| raw.starts_with(*quote) && raw.ends_with(*quote));
        let key = if quoted { &raw[1..raw.len() - 1] } else { raw.as_str() };
        let (mut skeleton, mut unknown) = (String::with_capacity(key.len()), false);
        for ch in key.chars() {
            if matches!(ch, '_' | '-') || is_combining_mark(ch) {
                continue;
            }
            match confusable_to_ascii(ch) {
                Some(ascii) => skeleton.push(ascii.to_ascii_lowercase()),
                None if ch.is_ascii_alphanumeric() => skeleton.push(ch.to_ascii_lowercase()),
                None => unknown = true,
            }
        }
        let hides =
            if unknown { KEY_SKELETONS.contains(&skeleton.as_str()) } else { !key.is_ascii() && !skeleton.is_empty() };
        if hides {
            return true;
        }
    }
    false
}

fn strip_nfkc(value: &str) -> String {
    if value.is_ascii() { value.to_owned() } else { strip_default_ignorables_and_nfkc(value) }
}

fn is_combining_mark(ch: char) -> bool {
    static MARK: LazyLock<Regex> = LazyLock::new(|| pattern(r"^\p{M}$"));
    !ch.is_ascii() && MARK.is_match(ch.encode_utf8(&mut [0; 4]))
}

/// `redactAbsolutePaths`.
fn hide_absolute_paths(value: &str, hide: bool) -> String {
    if !value.contains(['/', '\\']) {
        return value.to_owned();
    }
    static FILE_URL: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?i)\bfile://[^\r\n)\]}"'`<>;,]+"#));
    static QUOTED: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        ['"', '\'', '`'].map(|quote| {
            pattern(&format!(r#"{quote}(?:/[^"'`\r\n/]|[A-Za-z]:\\[^"'`\r\n]|\\\\[^"'`\r\n])[^"'`\r\n]*{quote}"#))
        })
    });
    static PATHS: LazyLock<[Regex; 6]> = LazyLock::new(|| {
        let rest = r#"[^\r\n)\]}"'`<>;,]"#;
        [
            pattern(&format!(r"(?m)(^|[^\p{{L}}\p{{N}}/])/[^/\r\n)\]}}\x22'`<>;,]{rest}*")),
            pattern(r#"(?m)(^|[^\p{L}\p{N}/])/($|[\s)\]}"'`<>;,])"#),
            pattern(&format!(r"(?m)(^|[^\p{{L}}\p{{N}}])\\\\{rest}+")),
            pattern(&format!(r"(?m)(^|[^\p{{L}}\p{{N}}/:])//{rest}+")),
            pattern(&format!(r"(?m)(^|[^\p{{L}}\p{{N}}])[A-Za-z]:[\\/]{rest}+")),
            pattern(r#"(?m)(^|[^\p{L}\p{N}])[A-Za-z]:[\\/]($|[\s)\]}"'`<>;,])"#),
        ]
    });
    let shown = |path: &str| if hide { PATH_MASK.to_owned() } else { path_of_report(path) };
    let mut text = FILE_URL.replace_all(value, |found: &Captures<'_>| shown(&found[0])).into_owned();
    for (quoted, quote) in QUOTED.iter().zip(['"', '\'', '`']) {
        text = quoted
            .replace_all(&text, |found: &Captures<'_>| {
                format!("{quote}{}{quote}", shown(&found[0][1..found[0].len() - 1]))
            })
            .into_owned();
    }
    for path in PATHS.iter() {
        // A match may take the character that the next one needs in front of it: main looks ahead. Go twice.
        for _ in 0..if path.captures_len() > 2 { 2 } else { 1 } {
            text = path
                .replace_all(&text, |found: &Captures<'_>| {
                    let whole = &found[0];
                    let next = found.get(2).map_or("", |next| next.as_str());
                    format!("{}{}{next}", &found[1], shown(&whole[found[1].len()..whole.len() - next.len()]))
                })
                .into_owned();
        }
    }
    text
}

/// `sanitizePaths`.
fn sanitize_paths(value: &str, hide: bool) -> String {
    static PRESERVED: LazyLock<[Regex; 6]> = LazyLock::new(|| {
        let route = r"/(?:_next|api|app|assets|docs|login|logout|settings|users)(?:/[A-Za-z0-9._~!$&'()*+,:=@%-]+)*";
        [
            pattern(r"(?i)\b(?:pattern|regex|regexp)\s+/(?:\\.|[^/\\\r\n])+/[dgimsuvy]*"),
            pattern(r"\b\d+(?:\.\d+)?\s*/\s*\d+(?:\.\d+)?\b"),
            pattern(&format!(r"\b(?:[Ee]ndpoint|[Rr]oute)\s+{route}")),
            pattern(&format!(r#"\b(?:action|href|src)=(?:"{route}"|'{route}')"#)),
            pattern(&format!(r"\b(?:GET|POST|PUT|PATCH|DELETE|HEAD|OPTIONS|CONNECT|TRACE)\s+{route}(?:\s|$)")),
            pattern(r"</[A-Za-z][A-Za-z0-9-]*\s*>"),
        ]
    });
    static HTTP_URL: LazyLock<Regex> = LazyLock::new(|| pattern(r#"(?i)https?://[^\s<>"'`]+"#));
    let safe = main_credential_text(value);
    if !safe.contains(['/', '\\']) {
        return main_credential_text(&safe);
    }
    let mut prefix = "AIDENSAFETEXTPRESERVED".to_owned();
    while safe.contains(&prefix) {
        prefix.push('X');
    }
    let mut kept: Vec<String> = Vec::new();
    let mut keep = |text: String| {
        kept.push(text);
        format!("{prefix}{}END", kept.len() - 1)
    };
    let mut text = replaced(
        &safe,
        &HTTP_URL,
        |before| !behind_word(before, &[]),
        |found, whole| {
            Some((
                keep(if hide || found[0].contains('\\') { sanitize_http_url(&found[0]) } else { found[0].to_owned() }),
                whole.end,
            ))
        },
    );
    for part in PRESERVED.iter() {
        text = part
            .replace_all(&text, |found: &Captures<'_>| {
                let end = found[0].trim_end().len();
                format!("{}{}", keep(found[0][..end].to_owned()), &found[0][end..])
            })
            .into_owned();
    }
    let hidden = hide_absolute_paths(&text, hide);
    main_credential_text(&crate::safe_text::restore_preserved(&hidden, &prefix, &kept))
}

/// `blockNameIsSettingShaped` is part of `ts_block_name_has_secret_hint`; `colonBlockNameIsLabel`.
fn is_label(name: &str) -> bool {
    (2..=64).contains(&name.len())
        && name.bytes().all(|byte| byte.is_ascii_uppercase())
        && !ts_block_name_has_secret_hint(name)
}

/// `labelBlockLooksLikeCredential`.
fn label_block_is_credential(block: &str) -> bool {
    let lines: Vec<&str> = block.split(['\r', '\n']).map(str::trim).filter(|line| !line.is_empty()).collect();
    let is_opaque = |line: &str| {
        line.len() >= 12
            && line.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/_=.-".contains(&byte))
            && line.bytes().any(|byte| byte.is_ascii_digit())
            && line.bytes().any(|byte| byte.is_ascii_alphabetic())
    };
    let is_base64 = |line: &&str| {
        let word = line.trim_end_matches('=');
        word.len() >= 16
            && line.len() - word.len() <= 2
            && word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/".contains(&byte))
    };
    has_secret_or_encoded_one(block)
        || (lines.len() == 1 && is_opaque(lines[0]))
        || (lines.len() > 1 && lines.iter().all(is_base64))
        || (!lines.is_empty() && ts_is_recovery_phrase(&lines.join(" ")))
}

/// `containsHighConfidenceSecretIncludingEncodings`.
fn has_secret_or_encoded_one(value: &str) -> bool {
    let variants = control_variants(value);
    let is_direct = |text: &str| has_obfuscated_key(text) || main_credential_text(text) != text;
    if is_direct(&variants.spaced) || (variants.had_controls && is_direct(&variants.compact)) {
        return true;
    }
    encoded_verdict(value, Surface { saved: false, hide_paths: false }, false) != Verdict::Safe
}

/// `isPhraseWordLine`.
fn is_phrase_word_line(line: &str) -> bool {
    let mut words = phrase_words(line).peekable();
    words.peek().is_some()
        && words.all(|word| (2..=12).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_alphabetic()))
}

/// `recoveryPhraseWords`.
fn phrase_words(text: &str) -> impl Iterator<Item = &str> {
    let text = text.trim().trim_end_matches(['.', ',', ';', ':', '!']);
    text.split(|ch: char| ch.is_whitespace() || ch == ',').filter_map(|word| {
        let digits = word.bytes().take_while(u8::is_ascii_digit).count();
        let word =
            if (1..=2).contains(&digits) { word[digits..].trim_start_matches(['.', ')', ':', '-']) } else { word };
        (!word.is_empty()).then_some(word)
    })
}

/// `isCodeLine`: recovery codes, possibly numbered. Each has a digit.
fn is_code_line(line: &str) -> bool {
    let is_number = |word: &str| {
        word.strip_suffix(['.', ')'])
            .is_some_and(|word| (1..=2).contains(&word.len()) && word.bytes().all(|byte| byte.is_ascii_digit()))
    };
    let is_code = |word: &str| {
        let word = word.trim_end_matches([',', ';']);
        word.bytes().any(|byte| byte.is_ascii_digit())
            && word.split('-').all(|part| part.len() >= 3 && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
    };
    let mut codes = line.split_whitespace().filter(|word| !is_number(word)).peekable();
    codes.peek().is_some() && codes.all(is_code)
}

/// `redactUnindentedPhraseBlocks`.
fn hide_phrase_blocks(value: &str) -> String {
    static LABEL: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r#"(?:\*{1,2}|_{1,2}|~~)?["'`]?([A-Za-z_][A-Za-z0-9_-]{0,63})["'`]?(?:\*{1,2}|_{1,2}|~~)?[ \t]*[:=][ \t]*"#,
        )
    });
    static PHRASE_NAME: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r"^(?:seed|mnemonic)s?$|(?:seed|recovery|secret|backup|wallet|mnemonic)phrases?$|(?:seed|recovery|mnemonic)words$",
        )
    });
    static CODE_NAME: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?:recovery|backup)codes?$"));
    // `phraseOrCodeName`: whether the name owns a phrase, or else codes.
    let owns_phrase = |name: Range<usize>| {
        let last = value[name.clone()].to_lowercase();
        if let Some(start) = ts_two_word_secret_name_start(value, name.start, &value[name.clone()]) {
            if matches!(last.as_str(), "phrase" | "phrases" | "words") {
                return Some(true);
            }
            let first = value[start..name.start].trim().to_lowercase();
            return matches!(first.as_str(), "recovery" | "backup").then_some(false);
        }
        let normalized = last.replace(['_', '-'], "");
        if PHRASE_NAME.is_match(&normalized) { Some(true) } else { CODE_NAME.is_match(&normalized).then_some(false) }
    };
    let line_end = |at: usize| value[at..].find('\n').map_or(value.len(), |end| at + end);
    replaced(
        value,
        &LABEL,
        |before| !behind_word(before, &['_', '-']),
        |found, whole| {
            let phrase = owns_phrase(found.get(1)?.range())?;
            let is_part = |line: &str| if phrase { is_phrase_word_line(line) } else { is_code_line(line) };
            let own_end = line_end(whole.end);
            let own = &value[whole.end..own_end];
            let shares_line = !own.trim().is_empty();
            if shares_line && !is_part(own) {
                return None;
            }
            let mut ends: Vec<usize> = Vec::new();
            let mut next = own_end;
            while next < value.len() {
                let end = line_end(next + 1);
                let line = &value[next + 1..end];
                if line.trim().is_empty() || !is_part(line) {
                    break;
                }
                ends.push(end);
                next = end;
            }
            let end = if phrase {
                // The longest run of a standard length, and else the longest phrase. A phrase has 24 words at most, and
                // one that is longer ends no sooner than there.
                let run = |end: usize| value[whole.end..end].replace('\n', " ");
                let phrases: Vec<usize> =
                    ends.iter().copied().filter(|end| ts_is_recovery_phrase(&run(*end))).collect();
                let standard = |end: &&usize| matches!(phrase_words(&run(**end)).count(), 12 | 15 | 18 | 21 | 24);
                *phrases.iter().rev().find(standard).or(phrases.last())?
            } else {
                *ends.last()?
            };
            let kept = if shares_line { whole.end } else { own_end + 1 };
            Some((format!("{}[REDACTED]", &value[whole.start..kept]), end))
        },
    )
}

/// `redactSensitiveNextLineBlocks`.
fn hide_next_line_blocks(text: &str) -> String {
    static BLOCK: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r#"(?:\*{1,2}|_{1,2}|~~)?["'`]?([A-Za-z_][A-Za-z0-9_-]{0,63})["'`]?(?:\*{1,2}|_{1,2}|~~)?[ \t]*:[ \t]*(\n[ \t]+)"#,
        )
    });
    if !text.contains('\n') || !text.contains([':', '=']) {
        return text.to_owned();
    }
    let value = hide_phrase_blocks(text);
    replaced(
        &value,
        &BLOCK,
        |before| !behind_word(before, &['_', '-']),
        |found, whole| {
            let (name, indent) = (found.get(1)?, found.get(2)?);
            let next = value[indent.end()..].chars().next();
            if next.is_none_or(char::is_whitespace) {
                return None;
            }
            if !ts_block_name_has_secret_hint(name.as_str())
                && ts_two_word_secret_name_start(&value, name.start(), name.as_str()).is_none()
            {
                return None;
            }
            let end = indented_value_end(value.as_bytes(), indent.start());
            Some((format!("{}[REDACTED]", &value[whole.start..indent.end()]), end))
        },
    )
}

/// `redactEnvironmentAssignments`.
fn hide_environment(value: &str) -> String {
    static NAME: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"(?:\*{1,2}|_{1,2}|~~)?([A-Za-z_][A-Za-z0-9_]{0,63})(?:\*{1,2}|_{1,2}|~~)?([ \t]*[:=][ \t]*)")
    });
    let mut ends = ValueEnds::default();
    // A label in the block of a label has that block judged again. Behind this many characters it is hidden unread.
    let mut unread = 64 * 1024 + 8 * value.len();
    replaced(
        value,
        &NAME,
        |before| !behind_word(before, &[]),
        |found, whole| {
            let (name, delimiter) = (&found[1], &found[2]);
            let tight = delimiter.starts_with('=');
            let conventional = !name.bytes().any(|byte| byte.is_ascii_lowercase());
            if (name.len() == 1 && delimiter != "=")
                || source_code_assignment_context(value, whole.start)
                || (!conventional
                    && (!tight
                        || base64_token_containing(value, whole.start)
                        || non_shell_assignment_context(value, whole.start)))
            {
                return None;
            }
            let end = ends.of(value, whole.end);
            if end <= whole.end {
                return None;
            }
            let below = value[whole.end..].starts_with(['\r', '\n']);
            if !tight && below && is_label(name) {
                let block = &value[whole.end..end];
                if let Some(rest) = unread.checked_sub(block.len()) {
                    unread = rest;
                    if !label_block_is_credential(block) {
                        return None;
                    }
                }
            }
            Some((format!("{}{ENVIRONMENT_MASK}", &found[0]), end))
        },
    )
}

/// `isWrappedSecretTail`.
fn is_wrapped_tail(previous: &str, line: &str) -> bool {
    static HIDDEN: LazyLock<Regex> = LazyLock::new(|| {
        pattern(
            r#"\[REDACTED(?: CREDENTIAL| MCP CREDENTIAL| ENVIRONMENT VALUE| PRIVATE KEY| TOKEN| AUTHORIZATION)?\]["'`]?[,;]?$"#,
        )
    });
    static PATH: LazyLock<[Regex; 3]> = LazyLock::new(|| {
        [
            pattern(r"^(?:~|\.{1,2})?/?(?:[A-Za-z0-9_.@-]+/)*[A-Za-z0-9_.@-]*[A-Za-z_-]\.[a-z][a-z0-9]{0,7}[,;:.]?$"),
            pattern(r"^[A-Za-z][A-Za-z_-]*\.[A-Za-z][A-Za-z0-9]{0,7}[,;:.]?$"),
            pattern(r"^v?\d+\.\d+(?:\.\d+)?(?:[-+][0-9A-Za-z.-]+)?[,;:.]?$"),
        ]
    });
    let line = line.trim();
    let [path, file, version] = &*PATH;
    let is_path = version.is_match(line)
        || if line.contains('/') { path.is_match(line) && !line.contains("//") } else { file.is_match(line) };
    if !HIDDEN.is_match(previous) || is_path {
        return false;
    }
    let word = line.split_whitespace().next().unwrap_or_default();
    let word = word.strip_suffix([',', ';']).unwrap_or(word);
    let word = word.strip_suffix(['"', '\'', '`']).unwrap_or(word);
    let count = |is: fn(&u8) -> bool| word.bytes().filter(is).count();
    word.bytes().all(|byte| byte.is_ascii_alphanumeric() || b"+/=._~-".contains(&byte))
        && ((word.len() >= 8 && count(u8::is_ascii_digit) > 0 && count(u8::is_ascii_alphabetic) > 0)
            || (word.len() >= 16 && count(u8::is_ascii_uppercase) >= 2))
}

/// `redactWrappedSecretTails`.
fn hide_wrapped_tails(value: &str) -> String {
    if !value.contains("[REDACTED") {
        return value.to_owned();
    }
    let mut lines: Vec<&str> = value.split('\n').collect();
    for at in 1..lines.len() {
        if is_wrapped_tail(lines[at - 1], lines[at]) {
            lines[at] = "[REDACTED]";
        }
    }
    lines.join("\n")
}

/// `sanitizeVariant`.
fn sanitize_variant(value: &str, surface: Surface) -> String {
    static BRACKETS: LazyLock<Regex> = LazyLock::new(|| pattern(r"(\[REDACTED ENVIRONMENT VALUE\])\]+"));
    let blocks = hide_next_line_blocks(value);
    if !surface.saved {
        return sanitize_paths(&sanitize_paths(&blocks, surface.hide_paths), surface.hide_paths);
    }
    let environment = hide_environment(&blocks);
    let named = redact_quoted_and_setting_named_values(&BRACKETS.replace_all(&environment, "$1"), true);
    hide_wrapped_tails(&sanitize_paths(&sanitize_paths(&named, true), true))
}

/// `directPolicyIsUnsafe`.
fn is_direct_unsafe(value: &str, surface: Surface) -> bool {
    let variants = control_variants(value);
    let is_unsafe = |text: &str| has_obfuscated_key(text) || sanitize_variant(text, surface) != text;
    is_unsafe(&variants.spaced) || (variants.had_controls && is_unsafe(&variants.compact))
}

/// `decodeBase64Token`: `atob` does not mind the last bits.
fn decode_base64(token: &str) -> Option<String> {
    static ENGINE: LazyLock<GeneralPurpose> = LazyLock::new(|| {
        let config = GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true);
        GeneralPurpose::new(&alphabet::STANDARD, config)
    });
    let mut token = token.trim_end_matches('=').replace('-', "+").replace('_', "/");
    if token.len() % 4 == 1 {
        return None;
    }
    while !token.len().is_multiple_of(4) {
        token.push('=');
    }
    String::from_utf8(ENGINE.decode(token).ok()?).ok()
}

/// The runs of `is_in` of at least `least` bytes, with up to `padding` `=` behind them.
fn runs(text: &str, least: usize, padding: usize, is_in: fn(u8) -> bool, equals_in_front: bool) -> Vec<&str> {
    let bytes = text.as_bytes();
    let (mut found, mut at) = (Vec::new(), 0usize);
    while at < bytes.len() {
        if !is_in(bytes[at]) {
            at += 1;
            continue;
        }
        let start = at;
        at += bytes[at..].iter().take_while(|byte| is_in(**byte)).count();
        let equals = bytes[at..].iter().take_while(|byte| **byte == b'=').count();
        let end = at + equals;
        let refused = equals > padding
            || bytes.get(end).is_some_and(|next| equals > 0 && is_in(*next))
            || (!equals_in_front && start > 0 && bytes[start - 1] == b'=');
        if at - start >= least && !refused {
            found.push(&text[start..end]);
        }
    }
    found
}

/// `decodedEncodingPayloads`. `None` when main gives up.
fn decoded_payloads(candidate: &str) -> Option<Vec<String>> {
    let is_base64 = |byte: u8| byte.is_ascii_alphanumeric() || b"+/_-".contains(&byte);
    let is_hex = |token: &str| {
        let digits = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")).unwrap_or(token);
        digits.len() >= 16 && digits.bytes().all(|byte| byte.is_ascii_hexdigit())
    };
    let escaped = if candidate.contains('\\') { decode_javascript_escape_layer(candidate) } else { None };
    let mut payloads: Vec<Option<String>> = Vec::new();
    if let Some((text, had_control)) = &escaped {
        payloads.push(Some(text.clone()));
        let is_control = |ch: char| is_non_line_control(ch) || matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}');
        payloads.push(had_control.then(|| text.replace(is_control, "")));
    }
    payloads.extend(runs(candidate, 8, 2, is_base64, true).into_iter().map(decode_base64));
    if candidate.len() >= 16 {
        let words = candidate.split(|ch: char| !ch.is_ascii_alphanumeric()).filter(|word| is_hex(word));
        payloads.extend(words.map(decode_hex_utf8));
        let base32 = |byte: u8| byte.is_ascii_alphabetic() || (b'2'..=b'7').contains(&byte);
        payloads
            .extend(runs(candidate, 16, 6, base32, false).into_iter().map(|token| decode_base32_utf8(token, false)));
        let base32_hex = |byte: u8| byte.is_ascii_digit() || (b'a'..=b'v').contains(&byte.to_ascii_lowercase());
        payloads
            .extend(runs(candidate, 16, 6, base32_hex, false).into_iter().map(|token| decode_base32_utf8(token, true)));
    }
    let (wrapped, exhausted) = wrapped_encoding_compacts(candidate);
    if exhausted {
        return None;
    }
    for compact in &wrapped {
        payloads.push(decode_base64(compact));
        payloads.push(is_hex(compact).then(|| decode_hex_utf8(compact)).flatten());
        payloads.extend([false, true].map(|hex| decode_base32_utf8(compact, hex)));
    }
    for token in separated_percents(candidate) {
        let (decoded, exhausted) = decode_percent_layers(&token.replace([' ', '\t', '\r', '\n'], ""));
        if exhausted {
            return None;
        }
        payloads.push(Some(decoded));
    }
    Some(payloads.into_iter().flatten().filter(|text| !text.is_empty()).collect())
}

/// `encodedPayloadIsUnsafe` of the text and of the text without its percent escapes. `itself` says that the second
/// one is read as it stands too.
fn encoded_verdict(value: &str, surface: Surface, itself: bool) -> Verdict {
    let (decoded, exhausted) = decode_percent_layers(value);
    if exhausted || (decoded != value && (itself || !surface.saved) && is_direct_unsafe(&decoded, surface)) {
        return Verdict::Unsafe;
    }
    let shown = payload_verdict(value, surface);
    if shown == Verdict::Unsafe || decoded == value { shown } else { shown.max(payload_verdict(&decoded, surface)) }
}

fn payload_verdict(value: &str, surface: Surface) -> Verdict {
    let mut worklist = vec![(0usize, value.to_owned())];
    let mut seen = HashSet::from([value.to_owned()]);
    let mut judged: HashSet<String> = HashSet::new();
    let (mut steps, mut characters) = (0usize, 0usize);
    while let Some((depth, candidate)) = worklist.pop() {
        let Some(payloads) = decoded_payloads(&candidate) else { return Verdict::Unread };
        if depth >= MAX_ENCODING_DEPTH && !payloads.is_empty() {
            return Verdict::Unsafe;
        }
        for payload in payloads {
            steps += 1;
            characters += payload.encode_utf16().count();
            if steps > MAX_ENCODING_STEPS || characters > MAX_DECODED_CHARACTERS {
                return Verdict::Unread;
            }
            let normalized = strip_nfkc(&payload);
            let (decoded, exhausted) = decode_percent_layers(&normalized);
            if exhausted {
                return Verdict::Unsafe;
            }
            for next in [normalized, decoded] {
                if judged.insert(next.clone()) && is_direct_unsafe(&next, surface) {
                    return Verdict::Unsafe;
                }
                if seen.insert(next.clone()) {
                    worklist.push((depth + 1, next));
                }
            }
        }
    }
    Verdict::Safe
}

/// `nonMarkdownPolicyIsUnsafe`.
fn verdict(value: &str, surface: Surface) -> Verdict {
    if is_direct_unsafe(value, surface) { Verdict::Unsafe } else { encoded_verdict(value, surface, true) }
}

/// `rendererMarkdownIsUnsafe`.
fn markdown_verdict(value: &str) -> Verdict {
    let surface = Surface { saved: true, hide_paths: true };
    let Rendered { text, addresses, disallowed } = markdown_text::rendered(value);
    let of_address = |address: &String| {
        let (decoded, exhausted) = decode_percent_layers(address);
        if exhausted { Verdict::Unsafe } else { verdict(&strip_generated_redactions(&decoded), surface) }
    };
    unsafe_if(disallowed || addresses.iter().any(|address| of_address(address) != Verdict::Safe))
        .max(verdict(&strip_generated_redactions(&text), surface))
}

/// `sanitizeWithPolicyFacts`.
pub(crate) fn shown_by_main(value: &str, surface: Surface) -> Shown {
    let is_same = |shown: &Shown| matches!(shown, Shown::Text(text) if text == value);
    filter_once(value, Rules::Main, surface, || read_as_main(value, surface), is_same)
        .unwrap_or_else(|| Shown::Text(value.to_owned()))
}

fn read_as_main(value: &str, surface: Surface) -> Shown {
    let variants = control_variants(value);
    let mut safe = sanitize_variant(&variants.spaced, surface);
    for _ in 1..MAX_SANITIZE_PASSES {
        let next = sanitize_variant(&safe, surface);
        if next == safe {
            break;
        }
        safe = next;
    }
    let mut read = verdict(&safe, surface);
    if read == Verdict::Unsafe {
        return Shown::Nothing(ENCODED_TEXT_REDACTION);
    }
    if variants.had_controls {
        let compact = sanitize_variant(&variants.compact, surface);
        read = read.max(unsafe_if(compact != variants.compact)).max(verdict(&compact, surface));
        if read == Verdict::Unsafe {
            return Shown::Nothing(CONTROL_SPLIT_REDACTION);
        }
        if surface.saved {
            read = read.max(markdown_verdict(&compact));
        }
    }
    if surface.saved && read != Verdict::Unsafe {
        read = read.max(markdown_verdict(&safe));
    }
    match read {
        Verdict::Safe => Shown::Text(safe),
        Verdict::Unread => Shown::Unread(safe),
        Verdict::Unsafe => Shown::Nothing(MARKDOWN_CONTENT_REDACTION),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `rust/tools/ts-fixtures/foundation/{redaction-floor,helper-floor}.mjs`: what main returns.
    #[test]
    fn the_port_returns_what_main_returns() {
        let mut different = Vec::new();
        let mut rows = 0;
        for file in ["redaction-floor.json", "helper-floor.json"] {
            let fixture = aiden_testkit::repo_file(&format!("rust/parity/fixtures/foundation/{file}"));
            let fixture: serde_json::Value = serde_json::from_str(&fixture).unwrap();
            for row in fixture["rows"].as_array().unwrap() {
                rows += 1;
                let text = row["text"].as_str().unwrap();
                for (surface, saved) in [("report", false), ("snapshot", true)] {
                    let main = row[surface].as_str().unwrap_or(text);
                    let here = match shown_by_main(text, Surface { saved, hide_paths: true }) {
                        Shown::Text(shown) => shown,
                        Shown::Unread(_) => ENCODED_TEXT_REDACTION.to_owned(),
                        Shown::Nothing(placeholder) => placeholder.to_owned(),
                    };
                    if here != main {
                        different.push(format!("[{surface}] {text:?}\n  main {main:?}\n  here {here:?}"));
                    }
                }
            }
        }
        assert!(rows > 3_000, "{rows}");
        assert!(different.is_empty(), "{} of {rows}\n{}", different.len(), different.join("\n"));
    }
}
