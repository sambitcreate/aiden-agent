//! The HTML check behind guest artifact admission (`main/services/generative-ui-html-scan.ts`):
//! a browser-faithful scanner that can be fed a document in chunks and reports the first
//! embedding tag, unsafe URL or script sink, or why the markup is too large in structure to
//! read in bounded time.
//!
//! TS reads markup with parse5. Here html5ever's spec tokenizer emits the tokens and
//! [`tree::TreeBuilder`], a port of parse5's tree construction, builds them with the scan's hooks.
//! The tokenizer's own state is private, so the scanner keeps track of where a tag still being
//! written starts (see [`HtmlScanner::write`]) and reads that tag again on its own when a caller
//! asks what the document so far would do.

mod js;
mod tree;

use std::cell::RefCell;
use std::collections::VecDeque;

use html5ever::tendril::StrTendril;
use html5ever::tokenizer::states::RawKind;
use html5ever::tokenizer::{
    BufferQueue, TagKind, Token as H5Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts,
};

pub use js::read_excerpt;
pub(crate) use js::{find_css_unsafe_url, find_js_sink};
use js::{is_remote_url, is_unsafe_url};
pub(crate) use tree::Attr as ScriptAttr;
use tree::{Attr, CharKind, Hooks, Mode, TagToken, TextState, Token, TreeBuilder};

/// What a document or string would load or run.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HtmlFindings {
    /// The first embedding tag, external script or refresh meta.
    pub embed: Option<String>,
    /// The first unsafe URL, remote src, or unsafe script sink.
    pub url: Option<String>,
    /// Why the markup is too large in structure to read in bounded time.
    pub limit: Option<String>,
}

/// Structure limits that keep a check linear in the visual's size (TS names).
pub const MAX_HTML_NESTING_DEPTH: usize = 512;
pub const MAX_HTML_ELEMENT_ATTRIBUTES: usize = 512;
pub const MAX_HTML_ELEMENTS: usize = 262_144;
pub const MAX_HTML_FOSTER_PARENTED: usize = 16_384;

/// Refused (at the tag): a tag inside an `<svg>` or `<math>` in a `<select>` the two parsers read apart.
pub const SELECT_FOREIGN_LIMIT: &str =
    "inside an <svg> or <math> in a <select> is read differently by the browser and the check";
/// Refused (at the end tag): an end tag matched to an SVG or MathML element around an open HTML element.
pub const FOREIGN_END_LIMIT: &str =
    "ends an SVG or MathML element around an open HTML element, which the browser leaves open";
/// Refused (at the start tag): a raw-text or RCDATA element in a `<select>`.
pub const SELECT_RAW_TEXT_LIMIT: &str =
    "in a <select> has content the browser reads as text and the check reads as markup";
pub const XML_DECLARATIONS_LIMIT: &str =
    "a script parses XML with a DOCTYPE internal subset, an <!ENTITY> or an <!ATTLIST> declaration";

pub(crate) const SELECT_RAW_TEXT: [&str; 7] =
    ["xmp", "title", "noembed", "noframes", "noscript", "plaintext", "textarea"];
pub(crate) const SELECT_BODY_CONTENT: [&str; 3] = ["svg", "math", "style"];
const EMBEDDING_TAGS: [&str; 8] = ["iframe", "object", "embed", "applet", "frame", "frameset", "base", "link"];
pub(crate) const URL_ATTRIBUTES: [&str; 6] = ["href", "src", "action", "formaction", "xlink:href", "data"];
const SCRIPT_SOURCE_ATTRIBUTES: [&str; 3] = ["src", "href", "xlink:href"];
const SMIL_ELEMENTS: [&str; 2] = ["set", "animate"];
const SMIL_VALUE_ATTRIBUTES: [&str; 4] = ["to", "from", "by", "values"];
/// An unfinished start tag up to this many characters is read again on every chunk.
const PENDING_TAG_REREAD_SIZE: usize = 1024;
/// HTML or a handler body handed to a sink is read again at most this many strings deep.
pub(crate) const MAX_NESTED_HTML_DEPTH: u32 = 3;

