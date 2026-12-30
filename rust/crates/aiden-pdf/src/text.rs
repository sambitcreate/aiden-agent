//! `extractPdfTextBounded`: the text the pages show.

use std::rc::Rc;

use crate::document::{Document, Page, Room};
use crate::fonts::{CharacterMap, Fonts, decode};
use crate::syntax::{Lexer, Token, decimal, is_space, reference, references, string_bytes, value_of};
use crate::work::{OutOfTime, Work};
use crate::{PdfText, PdfTextLimits};

/// `PDF_TRUNCATION_SUFFIX`.
const TRUNCATED: &str = "\n… [truncated]";
/// A gap this wide inside a word's array is a space.
const SPACE_GAP: f64 = -120.0;

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// Reads the pages of `bytes`, which must be a PDF that opens without a password.
pub(crate) fn read_pages(bytes: &[u8], limits: &PdfTextLimits) -> Result<PdfText, OutOfTime> {
    let mut work = Work::new(limits.time);
    let mut room = Room { bytes: limits.inflated_bytes, exceeded: false };
    let document = Document::read(bytes, &mut room, &mut work)?;
    let (pages, more_pages) = document.pages(limits.pages, &mut work)?;
    let mut fonts = Fonts::new();
    let mut text = String::new();
    let mut chars = 0;
    let mut truncated = more_pages;
    for (index, page) in pages.iter().enumerate() {
        let shown = page_text(&document, page, limits.chars, &mut fonts, &mut room, &mut work)?;
        truncated |= shown.cut;
        let shown = readable(&shown.units);
        if shown.is_empty() {
            continue;
        }
        let section = format!("--- Page {} ---\n{shown}", index + 1);
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        chars += utf16_len(&section) + 2;
        text.push_str(&section);
        if chars >= limits.chars {
            truncated |= index + 1 < pages.len();
            break;
        }
    }
    let page_count = pages.len();
    if text.is_empty() {
        return Ok(PdfText::NoText { page_count });
    }
    truncated |= room.exceeded || utf16_len(&text) > limits.chars;
    if truncated {
        text = shortened(&text, limits.chars);
    }
    Ok(PdfText::Text { text, page_count, truncated })
}

/// `truncatePdfText`: the beginning of `text`, saying that the rest is missing.
fn shortened(text: &str, limit: usize) -> String {
    let mut left = limit.saturating_sub(utf16_len(TRUNCATED));
    let end = text
        .char_indices()
        .find(|(_, character)| {
            let fits = character.len_utf16() <= left;
            left = left.saturating_sub(character.len_utf16());
            !fits
        })
        .map_or(text.len(), |(at, _)| at);
    format!("{}{TRUNCATED}", &text[..end])
}

/// One kind of line end, no blanks before it, at most one empty line, and no control characters.
fn readable(units: &[u16]) -> String {
    const NEWLINE: u16 = b'\n' as u16;
    const RETURN: u16 = b'\r' as u16;
    const TAB: u16 = b'\t' as u16;
    const SPACE: u16 = b' ' as u16;
    let mut out: Vec<u16> = Vec::with_capacity(units.len());
    let mut units = units.iter().copied().peekable();
    while let Some(unit) = units.next() {
        match unit {
            RETURN if units.peek() == Some(&NEWLINE) => {}
            NEWLINE | RETURN => {
                while out.pop_if(|last| *last == SPACE || *last == TAB).is_some() {}
                if !out.ends_with(&[NEWLINE, NEWLINE]) {
                    out.push(NEWLINE);
                }
            }
            0..SPACE if unit != TAB => {}
            _ => out.push(unit),
        }
    }
    String::from_utf16_lossy(&out).trim_matches(|c: char| c.is_whitespace() || c == '\u{feff}').to_owned()
}

/// What a page shows, before it is tidied.
struct Shown {
    units: Vec<u16>,
    limit: usize,
    /// It shows more than `limit`.
    cut: bool,
}

impl Shown {
    fn separate(&mut self, by: u8) {
        self.units.push(u16::from(by));
    }

    /// Begins a new line unless one has just begun.
    fn new_line(&mut self) {
        if self.units.last().is_some_and(|last| *last != u16::from(b'\n')) {
            self.separate(b'\n');
        }
    }

    fn full(&mut self) -> bool {
        self.cut |= self.units.len() >= self.limit;
        self.cut
    }
}

fn page_text(
    document: &Document<'_>,
    page: &Page<'_>,
    max_chars: usize,
    fonts: &mut Fonts,
    room: &mut Room,
    work: &mut Work,
) -> Result<Shown, OutOfTime> {
    // Blanks and empty lines are dropped later, so there is room for more than is kept.
    let mut shown = Shown { units: Vec::new(), limit: max_chars.saturating_mul(4), cut: false };
    let Some(contents) = value_of(page.dictionary, "Contents") else { return Ok(shown) };
    let streams = match reference(contents) {
        // One stream, or an array of them.
        Some(id) => {
            let many = references(document.resolved(contents));
            if many.is_empty() { vec![id] } else { many }
        }
        None => references(contents),
    };
    work.spend(contents.len())?;
    let mut state = State { in_text: false, font: None };
    for id in streams {
        if shown.full() {
            break;
        }
        let Some(content) = document.stream(id, room, work)? else { continue };
        let mut fonts =
            |name: &[u8], room: &mut Room, work: &mut Work| fonts.named(document, page.resources, name, room, work);
        state.read(&content, &mut shown, &mut fonts, room, work)?;
        shown.new_line();
    }
    Ok(shown)
}

