//! Markdown -> Telegram HTML conversion and message chunking.
//! Port of `main/services/telegram/telegram-markdown.ts`.

use std::sync::{Arc, LazyLock, OnceLock};

use regex::Regex;

/// Telegram message text limit (UTF-16 code units after entity parsing).
pub const TELEGRAM_MESSAGE_LIMIT: usize = 4096;
/// Native Telegram Rich Markdown message character limit.
pub const TELEGRAM_RICH_MESSAGE_LIMIT: usize = 32_768;
/// Native Telegram Rich Markdown block limit.
pub const TELEGRAM_RICH_BLOCK_LIMIT: usize = 500;

const CHUNK_HEADROOM: usize = 64;
const TELEGRAM_HTML_BYTE_LIMIT: usize = 32_768;
const CODE_SPAN_SENTINEL: char = '\0';

#[derive(Default)]
struct RichDraftState {
    code_ticks: usize,
    comment: bool,
    display_math: bool,
    fence: Option<(char, usize)>,
    strong_asterisk: bool,
    emphasis_asterisk: bool,
    strong_underscore: bool,
    emphasis_underscore: bool,
    strike: bool,
    link_text: bool,
    link_destination: bool,
}

impl RichDraftState {
    fn is_closed(&self) -> bool {
        self.code_ticks == 0
            && !self.comment
            && !self.display_math
            && self.fence.is_none()
            && !self.strong_asterisk
            && !self.emphasis_asterisk
            && !self.strong_underscore
            && !self.emphasis_underscore
            && !self.strike
            && !self.link_text
            && !self.link_destination
    }
}

fn static_regex(pattern: &str) -> Regex {
    Regex::new(pattern).unwrap_or_else(|e| panic!("invalid static regex: {e}"))
}

static PUNCT_OR_SYMBOL_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"^[\p{P}\p{S}]$"));
static LETTER_OR_NUMBER_RE: LazyLock<Regex> = LazyLock::new(|| static_regex(r"[\p{L}\p{N}]"));

fn is_punct_or_symbol(ch: char) -> bool {
    PUNCT_OR_SYMBOL_RE.is_match(ch.encode_utf8(&mut [0; 4]))
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

fn repeated_chars(chars: &[char], index: usize, target: char) -> usize {
    let mut count = 0;
    while chars.get(index + count) == Some(&target) {
        count += 1;
    }
    count
}

fn is_escaped(chars: &[char], index: usize) -> bool {
    let mut slashes = 0;
    let mut cursor = index;
    while cursor > 0 && chars[cursor - 1] == '\\' {
        slashes += 1;
        cursor -= 1;
    }
    slashes % 2 == 1
}

fn delimiter_candidate(chars: &[char], index: usize, len: usize) -> bool {
    let previous = if index > 0 { Some(chars[index - 1]) } else { None };
    let next = chars.get(index + len).copied();
    if next.is_none_or(char::is_whitespace) {
        return previous.is_some_and(|c| !c.is_whitespace());
    }
    if previous.is_none_or(char::is_whitespace) {
        return true;
    }
    previous.is_some_and(is_punct_or_symbol) || next.is_some_and(is_punct_or_symbol)
}

fn starts_with_chars(chars: &[char], index: usize, needle: &str) -> bool {
    for (offset, expected) in needle.chars().enumerate() {
        if chars.get(index + offset) != Some(&expected) {
            return false;
        }
    }
    true
}

fn find_chars(chars: &[char], from: usize, needle: &str) -> Option<usize> {
    let n: Vec<char> = needle.chars().collect();
    if n.is_empty() || from + n.len() > chars.len() {
        return None;
    }
    (from..=chars.len() - n.len()).find(|&i| chars[i..i + n.len()] == n[..])
}

fn update_rich_draft_line(line: &str, state: &mut RichDraftState) {
    if state.fence.is_some() || state.display_math {
        return;
    }
    let chars: Vec<char> = line.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if state.comment {
            if let Some(close) = find_chars(&chars, index, "-->") {
                state.comment = false;
                index = close + 3;
                continue;
            }
            return;
        }
        if state.code_ticks > 0 {
            let ticks = repeated_chars(&chars, index, '`');
            if ticks >= state.code_ticks {
                state.code_ticks = 0;
                index += ticks;
                continue;
            }
            index += 1;
            continue;
        }
        if is_escaped(&chars, index) {
            index += 1;
            continue;
        }
        if starts_with_chars(&chars, index, "<!--") {
            if let Some(close) = find_chars(&chars, index + 4, "-->") {
                index = close + 3;
                continue;
            }
            state.comment = true;
            return;
        }
        let ticks = repeated_chars(&chars, index, '`');
        if ticks > 0 {
            state.code_ticks = ticks;
            index += ticks;
            continue;
        }
        if starts_with_chars(&chars, index, "][") || starts_with_chars(&chars, index, "](") {
            state.link_text = false;
            state.link_destination = true;
            index += 2;
            continue;
        }
        if chars[index] == '[' && !state.link_destination {
            state.link_text = true;
            index += 1;
            continue;
        }
        if chars[index] == ')' && state.link_destination {
            state.link_destination = false;
            index += 1;
            continue;
        }
        if starts_with_chars(&chars, index, "~~") && delimiter_candidate(&chars, index, 2) {
            state.strike = !state.strike;
            index += 2;
            continue;
        }
        if starts_with_chars(&chars, index, "**") && delimiter_candidate(&chars, index, 2) {
            state.strong_asterisk = !state.strong_asterisk;
            index += 2;
            continue;
        }
        if chars[index] == '*' && delimiter_candidate(&chars, index, 1) {
            state.emphasis_asterisk = !state.emphasis_asterisk;
            index += 1;
            continue;
        }
        if starts_with_chars(&chars, index, "__") && delimiter_candidate(&chars, index, 2) {
            state.strong_underscore = !state.strong_underscore;
            index += 2;
            continue;
        }
        if chars[index] == '_' && delimiter_candidate(&chars, index, 1) {
            state.emphasis_underscore = !state.emphasis_underscore;
        }
        index += 1;
    }
}

