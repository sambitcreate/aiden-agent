//! A credential whose name and value are not `name = value`: `name: DB_PASSWORD` with `value: x` behind
//! it, an argument list, an XML element, a table row, `curl -u user:password`. No redactor of main reads
//! these (`.orch/ELECTRON-DEFECTS.md`).

use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::credential::value::{ValueReader, is_already_masked};
use crate::credential_names::{
    holds_digit, is_credential_flag, is_credential_name, is_plain_word, is_readable_argument,
};

/// One form. Group 1 is the name, and group 2 the value, or nothing where a value of any kind starts.
/// Where the value comes first, its group is called `value`.
struct Form {
    /// Text without this has no such form.
    hint: &'static str,
    pattern: Regex,
    accept: fn(&Captures<'_>) -> bool,
}

/// A quote, with backslashes in JSON inside a JSON string.
const QUOTE: &str = r#"\\*["']"#;
const NAME: &str = r"[A-Za-z][A-Za-z0-9_.-]{0,127}";

fn form(hint: &'static str, pattern: &str, accept: fn(&Captures<'_>) -> bool) -> Option<Form> {
    let pattern = pattern.replace("QUOTE", QUOTE).replace("NAME", NAME);
    Regex::new(&pattern).ok().map(|pattern| Form { hint, pattern, accept })
}

fn names_credential(found: &Captures<'_>) -> bool {
    is_credential_name(&found[1])
}

/// An argument or a header of a list: a word of a list of names is not a value.
fn is_argument(found: &Captures<'_>) -> bool {
    let name = found[1].trim_start_matches('-');
    let value = found[2].trim_matches(['\\', '"', '\'']);
    if name.len() < found[1].len() {
        return is_credential_flag(name) && !is_readable_argument(value);
    }
    is_credential_name(name) && holds_digit(value) && value.len() >= 6
}

fn is_table_cell(found: &Captures<'_>) -> bool {
    is_credential_name(&found[1]) && holds_digit(&found[2]) && found[2].bytes().any(|byte| byte.is_ascii_alphabetic())
}

/// `user:password`, but not the `1000:1000` of `docker run -u`.
fn is_password(found: &Captures<'_>) -> bool {
    !found[2].bytes().all(|byte| byte.is_ascii_digit())
}

fn forms() -> &'static [Form] {
    static FORMS: LazyLock<Vec<Form>> = LazyLock::new(|| {
        // Up to two short settings between a name and its value: `"type": "text",`.
        let between =
            r#"(?:\s*(?:QUOTE)?[A-Za-z_]+(?:QUOTE)?\s*[:=]\s*(?:QUOTE)?[A-Za-z0-9_.-]*(?:QUOTE)?\s*,?){0,2}?"#;
        let label = r"(?:name|key|header|variable|env|k)";
        let value = r"(?:value|val|secretValue|secret_value|v)";
        [
            form(
                "alue",
                &format!(
                    r#"(?i)\b{label}(?:QUOTE)?\s*[:=]\s*(?:QUOTE)?(NAME)(?:QUOTE)?\s*,?{between}\s*(?:QUOTE)?{value}(?:QUOTE)?\s*[:=]\s*()"#
                ),
                names_credential,
            ),
            // The value first, as in a map whose keys are sorted the other way.
            form(
                "alue",
                &format!(
                    r#"(?i)\b{value}(?:QUOTE)?\s*[:=]\s*(?P<value>\\*"[^"\r\n]*"|'[^'\r\n]*'|[^\s"',{{}}\[\]]+)\s*,?\s*(?:QUOTE)?{label}(?:QUOTE)?\s*[:=]\s*(?:QUOTE)?(NAME)"#
                ),
                |found| is_credential_name(&found[2]),
            ),
            form(
                ",",
                r#"QUOTE(-{0,2}NAME)QUOTE\s*,\s*(\\*"[^"\r\n]*"?|'[^'\r\n]*'?)"#,
                is_argument,
            ),
            form("</", r"<(?:[A-Za-z0-9]+:)?(NAME)(?:\s[^<>]*)?>\s*([^<>\s][^<>]*)</", names_credential),
            form("|", r"\|\s*[*`]*(NAME)[*`]*\s*\|\s*`?([^\s|`]{8,})`?\s*\|", is_table_cell),
            form("set", r"\b(?:setenv|set[ \t]+-[a-zA-Z]*x[a-zA-Z]*)[ \t]+(NAME)[ \t]+()", names_credential),
            form("@", r"(?i)([a-z0-9_.-]+):([^\s@/:]+)@(?:tcp|udp|unix)\(", is_password),
            form("'", r"(?i)\b(password|identified[ \t]+by)[ \t]+('[^'\r\n]+'?)", |_| true),
            form("login", r"(?i)\blogin\s+(\S+)\s+password\s+(\S+)", |found| !is_plain_word(&found[2])),
            form("%3", r#"(?i)%(?:3f|26)([a-z0-9_.-]{1,64})%3d((?:[^%&\s"'<>]|%2[0-5789a-f]|%[013-9a-f][0-9a-f])+)"#, names_credential),
        ]
        .into_iter()
        .flatten()
        .collect()
    });
    &FORMS
}