/// The last operand an operator can read.
#[derive(Clone, Copy)]
enum Operand<'a> {
    Text(Token<'a>),
    /// The inside of an array.
    Array(&'a [u8]),
    Number(f64),
    Other,
}

type FindFont<'f> = dyn FnMut(&[u8], &mut Room, &mut Work) -> Result<Option<Rc<CharacterMap>>, OutOfTime> + 'f;

/// What goes on from one stream of a page to the next.
struct State {
    in_text: bool,
    font: Option<Rc<CharacterMap>>,
}

impl State {
    fn show(&self, token: Token<'_>, shown: &mut Shown) {
        if let Some(bytes) = string_bytes(token) {
            decode(&bytes, self.font.as_deref(), shown.limit, &mut shown.units);
        }
    }

    /// `extractTextFromContentStream`.
    fn read(
        &mut self,
        content: &[u8],
        shown: &mut Shown,
        find_font: &mut FindFont<'_>,
        room: &mut Room,
        work: &mut Work,
    ) -> Result<(), OutOfTime> {
        let mut lexer = Lexer::new(content);
        let mut last = None;
        let mut name = None;
        let mut images_end = true;
        let mut read = 0;
        while let Some(token) = lexer.next() {
            work.spend(lexer.position() - read)?;
            read = lexer.position();
            let operator = match token {
                Token::Name(found) => {
                    name.get_or_insert(found);
                    last = Some(Operand::Other);
                    continue;
                }
                Token::Literal(_) | Token::Hex(_) => {
                    last = Some(Operand::Text(token));
                    continue;
                }
                Token::ArrayStart => {
                    let rest = lexer.rest();
                    while !matches!(lexer.next(), Some(Token::ArrayEnd) | None) {}
                    let length = lexer.position() - read;
                    last = Some(Operand::Array(&rest[..length.min(rest.len())]));
                    continue;
                }
                // The entries of a dictionary read as operands: no operator that shows text takes one.
                Token::ArrayEnd | Token::DictionaryStart | Token::DictionaryEnd => continue,
                Token::Word(word) => {
                    if let Some(number) = decimal(word) {
                        last = Some(Operand::Number(number));
                        continue;
                    }
                    word
                }
            };
            if operator == b"ID" && images_end {
                // The bytes of a picture inside the page can look like anything.
                match image_end(lexer.rest()) {
                    Some(length) => lexer.skip(length),
                    None => images_end = false,
                }
            } else if operator == b"Tf" {
                if let Some(name) = name {
                    self.font = find_font(name, room, work)?;
                }
            } else {
                self.apply(operator, last, shown);
                if shown.full() {
                    return Ok(());
                }
            }
            last = None;
            name = None;
        }
        Ok(())
    }

    fn apply(&mut self, operator: &[u8], operand: Option<Operand<'_>>, shown: &mut Shown) {
        if operator == b"BT" {
            self.in_text = true;
        }
        if !self.in_text {
            return;
        }
        match (operator, operand) {
            (b"ET", _) => {
                shown.new_line();
                self.in_text = false;
            }
            (b"Tm", _) => shown.new_line(),
            (b"T*", _) if !shown.units.is_empty() => shown.separate(b'\n'),
            (b"Td" | b"TD", operand) if !shown.units.is_empty() => {
                let moves_down = matches!(operand, Some(Operand::Number(down)) if down.abs() > 0.5);
                shown.separate(if moves_down { b'\n' } else { b' ' });
            }
            (b"Tj", Some(Operand::Text(text))) => self.show(text, shown),
            (b"'" | b"\"", operand) => {
                shown.separate(b'\n');
                if let Some(Operand::Text(text)) = operand {
                    self.show(text, shown);
                }
            }
            (b"TJ", Some(Operand::Array(items))) => {
                let mut items = Lexer::new(items);
                while let Some(item) = items.next() {
                    match item {
                        Token::Literal(_) | Token::Hex(_) => self.show(item, shown),
                        Token::Word(word) if decimal(word).is_some_and(|gap| gap <= SPACE_GAP) => shown.separate(b' '),
                        _ => {}
                    }
                    if shown.full() {
                        return;
                    }
                }
            }
            _ => {}
        }
    }
}

/// Where the data of an inline image ends: behind an `EI` that stands alone.
fn image_end(data: &[u8]) -> Option<usize> {
    memchr::memmem::find_iter(data, b"EI")
        .find(|at| {
            at.checked_sub(1).and_then(|before| data.get(before)).is_some_and(|before| is_space(*before))
                && data.get(at + 2).is_none_or(|next| is_space(*next))
        })
        .map(|at| at + 2)
}