fn opening_fence_marker(line: &str) -> Option<(char, usize)> {
    let trimmed =
        line.strip_prefix("   ").or_else(|| line.strip_prefix("  ")).or_else(|| line.strip_prefix(' ')).unwrap_or(line);
    let first = trimmed.chars().next()?;
    if first != '`' && first != '~' {
        return None;
    }
    let count = trimmed.chars().take_while(|&c| c == first).count();
    if count >= 3 { Some((first, count)) } else { None }
}

fn is_closing_fence(line: &str, marker: char, length: usize) -> bool {
    let trimmed_leading =
        line.strip_prefix("   ").or_else(|| line.strip_prefix("  ")).or_else(|| line.strip_prefix(' ')).unwrap_or(line);
    let trimmed = trimmed_leading.trim_end();
    trimmed.len() >= length && trimmed.chars().all(|c| c == marker)
}

fn safe_rich_draft_end(markdown: &str) -> usize {
    let mut state = RichDraftState::default();
    let mut offset = 0;
    let mut safe_end = 0;
    for line in markdown.split('\n') {
        let line_end = offset + line.len();
        if let Some((marker, length)) = state.fence {
            if is_closing_fence(line, marker, length) {
                state.fence = None;
            }
        } else if state.display_math {
            if line.trim() == "$$" {
                state.display_math = false;
            }
        } else if let Some(fence) = opening_fence_marker(line) {
            state.fence = Some(fence);
        } else if line.trim() == "$$" {
            state.display_math = true;
        } else {
            update_rich_draft_line(line, &mut state);
        }
        if state.is_closed() {
            safe_end = line_end;
        }
        offset = line_end + 1;
    }
    if state.is_closed() { markdown.len() } else { safe_end }
}

/// The longest prefix of `s` within `max_utf16` UTF-16 code units that splits no character.
pub(crate) fn slice_utf16_prefix(s: &str, max_utf16: usize) -> &str {
    let mut units = 0;
    let mut end = 0;
    for (idx, ch) in s.char_indices() {
        let w = ch.len_utf16();
        if units + w > max_utf16 {
            break;
        }
        units += w;
        end = idx + ch.len_utf8();
    }
    &s[..end]
}

