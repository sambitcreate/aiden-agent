//! Visual `<Markdown>` and `<Math>` (`MarkdownBlock` and `MathComponent` with
//! `visualMarkdown(ctx)` in `renderer/components/aiden-ui/components.tsx`): Aiden's chat Markdown
//! in its restricted mode. Nothing remote loads (an image is its alt text), and no link navigates
//! directly (`RestrictedLink` in `renderer/components/markdown.tsx`): an https link is a button
//! that asks "Open this link?" first, disabled while the visual streams, and any other link is
//! plain text.

use std::cell::RefCell;
use std::rc::Rc;

use aiden_markdown::MarkdownTheme;
use aiden_markdown::chat::{ChatMarkdown, MarkdownEvent};
use aiden_markdown::math::MathTypesetter;
use rune::{El, Link, Span, col};

use crate::host::TranscriptHost;

/// One piece of a paragraph: Markdown text, or an inline link `[label](href)`.
#[derive(Debug, PartialEq)]
enum Piece {
    Text(String),
    Link { label: String, href: String },
}

/// `isHttpsHref`: `new URL(href).protocol === "https:"`.
fn is_https_href(href: &str) -> bool {
    url::Url::parse(href).is_ok_and(|u| u.scheme() == "https")
}

/// The inline link starting at `s` (which starts with `[`): its label, destination, and length.
fn parse_link(s: &str) -> Option<(String, String, usize)> {
    let rest = s.strip_prefix('[')?;
    let close = rest.find(']')?;
    let label = &rest[..close];
    if label.contains('[') {
        return None;
    }
    let after = rest[close + 1..].strip_prefix('(')?;
    let end = after.find(')')?;
    let inner = after[..end].trim();
    let href = inner.split_whitespace().next().unwrap_or("");
    let href = href.strip_prefix('<').and_then(|h| h.strip_suffix('>')).unwrap_or(href);
    Some((label.to_owned(), href.to_owned(), 1 + close + 2 + end + 1))
}

/// Splits a paragraph into text and its inline links (not images, not inside code spans).
fn pieces(paragraph: &str) -> Vec<Piece> {
    let mut out = Vec::new();
    let mut run = String::new();
    let mut in_code = false;
    let mut i = 0;
    let bytes = paragraph.as_bytes();
    while i < paragraph.len() {
        let c = bytes[i];
        if c == b'`' {
            in_code = !in_code;
        } else if c == b'['
            && !in_code
            && (i == 0 || (bytes[i - 1] != b'!' && bytes[i - 1] != b'\\'))
            && let Some((label, href, len)) = parse_link(&paragraph[i..])
        {
            if !run.is_empty() {
                out.push(Piece::Text(std::mem::take(&mut run)));
            }
            out.push(Piece::Link { label, href });
            i += len;
            continue;
        }
        let ch_len = paragraph[i..].chars().next().map_or(1, char::len_utf8);
        run.push_str(&paragraph[i..i + ch_len]);
        i += ch_len;
    }
    if !run.is_empty() {
        out.push(Piece::Text(run));
    }
    out
}

/// The document's blocks: blank-line separated paragraphs outside code fences.
fn blocks(source: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current: Vec<&str> = Vec::new();
    let mut fence: Option<&str> = None;
    for line in source.lines() {
        let trimmed = line.trim_start();
        if let Some(f) = fence {
            current.push(line);
            if trimmed.starts_with(f) {
                fence = None;
            }
            continue;
        }
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fence = Some(&trimmed[..3]);
            current.push(line);
            continue;
        }
        if trimmed.is_empty() {
            if !current.is_empty() {
                out.push(current.join("\n"));
                current.clear();
            }
        } else {
            current.push(line);
        }
    }
    if !current.is_empty() {
        out.push(current.join("\n"));
    }
    out
}

/// The chat's math engine, shared by every formula.
type Math = Option<Rc<RefCell<MathTypesetter>>>;

fn markdown<H: TranscriptHost + 'static>(
    key: String,
    source: String,
    draft: bool,
    inline: bool,
    math: &Math,
    theme: &MarkdownTheme,
) -> El {
    let mut md = ChatMarkdown::<H>::new(key, source).restricted(true).inline(inline);
    if let Some(engine) = math {
        md = md.math(engine.clone());
    }
    md.on_event(move |h: &mut H, event, _tx| {
        // Autolinks and reference links take the same confirmed, https-only way.
        if let MarkdownEvent::OpenLink(url) = event
            && !draft
            && is_https_href(&url)
        {
            crate::link_open::ask_to_open(h, &url);
        }
    })
    .build(theme)
}

