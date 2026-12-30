//! The YAML of a `SKILL.md`'s frontmatter: its top-level keys and their text and yes/no values.

use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum YamlNode {
    Str(String),
    Bool(bool),
    Other,
}

/// Parse the top-level mapping. `Err(())` is a YAML error: skip this file alone.
pub(super) fn parse_frontmatter_map(text: &str) -> Result<Vec<(String, YamlNode)>, ()> {
    let lines: Vec<&str> = text.split('\n').collect();
    let mut entries: Vec<(String, YamlNode)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut index = 0;
    let mut explicit_key: Option<String> = None;
    while index < lines.len() {
        let line = lines[index].strip_suffix('\r').unwrap_or(lines[index]);
        index += 1;
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        if line.starts_with(' ') || line.starts_with('\t') {
            continue;
        }
        if let Some(rest) = line.strip_prefix(": ") {
            let Some(key) = explicit_key.take() else { return Err(()) };
            let value = read_value(rest, &lines, &mut index)?;
            if !seen.insert(key.clone()) {
                return Err(());
            }
            entries.push((key, value));
            continue;
        }
        if line == ":" {
            return Err(());
        }
        if line == "-" || line.starts_with("- ") {
            return Err(());
        }
        if let Some(rest) = line.strip_prefix("? ") {
            let rest = rest.trim();
            if rest.starts_with('"') || rest.starts_with('\'') {
                let (key, after) = parse_quoted(rest)?;
                if !after.trim().is_empty() {
                    return Err(());
                }
                explicit_key = Some(key);
                continue;
            }
            if rest.is_empty() || rest.starts_with(['[', '{', '*', '!', '&']) || rest.contains(':') {
                return Err(());
            }
            explicit_key = Some(rest.to_owned());
            continue;
        }
        if line == "?" {
            return Err(());
        }
        let (key, rest) = parse_key(line)?;
        let value = read_value(rest, &lines, &mut index)?;
        if !seen.insert(key.clone()) {
            return Err(());
        }
        entries.push((key, value));
    }
    if explicit_key.is_some() { Err(()) } else { Ok(entries) }
}

fn strip_key_anchor(line: &str) -> &str {
    let line = line.trim_start();
    let Some(after) = line.strip_prefix('&') else { return line };
    match after.find(char::is_whitespace) {
        Some(end) => line[end + 1..].trim_start(),
        None => "",
    }
}

fn strip_anchor(rest: &str) -> &str {
    let trimmed = rest.trim_start();
    let Some(after) = trimmed.strip_prefix('&') else { return trimmed };
    match after.find(char::is_whitespace) {
        Some(end) => trimmed[end + 1..].trim_start(),
        None => "",
    }
}

fn parse_key(line: &str) -> Result<(String, &str), ()> {
    let line = strip_key_anchor(line);
    if line.starts_with(['"', '\'']) {
        let (key, rest) = parse_quoted(line)?;
        let rest = rest.strip_prefix(':').ok_or(())?;
        return Ok((key, rest));
    }
    if line.starts_with(['[', '{', '*', '!', '?', '-']) {
        return Err(());
    }
    let bytes = line.as_bytes();
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b':' && (index + 1 == bytes.len() || bytes[index + 1].is_ascii_whitespace()) {
            let key = line[..index].trim();
            if key.is_empty() {
                return Err(());
            }
            return Ok((key.to_owned(), &line[index + 1..]));
        }
        index += 1;
    }
    Err(())
}

fn read_block_scalar(indicator: &str, folded: bool, lines: &[&str], index: &mut usize) -> Result<String, ()> {
    let mut rest = indicator;
    let mut chomp = ' ';
    if let Some(next) = rest.chars().next()
        && matches!(next, '-' | '+')
    {
        chomp = next;
        rest = &rest[1..];
    }
    if !is_comment(rest) || rest.starts_with('#') {
        return Err(());
    }
    let mut collected: Vec<(usize, String)> = Vec::new();
    let mut consumed = *index;
    while consumed < lines.len() {
        let line = lines[consumed].strip_suffix('\r').unwrap_or(lines[consumed]);
        if line.trim().is_empty() {
            collected.push((usize::MAX, String::new()));
            consumed += 1;
            continue;
        }
        let indent = line.len() - line.trim_start_matches(' ').len();
        if indent == 0 {
            break;
        }
        collected.push((indent, line.to_owned()));
        consumed += 1;
    }
    *index = consumed;
    let Some(indent) = collected.iter().filter(|(indent, _)| *indent != usize::MAX).map(|(indent, _)| *indent).min()
    else {
        return Ok(String::new());
    };
    let mut value = String::new();
    let mut previous_had_text = false;
    for (line_indent, line) in &collected {
        if *line_indent == usize::MAX || line.trim().is_empty() {
            value.push('\n');
            previous_had_text = false;
            continue;
        }
        let text = &line[indent.min(*line_indent)..];
        if previous_had_text {
            value.push(if folded { ' ' } else { '\n' });
        }
        value.push_str(text);
        previous_had_text = true;
    }
    match chomp {
        '-' => {
            while value.ends_with('\n') {
                value.pop();
            }
        }
        '+' => value.push('\n'),
        _ => {
            while value.ends_with('\n') {
                value.pop();
            }
            value.push('\n');
        }
    }
    Ok(value)
}