/// Return only a structurally closed prefix suitable for `sendRichMessageDraft`.
pub fn safe_rich_draft_prefix(markdown: &str) -> Option<String> {
    let trimmed = markdown.trim();
    if trimmed.is_empty() {
        return None;
    }
    let source = slice_utf16_prefix(trimmed, TELEGRAM_RICH_MESSAGE_LIMIT);
    let safe_end = safe_rich_draft_end(source);
    let prefix = source[..safe_end].trim_end();
    if LETTER_OR_NUMBER_RE.is_match(prefix) {
        return Some(prefix.to_owned());
    }
    let mut cursor = source.len();
    while let Some(pos) = source[..cursor].rfind(' ') {
        if pos == 0 {
            break;
        }
        let candidate = source[..pos].trim_end();
        if LETTER_OR_NUMBER_RE.is_match(candidate) && safe_rich_draft_end(candidate) == candidate.len() {
            return Some(candidate.to_owned());
        }
        cursor = pos;
    }
    None
}

fn rich_blocks(markdown: &str) -> Vec<String> {
    let mut result = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut fence: Option<(char, usize)> = None;
    for line in markdown.split('\n') {
        let opening = opening_fence_marker(line);
        if fence.is_none() && line.trim().is_empty() {
            if !current.is_empty() {
                result.push(current.join("\n"));
                current.clear();
            }
            continue;
        }
        current.push(line);
        if fence.is_none() {
            if let Some(f) = opening {
                fence = Some(f);
            }
        } else if let Some((marker, length)) = fence
            && is_closing_fence(line, marker, length)
        {
            fence = None;
        }
    }
    if !current.is_empty() {
        result.push(current.join("\n"));
    }
    result
}

fn is_list_quote_or_table_line(line: &str) -> bool {
    let s = line.trim_start();
    if s.starts_with("- ") || s.starts_with("* ") || s.starts_with("+ ") || s.starts_with("> ") || s.starts_with('|') {
        return true;
    }
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && s[digits..].starts_with(". ")
}

fn rich_block_count(markdown: &str) -> usize {
    rich_blocks(markdown)
        .into_iter()
        .map(|block| {
            if opening_fence_marker(&block).is_some() {
                return 1;
            }
            let lines: Vec<&str> = block.split('\n').filter(|l| !l.trim().is_empty()).collect();
            if lines.iter().any(|l| is_list_quote_or_table_line(l)) { lines.len().max(1) } else { 1 }
        })
        .sum()
}

fn split_rich_content<F>(content: &str, limit: usize, wrap: F) -> Vec<String>
where
    F: Fn(&str) -> String,
{
    let mut chunks = Vec::new();
    let mut remaining = content;
    while utf16_len(remaining) > limit {
        // A break may sit exactly at the limit: the text before it still fits.
        let window = slice_utf16_prefix(remaining, limit + 1);
        let after = |needle: &str| window.rfind(needle).filter(|&at| at > 0).map(|at| at + needle.len());
        let split_at = after("\n\n").or_else(|| after("\n")).or_else(|| after(" ")).unwrap_or_else(|| {
            let hard = slice_utf16_prefix(remaining, limit).len();
            if hard > 0 { hard } else { remaining.chars().next().map_or(remaining.len(), char::len_utf8) }
        });
        chunks.push(wrap(&remaining[..split_at]));
        remaining = &remaining[split_at..];
    }
    if !remaining.is_empty() {
        chunks.push(wrap(remaining));
    }
    chunks
}

fn split_long_fence(block: &str) -> Option<Vec<String>> {
    let lines: Vec<&str> = block.split('\n').collect();
    if lines.len() < 2 {
        return None;
    }
    let opening = lines[0];
    let (marker, len) = opening_fence_marker(opening)?;
    let closing = *lines.last()?;
    if !is_closing_fence(closing, marker, len) {
        return None;
    }
    let overhead = utf16_len(opening) + utf16_len(closing) + 2;
    if TELEGRAM_RICH_MESSAGE_LIMIT <= overhead {
        return None;
    }
    let limit = TELEGRAM_RICH_MESSAGE_LIMIT - overhead;
    let body = lines[1..lines.len() - 1].join("\n");
    Some(split_rich_content(&body, limit, |value| {
        if value.ends_with('\n') {
            format!("{opening}\n{value}{closing}")
        } else {
            format!("{opening}\n{value}\n{closing}")
        }
    }))
}