pub(crate) fn nested_html_limit() -> String {
    format!("a script writes markup or a handler more than {MAX_NESTED_HTML_DEPTH} strings deep")
}

/// Refused: namespaced XML a script parses that HTML would read part of as text.
pub const XML_HTML_TEXT_LIMIT: &str = "a script parses XML that names the XHTML, SVG or MathML namespace, so it is checked as HTML, and HTML would read part of it as text where XML reads markup: a <style>, <script>, <textarea>, <title>, <xmp>, <iframe>, <noembed>, <noframes> or <noscript> that is self-closed or holds markup (or, in <style> and <script>, a character reference), a <plaintext>, or a CDATA section that holds < or &";
/// Refused: namespaced XML a script parses with a processing instruction or DOCTYPE that HTML ends earlier than XML.
pub const XML_MARKUP_IN_DECLARATION_LIMIT: &str = "a script parses XML that names the XHTML, SVG or MathML namespace with a processing instruction or DOCTYPE holding < or >, which HTML ends at that > where XML reads on";

/// `attributeText`: `name="value"` with quotes escaped.
fn attribute_text(attribute: &Attr) -> String {
    format!("{}=\"{}\"", attribute.name.to_lowercase(), attribute.value.replace('"', "&quot;"))
}

/// `tagText`: the tag as written, for the embed message.
fn tag_text(tag_name: &str, attributes: &[Attr]) -> String {
    let mut text = format!("<{tag_name}");
    for attribute in attributes {
        text.push(' ');
        text.push_str(&attribute_text(attribute));
    }
    text.push('>');
    text
}

/// `SMIL_HREF_TARGET`: `href`, or `href` under any prefix.
fn smil_href_target(value: &str) -> bool {
    let lower = value.to_lowercase();
    match lower.strip_suffix("href") {
        Some("") => true,
        Some(prefix) => prefix.ends_with(':') && prefix.len() > 1 && !prefix[..prefix.len() - 1].contains(':'),
        None => false,
    }
}

/// `checkTag`: what a tag would embed or load. `settled` tags have every attribute finished;
/// a style or handler still being written is read once it is finished.
fn check_tag(tag_name: &str, attributes: &[Attr], into: &mut HtmlFindings, settled: bool, depth: u32) {
    let tag = tag_name.to_lowercase();
    let names: Vec<String> = attributes.iter().map(|a| a.name.to_lowercase()).collect();
    if into.embed.is_none()
        && (EMBEDDING_TAGS.contains(&tag.as_str())
            || (tag == "script" && names.iter().any(|n| SCRIPT_SOURCE_ATTRIBUTES.contains(&n.as_str())))
            || (tag == "meta" && names.iter().any(|n| n == "http-equiv")))
    {
        into.embed = Some(tag_text(tag_name, attributes));
    }
    if into.url.is_some() {
        return;
    }
    let smil_target = SMIL_ELEMENTS.contains(&tag.as_str())
        && attributes
            .iter()
            .zip(&names)
            .any(|(attribute, name)| name == "attributename" && smil_href_target(js_trim(&attribute.value)));
    for (attribute, name) in attributes.iter().zip(&names) {
        if URL_ATTRIBUTES.contains(&name.as_str()) {
            if is_unsafe_url(&attribute.value) || (name == "src" && is_remote_url(&attribute.value)) {
                into.url = Some(attribute_text(attribute));
                return;
            }
        } else if smil_target && SMIL_VALUE_ATTRIBUTES.contains(&name.as_str()) {
            if attribute.value.split(';').any(is_unsafe_url) {
                into.url = Some(attribute_text(attribute));
                return;
            }
        } else if !settled {
            continue;
        } else if name == "style" {
            if find_css_unsafe_url(&attribute.value).is_some() {
                into.url = Some(attribute_text(attribute));
                return;
            }
        } else if name.starts_with("on") {
            let sink = find_js_sink(&attribute.value, depth);
            if let Some(limit) = sink.limit {
                if into.limit.is_none() {
                    into.limit = Some(limit);
                }
                return;
            }
            if sink.url.is_some() || sink.embed.is_some() {
                into.url = Some(attribute_text(attribute));
                return;
            }
        }
    }
}

