//! `models.json` as Pi reads it: with a byte order mark, `//` comments and commas behind the last
//! entry (`stripBom` and `stripJsonComments` in Pi's `utils`). It is only ever read this way. What
//! changes the file refuses one with comments, because writing it again would drop them.

use std::io;
use std::path::Path;

use aiden_json::Value;

/// Where the string that begins at `start` ends, behind its closing quote.
fn string_end(text: &str, start: usize) -> usize {
    let bytes = text.as_bytes();
    let mut at = start + 1;
    while at < bytes.len() {
        match bytes[at] {
            b'\\' => at += 1,
            b'"' => return at + 1,
            _ => {}
        }
        at += 1;
    }
    text.len()
}

/// `text` without what JSON does not allow. A string stays as it is.
fn plain_json(text: &str) -> String {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let bytes = text.as_bytes();
    let mut plain = String::with_capacity(text.len());
    // The comma that may turn out to be the last one of its list, as a place in `plain`.
    let mut comma: Option<usize> = None;
    let (mut at, mut kept) = (0, 0);
    while at < bytes.len() {
        match bytes[at] {
            b'"' => {
                comma = None;
                at = string_end(text, at);
            }
            b'/' if bytes.get(at + 1) == Some(&b'/') => {
                plain.push_str(&text[kept..at]);
                at = text[at..].find('\n').map_or(text.len(), |end| at + end);
                kept = at;
            }
            other => {
                match other {
                    b',' => comma = Some(plain.len() + at - kept),
                    b'}' | b']' => {
                        if let Some(comma) = comma.take() {
                            plain.push_str(&text[kept..at]);
                            kept = at;
                            plain.remove(comma);
                        }
                    }
                    byte if byte.is_ascii_whitespace() => {}
                    _ => comma = None,
                }
                at += 1;
            }
        }
    }
    plain.push_str(&text[kept..]);
    plain
}

/// The JSON in `path` without its comments, or `None` when there is no such file.
///
/// # Errors
/// The file cannot be read.
pub(crate) fn read_plain_json(path: &Path) -> io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(plain_json(&text))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

/// The document in `path`, or `None` when there is no such file.
///
/// # Errors
/// The file cannot be read, or is not JSON even without its comments.
pub(super) fn read_commented_json(path: &Path) -> Result<Option<Value>, String> {
    let text = read_plain_json(path).map_err(|error| format!("{}: {error}", path.display()))?;
    let document = text.map(|text| aiden_json::parse(&text)).transpose();
    document.map_err(|error| format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::plain_json;

    /// The results of Pi's `stripJsonComments`.
    #[test]
    fn comments_and_last_commas_go_and_strings_stay() {
        for (written, plain) in [
            ("{\"a\": 1, // one\n}", "{\"a\": 1 \n}"),
            ("\u{feff}[1, 2, ]", "[1, 2 ]"),
            ("{\"url\": \"http://host/v1\", \"b\": \"x,]\",}", "{\"url\": \"http://host/v1\", \"b\": \"x,]\"}"),
            ("[\"a \\\" // b\", // c, ]\n]", "[\"a \\\" // b\" \n]"),
            ("[1,,]", "[1,]"),
            ("[1, 2]", "[1, 2]"),
            ("// all", ""),
            ("[\"ü\", // é\n  \"open", "[\"ü\", \n  \"open"),
            ("a / b", "a / b"),
        ] {
            assert_eq!(plain_json(written), plain, "{written}");
        }
    }
}