fn split_long_rich_block(block: &str) -> Vec<String> {
    if utf16_len(block) <= TELEGRAM_RICH_MESSAGE_LIMIT && rich_block_count(block) <= TELEGRAM_RICH_BLOCK_LIMIT {
        return vec![block.to_owned()];
    }
    if let Some(fenced) = split_long_fence(block) {
        return fenced;
    }
    for wrapper in ["**", "__", "~~", "`", "*", "_"] {
        if block.starts_with(wrapper) && block.ends_with(wrapper) && block.len() > wrapper.len() * 2 {
            let inner = &block[wrapper.len()..block.len() - wrapper.len()];
            return split_rich_content(inner, TELEGRAM_RICH_MESSAGE_LIMIT - wrapper.len() * 2, |v| {
                format!("{wrapper}{v}{wrapper}")
            });
        }
    }
    split_rich_content(block, TELEGRAM_RICH_MESSAGE_LIMIT, |v| v.trim().to_owned())
}

/// Split native Rich Markdown without breaking fenced code blocks or top-level inline wrappers.
pub fn chunk_rich_markdown(markdown: &str) -> Vec<String> {
    let normalized = markdown.replace("\r\n", "\n");
    let normalized = normalized.trim();
    if normalized.is_empty() {
        return Vec::new();
    }
    if rich_block_count(normalized) <= TELEGRAM_RICH_BLOCK_LIMIT && utf16_len(normalized) <= TELEGRAM_RICH_MESSAGE_LIMIT
    {
        return vec![normalized.to_owned()];
    }

    let mut chunks = Vec::new();
    let mut current = String::new();
    let mut blocks = 0usize;
    for raw_block in rich_blocks(normalized) {
        for block in split_long_rich_block(&raw_block) {
            let block_count = rich_block_count(&block);
            let block_len = utf16_len(&block);
            let candidate_len = if current.is_empty() { block_len } else { utf16_len(&current) + 2 + block_len };
            if candidate_len <= TELEGRAM_RICH_MESSAGE_LIMIT && blocks + block_count <= TELEGRAM_RICH_BLOCK_LIMIT {
                if !current.is_empty() {
                    current.push_str("\n\n");
                }
                current.push_str(&block);
                blocks += block_count;
                continue;
            }
            if !current.is_empty() {
                chunks.push(current.trim_end().to_owned());
            }
            current = block;
            blocks = block_count;
        }
    }
    if !current.is_empty() {
        chunks.push(current.trim_end().to_owned());
    }
    chunks
}