/// JavaScript's `String.prototype.trim`.
fn js_trim(value: &str) -> &str {
    value.trim_matches(|c: char| js::js_space(c) || c == '\u{FEFF}')
}

/// The scan's side of the tree builder hooks.
struct ScanState {
    committed: HtmlFindings,
    depth: u32,
    closing: bool,
    /// Off when the document is read only for its structure (the Script check).
    checks: bool,
}

impl ScanState {
    fn complete(&self) -> bool {
        self.committed.embed.is_some() && self.committed.url.is_some()
    }
}

impl Hooks for ScanState {
    fn check_tag(&mut self, name: &str, attrs: &[Attr]) {
        if !self.checks {
            return;
        }
        let depth = self.depth;
        check_tag(name, attrs, &mut self.committed, true, depth);
    }

    fn check_adopted(&mut self, name: &str, attrs: &[Attr]) {
        if !self.checks {
            return;
        }
        let depth = self.depth;
        check_tag(name, attrs, &mut self.committed, true, depth);
    }

    fn check_raw_text(&mut self, name: &str, text: &str) {
        if !self.checks || self.complete() || text.is_empty() {
            return;
        }
        if name.eq_ignore_ascii_case("script") {
            let sink = find_js_sink(text, self.depth);
            let committed = &mut self.committed;
            if committed.limit.is_none() {
                committed.limit = sink.limit;
            }
            if committed.embed.is_none() {
                committed.embed = sink.embed;
            }
            if committed.url.is_none() {
                committed.url = sink.url;
            }
        } else if self.committed.url.is_none() {
            self.committed.url = find_css_unsafe_url(text);
        }
    }

    fn closing(&self) -> bool {
        self.closing
    }
}

struct SinkState {
    tree: TreeBuilder,
    scan: ScanState,
    /// A structure limit ended the scan.
    stopped: bool,
    /// `<plaintext>` switched the tokenizer to read the rest as text.
    plaintext: bool,
    /// A tag, comment or doctype was emitted since the last piece was fed.
    markup_emitted: bool,
    /// How many `<` characters text tokens held since the last piece was fed.
    text_angles: usize,
    /// The character offsets of the earliest open `<` and of the end of the piece being fed.
    piece_location: (usize, usize),
    /// parse5's character token still being read: the UTF-16 length of the run of text of one
    /// kind (whitespace, other characters, NUL) since the last tag, comment or doctype.
    text_run: (Option<CharKind>, usize),
}

struct ScanSink {
    state: RefCell<SinkState>,
}

fn is_html_whitespace(c: char) -> bool {
    matches!(c, ' ' | '\n' | '\t' | '\u{0C}' | '\r')
}

fn convert_attrs(attrs: Vec<html5ever::Attribute>) -> Vec<Attr> {
    attrs.into_iter().map(|a| Attr { name: a.name.local.to_string(), value: a.value.to_string() }).collect()
}

impl SinkState {
    fn note_text(&mut self, kind: CharKind, units: usize) {
        if self.text_run.0 == Some(kind) {
            self.text_run.1 += units;
        } else {
            self.text_run = (Some(kind), units);
        }
    }

    fn feed_token(&mut self, token: Token) {
        match &token {
            Token::Chars(kind, text) => self.note_text(*kind, text.encode_utf16().count()),
            _ => self.text_run = (None, 0),
        }
        if self.stopped {
            return;
        }
        if let Err(limit) = self.tree.process(token, &mut self.scan) {
            if self.scan.committed.limit.is_none() {
                self.scan.committed.limit = Some(limit.0);
            }
            self.stopped = true;
        }
    }
}