/// `curl -u user:password` and `curl -b 'sid=…'`, also in a command of several lines.
fn mask_curl_options(text: &str, placeholder: &str) -> String {
    static COMMAND: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"\bcurl\b(?:\\\r?\n|[^\r\n])*").ok());
    static OPTION: LazyLock<Option<Regex>> = LazyLock::new(|| {
        Regex::new(concat!(
            r"\s(?:(?:-u|-U|--user|--proxy-user)(?:[ \t]*|=)",
            r#"(?:'[^':\r\n]*:([^'\r\n]+)|"[^":\r\n]*:([^"\r\n]+)|[^\s:'"]*:([^\s'"]+))"#,
            r#"|-b[ \t]*('[^'=\r\n]+=[^'\r\n]*'?|"[^"=\r\n]+=[^"\r\n]*"?|[^\s'"=]+=[^\s'"]+))"#,
        ))
        .ok()
    });
    let (Some(command), Some(option)) = (COMMAND.as_ref(), OPTION.as_ref()) else { return text.to_owned() };
    let masked = |found: &Captures<'_>| {
        let option_text = found[0].to_owned();
        let Some(value) = (1..5).find_map(|group| found.get(group)) else { return option_text };
        let word = value.as_str();
        // `$PASSWORD` is a variable.
        if word.starts_with(['$', '*'])
            || word.starts_with(placeholder)
            || word.bytes().all(|byte| byte.is_ascii_digit())
        {
            return option_text;
        }
        let from = value.start() - found.get(0).map_or(0, |whole| whole.start());
        format!("{}{placeholder}{}", &option_text[..from], &option_text[from + word.len()..])
    };
    command.replace_all(text, |line: &Captures<'_>| option.replace_all(&line[0], masked).into_owned()).into_owned()
}

/// Mask the values of these forms. `cut` says that the text was cut at its end.
pub(crate) fn mask_credential_pairs(text: &str, placeholder: &str, cut: bool) -> String {
    let mut text = text.to_owned();
    for form in forms() {
        if text.contains(form.hint) {
            text = mask_form(&text, form, placeholder, cut);
        }
    }
    if text.contains("curl") { mask_curl_options(&text, placeholder) } else { text }
}

fn mask_form(text: &str, form: &Form, placeholder: &str, cut: bool) -> String {
    let mut values = ValueReader::new(cut);
    let mut out = String::with_capacity(text.len());
    let (mut copied, mut search) = (0usize, 0usize);
    while let Some(found) = form.pattern.captures_at(text, search) {
        let (Some(whole), Some(first)) = (found.get(0), found.get(1)) else { break };
        // The end of a refused form may be the start of the next one.
        search = first.end();
        // `"type": "token", "user1": …`: a name follows, not a value.
        let key = form.hint == "," && text[whole.end()..].trim_start().starts_with(':');
        let Some(value) = found.name("value").or_else(|| found.get(2)).filter(|_| !key && (form.accept)(&found)) else {
            continue;
        };
        let span = if value.is_empty() {
            let start = values.start(text, &first.range(), value.start());
            start.and_then(|start| Some(start..values.end(text, &first.range(), start)?))
        } else {
            Some(value.range())
        };
        if let Some(span) = span
            && !is_already_masked(&text[span.clone()])
            && !text[span.start..].starts_with(placeholder)
        {
            out.push_str(&text[copied..span.start]);
            out.push_str(placeholder);
            copied = span.end;
            search = span.end.max(search);
        }
    }
    out.push_str(&text[copied..]);
    out
}
