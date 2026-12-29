//! What two readings of one text both show. Each of them hides other parts of it.

use std::collections::HashMap;
use std::ops::Range;

/// Beyond this many differences the words are only counted.
const MAX_DIFFERENCES: usize = 512;
const MASK: &str = "[REDACTED]";
const MASKED_IN_ADDRESS: &str = "REDACTED_ABSOLUTE_PATH";

/// The marks of HTML that one of the two may have decoded.
const ENTITIES: &[&str] = &["&lt;", "&gt;", "&amp;", "&quot;", "&apos;", "&#39;", "&#x27;", "&nbsp;"];

/// A word of letters and digits, outside a mask.
pub(crate) fn words(text: &str) -> Vec<Range<usize>> {
    let mut found = Vec::new();
    let mut start = None;
    let mut masked_to = 0;
    for (at, ch) in text.char_indices() {
        if at < masked_to {
            continue;
        }
        if text[at..].starts_with(MASKED_IN_ADDRESS) {
            masked_to = at + MASKED_IN_ADDRESS.len();
        }
        if ch == '&'
            && let Some(entity) = ENTITIES.iter().find(|entity| text[at..].starts_with(**entity))
        {
            masked_to = at + entity.len();
        }
        if ch == '[' && text[at..].starts_with("[REDACTED") {
            let mark = text[at + 1..].find(|ch: char| !ch.is_ascii_uppercase() && !matches!(ch, ' ' | '-'));
            if let Some(end) = mark.map(|length| at + 1 + length).filter(|end| text[*end..].starts_with(']')) {
                masked_to = end + 1;
            }
        }
        if ch.is_alphanumeric() && at >= masked_to {
            start.get_or_insert(at);
        } else if let Some(start) = start.take() {
            found.push(start..at);
        }
    }
    found.extend(start.map(|start| start..text.len()));
    found
}

/// `text` with a mask in place of every word that `other` does not show at that place too.
pub(crate) fn shown_by_both(text: &str, other: &str) -> String {
    let (ranges, others) = (words(text), words(other));
    let own: Vec<&str> = ranges.iter().map(|word| &text[word.clone()]).collect();
    let theirs: Vec<&str> = others.iter().map(|word| &other[word.clone()]).collect();
    let same = |(a, b): (&&str, &&str)| a == b;
    let front = own.iter().zip(&theirs).take_while(|pair| same((pair.0, pair.1))).count();
    let (own_rest, their_rest) = (&own[front..], &theirs[front..]);
    let back = own_rest.iter().rev().zip(their_rest.iter().rev()).take_while(|pair| same((pair.0, pair.1))).count();
    let (own_rest, their_rest) = (&own_rest[..own_rest.len() - back], &their_rest[..their_rest.len() - back]);
    if own_rest.is_empty() {
        return text.to_owned();
    }
    let hidden = only_in_first(own_rest, their_rest).unwrap_or_else(|| more_in_first(own_rest, their_rest));
    let (mut shown, mut copied) = (String::with_capacity(text.len()), 0);
    let mut last = None;
    for at in hidden.into_iter().map(|at| at + front) {
        let word = &ranges[at];
        let follows = last.is_some_and(|last| last + 1 == at) && !text[copied..word.start].contains('\n');
        if !follows {
            shown.push_str(&text[copied..word.start]);
            shown.push_str(MASK);
        }
        copied = word.end;
        last = Some(at);
    }
    shown.push_str(&text[copied..]);
    shown
}

/// The places of the words of `a` that are not in `b`, in the shortest list of changes between them (Myers).
/// `None` when that list is too long.
fn only_in_first(a: &[&str], b: &[&str]) -> Option<Vec<usize>> {
    let offset = MAX_DIFFERENCES + 1;
    // How far each diagonal got, and that of every round.
    let mut furthest = vec![0usize; 2 * offset + 1];
    let mut rounds: Vec<Vec<usize>> = Vec::new();
    for round in 0..=MAX_DIFFERENCES {
        rounds.push(furthest[offset - round..=offset + round].to_vec());
        for step in 0..=round {
            // The diagonal is `x - y + offset`.
            let diagonal = offset + 2 * step - round;
            let down = step == 0 || (step < round && furthest[diagonal - 1] < furthest[diagonal + 1]);
            let mut x = if down { furthest[diagonal + 1] } else { furthest[diagonal - 1] + 1 };
            while x < a.len()
                && (x + offset - diagonal) < b.len()
                && x + offset >= diagonal
                && a[x] == b[x + offset - diagonal]
            {
                x += 1;
            }
            furthest[diagonal] = x;
            if x >= a.len() && x + offset >= diagonal + b.len() {
                return Some(walk_back(&rounds, a.len(), b.len()));
            }
        }
    }
    None
}

fn walk_back(rounds: &[Vec<usize>], a: usize, b: usize) -> Vec<usize> {
    let (mut x, mut y) = (a, b);
    let mut removed = Vec::new();
    for round in (1..rounds.len()).rev() {
        // `rounds[round]` holds the diagonals `-round..=round` before that round.
        let at = |diagonal: usize| rounds[round][diagonal];
        let diagonal = x + round - y;
        let down = diagonal == 0 || (diagonal < 2 * round && at(diagonal - 1) < at(diagonal + 1));
        let from = if down { diagonal + 1 } else { diagonal - 1 };
        let before = at(from);
        if !down {
            removed.push(before);
        }
        (x, y) = (before, before + round - from);
    }
    removed.reverse();
    removed
}

/// The places of all words that `a` has more often than `b`.
fn more_in_first(a: &[&str], b: &[&str]) -> Vec<usize> {
    let mut counts: HashMap<&str, isize> = HashMap::new();
    a.iter().for_each(|word| *counts.entry(word).or_default() += 1);
    b.iter().for_each(|word| *counts.entry(word).or_default() -= 1);
    (0..a.len()).filter(|at| counts[a[*at]] > 0).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    // rust-only
    #[test]
    fn only_words_of_both_texts_are_shown() {
        for (text, other, shown) in [
            ("a b c", "a b c", "a b c"),
            ("a b c", "a [REDACTED] c", "a [REDACTED] c"),
            ("a b c d", "a [REDACTED TEXT] d", "a [REDACTED] d"),
            ("key: q7-Zp.x\nhost: a", "key: [REDACTED]\nhost: a", "key: [REDACTED]\nhost: a"),
            ("x S y S z", "x [REDACTED] y S z", "x [REDACTED] y S z"),
            ("n [REDACTED] b", "n a [REDACTED]", "n [REDACTED] [REDACTED]"),
            ("Sab", "ab", "[REDACTED]"),
            ("a\nb", "", "[REDACTED]\n[REDACTED]"),
            ("", "a", ""),
        ] {
            assert_eq!(shown_by_both(text, other), shown, "{text:?} {other:?}");
        }
        // Too many differences: every word that the other text has less often.
        let many = |step: usize| (0..4_000).filter(|n| n % step == 0).map(|n| format!("w{n} the")).collect::<Vec<_>>();
        let shown = shown_by_both(&many(1).join(" "), &many(2).join(" "));
        assert!(!shown.contains("w3 ") && shown.contains("w4 "), "{shown}");
    }
}