impl TokenSink for ScanSink {
    type Handle = ();

    fn process_token(&self, token: H5Token, _line_number: u64) -> TokenSinkResult<()> {
        let mut state = self.state.borrow_mut();
        match token {
            H5Token::CharacterTokens(text) => {
                state.text_angles += text.matches('<').count();
                // parse5 hands whitespace and other characters to the tree builder as separate tokens.
                let mut run = String::new();
                let mut run_is_space = false;
                for c in text.chars() {
                    let space = is_html_whitespace(c);
                    if !run.is_empty() && space != run_is_space {
                        let kind = if run_is_space { CharKind::Whitespace } else { CharKind::Character };
                        state.feed_token(Token::Chars(kind, std::mem::take(&mut run)));
                    }
                    run_is_space = space;
                    run.push(c);
                }
                if !run.is_empty() {
                    let kind = if run_is_space { CharKind::Whitespace } else { CharKind::Character };
                    state.feed_token(Token::Chars(kind, run));
                }
                TokenSinkResult::Continue
            }
            H5Token::NullCharacterToken => {
                state.feed_token(Token::Chars(CharKind::Null, "\0".to_owned()));
                TokenSinkResult::Continue
            }
            H5Token::CommentToken(_) => {
                state.markup_emitted = true;
                state.feed_token(Token::Comment);
                TokenSinkResult::Continue
            }
            H5Token::DoctypeToken(doctype) => {
                state.markup_emitted = true;
                let name = doctype.name.map(|n| n.to_string());
                state.feed_token(Token::Doctype { name, force_quirks: doctype.force_quirks });
                TokenSinkResult::Continue
            }
            H5Token::TagToken(tag) => {
                state.markup_emitted = true;
                let token = TagToken {
                    name: tag.name.to_string(),
                    attrs: convert_attrs(tag.attrs),
                    self_closing: tag.self_closing,
                };
                match tag.kind {
                    TagKind::StartTag => {
                        state.tree.next_location = Some(state.piece_location);
                        state.feed_token(Token::Start(token));
                        state.tree.next_location = None;
                    }
                    TagKind::EndTag => state.feed_token(Token::End(token)),
                }
                if state.stopped {
                    return TokenSinkResult::Continue;
                }
                match state.tree.next_state.take() {
                    Some(TextState::Rcdata) => TokenSinkResult::RawData(RawKind::Rcdata),
                    Some(TextState::Rawtext) => TokenSinkResult::RawData(RawKind::Rawtext),
                    Some(TextState::ScriptData) => TokenSinkResult::RawData(RawKind::ScriptData),
                    Some(TextState::Plaintext) => {
                        state.plaintext = true;
                        TokenSinkResult::Plaintext
                    }
                    None => TokenSinkResult::Continue,
                }
            }
            H5Token::EOFToken => {
                state.feed_token(Token::Eof);
                TokenSinkResult::Continue
            }
            H5Token::ParseError(_) => TokenSinkResult::Continue,
        }
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.state.borrow().tree.in_foreign_node()
    }
}

/// A `<` the tokenizer has read without yet emitting what it starts.
struct OpenAngle {
    /// Where it is in `unfinished`, in bytes.
    at: usize,
    /// Whether it was read where a `<` can start a tag (not in script, style or other text).
    tag_possible: bool,
}

/// The unfinished start tag last read by `findings`.
struct PendingRead {
    start: usize,
    size: usize,
    found: HtmlFindings,
}

/// A browser-faithful HTML scanner that can be fed a document in chunks.
pub struct HtmlScanner {
    tokenizer: Tokenizer<ScanSink>,
    input: BufferQueue,
    finished: bool,
    /// Text from the earliest open `<` to the end of what was written.
    unfinished: String,
    /// Characters written before `unfinished` starts.
    unfinished_offset: usize,
    /// Characters in `unfinished`.
    unfinished_chars: usize,
    open: VecDeque<OpenAngle>,
    pending: Option<PendingRead>,
}