fn read_block_value(lines: &[&str], index: &mut usize) {
    // Nested block content never carries skill identity: skip every indented (or blank) line.
    let mut consumed = *index;
    while consumed < lines.len() {
        let line = lines[consumed].strip_suffix('\r').unwrap_or(lines[consumed]);
        if line.trim().is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            consumed += 1;
            continue;
        }
        break;
    }
    *index = consumed;
}

/// The value that begins with `rest`, on the line of its key, with every indented line it goes on over.
fn read_value(rest: &str, lines: &[&str], index: &mut usize) -> Result<YamlNode, ()> {
    let rest = strip_anchor(rest);
    if is_comment(rest) {
        return read_value_below(lines, index);
    }
    if rest.starts_with(['|', '>']) {
        return read_block_scalar(&rest[1..], rest.starts_with('>'), lines, index).map(YamlNode::Str);
    }
    if rest.starts_with('!') {
        return Err(());
    }
    // These cannot begin plain text on the line of its key.
    if rest.starts_with([']', '}', ','])
        || rest.strip_prefix(['-', '?', ':']).is_some_and(|after| after.starts_with([' ', '\t']))
    {
        return Err(());
    }
    let value = if rest.starts_with('*') {
        YamlNode::Other
    } else if rest.starts_with(['[', '{']) {
        read_flow(rest, lines, index)?
    } else if rest.starts_with(['"', '\'']) {
        let (value, after) = read_quoted(rest, lines, index)?;
        if !is_comment(after) {
            return Err(());
        }
        YamlNode::Str(value)
    } else {
        read_plain(rest, lines, index)?
    };
    nothing_below(lines, *index)?;
    Ok(value)
}

/// The value of a key that has none on its own line.
fn read_value_below(lines: &[&str], index: &mut usize) -> Result<YamlNode, ()> {
    while lines.get(*index).is_some_and(|line| is_comment(line)) {
        *index += 1;
    }
    let Some(line) = lines.get(*index).map(|line| line.trim_end()) else { return Ok(YamlNode::Other) };
    if line == "-" || line.starts_with("- ") {
        // The items of a list may stand below their key without an indent.
        while lines.get(*index).is_some_and(|line| is_comment(line) || line.starts_with([' ', '\t', '-'])) {
            *index += 1;
        }
        return Ok(YamlNode::Other);
    }
    if !line.starts_with([' ', '\t']) {
        return Ok(YamlNode::Other);
    }
    let first = line.trim_start();
    let nested = !is_indented(line)
        || first.starts_with(['[', '{', '*', '!', '&'])
        || first.strip_prefix(['-', '?']).is_some_and(|after| after.is_empty() || after.starts_with([' ', '\t']));
    let value = if nested {
        None
    } else if first.starts_with(['|', '>']) {
        *index += 1;
        return read_block_scalar(&first[1..], first.starts_with('>'), lines, index).map(YamlNode::Str);
    } else if first.starts_with(['"', '\'']) {
        let mut end = *index + 1;
        let (value, after) = read_quoted(first, lines, &mut end)?;
        if is_comment(after) {
            *index = end;
            Some(YamlNode::Str(value))
        } else if after.trim_start().starts_with(':') && end == *index + 1 {
            None
        } else {
            return Err(());
        }
    } else if has_key_colon(split_comment(first).0) {
        None
    } else {
        *index += 1;
        Some(read_plain(first, lines, index)?)
    };
    match value {
        Some(value) => {
            nothing_below(lines, *index)?;
            Ok(value)
        }
        None => {
            read_block_value(lines, index);
            Ok(YamlNode::Other)
        }
    }
}

/// A finished value has no more indented text below it.
fn nothing_below(lines: &[&str], index: usize) -> Result<(), ()> {
    let next = lines[index.min(lines.len())..].iter().find(|line| !is_comment(line));
    if next.is_some_and(|line| line.starts_with([' ', '\t'])) { Err(()) } else { Ok(()) }
}

/// Whether a line belongs to the value above it. A tab is no indent in YAML.
fn is_indented(line: &str) -> bool {
    line.starts_with(' ')
}

/// Whether a colon in this plain text would make it a key.
fn has_key_colon(text: &str) -> bool {
    text.ends_with(':') || text.contains(": ") || text.contains(":\t")
}