fn escape_html(text: &str) -> String {
    text.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

fn escape_href(url: &str) -> String {
    url.replace('"', "&quot;")
}

fn convert_fenced_block(raw: &str) -> String {
    static FENCE_RE: OnceLock<Regex> = OnceLock::new();
    let re = FENCE_RE.get_or_init(|| static_regex(r"(?s)^```([A-Za-z0-9_]*)\n?(.*?)```$"));
    let (lang, code) = if let Some(caps) = re.captures(raw) {
        (caps.get(1).map(|m| m.as_str()).unwrap_or(""), caps.get(2).map(|m| m.as_str()).unwrap_or(""))
    } else {
        let stripped = raw.strip_prefix("```").unwrap_or(raw).strip_suffix("```").unwrap_or(raw);
        ("", stripped)
    };
    let code = code.strip_suffix('\n').unwrap_or(code);
    let escaped = escape_html(code);
    if !lang.is_empty() {
        format!("<pre><code class=\"language-{}\">{escaped}</code></pre>", escape_html(lang))
    } else {
        format!("<pre>{escaped}</pre>")
    }
}

fn replace_single_delim(input: &str, delim: char, open_tag: &str, close_tag: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == delim && (i == 0 || chars[i - 1] != delim) && (i + 1 >= chars.len() || chars[i + 1] != delim) {
            // Find matching closing single delim (non-empty inner).
            let mut j = i + 1;
            let mut found = None;
            while j < chars.len() {
                if chars[j] == delim && chars[j - 1] != delim && (j + 1 >= chars.len() || chars[j + 1] != delim) {
                    if j > i + 1 {
                        found = Some(j);
                    }
                    break;
                }
                j += 1;
            }
            if let Some(end) = found {
                out.push_str(open_tag);
                for &c in &chars[i + 1..end] {
                    out.push(c);
                }
                out.push_str(close_tag);
                i = end + 1;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn convert_inline(markdown: &str) -> String {
    static FENCED_INLINE_RE: OnceLock<Regex> = OnceLock::new();
    static CODE_INLINE_RE: OnceLock<Regex> = OnceLock::new();
    static BOLD_STAR_RE: OnceLock<Regex> = OnceLock::new();
    static BOLD_UNDER_RE: OnceLock<Regex> = OnceLock::new();
    static STRIKE_RE: OnceLock<Regex> = OnceLock::new();
    static LINK_RE: OnceLock<Regex> = OnceLock::new();
    static SENTINEL_RE: OnceLock<Regex> = OnceLock::new();

    let fenced_re = FENCED_INLINE_RE.get_or_init(|| static_regex(r"(?s)```.*?```"));
    let code_re = CODE_INLINE_RE.get_or_init(|| static_regex(r"`([^`]+)`"));
    let bold_star = BOLD_STAR_RE.get_or_init(|| static_regex(r"\*\*(.+?)\*\*"));
    let bold_under = BOLD_UNDER_RE.get_or_init(|| static_regex(r"__(.+?)__"));
    let strike_re = STRIKE_RE.get_or_init(|| static_regex(r"~~(.+?)~~"));
    let link_re = LINK_RE.get_or_init(|| static_regex(r"\[([^\]]+)\]\((https?://[^\s)]+)\)"));
    let sentinel_re =
        SENTINEL_RE.get_or_init(|| static_regex(&format!("{CODE_SPAN_SENTINEL}CODESPAN([0-9]+){CODE_SPAN_SENTINEL}")));

    let mut code_spans: Vec<String> = Vec::new();
    let working = fenced_re
        .replace_all(markdown, |caps: &regex::Captures<'_>| {
            let idx = code_spans.len();
            code_spans.push(caps[0].to_owned());
            format!("{CODE_SPAN_SENTINEL}CODESPAN{idx}{CODE_SPAN_SENTINEL}")
        })
        .into_owned();

    let working = code_re
        .replace_all(&working, |caps: &regex::Captures<'_>| {
            let idx = code_spans.len();
            code_spans.push(format!("<code>{}</code>", escape_html(&caps[1])));
            format!("{CODE_SPAN_SENTINEL}CODESPAN{idx}{CODE_SPAN_SENTINEL}")
        })
        .into_owned();

    let working = escape_html(&working);
    let working = bold_star.replace_all(&working, "<b>$1</b>").into_owned();
    let working = bold_under.replace_all(&working, "<b>$1</b>").into_owned();
    let working = replace_single_delim(&working, '*', "<i>", "</i>");
    let working = replace_single_delim(&working, '_', "<i>", "</i>");
    let working = strike_re.replace_all(&working, "<s>$1</s>").into_owned();
    let working = link_re
        .replace_all(&working, |caps: &regex::Captures<'_>| {
            format!("<a href=\"{}\">{}</a>", escape_href(&caps[2]), &caps[1])
        })
        .into_owned();

    sentinel_re
        .replace_all(&working, |caps: &regex::Captures<'_>| {
            let idx: usize = caps[1].parse().unwrap_or(usize::MAX);
            match code_spans.get(idx) {
                Some(span) if span.starts_with("```") => convert_fenced_block(span),
                Some(span) => span.clone(),
                None => String::new(),
            }
        })
        .into_owned()
}

/// Convert a Markdown string to Telegram HTML.
pub fn markdown_to_telegram_html(markdown: &str) -> String {
    static FENCE_OPEN_RE: OnceLock<Regex> = OnceLock::new();
    static HEADING_RE: OnceLock<Regex> = OnceLock::new();
    static HR_RE: OnceLock<Regex> = OnceLock::new();

    let fence_open = FENCE_OPEN_RE.get_or_init(|| static_regex(r"^(`{3,})"));
    let heading_re = HEADING_RE.get_or_init(|| static_regex(r"^(#{1,6})\s+(.*)$"));
    let hr_re = HR_RE.get_or_init(|| static_regex(r"^(-{3,}|\*{3,}|_{3,})\s*$"));

    let mut output: Vec<String> = Vec::new();
    let mut in_fenced_block = false;
    let mut fence_marker_len = 0usize;
    let mut code_lines: Vec<&str> = Vec::new();

    for line in markdown.split('\n') {
        if !in_fenced_block && let Some(caps) = fence_open.captures(line) {
            in_fenced_block = true;
            fence_marker_len = caps[1].len();
            code_lines = vec![line];
            continue;
        }
        if in_fenced_block {
            code_lines.push(line);
            let trimmed = line.trim();
            if trimmed.len() >= fence_marker_len && trimmed.bytes().all(|b| b == b'`') {
                in_fenced_block = false;
                output.push(convert_fenced_block(&code_lines.join("\n")));
            }
            continue;
        }
        if let Some(caps) = heading_re.captures(line) {
            output.push(format!("<b>{}</b>", convert_inline(&caps[2])));
            continue;
        }
        if let Some(rest) = line.strip_prefix("> ") {
            output.push(format!("<blockquote>{}</blockquote>", convert_inline(rest)));
            continue;
        }
        if hr_re.is_match(line) {
            output.push("\n\u{2500}\u{2500}\u{2500}\u{2500}\u{2500}\n".to_owned());
            continue;
        }
        if line.trim().is_empty() {
            output.push(String::new());
            continue;
        }
        output.push(convert_inline(line));
    }

    if in_fenced_block {
        output.push(convert_fenced_block(&code_lines.join("\n")));
    }

    output.join("\n").trim().to_owned()
}

