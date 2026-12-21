//! What a tab keeps of its page's console and network activity for snapshots: the newest entries,
//! within a count and a byte budget, with credentials taken out before anything is stored.

use std::collections::VecDeque;

use serde_json::Value;

/// `tab.diagnostics.slice(-200)` / `tab.network.slice(-200)` in service.ts.
const MAX_ENTRIES: usize = 200;
/// `details.message.slice(0, 4_000)` / `browserDisplayUrl(url).slice(0, 4_000)` in service.ts.
const MAX_TEXT_CHARS: usize = 4_000;
/// The most one tab's entries may hold, whatever their count.
const MAX_BYTES: usize = 3 * 1024 * 1024;
/// Replaces a credential.
const REDACTED: &str = "[redacted]";
/// Headers whose value is a credential, longest name first where one ends in another.
const SECRET_HEADERS: [&str; 5] =
    ["proxy-authorization", "x-aiden-preview-authorization", "authorization", "set-cookie", "cookie"];

/// One tab's recent entries, oldest first.
#[derive(Clone, Debug)]
pub struct DiagnosticBuffer {
    entries: VecDeque<(usize, Value)>,
    bytes: usize,
    max_bytes: usize,
}

impl Default for DiagnosticBuffer {
    fn default() -> Self {
        Self { entries: VecDeque::new(), bytes: 0, max_bytes: MAX_BYTES }
    }
}

impl DiagnosticBuffer {
    /// Keep `entry`, redacted and shortened, dropping the oldest ones it leaves no room for.
    pub fn push(&mut self, mut entry: Value) {
        clean(&mut entry);
        let bytes = size(&entry);
        if bytes > self.max_bytes {
            return;
        }
        self.bytes += bytes;
        self.entries.push_back((bytes, entry));
        while self.entries.len() > MAX_ENTRIES || self.bytes > self.max_bytes {
            let Some((dropped, _)) = self.entries.pop_front() else { break };
            self.bytes -= dropped;
        }
    }

    /// The kept entries, oldest first.
    pub fn entries(&self) -> Vec<Value> {
        self.entries.iter().map(|(_, entry)| entry.clone()).collect()
    }
}

/// Roughly what `value` holds in memory.
fn size(value: &Value) -> usize {
    size_of::<Value>()
        + match value {
            Value::String(text) => text.len(),
            Value::Array(items) => items.iter().map(size).sum(),
            Value::Object(fields) => fields.iter().map(|(name, value)| name.len() + size(value)).sum(),
            _ => 0,
        }
}

fn clean(value: &mut Value) {
    match value {
        Value::String(text) => *text = redact(&text.chars().take(MAX_TEXT_CHARS).collect::<String>()),
        Value::Array(items) => items.iter_mut().for_each(clean),
        Value::Object(fields) => {
            for (name, value) in fields {
                if SECRET_HEADERS.iter().any(|secret| name.eq_ignore_ascii_case(secret)) {
                    *value = Value::from(REDACTED);
                } else {
                    clean(value);
                }
            }
        }
        _ => {}
    }
}

/// `text` without the values of credential headers (`Cookie: …`, `"authorization":"…"`) and
/// without bearer tokens.
fn redact(text: &str) -> String {
    // ASCII case folding keeps every byte offset.
    let lower = text.to_ascii_lowercase();
    let mut out = String::with_capacity(text.len());
    let mut at = 0;
    while at < text.len() {
        if let Some((start, end)) = secret_at(&lower, at) {
            out.push_str(&text[at..start]);
            out.push_str(REDACTED);
            at = end;
            continue;
        }
        let step = text[at..].chars().next().map_or(1, char::len_utf8);
        out.push_str(&text[at..at + step]);
        at += step;
    }
    out
}

