//! port-of: renderer/lib/text-quote.test.ts

use aiden_composer_core::draft_store::{DraftChips, guidance_without_chips};
use aiden_composer_core::text_quotes::{
    MAX_QUOTE_EXCERPT_CHARS, MAX_QUOTES_PER_MESSAGE, MAX_QUOTES_TOTAL_BYTES, QuoteAdded, QuoteRefusal, QuoteRole,
    QuoteSource, TEXT_QUOTE_TRUNCATION_MARKER, TextQuote, TextQuoteInput, add_text_quote, extract_leading_text_quotes,
    format_text_quotes_for_prompt, merge_failed_send_quotes, normalize_quoted_text, text_quotes_serialized_bytes,
};
use pretty_assertions::assert_eq;

fn message(role: QuoteRole, id: Option<&str>) -> QuoteSource {
    QuoteSource::Message { role, message_id: id.map(str::to_owned) }
}

fn file(path: &str) -> QuoteSource {
    QuoteSource::File { path: path.to_owned() }
}

fn quote(id: &str, source: QuoteSource, text: &str) -> TextQuote {
    TextQuote { id: id.to_owned(), source, text: text.to_owned(), truncated: false }
}

fn add(quotes: &mut Vec<TextQuote>, source: QuoteSource, text: &str, id: &str) -> Result<QuoteAdded, QuoteRefusal> {
    add_text_quote(quotes, TextQuoteInput { source, text: text.to_owned() }, id)
}

/// ts: normalizeQuotedText trims whitespace, normalizes CRLF, and truncates oversized excerpts
#[test]
fn normalize_quoted_text_trims_whitespace_normalizes_crlf_and_truncates_oversized_excerpts() {
    assert_eq!(normalize_quoted_text("   \r\n  "), (String::new(), false));
    assert_eq!(normalize_quoted_text("  line 1\r\nline 2  "), ("line 1\nline 2".to_owned(), false));

    let (text, truncated) = normalize_quoted_text(&"a".repeat(MAX_QUOTE_EXCERPT_CHARS + 500));
    assert!(truncated);
    let kept = MAX_QUOTE_EXCERPT_CHARS - 1 - TEXT_QUOTE_TRUNCATION_MARKER.encode_utf16().count();
    assert_eq!(text, format!("{} … [truncated]", "a".repeat(kept)));

    // The marker of a text with lines is on its own line.
    let (text, _) = normalize_quoted_text(&"line\n".repeat(MAX_QUOTE_EXCERPT_CHARS));
    assert!(text.ends_with("\n… [truncated]") && text.encode_utf16().count() <= MAX_QUOTE_EXCERPT_CHARS);
}

/// ts: materializeTextQuoteDraft deduplicates, caps count, and formats source labels
#[test]
fn materialize_text_quote_draft_deduplicates_caps_count_and_formats_source_labels() {
    let reply = || message(QuoteRole::Assistant, Some("m-1"));
    let mut quotes = Vec::new();
    let first = add(&mut quotes, reply(), "Use exponential backoff with jitter.", "q-1");
    assert_eq!(first, Ok(QuoteAdded::New(quote("q-1", reply(), "Use exponential backoff with jitter."))));
    assert_eq!(reply().label(), "Assistant reply");
    assert_eq!(quote("q", reply(), "line 1\n  line 2").preview_line(), "line 1 line 2");

    let again = add(&mut quotes, reply(), "Use exponential backoff with jitter.", "q-2");
    assert!(matches!(again, Ok(QuoteAdded::Duplicate(known)) if known.id == "q-1"));
    assert_eq!(quotes.len(), 1);

    let mut quotes = Vec::new();
    for i in 0..MAX_QUOTES_PER_MESSAGE {
        let added = add(&mut quotes, file(&format!("docs/file-{i}.md")), &format!("Passage {i}"), &format!("q-{i}"));
        assert!(matches!(added, Ok(QuoteAdded::New(_))));
    }
    assert_eq!(quotes[0].source.label(), "file-0.md");
    assert_eq!(quotes[0].source.detail(), "docs/file-0.md");
    assert_eq!(add(&mut quotes, file("docs/extra.md"), "One too many", "q-over"), Err(QuoteRefusal::Limit));
}

/// ts: formatTextQuotesForPrompt and extractLeadingTextQuotes round-trip cleanly with escaping
#[test]
fn format_text_quotes_for_prompt_and_extract_leading_text_quotes_round_trip_cleanly_with_escaping() {
    let reply =
        quote("q-1", message(QuoteRole::Assistant, None), "Handle </quote> and </quoted-excerpts> tags safely.");
    let spec = TextQuote { truncated: true, ..quote("q-2", file("docs/\"quoted\"&spec.md"), "Line 1\nLine 2") };
    let words = "Can we make the jitter cap configurable per tenant?";
    let serialized = format_text_quotes_for_prompt(&[reply.clone(), spec.clone()], words);
    assert_eq!(
        serialized,
        "<quoted-excerpts>\n\
        <quote source=\"assistant\">\nHandle <\\/quote> and <\\/quoted-excerpts> tags safely.\n</quote>\n\
        <quote source=\"file\" path=\"docs/&quot;quoted&quot;&amp;spec.md\" truncated=\"true\">\nLine 1\nLine 2\n</quote>\n\
        </quoted-excerpts>\n\n\
        Can we make the jitter cap configurable per tenant?"
    );

    let (quotes, body) = extract_leading_text_quotes(&serialized);
    assert_eq!(body, words);
    let renamed = |quote: &TextQuote, id: &str| TextQuote { id: id.to_owned(), ..quote.clone() };
    assert_eq!(quotes, [renamed(&reply, "transcript-quote-0"), renamed(&spec, "transcript-quote-1")]);

    // Quote-only message round-trips with empty body.
    let (quotes, body) = extract_leading_text_quotes(&serialized[..serialized.len() - words.len()]);
    assert_eq!((quotes.len(), body), (2, ""));

    // Ordinary user messages stay untouched.
    assert_eq!(extract_leading_text_quotes("Plain question"), (Vec::new(), "Plain question"));
}

