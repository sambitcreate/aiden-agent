//! What a redactor hides, as ranges of the text that it got.
//!
//! The floor ([`crate::credential::floor`]) is main's own redactor. It replaces text step by step, and a
//! later step reads what an earlier one wrote, so [`Tracked`] remembers for every piece of the text where it
//! comes from. The rules of this app ([`crate::credential::extra`]) only add ranges. [`render`] writes the
//! union, and nothing takes a range out of it.

use std::borrow::Cow;
use std::ops::Range;

use crate::credential::extra::{Extra, Masks};
use crate::credential::value::is_part_of_mask;

/// A replacement of a part of a text by a mask.
pub(crate) struct Edit<'a> {
    pub range: Range<usize>,
    pub mask: Cow<'a, str>,
}

impl<'a> Edit<'a> {
    pub fn new(range: Range<usize>, mask: impl Into<Cow<'a, str>>) -> Self {
        Self { range, mask: mask.into() }
    }
}

/// A part of the current text: a part of the original, or a mask over one.
#[derive(Clone)]
struct Piece {
    /// Where it starts in the current text.
    at: usize,
    from: Range<usize>,
    /// Its mask, as an index.
    mask: Option<usize>,
}

/// A text that is rewritten step by step.
pub(crate) struct Tracked<'a> {
    original: &'a str,
    text: Cow<'a, str>,
    pieces: Vec<Piece>,
    masks: Vec<Cow<'a, str>>,
}

impl<'a> Tracked<'a> {
    pub fn new(original: &'a str) -> Self {
        let piece = Piece { at: 0, from: 0..original.len(), mask: None };
        Self { original, text: Cow::Borrowed(original), pieces: vec![piece], masks: Vec::new() }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    /// The last piece that starts at or before `at`.
    fn piece(&self, at: usize) -> &Piece {
        &self.pieces[self.pieces.partition_point(|piece| piece.at <= at).saturating_sub(1)]
    }

    /// The part of the original that `range` of the current text stands for. A mask is one whole.
    fn origin(&self, range: &Range<usize>) -> Range<usize> {
        let first = self.piece(range.start);
        let last = self.piece(range.end.max(range.start + 1) - 1);
        let start = first.from.start + if first.mask.is_some() { 0 } else { range.start - first.at };
        let end = if last.mask.is_some() { last.from.end } else { last.from.start + (range.end - last.at) };
        start..end.max(start)
    }

    /// Do one step. The edits stand in the order of the text and do not overlap.
    pub fn apply(&mut self, edits: Vec<Edit<'a>>) {
        if edits.is_empty() {
            return;
        }
        let mut text = String::with_capacity(self.text.len());
        let mut pieces = Vec::with_capacity(self.pieces.len() + 2 * edits.len());
        let (mut at, mut next) = (0usize, 0usize);
        let origins: Vec<Range<usize>> = edits.iter().map(|edit| self.origin(&edit.range)).collect();
        let end = Edit::new(self.text.len()..self.text.len(), "");
        for (edit, origin) in
            edits.into_iter().zip(origins).map(|(edit, origin)| (edit, Some(origin))).chain([(end, None)])
        {
            // What stands between two edits is kept.
            while next < self.pieces.len() {
                let piece = &self.pieces[next];
                let stop = self.pieces.get(next + 1).map_or(self.text.len(), |after| after.at);
                let (start, kept) = (piece.at.max(at), stop.min(edit.range.start));
                if start < kept {
                    let from = match piece.mask {
                        Some(_) => piece.from.clone(),
                        None => piece.from.start + (start - piece.at)..piece.from.start + (kept - piece.at),
                    };
                    pieces.push(Piece { at: text.len(), from, mask: piece.mask });
                    text.push_str(&self.text[start..kept]);
                }
                if stop > edit.range.end {
                    break;
                }
                next += 1;
            }
            at = edit.range.end;
            if let Some(from) = origin {
                pieces.push(Piece { at: text.len(), from, mask: Some(self.masks.len()) });
                text.push_str(&edit.mask);
                self.masks.push(edit.mask);
            }
        }
        self.text = Cow::Owned(text);
        self.pieces = pieces;
    }

    /// The parts of the original that are hidden, in its order.
    pub fn hidden(&self) -> impl Iterator<Item = (Range<usize>, &str)> {
        self.pieces.iter().filter_map(|piece| Some((piece.from.clone(), self.masks[piece.mask?].as_ref())))
    }

    /// The text with these further parts of the original hidden too, joined with the hidden parts that they
    /// touch. A mask that stands in the original stays, unless `again` says that main writes it anew.
    pub fn finish(self, extra: Vec<Extra>, masks: Masks<'_>, again: bool) -> String {
        let floor: Vec<(Range<usize>, &str)> = self.hidden().collect();
        let kept = |range: &Range<usize>| !again && !range.is_empty() && is_part_of_mask(self.original, range);
        // Most text has no part that only a rule of this app hides, and then this is main's own output.
        let extra = beyond(&floor, extra, self.original);
        if extra.is_empty() && !floor.iter().any(|(range, _)| kept(range)) {
            return self.text.into_owned();
        }
        let floor = floor.into_iter().filter(|(range, _)| !kept(range));
        let mut parts: Vec<Part<'_>> = floor.map(|(range, mask)| Part { range, mask, own: false }).collect();
        parts.extend(extra.into_iter().map(|(range, hidden)| Part { range, mask: masks.of(hidden), own: true }));
        parts.sort_by_key(|part| (part.range.start, part.range.end));
        render(self.original, parts)
    }
}

/// What hides something that the floor shows and that is no mask.
fn beyond(floor: &[(Range<usize>, &str)], mut extra: Vec<Extra>, text: &str) -> Vec<Extra> {
    let mut covered: Vec<Range<usize>> = Vec::with_capacity(floor.len());
    for (range, _) in floor {
        match covered.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => covered.push(range.clone()),
        }
    }
    extra.retain(|(range, _)| {
        let last = covered.partition_point(|part| part.start <= range.start);
        let inside = last > 0 && covered[last - 1].end >= range.end;
        !range.is_empty() && !inside && !is_part_of_mask(text, range)
    });
    extra
}

