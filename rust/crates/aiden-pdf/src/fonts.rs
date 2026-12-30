//! `parseToUnicodeCMap`: the characters a font's codes stand for.

use std::collections::HashMap;
use std::rc::Rc;

use crate::document::{Document, Room};
use crate::syntax::{Lexer, ObjectId, Token, hex_bytes, hex_digits, reference, value_of};
use crate::work::{OutOfTime, Work};

/// UTF-16 units that the codes of all fonts of a file stand for together. Far more than fonts have;
/// without it a few bytes of a damaged range could fill the memory.
const MAX_MAPPED_UNITS: usize = 1_000_000;
/// Font names remembered for one page. A page has a few.
const MAX_PAGE_FONTS: usize = 1_000;

#[derive(Debug, Clone)]
enum Characters {
    /// One UTF-16 unit.
    Unit(u16),
    /// A ligature, or a character outside the first plane.
    Units(Box<[u16]>),
}

/// `ToUnicodeMap`.
#[derive(Debug, Default)]
pub(crate) struct CharacterMap {
    codes: HashMap<u16, Characters>,
    /// Its codes take two bytes.
    two_bytes: bool,
}

fn code(raw: &[u8]) -> Option<u32> {
    let mut digits = hex_digits(raw);
    let code = digits.by_ref().take(8).fold(0, |code, digit| code << 4 | u32::from(digit));
    digits.next().is_none().then_some(code)
}

/// `decodeHexToUnicode`.
fn units(raw: &[u8]) -> Vec<u16> {
    let bytes = hex_bytes(raw);
    match bytes.as_chunks::<2>() {
        (pairs, []) => pairs.iter().map(|pair| u16::from_be_bytes(*pair)).collect(),
        // Three bytes name one character, as `<01F600>`.
        _ if bytes.len() == 3 => {
            let code = bytes.iter().fold(0, |code, byte| code << 8 | u32::from(*byte));
            char::from_u32(code).map(|found| found.encode_utf16(&mut [0; 2]).to_vec()).unwrap_or_default()
        }
        _ => bytes.into_iter().map(u16::from).collect(),
    }
}

impl CharacterMap {
    fn insert(&mut self, code: u32, characters: &[u16], room: &mut usize) {
        let Ok(code) = u16::try_from(code) else { return };
        let Some(left) = room.checked_sub(characters.len().max(1)) else { return };
        *room = left;
        let characters = match characters {
            [unit] => Characters::Unit(*unit),
            units => Characters::Units(units.into()),
        };
        self.codes.insert(code, characters);
    }

    fn read(data: &[u8], room: &mut usize, work: &Work) -> Result<Self, OutOfTime> {
        let mut map = Self::default();
        let mut lexer = Lexer::new(data, work);
        while let Some(token) = lexer.next() {
            match token {
                Token::Word(b"beginbfchar") => {
                    while let (Some(Token::Hex(from)), Some(Token::Hex(to))) = (lexer.next(), lexer.next()) {
                        map.two_bytes |= hex_digits(from).count() > 2;
                        if let Some(code) = code(from) {
                            map.insert(code, &units(to), room);
                        }
                    }
                }
                Token::Word(b"beginbfrange") => map.read_ranges(&mut lexer, room, work)?,
                _ => {}
            }
        }
        work.check()?;
        Ok(map)
    }

    fn read_ranges(&mut self, lexer: &mut Lexer<'_, '_>, room: &mut usize, work: &Work) -> Result<(), OutOfTime> {
        while let (Some(Token::Hex(from)), Some(Token::Hex(to))) = (lexer.next(), lexer.next()) {
            self.two_bytes |= hex_digits(from).count() > 2;
            let range = code(from).zip(code(to)).filter(|(from, to)| to >= from && to - from <= 0xffff);
            match lexer.next() {
                Some(Token::Hex(first)) => {
                    let mut characters = units(first);
                    let Some((from, to)) = range else { continue };
                    for code in from..=to {
                        if characters.len() > *room || characters.is_empty() {
                            break;
                        }
                        self.insert(code, &characters, room);
                        work.spend(characters.len() + 1)?;
                        if let Some(last) = characters.last_mut() {
                            *last = last.wrapping_add(1);
                        }
                    }
                }
                Some(Token::ArrayStart) => {
                    let mut codes = range.map(|(from, to)| from..=to).into_iter().flatten();
                    while let Some(Token::Hex(characters)) = lexer.next() {
                        if let Some(code) = codes.next() {
                            self.insert(code, &units(characters), room);
                        }
                    }
                }
                _ => return Ok(()),
            }
        }
        Ok(())
    }