/// Plain text, over its lines. The first may hold `: ` as long as it is the only one (main reads that
/// line again as quoted text).
fn read_plain(first: &str, lines: &[&str], index: &mut usize) -> Result<YamlNode, ()> {
    let (text, mut ended) = split_comment(first);
    let one_line_only = has_key_colon(text);
    let mut value = text.to_owned();
    let mut breaks = 0;
    while !ended && let Some(line) = lines.get(*index).map(|line| line.trim()) {
        if !line.is_empty() {
            if !is_indented(lines[*index]) || line.starts_with('#') {
                break;
            }
            let (text, comment) = split_comment(line);
            if one_line_only || has_key_colon(text) {
                return Err(());
            }
            push_break(&mut value, breaks);
            value.push_str(text);
            (breaks, ended) = (0, comment);
        } else {
            breaks += 1;
        }
        *index += 1;
    }
    Ok(resolve_plain(value))
}

/// One line break is a space; each empty line after it is a line break.
fn push_break(value: &mut String, empty_lines: usize) {
    if empty_lines == 0 {
        value.push(' ');
    } else {
        value.extend(std::iter::repeat_n('\n', empty_lines));
    }
}

fn resolve_plain(plain: String) -> YamlNode {
    match plain.as_str() {
        "" | "~" | "null" | "Null" | "NULL" => YamlNode::Other,
        "true" | "True" | "TRUE" => YamlNode::Bool(true),
        "false" | "False" | "FALSE" => YamlNode::Bool(false),
        text if is_yaml_number(text) => YamlNode::Other,
        _ => YamlNode::Str(plain),
    }
}

/// Whether nothing is left of a line but a comment.
fn is_comment(after: &str) -> bool {
    let rest = after.trim_start();
    rest.is_empty() || rest.starts_with('#')
}

/// Plain text without its comment, and whether it had one.
fn split_comment(value: &str) -> (&str, bool) {
    let comment = value.match_indices('#').map(|(at, _)| at).find(|at| value[..*at].ends_with([' ', '\t']));
    match comment {
        Some(at) => (value[..at].trim(), true),
        None => (value.trim(), false),
    }
}

/// Where the text of a quoted scalar ends on this line, which `from` bytes of are already read.
fn closing_quote(line: &str, from: usize, quote: char) -> Option<usize> {
    let mut chars = line[from..].char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        if c == quote && (quote == '"' || chars.next_if(|(_, next)| *next == quote).is_none()) {
            return Some(from + at);
        }
        if c == '\\' && quote == '"' {
            chars.next();
        }
    }
    None
}

/// A quoted scalar on one line, and what follows it.
fn parse_quoted(value: &str) -> Result<(String, &str), ()> {
    let quote = value.chars().next().ok_or(())?;
    let end = closing_quote(value, 1, quote).ok_or(())?;
    Ok((unquote(&[&value[1..end]], quote)?, &value[end + 1..]))
}

/// A quoted scalar over its lines, and what follows it on the last one.
fn read_quoted<'a>(first: &'a str, lines: &[&'a str], index: &mut usize) -> Result<(String, &'a str), ()> {
    let quote = first.chars().next().ok_or(())?;
    let (mut line, mut from) = (first, 1);
    let mut parts = Vec::new();
    loop {
        if let Some(end) = closing_quote(line, from, quote) {
            parts.push(&line[from..end]);
            return Ok((unquote(&parts, quote)?, &line[end + 1..]));
        }
        parts.push(&line[from..]);
        line = lines.get(*index).ok_or(())?;
        line = line.strip_suffix('\r').unwrap_or(line);
        from = 0;
        *index += 1;
        if !line.trim().is_empty() && !is_indented(line) {
            return Err(());
        }
    }
}

/// The text of a quoted scalar from its lines, folded.
fn unquote(lines: &[&str], quote: char) -> Result<String, ()> {
    const BLANK: [char; 2] = [' ', '\t'];
    let mut out = String::new();
    let mut empty_lines = 0;
    // Whether the line before ended with an escaped line break, which counts as none.
    let mut escaped = false;
    for (at, line) in lines.iter().enumerate() {
        let (is_first, is_last) = (at == 0, at + 1 == lines.len());
        let line = if is_first { line } else { line.trim_start_matches(BLANK) };
        if line.is_empty() && !is_first && !is_last {
            empty_lines += 1;
            continue;
        }
        match (is_first, escaped, empty_lines) {
            (true, ..) | (_, true, 0) => {}
            (_, true, more) => push_break(&mut out, more - 1),
            (_, false, all) => push_break(&mut out, all),
        }
        (empty_lines, escaped) = (0, false);
        if quote == '\'' {
            let line = if is_last { line } else { line.trim_end_matches(BLANK) };
            out.push_str(&line.replace("''", "'"));
        } else {
            escaped = unescape(line, is_last, &mut out)?;
        }
    }
    Ok(out)
}

