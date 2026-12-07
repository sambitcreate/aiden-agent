//! Rich link preview triggers for chat replies (`renderer/components/rich-link.tsx`).
//!
//! Shared `ChatMarkdown` renders ordinary anchors with their exact `href`. Chat messages opt into
//! rich links here, attaching up to [`MAX_RICH_LINKS_PER_MESSAGE`] offline provider descriptors
//! without altering the original anchors or touching links inside code.

use aiden_transcript_core::rich_link::{
    MAX_RICH_LINKS_PER_MESSAGE, RichLinkDescriptor, WebLinkSegment, describe_rich_link, tokenize_web_links,
};
use rune::{El, el, text};

use crate::host::TranscriptHost;

/// Extracts link `href`s from Markdown `source`, skipping fenced code blocks and inline code spans.
pub fn extract_markdown_link_hrefs(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut open_fence: Option<(char, usize)> = None;
    let mut non_code = String::new();

    for line in source.split_inclusive('\n') {
        let trimmed = line.trim_start();
        if let Some(ch) = trimmed.chars().next().filter(|c| *c == '`' || *c == '~') {
            let run = trimmed.chars().take_while(|c| *c == ch).count();
            if run >= 3 {
                match open_fence {
                    Some((fc, flen)) if fc == ch && run >= flen && trimmed[run..].trim().is_empty() => {
                        open_fence = None;
                        continue;
                    }
                    None => {
                        open_fence = Some((ch, run));
                        continue;
                    }
                    _ => {}
                }
            }
        }
        if open_fence.is_none() {
            non_code.push_str(line);
        }
    }

    let bytes = non_code.as_bytes();
    let mut i = 0;
    let mut plain_start = 0;
    let push_plain_urls = |slice: &str, out: &mut Vec<String>| {
        for seg in tokenize_web_links(slice) {
            if let WebLinkSegment::Link { href, .. } = seg {
                out.push(href);
            }
        }
    };

    while i < bytes.len() {
        // Inline code span: skip matching backtick run.
        if bytes[i] == b'`' {
            push_plain_urls(&non_code[plain_start..i], &mut out);
            let run = bytes[i..].iter().take_while(|&&b| b == b'`').count();
            let mut j = i + run;
            let mut closed = false;
            while j < bytes.len() {
                if bytes[j] == b'`' {
                    let close_run = bytes[j..].iter().take_while(|&&b| b == b'`').count();
                    if close_run == run {
                        i = j + close_run;
                        closed = true;
                        break;
                    }
                    j += close_run;
                } else {
                    j += 1;
                }
            }
            if !closed {
                i += run;
            }
            plain_start = i;
            continue;
        }

        // Skip image syntax `![alt](src)` so image URLs aren't treated as rich links.
        if bytes[i] == b'!'
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'['
            && let Some(close_bracket) = non_code[i + 2..].find("](")
        {
            let after = i + 2 + close_bracket + 2;
            if let Some(close_paren) = non_code[after..].find(')') {
                push_plain_urls(&non_code[plain_start..i], &mut out);
                i = after + close_paren + 1;
                plain_start = i;
                continue;
            }
        }

        // Markdown link `[label](href)` (with optional `<href>` or `"title"`).
        if bytes[i] == b'['
            && let Some(close_bracket) = find_closing_bracket(&non_code[i + 1..])
        {
            let after_bracket = i + 1 + close_bracket + 1;
            if bytes.get(after_bracket) == Some(&b'(')
                && let Some((href, consumed)) = parse_link_dest(&non_code[after_bracket + 1..])
            {
                push_plain_urls(&non_code[plain_start..i], &mut out);
                if !href.is_empty() {
                    out.push(href);
                }
                i = after_bracket + 1 + consumed;
                plain_start = i;
                continue;
            }
        }

        // Autolink `<https://...>` or `<http://...>`.
        if bytes[i] == b'<'
            && (non_code[i + 1..].starts_with("https://") || non_code[i + 1..].starts_with("http://"))
            && let Some(end) = non_code[i + 1..].find('>')
        {
            let href = &non_code[i + 1..i + 1 + end];
            if !href.contains(char::is_whitespace) {
                push_plain_urls(&non_code[plain_start..i], &mut out);
                out.push(href.to_owned());
                i = i + 1 + end + 1;
                plain_start = i;
                continue;
            }
        }

        i += 1;
    }

    if plain_start < non_code.len() {
        push_plain_urls(&non_code[plain_start..], &mut out);
    }

    out
}