    fn push(&self, code: u16, out: &mut Vec<u16>) {
        match self.codes.get(&code) {
            Some(Characters::Unit(unit)) => out.push(*unit),
            Some(Characters::Units(units)) => out.extend_from_slice(units),
            None => out.push(code),
        }
    }
}

/// `decodePdfTextBytes`, up to `limit` units in `out`.
pub(crate) fn decode(bytes: &[u8], map: Option<&CharacterMap>, limit: usize, out: &mut Vec<u16>) {
    let pairs =
        |bytes: &[u8]| -> Vec<u16> { bytes.as_chunks::<2>().0.iter().map(|pair| u16::from_be_bytes(*pair)).collect() };
    if let Some(text) = bytes.strip_prefix(&[0xfe, 0xff]) {
        out.extend(pairs(text));
        return;
    }
    let map = map.filter(|map| !map.codes.is_empty());
    let codes = match map {
        Some(map) if map.two_bytes && bytes.len().is_multiple_of(2) => pairs(bytes),
        _ => bytes.iter().map(|byte| u16::from(*byte)).collect(),
    };
    let Some(map) = map else {
        out.extend(codes);
        return;
    };
    for code in codes {
        if out.len() >= limit {
            return;
        }
        map.push(code, out);
    }
}

/// The fonts of a file that say what their codes mean, each read once.
#[derive(Debug)]
pub(crate) struct Fonts {
    known: HashMap<ObjectId, Option<Rc<CharacterMap>>>,
    /// Those of the page that is read, by name. Its text names the same few again and again.
    of_page: HashMap<Vec<u8>, Option<Rc<CharacterMap>>>,
    room: usize,
}

impl Fonts {
    pub(crate) fn new() -> Self {
        Self { known: HashMap::new(), of_page: HashMap::new(), room: MAX_MAPPED_UNITS }
    }

    /// The names mean the fonts of another page from here on.
    pub(crate) fn next_page(&mut self) {
        self.of_page.clear();
    }

    /// The characters of the font `name` of the page's `resources`.
    pub(crate) fn named(
        &mut self,
        document: &Document<'_>,
        resources: Option<&[u8]>,
        name: &[u8],
        room: &mut Room,
        work: &Work,
    ) -> Result<Option<Rc<CharacterMap>>, OutOfTime> {
        if let Some(known) = self.of_page.get(name) {
            return Ok(known.clone());
        }
        let map = || {
            let fonts = document.resolved(value_of(document.resolved(resources?, work), "Font", work)?, work);
            let font = document.resolved(value_of(fonts, std::str::from_utf8(name).ok()?, work)?, work);
            reference(value_of(font, "ToUnicode", work)?, work)
        };
        let id = map();
        work.check()?;
        let found = match id {
            Some(id) => self.read(document, id, room, work)?,
            None => None,
        };
        if self.of_page.len() < MAX_PAGE_FONTS {
            self.of_page.insert(name.to_vec(), found.clone());
        }
        Ok(found)
    }

    /// The characters in the stream `id`.
    fn read(
        &mut self,
        document: &Document<'_>,
        id: ObjectId,
        room: &mut Room,
        work: &Work,
    ) -> Result<Option<Rc<CharacterMap>>, OutOfTime> {
        if let Some(known) = self.known.get(&id) {
            return Ok(known.clone());
        }
        let read = match document.stream(id, room, work)? {
            Some(data) => Some(Rc::new(CharacterMap::read(&data, &mut self.room, work)?)),
            None => None,
        };
        self.known.insert(id, read.clone());
        Ok(read)
    }
}
