//! Deterministic Markdown → speech-text projection and segmentation (`main/services/tts/speech-text.ts`).

use crate::settings::{TTS_LIMITS, TtsReadingPreferences};
use pulldown_cmark::{Event, Options, Parser, Tag};
use regex::Regex;
use std::sync::OnceLock;

pub const SPEECH_TEXT_POLICY_VERSION: u32 = 1;

const MAX_TABLE_ROWS: usize = 12;
const MAX_TABLE_COLUMNS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeechPreparation {
    pub text: String,
    pub segments: Vec<String>,
    pub omissions: Vec<String>,
    pub policy_version: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpeechPreparationErrorKind {
    SourceTooLarge,
    TranscriptTooLarge,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct SpeechTextError {
    pub kind: SpeechPreparationErrorKind,
    pub message: String,
}

impl SpeechTextError {
    pub fn source_too_large() -> Self {
        Self {
            kind: SpeechPreparationErrorKind::SourceTooLarge,
            message: "This response is too large to read aloud.".to_owned(),
        }
    }

    pub fn transcript_too_large() -> Self {
        Self {
            kind: SpeechPreparationErrorKind::TranscriptTooLarge,
            message: "This response is too large to read aloud.".to_owned(),
        }
    }
}

/// The deepest nesting kept. Deeper containers hand their children to the container above, so a
/// hostile reply cannot overflow the stack.
const MAX_DEPTH: usize = 64;

/// The mdast node kinds the projection tells apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NodeKind {
    /// `root`, `blockquote` and other plain block containers.
    Container,
    /// `paragraph`, `heading`.
    Block,
    /// `emphasis`, `strong`, `delete`, `link`, `tableCell`: their children's text.
    Inline,
    Text,
    InlineCode,
    Image,
    InlineMath,
    Math,
    /// Inline or block `html`.
    Html,
    Break,
    List(Option<u64>),
    ListItem,
    Code,
    Table,
    TableRow,
    /// `footnoteDefinition`, `footnoteReference`, `thematicBreak`: never spoken.
    Silent,
}

#[derive(Debug)]
struct Node {
    kind: NodeKind,
    value: String,
    children: Vec<Node>,
}

impl Node {
    fn new(kind: NodeKind) -> Self {
        Self { kind, value: String::new(), children: Vec::new() }
    }

    fn leaf(kind: NodeKind, value: &str) -> Self {
        Self { kind, value: value.to_owned(), children: Vec::new() }
    }
}

fn container_kind(tag: &Tag<'_>) -> NodeKind {
    match tag {
        Tag::Paragraph | Tag::Heading { .. } => NodeKind::Block,
        Tag::CodeBlock(_) => NodeKind::Code,
        Tag::HtmlBlock => NodeKind::Html,
        Tag::List(start) => NodeKind::List(*start),
        Tag::Item => NodeKind::ListItem,
        Tag::FootnoteDefinition(_) | Tag::MetadataBlock(_) => NodeKind::Silent,
        Tag::Table(_) => NodeKind::Table,
        Tag::TableHead | Tag::TableRow => NodeKind::TableRow,
        Tag::Image { .. } => NodeKind::Image,
        Tag::BlockQuote(_) | Tag::DefinitionList => NodeKind::Container,
        _ => NodeKind::Inline,
    }
}

/// `unified().use(remarkParse).use(remarkGfm).use(remarkMath).parse(source)`.
fn parse_markdown(source: &str) -> Node {
    let options = Options::ENABLE_TABLES
        | Options::ENABLE_FOOTNOTES
        | Options::ENABLE_STRIKETHROUGH
        | Options::ENABLE_TASKLISTS
        | Options::ENABLE_MATH;
    let mut root = Node::new(NodeKind::Container);
    let mut open: Vec<Node> = Vec::new();
    let mut flattened = 0usize;
    for event in Parser::new_ext(source, options) {
        let leaf = match event {
            Event::Start(tag) => {
                if open.len() < MAX_DEPTH {
                    open.push(Node::new(container_kind(&tag)));
                } else {
                    flattened += 1;
                }
                continue;
            }
            Event::End(_) => {
                if flattened > 0 {
                    flattened -= 1;
                    continue;
                }
                match open.pop() {
                    Some(node) => node,
                    None => continue,
                }
            }
            Event::Text(text) => Node::leaf(NodeKind::Text, &text),
            Event::Code(code) => Node::leaf(NodeKind::InlineCode, &code),
            Event::InlineMath(math) => Node::leaf(NodeKind::InlineMath, &math),
            Event::DisplayMath(math) => Node::leaf(NodeKind::Math, &math),
            Event::Html(_) | Event::InlineHtml(_) => Node::new(NodeKind::Html),
            Event::SoftBreak | Event::HardBreak => Node::new(NodeKind::Break),
            Event::FootnoteReference(_) | Event::Rule => Node::new(NodeKind::Silent),
            Event::TaskListMarker(_) => continue,
        };
        open.last_mut().unwrap_or(&mut root).children.push(leaf);
    }
    root
}

struct Projector {
    blocks: Vec<String>,
    omissions: Vec<String>,
    reading: TtsReadingPreferences,
}

impl Projector {
    fn new(reading: TtsReadingPreferences) -> Self {
        Self { blocks: Vec::new(), omissions: Vec::new(), reading }
    }

    fn notice(&mut self, label: &str) {
        if !self.omissions.iter().any(|existing| existing == label) {
            self.omissions.push(label.to_owned());
        }
    }

    fn push_block(&mut self, text: &str) {
        let normalized = collapse_horizontal_ws(text).trim().to_owned();
        if !normalized.is_empty() {
            self.blocks.push(normalized);
        }
    }

    /// Inline projection: the visible text of a node's children.
    fn inline_children(&mut self, node: &Node) -> String {
        let joined: String = node.children.iter().map(|child| self.inline(child)).collect();
        collapse_horizontal_ws(&joined)
    }

    fn inline(&mut self, node: &Node) -> String {
        match node.kind {
            NodeKind::Text => collapse_ws(&node.value),
            NodeKind::InlineCode => {
                if !self.reading.inline_code {
                    self.notice("Inline code skipped");
                    return String::new();
                }
                node.value.clone()
            }
            NodeKind::Image => {
                self.notice("Images skipped");
                String::new()
            }
            NodeKind::InlineMath => node.value.clone(),
            // `$$…$$` inside a sentence, which remark-math also reads as inline math.
            NodeKind::Math => node.value.trim().to_owned(),
            NodeKind::Html => {
                self.notice("Embedded content skipped");
                String::new()
            }
            NodeKind::Break => " ".to_owned(),
            // As in TS, code inside a list item is neither spoken nor noted.
            NodeKind::Silent | NodeKind::Code => String::new(),
            _ => self.inline_children(node),
        }
    }

    fn visit(&mut self, node: &Node) {
        match node.kind {
            NodeKind::Container => {
                for child in &node.children {
                    self.visit(child);
                }
            }
            NodeKind::List(start) => self.visit_list(node, start),
            NodeKind::Code => {
                if !self.reading.fenced_code {
                    self.notice("Code blocks skipped");
                    return;
                }
                let code: String = node.children.iter().map(|text| text.value.as_str()).collect();
                for line in code.split('\n') {
                    self.push_block(line);
                }
            }
            NodeKind::Table => self.visit_table(node),
            NodeKind::Image => self.notice("Images skipped"),
            NodeKind::Html => self.notice("Embedded content skipped"),
            NodeKind::Silent => {}
            _ => {
                let text = self.inline(node);
                self.push_block(&text);
            }
        }
    }

    fn visit_list(&mut self, list: &Node, start: Option<u64>) {
        let mut index = start.filter(|start| *start > 0).unwrap_or(1);
        for item in list.children.iter().filter(|child| child.kind == NodeKind::ListItem) {
            let mut line = start.map(|_| format!("{index}. ")).unwrap_or_default();
            let mut pieces = String::new();
            for child in &item.children {
                if matches!(child.kind, NodeKind::List(_)) {
                    line.push_str(collapse_horizontal_ws(&pieces).trim());
                    self.push_block(&line);
                    line.clear();
                    pieces.clear();
                    self.visit(child);
                } else {
                    let piece = self.inline(child);
                    pieces.push_str(&piece);
                }
            }
            line.push_str(collapse_horizontal_ws(&pieces).trim());
            self.push_block(&line);
            index = index.saturating_add(1);
        }
    }

    fn visit_table(&mut self, table: &Node) {
        let rows: Vec<&Node> = table.children.iter().filter(|row| row.kind == NodeKind::TableRow).collect();
        let header_cells = rows.first().map_or(&[][..], |row| row.children.as_slice());
        if rows.len() > MAX_TABLE_ROWS || header_cells.len() > MAX_TABLE_COLUMNS {
            self.notice("Large tables skipped");
            return;
        }
        let headers: Vec<String> = header_cells.iter().map(|cell| self.inline(cell).trim().to_owned()).collect();
        for row in rows.iter().skip(1) {
            let mut pairs = Vec::new();
            for (index, cell) in row.children.iter().enumerate() {
                let value = self.inline(cell).trim().to_owned();
                // The parser pads short rows with empty cells, which remark does not have.
                if value.is_empty() {
                    continue;
                }
                match headers.get(index) {
                    Some(header) if !header.is_empty() && *header != value => pairs.push(format!("{header}: {value}")),
                    _ => pairs.push(value),
                }
            }
            self.push_block(&pairs.join("; "));
        }
    }
}

/// `.replace(/\s+/gu, " ")`.
fn collapse_ws(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut in_space = false;
    for ch in text.chars() {
        let space = ch.is_whitespace();
        if !space {
            out.push(ch);
        } else if !in_space {
            out.push(' ');
        }
        in_space = space;
    }
    out
}

/// `.replace(/[ \t]+/gu, " ")`.
fn collapse_horizontal_ws(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut prev_space = false;
    for ch in s.chars() {
        if ch == ' ' || ch == '\t' {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    out
}

/// Project one response's Markdown body onto speakable plain text plus
/// segmentation and omission notices. Returns `Ok(None)` when nothing is speakable.
pub fn prepare_speech_text(
    markdown: &str,
    reading: TtsReadingPreferences,
) -> Result<Option<SpeechPreparation>, SpeechTextError> {
    if markdown.len() > TTS_LIMITS.source_max_bytes {
        return Err(SpeechTextError::source_too_large());
    }
    let mut projector = Projector::new(reading);
    projector.visit(&parse_markdown(markdown));
    let text = projector.blocks.join("\n\n").trim().to_owned();
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() > TTS_LIMITS.transcript_max_bytes {
        return Err(SpeechTextError::transcript_too_large());
    }
    let segments = segment_speech_text(&text);
    Ok(Some(SpeechPreparation {
        text,
        segments,
        omissions: projector.omissions,
        policy_version: SPEECH_TEXT_POLICY_VERSION,
    }))
}

#[allow(clippy::expect_used, reason = "compile-time constant regex")]
fn sentence_split_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"[.!?;]\s+").expect("valid regex"))
}

