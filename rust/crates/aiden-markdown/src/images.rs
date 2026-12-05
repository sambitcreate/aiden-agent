//! `TranscriptImage`: Markdown images ask before they load (transcript.md 2.3, privacy rules).
//!
//! `rune_kit::Markdown` draws `![alt](src)` from an app image cache; Aiden must not fetch an
//! external picture until the reader presses Load image, and that button sits inline with the
//! text. So paragraphs that hold images are split out of the document: their text runs render
//! as Markdown, each image as a consent placeholder, the loaded picture, or (for relative,
//! `file:` and `data:` sources) its alt text, and the rest of the document stays one Markdown.

/// One source of an image a document shows.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRef {
    pub alt: String,
    pub src: String,
    pub title: Option<String>,
}

impl ImageRef {
    /// `http(s)://` and protocol-relative sources get a consent action; nothing else loads.
    pub fn is_external(&self) -> bool {
        is_external_image_source(&self.src)
    }
}

/// `^(?:https?:\/\/|\/\/)` case-insensitively.
pub fn is_external_image_source(src: &str) -> bool {
    let lower = src.get(..8).unwrap_or(src).to_ascii_lowercase();
    lower.starts_with("http://") || lower.starts_with("https://") || src.starts_with("//")
}

/// A piece of a paragraph that holds images.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Inline {
    /// Markdown text between images.
    Text(String),
    /// An image (the enclosing link's target, when the image sits in one, is dropped: loading
    /// never also navigates).
    Image(ImageRef),
}

/// A top-level piece of a document.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Segment {
    /// Markdown blocks without images.
    Markdown(String),
    /// A paragraph with at least one image.
    Paragraph(Vec<Inline>),
}

/// Parses `![alt](src "title")` at `s` (which starts with `![`); returns it and its length.
fn parse_image(s: &str) -> Option<(ImageRef, usize)> {
    let rest = s.strip_prefix("![")?;
    let close = rest.find("](")?;
    let alt = &rest[..close];
    if alt.contains(['[', ']']) {
        return None;
    }
    let after = &rest[close + 2..];
    let end = after.find(')')?;
    let inner = after[..end].trim();
    let (src, title) = match inner.find(char::is_whitespace) {
        Some(i) => {
            let t = inner[i..].trim().trim_matches(|c| c == '"' || c == '\'');
            (&inner[..i], Some(t.to_owned()))
        }
        None => (inner, None),
    };
    let src = src.trim_start_matches('<').trim_end_matches('>');
    let len = 2 + close + 2 + end + 1;
    Some((ImageRef { alt: alt.to_owned(), src: src.to_owned(), title }, len))
}

/// Splits one paragraph into text and images; `None` when it holds no image.
pub fn split_paragraph(text: &str) -> Option<Vec<Inline>> {
    let mut out = Vec::new();
    let mut buf = String::new();
    let mut i = 0;
    let mut any = false;
    while i < text.len() {
        let rest = &text[i..];
        // `[![alt](src)](href)`: the image, without its link.
        if rest.starts_with("[![")
            && let Some((image, len)) = parse_image(&rest[1..])
            && let Some(tail) = rest[1 + len..].strip_prefix("](")
            && let Some(end) = tail.find(')')
        {
            if !buf.is_empty() {
                out.push(Inline::Text(std::mem::take(&mut buf)));
            }
            out.push(Inline::Image(image));
            any = true;
            i += 1 + len + 2 + end + 1;
            continue;
        }
        if rest.starts_with("![")
            && let Some((image, len)) = parse_image(rest)
        {
            if !buf.is_empty() {
                out.push(Inline::Text(std::mem::take(&mut buf)));
            }
            out.push(Inline::Image(image));
            any = true;
            i += len;
            continue;
        }
        let Some(c) = rest.chars().next() else { break };
        buf.push(c);
        i += c.len_utf8();
    }
    if !buf.trim().is_empty() {
        out.push(Inline::Text(buf));
    }
    any.then_some(out)
}

fn fence_marker(line: &str) -> Option<&str> {
    let t = line.trim_start();
    if line.len() - t.len() > 3 {
        return None;
    }
    let ch = t.chars().next()?;
    if ch != '`' && ch != '~' {
        return None;
    }
    let n = t.chars().take_while(|c| *c == ch).count();
    (n >= 3).then(|| &t[..n])
}

/// Whether a line defines a link reference (`[label]: url`), which every split part keeps.
fn is_reference_definition(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('[') && !t.starts_with("[^") && t.find("]:").is_some_and(|i| i > 1)
}

/// Splits a document into Markdown runs and image paragraphs. Fenced code is never split.
/// Link reference definitions are appended to every Markdown run and text piece so
/// `[text][ref]` keeps its target wherever it lands.
pub fn segment(src: &str) -> Vec<Segment> {
    if !src.contains("![") {
        return vec![Segment::Markdown(src.to_owned())];
    }
    let references: Vec<&str> = src.lines().filter(|l| is_reference_definition(l)).collect();
    let with_refs = |s: String| {
        if references.is_empty() { s } else { format!("{}\n\n{}\n", s.trim_end(), references.join("\n")) }
    };
    let mut out: Vec<Segment> = Vec::new();
    let mut run = String::new();
    let mut para: Vec<&str> = Vec::new();
    let mut fence: Option<String> = None;
    let flush_para = |para: &mut Vec<&str>, run: &mut String, out: &mut Vec<Segment>| {
        if para.is_empty() {
            return;
        }
        let text = para.join("\n");
        para.clear();
        match split_paragraph(&text) {
            Some(parts) => {
                if !run.trim().is_empty() {
                    out.push(Segment::Markdown(with_refs(std::mem::take(run))));
                }
                run.clear();
                let parts = parts
                    .into_iter()
                    .map(|p| match p {
                        Inline::Text(t) if !references.is_empty() => Inline::Text(with_refs(t)),
                        p => p,
                    })
                    .collect();
                out.push(Segment::Paragraph(parts));
            }
            None => {
                run.push_str(&text);
                run.push_str("\n\n");
            }
        }
    };
    for line in src.lines() {
        if let Some(open) = &fence {
            run.push_str(line);
            run.push('\n');
            if fence_marker(line).is_some_and(|m| m.starts_with(open.as_str())) {
                fence = None;
            }
            continue;
        }
        if let Some(marker) = fence_marker(line) {
            flush_para(&mut para, &mut run, &mut out);
            fence = Some(marker.to_owned());
            run.push_str(line);
            run.push('\n');
            continue;
        }
        if line.trim().is_empty() {
            flush_para(&mut para, &mut run, &mut out);
            continue;
        }
        if is_reference_definition(line) {
            continue;
        }
        para.push(line);
    }
    flush_para(&mut para, &mut run, &mut out);
    if !run.trim().is_empty() || out.is_empty() {
        out.push(Segment::Markdown(with_refs(run)));
    }
    out
}

/// Every image a document shows, in order.
pub fn images(src: &str) -> Vec<ImageRef> {
    segment(src)
        .into_iter()
        .flat_map(|s| match s {
            Segment::Paragraph(parts) => parts
                .into_iter()
                .filter_map(|p| match p {
                    Inline::Image(i) => Some(i),
                    Inline::Text(_) => None,
                })
                .collect(),
            Segment::Markdown(_) => Vec::new(),
        })
        .collect()
}