struct TelegramHtmlTag {
    name: String,
    opening: String,
    closing_bytes: usize,
    parent: Option<Arc<TelegramHtmlTag>>,
}

#[derive(Clone)]
struct TelegramHtmlBoundary {
    offset: usize,
    tag: Option<Arc<TelegramHtmlTag>>,
}

fn close_telegram_tags(mut tag: Option<&TelegramHtmlTag>) -> String {
    let mut closing = String::new();
    while let Some(t) = tag {
        closing.push_str("</");
        closing.push_str(&t.name);
        closing.push('>');
        tag = t.parent.as_deref();
    }
    closing
}

fn reopen_telegram_tags(mut tag: Option<&TelegramHtmlTag>) -> String {
    let mut openings = Vec::new();
    while let Some(t) = tag {
        openings.push(t.opening.as_str());
        tag = t.parent.as_deref();
    }
    openings.reverse();
    openings.concat()
}

fn decode_telegram_entity(entity: &str) -> String {
    if let Some(rest) = entity.strip_prefix('#') {
        let code_point = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
            u32::from_str_radix(hex.trim_start_matches('0'), 16)
                .ok()
                .or_else(|| if hex.chars().all(|c| c == '0') { Some(0) } else { None })
        } else {
            let trimmed = rest.trim_start_matches('0');
            if trimmed.is_empty() { Some(0) } else { trimmed.parse::<u32>().ok() }
        };
        return code_point.and_then(char::from_u32).map(|c| c.to_string()).unwrap_or_else(|| "\u{FFFD}".to_owned());
    }
    match entity {
        "amp" => "&".to_owned(),
        "lt" => "<".to_owned(),
        "gt" => ">".to_owned(),
        "quot" => "\"".to_owned(),
        _ => format!("&{entity};"),
    }
}