impl HtmlScanner {
    /// `scripting` is the parser's scripting flag: on, `<noscript>` holds raw text; off, markup.
    pub fn new(depth: u32, scripting: bool) -> Self {
        Self::with_checks(depth, scripting, true)
    }

    /// A scanner that only builds the document, for reading its scripts.
    pub(crate) fn new_unchecked() -> Self {
        Self::with_checks(0, true, false)
    }

    fn with_checks(depth: u32, scripting: bool, checks: bool) -> Self {
        let sink = ScanSink {
            state: RefCell::new(SinkState {
                tree: TreeBuilder::new(scripting),
                scan: ScanState { committed: HtmlFindings::default(), depth, closing: false, checks },
                stopped: false,
                plaintext: false,
                markup_emitted: false,
                text_angles: 0,
                piece_location: (0, 0),
                text_run: (None, 0),
            }),
        };
        Self {
            tokenizer: Tokenizer::new(sink, TokenizerOpts { discard_bom: false, ..TokenizerOpts::default() }),
            input: BufferQueue::default(),
            finished: false,
            unfinished: String::new(),
            unfinished_offset: 0,
            unfinished_chars: 0,
            open: VecDeque::new(),
            pending: None,
        }
    }

    fn stopped(&self) -> bool {
        self.tokenizer.sink.state.borrow().stopped
    }

    fn committed(&self) -> HtmlFindings {
        self.tokenizer.sink.state.borrow().scan.committed.clone()
    }

    /// Parses the next chunk of the document.
    ///
    /// The chunk is fed in pieces that start at each `<` and end after each `>`, so the
    /// scanner knows which `<` the tokenizer is still reading: every `<` stays open until a
    /// tag, comment or doctype is emitted (each ends at a `>`, which ends a piece) or text
    /// holding it is.
    pub fn write(&mut self, chunk: &str) {
        if self.finished || chunk.is_empty() {
            return;
        }
        let mut start = 0;
        let bytes = chunk.as_bytes();
        for (index, &byte) in bytes.iter().enumerate() {
            if byte == b'<' && index > start {
                self.feed_piece(&chunk[start..index]);
                start = index;
            } else if byte == b'>' {
                self.feed_piece(&chunk[start..=index]);
                start = index + 1;
            }
            if self.finished {
                return;
            }
        }
        if start < chunk.len() {
            self.feed_piece(&chunk[start..]);
        }
    }

    fn feed_piece(&mut self, piece: &str) {
        if self.finished || piece.is_empty() {
            return;
        }
        let piece_chars = piece.chars().count();
        if piece.starts_with('<') {
            let tag_possible = {
                let state = self.tokenizer.sink.state.borrow();
                !state.plaintext && state.tree.mode() != Mode::Text
            };
            if self.open.is_empty() {
                self.unfinished_offset += self.unfinished_chars;
                self.unfinished.clear();
                self.unfinished_chars = 0;
            }
            self.open.push_back(OpenAngle { at: self.unfinished.len(), tag_possible });
        }
        if self.open.is_empty() {
            self.unfinished_offset += piece_chars;
        } else {
            self.unfinished.push_str(piece);
            self.unfinished_chars += piece_chars;
        }
        {
            let mut state = self.tokenizer.sink.state.borrow_mut();
            state.markup_emitted = false;
            state.text_angles = 0;
            // The open `<` regions always start at the front of `unfinished`.
            state.piece_location = (self.unfinished_offset, self.unfinished_offset + self.unfinished_chars);
        }
        self.input.push_back(StrTendril::from_slice(piece));
        // The sink never blocks on a script, so one feed reads the whole piece.
        // `Done`: the sink never asks the tokenizer to pause for a script.
        let _done = self.tokenizer.feed(&self.input);
        let (markup, angles, stopped) = {
            let state = self.tokenizer.sink.state.borrow();
            (state.markup_emitted, state.text_angles, state.stopped)
        };
        if markup {
            self.open.clear();
        } else {
            for _ in 0..angles.min(self.open.len()) {
                self.open.pop_front();
            }
        }
        if let Some(first) = self.open.front() {
            if first.at > 0 {
                let at = first.at;
                let dropped = self.unfinished[..at].chars().count();
                self.unfinished_offset += dropped;
                self.unfinished_chars -= dropped;
                self.unfinished.drain(..at);
                for angle in &mut self.open {
                    angle.at -= at;
                }
            }
        } else {
            self.unfinished_offset += self.unfinished_chars;
            self.unfinished.clear();
            self.unfinished_chars = 0;
        }
        if stopped {
            self.finished = true;
        }
    }