/// Inline Markdown text into `out` with its emphasis, strong and code spans; images become
/// their alt text.
fn inline_text(src: &str, out: &mut String, spans: &mut Vec<Span>) {
    let mut rest = src;
    while let Some(c) = rest.chars().next() {
        if c == '\\' && rest.len() > 1 {
            let next = rest[1..].chars().next().map_or(1, char::len_utf8);
            out.push_str(&rest[1..1 + next]);
            rest = &rest[1 + next..];
            continue;
        }
        if rest.starts_with("![")
            && let Some((alt, _, len)) = parse_link(&rest[1..])
        {
            out.push_str(&alt);
            rest = &rest[1 + len..];
            continue;
        }
        let marker = ["**", "__", "`", "*", "_"].into_iter().find(|m| rest.starts_with(m));
        if let Some(m) = marker
            && let Some(close) = rest[m.len()..].find(m).filter(|&i| i > 0)
        {
            let inner = &rest[m.len()..m.len() + close];
            let from = out.len();
            if m == "`" {
                out.push_str(inner);
                spans.push(Span::new(from, out.len()).mono());
            } else {
                inline_text(inner, out, spans);
                let span = Span::new(from, out.len());
                spans.push(if m.len() == 2 { span.bold() } else { span.italic() });
            }
            rest = &rest[m.len() * 2 + close..];
            continue;
        }
        out.push(c);
        rest = &rest[c.len_utf8()..];
    }
}

/// A paragraph with links as one wrapped text: an https link is a `button` span (the visual's
/// confirmed open), any other link is its text.
fn link_paragraph<H: TranscriptHost + 'static>(
    key: String,
    parts: Vec<Piece>,
    draft: bool,
    theme: &MarkdownTheme,
) -> El {
    let p = &theme.pal;
    let mut out = String::new();
    let mut spans = Vec::new();
    let mut links: Vec<(std::ops::Range<usize>, String, String)> = Vec::new();
    for part in parts {
        match part {
            Piece::Text(t) => inline_text(&t.replace('\n', " "), &mut out, &mut spans),
            Piece::Link { label, href } => {
                let from = out.len();
                inline_text(&label, &mut out, &mut spans);
                if is_https_href(&href) {
                    let range = from..out.len();
                    // `text-accent-text underline`; `disabled:text-secondary disabled:no-underline`.
                    let span = Span::new(range.start, range.end);
                    spans.push(if draft {
                        span.color(p.text2)
                    } else {
                        span.color(p.accent_text).underline(p.accent_text)
                    });
                    links.push((range, href, out[from..].to_owned()));
                }
            }
        }
    }
    let mut e = rune::rich(out, spans).key(key).font(theme.prose_font()).color(p.text).wrap().w_full().min_w(0.0);
    for (range, href, label) in links {
        e = e.link(Link::new(range, href.clone()).href(href).role("button").label(label));
    }
    e.link_menu(false).on_link(move |h: &mut H, url: &str, _tx: &mut rune::Tx| {
        if !draft && is_https_href(url) {
            crate::link_open::ask_to_open(h, url);
        }
    })
}

/// The restricted Markdown of a visual's `<Markdown>` (or a `<Math>` formula's `$…$` source).
pub(crate) fn view<H: TranscriptHost + 'static>(
    key: &str,
    source: &str,
    draft: bool,
    inline: bool,
    math: Math,
    theme: &MarkdownTheme,
) -> El {
    let source = if draft { crate::visuals::holdback_streaming_ui_fence(source) } else { source };
    let mut doc = col().key(key.to_owned()).w_full().min_w(0.0);
    let mut run: Vec<String> = Vec::new();
    let flush = |run: &mut Vec<String>, doc: El, index: usize| {
        if run.is_empty() {
            return doc;
        }
        let src = std::mem::take(run).join("\n\n");
        doc.child(markdown::<H>(format!("{key}-md-{index}"), src, draft, inline, &math, theme))
    };
    for (i, block) in blocks(source).into_iter().enumerate() {
        let parts = if block.trim_start().starts_with("```") || block.trim_start().starts_with("~~~") {
            vec![Piece::Text(block.clone())]
        } else {
            pieces(&block)
        };
        if !parts.iter().any(|p| matches!(p, Piece::Link { .. })) {
            run.push(block);
            continue;
        }
        doc = flush(&mut run, doc, i);
        doc = doc.child(link_paragraph::<H>(format!("{key}-para-{i}"), parts, draft, theme));
    }
    flush(&mut run, doc, usize::MAX)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn links_split_out_of_text_but_images_and_code_stay() {
        assert_eq!(
            pieces("[Open report](https://example.test/report) and [plain](http://example.test/plain)"),
            vec![
                Piece::Link { label: "Open report".into(), href: "https://example.test/report".into() },
                Piece::Text(" and ".into()),
                Piece::Link { label: "plain".into(), href: "http://example.test/plain".into() },
            ]
        );
        assert_eq!(
            pieces("![report](https://x.test/a.png)"),
            vec![Piece::Text("![report](https://x.test/a.png)".into())]
        );
        assert_eq!(pieces("`[a](https://x.test)`"), vec![Piece::Text("`[a](https://x.test)`".into())]);
    }

    #[test]
    fn inline_text_keeps_emphasis_code_and_image_alt_as_spans() {
        let (mut out, mut spans) = (String::new(), Vec::new());
        inline_text("**Notes.** rose in *every* `ui` ![chart](https://x.test/a.png) a\\*b", &mut out, &mut spans);
        assert_eq!(out, "Notes. rose in every ui chart a*b");
        assert_eq!(spans.len(), 3);
    }

    #[test]
    fn only_https_destinations_are_https() {
        assert!(is_https_href("https://example.test/report"));
        assert!(is_https_href("HTTPS://example.test/"));
        assert!(!is_https_href("http://example.test/plain"));
        assert!(!is_https_href("javascript:alert(1)"));
        assert!(!is_https_href("/relative"));
    }
}