/// Adds one line of a double-quoted scalar, and says whether it ends with an escaped line break.
fn unescape(line: &str, is_last: bool, out: &mut String) -> Result<bool, ()> {
    let mut chars = line.chars();
    // Everything before this byte stays: only blanks that were not escaped are cut from a line's end.
    let mut keep = out.len();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            if !matches!(c, ' ' | '\t') {
                keep = out.len();
            }
            continue;
        }
        let Some(escaped) = chars.next() else { return if is_last { Err(()) } else { Ok(true) } };
        out.push(match escaped {
            '0' => '\0',
            'a' => '\u{7}',
            'b' => '\u{8}',
            'e' => '\u{1b}',
            'f' => '\u{c}',
            'n' => '\n',
            'r' => '\r',
            't' | '\t' => '\t',
            'v' => '\u{b}',
            'N' => '\u{85}',
            '_' => '\u{a0}',
            'L' => '\u{2028}',
            'P' => '\u{2029}',
            ' ' | '"' | '/' | '\\' => escaped,
            'x' => char::from_u32(hex(&mut chars, 2)?).ok_or(())?,
            'U' => char::from_u32(hex(&mut chars, 8)?).ok_or(())?,
            'u' => utf16_escape(&mut chars)?,
            _ => return Err(()),
        });
        keep = out.len();
    }
    if !is_last {
        out.truncate(keep);
    }
    Ok(false)
}

fn hex(chars: &mut std::str::Chars<'_>, digits: usize) -> Result<u32, ()> {
    (0..digits).try_fold(0, |code, _| Ok(code << 4 | chars.next().and_then(|c| c.to_digit(16)).ok_or(())?))
}

/// `\u` with four digits; two of them write one character outside the first 65,536.
fn utf16_escape(chars: &mut std::str::Chars<'_>) -> Result<char, ()> {
    let first = hex(chars, 4)?;
    if (0xd800..0xdc00).contains(&first) {
        let mut ahead = chars.clone();
        if ahead.next() == Some('\\')
            && ahead.next() == Some('u')
            && let Ok(second @ 0xdc00..=0xdfff) = hex(&mut ahead, 4)
        {
            *chars = ahead;
            return char::from_u32(0x1_0000 + ((first - 0xd800) << 10) + (second - 0xdc00)).ok_or(());
        }
    }
    Ok(char::from_u32(first).unwrap_or(char::REPLACEMENT_CHARACTER))
}

/// A `[...]` or `{...}` value, over its lines. Only its end matters: such a value names no skill.
fn read_flow(first: &str, lines: &[&str], index: &mut usize) -> Result<YamlNode, ()> {
    let mut line = first;
    let mut depth = 0i32;
    let mut quote: Option<char> = None;
    loop {
        let mut chars = line.chars();
        let mut previous = ' ';
        while let Some(c) = chars.next() {
            match (quote, c) {
                (Some('"'), '\\') => drop(chars.next()),
                (Some(active), c) if c == active => quote = None,
                (Some(_), _) => {}
                (None, '"' | '\'') => quote = Some(c),
                (None, '#') if matches!(previous, ' ' | '\t') => break,
                (None, '[' | '{') => depth += 1,
                (None, ']' | '}') => {
                    depth -= 1;
                    if depth == 0 {
                        return Ok(YamlNode::Other);
                    }
                }
                _ => {}
            }
            previous = c;
        }
        line = lines.get(*index).ok_or(())?;
        *index += 1;
        if !line.trim().is_empty() && !is_indented(line) {
            return Err(());
        }
    }
}

/// Plain scalars that YAML 1.2 core resolves to a number. Dates (`2026-01-01`) and base-60 numbers
/// (`12:30`) are text there, and so are descriptions like `3D: make models` and `2-step helper`.
fn is_yaml_number(value: &str) -> bool {
    let digits = |text: &str| text.bytes().all(|byte| byte.is_ascii_digit());
    if let Some(octal) = value.strip_prefix("0o") {
        return !octal.is_empty() && octal.bytes().all(|byte| matches!(byte, b'0'..=b'7'));
    }
    if let Some(hex) = value.strip_prefix("0x") {
        return !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit());
    }
    if matches!(value, ".nan" | ".NaN" | ".NAN") {
        return true;
    }
    let unsigned = value.strip_prefix(['-', '+']).unwrap_or(value);
    if matches!(unsigned, ".inf" | ".Inf" | ".INF") {
        return true;
    }
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent.strip_prefix(['-', '+']).unwrap_or(exponent))),
        None => (unsigned, None),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    digits(whole)
        && digits(fraction)
        && !(whole.is_empty() && fraction.is_empty())
        && exponent.is_none_or(|exponent| !exponent.is_empty() && digits(exponent))
}
