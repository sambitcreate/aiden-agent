//! `StreamingMarkdownReveal` (`renderer/components/streaming-markdown-reveal.tsx`): a streamed
//! reply joins whole blocks at a time through the release gate, and renders as one document
//! exactly like the same reply loaded from history.
//!
//! The gate itself advances in [`crate::list::sync`] (the TS layout effect); this module turns
//! the gate's released prefix into the source the Markdown renders.

use aiden_transcript_core::reveal::{RevealGate, StreamingRevealParser, streaming_reveal_visible_end};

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
    let blocks = StreamingRevealParser::new().parse(released, parsed_complete);
    let visible = if reduced_motion {
        released.len()
    } else {
        let flushed = gate.map_or(0, |g| g.flushed);
        released.len().min(streaming_reveal_visible_end(&blocks, usize::MAX).max(flushed))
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