/// A part of a text with its mask.
struct Part<'a> {
    range: Range<usize>,
    mask: &'a str,
    /// Only a rule of this app hides it.
    own: bool,
}

/// `text` with these parts replaced, in order. Parts that overlap, and those that a rule of this app joins to
/// another one, become one mask: the one that main writes there.
fn render(text: &str, parts: Vec<Part<'_>>) -> String {
    let mut joined: Vec<Part<'_>> = Vec::with_capacity(parts.len());
    for part in parts {
        match joined.last_mut() {
            Some(last)
                if part.range.start < last.range.end
                    || (part.range.start == last.range.end && (part.own || last.own)) =>
            {
                last.range.end = last.range.end.max(part.range.end);
                if (last.own && !part.own) || last.mask.is_empty() {
                    last.mask = part.mask;
                    // Main's mask of a value behind `Bearer:` brings its own blank.
                    last.mask = last.mask.trim_start();
                }
                last.own |= part.own;
            }
            _ => joined.push(part),
        }
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0usize;
    for part in joined {
        out.push_str(&text[copied..part.range.start]);
        out.push_str(part.mask);
        copied = part.range.end;
    }
    out.push_str(&text[copied..]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::credential::extra::Hidden;

    #[test]
    fn a_later_step_hides_the_part_of_the_original_below_a_mask() {
        let mut text = Tracked::new("a=secret1, b=https://u:p@h/x");
        text.apply(vec![Edit::new(21..24, "***")]);
        assert_eq!(text.text(), "a=secret1, b=https://***@h/x");
        text.apply(vec![Edit::new(2..9, "[x]"), Edit::new(13..28, "[y]")]);
        assert_eq!(text.text(), "a=[x], b=[y]");
        let hidden: Vec<_> = text.hidden().map(|(range, mask)| (range, mask.to_owned())).collect();
        assert_eq!(hidden, [(2..9, "[x]".to_owned()), (13..28, "[y]".to_owned())]);
        assert_eq!(text.finish(vec![], Masks::all("[z]"), false), "a=[x], b=[y]");
    }

    #[test]
    fn a_rule_of_this_app_adds_to_the_floor_and_takes_nothing_away() {
        let floor = || {
            let mut text = Tracked::new("password: one,two host three");
            text.apply(vec![Edit::new(10..13, "[x]")]);
            text
        };
        assert_eq!(floor().finish(vec![(13..17, Hidden::Value)], Masks::all("[z]"), false), "password: [x] host three");
        assert_eq!(
            floor().finish(vec![(11..12, Hidden::Value)], Masks::all("[z]"), false),
            "password: [x],two host three"
        );
        assert_eq!(
            floor().finish(vec![(23..28, Hidden::Value)], Masks::all("[z]"), false),
            "password: [x],two host [z]"
        );
    }
}