fn find_closing_bracket(s: &str) -> Option<usize> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'[' => {
                depth += 1;
                i += 1;
            }
            b']' => {
                if depth == 0 {
                    return Some(i);
                }
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

fn parse_link_dest(s: &str) -> Option<(String, usize)> {
    let bytes = s.as_bytes();
    let mut depth = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\\' => i += 2,
            b'(' => {
                depth += 1;
                i += 1;
            }
            b')' => {
                if depth == 0 {
                    let inner = s[..i].trim();
                    let dest =
                        inner.split_whitespace().next().unwrap_or("").trim_start_matches('<').trim_end_matches('>');
                    return Some((dest.to_owned(), i + 1));
                }
                depth -= 1;
                i += 1;
            }
            _ => i += 1,
        }
    }
    None
}

/// Supported rich link descriptors in `source`, capped at [`MAX_RICH_LINKS_PER_MESSAGE`].
pub fn rich_link_descriptors(source: &str) -> Vec<RichLinkDescriptor> {
    extract_markdown_link_hrefs(source)
        .into_iter()
        .filter_map(|href| describe_rich_link(&href))
        .take(MAX_RICH_LINKS_PER_MESSAGE)
        .collect()
}

/// Accessible rich-link preview triggers for an assistant Markdown document.
///
/// Returns `None` when `source` has no supported rich links. Keeps zero visual footprint so
/// inline Markdown layout is unchanged while exposing provider/resource context per link. The
/// preview's tooltip (`help`) is a hover card of the transcript: a covering replacement keeps
/// it closed.
pub fn rich_link_triggers<H: TranscriptHost + 'static>(host: &H, doc_key: &str, source: &str) -> Option<El> {
    let descriptors = rich_link_descriptors(source);
    if descriptors.is_empty() {
        return None;
    }
    let suppressed = host.body_replacement_slot().is_some();
    let mut container = el().key(format!("{doc_key}-rich-links")).w(0.0).h(0.0).clip_rounded(0.0);
    for (i, desc) in descriptors.into_iter().enumerate() {
        let label = format!("{} {}", desc.provider_label, desc.resource_label);
        let meta =
            format!("rich-link:{}:{}:{}", desc.provider.as_str(), desc.resource_kind.as_str(), desc.safe_display_url);
        let key = format!("{doc_key}-rich-link-{i}");
        // React's `RichLink` renders `<span className="sr-only"> ({accessibleContext})</span>`,
        // which is not `aria-hidden` so `findChatMatches` searches it. Mirror that with a clipped
        // 1x1 `a11y_hidden` text node (the `note`'s label remains the single a11y name).
        let sr_copy = text(format!(" ({label})"))
            .key(format!("{doc_key}-rl-sr-{i}"))
            .absolute(0.0, 0.0)
            .w(1.0)
            .h(1.0)
            .clip_rounded(0.0)
            .a11y_hidden();
        // A rich link's preview is a native hover card (`help`): it shows on hover while the
        // transcript is uncovered and stays off behind a covering replacement.
        let visible = !suppressed;
        let note = el().key(key.clone()).role("note").label(label).w(0.0).h(0.0).clip_rounded(0.0).child(sr_copy);
        container = container.child(crate::bubble::hover_tip::<H>(note, &key, meta, suppressed, visible));
    }
    Some(container)
}

/// Invisible clipped `sr-only` `" (provider resource)"` text for rich links in a user message
/// (`renderer/components/message-bubble.tsx` + `rich-link.tsx`), searched by Find in chat
/// without altering layout or the accessibility tree.
pub fn user_rich_link_sr_context(doc_key: &str, content: &str) -> Option<El> {
    let descriptors: Vec<RichLinkDescriptor> = tokenize_web_links(content)
        .into_iter()
        .filter_map(|seg| match seg {
            WebLinkSegment::Link { href, .. } => describe_rich_link(&href),
            WebLinkSegment::Text { .. } => None,
        })
        .take(MAX_RICH_LINKS_PER_MESSAGE)
        .collect();
    if descriptors.is_empty() {
        return None;
    }
    let mut container = el().key(format!("{doc_key}-rl-sr")).w(0.0).h(0.0).clip_rounded(0.0).a11y_hidden();
    for (i, desc) in descriptors.into_iter().enumerate() {
        let sr_copy = text(format!(" ({} {})", desc.provider_label, desc.resource_label))
            .key(format!("{doc_key}-rl-sr-{i}"))
            .absolute(0.0, 0.0)
            .w(1.0)
            .h(1.0)
            .clip_rounded(0.0)
            .a11y_hidden();
        container = container.child(sr_copy);
    }
    Some(container)
}
