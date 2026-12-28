//! A credential whose name and value are not `name = value`: `name: DB_PASSWORD` with `value: x` behind
//! it, an argument list, an XML element, a table row, `curl -u user:password`. No redactor of main reads
//! these (`.orch/ELECTRON-DEFECTS.md`).

use std::ops::Range;
use std::sync::LazyLock;

use regex::{Captures, Regex};

use crate::credential::extra::is_key_word;
use crate::credential::value::{Reader, head, is_already_masked, is_mixed, is_opaque};
use crate::credential_names::{is_credential_flag, is_credential_name, is_plain_word, is_readable_argument, owner};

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
    is_credential_name(name) && is_opaque(value) && value.len() >= 6
}

/// The value of a row `| password | q7Zp0xW3 |`. `varchar(64char)` is the type of a column.
fn is_table_cell(found: &Captures<'_>) -> bool {
    let is_type = found[2].split_once('(').is_some_and(|(name, _)| !is_opaque(name));
    is_credential_name(&found[1]) && is_key_word(&found[2]) && !is_type
}

/// A word that looks like a value, not like the next word of a sentence (`set password policy`).
fn is_set_value(found: &Captures<'_>) -> bool {
    let value = &found[2];
    is_credential_name(&found[1]) && value.len() >= 6 && is_key_word(value) && !is_readable_argument(value)
}

/// `value: 12 name: token usage` counts tokens.
fn is_value_of_name(found: &Captures<'_>) -> bool {
    let value = &found["value"];
    is_credential_name(&found[2]) && (value.starts_with(['"', '\'', '\\']) || is_mixed(value))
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
                is_value_of_name,
            ),
            form(
                ",",
                r#"QUOTE(-{0,2}NAME)QUOTE\s*,\s*(\\*"[^"\r\n]*"?|'[^'\r\n]*'?)"#,
                is_argument,
            ),
            // `aws ssm put-parameter --name /prod/db_password --value x`
            form(
                "--value",
                r#"--name[ =]+(?:[^\s"']*/)?(NAME)[ \t]+(?:--[a-z-]+(?:[ =][^\s-]\S*)?[ \t]+){0,3}?--value[ =]+("[^"\r\n]*"|'[^'\r\n]*'|\S+)"#,
                names_credential,
            ),
            form("</", r"<(?:[A-Za-z0-9]+:)?(NAME)(?:\s[^<>]*)?>\s*([^<>\s][^<>]*)</", |found| {
                // Main takes `/q7Zp0xW3` for a path and hides it in a report, whatever its name is.
                names_credential(found) || (owner(&found[1]).is_some() && found[2].starts_with('/') && is_opaque(&found[2]))
            }),
            form("|", r"\|\s*[*`]*(NAME)[*`]*\s*\|\s*`?([^\s|`]{8,})`?\s*\|", is_table_cell),
            // `vault token create` prints a table: `token      x`.
            form("  ", r"^\s*(?:[a-z]+: )?(NAME) {2,}(\S+)\s*$", |found| {
                is_credential_name(&found[1]) && is_opaque(&found[2])
            }),
            form("set", r"\b(?:setenv|set[ \t]+-[a-zA-Z]*x[a-zA-Z]*)[ \t]+(NAME)[ \t]+()", names_credential),
            form("@", r"(?i)([a-z0-9_.-]+):([^\s@/:]+)@(?:tcp|udp|unix)\(", is_password),
            // `password 'secret' could look similar` is a sentence.
            form("'", r"(?i)\b(password|identified[ \t]+by)[ \t]+('[^'\r\n]+'?)", |found| {
                found[1].len() > "password".len() || is_mixed(&found[2])
            }),
            // The scheme's token goes on behind a mark that ends it for main.
            form("<", r"(?i)\b(bearer|basic)\s+[A-Za-z0-9._~+/=-]{4,}<([A-Za-z0-9._~+/=-]{4,}>?)", |found| {
                !found[2].ends_with('>') && is_opaque(&found[2])
            }),
            form("login", r"(?i)\blogin\s+(\S+)\s+password\s+(\S+)", |found| !is_plain_word(&found[2])),
            // `aws configure set aws_secret_access_key x`, `git config github.token x`, `ENV API_KEY x`.
            form(
                "",
                r#"\b(?i:(?:(?:config|configure)[ \t]+)?set|config|env|arg|setx)[ \t]+(?:--?[a-z][a-z-]*[ \t]+)*(?:[^\s"'=]*[/:])?_?(NAME)[ \t]+("[^"\r\n]*"|'[^'\r\n]*'|[^\s"']+)"#,
                is_set_value,
            ),
        ]
        .into_iter()
        .flatten()
        .collect()
    });
    &FORMS
}

