//! Quotes of a message or a file, and how the next message carries them (`renderer/lib/text-quote.ts`,
//! `text-quote-parse.ts`, `text-quote-delivery.ts`).
//!
//! Lengths are counted in UTF-16 units, as in Electron. A cut never splits a character.

use crate::text::{clipped_unicode_with, collapse_whitespace, len16, trim};

/// `MAX_QUOTES_PER_MESSAGE`.
pub const MAX_QUOTES_PER_MESSAGE: usize = 10;
/// `MAX_QUOTE_EXCERPT_CHARS`.
pub const MAX_QUOTE_EXCERPT_CHARS: usize = 8_000;
/// `MAX_QUOTES_TOTAL_BYTES`.
pub const MAX_QUOTES_TOTAL_BYTES: usize = 128 * 1024;
/// `TEXT_QUOTE_TRUNCATION_MARKER`.
pub const TEXT_QUOTE_TRUNCATION_MARKER: &str = "… [truncated]";
/// `TEXT_QUOTE_UNAVAILABLE`.
pub const TEXT_QUOTE_UNAVAILABLE: &str = "The chat composer isn't available to receive this quote right now.";

const QUOTED_EXCERPTS_OPEN: &str = "<quoted-excerpts>\n";
const QUOTED_EXCERPTS_CLOSE: &str = "\n</quoted-excerpts>";

/// Whose message a quote is from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteRole {
    Assistant,
    User,
}

/// `TextQuoteSource`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuoteSource {
    Message { role: QuoteRole, message_id: Option<String> },
    File { path: String },
}

impl QuoteSource {
    /// `quoteSourceLabel`: the file's name, or who wrote the message.
    pub fn label(&self) -> String {
        match self {
            Self::File { path } => {
                let path = path.replace('\\', "/");
                match path.rsplit('/').next() {
                    Some(name) if !name.is_empty() => name.to_owned(),
                    _ => path,
                }
            }
            Self::Message { role, .. } => role.label().to_owned(),
        }
    }

    /// `quoteSourceDetail`: the file's whole path, or who wrote the message.
    pub fn detail(&self) -> &str {
        match self {
            Self::File { path } => path,
            Self::Message { role, .. } => role.label(),
        }
    }
}

impl QuoteRole {
    fn label(self) -> &'static str {
        match self {
            Self::Assistant => "Assistant reply",
            Self::User => "Your message",
        }
    }
}

/// `TextQuoteInput`: selected text on its way to the composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextQuoteInput {
    pub source: QuoteSource,
    pub text: String,
}

/// `TextQuote`: a quote in a draft or in a sent message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TextQuote {
    pub id: String,
    pub source: QuoteSource,
    pub text: String,
    pub truncated: bool,
}

impl TextQuote {
    /// `textQuoteDedupKey`: the same text from the same place.
    pub(crate) fn is_same_as(&self, other: &Self) -> bool {
        self.source == other.source && self.text == other.text
    }

    /// `quotePreviewLine(quote.text)`.
    pub fn preview_line(&self) -> String {
        trim(&collapse_whitespace(&self.text)).to_owned()
    }
}

/// Why a quote was not added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuoteRefusal {
    /// Nothing but white space was selected.
    Empty,
    /// The message holds [`MAX_QUOTES_PER_MESSAGE`] already.
    Limit,
    /// All quotes together would pass [`MAX_QUOTES_TOTAL_BYTES`].
    Budget,
}

impl QuoteRefusal {
    /// What the composer says; nothing for an empty selection.
    pub fn message(self) -> Option<String> {
        match self {
            Self::Empty => None,
            Self::Limit => Some(format!("Up to {MAX_QUOTES_PER_MESSAGE} quotes per message.")),
            Self::Budget => Some("This message has reached the quoted text size limit.".to_owned()),
        }
    }
}

/// What became of an accepted quote.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuoteAdded {
    /// It is the last of the message's quotes.
    New(TextQuote),
    /// The message holds this one already.
    Duplicate(TextQuote),
}

/// `normalizeQuotedText`: the text to quote, and whether it was cut.
pub fn normalize_quoted_text(raw: &str) -> (String, bool) {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let text = trim(&normalized);
    if len16(text) <= MAX_QUOTE_EXCERPT_CHARS {
        return (text.to_owned(), false);
    }
    let gap = if text.contains('\n') { '\n' } else { ' ' };
    let budget = MAX_QUOTE_EXCERPT_CHARS - 1 - len16(TEXT_QUOTE_TRUNCATION_MARKER);
    let kept = clipped_unicode_with(text, budget, "");
    let kept = kept.trim_end_matches(aiden_shared::js::is_js_whitespace);
    (format!("{kept}{gap}{TEXT_QUOTE_TRUNCATION_MARKER}"), true)
}

