//! A small HTML tokenizer and tree builder for page text.
//!
//! It approximates the WHATWG parser that parse5 implements where page text depends on it: void
//! and raw-text elements, character references, implied `html`/`head`/`body`, head-only content,
//! implied end tags for `p`, `li`, `dt`/`dd`, headings, table rows and cells, and `option`, and
//! the leading newline `pre` drops. Not modelled (documented deviation): the adoption agency for
//! misnested formatting elements, table foster parenting and foreign-content rules. Nodes live in
//! an arena and the builder uses an explicit stack, so deep nesting cannot overflow the call stack.

/// A node in the arena.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NodeKind {
    /// The document.
    Document,
    /// An element (lowercase tag).
    Element {
        /// Lowercase tag name.
        tag: String,
        /// Attributes in source order (lowercase names, decoded values).
        attrs: Vec<(String, String)>,
    },
    /// Text.
    Text(String),
    /// A comment.
    Comment,
}

/// One arena node.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Node {
    /// What it is.
    pub kind: NodeKind,
    /// Child indices in order.
    pub children: Vec<usize>,
}

/// A parsed document; node 0 is the document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Document {
    /// Every node.
    pub nodes: Vec<Node>,
}

impl Document {
    /// The tag of an element node.
    pub fn tag(&self, id: usize) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { tag, .. } => Some(tag),
            _ => None,
        }
    }

    /// An attribute of an element node.
    pub fn attribute(&self, id: usize, name: &str) -> Option<&str> {
        match &self.nodes.get(id)?.kind {
            NodeKind::Element { attrs, .. } => attrs.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str()),
            _ => None,
        }
    }
}

const VOID: [&str; 16] = [
    "area", "base", "basefont", "bgsound", "br", "col", "embed", "hr", "img", "input", "keygen", "link", "meta",
    "param", "source", "track",
];
const RAW_TEXT: [&str; 7] = ["script", "style", "xmp", "iframe", "noembed", "noframes", "noscript"];
const RCDATA: [&str; 2] = ["title", "textarea"];
const HEAD_CONTENT: [&str; 9] = ["base", "basefont", "bgsound", "link", "meta", "title", "style", "script", "template"];
const CLOSES_P: [&str; 32] = [
    "address",
    "article",
    "aside",
    "blockquote",
    "center",
    "details",
    "dialog",
    "dir",
    "div",
    "dl",
    "fieldset",
    "figcaption",
    "figure",
    "footer",
    "header",
    "hgroup",
    "main",
    "menu",
    "nav",
    "ol",
    "p",
    "section",
    "summary",
    "ul",
    "h1",
    "h2",
    "h3",
    "h4",
    "h5",
    "h6",
    "pre",
    "listing",
];
const SCOPE_BOUNDARY: [&str; 11] =
    ["applet", "caption", "html", "table", "td", "th", "marquee", "object", "template", "button", "body"];

enum Token {
    Text(String),
    Start { tag: String, attrs: Vec<(String, String)>, self_closing: bool },
    End(String),
    Comment,
}

const NAMED: [(&str, &str); 40] = [
    ("amp", "&"),
    ("lt", "<"),
    ("gt", ">"),
    ("quot", "\""),
    ("apos", "'"),
    ("nbsp", "\u{a0}"),
    ("copy", "\u{a9}"),
    ("reg", "\u{ae}"),
    ("trade", "\u{2122}"),
    ("mdash", "\u{2014}"),
    ("ndash", "\u{2013}"),
    ("hellip", "\u{2026}"),
    ("lsquo", "\u{2018}"),
    ("rsquo", "\u{2019}"),
    ("ldquo", "\u{201c}"),
    ("rdquo", "\u{201d}"),
    ("laquo", "\u{ab}"),
    ("raquo", "\u{bb}"),
    ("bull", "\u{2022}"),
    ("middot", "\u{b7}"),
    ("euro", "\u{20ac}"),
    ("pound", "\u{a3}"),
    ("yen", "\u{a5}"),
    ("cent", "\u{a2}"),
    ("deg", "\u{b0}"),
    ("times", "\u{d7}"),
    ("divide", "\u{f7}"),
    ("plusmn", "\u{b1}"),
    ("sect", "\u{a7}"),
    ("para", "\u{b6}"),
    ("iexcl", "\u{a1}"),
    ("iquest", "\u{bf}"),
    ("shy", "\u{ad}"),
    ("ensp", "\u{2002}"),
    ("emsp", "\u{2003}"),
    ("thinsp", "\u{2009}"),
    ("zwj", "\u{200d}"),
    ("zwnj", "\u{200c}"),
    ("rarr", "\u{2192}"),
    ("larr", "\u{2190}"),
];
const LEGACY_NO_SEMI: [&str; 7] = ["amp", "lt", "gt", "quot", "nbsp", "copy", "reg"];
const C1: [u32; 32] = [
    0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D,
    0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D,
    0x017E, 0x0178,
];