/// The credential that starts with the word at `at`: the byte range of its value.
fn secret_at(lower: &str, at: usize) -> Option<(usize, usize)> {
    let word = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    if lower[..at].chars().next_back().is_some_and(word) {
        return None;
    }
    let rest = &lower[at..];
    if let Some(token) = rest.strip_prefix("bearer ") {
        let length =
            token.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}')).unwrap_or(token.len());
        return (length > 0).then(|| (at + rest.len() - token.len(), at + rest.len() - token.len() + length));
    }
    let after = SECRET_HEADERS.iter().find_map(|name| rest.strip_prefix(name))?;
    // `Cookie: a`, `cookie=a`, `"cookie":"a"`, `\"cookie\": \"a\"`.
    let quote = |c: char| matches!(c, '"' | '\'' | '\\');
    let value = after.trim_start_matches(quote).trim_start().strip_prefix([':', '='])?;
    let value = value.trim_start_matches([' ', '\t', '[']);
    let opened = value.trim_start_matches(quote);
    let end = if opened.len() < value.len() {
        opened.find(|c: char| quote(c) || c == '\n')
    } else {
        // An unquoted header runs to the end of its line: a cookie holds spaces and semicolons.
        opened.find(['\n', '\r'])
    }
    .unwrap_or(opened.len());
    let start = lower.len() - opened.len();
    (end > 0).then_some((start, start + end))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn message(text: &str) -> String {
        let mut buffer = DiagnosticBuffer::default();
        buffer.push(json!({ "message": text }));
        buffer.entries()[0]["message"].as_str().unwrap().to_owned()
    }

    #[test]
    fn credential_headers_in_a_log_line_lose_their_value() {
        for (logged, kept) in [
            ("Cookie: sid=abc; theme=dark", "Cookie: [redacted]"),
            ("set-cookie: sid=abc; HttpOnly\nstatus 200", "set-cookie: [redacted]\nstatus 200"),
            (
                "{\"Authorization\":\"Basic dXNlcg==\",\"accept\":\"*/*\"}",
                "{\"Authorization\":\"[redacted]\",\"accept\":\"*/*\"}",
            ),
            ("proxy-authorization=Basic abc", "proxy-authorization=[redacted]"),
            ("sent bearer eyJhbGci.x.y, ok", "sent bearer [redacted], ok"),
            ("{\\\"cookie\\\": \\\"sid=1\\\"} é", "{\\\"cookie\\\": \\\"[redacted]\\\"} é"),
        ] {
            assert_eq!(message(logged), kept);
        }
    }

    #[test]
    fn ordinary_text_stays_as_it_is() {
        for text in ["Cookie banner shown", "authorization required", "cookies: 3", "my-cookie: chocolate", "Übergrößé"]
        {
            assert_eq!(message(text), text);
        }
    }

    #[test]
    fn a_network_entry_loses_its_credential_headers_at_any_depth() {
        let mut buffer = DiagnosticBuffer::default();
        buffer.push(json!({
            "url": "https://example.com/",
            "headers": { "Cookie": "sid=1", "Set-Cookie": ["a=1", "b=2"], "Accept": "*/*" },
            "hops": [{ "authorization": "Basic abc" }],
        }));
        assert_eq!(
            buffer.entries()[0],
            json!({
                "url": "https://example.com/",
                "headers": { "Cookie": REDACTED, "Set-Cookie": REDACTED, "Accept": "*/*" },
                "hops": [{ "authorization": REDACTED }],
            })
        );
    }

    #[test]
    fn the_newest_entries_stay_when_the_count_runs_out() {
        let mut buffer = DiagnosticBuffer::default();
        for index in 0..MAX_ENTRIES + 5 {
            buffer.push(json!({ "index": index }));
        }
        let entries = buffer.entries();
        assert_eq!(entries.len(), MAX_ENTRIES);
        assert_eq!((&entries[0]["index"], &entries[MAX_ENTRIES - 1]["index"]), (&json!(5), &json!(MAX_ENTRIES + 4)));
    }

    #[test]
    fn a_page_that_logs_without_end_stays_within_its_bytes() {
        let mut buffer = DiagnosticBuffer { max_bytes: 40_000, ..Default::default() };
        for index in 0..50 {
            buffer.push(json!({ "index": index, "message": "x".repeat(100_000) }));
            assert!(buffer.bytes <= buffer.max_bytes);
        }
        let entries = buffer.entries();
        assert!((2..=10).contains(&entries.len()), "{}", entries.len());
        assert_eq!(entries.last().unwrap()["index"], 49);
        assert_eq!(entries[0]["message"].as_str().unwrap().len(), MAX_TEXT_CHARS);
        assert_eq!(buffer.bytes, entries.iter().map(size).sum::<usize>());

        // One entry of many fields that alone is over the budget is not kept at all.
        buffer.push(Value::from(vec!["y".repeat(4_000); 20]));
        assert_eq!(buffer.entries(), entries);
    }
}
