//! The objects of a PDF and the way from its catalog to its pages.
//!
//! The file is read from front to back instead of through its cross-reference table, so a damaged
//! table does no harm and an object that was saved again replaces the older one.

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::io::Read as _;
use std::ops::Range;

use memchr::memmem;

use crate::syntax::{
    Lexer, ObjectId, Token, integer_of, name_of, object_header, reference, references, unsigned, value_of,
};
use crate::work::{OutOfTime, Work};

/// `DEFAULT_MAX_PDF_STREAM_INFLATED_BYTES`.
const MAX_STREAM_BYTES: usize = 4 * 1024 * 1024;
/// `maxObjects`: objects that stand in the file itself.
const MAX_OBJECTS: usize = 20_000;
/// Objects packed into object streams. A tagged document has tens of thousands of small ones.
const MAX_PACKED_OBJECTS: usize = 100_000;

/// Where an object's value is, without the blanks in front of it.
#[derive(Debug, Clone)]
enum Place {
    File(Range<usize>),
    /// In an unpacked object stream.
    Unpacked(usize, Range<usize>),
}

#[derive(Debug, Clone)]
struct Object {
    value: Place,
    stream: Option<Range<usize>>,
}

/// One page.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Page<'a> {
    pub(crate) dictionary: &'a [u8],
    /// The value of its `/Resources`, its own or that of the page tree above it.
    pub(crate) resources: Option<&'a [u8]>,
}

/// A read PDF.
#[derive(Debug)]
pub(crate) struct Document<'a> {
    bytes: &'a [u8],
    objects: Vec<Object>,
    by_id: HashMap<ObjectId, usize>,
    unpacked: Vec<Vec<u8>>,
}

/// What may still be unpacked from the file.
#[derive(Debug)]
pub(crate) struct Room {
    pub(crate) bytes: usize,
    /// Something was cut or left out for want of room.
    pub(crate) exceeded: bool,
}

/// `inflateSync`, except that a damaged stream gives what came before the damage. Its checksum is
/// not looked at: writers and editors lose its last byte.
fn inflated(packed: &[u8], limit: usize) -> Vec<u8> {
    let deflated = match packed {
        [method, flags, rest @ ..]
            if method & 0x0f == 8 && u16::from_be_bytes([*method, *flags]).is_multiple_of(31) =>
        {
            rest
        }
        _ => packed,
    };
    let mut out = Vec::new();
    flate2::bufread::DeflateDecoder::new(deflated).take(limit as u64).read_to_end(&mut out).ok();
    out
}

impl<'a> Document<'a> {
    pub(crate) fn read(bytes: &'a [u8], room: &mut Room, work: &Work) -> Result<Self, OutOfTime> {
        let mut document = Self { bytes, objects: Vec::new(), by_id: HashMap::new(), unpacked: Vec::new() };
        let mut packed_left = MAX_PACKED_OBJECTS;
        let mut found = 0;
        let mut at = 0;
        let mut streams_end = true;
        while let Some(offset) = memmem::find(&bytes[at..], b"obj") {
            work.spend(offset + 3)?;
            let keyword = at + offset;
            at = keyword + 3;
            let Some(id) = object_header(bytes, keyword) else { continue };
            found += 1;
            if found > MAX_OBJECTS {
                room.exceeded = true;
                break;
            }
            let mut lexer = Lexer::new(&bytes[at..], work);
            lexer.skip_space();
            let start = at + lexer.position();
            let whole = lexer.skip_value();
            work.check()?;
            if !whole {
                document.insert(id, Object { value: Place::File(start..start), stream: None });
                continue;
            }
            let end = at + lexer.position();
            at = end;
            lexer.skip_space();
            let mut stream = None;
            if let (true, Some(data)) = (streams_end, stream_start(lexer.rest())) {
                let data = bytes.len() - data.len();
                match memmem::find(&bytes[data..], b"endstream") {
                    Some(length) => {
                        work.spend(length)?;
                        at = data + length;
                        stream = Some(data..data + without_line_end(&bytes[data..at]).len());
                    }
                    None => streams_end = false,
                }
            }
            let object = Object { value: Place::File(start..end), stream };
            if object.stream.is_some() && name_of(&bytes[start..end], "Type", work) == Some(b"ObjStm") {
                document.unpack(&object, room, &mut packed_left, work)?;
            }
            document.insert(id, object);
        }
        Ok(document)
    }