/// Decode character references in text or an attribute value.
pub fn decode_entities(input: &str) -> String {
    if !input.contains('&') {
        return input.to_owned();
    }
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        if let Some(num) = after.strip_prefix('#') {
            let (hex, digits_src) = match num.strip_prefix(['x', 'X']) {
                Some(h) => (true, h),
                None => (false, num),
            };
            let len =
                digits_src.chars().take_while(|c| if hex { c.is_ascii_hexdigit() } else { c.is_ascii_digit() }).count();
            if len > 0 {
                let digits = &digits_src[..len];
                let code = u32::from_str_radix(digits, if hex { 16 } else { 10 }).unwrap_or(0x110000);
                let ch = match code {
                    0 => '\u{FFFD}',
                    0x80..=0x9F => char::from_u32(C1[(code - 0x80) as usize]).unwrap_or('\u{FFFD}'),
                    _ => char::from_u32(code).unwrap_or('\u{FFFD}'),
                };
                out.push(ch);
                let consumed = 1 + usize::from(hex) + len;
                let tail = &after[consumed..];
                rest = tail.strip_prefix(';').unwrap_or(tail);
                continue;
            }
        } else {
            let len = after.chars().take_while(char::is_ascii_alphanumeric).count();
            let name = &after[..len];
            if let Some((_, value)) = NAMED.iter().find(|(n, _)| *n == name) {
                let tail = &after[len..];
                if let Some(t) = tail.strip_prefix(';') {
                    out.push_str(value);
                    rest = t;
                    continue;
                }
                if LEGACY_NO_SEMI.contains(&name) {
                    out.push_str(value);
                    rest = tail;
                    continue;
                }
            }
        }
        out.push('&');
        rest = after;
    }
    out.push_str(rest);
    out
}

fn find_ci(haystack: &str, needle: &str) -> Option<usize> {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return None;
    }
    (0..=h.len() - n.len()).find(|&i| h[i..i + n.len()].eq_ignore_ascii_case(n))
}

fn tokenize(input: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let bytes = input.as_bytes();
    let mut i = 0;
    let mut text_start = 0;
    let flush_text = |tokens: &mut Vec<Token>, from: usize, to: usize| {
        if to > from {
            tokens.push(Token::Text(decode_entities(&input[from..to])));
        }
    };
    while i < bytes.len() {
        if bytes[i] != b'<' {
            i += 1;
            continue;
        }
        let rest = &input[i..];
        if let Some(body) = rest.strip_prefix("<!--") {
            flush_text(&mut tokens, text_start, i);
            let end = body.find("-->").map_or(input.len(), |e| i + 4 + e + 3);
            tokens.push(Token::Comment);
            i = end;
            text_start = i;
            continue;
        }
        if rest.starts_with("<!") || rest.starts_with("<?") {
            flush_text(&mut tokens, text_start, i);
            let end = rest.find('>').map_or(input.len(), |e| i + e + 1);
            tokens.push(Token::Comment);
            i = end;
            text_start = i;
            continue;
        }
        let closing = rest.starts_with("</");
        let name_from = i + if closing { 2 } else { 1 };
        if !bytes.get(name_from).is_some_and(u8::is_ascii_alphabetic) {
            if closing && bytes.get(name_from) == Some(&b'>') {
                flush_text(&mut tokens, text_start, i);
                i = name_from + 1;
                text_start = i;
                continue;
            }
            i += 1;
            continue;
        }
        flush_text(&mut tokens, text_start, i);
        let mut j = name_from;
        while j < bytes.len() && !matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>') {
            j += 1;
        }
        let tag = input[name_from..j].to_ascii_lowercase();
        // Attributes.
        let mut attrs: Vec<(String, String)> = Vec::new();
        let mut self_closing = false;
        loop {
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                j += 1;
            }
            if j >= bytes.len() {
                break;
            }
            match bytes[j] {
                b'>' => {
                    j += 1;
                    break;
                }
                b'/' => {
                    j += 1;
                    if bytes.get(j) == Some(&b'>') {
                        self_closing = true;
                    }
                    continue;
                }
                _ => {}
            }
            let name_start = j;
            j += 1;
            while j < bytes.len() && !matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'/' | b'>' | b'=') {
                j += 1;
            }
            let name = input[name_start..j].to_ascii_lowercase();
            while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                j += 1;
            }
            let mut value = String::new();
            if bytes.get(j) == Some(&b'=') {
                j += 1;
                while j < bytes.len() && matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c') {
                    j += 1;
                }
                match bytes.get(j) {
                    Some(&q @ (b'"' | b'\'')) => {
                        let start = j + 1;
                        let end = input[start..].find(char::from(q)).map_or(input.len(), |e| start + e);
                        value = decode_entities(&input[start..end]);
                        j = (end + 1).min(input.len());
                    }
                    _ => {
                        let start = j;
                        while j < bytes.len() && !matches!(bytes[j], b' ' | b'\t' | b'\n' | b'\r' | b'\x0c' | b'>') {
                            j += 1;
                        }
                        value = decode_entities(&input[start..j]);
                    }
                }
            }
            if !attrs.iter().any(|(n, _)| *n == name) {
                attrs.push((name, value));
            }
        }
        i = j;
        text_start = i;
        if closing {
            tokens.push(Token::End(tag));
            continue;
        }
        let raw = RAW_TEXT.contains(&tag.as_str());
        let rcdata = RCDATA.contains(&tag.as_str());
        let plaintext = tag == "plaintext";
        tokens.push(Token::Start { tag: tag.clone(), attrs, self_closing });
        if plaintext {
            if i < input.len() {
                tokens.push(Token::Text(input[i..].to_owned()));
            }
            return tokens;
        }
        if (raw || rcdata) && !self_closing {
            let close = format!("</{tag}");
            let end = find_ci(&input[i..], &close).map_or(input.len(), |e| i + e);
            if end > i {
                let content = &input[i..end];
                tokens.push(Token::Text(if rcdata { decode_entities(content) } else { content.to_owned() }));
            }
            if end < input.len() {
                let gt = input[end..].find('>').map_or(input.len(), |g| end + g + 1);
                tokens.push(Token::End(tag));
                i = gt;
            } else {
                i = end;
            }
            text_start = i;
        }
    }
    if text_start < input.len() {
        tokens.push(Token::Text(decode_entities(&input[text_start..])));
    }
    tokens
}