fn split_sentences(block: &str) -> Vec<&str> {
    let re = sentence_split_re();
    let mut out = Vec::new();
    let mut start = 0;
    for mat in re.find_iter(block) {
        // Keep punctuation with the preceding sentence, split after whitespace.
        let punct_end = mat.start() + 1;
        out.push(&block[start..punct_end]);
        start = mat.end();
    }
    if start < block.len() {
        out.push(&block[start..]);
    }
    out
}

fn split_oversized_block(block: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for sentence in split_sentences(block) {
        if !current.is_empty() && current.len() + 1 + sentence.len() > TTS_LIMITS.segment_max_bytes {
            out.push(current);
            current = String::new();
        }
        if sentence.len() <= TTS_LIMITS.segment_max_bytes {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(sentence);
            continue;
        }
        if !current.is_empty() {
            out.push(current);
            current = String::new();
        }
        let mut piece = String::new();
        for ch in sentence.chars() {
            if !piece.is_empty() && piece.len() + ch.len_utf8() > TTS_LIMITS.segment_max_bytes {
                out.push(piece);
                piece = String::new();
            }
            piece.push(ch);
        }
        if !piece.is_empty() {
            out.push(piece);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out.into_iter().map(|p| p.trim().to_owned()).filter(|p| !p.is_empty()).collect()
}

/// Segment prepared text for sequential synthesis.
#[allow(clippy::expect_used, reason = "compile-time constant regex")]
pub fn segment_speech_text(text: &str) -> Vec<String> {
    static BLOCK_SEP: OnceLock<Regex> = OnceLock::new();
    let sep = BLOCK_SEP.get_or_init(|| Regex::new(r"\n{2,}").expect("valid regex"));
    let blocks: Vec<&str> = sep.split(text).map(str::trim).filter(|b| !b.is_empty()).collect();
    let mut segments = Vec::new();
    let mut current = String::new();
    for block in blocks {
        let block_bytes = block.len();
        if block_bytes > TTS_LIMITS.segment_max_bytes {
            if !current.is_empty() {
                segments.push(current);
                current = String::new();
            }
            segments.extend(split_oversized_block(block));
            continue;
        }
        if !current.is_empty() && current.len() + 2 + block_bytes > TTS_LIMITS.segment_target_max_chars {
            segments.push(current);
            current = block.to_owned();
            continue;
        }
        if !current.is_empty() {
            current.push_str("\n\n");
        }
        current.push_str(block);
    }
    if !current.is_empty() {
        segments.push(current);
    }
    segments
}