    fn insert(&mut self, id: ObjectId, object: Object) {
        if let Some(known) = self.by_id.get(&id).and_then(|index| self.objects.get_mut(*index)) {
            *known = object;
        } else {
            self.by_id.insert(id, self.objects.len());
            self.objects.push(object);
        }
    }

    /// Adds the objects of an object stream (ISO 32000-1, 7.5.7), which most PDFs since 1.5 keep
    /// their pages in.
    fn unpack(&mut self, object: &Object, room: &mut Room, left: &mut usize, work: &Work) -> Result<(), OutOfTime> {
        let dictionary = self.value(object);
        let first = integer_of(dictionary, "First", work).and_then(|first| usize::try_from(first).ok());
        let Some(first) = first else { return Ok(()) };
        let Some(data) = self.decoded(object, room, work)?.map(Cow::into_owned) else { return Ok(()) };
        let mut header = Lexer::new(&data[..first.min(data.len())], work);
        let mut entries = Vec::new();
        while let (Some(Token::Word(number)), Some(Token::Word(offset))) = (header.next(), header.next()) {
            let (Some(number), Some(offset)) = (unsigned(number), unsigned(offset)) else { break };
            if *left == 0 {
                room.exceeded = true;
                break;
            }
            *left -= 1;
            entries.push((number, first.saturating_add(offset as usize)));
        }
        let buffer = self.unpacked.len();
        for (index, (number, start)) in entries.iter().enumerate() {
            let next = entries.get(index + 1).map(|(_, next)| *next).filter(|next| next > start);
            let end = next.unwrap_or(data.len()).min(data.len());
            let mut lexer = Lexer::new(data.get(*start..end).unwrap_or_default(), work);
            lexer.skip_space();
            work.check()?;
            // Only dictionaries and arrays lead to text.
            if matches!(lexer.rest().first(), Some(b'<' | b'[')) {
                let place = Place::Unpacked(buffer, start + lexer.position()..end);
                self.insert((*number, 0), Object { value: place, stream: None });
            }
        }
        self.unpacked.push(data);
        Ok(())
    }

    fn value(&self, object: &Object) -> &[u8] {
        match &object.value {
            Place::File(range) => self.bytes.get(range.clone()),
            Place::Unpacked(buffer, range) => self.unpacked.get(*buffer).and_then(|data| data.get(range.clone())),
        }
        .unwrap_or_default()
    }

    fn object(&self, id: ObjectId) -> Option<&Object> {
        self.objects.get(*self.by_id.get(&id)?)
    }

    /// The value itself, or that of the object it refers to.
    pub(crate) fn resolved<'v>(&'v self, value: &'v [u8], work: &Work) -> &'v [u8] {
        reference(value, work).map_or(value, |id| self.object(id).map_or(&[], |object| self.value(object)))
    }