struct Builder {
    doc: Document,
    stack: Vec<usize>,
    html: Option<usize>,
    head: Option<usize>,
    body: Option<usize>,
    after_head: bool,
    drop_newline: bool,
}

impl Builder {
    fn add(&mut self, parent: usize, kind: NodeKind) -> usize {
        let id = self.doc.nodes.len();
        self.doc.nodes.push(Node { kind, children: Vec::new() });
        if let Some(p) = self.doc.nodes.get_mut(parent) {
            p.children.push(id);
        }
        id
    }

    fn ensure_html(&mut self) -> usize {
        if let Some(h) = self.html {
            return h;
        }
        let h = self.add(0, NodeKind::Element { tag: "html".to_owned(), attrs: Vec::new() });
        self.html = Some(h);
        self.stack = vec![h];
        h
    }

    fn ensure_head(&mut self) -> usize {
        if let Some(h) = self.head {
            return h;
        }
        let html = self.ensure_html();
        let h = self.add(html, NodeKind::Element { tag: "head".to_owned(), attrs: Vec::new() });
        self.head = Some(h);
        h
    }

    fn ensure_body(&mut self) -> usize {
        if let Some(b) = self.body {
            return b;
        }
        self.ensure_head();
        let html = self.ensure_html();
        let b = self.add(html, NodeKind::Element { tag: "body".to_owned(), attrs: Vec::new() });
        self.body = Some(b);
        self.stack = vec![html, b];
        b
    }

    fn current(&self) -> usize {
        self.stack.last().copied().unwrap_or(0)
    }

    fn tag_of(&self, id: usize) -> &str {
        self.doc.tag(id).unwrap_or("")
    }

    fn append_text(&mut self, parent: usize, text: &str) {
        if let Some(&last) = self.doc.nodes.get(parent).and_then(|p| p.children.last())
            && let Some(Node { kind: NodeKind::Text(existing), .. }) = self.doc.nodes.get_mut(last)
        {
            existing.push_str(text);
            return;
        }
        self.add(parent, NodeKind::Text(text.to_owned()));
    }

    /// Pop to (and including) the nearest `targets` element, searching down to a boundary.
    fn close_in_scope(&mut self, targets: &[&str], boundary: &[&str]) {
        let mut found = None;
        for (index, &id) in self.stack.iter().enumerate().rev() {
            let tag = self.tag_of(id);
            if targets.contains(&tag) {
                found = Some(index);
                break;
            }
            if boundary.contains(&tag) {
                break;
            }
        }
        if let Some(index) = found {
            self.stack.truncate(index);
        }
    }