    /// Every `<script>` the document written so far holds, outside `<template>` contents.
    pub(crate) fn scripts(&self) -> Vec<tree::ScriptElement> {
        self.tokenizer.sink.state.borrow().tree.scripts()
    }

    /// Parses the host's own markup after a visual; its end tags are not refused for what the
    /// visual left open.
    pub fn close(&mut self, chunk: &str) {
        self.tokenizer.sink.state.borrow_mut().scan.closing = true;
        self.write(chunk);
        self.tokenizer.sink.state.borrow_mut().scan.closing = false;
    }

    /// The start tag still being written, as the tokenizer would read it if it ended now.
    fn pending_tag(&self) -> Option<(usize, TagToken)> {
        let first = self.open.front()?;
        if !first.tag_possible {
            return None;
        }
        let region = &self.unfinished[first.at..];
        let mut chars = region.chars();
        chars.next();
        if !chars.next().is_some_and(|c| c.is_ascii_alphabetic()) {
            return None;
        }
        let (body, closer) = close_unfinished_tag(region);
        let tag = read_start_tag(&format!("{body}{closer}"))?;
        Some((region.len(), tag))
    }

    /// What the document written so far would load or run, counting a tag still being written.
    pub fn findings(&mut self) -> HtmlFindings {
        let committed = self.committed();
        if (committed.embed.is_some() && committed.url.is_some()) || committed.limit.is_some() {
            return committed;
        }
        let mut findings = committed;
        let Some(first) = self.open.front() else { return findings };
        let start = self.unfinished_offset + first.at;
        let size = self.unfinished.len() - first.at;
        let reread = match &self.pending {
            Some(pending) => pending.start != start || size <= PENDING_TAG_REREAD_SIZE || size >= 2 * pending.size,
            None => true,
        };
        if reread {
            let depth = self.tokenizer.sink.state.borrow().scan.depth;
            let mut found = HtmlFindings::default();
            if let Some((_, tag)) = self.pending_tag() {
                check_tag(&tag.name, &tag.attrs, &mut found, false, depth);
            }
            self.pending = Some(PendingRead { start, size, found });
        }
        if let Some(pending) = &self.pending
            && pending.start == start
        {
            if findings.embed.is_none() {
                findings.embed.clone_from(&pending.found.embed);
            }
            if findings.url.is_none() {
                findings.url.clone_from(&pending.found.url);
            }
        }
        findings
    }

    /// About how many characters the token still being read holds.
    pub fn unfinished_size(&self) -> usize {
        if self.finished {
            return 0;
        }
        let text = self.tokenizer.sink.state.borrow().text_run.1;
        let markup = if self.open.is_empty() { 0 } else { self.unfinished_chars };
        text.max(markup)
    }

    /// Ends the document and reports everything it would load or run.
    pub fn finish(&mut self) -> HtmlFindings {
        if !self.finished {
            let mut pending = self.committed();
            let complete = pending.embed.is_some() && pending.url.is_some();
            if !complete
                && pending.limit.is_none()
                && let Some((_, tag)) = self.pending_tag()
            {
                let depth = self.tokenizer.sink.state.borrow().scan.depth;
                check_tag(&tag.name, &tag.attrs, &mut pending, false, depth);
            }
            if !self.stopped() {
                self.tokenizer.end();
            }
            self.finished = true;
            let mut state = self.tokenizer.sink.state.borrow_mut();
            let state = &mut *state;
            if state.scan.committed.limit.is_none() {
                for (name, text) in state.tree.unchecked_raw_text() {
                    state.scan.check_raw_text(&name, &text);
                }
            }
            let committed = &mut state.scan.committed;
            if committed.embed.is_none() {
                committed.embed = pending.embed;
            }
            if committed.url.is_none() {
                committed.url = pending.url;
            }
        }
        self.committed()
    }
}

