//! port-of: main/services/telegram/telegram-markdown.test.ts

use aiden_telegram::markdown::{
    TELEGRAM_MESSAGE_LIMIT, TELEGRAM_RICH_MESSAGE_LIMIT, chunk_for_telegram, chunk_rich_markdown,
    markdown_to_telegram_html,
};

/// ts: converts **bold** to <b>bold</b>
#[test]
fn converts_bold_to_b() {
    assert_eq!(markdown_to_telegram_html("**bold**"), "<b>bold</b>");
}

/// ts: converts `code` to <code>code</code>
#[test]
fn converts_code_to_code() {
    assert_eq!(markdown_to_telegram_html("`code`"), "<code>code</code>");
}

/// ts: converts fenced code block with language to pre/code
#[test]
fn converts_fenced_code_block_with_language_to_pre_code() {
    let md = "```ts\nconst x = 1;\n```";
    assert_eq!(markdown_to_telegram_html(md), r#"<pre><code class="language-ts">const x = 1;</code></pre>"#);
}

/// ts: converts [text](url) links
#[test]
fn converts_links() {
    assert_eq!(markdown_to_telegram_html("[text](https://url)"), r#"<a href="https://url">text</a>"#);
}

/// ts: escapes <, >, & in plain text
#[test]
fn escapes_angle_brackets_and_amp() {
    assert_eq!(markdown_to_telegram_html("a < b > c & d"), "a &lt; b &gt; c &amp; d");
}

/// ts: converts # heading to bold
#[test]
fn converts_heading_to_bold() {
    assert_eq!(markdown_to_telegram_html("# Title"), "<b>Title</b>");
}

/// ts: chunkForTelegram returns a single chunk for short text
#[test]
fn chunk_for_telegram_returns_single_chunk_for_short_text() {
    assert_eq!(chunk_for_telegram("hello world"), vec!["hello world"]);
}

/// ts: chunkForTelegram splits text over the limit into multiple chunks
#[test]
fn chunk_for_telegram_splits_text_over_limit() {
    let long = "x".repeat(5000);
    let chunks = chunk_for_telegram(&long);
    assert!(chunks.len() >= 2, "expected more than one chunk");
    for chunk in &chunks {
        assert!(
            chunk.len() <= TELEGRAM_MESSAGE_LIMIT,
            "chunk length {} exceeds limit {}",
            chunk.len(),
            TELEGRAM_MESSAGE_LIMIT
        );
    }
    assert_eq!(chunks.concat(), long);
}

/// ts: chunkForTelegram splits at paragraph boundaries when possible
#[test]
fn chunk_for_telegram_splits_at_paragraph_boundaries() {
    let para1 = "a".repeat(2000);
    let para2 = "b".repeat(2000);
    let para3 = "c".repeat(2000);
    let html = format!("{para1}\n\n{para2}\n\n{para3}");

    let chunks = chunk_for_telegram(&html);
    assert_eq!(chunks.len(), 2);
    for chunk in &chunks {
        assert!(chunk.len() <= TELEGRAM_MESSAGE_LIMIT);
    }
    assert!(chunks[0].ends_with("\n\n"));
    assert_eq!(chunks.concat(), html);
}

/// ts: chunkForTelegram returns empty array for empty string
#[test]
fn chunk_for_telegram_returns_empty_for_empty_string() {
    assert!(chunk_for_telegram("").is_empty());
}

/// ts: chunkRichMarkdown preserves fences while splitting long code
#[test]
fn chunk_rich_markdown_preserves_fences_while_splitting_long_code() {
    let md = format!("```ts\n{}```", "const value = 1;\n".repeat(3_000));
    let chunks = chunk_rich_markdown(&md);
    assert!(chunks.len() > 1);
    assert!(chunks.iter().all(|c| c.len() <= TELEGRAM_RICH_MESSAGE_LIMIT));
    assert!(chunks.iter().all(|c| c.starts_with("```ts\n") && c.ends_with("\n```")));
}

/// ts: chunkRichMarkdown keeps a wrapped inline block balanced
#[test]
fn chunk_rich_markdown_keeps_wrapped_inline_block_balanced() {
    let md = format!("**{}**", "word ".repeat(8_000));
    let chunks = chunk_rich_markdown(&md);
    assert!(chunks.len() > 1);
    assert!(chunks.iter().all(|c| c.starts_with("**") && c.ends_with("**")));
}

struct ParsedHtml {
    text: String,
    styled: Vec<(char, Vec<String>)>,
}

fn decode_entity_strict(entity: &str) -> char {
    if let Some(rest) = entity.strip_prefix('#') {
        let cp = if let Some(hex) = rest.strip_prefix('x').or_else(|| rest.strip_prefix('X')) {
            u32::from_str_radix(hex.trim_start_matches('0'), 16).unwrap_or(0)
        } else {
            rest.trim_start_matches('0').parse::<u32>().unwrap_or(0)
        };
        return char::from_u32(cp).unwrap_or('\u{FFFD}');
    }
    match entity {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        other => panic!("unexpected entity: &{other};"),
    }
}

fn read_telegram_html(html: &str) -> ParsedHtml {
    let mut stack: Vec<String> = Vec::new();
    let mut styled: Vec<(char, Vec<String>)> = Vec::new();
    let mut text = String::new();

    let mut pos = 0;
    while pos < html.len() {
        let rest = &html[pos..];
        if rest.starts_with('<') {
            let close_rel = rest.find('>').expect("unclosed tag");
            let tag = &rest[..=close_rel];
            let inner = &tag[1..tag.len() - 1];
            assert!(!inner.contains('<'), "nested < inside tag: {tag}");
            if let Some(name) = inner.strip_prefix('/') {
                let popped = stack.pop().expect("unexpected closing tag");
                let open_name = popped[1..popped.len() - 1].split_whitespace().next().unwrap();
                assert_eq!(open_name, name, "properly nested closing tag");
            } else {
                let name = inner.split_whitespace().next().unwrap();
                assert!(
                    matches!(name, "b" | "i" | "s" | "u" | "a" | "pre" | "code" | "blockquote"),
                    "unsupported tag: {tag}"
                );
                stack.push(tag.to_owned());
            }
            pos += close_rel + 1;
            continue;
        }
        let next_lt = rest.find('<').unwrap_or(rest.len());
        let text_part = &rest[..next_lt];
        assert!(!text_part.contains('>'), "stray > in text part");
        let mut tpos = 0;
        while tpos < text_part.len() {
            let sub = &text_part[tpos..];
            if sub.starts_with('&') {
                let semi = sub.find(';').expect("partial entity");
                let entity = &sub[1..semi];
                let ch = decode_entity_strict(entity);
                text.push(ch);
                styled.push((ch, stack.clone()));
                tpos += semi + 1;
            } else {
                let ch = sub.chars().next().unwrap();
                text.push(ch);
                styled.push((ch, stack.clone()));
                tpos += ch.len_utf8();
            }
        }
        pos += next_lt;
    }
    assert!(stack.is_empty(), "all tags close within the message");
    ParsedHtml { text, styled }
}

fn utf16_len(s: &str) -> usize {
    s.chars().map(char::len_utf16).sum()
}

fn assert_html_chunks(html: &str) -> Vec<String> {
    let expected = read_telegram_html(html);
    let chunks = chunk_for_telegram(html);
    let mut actual_text = String::new();
    let mut actual_styled = Vec::new();
    for chunk in &chunks {
        assert!(chunk.len() <= 32_768, "serialized HTML ({} bytes) exceeds 32_768", chunk.len());
        let parsed = read_telegram_html(chunk);
        let len16 = utf16_len(&parsed.text);
        assert!(len16 > 0 && len16 <= TELEGRAM_MESSAGE_LIMIT, "parsed UTF-16 length {len16} out of bounds");
        actual_text.push_str(&parsed.text);
        actual_styled.extend(parsed.styled);
    }
    assert_eq!(actual_text, expected.text, "no text or whitespace lost");
    assert_eq!(actual_styled, expected.styled, "formatting and attributes survive every boundary");
    chunks
}

/// ts: chunkForTelegram preserves long nested inline formatting and links
#[test]
fn chunk_for_telegram_preserves_long_nested_inline_formatting_and_links() {
    let body = "x".repeat(12_500);
    for html in [
        format!("<b><i>{body}</i></b>"),
        format!(r#"<a href="https://example.com/?a=1&amp;b=2"><s>{body}</s></a>"#),
        format!("<blockquote><u>{body}</u></blockquote>"),
        format!("<code>{body}</code>"),
    ] {
        assert!(assert_html_chunks(&html).len() > 1);
    }
}

/// ts: chunkForTelegram keeps entities and astral Unicode intact around hard boundaries
#[test]
fn chunk_for_telegram_keeps_entities_and_astral_unicode_intact() {
    for offset in 4020..=4034 {
        let html = format!("{}&amp;&lt;&gt;&quot;&#128512;&#x1F680;😀{}", "a".repeat(offset), "z".repeat(4200));
        assert_html_chunks(&html);
    }
}

/// ts: chunkForTelegram preserves code language, indentation and blank lines across chunks
#[test]
fn chunk_for_telegram_preserves_code_language_indentation_and_blank_lines() {
    let markdown = format!("```ts\n{}  tail\n```", "  const x = '<&😀>';\n\n\n".repeat(700));
    let chunks = assert_html_chunks(&markdown_to_telegram_html(&markdown));
    assert!(chunks.len() > 2);
    assert!(
        chunks.iter().all(|c| { c.starts_with(r#"<pre><code class="language-ts">"#) && c.ends_with("</code></pre>") })
    );
}

/// ts: chunkForTelegram counts parsed text rather than indivisible HTML attributes
#[test]
fn chunk_for_telegram_counts_parsed_text_rather_than_attributes() {
    let html = format!(r#"<a href="https://example.com/{}">{}</a>"#, "a".repeat(5000), "&amp;😀".repeat(2000));
    assert_html_chunks(&html);
}

/// ts: chunkForTelegram preserves mixed formatting at deterministic fuzz boundaries
#[test]
fn chunk_for_telegram_preserves_mixed_formatting_at_deterministic_fuzz_boundaries() {
    let mut seed: u32 = 29;
    let mut next = || -> usize {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        seed as usize
    };
    let atoms = ["x", "😀", "&amp;", "&lt;", "\n", "\n\n\n", "  ", "e\u{0301}", "&#x1F680;"];
    for _run in 0..12 {
        let mut html = String::new();
        for _block in 0..30 {
            let count = 100 + (next() % 200);
            let mut text = String::new();
            for _ in 0..count {
                text.push_str(atoms[next() % atoms.len()]);
            }
            match next() % 4 {
                0 => html.push_str(&text),
                1 => html.push_str(&format!("<b>{text}</b>")),
                2 => html.push_str(&format!(r#"<a href="https://example.com"><i>{text}</i></a>"#)),
                _ => html.push_str(&format!(r#"<pre><code class="language-ts">{text}</code></pre>"#)),
            }
        }
        assert_html_chunks(&html);
    }
}

/// ts: chunkForTelegram handles exact limits and tag transitions without empty tails
#[test]
fn chunk_for_telegram_handles_exact_limits_and_tag_transitions() {
    for length in [4031, 4032, 4033, 4095, 4096, 8064] {
        let html = format!("<b>{}</b><i>😀</i>", "a".repeat(length));
        assert_html_chunks(&html);
        assert_html_chunks(&format!("{}😀{}", "a".repeat(length), "b".repeat(4032)));
    }
    let single = format!("<b>{}</b>", "&amp;".repeat(1000));
    assert_eq!(chunk_for_telegram(&single), vec![single]);
    assert_eq!(assert_html_chunks(&format!("<b>{}</b>", "a".repeat(4032))).len(), 1);
}

/// ts: chunkForTelegram preserves converter output for long headings, quotes and links
#[test]
fn chunk_for_telegram_preserves_converter_output_for_long_headings_quotes_links() {
    for md in [
        format!("# {}", "heading 😀 ".repeat(600)),
        format!("> **{}**", "quoted & <text> ".repeat(700)),
        format!("[{}](https://example.com/?q=hello&lang=en)", "linked text ".repeat(800)),
    ] {
        assert_html_chunks(&markdown_to_telegram_html(&md));
    }
}

/// ts: chunkForTelegram does not separate combining marks or emoji graphemes
#[test]
fn chunk_for_telegram_does_not_separate_combining_marks_or_emoji_graphemes() {
    for grapheme in ["e\u{0301}", "👩‍💻", "👨‍👩‍👧‍👦", "🇺🇸", "👍🏽", "1️⃣"] {
        for offset in 4025..=4033 {
            let text = format!("{}{grapheme}{}", "a".repeat(offset), "z".repeat(100));
            let chunks: Vec<String> = assert_html_chunks(&format!("<b>{text}</b>"))
                .into_iter()
                .map(|c| read_telegram_html(&c).text)
                .collect();
            assert!(chunks.iter().any(|c| c.contains(grapheme)), "whole grapheme {grapheme} split at offset {offset}");
        }
    }
    for html in [
        format!("{}<b>e</b>&#769;{}", "a".repeat(4031), "z".repeat(100)),
        format!("{}&#x1F469;<i>&#8205;</i>&#x1F4BB;{}", "a".repeat(4030), "z".repeat(100)),
    ] {
        let chunks: Vec<String> = assert_html_chunks(&html).into_iter().map(|c| read_telegram_html(&c).text).collect();
        assert!(chunks[1].starts_with("e\u{0301}") || chunks[1].starts_with("👩‍💻"));
    }
}

/// ts: chunkForTelegram progresses when one grapheme exceeds the provider limit
#[test]
fn chunk_for_telegram_progresses_when_one_grapheme_exceeds_provider_limit() {
    let html = format!("<b>e{}</b>", "\u{0301}".repeat(9000));
    assert!(assert_html_chunks(&html).len() >= 3);
}

/// ts: chunkForTelegram bounds formatting-heavy converter output before HTML parsing
#[test]
fn chunk_for_telegram_bounds_formatting_heavy_converter_output() {
    let html = markdown_to_telegram_html(&"> x\n".repeat(1250));
    assert_eq!(html.len(), 33_749);
    assert_eq!(utf16_len(&read_telegram_html(&html).text), 2499);
    assert!(assert_html_chunks(&html).len() > 1);
}

/// ts: chunkForTelegram includes UTF-8 attributes and carried tags in the byte budget
#[test]
fn chunk_for_telegram_includes_utf8_attributes_and_carried_tags_in_byte_budget() {
    let html = markdown_to_telegram_html(&format!(
        "[{}](https://example.com/{})",
        "&😀e\u{0301} ".repeat(1500),
        "語".repeat(9000)
    ));
    assert!(assert_html_chunks(&html).len() > 2);
}

/// ts: chunkForTelegram preserves graphemes at serialized-byte boundaries
#[test]
fn chunk_for_telegram_preserves_graphemes_at_serialized_byte_boundaries() {
    for grapheme in ["e\u{0301}", "👩‍💻", "🇺🇸", "👍🏽"] {
        let html = format!(r#"<a href="https://example.com/{}">{}</a>"#, "a".repeat(32_700), grapheme.repeat(30));
        let chunks = assert_html_chunks(&html);
        for c in &chunks {
            let t = read_telegram_html(c).text;
            assert_eq!(t.matches(grapheme).count() * grapheme.len(), t.len());
        }
    }
}

/// ts: chunkForTelegram renders indivisibly oversized links as text without losing their destinations
#[test]
fn chunk_for_telegram_renders_indivisibly_oversized_links_as_text() {
    let destination = format!("https://example.com/{}", "語&".repeat(12_000));
    let html = markdown_to_telegram_html(&format!("before [**useful label**]({destination}) after"));
    let chunks = chunk_for_telegram(&html);
    let parsed: Vec<String> = chunks
        .iter()
        .map(|chunk| {
            assert!(chunk.len() <= 32_768);
            let res = read_telegram_html(chunk);
            let len16 = utf16_len(&res.text);
            assert!(len16 > 0 && len16 <= TELEGRAM_MESSAGE_LIMIT);
            res.text
        })
        .collect();
    assert_eq!(parsed.concat(), format!("before useful label ({destination}) after"));
    let bare_link = markdown_to_telegram_html(&format!("[{destination}]({destination})"));
    let bare_joined: String = chunk_for_telegram(&bare_link).iter().map(|c| read_telegram_html(c).text).collect();
    assert_eq!(bare_joined, destination);
}

/// ts: chunkForTelegram looks through markup at a byte-limited grapheme seam
#[test]
fn chunk_for_telegram_looks_through_markup_at_byte_limited_grapheme_seam() {
    let html = format!(r#"<a href="https://example.com/{}">ae<b>{}</b>z</a>"#, "x".repeat(32_721), "\u{0301}");
    let text: Vec<String> = assert_html_chunks(&html).iter().map(|c| read_telegram_html(c).text).collect();
    assert!(text.iter().any(|c| c.contains("e\u{0301}")), "combining mark stays with its base across tags");
}

/// ts: chunkForTelegram normalizes an indivisible oversized numeric entity for progress
#[test]
fn chunk_for_telegram_normalizes_indivisible_oversized_numeric_entity() {
    let html = format!("&#{}65;", "0".repeat(33_000));
    assert_eq!(chunk_for_telegram(&html), vec!["A"]);
}

/// ts: chunkForTelegram keeps the first grapheme whole when its formatting exhausts the byte budget
#[test]
fn chunk_for_telegram_keeps_first_grapheme_whole_when_formatting_exhausts_byte_budget() {
    let destination = format!("https://example.com/{}", "x".repeat(32_724));
    let html = markdown_to_telegram_html(&format!("[e**\u{0301}**]({destination})"));
    assert!(html.len() > 32_768);
    let chunks = chunk_for_telegram(&html);
    let rendered: Vec<String> = chunks
        .iter()
        .map(|c| {
            assert!(c.len() <= 32_768);
            read_telegram_html(c).text
        })
        .collect();
    assert!(rendered.iter().any(|c| c.contains("e\u{0301}")), "the base and accent must remain in one message");
    assert_eq!(rendered.concat(), format!("e\u{0301} ({destination})"));

    let fits = markdown_to_telegram_html(&format!("[e**\u{0301}**](https://example.com/{})", "x".repeat(32_723)));
    assert_eq!(fits.len(), 32_768);
    assert_eq!(assert_html_chunks(&fits), vec![fits]);
}

/// ts: chunkForTelegram compares rendered labels when retaining oversized link destinations
#[test]
fn chunk_for_telegram_compares_rendered_labels_for_oversized_links() {
    let destination = format!("https://example.com/{}", "語&".repeat(12_000));
    let html = markdown_to_telegram_html(&format!("[**{destination}**]({destination})"));
    let chunks = chunk_for_telegram(&html);
    assert!(chunks.iter().all(|c| c.len() <= 32_768));
    let joined: String = chunks.iter().map(|c| read_telegram_html(c).text).collect();
    assert_eq!(joined, destination);

    let equivalent = format!(r#"<a href="{}&amp;"><b>{}&#38;</b></a>"#, "x".repeat(33_000), "x".repeat(33_000));
    let eq_joined: String = chunk_for_telegram(&equivalent).iter().map(|c| read_telegram_html(c).text).collect();
    assert_eq!(eq_joined, format!("{}&", "x".repeat(33_000)));
}

/// rust-only: the rich limits count UTF-16 code units, so non-Latin text is not split early, and no
/// split cuts a character
#[test]
fn rich_limits_count_utf16_units() {
    let short = "本".repeat(TELEGRAM_RICH_MESSAGE_LIMIT);
    assert_eq!(chunk_rich_markdown(&short), [short.as_str()]);
    let long = "😀".repeat(TELEGRAM_RICH_MESSAGE_LIMIT);
    let chunks = chunk_rich_markdown(&long);
    assert_eq!(chunks.iter().map(|chunk| utf16_len(chunk)).collect::<Vec<_>>(), [TELEGRAM_RICH_MESSAGE_LIMIT; 2]);
    assert_eq!(chunks.concat(), long);
    // A break exactly at the limit leaves a full first chunk.
    let seam = format!("{}\n{}", "a".repeat(TELEGRAM_RICH_MESSAGE_LIMIT), "b".repeat(9));
    assert_eq!(chunk_rich_markdown(&seam), [seam[..TELEGRAM_RICH_MESSAGE_LIMIT].to_owned(), "b".repeat(9)]);
}

/// rust-only: grapheme clusters of every script stay whole at a chunk seam
#[test]
fn chunks_keep_clusters_of_every_script_whole() {
    let limit = TELEGRAM_MESSAGE_LIMIT - 64;
    for cluster in ["e\u{301}", "กำ", "한", "\u{1112}\u{1161}\u{11ab}", "क्षि", "🇮🇳", "👩🏽‍🚀", "1\u{fe0f}\u{20e3}", "שָׁ"]
    {
        let units = utf16_len(cluster);
        let text = format!("{}{cluster}tail", "x".repeat(limit - units + 1));
        let chunks = chunk_for_telegram(&text);
        assert_eq!(chunks.len(), 2, "{cluster}");
        assert_eq!(chunks[1], format!("{cluster}tail"));
    }
}