/// Where the shell's command ends that starts at `start`: at a `|`, `;` or `&&` outside of quotes, or at the quote
/// that closes a string around it (`"scripts": {"login": "docker login h", …`).
fn command_end(line: &str, start: usize) -> usize {
    let bytes = line.as_bytes();
    let mut quote = None;
    for (at, &byte) in bytes.iter().enumerate().skip(start) {
        let next = bytes.get(at + 1);
        match (quote, byte) {
            (Some(open), _) if open == byte => quote = None,
            (Some(_), _) => {}
            (None, b'"' | b'\'') if next.is_none_or(|next| b",}])".contains(next)) => return at,
            (None, b'"' | b'\'') => quote = Some(byte),
            (None, b'|' | b';') => return at,
            // An `&` alone stands in the address of a request.
            (None, b'&') if next == Some(&b'&') => return at,
            _ => {}
        }
    }
    line.len()
}

/// A command whose options hold a password. It may go on in the next line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Command {
    Curl,
    Login,
}

impl Command {
    /// The parts of the line that belong to such a command. `before` is one that goes on in this line, and the
    /// one that this line does not end is returned.
    fn parts(line: &str, before: Option<Self>) -> (Vec<(Self, Range<usize>)>, Option<Self>) {
        // `login` alone is a word of a path or an argument: `cd apps/login`, `pytest login -p no:cacheprovider`.
        static COMMAND: LazyLock<Option<Regex>> = LazyLock::new(|| {
            Regex::new(concat!(
                r"\b(?:(curl)|(?:docker|podman|nerdctl|buildah|skopeo|helm|oras|crane|regctl|az|oc|cf)",
                r"(?:[ \t]+(?:registry|auth|acr))?[ \t]+login)\b",
            ))
            .ok()
        });
        let mut parts: Vec<(Self, Range<usize>)> = Vec::new();
        if let Some(command) = before {
            parts.push((command, 0..command_end(line, 0)));
        }
        if let Some(command) = COMMAND.as_ref().filter(|_| line.contains("curl") || line.contains("login")) {
            let mut search = parts.last().map_or(0, |(_, part)| part.end);
            while let Some(found) = command.captures_at(line, search)
                && let Some(whole) = found.get(0)
            {
                search = command_end(line, whole.end());
                let command = if found.get(1).is_some() { Self::Curl } else { Self::Login };
                parts.push((command, whole.start()..search));
            }
        }
        let open = parts.last().filter(|(_, part)| part.end == line.len() && line.trim_end().ends_with('\\'));
        let open = open.map(|(command, _)| *command);
        (parts, open)
    }

