//! `StreamingMarkdownReveal` (`renderer/components/streaming-markdown-reveal.tsx`): a streamed
//! reply joins whole blocks at a time through the release gate, and renders as one document
//! exactly like the same reply loaded from history.
//!
//! The gate itself advances in [`crate::list::sync`] (the TS layout effect); this module turns
//! the gate's released prefix into the source the Markdown renders.

use std::cell::RefCell;

use aiden_transcript_core::reveal::{RevealGate, StreamingRevealParser};

/// Live text docs whose reveal parse is kept between frames (a reply's text parts stream one at a
/// time; a few cover parts that alternate within one frame).
const KEPT_PARSES: usize = 4;

thread_local! {
    /// Incremental reveal parsers, each tagged with the `is_complete` it parses as, so a growing
    /// released prefix re-parses only the text after its last top-level blank line instead of the
    /// whole reply on every frame. Each parser starts over by itself when its text is not an append.
    static PARSES: RefCell<Vec<(bool, StreamingRevealParser)>> = const { RefCell::new(Vec::new()) };
}

/// Where the last reveal unit of `released` ends: `streamingRevealVisibleEnd` of its parse, through
/// the kept parser whose parsed prefix `released` extends (the longest one), else a fresh one in
/// place of the least recently used.
fn visible_end(released: &str, is_complete: bool) -> usize {
    PARSES.with(|cell| {
        let mut kept = cell.borrow_mut();
        let extends = kept
            .iter()
            .enumerate()
            .filter(|(_, (complete, p))| {
                *complete == is_complete && !p.stable_prefix().is_empty() && released.starts_with(p.stable_prefix())
            })
            .max_by_key(|(_, (_, p))| p.stable_prefix().len())
            .map(|(i, _)| i);
        let mut entry = match extends {
            Some(i) => kept.remove(i),
            None => {
                if kept.len() >= KEPT_PARSES {
                    kept.remove(0);
                }
                (is_complete, StreamingRevealParser::new())
            }
        };
        let end = entry.1.visible_end(released, is_complete);
        kept.push(entry);
        end
    })
}

/// What a live text row renders.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevealSource {
    /// The Markdown source to render.
    pub source: String,
    /// Newly mounted blocks fade in (the reply is still streaming).
    pub fading: bool,
}

/// The source a live text row shows for `content`, given its gate.
///
/// - `complete`: the turn ended, everything shows.
/// - `closed`: a tool step closed this text; once it has fully joined it has no unfinished tail.
/// - Reduce Motion shows all the gate released, unfinished blocks included.
/// - Otherwise only finished blocks show, plus any tail the max-wait deadline flushed.
pub fn reveal_source(
    content: &str,
    gate: Option<&RevealGate>,
    complete: bool,
    closed: bool,
    reduced_motion: bool,
    replayed: usize,
) -> RevealSource {
    if complete {
        return RevealSource { source: content.to_owned(), fading: false };
    }
    let released = match gate {
        Some(g) if content.starts_with(&g.text) => g.text.as_str(),
        _ => "",
    };
    let parsed_complete = reduced_motion || (closed && released == content);
    let visible = if reduced_motion {
        released.len()
    } else {
        let flushed = gate.map_or(0, |g| g.flushed);
        released.len().min(visible_end(released, parsed_complete).max(flushed))
    };
    let end = floor_char_boundary(content, visible.max(replayed.min(content.len())));
    let source = content[..end].to_owned();
    let fading = !(replayed > 0 && source.len() <= replayed);
    RevealSource { source, fading }
}

fn floor_char_boundary(s: &str, mut at: usize) -> usize {
    at = at.min(s.len());
    while at > 0 && !s.is_char_boundary(at) {
        at -= 1;
    }
    at
}

#[cfg(test)]
mod tests {
    use aiden_transcript_core::reveal::{parse_streaming_reveal, streaming_reveal_visible_end};

    use super::*;

    fn gate(text: &str, flushed: usize) -> RevealGate {
        RevealGate { text: text.to_owned(), flushed, ..RevealGate::default() }
    }

    /// `reveal_source` as it was before the parsers were kept: a fresh full parse every call.
    fn fresh(content: &str, g: Option<&RevealGate>, closed: bool, reduced: bool, replayed: usize) -> String {
        let released = match g {
            Some(g) if content.starts_with(&g.text) => g.text.as_str(),
            _ => "",
        };
        let parsed_complete = reduced || (closed && released == content);
        let visible = if reduced {
            released.len()
        } else {
            let end = streaming_reveal_visible_end(&parse_streaming_reveal(released, parsed_complete), usize::MAX);
            released.len().min(end.max(g.map_or(0, |g| g.flushed)))
        };
        content[..floor_char_boundary(content, visible.max(replayed.min(content.len())))].to_owned()
    }

    const A: &str = "# Title\n\nOpening paragraph.\n\n- a\n  - b\n\n```rust\nlet x = 1;\n\nlet y = 2;\n```\n\n| h | i |\n| - | - |\n| 1 | 2 |\n\nClosing ✓ words.";
    const B: &str = "Second part streams in parallel.\n\n```\nopen fence\n\nwith blank\n```\n\nEnd.";

    #[test]
    fn kept_parses_render_what_a_fresh_parse_renders_while_two_parts_stream_interleaved() {
        let cuts = |s: &'static str| s.char_indices().map(move |(i, c)| &s[..i + c.len_utf8()]).collect::<Vec<_>>();
        let (a, b) = (cuts(A), cuts(B));
        for step in 0..a.len().max(b.len()) {
            for (content, released) in [(A, a.get(step)), (B, b.get(step))] {
                let Some(released) = released else { continue };
                let g = gate(released, 0);
                for (closed, reduced) in [(false, false), (true, false), (false, true)] {
                    let got = reveal_source(content, Some(&g), false, closed, reduced, 0).source;
                    assert_eq!(
                        got,
                        fresh(content, Some(&g), closed, reduced, 0),
                        "{released:?} closed={closed} reduced={reduced}"
                    );
                }
            }
        }
    }

    #[test]
    fn kept_parses_follow_rewrites_flushes_and_replays() {
        let g = gate("Kept paragraph.\n\nNext", 0);
        assert_eq!(reveal_source(A, Some(&g), false, false, false, 0).source, fresh(A, Some(&g), false, false, 0));
        // The released text changed under the kept parse (a retry rewrote the reply).
        for text in ["Rewritten.\n\nOther", "Kept", "", "Kept paragraph.\n\nNext\n\nMore"] {
            let content = format!("{text} tail");
            for flushed in [0, 3, text.len()] {
                let g = gate(text, flushed);
                for replayed in [0, 5] {
                    assert_eq!(
                        reveal_source(&content, Some(&g), false, false, false, replayed).source,
                        fresh(&content, Some(&g), false, false, replayed),
                        "{text:?} flushed={flushed} replayed={replayed}"
                    );
                }
            }
        }
        // More streams than kept parses: older ones fall back to a fresh parse, still exact.
        for n in 0..KEPT_PARSES * 2 {
            let content = format!("Doc {n} opening.\n\nDoc {n} body continues");
            let g = gate(&content, 0);
            assert_eq!(
                reveal_source(&content, Some(&g), false, false, false, 0).source,
                fresh(&content, Some(&g), false, false, 0)
            );
        }
        assert!(PARSES.with(|p| p.borrow().len()) <= KEPT_PARSES, "kept parses stay bounded");
    }
}
