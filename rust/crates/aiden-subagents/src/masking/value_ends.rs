//! Where the value of an environment assignment ends.

use std::ops::{Range, RangeInclusive};

/// `environmentValueEnd`, for one place of a text after the other. What it read of the line and the indented block
/// around the last one is not read again.
#[derive(Default)]
pub(crate) struct ValueEnds {
    line: Option<RangeInclusive<usize>>,
    block: Range<usize>,
}

impl ValueEnds {
    pub(crate) fn of(&mut self, value: &str, start: usize) -> usize {
        let bytes = value.as_bytes();
        if let Some(end) = quoted_value_end(bytes, start) {
            return end;
        }
        let line_end = match self.line.as_ref().filter(|line| line.contains(&start)) {
            Some(line) => *line.end(),
            None => unquoted_line_end(bytes, start),
        };
        self.line = Some(start..=line_end);
        if self.block.contains(&line_end) {
            let below = line_end + if bytes[line_end..].starts_with(b"\r\n") { 2 } else { 1 };
            return if matches!(bytes.get(below), Some(b' ' | b'\t')) { self.block.end } else { line_end };
        }
        let end = indented_value_end(bytes, line_end);
        if end > line_end {
            self.block = line_end..end;
        }
        end
    }
}

/// The end of a value that starts with a quote, or behind the end of the text.
fn quoted_value_end(bytes: &[u8], start: usize) -> Option<usize> {
    if start >= bytes.len() {
        return Some(start);
    }
    let quote_offset = if bytes[start] == b'$' && start + 1 < bytes.len() && matches!(bytes[start + 1], b'"' | b'\'') {
        start + 1
    } else {
        start
    };
    if matches!(bytes[quote_offset], b'"' | b'\'' | b'`') {
        let q = bytes[quote_offset];
        let mut idx = quote_offset + 1;
        while idx < bytes.len() {
            if bytes[idx] == b'\\' {
                idx += 2;
                continue;
            }
            if bytes[idx] == q {
                return Some(idx + 1);
            }
            idx += 1;
        }
        return Some(bytes.len());
    }
    None
}

/// The line break that ends a value without quotes.
fn unquoted_line_end(bytes: &[u8], start: usize) -> usize {
    let mut end = start;
    while end < bytes.len() {
        if matches!(bytes[end], b'\r' | b'\n') {
            // A backslash in front of the line break: the value goes on.
            if bytes[start..end].iter().rev().take_while(|byte| **byte == b'\\').count() % 2 == 0 {
                return end;
            }
            if bytes[end..].starts_with(b"\r\n") {
                end += 1;
            }
        }
        end += 1;
    }
    end
}

/// `indentedEnvironmentValueEnd`: the indented lines behind the line break at `end` belong to the value, and so do
/// blank ones between them.
pub(crate) fn indented_value_end(bytes: &[u8], end: usize) -> usize {
    let (mut value_end, mut cursor) = (end, end);
    while matches!(bytes.get(cursor), Some(b'\r' | b'\n')) {
        let content = cursor + if bytes[cursor..].starts_with(b"\r\n") { 2 } else { 1 };
        let indent = bytes[content..].iter().take_while(|byte| matches!(byte, b' ' | b'\t')).count();
        cursor = content;
        if indent > 0 {
            cursor += bytes[content..].iter().take_while(|byte| !matches!(byte, b'\r' | b'\n')).count();
            value_end = cursor;
        } else if value_end == end {
            break;
        }
    }
    value_end
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What was read of one place changes nothing at the next.
    #[test]
    fn every_place_has_the_end_that_it_has_alone() {
        let text = "NOTE: a\\\n b\r\n\n  NOTE:\n  TASK:\n\n   c\nNOTE:\n\n  d\nx: 'q\n r' NOTE: \"s\n  t\n u";
        let mut ends = ValueEnds::default();
        // A value starts behind `:` or `=`, never behind the backslash of a line that goes on.
        for start in (0..=text.len()).filter(|start| !text[..*start].ends_with('\\')) {
            assert_eq!(ends.of(text, start), ValueEnds::default().of(text, start), "{start}");
        }
    }
}