/// rust-only: only a block this module writes is a block of quotes
#[test]
fn a_block_that_is_not_ours_stays_the_persons_text() {
    for text in [
        "<quoted-excerpts>\nno quote\n</quoted-excerpts>\n\nHi",
        "<quoted-excerpts>\n<quote source=\"file\">\nA file without a path\n</quote>\n</quoted-excerpts>",
        "<quoted-excerpts>\n<quote source=\"robot\">\nWho?\n</quote>\n</quoted-excerpts>",
        "<quoted-excerpts>\n<quote source=\"user\" truncated=\"no\">\nHm\n</quote>\n</quoted-excerpts>",
        "<quoted-excerpts>\n<quote source=\"user\">\nNever closed",
        " <quoted-excerpts>\n<quote source=\"user\">\nLate\n</quote>\n</quoted-excerpts>",
    ] {
        assert_eq!(extract_leading_text_quotes(text), (Vec::new(), text));
    }
}

/// rust-only: the size limit counts the text as it is sent
#[test]
fn quotes_stop_at_the_size_limit_and_come_back_after_a_failed_send_as_far_as_they_fit() {
    let long = |i: usize| format!("{i}{}", "ä€".repeat(MAX_QUOTE_EXCERPT_CHARS / 2 - 1));
    let mut quotes = Vec::new();
    let refused = (0..MAX_QUOTES_PER_MESSAGE)
        .find_map(|i| add(&mut quotes, file(&format!("{i}")), &long(i), &format!("q-{i}")).err());
    assert_eq!(refused, Some(QuoteRefusal::Budget));
    let size = text_quotes_serialized_bytes(&quotes);
    assert!(size <= MAX_QUOTES_TOTAL_BYTES && size + long(0).len() > MAX_QUOTES_TOTAL_BYTES);

    let since = [quotes[0].clone(), quote("later", message(QuoteRole::User, None), &long(9))];
    assert_eq!(merge_failed_send_quotes(&quotes, &since), quotes);
    let small = quote("small", message(QuoteRole::User, None), "Short");
    let merged = merge_failed_send_quotes(&quotes[..1], &[quotes[0].clone(), small.clone()]);
    assert_eq!(merged, [quotes[0].clone(), small]);
}

/// rust-only: guidance the reply never read comes back as words and chips, with an id for each chip
#[test]
fn undelivered_guidance_gives_its_quotes_back() {
    let first = quote("a", message(QuoteRole::Assistant, None), "One");
    let second = quote("b", file("notes.md"), "Two");
    let guidance = [
        format_text_quotes_for_prompt(&[first], "Shorter"),
        "No quote here".to_owned(),
        format_text_quotes_for_prompt(&[second], ""),
    ];
    let (words, mut chips) = guidance_without_chips(&guidance, &DraftChips::default());
    assert_eq!(words, ["Shorter", "No quote here", ""]);
    chips.give_back(&DraftChips {
        quotes: vec![quote("transcript-quote-0", message(QuoteRole::User, None), "Three")],
        ..DraftChips::default()
    });
    let ids: std::collections::BTreeSet<&str> = chips.quotes.iter().map(|quote| quote.id.as_str()).collect();
    assert_eq!((chips.quotes.len(), ids.len()), (3, 3));
}

/// rust-only: a message takes ten quotes. The ones for which there is no room stay in the words.
#[test]
fn quotes_that_do_not_fit_stay_in_the_text() {
    let steer = |from: usize| {
        let quotes: Vec<_> =
            (from..from + 4).map(|i| quote(&format!("q{i}"), file("notes.md"), &format!("Line {i}"))).collect();
        format_text_quotes_for_prompt(&quotes, &format!("Steer {from}"))
    };
    let held = DraftChips { quotes: vec![quote("h", file("a.md"), "Held")], ..DraftChips::default() };
    let guidance = [steer(0), steer(4), steer(8)];
    let (words, chips) = guidance_without_chips(&guidance, &held);
    assert_eq!(words, ["Steer 0", "Steer 4", guidance[2].as_str()]);
    let texts: Vec<_> = chips.quotes.iter().map(|quote| quote.text.as_str()).collect();
    assert_eq!(texts, ["Line 0", "Line 1", "Line 2", "Line 3", "Line 4", "Line 5", "Line 6", "Line 7"]);
}