/// `materializeTextQuoteDraft`: adds the quote as `id`, unless the message has it already.
///
/// # Errors
/// Why nothing was added.
pub fn add_text_quote(
    quotes: &mut Vec<TextQuote>,
    input: TextQuoteInput,
    id: &str,
) -> Result<QuoteAdded, QuoteRefusal> {
    let (text, truncated) = normalize_quoted_text(&input.text);
    if text.is_empty() {
        return Err(QuoteRefusal::Empty);
    }
    let source = match input.source {
        QuoteSource::Message { role, message_id } => {
            QuoteSource::Message { role, message_id: message_id.filter(|id| !id.is_empty()) }
        }
        file => file,
    };
    let quote = TextQuote { id: id.to_owned(), source, text, truncated };
    if let Some(known) = quotes.iter().find(|known| known.is_same_as(&quote)) {
        return Ok(QuoteAdded::Duplicate(known.clone()));
    }
    if quotes.len() >= MAX_QUOTES_PER_MESSAGE {
        return Err(QuoteRefusal::Limit);
    }
    quotes.push(quote.clone());
    if text_quotes_serialized_bytes(quotes) > MAX_QUOTES_TOTAL_BYTES {
        quotes.pop();
        return Err(QuoteRefusal::Budget);
    }
    Ok(QuoteAdded::New(quote))
}

/// `mergeFailedSendQuotes`: the ones that were sent first, then those added since, as far as they
/// fit in one message.
pub fn merge_failed_send_quotes(submitted: &[TextQuote], current: &[TextQuote]) -> Vec<TextQuote> {
    let mut merged: Vec<TextQuote> = Vec::new();
    for quote in submitted.iter().chain(current) {
        if merged.iter().any(|kept| kept.is_same_as(quote)) {
            continue;
        }
        if merged.len() >= MAX_QUOTES_PER_MESSAGE {
            break;
        }
        merged.push(quote.clone());
        if text_quotes_serialized_bytes(&merged) > MAX_QUOTES_TOTAL_BYTES {
            merged.pop();
            break;
        }
    }
    merged
}

/// `textQuotesSerializedBytes`.
pub fn text_quotes_serialized_bytes(quotes: &[TextQuote]) -> usize {
    format_text_quotes_for_prompt(quotes, "").len()
}

/// `formatTextQuotesForPrompt`: the message with the quotes in a block before the person's words.
pub fn format_text_quotes_for_prompt(quotes: &[TextQuote], prompt: &str) -> String {
    if quotes.is_empty() {
        return prompt.to_owned();
    }
    let blocks: Vec<String> = quotes
        .iter()
        .map(|quote| {
            let source = match &quote.source {
                QuoteSource::File { path } => format!("source=\"file\" path=\"{}\"", escape_attribute(path)),
                QuoteSource::Message { role: QuoteRole::Assistant, .. } => "source=\"assistant\"".to_owned(),
                QuoteSource::Message { role: QuoteRole::User, .. } => "source=\"user\"".to_owned(),
            };
            let truncated = if quote.truncated { " truncated=\"true\"" } else { "" };
            format!("<quote {source}{truncated}>\n{}\n</quote>", quote.text.replace("</", "<\\/"))
        })
        .collect();
    let block = format!("{QUOTED_EXCERPTS_OPEN}{}{QUOTED_EXCERPTS_CLOSE}", blocks.join("\n"));
    if prompt.is_empty() { block } else { format!("{block}\n\n{prompt}") }
}

fn escape_attribute(value: &str) -> String {
    value.replace('&', "&amp;").replace('"', "&quot;").replace('<', "&lt;").replace('>', "&gt;")
}

fn unescape_attribute(value: &str) -> String {
    value.replace("&gt;", ">").replace("&lt;", "<").replace("&quot;", "\"").replace("&amp;", "&")
}

/// `extractLeadingTextQuotes`: the quotes a message begins with, and the text after them. A block
/// that [`format_text_quotes_for_prompt`] could not have written is the person's own text.
pub fn extract_leading_text_quotes(content: &str) -> (Vec<TextQuote>, &str) {
    leading_text_quotes(content).unwrap_or((Vec::new(), content))
}

fn leading_text_quotes(content: &str) -> Option<(Vec<TextQuote>, &str)> {
    let (block, rest) = content.strip_prefix(QUOTED_EXCERPTS_OPEN)?.split_once(QUOTED_EXCERPTS_CLOSE)?;
    let mut blocks: Vec<&str> = block.split("\n</quote>\n").collect();
    let last = blocks.pop()?.strip_suffix("\n</quote>")?;
    blocks.push(last);
    let quotes: Option<Vec<TextQuote>> =
        blocks.into_iter().enumerate().map(|(index, quote)| parse_quote(index, quote)).collect();
    let body = rest.strip_prefix("\n\n").or_else(|| rest.strip_prefix('\n')).unwrap_or(rest);
    Some((quotes?, body))
}

/// `QUOTE_BLOCK_PATTERN`, for a quote without its closing tag.
fn parse_quote(index: usize, quote: &str) -> Option<TextQuote> {
    let (kind, rest) = quote.strip_prefix("<quote source=\"")?.split_once('"')?;
    let (path, rest) = match rest.strip_prefix(" path=\"") {
        Some(rest) => {
            let (path, rest) = rest.split_once('"')?;
            (path, rest)
        }
        None => ("", rest),
    };
    let without_mark = rest.strip_prefix(" truncated=\"true\"");
    let source = match kind {
        "assistant" => QuoteSource::Message { role: QuoteRole::Assistant, message_id: None },
        "user" => QuoteSource::Message { role: QuoteRole::User, message_id: None },
        "file" if !path.is_empty() => QuoteSource::File { path: unescape_attribute(path) },
        _ => return None,
    };
    Some(TextQuote {
        id: format!("transcript-quote-{index}"),
        source,
        text: without_mark.unwrap_or(rest).strip_prefix(">\n")?.replace("<\\/", "</"),
        truncated: without_mark.is_some(),
    })
}