fn decode_telegram_text(text: &str) -> String {
    static ENTITY_RE: OnceLock<Regex> = OnceLock::new();
    let re = ENTITY_RE.get_or_init(|| static_regex(r"&(amp|lt|gt|quot|#[0-9]+|#x[0-9a-fA-F]+);"));
    re.replace_all(text, |caps: &regex::Captures<'_>| decode_telegram_entity(&caps[1])).into_owned()
}

fn plain_telegram_html(html: &str) -> String {
    static ANCHOR_RE: OnceLock<Regex> = OnceLock::new();
    static TAG_RE: OnceLock<Regex> = OnceLock::new();
    let anchor_re = ANCHOR_RE.get_or_init(|| static_regex(r#"(?s)<a href="([^"]*)">(.*?)</a>"#));
    let tag_re = TAG_RE.get_or_init(|| static_regex(r"<[^>]*>"));

    let plain = anchor_re.replace_all(html, |caps: &regex::Captures<'_>| {
        let destination = &caps[1];
        let label = &caps[2];
        let rendered_label = decode_telegram_text(&tag_re.replace_all(label, ""));
        if rendered_label == decode_telegram_text(destination) {
            label.to_owned()
        } else {
            format!("{label} ({destination})")
        }
    });
    let stripped = tag_re.replace_all(&plain, "");
    escape_html(&decode_telegram_text(&stripped))
}

/// Extended grapheme clusters (UAX #29), as `Intl.Segmenter` draws them.
static GRAPHEME_RE: LazyLock<Regex> = LazyLock::new(|| {
    // GB9c: the scripts whose conjuncts stay whole, as in `Indic_Conjunct_Break`.
    let linker = r"\x{94D}\x{9CD}\x{ACD}\x{B4D}\x{C4D}\x{D4D}";
    let consonant = r"[\x{915}-\x{939}\x{958}-\x{95F}\x{978}-\x{97F}\x{995}-\x{9A8}\x{9AA}-\x{9B0}\x{9B2}\x{9B6}-\x{9B9}\x{9DC}\x{9DD}\x{9DF}\x{9F0}\x{9F1}\x{A95}-\x{AA8}\x{AAA}-\x{AB0}\x{AB2}\x{AB3}\x{AB5}-\x{AB9}\x{AF9}\x{B15}-\x{B28}\x{B2A}-\x{B30}\x{B32}\x{B33}\x{B35}-\x{B39}\x{B5C}\x{B5D}\x{B5F}\x{B71}\x{C15}-\x{C28}\x{C2A}-\x{C39}\x{C58}-\x{C5A}\x{D15}-\x{D3A}]";
    let extend = r"[\p{gcb=Extend}\x{200D}]";
    let conjunct = format!("{consonant}(?:{extend}*[{linker}]{extend}*{consonant})+");
    let hangul = r"\p{gcb=L}*(?:\p{gcb=V}+|\p{gcb=LV}\p{gcb=V}*|\p{gcb=LVT})\p{gcb=T}*|\p{gcb=L}+|\p{gcb=T}+";
    let pictographs = r"\p{Extended_Pictographic}(?:\p{gcb=Extend}*\x{200D}\p{Extended_Pictographic})*";
    let core = format!(r"{conjunct}|{hangul}|\p{{gcb=RI}}{{2}}|{pictographs}|[^\p{{gcb=Control}}\r\n]");
    static_regex(&format!(r"(?s)\r\n|\p{{gcb=Prepend}}*(?:{core})[\p{{gcb=Extend}}\x{{200D}}\p{{gcb=SpacingMark}}]*|."))
});

/// The grapheme boundaries inside `text`, in UTF-16 code units.
fn grapheme_utf16_boundaries(text: &str) -> Vec<usize> {
    let mut at = 0;
    GRAPHEME_RE
        .find_iter(text)
        .map(|cluster| {
            let start = at;
            at += utf16_len(cluster.as_str());
            start
        })
        .filter(|&start| start > 0)
        .collect()
}

enum HtmlToken<'a> {
    Tag { raw: &'a str, closing: bool, name: &'a str, end: usize },
    Entity { raw: &'a str, entity: &'a str, end: usize },
    Char { raw: &'a str, end: usize },
}

fn next_html_token(html: &str, offset: usize) -> Option<HtmlToken<'_>> {
    if offset >= html.len() {
        return None;
    }
    let slice = &html[offset..];
    if slice.starts_with('<')
        && let Some(close_rel) = slice.find('>')
    {
        let raw = &slice[..=close_rel];
        let inner = &raw[1..raw.len() - 1];
        if !inner.contains('<') {
            let (closing, rest) = match inner.strip_prefix('/') {
                Some(r) => (true, r),
                None => (false, inner),
            };
            let name_end = rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len());
            let name = &rest[..name_end];
            let valid_tag = matches!(name, "b" | "i" | "s" | "u" | "a" | "pre" | "code" | "blockquote");
            if valid_tag && (!closing || name_end == rest.len()) {
                return Some(HtmlToken::Tag { raw, closing, name, end: offset + close_rel + 1 });
            }
        }
    }
    if slice.starts_with('&')
        && let Some(semi_rel) = slice.find(';')
    {
        let entity = &slice[1..semi_rel];
        let valid_entity = matches!(entity, "amp" | "lt" | "gt" | "quot")
            || entity.strip_prefix('#').is_some_and(|rest| {
                if let Some(hex) = rest.strip_prefix('x') {
                    !hex.is_empty() && hex.bytes().all(|b| b.is_ascii_hexdigit())
                } else {
                    !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit())
                }
            });
        if valid_entity {
            return Some(HtmlToken::Entity { raw: &slice[..=semi_rel], entity, end: offset + semi_rel + 1 });
        }
    }
    let ch = slice.chars().next()?;
    let end = offset + ch.len_utf8();
    Some(HtmlToken::Char { raw: &html[offset..end], end })
}