    /// `curl -u user:password` and `curl -b 'sid=…'`; `docker login -u bob -p x`: the option of a login is a
    /// password, unless it is a number.
    fn values(self, line: &str, part: Range<usize>, values: &mut Vec<Range<usize>>) {
        static OPTIONS: LazyLock<Option<[Regex; 2]>> = LazyLock::new(|| {
            let curl = Regex::new(concat!(
                r"\s(?:(?:-[A-Za-z0-9#]{0,12}[uU]|--user|--proxy-user)(?:[ \t]*|=)",
                r#"(?:'[^':\r\n]*:([^'\r\n]+)|"[^":\r\n]*:([^"\r\n]+)|[^\s:'"]*:([^\s'"]+))"#,
                r#"|-b[ \t]*('[^'=\r\n]+=[^'\r\n]*'?|"[^"=\r\n]+=[^"\r\n]*"?|[^\s'"=]+=[^\s'"]+))"#,
            ));
            let login = Regex::new(r#"\s-p[ \t=]*("[^"\r\n]*"?|'[^'\r\n]*'?|[^\s"'|;&]+)"#);
            Some([curl.ok()?, login.ok()?])
        });
        let Some([curl, login]) = OPTIONS.as_ref() else { return };
        for found in (if self == Self::Curl { curl } else { login }).captures_iter(&line[part.clone()]) {
            let Some(value) = found.iter().skip(1).flatten().next() else { continue };
            let word = value.as_str().trim_matches(['"', '\'', '`']);
            // `curl -u user:password`
            let named = owner(word).is_some();
            let number = word.bytes().all(|byte| byte.is_ascii_digit());
            // `$PASSWORD` is a variable, and `-Lu https://h` has no password.
            if !named
                && !number
                && !word.starts_with("//")
                && !word.starts_with(['$', '<', '-'])
                && !is_already_masked(word)
            {
                values.push(part.start + value.start()..part.start + value.end());
            }
        }
    }
}

/// `?next=%2Fa%3Ftoken%3Dx`: a setting in an address that is a value itself. Read by hand, because a name
/// that owns nothing must not have its value read for it.
fn encoded_queries(text: &str, values: &mut Vec<Range<usize>>) {
    static NAME: LazyLock<Option<Regex>> = LazyLock::new(|| Regex::new(r"(?i)%(?:3f|26)([a-z0-9_.-]{1,64})%3d").ok());
    let Some(name) = NAME.as_ref() else { return };
    let mut search = 0usize;
    while let Some((found, name)) =
        name.captures_at(text, search).and_then(|found| Some((found.get(0)?, found.get(1)?)))
    {
        let start = found.end();
        search = start;
        if !is_credential_name(name.as_str()) || is_already_masked(head(&text[start..])) {
            continue;
        }
        let rest = &text[start..];
        // Up to the next setting, encoded or not.
        let end = rest.char_indices().find(|(at, ch)| {
            ch.is_whitespace()
                || matches!(ch, '&' | '"' | '\'' | '<' | '>')
                || rest.get(*at..at + 3).is_some_and(|code| code == "%26")
        });
        let end = start + end.map_or(rest.len(), |(at, _)| at);
        if end > start {
            values.push(start..end);
            search = end;
        }
    }
}

/// The values of these forms in one line. `before` is the command that the line before it did not end, and the
/// one that this line does not end is returned.
pub(crate) fn pairs(reader: &mut Reader<'_>, before: Option<Command>) -> (Vec<Range<usize>>, Option<Command>) {
    let line = reader.text;
    let mut values = Vec::new();
    for form in forms() {
        if line.contains(form.hint) {
            form.values(reader, &mut values);
        }
    }
    let (parts, command) = Command::parts(line, before);
    for (command, part) in parts {
        command.values(line, part, &mut values);
    }
    if line.contains("%3") {
        encoded_queries(line, &mut values);
    }
    (values, command)
}

impl Form {
    fn values(&self, reader: &mut Reader<'_>, values: &mut Vec<Range<usize>>) {
        let text = reader.text;
        let mut search = 0usize;
        while let Some(found) = self.pattern.captures_at(text, search) {
            let (Some(whole), Some(first)) = (found.get(0), found.get(1)) else { break };
            // The end of a refused form may be the start of the next one.
            search = first.end();
            // `"type": "token", "user1": …`: a name follows, not a value.
            let key = self.hint == "," && text[whole.end()..].trim_start().starts_with(':');
            let value = found.name("value").or_else(|| found.get(2)).filter(|_| !key && (self.accept)(&found));
            let Some(value) = value.map(|value| value.range()) else { continue };
            let value = if value.is_empty() && value.start < text.len() {
                let start = value.start;
                // `value: korrekt pferd9` on a line of its own.
                let end = reader.string_end(start).unwrap_or_else(|| reader.bare_end(start));
                let shown = head(&text[start..end]);
                if !is_mixed(shown) || shown.starts_with(['$', '{', '[']) {
                    continue;
                }
                start..end
            } else {
                value
            };
            // `"value": ""`
            let shown = &text[value.clone()];
            if !matches!(shown, "" | "\"\"" | "''") && !is_already_masked(head(shown)) {
                search = value.end.max(search);
                values.push(value);
            }
        }
    }
}