    /// `decodePdfStream`: a stream's bytes. `None` for one that is packed in a way text never is.
    fn decoded(&self, object: &Object, room: &mut Room, work: &Work) -> Result<Option<Cow<'_, [u8]>>, OutOfTime> {
        let Some(data) = object.stream.clone().and_then(|range| self.bytes.get(range)) else { return Ok(None) };
        let limit = room.bytes.min(MAX_STREAM_BYTES);
        if limit == 0 {
            room.exceeded = true;
            return Ok(None);
        }
        let mut filters = Lexer::new(value_of(self.value(object), "Filter", work).unwrap_or_default(), work);
        let filter = match filters.next() {
            Some(Token::ArrayStart) => match (filters.next(), filters.next()) {
                (Some(Token::Name(only)), Some(Token::ArrayEnd)) => Some(only),
                (Some(Token::ArrayEnd), _) => None,
                _ => return Ok(None),
            },
            Some(Token::Name(only)) => Some(only),
            Some(_) => return Ok(None),
            None => None,
        };
        let decoded = match filter {
            None => Cow::Borrowed(&data[..data.len().min(limit)]),
            Some(b"FlateDecode" | b"Fl") => Cow::Owned(inflated(data, limit)),
            Some(_) => return Ok(None),
        };
        work.spend(data.len() + decoded.len())?;
        room.bytes -= decoded.len();
        room.exceeded |= decoded.len() == limit;
        Ok(Some(decoded))
    }

    /// The bytes of the stream `id`.
    pub(crate) fn stream(
        &self,
        id: ObjectId,
        room: &mut Room,
        work: &Work,
    ) -> Result<Option<Cow<'_, [u8]>>, OutOfTime> {
        work.spend(16)?;
        self.object(id).map_or(Ok(None), |object| self.decoded(object, room, work))
    }

    /// `collectPageObjects`: the first `limit` pages, in order, and whether there are more.
    pub(crate) fn pages(&self, limit: usize, work: &Work) -> Result<(Vec<Page<'_>>, bool), OutOfTime> {
        let mut root = None;
        for object in &self.objects {
            let value = self.value(object);
            if name_of(value, "Type", work) == Some(b"Catalog") {
                root = value_of(value, "Pages", work).and_then(|pages| reference(pages, work));
            }
            work.check()?;
            if root.is_some() {
                break;
            }
        }
        let mut pages = Vec::new();
        let mut known: HashSet<ObjectId> = root.into_iter().collect();
        let mut waiting: Vec<(ObjectId, Option<&[u8]>)> = root.into_iter().map(|id| (id, None)).collect();
        while let Some((id, inherited)) = waiting.pop() {
            let Some(object) = self.object(id) else { continue };
            let dictionary = self.value(object);
            let resources = value_of(dictionary, "Resources", work).or(inherited);
            if name_of(dictionary, "Type", work) == Some(b"Page") {
                if pages.len() == limit {
                    return Ok((pages, true));
                }
                pages.push(Page { dictionary, resources });
            } else if let Some(children) = value_of(dictionary, "Kids", work) {
                let children = self.resolved(children, work);
                let first = waiting.len();
                let new = |id: &ObjectId| self.by_id.contains_key(id) && known.insert(*id);
                waiting.extend(references(children, work).into_iter().filter(new).map(|id| (id, resources)));
                waiting[first..].reverse();
            }
            work.check()?;
        }
        if pages.is_empty() {
            for object in &self.objects {
                let dictionary = self.value(object);
                if name_of(dictionary, "Type", work) == Some(b"Page") {
                    if pages.len() == limit {
                        return Ok((pages, true));
                    }
                    pages.push(Page { dictionary, resources: value_of(dictionary, "Resources", work) });
                }
                work.check()?;
            }
        }
        Ok((pages, false))
    }
}

/// What follows `stream` and its line end, when `rest` begins with them.
fn stream_start(rest: &[u8]) -> Option<&[u8]> {
    let rest = rest.strip_prefix(b"stream")?;
    let rest = &rest[rest.iter().take(8).take_while(|byte| **byte == b' ').count()..];
    rest.strip_prefix(b"\r\n").or_else(|| rest.strip_prefix(b"\n")).or_else(|| rest.strip_prefix(b"\r"))
}

/// The bytes of a stream without the line end in front of `endstream`.
fn without_line_end(data: &[u8]) -> &[u8] {
    let data = data.strip_suffix(b"\n").unwrap_or(data);
    data.strip_suffix(b"\r").unwrap_or(data)
}