/// Split the restricted HTML emitted by [`markdown_to_telegram_html`] within Telegram's
/// UTF-16 parsed-text limit and serialized UTF-8 byte limit.
pub fn chunk_for_telegram(html: &str) -> Vec<String> {
    let limit = TELEGRAM_MESSAGE_LIMIT - CHUNK_HEADROOM;
    let utf16_len: usize = html.chars().map(char::len_utf16).sum();
    if utf16_len <= limit && html.len() <= TELEGRAM_HTML_BYTE_LIMIT {
        return if html.is_empty() { Vec::new() } else { vec![html.to_owned()] };
    }

    let mut chunks = Vec::new();
    let mut start = 0usize;
    let mut tag: Option<Arc<TelegramHtmlTag>> = None;

    while start < html.len() {
        let prefix = reopen_telegram_tags(tag.as_deref());
        let mut offset = start;
        let mut length = 0usize;
        let mut bytes = prefix.len();
        let mut visible = String::new();
        let mut boundaries: Vec<Option<TelegramHtmlBoundary>> = vec![None; limit + 2];
        let mut grapheme: Option<TelegramHtmlBoundary> = None;
        let mut line: Option<TelegramHtmlBoundary> = None;
        let mut paragraph: Option<TelegramHtmlBoundary> = None;
        let mut previous_newline = false;

        while let Some(tok) = next_html_token(html, offset) {
            let (raw, next_end, is_tag, character, next_tag) = match tok {
                HtmlToken::Tag { raw, closing, name, end } => {
                    let nt = if closing {
                        if tag.as_deref().is_some_and(|t| t.name == name) {
                            tag.as_ref().and_then(|t| t.parent.clone())
                        } else {
                            tag.clone()
                        }
                    } else {
                        let parent_closing = tag.as_deref().map_or(0, |t| t.closing_bytes);
                        Some(Arc::new(TelegramHtmlTag {
                            name: name.to_owned(),
                            opening: raw.to_owned(),
                            closing_bytes: parent_closing + name.len() + 3,
                            parent: tag.clone(),
                        }))
                    };
                    (raw, end, true, String::new(), nt)
                }
                HtmlToken::Entity { raw, entity, end } => {
                    (raw, end, false, decode_telegram_entity(entity), tag.clone())
                }
                HtmlToken::Char { raw, end } => (raw, end, false, raw.to_owned(), tag.clone()),
            };

            let width: usize = character.chars().map(char::len_utf16).sum();
            let token_bytes = raw.len();
            let closing_bytes = next_tag.as_deref().map_or(0, |t| t.closing_bytes);
            let exceeds_byte_limit = bytes + token_bytes + closing_bytes > TELEGRAM_HTML_BYTE_LIMIT;

            if length + width > limit || exceeds_byte_limit {
                if length == 0 {
                    return chunk_for_telegram(&plain_telegram_html(html));
                }
                let lookahead_char = if is_tag {
                    let mut scan = next_end;
                    let mut found = String::new();
                    while let Some(la) = next_html_token(html, scan) {
                        match la {
                            HtmlToken::Tag { end, .. } => scan = end,
                            HtmlToken::Entity { entity, .. } => {
                                found = decode_telegram_entity(entity);
                                break;
                            }
                            HtmlToken::Char { raw, .. } => {
                                found = raw.to_owned();
                                break;
                            }
                        }
                    }
                    found
                } else {
                    character
                };
                let mut combined = visible.clone();
                combined.push_str(&lookahead_char);
                for idx in grapheme_utf16_boundaries(&combined) {
                    if idx > 0
                        && idx <= length
                        && let Some(b) = boundaries.get(idx).and_then(|b| b.clone())
                    {
                        grapheme = Some(b);
                    }
                }
                if exceeds_byte_limit && grapheme.is_none() {
                    return chunk_for_telegram(&plain_telegram_html(html));
                }
                break;
            }

            offset = next_end;
            length += width;
            visible.push_str(&character);
            bytes += token_bytes;
            tag = next_tag;
            if length < boundaries.len() {
                boundaries[length] = Some(TelegramHtmlBoundary { offset, tag: tag.clone() });
            }
            if raw == "\n" {
                let b = TelegramHtmlBoundary { offset, tag: tag.clone() };
                if previous_newline {
                    paragraph = Some(b.clone());
                }
                line = Some(b);
            }
            previous_newline = raw == "\n";
        }

        if offset < html.len()
            && let Some(boundary) = paragraph.or(line).or(grapheme)
        {
            offset = boundary.offset;
            tag = boundary.tag;
        }
        chunks.push(format!("{prefix}{}{}", &html[start..offset], close_telegram_tags(tag.as_deref())));
        start = offset;
    }

    chunks
}