/// The text that ends an unfinished start tag where it stands, and the tag text it applies
/// to: an attribute name still being written is left out (the tokenizer adds an attribute
/// once its name ends), and a quoted value is closed with its own quote.
fn close_unfinished_tag(region: &str) -> (&str, &'static str) {
    #[derive(Clone, Copy, PartialEq)]
    enum S {
        TagName,
        BeforeName,
        Name,
        AfterName,
        BeforeValue,
        Double,
        Single,
        Unquoted,
        SelfClosing,
    }
    let mut state = S::TagName;
    let mut name_start = 0;
    for (index, c) in region.char_indices().skip(1) {
        let space = matches!(c, '\t' | '\n' | '\u{0C}' | ' ' | '\r');
        state = match state {
            S::TagName => match c {
                _ if space => S::BeforeName,
                '/' => S::SelfClosing,
                _ => S::TagName,
            },
            S::BeforeName | S::SelfClosing => match c {
                _ if space => S::BeforeName,
                '/' => S::SelfClosing,
                _ => {
                    name_start = index;
                    S::Name
                }
            },
            S::Name => match c {
                _ if space => S::AfterName,
                '/' => S::SelfClosing,
                '=' => S::BeforeValue,
                _ => S::Name,
            },
            S::AfterName => match c {
                _ if space => S::AfterName,
                '/' => S::SelfClosing,
                '=' => S::BeforeValue,
                _ => {
                    name_start = index;
                    S::Name
                }
            },
            S::BeforeValue => match c {
                _ if space => S::BeforeValue,
                '"' => S::Double,
                '\'' => S::Single,
                _ => S::Unquoted,
            },
            S::Double => {
                if c == '"' {
                    S::BeforeName
                } else {
                    S::Double
                }
            }
            S::Single => {
                if c == '\'' {
                    S::BeforeName
                } else {
                    S::Single
                }
            }
            S::Unquoted => {
                if space {
                    S::BeforeName
                } else {
                    S::Unquoted
                }
            }
        };
    }
    match state {
        S::Double => (region, "\">"),
        S::Single => (region, "'>"),
        S::Name => (&region[..name_start], ">"),
        _ => (region, ">"),
    }
}

/// Reads the first start tag in `text` with a fresh tokenizer.
fn read_start_tag(text: &str) -> Option<TagToken> {
    struct First(RefCell<Option<TagToken>>);
    impl TokenSink for First {
        type Handle = ();
        fn process_token(&self, token: H5Token, _line_number: u64) -> TokenSinkResult<()> {
            if let H5Token::TagToken(tag) = token
                && tag.kind == TagKind::StartTag
            {
                let mut first = self.0.borrow_mut();
                if first.is_none() {
                    *first = Some(TagToken {
                        name: tag.name.to_string(),
                        attrs: convert_attrs(tag.attrs),
                        self_closing: tag.self_closing,
                    });
                }
            }
            TokenSinkResult::Continue
        }
    }
    let tokenizer = Tokenizer::new(First(RefCell::new(None)), TokenizerOpts::default());
    let input = BufferQueue::default();
    input.push_back(StrTendril::from_slice(text));
    let _done = tokenizer.feed(&input);
    tokenizer.end();
    tokenizer.sink.0.into_inner()
}

/// Scans a whole document or a string handed to an HTML sink.
pub fn scan_html_string(html: &str, depth: u32) -> HtmlFindings {
    let mut scanner = HtmlScanner::new(depth, true);
    scanner.write(html);
    scanner.finish()
}