    fn start(&mut self, tag: String, attrs: Vec<(String, String)>, self_closing: bool) {
        let t = tag.as_str();
        if t == "html" {
            self.ensure_html();
            return;
        }
        if self.body.is_none() {
            if t == "head" {
                if self.head.is_none() {
                    let h = self.ensure_head();
                    self.stack.push(h);
                }
                return;
            }
            let in_head_mode = !self.after_head;
            if HEAD_CONTENT.contains(&t) || (t == "noscript" && in_head_mode) {
                let parent = match self.stack.last() {
                    Some(&cur) if self.tag_of(cur) == "head" => cur,
                    _ => self.ensure_head(),
                };
                let id = self.add(parent, NodeKind::Element { tag: tag.clone(), attrs });
                if !VOID.contains(&t) && !self_closing {
                    self.stack.push(id);
                }
                return;
            }
            if t == "body" {
                self.ensure_body();
                return;
            }
            self.ensure_body();
        } else if t == "body" || t == "head" {
            return;
        }
        if CLOSES_P.contains(&t) {
            self.close_in_scope(&["p"], &SCOPE_BOUNDARY);
        }
        if matches!(t, "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
            && matches!(self.tag_of(self.current()), "h1" | "h2" | "h3" | "h4" | "h5" | "h6")
        {
            self.stack.pop();
        }
        match t {
            "li" => {
                self.close_in_scope(&["p"], &SCOPE_BOUNDARY);
                self.close_in_scope(&["li"], &["ul", "ol", "table", "td", "th", "body", "html"]);
            }
            "dt" | "dd" => {
                self.close_in_scope(&["p"], &SCOPE_BOUNDARY);
                self.close_in_scope(&["dt", "dd"], &["dl", "table", "td", "th", "body", "html"]);
            }
            "tr" => self.close_in_scope(&["tr"], &["table", "tbody", "thead", "tfoot", "body", "html"]),
            "td" | "th" => self.close_in_scope(&["td", "th"], &["tr", "table", "body", "html"]),
            "tbody" | "thead" | "tfoot" => {
                self.close_in_scope(&["tbody", "thead", "tfoot"], &["table", "body", "html"]);
            }
            "option" => self.close_in_scope(&["option"], &["select", "body", "html"]),
            "table" => self.close_in_scope(&["p"], &SCOPE_BOUNDARY),
            _ => {}
        }
        let parent = self.current();
        let id = self.add(parent, NodeKind::Element { tag: tag.clone(), attrs });
        let foreign_self_closing = self_closing && (t == "svg" || t == "math");
        if !VOID.contains(&t) && !foreign_self_closing {
            self.stack.push(id);
            if matches!(t, "pre" | "listing" | "textarea") {
                self.drop_newline = true;
            }
        }
    }

    fn end(&mut self, tag: &str) {
        match tag {
            "head" => {
                if let Some(&cur) = self.stack.last()
                    && self.tag_of(cur) == "head"
                {
                    self.stack.pop();
                }
                self.after_head = true;
                return;
            }
            "body" | "html" => return,
            "br" => {
                self.start("br".to_owned(), Vec::new(), false);
                return;
            }
            _ => {}
        }
        for index in (0..self.stack.len()).rev() {
            let id = self.stack[index];
            let t = self.tag_of(id);
            if t == tag {
                self.stack.truncate(index);
                return;
            }
            if matches!(t, "body" | "html") {
                return;
            }
        }
    }

    fn text(&mut self, mut text: String) {
        if std::mem::take(&mut self.drop_newline) && text.starts_with('\n') {
            text.remove(0);
        }
        if text.is_empty() {
            return;
        }
        if self.body.is_none() {
            let in_head = self.stack.last().is_some_and(|&c| self.doc.tag(c).is_some_and(|t| t != "html"));
            if in_head {
                let cur = self.current();
                self.append_text(cur, &text);
                return;
            }
            let ws_len = text.len() - text.trim_start_matches(['\t', '\n', '\x0c', '\r', ' ']).len();
            if ws_len == text.len() {
                return;
            }
            text = text[ws_len..].to_owned();
            self.ensure_body();
        }
        let cur = self.current();
        self.append_text(cur, &text);
    }
}

/// Parse a document.
pub fn parse(input: &str) -> Document {
    let mut b = Builder {
        doc: Document { nodes: vec![Node { kind: NodeKind::Document, children: Vec::new() }] },
        stack: Vec::new(),
        html: None,
        head: None,
        body: None,
        after_head: false,
        drop_newline: false,
    };
    for token in tokenize(input) {
        match token {
            Token::Text(t) => b.text(t),
            Token::Start { tag, attrs, self_closing } => {
                b.drop_newline = false;
                b.start(tag, attrs, self_closing);
            }
            Token::End(tag) => {
                b.drop_newline = false;
                b.end(&tag);
            }
            Token::Comment => {
                let cur = b.current();
                b.add(cur, NodeKind::Comment);
            }
        }
    }
    b.ensure_body();
    b.doc
}
